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

/// WP-00 finding T1 (desired behavior — expected red on current code), the
/// packet boundary (src/render.rs session block, which renders intent,
/// scope, name and role raw): a session marker whose declared text carries a
/// newline and a terminal escape is rendered raw into the packet, forging
/// lines and emitting raw ESC. The allowed outcomes are explicit (see
/// common::assert_hostile_outcome): exit 0 or 4 with the hostile words
/// visible in escaped form and the `## Session` section still present, or a
/// documented refusal/partial exit whose error names the session or marker.
/// The exit code and the section retention are asserted; silent dropping,
/// stripping, joining or section removal is not allowed.
#[test]
fn hostile_session_text_cannot_forge_the_enter_packet() {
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
            "worktree": "/repo", "branch": "main", "head": null,
            "intent": "legit first line\nFORGED INTENT\x1b[31m",
            "scope": ["scope-one\nFORGED SCOPE\x1b[32m"],
            "name": "salmon\nFORGED NAME\x1b[33m",
            "role": "reviewer\nFORGED ROLE\x1b[34m",
            "started_at": 100,
        })
        .to_string(),
    )
    .unwrap();

    let output = Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(temp.path())
        .env("TOIMIJA_SESSION", "100-1")
        .env("TOIMIJA_STATE_DIR", temp.path().join("test-state"))
        .arg("enter")
        .output()
        .unwrap();
    common::assert_hostile_outcome(
        &output,
        &[
            "FORGED INTENT",
            "FORGED SCOPE",
            "FORGED NAME",
            "FORGED ROLE",
        ],
        "## Session",
        &[
            "100-1", "session", "marker", "intent", "scope", "name", "role",
        ],
    );
}

/// WP-00 finding T1 (desired behavior — expected red on current code), the
/// handover boundary (src/render.rs `write_handover`): handover text with a
/// newline and a terminal escape is accepted (exit 0) and rendered raw into
/// the packet's Last handover section. The declaration is judged first
/// (accepted with safe streams, or refused with a documented code and an
/// error naming the field); the read-back packet must then carry the text
/// visibly escaped with `## Last handover` still present, or refuse at read
/// time with a gap naming the handover. Silent dropping, stripping or
/// section removal is not allowed.
#[test]
fn hostile_handover_text_cannot_forge_the_enter_packet() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    init_git_repo(repo);
    let markers = ["FORGED HANDOVER"];
    let declared = Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(repo)
        .env("TOIMIJA_STATE_DIR", repo.join("test-state"))
        .env_remove("TOIMIJA_SESSION")
        .args([
            "handover",
            "--next",
            "legit next step\nFORGED HANDOVER\x1b[31m",
        ])
        .output()
        .unwrap();
    let outcome = common::assert_declaration_outcome(
        &declared,
        &markers,
        &[
            "handover",
            "next",
            "unfinished",
            "surprised",
            "line",
            "field",
        ],
    );

    let output = Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(repo)
        .env("TOIMIJA_STATE_DIR", repo.join("test-state"))
        .env_remove("TOIMIJA_SESSION")
        .arg("enter")
        .output()
        .unwrap();
    match outcome {
        // Refused at write: nothing hostile was stored, so the packet just
        // has to stay safe.
        common::HostileOutcome::Refused => common::assert_safe_output(&output, &markers),
        // Accepted: the Last handover section must carry the text visibly
        // escaped, or the read must refuse with a gap naming the handover.
        common::HostileOutcome::Emitted => {
            common::assert_hostile_outcome(
                &output,
                &markers,
                "## Last handover",
                &["handover", "100-1", "marker", "line", "field"],
            );
        }
    }
}

/// `toimija enter` in a folder outside any repository, hermetic: git is
/// kept from discovering an ambient repository above `ceiling` (which must
/// be canonical and hold `cwd`), the redirecting Git environment is
/// scrubbed, and HOME, XDG_CONFIG_HOME, XDG_STATE_HOME and the Toimija state
/// directory are isolated fixture directories under `ceiling`, so the test
/// cannot read the developer's real global Git config or real session state.
/// The fixture directories are created here; a test that needs a state-dir
/// session marker writes it under `ceiling/state/.toimija/sessions/`.
fn enter_outside_any_repo(ceiling: &Path, cwd: &Path) -> std::process::Output {
    for dir in ["home", "config", "xdg-state", "state"] {
        fs::create_dir_all(ceiling.join(dir)).unwrap();
    }
    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(cwd)
        .env("HOME", ceiling.join("home"))
        .env("XDG_CONFIG_HOME", ceiling.join("config"))
        .env("XDG_STATE_HOME", ceiling.join("xdg-state"))
        .env("GIT_CEILING_DIRECTORIES", ceiling)
        .env("TOIMIJA_STATE_DIR", ceiling.join("state"))
        .env_remove("GIT_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_PREFIX")
        .env_remove("TOIMIJA_SESSION")
        .env_remove("TOIMIJA_RUN")
        .arg("enter")
        .output()
        .unwrap()
}

