//! `toimija graph`: what is cooking in this clone, as the git graph of its
//! branches, each tip with three facts beside it:
//!
//! - **proof**: what sykli's receipts say of the commit (`sykli status
//!   --commit`). Toimija asks; it runs no check.
//! - **review**: the level of the review sykli keeps for the commit's tree
//!   (`refs/notes/sykli/review`), without its findings. A review answers for
//!   the base it was read against, so one read against another commit than
//!   the tip is measured against shows as `stale`.
//! - **who is there**: the open sessions on that branch, in any worktree of
//!   the clone, with their intent.
//!
//! The graph holds the base (`origin/main`) and every local branch not yet in
//! it. Read-only: it writes nothing and asks no network.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::Serialize;

use crate::command::CommandRunner;
use crate::sessions::{self, Liveness};

/// Where sykli keeps reviews: one git note per tree (`sykli-review.v1`).
const REVIEW_NOTES: &str = "refs/notes/sykli/review";
/// The longest intent shown beside a session.
const INTENT_WIDTH: usize = 60;

/// What sykli's receipts say of a commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "detail")]
pub enum Proof {
    Passed,
    Partial,
    Failed,
    /// sykli holds no receipt of the commit's tree.
    NotRun,
    /// sykli answered with a verdict this view does not name.
    Other(String),
    /// The commit carries no `sykli.json`: nothing gates it.
    NoGate,
    /// sykli could not be asked (not installed, or it gave no answer).
    Unknown(String),
}

/// The review kept for a commit's tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    Fine,
    Look,
    Blocking,
    /// Blocking, and a person let it cross.
    Overruled,
    /// A review is kept for the tree, but it was read against another base
    /// than the commit this tip is measured against. It says nothing of the
    /// tip as it stands.
    Stale,
    None,
    /// A note is there, but it is not a review this view can read.
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Present {
    pub agent: String,
    /// The name and role the session declared; absent where it declared
    /// none. Its own words, checked by nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub liveness: &'static str,
    pub intent: Option<String>,
    pub worktree: String,
}

impl Present {
    /// The session as it is shown: its agent, then the name and the role it
    /// declared, where it declared them (`codex salmon (reviewer)`).
    pub fn who(&self) -> String {
        let mut who = self.agent.clone();
        if let Some(name) = &self.name {
            who.push(' ');
            who.push_str(name);
        }
        if let Some(role) = &self.role {
            who.push_str(&format!(" ({role})"));
        }
        who
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tip {
    pub commit: String,
    pub branches: Vec<String>,
    pub subject: String,
    pub proof: Proof,
    pub review: Review,
    pub sessions: Vec<Present>,
    /// What sykli says of a person's approval of the tip's change
    /// (`sykli status --json`, the branch's `land`), only where a person is
    /// asked or sykli cannot say. Absent where nothing waits for a person.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<Approval>,
}

/// Where a person's approval of a tip's change stands, as sykli says it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Approval {
    /// `needed`, `stale` (kept against another tip of the base: approve
    /// again), `unreadable` (a note that is not an approval of the tree) or
    /// `unknown` (sykli cannot say, or its contract cannot be read).
    pub state: String,
    /// What waits for a person: the changed paths a `land.person` pattern
    /// covers, and `land itself` where the change alters what `land` means.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub waits: Vec<String>,
}

impl Approval {
    /// What waits, for a person or an agent to read: each path escaped as
    /// the packet writes one, so a filename forges no line or escape.
    pub fn waits_shown(&self) -> String {
        self.waits
            .iter()
            .map(|path| crate::path_codec::display(Path::new(path)))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Line {
    /// A branch tip or the base, after its graph prefix.
    Tip { graph: String, tip: Tip },
    /// Graph edges, or a commit no branch points at.
    Edge { graph: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Graph {
    pub schema: &'static str,
    pub base: Option<String>,
    pub lines: Vec<Line>,
    /// What could not be read; the graph is then partial.
    pub warnings: Vec<String>,
}

/// Asks what sykli says of a commit.
pub type Prover<'a> = &'a dyn Fn(&Path, &str) -> Proof;

pub fn build(
    runner: &dyn CommandRunner,
    repo_root: &Path,
    base: &str,
    prover: Prover<'_>,
) -> Result<Graph> {
    let mut warnings = Vec::new();
    // WP-08B WI-6b: the base commit id is an identity — compared against
    // tips and passed back to git — so it decodes strictly; an
    // unrepresentable answer is a said gap, not a lossy id and not
    // "no base ref".
    let mut base_gap = false;
    let base_id = git_bytes(
        runner,
        repo_root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{base}^{{commit}}"),
        ],
    )
    .ok()
    .and_then(|bytes| {
        match crate::git::strict_name(trim_ascii_end(&bytes), "base rev-parse output") {
            Ok(id) => Some(id),
            Err(reason) => {
                base_gap = true;
                warnings.push(format!(
                    "the base commit id could not be represented: {reason}"
                ));
                None
            }
        }
    });
    let base = base_id.as_ref().map(|_| base.to_string());
    if base.is_none() && !base_gap {
        warnings.push("no base ref here: every local branch is shown whole".to_string());
    }
    let mut log = vec![
        "log".to_string(),
        "--graph".to_string(),
        "--simplify-by-decoration".to_string(),
        // Short names, whatever log.decorate says in this clone.
        "--decorate=short".to_string(),
        "--decorate-refs=refs/heads/".to_string(),
        "--format=%x01%H%x02%T%x02%D%x02%s".to_string(),
        "--branches".to_string(),
    ];
    if let Some(base) = &base {
        // The base under its full ref name, however it was given; a base
        // that is no ref (a commit id) has no name to show.
        // WP-08B WI-6b: the full ref name is passed back to git as
        // --decorate-refs — an identity — so it decodes strictly, with a
        // said gap where it cannot be represented.
        let full = git_bytes(
            runner,
            repo_root,
            &["rev-parse", "--symbolic-full-name", base],
        )
        .ok()
        .and_then(|bytes| {
            match crate::git::strict_name(trim_ascii_end(&bytes), "base symbolic-full-name output")
            {
                Ok(name) => Some(name),
                Err(reason) => {
                    warnings.push(format!(
                        "the base ref name could not be represented: {reason}"
                    ));
                    None
                }
            }
        })
        .unwrap_or_default();
        if !full.is_empty() {
            log.insert(5, format!("--decorate-refs={full}"));
        }
        log.push(base.clone());
        // The base's own history is not what is cooking.
        log.push("--not".to_string());
        log.push(format!("{base}^@"));
    }
    let log: Vec<&str> = log.iter().map(String::as_str).collect();
    let text = git_bytes(runner, repo_root, &log)?;
    // The whole answer's trailing whitespace, as the lossy path trimmed.
    let text = trim_ascii_end(&text);

    let reviews = reviews(runner, repo_root, &mut warnings);
    let present = present(runner, repo_root, &mut warnings);
    let lines = text
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let Some(at) = line.iter().position(|byte| *byte == 0x01) else {
                // Display-only: the graph drawing stays lossy.
                return Some(Line::Edge {
                    graph: String::from_utf8_lossy(line).trim_end().to_string(),
                });
            };
            let (graph, commit) = (&line[..at], &line[at + 1..]);
            let graph = String::from_utf8_lossy(graph);
            // WP-08B WI-6b: the identity fields decode strictly; a line
            // whose identity cannot be represented is said and not shown,
            // never drawn with a lossy name that could alias another.
            let line = match log_line(commit) {
                Ok(line) => line,
                Err(reason) => {
                    warnings.push(format!(
                        "a commit in the graph could not be represented: {reason}; it is not shown"
                    ));
                    return None;
                }
            };
            let LogLine {
                sha,
                tree,
                refs,
                subject,
            } = line;
            let mut branches = branches(&refs);
            if branches.is_empty() && base_id.as_deref() == Some(sha.as_str()) {
                // The base is a tip under whatever it was named by; a commit
                // id is shown short.
                let named = base.as_deref().unwrap_or(sha.as_str());
                branches.push(if sha.starts_with(named) {
                    sha[..sha.len().min(7)].to_string()
                } else {
                    named.to_string()
                });
            }
            if branches.is_empty() {
                // Where branches part: a commit no branch points at.
                return Some(Line::Edge {
                    graph: format!("{graph}{}  (no branch)", &sha[..sha.len().min(7)]),
                });
            }
            let sessions = branches
                .iter()
                .flat_map(|branch| present.get(branch).cloned().unwrap_or_default())
                .collect();
            Some(Line::Tip {
                graph: graph.to_string(),
                tip: Tip {
                    commit: sha.clone(),
                    proof: prover(repo_root, &sha),
                    review: if base_id.as_deref() == Some(sha.as_str()) {
                        // The base is measured against nothing: its review
                        // is the one it was landed with.
                        review_of(runner, repo_root, reviews.get(&tree), &tree, Measured::Base)
                    } else {
                        review_of(
                            runner,
                            repo_root,
                            reviews.get(&tree),
                            &tree,
                            Measured::Against {
                                tip: sha.as_str(),
                                base: base_id.as_deref(),
                            },
                        )
                    },
                    branches,
                    subject,
                    sessions,
                    approval: None,
                },
            })
        })
        .collect();
    let mut lines: Vec<Line> = lines;
    // A base that no ref names can be simplified out of the log. It is the
    // commit everything here is measured against, so it is shown regardless.
    if let (Some(id), Some(named)) = (&base_id, &base) {
        let shown = lines.iter().any(|line| match line {
            Line::Tip { tip, .. } => &tip.commit == id,
            Line::Edge { .. } => false,
        });
        if !shown {
            // WP-08B WI-6b: the tree id is an identity — a map key,
            // compared against the note's tree — so it decodes strictly;
            // the subject is display-only and stays lossy.
            let detail = git_bytes(runner, repo_root, &["log", "-1", "--format=%T%x02%s", id])?;
            let detail = trim_ascii_end(&detail);
            let at = detail.iter().position(|byte| *byte == 0x02);
            let (tree, subject) = match at {
                Some(at) => (&detail[..at], &detail[at + 1..]),
                None => (detail, &[][..]),
            };
            let tree = crate::git::strict_name(trim_ascii_end(tree), "base tree id in graph log");
            match tree {
                Ok(tree) => {
                    let subject = String::from_utf8_lossy(subject);
                    let name = if id.starts_with(named.as_str()) {
                        id[..id.len().min(7)].to_string()
                    } else {
                        named.clone()
                    };
                    lines.push(Line::Tip {
                        // Labelled, not drawn: git left it out of the graph, so no
                        // position in it would be true.
                        graph: "base".to_string(),
                        tip: Tip {
                            commit: id.clone(),
                            branches: vec![name],
                            subject: subject.into_owned(),
                            proof: prover(repo_root, id),
                            review: review_of(
                                runner,
                                repo_root,
                                reviews.get(&tree),
                                &tree,
                                Measured::Base,
                            ),
                            sessions: Vec::new(),
                            approval: None,
                        },
                    });
                }
                Err(reason) => {
                    warnings.push(format!(
                        "the base commit's tree could not be represented: {reason}; it is not shown"
                    ));
                }
            }
        }
    }
    // A tip whose proof or review could not be read is a gap in the picture.
    for line in &lines {
        let Line::Tip { tip, .. } = line else {
            continue;
        };
        if let Proof::Unknown(why) = &tip.proof {
            let said = format!("proof is unknown: {why}");
            if !warnings.contains(&said) {
                warnings.push(said);
            }
        }
        if tip.review == Review::Unreadable {
            warnings.push(format!(
                "the review kept for {} could not be read",
                tip.branches.join(", ")
            ));
        }
    }
    Ok(Graph {
        schema: "toimija-graph.v1",
        base,
        lines,
        warnings,
    })
}

/// The branch names of a `%D` decoration, the checked-out one included.
fn branches(decoration: &str) -> Vec<String> {
    decoration
        .split(", ")
        .map(|name| name.strip_prefix("HEAD -> ").unwrap_or(name).trim())
        .filter(|name| !name.is_empty() && *name != "HEAD")
        .map(str::to_string)
        .collect()
}

/// One `git log` line's commit part, decoded (WP-08B FS-005 / WI-6b #324,
/// strict + said gap ratified 2026-12-27): the commit id, the tree id and
/// the %D decorations are identities — compared, passed back to git, used
/// as map keys — so they decode strictly, and a value that is not UTF-8
/// is a said gap, never a lossy string. The subject is display-only and
/// stays lossy.
#[derive(Debug)]
struct LogLine {
    sha: String,
    tree: String,
    refs: String,
    subject: String,
}

fn log_line(commit: &[u8]) -> Result<LogLine, String> {
    let mut fields = commit.splitn(4, |byte| *byte == 0x02);
    let sha = fields.next().unwrap_or_default();
    let tree = fields.next().unwrap_or_default();
    let refs = fields.next().unwrap_or_default();
    let subject = fields.next().unwrap_or_default();
    Ok(LogLine {
        sha: crate::git::strict_name(sha, "commit id in graph log")?,
        tree: crate::git::strict_name(tree, "tree id in graph log")?,
        refs: crate::git::strict_name(refs, "decorations in graph log")?,
        subject: String::from_utf8_lossy(subject).into_owned(),
    })
}

/// Every tree that has a review note, with the note's blob.
fn reviews(
    runner: &dyn CommandRunner,
    repo_root: &Path,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, String> {
    if git(
        runner,
        repo_root,
        &["rev-parse", "--verify", "--quiet", REVIEW_NOTES],
    )
    .is_err()
    {
        return BTreeMap::new();
    }
    match git_bytes(runner, repo_root, &["notes", "--ref", REVIEW_NOTES, "list"]) {
        Ok(list) => {
            let list = trim_ascii_end(&list);
            let mut reviews = BTreeMap::new();
            for line in list
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.is_empty())
            {
                let Some(at) = line.iter().position(|byte| *byte == b' ') else {
                    continue;
                };
                let (blob, tree) = (&line[..at], &line[at + 1..]);
                // WP-08B WI-6b: both oids are identities — the blob is
                // passed back to git, the tree keys the map — so they
                // decode strictly; an unrepresentable line is said and not
                // read, never lossy.
                match (
                    crate::git::strict_name(blob, "review note blob id"),
                    crate::git::strict_name(tree, "review note tree id"),
                ) {
                    (Ok(blob), Ok(tree)) => {
                        reviews.insert(tree, blob);
                    }
                    (Err(reason), _) | (_, Err(reason)) => {
                        warnings.push(format!(
                            "a review note could not be represented: {reason}; it is not read"
                        ));
                    }
                }
            }
            reviews
        }
        Err(error) => {
            warnings.push(format!("the reviews could not be listed: {error}"));
            BTreeMap::new()
        }
    }
}

/// What a tip's review is held against.
enum Measured<'a> {
    /// The base itself: nothing to measure it against.
    Base,
    /// A tip, against where it and the base part (their merge base).
    Against { tip: &'a str, base: Option<&'a str> },
}

/// The review kept for a tree, read from its note. A tip without a note costs
/// no git process; one with a note costs two, the note and the merge base.
fn review_of(
    runner: &dyn CommandRunner,
    repo_root: &Path,
    blob: Option<&String>,
    tree: &str,
    measured: Measured<'_>,
) -> Review {
    let Some(blob) = blob else {
        return Review::None;
    };
    // WP-08B WI-6b: the note's bytes are read as they are — serde_json
    // refuses invalid UTF-8, so a note that cannot be represented is
    // unreadable, never lossy-decoded into a verdict.
    let Ok(bytes) = git_bytes(runner, repo_root, &["cat-file", "blob", blob]) else {
        return Review::Unreadable;
    };
    let Ok(note) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Review::Unreadable;
    };
    // WP-08B REV-001/REV-002 (ratified 2026-12-27): a verdict is displayed
    // only from a typed `sykli-review.v1` record — the schema sykli writes,
    // the content tree equal to the tree the note is attached to, and
    // reviewer evidence (who reviewed, and whether independently). An
    // evidence-free or wrong-tree note is unreadable, never fine.
    if note["schema"].as_str() != Some("sykli-review.v1") {
        return Review::Unreadable;
    }
    if note["tree"].as_str() != Some(tree) {
        return Review::Unreadable;
    }
    if note["reviewer"].as_str().unwrap_or("").is_empty()
        // sykli records independence as exactly yes/no/unknown; any other
        // value is not the evidence the typed record carries (review
        // round 1, look).
        || !matches!(
            note["independent"].as_str(),
            Some("yes" | "no" | "unknown")
        )
    {
        return Review::Unreadable;
    }
    let level = (note["level"].as_str(), note["overruled"].is_null());
    if !matches!(level.0, Some("fine" | "look" | "blocking")) {
        return Review::Unreadable;
    }
    if let Measured::Against { tip, base } = measured {
        // A review answers only for the base it was read against.
        let Some(read_against) = note["base"].as_str() else {
            return Review::Unreadable;
        };
        // With no base there is nothing the review could have been read
        // against here. Otherwise git says where the two part: exit 1 is a
        // known answer (nothing in common), anything else is not an answer.
        let parts_at = match base {
            None => None,
            Some(base) => match runner.run(repo_root, "git", &["merge-base", tip, base]) {
                Ok(output) if output.status == 0 => {
                    // WP-08B WI-6b: the merge-base oid is compared against
                    // the note's recorded base — an identity — so it
                    // decodes strictly; an unrepresentable answer makes
                    // the review unreadable, never stale on a lossy id.
                    match crate::git::strict_name(
                        trim_ascii_end(&output.stdout),
                        "merge-base output",
                    ) {
                        Ok(oid) => Some(oid),
                        Err(_) => return Review::Unreadable,
                    }
                }
                Ok(output) if output.status == 1 => None,
                Ok(_) | Err(_) => return Review::Unreadable,
            },
        };
        if parts_at.as_deref() != Some(read_against) {
            return Review::Stale;
        }
    }
    match level {
        (Some("fine"), _) => Review::Fine,
        (Some("look"), _) => Review::Look,
        (Some("blocking"), true) => Review::Blocking,
        (Some("blocking"), false) => Review::Overruled,
        _ => Review::Unreadable,
    }
}

