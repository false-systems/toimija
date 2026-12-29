//! PR context for the branch checked out here: where its open pull request
//! stands (WP-13, toimija#333; the owner-approved fold-in of 2026-12-29,
//! "PR context for agents" — CodeRabbit-style status composed into the
//! agent's context instead of a web page).
//!
//! One bounded `gh pr list` read detects an open PR for the branch; one
//! bounded `sykli status --pr N --json` read composes its review, gate and
//! CI state from the `sykli-status-pr.v1` contract, which sykli owns (see
//! `fixtures/sykli-status-pr.v1.fixture.PROVENANCE.md` for the alignment
//! status against the producer's code and what remains assumed). Toimija stays a read-only
//! composer: it writes nothing, posts nothing, merges nothing, and parses
//! no PR page — the JSON command is the machine surface; the verdict
//! comment on the PR is sykli's delivery for humans.
//!
//! Fail-closed coverage vocabulary — absent ≠ empty ≠ unreadable ≠ unknown:
//! - no GitHub remote in the clone's config, a detached HEAD, or an empty
//!   answer (no open PR for the branch): nothing to say; no block renders
//!   (silent absence is correct here).
//! - `gh` not installed, killed at the bound, failing, or answering
//!   unreadably: one line `PR state: unknown`; never a fabricated status,
//!   never a crash.
//! - `sykli status --pr` unreadable, failed, or not validating as
//!   `sykli-status-pr.v1`: the review, gate and CI states are unknown. A
//!   verdict — including `fine` — is displayed only from a record that
//!   parsed and validated (sykli-review.v1 rule 1: a parse failure is
//!   unreadable, never fine).
//!
//! Both reads go through [`crate::command::BoundedCommandRunner`] (issue
//! #328): deadline, output cap, kill and reap. The shared
//! [`crate::command::ProcessCommandRunner`] stays unbounded by decision;
//! these reads are the side-pane class. The clone must name a GitHub remote
//! (read from the git config files, no git process) before `gh` is asked at
//! all: a clone with no GitHub remote cannot have a PR, and asking would
//! only risk the network where no GitHub exists — tests among them.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::command::CommandRunner;
use crate::git::Worktree;

/// The `sykli-status-pr.v1` schema this consumer reads.
const SYKLI_PR_SCHEMA: &str = "sykli-status-pr.v1";

/// The PR context of the branch checked out here, for the packet and the
/// side pane. `None` at the packet level is the silent absence: no GitHub
/// remote, a detached HEAD, or no open PR for the branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "detail")]
pub enum PrContext {
    /// An open PR was found; its status is composed below.
    Open(PrStatus),
    /// `gh` could not be asked or did not answer readably. Said, never
    /// fabricated: the block renders one line, `PR state: unknown`.
    Unknown(String),
}

/// An open PR for the branch, with what sykli says of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrStatus {
    pub number: u64,
    /// The PR's head branch, as `gh` names it; empty where `gh` did not say.
    pub branch: String,
    pub title: String,
    /// The PR's state as `gh` reported it (`open`; the read filters on it).
    pub state: String,
    pub url: String,
    /// What sykli says of the PR, or why it could not be asked.
    pub status: StatusRead,
}

/// What `sykli status --pr N --json` said, or why it said nothing readable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "detail")]
pub enum StatusRead {
    /// A `sykli-status-pr.v1` record that parsed and validated.
    Read(PrRecord),
    /// sykli could not be asked, failed, or answered unreadably: every
    /// state is unknown, never a verdict.
    Unknown(String),
}

/// A validated `sykli-status-pr.v1` record. A word outside the contract's
/// set reads as `unknown` for that part, never as a verdict; a count that
/// is not a number is not displayed, never read as zero.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrRecord {
    /// The PR head commit the record answers for; rendered short beside the
    /// review so the reader sees what the verdict applies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    pub review: ReviewRecord,
    pub gate: GateState,
    pub ci: CiState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

