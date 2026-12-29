use assert_cmd::Command;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

// `sessions` is read-only awareness: it reads `.toimija/sessions/*/session.json`
// of every worktree of the clone and of the sessions outside any repository
// that name it, resolves best-effort liveness, and reports by work. These
// tests drive the real binary against markers written to disk, with a state
// directory of their own.

mod common;
use common::{git_available, run_git};

fn init_git_repo(path: &Path) {
    run_git(path, &["init"]);
    run_git(path, &["config", "user.email", "toimija@example.invalid"]);
    run_git(path, &["config", "user.name", "Toimija Test"]);
}

fn write_marker(repo: &Path, id: &str, json: &str) {
    let dir = repo.join(".toimija/sessions").join(id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("session.json"), json).unwrap();
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// `toimija` in `dir`, outside any session, with an empty state directory of
/// its own: no session outside any repository but those a test writes.
fn toimija_at(dir: &Path, state: &Path) -> Command {
    let mut command = common::toimija_command();
    command
        .current_dir(dir)
        .env("TOIMIJA_STATE_DIR", state)
        .env_remove("TOIMIJA_SESSION")
        .env_remove("TOIMIJA_RUN");
    command
}

fn sessions_json(repo: &Path) -> serde_json::Value {
    let state = tempfile::tempdir().unwrap();
    sessions_json_with(repo, state.path())
}

fn sessions_json_with(repo: &Path, state: &Path) -> serde_json::Value {
    sessions_json_exiting(repo, state, 0)
}

/// `sessions --json` that could not read everything: printed all the same,
/// and exit 4.
fn partial_sessions_json(repo: &Path, state: &Path) -> serde_json::Value {
    sessions_json_exiting(repo, state, 4)
}

fn sessions_json_exiting(repo: &Path, state: &Path, code: i32) -> serde_json::Value {
    let assert = toimija_at(repo, state)
        .args(["sessions", "--json"])
        .assert()
        .code(code);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    serde_json::from_str(&stdout).expect("sessions --json must emit valid JSON")
}

fn sessions_text(repo: &Path, state: &Path) -> String {
    let assert = toimija_at(repo, state).arg("sessions").assert().success();
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

/// A marker for this test process: alive, and seen `idle` seconds ago.
fn live_marker(id: &str, intent: &str, idle: u64) -> String {
    let now = now_secs();
    serde_json::json!({
        "id": id,
        "pid": std::process::id(),
        "agent": ["codex"],
        "worktree": "/repo",
        "branch": "feat/x",
        "head": "abc123",
        "intent": intent,
        "scope": ["src/a.rs"],
        "started_at": now - idle - 5,
        "last_seen_at": now - idle,
    })
    .to_string()
}

#[test]
fn lists_a_live_marker_with_its_intent_and_scope() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_marker(temp.path(), "100-1", &live_marker("100-1", "ship it", 0));

    let value = sessions_json(temp.path());
    let session = &value["sessions"][0];
    assert_eq!(session["liveness"], "active");
    assert_eq!(session["pid_check"], "alive");
    assert_eq!(session["intent"], "ship it");
    assert_eq!(session["scope"][0], "src/a.rs");
    // The fields ohjaa reads, and no packet path: there is no packet file.
    for field in ["id", "agent", "worktree", "branch", "last_seen_at"] {
        assert!(!session[field].is_null(), "{field}: {session}");
    }
    assert!(session.get("packet").is_none(), "{session}");

    let state = tempfile::tempdir().unwrap();
    let text = sessions_text(temp.path(), state.path());
    // By work: the branch checked out here.
    let branch = fs::read_to_string(temp.path().join(".git/HEAD")).unwrap();
    let branch = branch.trim().strip_prefix("ref: refs/heads/").unwrap();
    assert_eq!(session["work"], branch, "{session}");
    assert!(
        text.starts_with(&format!("LIVE\n  work {branch} (here)\n    codex  100-1\n")),
        "{text}"
    );
    assert!(text.contains("      intent: ship it\n"), "{text}");
}

/// A session that declared a name and a role is listed with both, in the
/// JSON and the text; one that declared neither gets no key and no line.
#[test]
fn lists_a_declared_name_and_role_and_nothing_where_none_was_declared() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let mut named: serde_json::Value =
        serde_json::from_str(&live_marker("100-1", "review", 0)).unwrap();
    named["name"] = "salmon".into();
    named["role"] = "reviewer".into();
    write_marker(temp.path(), "100-1", &named.to_string());
    write_marker(temp.path(), "200-2", &live_marker("200-2", "build", 0));

    let value = sessions_json(temp.path());
    let by_id = |id: &str| {
        value["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|session| session["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(by_id("100-1")["name"], "salmon");
    assert_eq!(by_id("100-1")["role"], "reviewer");
    let plain = by_id("200-2");
    assert!(plain.get("name").is_none(), "{plain}");
    assert!(plain.get("role").is_none(), "{plain}");

    let state = tempfile::tempdir().unwrap();
    let text = sessions_text(temp.path(), state.path());
    assert!(
        text.contains("    codex  100-1\n      name: salmon\n      role: reviewer\n"),
        "{text}"
    );
    assert_eq!(text.matches("name:").count(), 1, "{text}");
    assert_eq!(text.matches("role:").count(), 1, "{text}");
}

/// A session whose process is not provably gone but whose `run` has not
/// stamped its marker for 90 minutes is stale, and said so.
#[test]
fn a_session_not_seen_for_ninety_minutes_is_stale_and_warned() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_marker(
        temp.path(),
        "100-1",
        &live_marker("100-1", "thinking", 91 * 60),
    );

    let value = sessions_json(temp.path());
    assert_eq!(value["sessions"][0]["liveness"], "stale");
    let warnings = value["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().any(|w| w["message"]
            .as_str()
            .unwrap()
            .contains("has not been seen for 90 minutes")),
        "{warnings:?}"
    );
}

