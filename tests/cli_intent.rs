use assert_cmd::Command;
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
