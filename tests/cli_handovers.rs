use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use std::path::Path;

mod common;
use common::{git_available, run_git};

// `handovers` lists the clone's handovers. WP-08B TOI-002 (toimija#322)
// locks in that a handover that could not be read is partial status —
// exit 4, not 0 — while the readable ones are printed all the same, and
// that a handover whose content names another work is a said mismatch gap.

fn init_git_repo(path: &Path) {
    run_git(path, &["init", "-b", "main"]);
    run_git(path, &["config", "user.email", "toimija@example.invalid"]);
    run_git(path, &["config", "user.name", "Toimija Test"]);
    fs::write(path.join("README.md"), "# Demo\n").unwrap();
    run_git(path, &["add", "README.md"]);
    run_git(path, &["commit", "-m", "initial"]);
}

fn handovers_dir(repo: &Path) -> std::path::PathBuf {
    repo.join(".git").join(".toimija").join("handovers")
}

fn write_handover(repo: &Path, file: &str, body: &str) {
    let dir = handovers_dir(repo);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(file), body).unwrap();
}

/// A minimal well-formed handover naming `branch`.
fn handover_json(branch: &str) -> String {
    serde_json::json!({
        "written_at": 100,
        "branch": branch,
        "unfinished": "something left",
    })
    .to_string()
}

/// WP-08B TOI-002: an unreadable handover makes `handovers` exit 4; the
/// readable ones are still printed. The exit wiring removed, this goes red.
#[test]
fn handovers_exits_4_when_a_handover_is_unreadable() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_handover(temp.path(), "main.json", &handover_json("main"));
    write_handover(temp.path(), "broken.json", "{not json");

    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .arg("handovers")
        .assert()
        .code(4)
        .stdout(predicate::str::contains("main"))
        .stderr(predicate::str::contains("handover unreadable"));

    // All readable: a clean report exits 0.
    fs::remove_file(handovers_dir(temp.path()).join("broken.json")).unwrap();
    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .arg("handovers")
        .assert()
        .code(0)
        .stdout(predicate::str::contains("main"));
}

/// WP-08B TOI-002: a handover whose content names another work than its
/// file is a said mismatch gap — listed in the unreadable reasons, not
/// under the wrong branch — and exits 4.
#[test]
fn handovers_says_a_mismatched_handover_and_exits_4() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_handover(temp.path(), "fix.json", &handover_json("elsewhere"));

    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .arg("handovers")
        .assert()
        .code(4)
        .stdout(predicate::str::contains("elsewhere").not())
        .stderr(predicate::str::contains("handover unreadable"))
        .stderr(predicate::str::contains("elsewhere"));
}

/// WP-08B TOI-002: `enter` prints the packet all the same but exits 4 when
/// a handover could not be read. The exit wiring removed, this goes red.
#[test]
fn enter_exits_4_when_a_handover_is_unreadable() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_handover(temp.path(), "main.json", &handover_json("main"));
    write_handover(temp.path(), "broken.json", "{not json");

    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .arg("enter")
        .assert()
        .code(4)
        .stdout(predicate::str::starts_with("# Toimija Context"))
        .stdout(predicate::str::contains("handover unreadable"));

    // All readable: the packet exits 0.
    fs::remove_file(handovers_dir(temp.path()).join("broken.json")).unwrap();
    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .arg("enter")
        .assert()
        .code(0)
        .stdout(predicate::str::starts_with("# Toimija Context"));
}
