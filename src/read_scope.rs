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
//!   in `current[].receipt` AND only inside the registered receipt locations**
//!   (§6.7 boundary: read-only, no writes, no other `.sykli/` internals) —
//!   `src/graph.rs`, guarded by [`named_receipt_path`]. The registered
//!   locations, derived from the repository the status was asked about, are
//!   the ones sykli itself keeps receipts in (sykli `src/status.rs:84-93`,
//!   `src/runs.rs:809`): the optional `<root>/.sykli/receipt.json`, any
//!   single `*.json` directly in `<root>/.sykli/receipts/` or
//!   `<common-git-dir>/sykli/receipts/`, and the copy a run kept in its own
//!   directory, `rcpt_*.json` directly in `<common-git-dir>/sykli/runs/<run>/`.
//!   A document-supplied path outside these is denied: the document does not
//!   control the locations, so a hand-made or foreign status document cannot
//!   widen the read (review finding: the guard accepted any path the document
//!   itself supplied).
//! - `vessa digest --since 24h --json --no-collect` (CLI; vessa-digest.v2) —
//!   `src/side/tools.rs`.
//! - `ohjaa check` (CLI; summary and flag lines) — `src/side/tools.rs`.
//! - `vessa share --dry-run --json` (CLI; vessa-team-trace.v1) — `src/pending.rs`.
//! - `ohjaa review --list --json` (CLI; ohjaa-pending.v1) — `src/pending.rs`.
//! - the `toimija side` change fingerprints: `std::fs::metadata` (mtime +
//!   length) on exactly the three sykli *directories* [`side_fingerprint_paths`]
//!   names — `src/side.rs` `fingerprint()`. Boundary: metadata only, never
//!   the content of anything inside them; the fingerprint decides only *when*
//!   the view re-asks git and sykli through their registered CLIs, and no
//!   fact from the store is composed into output. Registered as bounded
//!   metadata reads (the same precedent as the pending.rs CLI reads; review
//!   finding: the register must not contradict reads main already performs —
//!   these three are legitimate bounded metadata reads, so they are registered
//!   here explicitly rather than routed through the receipt guard, which
//!   governs content reads).
//!
//! Denied (D-10; said as a structured gap, never performed):
//!
//! - the ohjaa home — registered for leon's historical display only (§6.7);
//! - vessa's raw transcripts or refs — private; only minimal derived facts
//!   leave;
//! - a direct `.sykli/` **content** read at a path no status document names,
//!   or outside the registered receipt locations above (the registered side
//!   fingerprints stat directories and read no content; every other unnamed
//!   read stays denied — the deny rule is not weakened for them).
//!
//! Toimija remains an optional read-only composer (T-9): no network, no
//! daemon, and zero new git processes per command (`tests/cli_budgets.rs`
//! pins them).

use std::path::{Path, PathBuf};

use crate::coverage::{Gap, GapKind};

/// The three sykli store directories `toimija side` stats for its change
/// fingerprint — the complete registered set of direct sykli-store reads
/// outside the status-document-named receipt reads (module docs, Allowed).
/// Metadata only: the mtime and length of these *directories*, never the
/// content of anything inside them; the fingerprint decides only when the
/// view re-asks sykli through its registered CLI. The set is defined here,
/// next to the register, so a read outside it is a register change, not a
/// silent one (review finding: side.rs statted three unregistered sykli
/// directories while the register denied unnamed reads).
pub fn side_fingerprint_paths(
    git_dir: &Path,
    worktree: &Path,
    common_git_dir: &Path,
) -> [PathBuf; 3] {
    [
        git_dir.join("sykli").join("receipts"),
        worktree.join(".sykli").join("receipts"),
        common_git_dir.join("sykli").join("runs"),
    ]
}

