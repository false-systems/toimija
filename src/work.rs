//! A work is its branch.
//!
//! A clone keeps one handover per work in its common git dir, at
//! `<common>/.toimija/handovers/<branch>.json`: every worktree of the clone
//! reads the same one, and removing a worktree keeps it. A detached HEAD is
//! no work, so it has no handover.
//!
//! The clone's working copies are read from the files in its common git dir:
//! the main one is the folder that holds a `.git` common dir, and each linked
//! worktree is named by `<common>/worktrees/<name>/gitdir`. The branch each
//! has checked out is read from its `HEAD` file. Files answer everything
//! except one question: whether a branch's commits are already in the default
//! branch. That is one `git for-each-ref` per clone with a work, and one
//! `git config` read, one `git cat-file` plus one `git rev-list` where a
//! handover's branch was deleted, so a note on a merged
//! branch is never shown as open work and never hides work that is.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::command::CommandRunner;

/// Where a clone keeps its handovers, relative to its common git dir.
pub const HANDOVERS_DIR: &str = ".toimija/handovers";

/// How many works a packet shows; the rest are counted.
pub const SHOWN: usize = 3;

/// What the last agent on a work left for the next one (`toimija handover`),
/// shown in the packet of every worktree that has the work checked out. A
/// note, never a claim on work. It needs no session: an agent started any
/// way can write one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handover {
    /// Unix seconds it was written.
    pub written_at: u64,
    /// The session that wrote it, when its agent ran under `toimija run`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The work, and HEAD when it was written, so a reader can see how far
    /// the work has moved since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// What is not done, and where to pick it up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unfinished: Option<String>,
    /// What the next agent should know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    /// What caught the agent out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surprised: Option<String>,
}

impl Handover {
    /// The first line it says, for a listing of works.
    pub fn first_line(&self) -> String {
        [&self.unfinished, &self.next, &self.surprised]
            .into_iter()
            .flatten()
            .flat_map(|text| text.lines())
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .to_string()
    }
}

/// Where the handover of `branch` lives in the clone whose common git dir is
/// `common`. The branch is one file name: every byte but lowercase ASCII
/// letters, digits, `_`, `-` and a `.` that does not lead is written `%XX`,
/// so the name holds no `/`, never starts with a dot, and two branches that
/// differ only in case get names that differ on a disk that folds case too.
pub fn handover_path(common: &Path, branch: &str) -> PathBuf {
    let mut name = String::new();
    for (at, byte) in branch.bytes().enumerate() {
        let plain = byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || byte == b'_'
            || byte == b'-'
            || (byte == b'.' && at > 0);
        if plain {
            name.push(char::from(byte));
        } else {
            write!(name, "%{byte:02X}").expect("writing to a String");
        }
    }
    common.join(HANDOVERS_DIR).join(format!("{name}.json"))
}

/// The branch a handover file is named for, or `None` for a name
/// [`handover_path`] does not write.
fn branch_of(file_name: &str) -> Option<String> {
    let encoded = file_name.strip_suffix(".json")?;
    let mut bytes = Vec::new();
    let mut rest = encoded.bytes();
    while let Some(byte) = rest.next() {
        if byte == b'%' {
            let high = char::from(rest.next()?).to_digit(16)?;
            let low = char::from(rest.next()?).to_digit(16)?;
            bytes.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    let branch = String::from_utf8(bytes).ok()?;
    (!branch.is_empty()).then_some(branch)
}

/// Write `handover` as its work's, replacing the one before it. The work is
/// `handover.branch`; one without a branch is refused.
pub fn write_handover(common: &Path, handover: &Handover) -> Result<()> {
    let branch = handover
        .branch
        .as_deref()
        .context("a handover belongs to a work, and this one names no branch")?;
    let path = handover_path(common, branch);
    let dir = path
        .parent()
        .expect("a handover sits in the handovers folder");
    crate::owned::ensure_dir(common, dir)?;
    let json = serde_json::to_string_pretty(handover)?;
    crate::owned::replace(common, &path, format!("{json}\n").as_bytes())
        .context("failed to write the handover")
}

/// The handover of `branch`, if any. One that exists and cannot be read is
/// warned about and left out, never fatal: a packet is still built, and only
/// a missing file is quiet.
pub fn read_handover(common: &Path, branch: &str) -> Option<Handover> {
    let path = handover_path(common, branch);
    match look_handover(common, branch) {
        HandoverLook::Read(handover) => Some(handover),
        // WP-08B TOI-002: a handover whose content names another work is
        // said, not silently filtered out of this branch's reading.
        HandoverLook::Mismatch(named) => {
            warn!(
                event = "toimija.handover.branch_mismatch",
                path = %path.display(),
                file_branch = %branch,
                named = %named
            );
            None
        }
        HandoverLook::Unreadable(error) => {
            warn!(event = "toimija.handover.unreadable", path = %path.display(), error = %error);
            None
        }
        HandoverLook::Missing => None,
    }
}

/// What looking up a branch's handover found, keeping the reason one that
/// exists was not shown (WP-08B TOI-002: a caller must not call an
/// unreadable or mismatched handover "no handover").
#[derive(Debug)]
pub enum HandoverLook {
    /// No handover file for the branch.
    Missing,
    /// A file exists but could not be read or parsed.
    Unreadable(String),
    /// The file's content names this work instead of the branch's.
    Mismatch(String),
    Read(Handover),
}

/// Look up `branch`'s handover, keeping the reason it was not shown.
pub fn look_handover(common: &Path, branch: &str) -> HandoverLook {
    let path = handover_path(common, branch);
    match read_handover_at(&path) {
        Ok(None) => HandoverLook::Missing,
        Ok(Some(handover)) => match handover.branch.as_deref() {
            // Only the branch the handover says it is for is shown it.
            Some(named) if named == branch => HandoverLook::Read(handover),
            other => HandoverLook::Mismatch(other.unwrap_or("none").to_string()),
        },
        Err(reason) => HandoverLook::Unreadable(reason),
    }
}

fn read_handover_at(path: &Path) -> std::result::Result<Option<Handover>, String> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    serde_json::from_str(&raw)
        .map(Some)
        .map_err(|error| format!("malformed JSON: {error}"))
}

/// Every handover the clone keeps, each with its work, and what could not be
/// read, each with its reason.
pub fn handovers(common: &Path) -> (Vec<(String, Handover)>, Vec<String>) {
    let dir = common.join(HANDOVERS_DIR);
    let mut found = Vec::new();
    let mut unreadable = Vec::new();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (found, unreadable),
        Err(error) => {
            unreadable.push(format!("{}: {error}", dir.display()));
            return (found, unreadable);
        }
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(branch) = name.to_str().and_then(branch_of) else {
            // WP-08B FS-005 (ratified 2026-12-27): a handover file whose
            // name cannot be read as a work is said, never silently
            // skipped — where a name cannot be represented it is a gap.
            unreadable.push(format!(
                "{}: the file name is not a work this view can name",
                crate::path_codec::display(&entry.path())
            ));
            continue;
        };
        match read_handover_at(&entry.path()) {
            Ok(Some(handover)) => {
                // WP-08B TOI-002: a handover whose content names another work
                // than its file (or none) is a said mismatch gap — never
                // listed under the wrong branch.
                match handover.branch.as_deref() {
                    Some(named) if named == branch => found.push((branch.to_string(), handover)),
                    other => unreadable.push(format!(
                        "{}: the handover names work {} but its file is {}'s",
                        // The path is hand-named input too: displayed escaped,
                        // so a filename carrying a newline or escape cannot
                        // forge the reason (review round 3, look).
                        crate::path_codec::display(&entry.path()),
                        // Both names are hand-writable or hand-named input:
                        // escaped, so neither can forge a line or emit a raw
                        // escape into the reason (review rounds 1 and 2).
                        crate::path_codec::escape_text(other.unwrap_or("none")),
                        crate::path_codec::escape_text(&branch)
                    )),
                }
            }
            Ok(None) => {}
            Err(reason) => unreadable.push(format!("{}: {reason}", entry.path().display())),
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    unreadable.sort();
    (found, unreadable)
}

/// The clone's handovers, as `toimija handovers` reports them: each with its
/// work (branch) and the first line it says, and what could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandoversReport {
    pub schema: &'static str,
    pub handovers: Vec<HandoverEntry>,
    pub unreadable: Vec<String>,
}

/// One handover, named by its work. The branch is the one the handover file
/// is named for, always present; the `Handover`'s own `branch` field is read
/// out separately, so a consumer never has to reconcile two names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandoverEntry {
    pub branch: String,
    pub written_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unfinished: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surprised: Option<String>,
    pub first_line: String,
}

/// Every handover the clone keeps, as a report. `common` is the clone's
/// common git dir. Read-only; the caller is responsible for naming the clone.
pub fn handovers_report(common: &Path) -> HandoversReport {
    let (handovers, unreadable) = handovers(common);
    let handovers = handovers
        .into_iter()
        .map(|(branch, handover)| {
            let first_line = handover.first_line();
            HandoverEntry {
                branch,
                written_at: handover.written_at,
                session: handover.session,
                head: handover.head,
                unfinished: handover.unfinished,
                next: handover.next,
                surprised: handover.surprised,
                first_line,
            }
        })
        .collect();
    HandoversReport {
        schema: "toimija-handovers.v1",
        handovers,
        unreadable,
    }
}

/// One working copy of a clone: its folder and the branch checked out there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    pub dir: PathBuf,
    /// The branch `HEAD` names; `None` when it is detached or cannot be read.
    pub branch: Option<String>,
}

/// The git dir of the working copy at `dir`, from files: `.git` when it is a
/// folder, else where the `gitdir:` line of the `.git` file points.
pub fn git_dir_of(dir: &Path) -> Option<PathBuf> {
    let dot_git = dir.join(".git");
    let metadata = fs::metadata(&dot_git).ok()?;
    if metadata.is_dir() {
        return Some(dot_git);
    }
    let text = fs::read_to_string(&dot_git).ok()?;
    let target = text
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:"))
        .map(str::trim)
        .filter(|target| !target.is_empty())?;
    Some(dir.join(target))
}

/// The common git dir of a working copy's own git dir: where its `commondir`
/// file says, else the git dir itself. Git writes `commondir` relative
/// (`../..`), so the path is resolved: a main working copy is named by the
/// common dir's own name, `.git`.
pub fn common_dir_of(git_dir: &Path) -> PathBuf {
    let common = match fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) => git_dir.join(text.trim()),
        Err(_) => git_dir.to_path_buf(),
    };
    fs::canonicalize(&common).unwrap_or(common)
}

/// The branch the `HEAD` file of `git_dir` names. `None` for a detached
/// HEAD, and for one that cannot be read or names no branch.
pub fn branch_at(git_dir: &Path) -> Option<String> {
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    head.trim()
        .strip_prefix("ref:")
        .map(str::trim)
        .and_then(|reference| reference.strip_prefix("refs/heads/"))
        // A reftable repository keeps this placeholder in the file.
        .filter(|name| !name.is_empty() && *name != ".invalid")
        .map(str::to_string)
}