/// A session whose process is gone has ended: it is not listed. Gone means
/// proven: no such process, or the pid held by a process that started at
/// another time (a pid outlives its process).
#[test]
fn a_session_whose_process_is_gone_is_not_listed() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let mut gone: serde_json::Value = serde_json::from_str(&live_marker("100-1", "x", 0)).unwrap();
    gone["pid"] = serde_json::json!(2_000_000_000u32);
    write_marker(temp.path(), "100-1", &gone.to_string());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let mut reused: serde_json::Value =
            serde_json::from_str(&live_marker("100-2", "y", 0)).unwrap();
        reused["pid_start"] = serde_json::json!(1);
        write_marker(temp.path(), "100-2", &reused.to_string());
    }

    let value = sessions_json(temp.path());
    assert_eq!(value["sessions"], serde_json::json!([]), "{value:#}");
    assert_eq!(value["coverage"]["status"], "available");
    let state = tempfile::tempdir().unwrap();
    assert_eq!(
        sessions_text(temp.path(), state.path()),
        "No open sessions in any worktree of this repository, nor outside any repository \
         naming it in scope.\n"
    );
    // Listing is read-only: the markers are still there.
    assert!(temp.path().join(".toimija/sessions/100-1").exists());
}

/// A listing that could not read every session marker, or every worktree's
/// sessions, is not the whole picture: it is still printed, in text and in
/// JSON, and the exit code is 4, in a repository and outside any. A whole
/// one exits 0.
#[test]
fn a_partial_listing_exits_4() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let state = tempfile::tempdir().unwrap();
    write_marker(temp.path(), "100-1", &live_marker("100-1", "ship it", 0));
    let code = |dir: &Path, args: &[&str]| {
        let output = toimija_at(dir, state.path()).args(args).output().unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )
    };
    assert_eq!(code(temp.path(), &["sessions"]).0, Some(0));
    assert_eq!(code(temp.path(), &["sessions", "--json"]).0, Some(0));

    write_marker(temp.path(), "100-2", "{corrupt");
    let (exit, text) = code(temp.path(), &["sessions"]);
    assert_eq!(exit, Some(4), "{text}");
    assert!(text.contains("ship it"), "{text}");
    let (exit, json) = code(temp.path(), &["sessions", "--json"]);
    assert_eq!(exit, Some(4), "{json}");
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["coverage"]["status"], "degraded");
    assert_eq!(value["sessions"][0]["id"], "100-1");

    // Outside any repository: the state directory's markers.
    let outside = tempfile::tempdir().unwrap();
    assert_eq!(code(outside.path(), &["sessions", "--json"]).0, Some(0));
    write_marker(state.path(), "100-3", "{corrupt");
    for args in [
        &["sessions"][..],
        &["sessions", "--json"],
        &["sessions", "--outside-repos"],
    ] {
        assert_eq!(code(outside.path(), args).0, Some(4), "{args:?}");
    }
}

#[test]
fn a_malformed_sibling_marker_is_visible_not_silent() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    write_marker(temp.path(), "100-1", &live_marker("100-1", "ship it", 0));
    // A sibling whose marker is corrupt: it must degrade the scan coverage and
    // produce a warning naming the file — never shrink the listing silently.
    write_marker(temp.path(), "100-2", "{corrupt");

    let state = tempfile::tempdir().unwrap();
    let value = partial_sessions_json(temp.path(), state.path());
    assert_eq!(value["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(value["coverage"]["status"], "degraded");
    assert!(
        value["coverage"]["reason"]
            .as_str()
            .unwrap()
            .contains("1 session marker(s) unreadable")
    );
    let warnings = value["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().any(|w| {
            let message = w["message"].as_str().unwrap();
            message.contains("session marker unreadable") && message.contains("100-2")
        }),
        "the malformed sibling must be named in the warnings"
    );

    // The default text listing shows the same blind spot, and exits 4 too.
    let assert = toimija_at(temp.path(), state.path())
        .arg("sessions")
        .assert()
        .code(4);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("session marker unreadable"));
    assert!(stdout.contains("100-2"));
}

#[test]
fn a_healthy_scan_reports_available_coverage() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());

    // Empty repo: no sessions at all is a successful empty observation.
    let value = sessions_json(temp.path());
    assert_eq!(value["sessions"].as_array().unwrap().len(), 0);
    assert_eq!(value["coverage"]["status"], "available");
}

/// `run` records when its own process started, and its session reads as live
/// while it runs: the recorded start is the one a later check reads. When the
/// agent exits, the session ends and its marker is gone.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_run_reads_as_live_while_it_runs_and_leaves_no_marker() {
    use std::os::unix::fs::PermissionsExt;
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let toimija = assert_cmd::cargo::cargo_bin("toimija");
    let agent = temp.path().join("agent");
    fs::write(
        &agent,
        format!(
            "#!/bin/sh\n'{}' sessions --json > during.json\n",
            toimija.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o755)).unwrap();
    common::toimija_command()
        .current_dir(temp.path())
        .env_remove("TOIMIJA_WORK_ID")
        .env("TOIMIJA_STATE_DIR", temp.path().join("test-state"))
        .env_remove("TOIMIJA_SESSION")
        .args(["run", "--intent", "start time"])
        .args(["--name", "salmon", "--role", "reviewer", "--"])
        .arg(&agent)
        .assert()
        .success();
    let during: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(temp.path().join("during.json")).unwrap())
            .unwrap();
    let session = &during["sessions"][0];
    assert!(session["pid_start"].as_u64().is_some(), "{session}");
    assert_eq!(session["pid_check"], "alive", "{session}");
    assert_eq!(session["liveness"], "active", "{session}");
    assert_eq!(session["intent"], "start time", "{session}");
    assert_eq!(session["name"], "salmon", "{session}");
    assert_eq!(session["role"], "reviewer", "{session}");

    let id = session["id"].as_str().unwrap();
    assert!(!temp.path().join(".toimija/sessions").join(id).exists());
    assert_eq!(
        sessions_json(temp.path())["sessions"],
        serde_json::json!([])
    );
}