/// The open sessions of every worktree of the clone, by branch.
fn present(
    runner: &dyn CommandRunner,
    repo_root: &Path,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, Vec<Present>> {
    let mut by_branch: BTreeMap<String, Vec<Present>> = BTreeMap::new();
    let worktrees = match git(
        runner,
        repo_root,
        &["worktree", "list", "--porcelain", "-z"],
    ) {
        // NUL-separated: git quotes nothing, whatever the path holds.
        Ok(list) => list
            .split('\0')
            .filter_map(|line| line.strip_prefix("worktree "))
            .map(PathBuf::from)
            .collect(),
        Err(error) => {
            warnings.push(format!("the worktrees could not be listed: {error}"));
            vec![repo_root.to_path_buf()]
        }
    };
    for worktree in worktrees {
        // No sessions folder is no session; one that cannot be looked at is
        // a gap, since a live session may sit behind it.
        match std::fs::metadata(worktree.join(".toimija/sessions")) {
            Ok(found) if found.is_dir() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                warnings.push(format!(
                    "the sessions of {} could not be looked at: {error}",
                    worktree.display()
                ));
                continue;
            }
        }
        let report = match sessions::report(runner, &worktree) {
            Ok(report) => report,
            Err(error) => {
                warnings.push(format!(
                    "the sessions of {} could not be read: {error}",
                    worktree.display()
                ));
                continue;
            }
        };
        if report.coverage.status != crate::coverage::CoverageStatus::Available {
            // A marker that could not be read may be a live session.
            warnings.push(format!(
                "the sessions of {} were read only in part: {}",
                worktree.display(),
                report
                    .coverage
                    .reason
                    .as_deref()
                    .unwrap_or("a session marker could not be read")
            ));
        }
        for view in report.sessions {
            let liveness = match view.liveness {
                Liveness::Active => "live",
                Liveness::Stale => "stale",
            };
            let Some(branch) = view.marker.branch.clone() else {
                continue;
            };
            by_branch.entry(branch).or_default().push(Present {
                agent: view.agent_label().to_string(),
                name: view.marker.name.clone(),
                role: view.marker.role.clone(),
                liveness,
                intent: view.marker.intent.clone(),
                worktree: view.marker.worktree.clone(),
            });
        }
    }
    by_branch
}

/// What sykli's records say of a commit's gate beyond its verdict. Each
/// part is `None` or empty where sykli's answer does not say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gate {
    /// A run of the commit's tree is in progress: the tasks running now.
    pub running: Option<Vec<String>>,
    /// The tasks that failed in the run that decided a failed verdict.
    pub failed: Vec<String>,
    /// When the run that decided the verdict started, in Unix seconds.
    pub judged_at: Option<u64>,
    /// How long the tasks of the proof took.
    pub took: Option<Took>,
    /// Why sykli calls the commit's records a conflict, in its words.
    pub conflict: Option<String>,
    /// Direct reads the read-scope register denied while composing this
    /// answer, said in safe words (X-6) — never silently dropped (review
    /// finding: the call site discarded the structured gap with `.ok()`).
    pub gaps: Vec<String>,
}

/// How long a proof's tasks took to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Took {
    Seconds(u64),
    /// No task ran: every result came from sykli's cache.
    Cached,
}

/// What sykli says of a commit, asked of the installed sykli, with what it
/// says of the gate's runs: one sykli process.
pub fn sykli_said(repo_root: &Path, commit: &str) -> (Proof, Gate) {
    said_from("sykli", repo_root, commit)
}

/// WP-08B TOI-004 (ratified 2026-12-27): the deadline and output cap for
/// one tool child asked by the graph, the side pane or the command runner
/// (issue #328: the runner and the project view asked unbounded before).
pub(crate) const TOOL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);
pub(crate) const TOOL_OUTPUT_CAP: usize = 1 << 20; // 1 MiB

/// Why a bounded tool child did not answer.
#[derive(Debug)]
pub(crate) enum ToolFailed {
    /// The program was not found.
    NotFound,
    /// Killed at the deadline, over the output cap, or another failure —
    /// said with its reason.
    Said(String),
}

/// Kill the child's whole process group on Unix — descendants holding its
/// pipes die too — then reap the direct child (review round 2, look).
fn stop_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        // SAFETY: the child leads its own process group (process_group(0)
        // before spawn), so the group id is the child's pid; signal only
        // asks that group to die.
        if let Ok(pgid) = libc::pid_t::try_from(child.id()) {
            unsafe {
                libc::killpg(pgid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Read one pipe up to `cap` bytes on a thread, saying whether it overflowed.
fn read_capped<R: std::io::Read + Send + 'static>(
    mut pipe: R,
    cap: usize,
) -> std::thread::JoinHandle<(Vec<u8>, bool)> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut over = false;
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if buf.len() + n > cap {
                        let keep = cap.saturating_sub(buf.len());
                        buf.extend_from_slice(&chunk[..keep]);
                        over = true;
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                Err(_) => break,
            }
        }
        (buf, over)
    })
}

/// Run one tool child with a deadline and an output cap (WP-08B TOI-004,
/// ratified 2026-12-27): on timeout or over-cap the child is killed and
/// reaped and the failure is said — never a hang, never an unbounded read.
/// Both pipes are drained on threads so a full pipe never blocks the child.
pub(crate) fn bounded_tool_output(
    asked: &mut std::process::Command,
    deadline: std::time::Duration,
    cap: usize,
) -> Result<std::process::Output, ToolFailed> {
    bounded_tool(asked, deadline, cap, None)
}

/// As [`bounded_tool_output`], with `input` fed to the child's standard
/// input. The input is written on its own thread while both pipes drain,
/// so a child that fills its output pipe before reading its input cannot
/// deadlock the write, and the feed is awaited within the same deadline
/// as the readers (review round 1, look).
pub(crate) fn bounded_tool_input(
    asked: &mut std::process::Command,
    deadline: std::time::Duration,
    cap: usize,
    input: &[u8],
) -> Result<std::process::Output, ToolFailed> {
    bounded_tool(asked, deadline, cap, Some(input))
}