/// The working copies of the clone whose common git dir is `common`: the
/// main one when the clone has one, then each linked worktree whose folder is
/// there, by folder. Read from files. A worktree whose folder is gone is no
/// working copy; one the common git dir names but whose entry or folder
/// cannot be read is a gap, said in the second list, never a quiet absence.
pub fn checkouts(common: &Path) -> (Vec<Checkout>, Vec<String>) {
    // `.git/worktrees/x/../..` is `.git`: resolved, its name says so.
    let resolved = fs::canonicalize(common).ok();
    let common = resolved.as_deref().unwrap_or(common);
    let mut copies = Vec::new();
    let mut gaps = Vec::new();
    if common.file_name().is_some_and(|name| name == ".git")
        && let Some(main) = common.parent()
    {
        copies.push(Checkout {
            dir: main.to_path_buf(),
            branch: branch_at(common),
        });
    }
    let folder = common.join("worktrees");
    let linked = match fs::read_dir(&folder) {
        Ok(linked) => linked,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (copies, gaps),
        Err(error) => {
            gaps.push(format!("{} ({error})", folder.display()));
            return (copies, gaps);
        }
    };
    let mut rest = Vec::new();
    for entry in linked {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                gaps.push(format!("{} ({error})", folder.display()));
                continue;
            }
        };
        // `gitdir` names the `.git` file inside the worktree's folder, as an
        // absolute path or one relative to this folder.
        let gitdir = entry.path().join("gitdir");
        let named = match fs::read_to_string(&gitdir) {
            Ok(named) => named,
            // An entry with no `gitdir` names no worktree.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                gaps.push(format!("{} ({error})", gitdir.display()));
                continue;
            }
        };
        let dot_git = entry.path().join(named.trim());
        let Some(dir) = dot_git.parent() else {
            gaps.push(format!("{} (names no folder)", gitdir.display()));
            continue;
        };
        match fs::metadata(dir) {
            Ok(found) if found.is_dir() => {}
            // Its folder is gone: nothing works there.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(_) => {
                gaps.push(format!("{} (not a folder)", dir.display()));
                continue;
            }
            Err(error) => {
                gaps.push(format!("{} ({error})", dir.display()));
                continue;
            }
        }
        rest.push(Checkout {
            dir: dir.to_path_buf(),
            branch: branch_at(&entry.path()),
        });
    }
    rest.sort_by(|a, b| a.dir.cmp(&b.dir));
    gaps.sort();
    copies.extend(rest);
    (copies, gaps)
}

/// Whether the clone whose common git dir is `common` has a main working
/// copy that `common` cannot name: a git dir kept apart under another name
/// than `.git` (`git clone --separate-git-dir`) that is not bare. Read from
/// its `config` file.
pub fn main_copy_unnamed(common: &Path) -> bool {
    let resolved = fs::canonicalize(common).ok();
    let common = resolved.as_deref().unwrap_or(common);
    if common.file_name().is_some_and(|name| name == ".git") {
        return false;
    }
    let config = fs::read_to_string(common.join("config")).unwrap_or_default();
    let bare = config.lines().any(|line| {
        let line: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        line.eq_ignore_ascii_case("bare=true")
    });
    !bare
}

/// A session on a work, as a listing of works names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkSession {
    pub id: String,
    pub agent: String,
    /// `live` or `stale`.
    pub liveness: String,
    pub intent: Option<String>,
    /// The paths it declared it expects to touch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope: Vec<String>,
    /// Unix seconds its `run` last stamped its marker.
    pub seen_at: u64,
}

/// The handover of a work, as a listing of works names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkHandover {
    pub written_at: u64,
    pub first_line: String,
}

/// How a work stands against the clone's default branch: every commit
/// reachable from its tip is reachable from the base too. Not "landed": this
/// is reachability, not a gate's verdict, and a branch with no commits of its
/// own is in base for the same reason a merged one is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InBase {
    /// The default branch compared against, short (`origin/main`).
    pub base: String,
    /// The branch's tip; for a branch deleted from this clone, the head its
    /// handover recorded.
    pub tip: String,
}

/// A work with a handover or an open session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    /// The branch; `None` for sessions in a worktree whose HEAD names no
    /// branch.
    pub branch: Option<String>,
    /// The newest of when its handover was written and when its sessions
    /// were last seen, in Unix seconds.
    pub at: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<WorkSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<WorkHandover>,
    /// The branch is gone from the clone (`git branch -D`) and only its
    /// handover is left: kept, never shown as a branch still there. Set only
    /// where the clone's ref files say so; absent where they cannot.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub branch_deleted: bool,
    /// Nothing the default branch lacks: the work's commits are all in it.
    /// A session, when one is on the branch, still makes the work open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_base: Option<InBase>,
}

/// What one `git for-each-ref` said of the clone's local branches, and the
/// gaps that kept it from saying.
#[derive(Debug, Clone, Default)]
pub struct BaseReport {
    base: Option<String>,
    in_base: BTreeMap<String, String>,
    gaps: Vec<String>,
}

impl BaseReport {
    /// How `branch` stands, when it is known to be in base.
    pub fn get(&self, branch: &str) -> Option<InBase> {
        let base = self.base.as_ref()?;
        let tip = self.in_base.get(branch)?;
        Some(InBase {
            base: base.clone(),
            tip: tip.clone(),
        })
    }

    /// What could not be read, each with its reason.
    pub fn gaps(&self) -> &[String] {
        &self.gaps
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

/// `line` with the ASCII whitespace `str::trim` removes taken off both ends.
fn trim_ascii(mut line: &[u8]) -> &[u8] {
    while line.first().is_some_and(u8::is_ascii_whitespace) {
        line = &line[1..];
    }
    while line.last().is_some_and(u8::is_ascii_whitespace) {
        line = &line[..line.len() - 1];
    }
    line
}

/// The branches of the clone whose commits the default branch already has,
/// asked in one `git for-each-ref`. A branch gone from the clone keeps only
/// the head its handover recorded: one `git cat-file` names the heads still
/// in the object store and one `git rev-list` answers them all. Failures and
/// lost heads are gaps, never a quiet "not in base": nothing is claimed.
pub fn base_report(
    runner: &dyn CommandRunner,
    dir: &Path,
    common: &Path,
    base: &DefaultBranch,
    handovers: &[(String, Handover)],
) -> BaseReport {
    let mut report = BaseReport {
        base: Some(base.name.clone()),
        ..BaseReport::default()
    };
    // The full ref, never a short name a tag called `main` could shadow.
    let merged = format!("--merged={}", base.full);
    match runner.run(
        dir,
        "git",
        &[
            "for-each-ref",
            &merged,
            "--format=%(refname)%00%(objectname)",
            "refs/heads",
        ],
    ) {
        Ok(output) if output.status == 0 => {
            // WP-08B FS-005 / WI-6b: the refname and oid become map keys
            // compared against handover branch names — identities, decoded
            // strictly, never lossily. A line that cannot be represented is
            // a said gap and skipped, never a lossy key that could alias
            // another branch into it.
            for line in byte_lines(&output.stdout) {
                let mut fields = line.split(|byte| *byte == 0);
                let (Some(refname), Some(oid)) = (fields.next(), fields.next()) else {
                    continue;
                };
                let Some(branch) = refname.strip_prefix(b"refs/heads/") else {
                    continue;
                };
                let branch = match crate::git::strict_name(branch, "branch name") {
                    Ok(branch) => branch,
                    Err(reason) => {
                        report.gaps.push(format!("git for-each-ref: {reason}"));
                        continue;
                    }
                };
                let oid = match crate::git::strict_name(oid, "object name") {
                    Ok(oid) => oid,
                    Err(reason) => {
                        report.gaps.push(format!("git for-each-ref: {reason}"));
                        continue;
                    }
                };
                report.in_base.insert(branch, oid);
            }
        }
        Ok(output) => report.gaps.push(format!(
            "git for-each-ref: {}",
            // Display-only: stderr text in a warning, never an identity.
            output.stderr_lossy().trim()
        )),
        Err(error) => report.gaps.push(format!("git for-each-ref: {error}")),
    }

    // A branch whose local ref is gone has only its handover's recorded head
    // to ask about: all of them in one `rev-list`, never one process per
    // branch. A branch whose ref cannot be looked up is not claimed either
    // way, and a `rev-list` that fails is a gap, never a quiet "open".
    let branches: Vec<&str> = handovers
        .iter()
        .map(|(branch, _)| branch.as_str())
        .collect();
    let present = branches_present(common, &branches);
    // A clone whose refs cannot be read (a reftable store) cannot even say
    // whether a branch still exists: that is a gap, not a quiet "open".
    for ((branch, _), present) in handovers.iter().zip(&present) {
        if present.is_none() && !report.in_base.contains_key(branch) {
            report.gaps.push(format!(
                "cannot say whether {branch} still exists: the clone's refs cannot be read"
            ));
        }
    }
    let gone: Vec<(&str, &str)> = handovers
        .iter()
        .zip(present)
        .filter(|((branch, _), present)| {
            *present == Some(false) && !report.in_base.contains_key(branch)
        })
        .filter_map(|((branch, handover), _)| {
            handover
                .head
                .as_deref()
                .filter(|head| !head.is_empty())
                .map(|head| (branch.as_str(), head))
        })
        .collect();
    if !gone.is_empty() {
        // Whether this clone could fetch an object the lookup would miss is
        // asked tri-state: a check that itself fails must not read as "full
        // clone" — in a partial clone the lookup below could attempt a lazy
        // fetch, a network call Toimija refuses to make (owner ruling
        // 2026-12-29, "fold in now"). A refusal says its reason; nothing is
        // claimed either way.
        let asked = partial_clone_asked(runner, dir);
        if asked == Ok(true) {
            // A partial clone may fetch a missing object, which is a network
            // call Toimija refuses to make. Nothing is claimed either way.
            for (branch, head) in gone {
                report.gaps.push(format!(
                    "the recorded head of {branch} ({head}) is not looked up: a partial clone \
                     could fetch it"
                ));
            }
        } else if let Err(reason) = &asked {
            // The check itself could not answer, so the clone may be
            // partial: the lookup is refused exactly as above, with the
            // reason said — never a quiet lookup that could fetch, never a
            // claim.
            for &(branch, head) in &gone {
                report.gaps.push(format!(
                    "the recorded head of {branch} ({head}) is not looked up: {reason}"
                ));
            }
        } else {
            // A recorded head may be gone from the object store (a pruned
            // commit). One `cat-file` names the heads that are still there, so
            // the one `rev-list` can never be failed by a single loss: every
            // lost head is a gap, never a quiet "open".
            let input: String = gone.iter().map(|(_, head)| format!("{head}\n")).collect();
            let looked_up = match runner.run_with_stdin(
                dir,
                "git",
                &["cat-file", "--batch-check=%(objectname)"],
                input.as_bytes(),
            ) {
                Ok(output) if output.status == 0 => {
                    let mut present = std::collections::BTreeSet::new();
                    let mut missing = std::collections::BTreeSet::new();
                    // WP-08B FS-005 / WI-6b: these oids are passed back to
                    // git as rev-list arguments and compared against the
                    // recorded heads — identities, decoded strictly. A line
                    // that cannot be represented is a said gap and left out
                    // of both sets, never a lossy oid.
                    for line in byte_lines(&output.stdout) {
                        let line = trim_ascii(line);
                        if line.is_empty() {
                            continue;
                        }
                        let (head, gone) = match line.strip_suffix(b" missing") {
                            Some(head) => (head, true),
                            None => (line, false),
                        };
                        match crate::git::strict_name(head, "cat-file object name") {
                            Ok(head) => {
                                if gone {
                                    missing.insert(head);
                                } else {
                                    present.insert(head);
                                }
                            }
                            Err(reason) => {
                                report.gaps.push(format!("git cat-file: {reason}"));
                            }
                        }
                    }
                    Some((present, missing))
                }
                Ok(output) => {
                    report.gaps.push(format!(
                        "git cat-file: {}",
                        // Display-only: stderr text in a warning, never an identity.
                        output.stderr_lossy().trim()
                    ));
                    None
                }
                Err(error) => {
                    report.gaps.push(format!("git cat-file: {error}"));
                    None
                }
            };
            if let Some((present, missing)) = looked_up {
                let mut lacking = std::collections::BTreeSet::new();
                let mut answered = present.is_empty();
                if !present.is_empty() {
                    let mut args = vec!["rev-list"];
                    args.extend(present.iter().map(String::as_str));
                    args.push("--not");
                    args.push(&base.full);
                    match runner.run(dir, "git", &args) {
                        Ok(output) if output.status == 0 => {
                            answered = true;
                            // WP-08B FS-005 / WI-6b: these oids are compared
                            // against the recorded heads
                            // (`lacking.contains(head)`) — identities, decoded
                            // strictly. A line that cannot be represented is
                            // a said gap and left out; its bytes could never
                            // equal a UTF-8 head, so no answer changes.
                            for line in byte_lines(&output.stdout) {
                                let line = trim_ascii(line);
                                if line.is_empty() {
                                    continue;
                                }
                                match crate::git::strict_name(line, "rev-list object name") {
                                    Ok(oid) => {
                                        lacking.insert(oid);
                                    }
                                    Err(reason) => {
                                        report.gaps.push(format!("git rev-list: {reason}"));
                                    }
                                }
                            }
                        }
                        Ok(output) => report.gaps.push(format!(
                            "git rev-list: {}",
                            // Display-only: stderr text in a warning, never an identity.
                            output.stderr_lossy().trim()
                        )),
                        Err(error) => report.gaps.push(format!("git rev-list: {error}")),
                    }
                }
                for (branch, head) in gone {
                    if missing.contains(head) {
                        report.gaps.push(format!(
                            "the recorded head of {branch} ({head}) is gone from the object store"
                        ));
                    } else if !present.contains(head) {
                        report.gaps.push(format!(
                            "the recorded head of {branch} ({head}) could not be read"
                        ));
                    } else if answered && !lacking.contains(head) {
                        report.in_base.insert(branch.to_string(), head.to_string());
                    }
                }
            }
        }
    }
    report
}

/// The works of a clone with a handover or an open session: open work first,
/// newest first, then notes on branches already in base; at most [`SHOWN`]
/// shown and how many of each are left. The handovers are read once by the
/// caller, so a note that cannot be read is named once. The sessions are
/// those of `report`, a clone's ([`crate::sessions::clone_report`]), in any
/// of its worktrees; one opened outside any repository is on no work.
pub fn of_clone(
    report: &crate::sessions::SessionsReport,
    common: &Path,
    handovers: &[(String, Handover)],
    base: &BaseReport,
) -> (Vec<Work>, usize, usize) {
    let sessions: Vec<(Option<String>, WorkSession)> = report
        .sessions
        .iter()
        .chain(
            report
                .elsewhere
                .iter()
                .filter(|other| other.found == crate::sessions::Found::Worktree)
                .map(|other| &other.view),
        )
        .map(|view| (view.work.clone(), session_of(view)))
        .collect();
    let (mut shown, more_works, more_in_base) = works(handovers, &sessions, base);
    // A work no session is on and no working copy has checked out (an
    // unborn branch has no ref yet) may be one whose branch was deleted.
    let checked_out: Vec<String> = checkouts(common)
        .0
        .into_iter()
        .filter_map(|copy| copy.branch)
        .collect();
    let candidates: Vec<usize> = shown
        .iter()
        .enumerate()
        .filter(|(_, work)| {
            work.sessions.is_empty()
                && work
                    .branch
                    .as_deref()
                    .is_some_and(|branch| !checked_out.iter().any(|out| out == branch))
        })
        .map(|(at, _)| at)
        .collect();
    if !candidates.is_empty() {
        let branches: Vec<&str> = candidates
            .iter()
            .filter_map(|at| shown[*at].branch.as_deref())
            .collect();
        let present = branches_present(common, &branches);
        for (at, present) in candidates.into_iter().zip(present) {
            shown[at].branch_deleted = present == Some(false);
        }
    }
    (shown, more_works, more_in_base)
}

/// A `packed-refs` larger than this is not read: a branch it might hold is
/// then not known.
const PACKED_REFS_READ_CAP: u64 = 8 * 1024 * 1024;

/// Which of `branches` the clone whose common git dir is `common` has, in
/// their order, from its ref files: `Some(true)`, `Some(false)` where it is
/// gone, `None` where the files cannot say (a reftable store, a ref or
/// `packed-refs` that cannot be read, a `packed-refs` over
/// [`PACKED_REFS_READ_CAP`], or a name no branch can have). No git process.
///
/// Every loose ref is looked up before `packed-refs` is read, once: git
/// packs a ref by writing `packed-refs` before it removes the loose file,
/// so a ref packed meanwhile is found in one or the other, never read as
/// gone.
pub fn branches_present(common: &Path, branches: &[&str]) -> Vec<Option<bool>> {
    branches_present_with(common, branches, || {})
}

/// [`branches_present`], with `between` run after the loose refs are looked
/// up and before `packed-refs` is read: where a test packs refs.
fn branches_present_with(
    common: &Path,
    branches: &[&str],
    between: impl FnOnce(),
) -> Vec<Option<bool>> {
    if common.join("reftable").exists() {
        return vec![None; branches.len()];
    }
    let loose: Vec<Option<Option<bool>>> = branches
        .iter()
        .map(|branch| loose_ref(common, branch))
        .collect();
    if loose.iter().all(Option::is_some) {
        return loose.into_iter().flatten().collect();
    }
    between();
    let packed = packed_branches(common);
    loose
        .into_iter()
        .zip(branches)
        .map(|(settled, branch)| {
            settled.unwrap_or_else(|| packed.as_ref().map(|packed| packed.contains(*branch)))
        })
        .collect()
}

/// What the loose ref of `branch` settles: `Some(Some(true))` it is there,
/// `Some(None)` it cannot be looked up (or no branch can have that name),
/// `None` there is no loose ref, and `packed-refs` must say.
fn loose_ref(common: &Path, branch: &str) -> Option<Option<bool>> {
    use std::path::Component;
    if !Path::new(branch)
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Some(None);
    }
    match fs::metadata(common.join("refs/heads").join(branch)) {
        Ok(found) if found.is_file() => Some(Some(true)),
        // A folder of refs: other branches under this name, not this one.
        Ok(_) => None,
        // Only a lookup that says there is no such file says it is absent.
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            None
        }
        Err(_) => Some(None),
    }
}