/// A `run` killed before it could remove its marker leaves one whose process
/// is gone. The next `run` beside it removes it; a session whose process is
/// alive, or that cannot be proven gone, is kept.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn run_removes_the_markers_of_sessions_that_ended_without_removing_them() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let mut ended: serde_json::Value = serde_json::from_str(&live_marker("100-1", "x", 0)).unwrap();
    ended["pid_start"] = serde_json::json!(1);
    write_marker(temp.path(), "100-1", &ended.to_string());
    write_marker(temp.path(), "100-2", &live_marker("100-2", "alive", 0));
    write_marker(temp.path(), "100-3", "{corrupt");

    common::toimija_command()
        .current_dir(temp.path())
        .env_remove("TOIMIJA_WORK_ID")
        .env("TOIMIJA_STATE_DIR", temp.path().join("test-state"))
        .env_remove("TOIMIJA_SESSION")
        .args(["run", "--intent", "prune", "--", "true"])
        .assert()
        .success();
    let sessions = temp.path().join(".toimija/sessions");
    assert!(!sessions.join("100-1").exists());
    assert!(sessions.join("100-2").exists());
    assert!(sessions.join("100-3").exists());
}

/// The `finished-worktrees` scenario under a fresh temporary folder, and the
/// canonical folder it was built in: Git records a worktree's real path.
fn finished_scenario() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = common::scenarios::build("finished-worktrees", &root);
    (temp, root, repo)
}

/// `toimija <args>` in `dir`, with Git's configuration hermetic as the
/// scenario's, and its stdout. An empty home too: Git reads a default
/// ignore file from it (`~/.config/git/ignore`) whatever the configuration
/// says, and one that ignores `.sykli/` would hide the tool state a case
/// leaves untracked.
fn toimija_out(dir: &Path, args: &[&str]) -> String {
    let home = tempfile::tempdir().unwrap();
    toimija_out_with(dir, args, &home.path().join("toimija"))
}

/// The same, with sessions outside any repository read from `state`.
fn toimija_out_with(dir: &Path, args: &[&str], state: &Path) -> String {
    toimija_out_exiting(dir, args, state, 0)
}

/// The same, for a listing that could not read everything: exit 4.
fn partial_out_with(dir: &Path, args: &[&str], state: &Path) -> String {
    toimija_out_exiting(dir, args, state, 4)
}

