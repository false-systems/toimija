use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

// `enter` is the agent preflight: it works out the packet from Git when asked
// and prints it. These lock in the packet rendering, the JSON form, the
// session it names under `run`, and that it writes nothing at all — no packet
// file to go stale, and never agent policy docs.

mod common;
use common::{git_available, run_git};

fn init_git_repo(path: &Path) {
    run_git(path, &["init"]);
    run_git(path, &["config", "user.email", "toimija@example.invalid"]);
    run_git(path, &["config", "user.name", "Toimija Test"]);
    fs::write(path.join("README.md"), "# Demo\n").unwrap();
    run_git(path, &["add", "README.md"]);
    run_git(path, &["commit", "-m", "initial"]);
}

/// Every path under `root`, relative to it, sorted: what a command wrote.
fn tree(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|name| name == ".git") {
                continue;
            }
            out.push(path.strip_prefix(root).unwrap().display().to_string());
            if path.is_dir() {
                walk(root, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn enter_renders_the_context_packet() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());

    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .args(["enter", "--for-diff", "--budget", "4000"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("# Toimija Context"))
        .stdout(predicate::str::contains("## Git"))
        .stdout(predicate::str::contains("## Validation plan"));
}

#[test]
fn enter_json_is_valid() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());

    let output = Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .args(["enter", "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let value: serde_json::Value =
        serde_json::from_slice(&output).expect("enter --json must emit valid JSON");
    assert_eq!(value["schema"], "toimija-context.v4");
}

/// The packet is worked out when it is asked for and never written: nothing
/// under `.toimija/` can go stale, and the human-owned agent docs are never
/// touched.
#[test]
fn enter_writes_nothing() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let before = tree(temp.path());

    for args in [
        &["enter"][..],
        &["enter", "--json"],
        &["enter", "--for-diff"],
    ] {
        Command::cargo_bin("toimija")
            .unwrap()
            .current_dir(temp.path())
            .args(args)
            .assert()
            .success();
    }
    assert_eq!(tree(temp.path()), before);
    assert!(!temp.path().join(".toimija").exists());
}

/// Under `toimija run`, `enter` names the session: its intent and scope as
/// the marker says now, and the branch it started on, so drift shows.
#[test]
fn enter_inside_a_run_session_names_the_session() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    let dir = temp.path().join(".toimija/sessions/100-1");
    fs::create_dir_all(&dir).unwrap();
    // This test process stands in for the session's `run`: alive, so the
    // session is too.
    fs::write(
        dir.join("session.json"),
        serde_json::json!({
            "id": "100-1", "pid": std::process::id(), "agent": ["claude"],
            "worktree": "/repo", "branch": "feat/elsewhere", "head": null,
            "intent": "fix the redirect", "scope": ["src/auth.rs"],
            "started_at": 100,
        })
        .to_string(),
    )
    .unwrap();

    let enter = || {
        Command::cargo_bin("toimija")
            .unwrap()
            .current_dir(temp.path())
            .env("TOIMIJA_SESSION", "100-1")
            .arg("enter")
            .assert()
            .success()
    };
    enter()
        .stdout(predicate::str::contains("## Session\n- id: 100-1\n"))
        .stdout(predicate::str::contains("- intent: fix the redirect\n"))
        .stdout(predicate::str::contains("- declared scope: src/auth.rs\n"))
        .stdout(predicate::str::contains(
            "## Session drift\n- branch: feat/elsewhere → ",
        ));
    assert!(!dir.join("current.md").exists());

    // Another session's id, or none, names no session.
    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .env("TOIMIJA_SESSION", "100-2")
        .arg("enter")
        .assert()
        .success()
        .stdout(predicate::str::contains("## Session").not());
}