/// The branches `packed-refs` names, read whole up to
/// [`PACKED_REFS_READ_CAP`]; none when there is no such file. `None` where
/// it cannot be read, is larger, or holds a line that is not as git writes
/// one (`<oid> <ref>`, `^<oid>` or a `#` comment): a damaged file says
/// nothing certain of any branch.
fn packed_branches(common: &Path) -> Option<std::collections::BTreeSet<String>> {
    Some(
        packed_refs(common)?
            .into_iter()
            .filter_map(|full| full.strip_prefix("refs/heads/").map(str::to_string))
            .collect(),
    )
}

/// Every full ref name `packed-refs` holds, read whole up to
/// [`PACKED_REFS_READ_CAP`]; none when there is no such file. `None` where it
/// cannot be read, is larger, or holds a line that is not as git writes one.
fn packed_refs(common: &Path) -> Option<std::collections::BTreeSet<String>> {
    use std::io::Read as _;
    let mut text = String::new();
    match fs::File::open(common.join("packed-refs")) {
        Ok(file) => {
            let read = file
                .take(PACKED_REFS_READ_CAP + 1)
                .read_to_string(&mut text)
                .ok()?;
            if read as u64 > PACKED_REFS_READ_CAP {
                return None;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let oid = |id: &str| matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit());
    let mut refs = std::collections::BTreeSet::new();
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        if let Some(peeled) = line.strip_prefix('^') {
            if !oid(peeled) {
                return None;
            }
            continue;
        }
        let (id, name) = line.split_once(' ')?;
        let well_formed = oid(id)
            && name.starts_with("refs/")
            && !name.chars().any(|c| c.is_whitespace() || c.is_control());
        if !well_formed {
            return None;
        }
        refs.insert(name.to_string());
    }
    Some(refs)
}

/// Whether the clone whose common git dir is `common` has the full ref
/// `full`: `Some(true)`, `Some(false)`, or `None` where the files cannot say
/// (a reftable store, a ref that cannot be read). Read from the reference's
/// file or the `packed` set `default_branch` read up front — passed in so
/// packed-refs is read once per call, not once per missing loose ref, and
/// a later read failure cannot go unreported (review round 2, look); no
/// git process.
pub fn ref_present(
    common: &Path,
    full: &str,
    packed: &Option<std::collections::BTreeSet<String>>,
) -> Option<bool> {
    use std::path::Component;
    if common.join("reftable").exists()
        || !full.starts_with("refs/")
        || !Path::new(full)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return None;
    }
    match fs::metadata(common.join(full)) {
        Ok(found) if found.is_file() => return Some(true),
        // A folder of refs: other refs under this name, not this one.
        Ok(_) => return None,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) => {}
        Err(_) => return None,
    }
    // None means packed-refs could not be read: the files cannot say,
    // and the gap was said where the set was read up front.
    packed.as_ref().map(|refs| refs.contains(full))
}

/// The clone's default branch: the name the packet shows and the full ref
/// the ancestry questions use, so a short name is never left to a tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultBranch {
    /// `origin/main` or `main`, for people.
    pub name: String,
    /// `refs/remotes/origin/main` or `refs/heads/main`, for git.
    pub full: String,
}

impl DefaultBranch {
    /// The branch part without its remote (`origin/feature/x` ->
    /// `feature/x`; `main` -> `main`).
    pub fn local_name(&self) -> &str {
        self.name
            .split_once('/')
            .map_or(self.name.as_str(), |(_, rest)| rest)
    }
}

/// Whether the clone fetches missing objects on demand (a promisor remote),
/// as git's own config says. One `git config` read, which follows includes
/// and normalizes the value and touches no object; asked only where a lookup
/// might miss an object this clone could fetch: the gone-head gate in
/// [`base_report`] and graph's contract read. `Err` where the config read
/// itself could not answer: a failed check must never read as "full clone" —
/// that turned a missing contract object into a confident `Absent` (review
/// round 2, blocking) and would let the gone-head lookup attempt a lazy
/// fetch, a network call Toimija refuses to make (owner ruling 2026-12-29,
/// "fold in now").
pub(crate) fn partial_clone_asked(runner: &dyn CommandRunner, dir: &Path) -> Result<bool, String> {
    let output = runner
        .run(
            dir,
            "git",
            &[
                "config",
                "--bool",
                "--get-regexp",
                r"^remote\..*\.promisor$",
            ],
        )
        .map_err(|error| format!("whether the clone is partial could not be asked: {error}"))?;
    match output.status {
        // Lossy read stays: a boolean answer — whether any line's last word
        // is "true" — that a U+FFFD cannot forge; no identity is decoded
        // here (WP-08B FS-005 / WI-6b).
        0 => Ok(output.stdout_lossy().lines().any(|line| {
            line.split_whitespace()
                .last()
                .is_some_and(|value| value.eq_ignore_ascii_case("true"))
        })),
        // `--get-regexp` exits 1 where no promisor is configured.
        1 => Ok(false),
        status => Err(format!(
            "whether the clone is partial could not be asked: git config exited {status}"
        )),
    }
}

