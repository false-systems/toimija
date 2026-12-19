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
    // Named, not the machine's default: the runner's `init.defaultBranch`
    // may be `master` where this suite writes `main`.
    run_git(path, &["init", "-b", "main"]);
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
            "name": "salmon", "role": "reviewer",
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
        .stdout(predicate::str::contains(
            "## Session\n- id: 100-1\n- name: salmon\n- role: reviewer\n",
        ))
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

#[test]
fn advisory_reminder_checks_the_exact_handover_and_never_accepts_a_lesson() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    init_git_repo(repo);
    let first = git_out(repo, &["rev-parse", "HEAD"]);
    let remind = |head: &str| {
        let (ok, out, err) = toimija_in(repo, &["hook", "remind", "main", head]);
        assert!(ok, "{err}");
        out
    };
    let missing = remind(&first);
    assert!(
        missing.contains("toimija handover") && missing.contains("ohjaa propose"),
        "{missing}"
    );
    assert!(toimija_in(repo, &["handover", "--next", "continue"]).0);
    let (ok, out, err) = toimija_in(repo, &["hook", "remind", "--", "HEAD", &first]);
    assert!(ok && !out.contains("toimija handover"), "{out} {err}");
    assert!(!remind(&first).contains("toimija handover"));
    run_git(repo, &["commit", "--allow-empty", "-m", "next"]);
    assert!(remind(&git_out(repo, &["rev-parse", "HEAD"])).contains("toimija handover"));
    assert!(!remind(&first).contains("toimija handover"));
}

#[test]
fn reinstall_only_upgrades_the_exact_original_checkout_hook() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    init_git_repo(repo);
    let path = repo.join(".git/hooks/post-checkout");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let old = "#!/bin/sh\n# Installed by `toimija hook install`: surface what needs a human on checkout.\ntoimija pending || true\n";
    let install = || toimija_in(repo, &["hook", "install"]);
    let custom = format!("{old}echo mine\n");
    fs::write(&path, &custom).unwrap();
    let refused = std::process::Command::new(env!("CARGO_BIN_EXE_toimija"))
        .current_dir(repo)
        .args(["hook", "install"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(3));
    assert_eq!(fs::read_to_string(&path).unwrap(), custom);
    fs::write(&path, old).unwrap();
    let (ok, _, err) = install();
    assert!(ok, "{err}");
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("pending --quick")
    );
    assert!(install().0);
}