/// `toimija <args>` in `dir`, outside any session: whether it succeeded, its
/// stdout and its stderr.
fn toimija_in(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let output = Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(dir)
        .env_remove("TOIMIJA_SESSION")
        .args(args)
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Fixture git's trimmed stdout in `dir`.
fn git_out(dir: &Path, args: &[&str]) -> String {
    let output = common::git_at(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// `toimija handover` leaves a note for the next agent on this work, the
/// branch checked out here: no session needed, kept in the clone's common
/// git dir, shown under "Last handover" in the packet, and replaced by the
/// next one.
#[test]
fn a_handover_is_shown_to_the_next_agent_on_entering() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    init_git_repo(repo);
    let toimija = |args: &[&str]| toimija_in(repo, args);
    let branch = git_out(repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let kept = repo
        .join(".git/.toimija/handovers")
        .join(format!("{branch}.json"));
    // Nothing to say is refused, and nothing is written.
    let (ok, _, stderr) = toimija(&["handover", "--next", "  "]);
    assert!(!ok);
    assert!(stderr.contains("say at least one thing"), "{stderr}");
    assert!(!repo.join(".git/.toimija").exists());

    let (ok, stdout, stderr) = toimija(&[
        "handover",
        "--unfinished",
        "the parser's error tests",
        "--next",
        "the lexer is done; start at src/parse.rs",
    ]);
    assert!(ok, "{stderr}");
    assert_eq!(
        stdout,
        format!(
            "Handover written for the next agent on {branch}: unfinished, for the next agent\n"
        )
    );
    // In the common git dir, never in the working tree.
    assert!(!repo.join(".toimija/handover.json").exists());
    let written: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&kept).unwrap()).unwrap();
    assert_eq!(written["head"], git_out(repo, &["rev-parse", "HEAD"]));
    assert_eq!(written["branch"], branch.as_str());
    assert!(written.get("session").is_none(), "{written}");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let written_at = written["written_at"].as_u64().unwrap();
    assert!(now.abs_diff(written_at) < 60);

    let shown = |text: &str| {
        text.contains("## Last handover\n- written: 20")
            && text.contains(&format!(" UTC on {branch} at "))
            && text.contains("- unfinished: the parser's error tests\n")
            && text.contains("- for the next agent: the lexer is done; start at src/parse.rs\n")
            && !text.contains("- surprised by:")
    };
    let (ok, entered, stderr) = toimija(&["enter"]);
    assert!(ok, "{stderr}");
    assert!(shown(&entered), "{entered}");
    // Early: before the workset contract and the Git state.
    assert!(entered.find("## Last handover") < entered.find("## Workset contract"));
    let (ok, json, stderr) = toimija(&["enter", "--json"]);
    assert!(ok, "{stderr}");
    let packet: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        packet["handover"]["next"],
        "the lexer is done; start at src/parse.rs"
    );

    // The next handover replaces it whole.
    let (ok, _, stderr) = toimija(&["handover", "--surprised", "builds go elsewhere"]);
    assert!(ok, "{stderr}");
    let (_, entered, _) = toimija(&["enter"]);
    assert!(
        entered.contains("- surprised by: builds go elsewhere\n")
            && !entered.contains("the parser's error tests"),
        "{entered}"
    );
}

/// A handover belongs to a work: each worktree sees its own branch's, a
/// worktree removed leaves its branch's behind, and the branch checked out
/// again shows it. The main working copy lists the works, newest first and
/// dated.
#[test]
fn a_handover_follows_its_work_across_worktrees() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let main = git_out(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let linked = root.join("linked");
    run_git(
        &repo,
        &["worktree", "add", "-q", "-b", "feat/parser", "../linked"],
    );
    let (ok, _, stderr) = toimija_in(&repo, &["handover", "--next", "main is where it was"]);
    assert!(ok, "{stderr}");
    // Written later, so newer.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let (ok, stdout, stderr) = toimija_in(&linked, &["handover", "--unfinished", "the parser"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("on feat/parser:"), "{stdout}");
    // Both are kept in the one common git dir, none in a working tree.
    assert!(
        repo.join(".git/.toimija/handovers/feat%2Fparser.json")
            .is_file()
    );
    assert!(!linked.join(".toimija").exists());

    let (_, in_linked, _) = toimija_in(&linked, &["enter"]);
    assert!(
        in_linked.contains("- unfinished: the parser\n"),
        "{in_linked}"
    );
    assert!(!in_linked.contains("main is where it was"), "{in_linked}");
    // Only the main working copy lists the works.
    assert!(!in_linked.contains("## Works\n"), "{in_linked}");

    let (_, in_main, _) = toimija_in(&repo, &["enter"]);
    assert!(
        in_main.contains("- for the next agent: main is where it was\n"),
        "{in_main}"
    );
    let works = &in_main[in_main.find("## Works\n").expect(&in_main)..];
    let parser = works
        .find("- work feat/parser\n  - handover, 20")
        .expect(works);
    let on_main = works
        .find(&format!("- work {main}\n  - handover, 20"))
        .expect(works);
    assert!(parser < on_main, "newest first: {works}");
    assert!(works.contains(" UTC: the parser\n"), "{works}");
    let (_, json, _) = toimija_in(&repo, &["enter", "--json"]);
    let packet: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(packet["works"][0]["branch"], "feat/parser");
    assert_eq!(packet["works"][0]["handover"]["first_line"], "the parser");
    assert!(packet["works"][0]["at"].as_u64().unwrap() > 0);
    assert!(packet.get("more_works").is_none(), "{packet:#}");

    // The worktree goes; the work's handover stays, and the branch checked
    // out anywhere shows it.
    run_git(&repo, &["worktree", "remove", "../linked"]);
    let (_, in_main, _) = toimija_in(&repo, &["enter"]);
    assert!(in_main.contains("- work feat/parser\n"), "{in_main}");
    run_git(&repo, &["switch", "-q", "feat/parser"]);
    let (_, switched, _) = toimija_in(&repo, &["enter"]);
    assert!(
        switched.contains("- unfinished: the parser\n"),
        "{switched}"
    );
    assert!(!switched.contains("main is where it was\n- "), "{switched}");
}

