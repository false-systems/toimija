//! The read-scope register (CL-02-T T-6, ratified 2026-12-28): exactly
//! today's reads of other tools' stores, each with its boundary, per
//! false-brain `agent-tooling/contracts/contract-register.md` §6.7 (owner
//! answer OQ-7, 2026-12-28: register ALL listed reads — **a read not listed
//! here is not allowed**).
//!
//! Allowed (reader: toimija; read-only; D-10, design §4.3 — a composer reads
//! registered projections, never arbitrary domain stores):
//!
//! - `sykli status --json` / `sykli status --commit <rev> --json` (CLI;
//!   sykli-branch-status.v1 / sykli-commit-status.v1) — `src/graph.rs`,
//!   `src/pending.rs`, `src/validate.rs`.
//! - `refs/notes/sykli/review` via `git notes` (sykli-review.v1) —
//!   `src/graph.rs`.
//! - the `sykli.json` contract file — `src/validate.rs`.
//! - a sykli receipt file, **only at a path the commit-status document names
//!   in `current[].receipt`** (§6.7 boundary: read-only, only the paths the
//!   status document names, no writes, no other `.sykli/` internals) —
//!   `src/graph.rs`, guarded by [`named_receipt_path`].
//! - `vessa digest --since 24h --json --no-collect` (CLI; vessa-digest.v2) —
//!   `src/side/tools.rs`.
//! - `ohjaa check` (CLI; summary and flag lines) — `src/side/tools.rs`.
//! - `vessa share --dry-run --json` (CLI; vessa-team-trace.v1) —
//!   `src/pending.rs`.
//! - `ohjaa review --list --json` (CLI; ohjaa-pending.v1) — `src/pending.rs`.
//!
//! Denied (D-10; said as a structured gap, never performed):
//!
//! - the ohjaa home — registered for leon's historical display only (§6.7);
//! - vessa's raw transcripts or refs — private; only minimal derived facts
//!   leave;
//! - a direct `.sykli/` read at a path no status document names.
//!
//! Toimija remains an optional read-only composer (T-9): no network, no
//! daemon, and zero new git processes per command (`tests/cli_budgets.rs`
//! pins them).

use crate::coverage::{Gap, GapKind};

/// The one direct private-store read the register allows (§6.7): a sykli
/// receipt file, read-only, only at a path the commit-status document names
/// in `current[].receipt`. Returns the path when the document names it; a
/// path the document does not name is **denied** — said as a structured gap,
/// never read. This is the executable boundary at the one call site that
/// reads another tool's private store directly (`src/graph.rs`): a hand-made
/// or foreign document cannot widen it, because the read happens only
/// through this guard.
pub fn named_receipt_path<'a>(status: &serde_json::Value, path: &'a str) -> Result<&'a str, Gap> {
    let named = status["current"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .any(|entry| entry["receipt"].as_str() == Some(path))
        })
        .unwrap_or(false);
    if named {
        Ok(path)
    } else {
        Err(Gap {
            kind: GapKind::Unavailable,
            scope: "read-scope-register".to_string(),
            message: "a receipt read at a path the commit-status document does not name is \
                      denied by the read-scope register (§6.7)"
                .to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T-6/§6.7: the register allows the direct receipt read only at paths
    /// the commit-status document names; anything else is denied, said.
    #[test]
    fn a_receipt_read_is_allowed_only_at_document_named_paths() {
        let status = serde_json::json!({
            "schema": "sykli-commit-status.v1",
            "current": [
                {"receipt": "/repo/.sykli/receipts/abc.json", "judgement": "verified"},
                {"receipt": "/repo/.sykli/receipt.json", "judgement": "verified"}
            ]
        });
        assert_eq!(
            named_receipt_path(&status, "/repo/.sykli/receipts/abc.json").unwrap(),
            "/repo/.sykli/receipts/abc.json"
        );
        assert_eq!(
            named_receipt_path(&status, "/repo/.sykli/receipt.json").unwrap(),
            "/repo/.sykli/receipt.json"
        );
        // A path the document does not name — another `.sykli/` internal,
        // say — is denied with a said gap, never read.
        let denied = named_receipt_path(&status, "/repo/.sykli/runs/secret.json").unwrap_err();
        assert_eq!(denied.kind, GapKind::Unavailable);
        assert!(!denied.message.contains("/repo"), "{denied:?}");
        // A document with no `current` names nothing.
        let empty = serde_json::json!({"schema": "sykli-commit-status.v1"});
        assert!(named_receipt_path(&empty, "/repo/.sykli/receipt.json").is_err());
        // X-6: the gap carries safe identifiers only.
        assert_eq!(denied.scope, "read-scope-register");
    }
}
