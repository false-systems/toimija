use assert_cmd::Command;
use predicates::prelude::*;

// `--help` exits 0 and prints to stdout; these lock in that every Toimija
// subcommand and flag carries a description, so empty help cannot silently
// return.

/// The commands toimija has, and no others: its one job is to tell an agent
/// where the work stands.
const COMMANDS: [&str; 10] = [
    "run",
    "enter",
    "sessions",
    "graph",
    "side",
    "intent",
    "handover",
    "handovers",
    "pending",
    "hook",
];

#[test]
fn top_level_help_describes_every_subcommand_and_no_other() {
    let help = Command::cargo_bin("toimija")
        .unwrap()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Start an agent as a session"))
        .stdout(predicate::str::contains("Work out the packet and print it"))
        .stdout(predicate::str::contains(
            "List the sessions working on this repository, by work",
        ))
        .stdout(predicate::str::contains(
            "Show what is cooking in this clone",
        ))
        .stdout(predicate::str::contains(
            "Declare or update this session's intent",
        ))
        .stdout(predicate::str::contains(
            "Leave a handover for the next agent",
        ))
        .stdout(predicate::str::contains(
            "List the handovers the clone keeps",
        ))
        .stdout(predicate::str::contains(
            "Report what is waiting on a human",
        ))
        .stdout(predicate::str::contains("Install the post-checkout hook"));
    let help = String::from_utf8_lossy(&help.get_output().stdout).into_owned();
    let listed: Vec<&str> = help
        .lines()
        .skip_while(|line| !line.starts_with("Commands:"))
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| *name != "help")
        .collect();
    assert_eq!(listed, COMMANDS, "{help}");
}

#[test]
fn top_level_help_shows_the_agent_workflow_and_boundaries() {
    Command::cargo_bin("toimija")
        .unwrap()
        .arg("--help")
        .assert()
        .success()
        // The typical agent workflow, with a copy-pasteable entry example.
        .stdout(predicate::str::contains("Typical agent workflow"))
        .stdout(predicate::str::contains(
            "toimija enter --for-diff --budget 4000",
        ))
        // The boundary framing that makes Toimija safe to trust.
        .stdout(predicate::str::contains("local-only"))
        .stdout(predicate::str::contains("refuses to decide"))
        .stdout(predicate::str::contains("no network calls of its own"));
}

#[test]
fn every_subcommand_help_says_when_to_use_it() {
    // Each subcommand's long help must carry a "use this …" orientation line so
    // an agent can pick between them.
    for subcommand in COMMANDS {
        Command::cargo_bin("toimija")
            .unwrap()
            .args([subcommand, "--help"])
            .assert()
            .success()
            .stdout(
                predicate::str::contains("Use this")
                    .or(predicate::str::contains("use this"))
                    .name(subcommand),
            );
    }
}

#[test]
fn every_subcommand_carries_examples() {
    for (subcommand, example) in [
        ("enter", "toimija enter --for-diff --budget 4000"),
        ("run", "toimija run --intent"),
        ("sessions", "toimija sessions --outside-repos"),
        ("intent", "toimija intent \"fix the redirect\" --scope"),
        ("handover", "toimija handover --unfinished"),
        ("handovers", "toimija handovers --json"),
        ("pending", "toimija pending --json"),
        ("hook", "toimija hook install"),
    ] {
        Command::cargo_bin("toimija")
            .unwrap()
            .args([subcommand, "--help"])
            .assert()
            .success()
            .stdout(predicate::str::contains("Examples:").name(subcommand))
            .stdout(predicate::str::contains(example).name(subcommand));
    }
}

