//! Golden-fixture conformance for the versioned JSON contracts documented in
//! `docs/contracts/`. Each fixture in `fixtures/` is a real capture of its
//! producer (local path prefixes removed), and these tests pin that fixture
//! and live producer agree on shape: a field added to, or removed from, a
//! producer without updating its spec, fixture and this test together fails
//! here — known keys at every level, required keys present, nested entry
//! shapes checked. (`tests/contract.rs` pins the sykli contract's declared
//! inputs; this file pins the wire shapes.)

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::Value;

mod common;
use common::{git_available, run_git};

/// Load a golden fixture from `fixtures/` as parsed JSON.
fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name);
    let text = fs::read_to_string(&path).unwrap();
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{name} is not valid JSON: {error}"))
}

/// The demo repository the fixtures capture, rebuilt hermetically: the same
/// `.toimija/repo.yaml`, one commit, and `origin/main` at it.
fn demo_repo(path: &Path) {
    run_git(path, &["init", "-q", "-b", "main"]);
    run_git(path, &["config", "user.email", "toimija@example.invalid"]);
    run_git(path, &["config", "user.name", "Toimija Test"]);
    fs::create_dir_all(path.join(".toimija")).unwrap();
    fs::write(
        path.join(".toimija/repo.yaml"),
        "repo:\n  name: demo\n  role: CLI that tells a coding agent where the work stands\n  not:\n    - platform\n    - web dashboard\ncontext:\n  important_docs:\n    - README.md\n    - docs/reference.md\nboundaries:\n  - Reports facts and refuses to decide.\n",
    )
    .unwrap();
    fs::write(path.join("README.md"), "# Demo\n").unwrap();
    run_git(path, &["add", "-A"]);
    run_git(path, &["commit", "-q", "-m", "initial"]);
    run_git(path, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
}

/// Run `toimija <args>` in `dir` with the ambient session environment
/// scrubbed, so a test running under `toimija run` sees no session, and
/// parse its JSON stdout. The default-off shadow gates
/// (common::DEFAULT_OFF_GATE_ENV) are scrubbed too: a caller shell must
/// never flip a test's default behavior.
fn toimija(dir: &Path, args: &[&str]) -> Value {
    let output = Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(dir)
        .env_remove("TOIMIJA_SESSION")
        .env_remove("TOIMIJA_WORK_ID")
        .env_remove("TOIMIJA_RUN")
        .env_remove("TOIMIJA_RUN_ID")
        .env_remove("VIBE_SESSION")
        .env_remove("TOIMIJA_ENVELOPES_V1")
        .env_remove("TOIMIJA_SESSIONS_V1")
        .env("TOIMIJA_STATE_DIR", dir.join("test-state"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "toimija {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The sorted keys of a JSON object.
fn keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    keys
}

/// Every key of `value` is one the contract names; anything else is drift.
fn assert_keys_known(value: &Value, known: &[&str], what: &str) {
    let unknown: Vec<String> = keys(value)
        .into_iter()
        .filter(|key| !known.contains(&key.as_str()))
        .collect();
    assert!(
        unknown.is_empty(),
        "{what} has keys outside the contract (update spec, fixture and test together): {unknown:?}"
    );
}

/// Every required key of the contract is present in `value`.
fn assert_keys_present(value: &Value, required: &[&str], what: &str) {
    let present = keys(value);
    let missing: Vec<&&str> = required
        .iter()
        .filter(|key| !present.iter().any(|found| found == *key))
        .collect();
    assert!(
        missing.is_empty(),
        "{what} lacks required keys: {missing:?}"
    );
}

/// Every entry of a JSON array carries the contract's entry shape.
fn check_entries(array: &Value, known: &[&str], required: &[&str], what: &str) {
    for (at, entry) in array.as_array().unwrap().iter().enumerate() {
        assert_keys_known(entry, known, &format!("{what}[{at}]"));
        assert_keys_present(entry, required, &format!("{what}[{at}]"));
    }
}

/// The `repo` object, shared by `toimija-identity.v1` and the packet.
const REPO_KEYS: &[&str] = &["name", "role", "not_roles", "important_docs", "boundaries"];

/// Every top-level key `toimija-context.v4` may emit: the always-present
/// fields and the optional ones (absent when they have nothing to say).
const CONTEXT_KEYS: &[&str] = &[
    "schema",
    "repo",
    "repo_kind",
    "secondary_languages",
    "git",
    "changed_surface",
    "changed_surface_source",
    "read_first",
    "safe_to_ignore",
    "validation_plan",
    "warnings",
    "git_operation",
    "for_diff",
    "default_budget",
    "session",
    "handover",
    "in_base",
    "works",
    "more_works",
    "more_in_base",
    "finished_worktrees",
    "workspace",
    // WP-13 (toimija#333): the branch's open PR and where it stands;
    // absent where there is nothing to ask about.
    "pr",
];

/// The packet fields emitted in every repository, optional ones excluded.
const CONTEXT_REQUIRED: &[&str] = &[
    "schema",
    "repo",
    "repo_kind",
    "secondary_languages",
    "git",
    "changed_surface",
    "changed_surface_source",
    "read_first",
    "safe_to_ignore",
    "validation_plan",
    "warnings",
    "git_operation",
    "for_diff",
    "default_budget",
];

/// Every `git` key; only `conflict_entries` and `identity_gaps` are absent
/// when empty, so the rest are required in every repository.
const GIT_KEYS: &[&str] = &[
    "repo_root",
    "git_dir",
    "branch",
    "head_oid",
    "upstream",
    "ahead",
    "behind",
    "ahead_behind_ref",
    "base",
    "merge_base",
    "detached",
    "dirty",
    "staged_files",
    "unstaged_files",
    "untracked_files",
    "conflicted_files",
    "conflict_entries",
    "branch_files",
    "branch_diff_coverage",
    "recent_commits",
    "identity_gaps",
];

const GIT_REQUIRED: &[&str] = &[
    "repo_root",
    "git_dir",
    "branch",
    "head_oid",
    "upstream",
    "ahead",
    "behind",
    "ahead_behind_ref",
    "base",
    "merge_base",
    "detached",
    "dirty",
    "staged_files",
    "unstaged_files",
    "untracked_files",
    "conflicted_files",
    "branch_files",
    "branch_diff_coverage",
    "recent_commits",
];

const PLAN_KEYS: &[&str] = &[
    "source",
    "gate",
    "focused",
    "fast",
    "strict",
    "full",
    "privileged",
    "notes",
];

const PLAN_REQUIRED: &[&str] = &[
    "source",
    "focused",
    "fast",
    "strict",
    "full",
    "privileged",
    "notes",
];

/// A named gate always carries all five keys — the producer constructs
/// `review` and `land` as `Some` on every path (validate.rs
/// `declared_gate`), so a gate without `land` is a producer regression,
/// not an optional shape.
const GATE_KEYS: &[&str] = &["contract", "command", "tasks", "review", "land"];
const GATE_REQUIRED: &[&str] = &["contract", "command", "tasks", "review", "land"];
const LAND_KEYS: &[&str] = &["declared", "review", "person", "touched", "unreadable"];
const LAND_REQUIRED: &[&str] = &["declared", "review", "person", "touched"];
const CHANGED_FILE_KEYS: &[&str] = &[
    "path",
    "original_path",
    "similarity",
    "status",
    "index_entry",
];
const CHANGED_FILE_REQUIRED: &[&str] = &["path", "status"];
const READ_FIRST_KEYS: &[&str] = &["path", "reason"];

const GRAPH_KEYS: &[&str] = &["schema", "base", "lines", "warnings"];
const TIP_KEYS: &[&str] = &[
    "commit", "branches", "subject", "proof", "review", "sessions", "approval",
];
const TIP_REQUIRED: &[&str] = &[
    "commit", "branches", "subject", "proof", "review", "sessions",
];
const PROOF_KEYS: &[&str] = &["state", "detail"];
const PRESENT_KEYS: &[&str] = &["agent", "name", "role", "liveness", "intent", "worktree"];
const PRESENT_REQUIRED: &[&str] = &["agent", "liveness", "intent", "worktree"];
const APPROVAL_KEYS: &[&str] = &["state", "waits"];
const APPROVAL_REQUIRED: &[&str] = &["state"];

/// The packet's `pr` object (WP-13, toimija#333): adjacently tagged —
/// `open` with the composed status, or `unknown` with the reason.
const PR_KEYS: &[&str] = &["state", "detail"];
const PR_REQUIRED: &[&str] = &["state"];
const PR_DETAIL_KEYS: &[&str] = &["number", "branch", "title", "state", "url", "status"];
const PR_DETAIL_REQUIRED: &[&str] = &["number", "branch", "title", "state", "url", "status"];
const PR_STATUS_KEYS: &[&str] = &["state", "detail"];

/// The identity document is deterministic given `.toimija/repo.yaml`: the
/// fixture and the live producer must agree exactly, not only in shape.
#[test]
fn identity_fixture_matches_the_live_producer() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    demo_repo(temp.path());
    let live = toimija(temp.path(), &["enter", "--identity", "--json"]);
    let golden = fixture("toimija-identity.v1.fixture.json");
    assert_eq!(live["schema"], "toimija-identity.v1");
    assert_keys_known(&live["repo"], REPO_KEYS, "live identity repo");
    assert_keys_present(&live["repo"], REPO_KEYS, "live identity repo");
    assert_eq!(
        live, golden,
        "the identity fixture drifted from the producer (recapture it deliberately)"
    );
}

/// One packet's shape, at every level: known keys, required keys present,
/// and the nested entry shapes (changed files, read-first entries, and the
/// declared gate with its land when the repository declares one).
fn check_packet(packet: &Value, what: &str) {
    assert_eq!(packet["schema"], "toimija-context.v4");
    assert_keys_known(packet, CONTEXT_KEYS, what);
    assert_keys_present(packet, CONTEXT_REQUIRED, what);
    assert_keys_known(&packet["repo"], REPO_KEYS, &format!("{what} repo"));
    assert_keys_present(&packet["repo"], REPO_KEYS, &format!("{what} repo"));
    let git = &packet["git"];
    assert_keys_known(git, GIT_KEYS, &format!("{what} git"));
    assert_keys_present(git, GIT_REQUIRED, &format!("{what} git"));
    for tier in ["staged_files", "unstaged_files", "branch_files"] {
        check_entries(
            &git[tier],
            CHANGED_FILE_KEYS,
            CHANGED_FILE_REQUIRED,
            &format!("{what} git.{tier}"),
        );
    }
    check_entries(
        &packet["read_first"],
        READ_FIRST_KEYS,
        READ_FIRST_KEYS,
        &format!("{what} read_first"),
    );
    let plan = &packet["validation_plan"];
    assert_keys_known(plan, PLAN_KEYS, &format!("{what} validation_plan"));
    assert_keys_present(plan, PLAN_REQUIRED, &format!("{what} validation_plan"));
    if let Some(gate) = plan.get("gate") {
        assert_keys_known(gate, GATE_KEYS, &format!("{what} gate"));
        assert_keys_present(gate, GATE_REQUIRED, &format!("{what} gate"));
        let land = &gate["land"];
        assert_keys_known(land, LAND_KEYS, &format!("{what} gate.land"));
        assert_keys_present(land, LAND_REQUIRED, &format!("{what} gate.land"));
    }
    // WP-13 (toimija#333): the PR block, where the branch has one.
    if let Some(pr) = packet.get("pr") {
        assert_keys_known(pr, PR_KEYS, &format!("{what} pr"));
        assert_keys_present(pr, PR_REQUIRED, &format!("{what} pr"));
        if pr["state"] == "open" {
            let detail = &pr["detail"];
            assert_keys_known(detail, PR_DETAIL_KEYS, &format!("{what} pr.detail"));
            assert_keys_present(detail, PR_DETAIL_REQUIRED, &format!("{what} pr.detail"));
            assert_keys_known(
                &detail["status"],
                PR_STATUS_KEYS,
                &format!("{what} pr.detail.status"),
            );
        }
    }
}

/// The packet fixture and a live packet share one shape. The live repository
/// declares a gate and carries a branch ahead of the base, so the gate,
/// land and changed-file shapes are exercised on both sides.
#[test]
fn context_fixture_and_live_packet_share_one_shape() {
    if !git_available() {
        return;
    }
    let golden = fixture("toimija-context.v4.fixture.json");
    check_packet(&golden, "fixture packet");

    let temp = tempfile::tempdir().unwrap();
    demo_repo(temp.path());
    run_git(temp.path(), &["checkout", "-q", "-b", "work"]);
    fs::write(
        temp.path().join("sykli.json"),
        "{\n  \"schema\": \"sykli-contract.v1\",\n  \"tasks\": [\n    {\n      \"name\": \"check\",\n      \"run\": \"true\",\n      \"inputs\": [\"README.md\"]\n    }\n  ]\n}\n",
    )
    .unwrap();
    fs::write(temp.path().join("a.txt"), "alpha\n").unwrap();
    run_git(temp.path(), &["add", "-A"]);
    run_git(temp.path(), &["commit", "-q", "-m", "add gate and a"]);
    let live = toimija(temp.path(), &["enter", "--json"]);
    check_packet(&live, "live packet");
    // The live repository declares its gate: the gate and land shapes are
    // exercised on the producer side too, not only in the fixture.
    assert!(
        live["validation_plan"].get("gate").is_some(),
        "the live packet should carry the declared gate"
    );
}

/// One graph document's shape: known keys at every level, required keys
/// present, each line a tip or an edge carrying its graph prefix, and a
/// graph that shows nothing says why (lines empty only with a warning).
fn check_graph(graph: &Value, what: &str) {
    assert_keys_known(graph, GRAPH_KEYS, what);
    assert_keys_present(graph, GRAPH_KEYS, what);
    let lines = graph["lines"].as_array().unwrap();
    assert!(
        !lines.is_empty() || !graph["warnings"].as_array().unwrap().is_empty(),
        "{what} shows no lines and no warning: a silent empty graph"
    );
    for (at, line) in lines.iter().enumerate() {
        let what_line = format!("{what} lines[{at}]");
        assert_keys_known(line, &["graph", "tip"], &what_line);
        assert_keys_present(line, &["graph"], &what_line);
        if let Some(tip) = line.get("tip") {
            assert_keys_known(tip, TIP_KEYS, &format!("{what_line} tip"));
            assert_keys_present(tip, TIP_REQUIRED, &format!("{what_line} tip"));
            assert_keys_known(&tip["proof"], PROOF_KEYS, &format!("{what_line} proof"));
            assert_keys_present(&tip["proof"], &["state"], &format!("{what_line} proof"));
            check_entries(
                &tip["sessions"],
                PRESENT_KEYS,
                PRESENT_REQUIRED,
                &format!("{what_line} sessions"),
            );
            if let Some(approval) = tip.get("approval") {
                assert_keys_known(approval, APPROVAL_KEYS, &format!("{what_line} approval"));
                assert_keys_present(
                    approval,
                    APPROVAL_REQUIRED,
                    &format!("{what_line} approval"),
                );
            }
        }
    }
}

/// The graph fixture and a live graph share one shape.
#[test]
fn graph_fixture_and_live_graph_share_one_shape() {
    if !git_available() {
        return;
    }
    let golden = fixture("toimija-graph.v1.fixture.json");
    assert_eq!(golden["schema"], "toimija-graph.v1");
    check_graph(&golden, "fixture graph");

    let temp = tempfile::tempdir().unwrap();
    demo_repo(temp.path());
    run_git(temp.path(), &["checkout", "-q", "-b", "work"]);
    fs::write(temp.path().join("a.txt"), "alpha\n").unwrap();
    run_git(temp.path(), &["add", "-A"]);
    run_git(temp.path(), &["commit", "-q", "-m", "add a"]);
    let live = toimija(temp.path(), &["graph", "--json"]);
    assert_eq!(live["schema"], "toimija-graph.v1");
    check_graph(&live, "live graph");
}