/// A handover outlives its branch: after the branch is deleted the note is
/// kept, and the works say the branch is gone rather than list it as if it
/// were still there. A branch git keeps packed, or checked out with no
/// commit yet, is not gone.
#[test]
fn a_handover_whose_branch_was_deleted_says_so() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().canonicalize().unwrap().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let main = git_out(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    for (branch, note) in [("feat/gone", "half done"), ("feat/kept", "still going")] {
        run_git(&repo, &["switch", "-q", "-c", branch]);
        let (ok, _, stderr) = toimija_in(&repo, &["handover", "--next", note]);
        assert!(ok, "{stderr}");
        run_git(&repo, &["switch", "-q", &main]);
    }
    run_git(&repo, &["branch", "-q", "-D", "feat/gone"]);
    // Packed: no loose ref file, still a branch.
    run_git(&repo, &["pack-refs", "--all"]);
    assert!(!repo.join(".git/refs/heads/feat/kept").exists());

    let (_, packet, _) = toimija_in(&repo, &["enter"]);
    let works = &packet[packet.find("## Works\n").expect(&packet)..];
    assert!(
        works.contains("- work feat/gone (branch deleted; its handover is kept)\n  - handover, 20"),
        "{works}"
    );
    assert!(
        works.contains("- work feat/kept\n  - handover, 20"),
        "{works}"
    );
    let (_, json, _) = toimija_in(&repo, &["enter", "--json"]);
    let packet: serde_json::Value = serde_json::from_str(&json).unwrap();
    let work = |name: &str| {
        packet["works"]
            .as_array()
            .unwrap()
            .iter()
            .find(|work| work["branch"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("{name} in {packet:#}"))
    };
    assert_eq!(work("feat/gone")["branch_deleted"], true);
    assert_eq!(work("feat/gone")["handover"]["first_line"], "half done");
    assert!(work("feat/kept").get("branch_deleted").is_none());
}

/// Where sykli's pre-push hook is installed in the clone, a push to the
/// default branch needs a review as well as the gate: the validation plan
/// names `sykli review` as the step after it, in every worktree. Without
/// that hook, or with another pre-push hook, it names none.
#[test]
fn the_plan_names_sykli_review_where_sykli_s_pre_push_hook_asks_for_one() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    fs::write(
        repo.join("sykli.json"),
        r#"{"schema": "sykli-contract.v1", "tasks": [{"name": "test", "run": "true", "inputs": []}]}"#,
    )
    .unwrap();
    run_git(&repo, &["add", "sykli.json"]);
    run_git(&repo, &["commit", "-q", "-m", "gate"]);
    run_git(
        &repo,
        &["worktree", "add", "-q", "-b", "feat/x", "../linked"],
    );
    // A home of its own: the person's git configuration may send git to
    // other hooks.
    let home = tempfile::tempdir().unwrap();
    let enter = |dir: &Path, args: &[&str]| {
        let output = Command::cargo_bin("toimija")
            .unwrap()
            .current_dir(dir)
            .env_remove("TOIMIJA_SESSION")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let review = |dir: &Path| {
        let text = enter(dir, &["enter"]);
        assert!(text.contains("### Gate (sykli.json)\n"), "{text}");
        let packet: serde_json::Value =
            serde_json::from_str(&enter(dir, &["enter", "--json"])).unwrap();
        (text, packet["validation_plan"]["gate"]["review"].clone())
    };
    let named = "- then: sykli review (sykli's pre-push hook refuses a push to the default branch without a review that is not blocking)\n";

    let (text, field) = review(&repo);
    assert!(!text.contains("sykli review"), "{text}");
    assert!(field.is_null(), "{field}");

    let hook = repo.join(".git/hooks/pre-push");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\nexit 0\n").unwrap();
    let (text, field) = review(&repo);
    assert!(!text.contains("sykli review"), "{text}");
    assert!(field.is_null(), "{field}");

    fs::write(
        &hook,
        "#!/bin/sh\n# Installed by `sykli hook install`; the check lives in sykli.\nexec sykli hook pre-push \"$@\"\n",
    )
    .unwrap();
    // Installed, a hook is executable: git runs no other.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    for dir in [&repo, &root.join("linked")] {
        let (text, field) = review(dir);
        let gate = &text[text.find("### Gate (sykli.json)\n").unwrap()..];
        assert!(gate.contains(named), "{text}");
        assert_eq!(field, "sykli review");
    }

    // The hooks git runs are where git says: core.hooksPath, however it is
    // set, even through an included file, sends it elsewhere.
    let elsewhere = root.join("other-hooks");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(
        root.join("included.config"),
        format!("[core]\n\thooksPath = {}\n", elsewhere.display()),
    )
    .unwrap();
    run_git(
        &repo,
        &[
            "config",
            "include.path",
            root.join("included.config").to_str().unwrap(),
        ],
    );
    let (text, field) = review(&repo);
    assert!(!text.contains("sykli review"), "{text}");
    assert!(field.is_null(), "{field}");
    // And where that folder holds sykli's hook, it is the one git runs.
    fs::copy(&hook, elsewhere.join("pre-push")).unwrap();
    let (text, field) = review(&repo);
    assert!(text.contains(named), "{text}");
    assert_eq!(field, "sykli review");
}