fn bounded_tool(
    asked: &mut std::process::Command,
    deadline: std::time::Duration,
    cap: usize,
    input: Option<&[u8]>,
) -> Result<std::process::Output, ToolFailed> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // The child leads its own process group, so a timeout kills the
        // descendants that inherited its pipes too: their readers see EOF
        // instead of leaking a thread and descriptors on every refresh
        // (review round 2, look).
        asked.process_group(0);
    }
    let mut child = asked
        .stdin(if input.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                ToolFailed::NotFound
            } else {
                ToolFailed::Said(format!("the tool could not be started: {error}"))
            }
        })?;
    // Feed the input on its own thread while the pipes drain, so a child
    // that fills its output pipe before reading its input cannot deadlock
    // the write.
    let writer = child.stdin.take().map(|mut stdin| {
        let input = input
            .expect("stdin is piped only when input is given")
            .to_vec();
        std::thread::spawn(move || {
            use std::io::Write as _;
            let written = stdin.write_all(&input);
            drop(stdin);
            written
        })
    });
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let out_handle = read_capped(stdout, cap);
    let err_handle = read_capped(stderr, cap);
    let started = std::time::Instant::now();
    // One deadline bounds the whole exchange — the child's exit AND both
    // pipes draining, and the input feed finished when there is one. A
    // descendant that inherits a pipe keeps it open after the direct child
    // dies, so the readers are polled, never joined unconditionally: a join
    // that outlives the deadline would defeat it (review round 1, blocking).
    // Unfinished readers are detached, not joined; they end when the pipe
    // eventually closes.
    let status = loop {
        let exited = match child.try_wait() {
            Ok(Some(status)) => Some(status),
            Ok(None) => None,
            Err(error) => {
                stop_child(&mut child);
                break Err(ToolFailed::Said(format!(
                    "the tool could not be waited on: {error}"
                )));
            }
        };
        // The input feed is awaited like the readers (review round 1,
        // look): a child that exited without reading its whole input leaves
        // the writer to fail on the closed pipe within a tick, and a
        // descendant holding the stdin pipe open bounds the call at the
        // deadline exactly as a held output pipe does.
        let fed = writer.as_ref().is_none_or(|writer| writer.is_finished());
        let drained = out_handle.is_finished() && err_handle.is_finished() && fed;
        if let (Some(status), true) = (exited, drained) {
            break Ok(status);
        }
        if started.elapsed() >= deadline {
            stop_child(&mut child);
            break Err(ToolFailed::Said(format!(
                "the tool did not answer within {}s",
                deadline.as_secs()
            )));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    // Join only what has finished; detach the rest rather than hang on a
    // pipe a descendant still holds.
    let (stdout, stdout_over) = if out_handle.is_finished() {
        out_handle.join().unwrap_or_default()
    } else {
        (Vec::new(), false)
    };
    let (stderr, stderr_over) = if err_handle.is_finished() {
        err_handle.join().unwrap_or_default()
    } else {
        (Vec::new(), false)
    };
    let status = status?;
    if stdout_over || stderr_over {
        return Err(ToolFailed::Said(format!(
            "the tool answered over the {cap} byte bound"
        )));
    }
    // The input feed, awaited within the deadline like the readers (review
    // round 1, look): on this path it has finished, so the join cannot
    // hang. A write that failed while the child succeeded means the child
    // never got its whole input, and that is said; where the child failed,
    // its own status and stderr say why. On the deadline path above, the
    // process-group kill ends the writer together with the child.
    if let Some(writer) = writer {
        match writer.join() {
            Ok(Ok(())) => {}
            Ok(Err(_)) if !status.success() => {}
            Ok(Err(error)) => {
                return Err(ToolFailed::Said(format!(
                    "the tool did not read its input: {error}"
                )));
            }
            Err(_) => {
                return Err(ToolFailed::Said(
                    "the stdin writer thread panicked".to_string(),
                ));
            }
        }
    }
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// As [`sykli_said`], of the sykli named.
pub fn said_from(sykli: &str, repo_root: &Path, commit: &str) -> (Proof, Gate) {
    let mut asked = std::process::Command::new(sykli);
    asked
        .current_dir(repo_root)
        .args(["status", "--commit", commit, "--json"]);
    // As for toimija's own git: no inherited GIT_DIR points sykli elsewhere.
    crate::command::scrub_git_location_env(&mut asked);
    let only = |proof: Proof| (proof, Gate::default());
    let output = match bounded_tool_output(&mut asked, TOOL_DEADLINE, TOOL_OUTPUT_CAP) {
        Ok(output) => output,
        Err(ToolFailed::NotFound) => match carries_contract(repo_root, commit) {
            // Without sykli the one thing still known is whether the commit
            // carries a contract at all: one that does not is gated by nothing.
            ContractAt::Absent => return only(Proof::NoGate),
            ContractAt::Carries => {
                return only(Proof::Unknown("sykli is not installed".to_string()));
            }
            ContractAt::Unknown(reason) => {
                return only(Proof::Unknown(format!(
                    "sykli is not installed; whether the commit carries a contract is unknown: {reason}"
                )));
            }
        },
        Err(ToolFailed::Said(reason)) => match carries_contract(repo_root, commit) {
            ContractAt::Absent => return only(Proof::NoGate),
            ContractAt::Carries => return only(Proof::Unknown(reason)),
            ContractAt::Unknown(git_reason) => {
                return only(Proof::Unknown(format!(
                    "{reason}; whether the commit carries a contract is unknown: {git_reason}"
                )));
            }
        },
    };
    let Ok(status) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        let said = String::from_utf8_lossy(&output.stderr);
        if said.contains("has no sykli.json") {
            return only(Proof::NoGate);
        }
        return only(Proof::Unknown("sykli gave no answer".to_string()));
    };
    let mut gate = gate_of(&status);
    // How long the proof took is in its receipt, not in sykli's answer.
    // The newest proof that ran its tasks says so; one that only served
    // the cache says that where no other does. A receipt read the
    // read-scope register denied is said in the gate's gaps, never
    // silently dropped (review finding).
    let (took, denials) = took_and_denials(&status, repo_root);
    gate.took = took
        .iter()
        .find(|took| matches!(took, Took::Seconds(_)))
        .or(took.first())
        .copied();
    gate.gaps = denials;
    (proof_of(&status), gate)
}

/// The took facts of one status document and the reads the read-scope
/// register denied while collecting them. T-6: the register allows the
/// direct receipt read only at a path the commit-status document names
/// (§6.7) inside the registered receipt locations of this repository;
/// anything else is denied, not read — a foreign document cannot widen
/// it — and the denial is said here rather than discarded.
fn took_and_denials(status: &serde_json::Value, repo_root: &Path) -> (Vec<Took>, Vec<String>) {
    let mut denials: Vec<String> = Vec::new();
    let took: Vec<Took> = proving_receipts(status)
        .iter()
        .filter_map(|(_, path)| {
            match crate::read_scope::named_receipt_path(status, path, repo_root) {
                Ok(path) => Some(path),
                Err(gap) => {
                    if !denials.contains(&gap.message) {
                        denials.push(gap.message);
                    }
                    None
                }
            }
        })
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .filter_map(|receipt| took_from(&receipt))
        .collect();
    (took, denials)
}

fn entries<'a>(status: &'a serde_json::Value, key: &str) -> &'a [serde_json::Value] {
    status[key].as_array().map_or(&[], Vec::as_slice)
}

/// The receipts that prove the commit, the newest first: when each run
/// started in milliseconds, and where its receipt is.
fn proving_receipts(status: &serde_json::Value) -> Vec<(u64, String)> {
    let mut proving: Vec<(u64, String)> = entries(status, "current")
        .iter()
        .filter(|receipt| receipt["judgement"] == "verified")
        .filter_map(|receipt| {
            Some((
                receipt["started_at_ms"].as_u64()?,
                receipt["receipt"].as_str()?.to_string(),
            ))
        })
        .collect();
    proving.sort_by(|a, b| b.cmp(a));
    proving
}

/// What sykli's answer says of the gate's runs. Nothing is made up: a part
/// the answer lacks stays empty.
fn gate_of(status: &serde_json::Value) -> Gate {
    let named = |run: &serde_json::Value, states: &[&str]| -> Vec<String> {
        entries(run, "tasks")
            .iter()
            .filter(|task| states.iter().any(|state| task["state"] == *state))
            .filter_map(|task| task["name"].as_str().map(str::to_owned))
            .collect()
    };
    let runs = entries(status, "runs");
    let running = runs
        .iter()
        .find(|run| run["state"] == "running" || run["state"] == "requested")
        .map(|run| named(run, &["running"]));
    let verdict = status["verdict"].as_str();
    // The newest receipt of the kind that decided the verdict.
    let decided = entries(status, "current")
        .iter()
        .filter(|receipt| match verdict {
            Some("passed") => receipt["judgement"] == "verified",
            Some("failed") => receipt["outcome"] == "failed",
            _ => false,
        })
        .max_by_key(|receipt| receipt["started_at_ms"].as_u64());
    let failed = match (verdict, decided) {
        (Some("failed"), Some(receipt)) => runs
            .iter()
            .find(|run| run["run"] == receipt["run"] && receipt["run"].is_string())
            .map(|run| named(run, &["failed", "errored"]))
            .unwrap_or_default(),
        (Some("failed"), None) => runs
            .iter()
            .find(|run| run["outcome"] == "failed")
            .map(|run| named(run, &["failed", "errored"]))
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    Gate {
        running,
        failed,
        judged_at: decided
            .and_then(|receipt| receipt["started_at_ms"].as_u64())
            .map(|ms| ms / 1000),
        took: None,
        conflict: status["conflict"].as_str().map(str::to_owned),
        gaps: Vec::new(),
    }
}

/// How long the tasks of a receipt took: from the start of its run to the
/// end of the last task that ran in it. A receipt that cannot be read says
/// nothing.
fn took_from(receipt: &str) -> Option<Took> {
    let receipt: serde_json::Value = serde_json::from_str(receipt).ok()?;
    let started = receipt["started_at_ms"].as_u64()?;
    let tasks = receipt["tasks"].as_array()?;
    let end = tasks
        .iter()
        .filter(|task| task["outcome"] != "cached")
        .filter_map(|task| Some(task["started_at_ms"].as_u64()? + task["duration_ms"].as_u64()?))
        .max();
    match end {
        Some(end) => Some(Took::Seconds(end.checked_sub(started)? / 1000)),
        None if tasks.is_empty() => None,
        None => Some(Took::Cached),
    }
}

/// The proof in sykli's answer. A pass stands on its receipt; any other
/// verdict is only as good as the runs sykli could read.
fn proof_of(status: &serde_json::Value) -> Proof {
    let unread = status["unreadable_runs"].as_array().map_or(0, Vec::len);
    match status["verdict"].as_str() {
        Some("passed") => Proof::Passed,
        Some(_) if unread > 0 => {
            Proof::Unknown(format!("sykli could not read {unread} of its runs"))
        }
        Some("partial") => Proof::Partial,
        Some("failed") => Proof::Failed,
        Some("none") => Proof::NotRun,
        Some(other) => Proof::Other(other.to_string()),
        None => Proof::Unknown("sykli gave no verdict".to_string()),
    }
}

/// `sykli status --json` of the clone at `repo_root`: every local branch,
/// in one sykli process. Why not, where sykli is absent or gives no
/// document.
pub fn sykli_branch_status(repo_root: &Path) -> Result<serde_json::Value, String> {
    branch_status_from("sykli", repo_root)
}

fn branch_status_from(sykli: &str, repo_root: &Path) -> Result<serde_json::Value, String> {
    let mut asked = std::process::Command::new(sykli);
    asked
        .current_dir(repo_root)
        .args(["status", "--json"])
        .stdin(std::process::Stdio::null());
    // As for toimija's own git: no inherited GIT_DIR points sykli elsewhere.
    crate::command::scrub_git_location_env(&mut asked);
    let output =
        bounded_tool_output(&mut asked, TOOL_DEADLINE, TOOL_OUTPUT_CAP).map_err(|failed| {
            match failed {
                ToolFailed::NotFound => "sykli is not installed".to_string(),
                ToolFailed::Said(reason) => reason,
            }
        })?;
    serde_json::from_slice::<serde_json::Value>(&output.stdout)
        .ok()
        .filter(|status| status["branches"].is_array())
        .ok_or_else(|| "sykli status gave no answer".to_string())
}

/// Give each tip what sykli says of a person's approval of its change, from
/// `status` (`sykli status --json`, or why it could not be asked). A tip is
/// given one only where a person is asked, the approval kept cannot be read,
/// or sykli cannot say; then a warning names it. The default branch's tip, as
/// sykli names it, is given none, nor is a commit that carries no contract
/// unless the base it lands on does (`base_has_contract`, asked of sykli's
/// base commit; a base whose contract read could not answer is not taken for
/// contract-less — the tip keeps what it is given, and a warning says why).
/// A sykli older than landing workflows
/// gives no `land` for any branch, and its hook asks nothing of a person.
pub fn with_approvals(
    graph: &mut Graph,
    status: &Result<serde_json::Value, String>,
    base_has_contract: &dyn Fn(&str) -> ContractAt,
) {
    let listed: &[serde_json::Value] = match status {
        Ok(status) => status["branches"].as_array().map_or(&[], Vec::as_slice),
        Err(_) => &[],
    };
    if status.is_ok() && !listed.iter().any(|branch| branch.get("land").is_some()) {
        return;
    }
    let unknown_approval = || Approval {
        state: "unknown".to_string(),
        waits: Vec::new(),
    };
    // The tip sykli measures every branch against: the default branch's.
    // Which tip that is is sykli's to say; where it does not, none is taken
    // for it, whatever base the graph is drawn against.
    let measured_against = status
        .as_ref()
        .ok()
        .and_then(|status| status["base"]["commit"].as_str());
    // A commit with no contract asks nothing of a person where the base has
    // none either (a repository that does not use sykli); where the base
    // has one, sykli's hook refuses taking it away. Asked once, and only
    // where there is such a commit. `None` is sykli naming no base commit,
    // which reads as today's "no contract at the base".
    let contract_at_base = std::cell::OnceCell::new();
    let (mut unknown, mut unreadable) = (Vec::new(), Vec::new());
    // The branches whose landing sykli could not say, for its warnings.
    let mut gaps: Vec<String> = Vec::new();
    for line in &mut graph.lines {
        let Line::Tip { tip, .. } = line else {
            continue;
        };
        let base = measured_against.is_some_and(|commit| tip.commit == commit);
        // Ungated only where the base definitively carries no contract (or
        // sykli named no base, as before): a base whose contract read could
        // not answer is not taken for contract-less — the tip keeps what it
        // is given, and the warning below says why (owner item 4). Asked
        // once, and only where a no-contract tip is examined, as before.
        let ungated = tip.proof == Proof::NoGate
            && !matches!(
                contract_at_base.get_or_init(|| measured_against.map(base_has_contract)),
                Some(ContractAt::Carries) | Some(ContractAt::Unknown(_))
            );
        if base || ungated {
            continue;
        }
        // What sykli says of the branch at this commit: one that has moved
        // since the graph was read is said of another commit.
        let land = tip.branches.iter().find_map(|name| {
            listed
                .iter()
                .find(|branch| {
                    branch["branch"] == name.as_str() && branch["commit"] == tip.commit.as_str()
                })
                .map(|branch| &branch["land"])
        });
        let approval = match land {
            // sykli did not answer, does not list the branch, or read it at
            // another commit.
            None => Some(unknown_approval()),
            Some(land) => approval_of(land),
        };
        let gap = match approval.as_ref().map(|approval| approval.state.as_str()) {
            Some("unknown") => Some(&mut unknown),
            Some("unreadable") => Some(&mut unreadable),
            _ => None,
        };
        if let Some(gap) = gap {
            gap.push(tip.branches.join(", "));
            gaps.extend(tip.branches.iter().cloned());
        }
        tip.approval = approval;
    }
    if !unknown.is_empty() {
        let why = match status {
            Err(why) => format!(" ({why})"),
            Ok(_) => String::new(),
        };
        graph.warnings.push(format!(
            "whether a person's approval is needed is unknown for: {}{why}",
            unknown.join(", ")
        ));
    }
    if !unreadable.is_empty() {
        graph.warnings.push(format!(
            "the approval kept for {} cannot be read",
            unreadable.join(", ")
        ));
    }
    if let Some(Some(ContractAt::Unknown(reason))) = contract_at_base.get() {
        graph.warnings.push(format!(
            "whether the base commit carries a contract is unknown: {reason}"
        ));
    }
    if let Ok(status) = status
        && !gaps.is_empty()
    {
        graph.warnings.extend(
            land_warnings(status, &gaps)
                .into_iter()
                .map(|warning| format!("sykli: {warning}")),
        );
    }
}

/// sykli's own warnings that say why it could not tell what a branch's
/// landing waits for, of `branches` and of every branch: not every warning
/// it gives, only those that leave a landing unknown or unreadable.
fn land_warnings(status: &serde_json::Value, branches: &[String]) -> Vec<String> {
    const EVERY: [&str; 2] = [
        "the approvals could not be listed",
        "the paths each branch changes are unknown",
    ];
    const ONE: [&str; 2] = [
        "what it needs to land is unknown",
        "the approval kept for its tree",
    ];
    status["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .filter(|warning| {
            EVERY.iter().any(|said| warning.starts_with(said))
                || branches.iter().any(|branch| {
                    warning
                        .strip_prefix(branch.as_str())
                        .and_then(|rest| rest.strip_prefix(": "))
                        .is_some_and(|rest| ONE.iter().any(|said| rest.starts_with(said)))
                })
        })
        // sykli's words may quote what git said of a path: escaped too.
        .map(|warning| crate::path_codec::display(Path::new(warning)))
        .collect()
}

