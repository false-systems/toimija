use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt as _;
use std::fs;
use std::path::Path;

// `toimija intent` lets the wrapped agent update its own session marker — the
// session id comes from the TOIMIJA_SESSION env handshake, never from an
// argument. These tests drive the real binary against markers on disk.

mod common;
use common::{git_available, run_git};

fn init_git_repo(path: &Path) {
    run_git(path, &["init"]);
    run_git(path, &["config", "user.email", "toimija@example.invalid"]);
    run_git(path, &["config", "user.name", "Toimija Test"]);
}

fn write_marker(repo: &Path, id: &str) {
    let dir = repo.join(".toimija/sessions").join(id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("session.json"),
        format!(
            r#"{{
                "id": "{id}", "pid": 1, "agent": ["claude"],
                "worktree": "/repo", "branch": "main", "head": null,
                "intent": null, "scope": ["src/a.rs"],
                "started_at": 100
            }}"#
        ),
    )
    .unwrap();
}

fn marker_json(repo: &Path, id: &str) -> serde_json::Value {
    let raw =
        fs::read_to_string(repo.join(".toimija/sessions").join(id).join("session.json")).unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn intent_updates_own_marker_via_the_env_handshake() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_marker(temp.path(), "100-1");

    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("TOIMIJA_WORK_ID")
        .env("TOIMIJA_STATE_DIR", temp.path().join("test-state"))
        .env("TOIMIJA_SESSION", "100-1")
        .args(["intent", "closing tracker issues", "--scope", "src/b.rs"])
        .assert()
        .success()
        .stdout(predicates::str::contains("closing tracker issues"));

    let marker = marker_json(temp.path(), "100-1");
    assert_eq!(marker["intent"], "closing tracker issues");
    // Launch-time scope kept, new path appended.
    assert_eq!(marker["scope"], serde_json::json!(["src/a.rs", "src/b.rs"]));
}

#[test]
fn intent_outside_a_run_session_fails_with_guidance() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());

    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("TOIMIJA_WORK_ID")
        .env("TOIMIJA_STATE_DIR", temp.path().join("test-state"))
        .env_remove("TOIMIJA_SESSION")
        .args(["intent", "orphan declaration"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("TOIMIJA_SESSION is not set"));
}

/// A session that has ended left no marker: there is nothing to speak for.
#[test]
fn intent_refuses_an_ended_session() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let state = tempfile::tempdir().unwrap();

    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .env("TOIMIJA_SESSION", "100-1")
        .env("TOIMIJA_STATE_DIR", state.path())
        .args(["intent", "too late"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("is the session still open?"));
}

#[test]
fn intent_rejects_a_traversal_shaped_session_id() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());

    // A hostile environment must not steer the marker path out of
    // .toimija/sessions/.
    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .env_remove("TOIMIJA_WORK_ID")
        .env("TOIMIJA_STATE_DIR", temp.path().join("test-state"))
        .env("TOIMIJA_SESSION", "../../evil")
        .args(["intent", "hostile"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("invalid session id"));
}

/// `run` writes the marker in the worktree it starts in; its agent may say
/// why it is here from another worktree of the same clone, as `sessions`
/// lists it from any of them.
#[test]
fn intent_finds_its_session_in_another_worktree_of_the_clone() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    fs::create_dir_all(&main).unwrap();
    init_git_repo(&main);
    run_git(&main, &["commit", "--allow-empty", "-m", "first"]);
    let linked = temp.path().join("linked");
    run_git(
        &main,
        &["worktree", "add", "-b", "other", linked.to_str().unwrap()],
    );
    let state = tempfile::tempdir().unwrap();

    for (id, marker_in, asked_from) in [("100-1", &main, &linked), ("100-2", &linked, &main)] {
        write_marker(marker_in, id);
        Command::cargo_bin("toimija")
            .unwrap()
            .current_dir(asked_from)
            .env("TOIMIJA_SESSION", id)
            .env("TOIMIJA_STATE_DIR", state.path())
            .args(["intent", "from the other worktree"])
            .assert()
            .success()
            .stdout(predicates::str::contains("from the other worktree"));
        assert_eq!(
            marker_json(marker_in, id)["intent"],
            "from the other worktree"
        );
        // Nothing is written where the agent asked from.
        assert!(!asked_from.join(".toimija/sessions").join(id).exists());
    }
}