/// WP-00 finding T2 (desired behavior — expected red on current code):
/// `workspace::load` reads `.toimija/workspace.yaml` with
/// `fs::read_to_string` (src/workspace.rs), following symlinks and with no
/// size bound, so a linked workspace file contributes content from outside
/// the folder to the workspace packet `enter` prints (exit 0, the target's
/// role in the output). A linked config must become an explicit gap or a
/// nonzero exit and never contribute target content; the bounded read at
/// src/workspace/relationships.rs is the reference pattern. Legitimate
/// workspace files staying readable is pinned by the tests/cli_workspace.rs
/// suite.
#[cfg(unix)]
#[test]
fn a_symlinked_workspace_yaml_is_an_explicit_gap_and_contributes_nothing() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let ceiling = temp.path().canonicalize().unwrap();
    let root = ceiling.join("ws");
    let outside = ceiling.join("outside");
    fs::create_dir_all(root.join(".toimija")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(
        outside.join("workspace.yaml"),
        "role: SYMLINKED-WORKSPACE-ROLE\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        outside.join("workspace.yaml"),
        root.join(".toimija/workspace.yaml"),
    )
    .unwrap();

    let output = enter_outside_any_repo(&ceiling, &root);
    common::assert_config_read_is_an_explicit_gap(
        &output,
        "SYMLINKED-WORKSPACE-ROLE",
        "workspace.yaml",
        Some("## Workspace"),
    );
}

/// WP-00 finding T2 (desired behavior — expected red on current code): an
/// oversize regular `.toimija/workspace.yaml` (the evidence file was
/// 2,100,252 bytes, past the 1 MiB read limit) is read whole, so its content
/// contributes to the workspace packet (exit 0, `LARGE-WORKSPACE-ROLE` in
/// the output). An oversize config must become an explicit gap or a nonzero
/// exit and never contribute content.
#[test]
fn an_oversize_workspace_yaml_is_an_explicit_gap_and_contributes_nothing() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let ceiling = temp.path().canonicalize().unwrap();
    let root = ceiling.join("ws");
    fs::create_dir_all(root.join(".toimija")).unwrap();
    fs::write(
        root.join(".toimija/workspace.yaml"),
        common::padded_yaml("role: LARGE-WORKSPACE-ROLE\n", 2_100_252),
    )
    .unwrap();

    let output = enter_outside_any_repo(&ceiling, &root);
    common::assert_config_read_is_an_explicit_gap(
        &output,
        "LARGE-WORKSPACE-ROLE",
        "workspace.yaml",
        Some("## Workspace"),
    );
}

/// WP-00 finding T1 (desired behavior — expected red on current code), the
/// workspace-packet boundary (src/workspace.rs `render_markdown` renders the
/// workspace `- role:` line raw, with no escaping): a legitimate, regular
/// `workspace.yaml` whose `role:` carries a newline and a terminal escape is
/// printed raw, forging lines and emitting raw ESC. Both streams and the
/// exit code are judged, and the `## Workspace` section must remain present
/// with the role visibly escaped — or the read must refuse with a documented
/// code and a gap naming the workspace file. Silent stripping, truncation or
/// section removal is not allowed.
#[test]
fn hostile_workspace_role_cannot_forge_the_workspace_packet() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let ceiling = temp.path().canonicalize().unwrap();
    let root = ceiling.join("ws");
    fs::create_dir_all(root.join(".toimija")).unwrap();
    // A YAML double-quoted scalar, so the newline and the escape decode into
    // the role string and reach the renderer: a raw control byte in the file
    // would be refused at parse time and never exercise this boundary.
    fs::write(
        root.join(".toimija/workspace.yaml"),
        "role: \"legit first line\\nFORGED WSROLE\\x1b[31m\"\n",
    )
    .unwrap();

    let output = enter_outside_any_repo(&ceiling, &root);
    common::assert_hostile_outcome(
        &output,
        &["FORGED WSROLE"],
        "## Workspace",
        &["workspace.yaml", "role", "workspace", "line"],
    );
}