/// The one direct private-store content read the register allows (§6.7): a
/// sykli receipt file, read-only, only at a path the commit-status document
/// names in `current[].receipt` **and** only inside the registered receipt
/// locations of the repository the status was asked about (module docs).
/// Returns the path when both hold; anything else is **denied** — said as a
/// structured gap, never read. This is the executable boundary at the one
/// call site that reads another tool's private store directly
/// (`src/graph.rs`): a hand-made or foreign document cannot widen it,
/// because a document-supplied path is read only when it also falls inside
/// the registered locations, which the document does not control.
pub fn named_receipt_path<'a>(
    status: &serde_json::Value,
    path: &'a str,
    repo_root: &Path,
) -> Result<&'a str, Gap> {
    let named = status["current"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .any(|entry| entry["receipt"].as_str() == Some(path))
        })
        .unwrap_or(false);
    if !named {
        return Err(denied(
            "a receipt read at a path the commit-status document does not name is \
             denied by the read-scope register (§6.7)",
        ));
    }
    if !registered_receipt_location(Path::new(path), repo_root) {
        return Err(denied(
            "a receipt read outside the registered receipt locations is denied by \
             the read-scope register (§6.7)",
        ));
    }
    Ok(path)
}

/// The denied-read gap, in safe fixed words (X-6: no path, no raw text).
fn denied(message: &str) -> Gap {
    Gap {
        kind: GapKind::Unavailable,
        scope: "read-scope-register".to_string(),
        message: message.to_string(),
    }
}

