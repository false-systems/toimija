//! A workspace: a folder that holds repositories and describes itself with
//! `.toimija/workspace.yaml`. Outside any repository, toimija finds the
//! nearest such file above the current directory and reports the folder from
//! files alone. Inside a repository, and in a folder with no workspace file,
//! nothing changes.

use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};

mod common;
use common::{git_available, run_git};

/// Everything that could make a folder look like it is inside a repo, or
/// point toimija at one.
const SCRUBBED: &[&str] = &[
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "TOIMIJA_SESSION",
    "TOIMIJA_RUN",
    "XDG_STATE_HOME",
];

struct Sandbox {
    _temp: tempfile::TempDir,
    /// Git may not look above this folder for a repository.
    ceiling: PathBuf,
    /// The workspace folder.
    root: PathBuf,
    state: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let ceiling = temp.path().canonicalize().unwrap();
        let root = ceiling.join("work");
        let state = ceiling.join("state");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&state).unwrap();
        Self {
            _temp: temp,
            ceiling,
            root,
            state,
        }
    }

    fn toimija(&self, cwd: &Path) -> Command {
        let mut command = Command::cargo_bin("toimija").unwrap();
        command.current_dir(cwd);
        for var in SCRUBBED {
            command.env_remove(var);
        }
        command
            .env("GIT_CEILING_DIRECTORIES", &self.ceiling)
            .env("TOIMIJA_STATE_DIR", &self.state)
            .arg("-q");
        command
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn workspace_file(&self, contents: &str) {
        self.write(".toimija/workspace.yaml", contents);
    }

    /// A repository made of files alone: a `.git` directory with a `HEAD`.
    fn repo(&self, name: &str, head: &str) {
        self.write(&format!("{name}/.git/HEAD"), head);
    }

    fn stdout(&self, cwd: &Path, args: &[&str]) -> String {
        let output = self.toimija(cwd).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "toimija {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

/// Three repositories and what a workspace must sort out about them: a plain
/// one on a branch, a linked worktree (`.git` is a file) with a detached HEAD
/// and a work with a handover, and one whose HEAD cannot be read.
fn three_repositories() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.workspace_file(
        "role: the services of one product\nread_first:\n  - NOTES.md\n  - docs/missing.md\n",
    );
    sandbox.write("NOTES.md", "# notes\n");
    sandbox.write("loose-file.txt", "not a repository\n");
    sandbox.write("plain-folder/readme.txt", "not a repository\n");

    sandbox.repo("alpha", "ref: refs/heads/main\n");
    sandbox.write(
        "alpha/.toimija/repo.yaml",
        "repo:\n  name: alpha\n  role: service that signs users in\n",
    );

    // A linked worktree: `.git` is a file that names the real git dir.
    sandbox.write("beta/.git", "gitdir: ../store/beta-git\n");
    sandbox.write(
        "store/beta-git/HEAD",
        "0123456789abcdef0123456789abcdef01234567\n",
    );
    // A handover kept for a work in the clone's common git dir, and the
    // work's branch.
    sandbox.write(
        "store/beta-git/.toimija/handovers/fix%2Flexer.json",
        r#"{"written_at": 1794000000, "branch": "fix/lexer", "next": "the parser is done; start at src/lexer.rs\nand read the tests"}"#,
    );
    sandbox.write(
        "store/beta-git/refs/heads/fix/lexer",
        "0123456789abcdef0123456789abcdef01234567\n",
    );

    sandbox.repo("gamma", "");
    sandbox.write("gamma/.toimija/repo.yaml", "repo: [not, a, mapping\n");
    sandbox
}

#[test]
fn enter_in_a_workspace_prints_the_workspace_packet() {
    if !git_available() {
        return;
    }
    let sandbox = three_repositories();
    let packet = sandbox.stdout(&sandbox.root, &["enter"]);

    assert!(packet.starts_with("# Toimija Workspace\n"), "{packet}");
    assert!(
        packet.contains(&format!("- folder: {}\n", sandbox.root.display())),
        "{packet}"
    );
    assert!(
        packet.contains("- role: the services of one product\n"),
        "{packet}"
    );
    assert!(
        packet.contains("## Read first\n- NOTES.md\n- docs/missing.md (missing)\n"),
        "{packet}"
    );

    // The repository with a work comes first, then by name.
    let beta = packet.find("\n- beta\n").expect("beta listed");
    let alpha = packet.find("\n- alpha\n").expect("alpha listed");
    let gamma = packet.find("\n- gamma\n").expect("gamma listed");
    assert!(beta < alpha && alpha < gamma, "{packet}");
    assert!(
        packet.contains(
            "- alpha\n  - role: service that signs users in\n  - branch: main\n  - works: none\n"
        ),
        "{packet}"
    );
    // Each work dated, its handover's first line.
    assert!(
        packet.contains(
            "- beta\n  - role: not set\n  - branch: detached at 0123456\n  - work fix/lexer\n    - handover, 2026-11-06 21:20 UTC: the parser is done; start at src/lexer.rs\n"
        ),
        "{packet}"
    );
    assert!(
        packet.contains("- gamma\n  - role: unknown\n  - branch: unknown\n"),
        "{packet}"
    );
    // A folder without `.git` and a loose file are not repositories.
    assert!(!packet.contains("plain-folder"), "{packet}");
    assert!(!packet.contains("loose-file"), "{packet}");
    assert!(!packet.contains("- store\n"), "{packet}");

    // Nothing unreadable is dropped: each is named with its reason.
    let not_read = &packet[packet.find("## Not read\n").expect("a Not read section")..];
    assert!(not_read.contains("gamma: branch"), "{packet}");
    assert!(not_read.contains("gamma: role"), "{packet}");

    assert!(
        packet.contains("run `toimija enter` inside a repository"),
        "{packet}"
    );
}

#[test]
fn the_json_packet_names_its_schema_and_holds_the_same_facts() {
    if !git_available() {
        return;
    }
    let sandbox = three_repositories();
    let packet: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();

    assert_eq!(packet["schema"], "toimija-workspace.v1");
    assert_eq!(
        packet["workspace"]["folder"],
        sandbox.root.display().to_string()
    );
    assert_eq!(packet["workspace"]["role"], "the services of one product");
    assert_eq!(
        packet["workspace"]["read_first"],
        serde_json::json!([
            {"path": "NOTES.md", "missing": false},
            {"path": "docs/missing.md", "missing": true},
        ])
    );
    let names: Vec<&str> = packet["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|repository| repository["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["beta", "alpha", "gamma"]);
    let beta = &packet["repositories"][0];
    assert_eq!(beta["branch"], "detached at 0123456");
    assert_eq!(beta["role"], serde_json::Value::Null);
    // A detached HEAD is no work: the checkout has no handover of its own.
    assert_eq!(beta["handover"], serde_json::Value::Null);
    assert_eq!(beta["works"][0]["branch"], "fix/lexer");
    assert_eq!(beta["works"][0]["at"], 1794000000);
    assert_eq!(
        beta["works"][0]["handover"]["first_line"],
        "the parser is done; start at src/lexer.rs"
    );
    assert!(beta.get("more_works").is_none(), "{beta:#}");
    let gamma = &packet["repositories"][2];
    assert_eq!(gamma["branch"], serde_json::Value::Null);
    assert_eq!(packet["sessions"], serde_json::json!([]));
    let not_read: Vec<&str> = packet["not_read"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["what"].as_str().unwrap())
        .collect();
    // beta keeps a handover but names no default branch to compare it with.
    assert_eq!(
        not_read,
        ["beta: in-base work", "gamma: role", "gamma: branch"],
        "{packet:#}"
    );
}

#[test]
fn the_nearest_workspace_file_above_the_current_directory_wins() {
    if !git_available() {
        return;
    }
    let sandbox = three_repositories();
    // From a plain subfolder, the walk goes up to the workspace.
    let below = sandbox.root.join("plain-folder");
    assert!(
        sandbox
            .stdout(&below, &["enter"])
            .contains("- role: the services of one product\n")
    );

    // A workspace file nearer than that one wins.
    fs::create_dir_all(below.join(".toimija")).unwrap();
    fs::write(
        below.join(".toimija/workspace.yaml"),
        "role: the inner one\n",
    )
    .unwrap();
    let inner = sandbox.stdout(&below, &["enter"]);
    assert!(inner.contains("- role: the inner one\n"), "{inner}");
    assert!(
        inner.contains(&format!("- folder: {}\n", below.display())),
        "{inner}"
    );
}

#[test]
fn inside_a_repository_the_repository_wins_over_a_workspace_above_it() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file("role: the workspace\n");
    let repo = sandbox.root.join("real");
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("README.md"), "# real\n").unwrap();
    run_git(&repo, &["add", "README.md"]);
    run_git(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@localhost",
            "commit",
            "-q",
            "-m",
            "first",
        ],
    );

    let packet = sandbox.stdout(&repo, &["enter"]);
    assert!(packet.starts_with("# Toimija Context\n"), "{packet}");
    assert!(!packet.contains("Toimija Workspace"), "{packet}");

    // And the real repository shows up in the workspace, on its branch.
    let workspace = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(
        workspace.contains("- real\n  - role: not set\n  - branch: main\n"),
        "{workspace}"
    );
}

