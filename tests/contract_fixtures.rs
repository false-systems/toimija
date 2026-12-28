//! Golden-fixture conformance for the versioned JSON contracts documented in
//! `docs/contracts/`. Each fixture in `fixtures/` is a real capture of its
//! producer (local path prefixes removed), and these tests pin that fixture
//! and live producer agree on shape: a field added to a producer without
//! updating its spec, fixture and this test together fails here.
//! (`tests/contract.rs` pins the sykli contract's declared inputs; this file
//! pins the wire shapes.)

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
/// parse its JSON stdout.
fn toimija(dir: &Path, args: &[&str]) -> Value {
    let output = Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(dir)
        .env_remove("TOIMIJA_SESSION")
        .env_remove("TOIMIJA_WORK_ID")
        .env_remove("TOIMIJA_RUN")
        .env_remove("TOIMIJA_RUN_ID")
        .env_remove("VIBE_SESSION")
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

const GRAPH_KEYS: &[&str] = &["schema", "base", "lines", "warnings"];
const TIP_KEYS: &[&str] = &[
    "commit", "branches", "subject", "proof", "review", "sessions", "approval",
];
const TIP_REQUIRED: &[&str] = &[
    "commit", "branches", "subject", "proof", "review", "sessions",
];
const PROOF_KEYS: &[&str] = &["state", "detail"];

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
    assert_eq!(
        live, golden,
        "the identity fixture drifted from the producer (recapture it deliberately)"
    );
}

/// The packet fixture and a live packet share one shape: same schema, same
/// known keys, all required keys present — in the fixture and in the producer.
#[test]
fn context_fixture_and_live_packet_share_one_shape() {
    if !git_available() {
        return;
    }
    let golden = fixture("toimija-context.v4.fixture.json");
    assert_eq!(golden["schema"], "toimija-context.v4");
    assert_keys_known(&golden, CONTEXT_KEYS, "fixture packet");
    assert_keys_present(&golden, CONTEXT_REQUIRED, "fixture packet");
    assert_keys_known(&golden["repo"], REPO_KEYS, "fixture repo");
    assert_keys_known(&golden["git"], GIT_KEYS, "fixture git");
    assert_keys_known(
        &golden["validation_plan"],
        PLAN_KEYS,
        "fixture validation_plan",
    );

    let temp = tempfile::tempdir().unwrap();
    demo_repo(temp.path());
    let live = toimija(temp.path(), &["enter", "--json"]);
    assert_eq!(live["schema"], "toimija-context.v4");
    assert_keys_known(&live, CONTEXT_KEYS, "live packet");
    assert_keys_present(&live, CONTEXT_REQUIRED, "live packet");
    assert_keys_known(&live["repo"], REPO_KEYS, "live repo");
    assert_keys_known(&live["git"], GIT_KEYS, "live git");
    assert_keys_known(&live["validation_plan"], PLAN_KEYS, "live validation_plan");
}

/// One graph document's shape: known keys at every level, required keys
/// present, each line a tip or an edge.
fn check_graph(graph: &Value, what: &str) {
    assert_keys_known(graph, GRAPH_KEYS, what);
    assert_keys_present(graph, GRAPH_KEYS, what);
    for line in graph["lines"].as_array().unwrap() {
        assert_keys_known(line, &["graph", "tip"], &format!("{what} line"));
        if let Some(tip) = line.get("tip") {
            assert_keys_known(tip, TIP_KEYS, &format!("{what} tip"));
            assert_keys_present(tip, TIP_REQUIRED, &format!("{what} tip"));
            assert_keys_known(&tip["proof"], PROOF_KEYS, &format!("{what} proof"));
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
