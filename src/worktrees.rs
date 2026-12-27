//! Finished worktrees: linked worktrees of this repository whose work is done
//! here, so their folders can go.
//!
//! A worktree is finished when all of these hold:
//! - it is a linked worktree, not the main one and not the one the command
//!   runs in (no one removes the folder they stand in);
//! - its branch's upstream is gone on origin (deleted there and pruned here,
//!   Git's `[gone]`), or its branch was pushed to an upstream of its own that
//!   is still there and the remote default branch already has its HEAD (a
//!   merge that kept the branch). A branch that still tracks the default
//!   branch or has no upstream, and a detached HEAD, are never listed: by
//!   Git's state they cannot be told from a worktree made a minute ago;
//! - nothing in it is the repository's work left uncommitted, as the packet
//!   counts it: tool state under `.toimija/` and `.sykli/` is not work;
//! - it is not locked, and its folder is there;
//! - no session that is not provably over uses it or names it in its
//!   declared scope: none has a marker in it, none in another worktree or
//!   outside any repository works in it or declares a path in it. Where any
//!   marker cannot be read, none is listed.
//!
//! "Branch gone on origin" is what Git shows, never "merged": a deleted branch
//! is no proof of a merge. Toimija lists finished worktrees with the command
//! that removes each, and removes nothing.
//!
//! Whether there is any other worktree at all is read from the files in the
//! common git dir, so a repository with none pays no git process. With some:
//! one `git worktree list`, one `for-each-ref` for the branches' upstreams and
//! the remote default branch, one `rev-list` for which HEADs that branch
//! lacks, and one `git status` per worktree that could be finished and that
//! no session holds. The sessions are read from files, and only when there is
//! a worktree that could be finished.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::command::CommandRunner;
use crate::coverage::{Coverage, CoverageStatus};
use crate::git::{self, Worktree};

/// The coverage source label for the finished-worktree listing.
const SOURCE: &str = "finished worktrees (git worktree list, for-each-ref, rev-list, status)";

/// A linked worktree whose work is done here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishedWorktree {
    #[serde(with = "crate::path_codec::one")]
    pub path: PathBuf,
    /// Its branch's short name. A detached HEAD is never listed.
    pub branch: String,
    pub reason: Reason,
    /// The upstream that is gone, or the remote default branch that already
    /// has HEAD, by its short name (`origin/main`).
    pub against: String,
}

/// Why a worktree is finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Its branch's upstream is gone on origin.
    BranchGone,
    /// The remote default branch already has its HEAD.
    InBase,
}

/// The finished worktrees, and how completely they were looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub worktrees: Vec<FinishedWorktree>,
    pub coverage: Coverage,
}

impl Finished {
    fn none() -> Self {
        Self {
            worktrees: Vec::new(),
            coverage: Coverage::available(SOURCE),
        }
    }

    fn failed(reason: impl Into<String>) -> Self {
        Self {
            worktrees: Vec::new(),
            coverage: Coverage::failed(SOURCE, reason),
        }
    }

    /// A warning for a listing that is not whole, so a short listing is never
    /// read as the whole of it.
    pub fn warning(&self) -> Option<String> {
        (self.coverage.status != CoverageStatus::Available).then(|| {
            format!(
                "finished worktrees not all worked out: {}",
                self.coverage.reason.as_deref().unwrap_or("unknown")
            )
        })
    }
}