/// A clone whose git dir is kept apart under another name than `.git`
/// (`git clone --separate-git-dir`) does not say where its main working
/// copy is, to git or to toimija: from a linked worktree its session there
/// cannot be found, and `intent` says so and where to run it, never that
/// the session may be over.
#[test]
fn intent_says_why_it_cannot_reach_a_main_copy_its_git_dir_does_not_name() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let main = root.join("main");
    run_git(
        &root,
        &[
            "init",
            "-q",
            "--separate-git-dir",
            root.join("store.git").to_str().unwrap(),
            main.to_str().unwrap(),
        ],
    );
    run_git(&main, &["config", "user.email", "toimija@example.invalid"]);
    run_git(&main, &["config", "user.name", "Toimija Test"]);
    run_git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let linked = root.join("linked");
    run_git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "other",
            linked.to_str().unwrap(),
        ],
    );
    write_marker(&main, "100-1");
    let state = tempfile::tempdir().unwrap();

    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(&linked)
        .env("TOIMIJA_SESSION", "100-1")
        .env("TOIMIJA_STATE_DIR", state.path())
        .args(["intent", "from the linked worktree"])
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "a git dir not named .git does not say where its main working copy is",
        ))
        .stderr(predicates::str::contains("is the session still open?").not());
    // From the main working copy itself it is found.
    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(&main)
        .env("TOIMIJA_SESSION", "100-1")
        .env("TOIMIJA_STATE_DIR", state.path())
        .args(["intent", "from the main copy"])
        .assert()
        .success();
}

/// A session says who it is and what part it plays; saying why again later,
/// without the flags, keeps both.
#[test]
fn intent_sets_the_name_and_role_and_a_later_intent_keeps_them() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_marker(temp.path(), "100-1");
    let intent = |args: &[&str]| {
        Command::cargo_bin("toimija")
            .unwrap()
            .current_dir(temp.path())
            .env_remove("TOIMIJA_WORK_ID")
            .env("TOIMIJA_STATE_DIR", temp.path().join("test-state"))
            .env("TOIMIJA_SESSION", "100-1")
            .arg("intent")
            .args(args)
            .assert()
    };

    intent(&[
        "review open PRs",
        "--name",
        " salmon ",
        "--role",
        "reviewer",
    ])
    .success()
    .stdout(predicates::str::contains("  name: salmon\n"))
    .stdout(predicates::str::contains("  role: reviewer\n"));
    let marker = marker_json(temp.path(), "100-1");
    assert_eq!(marker["name"], "salmon");
    assert_eq!(marker["role"], "reviewer");

    intent(&["review sykli too"]).success();
    let marker = marker_json(temp.path(), "100-1");
    assert_eq!(marker["intent"], "review sykli too");
    assert_eq!(marker["name"], "salmon");
    assert_eq!(marker["role"], "reviewer");

    intent(&["still reviewing", "--role", "tester"]).success();
    let marker = marker_json(temp.path(), "100-1");
    assert_eq!(marker["name"], "salmon");
    assert_eq!(marker["role"], "tester");
}

/// A name or role is one short line: anything else is refused, and the
/// marker stays as it was.
#[test]
fn intent_refuses_a_name_or_role_that_is_not_one_short_line() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_marker(temp.path(), "100-1");
    let long = "r".repeat(41);
    for (flag, value) in [
        ("--role", "   "),
        ("--role", "reviewer\nintent: forged"),
        ("--name", "sal\u{1b}[31mmon"),
        ("--role", "reviewer\u{2028}intent: forged"),
        ("--name", "sal\u{2029}mon"),
        ("--role", long.as_str()),
    ] {
        Command::cargo_bin("toimija")
            .unwrap()
            .current_dir(temp.path())
            .env_remove("TOIMIJA_WORK_ID")
            .env("TOIMIJA_STATE_DIR", temp.path().join("test-state"))
            .env("TOIMIJA_SESSION", "100-1")
            .args(["intent", "why", flag, value])
            .assert()
            .failure()
            .stderr(predicates::str::contains(
                "one line of at most 40 characters",
            ));
    }
    let marker = marker_json(temp.path(), "100-1");
    assert!(marker["intent"].is_null(), "{marker}");
    assert!(marker.get("role").is_none(), "{marker}");
}

/// CL-02-T T-7 (proposed default ratified 2026-12-28; the owner pins the
/// exact limit before landing): the intent is bounded at 4096 bytes,
/// multiline allowed. Today it is unbounded free text.
#[test]
fn intent_is_bounded_at_4096_bytes_and_may_span_lines() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_marker(temp.path(), "100-1");
    let run = |text: &str| {
        Command::cargo_bin("toimija")
            .unwrap()
            .current_dir(temp.path())
            .env_remove("TOIMIJA_WORK_ID")
            .env("TOIMIJA_STATE_DIR", temp.path().join("test-state"))
            .env("TOIMIJA_SESSION", "100-1")
            .args(["intent", text])
            .assert()
    };

    // One byte over the limit: refused, said, and nothing is written.
    let over = "x".repeat(4097);
    run(&over)
        .failure()
        .stderr(predicates::str::contains("at most 4096 bytes"));
    assert!(marker_json(temp.path(), "100-1")["intent"].is_null());

    // Exactly the limit passes, and a multiline intent is kept whole.
    let at_limit = "x".repeat(4096);
    run(&at_limit).success();
    assert_eq!(marker_json(temp.path(), "100-1")["intent"], at_limit);
    let multiline = "first line\nsecond line";
    run(multiline).success();
    assert_eq!(marker_json(temp.path(), "100-1")["intent"], multiline);
}