#[test]
fn enter_help_describes_every_flag() {
    Command::cargo_bin("toimija")
        .unwrap()
        .args(["enter", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Emit the packet as JSON"))
        .stdout(predicate::str::contains("Add a diff-focused section"))
        .stdout(predicate::str::contains("Approximate output cap"));
}

#[test]
fn run_help_offers_alerts_for_launchers_to_detect() {
    // ohjaa detects `--alert` support by reading `toimija run --help`.
    Command::cargo_bin("toimija")
        .unwrap()
        .args(["run", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--alert <TEXT>"));
}

/// Every `` `toimija <command>` `` that toimija's source names — in a hint, a
/// help text, a launch prompt or a comment — is a command `--help` lists. A
/// hint that sends an agent to a removed command is worse than no hint.
#[test]
fn every_command_the_source_names_exists() {
    use std::collections::BTreeSet;

    let help = Command::cargo_bin("toimija")
        .unwrap()
        .arg("--help")
        .assert()
        .success();
    let help = String::from_utf8_lossy(&help.get_output().stdout).into_owned();
    let commands: BTreeSet<String> = help
        .lines()
        .skip_while(|line| !line.starts_with("Commands:"))
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_string)
        .collect();
    assert!(commands.contains("enter"), "{help}");

    fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    sources(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );

    let mut named = 0;
    let mut unknown = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for (at, _) in text.match_indices("`toimija ") {
            let rest = &text[at + "`toimija ".len()..];
            let word: String = rest
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                .collect();
            // Global flags (`toimija -q …`) and placeholders name no command.
            if word.is_empty() || word.starts_with('-') {
                continue;
            }
            named += 1;
            if !commands.contains(&word) {
                unknown.push(format!("{}: `toimija {word}`", file.display()));
            }
        }
    }
    assert!(named > 20, "the scan found only {named} command names");
    assert!(
        unknown.is_empty(),
        "commands named in src/ that --help does not list:\n{}",
        unknown.join("\n")
    );
}

/// `--version` names the commit the binary was built from, so two builds of
/// one version number can be told apart: `toimija 0.9.0 (a1b2c3d)`, with
/// `, dirty` when the code built differs from that commit.
#[test]
fn version_names_the_commit_it_was_built_from() {
    let output = Command::cargo_bin("toimija")
        .unwrap()
        .arg("--version")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let printed = String::from_utf8(output).unwrap();
    let prefix = format!("toimija {} (", env!("CARGO_PKG_VERSION"));
    let build = printed
        .trim_end()
        .strip_prefix(&prefix)
        .and_then(|rest| rest.strip_suffix(')'))
        .unwrap_or_else(|| panic!("{printed:?}"));
    let commit = build.strip_suffix(", dirty").unwrap_or(build);
    if commit == "unknown commit" {
        // Built where git could not name a commit: a source archive.
        return;
    }
    assert!(
        commit.len() >= 7 && commit.chars().all(|c| c.is_ascii_hexdigit()),
        "{printed:?}"
    );
    // The commit this checkout is at, when the test runs where it was built.
    let head = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    if head.status.success() {
        let head = String::from_utf8(head.stdout).unwrap();
        assert!(head.starts_with(commit), "{printed:?} is not HEAD {head}");
    }
}

/// `build.rs`, included to test the commit it names without a build.
#[path = "../build.rs"]
#[allow(dead_code)]
mod build_script;

mod common;

/// `--version` names the commit of toimija's own repository only. A source
/// tree unpacked inside some other repository is not that repository's
/// commit, nor dirty because that repository does not track it: it is an
/// `unknown commit`. A tree that is its own repository's root names its HEAD,
/// and watches HEAD's reflog, which moves on every commit even where the
/// branch's own ref is packed.
#[test]
fn a_build_names_only_its_own_repositorys_commit() {
    if !common::git_available() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let outer = temp.path().join("outer");
    let package = outer.join("toimija-src");
    std::fs::create_dir_all(package.join("src")).unwrap();
    let commit_all = |dir: &std::path::Path, message: &str| {
        common::run_git(dir, &["add", "-A"]);
        common::run_git(
            dir,
            &[
                "-c",
                "user.name=Build Fixture",
                "-c",
                "user.email=build@example.invalid",
                "commit",
                "-q",
                "-m",
                message,
            ],
        );
    };
    std::fs::write(outer.join("outer.txt"), "outer\n").unwrap();
    common::run_git(&outer, &["init", "-q", "-b", "main", "--", "."]);
    std::fs::write(package.join("Cargo.toml"), "[package]\n").unwrap();
    std::fs::write(package.join("src/lib.rs"), "\n").unwrap();
    commit_all(&outer, "outer");

    // Inside another repository, which even tracks it.
    let build = build_script::describe(&package);
    assert_eq!(build.commit, "unknown commit", "{build:?}");
    assert!(build.watched.is_empty(), "{build:?}");

    // Its own repository's root.
    common::run_git(&package, &["init", "-q", "-b", "main"]);
    commit_all(&package, "init");
    let head = common::git_at(&package)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .unwrap();
    let head = String::from_utf8(head.stdout).unwrap().trim().to_string();
    let build = build_script::describe(&package);
    assert_eq!(build.commit, head, "{build:?}");
    std::fs::write(package.join("src/lib.rs"), "// edited\n").unwrap();
    assert_eq!(
        build_script::describe(&package).commit,
        format!("{head}, dirty")
    );

    // With the branch's ref packed, HEAD's reflog is what a commit moves.
    common::run_git(&package, &["pack-refs", "--all"]);
    let build = build_script::describe(&package);
    assert!(
        build
            .watched
            .iter()
            .any(|path| path.ends_with(".git/logs/HEAD")),
        "{build:?}"
    );
}