#[test]
fn outside_a_repository_and_a_workspace_enter_fails_and_names_the_way_in() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox
        .toimija(&sandbox.root)
        .arg("enter")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not a Git repository"))
        .stderr(predicate::str::contains(".toimija/workspace.yaml"));
}

#[test]
fn an_empty_workspace_file_is_a_workspace_and_an_unknown_field_is_named() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    let packet = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(packet.contains("- role: not set\n"), "{packet}");
    assert!(packet.contains("## Read first\n- none\n"), "{packet}");
    assert!(packet.contains("## Repositories\n- none\n"), "{packet}");

    sandbox.workspace_file("role: x\nrepositories:\n  - a\n");
    sandbox
        .toimija(&sandbox.root)
        .arg("enter")
        .assert()
        .failure()
        .stderr(predicate::str::contains("workspace.yaml"))
        .stderr(predicate::str::contains("repositories"));
}

fn listing(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            out.push(path.strip_prefix(root).unwrap().display().to_string());
            if path.is_dir() {
                walk(&path, root, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn enter_in_a_workspace_prints_the_packet_and_writes_nothing() {
    if !git_available() {
        return;
    }
    let sandbox = three_repositories();
    let before = listing(&sandbox.ceiling);
    let entered = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(entered.contains("# Toimija Workspace\n"), "{entered}");
    assert_eq!(
        entered,
        sandbox.stdout(&sandbox.root, &["enter"]),
        "the packet is worked out the same way each time"
    );
    let json: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();
    assert_eq!(json["schema"], "toimija-workspace.v1");
    assert_eq!(before, listing(&sandbox.ceiling), "enter wrote something");
}

/// A stand-in agent named `claude` (a known agent, so it gets a launch
/// prompt): it saves its last argument, the prompt, and what `toimija
/// enter` prints while it runs.
fn fake_claude(sandbox: &Sandbox) -> PathBuf {
    let bin = sandbox.ceiling.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let toimija = assert_cmd::cargo::cargo_bin("toimija");
    let script = format!(
        "#!/bin/sh\nfor last; do :; done\nprintf '%s' \"$last\" > \"$OUT/prompt.txt\"\n'{}' -q enter > \"$OUT/during.md\" 2> \"$OUT/during.err\"\nexit 0\n",
        toimija.display()
    );
    let path = bin.join("claude");
    fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin
}

fn run_fake_claude(sandbox: &Sandbox, cwd: &Path) -> PathBuf {
    let bin = fake_claude(sandbox);
    let out = sandbox.ceiling.join("out");
    fs::create_dir_all(&out).unwrap();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    sandbox
        .toimija(cwd)
        .env("PATH", path)
        .env("OUT", &out)
        .args(["run", "--intent", "sweep the services", "claude"])
        .assert()
        .success();
    out
}

#[test]
fn run_in_a_workspace_puts_the_workspace_packet_in_the_launch_prompt() {
    if !git_available() {
        return;
    }
    let sandbox = three_repositories();
    let before = listing(&sandbox.root);
    let out = run_fake_claude(&sandbox, &sandbox.root);

    let prompt = fs::read_to_string(out.join("prompt.txt")).unwrap();
    assert!(prompt.contains("# Toimija Workspace\n"), "{prompt}");
    assert!(
        prompt.contains("- role: the services of one product\n"),
        "{prompt}"
    );
    assert!(prompt.contains("- alpha\n"), "{prompt}");
    assert!(
        !prompt.contains("There is no \nsession packet")
            && !prompt.contains("this folder has none"),
        "{prompt}"
    );

    // The session is open in the workspace folder while the agent runs, and
    // the packet built then says so.
    let during = fs::read_to_string(out.join("during.md")).unwrap();
    let sessions = &during[during
        .find("## Sessions in this folder\n")
        .expect("a sessions section")..];
    assert!(
        sessions.contains("claude (live): sweep the services"),
        "{during}"
    );

    // Recorded in the state directory, and nothing written beside the work.
    assert_eq!(before, listing(&sandbox.root), "run wrote in the workspace");
    assert!(sandbox.state.join(".toimija/sessions").is_dir());
}

#[test]
fn run_in_a_folder_with_no_workspace_file_is_as_it_was() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.repo("alpha", "ref: refs/heads/main\n");
    let out = run_fake_claude(&sandbox, &sandbox.root);

    let prompt = fs::read_to_string(out.join("prompt.txt")).unwrap();
    assert_eq!(
        prompt,
        format!(
            "You are in a toimija session outside any Git repository ({}). There is no \
             session packet: toimija compiles Git context, and this folder has none. \
             When work is assigned, declare why you are here and what you will touch \
             (`toimija intent \"<why>\" --scope <path>`); `toimija sessions --outside-repos` \
             lists you. With no concrete task, acknowledge and wait instead of running \
             discovery or bookkeeping tools. Once a repository is selected, run `toimija enter` \
             inside it once and use that workset instead of scanning the workspace.\n",
            sandbox.root.display()
        )
    );
    // And `enter` there still fails.
    let error = fs::read_to_string(out.join("during.err")).unwrap();
    assert!(error.contains("not a Git repository"), "{error}");
    assert!(!sandbox.root.join(".toimija").exists());
}

/// Every git process `toimija enter` starts in `cwd`, by Git's own trace.
fn git_processes(sandbox: &Sandbox, cwd: &Path) -> Vec<Vec<String>> {
    let trace = sandbox.ceiling.join("trace.json");
    let _ = fs::remove_file(&trace);
    let output = sandbox
        .toimija(cwd)
        .env("GIT_TRACE2_EVENT", &trace)
        .arg("enter")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    fs::read_to_string(&trace)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|event| event["event"] == "start")
        .map(|event| {
            event["argv"].as_array().unwrap()[1..]
                .iter()
                .map(|arg| arg.as_str().unwrap().to_string())
                .collect()
        })
        .collect()
}

/// The workspace packet is built from files: a repository with no work costs
/// no git process, so the count stays one however many empty repositories the
/// folder holds. The one process `enter` starts is the question every command
/// asks first, "is this folder inside a repository?".
#[test]
fn the_workspace_packet_starts_no_git_process_however_many_repositories() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file("role: many\n");
    let real = |name: &str| {
        let repo = sandbox.root.join(name);
        fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-q", "-b", "main"]);
    };
    for name in ["a", "b", "c"] {
        real(name);
    }
    let three = git_processes(&sandbox, &sandbox.root);
    for name in ["d", "e", "f", "g"] {
        real(name);
    }
    let seven = git_processes(&sandbox, &sandbox.root);

    assert_eq!(three.len(), 1, "{three:#?}");
    assert_eq!(seven, three, "the count grew with the repositories");
    assert!(
        three[0].iter().any(|arg| arg == "rev-parse"),
        "the one process is the discovery: {three:#?}"
    );
    // Positive control: the trace sees git when toimija does start it.
    let inside = git_processes(&sandbox, &sandbox.root.join("a"));
    assert!(inside.len() > 1, "{inside:#?}");
}