/// A branch's `land`, as `sykli status --json` gives it, where it asks
/// something of a person or cannot say. Null (a contract sykli cannot read),
/// an approval sykli calls `unknown` or gives none, or a word this view
/// does not know is `unknown`.
fn approval_of(land: &serde_json::Value) -> Option<Approval> {
    let state = land["approval"].as_str();
    if matches!(state, Some("-" | "behind" | "not-needed" | "approved")) {
        return None;
    }
    let Some(state @ ("needed" | "stale" | "unreadable")) = state else {
        return Some(Approval {
            state: "unknown".to_string(),
            waits: Vec::new(),
        });
    };
    let needs = &land["needs"];
    let mut waits: Vec<String> = needs["touched"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|path| path.as_str().map(str::to_string))
        .collect();
    if needs["changes_land"] == true {
        waits.push("land itself".to_string());
    }
    Some(Approval {
        state: state.to_string(),
        waits,
    })
}

/// Whether a commit carries a sykli contract, as git could say it.
/// `Unknown` is a said gap — git could not answer within the bound — never
/// a confident "no contract": the raw `git cat-file -e` this replaces
/// waited unbounded, and a hang or a failed spawn read as "no contract"
/// (PR #330 follow-up, owner item 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractAt {
    /// The commit carries a contract (`sykli.json` or `sykli.rs`).
    Carries,
    /// git answered: no contract is there.
    Absent,
    /// git could not answer within the bound; the reason is said.
    Unknown(String),
}

pub fn carries_contract(repo_root: &Path, commit: &str) -> ContractAt {
    carries_contract_with(&crate::command::BoundedCommandRunner, repo_root, commit)
}

/// [`carries_contract`] with the runner given, so a test can say what git
/// answers. The bound itself lives in [`crate::command::BoundedCommandRunner`]
/// and is pinned by its own tests. A contract read that cannot answer is
/// `Unknown`; one that answers "not there" is `Absent`; any contract there
/// is `Carries`.
fn carries_contract_with(
    runner: &dyn crate::command::CommandRunner,
    repo_root: &Path,
    commit: &str,
) -> ContractAt {
    // Every failure is kept and said, none overwritten: a later failed read
    // must not hide an earlier one's reason behind a generic note (review
    // round 2, look).
    let mut reasons: Vec<String> = Vec::new();
    // Asked once, and only where a read failed: whether this clone could
    // fetch the object the read missed.
    let partial = std::cell::OnceCell::new();
    // The config read's own failure, said once at the end.
    let mut partial_unasked: Option<String> = None;
    for contract in ["sykli.json", "sykli.rs"] {
        // Pinned to this repository: no inherited GIT_DIR answers for another.
        match runner.run(
            repo_root,
            "git",
            &["cat-file", "-e", &format!("{commit}:{contract}")],
        ) {
            Ok(output) if output.status == 0 => return ContractAt::Carries,
            Ok(output) => {
                // git answered "not there" — but the runner forbids lazy
                // fetch, so in a partial clone a missing object may be one
                // fetching is forbidden to fetch. That is not a definitive
                // "no contract": say unknown (review round 1, blocking).
                match partial.get_or_init(|| crate::work::partial_clone_asked(runner, repo_root)) {
                    Ok(true) => reasons.push(format!(
                        "git cat-file -e exited {} in a partial clone, which could fetch \
                         {commit}:{contract}; fetching is forbidden",
                        output.status
                    )),
                    // A full clone: git's "not there" is definitive.
                    Ok(false) => {}
                    // The config read itself could not answer, so the
                    // non-zero read cannot be read as "not there" either:
                    // say both, never Absent (review round 2, blocking).
                    Err(ask) => {
                        reasons.push(format!(
                            "git cat-file -e exited {} for {commit}:{contract}",
                            output.status
                        ));
                        if partial_unasked.is_none() {
                            partial_unasked = Some(ask.clone());
                        }
                    }
                }
            }
            Err(error) => reasons.push(error.to_string()),
        }
    }
    if let Some(ask) = partial_unasked {
        reasons.push(ask);
    }
    if reasons.is_empty() {
        ContractAt::Absent
    } else {
        ContractAt::Unknown(reasons.join("; "))
    }
}

pub fn render_text(graph: &Graph) -> String {
    let mut out = String::new();
    let tips: Vec<&Tip> = graph
        .lines
        .iter()
        .filter_map(|line| match line {
            Line::Tip { tip, .. } => Some(tip),
            Line::Edge { .. } => None,
        })
        .collect();
    let names = |tip: &Tip| tip.branches.join(", ");
    let name_width = tips.iter().map(|tip| names(tip).len()).max().unwrap_or(0);
    let graph_width = graph
        .lines
        .iter()
        // Only tips are padded: an edge line carries its own text.
        .filter_map(|line| match line {
            Line::Tip { graph, .. } => Some(graph.trim_end().chars().count()),
            Line::Edge { .. } => None,
        })
        .max()
        .unwrap_or(0);
    for line in &graph.lines {
        match line {
            Line::Edge { graph } => {
                let _ = writeln!(out, "{graph}");
            }
            Line::Tip { graph, tip } => {
                let _ = write!(
                    out,
                    "{:<graph_width$} {}  {:<name_width$}  {:<8}  review: {:<9}",
                    graph.trim_end(),
                    &tip.commit[..tip.commit.len().min(7)],
                    names(tip),
                    proof_word(&tip.proof),
                    review_word(&tip.review),
                );
                if let Some(approval) = &tip.approval {
                    let _ = write!(out, "  person: {}", approval.state);
                    if !approval.waits.is_empty() {
                        let _ = write!(out, " ({})", approval.waits_shown());
                    }
                }
                for (index, session) in tip.sessions.iter().enumerate() {
                    out.push_str(if index == 0 { "  " } else { "; " });
                    let _ = write!(out, "{} {}", session.who(), session.liveness);
                    match &session.intent {
                        Some(intent) => {
                            let _ = write!(out, ": \"{}\"", shorten(intent));
                        }
                        None => out.push_str(": intent not given"),
                    }
                }
                out.truncate(out.trim_end().len());
                out.push('\n');
            }
        }
    }
    if tips.is_empty() {
        out.push_str("No branches here.\n");
    }
    for warning in &graph.warnings {
        let _ = writeln!(out, "warning: {warning}");
    }
    out
}

fn proof_word(proof: &Proof) -> &str {
    match proof {
        Proof::Passed => "proven",
        Proof::Partial => "partial",
        Proof::Failed => "FAILED",
        Proof::NotRun => "not run",
        Proof::Other(word) => word,
        Proof::NoGate => "no gate",
        Proof::Unknown(_) => "unknown",
    }
}

fn review_word(review: &Review) -> &'static str {
    match review {
        Review::Fine => "fine",
        Review::Look => "look",
        Review::Blocking => "BLOCKING",
        Review::Overruled => "overruled",
        Review::Stale => "stale",
        Review::None => "none",
        Review::Unreadable => "unreadable",
    }
}

fn shorten(intent: &str) -> String {
    let line = intent.lines().next().unwrap_or_default();
    match line.char_indices().nth(INTENT_WIDTH) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_string(),
    }
}

fn git(runner: &dyn CommandRunner, repo_root: &Path, args: &[&str]) -> Result<String> {
    let bytes = git_bytes(runner, repo_root, args)?;
    // Display-only callers keep the lossy decode (WP-08B WI-6b); identity
    // callers use git_bytes and decode strictly themselves.
    Ok(String::from_utf8_lossy(&bytes).trim_end().to_string())
}

/// The raw bytes of a git answer, for reads whose content is an identity
/// — an oid, a ref name, a decoration — decoded strictly by the caller
/// (WP-08B FS-005 / WI-6b #324, strict + said gap ratified 2026-12-27).
fn git_bytes(runner: &dyn CommandRunner, repo_root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = runner.run(repo_root, "git", args)?;
    if output.status != 0 {
        bail!("git {}: {}", args.join(" "), output.stderr_lossy().trim());
    }
    Ok(output.stdout)
}