/// WP-00 finding T1 (desired behavior — expected red on current code), the
/// workspace-packet session boundary (src/workspace.rs `render_markdown`
/// renders a folder session's intent through `brief`, which keeps the first
/// line raw and silently drops the rest): a hand-written state-dir marker
/// whose intent carries a raw escape on its first line and a forged second
/// line reaches the packet's `## Sessions in this folder` section. Today the
/// escape is emitted raw and the forged line is silently truncated away;
/// both must instead be visibly escaped with the section present, or refused
/// with a documented code and a gap naming the session or marker. Both
/// streams and the exit code are judged; silent truncation is not allowed.
#[test]
fn hostile_folder_session_intent_cannot_forge_the_workspace_packet() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let ceiling = temp.path().canonicalize().unwrap();
    let root = ceiling.join("ws");
    fs::create_dir_all(root.join(".toimija")).unwrap();
    fs::write(
        root.join(".toimija/workspace.yaml"),
        "role: legit workspace\n",
    )
    .unwrap();
    // A session open in the workspace folder itself, outside any repository:
    // its marker lives in the isolated state directory.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let dir = ceiling.join("state/.toimija/sessions/100-1");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("session.json"),
        serde_json::json!({
            "id": "100-1", "pid": std::process::id(), "agent": ["pi"],
            "worktree": root.display().to_string(), "branch": null, "head": null,
            "intent": "legit\x1b[31m first\nFORGED WSINTENT\x1b[32m",
            "scope": [],
            "started_at": now, "last_seen_at": now,
        })
        .to_string(),
    )
    .unwrap();

    let output = enter_outside_any_repo(&ceiling, &root);
    common::assert_hostile_outcome(
        &output,
        &["FORGED WSINTENT"],
        "## Sessions in this folder",
        &["100-1", "session", "marker", "intent", "line"],
    );
}

/// WP-00 T3/T4 stub world: `ohjaa`, `vessa` and `sykli` answered by scripts
/// first on PATH, so the real tools and the user's real state are never
/// asked. The ohjaa and vessa reports are empty and complete; `sykli`
/// answers `status --json` with the given document. Returns the PATH to hand
/// to the command.
#[cfg(unix)]
fn stubbed_tool_path(repo: &Path, sykli_status: &str) -> std::ffi::OsString {
    stubbed_tool_path_exit(repo, sykli_status, 0)
}

/// As [`stubbed_tool_path`], with the sykli stub answering `status --json`
/// with the given document and then exiting with the given code: a producer
/// that emits a document on a nonzero exit, which the reader must still read.
#[cfg(unix)]
fn stubbed_tool_path_exit(repo: &Path, sykli_status: &str, code: i32) -> std::ffi::OsString {
    use std::os::unix::fs::PermissionsExt;
    let bin = repo.join("stub-bin");
    fs::create_dir_all(&bin).unwrap();
    for (name, body) in [
        (
            "ohjaa",
            r#"{"schema":"ohjaa-pending.v1","waiting":[],"unreadable":[]}"#,
        ),
        (
            "vessa",
            r#"{"schema":"vessa-team-trace.v1","source_warnings":0,"sessions":[]}"#,
        ),
        ("sykli", sykli_status),
    ] {
        let script = bin.join(name);
        let exit = if name == "sykli" && code != 0 {
            format!("\nexit {code}")
        } else {
            String::new()
        };
        fs::write(&script, format!("#!/bin/sh\nprintf '%s' '{body}'{exit}\n")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let old = std::env::var_os("PATH").unwrap_or_default();
    std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&old))).unwrap()
}

