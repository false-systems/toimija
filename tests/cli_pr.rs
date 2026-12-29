//! CLI tests for the WP-13 PR-context consumer slice (toimija#333): the open
//! PR of the branch checked out here, detected with ONE bounded `gh pr list`
//! read and composed with ONE bounded `sykli status --pr N --json --remote NAME`
//! read, both pinned to the clone's own GitHub remote, rendered in `enter`
//! fail-closed (absent ≠ empty ≠ unreadable ≠ unknown).
//!
//! Hermetic: a fake `gh` and a fake `sykli` sit first on PATH, log the argv
//! they were given, and emit canned answers from files beside them. No test
//! touches the real GitHub or the real sykli, and a clone with no GitHub
//! remote never starts `gh` at all (pinned below).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

mod common;
use common::{git_available, run_git};

/// A repo on branch `feat/pr-context` with one commit, and — where asked —
/// a GitHub remote named in its config. `git remote add` writes config
/// only; no network happens here.
fn repo(root: &Path, github_remote: bool) -> PathBuf {
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "toimija@example.invalid"]);
    run_git(&repo, &["config", "user.name", "Toimija Test"]);
    fs::write(repo.join("README.md"), "# Demo\n").unwrap();
    run_git(&repo, &["add", "README.md"]);
    run_git(&repo, &["commit", "-m", "initial"]);
    run_git(&repo, &["checkout", "-b", "feat/pr-context"]);
    if github_remote {
        run_git(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "git@github.com:false-systems/toimija.git",
            ],
        );
    }
    repo
}

/// A fake tool first on PATH: it APPENDS each invocation's argv to
/// `<bin>/<name>-args` — one argument per line, then a line holding only the
/// record-separator byte \x1e — so a test asserting exactly one read also
/// fails on a duplicate call (review round 8, look: the log used to be
/// overwritten per call). It writes `<bin>/<name>-stderr` to stderr where
/// that file exists, exits with the contents of `<bin>/<name>-exit` where
/// that file exists, and otherwise prints `<bin>/<name>-answer`.
fn stub_tool(bin: &Path, name: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    let script = bin.join(name);
    fs::write(
        &script,
        format!(
            "#!/bin/sh\ndir=$(dirname \"$0\")\n{{ printf '%s\\n' \"$@\"; printf '\\036\\n'; }} >> \"$dir/{name}-args\"\n\
             [ -f \"$dir/{name}-stderr\" ] && cat \"$dir/{name}-stderr\" >&2\n\
             [ -f \"$dir/{name}-exit\" ] && exit \"$(cat \"$dir/{name}-exit\")\"\n\
             cat \"$dir/{name}-answer\"\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A stub bin dir with a fake `gh` answering `gh_answer` and, where given,
/// a fake `sykli` answering `sykli_answer`. Returns the bin dir; the answer
/// files can be rewritten between runs.
fn stub_bin(root: &Path, gh_answer: &str, sykli_answer: Option<&str>) -> PathBuf {
    let bin = root.join("stub-bin");
    fs::create_dir_all(&bin).unwrap();
    stub_tool(&bin, "gh");
    fs::write(bin.join("gh-answer"), gh_answer).unwrap();
    if let Some(answer) = sykli_answer {
        stub_tool(&bin, "sykli");
        fs::write(bin.join("sykli-answer"), answer).unwrap();
    }
    bin
}

/// `toimija <args>` in `repo` with the stub bin first on PATH and an
/// isolated HOME and state dir, so no real user state is read.
fn toimija(root: &Path, repo: &Path, bin: &Path, args: &[&str]) -> std::process::Output {
    let old = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&old)))
            .unwrap();
    for dir in ["home", "state"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    Command::new(env!("CARGO_BIN_EXE_toimija"))
        .arg("-q")
        .args(args)
        .current_dir(repo)
        .env("PATH", path)
        .env("HOME", root.join("home"))
        .env("TOIMIJA_STATE_DIR", root.join("state"))
        .env_remove("TOIMIJA_SESSION")
        .env_remove("TOIMIJA_RUN")
        .env_remove("TOIMIJA_WORK_ID")
        .output()
        .unwrap()
}

/// Every invocation a stub logged, in order: one inner vec of arguments per
/// call, split on the record-separator line the stub appends after each
/// call. `None` where the tool was never started.
fn logged_args(bin: &Path, name: &str) -> Option<Vec<Vec<String>>> {
    let text = fs::read_to_string(bin.join(format!("{name}-args"))).ok()?;
    let mut calls: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    for line in text.lines() {
        if line == "\u{1e}" {
            calls.push(std::mem::take(&mut current));
        } else {
            current.push(line.to_string());
        }
    }
    if !current.is_empty() {
        calls.push(current);
    }
    Some(calls)
}

/// The open-PR answer of the fake `gh`, for PR 332 on `feat/pr-context`,
/// head repository this clone's own (gh answers the repository fields as
/// objects, as the real wire format does).
const GH_ONE_PR: &str = r#"[{"number":332,"title":"PR context for agents","state":"open","url":"https://example.invalid/pr/332","headRefName":"feat/pr-context","headRepositoryOwner":{"login":"false-systems"},"headRepository":{"name":"toimija"}}]"#;

/// The contract fixture: the producer's own capture of
/// `sykli status --pr 332 --json`, copied from the sykli child's branch (see
/// `fixtures/sykli-status-pr.v1.fixture.PROVENANCE.md`).
fn fixture() -> String {
    fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/sykli-status-pr.v1.fixture.json"),
    )
    .unwrap()
}