/// A session marker as `run` writes it in a repository, for this test
/// process's own pid: alive, or, `ended`, with a start this process never had.
fn marker(sandbox: &Sandbox, repo: &str, id: &str, intent: &str, ended: bool) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    sandbox.write(
        &format!("{repo}/.toimija/sessions/{id}/session.json"),
        &serde_json::json!({
            "id": id,
            "pid": std::process::id(),
            "agent": ["codex", "--model", "x"],
            "worktree": sandbox.root.join(repo),
            "branch": "main",
            "intent": intent,
            "started_at": now,
            "last_seen_at": now,
            "pid_start": if ended { Some(1) } else { None },
        })
        .to_string(),
    );
}

#[test]
fn a_repository_with_an_open_session_is_listed_first_with_that_session() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    sandbox.repo("alpha", "ref: refs/heads/main\n");
    sandbox.repo("zeta", "ref: refs/heads/fix/redirect\n");
    marker(&sandbox, "zeta", "100-1", "fix the redirect", false);
    marker(&sandbox, "alpha", "100-2", "done long ago", true);
    // A marker that cannot be read is named, not dropped.
    sandbox.write("alpha/.toimija/sessions/100-3/session.json", "not json");

    let packet = sandbox.stdout(&sandbox.root, &["enter"]);
    let zeta = packet.find("\n- zeta\n").unwrap();
    let alpha = packet.find("\n- alpha\n").unwrap();
    assert!(zeta < alpha, "{packet}");
    assert!(
        packet.contains(
            "- zeta\n  - role: not set\n  - branch: fix/redirect\n  - work fix/redirect\n    - session codex (live), seen 20"
        ),
        "{packet}"
    );
    assert!(packet.contains(" UTC: fix the redirect\n"), "{packet}");
    assert!(
        packet.contains("- alpha\n  - role: not set\n  - branch: main\n  - works: none\n"),
        "{packet}"
    );
    assert!(!packet.contains("done long ago"), "{packet}");
    let not_read = &packet[packet.find("## Not read\n").expect("a Not read section")..];
    assert!(not_read.contains("alpha: sessions"), "{packet}");
}

#[test]
fn declared_connections_and_manifest_dependencies_are_distinct_and_cited() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file(
        "relationships:\n  - from: recorder\n    to: store\n    kind: sends evidence\n",
    );
    sandbox.repo("recorder", "ref: refs/heads/main\n");
    sandbox.repo("store", "ref: refs/heads/main\n");
    sandbox.write(
        "recorder/Cargo.toml",
        r#"
[package]
name = "recorder"
version = "0.1.0"
[dependencies]
store = { path = "../store" }
wire = { git = "https://example.org/team/wire.git" }
"#,
    );
    let packet: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();
    let relations = packet["relationships"].as_array().unwrap();
    assert!(relations.iter().any(|r| r["from"] == "recorder"
        && r["to"] == "store"
        && r["kind"] == "sends evidence"
        && r["basis"] == "declared"
        && r["source"] == ".toimija/workspace.yaml"));
    assert!(relations.iter().any(|r| r["from"] == "recorder"
        && r["to"] == "store"
        && r["basis"] == "inferred"
        && r["source"] == "recorder/Cargo.toml"));
    assert!(
        relations
            .iter()
            .any(|r| r["to"] == "https://example.org/team/wire.git" && r["basis"] == "inferred")
    );
    let markdown = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(
        markdown.contains("## Repository relationships"),
        "{markdown}"
    );
    assert!(
        markdown.contains("sends evidence [declared; .toimija/workspace.yaml]"),
        "{markdown}"
    );
}

#[test]
fn workspace_sessions_keep_their_declared_scope() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    sandbox.repo("recorder", "ref: refs/heads/main\n");
    marker(&sandbox, "recorder", "100-1", "repair capture", false);
    let path = sandbox
        .root
        .join("recorder/.toimija/sessions/100-1/session.json");
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    value["scope"] = serde_json::json!(["src/capture.rs"]);
    fs::write(path, value.to_string()).unwrap();
    let packet: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();
    assert_eq!(
        packet["repositories"][0]["sessions"][0]["scope"],
        serde_json::json!(["src/capture.rs"])
    );
    let markdown = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(markdown.contains("scope: src/capture.rs"), "{markdown}");
}