/// A detached HEAD is no work: a handover there is refused and nothing is
/// written. A branch with no commit yet is a work.
#[test]
fn a_handover_needs_a_branch() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    init_git_repo(repo);
    run_git(repo, &["checkout", "-q", "--detach", "HEAD"]);
    let (ok, _, stderr) = toimija_in(repo, &["handover", "--next", "lost"]);
    assert!(!ok);
    assert!(stderr.contains("HEAD is detached"), "{stderr}");
    assert!(!repo.join(".git/.toimija").exists());

    let unborn = tempfile::tempdir().unwrap();
    run_git(unborn.path(), &["init", "-q", "-b", "first"]);
    let (ok, stdout, stderr) = toimija_in(unborn.path(), &["handover", "--next", "start here"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("on first:"), "{stdout}");
    assert!(
        unborn
            .path()
            .join(".git/.toimija/handovers/first.json")
            .is_file()
    );
}

/// No handover here: the packet has no such section.
#[test]
fn a_packet_without_a_handover_has_no_section_for_it() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    init_git_repo(temp.path());
    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .arg("enter")
        .assert()
        .success()
        .stdout(predicate::str::contains("## Last handover").not());
}

/// A tag with the branch's name makes Git abbreviate the branch to
/// `heads/<name>`: the handover is still kept under the branch's own name,
/// the one the packet reads.
#[test]
fn a_handover_is_kept_under_the_branch_name_a_tag_shares() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    init_git_repo(repo);
    run_git(repo, &["switch", "-q", "-c", "topic"]);
    run_git(repo, &["tag", "topic"]);
    let (ok, stdout, stderr) = toimija_in(repo, &["handover", "--next", "tagged"]);
    assert!(ok, "{stderr}");
    assert_eq!(
        stdout,
        "Handover written for the next agent on topic: for the next agent\n"
    );
    assert!(repo.join(".git/.toimija/handovers/topic.json").is_file());
    let (_, entered, _) = toimija_in(repo, &["enter"]);
    assert!(
        entered.contains("- for the next agent: tagged\n"),
        "{entered}"
    );
}