/// WP-13: an open PR renders the compact block in `enter`, in text and in
/// the JSON packet, from exactly one bounded `gh` read and one bounded
/// `sykli status --pr` read — and this test is the contract test against
/// the `sykli-status-pr.v1` fixture.
#[cfg(unix)]
#[test]
fn the_open_pr_block_renders_from_one_bounded_gh_and_one_bounded_sykli_read() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = repo(temp.path(), true);
    let bin = stub_bin(temp.path(), GH_ONE_PR, Some(&fixture()));

    let output = toimija(temp.path(), &repo, &bin, &["enter"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("## PR"), "{text}");
    assert!(text.contains("PR #332 feat/pr-context — open"), "{text}");
    // The producer fixture's head, shortened beside the verdict it applies
    // to; its findings, gate, CI and missing list as captured.
    assert!(
        text.contains("review: fine @ e54aa2c (fresh) · 0 blocking · 0 look"),
        "{text}"
    );
    assert!(text.contains("gate: proven · CI: pending"), "{text}");
    assert!(text.contains("missing: ci"), "{text}");

    // Exactly one gh read, with the pinned argv; exactly one sykli read,
    // for the PR that was found.
    assert_eq!(
        logged_args(&bin, "gh"),
        Some(vec![vec![
            "pr".to_string(),
            "list".to_string(),
            "--head".to_string(),
            "feat/pr-context".to_string(),
            "--state".to_string(),
            "open".to_string(),
            "--limit".to_string(),
            "100".to_string(),
            "--repo".to_string(),
            "github.com/false-systems/toimija".to_string(),
            "--json".to_string(),
            "number,title,state,url,headRefName,headRepositoryOwner,headRepository".to_string(),
        ]])
    );
    assert_eq!(
        logged_args(&bin, "sykli"),
        Some(vec![vec![
            "status".to_string(),
            "--pr".to_string(),
            "332".to_string(),
            "--json".to_string(),
            "--remote".to_string(),
            "origin".to_string()
        ]])
    );

    // The JSON packet carries the same block, in the contract's shape.
    let output = toimija(temp.path(), &repo, &bin, &["enter", "--json"]);
    assert_eq!(output.status.code(), Some(0));
    let packet: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let pr = &packet["pr"];
    assert_eq!(pr["state"], "open", "{pr}");
    let detail = &pr["detail"];
    assert_eq!(detail["number"], 332, "{detail}");
    assert_eq!(detail["branch"], "feat/pr-context", "{detail}");
    assert_eq!(detail["status"]["state"], "read", "{detail}");
    let record = &detail["status"]["detail"];
    assert_eq!(record["review"]["state"], "fresh", "{record}");
    assert_eq!(record["review"]["level"], "fine", "{record}");
    assert_eq!(record["gate"], "proven", "{record}");
    assert_eq!(record["ci"], "pending", "{record}");
    assert_eq!(record["missing"], serde_json::json!(["ci"]), "{record}");
}