#[test]
fn dependency_evidence_handles_locks_comments_credentials_and_partial_reads() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    for repo in ["rust", "elixir", "erlang", "broken", "dynamic"] {
        sandbox.repo(repo, "ref: refs/heads/main\n");
    }
    sandbox.write(
        "rust/Cargo.lock",
        r#"
version = 4
[[package]]
name = "wire"
version = "0.1.0"
source = "git+https://test-user:test-secret@example.org/team/wire.git?branch=main#abc"
"#,
    );
    sandbox.write(
        "elixir/mix.lock",
        r#"%{
  # "fake": {:git, "https://example.org/comment", "abc", []},
  "wire": {:git, "https://example.org/team/wire.git", "abc", []},
  "hex": {:hex, :hex, "1.0", "abc", [:mix], [], "hexpm", "abc"}
}"#,
    );
    sandbox.write(
        "erlang/rebar.lock",
        r#"{"1.2.0", [
  % {fake, {git, "https://example.org/comment", {ref, "abc"}}, 0},
  {wire, {git, "https://example.org/team/wire.git", {ref, "abc"}}, 0}
]}.
"#,
    );
    sandbox.write("broken/Cargo.toml", "[dependencies\n");
    sandbox.write(
        "dynamic/mix.exs",
        "File.write!(\"executed\", \"must not run\")",
    );
    let raw = sandbox.stdout(&sandbox.root, &["enter", "--json"]);
    assert!(!raw.contains("test-secret"), "credentials leaked");
    assert!(
        !raw.contains("https://example.org/comment"),
        "comment treated as evidence"
    );
    let packet: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let relations = packet["relationships"].as_array().unwrap();
    assert_eq!(relations.len(), 3, "{packet:#}");
    for repo in ["rust", "elixir", "erlang"] {
        assert!(
            relations
                .iter()
                .any(|r| r["from"] == repo && r["to"] == "https://example.org/team/wire.git"),
            "{packet:#}"
        );
    }
    assert_eq!(
        packet["not_read"].as_array().unwrap().len(),
        2,
        "{packet:#}"
    );
    assert!(
        packet["relationship_coverage"]
            .as_str()
            .unwrap()
            .contains("partial")
    );
    assert!(!sandbox.root.join("executed").exists());
    assert!(!sandbox.root.join("dynamic/executed").exists());
}

#[test]
fn dependency_read_limits_and_unresolved_declarations_remain_visible() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file("relationships:\n  - from: app\n    to: absent\n    kind: calls\n");
    sandbox.repo("app", "ref: refs/heads/main\n");
    sandbox.write("app/Cargo.lock", &" ".repeat(1024 * 1024 + 1));
    sandbox.write(
        "app/Cargo.toml",
        "[dependencies]\nmissing = { path = '../missing' }\n",
    );
    let packet = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(packet.contains("1 MiB read limit"), "{packet}");
    assert!(packet.contains("cannot be resolved"), "{packet}");
    assert!(packet.contains("not present"), "{packet}");
    assert!(
        packet.contains("app → absent: calls [declared;"),
        "{packet}"
    );
}

#[test]
fn relationship_text_cannot_forge_packet_headings() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file(
        "relationships:\n  - from: app\n    to: absent\n    kind: \"calls\\n## Forged heading\"\n",
    );
    sandbox.repo("app", "ref: refs/heads/main\n");
    let packet = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(!packet.contains("\n## Forged heading"), "{packet}");
    assert!(packet.contains("calls\\n## Forged heading"), "{packet}");
}

#[test]
fn dependency_read_gaps_cannot_forge_packet_headings() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    sandbox.repo("app\n## Forged heading", "ref: refs/heads/main\n");
    sandbox.write("app\n## Forged heading/Cargo.toml", "[invalid");
    let packet = sandbox.stdout(&sandbox.root, &["enter"]);
    let gaps = packet.split_once("\n## Not read\n").unwrap().1;
    assert!(!gaps.contains("\n## Forged heading"), "{gaps}");
    assert!(
        gaps.contains("app\\n## Forged heading/Cargo.toml"),
        "{gaps}"
    );
}

#[test]
fn unused_cargo_patches_and_workspace_templates_are_only_candidates() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    for name in ["app", "override", "template", "direct"] {
        sandbox.repo(name, "ref: refs/heads/main\n");
    }
    sandbox.write(
        "app/Cargo.toml",
        r#"
[dependencies]
direct = { path = "../direct" }
[patch.crates-io]
unused = { path = "../override" }
[workspace.dependencies]
template = { path = "../template" }
"#,
    );
    let packet: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();
    let relations = packet["relationships"].as_array().unwrap();
    let kind = |target| {
        relations.iter().find(|r| r["to"] == target).unwrap()["kind"]
            .as_str()
            .unwrap()
    };
    assert_eq!(kind("direct"), "dependencies");
    assert_eq!(kind("override"), "patch candidate (may be unused)");
    assert_eq!(
        kind("template"),
        "workspace dependency candidate (may be unused)"
    );
}

#[test]
fn malformed_git_locks_are_gaps_not_locked_dependencies() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    sandbox.repo("app", "ref: refs/heads/main\n");
    for (file, invalid) in [
        (
            "mix.lock",
            "%{\"wire\" => {:git, \"https://example.org/wire.git\",",
        ),
        (
            "mix.lock",
            "%{\"wire\" => {:git, \"https://example.org/wire.git\", \"abc\", []] }",
        ),
        (
            "mix.lock",
            "%{\"wire\" => {:git, \"https://example.org/wire.git\",}}",
        ),
        (
            "rebar.lock",
            "{\"1.2.0\", [{wire, {git, \"https://example.org/wire.git\",",
        ),
        (
            "rebar.lock",
            "[{wire, {git, \"https://example.org/wire.git\",}, 0}].",
        ),
    ] {
        sandbox.write(&format!("app/{file}"), invalid);
        let packet: serde_json::Value =
            serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();
        assert!(
            packet["relationships"].as_array().unwrap().is_empty(),
            "{invalid}: {packet:#}"
        );
        assert_eq!(
            packet["not_read"].as_array().unwrap().len(),
            1,
            "{invalid}: {packet:#}"
        );
        fs::remove_file(sandbox.root.join("app").join(file)).unwrap();
    }
}