fn toimija_out_exiting(dir: &Path, args: &[&str], state: &Path, code: i32) -> String {
    let home = tempfile::tempdir().unwrap();
    let assert = common::toimija_command()
        .current_dir(dir)
        .envs(common::scenarios::HERMETIC_GIT_ENV)
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("TOIMIJA_STATE_DIR", state)
        .env_remove("TOIMIJA_SESSION")
        .args(args)
        .assert()
        .code(code);
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

/// Each listed worktree as (folder name, reason, branch, against).
fn listed(value: &serde_json::Value, root: &Path) -> Vec<(String, String, Option<String>, String)> {
    value["finished_worktrees"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    let path = Path::new(item["path"].as_str().unwrap());
                    assert_eq!(path.parent(), Some(root.join("wt").as_path()), "{item}");
                    (
                        path.file_name().unwrap().to_string_lossy().into_owned(),
                        item["reason"].as_str().unwrap().to_owned(),
                        item["branch"].as_str().map(str::to_owned),
                        item["against"].as_str().unwrap().to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A finished worktree: not the main one, its branch gone on origin or
/// nothing `origin/main` lacks, nothing uncommitted or untracked but tool
/// state, not locked, its folder there, and no live session in it.
#[test]
fn sessions_lists_the_finished_worktrees_and_only_those() {
    if !git_available() {
        return;
    }
    let (_temp, root, repo) = finished_scenario();
    let value: serde_json::Value =
        serde_json::from_str(&toimija_out(&repo, &["sessions", "--json"])).unwrap();
    let expected: Vec<(String, String, Option<String>, String)> = common::scenarios::FINISHED
        .iter()
        .map(|(name, reason)| {
            let branch = Some(name.to_string());
            let against = match *reason {
                "branch_gone" => format!("origin/{name}"),
                _ => "origin/main".to_string(),
            };
            (name.to_string(), reason.to_string(), branch, against)
        })
        .collect();
    assert_eq!(listed(&value, &root), expected, "{value:#}");
}

/// The listing says how to remove each one, and what to check first. It
/// removes nothing itself.
#[test]
fn sessions_says_how_to_remove_each_and_removes_nothing() {
    if !git_available() {
        return;
    }
    let (_temp, root, repo) = finished_scenario();
    let before = toimija_git(&repo, &["worktree", "list", "--porcelain"]);
    let text = toimija_out(&repo, &["sessions"]);
    assert!(text.contains("\nFINISHED WORKTREES"), "{text}");
    for (name, _) in common::scenarios::FINISHED {
        let path = root.join("wt").join(name);
        assert!(
            text.contains(&format!("    git worktree remove {}\n", path.display())),
            "{name}: {text}"
        );
    }
    assert!(text.contains("(gone: branch gone on origin)"), "{text}");
    assert!(
        text.contains("(merged: nothing origin/main lacks)"),
        "{text}"
    );
    assert!(text.contains("no terminal is inside"), "{text}");
    let finished = &text[text.find("FINISHED WORKTREES").unwrap()..];
    for kept in common::scenarios::KEPT {
        assert!(!finished.contains(&format!("/wt/{kept}")), "{kept}: {text}");
    }
    assert_eq!(
        toimija_git(&repo, &["worktree", "list", "--porcelain"]),
        before
    );
}

/// The worktree the command runs in is never listed: no one removes the
/// folder they stand in.
#[test]
fn a_worktree_does_not_list_itself() {
    if !git_available() {
        return;
    }
    let (_temp, root, _repo) = finished_scenario();
    let value: serde_json::Value =
        serde_json::from_str(&toimija_out(&root.join("wt/gone"), &["sessions", "--json"])).unwrap();
    let names: Vec<String> = listed(&value, &root)
        .into_iter()
        .map(|item| item.0)
        .collect();
    assert_eq!(names, ["gone-generated", "merged"], "{value:#}");
}

/// The packet says it in one line, and only when there is something to say.
#[test]
fn the_packet_counts_finished_worktrees_in_one_line() {
    if !git_available() {
        return;
    }
    let (_temp, _root, repo) = finished_scenario();
    let text = toimija_out(&repo, &["enter"]);
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| line.contains("finished worktree"))
        .collect();
    assert_eq!(
        lines,
        ["- finished worktrees: 3 elsewhere (`toimija sessions` lists them)"],
        "{text}"
    );
    let value: serde_json::Value =
        serde_json::from_str(&toimija_out(&repo, &["enter", "--json"])).unwrap();
    assert_eq!(
        value["finished_worktrees"].as_array().map(Vec::len),
        Some(3)
    );

    let clean = tempfile::tempdir().unwrap();
    let clean_root = clean.path().canonicalize().unwrap();
    let plain = common::scenarios::build("linked-worktree", &clean_root);
    assert!(!toimija_out(&plain, &["enter"]).contains("finished worktree"));
    let value: serde_json::Value =
        serde_json::from_str(&toimija_out(&plain, &["enter", "--json"])).unwrap();
    assert!(value.get("finished_worktrees").is_none(), "{value:#}");
}

/// Fixture git's stdout in `dir`, hermetic.
fn toimija_git(dir: &Path, args: &[&str]) -> String {
    let output = common::git_at(dir)
        .envs(common::scenarios::HERMETIC_GIT_ENV)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

/// A live marker for this test process: `agent` working in `worktree`, why
/// and what it declared.
fn marker_in(id: &str, agent: &str, worktree: &Path, intent: &str, scope: &[&str]) -> String {
    let now = now_secs();
    serde_json::json!({
        "id": id,
        "pid": std::process::id(),
        "agent": [agent],
        "worktree": worktree.display().to_string(),
        "branch": null,
        "head": null,
        "intent": intent,
        "scope": scope,
        "started_at": now,
        "last_seen_at": now,
    })
    .to_string()
}

/// The ids of a listing's `elsewhere`, each with how it was found and its
/// work.
fn elsewhere(value: &serde_json::Value) -> Vec<(String, String, Option<String>)> {
    value["elsewhere"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    (
                        item["id"].as_str().unwrap().to_owned(),
                        item["found"].as_str().unwrap().to_owned(),
                        item["work"].as_str().map(str::to_owned),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A work is its branch: `sessions` in any worktree lists the sessions of
/// every worktree of the clone, by work, and the sessions outside any
/// repository whose declared scope names one of them. The JSON keeps
/// `sessions` for the worktree it runs in, with every field ohjaa reads, and
/// adds the rest under `elsewhere`.
#[test]
fn sessions_lists_every_worktree_by_work_and_the_sessions_naming_it() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let linked = common::scenarios::build("linked-worktree", &root);
    let repo = root.join("repo");
    let state = root.join("state");
    write_marker(
        &repo,
        "100-1",
        &marker_in("100-1", "codex", &repo, "main work", &[]),
    );
    write_marker(
        &linked,
        "100-2",
        &marker_in("100-2", "claude", &linked, "side work", &["src/main.rs"]),
    );
    let named = linked.join("src").display().to_string();
    write_marker(
        &state,
        "100-3",
        &marker_in("100-3", "pi", &root, "a sweep", &[&named]),
    );
    let other = root.join("elsewhere").display().to_string();
    write_marker(
        &state,
        "100-4",
        &marker_in("100-4", "pi", &root, "not this one", &[&other]),
    );

    let from_main = sessions_json_with(&repo, &state);
    let own = &from_main["sessions"];
    assert_eq!(own.as_array().map(Vec::len), Some(1), "{from_main:#}");
    assert_eq!(own[0]["id"], "100-1");
    assert_eq!(own[0]["work"], "main");
    // The fields ohjaa reads, on every listed session.
    for session in own
        .as_array()
        .unwrap()
        .iter()
        .chain(from_main["elsewhere"].as_array().unwrap())
    {
        for field in [
            "id",
            "agent",
            "worktree",
            "intent",
            "scope",
            "liveness",
            "pid_check",
            "last_seen_at",
        ] {
            assert!(!session[field].is_null(), "{field}: {session}");
        }
        assert!(session.get("branch").is_some(), "{session}");
    }
    assert_eq!(
        from_main["coverage"]["status"], "available",
        "{from_main:#}"
    );
    assert_eq!(
        elsewhere(&from_main),
        [
            ("100-2".into(), "worktree".into(), Some("side".into())),
            ("100-3".into(), "scope".into(), None),
        ]
    );

    let from_linked = sessions_json_with(&linked, &state);
    assert_eq!(from_linked["sessions"][0]["id"], "100-2");
    assert_eq!(
        elsewhere(&from_linked),
        [
            ("100-1".into(), "worktree".into(), Some("main".into())),
            ("100-3".into(), "scope".into(), None),
        ]
    );

    let text = sessions_text(&repo, &state);
    let at = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} in {text}"))
    };
    assert!(
        at("LIVE\n  work main (here)\n    codex  100-1\n") < at("  work side\n    claude  100-2\n")
    );
    assert!(
        at("  work side\n")
            < at("  outside any repository, naming this repository in scope\n    pi  100-3\n")
    );
    assert!(
        text.contains(&format!("      folder: {}\n", root.display())),
        "{text}"
    );
    assert!(
        text.contains(&format!("      worktree: {}\n", linked.display())),
        "{text}"
    );
    assert!(!text.contains("100-4"), "{text}");
}

/// The finished-worktree listing never offers a worktree that a session
/// uses or names in its declared scope, wherever that session runs: in
/// another worktree (a path relative to its own) or outside any repository.
/// While a marker outside any repository cannot be read, any worktree may be
/// named, so none is offered.
#[test]
fn a_worktree_a_session_names_is_never_offered_for_removal() {
    if !git_available() {
        return;
    }
    let (_temp, root, repo) = finished_scenario();
    let state = root.join("state");
    let gone = root.join("wt/gone").display().to_string();
    write_marker(
        &state,
        "100-1",
        &marker_in("100-1", "pi", &root, "a sweep", &[&gone]),
    );
    write_marker(
        &repo,
        "100-2",
        &marker_in("100-2", "codex", &repo, "reads it", &["../wt/merged/src"]),
    );
    let value: serde_json::Value =
        serde_json::from_str(&toimija_out_with(&repo, &["sessions", "--json"], &state)).unwrap();
    let names: Vec<String> = listed(&value, &root)
        .into_iter()
        .map(|item| item.0)
        .collect();
    assert_eq!(names, ["gone-generated"], "{value:#}");
    // The packet counts the same.
    let packet = toimija_out_with(&repo, &["enter"], &state);
    assert!(
        packet.contains("- finished worktrees: 1 elsewhere (`toimija sessions` lists them)\n"),
        "{packet}"
    );

    write_marker(&state, "100-3", "{corrupt");
    let value: serde_json::Value =
        serde_json::from_str(&partial_out_with(&repo, &["sessions", "--json"], &state)).unwrap();
    assert!(value.get("finished_worktrees").is_none(), "{value:#}");
    assert_eq!(value["coverage"]["status"], "degraded", "{value:#}");
    let warnings = value["warnings"].to_string();
    assert!(
        warnings.contains("finished worktrees not all worked out: none is listed while sessions cannot all be read"),
        "{warnings}"
    );
}

/// A session scoped to a folder that holds worktrees names every one of
/// them: none is offered for removal while it lives, and each lists it. A
/// folder whose name only starts the same holds none.
#[test]
fn a_session_scoped_to_a_parent_folder_holds_every_worktree_under_it() {
    if !git_available() {
        return;
    }
    let (_temp, root, repo) = finished_scenario();
    let state = root.join("state");
    let sessions_json_with = |dir: &Path, state: &Path| -> serde_json::Value {
        serde_json::from_str(&toimija_out_with(dir, &["sessions", "--json"], state)).unwrap()
    };
    let by_scope = |value: &serde_json::Value| -> Vec<String> {
        elsewhere(value)
            .into_iter()
            .filter(|(_, found, _)| found == "scope")
            .map(|(id, ..)| id)
            .collect()
    };
    let all = listed(&sessions_json_with(&repo, &state), &root).len();
    assert!(all > 1, "the scenario has finished worktrees");
    // A sibling of `wt` whose name starts the same holds nothing.
    let prefix = format!("{}/w", root.display());
    write_marker(
        &state,
        "100-1",
        &marker_in("100-1", "pi", &root, "a sweep", &[&prefix]),
    );
    let value = sessions_json_with(&repo, &state);
    assert_eq!(listed(&value, &root).len(), all, "{value:#}");
    assert!(by_scope(&value).is_empty(), "{value:#}");

    // The folder that holds them, from outside any repository.
    let parent = root.join("wt").display().to_string();
    write_marker(
        &state,
        "100-1",
        &marker_in("100-1", "pi", &root, "a sweep", &[&parent]),
    );
    let value = sessions_json_with(&repo, &state);
    assert!(value.get("finished_worktrees").is_none(), "{value:#}");
    assert_eq!(by_scope(&value), ["100-1"], "{value:#}");
    let from_a_worktree = sessions_json_with(&root.join("wt/gone"), &state);
    assert_eq!(by_scope(&from_a_worktree), ["100-1"], "{from_a_worktree:#}");

    // And relative to a session's own folder, from another worktree.
    fs::remove_dir_all(state.join(".toimija/sessions/100-1")).unwrap();
    write_marker(
        &repo,
        "100-2",
        &marker_in("100-2", "codex", &repo, "reads them all", &["../wt"]),
    );
    let value = sessions_json_with(&repo, &state);
    assert!(value.get("finished_worktrees").is_none(), "{value:#}");
}

/// Finished worktrees that could not all be worked out are part of the
/// listing not read: a warning says so and the exit code is 4, though every
/// session marker was read.
#[test]
fn finished_worktrees_not_all_worked_out_exit_4() {
    if !git_available() {
        return;
    }
    let (_temp, root, repo) = finished_scenario();
    let state = root.join("state");
    // `git status` cannot read a candidate's index.
    fs::write(repo.join(".git/worktrees/gone/index"), "not an index").unwrap();
    let home = tempfile::tempdir().unwrap();
    let output = common::toimija_command()
        .current_dir(&repo)
        .envs(common::scenarios::HERMETIC_GIT_ENV)
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("TOIMIJA_STATE_DIR", &state)
        .env_remove("TOIMIJA_SESSION")
        .args(["sessions", "--json"])
        .output()
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["coverage"]["status"], "available", "{value:#}");
    assert!(
        value["warnings"]
            .to_string()
            .contains("finished worktrees not all worked out"),
        "{value:#}"
    );
    assert_eq!(output.status.code(), Some(4), "{value:#}");
}

/// Another worktree whose sessions cannot be read is a gap in the listing,
/// never a failure of the command: `sessions` and `enter` in the main
/// working copy still answer, and say what they could not read.
#[test]
fn an_unreadable_worktree_is_a_gap_not_a_failure() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let linked = common::scenarios::build("linked-worktree", &root);
    let repo = root.join("repo");
    // A sessions "folder" that is a file: it exists, and cannot be listed.
    fs::create_dir_all(linked.join(".toimija")).unwrap();
    fs::write(linked.join(".toimija/sessions"), "not a folder").unwrap();
    let state = root.join("state");

    let value = partial_sessions_json(&repo, &state);
    assert_eq!(value["coverage"]["status"], "degraded", "{value:#}");
    assert!(
        value["warnings"].to_string().contains(&format!(
            "session marker unreadable: {}",
            linked.join(".toimija/sessions").display()
        )),
        "{value:#}"
    );
    let packet = toimija_out_with(&repo, &["enter"], &state);
    assert!(
        packet.contains("- works: 1 session marker(s) unreadable"),
        "{packet}"
    );
}

/// A marker that cannot be read, in any worktree, could be a session whose
/// scope names any other worktree: while there is one, no worktree is
/// offered for removal, and a warning says why.
#[test]
fn an_unreadable_marker_anywhere_withholds_every_removal() {
    if !git_available() {
        return;
    }
    let (_temp, root, repo) = finished_scenario();
    let state = root.join("state");
    write_marker(&repo, "100-9", "{corrupt");
    let value: serde_json::Value =
        serde_json::from_str(&partial_out_with(&repo, &["sessions", "--json"], &state)).unwrap();
    assert!(value.get("finished_worktrees").is_none(), "{value:#}");
    assert!(
        value["warnings"]
            .to_string()
            .contains("none is listed while sessions cannot all be read"),
        "{value:#}"
    );
    let packet = toimija_out_with(&repo, &["enter"], &state);
    assert!(!packet.contains("- finished worktrees:"), "{packet}");
}

/// A live session protects the worktree its marker is in, whatever the
/// marker's own `worktree` field says, empty included.
#[test]
fn a_session_protects_the_worktree_its_marker_is_in() {
    if !git_available() {
        return;
    }
    let (_temp, root, repo) = finished_scenario();
    let state = root.join("state");
    let gone = root.join("wt/gone");
    let mut marker: serde_json::Value =
        serde_json::from_str(&marker_in("100-1", "codex", &gone, "here", &[])).unwrap();
    marker["worktree"] = serde_json::json!("");
    write_marker(&gone, "100-1", &marker.to_string());
    let elsewhere_marker = marker_in("100-2", "codex", &root.join("unrelated"), "there", &[]);
    write_marker(&root.join("wt/merged"), "100-2", &elsewhere_marker);
    let value: serde_json::Value =
        serde_json::from_str(&toimija_out_with(&repo, &["sessions", "--json"], &state)).unwrap();
    let names: Vec<String> = listed(&value, &root)
        .into_iter()
        .map(|item| item.0)
        .collect();
    assert_eq!(names, ["gone-generated"], "{value:#}");
}

/// `sessions` in `repo` with the full `Output` returned, so a hostile-text
/// test can evaluate the exit code and both streams itself: a read-time
/// rejection or a partial listing (exit 4) is an allowed outcome, and the
/// success-asserting `sessions_text` above would fail it before the test
/// could judge it.
fn sessions_output(repo: &Path, state: &Path) -> std::process::Output {
    toimija_at(repo, state).arg("sessions").output().unwrap()
}

/// WP-00 finding T1 (desired behavior — expected red on current code), the
/// listing boundary (src/sessions.rs `render_session`): a marker whose
/// intent or scope carries a newline and a terminal escape is rendered raw,
/// forging lines of the listing and emitting raw ESC. The allowed outcomes
/// are explicit (see common::assert_hostile_outcome): safe emission with the
/// hostile words visible in escaped form and the session still listed, or a
/// documented refusal/partial exit whose error names the session or marker.
/// Silent dropping, stripping, joining or section removal is not allowed.
#[test]
fn hostile_intent_and_scope_cannot_forge_the_sessions_listing() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let state = tempfile::tempdir().unwrap();
    write_marker(
        temp.path(),
        "100-1",
        &marker_in(
            "100-1",
            "codex",
            temp.path(),
            "legit first line\nFORGED INTENT\x1b[31m",
            &["scope-one\nFORGED SCOPE\x1b[32m"],
        ),
    );

    let output = sessions_output(temp.path(), state.path());
    common::assert_hostile_outcome(
        &output,
        &["FORGED INTENT", "FORGED SCOPE"],
        "100-1",
        &["100-1", "session.json", "marker", "intent", "scope"],
    );
}

/// WP-00 finding T1 (desired behavior — expected red on current code), the
/// declaration boundary (src/session.rs `declare_intent`, src/cli.rs
/// `run_intent`): `toimija intent` accepts text with newlines and terminal
/// escapes, exits 0, echoes it raw and stores it raw, so the next listing
/// forges lines. Both streams of both commands are judged: the declaration
/// may be refused with a documented code and an error naming the field, or
/// accepted with the echo visibly escaped; the read-back listing must then
/// show the text visibly escaped with the session still listed, or refuse
/// at read time with a gap naming the marker. Not every failure counts as a
/// refusal, and silent stripping or dropping never passes.
#[test]
fn hostile_intent_declaration_is_rejected_or_never_emitted_raw() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let state = tempfile::tempdir().unwrap();
    write_marker(
        temp.path(),
        "100-1",
        &live_marker("100-1", "legit intent", 0),
    );

    let markers = ["FORGED INTENT", "FORGED SCOPE"];
    let names = ["intent", "scope", "100-1", "session", "marker", "line"];
    let declared = toimija_at(temp.path(), state.path())
        .env("TOIMIJA_SESSION", "100-1")
        .args([
            "intent",
            "legit first line\nFORGED INTENT\x1b[31m",
            "--scope",
            "scope-one\nFORGED SCOPE\x1b[32m",
        ])
        .output()
        .unwrap();
    let outcome = common::assert_hostile_outcome(&declared, &markers, "100-1", &names);

    let listing = sessions_output(temp.path(), state.path());
    match outcome {
        // Refused at declaration: the marker is unchanged, so the session is
        // still listed with its previous, legitimate content.
        common::HostileOutcome::Refused => common::assert_safe_listing(&listing, &markers, "100-1"),
        // Accepted: the listing must carry the text visibly escaped, or
        // refuse at read time with a gap naming the marker.
        common::HostileOutcome::Emitted => {
            common::assert_hostile_outcome(&listing, &markers, "100-1", &names);
        }
    }
}