/// WP-13 (review round 5, look): both pins travel with the scope remote's
/// NAME — a branch tracking a remote named other than "origin" reads and
/// asks against THAT remote, so a composition path that hardcoded "origin"
/// cannot pass here: it would pin sykli to the wrong remote, and scoping gh
/// to origin's repository would let the head-repository filter hide the PR.
#[cfg(unix)]
#[test]
fn the_reads_are_pinned_to_the_branchs_remote_name_not_origin() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = repo(temp.path(), true);
    // origin names a different repository; the branch tracks "upstream",
    // which names this clone's own repository.
    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github.com:someone-else/other.git",
        ],
    );
    run_git(
        &repo,
        &[
            "remote",
            "add",
            "upstream",
            "git@github.com:false-systems/toimija.git",
        ],
    );
    run_git(
        &repo,
        &["config", "branch.feat/pr-context.remote", "upstream"],
    );
    let bin = stub_bin(temp.path(), GH_ONE_PR, Some(&fixture()));

    let output = toimija(temp.path(), &repo, &bin, &["enter"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("PR #332 feat/pr-context — open"), "{text}");

    assert_eq!(
        logged_args(&bin, "gh"),
        Some(vec![vec![
            "pr".to_string(),
            "list".to_string(),
            "--head".to_string(),
            "feat/pr-context".to_string(),
            "--state".to_string(),
            "open".to_string(),
            "--limit".to_string(),
            "100".to_string(),
            "--repo".to_string(),
            "github.com/false-systems/toimija".to_string(),
            "--json".to_string(),
            "number,title,state,url,headRefName,headRepositoryOwner,headRepository".to_string(),
        ]])
    );
    assert_eq!(
        logged_args(&bin, "sykli"),
        Some(vec![vec![
            "status".to_string(),
            "--pr".to_string(),
            "332".to_string(),
            "--json".to_string(),
            "--remote".to_string(),
            "upstream".to_string()
        ]])
    );
}

/// Review round 8, look: the stub log records EVERY invocation, so a
/// duplicate read cannot hide behind the last one — two `enter` runs
/// against the same stub bin log two gh calls and two sykli calls, and the
/// exactly-one-read assertions above fail the moment a second call appears.
#[cfg(unix)]
#[test]
fn the_stub_log_records_every_invocation_not_just_the_last() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = repo(temp.path(), true);
    let bin = stub_bin(temp.path(), GH_ONE_PR, Some(&fixture()));
    for _ in 0..2 {
        let output = toimija(temp.path(), &repo, &bin, &["enter"]);
        assert_eq!(output.status.code(), Some(0));
    }
    let gh_calls = logged_args(&bin, "gh").expect("gh was asked");
    assert_eq!(gh_calls.len(), 2, "two enters, two gh reads: {gh_calls:?}");
    assert_eq!(
        logged_args(&bin, "sykli").map(|calls| calls.len()),
        Some(2),
        "two enters, two sykli reads"
    );
}

/// The fixture is the producer's own capture (copied from the sykli child's
/// branch, see its provenance note), so the consumer's contract test runs
/// against the real wire shape, not an authored guess.
#[test]
fn the_fixture_pins_the_producers_sykli_status_pr_shape() {
    let value: serde_json::Value = serde_json::from_str(&fixture()).unwrap();
    assert_eq!(value["schema"], "sykli-status-pr.v1");
    for key in [
        "pr",
        "head",
        "base",
        "head_tree",
        "review",
        "gate",
        "ci",
        "missing",
        "warnings",
    ] {
        assert!(value.get(key).is_some(), "the fixture lacks {key}: {value}");
    }
    for key in ["state", "level", "findings", "note_tree", "at", "overruled"] {
        assert!(
            value["review"].get(key).is_some(),
            "the fixture's review lacks {key}"
        );
    }
    for key in ["blocking", "look"] {
        assert!(
            value["review"]["findings"].get(key).is_some(),
            "the fixture's findings lack {key}"
        );
    }
    assert!(value["gate"].get("state").is_some());
    assert!(value["gate"].get("receipt").is_some());
    assert!(value["ci"].get("state").is_some());
    assert!(value["missing"].is_array());
}

/// No open PR for the branch: silent absence — no block, no `pr` key, and
/// sykli is never asked.
#[cfg(unix)]
#[test]
fn no_open_pr_is_silent_absence() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = repo(temp.path(), true);
    let bin = stub_bin(temp.path(), "[]", Some(&fixture()));

    let output = toimija(temp.path(), &repo, &bin, &["enter"]);
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(!text.contains("## PR"), "{text}");
    assert!(!text.contains("PR state"), "{text}");
    assert!(
        logged_args(&bin, "sykli").is_none(),
        "sykli must not be asked"
    );

    let output = toimija(temp.path(), &repo, &bin, &["enter", "--json"]);
    let packet: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(packet.get("pr").is_none(), "{packet}");
}

