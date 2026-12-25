//! `toimija pending` — read-only: what is waiting on a human, across the SDLC
//! tools. It reports facts and refuses to decide. Every item names its source,
//! what kind of thing it is, what it says and where it lives; a source that
//! cannot be read is a gap, never a quiet "none".

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::command::CommandRunner;
use crate::git;
use crate::work;

/// The JSON schema the report carries.
pub const SCHEMA: &str = "toimija-pending.v1";

/// One thing that needs a human.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingItem {
    /// Which tool said it: `toimija`, `ohjaa`, `sykli`, `vessa`.
    pub source: String,
    /// What kind of thing it is: `handover`, `proposal`, `proof`, `trace`.
    pub kind: String,
    /// What it says, one line.
    pub what: String,
    /// Where it lives: a branch, a path, or empty.
    #[serde(rename = "where")]
    pub where_: String,
}

/// Everything `pending` found, and what it could not read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingReport {
    pub schema: &'static str,
    pub items: Vec<PendingItem>,
    pub gaps: Vec<String>,
}

impl PendingReport {
    /// Something needs a human.
    pub fn pending(&self) -> bool {
        !self.items.is_empty()
    }

    /// At least one source could not be read: the report is partial.
    pub fn partial(&self) -> bool {
        !self.gaps.is_empty()
    }
}

/// Read everything waiting on a human, from the clone whose common git dir is
/// `common`, working from `root`. Read-only; the caller names the clone.
pub fn read(runner: &dyn CommandRunner, root: &Path, common: &Path, quick: bool) -> PendingReport {
    let mut items = Vec::new();
    let mut gaps = Vec::new();

    let (handovers, unreadable) = work::handovers(common);
    gaps.extend(
        unreadable
            .iter()
            .map(|reason| format!("handover: {reason}")),
    );
    // A handover on a branch the default branch already contains is a note
    // on merged work, not something that needs a human now. The base is read
    // from files first, then from git, exactly as the packet reads it.
    let base = work::default_branch(common).or_else(|| {
        git::default_branch_full(runner, root)
            .map(|(name, full)| work::DefaultBranch { name, full })
    });
    let in_base = match &base {
        Some(base) => work::base_report(runner, root, common, base, &handovers),
        None => work::BaseReport::default(),
    };
    gaps.extend(
        in_base
            .gaps()
            .iter()
            .map(|reason| format!("works: {reason}")),
    );
    for (branch, handover) in handovers {
        if in_base.get(&branch).is_some() {
            continue;
        }
        let first_line = handover.first_line();
        items.push(PendingItem {
            source: "toimija".to_string(),
            kind: "handover".to_string(),
            what: if first_line.is_empty() {
                "no note".to_string()
            } else {
                first_line
            },
            where_: branch,
        });
    }

    // Vessa scans history; never start it in the checkout hook.
    std::thread::scope(|scope| {
        let trace = (!quick)
            .then(|| scope.spawn(|| run_tool("vessa", &["share", "--dry-run", "--json"], root)));
        read_ohjaa(root, &mut items, &mut gaps);
        read_sykli(root, &mut items, &mut gaps);
        let Some(trace) = trace else {
            gaps.push(
                "vessa: trace skipped for speed; run `toimija pending` for the full check".into(),
            );
            return;
        };
        match trace.join() {
            Ok(Ok((code @ (0 | 4), out))) => vessa_from(code, &out, &mut items, &mut gaps),
            Ok(Ok((code, _))) => {
                gaps.push(format!("vessa share --dry-run --json failed (exit {code})"))
            }
            Ok(Err(reason)) => gaps.push(format!("vessa: {reason}")),
            Err(_) => gaps.push("vessa: could not read trace".into()),
        }
    });

    PendingReport {
        schema: SCHEMA,
        items,
        gaps,
    }
}

// Only counts belong in the pending report. Never forward a person's
// identity, session identifiers or token records.
#[derive(Deserialize)]
struct Trace {
    schema: String,
    source_warnings: usize,
    sessions: Vec<TraceSession>,
}

#[derive(Deserialize)]
struct TraceSession {
    partial: bool,
}