/// Whether `path` lies inside the registered sykli receipt locations of the
/// repository at `repo_root` (module docs): the optional
/// `<root>/.sykli/receipt.json`, any single `*.json` directly in
/// `<root>/.sykli/receipts/` or `<common-git-dir>/sykli/receipts/`, and the
/// copy a run kept in its own directory, `rcpt_*.json` directly in
/// `<common-git-dir>/sykli/runs/<run>/` — the locations sykli itself keeps
/// receipts (sykli `src/status.rs:84-93`, `src/runs.rs:809`). Everything
/// else — another `.sykli/` internal, another tool's store, any path outside
/// the repository's own stores — is not a registered receipt location.
///
/// The registered directories must be real directories, not links: a
/// symlink from one to any other directory — inside the working copy or
/// outside it — is denied, so the receipt-only boundary cannot be widened
/// to arbitrary JSON files (review findings). The file itself is resolved,
/// so a `/var` vs `/private/var` spelling of the same file is not
/// misclassified (the way sykli itself compares claimed paths), and a
/// linked file that lands outside its real directory is denied. A path
/// that cannot be resolved is denied, fail-closed: the read itself would
/// fail too, so nothing readable is lost.
fn registered_receipt_location(path: &Path, repo_root: &Path) -> bool {
    let Ok(resolved) = path.canonicalize() else {
        return false;
    };
    let Ok(root) = repo_root.canonicalize() else {
        return false;
    };
    // A registered directory must be a real directory, not a link. `root`
    // and `common` are already resolved, so a constructed path that
    // canonicalizes to itself has no symlink in any component below them;
    // a symlink from `.sykli/receipts` to any other directory — inside the
    // working copy or outside it — would otherwise widen the read to
    // arbitrary JSON files there (review findings: canonicalizing the
    // allowlisted directory let such links authorize reads outside the
    // registered receipt-only boundary).
    let common = crate::work::git_dir_of(&root).map(|git_dir| crate::work::common_dir_of(&git_dir));
    let real = |dir: &Path| -> bool {
        dir.canonicalize()
            .is_ok_and(|resolved| resolved.as_path() == dir)
    };
    // A single `*.json` file directly in `dir` (the parent check pins the
    // depth, so the name is one segment by construction; `.`/`..` and
    // separator-carrying names cannot appear as a file name here).
    let json_directly_in = |dir: PathBuf, prefix: &str| -> bool {
        if !real(&dir) {
            return false;
        }
        let Some(name) = resolved.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        resolved.parent() == Some(dir.as_path())
            && name.starts_with(prefix)
            && name.ends_with(".json")
            && name.len() > prefix.len() + ".json".len()
    };
    let dot_sykli = root.join(".sykli");
    // The optional single receipt file, named exactly, in a real `.sykli/`.
    if real(&dot_sykli)
        && resolved.parent() == Some(dot_sykli.as_path())
        && resolved.file_name().and_then(|name| name.to_str()) == Some("receipt.json")
    {
        return true;
    }
    if json_directly_in(dot_sykli.join("receipts"), "") {
        return true;
    }
    // The common git dir of the working copy at `repo_root`: where sykli
    // keeps the clone-wide receipts and the runs' own kept copies. When it
    // cannot be resolved, those locations are simply not registered here —
    // fail-closed.
    let Some(common) = &common else {
        return false;
    };
    if json_directly_in(common.join("sykli").join("receipts"), "") {
        return true;
    }
    // The copy a run kept in its own directory: `rcpt_*.json` directly in
    // `<common>/sykli/runs/<run>/` — one run segment, one file segment.
    let runs = common.join("sykli").join("runs");
    if !real(&runs) {
        return false;
    }
    let Some(run_dir) = resolved.parent() else {
        return false;
    };
    let Some(name) = resolved.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    run_dir.parent() == Some(runs.as_path())
        && run_dir
            .file_name()
            .is_some_and(|run| run != "." && run != "..")
        && name.starts_with("rcpt_")
        && name.ends_with(".json")
        && name.len() > "rcpt_".len() + ".json".len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T-6/§6.7: the register allows the direct receipt read only at paths
    /// the commit-status document names; anything else is denied, said.
    #[test]
    fn a_receipt_read_is_allowed_only_at_document_named_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let receipts = root.join(".sykli/receipts");
        std::fs::create_dir_all(&receipts).unwrap();
        std::fs::write(receipts.join("abc.json"), "{}").unwrap();
        std::fs::write(root.join(".sykli/receipt.json"), "{}").unwrap();
        let named = |path: &str| {
            serde_json::json!({
                "schema": "sykli-commit-status.v1",
                "current": [{"receipt": path, "judgement": "verified"}]
            })
        };
        let abc = receipts.join("abc.json");
        let abc = abc.to_str().unwrap();
        let single = root.join(".sykli/receipt.json");
        let single = single.to_str().unwrap();
        assert_eq!(named_receipt_path(&named(abc), abc, &root).unwrap(), abc);
        assert_eq!(
            named_receipt_path(&named(single), single, &root).unwrap(),
            single
        );
        // A path the document does not name — another `.sykli/` internal,
        // say — is denied with a said gap, never read.
        let status = named(abc);
        let denied = named_receipt_path(&status, single, &root).unwrap_err();
        assert_eq!(denied.kind, GapKind::Unavailable);
        assert!(!denied.message.contains("/repo"), "{denied:?}");
        // A document with no `current` names nothing.
        let empty = serde_json::json!({"schema": "sykli-commit-status.v1"});
        assert!(named_receipt_path(&empty, abc, &root).is_err());
        // X-6: the gap carries safe identifiers only.
        assert_eq!(denied.scope, "read-scope-register");
    }

    /// Review finding (look): the guard must not accept any path a foreign
    /// status document supplies in `current[].receipt` — the document does
    /// not control the locations, so a path outside the registered receipt
    /// locations is denied even when the document names it.
    #[test]
    fn a_foreign_document_cannot_widen_the_read_beyond_the_registered_locations() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let receipts = root.join(".sykli/receipts");
        std::fs::create_dir_all(&receipts).unwrap();
        std::fs::write(receipts.join("abc.json"), "{}").unwrap();
        // A foreign document naming paths it should never be able to read
        // through this guard: another tool's home, a system file, another
        // `.sykli/` internal, a non-receipt file in a run directory, a
        // nested path, a missing file.
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.json"), "{}").unwrap();
        let runs = root.join(".git/sykli/runs");
        std::fs::create_dir_all(runs.join("run1")).unwrap();
        std::fs::write(runs.join("run1/status.json"), "{}").unwrap();
        std::fs::write(runs.join("run1/rcpt_abc.json"), "{}").unwrap();
        std::fs::create_dir_all(receipts.join("nested")).unwrap();
        std::fs::write(receipts.join("nested/deep.json"), "{}").unwrap();
        let cases = [
            outside.join("secret.json"),
            root.join(".sykli/runs/secret.json"),
            runs.join("run1/status.json"),
            receipts.join("nested/deep.json"),
            receipts.join("missing.json"),
        ];
        for path in cases {
            let path = path.to_str().unwrap().to_string();
            let status = serde_json::json!({
                "schema": "sykli-commit-status.v1",
                "current": [{"receipt": path, "judgement": "verified"}]
            });
            let denied = named_receipt_path(&status, &path, &root).unwrap_err();
            assert_eq!(denied.kind, GapKind::Unavailable, "{path}");
            assert!(!denied.message.contains(&path), "{denied:?}");
            assert_eq!(denied.scope, "read-scope-register");
        }
        // The registered shapes stay readable: the worktree receipts dir,
        // the common-dir receipts dir, and a run's own kept copy.
        let common_receipts = root.join(".git/sykli/receipts");
        std::fs::create_dir_all(&common_receipts).unwrap();
        std::fs::write(common_receipts.join("abc.json"), "{}").unwrap();
        for path in [
            receipts.join("abc.json"),
            common_receipts.join("abc.json"),
            runs.join("run1/rcpt_abc.json"),
        ] {
            let path = path.to_str().unwrap().to_string();
            let status = serde_json::json!({
                "schema": "sykli-commit-status.v1",
                "current": [{"receipt": path, "judgement": "verified"}]
            });
            assert_eq!(
                named_receipt_path(&status, &path, &root).unwrap(),
                path,
                "{path}"
            );
        }
    }

    /// Review findings (look): a symlink from a registered directory to any
    /// other directory — outside the clone or inside the working copy —
    /// must not authorize reads there: the registered locations are real
    /// directories only, so the receipt-only boundary holds.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_registered_directory_does_not_widen_the_read() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join(".sykli")).unwrap();
        // Two link targets: an unrelated directory outside the clone, and
        // an arbitrary directory inside the working copy.
        let outside = temp.path().join("outside");
        let inside = root.join("src");
        for target in [&outside, &inside] {
            std::fs::create_dir_all(target).unwrap();
            std::fs::write(target.join("secret.json"), "{}").unwrap();
        }
        for target in [&outside, &inside] {
            let link = root.join(".sykli/receipts");
            std::fs::remove_file(&link).ok();
            std::os::unix::fs::symlink(target, &link).unwrap();
            let path = link.join("secret.json");
            let path = path.to_str().unwrap().to_string();
            let status = serde_json::json!({
                "schema": "sykli-commit-status.v1",
                "current": [{"receipt": path, "judgement": "verified"}]
            });
            let denied = named_receipt_path(&status, &path, &root).unwrap_err();
            assert_eq!(denied.kind, GapKind::Unavailable, "{target:?}");
            assert!(!denied.message.contains(&path), "{denied:?}");
            assert_eq!(denied.scope, "read-scope-register");
        }
    }

    /// Review finding (blocking): the three `toimija side` fingerprint stats
    /// are registered explicitly — the set is defined here, next to the
    /// register, and pinned here so a read outside it is a register change.
    #[test]
    fn the_side_fingerprint_set_is_exactly_the_three_registered_directories() {
        let git_dir = Path::new("/clone/.git/worktrees/wt");
        let worktree = Path::new("/clone/wt");
        let common = Path::new("/clone/.git");
        let paths = side_fingerprint_paths(git_dir, worktree, common);
        assert_eq!(
            paths,
            [
                git_dir.join("sykli/receipts"),
                worktree.join(".sykli/receipts"),
                common.join("sykli/runs"),
            ]
        );
        // No content path is in the set: every entry is a directory the
        // fingerprint stats, never a file inside a store.
        for path in &paths {
            assert!(path.extension().is_none(), "{path:?}");
        }
    }
}