/// WP-00 finding T1 (desired behavior — expected red on current code), the
/// name/role boundary (src/sessions.rs `render_session` renders `name:` and
/// `role:` raw): `label()` guards only declaration, so a hand-written marker
/// carrying hostile name or role text reaches the listing unguarded. The
/// same explicit outcome rules apply as for intent and scope.
#[test]
fn hostile_declared_name_and_role_cannot_forge_the_sessions_listing() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let state = tempfile::tempdir().unwrap();
    let mut marker: serde_json::Value = serde_json::from_str(&marker_in(
        "100-1",
        "codex",
        temp.path(),
        "legit intent",
        &["src/a.rs"],
    ))
    .unwrap();
    marker["name"] = serde_json::json!("salmon\nFORGED NAME\x1b[31m");
    marker["role"] = serde_json::json!("reviewer\nFORGED ROLE\x1b[32m");
    write_marker(temp.path(), "100-1", &marker.to_string());

    let output = sessions_output(temp.path(), state.path());
    common::assert_hostile_outcome(
        &output,
        &["FORGED NAME", "FORGED ROLE"],
        "100-1",
        &["100-1", "session.json", "marker", "name", "role"],
    );
}

/// WP-00 finding T1 companion characterization (green on current code):
/// legitimate declared text — unicode, punctuation, spaces — passes through
/// to the listing and the JSON verbatim. An output-policy fix must keep this
/// true: control characters and line forging are in scope, legitimate text
/// is not.
#[test]
fn legitimate_intent_and_scope_text_passes_through_verbatim() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let state = tempfile::tempdir().unwrap();
    let intent = "café → ship it: 100% \"done\"";
    write_marker(
        temp.path(),
        "100-1",
        &marker_in(
            "100-1",
            "codex",
            temp.path(),
            intent,
            &["src/a b.rs", "docs/über.md"],
        ),
    );

    let text = sessions_text(temp.path(), state.path());
    assert!(text.contains(&format!("intent: {intent}\n")), "{text}");
    assert!(text.contains("scope: src/a b.rs, docs/über.md\n"), "{text}");

    let value = sessions_json_with(temp.path(), state.path());
    let session = &value["sessions"][0];
    assert_eq!(session["intent"], intent);
    assert_eq!(session["scope"][0], "src/a b.rs");
    assert_eq!(session["scope"][1], "docs/über.md");
}