fn vessa_from(code: i32, out: &str, items: &mut Vec<PendingItem>, gaps: &mut Vec<String>) {
    let Some(trace) = serde_json::from_str::<Trace>(out)
        .ok()
        .filter(|u| u.schema == "vessa-team-trace.v1")
    else {
        gaps.push("vessa: expected vessa-team-trace.v1 from vessa share --dry-run --json".into());
        return;
    };
    let count = trace.sessions.len();
    let partial = trace.sessions.iter().filter(|s| s.partial).count();
    let warnings = trace.source_warnings;
    if code == 4 || warnings > 0 || partial > 0 {
        let noun = if warnings == 1 { "warning" } else { "warnings" };
        gaps.push(format!("vessa: partial trace ({warnings} source {noun}, {partial} incomplete in this list); see vessa share --dry-run"));
    }
    if count > 0 {
        let noun = if count == 1 { "session" } else { "sessions" };
        items.push(PendingItem {
            source: "vessa".into(),
            kind: "trace".into(),
            what: format!("{count} {noun} with new or changed trace to share"),
            where_: "vessa share --dry-run".into(),
        });
    }
}

/// Proposals ohjaa has not accepted, rejected or retired, read from
/// `ohjaa review --list --json` (the D3 contract). It is asked as a program,
/// never read from its files: a missing or unreadable ohjaa is a gap, not a
/// quiet day.
#[derive(Debug, Deserialize)]
struct OhjaaPending {
    #[serde(default)]
    waiting: Vec<OhjaaWaiting>,
    #[serde(default)]
    unreadable: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct OhjaaWaiting {
    id: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    title: String,
}

/// Turn ohjaa's report into items and gaps. Pure, so a test can feed it
/// ohjaa's words without an installed ohjaa.
fn ohjaa_from(
    out: &str,
    items: &mut Vec<PendingItem>,
    gaps: &mut Vec<String>,
) -> Result<(), String> {
    let pending: OhjaaPending = serde_json::from_str(out).map_err(|error| error.to_string())?;
    for waiting in pending.waiting {
        let OhjaaWaiting {
            id,
            scope,
            repo,
            title,
        } = waiting;
        let place = match (&scope, repo.as_ref()) {
            (scope, Some(repo)) if !scope.is_empty() => format!("{scope} · {repo}"),
            (_, Some(repo)) => repo.clone(),
            (scope, None) => scope.clone(),
        };
        items.push(PendingItem {
            source: "ohjaa".to_string(),
            kind: "proposal".to_string(),
            what: if title.is_empty() { id } else { title },
            where_: place,
        });
    }
    gaps.extend(
        pending
            .unreadable
            .iter()
            .map(|reason| format!("ohjaa: {reason}")),
    );
    Ok(())
}

fn read_ohjaa(root: &Path, items: &mut Vec<PendingItem>, gaps: &mut Vec<String>) {
    match run_tool("ohjaa", &["review", "--list", "--json"], root) {
        // ohjaa exits 4 when it read only part: the readable proposals and
        // the unreadable are both in the JSON, so neither is thrown away.
        Ok((0 | 4, out)) => {
            if let Err(reason) = ohjaa_from(&out, items, gaps) {
                gaps.push(format!("ohjaa review --list was not understood: {reason}"));
            }
        }
        Ok((code, _)) => gaps.push(format!("ohjaa review --list --json failed (exit {code})")),
        Err(reason) => gaps.push(format!("ohjaa: {reason}")),
    }
}

/// The branches of `sykli status --json` that carry no usable proof, read as
/// a program. The base branch is left out: it is landed, and its proof is not
/// pending work.
#[derive(Debug, Deserialize)]
struct SykliStatus {
    base: SykliBase,
    #[serde(default)]
    branches: Vec<SykliBranch>,
    #[serde(default)]
    warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SykliBase {
    branch: String,
}

#[derive(Debug, Deserialize)]
struct SykliBranch {
    branch: String,
    #[serde(default)]
    proof: Option<String>,
}

/// Turn sykli's report into items and gaps. Pure, so a test can feed it
/// sykli's words without an installed sykli.
fn sykli_from(status: SykliStatus, items: &mut Vec<PendingItem>, gaps: &mut Vec<String>) {
    gaps.extend(status.warnings.iter().map(|w| format!("sykli: {w}")));
    for branch in status.branches {
        if branch.branch == status.base.branch {
            continue;
        }
        match branch.proof.as_deref() {
            Some("partial") => items.push(PendingItem {
                source: "sykli".into(),
                kind: "proof".into(),
                what: "only selected tasks ran".into(),
                where_: branch.branch,
            }),
            Some("failed") => items.push(PendingItem {
                source: "sykli".to_string(),
                kind: "proof".to_string(),
                what: "the gate failed".to_string(),
                where_: branch.branch,
            }),
            Some("conflict") => items.push(PendingItem {
                source: "sykli".to_string(),
                kind: "proof".to_string(),
                what: "the receipts conflict".to_string(),
                where_: branch.branch,
            }),
            Some("stale") => items.push(PendingItem {
                source: "sykli".to_string(),
                kind: "proof".to_string(),
                what: "proof is stale".to_string(),
                where_: branch.branch,
            }),
            None | Some("none") => items.push(PendingItem {
                source: "sykli".to_string(),
                kind: "proof".to_string(),
                what: "no proof".to_string(),
                where_: branch.branch,
            }),
            // Cannot tell whether it is proven: a gap, never a quiet "none".
            Some("proven" | "pending") => {}
            Some(_) => gaps.push(format!(
                "sykli: cannot tell whether {} is proven",
                branch.branch
            )),
        }
    }
}

fn read_sykli(root: &Path, items: &mut Vec<PendingItem>, gaps: &mut Vec<String>) {
    match run_tool("sykli", &["status", "--json"], root) {
        Ok((0, out)) => match serde_json::from_str::<SykliStatus>(&out) {
            Ok(status) => sykli_from(status, items, gaps),
            Err(error) => gaps.push(format!("sykli status was not understood: {error}")),
        },
        Ok((code, _)) => gaps.push(format!("sykli status failed (exit {code})")),
        Err(reason) => gaps.push(format!("sykli: {reason}")),
    }
}

/// Ask a tool, as a program, and return its exit code and stdout. Nothing
/// reads a conversation: what comes back is numbers and lines only. A tool
/// that has not answered within its time bound is killed and said so.
fn run_tool(tool: &str, args: &[&str], root: &Path) -> Result<(i32, String), String> {
    let mut child = Command::new(tool)
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => format!("{tool} is not installed"),
            _ => format!("{tool} could not be started: {error}"),
        })?;
    let stdout = child.stdout.take().expect("stdout is piped");
    // Read stdout on its own thread: a tool that writes a lot and never
    // exits must not deadlock the pipe while the main thread waits. Its
    // result comes back through a channel, so the wait for it is bounded too.
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read as _;
        let mut buf = Vec::new();
        let mut reader = stdout.take(MAX_REPORT + 1);
        let _ = sent.send(reader.read_to_end(&mut buf).map(|_| buf));
    });
    let timeout = Duration::from_secs(if tool == "vessa" { 60 } else { 5 });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{tool} did not answer within {}s",
                    timeout.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(error) => return Err(format!("{tool} could not be waited on: {error}")),
        }
    };
    // The child is gone; a descendant may still hold its stdout pipe, so the
    // reader is bounded too, never a hang.
    let out = match received
        .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
    {
        Ok(Ok(buf)) if buf.len() as u64 > MAX_REPORT => {
            return Err(format!("{tool} report exceeded 16 MiB"));
        }
        Ok(Ok(buf)) => {
            String::from_utf8(buf).map_err(|_| format!("{tool} report was not UTF-8"))?
        }
        Ok(Err(e)) => return Err(format!("{tool} report could not be read: {e}")),
        Err(_) => return Err(format!("{tool} kept its output open after it ended")),
    };
    Ok((status.code().unwrap_or(-1), out))
}