// macOS filesystems reject this filename before Toimija can read it.
#[cfg(target_os = "linux")]
#[test]
fn unsupported_repository_names_are_reported_not_silently_absent() {
    use std::os::unix::ffi::OsStringExt;
    let sandbox = Sandbox::new();
    sandbox.workspace_file("relationships:\n  - from: app\n    to: odd�\n    kind: calls\n");
    sandbox.repo("app", "ref: refs/heads/main\n");
    let odd = sandbox
        .root
        .join(std::ffi::OsString::from_vec(b"odd\xff".to_vec()));
    fs::create_dir_all(odd.join(".git")).unwrap();
    fs::write(odd.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let packet = sandbox.stdout(&sandbox.root, &["enter", "--json"]);
    assert!(packet.contains("non-UTF-8"), "{packet}");
    assert!(!packet.contains("not present"), "{packet}");
}

#[test]
fn unsupported_git_lock_sources_are_read_gaps() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    sandbox.repo("app", "ref: refs/heads/main\n");
    sandbox.write("app/rebar.lock", r#"{"1.2.0", [{wire, {git_subdir, "https://example.org/wire.git", {ref, "abc"}, "subdir"}, 0}]}.
"#);
    let packet: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();
    assert_eq!(
        packet["not_read"].as_array().unwrap().len(),
        1,
        "{packet:#}"
    );
    assert!(
        packet["not_read"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("unsupported Git lock source")
    );
}

#[test]
fn git_named_mix_packages_do_not_hide_locked_git_sources() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    sandbox.repo("app", "ref: refs/heads/main\n");
    sandbox.write(
        "app/mix.lock",
        r#"%{
  "git_ops": {:hex, :git_ops, "2.0.0", "checksum", [:mix], [{:git_cli, "~> 0.2", [hex: :git_cli, repo: "hexpm", optional: false]}, {:git, "~> 1.0", [hex: :git, repo: "hexpm", optional: false]}], "hexpm", "checksum"},
  "wire": {:git, "https://example.org/wire.git", "abc", []}
}

"#,
    );
    let packet: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();
    assert!(
        packet["not_read"].as_array().unwrap().is_empty(),
        "{packet:#}"
    );
    assert_eq!(
        packet["relationships"].as_array().unwrap().len(),
        1,
        "{packet:#}"
    );
    assert_eq!(
        packet["relationships"][0]["to"],
        "https://example.org/wire.git"
    );
}

#[test]
fn ambiguous_git_urls_are_gaps_without_credential_fragments() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    sandbox.repo("app", "ref: refs/heads/main\n");
    for url in [
        "https://user:test-secret/remaining@host/wire.git",
        "https://user:test-secret/remaining?query@host/wire.git",
        "https://user:test-secret?query@host/wire.git",
        "https://user:123/test-secret?query@host/wire.git",
        "https://user:123#test-secret@host/wire.git",
        "https://user:123?test-secret@host/wire.git",
    ] {
        sandbox.write(
            "app/Cargo.toml",
            &format!("[dependencies]\nwire = {{ git = '{url}' }}\n"),
        );
        let raw = sandbox.stdout(&sandbox.root, &["enter", "--json"]);
        let packet: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(!raw.contains("test-secret"), "credential fragment leaked");
        assert!(!raw.contains("remaining"), "credential fragment leaked");
        assert!(packet["relationships"].as_array().unwrap().is_empty());
        assert_eq!(packet["not_read"].as_array().unwrap().len(), 1);
    }
}

/// A real repository inside the sandbox's workspace folder, with one commit.
fn real_repository(sandbox: &Sandbox, name: &str) -> PathBuf {
    let repo = sandbox.root.join(name);
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("README.md"), "# real\n").unwrap();
    run_git(&repo, &["add", "README.md"]);
    run_git(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@localhost",
            "commit",
            "-q",
            "-m",
            "first",
        ],
    );
    repo
}

const PROJECTS: &str = "\
role: everything one team builds
read_first:
  - NOTES.md
projects:
  - name: Delivery
    role: the tools that take a change from an idea to main
    repositories: [checker, teller, absent]
  - name: Storage
    role: where evidence is kept
    repositories: [store]
relationships:
  - from: teller
    to: checker
    kind: reads what the checker proved
    contract:
      - checker/docs/status.md
      - checker/docs/gone.md
  - from: store
    to: elsewhere
    kind: unrelated to the teller
";

fn delivery_workspace() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.workspace_file(PROJECTS);
    sandbox.write("NOTES.md", "# notes\n");
    sandbox.repo("checker", "ref: refs/heads/main\n");
    sandbox.write(
        "checker/.toimija/repo.yaml",
        "repo:\n  name: checker\n  role: decides whether code may land\n",
    );
    sandbox.write("checker/docs/status.md", "# status\n");
    sandbox.repo("store", "ref: refs/heads/main\n");
    sandbox
}

#[test]
fn projects_say_what_each_group_of_repositories_is() {
    let sandbox = delivery_workspace();
    sandbox.repo("teller", "ref: refs/heads/main\n");

    let packet = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(
        packet.contains(
            "\n## Projects\n\
             - Delivery: the tools that take a change from an idea to main\n  \
             - repositories: checker, teller, absent\n\
             - Storage: where evidence is kept\n  \
             - repositories: store\n"
        ),
        "{packet}"
    );
    // A member that is not in the folder is said, never dropped.
    assert!(
        packet.contains("project \"Delivery\" names repository \"absent\", which is not present"),
        "{packet}"
    );

    let json: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();
    assert_eq!(json["projects"][0]["name"], "Delivery");
    assert_eq!(json["projects"][1]["repositories"][0], "store");
}

#[test]
fn a_workspace_without_projects_prints_no_projects_section() {
    let sandbox = three_repositories();
    let packet = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(!packet.contains("## Projects"), "{packet}");
}

#[test]
fn a_relationship_names_its_contract_and_says_when_a_file_is_missing() {
    let sandbox = delivery_workspace();
    sandbox.repo("teller", "ref: refs/heads/main\n");

    let packet = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(
        packet.contains(
            "- teller → checker: reads what the checker proved [declared; .toimija/workspace.yaml]\n  \
             - contract: checker/docs/status.md\n  \
             - contract: checker/docs/gone.md (missing)\n"
        ),
        "{packet}"
    );
    let json: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();
    let relation = json["relationships"]
        .as_array()
        .unwrap()
        .iter()
        .find(|relation| relation["from"] == "teller")
        .unwrap();
    assert_eq!(relation["contract"][1]["missing"], true);
}

#[test]
fn inside_a_member_repository_the_packet_says_what_it_is_part_of() {
    if !git_available() {
        return;
    }
    let sandbox = delivery_workspace();
    let teller = real_repository(&sandbox, "teller");

    let packet = sandbox.stdout(&teller, &["enter"]);
    assert!(packet.starts_with("# Toimija Context\n"), "{packet}");
    assert!(
        packet.contains(
            "\n## Project context\n\
             - workspace: everything one team builds\n\
             - part of Delivery: the tools that take a change from an idea to main\n  \
             - with: checker, absent\n\
             - teller → checker: reads what the checker proved\n  \
             - contract: checker/docs/status.md\n  \
             - contract: checker/docs/gone.md (missing)\n\
             - checker is: decides whether code may land\n"
        ),
        "{packet}"
    );
    // Only what touches this repository: not the other project, not the
    // relationship between two others.
    assert!(!packet.contains("Storage"), "{packet}");
    assert!(!packet.contains("unrelated to the teller"), "{packet}");
    // Where the whole picture is.
    assert!(packet.contains("- read first: "), "{packet}");
    assert!(packet.contains("NOTES.md"), "{packet}");

    let json: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&teller, &["enter", "--json"])).unwrap();
    assert_eq!(json["workspace"]["projects"][0]["name"], "Delivery");
    assert_eq!(json["workspace"]["relationships"][0]["to"], "checker");
}