/// WP-04 review finding (the bidi/format blind spot): `char::is_control`
/// covers only Cc, so bidi controls (U+202E, U+2066, …) and invisible spacers
/// (U+00AD, U+200B, U+FEFF) used to reach the listing raw on both streams,
/// reordering or concealing what a reader sees. They must now be visible,
/// non-lossy escapes — the words stay readable, the session stays listed —
/// on stdout and stderr alike. The oracle in tests/common/mod.rs mirrors the
/// escape set in src/path_codec.rs.
#[test]
fn hostile_bidi_and_invisible_text_cannot_reorder_the_sessions_listing() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let state = tempfile::tempdir().unwrap();
    let mut marker: serde_json::Value = serde_json::from_str(&marker_in(
        "100-1",
        "codex",
        temp.path(),
        "legit\u{202E}FORGED INTENT\u{2066}end\u{00AD}",
        &["scope-one\u{200F}FORGED SCOPE\u{200B}"],
    ))
    .unwrap();
    marker["name"] = serde_json::json!("salmon\u{202A}FORGED NAME\u{202C}");
    marker["role"] = serde_json::json!("reviewer\u{2067}FORGED ROLE\u{2069}\u{FEFF}");
    write_marker(temp.path(), "100-1", &marker.to_string());

    let output = sessions_output(temp.path(), state.path());
    common::assert_hostile_outcome(
        &output,
        &[
            "FORGED INTENT",
            "FORGED SCOPE",
            "FORGED NAME",
            "FORGED ROLE",
        ],
        "100-1",
        &[
            "100-1",
            "session.json",
            "marker",
            "intent",
            "scope",
            "name",
            "role",
        ],
    );
    // The escape indicators are the visible `\u{…}` forms, adjacent to the
    // hostile words — asserted span-specifically by the outcome helper.
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("\\u{202e}"), "{stdout}");
    assert!(stdout.contains("\\u{2066}"), "{stdout}");
}