/// The finished worktrees of the repository `here` is a worktree of, sorted
/// by path. `held` names the folders sessions use or name in scope; it is
/// asked only when some worktree could be finished. Read-only, no network.
pub fn find<R: CommandRunner>(
    runner: &R,
    here: &Worktree,
    held: impl FnOnce() -> crate::sessions::Held,
) -> Finished {
    let Some(common_dir) = here.common_dir.as_deref() else {
        return Finished::failed("the repository's common git dir is not known");
    };
    match others_on_disk(common_dir, here.absolute_git_dir.as_deref()) {
        Ok(false) => return Finished::none(),
        Ok(true) => {}
        Err(error) => {
            return Finished::failed(format!(
                "the worktrees folder of the common git dir is unreadable: {}",
                error.kind()
            ));
        }
    }
    let listing = match git::run_git_observed(
        runner,
        &here.root,
        &["worktree", "list", "--porcelain", "-z"],
    ) {
        Ok(bytes) => parse_worktree_list(&bytes),
        Err(reason) => return Finished::failed(format!("git worktree list: {reason}")),
    };
    // WP-08B FS-005 / WI-6b: values that could not be represented exactly
    // are said gaps, gathered before the entries are filtered so an
    // excluded worktree is never a silent omission.
    let mut gaps: Vec<String> = Vec::new();
    for entry in &listing {
        gaps.extend(entry.gaps.iter().cloned());
    }
    let current = canonical(&here.root);
    let linked: Vec<Listed> = listing
        .into_iter()
        .skip(1)
        .filter(|entry| !entry.locked && !entry.prunable && !entry.bare)
        .filter(|entry| entry.head.is_some() && canonical(&entry.path) != current)
        .collect();
    if linked.is_empty() {
        return with_said_gaps(Finished::none(), gaps);
    }
    let refs = match git::run_git_observed(runner, &here.root, &FOR_EACH_REF) {
        Ok(bytes) => RefListing::parse(&bytes),
        Err(reason) => {
            return with_said_gaps(
                Finished::failed(format!("git for-each-ref: {reason}")),
                gaps,
            );
        }
    };
    // WP-08B WI-6b (review round 2, blocking): clone the gaps, never append
    // them away — refs.base() reads refs.gaps to refuse a fallback base, and
    // emptying the vector here would disarm that guard.
    gaps.extend(refs.gaps.iter().cloned());

    // Gone on origin first. A branch pushed to an upstream of its own that is
    // still there is finished if the remote default branch already has its
    // HEAD, asked for all such at once. A branch still tracking the default
    // branch, one with no upstream, and a detached HEAD are never listed: by
    // Git's state they cannot be told from a worktree made a minute ago for
    // work about to start.
    let base = refs.base();
    let mut candidates = Vec::new();
    // Branches with an upstream of their own still there, with their HEADs.
    let mut unsettled: Vec<(FinishedWorktree, String)> = Vec::new();
    for entry in linked {
        let (Some(branch), Some(head)) = (entry.branch, entry.head) else {
            continue;
        };
        let mut candidate = FinishedWorktree {
            path: entry.path,
            branch: short_ref(&branch).to_owned(),
            reason: Reason::BranchGone,
            against: String::new(),
        };
        if let Some(upstream) = refs.gone_upstream(&branch) {
            candidate.against = upstream;
            candidates.push(candidate);
        } else if base
            .as_deref()
            .is_some_and(|base| refs.has_own_upstream(&branch, base))
        {
            unsettled.push((candidate, head));
        }
    }
    if let (Some(base), false) = (base, unsettled.is_empty()) {
        let mut args = vec!["rev-list"];
        args.extend(unsettled.iter().map(|(_, head)| head.as_str()));
        args.extend(["--not", base.as_str()]);
        let lacking: BTreeSet<String> = match git::run_git_observed(runner, &here.root, &args) {
            Ok(bytes) => {
                // WP-08B FS-005 / WI-6b: these oids are compared against the
                // worktrees' HEADs (`lacking.contains(&head)`) — identities,
                // decoded strictly. A line that cannot be represented is a
                // said gap and left out; its bytes could never equal a UTF-8
                // head, so no answer changes.
                let mut lacking = BTreeSet::new();
                for line in byte_lines(&bytes) {
                    if line.is_empty() {
                        continue;
                    }
                    match git::strict_name(line, "rev-list object name") {
                        Ok(oid) => {
                            lacking.insert(oid);
                        }
                        Err(reason) => gaps.push(format!("git rev-list: {reason}")),
                    }
                }
                lacking
            }
            Err(reason) => {
                return with_said_gaps(Finished::failed(format!("git rev-list: {reason}")), gaps);
            }
        };
        for (mut candidate, head) in unsettled {
            if !lacking.contains(&head) {
                candidate.reason = Reason::InBase;
                candidate.against = short_ref(&base).to_owned();
                candidates.push(candidate);
            }
        }
    }

    if candidates.is_empty() {
        return with_said_gaps(Finished::none(), gaps);
    }
    let held = held();
    if let Some(reason) = held.unknown {
        // A session that could not be read may use any of them.
        return with_said_gaps(
            Finished {
                worktrees: Vec::new(),
                coverage: Coverage::degraded(
                    SOURCE,
                    format!("none is listed while sessions cannot all be read: {reason}"),
                ),
            },
            gaps,
        );
    }
    let mut finished = Finished::none();
    for candidate in candidates {
        if held.holds(&candidate.path) {
            continue;
        }
        match settled(runner, &candidate.path) {
            Ok(true) => finished.worktrees.push(candidate),
            Ok(false) => {}
            Err(reason) => {
                debug!(
                    event = "toimija.worktrees.unreadable",
                    path = %candidate.path.display(),
                    reason = %reason
                );
                finished.coverage = Coverage::degraded(
                    SOURCE,
                    format!("{}: {reason}", crate::path_codec::display(&candidate.path)),
                );
            }
        }
    }
    finished.worktrees.sort_by(|a, b| a.path.cmp(&b.path));
    with_said_gaps(finished, gaps)
}