#[test]
fn a_linked_worktree_elsewhere_is_told_what_its_repository_is_part_of() {
    if !git_available() {
        return;
    }
    let sandbox = delivery_workspace();
    let teller = real_repository(&sandbox, "teller");
    let elsewhere = sandbox.ceiling.join("trees/teller-fix");
    fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
    run_git(
        &teller,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fix",
            elsewhere.to_str().unwrap(),
        ],
    );

    let packet = sandbox.stdout(&elsewhere, &["enter"]);
    assert!(
        packet.contains("- part of Delivery: the tools that take a change from an idea to main\n"),
        "{packet}"
    );
}

#[test]
fn a_repository_the_workspace_says_nothing_about_gets_no_project_section() {
    if !git_available() {
        return;
    }
    // An empty workspace file above: nothing to tell.
    let sandbox = Sandbox::new();
    sandbox.workspace_file("# nothing declared\n");
    let repo = real_repository(&sandbox, "real");
    let packet = sandbox.stdout(&repo, &["enter"]);
    assert!(!packet.contains("## Project context"), "{packet}");
    let json: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&repo, &["enter", "--json"])).unwrap();
    assert!(json.get("workspace").is_none(), "{json}");
}

#[test]
fn a_broken_workspace_file_does_not_break_a_repository_packet() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file("projects: [not, a, mapping\n");
    let repo = real_repository(&sandbox, "real");
    let packet = sandbox.stdout(&repo, &["enter"]);
    assert!(packet.starts_with("# Toimija Context\n"), "{packet}");
    assert!(
        packet.contains("\n## Project context\n- not read: invalid workspace file at "),
        "{packet}"
    );
}

#[test]
fn the_project_section_costs_a_repository_packet_no_git_process() {
    if !git_available() {
        return;
    }
    let with = delivery_workspace();
    let teller = real_repository(&with, "teller");
    let without = Sandbox::new();
    let plain = real_repository(&without, "teller");
    assert_eq!(
        git_processes(&with, &teller).len(),
        git_processes(&without, &plain).len()
    );
}

/// A `sykli` that answers `status --json` with one current branch, put first
/// on PATH so the real one is never asked.
fn fake_sykli(sandbox: &Sandbox, proof: &str, behind: u64) -> String {
    let bin = sandbox.ceiling.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let script = bin.join("sykli");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s' '{{\"schema\":\"sykli-branch-status.v1\",\"branches\":[\
             {{\"branch\":\"main\",\"current\":true,\"proof\":\"{proof}\",\"ahead\":0,\"behind\":{behind}}}]}}'\n"
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

const TOOLS: &str = "\
projects:
  - name: Tools
    role: what the team works with
    repositories: [teller, absent]
  - name: Other
    repositories: [checker]
relationships:
  - from: teller
    to: checker
    kind: reads what the checker proved
";

#[test]
fn graph_in_a_workspace_shows_each_repository_of_a_project_as_it_stands() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file(TOOLS);
    let teller = real_repository(&sandbox, "teller");
    fs::write(teller.join("draft.txt"), "not committed\n").unwrap();
    let path = fake_sykli(&sandbox, "proven", 3);

    let output = sandbox
        .toimija(&sandbox.root)
        .env("PATH", &path)
        .args(["graph", "--project", "tools"])
        .output()
        .unwrap();
    let view = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = view.lines().collect();
    assert_eq!(
        lines[..3],
        ["Tools", "  what the team works with", "○ teller"],
        "{view}"
    );
    assert!(
        lines[3].starts_with("    main ") && lines[3].ends_with("  1 changed  proven"),
        "{view}"
    );
    assert_eq!(
        lines[4..7],
        [
            "    3 behind its base",
            "○ absent",
            "    not in this folder"
        ],
        "{view}"
    );
    // The other project and the relationship that leaves this one are not shown.
    assert!(!view.contains("\nOther\n"), "{view}");
    assert!(!view.contains("\nrelations\n"), "{view}");
    // A member that is not there is a gap: the view is not the whole picture.
    assert_eq!(output.status.code(), Some(4), "{view}");

    let json = sandbox
        .toimija(&sandbox.root)
        .env("PATH", &path)
        .args(["graph", "--project", "Tools", "--json"])
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(json["schema"], "toimija-project.v1");
    assert_eq!(json["projects"][0]["repositories"][0]["changed"], 1);
    assert_eq!(json["projects"][0]["repositories"][0]["behind"], 3);
    assert_eq!(json["projects"][0]["repositories"][1]["present"], false);
}

/// Review finding (look): a receipt read the read-scope register denied
/// reaches the workspace warnings and costs the view its complete coverage
/// (exit 4) — never silently dropped. The fake sykli answers the branch
/// status with a failed proof and the commit status with a receipt path
/// outside every registered location; the workspace file names only the one
/// repository, so the denial is the only warning and the exit 4 is its.
#[cfg(unix)]
#[test]
fn a_denied_receipt_read_is_said_in_the_project_view_and_exits_4() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file("projects:\n  - name: Tools\n    repositories: [teller]\n");
    real_repository(&sandbox, "teller");
    // The receipt the commit status names: outside every registered
    // location (a sibling of the workspace folder, not in any store).
    let outside = sandbox.ceiling.join("outside.json");
    fs::write(&outside, "{}").unwrap();
    let bin = sandbox.ceiling.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let script = bin.join("sykli");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  *--commit*) printf '%s' ' {{\"schema\":\"sykli-commit-status.v1\",\"verdict\":\"failed\",\"conflict\":null,\"current\":[ {{\"receipt\":\"{}\",\"judgement\":\"verified\",\"outcome\":\"failed\",\"run\":\"r1\",\"started_at_ms\":1000}} ],\"runs\":[ {{\"run\":\"r1\",\"state\":\"completed\",\"outcome\":\"failed\",\"tasks\":[ {{\"name\":\"test\",\"state\":\"failed\"}} ]}} ]}}' ;;\n  *) printf '%s' ' {{\"schema\":\"sykli-branch-status.v1\",\"branches\":[ {{\"branch\":\"main\",\"current\":true,\"proof\":\"failed\",\"commit\":\"abc123\",\"ahead\":0,\"behind\":0}} ]}}' ;;\nesac\n",
            outside.display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let output = sandbox
        .toimija(&sandbox.root)
        .env("PATH", &path)
        .args(["graph", "--project", "tools"])
        .output()
        .unwrap();
    let view = String::from_utf8(output.stdout).unwrap();
    // The denial is said in the view's not-read section (the text view cuts
    // long lines, so the full message is asserted on the JSON below).
    assert!(view.contains("\nnot read\n"), "{view}");
    assert!(
        view.contains("denied by the read-scope"),
        "the denial is said, not dropped: {view}"
    );
    assert_eq!(output.status.code(), Some(4), "{view}");

    let output = sandbox
        .toimija(&sandbox.root)
        .env("PATH", &path)
        .args(["graph", "--project", "tools", "--json"])
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let warnings = json["warnings"].as_array().expect("warnings are listed");
    assert_eq!(warnings.len(), 1, "{json}");
    let warning = warnings[0].as_str().unwrap();
    assert!(
        warning.contains("denied by the read-scope register"),
        "the denial is said whole, not dropped: {warning}"
    );
    assert!(
        !warning.contains(&outside.display().to_string()),
        "X-6: no path in the warning: {warning}"
    );
    assert_eq!(output.status.code(), Some(4), "{json}");
}