#[cfg(unix)]
#[test]
fn quick_pending_reports_partial_without_starting_vessa() {
    use std::os::unix::fs::PermissionsExt;
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    init_git_repo(repo);
    let marker = repo.join("invoked");
    let tool = repo.join("vessa");
    fs::write(&tool, "#!/bin/sh\n: > invoked\n").unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    // Keep the other tools out of the user's real state as well.
    for name in ["ohjaa", "sykli"] {
        std::os::unix::fs::symlink("/usr/bin/false", repo.join(name)).unwrap();
    }
    let old = std::env::var_os("PATH").unwrap();
    let path =
        std::env::join_paths(std::iter::once(repo.to_owned()).chain(std::env::split_paths(&old)))
            .unwrap();
    let pending = |args: &[&str]| {
        Command::cargo_bin("toimija")
            .unwrap()
            .current_dir(repo)
            .env("PATH", &path)
            .args(["pending", "--json"])
            .args(args)
            .assert()
            .code(4)
    };
    pending(&["--quick"]).stdout(predicate::str::contains("vessa: trace skipped"));
    assert!(!marker.exists());
    pending(&[]);
    assert!(marker.exists());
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

#[test]
fn leon_reports_json_usage_without_polluting_stdout() {
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_toimija"))
            .args(args)
            .output()
            .unwrap()
    };
    let out = run(&["not-a-command", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let error: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["code"], 2);
    assert_eq!(error["message"], "wrong usage");
    assert!(error["cause"].as_str().unwrap().contains("not-a-command"));
    assert_eq!(error.as_object().unwrap().len(), 3);
    let wrapped = run(&["run", "--intent", "--name", "agent", "--json"]);
    assert!(!wrapped.status.success());
    assert!(String::from_utf8_lossy(&wrapped.stderr).starts_with("error:"));
    let help = run(&["--help"]);
    assert!(
        String::from_utf8(help.stdout).unwrap().contains(
            "Exit codes: 0 done; 1 failed; 2 wrong usage; 3 refused; 4 partial; 75 busy."
        )
    );
}

/// A branch whose commits the default branch already has says so, before the
/// works: there is no work on it to continue. A branch it does not have is
/// not claimed either way.
#[test]
fn entering_a_branch_already_in_main_says_so() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    init_git_repo(repo);
    // A branch main already contains, as a fast-forward merge leaves it.
    run_git(repo, &["switch", "-c", "fix/landed"]);
    fs::write(repo.join("landed.txt"), "done\n").unwrap();
    run_git(repo, &["add", "landed.txt"]);
    run_git(repo, &["commit", "-m", "landed"]);
    run_git(repo, &["switch", "main"]);
    run_git(repo, &["merge", "--ff-only", "fix/landed"]);
    run_git(repo, &["switch", "fix/landed"]);

    let (ok, text, stderr) = toimija_in(repo, &["enter"]);
    assert!(ok, "{stderr}");
    assert!(
        text.contains("## Branch state\n- already in main at "),
        "{text}"
    );
    assert!(
        text.contains(
            ": the branch adds no commits of its own. No committed work is here to continue.\n"
        ),
        "{text}"
    );
    assert!(
        text.find("## Branch state").unwrap() < text.find("## Workset contract").unwrap(),
        "{text}"
    );

    let (_, json, stderr) = toimija_in(repo, &["enter", "--json"]);
    assert!(stderr.is_empty(), "{stderr}");
    let packet: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(packet["in_base"]["base"], "main");
    assert_eq!(
        packet["in_base"]["tip"],
        git_out(repo, &["rev-parse", "HEAD"])
    );

    // Uncommitted work on an in-base branch is still work: the packet says
    // what is here instead of sending the reader away.
    fs::write(repo.join("uncommitted.txt"), "still to commit\n").unwrap();
    let (ok, text, stderr) = toimija_in(repo, &["enter"]);
    assert!(ok, "{stderr}");
    assert!(
        text.contains("This worktree has uncommitted changes."),
        "{text}"
    );
    fs::remove_file(repo.join("uncommitted.txt")).unwrap();

    // A branch main does not contain is not claimed.
    run_git(repo, &["switch", "-c", "fix/open"]);
    fs::write(repo.join("open.txt"), "open\n").unwrap();
    run_git(repo, &["add", "open.txt"]);
    run_git(repo, &["commit", "-m", "open"]);
    let (ok, text, stderr) = toimija_in(repo, &["enter"]);
    assert!(ok, "{stderr}");
    assert!(!text.contains("## Branch state"), "{text}");
}

/// A reftable clone keeps no ref files to read, so the branch state falls
/// back to the full ref the Git section already found.
#[test]
fn a_reftable_clone_still_says_when_the_branch_is_in_base() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    let init = common::git_at(repo)
        .args(["init", "-q", "-b", "main", "--ref-format=reftable"])
        .output()
        .unwrap();
    if !init.status.success() {
        eprintln!("skipping: this git has no reftable support");
        return;
    }
    run_git(repo, &["config", "user.email", "toimija@example.invalid"]);
    run_git(repo, &["config", "user.name", "Toimija Test"]);
    fs::write(repo.join("README.md"), "# Demo\n").unwrap();
    run_git(repo, &["add", "README.md"]);
    run_git(repo, &["commit", "-m", "initial"]);
    run_git(repo, &["switch", "-c", "fix/landed"]);
    fs::write(repo.join("landed.txt"), "done\n").unwrap();
    run_git(repo, &["add", "landed.txt"]);
    run_git(repo, &["commit", "-m", "landed"]);
    run_git(repo, &["switch", "main"]);
    run_git(repo, &["merge", "--ff-only", "fix/landed"]);
    run_git(repo, &["switch", "fix/landed"]);

    let (ok, text, stderr) = toimija_in(repo, &["enter"]);
    assert!(ok, "{stderr}");
    assert!(
        text.contains("## Branch state\n- already in main at "),
        "{text}"
    );
    assert!(
        text.contains("the branch adds no commits of its own"),
        "{text}"
    );
}

/// A tag called `main` is not the default branch; where the ref files cannot
/// say (a reftable clone), the branch probe must still find `master`.
#[test]
fn a_tag_called_main_is_not_the_default_branch() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    let init = common::git_at(repo)
        .args(["init", "-q", "-b", "master", "--ref-format=reftable"])
        .output()
        .unwrap();
    if !init.status.success() {
        eprintln!("skipping: this git has no reftable support");
        return;
    }
    run_git(repo, &["config", "user.email", "toimija@example.invalid"]);
    run_git(repo, &["config", "user.name", "Toimija Test"]);
    fs::write(repo.join("README.md"), "# Demo\n").unwrap();
    run_git(repo, &["add", "README.md"]);
    run_git(repo, &["commit", "-m", "initial"]);
    run_git(repo, &["tag", "main"]);

    let (ok, json, stderr) = toimija_in(repo, &["enter", "--json"]);
    assert!(ok, "{stderr}");
    let packet: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(packet["git"]["base"], "master", "{packet:#}");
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