/// The review part of the record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRecord {
    pub state: ReviewState,
    /// Displayed only where the state is `fresh`: a level beside any other
    /// state says nothing of the PR as it stands (the graph reads a stale
    /// review the same way).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocking: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Fresh,
    Stale,
    Unreviewed,
    Unreadable,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Fine,
    Look,
    Blocking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateState {
    Proven,
    Unproven,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiState {
    Green,
    Failing,
    Pending,
    Unknown,
}

/// One row of the block, with how loudly it is said. The enter packet and
/// the side pane render the same words from these, so the two cannot drift.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub text: String,
    pub tone: RowTone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowTone {
    Plain,
    Warn,
    Dim,
}

/// The PR context of the branch `branch` checked out at `worktree`, or
/// `None` where there is nothing to ask about. Every read is bounded.
pub fn context(
    runner: &dyn CommandRunner,
    worktree: &Worktree,
    branch: Option<&str>,
) -> Option<PrContext> {
    let branch = branch?;
    for_branch(
        runner,
        &worktree.root,
        worktree.absolute_git_dir.as_deref(),
        worktree.common_dir.as_deref(),
        branch,
    )
}

/// As [`context`], from the parts the side pane has read from files: the
/// working copy's root, its git dir and the clone's common dir.
pub fn for_branch(
    runner: &dyn CommandRunner,
    root: &Path,
    git_dir: Option<&Path>,
    common_dir: Option<&Path>,
    branch: &str,
) -> Option<PrContext> {
    // A clone with no GitHub remote cannot have a PR: silent absence, and
    // no network read where none can answer. A config that cannot be read
    // is not taken for remote-less — `gh` is asked anyway, bounded, rather
    // than assume an absence that was not observed.
    if github_remote_configured(git_dir, common_dir) == Some(false) {
        return None;
    }
    match open_pr(runner, root, branch) {
        // No open PR for the branch: silent absence, no block at all.
        Ok(None) => None,
        Ok(Some(pr)) => Some(PrContext::Open(compose(runner, root, pr))),
        Err(reason) => Some(PrContext::Unknown(reason)),
    }
}

/// Whether the clone's config names a GitHub remote, read from the config
/// files themselves — no git process. A linked worktree keeps the shared
/// config in the common dir; its own git dir may carry a worktree-specific
/// one. `Some(false)` is an observed absence (no config names github.com);
/// `None` is a config that could not be read, which the caller does not
/// take for an absence.
fn github_remote_configured(git_dir: Option<&Path>, common_dir: Option<&Path>) -> Option<bool> {
    let mut found = false;
    let mut unreadable = false;
    for dir in [git_dir, common_dir].into_iter().flatten() {
        match std::fs::read_to_string(dir.join("config")) {
            Ok(text) => {
                if names_github_remote(&text) {
                    found = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => unreadable = true,
        }
    }
    if found {
        Some(true)
    } else if unreadable {
        None
    } else {
        Some(false)
    }
}

/// Whether a git config file names a remote whose url points at GitHub.
/// Both spellings are matched (`git@github.com:owner/repo` and
/// `https://github.com/owner/repo`); a local-path remote is not. The match
/// is deliberately simple — a `url =` line naming github.com — and says
/// nothing about `insteadOf` rewrites.
fn names_github_remote(config: &str) -> bool {
    config.lines().any(|line| {
        let line = line.trim();
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        key.trim().eq_ignore_ascii_case("url") && value.to_ascii_lowercase().contains("github.com")
    })
}

/// What `gh pr list --json` answers, one entry per listed PR.
#[derive(Debug, Deserialize, PartialEq, Eq)]
struct GhPr {
    number: u64,
    title: String,
    state: String,
    url: String,
    #[serde(rename = "headRefName", default)]
    head_ref_name: Option<String>,
}

/// The open PR of `branch`, in ONE bounded `gh` read. `Ok(None)` is the
/// empty answer — no open PR, silent absence. Any failure is `Err`: the
/// caller says unknown, never a fabricated status.
fn open_pr(runner: &dyn CommandRunner, root: &Path, branch: &str) -> Result<Option<GhPr>, String> {
    open_pr_with(runner, root, branch, "gh")
}

/// As [`open_pr`], with the `gh` program named — so a test can put a fake
/// `gh` on the answer path and log the argv it was given.
fn open_pr_with(
    runner: &dyn CommandRunner,
    root: &Path,
    branch: &str,
    gh: &str,
) -> Result<Option<GhPr>, String> {
    let output = runner
        .run(
            root,
            gh,
            &[
                "pr",
                "list",
                "--head",
                branch,
                "--state",
                "open",
                "--limit",
                "1",
                "--json",
                "number,title,state,url,headRefName",
            ],
        )
        .map_err(|error| one_line(&format!("gh could not be asked: {error}")))?;
    if output.status != 0 {
        return Err(one_line(&match output.stderr_lossy().trim() {
            "" => format!("gh pr list failed (exit {})", output.status),
            said => format!("gh pr list failed (exit {}): {said}", output.status),
        }));
    }
    let listed: Vec<GhPr> = serde_json::from_slice(&output.stdout)
        .map_err(|error| one_line(&format!("gh pr list answered unreadably: {error}")))?;
    Ok(listed.into_iter().next())
}

/// The open PR with what sykli says of it: one bounded
/// `sykli status --pr N --json` read. Where sykli cannot answer, every
/// state is unknown.
fn compose(runner: &dyn CommandRunner, root: &Path, pr: GhPr) -> PrStatus {
    let status = match sykli_pr(runner, root, pr.number) {
        Ok(record) => StatusRead::Read(record),
        Err(reason) => StatusRead::Unknown(reason),
    };
    PrStatus {
        number: pr.number,
        branch: pr.head_ref_name.unwrap_or_default(),
        title: pr.title,
        state: pr.state,
        url: pr.url,
        status,
    }
}

/// sykli's `sykli-status-pr.v1` record for PR `number`, in one bounded
/// read. An old sykli that does not know `--pr` fails here and reads as
/// unknown — fail-closed, never a guessed status.
fn sykli_pr(runner: &dyn CommandRunner, root: &Path, number: u64) -> Result<PrRecord, String> {
    sykli_pr_with(runner, root, number, "sykli")
}

/// As [`sykli_pr`], with the `sykli` program named, so a test can answer
/// with a canned document.
fn sykli_pr_with(
    runner: &dyn CommandRunner,
    root: &Path,
    number: u64,
    sykli: &str,
) -> Result<PrRecord, String> {
    let number_text = number.to_string();
    let output = runner
        .run(root, sykli, &["status", "--pr", &number_text, "--json"])
        .map_err(|error| one_line(&format!("sykli could not be asked: {error}")))?;
    if output.status != 0 {
        return Err(one_line(&match output.stderr_lossy().trim() {
            "" => format!("sykli status --pr failed (exit {})", output.status),
            said => format!("sykli status --pr failed (exit {}): {said}", output.status),
        }));
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| one_line(&format!("sykli status --pr answered unreadably: {error}")))?;
    record_from(&value, number)
}

/// Validate one `sykli-status-pr.v1` record. The policy, fail-closed:
/// - the document must parse, name the schema, and answer for the PR that
///   was asked — otherwise the whole record is unknown;
/// - a `missing` list that is present but not an array of strings makes
///   the record unreadable (an absent list reads as empty — an assumption
///   listed in the fixture's provenance note);
/// - every other part degrades on its own: a word outside the contract's
///   set is `unknown` for that part, a count that is not a number is not
///   displayed, and a `fresh` review without a valid level is `unreadable`
///   — a verdict is never displayed from a record that did not validate.
fn record_from(value: &serde_json::Value, asked_pr: u64) -> Result<PrRecord, String> {
    if value["schema"].as_str() != Some(SYKLI_PR_SCHEMA) {
        return Err(one_line(&format!(
            "unsupported schema: {}",
            value["schema"].as_str().unwrap_or("none named")
        )));
    }
    match value["pr"].as_u64() {
        Some(number) if number == asked_pr => {}
        Some(other) => {
            return Err(format!("the record answers for PR {other}, not {asked_pr}"));
        }
        None => return Err("the record names no PR".to_string()),
    }
    let missing = match value.get("missing") {
        None => Vec::new(),
        Some(list) => {
            let items = list
                .as_array()
                .ok_or_else(|| "the missing list is not an array".to_string())?;
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "a missing entry is not a string".to_string())
                })
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    let review = &value["review"];
    let state = match review["state"].as_str() {
        Some("fresh") => ReviewState::Fresh,
        Some("stale") => ReviewState::Stale,
        Some("unreviewed") => ReviewState::Unreviewed,
        Some("unreadable") => ReviewState::Unreadable,
        // The producer (sykli src/pr.rs, `status_document`) says
        // `no-evidence` where a review note is kept on the head tree but
        // its reviewer evidence is unproven — the pre-push hook would
        // refuse it. A note is there that this view cannot read as a
        // verdict: unreadable, and the level is never displayed.
        Some("no-evidence") => ReviewState::Unreadable,
        Some("unknown") => ReviewState::Unknown,
        // A word outside the contract is unknown, never a verdict.
        _ => ReviewState::Unknown,
    };
    // A level is displayed only from a fresh review. A fresh review
    // without a valid level contradicts itself: unreadable, never fine.
    let level = match (state, review["level"].as_str()) {
        (ReviewState::Fresh, Some("fine")) => Some(Level::Fine),
        (ReviewState::Fresh, Some("look")) => Some(Level::Look),
        (ReviewState::Fresh, Some("blocking")) => Some(Level::Blocking),
        (ReviewState::Fresh, _) => {
            return Ok(PrRecord {
                head: head_of(value),
                review: ReviewRecord {
                    state: ReviewState::Unreadable,
                    level: None,
                    blocking: None,
                    look: None,
                },
                gate: gate_of(value),
                ci: ci_of(value),
                missing,
            });
        }
        _ => None,
    };
    let findings = &review["findings"];
    Ok(PrRecord {
        head: head_of(value),
        review: ReviewRecord {
            state,
            level,
            blocking: findings["blocking"].as_u64(),
            look: findings["look"].as_u64(),
        },
        gate: gate_of(value),
        ci: ci_of(value),
        missing,
    })
}

/// The record's head commit, kept only where it looks like an OID: it is
/// rendered next to the verdict, so a value that is not one is not shown.
fn head_of(value: &serde_json::Value) -> Option<String> {
    value["head"].as_str().and_then(|head| {
        (head.len() >= 7 && head.chars().all(|c| c.is_ascii_hexdigit())).then(|| head.to_string())
    })
}

fn gate_of(value: &serde_json::Value) -> GateState {
    match value["gate"]["state"].as_str() {
        Some("proven") => GateState::Proven,
        Some("unproven") => GateState::Unproven,
        _ => GateState::Unknown,
    }
}

fn ci_of(value: &serde_json::Value) -> CiState {
    match value["ci"]["state"].as_str() {
        Some("green") => CiState::Green,
        Some("failing") => CiState::Failing,
        Some("pending") => CiState::Pending,
        _ => CiState::Unknown,
    }
}

/// A reason said on one line, capped: it renders inside a single line of
/// the block, so no stderr flood and no newline survives into it.
fn one_line(reason: &str) -> String {
    let flattened: String = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    flattened.chars().take(200).collect()
}

/// The block's first line: the PR and its state, or the one unknown line.
/// User-controlled text is escaped here, so both renderers are safe.
pub fn headline(context: &PrContext) -> String {
    match context {
        PrContext::Unknown(reason) => {
            format!("PR state: unknown ({})", escape(reason))
        }
        PrContext::Open(status) => {
            let name = if status.branch.is_empty() {
                &status.title
            } else {
                &status.branch
            };
            format!(
                "PR #{} {} — {}",
                status.number,
                escape(name),
                escape(&status.state)
            )
        }
    }
}

/// The block's rows under the headline. Empty for the one-line unknown.
pub fn rows(context: &PrContext) -> Vec<Row> {
    let PrContext::Open(status) = context else {
        return Vec::new();
    };
    match &status.status {
        StatusRead::Unknown(reason) => vec![
            Row {
                text: "review: unknown · gate: unknown · CI: unknown".to_string(),
                tone: RowTone::Warn,
            },
            Row {
                text: format!("sykli: {}", escape(reason)),
                tone: RowTone::Dim,
            },
        ],
        StatusRead::Read(record) => {
            let mut rows = Vec::new();
            rows.push(review_row(record));
            rows.push(gate_ci_row(record));
            if !record.missing.is_empty() {
                rows.push(Row {
                    text: format!(
                        "missing: {}",
                        record
                            .missing
                            .iter()
                            .map(|word| escape(&missing_word(word)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    tone: RowTone::Warn,
                });
            }
            rows
        }
    }
}

/// The review row: the verdict only from a fresh, validated review; the
/// state word alone otherwise — a stale or unreadable review says nothing
/// of the PR as it stands.
fn review_row(record: &PrRecord) -> Row {
    let review = &record.review;
    let (text, tone) = match (review.state, review.level) {
        (ReviewState::Fresh, Some(level)) => {
            let mut text = match level {
                Level::Fine => "review: fine".to_string(),
                Level::Look => "review: look".to_string(),
                Level::Blocking => "review: BLOCKING".to_string(),
            };
            if let Some(head) = &record.head {
                text.push_str(&format!(" @ {}", &head[..head.len().min(7)]));
            }
            text.push_str(" (fresh)");
            if let Some(blocking) = review.blocking {
                text.push_str(&format!(" · {blocking} blocking"));
            }
            if let Some(look) = review.look {
                text.push_str(&format!(" · {look} look"));
            }
            let tone = if level == Level::Blocking {
                RowTone::Warn
            } else {
                RowTone::Plain
            };
            (text, tone)
        }
        (ReviewState::Fresh, None) => (
            // Unreachable from `record_from` (a fresh review without a
            // level reads as unreadable there), kept total all the same.
            "review: unreadable".to_string(),
            RowTone::Warn,
        ),
        (ReviewState::Stale, _) => ("review: stale".to_string(), RowTone::Plain),
        (ReviewState::Unreviewed, _) => ("review: unreviewed".to_string(), RowTone::Plain),
        (ReviewState::Unreadable, _) => ("review: unreadable".to_string(), RowTone::Warn),
        (ReviewState::Unknown, _) => ("review: unknown".to_string(), RowTone::Warn),
    };
    Row { text, tone }
}

/// The gate and CI row, one line: `gate: proven · CI: green`.
fn gate_ci_row(record: &PrRecord) -> Row {
    let gate = match record.gate {
        GateState::Proven => "proven",
        GateState::Unproven => "unproven",
        GateState::Unknown => "unknown",
    };
    let (ci, ci_tone) = match record.ci {
        CiState::Green => ("green", RowTone::Plain),
        CiState::Failing => ("FAILING", RowTone::Warn),
        CiState::Pending => ("pending", RowTone::Plain),
        CiState::Unknown => ("unknown", RowTone::Warn),
    };
    let tone = if record.gate == GateState::Unknown {
        RowTone::Warn
    } else {
        ci_tone
    };
    Row {
        text: format!("gate: {gate} · CI: {ci}"),
        tone,
    }
}

/// A `missing` word as the block says it. The words are sykli's; the one
/// the landing gate waits on is said as the wait it is.
fn missing_word(word: &str) -> String {
    match word {
        "owner-word" => "owner word to merge".to_string(),
        other => other.to_string(),
    }
}

fn escape(text: &str) -> String {
    crate::path_codec::escape_text(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::CommandOutput;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io;
    use std::path::PathBuf;

    /// A runner that answers from a script: what each program was asked,
    /// and the answer canned for it. Records every argv, so a test can pin
    /// the exact read the code makes. Answers are kept cloneable — an
    /// `io::Error` is not — as the kind and message to rebuild one from.
    struct FakeRunner {
        answers: HashMap<String, Result<CommandOutput, (io::ErrorKind, String)>>,
        asked: RefCell<Vec<(String, Vec<String>)>>,
    }

    impl FakeRunner {
        fn new() -> Self {
            Self {
                answers: HashMap::new(),
                asked: RefCell::new(Vec::new()),
            }
        }

        fn answering(mut self, program: &str, status: i32, stdout: &str, stderr: &str) -> Self {
            self.answers.insert(
                program.to_string(),
                Ok(CommandOutput {
                    status,
                    stdout: stdout.as_bytes().to_vec(),
                    stderr: stderr.as_bytes().to_vec(),
                }),
            );
            self
        }

        fn failing(mut self, program: &str, kind: io::ErrorKind, message: &str) -> Self {
            self.answers
                .insert(program.to_string(), Err((kind, message.to_string())));
            self
        }

        fn asked_of(&self, program: &str) -> Vec<Vec<String>> {
            self.asked
                .borrow()
                .iter()
                .filter(|(name, _)| name == program)
                .map(|(_, args)| args.clone())
                .collect()
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(&self, _cwd: &Path, program: &str, args: &[&str]) -> io::Result<CommandOutput> {
            self.asked.borrow_mut().push((
                program.to_string(),
                args.iter().map(|arg| arg.to_string()).collect(),
            ));
            match self.answers.get(program) {
                Some(Ok(output)) => Ok(output.clone()),
                Some(Err((kind, message))) => Err(io::Error::new(*kind, message.clone())),
                None => Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "the program was not found",
                )),
            }
        }
    }

    const PR_JSON: &str = r#"[{"number":332,"title":"follow-up bounds","state":"open","url":"https://example.invalid/pr/332","headRefName":"fix/330-followup-bounds"}]"#;

    /// A valid record in the proposed `sykli-status-pr.v1` shape, with the
    /// parts a test overrides written as format placeholders.
    fn record_json(review_state: &str, level: &str, gate: &str, ci: &str, missing: &str) -> String {
        format!(
            r#"{{"schema":"sykli-status-pr.v1","pr":332,"head":"2b21aad4601c3ab24ea0e43f346890f49455d315","base":"aaaa","head_tree":"bbbb","review":{{"state":"{review_state}","level":{level},"findings":{{"blocking":0,"look":2}},"note_tree":"cccc","at":1}},"gate":{{"state":"{gate}","receipt":"rcpt_1"}},"ci":{{"state":"{ci}"}},"missing":{missing}}}"#
        )
    }

    fn open_context(runner: &FakeRunner) -> PrContext {
        let pr = open_pr(runner, Path::new("/repo"), "fix/330-followup-bounds")
            .expect("gh answered")
            .expect("an open PR");
        PrContext::Open(compose(runner, Path::new("/repo"), pr))
    }

    #[test]
    fn gh_is_asked_once_with_the_bounded_reads_argv() {
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "");
        let pr = open_pr(&runner, Path::new("/repo"), "fix/330-followup-bounds")
            .expect("gh answered")
            .expect("an open PR");
        assert_eq!(pr.number, 332);
        assert_eq!(pr.head_ref_name.as_deref(), Some("fix/330-followup-bounds"));
        assert_eq!(
            runner.asked_of("gh"),
            vec![vec![
                "pr".to_string(),
                "list".to_string(),
                "--head".to_string(),
                "fix/330-followup-bounds".to_string(),
                "--state".to_string(),
                "open".to_string(),
                "--limit".to_string(),
                "1".to_string(),
                "--json".to_string(),
                "number,title,state,url,headRefName".to_string(),
            ]]
        );
    }

    #[test]
    fn an_empty_gh_answer_is_absence_and_a_bad_answer_is_unknown() {
        let runner = FakeRunner::new().answering("gh", 0, "[]", "");
        assert_eq!(
            open_pr(&runner, Path::new("/repo"), "work").expect("gh answered"),
            None
        );
        // Malformed JSON: unreadable, never an empty list.
        let runner = FakeRunner::new().answering("gh", 0, "not json", "");
        assert!(open_pr(&runner, Path::new("/repo"), "work").is_err());
        // A non-array answer is not an empty list either.
        let runner = FakeRunner::new().answering("gh", 0, r#"{"number":1}"#, "");
        assert!(open_pr(&runner, Path::new("/repo"), "work").is_err());
        // gh failing says why, on one line.
        let runner = FakeRunner::new().answering("gh", 1, "", "nope\nsecond line\n");
        let reason = open_pr(&runner, Path::new("/repo"), "work").unwrap_err();
        assert!(!reason.contains('\n'), "{reason}");
        assert!(reason.contains("exit 1"), "{reason}");
        assert!(reason.contains("nope second line"), "{reason}");
        // gh not installed is unknown, not absence.
        let runner =
            FakeRunner::new().failing("gh", io::ErrorKind::NotFound, "the program was not found");
        assert!(open_pr(&runner, Path::new("/repo"), "work").is_err());
    }

    #[test]
    fn sykli_is_asked_once_for_the_pr_that_was_found() {
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "").answering(
            "sykli",
            0,
            &record_json("fresh", r#""fine""#, "proven", "green", r#"["owner-word"]"#),
            "",
        );
        let context = open_context(&runner);
        assert_eq!(
            runner.asked_of("sykli"),
            vec![vec![
                "status".to_string(),
                "--pr".to_string(),
                "332".to_string(),
                "--json".to_string()
            ]]
        );
        let PrContext::Open(status) = context else {
            panic!("an open PR composes");
        };
        let StatusRead::Read(record) = status.status else {
            panic!("the record validates");
        };
        assert_eq!(record.review.state, ReviewState::Fresh);
        assert_eq!(record.review.level, Some(Level::Fine));
        assert_eq!(record.review.blocking, Some(0));
        assert_eq!(record.review.look, Some(2));
        assert_eq!(record.gate, GateState::Proven);
        assert_eq!(record.ci, CiState::Green);
        assert_eq!(record.missing, vec!["owner-word".to_string()]);
        assert_eq!(
            record.head.as_deref(),
            Some("2b21aad4601c3ab24ea0e43f346890f49455d315")
        );
    }

    #[test]
    fn a_record_that_does_not_validate_is_unknown_never_a_verdict() {
        let answers = [
            ("not json", "unparseable"),
            (
                r#"{"schema":"sykli-status-pr.v99","pr":332}"#,
                "wrong schema",
            ),
            (r#"{"schema":"sykli-status-pr.v1","pr":999}"#, "another PR"),
            (r#"{"schema":"sykli-status-pr.v1"}"#, "no PR named"),
            (
                &record_json("fresh", r#""fine""#, "proven", "green", "42"),
                "missing not an array",
            ),
            (
                &record_json("fresh", r#""fine""#, "proven", "green", r#"[1]"#),
                "missing entry not a string",
            ),
        ];
        for (answer, what) in answers {
            let runner = FakeRunner::new()
                .answering("gh", 0, PR_JSON, "")
                .answering("sykli", 0, answer, "");
            let PrContext::Open(status) = open_context(&runner) else {
                panic!("{what}: an open PR composes");
            };
            assert!(
                matches!(status.status, StatusRead::Unknown(_)),
                "{what}: a record that does not validate is unknown, never a verdict"
            );
            // And the block says unknown, never fine.
            let context = PrContext::Open(status);
            let said = headline(&context);
            let rows = rows(&context);
            assert!(!said.contains("fine"), "{what}: {said}");
            assert!(
                rows.iter().all(|row| !row.text.contains("fine")),
                "{what}: {rows:?}"
            );
        }
        // sykli failing or absent is unknown too.
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "").answering(
            "sykli",
            1,
            "",
            "unknown flag --pr",
        );
        let PrContext::Open(status) = open_context(&runner) else {
            panic!("composes");
        };
        assert!(matches!(status.status, StatusRead::Unknown(_)));
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "");
        let PrContext::Open(status) = open_context(&runner) else {
            panic!("composes");
        };
        assert!(matches!(status.status, StatusRead::Unknown(_)));
    }

    #[test]
    fn review_states_and_words_outside_the_contract_read_fail_closed() {
        // Each state word, and what the block says of it.
        let cases: [(&str, &str, ReviewState, Option<Level>); 7] = [
            ("fresh", r#""fine""#, ReviewState::Fresh, Some(Level::Fine)),
            ("fresh", r#""look""#, ReviewState::Fresh, Some(Level::Look)),
            (
                "fresh",
                r#""blocking""#,
                ReviewState::Fresh,
                Some(Level::Blocking),
            ),
            ("stale", r#""fine""#, ReviewState::Stale, None),
            ("unreviewed", "null", ReviewState::Unreviewed, None),
            ("unreadable", "null", ReviewState::Unreadable, None),
            ("unknown", "null", ReviewState::Unknown, None),
        ];
        for (state, level, expected_state, expected_level) in cases {
            let value: serde_json::Value =
                serde_json::from_str(&record_json(state, level, "proven", "green", "[]")).unwrap();
            let record = record_from(&value, 332).expect("the record parses");
            assert_eq!(record.review.state, expected_state, "state {state}");
            assert_eq!(
                record.review.level, expected_level,
                "state {state} level {level}"
            );
        }
        // A word outside the contract is unknown for that part.
        let value: serde_json::Value = serde_json::from_str(&record_json(
            "approved",
            r#""fine""#,
            "proven",
            "green",
            "[]",
        ))
        .unwrap();
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.review.state, ReviewState::Unknown);
        assert_eq!(record.review.level, None);
        // `no-evidence` — the producer's word (sykli src/pr.rs
        // `status_document`) for a review kept on the head tree whose
        // reviewer evidence is unproven — reads as unreadable, and its
        // level is never displayed.
        let value: serde_json::Value = serde_json::from_str(&record_json(
            "no-evidence",
            r#""blocking""#,
            "proven",
            "green",
            "[]",
        ))
        .unwrap();
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.review.state, ReviewState::Unreadable);
        assert_eq!(record.review.level, None);
        // A fresh review without a valid level contradicts itself:
        // unreadable, never fine.
        for level in ["null", r#""excellent""#, "42"] {
            let value: serde_json::Value =
                serde_json::from_str(&record_json("fresh", level, "proven", "green", "[]"))
                    .unwrap();
            let record = record_from(&value, 332).expect("parses");
            assert_eq!(
                record.review.state,
                ReviewState::Unreadable,
                "level {level}"
            );
            assert_eq!(record.review.level, None);
        }
        // A level beside a stale review is not displayed.
        let value: serde_json::Value = serde_json::from_str(&record_json(
            "stale",
            r#""blocking""#,
            "proven",
            "green",
            "[]",
        ))
        .unwrap();
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.review.state, ReviewState::Stale);
        assert_eq!(record.review.level, None);
        // Gate and CI words outside the contract are unknown.
        let value: serde_json::Value =
            serde_json::from_str(&record_json("unreviewed", "null", "passed", "red", "[]"))
                .unwrap();
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.gate, GateState::Unknown);
        assert_eq!(record.ci, CiState::Unknown);
        // Counts that are not numbers are not displayed, never read as zero.
        let mut value: serde_json::Value =
            serde_json::from_str(&record_json("fresh", r#""fine""#, "proven", "green", "[]"))
                .unwrap();
        value["review"]["findings"]["blocking"] = serde_json::Value::from("many");
        value["review"]["findings"]
            .as_object_mut()
            .unwrap()
            .remove("look");
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.review.blocking, None);
        assert_eq!(record.review.look, None);
        // A head that is not an OID is not rendered beside the verdict.
        let mut value: serde_json::Value =
            serde_json::from_str(&record_json("fresh", r#""fine""#, "proven", "green", "[]"))
                .unwrap();
        value["head"] = serde_json::Value::from("not-an-oid");
        let record = record_from(&value, 332).expect("parses");
        assert_eq!(record.head, None);
    }

    #[test]
    fn the_block_renders_each_state_tersely() {
        let runner = |sykli_answer: &str| {
            FakeRunner::new().answering("gh", 0, PR_JSON, "").answering(
                "sykli",
                0,
                sykli_answer,
                "",
            )
        };
        // The fresh, fine, proven, green record with the owner word missing.
        let context = open_context(&runner(&record_json(
            "fresh",
            r#""fine""#,
            "proven",
            "green",
            r#"["owner-word"]"#,
        )));
        assert_eq!(headline(&context), "PR #332 fix/330-followup-bounds — open");
        let block = rows(&context);
        let texts: Vec<&str> = block.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "review: fine @ 2b21aad (fresh) · 0 blocking · 2 look",
                "gate: proven · CI: green",
                "missing: owner word to merge",
            ]
        );
        // Blocking and failing are said loudly.
        let context = open_context(&runner(&record_json(
            "fresh",
            r#""blocking""#,
            "unproven",
            "failing",
            r#"["re-review","gate","ci"]"#,
        )));
        let block = rows(&context);
        let texts: Vec<&str> = block.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "review: BLOCKING @ 2b21aad (fresh) · 0 blocking · 2 look",
                "gate: unproven · CI: FAILING",
                "missing: re-review, gate, ci",
            ]
        );
        assert_eq!(rows(&context)[0].tone, RowTone::Warn);
        // A stale review shows no verdict; an unreviewed PR says so.
        let context = open_context(&runner(&record_json(
            "stale",
            r#""fine""#,
            "proven",
            "pending",
            "[]",
        )));
        let block = rows(&context);
        let texts: Vec<&str> = block.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(texts, vec!["review: stale", "gate: proven · CI: pending"]);
        let context = open_context(&runner(&record_json(
            "unreviewed",
            "null",
            "unknown",
            "unknown",
            "[]",
        )));
        let block = rows(&context);
        let texts: Vec<&str> = block.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(
            texts,
            vec!["review: unreviewed", "gate: unknown · CI: unknown"]
        );
        // sykli unreadable: every state unknown, the reason said.
        let context = open_context(&runner("not json"));
        let block = rows(&context);
        let texts: Vec<&str> = block.iter().map(|row| row.text.as_str()).collect();
        assert_eq!(texts[0], "review: unknown · gate: unknown · CI: unknown");
        assert!(texts[1].starts_with("sykli: "), "{texts:?}");
        // gh unreadable: one line, and no rows.
        let context = PrContext::Unknown("gh could not be asked: the program was not found".into());
        assert_eq!(
            headline(&context),
            "PR state: unknown (gh could not be asked: the program was not found)"
        );
        assert!(rows(&context).is_empty());
    }

    #[test]
    fn the_github_remote_gate_reads_the_config_files() {
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        let config = git_dir.join("config");
        // No config at all: no remote is named anywhere.
        assert_eq!(github_remote_configured(Some(&git_dir), None), Some(false));
        // A local-path remote is not a GitHub remote.
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = /Users/yair/projects/toimija\n",
        )
        .unwrap();
        assert_eq!(github_remote_configured(Some(&git_dir), None), Some(false));
        // Both GitHub spellings are named.
        std::fs::write(
            &config,
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        assert_eq!(github_remote_configured(Some(&git_dir), None), Some(true));
        std::fs::write(
            &config,
            "[remote \"upstream\"]\n\turl = https://github.com/false-systems/toimija\n",
        )
        .unwrap();
        assert_eq!(github_remote_configured(Some(&git_dir), None), Some(true));
        // A linked worktree: the shared config lives in the common dir.
        let common = temp.path().join("common");
        std::fs::create_dir_all(&common).unwrap();
        std::fs::write(
            common.join("config"),
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        std::fs::write(&config, "[core]\n\trepositoryformatversion = 0\n").unwrap();
        assert_eq!(
            github_remote_configured(Some(&git_dir), Some(&common)),
            Some(true)
        );
        // A config that cannot be read is not taken for remote-less: a
        // directory where the config file should be cannot be read as one.
        let broken = temp.path().join("broken");
        std::fs::create_dir_all(broken.join("config")).unwrap();
        assert_eq!(github_remote_configured(Some(&broken), None), None);
    }

    #[test]
    fn no_github_remote_means_no_gh_ask_at_all() {
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(
            git_dir.join("config"),
            "[remote \"origin\"]\n\turl = /srv/git/toimija\n",
        )
        .unwrap();
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "");
        // Silent absence: no block, and gh was never started — the read
        // that could hit the network never happens where no GitHub exists.
        assert_eq!(
            for_branch(&runner, temp.path(), Some(&git_dir), None, "work"),
            None
        );
        assert!(runner.asked_of("gh").is_empty());
        // Detached HEAD: no branch name, nothing to ask about.
        assert_eq!(context(&runner, &worktree_at(temp.path()), None), None);
        assert!(runner.asked_of("gh").is_empty());
    }

    fn worktree_at(root: &Path) -> Worktree {
        Worktree {
            root: root.to_path_buf(),
            git_dir: Some(PathBuf::from(".git")),
            absolute_git_dir: Some(root.join(".git")),
            common_dir: Some(root.join(".git")),
            shallow: Some(false),
        }
    }

    #[test]
    fn an_open_pr_with_no_remote_gate_answer_composes_end_to_end() {
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(
            git_dir.join("config"),
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        let runner = FakeRunner::new().answering("gh", 0, PR_JSON, "").answering(
            "sykli",
            0,
            &record_json("fresh", r#""fine""#, "proven", "green", r#"["owner-word"]"#),
            "",
        );
        let found = for_branch(
            &runner,
            temp.path(),
            Some(&git_dir),
            None,
            "fix/330-followup-bounds",
        )
        .expect("a GitHub remote is named");
        assert!(matches!(found, PrContext::Open(_)));
        assert_eq!(runner.asked_of("gh").len(), 1);
        assert_eq!(runner.asked_of("sykli").len(), 1);
        // No open PR: silent absence, and sykli is never asked.
        let runner = FakeRunner::new().answering("gh", 0, "[]", "");
        assert_eq!(
            for_branch(&runner, temp.path(), Some(&git_dir), None, "work"),
            None
        );
        assert!(runner.asked_of("sykli").is_empty());
        // gh unknown: the one unknown line, and sykli never asked.
        let runner = FakeRunner::new().answering("gh", 1, "", "auth required");
        let found = for_branch(&runner, temp.path(), Some(&git_dir), None, "work")
            .expect("gh was asked and failed");
        assert!(matches!(found, PrContext::Unknown(_)));
        assert!(runner.asked_of("sykli").is_empty());
    }

    /// WP-13: a `gh` call that hangs is killed at the bound and the block
    /// degrades to unknown — enter never waits on it unboundedly. This goes
    /// through the real [`crate::command::BoundedCommandRunner`] with its
    /// ratified deadline, so it takes about that long (10s) by design.
    #[cfg(unix)]
    #[test]
    fn a_gh_call_that_hangs_is_killed_and_the_block_says_unknown() {
        use std::os::unix::fs::PermissionsExt as _;
        let temp = tempfile::tempdir().unwrap();
        let git_dir = temp.path().join(".git");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(
            git_dir.join("config"),
            "[remote \"origin\"]\n\turl = git@github.com:false-systems/toimija.git\n",
        )
        .unwrap();
        let gh = temp.path().join("gh");
        std::fs::write(&gh, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let started = std::time::Instant::now();
        let answer = open_pr_with(
            &crate::command::BoundedCommandRunner,
            temp.path(),
            "work",
            gh.to_str().unwrap(),
        );
        let reason = answer.unwrap_err();
        assert!(
            reason.contains("did not answer within"),
            "the bound says why: {reason}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "a killed child is reaped, not joined forever: {:?}",
            started.elapsed()
        );
        // And the mapping end to end: a read that fails at the bound says
        // unknown, never a hang, never a fabricated status.
        let runner = FakeRunner::new().failing(
            "gh",
            io::ErrorKind::Other,
            "the tool did not answer within 10s",
        );
        let found = for_branch(&runner, temp.path(), Some(&git_dir), None, "work")
            .expect("gh was asked and failed");
        let PrContext::Unknown(reason) = found else {
            panic!("a failed read says unknown");
        };
        assert!(reason.contains("did not answer within"), "{reason}");
        assert_eq!(
            headline(&PrContext::Unknown(reason.clone())),
            format!("PR state: unknown ({reason})")
        );
    }
}