/// The clone's default branch, read from its files: `origin/HEAD`'s target,
/// else the remote default branch, else `main` or `master`. `None` where they
/// name none; no git process.
pub fn default_branch(common: &Path, gaps: &mut Vec<String>) -> Option<DefaultBranch> {
    // packed-refs is read once, up front: None unambiguously means a
    // genuine failure (a missing file reads as an empty set), so the gap
    // is said on every path — including the origin/HEAD early return
    // below, which review round 1 showed would otherwise skip it — and
    // no exists() guard can drop a genuine failure (review round 1,
    // looks). The result is reused for the remote names in the listing.
    let packed = packed_refs(common);
    if packed.is_none() {
        gaps.push(
            "default branch: packed-refs could not be read (unreadable, over the read cap, \
             or malformed); its remote names are missing"
                .to_string(),
        );
    }
    // WI-6b quick win (issue #326): a failed or unrepresentable file read
    // is said as a gap, never read as an absence — NotFound is the normal
    // "no origin/HEAD", everything else is said and the listing still
    // runs, so the answer may come from the fallback but never silently.
    match fs::read_to_string(common.join("refs/remotes/origin/HEAD")) {
        Ok(text) => {
            if let Some(target) = text.trim().strip_prefix("ref:").map(str::trim)
                && target.starts_with("refs/remotes/")
                && ref_present(common, target, &packed) != Some(false)
            {
                return Some(DefaultBranch {
                    name: short_ref(target),
                    full: target.to_string(),
                });
            }
        }
        // NotFound and NotADirectory are the normal absence: a ref path
        // under a missing or non-directory parent cannot exist, and git
        // probes refs the same way. The read_dir gap below says the
        // corruption itself.
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) => {}
        Err(error) => gaps.push(format!(
            "default branch: refs/remotes/origin/HEAD could not be read ({error}); \
             the remote listing was used instead"
        )),
    }
    // No `origin/HEAD`: name every remote's `HEAD`, `main` and `master` as
    // git's own base discovery does, so a single remote not called `origin`
    // is found too and the workspace compares a repository with the same
    // base its own packet does.
    let mut listing = String::new();
    let remotes = common.join("refs/remotes");
    let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    match fs::read_dir(&remotes) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => match entry.file_name().to_str() {
                        Some(name) => {
                            names.insert(name.to_string());
                        }
                        // Display-only lossy naming of the skipped entry is
                        // allowed; the skip itself is said (issue #326).
                        None => gaps.push(format!(
                            "default branch: the remote name {} under {} is not UTF-8 and was \
                             skipped",
                            entry.file_name().to_string_lossy(),
                            remotes.display()
                        )),
                    },
                    Err(error) => gaps.push(format!(
                        "default branch: an entry under {} could not be read ({error})",
                        remotes.display()
                    )),
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => gaps.push(format!(
            "default branch: {} could not be read ({error}); no remote names were listed \
             from it",
            remotes.display()
        )),
    }
    // Git maintenance can pack a remote's branches and leave its loose
    // directory empty; `packed-refs` still names the remote. The read
    // and its gap happened up front, on every path.
    if let Some(packed) = &packed {
        for full in packed {
            if let Some(rest) = full.strip_prefix("refs/remotes/")
                && let Some((remote, _)) = rest.split_once('/')
            {
                names.insert(remote.to_string());
            }
        }
    }
    for remote in names {
        match fs::read_to_string(remotes.join(&remote).join("HEAD")) {
            Ok(text) => {
                if let Some(target) = text.trim().strip_prefix("ref:").map(str::trim)
                    && target.starts_with("refs/remotes/")
                    && ref_present(common, target, &packed) != Some(false)
                {
                    writeln!(listing, "refs/remotes/{remote}/HEAD {target}").unwrap();
                }
            }
            // No HEAD file for a remote is the common case, never a gap;
            // NotADirectory means the remote entry is a loose ref file,
            // which cannot hold a HEAD under it.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            Err(error) => gaps.push(format!(
                "default branch: refs/remotes/{remote}/HEAD could not be read ({error}); \
                 that remote's HEAD was not listed"
            )),
        }
        for branch in ["main", "master"] {
            let full = format!("refs/remotes/{remote}/{branch}");
            if ref_present(common, &full, &packed) == Some(true) {
                writeln!(listing, "{full} ").unwrap();
            }
        }
    }
    if let Some(name) = crate::git::remote_default_branch(&listing) {
        return Some(DefaultBranch {
            full: format!("refs/remotes/{name}"),
            name,
        });
    }
    for candidate in ["refs/heads/main", "refs/heads/master"] {
        if ref_present(common, candidate, &packed) == Some(true) {
            return Some(DefaultBranch {
                name: short_ref(candidate),
                full: candidate.to_string(),
            });
        }
    }
    None
}

/// A full ref without `refs/heads/` or `refs/remotes/` (`origin/main`).
fn short_ref(full: &str) -> String {
    full.strip_prefix("refs/remotes/")
        .or_else(|| full.strip_prefix("refs/heads/"))
        .unwrap_or(full)
        .to_string()
}

/// A listed session as a listing of works names it.
pub fn session_of(view: &crate::sessions::SessionView) -> WorkSession {
    WorkSession {
        id: view.marker.id.clone(),
        agent: view.agent_label().to_string(),
        liveness: match view.liveness {
            crate::sessions::Liveness::Active => "live",
            crate::sessions::Liveness::Stale => "stale",
        }
        .to_string(),
        intent: view.marker.intent.clone(),
        scope: view.marker.scope.clone(),
        seen_at: view.marker.last_seen_at.unwrap_or(view.marker.started_at),
    }
}

/// The works with a handover or an open session: open work first, then notes
/// on branches already in base, each newest first; at most [`SHOWN`], and how
/// many of each are left. A session keeps a work open even when the branch is
/// in base, so work on a merged branch is never hidden.
pub fn works(
    handovers: &[(String, Handover)],
    sessions: &[(Option<String>, WorkSession)],
    base: &BaseReport,
) -> (Vec<Work>, usize, usize) {
    fn entry<'a>(all: &'a mut Vec<Work>, branch: &Option<String>) -> &'a mut Work {
        let at = match all.iter().position(|work| &work.branch == branch) {
            Some(at) => at,
            None => {
                all.push(Work {
                    branch: branch.clone(),
                    at: 0,
                    sessions: Vec::new(),
                    handover: None,
                    branch_deleted: false,
                    in_base: None,
                });
                all.len() - 1
            }
        };
        &mut all[at]
    }
    let mut all: Vec<Work> = Vec::new();
    for (branch, handover) in handovers {
        entry(&mut all, &Some(branch.clone())).handover = Some(WorkHandover {
            written_at: handover.written_at,
            first_line: handover.first_line(),
        });
    }
    for (branch, session) in sessions {
        entry(&mut all, branch).sessions.push(session.clone());
    }
    for work in &mut all {
        work.sessions
            .sort_by(|a, b| b.seen_at.cmp(&a.seen_at).then_with(|| a.id.cmp(&b.id)));
        let seen = work.sessions.iter().map(|session| session.seen_at);
        let written = work.handover.iter().map(|handover| handover.written_at);
        work.at = seen.chain(written).max().unwrap_or(0);
        work.in_base = work.branch.as_deref().and_then(|branch| base.get(branch));
    }
    let (mut open, mut in_base): (Vec<Work>, Vec<Work>) = all
        .into_iter()
        .partition(|work| !work.sessions.is_empty() || work.in_base.is_none());
    let newest = |works: &mut Vec<Work>| {
        works.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.branch.cmp(&b.branch)));
    };
    newest(&mut open);
    newest(&mut in_base);
    let shown_open = open.len().min(SHOWN);
    let shown_in_base = (SHOWN - shown_open).min(in_base.len());
    let more_works = open.len() - shown_open;
    let more_in_base = in_base.len() - shown_in_base;
    open.truncate(shown_open);
    in_base.truncate(shown_in_base);
    open.extend(in_base);
    (open, more_works, more_in_base)
}

/// The works as Markdown list items under `indent`: each work, then its
/// sessions and its handover, each dated, then whether its commits are all in
/// the default branch; then how many of each are not shown. What an agent or
/// a person wrote is cut to one short line.
pub fn render_works(
    out: &mut String,
    works: &[Work],
    more_works: usize,
    more_in_base: usize,
    indent: &str,
) {
    // `brief` already escapes control characters and keeps every line
    // visible; wrapping it in another escape would double them.
    let brief = |text: &str| crate::workspace::brief(text);
    for work in works {
        let name = match &work.branch {
            Some(branch) if work.branch_deleted => format!(
                "{} (branch deleted; its handover is kept)",
                crate::path_codec::display(Path::new(branch))
            ),
            Some(branch) => crate::path_codec::display(Path::new(branch)),
            None => "no branch (HEAD names none)".to_string(),
        };
        writeln!(out, "{indent}- work {name}").unwrap();
        for session in &work.sessions {
            writeln!(
                out,
                "{indent}  - session {} ({}), seen {}: {}",
                brief(&session.agent),
                session.liveness,
                utc_minute(session.seen_at),
                brief(session.intent.as_deref().unwrap_or("unknown"))
            )
            .unwrap();
            if !session.scope.is_empty() {
                let paths: Vec<String> = session
                    .scope
                    .iter()
                    .map(|path| crate::path_codec::display(Path::new(path)))
                    .collect();
                writeln!(out, "{indent}    scope: {}", paths.join(", ")).unwrap();
            }
        }
        if let Some(handover) = &work.handover {
            writeln!(
                out,
                "{indent}  - handover, {}: {}",
                utc_minute(handover.written_at),
                brief(&handover.first_line)
            )
            .unwrap();
        }
        if let Some(in_base) = &work.in_base {
            let trunk = work.branch.as_deref() == Some(in_base.base.trim_start_matches("origin/"));
            if trunk {
                writeln!(out, "{indent}  - the trunk; already in {}", in_base.base).unwrap();
            } else if !work.sessions.is_empty() {
                writeln!(
                    out,
                    "{indent}  - already in {} at {}; a session is on it",
                    in_base.base,
                    short_tip(&in_base.tip)
                )
                .unwrap();
            } else {
                // A checkout may hold uncommitted work; the note is about
                // commits, which is all this says.
                writeln!(
                    out,
                    "{indent}  - already in {} at {}; the branch adds no commits of its own",
                    in_base.base,
                    short_tip(&in_base.tip)
                )
                .unwrap();
            }
        }
    }
    if more_works > 0 || more_in_base > 0 {
        let mut line = String::new();
        if more_works > 0 {
            write!(line, "{more_works} more work(s)").unwrap();
        }
        if more_in_base > 0 {
            if !line.is_empty() {
                line.push_str(" and ");
            }
            write!(line, "{more_in_base} note(s) already in the default branch").unwrap();
        }
        line.push_str(", not shown");
        writeln!(out, "{indent}- {line}").unwrap();
    }
}

/// A commit id's first seven characters, as the packet shows them.
fn short_tip(tip: &str) -> &str {
    let end = tip.char_indices().nth(7).map_or(tip.len(), |(at, _)| at);
    &tip[..end]
}