const MAX_REPORT: u64 = 16 * 1024 * 1024;

/// The report for a person: one line per item, and a line per gap.
pub fn render_text(report: &PendingReport) -> String {
    let mut out = String::new();
    if !report.pending() {
        if !report.partial() {
            out.push_str("Nothing is waiting on you.\n");
        } else {
            out.push_str("Nothing readable is waiting; some sources could not be read.\n");
        }
    } else {
        let count = report.items.len();
        out.push_str(&format!(
            "{count} thing{} need{} you:\n\n",
            if count == 1 { "" } else { "s" },
            if count == 1 { "s" } else { "" }
        ));
        for item in &report.items {
            let place = if item.where_.is_empty() {
                "—".to_string()
            } else {
                item.where_.clone()
            };
            out.push_str(&format!(
                "  {} / {} / {} — {}\n",
                item.source, item.kind, place, item.what
            ));
        }
    }
    for gap in &report.gaps {
        out.push_str(&format!("  not read: {gap}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_pending_counts_only_changed_sessions_and_retains_gaps() {
        let report = |code, text: &str| {
            let (mut items, mut gaps) = (Vec::new(), Vec::new());
            vessa_from(code, text, &mut items, &mut gaps);
            (items, gaps)
        };
        let empty = r#"{"schema":"vessa-team-trace.v1","source_warnings":0,"sessions":[]}"#;
        assert_eq!(report(0, empty), (vec![], vec![]));
        assert!(!report(4, empty).1.is_empty());
        for invalid in [
            "",
            "{}",
            r#"{"schema":"other","sessions":[],"source_warnings":0}"#,
        ] {
            assert!(!report(0, invalid).1.is_empty());
        }
        let (items, gaps) = report(
            4,
            r#"{"schema":"vessa-team-trace.v1","source_warnings":2,"sessions":[{"id":"private","partial":false},{"partial":true}]}"#,
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source, "vessa");
        assert!(items[0].what.contains("2 sessions"));
        assert!(!items[0].what.contains("private"));
        assert!(gaps.join(" ").contains("2 source"));
    }

    #[test]
    fn the_report_knows_whether_anything_is_pending_or_partial() {
        let clean = PendingReport {
            schema: SCHEMA,
            items: vec![],
            gaps: vec![],
        };
        assert!(!clean.pending());
        assert!(!clean.partial());

        let busy = PendingReport {
            schema: SCHEMA,
            items: vec![PendingItem {
                source: "toimija".to_string(),
                kind: "handover".to_string(),
                what: "the lexer is done".to_string(),
                where_: "feat/parser".to_string(),
            }],
            gaps: vec![],
        };
        assert!(busy.pending());
        assert!(!busy.partial());

        let partial = PendingReport {
            schema: SCHEMA,
            items: vec![],
            gaps: vec!["ohjaa: not installed".to_string()],
        };
        assert!(!partial.pending());
        assert!(partial.partial());
    }

    #[test]
    fn a_missing_tool_is_a_gap_and_never_an_empty_day() {
        let err = run_tool("no-such-program-e1a2b3c4", &[], Path::new("/tmp"));
        assert_eq!(
            err,
            Err("no-such-program-e1a2b3c4 is not installed".to_string())
        );
    }

    #[test]
    fn a_partial_report_with_nothing_readable_never_claims_nothing_waits() {
        let report = PendingReport {
            schema: SCHEMA,
            items: vec![],
            gaps: vec!["sykli: not installed".to_string()],
        };
        let text = render_text(&report);
        assert!(
            text.contains("Nothing readable is waiting"),
            "a partial report is not a quiet day: {text}"
        );
        assert!(text.contains("not read: sykli: not installed"), "{text}");
    }

    #[test]
    fn ohjaas_words_become_proposals_and_its_unreadable_become_gaps() {
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        ohjaa_from(
            r#"{
                "schema": "ohjaa-pending.v1",
                "waiting": [
                    {"id": "ask-before-deps", "kind": "lesson", "scope": "mine", "title": "Ask before adding a dependency."},
                    {"id": "podman", "kind": "fact", "scope": "repo", "repo": "/work/alpha", "title": "Containers run in podman."}
                ],
                "unreadable": ["/proposals/broken.md: malformed"]
            }"#,
            &mut items,
            &mut gaps,
        )
        .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].what, "Ask before adding a dependency.");
        assert_eq!(items[0].where_, "mine");
        assert_eq!(items[1].what, "Containers run in podman.");
        assert_eq!(items[1].where_, "repo · /work/alpha");
        assert_eq!(gaps, vec!["ohjaa: /proposals/broken.md: malformed"]);
    }

    #[test]
    fn syklis_proof_kinds_are_split_into_items_and_gaps() {
        let status = SykliStatus {
            base: SykliBase {
                branch: "main".to_string(),
            },
            branches: vec![
                SykliBranch {
                    branch: "main".to_string(),
                    proof: Some("none".to_string()),
                },
                SykliBranch {
                    branch: "feat/a".to_string(),
                    proof: None,
                },
                SykliBranch {
                    branch: "feat/b".to_string(),
                    proof: Some("failed".to_string()),
                },
                SykliBranch {
                    branch: "feat/c".to_string(),
                    proof: Some("conflict".to_string()),
                },
                SykliBranch {
                    branch: "feat/d".to_string(),
                    proof: Some("unknown".to_string()),
                },
                SykliBranch {
                    branch: "feat/e".to_string(),
                    proof: Some("proven".to_string()),
                },
                SykliBranch {
                    branch: "feat/f".into(),
                    proof: Some("partial".into()),
                },
                SykliBranch {
                    branch: "feat/g".into(),
                    proof: Some("new-verdict".into()),
                },
            ],
            warnings: vec!["feat/d: cannot say".to_string()],
        };
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        sykli_from(status, &mut items, &mut gaps);
        let kinds: Vec<(&str, &str)> = items
            .iter()
            .map(|item| (item.where_.as_str(), item.what.as_str()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("feat/a", "no proof"),
                ("feat/b", "the gate failed"),
                ("feat/c", "the receipts conflict"),
                ("feat/f", "only selected tasks ran"),
            ]
        );
        // main is left out, a proven branch is left out, and `unknown` is a
        // gap rather than "no proof".
        assert_eq!(
            gaps,
            vec![
                "sykli: feat/d: cannot say".to_string(),
                "sykli: cannot tell whether feat/d is proven".to_string(),
                "sykli: cannot tell whether feat/g is proven".to_string(),
            ]
        );
    }

    /// WP-00 finding T3 (desired behavior — expected red on current code):
    /// `Some("pending")` maps to nothing here, so a branch whose gate is
    /// still running is invisible and `pending` reports a quiet day. A
    /// pending proof must surface as an advisory item. The end-to-end shape
    /// (stubbed tools, exit code, text) is pinned by the WP-00 T3 CLI test
    /// in tests/cli_enter.rs.
    #[test]
    fn a_pending_proof_is_visible_as_an_advisory_item() {
        let status: SykliStatus = serde_json::from_str(
            r#"{"base":{"branch":"main"},"branches":[
                {"branch":"main","proof":"proven"},
                {"branch":"feat/pending","proof":"pending"}
            ]}"#,
        )
        .unwrap();
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        sykli_from(status, &mut items, &mut gaps);
        assert!(
            items
                .iter()
                .any(|item| item.source == "sykli" && item.where_ == "feat/pending"),
            "a pending proof must be visible as an advisory item, got {items:?}"
        );
    }

    /// WP-00 finding T4 / decision D-05 (characterization, ignored until the
    /// owner ratifies the exact schema rollout): today a sykli status whose
    /// `base` is null fails the whole `SykliStatus` decode, so every
    /// readable branch and warning is lost behind one gap. What is decided
    /// (pinned by the WP-00 T4 CLI test in tests/cli_enter.rs): readable
    /// items and warnings are retained, the gap list is nonempty, exit 4.
    /// What is not decided (D-05): the exact shape of that report, including
    /// the gap's wording — the desired-behavior test deliberately pins no
    /// vocabulary, and this characterization pins today's all-or-nothing
    /// decode instead. D-05 must also settle the producer proof-token
    /// enumeration and the consumer mapping across tools, not only this
    /// consumer: Toimija treats `partial` and `stale` as items while Leon
    /// maps unrecognized tokens to "proof unavailable", and `pending` is
    /// dropped by Toimija (finding T3) but shown by Leon. This test must be
    /// revisited when D-05 lands.
    #[test]
    #[ignore = "D-05: exact schema rollout for a null base is an open owner decision"]
    fn wp00_d05_a_null_base_fails_the_whole_decode_today() {
        let document = r#"{"schema":"sykli-branch-status.v1","base":null,"branches":[{"branch":"feat/failed","proof":"failed"}],"warnings":["feat/failed: gate red"]}"#;
        let decoded = serde_json::from_str::<SykliStatus>(document);
        assert!(
            decoded.is_err(),
            "today a null base fails the whole decode; D-05 may change this: {decoded:?}"
        );
    }
}
