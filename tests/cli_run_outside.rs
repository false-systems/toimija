use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use std::path::Path;

// `run` outside any Git repository: a visible session with no
// packet, recorded in the state directory, never in the folder itself.

mod common;
use common::git_available;

/// Everything that could make a folder look like it is inside a repo, or
/// point toimija at one: the hook-exported `GIT_*` redirects, handshake
/// values inherited from an outer session, and the default-off shadow gates
/// (common::DEFAULT_OFF_GATE_ENV) a caller shell must never leak into a
/// test — the gate is an explicit probe parameter, not the caller's env.
const SCRUBBED: &[&str] = &[
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "TOIMIJA_SESSION",
    "TOIMIJA_ENVELOPES_V1",
    "TOIMIJA_SESSIONS_V1",
    "XDG_STATE_HOME",
];

/// `toimija` run in `folder` (not a repo: git may not look above its parent)
/// with its sessions outside repositories kept in `state`.
fn toimija_outside(folder: &Path, state: &Path) -> Command {
    let mut command = Command::cargo_bin("toimija").unwrap();
    command.current_dir(folder);
    for var in SCRUBBED {
        command.env_remove(var);
    }
    command
        .env("GIT_CEILING_DIRECTORIES", folder.parent().unwrap())
        .env("TOIMIJA_STATE_DIR", state);
    command
}

#[cfg(unix)]
#[test]
fn workspace_work_survives_nested_and_resumed_sessions_without_saving_task_text() {
    let folder = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let run = || toimija_outside(folder.path(), state.path());
    fs::create_dir(state.path().join(".toimija")).unwrap();
    fs::write(state.path().join(".toimija/remember-intent"), "").unwrap();
    let inner = assert_cmd::cargo::cargo_bin("toimija");
    let work = "wid.0123456789abcdef0123456789abcdef";
    run()
        .env("INNER", inner)
        .args([
            "run",
            "--work-id",
            work,
            "--intent",
            "Repair login",
            "--task",
            "private",
            "--",
            "sh",
            "-c",
            r#""$INNER" run --intent 'nested' -- sh -c 'printf %s "$TOIMIJA_WORK_ID"'"#,
        ])
        .assert()
        .success()
        .stdout(work);
    let title = state.path().join(".toimija/work").join(work);
    assert_eq!(fs::read_to_string(&title).unwrap(), "Repair login");
    run()
        .args([
            "run",
            "--work-id",
            work,
            "--intent",
            "Another session",
            "--",
            "sh",
            "-c",
            r#"printf %s "$TOIMIJA_WORK_ID""#,
        ])
        .assert()
        .success()
        .stdout(work);
    assert_eq!(fs::read_to_string(title).unwrap(), "Repair login");
    run()
        .args(["run", "--work-id", "../escape", "--", "true"])
        .assert()
        .failure();
}

#[cfg(unix)]
#[test]
fn retaining_a_work_title_requires_a_deliberate_choice() {
    let folder = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let run = || toimija_outside(folder.path(), state.path());
    let work = "wid.0123456789abcdef0123456789abcdef";
    let path = state.path().join(".toimija/work").join(work);
    run()
        .args([
            "run",
            "--work-id",
            work,
            "--intent",
            "private",
            "--",
            "true",
        ])
        .assert()
        .success();
    assert!(!path.exists());
    run()
        .args([
            "run",
            "--work-id",
            work,
            "--intent",
            "first",
            "--remember-intent",
            "--",
            "true",
        ])
        .assert()
        .success();
    assert_eq!(fs::read_to_string(&path).unwrap(), "first");
    fs::remove_file(&path).unwrap();
    run()
        .args(["run", "--work-id", work, "--"])
        .arg(assert_cmd::cargo::cargo_bin("toimija"))
        .args(["intent", "second", "--remember-intent"])
        .assert()
        .success();
    assert_eq!(fs::read_to_string(path).unwrap(), "second");
}