/// Unix seconds as `YYYY-MM-DD HH:MM UTC` (civil-from-days, proleptic
/// Gregorian), without a date crate.
pub fn utc_minute(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let minute_of_day = secs % 86_400 / 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        minute_of_day / 60,
        minute_of_day % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(written_at: u64, branch: &str, next: &str) -> Handover {
        Handover {
            written_at,
            session: None,
            branch: Some(branch.to_string()),
            head: None,
            unfinished: None,
            next: Some(next.to_string()),
            surprised: None,
        }
    }

    const OID: &str = "0123456789abcdef0123456789abcdef01234567";
    const PEELED: &str = "4567456745674567456745674567456745674567";

    /// A packed-refs line that is not `<oid> <ref>`, `^<oid>` or a comment
    /// is a file not read as git wrote it: what it says of any branch is not
    /// known, and no branch is read as gone from it.
    #[test]
    fn a_damaged_packed_refs_never_reads_a_branch_as_gone() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path();
        let sha256 = "ab".repeat(32);
        let whole = format!(
            "# pack-refs with: peeled fully-peeled sorted\n{OID} refs/heads/kept\n\
             {sha256} refs/heads/long\n^{PEELED}\n"
        );
        fs::write(common.join("packed-refs"), &whole).unwrap();
        assert_eq!(branches_present_one(common, "kept"), Some(true));
        assert_eq!(branches_present_one(common, "long"), Some(true));
        assert_eq!(branches_present_one(common, "gone"), Some(false));
        for damaged in [
            "refs/heads/gone\n".to_string(),
            format!("{OID}refs/heads/gone\n"),
            "0123 refs/heads/gone\n".to_string(),
            format!("{OID} \n"),
            "\n".to_string(),
            "^nothex\n".to_string(),
            format!("{OID} refs/heads/a b\n"),
        ] {
            fs::write(common.join("packed-refs"), format!("{whole}{damaged}")).unwrap();
            assert_eq!(branches_present_one(common, "gone"), None, "{damaged:?}");
        }
    }

    fn branches_present_one(common: &Path, branch: &str) -> Option<bool> {
        branches_present(common, &[branch])[0]
    }

    /// A branch is there by a loose ref or a line of `packed-refs`, and
    /// gone by neither; where the files cannot say, it is not known.
    #[test]
    fn a_branch_is_read_from_the_ref_files_and_unknown_where_they_cannot_say() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path();
        fs::create_dir_all(common.join("refs/heads/feat")).unwrap();
        fs::write(common.join("refs/heads/feat/loose"), "0123\n").unwrap();
        fs::write(
            common.join("packed-refs"),
            format!(
                "# pack-refs with: peeled fully-peeled sorted\n{OID} refs/heads/packed\n\
                 {OID} refs/tags/tagged\n^{PEELED}\n"
            ),
        )
        .unwrap();
        assert_eq!(branches_present_one(common, "feat/loose"), Some(true));
        assert_eq!(branches_present_one(common, "packed"), Some(true));
        assert_eq!(branches_present_one(common, "gone"), Some(false));
        assert_eq!(branches_present_one(common, "tagged"), Some(false));
        // A folder of refs is not a branch.
        assert_eq!(branches_present_one(common, "feat"), Some(false));
        assert_eq!(branches_present_one(common, "../packed-refs"), None);
        // A ref that cannot be looked up is not a branch that is gone.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let locked = common.join("refs/heads/locked");
            fs::create_dir_all(&locked).unwrap();
            fs::write(locked.join("x"), "0123\n").unwrap();
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
            let unreadable = fs::metadata(locked.join("x")).is_err();
            let found = branches_present_one(common, "locked/x");
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            if unreadable {
                assert_eq!(found, None);
            }
        }
        // A packed-refs too large to read whole is not read: nothing is
        // claimed of a branch it might hold.
        let packed = fs::read(common.join("packed-refs")).unwrap();
        let mut large = vec![b'#'; PACKED_REFS_READ_CAP as usize];
        large.push(b'\n');
        fs::write(common.join("packed-refs"), &large).unwrap();
        assert_eq!(branches_present_one(common, "gone"), None);
        assert_eq!(branches_present_one(common, "feat/loose"), Some(true));
        fs::write(common.join("packed-refs"), packed).unwrap();
        fs::create_dir_all(common.join("reftable")).unwrap();
        assert_eq!(branches_present_one(common, "gone"), None);
    }

    /// `git pack-refs` writes a ref into packed-refs, then removes its loose
    /// file. A lookup that spans that must find the branch, never read it
    /// as deleted.
    #[test]
    fn a_branch_packed_while_it_is_looked_up_is_never_read_as_deleted() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path();
        fs::create_dir_all(common.join("refs/heads/feat")).unwrap();
        fs::write(common.join("refs/heads/feat/x"), "0123\n").unwrap();
        // Packed between the reads, as git packs it: packed-refs first,
        // then the loose file goes.
        let present = branches_present_with(common, &["feat/x", "gone"], || {
            fs::write(
                common.join("packed-refs"),
                format!("{OID} refs/heads/feat/x\n"),
            )
            .unwrap();
            fs::remove_file(common.join("refs/heads/feat/x")).unwrap();
        });
        assert_eq!(present, [Some(true), Some(false)]);
        // Packed before the lookup: found in packed-refs.
        assert_eq!(branches_present(common, &["feat/x"]), [Some(true)]);
    }

    #[test]
    fn a_branch_is_one_safe_file_name_and_reads_back() {
        let common = Path::new("/c/.git");
        for (branch, file) in [
            ("main", "main.json"),
            ("feat/login", "feat%2Flogin.json"),
            ("v1.2", "v1.2.json"),
            ("a%b", "a%25b.json"),
            ("ä", "%C3%A4.json"),
        ] {
            let path = handover_path(common, branch);
            assert_eq!(path, common.join(HANDOVERS_DIR).join(file), "{branch}");
            assert_eq!(branch_of(file).as_deref(), Some(branch), "{file}");
        }
        // Git refuses a component that starts with a dot; were one asked
        // for, it still would not name a hidden or parent folder.
        let dotted = handover_path(common, "../x");
        assert_eq!(dotted.file_name().unwrap(), "%2E.%2Fx.json");
        assert_eq!(dotted.parent().unwrap(), common.join(HANDOVERS_DIR));
        for odd in ["main.txt", ".json", "%zz.json", "%4.json"] {
            assert_eq!(branch_of(odd), None, "{odd}");
        }
    }

    /// Branches that differ only in case get names that differ even where
    /// the disk folds case, so neither handover overwrites the other.
    #[test]
    fn branches_that_differ_in_case_never_share_a_file() {
        let common = Path::new("/c/.git");
        let name = |branch: &str| {
            handover_path(common, branch)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };
        for (a, b) in [
            ("Fix", "fix"),
            ("feat/A", "feat/a"),
            ("Ä", "ä"),
            ("README", "readme"),
        ] {
            assert_ne!(name(a).to_lowercase(), name(b).to_lowercase(), "{a} / {b}");
            for branch in [a, b] {
                assert_eq!(branch_of(&name(branch)).as_deref(), Some(branch));
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        write_handover(&common, &note(100, "Fix", "upper")).unwrap();
        write_handover(&common, &note(200, "fix", "lower")).unwrap();
        assert_eq!(
            read_handover(&common, "Fix"),
            Some(note(100, "Fix", "upper"))
        );
        assert_eq!(
            read_handover(&common, "fix"),
            Some(note(200, "fix", "lower"))
        );
        let (all, _) = handovers(&common);
        assert_eq!(all.len(), 2, "{all:?}");
    }

    #[test]
    fn a_handover_is_kept_per_work_and_replaced_whole() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        write_handover(&common, &note(100, "feat/x", "first")).unwrap();
        write_handover(&common, &note(200, "main", "on main")).unwrap();
        write_handover(&common, &note(300, "feat/x", "second")).unwrap();
        assert_eq!(
            read_handover(&common, "feat/x"),
            Some(note(300, "feat/x", "second"))
        );
        assert_eq!(read_handover(&common, "feat/y"), None);
        let (all, unreadable) = handovers(&common);
        let branches: Vec<&str> = all.iter().map(|(branch, _)| branch.as_str()).collect();
        assert_eq!(branches, ["feat/x", "main"]);
        assert!(unreadable.is_empty(), "{unreadable:?}");

        // One that cannot be read is named, not dropped; the rest still read.
        fs::write(handover_path(&common, "broken"), "{not json").unwrap();
        let (all, unreadable) = handovers(&common);
        assert_eq!(all.len(), 2);
        assert_eq!(unreadable.len(), 1, "{unreadable:?}");
        assert!(unreadable[0].contains("broken.json: malformed JSON"));
        assert_eq!(read_handover(&common, "broken"), None);

        // A file holding another work's handover is a said mismatch gap:
        // shown under neither name and named in the unreadable list
        // (WP-08B TOI-002, ratified 2026-12-27). The cross-check removed,
        // it would be listed under the wrong branch and this goes red.
        fs::write(
            handover_path(&common, "fix"),
            serde_json::to_string(&note(500, "elsewhere", "on elsewhere")).unwrap(),
        )
        .unwrap();
        assert_eq!(read_handover(&common, "fix"), None);
        assert_eq!(read_handover(&common, "elsewhere"), None);
        let (all, unreadable) = handovers(&common);
        assert!(
            !all.iter().any(|(branch, _)| branch == "elsewhere"),
            "{all:?}"
        );
        assert!(!all.iter().any(|(branch, _)| branch == "fix"), "{all:?}");
        assert!(
            unreadable
                .iter()
                .any(|reason| reason.contains("fix.json") && reason.contains("elsewhere")),
            "{unreadable:?}"
        );

        // No branch, no work: nothing is written.
        let mut detached = note(400, "x", "detached");
        detached.branch = None;
        assert!(write_handover(&common, &detached).is_err());
    }

    /// WP-08B TOI-002: the lookup keeps the reason a handover was not
    /// shown, so a caller never calls an unreadable or mismatched handover
    /// "no handover". Each arm removed, its assertion goes red.
    #[test]
    fn look_handover_keeps_the_reason_a_handover_was_not_shown() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();

        // Missing: no file for the branch.
        assert!(matches!(
            look_handover(&common, "nope"),
            HandoverLook::Missing
        ));

        // Read: a well-formed handover for the branch.
        write_handover(&common, &note(100, "feat/x", "first")).unwrap();
        match look_handover(&common, "feat/x") {
            HandoverLook::Read(handover) => {
                assert_eq!(handover.branch.as_deref(), Some("feat/x"))
            }
            other => panic!("expected Read, got {other:?}"),
        }

        // Unreadable: a file that is not JSON.
        fs::write(handover_path(&common, "broken"), "{not json").unwrap();
        match look_handover(&common, "broken") {
            HandoverLook::Unreadable(reason) => assert!(reason.contains("malformed JSON")),
            other => panic!("expected Unreadable, got {other:?}"),
        }

        // Mismatch: the file's content names another work.
        fs::write(
            handover_path(&common, "fix"),
            serde_json::to_string(&note(500, "elsewhere", "on elsewhere")).unwrap(),
        )
        .unwrap();
        match look_handover(&common, "fix") {
            HandoverLook::Mismatch(named) => assert_eq!(named, "elsewhere"),
            other => panic!("expected Mismatch, got {other:?}"),
        }
    }

    /// WP-08B FS-005 (ratified 2026-12-27): a handover file whose name
    /// cannot be read as a work is a said gap, never a silent skip. The
    /// said gap removed, the file vanishes and this test goes red. (The
    /// name is valid UTF-8 but not a work encoding — `%zz` is not hex — so
    /// the fixture can be created on any filesystem, APFS included.)
    #[test]
    fn a_handover_file_with_an_unreadable_name_is_a_said_gap() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        let dir = common.join(HANDOVERS_DIR);
        fs::create_dir_all(&dir).unwrap();
        write_handover(&common, &note(100, "main", "on main")).unwrap();
        // A file whose name branch_of cannot decode as a work.
        fs::write(dir.join("%zz.json"), "{}").unwrap();

        let (all, unreadable) = handovers(&common);
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(unreadable.len(), 1, "{unreadable:?}");
        assert!(unreadable[0].contains("not a work"), "{unreadable:?}");
        assert!(unreadable[0].contains("%zz.json"), "{unreadable:?}");
    }

    /// Review round 1 (blocking): the mismatch reason escapes hand-writable
    /// content — an embedded newline or terminal escape cannot forge output.
    /// The escape removed, the raw characters appear and this test goes red.
    #[test]
    fn a_mismatch_reason_escapes_the_named_work() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(common.join(HANDOVERS_DIR)).unwrap();
        let hostile = note(500, "bad\nforge\u{1b}[31m", "x");
        fs::write(
            handover_path(&common, "fix"),
            serde_json::to_string(&hostile).unwrap(),
        )
        .unwrap();

        let (_all, unreadable) = handovers(&common);
        assert_eq!(unreadable.len(), 1, "{unreadable:?}");
        assert!(
            !unreadable[0].contains('\n'),
            "raw newline in reason: {:?}",
            unreadable[0]
        );
        assert!(
            !unreadable[0].contains('\u{1b}'),
            "raw escape in reason: {:?}",
            unreadable[0]
        );
        assert!(
            unreadable[0].contains("bad\\nforge"),
            "escaped form missing: {:?}",
            unreadable[0]
        );
    }

    /// Review round 2 (look): the decoded file branch is escaped too — a
    /// file named `bad%0Aforge.json` decodes to a branch carrying a newline,
    /// which must not reach the reason raw. The branch escape removed, the
    /// raw newline appears and this test goes red.
    #[test]
    fn a_mismatch_reason_escapes_the_decoded_file_branch() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(common.join(HANDOVERS_DIR)).unwrap();
        // The file name decodes via branch_of to a branch with a newline.
        fs::write(
            common.join(HANDOVERS_DIR).join("bad%0Aforge.json"),
            serde_json::to_string(&note(500, "elsewhere", "x")).unwrap(),
        )
        .unwrap();

        let (_all, unreadable) = handovers(&common);
        assert_eq!(unreadable.len(), 1, "{unreadable:?}");
        assert!(
            !unreadable[0].contains('\n'),
            "raw newline in reason: {:?}",
            unreadable[0]
        );
        assert!(
            unreadable[0].contains("bad\\nforge"),
            "escaped form missing: {:?}",
            unreadable[0]
        );

        // Review round 3 (look): a filename carrying a literal newline is
        // displayed escaped too, so the path cannot forge the reason.
        fs::write(
            common.join(HANDOVERS_DIR).join("bad\nname.json"),
            serde_json::to_string(&note(600, "elsewhere", "x")).unwrap(),
        )
        .unwrap();
        let (_all, unreadable) = handovers(&common);
        assert_eq!(unreadable.len(), 2, "{unreadable:?}");
        assert!(
            unreadable.iter().all(|reason| !reason.contains('\n')),
            "raw newline in a reason: {unreadable:?}"
        );
    }

    #[test]
    fn the_checkouts_are_read_from_the_common_git_dir() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let write = |path: &Path, text: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let common = root.join("repo/.git");
        write(&common.join("HEAD"), "ref: refs/heads/main\n");
        // An absolute `gitdir`, a relative one, a detached HEAD, and one
        // whose folder is gone.
        write(
            &common.join("worktrees/b/gitdir"),
            &format!("{}\n", root.join("w/b/.git").display()),
        );
        write(&common.join("worktrees/b/HEAD"), "ref: refs/heads/feat/b\n");
        fs::create_dir_all(root.join("w/b")).unwrap();
        write(&common.join("worktrees/a/gitdir"), "../../../../w/a/.git\n");
        write(
            &common.join("worktrees/a/HEAD"),
            &format!("{}\n", "0".repeat(40)),
        );
        fs::create_dir_all(root.join("w/a")).unwrap();
        write(
            &common.join("worktrees/gone/gitdir"),
            &format!("{}\n", root.join("w/gone/.git").display()),
        );
        let (found, gaps) = checkouts(&common);
        assert!(gaps.is_empty(), "{gaps:?}");
        let seen: Vec<(PathBuf, Option<&str>)> = found
            .iter()
            .map(|copy| (copy.dir.canonicalize().unwrap(), copy.branch.as_deref()))
            .collect();
        let real = |path: &str| root.join(path).canonicalize().unwrap();
        assert_eq!(
            seen,
            [
                (real("repo"), Some("main")),
                (real("w/a"), None),
                (real("w/b"), Some("feat/b")),
            ]
        );
        // From a linked worktree, as Git writes its `commondir` (`../..`):
        // the same clone, its main working copy first.
        write(&common.join("worktrees/b/commondir"), "../..\n");
        write(
            &root.join("w/b/.git"),
            &format!("gitdir: {}\n", common.join("worktrees/b").display()),
        );
        let (from_linked, _) = checkouts(&common_dir_of(&git_dir_of(&root.join("w/b")).unwrap()));
        let dirs: Vec<PathBuf> = from_linked
            .iter()
            .map(|copy| copy.dir.canonicalize().unwrap())
            .collect();
        assert_eq!(dirs, [real("repo"), real("w/a"), real("w/b")]);
        // A bare clone has no main working copy.
        let bare = root.join("bare.git");
        write(&bare.join("HEAD"), "ref: refs/heads/main\n");
        assert!(checkouts(&bare).0.is_empty());
        // A reftable HEAD names no branch the file can tell.
        write(&bare.join("HEAD"), "ref: refs/heads/.invalid\n");
        assert_eq!(branch_at(&bare), None);
    }

    fn seen(id: &str, at: u64) -> WorkSession {
        WorkSession {
            id: id.to_string(),
            agent: "codex".to_string(),
            liveness: "live".to_string(),
            intent: Some("work".to_string()),
            scope: Vec::new(),
            seen_at: at,
        }
    }

    fn base_of(branches: &[(&str, &str)]) -> BaseReport {
        let mut base = BaseReport {
            base: Some("origin/main".to_string()),
            ..BaseReport::default()
        };
        for (branch, tip) in branches {
            base.in_base.insert(branch.to_string(), tip.to_string());
        }
        base
    }

    #[test]
    fn open_work_is_never_hidden_behind_notes_already_in_base() {
        let handovers = [
            ("old".to_string(), note(100, "old", "old note")),
            ("busy".to_string(), note(150, "busy", "busy note")),
            ("older".to_string(), note(50, "older", "older note")),
            ("newest".to_string(), note(900, "newest", "new note")),
        ];
        let sessions = [
            (Some("busy".to_string()), seen("1-1", 800)),
            (None, seen("2-2", 700)),
        ];
        // The newest note is on a branch already in base: it must not take a
        // slot from open work, even though it is the newest of all.
        let base = base_of(&[("newest", OID)]);
        let (shown, more_works, more_in_base) = works(&handovers, &sessions, &base);
        let order: Vec<(Option<&str>, u64)> = shown
            .iter()
            .map(|work| (work.branch.as_deref(), work.at))
            .collect();
        assert_eq!(
            order,
            [(Some("busy"), 800), (None, 700), (Some("old"), 100)]
        );
        assert_eq!(more_works, 1);
        assert_eq!(more_in_base, 1);
        // A work with both keeps both, each with its own time.
        assert_eq!(shown[0].sessions, [seen("1-1", 800)]);
        assert_eq!(
            shown[0].handover,
            Some(WorkHandover {
                written_at: 150,
                first_line: "busy note".to_string()
            })
        );

        let mut out = String::new();
        render_works(&mut out, &shown, more_works, more_in_base, "  ");
        assert_eq!(
            out,
            "  - work busy\n    - session codex (live), seen 1970-01-01 00:13 UTC: work\n\
             \x20   - handover, 1970-01-01 00:02 UTC: busy note\n\
             \x20 - work no branch (HEAD names none)\n    - session codex (live), seen 1970-01-01 00:11 UTC: work\n\
             \x20 - work old\n    - handover, 1970-01-01 00:01 UTC: old note\n\
             \x20 - 1 more work(s) and 1 note(s) already in the default branch, not shown\n"
        );
    }

    #[test]
    fn a_quiet_branch_fills_a_spare_slot_and_says_so() {
        let handovers = [
            ("open".to_string(), note(100, "open", "open note")),
            ("newer".to_string(), note(200, "newer", "newer note")),
            ("main".to_string(), note(300, "main", "trunk note")),
            ("gone".to_string(), note(400, "gone", "gone note")),
        ];
        let base = base_of(&[("main", OID), ("gone", OID)]);
        let (shown, more_works, more_in_base) = works(&handovers, &[], &base);
        let order: Vec<&str> = shown
            .iter()
            .filter_map(|work| work.branch.as_deref())
            .collect();
        assert_eq!(order, ["newer", "open", "gone"]);
        assert_eq!(more_works, 0);
        assert_eq!(more_in_base, 1);
        assert_eq!(
            shown[2].in_base,
            Some(InBase {
                base: "origin/main".to_string(),
                tip: OID.to_string()
            })
        );

        let mut out = String::new();
        render_works(&mut out, &shown, more_works, more_in_base, "");
        assert!(out.contains(
            "- already in origin/main at 0123456; the branch adds no commits of its own\n"
        ));
        assert!(out.contains("1 note(s) already in the default branch, not shown"));

        // The trunk is named as such, not as work somebody should continue.
        let (shown, _, _) = works(
            &[("main".to_string(), note(300, "main", "trunk note"))],
            &[],
            &base,
        );
        let mut out = String::new();
        render_works(&mut out, &shown, 0, 0, "");
        assert!(
            out.contains("- the trunk; already in origin/main\n"),
            "{out}"
        );
    }

    #[test]
    fn a_session_keeps_a_branch_in_base_open() {
        let handovers = [("fix/x".to_string(), note(100, "fix/x", "note"))];
        let sessions = [(Some("fix/x".to_string()), seen("1-1", 900))];
        let base = base_of(&[("fix/x", OID)]);
        let (shown, _, _) = works(&handovers, &sessions, &base);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].sessions, [seen("1-1", 900)]);
        assert!(shown[0].in_base.is_some(), "the branch is still flagged");
        let mut out = String::new();
        render_works(&mut out, &shown, 0, 0, "");
        assert!(out.contains("a session is on it"), "{out}");
        assert!(!out.contains("the branch adds no commits"), "{out}");
    }

    #[test]
    fn the_default_branch_is_read_from_the_ref_files() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path();
        let remote_branch = |name: &str| {
            Some(DefaultBranch {
                name: name.to_string(),
                full: format!("refs/remotes/{name}"),
            })
        };
        let local_branch = |name: &str| {
            Some(DefaultBranch {
                name: name.to_string(),
                full: format!("refs/heads/{name}"),
            })
        };
        // `origin/HEAD`'s target wins.
        fs::create_dir_all(common.join("refs/remotes/origin")).unwrap();
        fs::write(
            common.join("refs/remotes/origin/HEAD"),
            "ref: refs/remotes/origin/main\n",
        )
        .unwrap();
        fs::write(common.join("refs/remotes/origin/main"), OID).unwrap();
        assert_eq!(
            default_branch(common, &mut Vec::new()),
            remote_branch("origin/main")
        );

        // Its target gone: `origin/main` is still a remote base.
        fs::write(
            common.join("refs/remotes/origin/HEAD"),
            "ref: refs/remotes/origin/trunk\n",
        )
        .unwrap();
        assert_eq!(
            default_branch(common, &mut Vec::new()),
            remote_branch("origin/main")
        );

        // No remote at all: the local main, from a loose ref or packed-refs.
        let local = temp.path().join("local");
        fs::create_dir_all(local.join("refs/heads")).unwrap();
        fs::write(local.join("refs/heads/main"), OID).unwrap();
        assert_eq!(
            default_branch(&local, &mut Vec::new()),
            local_branch("main")
        );
        fs::remove_file(local.join("refs/heads/main")).unwrap();
        fs::write(
            local.join("packed-refs"),
            format!("{OID} refs/heads/main\n"),
        )
        .unwrap();
        assert_eq!(
            default_branch(&local, &mut Vec::new()),
            local_branch("main")
        );

        // A single remote not called `origin` is found too, as the
        // repository packet's own base discovery does.
        let other = temp.path().join("other");
        fs::create_dir_all(other.join("refs/remotes/upstream")).unwrap();
        fs::write(
            other.join("refs/remotes/upstream/HEAD"),
            "ref: refs/remotes/upstream/trunk\n",
        )
        .unwrap();
        fs::write(other.join("refs/remotes/upstream/trunk"), OID).unwrap();
        assert_eq!(
            default_branch(&other, &mut Vec::new()),
            remote_branch("upstream/trunk")
        );

        // A remote git maintenance packed, leaving no loose directory, is
        // still found from `packed-refs`.
        let packed = temp.path().join("packed-remote");
        fs::create_dir_all(&packed).unwrap();
        fs::write(
            packed.join("packed-refs"),
            format!("{OID} refs/remotes/origin/main\n"),
        )
        .unwrap();
        assert_eq!(
            default_branch(&packed, &mut Vec::new()),
            remote_branch("origin/main")
        );

        // A remote named `heads` is not mistaken for the local namespace.
        let heads = temp.path().join("heads-remote");
        fs::create_dir_all(heads.join("refs/remotes/heads")).unwrap();
        fs::write(
            heads.join("refs/remotes/heads/HEAD"),
            "ref: refs/remotes/heads/main\n",
        )
        .unwrap();
        fs::write(heads.join("refs/remotes/heads/main"), OID).unwrap();
        assert_eq!(
            default_branch(&heads, &mut Vec::new()),
            remote_branch("heads/main")
        );

        // Nothing names a base: nothing is claimed.
        let none = temp.path().join("none");
        fs::create_dir_all(none.join("refs/heads")).unwrap();
        assert_eq!(default_branch(&none, &mut Vec::new()), None);
    }

    /// WI-6b quick win (issue #326): a failed or unrepresentable file
    /// read in `default_branch` is said as a gap, never read as an
    /// absence — and the fall-through answer is unchanged. NotFound
    /// stays the normal absence and says nothing.
    #[test]
    fn a_failed_default_branch_file_read_is_said_not_absent() {
        let temp = tempfile::tempdir().unwrap();
        let remote_branch = |name: &str| {
            Some(DefaultBranch {
                name: name.to_string(),
                full: format!("refs/remotes/{name}"),
            })
        };

        // origin/HEAD with non-UTF-8 content: the direct read and the
        // per-remote read of the same file both fail and both are said;
        // the listing still finds origin/main.
        let common = temp.path().join("nonutf8-head");
        fs::create_dir_all(common.join("refs/remotes/origin")).unwrap();
        fs::write(
            common.join("refs/remotes/origin/HEAD"),
            b"ref: refs/remotes/origin/ma\xffn\n",
        )
        .unwrap();
        fs::write(common.join("refs/remotes/origin/main"), OID).unwrap();
        let mut gaps = Vec::new();
        assert_eq!(
            default_branch(&common, &mut gaps),
            remote_branch("origin/main")
        );
        assert_eq!(gaps.len(), 2, "{gaps:?}");
        assert!(
            gaps.iter()
                .all(|g| g.contains("origin/HEAD could not be read")),
            "{gaps:?}"
        );

        // origin/HEAD as a directory: an io error, said the same way.
        let common = temp.path().join("dir-head");
        fs::create_dir_all(common.join("refs/remotes/origin/HEAD")).unwrap();
        fs::write(common.join("refs/remotes/origin/main"), OID).unwrap();
        let mut gaps = Vec::new();
        assert_eq!(
            default_branch(&common, &mut gaps),
            remote_branch("origin/main")
        );
        assert_eq!(gaps.len(), 2, "{gaps:?}");
        assert!(
            gaps.iter()
                .all(|g| g.contains("origin/HEAD could not be read")),
            "{gaps:?}"
        );

        // refs/remotes as a file: read_dir fails and is said; the local
        // main is still found.
        let common = temp.path().join("remotes-file");
        fs::create_dir_all(common.join("refs/heads")).unwrap();
        fs::write(common.join("refs/heads/main"), OID).unwrap();
        fs::write(
            common.join("refs/remotes"),
            "not a directory
",
        )
        .unwrap();
        let mut gaps = Vec::new();
        assert_eq!(
            default_branch(&common, &mut gaps),
            Some(DefaultBranch {
                name: "main".to_string(),
                full: "refs/heads/main".to_string(),
            })
        );
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(gaps[0].contains("refs/remotes"), "{gaps:?}");
        assert!(gaps[0].contains("could not be read"), "{gaps:?}");

        // A non-origin remote's HEAD as a directory: said; origin's main
        // still wins. (The direct origin/HEAD read is absent — NotFound,
        // the normal absence, no gap.)
        let common = temp.path().join("remote-head-dir");
        fs::create_dir_all(common.join("refs/remotes/origin")).unwrap();
        fs::write(common.join("refs/remotes/origin/main"), OID).unwrap();
        fs::create_dir_all(common.join("refs/remotes/upstream/HEAD")).unwrap();
        let mut gaps = Vec::new();
        assert_eq!(
            default_branch(&common, &mut gaps),
            remote_branch("origin/main")
        );
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(
            gaps[0].contains("refs/remotes/upstream/HEAD could not be read"),
            "{gaps:?}"
        );

        // packed-refs exists but is malformed: said; the loose ref still
        // answers.
        let common = temp.path().join("bad-packed");
        fs::create_dir_all(common.join("refs/remotes/origin")).unwrap();
        fs::write(common.join("refs/remotes/origin/main"), OID).unwrap();
        fs::write(
            common.join("packed-refs"),
            "not-an-oid refs/remotes/upstream/main
",
        )
        .unwrap();
        let mut gaps = Vec::new();
        assert_eq!(
            default_branch(&common, &mut gaps),
            remote_branch("origin/main")
        );
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(gaps[0].contains("packed-refs"), "{gaps:?}");

        // A valid origin/HEAD returns early, but a broken packed-refs is
        // still said — the up-front check covers the early-return path
        // (review round 1, look).
        let common = temp.path().join("early-return-bad-packed");
        fs::create_dir_all(common.join("refs/remotes/origin")).unwrap();
        fs::write(
            common.join("refs/remotes/origin/HEAD"),
            "ref: refs/remotes/origin/main
",
        )
        .unwrap();
        fs::write(common.join("refs/remotes/origin/main"), OID).unwrap();
        fs::write(
            common.join("packed-refs"),
            "not-an-oid refs/remotes/upstream/main
",
        )
        .unwrap();
        let mut gaps = Vec::new();
        assert_eq!(
            default_branch(&common, &mut gaps),
            remote_branch("origin/main")
        );
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(gaps[0].contains("packed-refs"), "{gaps:?}");

        // The happy path says nothing.
        let common = temp.path().join("happy");
        fs::create_dir_all(common.join("refs/remotes/origin")).unwrap();
        fs::write(
            common.join("refs/remotes/origin/HEAD"),
            "ref: refs/remotes/origin/main
",
        )
        .unwrap();
        fs::write(common.join("refs/remotes/origin/main"), OID).unwrap();
        let mut gaps = Vec::new();
        assert_eq!(
            default_branch(&common, &mut gaps),
            remote_branch("origin/main")
        );
        assert!(gaps.is_empty(), "{gaps:?}");
    }

    /// WI-6b quick win (issue #326), Linux only: APFS refuses non-UTF-8
    /// filenames, so the skipped-remote vector runs where the filesystem
    /// allows the name — the same precedent as WI-6b's filename vectors.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_non_utf8_remote_name_is_said_and_skipped() {
        use std::os::unix::ffi::OsStrExt;
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path();
        fs::create_dir_all(common.join("refs/remotes")).unwrap();
        let bad = std::ffi::OsStr::from_bytes(b"rem\xffte");
        fs::create_dir(common.join("refs/remotes").join(bad)).unwrap();
        let mut gaps = Vec::new();
        assert_eq!(default_branch(common, &mut gaps), None);
        assert_eq!(gaps.len(), 1, "{gaps:?}");
        assert!(gaps[0].contains("not UTF-8"), "{gaps:?}");
        assert!(gaps[0].contains("skipped"), "{gaps:?}");
    }

    /// What `git config` answers for the promisor check.
    #[derive(Clone, Copy)]
    enum Promisor {
        /// No promisor remote: a full clone.
        Full,
        /// A promisor remote: a partial clone.
        Partial,
        /// The config read itself cannot answer.
        Fail(&'static str),
        /// git config exits with a status that is neither 0 nor 1.
        Status(i32),
    }

    struct MergedThenRevList {
        calls: std::cell::RefCell<Vec<Vec<String>>>,
        merged: String,
        lacking: String,
        rev_status: i32,
        /// Heads `cat-file` reports as gone from the object store.
        missing_heads: Vec<String>,
        /// What `git config` answers for the promisor check.
        promisor: Promisor,
    }

    impl CommandRunner for MergedThenRevList {
        fn run(
            &self,
            _cwd: &Path,
            program: &str,
            args: &[&str],
        ) -> std::io::Result<crate::command::CommandOutput> {
            assert_eq!(program, "git");
            self.calls
                .borrow_mut()
                .push(args.iter().map(|arg| arg.to_string()).collect());
            let (status, stdout, stderr) = if args.first() == Some(&"for-each-ref") {
                (0, self.merged.clone().into_bytes(), Vec::new())
            } else if args.first() == Some(&"config") {
                match self.promisor {
                    Promisor::Full => (1, Vec::new(), Vec::new()),
                    Promisor::Partial => (0, b"remote.origin.promisor true\n".to_vec(), Vec::new()),
                    Promisor::Fail(reason) => return Err(std::io::Error::other(reason)),
                    Promisor::Status(status) => (status, Vec::new(), Vec::new()),
                }
            } else {
                (
                    self.rev_status,
                    self.lacking.clone().into_bytes(),
                    if self.rev_status == 0 {
                        Vec::new()
                    } else {
                        b"fatal: bad object".to_vec()
                    },
                )
            };
            Ok(crate::command::CommandOutput {
                status,
                stdout,
                stderr,
            })
        }

        fn run_with_stdin(
            &self,
            _cwd: &Path,
            program: &str,
            args: &[&str],
            input: &[u8],
        ) -> std::io::Result<crate::command::CommandOutput> {
            assert_eq!(program, "git");
            assert_eq!(args.first(), Some(&"cat-file"));
            self.calls
                .borrow_mut()
                .push(args.iter().map(|arg| arg.to_string()).collect());
            let mut stdout = String::new();
            for head in String::from_utf8_lossy(input).lines() {
                if self.missing_heads.iter().any(|gone| gone == head) {
                    writeln!(stdout, "{head} missing").unwrap();
                } else {
                    writeln!(stdout, "{head}").unwrap();
                }
            }
            Ok(crate::command::CommandOutput {
                status: 0,
                stdout: stdout.into_bytes(),
                stderr: Vec::new(),
            })
        }
    }

    fn main_branch() -> DefaultBranch {
        DefaultBranch {
            name: "main".to_string(),
            full: "refs/heads/main".to_string(),
        }
    }

    fn gone_note(branch: &str, head: &str) -> (String, Handover) {
        let mut handover = note(100, branch, "gone");
        handover.head = Some(head.to_string());
        (branch.to_string(), handover)
    }

    #[test]
    fn gone_branches_are_asked_in_one_rev_list_not_one_process_each() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        let in_base = "a".repeat(40);
        let open = "b".repeat(40);
        let also_open = "c".repeat(40);
        let handovers = [
            gone_note("gone/in-base", &in_base),
            gone_note("gone/open", &open),
            gone_note("gone/also-open", &also_open),
        ];
        let runner = MergedThenRevList {
            calls: std::cell::RefCell::new(Vec::new()),
            merged: format!("refs/heads/main\0{OID}\n"),
            lacking: format!("{open}\n{also_open}\n"),
            rev_status: 0,
            missing_heads: Vec::new(),
            promisor: Promisor::Full,
        };
        let report = base_report(&runner, temp.path(), &common, &main_branch(), &handovers);
        assert_eq!(
            report.get("gone/in-base"),
            Some(InBase {
                base: "main".to_string(),
                tip: in_base
            })
        );
        assert_eq!(report.get("gone/open"), None);
        assert_eq!(report.get("gone/also-open"), None);
        assert!(report.gaps().is_empty(), "{:?}", report.gaps());
        let calls = runner.calls.borrow();
        assert_eq!(
            calls
                .iter()
                .filter(|call| call[0] == "for-each-ref")
                .count(),
            1,
            "{calls:?}"
        );
        assert_eq!(
            calls.iter().filter(|call| call[0] == "rev-list").count(),
            1,
            "one rev-list for all three gone branches: {calls:?}"
        );
    }

    /// A short base name can be shadowed by a tag of the same name; the
    /// commands must carry the resolved ref.
    #[test]
    fn the_base_is_passed_as_a_full_ref() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        let head = "9".repeat(40);
        let handovers = [gone_note("gone/x", &head)];
        let runner = MergedThenRevList {
            calls: std::cell::RefCell::new(Vec::new()),
            merged: String::new(),
            lacking: String::new(),
            rev_status: 0,
            missing_heads: Vec::new(),
            promisor: Promisor::Full,
        };
        let _ = base_report(&runner, temp.path(), &common, &main_branch(), &handovers);
        let calls = runner.calls.borrow();
        assert_eq!(calls[0][0], "for-each-ref", "{calls:?}");
        assert_eq!(calls[0][1], "--merged=refs/heads/main", "{calls:?}");
        let rev_list = calls
            .iter()
            .find(|call| call[0] == "rev-list")
            .expect("a rev-list");
        assert_eq!(rev_list.last().map(String::as_str), Some("refs/heads/main"));
    }

    #[test]
    fn reftable_branch_presence_is_a_gap_not_silence() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(common.join("reftable")).unwrap();
        let head = "8".repeat(40);
        let handovers = [gone_note("gone/x", &head)];
        let runner = MergedThenRevList {
            calls: std::cell::RefCell::new(Vec::new()),
            merged: String::new(),
            lacking: String::new(),
            rev_status: 0,
            missing_heads: Vec::new(),
            promisor: Promisor::Full,
        };
        let report = base_report(&runner, temp.path(), &common, &main_branch(), &handovers);
        assert_eq!(report.get("gone/x"), None);
        assert!(
            report
                .gaps()
                .iter()
                .any(|gap| gap.contains("cannot say whether gone/x still exists")),
            "{:?}",
            report.gaps()
        );
    }

    #[test]
    fn a_partial_clone_does_not_ask_for_a_gone_head() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        let head = "7".repeat(40);
        let handovers = [gone_note("gone/x", &head)];
        let runner = MergedThenRevList {
            calls: std::cell::RefCell::new(Vec::new()),
            merged: String::new(),
            lacking: String::new(),
            rev_status: 0,
            missing_heads: Vec::new(),
            promisor: Promisor::Partial,
        };
        let report = base_report(&runner, temp.path(), &common, &main_branch(), &handovers);
        assert_eq!(report.get("gone/x"), None);
        assert!(
            report
                .gaps()
                .iter()
                .any(|gap| gap.contains("partial clone")),
            "{:?}",
            report.gaps()
        );
        let calls = runner.calls.borrow();
        assert!(
            !calls
                .iter()
                .any(|call| call[0] == "cat-file" || call[0] == "rev-list"),
            "a partial clone is never asked for an object it may fetch: {calls:?}"
        );
    }

    /// The promisor check itself cannot answer: the lookup is refused
    /// exactly as for a partial clone, with the reason said — never a quiet
    /// lookup that could fetch, never a claim (owner ruling 2026-12-29,
    /// "fold in now").
    #[test]
    fn an_unanswered_promisor_check_does_not_ask_for_a_gone_head() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        let head = "6".repeat(40);
        let handovers = [gone_note("gone/x", &head)];
        let runner = MergedThenRevList {
            calls: std::cell::RefCell::new(Vec::new()),
            merged: String::new(),
            lacking: String::new(),
            rev_status: 0,
            missing_heads: Vec::new(),
            promisor: Promisor::Fail("the tool did not answer within 10s"),
        };
        let report = base_report(&runner, temp.path(), &common, &main_branch(), &handovers);
        assert_eq!(report.get("gone/x"), None);
        assert!(
            report.gaps().iter().any(|gap| {
                gap.contains("not looked up")
                    && gap.contains("could not be asked")
                    && gap.contains("did not answer within 10s")
            }),
            "{:?}",
            report.gaps()
        );
        let calls = runner.calls.borrow();
        assert!(
            !calls
                .iter()
                .any(|call| call[0] == "cat-file" || call[0] == "rev-list"),
            "an unanswered check is never followed by a lookup that could fetch: {calls:?}"
        );
    }

    /// A promisor check that exits with a status neither 0 nor 1 is the same
    /// unanswered question: refused with the status said, never read as
    /// "full clone".
    #[test]
    fn a_badly_exiting_promisor_check_does_not_ask_for_a_gone_head() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        let head = "5".repeat(40);
        let handovers = [gone_note("gone/x", &head)];
        let runner = MergedThenRevList {
            calls: std::cell::RefCell::new(Vec::new()),
            merged: String::new(),
            lacking: String::new(),
            rev_status: 0,
            missing_heads: Vec::new(),
            promisor: Promisor::Status(128),
        };
        let report = base_report(&runner, temp.path(), &common, &main_branch(), &handovers);
        assert_eq!(report.get("gone/x"), None);
        assert!(
            report
                .gaps()
                .iter()
                .any(|gap| gap.contains("not looked up") && gap.contains("git config exited 128")),
            "{:?}",
            report.gaps()
        );
        let calls = runner.calls.borrow();
        assert!(
            !calls
                .iter()
                .any(|call| call[0] == "cat-file" || call[0] == "rev-list"),
            "a badly exiting check is never followed by a lookup that could fetch: {calls:?}"
        );
    }

    #[test]
    fn a_failed_rev_list_is_a_gap_not_a_quiet_open() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        let head = "d".repeat(40);
        let handovers = [gone_note("gone/x", &head)];
        let runner = MergedThenRevList {
            calls: std::cell::RefCell::new(Vec::new()),
            merged: format!("refs/heads/main\0{OID}\n"),
            lacking: String::new(),
            rev_status: 128,
            missing_heads: Vec::new(),
            promisor: Promisor::Full,
        };
        let report = base_report(&runner, temp.path(), &common, &main_branch(), &handovers);
        assert_eq!(report.get("gone/x"), None);
        assert!(
            report
                .gaps()
                .iter()
                .any(|gap| gap.starts_with("git rev-list")),
            "{:?}",
            report.gaps()
        );
    }

    /// A recorded head pruned from the object store must not hide the
    /// answers about the others: the batch is retried per head.
    #[test]
    fn one_pruned_head_does_not_hide_the_others() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        let in_base = "e".repeat(40);
        let pruned = "f".repeat(40);
        let handovers = [
            gone_note("gone/in-base", &in_base),
            gone_note("gone/pruned", &pruned),
        ];
        let runner = MergedThenRevList {
            calls: std::cell::RefCell::new(Vec::new()),
            merged: format!("refs/heads/main\0{OID}\n"),
            lacking: String::new(),
            rev_status: 0,
            missing_heads: vec![pruned.clone()],
            promisor: Promisor::Full,
        };
        let report = base_report(&runner, temp.path(), &common, &main_branch(), &handovers);
        assert_eq!(
            report.get("gone/in-base"),
            Some(InBase {
                base: "main".to_string(),
                tip: in_base
            })
        );
        assert_eq!(report.get("gone/pruned"), None);
        assert_eq!(report.gaps().len(), 1, "{:?}", report.gaps());
        assert!(report.gaps()[0].contains(&pruned), "{:?}", report.gaps());
        let calls = runner.calls.borrow();
        assert_eq!(
            calls.iter().filter(|call| call[0] == "cat-file").count(),
            1,
            "one cat-file names the heads that are still there: {calls:?}"
        );
        assert_eq!(
            calls.iter().filter(|call| call[0] == "rev-list").count(),
            1,
            "one rev-list, even with a pruned head: {calls:?}"
        );
        assert!(
            !calls.iter().any(|call| call[0] == "merge-base"),
            "{calls:?}"
        );
    }

    /// A runner whose git answers are raw bytes, for the WI-6b non-UTF-8
    /// fixtures a `&str` literal cannot carry. Answers by first argument;
    /// anything unanswered exits 1, so `git config` reports no promisor
    /// remote.
    struct ByteRunner {
        for_each_ref: (i32, Vec<u8>),
        cat_file: (i32, Vec<u8>),
        rev_list: (i32, Vec<u8>),
        calls: std::cell::RefCell<Vec<Vec<String>>>,
    }

    impl Default for ByteRunner {
        fn default() -> Self {
            Self {
                for_each_ref: (0, Vec::new()),
                cat_file: (0, Vec::new()),
                rev_list: (0, Vec::new()),
                calls: std::cell::RefCell::new(Vec::new()),
            }
        }
    }

    impl ByteRunner {
        fn for_each_ref(mut self, status: i32, stdout: &[u8]) -> Self {
            self.for_each_ref = (status, stdout.to_vec());
            self
        }

        fn cat_file(mut self, status: i32, stdout: &[u8]) -> Self {
            self.cat_file = (status, stdout.to_vec());
            self
        }

        fn rev_list(mut self, status: i32, stdout: &[u8]) -> Self {
            self.rev_list = (status, stdout.to_vec());
            self
        }

        fn answer(pair: &(i32, Vec<u8>)) -> crate::command::CommandOutput {
            crate::command::CommandOutput {
                status: pair.0,
                stdout: pair.1.clone(),
                stderr: Vec::new(),
            }
        }
    }

    impl CommandRunner for ByteRunner {
        fn run(
            &self,
            _cwd: &Path,
            program: &str,
            args: &[&str],
        ) -> std::io::Result<crate::command::CommandOutput> {
            assert_eq!(program, "git");
            self.calls
                .borrow_mut()
                .push(args.iter().map(|arg| arg.to_string()).collect());
            Ok(match args.first().copied() {
                Some("for-each-ref") => Self::answer(&self.for_each_ref),
                Some("rev-list") => Self::answer(&self.rev_list),
                _ => crate::command::CommandOutput {
                    status: 1,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                },
            })
        }

        fn run_with_stdin(
            &self,
            _cwd: &Path,
            program: &str,
            args: &[&str],
            _input: &[u8],
        ) -> std::io::Result<crate::command::CommandOutput> {
            assert_eq!(program, "git");
            assert_eq!(args.first().copied(), Some("cat-file"));
            self.calls
                .borrow_mut()
                .push(args.iter().map(|arg| arg.to_string()).collect());
            Ok(Self::answer(&self.cat_file))
        }
    }

    /// WP-08B FS-005 / WI-6b: a refname or oid that is not UTF-8 cannot be
    /// an in-base key — it is a said gap, never a lossy U+FFFD key that
    /// could alias another branch into it.
    #[test]
    fn a_non_utf8_refname_or_oid_is_a_said_gap_not_a_lossy_in_base_key() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        let oid = "a".repeat(40);
        let mut stdout = format!("refs/heads/good\0{oid}\n").into_bytes();
        stdout.extend_from_slice(b"refs/heads/bad\xffname\0");
        stdout.extend_from_slice(oid.as_bytes());
        stdout.push(b'\n');
        stdout.extend_from_slice(b"refs/heads/alsobad\0bbb\xffbbb\n");
        let runner = ByteRunner::default().for_each_ref(0, &stdout);
        let handovers: [(String, Handover); 0] = [];
        let report = base_report(&runner, temp.path(), &common, &main_branch(), &handovers);
        assert_eq!(
            report.get("good"),
            Some(InBase {
                base: "main".to_string(),
                tip: oid.clone(),
            })
        );
        // A lossy read would have inserted exactly these keys.
        assert_eq!(report.get("bad\u{FFFD}name"), None);
        assert_eq!(report.get("alsobad"), None);
        assert_eq!(report.gaps().len(), 2, "{:?}", report.gaps());
        assert!(
            report
                .gaps()
                .iter()
                .any(|gap| gap.contains("branch name is not UTF-8")),
            "{:?}",
            report.gaps()
        );
        assert!(
            report
                .gaps()
                .iter()
                .any(|gap| gap.contains("object name is not UTF-8")),
            "{:?}",
            report.gaps()
        );
    }

    /// WP-08B FS-005 / WI-6b: an oid `cat-file` printed that is not UTF-8
    /// is a said gap, left out of the sets and never passed back to git as
    /// a rev-list argument.
    #[test]
    fn a_non_utf8_cat_file_oid_is_a_said_gap_and_never_passed_back_to_git() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        let head = "5".repeat(40);
        let handovers = [gone_note("gone/x", &head)];
        let mut cat_file = format!("{head}\n").into_bytes();
        cat_file.extend_from_slice(b"zz\xffzz\n");
        let runner = ByteRunner::default()
            .cat_file(0, &cat_file)
            .rev_list(0, b"");
        let report = base_report(&runner, temp.path(), &common, &main_branch(), &handovers);
        assert_eq!(
            report.get("gone/x"),
            Some(InBase {
                base: "main".to_string(),
                tip: head.clone(),
            })
        );
        assert_eq!(report.gaps().len(), 1, "{:?}", report.gaps());
        assert!(
            report.gaps()[0].contains("git cat-file") && report.gaps()[0].contains("not UTF-8"),
            "{:?}",
            report.gaps()
        );
        // Only the strictly decoded oid goes back to git as an argument.
        let calls = runner.calls.borrow();
        let rev_list = calls
            .iter()
            .find(|call| call.first().map(String::as_str) == Some("rev-list"))
            .expect("a rev-list");
        let args: Vec<&str> = rev_list.iter().map(String::as_str).collect();
        assert_eq!(
            args,
            ["rev-list", head.as_str(), "--not", "refs/heads/main"]
        );
    }

    /// WP-08B FS-005 / WI-6b: a rev-list line that is not UTF-8 is a said
    /// gap and left out of `lacking`; lossily decoded it could alias a
    /// recorded head and flip the in-base answer.
    #[test]
    fn a_non_utf8_rev_list_oid_is_a_said_gap_and_never_aliases_a_head() {
        let temp = tempfile::tempdir().unwrap();
        let common = temp.path().join(".git");
        fs::create_dir_all(&common).unwrap();
        // A recorded head holding a U+FFFD: lossy decoding of the rev-list
        // line below would alias this head into `lacking`.
        let head = "qq\u{FFFD}qq";
        let lacking_oid = "f".repeat(40);
        let handovers = [gone_note("gone/x", head), gone_note("gone/y", &lacking_oid)];
        let cat_file = format!("{head}\n{lacking_oid}\n").into_bytes();
        let mut rev_list = b"qq\xffqq\n".to_vec();
        rev_list.extend_from_slice(lacking_oid.as_bytes());
        rev_list.push(b'\n');
        let runner = ByteRunner::default()
            .cat_file(0, &cat_file)
            .rev_list(0, &rev_list);
        let report = base_report(&runner, temp.path(), &common, &main_branch(), &handovers);
        // The unrepresentable line is not `head`: gone/x is in base...
        assert_eq!(
            report.get("gone/x"),
            Some(InBase {
                base: "main".to_string(),
                tip: head.to_string(),
            })
        );
        // ...and gone/y genuinely is lacking.
        assert_eq!(report.get("gone/y"), None);
        assert_eq!(report.gaps().len(), 1, "{:?}", report.gaps());
        assert!(
            report.gaps()[0].contains("git rev-list") && report.gaps()[0].contains("not UTF-8"),
            "{:?}",
            report.gaps()
        );
    }
}