/// WP-04 review companion pin: legitimate Unicode — including the documented
/// ZWJ exception (emoji ligatures) — passes through verbatim, and legitimate
/// multiline text keeps every line as a visible `\n` escape rather than being
/// dropped or joined. The JSON carries the declared text whole, as before.
#[test]
fn legitimate_unicode_and_multiline_text_pass_through_safely() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let state = tempfile::tempdir().unwrap();
    let intent = "café → ship 👨\u{200D}👩\u{200D}👧\nsecond line über 中文";
    write_marker(
        temp.path(),
        "100-1",
        &marker_in("100-1", "codex", temp.path(), intent, &["docs/über.md"]),
    );

    let output = sessions_output(temp.path(), state.path());
    // Both streams safe under the same oracle the hostile tests use (ZWJ is
    // the documented pass-through exception, not a raw-unsafe character).
    common::assert_safe_output(&output, &[]);
    let text = String::from_utf8_lossy(&output.stdout);
    // Unicode verbatim, the newline a visible `\n`, every line kept.
    assert!(
        text.contains("intent: café → ship 👨\u{200D}👩\u{200D}👧\\nsecond line über 中文\n"),
        "{text}"
    );
    assert!(text.contains("scope: docs/über.md\n"), "{text}");

    // The JSON contract is unchanged: the declared text whole, verbatim.
    let value = sessions_json_with(temp.path(), state.path());
    assert_eq!(value["sessions"][0]["intent"], intent);
    assert_eq!(value["sessions"][0]["scope"][0], "docs/über.md");
}