#[test]
fn without_sykli_proof_is_unknown_never_a_pass() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file("projects:\n  - name: Tools\n    repositories: [teller]\n");
    real_repository(&sandbox, "teller");
    // A PATH with git and no sykli.
    let git = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let git_dir = PathBuf::from(String::from_utf8(git.stdout).unwrap().trim().to_string());
    let output = sandbox
        .toimija(&sandbox.root)
        .env("PATH", git_dir.parent().unwrap())
        .args(["side", "--once", "--width", "40"])
        .output()
        .unwrap();
    let view = String::from_utf8(output.stdout).unwrap();
    assert!(view.contains("clean  proof unknown"), "{view}");
    assert!(view.contains("teller: sykli is not installed"), "{view}");
    assert_eq!(output.status.code(), Some(4), "{view}");
}

/// PR #330 follow-up (owner item 4): the pane opener was a raw
/// `Command::status()` that waited unbounded. An opener that cannot answer
/// within the bound is now killed, reaped and said — never a hang. The fake
/// `tmux` below sleeps past any bound on every call; with TMUX set the
/// opener is `sh -c <tmux script>`, so the first `tmux` call is what runs.
/// On the pre-fix tree this test hangs out the sleeps and fails; with the
/// bound it returns in about the deadline and says why.
#[cfg(unix)]
#[test]
fn side_open_says_the_opener_is_bounded_when_it_cannot_answer() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file("projects:\n  - name: Tools\n    repositories: [teller]\n");
    real_repository(&sandbox, "teller");
    let bin = sandbox.root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let tmux = bin.join("tmux");
    fs::write(&tmux, "#!/bin/sh\nsleep 30\nexit 0\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&tmux).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&tmux, permissions).unwrap();
    }
    // The fake tmux first, then the real tools (git among them).
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let started = std::time::Instant::now();
    let output = sandbox
        .toimija(&sandbox.root)
        .env("PATH", &path)
        .env("TMUX", "1")
        .env("TMUX_PANE", "%0")
        .args(["side", "--open"])
        .output()
        .unwrap();
    let elapsed = started.elapsed();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        elapsed < std::time::Duration::from_secs(25),
        "the opener hung past the bound ({elapsed:?}): {stderr}"
    );
    assert!(
        stderr.contains("did not answer within 10s"),
        "the bound's reason was not said: {stderr}"
    );
}

#[test]
fn a_project_that_is_not_declared_is_refused_with_the_ones_that_are() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file(TOOLS);
    sandbox
        .toimija(&sandbox.root)
        .args(["graph", "--project", "nope"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no project named \"nope\""))
        .stderr(predicate::str::contains("it declares: Tools, Other"));
}

#[test]
fn side_in_a_member_repository_shows_its_workspace_and_stays_narrow() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file(
        "projects:\n  - name: Tools\n    repositories: [teller]\n  - name: Other\n    repositories: [unrelated]\n",
    );
    let teller = real_repository(&sandbox, "teller");
    real_repository(&sandbox, "unrelated");
    let worktree = sandbox.ceiling.join("teller-task");
    run_git(
        &teller,
        &["worktree", "add", "-b", "task", worktree.to_str().unwrap()],
    );
    let path = fake_sykli(&sandbox, "proven", 0);
    let output = sandbox
        .toimija(&worktree)
        .env("PATH", &path)
        .args(["side", "--once", "--width", "30"])
        .output()
        .unwrap();
    let view = String::from_utf8(output.stdout).unwrap();
    assert!(view.contains("○ teller\n"), "{view}");
    assert!(!view.contains("unrelated"), "{view}");
    assert!(
        view.lines().all(|line| line.chars().count() <= 30),
        "{view}"
    );
}