/// Where sykli is the repository's gate (its `sykli.json` is there), the
/// validation plan names `sykli review` as the step after `sykli run`, in
/// every worktree, saying no more than that sykli's pre-push hook needs it
/// where it is installed. No hook file is read for it: whatever hooks the
/// clone has, the step is the same. Without a declared gate there is none.
#[test]
fn the_plan_names_sykli_review_after_a_declared_sykli_gate() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    run_git(
        &repo,
        &["worktree", "add", "-q", "-b", "feat/x", "../linked"],
    );
    let named = "- then: sykli review (sykli's pre-push hook needs it where installed)\n";
    let packet = |dir: &Path| {
        let (ok, text, stderr) = toimija_in(dir, &["enter"]);
        assert!(ok, "{stderr}");
        let (_, json, _) = toimija_in(dir, &["enter", "--json"]);
        let packet: serde_json::Value = serde_json::from_str(&json).unwrap();
        (text, packet["validation_plan"]["gate"].clone())
    };

    // No gate declared: no review step either.
    let (text, gate) = packet(&repo);
    assert!(!text.contains("sykli review"), "{text}");
    assert!(gate.is_null(), "{gate}");

    fs::write(
        repo.join("sykli.json"),
        r#"{"schema": "sykli-contract.v1", "tasks": [{"name": "test", "run": "true", "inputs": []}]}"#,
    )
    .unwrap();
    fs::copy(repo.join("sykli.json"), root.join("linked/sykli.json")).unwrap();
    // Whatever pre-push hook the clone has, or none, the step is the same.
    let hook = repo.join(".git/hooks/pre-push");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    for hook_text in [None, Some("#!/bin/sh\nexit 0\n")] {
        match hook_text {
            Some(text) => fs::write(&hook, text).unwrap(),
            None => {
                let _ = fs::remove_file(&hook);
            }
        }
        for dir in [&repo, &root.join("linked")] {
            let (text, gate) = packet(dir);
            let at = text.find("### Gate (sykli.json)\n").expect(&text);
            assert!(text[at..].contains(named), "{text}");
            assert_eq!(gate["review"], "sykli review", "{gate}");
        }
    }

    // A gate turned off in repo.yaml names no step after it.
    fs::create_dir_all(repo.join(".toimija")).unwrap();
    fs::write(
        repo.join(".toimija/repo.yaml"),
        "repo:\n  name: demo\n  role: a demo\nvalidation:\n  gate: false\n",
    )
    .unwrap();
    let (text, gate) = packet(&repo);
    assert!(!text.contains("sykli review"), "{text}");
    assert!(gate.is_null(), "{gate}");
}