/// A clone with no GitHub remote cannot have a PR: `gh` is never started —
/// the read that could hit the network never happens where no GitHub
/// exists. This is what keeps every other test in this suite hermetic.
#[cfg(unix)]
#[test]
fn no_github_remote_means_gh_is_never_asked() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = repo(temp.path(), false);
    // A stub that WOULD answer an open PR, if it were ever asked.
    let bin = stub_bin(temp.path(), GH_ONE_PR, Some(&fixture()));

    let output = toimija(temp.path(), &repo, &bin, &["enter"]);
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(!text.contains("## PR"), "{text}");
    assert!(
        logged_args(&bin, "gh").is_none(),
        "gh must never be started in a clone with no GitHub remote"
    );
}

/// A fork's PR with the same branch name is not this branch's PR: silent
/// absence for this clone, and sykli is never asked for it (review round 1,
/// blocking).
#[cfg(unix)]
#[test]
fn a_fork_pr_with_the_same_branch_name_is_not_displayed() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = repo(temp.path(), true);
    let fork = r#"[{"number":999,"title":"fork work","state":"open","url":"https://example.invalid/pr/999","headRefName":"feat/pr-context","headRepositoryOwner":{"login":"someone-else"},"headRepository":{"name":"toimija"}}]"#;
    let bin = stub_bin(temp.path(), fork, Some(&fixture()));

    let output = toimija(temp.path(), &repo, &bin, &["enter"]);
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(!text.contains("## PR"), "{text}");
    assert!(!text.contains("PR #999"), "{text}");
    assert!(
        logged_args(&bin, "sykli").is_none(),
        "sykli must not be asked for a fork's PR"
    );
}

/// A listed PR whose head repository gh did not name cannot be verified as
/// this clone's: unknown, never displayed, and sykli is never asked.
#[cfg(unix)]
#[test]
fn an_unverifiable_pr_is_unknown_not_displayed() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = repo(temp.path(), true);
    let unnamed = r#"[{"number":7,"title":"mystery","state":"open","url":"https://example.invalid/pr/7","headRefName":"feat/pr-context"}]"#;
    let bin = stub_bin(temp.path(), unnamed, Some(&fixture()));
    let output = toimija(temp.path(), &repo, &bin, &["enter"]);
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("PR state: unknown"), "{text}");
    assert!(!text.contains("PR #7 "), "{text}");
    assert!(
        logged_args(&bin, "sykli").is_none(),
        "sykli must not be asked"
    );
}

/// A detached HEAD is no branch: nothing to ask about, no `gh` read.
#[cfg(unix)]
#[test]
fn a_detached_head_asks_nothing() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = repo(temp.path(), true);
    run_git(&repo, &["checkout", "--detach", "HEAD"]);
    let bin = stub_bin(temp.path(), GH_ONE_PR, Some(&fixture()));

    let output = toimija(temp.path(), &repo, &bin, &["enter"]);
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(!text.contains("## PR"), "{text}");
    assert!(logged_args(&bin, "gh").is_none(), "gh must not be asked");
}

/// `gh` failing: one line `PR state: unknown`, never a fabricated status,
/// never a crash — `enter` still exits 0 and sykli is never asked.
#[cfg(unix)]
#[test]
fn gh_failing_says_unknown_on_one_line() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = repo(temp.path(), true);
    let bin = stub_bin(temp.path(), "", Some(&fixture()));
    fs::write(bin.join("gh-exit"), "1").unwrap();
    fs::write(bin.join("gh-stderr"), "auth required\n").unwrap();

    let output = toimija(temp.path(), &repo, &bin, &["enter"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "a failed gh read must not fail enter: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("PR state"))
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "exactly one unknown line, never a fabricated status: {text}"
    );
    assert!(
        lines[0].contains("PR state: unknown (gh pr list failed (exit 1): auth required)"),
        "{text}"
    );
    assert!(!text.contains("review: fine"), "{text}");
    assert!(
        logged_args(&bin, "sykli").is_none(),
        "sykli must not be asked"
    );

    let output = toimija(temp.path(), &repo, &bin, &["enter", "--json"]);
    let packet: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(packet["pr"]["state"], "unknown", "{packet}");
}

