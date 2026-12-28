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
    // WP-08B TOI-003: a failed git lookup is said with its kind, and a base
    // that was never established is noted — not silent.
    let mut base_lookup_failed = false;
    let base = work::default_branch(common, &mut gaps).or_else(|| {
        match git::default_branch_full(runner, root) {
            Ok(Some((name, full))) => Some(work::DefaultBranch { name, full }),
            Ok(None) => None,
            Err(reason) => {
                base_lookup_failed = true;
                gaps.push(format!(
                    "works: the default branch could not be determined: {reason}"
                ));
                None
            }
        }
    });
    if base.is_none() && !base_lookup_failed && !handovers.is_empty() {
        gaps.push(
            "works: no default branch (origin/HEAD, origin/main, origin/master, main, master); \
             in-base work cannot be told"
                .to_string(),
        );
    }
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

/// The base of a v1 branch-status document, decoded on its own so one
/// malformed field never discards its readable siblings.
#[derive(Debug, Deserialize)]
struct SykliBase {
    branch: String,
}

/// One branch entry of a v1 branch-status document, decoded on its own so a
/// malformed sibling never discards the readable ones.
#[derive(Debug, Deserialize)]
struct SykliBranch {
    branch: String,
    #[serde(default)]
    proof: Option<String>,
}

/// One readable branch entry: the named base is left out (it is landed, and
/// its proof is not pending work), and the proof token maps per the ratified
/// table.
fn sykli_branch(
    branch: SykliBranch,
    base: Option<&str>,
    items: &mut Vec<PendingItem>,
    gaps: &mut Vec<String>,
) {
    if Some(branch.branch.as_str()) == base {
        return;
    }
    let item = |what: &str| PendingItem {
        source: "sykli".to_string(),
        kind: "proof".to_string(),
        what: what.to_string(),
        where_: branch.branch.clone(),
    };
    match branch.proof.as_deref() {
        // Advisory items: visible, and not automatic report gaps.
        Some("pending") => items.push(item("proof pending")),
        // The branch document carries no coverage or gap data behind the
        // token, so the ratified reason-unknown text is used rather than
        // an invented reason.
        Some("partial") => items.push(item("partial proof; reason unknown")),
        Some("stale") => items.push(item("proof is stale")),
        Some("failed") => items.push(item("the gate failed")),
        Some("conflict") => items.push(item("the receipts conflict")),
        Some("none") => items.push(item("no proof")),
        // Proven needs no item; the legacy v1 token `passed` maps to it.
        Some("proven" | "passed") => {}
        // `unknown` and any unrecognized token: a gap, never proof and
        // never a quiet "no proof".
        Some(_) => gaps.push(format!(
            "sykli: cannot tell whether {} is proven",
            branch.branch
        )),
        // No proof token at all is not the `none` token: the document
        // did not say, so it is a gap, not a "no proof" item.
        None => gaps.push(format!(
            "sykli: {} carries no proof token, so whether it is proven is unknown",
            branch.branch
        )),
    }
}

/// The v1 fields, each read on its own so one malformed field never
/// discards its readable siblings. Warnings have already been kept by
/// `sykli_document`.
fn sykli_v1_fields(
    document: &serde_json::Value,
    items: &mut Vec<PendingItem>,
    gaps: &mut Vec<String>,
) {
    // The base is left out only when the document names one. Null, absent
    // and malformed are each their own gap, and no branch is guessed to be
    // the base in any of them.
    let base = match document.get("base") {
        None => {
            gaps.push(
                "sykli: the document names no base, so no branch is left out as the base"
                    .to_string(),
            );
            None
        }
        Some(serde_json::Value::Null) => {
            gaps.push(
                "sykli: the base is null, so it is unknown and no branch is left out as the base"
                    .to_string(),
            );
            None
        }
        Some(value) if !value.is_object() => {
            // Serde would decode a struct from a positional array, so a
            // malformed base like ["feat/failed"] could otherwise silently
            // exclude that branch with no gap (third review finding).
            gaps.push(
                "sykli: the base is malformed (not an object), so it is unknown and no branch is left out as the base"
                    .to_string(),
            );
            None
        }
        Some(value) => match serde_json::from_value::<SykliBase>(value.clone()) {
            Ok(base) => Some(base.branch),
            Err(error) => {
                gaps.push(format!(
                    "sykli: the base is malformed ({error}), so it is unknown and no branch is left out as the base"
                ));
                None
            }
        },
    };
    // Branches are read one by one: a malformed entry is its own gap and
    // never discards its readable siblings.
    match document.get("branches") {
        None => {}
        Some(serde_json::Value::Array(list)) => {
            for (index, entry) in list.iter().enumerate() {
                if !entry.is_object() {
                    // Same positional-array hole as the base: refuse it
                    // explicitly rather than decoding it positionally.
                    gaps.push(format!(
                        "sykli: branch entry #{} is malformed (not an object); its readable siblings are kept",
                        index + 1
                    ));
                    continue;
                }
                match serde_json::from_value::<SykliBranch>(entry.clone()) {
                    Ok(branch) => sykli_branch(branch, base.as_deref(), items, gaps),
                    Err(error) => gaps.push(format!(
                        "sykli: branch entry #{} is malformed ({error}); its readable siblings are kept",
                        index + 1
                    )),
                }
            }
        }
        Some(_) => gaps.push(
            "sykli: the document's branches are not a list, so they cannot be read".to_string(),
        ),
    }
}