/// WP-08B FS-005 / WI-6b: a value that could not be represented exactly is
/// a said gap, never a silent omission. Fold the gaps into the coverage so
/// [`Finished::warning`] says them whatever the listing concluded; a stage
/// that already degraded or failed keeps its severity, with the gaps added
/// to its reason.
fn with_said_gaps(finished: Finished, gaps: Vec<String>) -> Finished {
    if gaps.is_empty() {
        return finished;
    }
    let mut reason = gaps.join("; ");
    if let Some(existing) = finished.coverage.reason {
        reason = format!("{existing}; {reason}");
    }
    let status = if finished.coverage.status == CoverageStatus::Available {
        CoverageStatus::Degraded
    } else {
        finished.coverage.status
    };
    Finished {
        worktrees: finished.worktrees,
        coverage: Coverage {
            status,
            reason: Some(reason),
            source: finished.coverage.source,
        },
    }
}

/// `bytes` split into lines as `str::lines` splits the same text: on `\n`,
/// one trailing `\r` stripped, no line after a final newline, and no lines
/// for empty input. The identity on each line is decoded strictly by the
/// caller (WP-08B FS-005 / WI-6b), never lossily.
fn byte_lines(bytes: &[u8]) -> Vec<&[u8]> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&[u8]> = bytes
        .split(|byte| *byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .collect();
    if bytes.last() == Some(&b'\n') {
        lines.pop();
    }
    lines
}

/// Whether none of the repository's work is left uncommitted in the worktree
/// at `path`. Asked only of one no session holds, so a busy worktree costs no
/// `git status`.
fn settled<R: CommandRunner>(runner: &R, path: &Path) -> Result<bool, String> {
    let status = git::read_parsed_status(runner, path)
        .map_err(|error| format!("git status failed: {error}"))?;
    Ok(!git::is_dirty(&status))
}