/// The landing workflow `sykli.json` declares (`land`) is read from the file
/// with the task names, and the plan says what a push needs after the proof:
/// the review unless `review` is off, and a person's `sykli approve` where
/// the change touches a `person` path. Which of the paths this working copy
/// and its branch change wait for a person is said where every change is
/// known, a rename by both its paths, nothing filtered out; where not all
/// are known it is unknown; and a `land` sykli would refuse is said to be
/// unreadable, never read as no person paths.
#[test]
fn the_plan_says_what_a_push_needs_as_the_contract_declares_it() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().canonicalize().unwrap();
    init_git_repo(&repo);
    let contract = |land: &str| {
        format!(
            r#"{{"schema": "sykli-contract.v1", "tasks": [{{"name": "test", "run": "true", "inputs": []}}], "land": {land}}}"#
        )
    };
    fs::write(
        repo.join("sykli.json"),
        contract(r#"{"person": ["AGENTS.md", ".github/**", "src/*.rs"]}"#),
    )
    .unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/old.rs"), "pub fn old() {}\n").unwrap();
    // Configured as do-not-scan, and still a path that waits for a person.
    fs::create_dir_all(repo.join(".toimija")).unwrap();
    fs::write(
        repo.join(".toimija/repo.yaml"),
        "repo:\n  name: demo\n  role: a demo\ncontext:\n  safe_to_ignore:\n    - .github\n",
    )
    .unwrap();
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "-q", "-m", "contract"]);
    let packet = |dir: &Path| {
        let (ok, text, stderr) = toimija_in(dir, &["enter"]);
        assert!(ok, "{stderr}");
        let (_, json, _) = toimija_in(dir, &["enter", "--json"]);
        let packet: serde_json::Value = serde_json::from_str(&json).unwrap();
        (text, packet["validation_plan"]["gate"]["land"].clone())
    };
    let review = "- then: sykli review (sykli's pre-push hook needs it where installed)\n";
    let person = "- then: a person's `sykli approve \"<why>\"` where the change touches: AGENTS.md, .github/**, src/*.rs\n";

    // No base to measure the branch against (no remote, no main): the
    // branch's changes are not known, so neither is what waits for a person.
    run_git(&repo, &["branch", "-m", "trunk"]);
    let (text, land) = packet(&repo);
    assert!(text.contains(review), "{text}");
    assert!(text.contains(person), "{text}");
    assert!(
        text.contains("- waits for a person: unknown (see Notes)\n"),
        "{text}"
    );
    assert!(land["touched"].is_null(), "{land}");

    run_git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    run_git(&repo, &["checkout", "-q", "-b", "feat/x"]);
    let (text, land) = packet(&repo);
    assert!(
        text.contains("- waits for a person: none of the paths changed here\n"),
        "{text}"
    );
    assert_eq!(land["touched"], serde_json::json!([]), "{land}");

    fs::write(repo.join("AGENTS.md"), "# Agents\n").unwrap();
    fs::create_dir_all(repo.join("lib")).unwrap();
    run_git(&repo, &["mv", "src/old.rs", "lib/new.rs"]);
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "-q", "-m", "work"]);
    fs::write(repo.join("README.md"), "# Demo, changed\n").unwrap();
    fs::create_dir_all(repo.join(".github/workflows")).unwrap();
    fs::write(repo.join(".github/workflows/ci.yml"), "on: push\n").unwrap();
    let (text, land) = packet(&repo);
    assert!(text.contains(review), "{text}");
    assert!(!text.contains("--changed="), "{text}");
    assert!(text.contains("use the full gate"), "{text}");
    assert!(
        text.contains("- waits for a person: .github/workflows/ci.yml, AGENTS.md, src/old.rs\n"),
        "{text}"
    );
    assert_eq!(
        land,
        serde_json::json!({
            "declared": true,
            "review": "required",
            "person": ["AGENTS.md", ".github/**", "src/*.rs"],
            "touched": [".github/workflows/ci.yml", "AGENTS.md", "src/old.rs"],
        })
    );

    // A review turned off is no review step.
    fs::write(
        repo.join("sykli.json"),
        contract(r#"{"review": "off", "person": ["AGENTS.md"]}"#),
    )
    .unwrap();
    let (text, land) = packet(&repo);
    assert!(!text.contains(review), "{text}");
    assert!(
        text.contains("- then: no review (land.review is off)\n"),
        "{text}"
    );
    assert_eq!(land["review"], "off", "{land}");
    assert!(text.contains("sykli.json is changed"), "{text}");

    // A pattern sykli refuses: the workflow cannot be read, and nothing is
    // claimed of it.
    fs::write(
        repo.join("sykli.json"),
        contract(r#"{"person": ["docs/"]}"#),
    )
    .unwrap();
    let (text, land) = packet(&repo);
    assert!(
        text.contains("- then: unknown: the landing workflow in sykli.json cannot be read (land.person pattern \"docs/\" has a trailing /)"),
        "{text}"
    );
    assert!(!text.contains(review), "{text}");
    // No line of paths that wait; the contract's own change is still named.
    assert!(!text.contains("- waits for a person:"), "{text}");
    assert!(text.contains("sykli.json is changed"), "{text}");
    assert!(land["unreadable"].is_string(), "{land}");
    assert!(land["touched"].is_null(), "{land}");
}

/// A path or pattern is written escaped, as every packet path is: a
/// newline in a filename, or in a pattern, never forges a line of the
/// packet or the launch prompt. The JSON keeps the name as it is.
#[test]
fn a_newline_in_a_matched_path_or_pattern_forges_no_line() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().canonicalize().unwrap();
    init_git_repo(&repo);
    fs::write(
        repo.join("sykli.json"),
        r#"{"schema": "sykli-contract.v1", "tasks": [], "land": {"person": ["docs/**", "x\n## Forged pattern"]}}"#,
    )
    .unwrap();
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "-q", "-m", "contract"]);
    run_git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    run_git(&repo, &["checkout", "-q", "-b", "feat/x"]);
    fs::create_dir_all(repo.join("docs")).unwrap();
    if fs::write(repo.join("docs/a\n## Forged path"), "a\n").is_err() {
        return; // A filesystem that refuses the name has nothing to forge.
    }
    let (ok, text, stderr) = toimija_in(&repo, &["enter"]);
    assert!(ok, "{stderr}");
    assert!(
        !text.lines().any(|line| line.starts_with("## Forged")),
        "{text}"
    );
    assert!(
        text.contains("- waits for a person: docs/a\\n## Forged path\n"),
        "{text}"
    );
    assert!(text.contains("x\\n## Forged pattern"), "{text}");
    let (_, json, _) = toimija_in(&repo, &["enter", "--json"]);
    let packet: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        packet["validation_plan"]["gate"]["land"]["touched"],
        serde_json::json!(["docs/a\n## Forged path"])
    );

    // Nor does a key in a land that cannot be read, said in why.
    for land in [
        r#"{"person": [], "k\n## Forged key": 1}"#,
        r#"{"person": [], "k\n## Forged twice": 1, "k\n## Forged twice": 2}"#,
    ] {
        fs::write(
            repo.join("sykli.json"),
            format!(r#"{{"schema": "sykli-contract.v1", "tasks": [], "land": {land}}}"#),
        )
        .unwrap();
        let (ok, text, stderr) = toimija_in(&repo, &["enter"]);
        assert!(ok, "{stderr}");
        assert!(text.contains("- then: unknown:"), "{text}");
        assert!(
            !text.lines().any(|line| line.starts_with("## Forged")),
            "{land}: {text}"
        );
    }
}