fn outside_sessions(folder: &Path, state: &Path) -> serde_json::Value {
    let output = toimija_outside(folder, state)
        .args(["sessions", "--json", "--outside-repos"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn run_outside_a_repo_opens_a_visible_session_and_leaves_no_folder_behind() {
    if !git_available() {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let toimija = assert_cmd::cargo::cargo_bin("toimija");
    // The agent declares its intent and lists the sessions while it runs,
    // then reports what it inherited and exits non-zero.
    let script = format!(
        "'{t}' intent 'declared inside' --scope /y > /dev/null && \
         '{t}' sessions --json > during.json && \
         printf '%s' \"${{TOIMIJA_REPO_ROOT-unset}}\" > repo_root && exit 7",
        t = toimija.display()
    );

    toimija_outside(folder.path(), state.path())
        .env("TOIMIJA_REPO_ROOT", "/inherited/from/an/outer/session")
        .args(["run", "--intent", "outside", "--scope", "/x", "--"])
        .args(["sh", "-c", &script])
        .assert()
        .code(7)
        .stderr(predicate::str::contains("is not inside a Git repository"));

    assert!(
        !folder.path().join(".toimija").exists(),
        "a session outside a repo must not leave a .toimija folder where the agent works"
    );
    assert_eq!(
        fs::read_to_string(folder.path().join("repo_root")).unwrap(),
        "unset",
        "an outer session's repo handshake must not leak into this one"
    );
    let folder_path = fs::canonicalize(folder.path()).unwrap();
    let during: serde_json::Value =
        serde_json::from_slice(&fs::read(folder.path().join("during.json")).unwrap()).unwrap();
    let live = &during["sessions"][0];
    assert_eq!(live["liveness"], "active", "{during}");
    assert_eq!(live["worktree"], folder_path.display().to_string());
    assert_eq!(live["intent"], "declared inside");
    assert_eq!(live["scope"], serde_json::json!(["/x", "/y"]));
    // What ohjaa reads outside any repository is as it was: no work, and
    // nothing listed elsewhere.
    let mut keys: Vec<&str> = during
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["coverage", "sessions", "warnings"], "{during}");
    assert!(live.get("work").is_none(), "{live}");

    // The agent is gone, and so is its session: no marker is left behind.
    let after = outside_sessions(folder.path(), state.path());
    assert_eq!(after["coverage"]["status"], "available", "{after}");
    assert_eq!(after["sessions"], serde_json::json!([]), "{after}");
    let id = live["id"].as_str().unwrap();
    assert!(!state.path().join(".toimija/sessions").join(id).exists());
}

#[cfg(unix)]
#[test]
fn a_known_agent_gets_its_task_and_no_packet_outside_a_repo() {
    use std::os::unix::fs::PermissionsExt;
    if !git_available() {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let stub = folder.path().join("claude");
    fs::write(
        &stub,
        "#!/bin/sh\nfor last; do :; done\nprintf '%s' \"$last\" > launch-arg\n",
    )
    .unwrap();
    let mut permissions = fs::metadata(&stub).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&stub, permissions).unwrap();

    toimija_outside(folder.path(), state.path())
        .args(["run", "--intent", "t", "--task", "paint it beige", "--"])
        .arg(&stub)
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "delivery: launch prompt (no packet)",
        ));

    let arg = fs::read_to_string(folder.path().join("launch-arg")).unwrap();
    assert!(
        arg.starts_with("You are in a toimija session outside any Git repository"),
        "{arg}"
    );
    assert!(!arg.contains("session packet is below"), "{arg}");
    assert!(arg.trim_end().ends_with("Task: paint it beige"), "{arg}");
}

#[test]
fn run_outside_a_repo_refuses_what_needs_one_before_opening_a_session() {
    if !git_available() {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    toimija_outside(folder.path(), state.path())
        .args(["run", "--intent", "t", "--for-diff"])
        .args(["--", "sh", "-c", "touch CHILD_RAN"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--for-diff and --budget"));
    assert!(!folder.path().join("CHILD_RAN").exists());
    assert_eq!(
        outside_sessions(folder.path(), state.path())["sessions"],
        serde_json::json!([]),
        "a refused run opens no session"
    );
}

#[test]
fn sessions_outside_a_repo_lists_the_state_directory_and_says_so() {
    if !git_available() {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let missing = state.path().join("never-created");
    toimija_outside(folder.path(), &missing)
        .arg("sessions")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Sessions outside any Git repository",
        ));
    assert!(
        !missing.exists(),
        "listing sessions must not create the state directory"
    );
}

#[test]
fn an_unknown_agent_outside_a_repo_is_told_its_briefing_was_not_delivered() {
    if !git_available() {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let toimija = assert_cmd::cargo::cargo_bin("toimija");
    // The agent lists the sessions while it runs: the marker records the loss.
    let script = format!(
        "'{}' sessions --json --outside-repos > during.json",
        toimija.display()
    );

    toimija_outside(folder.path(), state.path())
        .args([
            "run",
            "--intent",
            "outside",
            "--briefing",
            "knowledge",
            "--",
            "sh",
            "-c",
            &script,
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "toimija run: warning: `sh` is not a known agent; not delivered: briefing",
        ));

    let listed: serde_json::Value =
        serde_json::from_slice(&fs::read(folder.path().join("during.json")).unwrap()).unwrap();
    let session = &listed["sessions"][0];
    assert_eq!(
        session["undelivered"],
        serde_json::json!(["briefing"]),
        "{listed}"
    );
}

/// A terminal can sit in a folder that was deleted after it moved in, such
/// as a removed worktree. Every command says so in one line, names the
/// folder, starts nothing and writes nothing.
#[test]
fn in_a_deleted_folder_every_command_says_so_once_and_starts_nothing() {
    let parent = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let gone = parent.path().join("removed-worktree");
    let started = parent.path().join("agent-started");
    let toimija = assert_cmd::cargo::cargo_bin("toimija");
    let commands: [Vec<&str>; 7] = [
        vec!["run", "--", "touch", started.to_str().unwrap()],
        vec!["enter"],
        vec!["sessions"],
        vec!["intent", "why"],
        vec!["handover", "--next", "note"],
        vec!["graph"],
        vec!["side", "--once"],
    ];
    for args in commands {
        fs::create_dir(&gone).unwrap();
        // The shell moves in, as an interactive one does (PWD exported),
        // then the folder is deleted under it.
        let mut shell = std::process::Command::new("sh");
        shell
            .arg("-c")
            .arg(r#"cd "$1" && export PWD && rmdir "$1" && shift && exec "$@""#)
            .arg("sh")
            .arg(&gone)
            .arg(&toimija)
            .args(&args)
            .env("TOIMIJA_STATE_DIR", state.path());
        for var in SCRUBBED {
            shell.env_remove(var);
        }
        let output = shell.output().unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();

        assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
        assert_eq!(
            stderr.lines().count(),
            1,
            "{args:?} said more than once: {stderr}"
        );
        assert!(stderr.contains("no longer exists"), "{args:?}: {stderr}");
        assert!(
            stderr.contains(&gone.display().to_string()),
            "{args:?} should name the folder: {stderr}"
        );
        assert!(!gone.exists(), "{args:?} recreated the folder");
    }
    assert!(
        !started.exists(),
        "run started the agent in a deleted folder"
    );
    assert_eq!(
        fs::read_dir(state.path()).unwrap().count(),
        0,
        "a session was recorded"
    );
}

#[test]
fn an_invalid_global_profile_stops_the_launch_before_any_marker_exists() {
    if !git_available() {
        return;
    }
    let folder = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let config = tempfile::tempdir().unwrap();
    let harnesses = config.path().join("toimija").join("harnesses");
    fs::create_dir_all(&harnesses).unwrap();
    fs::write(
        harnesses.join("vibe.yaml"),
        "schema: harness.v1\nname: vibe\nlaunch:\n  prompt: message\n",
    )
    .unwrap();

    toimija_outside(folder.path(), state.path())
        .env("XDG_CONFIG_HOME", config.path())
        .env_remove("TOIMIJA_RUN")
        .args(["run", "--intent", "test", "--", "sh", "-c", "exit 0"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid harness profile"));

    // Profiles are read before the session opens: no marker is left for an
    // agent that never launched.
    let sessions = outside_sessions(folder.path(), state.path());
    assert!(
        sessions["sessions"].as_array().unwrap().is_empty(),
        "{sessions}"
    );
}