/// WP-13 bounded-runner behavior at the CLI layer: a `gh` call that hangs
/// is killed at the ratified deadline and the block degrades to unknown —
/// `enter` never waits on it unboundedly. Takes about the 10s deadline by
/// design.
#[cfg(unix)]
#[test]
fn a_hanging_gh_is_killed_and_the_block_says_unknown() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = repo(temp.path(), true);
    let bin = stub_bin(temp.path(), "", Some(&fixture()));
    // The fake gh hangs instead of answering.
    fs::write(bin.join("gh-answer"), "").unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        let script = bin.join("gh");
        fs::write(&script, "#!/bin/sh\nsleep 30\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let started = std::time::Instant::now();
    let output = toimija(temp.path(), &repo, &bin, &["enter"]);
    let elapsed = started.elapsed();
    assert_eq!(
        output.status.code(),
        Some(0),
        "a hung gh must not fail enter: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        elapsed < std::time::Duration::from_secs(20),
        "enter waited {elapsed:?} on a hung gh: the bound did not kill it"
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("PR state: unknown"), "{text}");
    assert!(!text.contains("review: fine"), "{text}");
}

/// sykli failing or answering unreadably: the PR is still named, but every
/// state is unknown — a parse failure is unreadable, never fine.
#[cfg(unix)]
#[test]
fn sykli_unreadable_leaves_every_state_unknown_never_fine() {
    if !git_available() {
        return;
    }
    for (what, answer, exit) in [
        ("a failed sykli", "", Some("1")),
        ("an unparseable answer", "not json", None),
        (
            "a wrong schema",
            r#"{"schema":"sykli-status-pr.v99","pr":332}"#,
            None,
        ),
        (
            "a record for another PR",
            r#"{"schema":"sykli-status-pr.v1","pr":999}"#,
            None,
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let repo = repo(temp.path(), true);
        let bin = stub_bin(temp.path(), GH_ONE_PR, Some(answer));
        if let Some(code) = exit {
            fs::write(bin.join("sykli-exit"), code).unwrap();
            fs::write(bin.join("sykli-stderr"), "boom\n").unwrap();
        }

        let output = toimija(temp.path(), &repo, &bin, &["enter"]);
        assert_eq!(output.status.code(), Some(0), "{what}");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            text.contains("PR #332 feat/pr-context — open"),
            "{what}: the PR is still named: {text}"
        );
        assert!(
            text.contains("review: unknown · gate: unknown · CI: unknown"),
            "{what}: every state is unknown: {text}"
        );
        assert!(
            !text.contains("review: fine"),
            "{what}: a parse failure is never fine: {text}"
        );

        let output = toimija(temp.path(), &repo, &bin, &["enter", "--json"]);
        let packet: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            packet["pr"]["detail"]["status"]["state"], "unknown",
            "{what}: {packet}"
        );
    }
}

/// The state crossing at the CLI layer: a stale review shows no verdict, a
/// blocking one is said loudly, and a failing CI is said loudly.
#[cfg(unix)]
#[test]
fn review_and_ci_states_render_fail_closed() {
    if !git_available() {
        return;
    }
    let record = |review_state: &str, level: &str, ci: &str| {
        format!(
            r#"{{"schema":"sykli-status-pr.v1","pr":332,"head":"2b21aad4601c3ab24ea0e43f346890f49455d315","review":{{"state":"{review_state}","level":{level},"findings":{{"blocking":1,"look":0}}}},"gate":{{"state":"unproven","receipt":null}},"ci":{{"state":"{ci}"}},"missing":["re-review"]}}"#
        )
    };
    for (what, answer, expected, absent) in [
        (
            "stale",
            record("stale", r#""fine""#, "green"),
            "review: stale",
            "review: fine",
        ),
        (
            "blocking",
            record("fresh", r#""blocking""#, "failing"),
            "review: BLOCKING @ 2b21aad (fresh) · 1 blocking · 0 look",
            "",
        ),
        (
            "unreviewed",
            record("unreviewed", "null", "pending"),
            "review: unreviewed",
            "review: fine",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let repo = repo(temp.path(), true);
        let bin = stub_bin(temp.path(), GH_ONE_PR, Some(&answer));
        let output = toimija(temp.path(), &repo, &bin, &["enter"]);
        assert_eq!(output.status.code(), Some(0), "{what}");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            text.contains(expected),
            "{what}: expected {expected:?}: {text}"
        );
        if !absent.is_empty() {
            assert!(
                !text.contains(absent),
                "{what}: must not say {absent:?}: {text}"
            );
        }
        if what == "blocking" {
            assert!(text.contains("gate: unproven · CI: FAILING"), "{text}");
            assert!(text.contains("missing: re-review"), "{text}");
        }
    }
}