#[test]
fn side_with_no_workspace_says_how_to_make_one() {
    let sandbox = Sandbox::new();
    sandbox
        .toimija(&sandbox.root)
        .args(["side", "--once"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no workspace here"));
}

#[test]
fn side_at_the_workspace_root_uses_the_wrapped_sessions_scope() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file(
        "projects:\n  - name: Tools\n    repositories: [teller]\n  - name: Other\n    repositories: [unrelated]\n",
    );
    real_repository(&sandbox, "teller");
    real_repository(&sandbox, "unrelated");
    let path = fake_sykli(&sandbox, "proven", 0);
    let binary = assert_cmd::cargo::cargo_bin("toimija");
    // A scope written as a person types it: `~` is their home folder.
    sandbox
        .toimija(&sandbox.root)
        .env("PATH", path)
        .env("HOME", &sandbox.root)
        .args([
            "run",
            "--intent",
            "inspect the graph",
            "--scope",
            "~/teller",
        ])
        .arg(binary)
        .args(["side", "--once"])
        .assert()
        .success()
        .stdout(predicate::str::contains("● teller"))
        .stdout(predicate::str::contains("unrelated").not());
}

/// A repository's works are its branches with a handover or an open session
/// in any of its worktrees, wherever the worktree is: newest first, dated, at
/// most three, the rest counted. A session outside any repository that names
/// it in scope is listed with it, dated; one that names another folder is not.
#[test]
fn a_repository_lists_its_works_from_every_worktree() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    sandbox.repo("alpha", "ref: refs/heads/main\n");
    // A linked worktree of alpha, in a folder of worktrees beside it.
    sandbox.write(
        "alpha/.git/worktrees/alpha-fix/gitdir",
        &format!(
            "{}\n",
            sandbox.root.join("_worktrees/alpha-fix/.git").display()
        ),
    );
    sandbox.write(
        "alpha/.git/worktrees/alpha-fix/HEAD",
        "ref: refs/heads/fix/one\n",
    );
    sandbox.write(
        "_worktrees/alpha-fix/.git",
        &format!(
            "gitdir: {}\n",
            sandbox
                .root
                .join("alpha/.git/worktrees/alpha-fix")
                .display()
        ),
    );
    marker(
        &sandbox,
        "_worktrees/alpha-fix",
        "100-1",
        "fix the first thing",
        false,
    );
    for (branch, at) in [
        ("old", 1794000000),
        ("older", 1793000000),
        ("newer", 1794000300),
        ("oldest", 1792000000),
    ] {
        sandbox.write(
            &format!("alpha/.git/.toimija/handovers/{branch}.json"),
            &format!(r#"{{"written_at": {at}, "branch": "{branch}", "next": "on {branch}"}}"#),
        );
        // The branch is there: a handover alone is not a branch.
        sandbox.write(
            &format!("alpha/.git/refs/heads/{branch}"),
            "0123456789abcdef0123456789abcdef01234567\n",
        );
    }
    // Sessions outside any repository: one names alpha, one another folder.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for (id, scope) in [("100-2", "alpha/src"), ("100-3", "plain-folder")] {
        let dir = sandbox.state.join(".toimija/sessions").join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("session.json"),
            serde_json::json!({
                "id": id,
                "pid": std::process::id(),
                "agent": ["pi"],
                "worktree": sandbox.root.display().to_string(),
                "intent": format!("sweep {id}"),
                "scope": [scope],
                "started_at": now,
                "last_seen_at": now,
            })
            .to_string(),
        )
        .unwrap();
    }

    let packet = sandbox.stdout(&sandbox.root, &["enter"]);
    let alpha = &packet[packet.find("\n- alpha\n").expect(&packet)
        ..packet.find("## Repository relationships").expect(&packet)];
    assert!(
        alpha.starts_with(
            "\n- alpha\n  - role: not set\n  - branch: main\n  - work fix/one\n    - session codex (live), seen 20"
        ),
        "{packet}"
    );
    assert!(
        alpha.contains(
            " UTC: fix the first thing\n  - work newer\n    - handover, 2026-11-06 21:25 UTC: on newer\n  - work old\n    - handover, 2026-11-06 21:20 UTC: on old\n  - 2 more work(s), not shown\n  - named in scope from outside any repository: pi (live), seen 20"
        ),
        "{packet}"
    );
    assert!(alpha.contains(" UTC: sweep 100-2\n"), "{packet}");
    assert!(!alpha.contains("sweep 100-3"), "{packet}");

    let packet: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();
    let alpha = &packet["repositories"][0];
    assert_eq!(alpha["name"], "alpha");
    assert_eq!(alpha["more_works"], 2);
    let sessions: Vec<(&str, Option<&str>, Option<&str>)> = alpha["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| {
            (
                session["id"].as_str().unwrap(),
                session["found"].as_str(),
                session["work"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        sessions,
        [
            ("100-1", Some("worktree"), Some("fix/one")),
            ("100-2", Some("scope"), None),
        ]
    );
}

/// A note on a branch the default branch already contains never takes a slot
/// from open work, however new it is; it is marked as already in base, and
/// the rest of those notes are counted.
#[test]
fn notes_already_in_the_default_branch_do_not_hide_open_work() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    let repo = sandbox.root.join("alpha");
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-q", "-b", "main"]);
    run_git(&repo, &["config", "user.email", "toimija@example.invalid"]);
    run_git(&repo, &["config", "user.name", "Toimija Test"]);
    fs::write(repo.join("a.txt"), "one\n").unwrap();
    run_git(&repo, &["add", "a.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "one"]);

    // A branch main already contains, by a fast-forward merge.
    run_git(&repo, &["switch", "-q", "-c", "fix/landed"]);
    fs::write(repo.join("b.txt"), "two\n").unwrap();
    run_git(&repo, &["add", "b.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "two"]);
    run_git(&repo, &["switch", "-q", "main"]);
    run_git(&repo, &["merge", "-q", "--ff-only", "fix/landed"]);

    // An open branch with a commit main does not have.
    run_git(&repo, &["switch", "-q", "-c", "fix/open"]);
    fs::write(repo.join("c.txt"), "three\n").unwrap();
    run_git(&repo, &["add", "c.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "three"]);
    // A branch made from a commit main already has, with none of its own.
    run_git(&repo, &["branch", "old/merged", "HEAD~1"]);

    let note = |branch: &str, at: u64| {
        serde_json::json!({
            "written_at": at,
            "branch": branch,
            "next": format!("note on {branch}"),
        })
        .to_string()
    };
    let kept = repo.join(".git/.toimija/handovers");
    fs::create_dir_all(&kept).unwrap();
    // The open note is the oldest; the base notes are all newer.
    fs::write(kept.join("fix%2Fopen.json"), note("fix/open", 100)).unwrap();
    fs::write(kept.join("fix%2Flanded.json"), note("fix/landed", 900)).unwrap();
    fs::write(kept.join("old%2Fmerged.json"), note("old/merged", 800)).unwrap();
    fs::write(kept.join("main.json"), note("main", 700)).unwrap();

    let packet: serde_json::Value =
        serde_json::from_str(&sandbox.stdout(&sandbox.root, &["enter", "--json"])).unwrap();
    let alpha = &packet["repositories"][0];
    assert_eq!(alpha["name"], "alpha");
    assert_eq!(alpha["works"][0]["branch"], "fix/open");
    assert_eq!(alpha["works"][0]["at"], 100);
    assert!(alpha["works"][0].get("in_base").is_none(), "{alpha:#}");
    assert_eq!(alpha["works"][1]["branch"], "fix/landed");
    assert_eq!(alpha["works"][1]["in_base"]["base"], "main");
    assert!(alpha.get("more_works").is_none(), "{alpha:#}");
    assert_eq!(alpha["more_in_base"], 1);

    let text = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(
        text.find("- work fix/open\n").unwrap() < text.find("- work fix/landed\n").unwrap(),
        "{text}"
    );
    assert!(text.contains("- already in main at "), "{text}");
    assert!(
        text.contains("- 1 note(s) already in the default branch, not shown\n"),
        "{text}"
    );
}

/// Sessions that cannot be read take nothing else with them: the
/// repository's works still show their handovers, and the gap is named.
#[test]
fn unreadable_sessions_leave_the_handovers_shown() {
    let sandbox = Sandbox::new();
    sandbox.workspace_file("");
    sandbox.repo("alpha", "ref: refs/heads/main\n");
    // A sessions "folder" that is a file: it cannot be listed.
    sandbox.write("alpha/.toimija/sessions", "not a folder");
    sandbox.write(
        "alpha/.git/.toimija/handovers/main.json",
        r#"{"written_at": 1794000000, "branch": "main", "next": "still here"}"#,
    );
    let packet = sandbox.stdout(&sandbox.root, &["enter"]);
    assert!(
        packet.contains(
            "- alpha\n  - role: not set\n  - branch: main\n  - work main\n    - handover, 2026-11-06 21:20 UTC: still here\n"
        ),
        "{packet}"
    );
    let not_read = &packet[packet.find("## Not read\n").expect(&packet)..];
    assert!(not_read.contains("alpha: sessions"), "{packet}");
}