/// CL-02-T T-5 (the owner's OQ-5 answer 2026-12-28): `sessions --json`
/// carries `schema: "toimija-sessions.v1"` only under the default-off env
/// opt-in shadow; the default document is the unversioned one vessa, leon
/// and ohjaa already dual-read, byte-identical to today.
#[test]
fn the_sessions_schema_field_rides_the_default_off_env_shadow() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let state = tempfile::tempdir().unwrap();
    write_marker(
        temp.path(),
        "100-1",
        &marker_in("100-1", "codex", temp.path(), "budget", &[]),
    );

    // Default: no schema field, the unversioned document as today.
    let plain = sessions_json_with(temp.path(), state.path());
    assert!(plain.get("schema").is_none(), "{plain}");
    assert_eq!(plain["sessions"][0]["id"], "100-1");

    // Shadow on: the schema field appears and nothing else changes, so the
    // landed dual-readers (vessa cockpit, leon live, ohjaa scan) read the
    // same fields.
    let assert = toimija_at(temp.path(), state.path())
        .env("TOIMIJA_SESSIONS_V1", "1")
        .args(["sessions", "--json"])
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let versioned: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(versioned["schema"], "toimija-sessions.v1");
    let mut without_schema = versioned.clone();
    without_schema.as_object_mut().unwrap().remove("schema");
    assert_eq!(without_schema, plain, "only the schema field is added");

    // Any other value of the gate keeps the default document.
    let assert = toimija_at(temp.path(), state.path())
        .env("TOIMIJA_SESSIONS_V1", "0")
        .args(["sessions", "--json"])
        .assert()
        .code(0);
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let other: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(other.get("schema").is_none(), "{other}");
}

/// W-8 (ratified 2026-12-29, the session-overlap incident): a catch-all `.`
/// scope entry must not swallow sibling repositories. A session working in a
/// workspace folder — one that holds sibling repositories and an accidental
/// empty `.git`, so the folder looks like a repository — declares `.`: the
/// entry names nothing, no sibling repository lists the session, and the
/// listings that do see the session say the catch-all names nothing.
#[test]
fn a_catch_all_scope_names_no_sibling_repository() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let ws = root.join("ws");
    // The accidental empty git repo at the workspace root, as `git init`
    // leaves it.
    fs::create_dir_all(&ws).unwrap();
    init_git_repo(&ws);
    // Sibling repositories.
    let habitat = ws.join("habitat");
    let toimija = ws.join("toimija");
    fs::create_dir_all(&habitat).unwrap();
    fs::create_dir_all(&toimija).unwrap();
    init_git_repo(&habitat);
    init_git_repo(&toimija);
    let state = root.join("state");
    // The incident session: works in the workspace folder, declares `.`.
    write_marker(
        &state,
        "100-1",
        &marker_in("100-1", "claude", &ws, "a sweep", &["."]),
    );

    // No sibling repository lists it: the catch-all names nothing.
    for repo in [&habitat, &toimija] {
        let value = sessions_json_with(repo, &state);
        assert!(elsewhere(&value).is_empty(), "{value:#}");
    }
    // The workspace folder's own listing — which the accidental empty `.git`
    // makes look like a repository — still sees the session (its folder is
    // that folder), and says the catch-all names nothing.
    let value = sessions_json_with(&ws, &state);
    assert_eq!(
        elsewhere(&value),
        [("100-1".into(), "scope".into(), None)],
        "{value:#}"
    );
    let warnings = value["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w["message"].as_str().unwrap().contains("names nothing")),
        "{value:#}"
    );
    // A genuine scope entry still names its repository, and only it.
    let habitat_abs = habitat.display().to_string();
    write_marker(
        &state,
        "100-2",
        &marker_in("100-2", "pi", &ws, "habitat only", &[&habitat_abs]),
    );
    let value = sessions_json_with(&habitat, &state);
    assert_eq!(
        elsewhere(&value),
        [("100-2".into(), "scope".into(), None)],
        "{value:#}"
    );
}