/// Whether the common git dir names a linked worktree other than the one at
/// `own_git_dir`: an entry in `<common>/worktrees/`, read from files.
fn others_on_disk(common_dir: &Path, own_git_dir: Option<&Path>) -> std::io::Result<bool> {
    let entries = match std::fs::read_dir(common_dir.join("worktrees")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let own = own_git_dir.map(canonical);
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() && Some(canonical(&entry.path())) != own {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The path with symlinks resolved, or as given where it cannot be (a folder
/// that is gone), so two spellings of one folder compare equal.
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// One worktree as `git worktree list --porcelain -z` names it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Listed {
    path: PathBuf,
    head: Option<String>,
    /// The full ref (`refs/heads/x`); `None` when detached.
    branch: Option<String>,
    bare: bool,
    locked: bool,
    prunable: bool,
    /// Values that could not be represented exactly and were left `None`:
    /// said gaps, never lossy strings (WP-08B FS-005 / WI-6b).
    gaps: Vec<String>,
}

/// Parse `git worktree list --porcelain -z`: one NUL-terminated attribute per
/// field, and an empty one after each worktree. The main worktree is first.
fn parse_worktree_list(bytes: &[u8]) -> Vec<Listed> {
    let mut listed = Vec::new();
    let mut current: Option<Listed> = None;
    for field in bytes.split(|byte| *byte == 0) {
        if field.is_empty() {
            listed.extend(current.take());
            continue;
        }
        let (key, value) = match field.iter().position(|byte| *byte == b' ') {
            Some(at) => (&field[..at], &field[at + 1..]),
            None => (field, &[][..]),
        };
        if key == b"worktree" {
            listed.extend(current.take());
            current = Some(Listed {
                path: crate::path_codec::from_git_bytes(value),
                ..Listed::default()
            });
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        match key {
            // WP-08B FS-005 / WI-6b: HEAD and branch are identities — passed
            // back to git as rev-list arguments and matched against the ref
            // listing — so they decode strictly. One that cannot be
            // represented stays `None` and is said in `gaps`, never lossy.
            b"HEAD" => match git::strict_name(value, "worktree list HEAD") {
                Ok(head) => entry.head = Some(head),
                Err(reason) => entry.gaps.push(format!(
                    "{}: {reason}",
                    crate::path_codec::display(&entry.path)
                )),
            },
            b"branch" => match git::strict_name(value, "worktree list branch") {
                Ok(branch) => entry.branch = Some(branch),
                Err(reason) => entry.gaps.push(format!(
                    "{}: {reason}",
                    crate::path_codec::display(&entry.path)
                )),
            },
            b"bare" => entry.bare = true,
            b"locked" => entry.locked = true,
            b"prunable" => entry.prunable = true,
            _ => {}
        }
    }
    listed.extend(current);
    listed
}

/// Every local branch with its upstream and whether that is gone, and the
/// remote heads the default branch is found from, in one process.
const FOR_EACH_REF: [&str; 6] = [
    "for-each-ref",
    "--format=%(refname)%00%(upstream)%00%(upstream:track)%00%(symref)",
    "refs/heads",
    "refs/remotes/*/HEAD",
    "refs/remotes/*/main",
    "refs/remotes/*/master",
];

/// What [`FOR_EACH_REF`] printed.
#[derive(Debug, Default)]
struct RefListing {
    /// `(refname, upstream, track, symref)` per ref.
    rows: Vec<(String, String, String, String)>,
    /// Lines with a field that could not be represented exactly and were
    /// left out: said gaps, never lossy rows (WP-08B FS-005 / WI-6b).
    gaps: Vec<String>,
}

impl RefListing {
    fn parse(bytes: impl AsRef<[u8]>) -> Self {
        let mut listing = Self::default();
        // WP-08B FS-005 / WI-6b: refname, upstream and symref are identities
        // — matched against worktree branches and passed back to git — so
        // every field decodes strictly. A line with a field that cannot be
        // represented is a said gap and left out, never a lossy row that
        // could alias another ref into it.
        for line in byte_lines(bytes.as_ref()) {
            let mut fields = line.split(|byte| *byte == 0);
            let (Some(refname), Some(upstream), Some(track), Some(symref)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            match (
                git::strict_name(refname, "for-each-ref refname"),
                git::strict_name(upstream, "for-each-ref upstream"),
                git::strict_name(track, "for-each-ref upstream:track"),
                git::strict_name(symref, "for-each-ref symref"),
            ) {
                (Ok(refname), Ok(upstream), Ok(track), Ok(symref)) => {
                    listing.rows.push((refname, upstream, track, symref));
                }
                results => {
                    for result in [results.0, results.1, results.2, results.3] {
                        if let Err(reason) = result {
                            listing.gaps.push(format!("git for-each-ref: {reason}"));
                        }
                    }
                }
            }
        }
        listing
    }

    /// The short name of `branch`'s upstream when Git reports it gone.
    fn gone_upstream(&self, branch: &str) -> Option<String> {
        self.rows
            .iter()
            .find(|(refname, upstream, track, _)| {
                refname == branch && !upstream.is_empty() && track == "[gone]"
            })
            .map(|(_, upstream, _, _)| short_ref(upstream).to_owned())
    }

    /// Whether `branch` was pushed to an upstream of its own that Git does not
    /// report gone: one that is not `base`, the remote default branch.
    fn has_own_upstream(&self, branch: &str, base: &str) -> bool {
        self.rows.iter().any(|(refname, upstream, track, _)| {
            refname == branch && !upstream.is_empty() && upstream != base && track != "[gone]"
        })
    }

    /// The remote default branch, as the packet's base is found:
    /// `origin/HEAD`'s target, else what [`git::remote_default_branch`] picks.
    /// A full ref (`refs/remotes/origin/main`); `None` with no remote one.
    fn base(&self) -> Option<String> {
        // WP-08B WI-6b (review round 1, blocking): a line that could not be
        // represented may have been the origin/HEAD determinant — its
        // refname itself may be the unreadable field — so with any gap the
        // base is unknown, never a fallback that could name the wrong
        // default branch and suggest a worktree's removal against it. The
        // gaps are said through with_said_gaps.
        if !self.gaps.is_empty() {
            return None;
        }
        let remotes = || {
            self.rows
                .iter()
                .filter(|(refname, ..)| refname.starts_with("refs/remotes/"))
        };
        if let Some((_, _, _, target)) = remotes().find(|(refname, _, _, target)| {
            refname == "refs/remotes/origin/HEAD" && target.starts_with("refs/remotes/")
        }) {
            return Some(target.clone());
        }
        let listing: String = remotes()
            .map(|(refname, _, _, target)| format!("{refname} {target}\n"))
            .collect();
        git::remote_default_branch(&listing).map(|short| format!("refs/remotes/{short}"))
    }
}

/// `refs/heads/x` → `x`, `refs/remotes/origin/x` → `origin/x`.
fn short_ref(full: &str) -> &str {
    full.strip_prefix("refs/heads/")
        .or_else(|| full.strip_prefix("refs/remotes/"))
        .unwrap_or(full)
}

/// The `sessions` section: each finished worktree, why, and the command that
/// removes it, then what to check first. Empty when there are none.
pub fn render_text(worktrees: &[FinishedWorktree]) -> String {
    let mut out = String::new();
    if worktrees.is_empty() {
        return out;
    }
    out.push_str("FINISHED WORKTREES (nothing uncommitted, no session uses or names it)\n");
    for worktree in worktrees {
        let path = crate::path_codec::display(&worktree.path);
        let why = match worktree.reason {
            Reason::BranchGone => "branch gone on origin".to_string(),
            Reason::InBase => format!("nothing {} lacks", worktree.against),
        };
        let name = &worktree.branch;
        writeln!(out, "  {path}  ({name}: {why})").unwrap();
        writeln!(out, "    git worktree remove {}", shell_word(&path)).unwrap();
    }
    out.push_str(
        "  Check that no terminal is inside one before removing it. Its branch stays; \
         ignored files such as build output go with the folder.\n",
    );
    out
}

/// The packet's one line, when there is any finished worktree.
pub fn packet_line(worktrees: &[FinishedWorktree]) -> Option<String> {
    (!worktrees.is_empty()).then(|| {
        format!(
            "- finished worktrees: {} elsewhere (`toimija sessions` lists them)",
            worktrees.len()
        )
    })
}

/// `text` as one shell word: as it is when it needs no quoting, else in
/// single quotes.
fn shell_word(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+@:,=%".contains(c));
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// WP-08B WI-6b (review round 1, blocking): with any unrepresentable
    /// line the base is unknown — a dropped line may have been the
    /// origin/HEAD determinant (its refname itself may be the unreadable
    /// field), and falling back could name the wrong default branch and
    /// suggest a worktree's removal against it. The guard removed, the
    /// fallback answers and this goes red.
    #[test]
    fn a_listing_with_an_unrepresentable_line_has_no_base() {
        let mut bytes = b"refs/remotes/origin/main\0\0\0\0\n".to_vec();
        bytes.extend_from_slice(b"refs/remotes/origin/bad\xffHEAD\0\0\0refs/remotes/origin/main\n");
        let refs = RefListing::parse(&bytes);
        assert_eq!(refs.gaps.len(), 1, "{:?}", refs.gaps);
        assert_eq!(refs.base(), None, "a gap poisons the base, said elsewhere");
        // The same listing without the bad line names its base as before.
        let clean = RefListing::parse(b"refs/remotes/origin/main\0\0\0\0\n".as_slice());
        assert_eq!(clean.gaps.len(), 0);
        assert_eq!(clean.base().as_deref(), Some("refs/remotes/origin/main"));
    }

    /// WP-08B WI-6b (review round 2, blocking): find() must not empty
    /// refs.gaps before refs.base() reads it — with the gaps moved away,
    /// the guard is disarmed, the base falls back to origin/main, and the
    /// worktree is marked finished against the wrong default branch with a
    /// removal suggestion. Appending the gaps away instead of cloning
    /// them makes this go red.
    #[test]
    fn a_gapped_ref_listing_never_marks_a_worktree_finished_against_a_fallback_base() {
        // w1 tracks origin/w1 (still there, not the base); the listing
        // carries an unrepresentable origin/HEAD target line.
        let for_each_ref = b"refs/heads/w1\0refs/remotes/origin/w1\0\0\0\n\
             refs/remotes/origin/w1\0\0\0\0\n\
             refs/remotes/origin/main\0\0\0\0\n\
             refs/remotes/origin/HEAD\0\0\0refs/remotes/origin/bad\xffmain\n"
            .to_vec();
        let head = "1".repeat(40);
        let (_temp, here, _w1, runner) = found(
            head.as_bytes(),
            b"refs/heads/w1",
            &for_each_ref,
            b"", // rev-list: nothing lacking
        );
        let finished = find(&runner, &here, no_sessions);
        assert!(
            finished.worktrees.is_empty(),
            "a gapped listing must not mark a worktree finished against a fallback base: {:?}",
            finished.worktrees
        );
        let warning = finished.warning().expect("the gap is said");
        assert!(warning.contains("not UTF-8"), "{warning}");
    }

    #[test]
    fn the_porcelain_listing_names_each_worktree_and_its_state() {
        let bytes = b"worktree /r\0HEAD aaa\0branch refs/heads/main\0\0\
            worktree /w/a b\0HEAD bbb\0detached\0\0\
            worktree /w/c\0HEAD ccc\0branch refs/heads/c\0locked\0\0\
            worktree /w/d\0HEAD ddd\0branch refs/heads/d\0prunable gitdir file points to non-existent location\0\0";
        let listed = parse_worktree_list(bytes);
        assert_eq!(listed.len(), 4);
        assert_eq!(listed[0].branch.as_deref(), Some("refs/heads/main"));
        assert_eq!(listed[1].path, PathBuf::from("/w/a b"));
        assert_eq!(listed[1].head.as_deref(), Some("bbb"));
        assert_eq!(listed[1].branch, None);
        assert!(listed[2].locked && !listed[2].prunable);
        assert!(listed[3].prunable && !listed[3].locked);
    }

    #[test]
    fn only_a_gone_upstream_counts_as_gone() {
        let refs = RefListing::parse(
            "refs/heads/a\0refs/remotes/origin/a\0[gone]\0\n\
             refs/heads/b\0refs/remotes/origin/b\0[ahead 1]\0\n\
             refs/heads/c\0\0\0\n\
             refs/heads/d\0refs/remotes/origin/main\0\0\n",
        );
        assert_eq!(
            refs.gone_upstream("refs/heads/a").as_deref(),
            Some("origin/a")
        );
        for branch in [
            "refs/heads/b",
            "refs/heads/c",
            "refs/heads/d",
            "refs/heads/x",
        ] {
            assert_eq!(refs.gone_upstream(branch), None, "{branch}");
        }
        // Only `b` has an upstream of its own still there: `a`'s is gone,
        // `c` has none, and `d` tracks the default branch itself.
        let base = "refs/remotes/origin/main";
        let own: Vec<&str> = [
            "refs/heads/a",
            "refs/heads/b",
            "refs/heads/c",
            "refs/heads/d",
        ]
        .into_iter()
        .filter(|branch| refs.has_own_upstream(branch, base))
        .collect();
        assert_eq!(own, ["refs/heads/b"]);
    }

    #[test]
    fn the_base_is_origin_head_then_the_remote_default_branch() {
        let with_head = RefListing::parse(
            "refs/remotes/origin/HEAD\0\0\0refs/remotes/origin/trunk\n\
             refs/remotes/origin/main\0\0\0\n",
        );
        assert_eq!(
            with_head.base().as_deref(),
            Some("refs/remotes/origin/trunk")
        );
        let without = RefListing::parse("refs/remotes/origin/master\0\0\0\n");
        assert_eq!(
            without.base().as_deref(),
            Some("refs/remotes/origin/master")
        );
        // A local branch is never the base: it may be behind.
        assert_eq!(RefListing::parse("refs/heads/main\0\0\0\n").base(), None);
    }

    #[test]
    fn a_path_is_quoted_only_when_the_shell_would_split_or_expand_it() {
        assert_eq!(shell_word("/w/plain-name_1.2"), "/w/plain-name_1.2");
        assert_eq!(shell_word("/w/a b"), "'/w/a b'");
        assert_eq!(shell_word("/w/it's"), r"'/w/it'\''s'");
        assert_eq!(shell_word("/w/$HOME"), "'/w/$HOME'");
    }

    #[test]
    fn the_packet_line_is_there_only_when_there_is_something_to_remove() {
        assert_eq!(packet_line(&[]), None);
        let one = FinishedWorktree {
            path: PathBuf::from("/w/a"),
            branch: "docs/setup".into(),
            reason: Reason::InBase,
            against: "origin/main".into(),
        };
        assert_eq!(
            packet_line(&[one]).as_deref(),
            Some("- finished worktrees: 1 elsewhere (`toimija sessions` lists them)")
        );
    }

    /// A runner whose git answers are raw bytes, for the WI-6b non-UTF-8
    /// fixtures a `&str` literal cannot carry. Answers the four commands
    /// [`find`] asks; anything else exits 1.
    struct FindRunner {
        worktree_list: Vec<u8>,
        for_each_ref: Vec<u8>,
        rev_list: Vec<u8>,
        status: Vec<u8>,
    }

    impl FindRunner {
        /// Porcelain v2 `-z` with only branch headers: nothing uncommitted.
        fn clean_status() -> Vec<u8> {
            b"# branch.oid aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\0# branch.head w1\0".to_vec()
        }
    }

    impl CommandRunner for FindRunner {
        fn run(
            &self,
            _cwd: &Path,
            program: &str,
            args: &[&str],
        ) -> std::io::Result<crate::command::CommandOutput> {
            assert_eq!(program, "git");
            let stdout = if args.first().copied() == Some("worktree") {
                self.worktree_list.clone()
            } else if args.first().copied() == Some("for-each-ref") {
                self.for_each_ref.clone()
            } else if args.first().copied() == Some("rev-list") {
                self.rev_list.clone()
            } else if args.contains(&"status") {
                self.status.clone()
            } else {
                return Ok(crate::command::CommandOutput {
                    status: 1,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            };
            Ok(crate::command::CommandOutput {
                status: 0,
                stdout,
                stderr: Vec::new(),
            })
        }
    }

    fn no_sessions() -> crate::sessions::Held {
        crate::sessions::Held {
            paths: Vec::new(),
            scopes: Vec::new(),
            unknown: None,
        }
    }

    /// The repository [`find`] looks at, with a runner whose git answers
    /// are raw bytes: a main worktree, a common git dir with one linked
    /// worktree on disk, and a `worktree list` naming both. `head` and
    /// `branch` are the linked worktree's raw HEAD and branch bytes;
    /// `for_each_ref` and `rev_list` answer those commands and `status`
    /// always answers clean. Returns the tempdir (kept alive so the paths
    /// stay), the worktree `find` starts from, the linked worktree's path,
    /// and the runner.
    fn found(
        head: &[u8],
        branch: &[u8],
        for_each_ref: &[u8],
        rev_list: &[u8],
    ) -> (tempfile::TempDir, Worktree, PathBuf, FindRunner) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let common = temp.path().join("common");
        let w1 = temp.path().join("w1");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(common.join("worktrees").join("w1")).unwrap();
        fs::create_dir_all(&w1).unwrap();
        let here = Worktree {
            root: root.clone(),
            git_dir: None,
            absolute_git_dir: Some(root.join(".git")),
            common_dir: Some(common),
            shallow: None,
        };
        let mut worktree_list = format!(
            "worktree {}\0HEAD {}\0branch refs/heads/main\0\0worktree {}\0HEAD ",
            root.display(),
            "0".repeat(40),
            w1.display()
        )
        .into_bytes();
        worktree_list.extend_from_slice(head);
        worktree_list.extend_from_slice(b"\0branch ");
        worktree_list.extend_from_slice(branch);
        worktree_list.extend_from_slice(b"\0\0");
        let runner = FindRunner {
            worktree_list,
            for_each_ref: for_each_ref.to_vec(),
            rev_list: rev_list.to_vec(),
            status: FindRunner::clean_status(),
        };
        (temp, here, w1, runner)
    }

    /// WP-08B FS-005 / WI-6b: a for-each-ref line that is not UTF-8 is a
    /// said gap and left out; lossily decoded its refname could alias the
    /// worktree's branch and list a worktree that is not finished.
    #[test]
    fn a_non_utf8_for_each_ref_line_is_a_said_gap_and_never_aliases_a_branch() {
        let head = "1".repeat(40);
        // The branch holds a U+FFFD; the ref row below decodes lossily to
        // exactly that branch name.
        let branch = "refs/heads/w1\u{FFFD}";
        let for_each_ref = b"refs/heads/w1\xff\0refs/remotes/origin/w1\0[gone]\0\n";
        let (_temp, here, _w1, runner) =
            found(head.as_bytes(), branch.as_bytes(), for_each_ref, b"");
        let finished = find(&runner, &here, no_sessions);
        assert!(finished.worktrees.is_empty(), "{:?}", finished.worktrees);
        let warning = finished.warning().expect("the gap is said");
        assert!(warning.contains("refname"), "{warning}");
        assert!(warning.contains("not UTF-8"), "{warning}");
    }

    /// WP-08B FS-005 / WI-6b: `RefListing::parse` decodes every field
    /// strictly; a line with an unrepresentable field is a said gap and
    /// left out, and the well-formed rows still parse.
    #[test]
    fn a_ref_listing_line_that_cannot_be_represented_is_a_said_gap_and_left_out() {
        let refs = RefListing::parse(
            b"refs/heads/good\0refs/remotes/origin/good\0[gone]\0\n\
              refs/heads/bad\xffname\0refs/remotes/origin/bad\0[gone]\0\n\
              refs/heads/badup\0refs/remotes/origin/bad\xffup\0\0\n",
        );
        assert_eq!(refs.rows.len(), 1, "{:?}", refs.rows);
        assert_eq!(refs.gaps.len(), 2, "{:?}", refs.gaps);
        assert!(
            refs.gaps.iter().any(|gap| gap.contains("refname")),
            "{:?}",
            refs.gaps
        );
        assert!(
            refs.gaps.iter().any(|gap| gap.contains("upstream")),
            "{:?}",
            refs.gaps
        );
        assert_eq!(
            refs.gone_upstream("refs/heads/good").as_deref(),
            Some("origin/good")
        );
    }

    /// WP-08B FS-005 / WI-6b: a rev-list line that is not UTF-8 is a said
    /// gap and left out of `lacking`; lossily decoded it could alias the
    /// worktree's HEAD and hide a worktree that is finished.
    #[test]
    fn a_non_utf8_rev_list_line_is_a_said_gap_and_never_aliases_a_head() {
        // The HEAD holds a U+FFFD; the rev-list line below decodes lossily
        // to exactly that head.
        let head = "qq\u{FFFD}qq";
        let for_each_ref = b"refs/heads/w1\0refs/remotes/origin/w1\0[ahead 1]\0\n\
            refs/remotes/origin/HEAD\0\0\0refs/remotes/origin/main\n";
        let (_temp, here, w1, runner) = found(
            head.as_bytes(),
            b"refs/heads/w1",
            for_each_ref,
            b"qq\xffqq\n",
        );
        let finished = find(&runner, &here, no_sessions);
        assert_eq!(finished.worktrees.len(), 1, "{:?}", finished.worktrees);
        assert_eq!(finished.worktrees[0].path, w1);
        assert_eq!(finished.worktrees[0].branch, "w1");
        assert_eq!(finished.worktrees[0].reason, Reason::InBase);
        assert_eq!(finished.worktrees[0].against, "origin/main");
        let warning = finished.warning().expect("the gap is said");
        assert!(warning.contains("rev-list"), "{warning}");
        assert!(warning.contains("not UTF-8"), "{warning}");
    }

    /// WP-08B FS-005 / WI-6b: a worktree whose HEAD cannot be represented
    /// is excluded — and the exclusion is said, not silent.
    #[test]
    fn a_worktree_whose_head_cannot_be_represented_is_excluded_and_said() {
        let for_each_ref = b"refs/heads/w1\0refs/remotes/origin/w1\0[gone]\0\n";
        let (_temp, here, _w1, runner) = found(b"bad\xffhead", b"refs/heads/w1", for_each_ref, b"");
        let finished = find(&runner, &here, no_sessions);
        assert!(finished.worktrees.is_empty(), "{:?}", finished.worktrees);
        let warning = finished.warning().expect("the exclusion is said");
        assert!(warning.contains("HEAD"), "{warning}");
        assert!(warning.contains("not UTF-8"), "{warning}");
    }

    /// WP-08B FS-005 / WI-6b: `parse_worktree_list` decodes HEAD and branch
    /// strictly; one that cannot be represented stays `None` and is said in
    /// the entry's gaps, never lossy.
    #[test]
    fn a_worktree_list_head_or_branch_that_cannot_be_represented_stays_none_and_is_said() {
        let listed = parse_worktree_list(
            b"worktree /w\0HEAD bad\xffhead\0branch refs/heads/bad\xffbranch\0\0\
              worktree /ok\0HEAD aaa\0branch refs/heads/ok\0\0",
        );
        assert_eq!(listed.len(), 2);
        let bad = &listed[0];
        assert_eq!(bad.head, None);
        assert_eq!(bad.branch, None);
        assert_eq!(bad.gaps.len(), 2, "{:?}", bad.gaps);
        assert!(
            bad.gaps.iter().any(|gap| gap.contains("HEAD")),
            "{:?}",
            bad.gaps
        );
        assert!(
            bad.gaps.iter().any(|gap| gap.contains("branch")),
            "{:?}",
            bad.gaps
        );
        let ok = &listed[1];
        assert_eq!(ok.head.as_deref(), Some("aaa"));
        assert_eq!(ok.branch.as_deref(), Some("refs/heads/ok"));
        assert!(ok.gaps.is_empty(), "{:?}", ok.gaps);
    }
}