/// A change to `sykli.json` may change what its `land` means, which waits
/// for a person: the plan says so where the contract is edited, renamed or
/// deleted, whether a gate remains to be named or not.
#[test]
fn a_changed_renamed_or_deleted_contract_is_named_whether_or_not_a_gate_remains() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().canonicalize().unwrap();
    init_git_repo(&repo);
    fs::write(
        repo.join("sykli.json"),
        r#"{"schema": "sykli-contract.v1", "tasks": [], "land": {"person": ["AGENTS.md"]}}"#,
    )
    .unwrap();
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "-q", "-m", "contract"]);
    run_git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    run_git(&repo, &["checkout", "-q", "-b", "feat/x"]);
    let named = |repo: &Path| {
        let (ok, text, stderr) = toimija_in(repo, &["enter"]);
        assert!(ok, "{stderr}");
        let (_, json, _) = toimija_in(repo, &["enter", "--json"]);
        let packet: serde_json::Value = serde_json::from_str(&json).unwrap();
        let notes = packet["validation_plan"]["notes"].to_string();
        (
            text.contains("sykli.json is changed") && notes.contains("sykli.json is changed"),
            packet["validation_plan"]["gate"].is_null(),
            text,
        )
    };
    let (said, _, text) = named(&repo);
    assert!(!said, "nothing changed yet: {text}");

    // Deleted: no gate is named, and the change is.
    fs::remove_file(repo.join("sykli.json")).unwrap();
    let (said, no_gate, text) = named(&repo);
    assert!(no_gate, "{text}");
    assert!(said, "{text}");

    // Renamed away, and committed: still the contract's change.
    run_git(&repo, &["checkout", "--", "sykli.json"]);
    run_git(&repo, &["mv", "sykli.json", "old-sykli.json"]);
    run_git(&repo, &["commit", "-q", "-m", "move the contract"]);
    let (said, no_gate, text) = named(&repo);
    assert!(no_gate, "{text}");
    assert!(said, "{text}");

    // Edited, with the gate turned off in repo.yaml.
    run_git(&repo, &["mv", "old-sykli.json", "sykli.json"]);
    run_git(&repo, &["commit", "-q", "-m", "back"]);
    fs::write(
        repo.join("sykli.json"),
        r#"{"schema": "sykli-contract.v1", "tasks": [], "land": {"review": "off"}}"#,
    )
    .unwrap();
    fs::create_dir_all(repo.join(".toimija")).unwrap();
    fs::write(
        repo.join(".toimija/repo.yaml"),
        "repo:\n  name: demo\n  role: a demo\nvalidation:\n  gate: false\n",
    )
    .unwrap();
    let (said, no_gate, text) = named(&repo);
    assert!(no_gate, "{text}");
    assert!(said, "{text}");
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