fn read_sykli(root: &Path, items: &mut Vec<PendingItem>, gaps: &mut Vec<String>) {
    match run_tool("sykli", &["status", "--json"], root) {
        Ok((code, out)) => match serde_json::from_str::<serde_json::Value>(&out) {
            Ok(document) => {
                // A document is read on every exit path. Branch status exits
                // 0 whenever it emits one and reserves nonzero exits for no
                // usable document — but if a document arrives on a nonzero
                // exit anyway, its readable content is kept and the exit is
                // noted as a gap, never turned into an all-clear.
                if code != 0 {
                    gaps.push(format!(
                        "sykli status exited {code} with a document; its readable content is kept"
                    ));
                }
                sykli_document(&document, items, gaps);
            }
            Err(error) => {
                if out.trim().is_empty() {
                    gaps.push(format!(
                        "sykli status failed (exit {code}) with no document"
                    ));
                } else {
                    gaps.push(format!(
                        "sykli status was not understood (exit {code}): {error}"
                    ));
                }
            }
        },
        Err(reason) => gaps.push(format!("sykli: {reason}")),
    }
}

/// Read one branch-status document. The `schema` field is checked on the raw
/// document before anything is decoded as v1 — serde's tolerance of unknown
/// fields is not version negotiation — so an unsupported version is a gap
/// whatever shape its fields take, and its branches are not interpreted
/// under a version this reader does not know. Warnings are plain strings in
/// every version and are kept on every path; within v1 each field is read on
/// its own, so one malformed field never discards its readable siblings.
fn sykli_document(
    document: &serde_json::Value,
    items: &mut Vec<PendingItem>,
    gaps: &mut Vec<String>,
) {
    // Warnings are kept whatever else the document holds; a warnings field
    // that is not a list of strings is itself a gap, never a silent drop.
    let keep_warnings = |gaps: &mut Vec<String>| match document.get("warnings") {
        None => {}
        Some(serde_json::Value::Array(list)) => {
            let mut unreadable = 0;
            for warning in list {
                match warning.as_str() {
                    Some(warning) => gaps.push(format!("sykli: {warning}")),
                    None => unreadable += 1,
                }
            }
            if unreadable > 0 {
                gaps.push(format!(
                    "sykli: {unreadable} warning {} not readable strings",
                    if unreadable == 1 {
                        "entry is"
                    } else {
                        "entries are"
                    }
                ));
            }
        }
        Some(_) => gaps.push(
            "sykli: the document's warnings are not a list, so they cannot be read".to_string(),
        ),
    };
    match document["schema"].as_str() {
        Some("sykli-branch-status.v1") => {
            keep_warnings(gaps);
            sykli_v1_fields(document, items, gaps);
        }
        Some(other) => {
            gaps.push(format!(
                "sykli: unsupported status schema {other:?}; only sykli-branch-status.v1 is read, readable warnings kept"
            ));
            keep_warnings(gaps);
        }
        None => {
            gaps.push(
                "sykli: the status document names no schema; only sykli-branch-status.v1 is read, readable warnings kept"
                    .to_string(),
            );
            keep_warnings(gaps);
        }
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
        // The named base carries a token that would make an item if the base
        // were not excluded, so a regression that stops excluding it is
        // caught here.
        let document: serde_json::Value = serde_json::from_str(
            r#"{"schema":"sykli-branch-status.v1","base":{"branch":"main"},"branches":[
                {"branch":"main","proof":"none"},
                {"branch":"feat/a"},
                {"branch":"feat/b","proof":"failed"},
                {"branch":"feat/c","proof":"conflict"},
                {"branch":"feat/d","proof":"unknown"},
                {"branch":"feat/e","proof":"proven"},
                {"branch":"feat/f","proof":"partial"},
                {"branch":"feat/g","proof":"new-verdict"},
                {"branch":"feat/h","proof":"pending"},
                {"branch":"feat/i","proof":"passed"},
                {"branch":"feat/j","proof":"stale"},
                {"branch":"feat/k","proof":"none"}
            ],"warnings":["feat/d: cannot say"]}"#,
        )
        .unwrap();
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        sykli_document(&document, &mut items, &mut gaps);
        let kinds: Vec<(&str, &str)> = items
            .iter()
            .map(|item| (item.where_.as_str(), item.what.as_str()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("feat/b", "the gate failed"),
                ("feat/c", "the receipts conflict"),
                ("feat/f", "partial proof; reason unknown"),
                ("feat/h", "proof pending"),
                ("feat/j", "proof is stale"),
                ("feat/k", "no proof"),
            ]
        );
        // main is left out as the named base; proven branches and the legacy
        // `passed` token need no item; `unknown`, unrecognized tokens and a
        // missing proof token are gaps, never "no proof" items.
        assert_eq!(
            gaps,
            vec![
                "sykli: feat/d: cannot say".to_string(),
                "sykli: feat/a carries no proof token, so whether it is proven is unknown"
                    .to_string(),
                "sykli: cannot tell whether feat/d is proven".to_string(),
                "sykli: cannot tell whether feat/g is proven".to_string(),
            ]
        );
    }

    /// D-05 §3 (ratified 2026-12-25), with the first independent review's
    /// blocking finding: the schema is checked on the raw document before
    /// anything is decoded as v1, so an unsupported version is a gap whatever
    /// shape its `base` and `branches` take, and its readable warnings are
    /// kept — a typed decode first would discard them when the shape differs.
    #[test]
    fn an_unsupported_or_unnamed_schema_is_a_gap_and_keeps_readable_warnings() {
        for (document, named) in [
            (
                r#"{"schema":"sykli-branch-status.v99","base":{"branch":"main"},"branches":[{"branch":"feat/failed","proof":"failed"}],"warnings":["feat/failed: gate red"]}"#,
                "v99",
            ),
            (
                r#"{"base":{"branch":"main"},"branches":[{"branch":"feat/failed","proof":"failed"}],"warnings":["feat/failed: gate red"]}"#,
                "schema",
            ),
            // An unsupported version whose base and branches have another
            // shape entirely: the typed v1 decode cannot read it, and the
            // warnings must still survive.
            (
                r#"{"schema":"sykli-branch-status.v99","base":{"name":"main"},"branches":{"odd":true},"warnings":["feat/failed: gate red"]}"#,
                "v99",
            ),
        ] {
            let document: serde_json::Value = serde_json::from_str(document).unwrap();
            let mut items = Vec::new();
            let mut gaps = Vec::new();
            sykli_document(&document, &mut items, &mut gaps);
            assert!(
                items.is_empty(),
                "branches are not interpreted under an unknown version: {items:?}"
            );
            assert!(
                gaps.iter().any(|gap| gap.contains(named)),
                "the version problem is named: {gaps:?}"
            );
            assert!(
                gaps.iter().any(|gap| gap.contains("gate red")),
                "the readable warning is kept: {gaps:?}"
            );
        }
    }

    /// WP-00 finding T3, ratified by the D-05 §9 disposition (2026-12-25):
    /// `Some("pending")` maps to an advisory item, so a branch whose gate is
    /// still running is visible and `pending` never reports a quiet day over
    /// it. Verified RED against the pre-D05-T reader on 2026-12-25. The
    /// end-to-end shape (stubbed tools, exit code, text) is pinned by the
    /// CLI test `a_pending_sykli_proof_is_visible_as_an_advisory_item` in
    /// tests/cli_enter.rs.
    #[test]
    fn a_pending_proof_is_visible_as_an_advisory_item() {
        let document: serde_json::Value = serde_json::from_str(
            r#"{"schema":"sykli-branch-status.v1","base":{"branch":"main"},"branches":[
                {"branch":"main","proof":"proven"},
                {"branch":"feat/pending","proof":"pending"}
            ]}"#,
        )
        .unwrap();
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        sykli_document(&document, &mut items, &mut gaps);
        assert!(
            items
                .iter()
                .any(|item| item.source == "sykli" && item.where_ == "feat/pending"),
            "a pending proof must be visible as an advisory item, got {items:?}"
        );
    }

    /// WP-00 finding T4 / D-05 §3, ratified 2026-12-25: a null base no
    /// longer fails the whole decode. It decodes as its own state, distinct
    /// from a present and an absent base, and the readable branches and
    /// warnings survive with the unknown base named as a gap. This replaces
    /// the ignored characterization
    /// `wp00_d05_a_null_base_fails_the_whole_decode_today`, which pinned the
    /// pre-D05-T all-or-nothing decode; the CLI vector
    /// `a_null_base_keeps_readable_items_and_warnings_with_explicit_partial_coverage`
    /// was verified RED against that reader on 2026-12-25.
    #[test]
    fn a_null_base_decodes_as_its_own_state_and_keeps_readable_content() {
        let document: serde_json::Value = serde_json::from_str(
            r#"{"schema":"sykli-branch-status.v1","base":null,"branches":[{"branch":"feat/failed","proof":"failed"}],"warnings":["feat/failed: gate red"]}"#,
        )
        .expect("a null base decodes");
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        sykli_document(&document, &mut items, &mut gaps);
        assert!(
            items.iter().any(|item| item.where_ == "feat/failed"),
            "the readable failed branch is retained: {items:?}"
        );
        assert!(
            gaps.iter().any(|gap| gap.contains("gate red")),
            "the readable warning is retained: {gaps:?}"
        );
        assert!(
            gaps.iter().any(|gap| gap.contains("base is null")),
            "the null base is named as its own gap: {gaps:?}"
        );
    }

    /// D-05 §3 (ratified 2026-12-25): an absent base is its own state,
    /// distinct from a null base — the document simply names no base — and
    /// the readable content is retained with no branch guessed to be the
    /// base and left out.
    #[test]
    fn an_absent_base_decodes_as_its_own_state_and_keeps_readable_content() {
        let document: serde_json::Value = serde_json::from_str(
            r#"{"schema":"sykli-branch-status.v1","branches":[{"branch":"feat/failed","proof":"failed"}],"warnings":["feat/failed: gate red"]}"#,
        )
        .expect("an absent base decodes");
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        sykli_document(&document, &mut items, &mut gaps);
        assert!(
            items.iter().any(|item| item.where_ == "feat/failed"),
            "the readable failed branch is retained: {items:?}"
        );
        assert!(
            gaps.iter().any(|gap| gap.contains("names no base")),
            "the absent base is named as its own gap, distinct from null: {gaps:?}"
        );
    }

    /// Second review round, look finding: one malformed field never discards
    /// its readable siblings. A malformed branch entry keeps its siblings and
    /// the warnings; a malformed base is its own gap while the branches are
    /// still read.
    #[test]
    fn a_malformed_field_never_discards_its_readable_siblings() {
        let document: serde_json::Value = serde_json::from_str(
            r#"{"schema":"sykli-branch-status.v1","base":{"branch":"main"},"branches":[{"branch":"feat/failed","proof":"failed"},{"branch":"feat/broken","proof":42}],"warnings":["feat/failed: gate red"]}"#,
        )
        .unwrap();
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        sykli_document(&document, &mut items, &mut gaps);
        assert!(
            items.iter().any(|item| item.where_ == "feat/failed"),
            "the readable sibling branch is retained: {items:?}"
        );
        assert!(
            gaps.iter().any(|gap| gap.contains("malformed")),
            "the malformed entry is named as a gap: {gaps:?}"
        );
        assert!(
            gaps.iter().any(|gap| gap.contains("gate red")),
            "the readable warning is retained: {gaps:?}"
        );

        let document: serde_json::Value = serde_json::from_str(
            r#"{"schema":"sykli-branch-status.v1","base":42,"branches":[{"branch":"feat/failed","proof":"failed"}]}"#,
        )
        .unwrap();
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        sykli_document(&document, &mut items, &mut gaps);
        assert!(
            items.iter().any(|item| item.where_ == "feat/failed"),
            "the branches are still read under a malformed base: {items:?}"
        );
        assert!(
            gaps.iter().any(|gap| gap.contains("base is malformed")),
            "the malformed base is named as its own gap: {gaps:?}"
        );

        // Third review finding: serde decodes a struct from a positional
        // array, so a malformed base like ["feat/failed"] would otherwise
        // silently exclude that branch with no gap.
        let document: serde_json::Value = serde_json::from_str(
            r#"{"schema":"sykli-branch-status.v1","base":["feat/failed"],"branches":[{"branch":"feat/failed","proof":"failed"}]}"#,
        )
        .unwrap();
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        sykli_document(&document, &mut items, &mut gaps);
        assert!(
            items.iter().any(|item| item.where_ == "feat/failed"),
            "a positional-array base must not silently exclude the branch: {items:?}"
        );
        assert!(
            gaps.iter().any(|gap| gap.contains("base is malformed")),
            "the positional-array base is named as a gap: {gaps:?}"
        );

        let document: serde_json::Value = serde_json::from_str(
            r#"{"schema":"sykli-branch-status.v1","base":{"branch":"main"},"branches":[["feat/failed","failed"],{"branch":"feat/ok","proof":"failed"}]}"#,
        )
        .unwrap();
        let mut items = Vec::new();
        let mut gaps = Vec::new();
        sykli_document(&document, &mut items, &mut gaps);
        assert!(
            items.iter().any(|item| item.where_ == "feat/ok"),
            "the readable sibling is retained beside a positional-array entry: {items:?}"
        );
        assert!(
            gaps.iter().any(|gap| gap.contains("malformed")),
            "the positional-array entry is named as a gap: {gaps:?}"
        );
    }
}
