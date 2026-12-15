//! `toimija pending` — read-only: what is waiting on a human, across the SDLC
//! tools. It reports facts and refuses to decide. Every item names its source,
//! what kind of thing it is, what it says and where it lives; a source that
//! cannot be read is a gap, never a quiet "none".

use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::work;

/// The JSON schema the report carries.
pub const SCHEMA: &str = "toimija-pending.v1";

/// One thing that needs a human.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingItem {
    /// Which tool said it: `toimija`, `ohjaa`, `sykli`.
    pub source: String,
    /// What kind of thing it is: `handover`, `proposal`, `proof`.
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
pub fn read(root: &Path, common: &Path) -> PendingReport {
    let mut items = Vec::new();
    let mut gaps = Vec::new();

    let handovers = work::handovers_report(common);
    gaps.extend(
        handovers
            .unreadable
            .iter()
            .map(|reason| format!("handover: {reason}")),
    );
    for entry in handovers.handovers {
        items.push(PendingItem {
            source: "toimija".to_string(),
            kind: "handover".to_string(),
            what: if entry.first_line.is_empty() {
                "no note".to_string()
            } else {
                entry.first_line
            },
            where_: entry.branch,
        });
    }

    read_ohjaa(root, &mut items, &mut gaps);
    read_sykli(root, &mut items, &mut gaps);

    PendingReport {
        schema: SCHEMA,
        items,
        gaps,
    }
}

/// Proposals ohjaa has not accepted, rejected or retired, read from
/// `ohjaa review --list`. It is asked as a program, never read from its
/// files: a missing or unreadable ohjaa is a gap, not a quiet day.
fn read_ohjaa(root: &Path, items: &mut Vec<PendingItem>, gaps: &mut Vec<String>) {
    match run_tool("ohjaa", &["review", "--list"], root) {
        Ok((0, out)) => {
            for line in out.lines().map(str::trim).filter(|line| !line.is_empty()) {
                if line == "nothing is waiting for a decision" {
                    continue;
                }
                items.push(PendingItem {
                    source: "ohjaa".to_string(),
                    kind: "proposal".to_string(),
                    what: line.to_string(),
                    where_: String::new(),
                });
            }
        }
        Ok((code, _)) => gaps.push(format!("ohjaa review --list failed (exit {code})")),
        Err(reason) => gaps.push(format!("ohjaa: {reason}")),
    }
}

/// The branches of `sykli status --json` that carry no proof, read as a
/// program. The base branch is left out: it is landed, and its proof is not
/// pending work.
#[derive(Debug, Deserialize)]
struct SykliStatus {
    base: SykliBase,
    #[serde(default)]
    branches: Vec<SykliBranch>,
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

fn read_sykli(root: &Path, items: &mut Vec<PendingItem>, gaps: &mut Vec<String>) {
    match run_tool("sykli", &["status", "--json"], root) {
        Ok((0, out)) => match serde_json::from_str::<SykliStatus>(&out) {
            Ok(status) => {
                for branch in status.branches {
                    let unproven = matches!(
                        branch.proof.as_deref(),
                        None | Some("none") | Some("unknown")
                    );
                    if unproven && branch.branch != status.base.branch {
                        items.push(PendingItem {
                            source: "sykli".to_string(),
                            kind: "proof".to_string(),
                            what: "no proof".to_string(),
                            where_: branch.branch,
                        });
                    }
                }
            }
            Err(error) => gaps.push(format!("sykli status was not understood: {error}")),
        },
        Ok((code, _)) => gaps.push(format!("sykli status failed (exit {code})")),
        Err(reason) => gaps.push(format!("sykli: {reason}")),
    }
}

/// Ask a tool, as a program, and return its exit code and stdout. Nothing
/// reads a conversation: what comes back is numbers and lines only.
fn run_tool(tool: &str, args: &[&str], root: &Path) -> Result<(i32, String), String> {
    let output = Command::new(tool)
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => format!("{tool} is not installed"),
            _ => format!("{tool} could not be started: {error}"),
        })?;
    let code = output.status.code().unwrap_or(-1);
    Ok((code, String::from_utf8_lossy(&output.stdout).into_owned()))
}

/// The report for a person: one line per item, and a line per gap.
pub fn render_text(report: &PendingReport) -> String {
    let mut out = String::new();
    if report.items.is_empty() {
        out.push_str("Nothing is waiting on you.\n");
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
        // A program that cannot exist answers "not installed".
        let err = run_tool("no-such-program-e1a2b3c4", &[], Path::new("/tmp"));
        assert_eq!(
            err,
            Err("no-such-program-e1a2b3c4 is not installed".to_string())
        );
    }

    #[test]
    fn text_says_when_nothing_is_pending_and_lists_gaps() {
        let report = PendingReport {
            schema: SCHEMA,
            items: vec![],
            gaps: vec!["sykli: not installed".to_string()],
        };
        let text = render_text(&report);
        assert!(text.contains("Nothing is waiting on you."));
        assert!(text.contains("not read: sykli: not installed"));
    }
}