/// Trim the trailing ASCII whitespace git terminates an answer with, on
/// bytes — before the strict decode, so the decode sees the value itself.
fn trim_ascii_end(bytes: &[u8]) -> &[u8] {
    let end = bytes
        .iter()
        .rposition(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
        .map_or(0, |at| at + 1);
    &bytes[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::ProcessCommandRunner;
    use std::fs;

    fn run(root: &Path, args: &[&str]) -> String {
        git(&ProcessCommandRunner, root, args).unwrap()
    }

    /// `origin/main` at the first commit; `work` one commit ahead of it and
    /// checked out; `other` one different commit ahead.
    fn repo() -> Option<tempfile::TempDir> {
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        run(root, &["init", "-q", "-b", "main"]);
        run(root, &["config", "user.email", "toimija@example.invalid"]);
        run(root, &["config", "user.name", "Toimija Test"]);
        fs::write(root.join("a.txt"), "a\n").unwrap();
        run(root, &["add", "-A"]);
        run(root, &["commit", "-q", "-m", "first"]);
        run(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        run(root, &["checkout", "-q", "-b", "other"]);
        fs::write(root.join("o.txt"), "o\n").unwrap();
        run(root, &["add", "-A"]);
        run(root, &["commit", "-q", "-m", "other work"]);
        run(root, &["checkout", "-q", "-b", "work", "main"]);
        fs::write(root.join("w.txt"), "w\n").unwrap();
        run(root, &["add", "-A"]);
        run(root, &["commit", "-q", "-m", "the work"]);
        Some(dir)
    }

    fn tips(graph: &Graph) -> Vec<&Tip> {
        graph
            .lines
            .iter()
            .filter_map(|line| match line {
                Line::Tip { tip, .. } => Some(tip),
                Line::Edge { .. } => None,
            })
            .collect()
    }

    /// A well-formed `sykli-review.v1` note, as sykli writes it: the typed
    /// record a verdict is displayed from (WP-08B REV-001/REV-002, ratified
    /// 2026-12-27). `overruled` is the JSON value of that field.
    fn review_note(tree: &str, head: &str, base: &str, level: &str, overruled: &str) -> String {
        format!(
            r#"{{"schema":"sykli-review.v1","tree":"{tree}","head":"{head}","base":"{base}","level":"{level}","findings":[],"reviewer":"codex","authors":["ada"],"independent":"yes","at":1,"overruled":{overruled}}}"#
        )
    }

    fn tip<'a>(graph: &'a Graph, branch: &str) -> &'a Tip {
        tips(graph)
            .into_iter()
            .find(|tip| tip.branches.iter().any(|name| name == branch))
            .unwrap_or_else(|| panic!("no tip for {branch}"))
    }

    #[test]
    fn every_branch_not_in_the_base_is_a_tip_with_its_proof_and_review() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let work_tree = run(root, &["rev-parse", "work^{tree}"]);
        let other_tree = run(root, &["rev-parse", "other^{tree}"]);
        let note = |tree: &str, json: &str| {
            run(
                root,
                &[
                    "notes",
                    "--ref",
                    REVIEW_NOTES,
                    "add",
                    "-f",
                    "-m",
                    json,
                    tree,
                ],
            );
        };
        let base = run(root, &["rev-parse", "origin/main"]);
        let work = run(root, &["rev-parse", "work"]);
        let other = run(root, &["rev-parse", "other"]);
        note(
            &work_tree,
            &review_note(&work_tree, &work, &base, "look", "null"),
        );
        note(
            &other_tree,
            &review_note(
                &other_tree,
                &other,
                &base,
                "blocking",
                r#"{"why":"accepted","at":1}"#,
            ),
        );
        let prover = |_: &Path, commit: &str| {
            if commit == work {
                Proof::Passed
            } else {
                Proof::NotRun
            }
        };

        let graph = build(&ProcessCommandRunner, root, "origin/main", &prover).unwrap();
        assert_eq!(tips(&graph).len(), 3, "{graph:#?}");
        assert_eq!(tip(&graph, "work").proof, Proof::Passed);
        assert_eq!(tip(&graph, "work").review, Review::Look);
        assert_eq!(tip(&graph, "other").proof, Proof::NotRun);
        assert_eq!(tip(&graph, "other").review, Review::Overruled);
        let base = tip(&graph, "origin/main");
        assert!(base.branches.contains(&"main".to_string()), "{base:?}");
        assert_eq!(base.review, Review::None);

        let text = render_text(&graph);
        assert!(text.contains("proven"), "{text}");
        assert!(text.contains("review: look"), "{text}");
        assert!(text.contains("review: overruled"), "{text}");
        assert!(text.contains("not run"), "{text}");
        assert!(
            !text.contains("accepted"),
            "no review detail is shown: {text}"
        );
    }

    #[test]
    fn a_blocking_review_and_a_failed_proof_stand_out_and_a_bad_note_is_not_a_review() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let work_tree = run(root, &["rev-parse", "work^{tree}"]);
        let other_tree = run(root, &["rev-parse", "other^{tree}"]);
        let base = run(root, &["rev-parse", "origin/main"]);
        let work = run(root, &["rev-parse", "work"]);
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-m",
                &review_note(&work_tree, &work, &base, "blocking", "null"),
                &work_tree,
            ],
        );
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-m",
                "not json",
                &other_tree,
            ],
        );
        let failed = |_: &Path, _: &str| Proof::Failed;
        let graph = build(&ProcessCommandRunner, root, "origin/main", &failed).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Blocking);
        assert_eq!(tip(&graph, "other").review, Review::Unreadable);
        let text = render_text(&graph);
        assert!(text.contains("review: BLOCKING"), "{text}");
        assert!(text.contains("FAILED"), "{text}");
        assert!(text.contains("review: unreadable"), "{text}");
    }

    /// Reviews are sykli's: one note per tree under its ref, and no other ref
    /// is read.
    #[test]
    fn reviews_are_read_from_syklis_notes_and_from_no_other_ref() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let base = run(root, &["rev-parse", "origin/main"]);
        let note = |notes: &str, branch: &str| {
            let tree = run(root, &["rev-parse", &format!("{branch}^{{tree}}")]);
            let head = run(root, &["rev-parse", branch]);
            let fine = review_note(&tree, &head, &base, "fine", "null");
            run(root, &["notes", "--ref", notes, "add", "-m", &fine, &tree]);
        };
        note("refs/notes/sykli/review", "work");
        note("refs/notes/toimija/review", "other");
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Fine);
        assert_eq!(tip(&graph, "other").review, Review::None);
    }

    /// WP-08B REV-001 (ratified 2026-12-27): an evidence-free note is never
    /// a fine. The typed checks removed, the evidence-free note below would
    /// display as fine and this test goes red.
    #[test]
    fn an_evidence_free_note_is_unreadable_never_fine() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let base = run(root, &["rev-parse", "origin/main"]);
        let tree = run(root, &["rev-parse", "work^{tree}"]);
        let head = run(root, &["rev-parse", "work"]);
        // The old minimal shape: a level and a base, no schema, no tree, no
        // reviewer evidence.
        let bare = format!(r#"{{"level":"fine","base":"{base}","overruled":null}}"#);
        run(
            root,
            &["notes", "--ref", REVIEW_NOTES, "add", "-m", &bare, &tree],
        );
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Unreadable);
        let text = render_text(&graph);
        assert!(!text.contains("review: fine"), "{text}");
        assert!(
            graph.warnings.iter().any(|w| w.contains("work")),
            "{:?}",
            graph.warnings
        );

        // The same note complete in every field but the reviewer evidence.
        let no_reviewer = format!(
            r#"{{"schema":"sykli-review.v1","tree":"{tree}","head":"{head}","base":"{base}","level":"fine","findings":[],"authors":["ada"],"at":1,"overruled":null}}"#
        );
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-f",
                "-m",
                &no_reviewer,
                &tree,
            ],
        );
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Unreadable);

        // Complete in every field but the schema: another schema is not a
        // review this view can read, whatever else it carries.
        let wrong_schema = format!(
            r#"{{"schema":"sykli-review.v0","tree":"{tree}","head":"{head}","base":"{base}","level":"fine","findings":[],"reviewer":"codex","authors":["ada"],"independent":"yes","at":1,"overruled":null}}"#
        );
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-f",
                "-m",
                &wrong_schema,
                &tree,
            ],
        );
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Unreadable);

        // Reviewer evidence present but arbitrary: independence is exactly
        // yes/no/unknown in sykli's record, not any string (review round 1,
        // look).
        let wrong_independent = format!(
            r#"{{"schema":"sykli-review.v1","tree":"{tree}","head":"{head}","base":"{base}","level":"fine","findings":[],"reviewer":"codex","authors":["ada"],"independent":"banana","at":1,"overruled":null}}"#
        );
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-f",
                "-m",
                &wrong_independent,
                &tree,
            ],
        );
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Unreadable);

        // Positive control: the complete typed record displays its verdict.
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-f",
                "-m",
                &review_note(&tree, &head, &base, "fine", "null"),
                &tree,
            ],
        );
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Fine);
    }

    /// WP-08B REV-002 (ratified 2026-12-27): a note whose content names
    /// another tree than the one it is attached to is unreadable. The tree
    /// check removed, it would display as fine and this test goes red.
    #[test]
    fn a_note_naming_another_tree_is_unreadable() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let base = run(root, &["rev-parse", "origin/main"]);
        let work_tree = run(root, &["rev-parse", "work^{tree}"]);
        let other_tree = run(root, &["rev-parse", "other^{tree}"]);
        let head = run(root, &["rev-parse", "work"]);
        // Attached to work's tree, but its content names other's tree.
        let wrong_tree = review_note(&other_tree, &head, &base, "fine", "null");
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-m",
                &wrong_tree,
                &work_tree,
            ],
        );
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Unreadable);
        let text = render_text(&graph);
        assert!(!text.contains("review: fine"), "{text}");
    }

    /// A review answers for the base it was read against. Where the tip is
    /// now measured against another commit, the review is stale, whatever it
    /// said, and is never shown as its level.
    #[test]
    fn a_review_read_against_another_base_is_stale_never_its_level() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let note = |branch: &str, base: &str, level: &str, overruled: &str| {
            let tree = run(root, &["rev-parse", &format!("{branch}^{{tree}}")]);
            let head = run(root, &["rev-parse", branch]);
            let json = review_note(&tree, &head, base, level, overruled);
            run(
                root,
                &["notes", "--ref", REVIEW_NOTES, "add", "-m", &json, &tree],
            );
        };
        // Read against a commit that is not where `work` and the base part.
        let elsewhere = run(root, &["rev-parse", "other"]);
        note("work", &elsewhere, "fine", "null");
        note("other", &elsewhere, "blocking", r#"{"why":"x","at":1}"#);
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Stale);
        assert_eq!(tip(&graph, "other").review, Review::Stale);
        let text = render_text(&graph);
        assert!(text.contains("review: stale"), "{text}");
        assert!(!text.contains("review: fine"), "{text}");
        assert!(!text.contains("overruled"), "{text}");
        let json = serde_json::to_string(&graph).unwrap();
        assert!(json.contains(r#""review":"stale""#), "{json}");

        // The base moves on: a review that held for the earlier base is stale.
        let first = run(root, &["rev-parse", "origin/main"]);
        let tree = run(root, &["rev-parse", "work^{tree}"]);
        let head = run(root, &["rev-parse", "work"]);
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-f",
                "-m",
                &review_note(&tree, &head, &first, "fine", "null"),
                &tree,
            ],
        );
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Fine);
        run(root, &["checkout", "-q", "work"]);
        run(root, &["merge", "-q", "--no-edit", "other"]);
        run(root, &["update-ref", "refs/remotes/origin/main", "other"]);
        let merged_tree = run(root, &["rev-parse", "work^{tree}"]);
        let merged_head = run(root, &["rev-parse", "work"]);
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-f",
                "-m",
                &review_note(&merged_tree, &merged_head, &first, "fine", "null"),
                &merged_tree,
            ],
        );
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Stale);

        // A note that names no base is not a review this view can place:
        // complete in every other field, so the base check is what refuses it.
        let no_base = format!(
            r#"{{"schema":"sykli-review.v1","tree":"{merged_tree}","head":"{merged_head}","level":"fine","findings":[],"reviewer":"codex","authors":["ada"],"independent":"yes","at":1,"overruled":null}}"#
        );
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-f",
                "-m",
                &no_base,
                &merged_tree,
            ],
        );
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Unreadable);
    }

    /// A git that fails when asked where a tip and the base part.
    struct NoMergeBase;

    impl CommandRunner for NoMergeBase {
        fn run(
            &self,
            cwd: &Path,
            program: &str,
            args: &[&str],
        ) -> std::io::Result<crate::command::CommandOutput> {
            if args.first() == Some(&"merge-base") {
                return Ok(crate::command::CommandOutput {
                    status: 128,
                    stdout: Vec::new(),
                    stderr: b"fatal: could not read".to_vec(),
                });
            }
            ProcessCommandRunner.run(cwd, program, args)
        }
    }

    /// A runner that answers one git read with fixed bytes and delegates
    /// every other read to the real git (WP-08B WI-6b vectors).
    struct Intercept {
        matches: fn(&[&str]) -> bool,
        status: i32,
        stdout: Vec<u8>,
    }

    impl CommandRunner for Intercept {
        fn run(
            &self,
            cwd: &Path,
            program: &str,
            args: &[&str],
        ) -> std::io::Result<crate::command::CommandOutput> {
            if (self.matches)(args) {
                return Ok(crate::command::CommandOutput {
                    status: self.status,
                    stdout: self.stdout.clone(),
                    stderr: Vec::new(),
                });
            }
            ProcessCommandRunner.run(cwd, program, args)
        }
    }

    /// WP-08B FS-005 / WI-6b (#324): the graph log's identity fields — the
    /// commit id, the tree id, the %D decorations — decode strictly; a
    /// non-UTF-8 value is a said gap, never a lossy string. The subject is
    /// display-only and stays lossy. The strict decodes removed, the lossy
    /// values appear and this goes red.
    #[test]
    fn graph_log_identity_fields_decode_strictly() {
        let ok = log_line(b"abc123\x02tree456\x02HEAD -> work, origin/main\x02the subject")
            .expect("valid UTF-8 decodes");
        assert_eq!(ok.sha, "abc123");
        assert_eq!(ok.tree, "tree456");
        assert_eq!(ok.refs, "HEAD -> work, origin/main");
        assert_eq!(ok.subject, "the subject");
        for (line, what) in [
            (
                &b"bad\xffsha\x02tree\x02refs\x02subj"[..],
                "commit id in graph log",
            ),
            (
                &b"sha\x02bad\xfftree\x02refs\x02subj"[..],
                "tree id in graph log",
            ),
            (
                &b"sha\x02tree\x02bad\xffrefs\x02subj"[..],
                "decorations in graph log",
            ),
        ] {
            let error = log_line(line).unwrap_err();
            assert!(error.contains("not UTF-8"), "{error}");
            assert!(error.contains(what), "{error}");
        }
        // The subject is display-only: a non-UTF-8 byte there stays lossy.
        let line =
            log_line(b"sha\x02tree\x02refs\x02bad\xffsubj").expect("subject is display-only");
        assert!(line.subject.contains('\u{FFFD}'));
    }

    /// A runner whose `git log --graph` answer carries a non-UTF-8 byte at
    /// the start of the first commit line's %D field (WP-08B WI-6b vector).
    struct BadDecoration;

    impl CommandRunner for BadDecoration {
        fn run(
            &self,
            cwd: &Path,
            program: &str,
            args: &[&str],
        ) -> std::io::Result<crate::command::CommandOutput> {
            let output = ProcessCommandRunner.run(cwd, program, args)?;
            if args.first() == Some(&"log") && args.contains(&"--graph") && output.status == 0 {
                let mut stdout = output.stdout.clone();
                if let Some(start) = stdout.iter().position(|byte| *byte == 0x01) {
                    let commit = &stdout[start + 1..];
                    let mut seps = commit
                        .iter()
                        .enumerate()
                        .filter(|(_, byte)| **byte == 0x02)
                        .map(|(at, _)| at);
                    // sha \x02 tree \x02 |refs... — insert at the refs start.
                    if let (Some(_), Some(tree_end)) = (seps.next(), seps.next()) {
                        stdout.insert(start + 1 + tree_end + 1, 0xff);
                    }
                }
                return Ok(crate::command::CommandOutput {
                    status: output.status,
                    stdout,
                    stderr: output.stderr,
                });
            }
            Ok(output)
        }
    }

    /// WP-08B WI-6b: a %D decoration that is not UTF-8 is a said gap — the
    /// commit is not drawn with a lossy branch name that could alias
    /// another, and no U+FFFD identity reaches the tips. The strict decode
    /// removed, the lossy name is drawn and no warning is said: red.
    #[test]
    fn an_unrepresentable_decoration_is_said_and_not_drawn() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&BadDecoration, root, "origin/main", &none).unwrap();
        assert!(
            graph
                .warnings
                .iter()
                .any(|warning| warning.contains("a commit in the graph could not be represented")),
            "the gap is said: {:?}",
            graph.warnings
        );
        for tip in tips(&graph) {
            assert!(
                !tip.branches.iter().any(|name| name.contains('\u{FFFD}')),
                "no lossy branch identity: {:?}",
                tip.branches
            );
            assert!(!tip.commit.contains('\u{FFFD}'), "{}", tip.commit);
        }
    }

    /// WP-08B WI-6b: a merge-base answer that is not UTF-8 makes the review
    /// unreadable — never stale on a lossy oid. The strict decode removed,
    /// the lossy oid mismatches the recorded base and the review reads
    /// stale, which is this test's red.
    #[test]
    fn an_unrepresentable_merge_base_makes_the_review_unreadable_not_stale() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        // A note read against the real merge-base: with a true answer the
        // review is fine.
        let tree = run(root, &["rev-parse", "work^{tree}"]);
        let head = run(root, &["rev-parse", "work"]);
        let base = run(root, &["merge-base", "work", "origin/main"]);
        let json = review_note(&tree, &head, &base, "fine", "null");
        run(
            root,
            &["notes", "--ref", REVIEW_NOTES, "add", "-m", &json, &tree],
        );
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Fine);
        // With an unrepresentable merge-base answer: unreadable, not stale.
        let runner = Intercept {
            matches: |args| args.first() == Some(&"merge-base"),
            status: 0,
            stdout: b"bad\xffoid\n".to_vec(),
        };
        let graph = build(&runner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Unreadable);
    }

    /// WP-08B WI-6b: a review-note listing line that is not UTF-8 is said
    /// and not read — both oids are identities (the blob is passed back to
    /// git, the tree keys the map). The strict decode removed, the lossy
    /// line is read silently: red.
    #[test]
    fn an_unrepresentable_review_note_listing_is_said_and_not_read() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        // A real note, so the notes ref exists and the listing is asked.
        let tree = run(root, &["rev-parse", "work^{tree}"]);
        let head = run(root, &["rev-parse", "work"]);
        let json = review_note(&tree, &head, "", "fine", "null");
        run(
            root,
            &["notes", "--ref", REVIEW_NOTES, "add", "-m", &json, &tree],
        );
        let runner = Intercept {
            matches: |args| args.first() == Some(&"notes") && args.last() == Some(&"list"),
            status: 0,
            stdout: b"bad\xffblob treeoid\n".to_vec(),
        };
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&runner, root, "origin/main", &none).unwrap();
        assert!(
            graph
                .warnings
                .iter()
                .any(|warning| warning.contains("a review note could not be represented")),
            "the gap is said: {:?}",
            graph.warnings
        );
    }

    /// WP-08B WI-6b: a base commit id that is not UTF-8 is a said gap — not
    /// a lossy id, and not misread as "no base ref here". The strict decode
    /// removed, the lossy id is kept and no gap is said: red.
    #[test]
    fn an_unrepresentable_base_id_is_a_said_gap_not_no_base_ref() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let runner = Intercept {
            matches: |args| args.iter().any(|arg| arg.ends_with("^{commit}")),
            status: 0,
            stdout: b"bad\xffoid\n".to_vec(),
        };
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&runner, root, "origin/main", &none).unwrap();
        assert!(
            graph
                .warnings
                .iter()
                .any(|warning| warning.contains("the base commit id could not be represented")),
            "the gap is said: {:?}",
            graph.warnings
        );
        assert!(
            !graph
                .warnings
                .iter()
                .any(|warning| warning.contains("no base ref here")),
            "a gap is not an absent base ref: {:?}",
            graph.warnings
        );
    }

    /// Where the comparison itself cannot be made, the review is not called
    /// stale: it is unreadable, with the warning that makes the graph partial.
    /// Two histories with nothing in common are another matter: there the
    /// answer is known, and the review is stale.
    /// WP-08B TOI-004 (ratified 2026-12-27): the bounded tool runner keeps
    /// a fast child's answer, kills and reaps a child past the deadline,
    /// stops a child over the output cap, and says a missing program. Each
    /// bound removed, its assertion goes red.
    #[test]
    fn a_tool_child_is_bounded_by_deadline_and_output_cap() {
        // A fast child: its output and exit status come back whole.
        let mut fast = std::process::Command::new("/bin/sh");
        fast.args(["-c", "printf hi; exit 3"]);
        let output = bounded_tool_output(&mut fast, std::time::Duration::from_secs(5), 1 << 20)
            .expect("a fast child answers");
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, b"hi");

        // Past the deadline: killed, reaped, and said — and the call itself
        // returns promptly, which is what reap means here.
        let mut slow = std::process::Command::new("/bin/sh");
        slow.args(["-c", "sleep 30"]);
        let started = std::time::Instant::now();
        let failed =
            bounded_tool_output(&mut slow, std::time::Duration::from_millis(1500), 1 << 20)
                .unwrap_err();
        assert!(
            matches!(&failed, ToolFailed::Said(reason) if reason.contains("did not answer within 1s")),
            "{failed:?}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "a killed child is reaped, not joined forever"
        );

        // Over the output cap: killed and said.
        let mut flood = std::process::Command::new("/bin/sh");
        flood.args(["-c", "yes x | head -c 100000"]);
        let failed =
            bounded_tool_output(&mut flood, std::time::Duration::from_secs(5), 1024).unwrap_err();
        assert!(
            matches!(&failed, ToolFailed::Said(reason) if reason.contains("over the 1024 byte bound")),
            "{failed:?}"
        );

        // A missing program is distinguished from a failed one.
        let mut missing = std::process::Command::new("/nonexistent-toimija-test-tool");
        assert!(matches!(
            bounded_tool_output(&mut missing, std::time::Duration::from_secs(5), 1 << 20),
            Err(ToolFailed::NotFound)
        ));

        // A descendant that inherits the pipe keeps it open after the direct
        // child exits: the deadline still bounds the call, and the readers
        // are never joined unconditionally (review round 1, blocking). The
        // unconditional join restored, this phase hangs out the sleep and
        // then fails.
        let mut orphan = std::process::Command::new("/bin/sh");
        orphan.args(["-c", "sleep 5 & printf hi"]);
        let started = std::time::Instant::now();
        let failed =
            bounded_tool_output(&mut orphan, std::time::Duration::from_millis(1500), 1 << 20)
                .unwrap_err();
        assert!(
            matches!(&failed, ToolFailed::Said(reason) if reason.contains("did not answer within 1s")),
            "{failed:?}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "a pipe held by a descendant must not outlive the deadline"
        );
    }

    /// Review round 2 (look): the deadline kills the child's whole process
    /// group, so a descendant holding the pipes dies too and no reader is
    /// left detached. The process-group kill removed, the grandchild
    /// survives and this test goes red.
    #[cfg(unix)]
    #[test]
    fn a_deadline_kills_the_descendants_holding_the_pipes() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("grandchild.pid");
        let mut orphan = std::process::Command::new("/bin/sh");
        orphan.args([
            "-c",
            &format!("sleep 30 & echo $! > {}; wait", pidfile.display()),
        ]);
        let failed =
            bounded_tool_output(&mut orphan, std::time::Duration::from_millis(1500), 1 << 20)
                .unwrap_err();
        assert!(
            matches!(&failed, ToolFailed::Said(reason) if reason.contains("did not answer within 1s")),
            "{failed:?}"
        );
        // The grandchild was killed with the group. It may linger as a
        // zombie until its reaper collects it — and in a container whose
        // PID 1 does not reap orphans, forever — so assert it is DEAD, not
        // that it was reaped (review rounds 3 and 4, blocking). kill(pid, 0)
        // answering ESRCH is unambiguous; when the pid still exists, only a
        // successful ps showing a zombie state proves death — a failed ps
        // proves nothing, so a surviving grandchild cannot pass (review
        // round 5, look).
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .expect("the grandchild wrote its pid")
            .trim()
            .parse()
            .expect("a pid");
        let reap_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            // SAFETY: signal 0 only asks whether the pid exists.
            let rc = unsafe { libc::kill(pid, 0) };
            let gone =
                rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            let zombie = rc == 0
                && match std::process::Command::new("ps")
                    .args(["-o", "stat=", "-p", &pid.to_string()])
                    .output()
                {
                    Ok(output) if output.status.success() => {
                        String::from_utf8_lossy(&output.stdout)
                            .trim()
                            .starts_with('Z')
                    }
                    _ => false,
                };
            if gone || zombie {
                break;
            }
            assert!(
                std::time::Instant::now() < reap_deadline,
                "the grandchild survived the group kill"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn a_base_that_cannot_be_compared_is_unreadable_not_stale() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let base = run(root, &["rev-parse", "origin/main"]);
        let tree = run(root, &["rev-parse", "work^{tree}"]);
        let head = run(root, &["rev-parse", "work"]);
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-m",
                &review_note(&tree, &head, &base, "fine", "null"),
                &tree,
            ],
        );
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&NoMergeBase, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").review, Review::Unreadable);
        assert!(
            graph
                .warnings
                .iter()
                .any(|warning| warning.contains("work")),
            "{:?}",
            graph.warnings
        );

        // An orphan branch shares no commit with the base.
        run(root, &["checkout", "-q", "--orphan", "apart"]);
        run(root, &["commit", "-q", "--allow-empty", "-m", "apart"]);
        let apart_tree = run(root, &["rev-parse", "apart^{tree}"]);
        let apart_head = run(root, &["rev-parse", "apart"]);
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-f",
                "-m",
                &review_note(&apart_tree, &apart_head, &base, "fine", "null"),
                &apart_tree,
            ],
        );
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "apart").review, Review::Stale);
    }

    #[test]
    fn a_branch_already_in_the_base_is_not_in_progress() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        // The base moves on to `other`; `main` is now behind it, inside it.
        run(root, &["update-ref", "refs/remotes/origin/main", "other"]);
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        let shown: Vec<&String> = tips(&graph).iter().flat_map(|tip| &tip.branches).collect();
        assert!(!shown.iter().any(|name| *name == "main"), "{shown:?}");
        assert!(shown.iter().any(|name| *name == "work"), "{shown:?}");
        assert!(shown.iter().any(|name| *name == "other"), "{shown:?}");
    }

    #[test]
    fn an_unreadable_session_marker_is_a_warning_not_silence() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        fs::create_dir_all(root.join(".toimija/sessions")).unwrap();
        fs::write(root.join(".toimija/sessions/broken.json"), "not a marker").unwrap();
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert!(
            graph
                .warnings
                .iter()
                .any(|w| w.contains("read only in part")),
            "{:?}",
            graph.warnings
        );
    }

    #[test]
    fn the_base_is_shown_however_it_is_named() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        // No local branch sits on the base, and it is named by its full ref.
        run(root, &["checkout", "-q", "work"]);
        run(root, &["branch", "-q", "-D", "main"]);
        let none = |_: &Path, _: &str| Proof::Passed;
        for name in ["refs/remotes/origin/main", "origin/main"] {
            let graph = build(&ProcessCommandRunner, root, name, &none).unwrap();
            assert_eq!(tip(&graph, "origin/main").proof, Proof::Passed, "{name}");
        }
    }

    #[test]
    fn an_unknown_proof_and_an_unreadable_review_are_warnings() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let work_tree = run(root, &["rev-parse", "work^{tree}"]);
        run(
            root,
            &[
                "notes",
                "--ref",
                REVIEW_NOTES,
                "add",
                "-m",
                "not json",
                &work_tree,
            ],
        );
        let unknown = |_: &Path, _: &str| Proof::Unknown("sykli is not installed".to_string());
        let graph = build(&ProcessCommandRunner, root, "origin/main", &unknown).unwrap();
        let all = graph.warnings.join("\n");
        assert!(all.contains("sykli is not installed"), "{all}");
        assert_eq!(
            all.matches("sykli is not installed").count(),
            1,
            "said once: {all}"
        );
        assert!(
            all.contains("the review kept for work could not be read"),
            "{all}"
        );
    }

    /// Review finding (look): a receipt read the read-scope register denied
    /// is said, never silently dropped. Mutation evidence: with the denials
    /// discarded (the old `.ok()`), this test fails.
    #[test]
    fn a_denied_receipt_read_is_said_not_dropped() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let receipts = root.join(".sykli/receipts");
        std::fs::create_dir_all(&receipts).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        // A receipt inside the registered locations, carrying a took fact.
        std::fs::write(
            receipts.join("abc.json"),
            r#"{"started_at_ms": 1000, "tasks": [{"outcome": "passed", "started_at_ms": 1000, "duration_ms": 5000}]}"#,
        )
        .unwrap();
        let inside = receipts.join("abc.json");
        let inside = inside.to_str().unwrap();
        // A foreign document naming a path outside the registered locations.
        let outside = temp.path().join("outside.json");
        std::fs::write(&outside, "{}").unwrap();
        let outside = outside.to_str().unwrap();
        let status = serde_json::json!({
            "schema": "sykli-commit-status.v1",
            "current": [
                {"receipt": inside, "judgement": "verified", "started_at_ms": 1000},
                {"receipt": outside, "judgement": "verified", "started_at_ms": 2000}
            ]
        });
        let (took, denials) = took_and_denials(&status, &root);
        assert_eq!(took, vec![Took::Seconds(5)], "{took:?}");
        assert_eq!(denials.len(), 1, "{denials:?}");
        assert!(denials[0].contains("read-scope register"), "{denials:?}");
        // X-6: the said denial carries no path.
        assert!(!denials[0].contains(outside), "{denials:?}");
        assert!(!denials[0].contains(inside), "{denials:?}");
    }

    #[test]
    fn without_sykli_a_commit_with_no_contract_has_no_gate_and_one_with_it_is_unknown() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let absent = "sykli-that-is-not-installed";
        assert_eq!(said_from(absent, root, "work").0, Proof::NoGate);
        fs::write(root.join("sykli.json"), "{}\n").unwrap();
        run(root, &["add", "-A"]);
        run(root, &["commit", "-q", "-m", "a gate"]);
        assert_eq!(
            said_from(absent, root, "work").0,
            Proof::Unknown("sykli is not installed".to_string())
        );
    }

    #[test]
    fn a_base_given_as_a_commit_id_is_still_a_tip_with_its_proof() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        run(root, &["checkout", "-q", "work"]);
        run(root, &["branch", "-q", "-D", "main"]);
        let id = run(root, &["rev-parse", "origin/main"]);
        let passed = |_: &Path, _: &str| Proof::Passed;
        let graph = build(&ProcessCommandRunner, root, &id, &passed).unwrap();
        let base = tips(&graph)
            .into_iter()
            .find(|tip| tip.commit == id)
            .expect("the base is a tip");
        assert_eq!(base.proof, Proof::Passed);
        assert_eq!(base.branches, [id[..7].to_string()]);
    }

    #[test]
    fn a_worktree_with_an_unusual_path_is_still_read() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let odd = dir.path().join("wörk \"tree\"");
        run(
            root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "odd",
                &odd.to_string_lossy(),
                "main",
            ],
        );
        fs::create_dir_all(odd.join(".toimija/sessions")).unwrap();
        fs::write(odd.join(".toimija/sessions/broken.json"), "not a marker").unwrap();
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        // Its sessions were looked at: the unreadable marker there is named.
        assert!(
            graph.warnings.iter().any(|w| w.contains("wörk")),
            "{:?}",
            graph.warnings
        );
    }

    #[test]
    fn branch_names_are_short_whatever_git_is_configured_to_print() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        run(root, &["config", "log.decorate", "full"]);
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none).unwrap();
        assert_eq!(tip(&graph, "work").subject, "the work");
        assert_eq!(tip(&graph, "origin/main").subject, "first");
    }

    #[test]
    fn syklis_answer_says_what_the_gate_is_doing_and_silence_stays_silence() {
        // As sykli answers while a run of the tree is in progress.
        let running = serde_json::json!({
            "verdict": "pending", "conflict": null, "current": [],
            "runs": [{"run": "r1", "state": "running", "outcome": null, "tasks": [
                {"name": "fmt", "state": "passed"},
                {"name": "test", "state": "running"},
                {"name": "docs", "state": "pending"}]}]
        });
        assert_eq!(
            gate_of(&running),
            Gate {
                running: Some(vec!["test".to_string()]),
                ..Gate::default()
            }
        );
        // After a failure: the run its newest failed receipt names decides,
        // not an older one.
        let failed = serde_json::json!({
            "verdict": "failed", "conflict": null,
            "current": [
                {"judgement": "failed", "outcome": "failed", "run": "old", "started_at_ms": 5_000},
                {"judgement": "failed", "outcome": "failed", "run": "new", "started_at_ms": 9_000}],
            "runs": [
                {"run": "old", "state": "completed", "outcome": "failed", "tasks": [
                    {"name": "fmt", "state": "failed"}]},
                {"run": "new", "state": "completed", "outcome": "failed", "tasks": [
                    {"name": "fmt", "state": "cached"},
                    {"name": "clippy", "state": "failed"},
                    {"name": "test", "state": "errored"}]}]
        });
        assert_eq!(
            gate_of(&failed),
            Gate {
                failed: vec!["clippy".to_string(), "test".to_string()],
                judged_at: Some(9),
                ..Gate::default()
            }
        );
        // A pass is dated by its newest receipt that verifies.
        let passed = serde_json::json!({
            "verdict": "passed", "conflict": null,
            "current": [
                {"judgement": "verified", "outcome": "cached", "receipt": "/b", "started_at_ms": 9_000},
                {"judgement": "verified", "outcome": "passed", "receipt": "/a", "started_at_ms": 5_000},
                {"judgement": "failed", "outcome": "failed", "receipt": "/c", "started_at_ms": 99_000}],
            "runs": []
        });
        assert_eq!(gate_of(&passed).judged_at, Some(9));
        assert_eq!(gate_of(&passed).failed, Vec::<String>::new());
        assert_eq!(
            proving_receipts(&passed),
            [(9_000, "/b".to_string()), (5_000, "/a".to_string())]
        );
        // An answer that says nothing of runs gives nothing, not a nought.
        assert_eq!(
            gate_of(&serde_json::json!({"verdict": "none"})),
            Gate::default()
        );
        assert_eq!(
            gate_of(&serde_json::json!({"verdict": "conflict", "conflict": "why"})).conflict,
            Some("why".to_string())
        );
    }

    #[test]
    fn a_proof_took_as_long_as_its_tasks_that_ran_and_a_cached_one_says_so() {
        let ran = r#"{"started_at_ms": 1000, "tasks": [
            {"name": "fmt", "outcome": "passed", "started_at_ms": 1200, "duration_ms": 300},
            {"name": "test", "outcome": "passed", "started_at_ms": 1500, "duration_ms": 24600},
            {"name": "old", "outcome": "cached", "started_at_ms": 10, "duration_ms": 1}]}"#;
        assert_eq!(took_from(ran), Some(Took::Seconds(25)));
        let cached = r#"{"started_at_ms": 1000, "tasks": [
            {"name": "fmt", "outcome": "cached", "started_at_ms": 10, "duration_ms": 0}]}"#;
        assert_eq!(took_from(cached), Some(Took::Cached));
        assert_eq!(took_from(r#"{"started_at_ms": 1000, "tasks": []}"#), None);
        assert_eq!(took_from(r#"{"tasks": [{"outcome": "passed"}]}"#), None);
        assert_eq!(took_from("not a receipt"), None);
    }

    #[test]
    fn a_verdict_short_of_passed_is_unknown_when_sykli_could_not_read_all_its_runs() {
        let answer = |verdict: &str, unread: usize| serde_json::json!({"verdict": verdict, "unreadable_runs": vec!["r"; unread]});
        assert_eq!(proof_of(&answer("passed", 2)), Proof::Passed);
        assert_eq!(proof_of(&answer("none", 0)), Proof::NotRun);
        assert_eq!(proof_of(&answer("failed", 0)), Proof::Failed);
        assert_eq!(
            serde_json::to_value(proof_of(&answer("partial", 0))).unwrap()["state"],
            "partial"
        );
        for verdict in ["none", "failed", "partial"] {
            assert_eq!(
                proof_of(&answer(verdict, 2)),
                Proof::Unknown("sykli could not read 2 of its runs".to_string())
            );
        }
        assert!(matches!(
            proof_of(&serde_json::json!({})),
            Proof::Unknown(_)
        ));
    }

    /// sykli says in `status --json` what each branch's landing waits
    /// for. A tip shows it only where a person is asked (`needed`, `stale`),
    /// the approval kept cannot be read, or sykli cannot say (`unknown`, a
    /// contract it cannot read, a branch it does not list, no answer at
    /// all): what is not known is said, never left quiet. The base, and a
    /// commit with no contract, wait for no approval.
    #[test]
    fn a_tip_says_where_its_landing_waits_for_a_person_and_never_quiet_where_unknown() {
        let tip = |name: &str, proof: Proof| Line::Tip {
            graph: "* ".to_string(),
            tip: Tip {
                commit: format!("{name}0000000"),
                branches: vec![name.to_string()],
                subject: String::new(),
                proof,
                review: Review::None,
                sessions: Vec::new(),
                approval: None,
            },
        };
        let graph = || Graph {
            schema: "toimija-graph.v1",
            base: Some("origin/main".to_string()),
            lines: [
                "needs", "stale", "odd", "unknown", "unread", "fine", "approved", "missing",
                "moved",
            ]
            .into_iter()
            .map(|name| tip(name, Proof::Passed))
            .chain([
                tip("nogate", Proof::NoGate),
                tip("origin/main", Proof::Passed),
            ])
            .collect(),
            warnings: Vec::new(),
        };
        let land = |approval: &str, touched: &[&str], changes_land: bool| {
            serde_json::json!({
                "review": "required",
                "person": ["AGENTS.md"],
                "needs": {"review": true, "person": approval == "needed", "touched": touched, "changes_land": changes_land},
                "approval": approval,
                "approved_by": null,
            })
        };
        // sykli names each branch at the commit it read; the tips are at
        // `<name>0000000`.
        let at = |name: &str, land: serde_json::Value| serde_json::json!({"branch": name, "commit": format!("{name}0000000"), "land": land});
        let status = serde_json::json!({
            "schema": "sykli-branch-status.v1",
            "base": {"branch": "main", "commit": "origin/main0000000"},
            "branches": [
                at("needs", land("needed", &["AGENTS.md"], true)),
                at("stale", land("stale", &["AGENTS.md"], false)),
                at("odd", land("unreadable", &[], true)),
                at("unknown", land("unknown", &[], false)),
                at("unread", serde_json::Value::Null),
                at("fine", land("not-needed", &[], false)),
                at("approved", land("approved", &["AGENTS.md"], false)),
                at("nogate", serde_json::Value::Null),
                // Moved on since the graph was read: what sykli says is of
                // another commit.
                {"branch": "moved", "commit": "elsewhere", "land": land("not-needed", &[], false)},
                {"branch": "main", "commit": "origin/main0000000", "land": land("-", &[], false)},
            ],
            "warnings": [
                "odd: the approval kept for its tree: the note is not an approval: expected value",
                "unknown: what it needs to land is unknown: the paths it changes were not listed\n## Forged",
                "fine: the proof is unknown: commit fine0000000 has no sykli.json",
                "fine: the review kept for its tree: not a review",
                "the approvals could not be listed: git notes failed",
            ],
        });
        let approval = |graph: &Graph, name: &str| {
            tips(graph)
                .into_iter()
                .find(|tip| tip.branches == [name])
                .unwrap()
                .approval
                .clone()
                .map(|approval| (approval.state, approval.waits))
        };
        let owned = |items: &[&str]| {
            items
                .iter()
                .map(|item| item.to_string())
                .collect::<Vec<_>>()
        };

        let mut read = graph();
        with_approvals(&mut read, &Ok(status.clone()), &|_| ContractAt::Absent);
        assert_eq!(
            approval(&read, "needs"),
            Some(("needed".to_string(), owned(&["AGENTS.md", "land itself"])))
        );
        assert_eq!(
            approval(&read, "stale"),
            Some(("stale".to_string(), owned(&["AGENTS.md"])))
        );
        assert_eq!(
            approval(&read, "odd"),
            Some(("unreadable".to_string(), owned(&["land itself"])))
        );
        for unknown in ["unknown", "unread", "missing", "moved"] {
            assert_eq!(
                approval(&read, unknown),
                Some(("unknown".to_string(), Vec::new())),
                "{unknown}"
            );
        }
        for quiet in ["fine", "approved", "nogate", "origin/main"] {
            assert_eq!(approval(&read, quiet), None, "{quiet}");
        }
        let warned = read.warnings.join("\n");
        assert!(
            warned.contains("unknown, unread, missing, moved"),
            "{warned}"
        );
        // An approval that cannot be read is a gap too, and says which;
        // of sykli's warnings only those about landing come along.
        assert!(
            warned.contains("the approval kept for odd cannot be read"),
            "{warned}"
        );
        for said in [
            "sykli: odd: the approval kept for its tree: the note is not an approval",
            "sykli: unknown: what it needs to land is unknown",
            "sykli: the approvals could not be listed",
        ] {
            assert!(warned.contains(said), "{said}: {warned}");
        }
        assert!(!warned.contains("the proof is unknown"), "{warned}");
        // sykli's words come escaped, as a path does.
        assert!(
            read.warnings.iter().all(|warning| !warning.contains('\n')),
            "{warned}"
        );
        assert!(warned.contains("not listed\\n## Forged"), "{warned}");
        assert!(!warned.contains("not a review"), "{warned}");
        let mut only_odd = graph();
        only_odd.lines.retain(|line| match line {
            Line::Tip { tip, .. } => tip.branches == ["odd"] || tip.branches == ["fine"],
            Line::Edge { .. } => true,
        });
        with_approvals(&mut only_odd, &Ok(status.clone()), &|_| ContractAt::Absent);
        assert!(
            only_odd
                .warnings
                .iter()
                .any(|warning| warning.contains("the approval kept for odd cannot be read")),
            "{:?}",
            only_odd.warnings
        );
        let text = render_text(&read);
        assert!(
            text.contains("person: needed (AGENTS.md, land itself)"),
            "{text}"
        );
        assert!(text.contains("person: unknown"), "{text}");
        let fine = text.lines().find(|line| line.contains(" fine ")).unwrap();
        assert!(!fine.contains("person"), "{text}");

        // Drawn against another base (`--base feat/x`), a branch still
        // lands on the default branch: its approval is shown; the default
        // branch's own tip is what sykli measures against.
        let mut against = graph();
        against.base = Some("needs".to_string());
        with_approvals(&mut against, &Ok(status.clone()), &|_| ContractAt::Absent);
        assert_eq!(
            approval(&against, "needs")
                .map(|(state, _)| state)
                .as_deref(),
            Some("needed")
        );
        assert_eq!(approval(&against, "origin/main"), None);

        // No answer from sykli: every gated tip's approval is unknown, and
        // a warning says why.
        // Which tip is the default branch's is sykli's to say, so none is
        // taken for it, whatever base the graph is drawn against.
        let mut unasked = graph();
        unasked.base = Some("needs".to_string());
        with_approvals(
            &mut unasked,
            &Err("sykli is not installed".to_string()),
            &|_| ContractAt::Carries,
        );
        for unknown in ["fine", "needs", "origin/main"] {
            assert_eq!(
                approval(&unasked, unknown),
                Some(("unknown".to_string(), Vec::new())),
                "{unknown}"
            );
        }
        assert_eq!(approval(&unasked, "nogate"), None);
        assert!(
            unasked
                .warnings
                .iter()
                .any(|warning| warning.contains("sykli is not installed")),
            "{:?}",
            unasked.warnings
        );

        // A sykli older than landing workflows gives no `land` at all: its
        // hook asks nothing of a person, and nothing is claimed.
        let mut older = graph();
        with_approvals(
            &mut older,
            &Ok(serde_json::json!({"branches": [{"branch": "needs"}]})),
            &|_| ContractAt::Carries,
        );
        assert!(tips(&older).iter().all(|tip| tip.approval.is_none()));
        assert!(older.warnings.is_empty(), "{:?}", older.warnings);

        // A commit with no contract lands on a base that has one: sykli's
        // hook refuses taking the contract away, so what it needs is
        // unknown, never quiet. Where the base has none either, the
        // repository does not use sykli, and nothing is said.
        let mut deleted = graph();
        let asked = std::cell::RefCell::new(Vec::new());
        with_approvals(&mut deleted, &Ok(status.clone()), &|commit| {
            asked.borrow_mut().push(commit.to_string());
            ContractAt::Carries
        });
        assert_eq!(
            asked.into_inner(),
            ["origin/main0000000"],
            "asked of sykli's base, once"
        );
        assert_eq!(
            approval(&deleted, "nogate"),
            Some(("unknown".to_string(), Vec::new()))
        );
        assert!(
            deleted
                .warnings
                .iter()
                .any(|warning| warning.contains("nogate")),
            "{:?}",
            deleted.warnings
        );
        assert_eq!(approval(&read, "nogate"), None);

        // The base's contract read could not answer: the no-contract tip is
        // not taken for ungated — it keeps what it is given, and a warning
        // says why (owner item 4: never a confident "no contract").
        let mut unread = graph();
        with_approvals(&mut unread, &Ok(status.clone()), &|_| {
            ContractAt::Unknown("the tool did not answer within 10s".to_string())
        });
        assert_eq!(
            approval(&unread, "nogate"),
            Some(("unknown".to_string(), Vec::new())),
            "a base whose contract read failed is not taken for contract-less"
        );
        assert!(
            unread.warnings.iter().any(|warning| {
                warning.contains("carries a contract is unknown")
                    && warning.contains("did not answer within 10s")
            }),
            "{:?}",
            unread.warnings
        );
    }

    /// The contract read's answers, asked through a runner that says them
    /// (owner item 4): a git that cannot answer is `Unknown` with its
    /// reason said — never a confident "no contract" — and one contract
    /// there is `Carries` whatever another read said.
    #[test]
    fn the_contract_read_says_carries_absent_or_unknown() {
        enum Answer {
            Exit(i32),
            Fail(&'static str),
        }
        /// What the partial-clone config read answers.
        #[derive(Clone, Copy)]
        enum Config {
            /// No promisor remote: a full clone.
            Full,
            /// A promisor remote: a partial clone.
            Partial,
            /// The config read itself cannot answer.
            Fail(&'static str),
        }
        struct Says {
            answers: std::cell::RefCell<Vec<Answer>>,
            config: Config,
        }
        impl crate::command::CommandRunner for Says {
            fn run(
                &self,
                _cwd: &Path,
                _program: &str,
                args: &[&str],
            ) -> std::io::Result<crate::command::CommandOutput> {
                if args.first() == Some(&"config") {
                    // The partial-clone check.
                    return match self.config {
                        Config::Full => Ok(crate::command::CommandOutput {
                            status: 1,
                            stdout: Vec::new(),
                            stderr: Vec::new(),
                        }),
                        Config::Partial => Ok(crate::command::CommandOutput {
                            status: 0,
                            stdout: b"remote.origin.promisor true\n".to_vec(),
                            stderr: Vec::new(),
                        }),
                        Config::Fail(reason) => Err(std::io::Error::other(reason)),
                    };
                }
                match self.answers.borrow_mut().remove(0) {
                    Answer::Exit(status) => Ok(crate::command::CommandOutput {
                        status,
                        stdout: Vec::new(),
                        stderr: Vec::new(),
                    }),
                    Answer::Fail(reason) => Err(std::io::Error::other(reason)),
                }
            }
        }
        let says = |answers: Vec<Answer>, config: Config| Says {
            answers: std::cell::RefCell::new(answers),
            config,
        };
        let dir = tempfile::tempdir().unwrap();
        let commit = "abc123";
        // git answers "there" on the first contract read.
        assert_eq!(
            carries_contract_with(
                &says(vec![Answer::Exit(0)], Config::Full),
                dir.path(),
                commit
            ),
            ContractAt::Carries
        );
        // git answers "not there" for both contracts.
        assert_eq!(
            carries_contract_with(
                &says(vec![Answer::Exit(1), Answer::Exit(1)], Config::Full),
                dir.path(),
                commit
            ),
            ContractAt::Absent
        );
        // git cannot answer: unknown, the reason said — never Absent.
        assert_eq!(
            carries_contract_with(
                &says(
                    vec![
                        Answer::Fail("the tool did not answer within 10s"),
                        Answer::Exit(1),
                    ],
                    Config::Full,
                ),
                dir.path(),
                commit
            ),
            ContractAt::Unknown("the tool did not answer within 10s".to_string())
        );
        // A read that cannot answer does not hide a contract that is there.
        assert_eq!(
            carries_contract_with(
                &says(
                    vec![
                        Answer::Fail("the tool did not answer within 10s"),
                        Answer::Exit(0),
                    ],
                    Config::Full,
                ),
                dir.path(),
                commit
            ),
            ContractAt::Carries
        );
        // A partial clone: a failed read may have needed a fetch that is
        // forbidden, so the answer is unknown — not "no contract" (review
        // round 1, blocking). The same failed reads in a full clone above
        // answered Absent.
        match carries_contract_with(
            &says(vec![Answer::Exit(1), Answer::Exit(1)], Config::Partial),
            dir.path(),
            commit,
        ) {
            ContractAt::Unknown(reason) => {
                assert!(reason.contains("partial clone"), "{reason}");
                assert!(reason.contains("fetching is forbidden"), "{reason}");
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
        // The config read itself cannot answer: the failed reads still
        // cannot be read as "not there" — unknown, with the config failure
        // said, never Absent (review round 2, blocking).
        match carries_contract_with(
            &says(
                vec![Answer::Exit(1), Answer::Exit(1)],
                Config::Fail("the tool did not answer within 10s"),
            ),
            dir.path(),
            commit,
        ) {
            ContractAt::Unknown(reason) => {
                assert!(reason.contains("could not be asked"), "{reason}");
                assert!(reason.contains("did not answer within 10s"), "{reason}");
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
        // A later failed read does not hide an earlier one's reason: the
        // timeout stays said next to the partial-clone note (review round 2,
        // look).
        match carries_contract_with(
            &says(
                vec![
                    Answer::Fail("the tool did not answer within 10s"),
                    Answer::Exit(1),
                ],
                Config::Partial,
            ),
            dir.path(),
            commit,
        ) {
            ContractAt::Unknown(reason) => {
                assert!(reason.contains("did not answer within 10s"), "{reason}");
                assert!(reason.contains("partial clone"), "{reason}");
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    /// Without sykli the branches' landing cannot be asked: said, never an
    /// empty answer.
    #[test]
    fn a_sykli_that_cannot_be_asked_is_no_answer() {
        let dir = tempfile::tempdir().unwrap();
        let error = branch_status_from("sykli-that-is-not-installed", dir.path()).unwrap_err();
        assert!(error.contains("not installed"), "{error}");
        let error = branch_status_from("false", dir.path()).unwrap_err();
        assert!(error.contains("no answer"), "{error}");
    }

    #[test]
    fn tips_line_up_right_after_the_graph_and_edges_do_not_widen_it() {
        let tip = |graph: &str, name: &str| Line::Tip {
            graph: graph.to_string(),
            tip: Tip {
                commit: "abcdef0123".to_string(),
                branches: vec![name.to_string()],
                subject: String::new(),
                proof: Proof::Passed,
                review: Review::None,
                sessions: Vec::new(),
                approval: None,
            },
        };
        let graph = Graph {
            schema: "toimija-graph.v1",
            base: None,
            lines: vec![
                tip("* ", "work"),
                tip("| * ", "other"),
                Line::Edge {
                    graph: "* 1234567  (no branch)".to_string(),
                },
            ],
            warnings: Vec::new(),
        };
        let text = render_text(&graph);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("*   abcdef0  work "), "{text}");
        assert!(lines[1].starts_with("| * abcdef0  other"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn a_sessions_folder_that_cannot_be_looked_at_is_a_warning() {
        use std::os::unix::fs::PermissionsExt;
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let hidden = root.join(".toimija");
        fs::create_dir_all(hidden.join("sessions")).unwrap();
        fs::set_permissions(&hidden, fs::Permissions::from_mode(0o000)).unwrap();
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&ProcessCommandRunner, root, "origin/main", &none);
        fs::set_permissions(&hidden, fs::Permissions::from_mode(0o755)).unwrap();
        let graph = graph.unwrap();
        // Root reads through any mode: only assert where the denial is real.
        if runs_as_root() {
            return;
        }
        assert!(
            graph
                .warnings
                .iter()
                .any(|w| w.contains("could not be looked at")),
            "{:?}",
            graph.warnings
        );
    }

    #[cfg(unix)]
    fn runs_as_root() -> bool {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).trim() == "0")
    }

    #[test]
    fn a_commit_id_base_that_nothing_points_at_is_still_shown() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        // `work` gets a second commit; the base is its first, which no ref names
        // and which is neither a root nor where branches part.
        let base = run(root, &["rev-parse", "work"]);
        fs::write(root.join("w2.txt"), "w2\n").unwrap();
        run(root, &["add", "-A"]);
        run(root, &["commit", "-q", "-m", "more work"]);
        let passed = |_: &Path, _: &str| Proof::Passed;
        let graph = build(&ProcessCommandRunner, root, &base, &passed).unwrap();
        let shown = tips(&graph)
            .into_iter()
            .find(|tip| tip.commit == base)
            .expect("the base is a tip");
        assert_eq!(shown.proof, Proof::Passed);
        assert_eq!(shown.subject, "the work");
        // It is not drawn as a node of the graph: git did not place it there.
        let text = render_text(&graph);
        let line = text.lines().find(|line| line.contains(&base[..7])).unwrap();
        assert!(line.starts_with("base"), "{text}");
    }

    #[test]
    fn without_a_base_every_branch_is_shown_however_many_there_are() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        for n in 0..55 {
            let name = format!("b{n}");
            run(root, &["checkout", "-q", "-b", &name, "main"]);
            run(root, &["commit", "-q", "--allow-empty", "-m", &name]);
        }
        let none = |_: &Path, _: &str| Proof::NotRun;
        let graph = build(&ProcessCommandRunner, root, "origin/gone", &none).unwrap();
        let shown: Vec<&String> = tips(&graph).iter().flat_map(|tip| &tip.branches).collect();
        for n in 0..55 {
            assert!(shown.contains(&&format!("b{n}")), "b{n} is missing");
        }
    }

    #[test]
    fn without_the_base_ref_the_graph_says_so_and_still_shows_the_branches() {
        let Some(dir) = repo() else { return };
        let root = dir.path();
        let none = |_: &Path, _: &str| Proof::NoGate;
        let graph = build(&ProcessCommandRunner, root, "origin/trunk", &none).unwrap();
        assert_eq!(graph.base, None);
        assert!(graph.warnings[0].contains("no base ref"), "{graph:?}");
        assert!(tips(&graph).len() >= 2);
        assert!(render_text(&graph).contains("warning: no base ref"));
    }

    #[test]
    fn a_long_intent_is_cut_and_only_its_first_line_is_shown() {
        assert_eq!(shorten("fix the watcher\nand more"), "fix the watcher");
        let long = "x".repeat(INTENT_WIDTH + 5);
        assert_eq!(shorten(&long).chars().count(), INTENT_WIDTH + 1);
    }
}