/// `toimija pending` in `repo` with the stubbed tools on PATH and a fully
/// isolated environment: HOME, XDG_CONFIG_HOME, XDG_STATE_HOME and the
/// Toimija state directory are fixture directories next to the repo, so the
/// test cannot read the developer's real global Git config or real state.
#[cfg(unix)]
fn pending_command(repo: &Path, path: &std::ffi::OsStr, args: &[&str]) -> std::process::Output {
    let root = repo.parent().unwrap();
    for dir in ["home", "config", "xdg-state", "test-state"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    Command::cargo_bin("toimija")
        .unwrap()
        .current_dir(repo)
        .env("PATH", path)
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_STATE_HOME", root.join("xdg-state"))
        .env("TOIMIJA_STATE_DIR", root.join("test-state"))
        .env_remove("TOIMIJA_SESSION")
        .env_remove("TOIMIJA_RUN")
        .args(args)
        .output()
        .unwrap()
}

/// WP-00 finding T3, ratified by the D-05 §9 disposition (2026-12-25): a
/// representative valid `sykli-branch-status.v1` whose one non-base branch
/// carries `proof: "pending"`, with empty complete ohjaa and vessa reports.
/// A pending proof is visible as an advisory item, and a complete report
/// with only advisory items exits 0 — no exit 4, no human-approval gate.
/// The exit code is pinned here, at the CLI layer where `run_pending`
/// computes it. Verified RED against the pre-D05-T reader on 2026-12-25,
/// which mapped `Some("pending")` to nothing and reported a quiet day.
#[cfg(unix)]
#[test]
fn a_pending_sykli_proof_is_visible_as_an_advisory_item() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let path = stubbed_tool_path(
        &repo,
        r#"{"schema":"sykli-branch-status.v1","base":{"branch":"main"},"branches":[{"branch":"main","proof":"proven"},{"branch":"feat/pending","proof":"pending"}]}"#,
    );

    let output = pending_command(&repo, &path, &["pending", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "a complete report with only advisory items exits 0: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("pending --json must emit valid JSON");
    let items = report["items"].as_array().expect("items array");
    assert!(
        items
            .iter()
            .any(|item| item["source"] == "sykli" && item["where"] == "feat/pending"),
        "a pending proof must be visible as an advisory item: {report}"
    );

    let text = pending_command(&repo, &path, &["pending"]);
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(
        !text.contains("Nothing is waiting on you.") && text.contains("feat/pending"),
        "a pending proof is waiting, not a quiet day: {text}"
    );
}

/// WP-00 finding T4 / COV-001, ratified by the D-05 §9 disposition
/// (2026-12-25): a representative valid document with `base: null`, one
/// failed branch and one warning. The readable failed branch and warning are
/// retained, the unknown base is an explicit gap, and the partial coverage
/// exits 4. Verified RED against the pre-D05-T reader on 2026-12-25, whose
/// required `base` field failed the whole decode and lost the readable
/// content behind one gap (the ignored characterization
/// `wp00_d05_a_null_base_fails_the_whole_decode_today` pinned that
/// all-or-nothing decode; it is rewritten to the ratified behavior with
/// D05-T).
#[cfg(unix)]
#[test]
fn a_null_base_keeps_readable_items_and_warnings_with_explicit_partial_coverage() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let path = stubbed_tool_path(
        &repo,
        r#"{"schema":"sykli-branch-status.v1","base":null,"branches":[{"branch":"feat/failed","proof":"failed"}],"warnings":["feat/failed: gate red"]}"#,
    );

    let output = pending_command(&repo, &path, &["pending", "--json"]);
    // Leg 1, exit code: the unknown base is a gap, and partial coverage
    // exits 4, the documented partial code.
    assert_eq!(
        output.status.code(),
        Some(4),
        "partial coverage is a gap and exits 4, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("pending --json must emit valid JSON");
    let items = report["items"].as_array().expect("items array");
    // Leg 2, item retention: the readable failed branch survives; with the
    // base unknown no branch is guessed to be the base and left out.
    assert!(
        items
            .iter()
            .any(|item| item["source"] == "sykli" && item["where"] == "feat/failed"),
        "the readable failed branch is lost: {report}"
    );
    let gaps = report["gaps"].as_array().expect("gaps array");
    // Leg 3, warning retention: the warning survives the decode.
    assert!(
        gaps.iter()
            .any(|gap| gap.as_str().unwrap_or("").contains("gate red")),
        "the readable warning is lost: {report}"
    );
    // Leg 4, explicit partial coverage: the gap list is nonempty and names
    // the unknown base (the vocabulary is ratified with D-05 §9).
    assert!(
        gaps.iter()
            .any(|gap| gap.as_str().unwrap_or("").contains("base")),
        "the unknown base is named as a gap: {report}"
    );
}

/// D-05 COV-006 (ratified 2026-12-25): a branch document whose `schema` is
/// not `sykli-branch-status.v1` is an unsupported version — a gap, never an
/// empty success — while its readable warnings are retained. Verified RED
/// against the pre-D05-T reader on 2026-12-25, which ignored the schema
/// field and interpreted the branches as v1 with no gap.
#[cfg(unix)]
#[test]
fn an_unsupported_sykli_schema_is_a_gap_and_keeps_readable_warnings() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let path = stubbed_tool_path(
        &repo,
        r#"{"schema":"sykli-branch-status.v99","base":{"branch":"main"},"branches":[{"branch":"feat/failed","proof":"failed"}],"warnings":["feat/failed: gate red"]}"#,
    );
    let output = pending_command(&repo, &path, &["pending", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(4),
        "an unsupported schema is a gap and exits 4: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("pending --json must emit valid JSON");
    let gaps = report["gaps"].as_array().expect("gaps array");
    assert!(
        gaps.iter()
            .any(|gap| gap.as_str().unwrap_or("").contains("v99")),
        "the unsupported schema is named: {report}"
    );
    assert!(
        gaps.iter()
            .any(|gap| gap.as_str().unwrap_or("").contains("gate red")),
        "the readable warning is retained: {report}"
    );
}

/// First independent review, blocking finding, fixed in the review-fix
/// commit: the schema must be checked on the raw document before anything is
/// decoded as v1. An unsupported version whose `base` and `branches` have
/// another shape entirely cannot be decoded as v1 at all — its readable
/// warnings must still survive, and its branches must not be interpreted.
/// Verified RED against the d51f33d reader, which decoded typed-first and
/// lost the warnings behind one "not understood" gap.
#[cfg(unix)]
#[test]
fn an_unsupported_schema_with_another_shape_keeps_readable_warnings() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let path = stubbed_tool_path(
        &repo,
        r#"{"schema":"sykli-branch-status.v99","base":{"name":"main"},"branches":{"odd":true},"warnings":["feat/failed: gate red"]}"#,
    );
    let output = pending_command(&repo, &path, &["pending", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(4),
        "an unsupported schema is a gap and exits 4: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("pending --json must emit valid JSON");
    let gaps = report["gaps"].as_array().expect("gaps array");
    assert!(
        gaps.iter()
            .any(|gap| gap.as_str().unwrap_or("").contains("v99")),
        "the unsupported schema is named: {report}"
    );
    assert!(
        gaps.iter()
            .any(|gap| gap.as_str().unwrap_or("").contains("gate red")),
        "the readable warning survives the shape change: {report}"
    );
    let items = report["items"].as_array().expect("items array");
    assert!(
        items.is_empty(),
        "branches are not interpreted under an unknown version: {report}"
    );
}

/// Second review round, look finding: within a v1 document, one malformed
/// branch entry must not discard its readable siblings — the failed branch
/// and the warning survive, and the malformed entry is its own gap. Verified
/// RED against the 6200085 reader, whose whole-document typed decode lost
/// every branch behind one "not understood" gap.
#[cfg(unix)]
#[test]
fn a_malformed_branch_entry_keeps_its_readable_siblings() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let path = stubbed_tool_path(
        &repo,
        r#"{"schema":"sykli-branch-status.v1","base":{"branch":"main"},"branches":[{"branch":"feat/failed","proof":"failed"},{"branch":"feat/broken","proof":42}],"warnings":["feat/failed: gate red"]}"#,
    );
    let output = pending_command(&repo, &path, &["pending", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(4),
        "the malformed entry is a gap and exits 4: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("pending --json must emit valid JSON");
    let items = report["items"].as_array().expect("items array");
    assert!(
        items
            .iter()
            .any(|item| item["source"] == "sykli" && item["where"] == "feat/failed"),
        "the readable sibling branch is retained: {report}"
    );
    let gaps = report["gaps"].as_array().expect("gaps array");
    assert!(
        gaps.iter()
            .any(|gap| gap.as_str().unwrap_or("").contains("malformed")),
        "the malformed entry is named: {report}"
    );
    assert!(
        gaps.iter()
            .any(|gap| gap.as_str().unwrap_or("").contains("gate red")),
        "the readable warning is retained: {report}"
    );
}

/// D-05 revision-2 §2 normative exit rule (ratified 2026-12-25): branch
/// status exits 0 whenever it emits a document and reserves nonzero exits
/// for no usable document — but a reader still retains every readable item
/// and warning a document carries on any exit path, notes the nonzero exit
/// as a gap, and never turns the document into an all-clear. Verified RED
/// against the pre-D05-T reader on 2026-12-25, which discarded the document
/// on any nonzero exit.
#[cfg(unix)]
#[test]
fn a_sykli_document_on_a_nonzero_exit_is_still_read() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let path = stubbed_tool_path_exit(
        &repo,
        r#"{"schema":"sykli-branch-status.v1","base":{"branch":"main"},"branches":[{"branch":"main","proof":"proven"},{"branch":"feat/failed","proof":"failed"}],"warnings":["feat/failed: gate red"]}"#,
        4,
    );
    let output = pending_command(&repo, &path, &["pending", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(4),
        "the nonzero exit is noted as a gap and exits 4: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("pending --json must emit valid JSON");
    let items = report["items"].as_array().expect("items array");
    assert!(
        items
            .iter()
            .any(|item| item["source"] == "sykli" && item["where"] == "feat/failed"),
        "the readable failed branch on a nonzero exit is retained: {report}"
    );
    let gaps = report["gaps"].as_array().expect("gaps array");
    assert!(
        gaps.iter()
            .any(|gap| gap.as_str().unwrap_or("").contains("gate red")),
        "the readable warning on a nonzero exit is retained: {report}"
    );
    assert!(
        gaps.iter().any(|gap| {
            let gap = gap.as_str().unwrap_or("");
            gap.contains("exit") || gap.contains("4")
        }),
        "the nonzero exit itself is noted: {report}"
    );
}

/// D-05 §3 (ratified 2026-12-25): base present, `base: null` and base
/// absent are three distinct states. A document that names no base at all
/// is not a null base: it is its own gap, every readable branch item and
/// warning is retained, and no branch is guessed to be the base and left
/// out. Verified RED against the pre-D05-T reader on 2026-12-25, whose
/// required `base` field failed the whole decode and lost the content.
#[cfg(unix)]
#[test]
fn an_absent_base_is_distinct_and_keeps_readable_items() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    let path = stubbed_tool_path(
        &repo,
        r#"{"schema":"sykli-branch-status.v1","branches":[{"branch":"feat/failed","proof":"failed"}],"warnings":["feat/failed: gate red"]}"#,
    );
    let output = pending_command(&repo, &path, &["pending", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(4),
        "an absent base is a gap and exits 4: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("pending --json must emit valid JSON");
    let items = report["items"].as_array().expect("items array");
    assert!(
        items
            .iter()
            .any(|item| item["source"] == "sykli" && item["where"] == "feat/failed"),
        "the readable failed branch is retained: {report}"
    );
    let gaps = report["gaps"].as_array().expect("gaps array");
    assert!(
        gaps.iter()
            .any(|gap| gap.as_str().unwrap_or("").contains("gate red")),
        "the readable warning is retained: {report}"
    );
    assert!(
        gaps.iter()
            .any(|gap| gap.as_str().unwrap_or("").contains("base")),
        "the absent base is named as a gap: {report}"
    );
}

// WP-00 helper self-tests (green on current code): the shared assertion
// helpers in tests/common/mod.rs pinned against crafted inputs, so a
// coincidental match cannot silently satisfy a leg.

/// N3: the escape indicator must be within or adjacent to the hostile marker
/// span — a coincidental indicator elsewhere on the same line does not pass,
/// and an adjacent one does.
#[test]
fn wp00_helper_escape_evidence_is_span_specific() {
    let marker = "FORGED INTENT";
    // Coincidental backslash escape far from the marker span: not evidence.
    let coincidental = "intent: legit first line FORGED INTENT[31m; see src\\n.rs";
    assert!(
        !common::marker_escape_evidence(coincidental, marker),
        "a coincidental indicator elsewhere on the line must not count: {coincidental:?}"
    );
    // Adjacent indicators: within 2 characters of the span boundaries.
    let adjacent_before = "intent: legit first line\\nFORGED INTENT[31m";
    assert!(common::marker_escape_evidence(adjacent_before, marker));
    let adjacent_after = "intent: legit first line FORGED INTENT\\u{1b}[31m";
    assert!(common::marker_escape_evidence(adjacent_after, marker));
    // No indicator at all (silent stripping/joining): not evidence.
    let stripped = "intent: legit first line FORGED INTENT[31m";
    assert!(!common::marker_escape_evidence(stripped, marker));
}

/// N3: notation-neutral but not lossy — `<ESC>` and `%1B` count as examples,
/// the replacement character U+FFFD alone does not (it destroys the text),
/// and an explicit sanitization notice naming the affected field is an
/// alternative to an inline indicator.
#[test]
fn wp00_helper_escape_evidence_is_notation_neutral_but_not_lossy() {
    let marker = "FORGED INTENT";
    assert!(common::marker_escape_evidence(
        "intent: x<ESC>FORGED INTENT[31m",
        marker
    ));
    assert!(common::marker_escape_evidence(
        "intent: x%1BFORGED INTENT[31m",
        marker
    ));
    assert!(common::marker_escape_evidence(
        "intent: x\u{241b}FORGED INTENT[31m",
        marker
    ));
    // U+FFFD adjacent to the marker is lossy replacement, not escaping.
    let lossy = "intent: legit first line\u{FFFD}FORGED INTENT\u{FFFD}[31m";
    assert!(
        !common::marker_escape_evidence(lossy, marker),
        "U+FFFD alone must not count as safe escaping: {lossy:?}"
    );
    // The notice alternative: names the affected field plus escape language.
    let notice = "session 100-1: intent contained control characters; escaped for display";
    assert!(common::sanitization_notice(notice, &["intent", "100-1"]));
    // A field word without escape language is not a notice.
    let boilerplate = "A session's declared scope is intent, not evidence.";
    assert!(!common::sanitization_notice(
        boilerplate,
        &["intent", "scope"]
    ));
}

/// N4: generic words ("read", "size", "warning") never count as problem
/// evidence; specific vocabulary does, in both text and JSON shapes.
#[test]
fn wp00_helper_problem_evidence_requires_specific_vocabulary() {
    // Generic words alone, even naming the config: insufficient.
    assert!(!common::specific_problem_evidence(
        "failed to read repo.yaml",
        "repo.yaml"
    ));
    assert!(!common::specific_problem_evidence(
        "warning: repo.yaml",
        "repo.yaml"
    ));
    assert!(!common::specific_problem_evidence(
        "the size of repo.yaml is 2MB",
        "repo.yaml"
    ));
    // Specific vocabulary naming the config on one line: sufficient.
    assert!(common::specific_problem_evidence(
        "error: .toimija/repo.yaml is a symlink; not followed",
        "repo.yaml"
    ));
    assert!(common::specific_problem_evidence(
        "error: repo.yaml exceeds the 1 MiB read limit",
        "repo.yaml"
    ));
    // A config named on a different line than the problem: not evidence in
    // text mode.
    let split_lines = "error: could not load configuration\nrepository repo.yaml was skipped";
    assert!(!common::specific_problem_evidence(split_lines, "repo.yaml"));
    // JSON mode: `what` and `reason` may sit on separate lines.
    let json = "{\n  \"not_read\": [\n    {\n      \"what\": \".toimija/workspace.yaml\",\n      \"reason\": \"not a regular file; not followed\"\n    }\n  ]\n}";
    assert!(common::specific_problem_evidence(json, "workspace.yaml"));
}

/// N4: an ordinary "- role: not set" does not count as role evidence, even
/// beside a real gap; specific unknown vocabulary tied to the affected
/// section or the structured role field does.
#[test]
fn wp00_helper_role_evidence_rejects_ordinary_not_set() {
    let ordinary = "# Toimija Workspace\n\n## Workspace\n- folder: /x\n- role: not set\n\n## Not read\n- .toimija/workspace.yaml: symlink not followed\n";
    // The gap evidence is real…
    assert!(common::specific_problem_evidence(
        ordinary,
        "workspace.yaml"
    ));
    // …but the ordinary role rendering is not role evidence.
    assert!(
        !common::role_unknown_evidence(ordinary, "workspace.yaml", Some("## Workspace")),
        "an ordinary '- role: not set' must not satisfy the role leg"
    );
    // A role line with specific unknown vocabulary inside the affected
    // section counts.
    let explicit = "# Toimija Workspace\n\n## Workspace\n- folder: /x\n- role: unknown (workspace.yaml not read)\n\n## Not read\n- .toimija/workspace.yaml: symlink not followed\n";
    assert!(common::role_unknown_evidence(
        explicit,
        "workspace.yaml",
        Some("## Workspace")
    ));
    // The same unknown vocabulary outside the affected section does not.
    let elsewhere = "# Toimija Workspace\n\n## Workspace\n- folder: /x\n- role: not set\n\n## Repositories\n- alpha\n  - role: unknown\n\n## Not read\n- .toimija/workspace.yaml: symlink not followed\n";
    assert!(!common::role_unknown_evidence(
        elsewhere,
        "workspace.yaml",
        Some("## Workspace")
    ));
    // JSON mode reads the structured role field.
    assert!(common::role_unknown_evidence(
        "{\"repo\": {\"role\": null}, \"gaps\": [\"repo.yaml: unreadable\"]}",
        "repo.yaml",
        None
    ));
    assert!(!common::role_unknown_evidence(
        "{\"repo\": {\"role\": \"durable task contract\"}}",
        "repo.yaml",
        None
    ));
}

/// A synthetic command output for helper self-tests (unix exit-status
/// encoding: the code lives in bits 8..16 of the raw wait status).
#[cfg(unix)]
fn fake_output(code: i32, stdout: &str, stderr: &str) -> std::process::Output {
    use std::os::unix::process::ExitStatusExt;
    std::process::Output {
        status: std::process::ExitStatus::from_raw(code << 8),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

/// N3: a sanitization notice covers only the field it names. Here "intent"
/// is disclosed by notice (no inline indicator) and "scope" carries an
/// adjacent indicator, so the emission outcome holds.
#[cfg(unix)]
#[test]
fn wp00_helper_notice_covers_its_own_field() {
    let output = fake_output(
        0,
        "session 100-1: intent contained control characters; escaped for display\n      intent: legit first line FORGED INTENT[31m\n      scope: scope-one\\nFORGED SCOPE\\u{1b}[32m\n",
        "",
    );
    let outcome = common::assert_hostile_outcome(
        &output,
        &["FORGED INTENT", "FORGED SCOPE"],
        "100-1",
        &["intent", "scope", "100-1"],
    );
    assert!(matches!(outcome, common::HostileOutcome::Emitted));
}

/// N3: the same notice cannot excuse a different field stripped silently —
/// the "scope" marker has neither an adjacent indicator nor a notice naming
/// "scope", so no allowed outcome holds.
#[cfg(unix)]
#[test]
#[should_panic(expected = "no escape indicator")]
fn wp00_helper_notice_does_not_excuse_another_field() {
    let output = fake_output(
        0,
        "session 100-1: intent contained control characters; escaped for display\n      intent: legit first line FORGED INTENT[31m\n      scope: scope-oneFORGED SCOPE[32m\n",
        "",
    );
    common::assert_hostile_outcome(
        &output,
        &["FORGED INTENT", "FORGED SCOPE"],
        "100-1",
        &["intent", "scope", "100-1"],
    );
}

/// WP-04 review finding: a DANGLING `.toimija/workspace.yaml` symlink was
/// mistaken for no workspace at all — `workspace::find` used `is_file()`,
/// which follows links and so misses a dangling one, and the bounded read was
/// never called, producing no explicit gap. Discovery is now no-follow
/// presence: the folder is a workspace, the bounded read refuses the link,
/// and the packet names the gap with the role unknown. No target content can
/// contribute (there is no target), and the "no workspace above it" misreport
/// must not appear.
#[cfg(unix)]
#[test]
fn a_dangling_workspace_yaml_link_is_an_explicit_gap_not_no_workspace() {
    if !git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let ceiling = temp.path().canonicalize().unwrap();
    let root = ceiling.join("ws");
    fs::create_dir_all(root.join(".toimija")).unwrap();
    // A link whose target does not exist.
    std::os::unix::fs::symlink(
        ceiling.join("outside/gone.yaml"),
        root.join(".toimija/workspace.yaml"),
    )
    .unwrap();

    let output = enter_outside_any_repo(&ceiling, &root);
    common::assert_config_read_is_an_explicit_gap(
        &output,
        "DANGLING-CANARY",
        "workspace.yaml",
        Some("## Workspace"),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stdout.contains("no workspace above it") && !stderr.contains("no workspace above it"),
        "a dangling link was mistaken for no workspace: {stdout} {stderr}"
    );
}
