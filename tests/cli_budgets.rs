//! How many git processes each command starts, pinned exactly.
//!
//! A command discovers its worktree once (one `git rev-parse` names the root,
//! the git dir, the common dir and whether the repository is shallow), reads
//! `git status --porcelain=v2 --branch` once (HEAD, the branch, the upstream
//! and ahead/behind are in its headers), and reads nothing its output does not
//! show. A change to any count below is a change to the budget, made here on
//! purpose. Counted the way an operator counts them: Git's own trace2 event
//! stream (`GIT_TRACE2_EVENT`), one `"event":"start"` per process.
//!
//! The scenario is a repository as the fleet has them: cloned from a forge
//! (`origin/HEAD` set), on a feature branch with an upstream and one commit of
//! its own, with staged, unstaged and untracked changes. Git runs with no
//! configuration from the machine, so a global `core.fsmonitor`, say, cannot
//! add processes of its own.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use tempfile::TempDir;

mod common;
use common::git_available;
use common::scenarios::{self, HERMETIC_GIT_ENV};

struct Sandbox {
    _temp: TempDir,
    home: PathBuf,
    cwd: PathBuf,
    traces: std::cell::Cell<usize>,
}

impl Sandbox {
    fn new(scenario: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let cwd = scenarios::build(scenario, &work);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        Self {
            _temp: temp,
            home,
            cwd,
            traces: std::cell::Cell::new(0),
        }
    }

    /// Every git process `toimija <args>` starts, each argv without the
    /// program, and what it printed on stderr. The exit code must be `code`.
    fn git_processes(&self, args: &[&str], code: i32) -> (Vec<Vec<String>>, String) {
        self.git_processes_in(&self.cwd, args, code).0
    }

    /// The same, in `dir`, with what it printed on stdout too.
    fn git_processes_in(
        &self,
        dir: &std::path::Path,
        args: &[&str],
        code: i32,
    ) -> ((Vec<Vec<String>>, String), String) {
        self.git_processes_with(dir, args, code, None, &[])
    }

    /// The same, with the session handshake set and extra environment — for
    /// `intent`, which speaks for a wrapped session, and for the env shadow
    /// gates. What T-9 pins: the shadow gates add no git process.
    fn git_processes_with(
        &self,
        dir: &std::path::Path,
        args: &[&str],
        code: i32,
        session: Option<&str>,
        extra_env: &[(&str, &str)],
    ) -> ((Vec<Vec<String>>, String), String) {
        let trace = self.home.join(format!("trace-{}.json", self.traces.get()));
        self.traces.set(self.traces.get() + 1);
        let mut command = Command::new(env!("CARGO_BIN_EXE_toimija"));
        command
            .arg("-q")
            .args(args)
            .current_dir(dir)
            .envs(HERMETIC_GIT_ENV)
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", self.home.join("state"))
            .env("TOIMIJA_STATE_DIR", self.home.join("toimija"))
            .env("GIT_TRACE2_EVENT", &trace)
            .env_remove("TOIMIJA_RUN")
            .stdin(Stdio::null());
        // The default-off shadow gates are scrubbed, never inherited from
        // the caller's shell (common::DEFAULT_OFF_GATE_ENV); the probes
        // below set them explicitly, after the scrub.
        common::scrub_default_off_gates_std(&mut command);
        match session {
            Some(id) => {
                command.env("TOIMIJA_SESSION", id);
            }
            None => {
                command.env_remove("TOIMIJA_SESSION");
            }
        }
        for (key, value) in extra_env {
            command.env(key, value);
        }
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(
            output.status.code(),
            Some(code),
            "toimija {args:?}: {stderr}"
        );
        let calls = std::fs::read_to_string(&trace)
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
            .collect();
        (
            (calls, stderr),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )
    }

    fn assert_budget(&self, args: &[&str], code: i32, budget: usize) -> Vec<Vec<String>> {
        let (calls, _) = self.git_processes(args, code);
        assert_eq!(calls.len(), budget, "toimija {args:?}: {calls:#?}");
        calls
    }
}

/// The git subcommand of an argv, past global options such as
/// `--no-optional-locks`.
fn verb(argv: &[String]) -> &str {
    argv.iter()
        .map(String::as_str)
        .find(|arg| !arg.starts_with('-'))
        .unwrap_or("")
}

fn verbs(calls: &[Vec<String>]) -> Vec<&str> {
    calls.iter().map(|argv| verb(argv)).collect()
}

/// The packet: the discovery, `status`, the base (`origin/HEAD`), the
/// merge-base, the branch diff, the recent commits, and the one
/// `for-each-ref` that says which branches the base already contains.
const PACKET: [&str; 7] = [
    "rev-parse",
    "status",
    "symbolic-ref",
    "merge-base",
    "diff",
    "log",
    "for-each-ref",
];

#[test]
fn the_packet_commands_read_the_worktree_once() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new("dirty");
    for args in [
        &["enter", "--json"][..],
        &["enter"],
        &["enter", "--for-diff"],
    ] {
        let calls = sandbox.assert_budget(args, 0, 7);
        assert_eq!(verbs(&calls), PACKET, "toimija {args:?}: {calls:#?}");
    }
}

/// What ohjaa asks every repository: what it says it is, the packet's `repo`
/// object, for one git process where the packet costs six.
#[test]
fn the_identity_costs_one_git_process() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new("dirty");
    let calls = sandbox.assert_budget(&["enter", "--identity", "--json"], 0, 1);
    assert_eq!(calls[0], ["rev-parse", "--show-toplevel"]);
}

#[test]
fn the_reports_find_the_root_once() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new("dirty");
    for args in [&["sessions", "--json"][..], &["sessions"]] {
        let calls = sandbox.assert_budget(args, 0, 1);
        assert_eq!(calls[0], LOCATE, "toimija {args:?}");
    }
}

/// `sessions` finds the root and the folders every worktree shares in one
/// process, absolute wherever it runs, so it can see the other worktrees.
const LOCATE: [&str; 5] = [
    "rev-parse",
    "--show-toplevel",
    "--path-format=absolute",
    "--absolute-git-dir",
    "--git-common-dir",
];

/// Finished worktrees cost nothing where there is no other worktree: whether
/// there is one is read from the files in the common git dir. Where there
/// are some, three processes name them, their branches' upstreams and what
/// the remote default branch already has, and one `status` reads each that
/// could be finished and has no live session in it. The scenario has five such.
#[test]
fn finished_worktrees_cost_three_and_a_status_per_candidate() {
    if !git_available() {
        return;
    }
    let finished = [
        "worktree",
        "for-each-ref",
        "rev-list",
        "status",
        "status",
        "status",
        "status",
        "status",
    ];
    let sandbox = Sandbox::new("finished-worktrees");
    let calls = sandbox.assert_budget(&["sessions", "--json"], 0, 9);
    assert_eq!(calls[0], LOCATE, "{calls:#?}");
    assert_eq!(verbs(&calls)[1..], finished, "{calls:#?}");
    // The packet: the clean checkout's five, then the same eight.
    let calls = sandbox.assert_budget(&["enter", "--json"], 0, 14);
    assert_eq!(verbs(&calls)[6..], finished, "{calls:#?}");
}

/// `run` costs `enter`'s six and one more, however long the agent runs: the
/// packet at launch, and one `git status` when the agent exits, for the
/// summary. While the agent runs, toimija starts no git process: an agent that
/// sleeps costs what one that exits at once does.
#[test]
fn run_costs_enter_and_one_however_long_the_agent_runs() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new("dirty");
    for agent in [&["true"][..], &["sh", "-c", "sleep 3"]] {
        let mut args = vec!["run", "--intent", "budget", "--"];
        args.extend_from_slice(agent);
        let calls = sandbox.assert_budget(&args, 0, 8);
        let verbs = verbs(&calls);
        assert_eq!(verbs[..7], PACKET, "{agent:?}: {calls:#?}");
        assert_eq!(
            calls[7][..2],
            ["--no-optional-locks", "status"],
            "{calls:#?}"
        );
    }
}

/// The counts that depend on where the worktree is and what it tracks.
#[test]
fn what_the_packet_costs_depends_on_what_there_is_to_read() {
    if !git_available() {
        return;
    }
    // On the base itself: the branch adds no commits, so there is no diff.
    let clean = Sandbox::new("clean");
    let calls = clean.assert_budget(&["enter", "--json"], 0, 5);
    assert!(!verbs(&calls).contains(&"diff"), "{calls:#?}");
    // No upstream: ahead/behind are counted against `origin/HEAD`'s branch.
    let no_upstream = Sandbox::new("no-upstream");
    let calls = no_upstream.assert_budget(&["enter", "--json"], 0, 8);
    assert!(verbs(&calls).contains(&"rev-list"), "{calls:#?}");
    assert_eq!(verb(calls.last().unwrap()), "for-each-ref", "{calls:#?}");
    // From a subdirectory, the discovery is asked again at the root, where
    // the relative answers are the root's.
    let below = Sandbox::new("subdirectory");
    let calls = below.assert_budget(&["enter", "--json"], 0, 8);
    assert_eq!(verbs(&calls)[..2], ["rev-parse", "rev-parse"], "{calls:#?}");
    // A linked worktree costs what a plain checkout does, plus the one
    // `for-each-ref` that says its branch is already in base: it is not the
    // trunk itself, so that is worth saying.
    let linked = Sandbox::new("linked-worktree");
    let calls = linked.assert_budget(&["enter", "--json"], 0, 6);
    let clean_traced = clean.git_processes(&["enter", "--json"], 0);
    let clean_calls = verbs(&clean_traced.0);
    assert_eq!(verbs(&calls)[..clean_calls.len()], clean_calls);
    assert_eq!(verbs(&calls)[clean_calls.len()], "for-each-ref");
}

#[test]
fn a_sandbox_traces_its_own_git() {
    // Positive control for every count above: the trace sees a process the
    // test itself starts, so a count of zero is never a blind trace.
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new("clean");
    let trace = sandbox.home.join("control.json");
    let status = common::git_at(&sandbox.cwd)
        .envs(HERMETIC_GIT_ENV)
        .env("GIT_TRACE2_EVENT", &trace)
        .args(["rev-parse", "HEAD"])
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let starts = std::fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .filter(|line| line.contains(r#""event":"start""#))
        .count();
    assert_eq!(starts, 1);
}

/// `handover` finds the root and the common git dir its handovers are kept
/// in, and reads HEAD and its branch in one process.
#[test]
fn handover_costs_two() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new("dirty");
    let calls = sandbox.assert_budget(&["handover", "--next", "the lexer is done"], 0, 2);
    assert_eq!(calls[0], LOCATE, "{calls:#?}");
    assert_eq!(
        calls[1],
        ["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"],
        "{calls:#?}"
    );
}

/// A live marker for this test process in `dir`'s sessions folder (or the
/// state directory's), on `branch`, declaring `scope`.
fn live_marker(dir: &std::path::Path, id: &str, worktree: &std::path::Path, scope: &[String]) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let marker = dir.join(".toimija/sessions").join(id);
    std::fs::create_dir_all(&marker).unwrap();
    std::fs::write(
        marker.join("session.json"),
        serde_json::json!({
            "id": id,
            "pid": std::process::id(),
            "agent": ["codex"],
            "worktree": worktree.display().to_string(),
            "branch": null,
            "head": null,
            "intent": "budget",
            "scope": scope,
            "started_at": now,
            "last_seen_at": now,
        })
        .to_string(),
    )
    .unwrap();
}

/// A work's handover and the sessions of the clone's other worktrees, and of
/// sessions outside any repository that name it, are read from files. Adding
/// them costs no process per work: the one `for-each-ref` that says which
/// branches the base already holds is the only difference, and the listings
/// saw them.
#[test]
fn works_and_the_clones_sessions_cost_one_for_each_ref() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new("linked-worktree");
    let linked = sandbox.cwd.clone();
    let repo = linked.parent().unwrap().join("repo");
    let calls = |dir: &std::path::Path, args: &[&str]| sandbox.git_processes_in(dir, args, 0);
    let ((sessions_before, _), _) = calls(&linked, &["sessions", "--json"]);
    let ((enter_before, _), _) = calls(&repo, &["enter", "--json"]);

    live_marker(&repo, "100-1", &repo, &[]);
    live_marker(&linked, "100-2", &linked, &[]);
    live_marker(
        &sandbox.home.join("toimija"),
        "100-3",
        &sandbox.home,
        &[linked.join("src").display().to_string()],
    );
    for dir in [&repo, &linked] {
        calls(dir, &["handover", "--next", "budget"]);
    }

    let ((sessions_after, _), listed) = calls(&linked, &["sessions", "--json"]);
    assert_eq!(sessions_after, sessions_before);
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    let found: Vec<&str> = listed["elsewhere"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["found"].as_str().unwrap())
        .collect();
    assert_eq!(found, ["worktree", "scope"], "{listed:#}");
    let ((enter_after, _), packet) = calls(&repo, &["enter", "--json"]);
    let added: Vec<&Vec<String>> = enter_after
        .iter()
        .filter(|call| !enter_before.contains(call))
        .collect();
    assert_eq!(added.len(), 1, "{enter_before:#?}\n{enter_after:#?}");
    assert_eq!(verb(added[0]), "for-each-ref", "{added:#?}");
    let packet: serde_json::Value = serde_json::from_str(&packet).unwrap();
    assert_eq!(
        packet["works"].as_array().map(Vec::len),
        Some(2),
        "{packet:#}"
    );
    assert_eq!(packet["handover"]["next"], "budget");
}

/// A worktree a session outside any repository names in its scope is held:
/// it is read from that session's marker, costs no git process, and spares
/// the `git status` the worktree would otherwise cost.
#[test]
fn a_worktree_named_in_scope_costs_no_status() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new("finished-worktrees");
    let gone = sandbox.cwd.parent().unwrap().join("wt/gone");
    live_marker(
        &sandbox.home.join("toimija"),
        "100-1",
        &sandbox.home,
        &[gone.display().to_string()],
    );
    let calls = sandbox.assert_budget(&["sessions", "--json"], 0, 8);
    assert_eq!(
        verbs(&calls)[1..],
        [
            "worktree",
            "for-each-ref",
            "rev-list",
            "status",
            "status",
            "status",
            "status"
        ],
        "{calls:#?}"
    );
}

/// T-9: `intent` costs the one discovery process, and the durable-envelope
/// shadow adds none — the envelope store is file I/O only. The marker is
/// the test process's own, so the session resolves in this worktree.
#[test]
fn intent_costs_one_and_the_envelope_shadow_adds_none() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new("dirty");
    live_marker(&sandbox.cwd, "100-1", &sandbox.cwd, &[]);
    for shadow in [false, true] {
        let extra: &[(&str, &str)] = if shadow {
            &[("TOIMIJA_ENVELOPES_V1", "1")]
        } else {
            &[]
        };
        let ((calls, stderr), _) = sandbox.git_processes_with(
            &sandbox.cwd,
            &["intent", "budget"],
            0,
            Some("100-1"),
            extra,
        );
        assert_eq!(calls.len(), 1, "shadow={shadow}: {calls:#?}\n{stderr}");
        assert_eq!(calls[0], LOCATE, "shadow={shadow}: {calls:#?}");
    }
    // The shadow run really wrote its envelope — through file I/O alone.
    let store = sandbox
        .cwd
        .join(".git")
        .join(".toimija")
        .join("envelopes")
        .join("toimija-intent.v1");
    assert!(store.is_dir(), "the shadow run wrote its envelope");
}

/// T-9: `handover` with the envelope shadow on still costs its two — the
/// envelope is written before the handover file, through file I/O alone.
#[test]
fn handover_with_the_envelope_shadow_still_costs_two() {
    if !git_available() {
        return;
    }
    let sandbox = Sandbox::new("dirty");
    let ((calls, stderr), _) = sandbox.git_processes_with(
        &sandbox.cwd,
        &["handover", "--next", "budget"],
        0,
        None,
        &[("TOIMIJA_ENVELOPES_V1", "1")],
    );
    assert_eq!(calls.len(), 2, "{calls:#?}\n{stderr}");
    assert_eq!(calls[0], LOCATE, "{calls:#?}");
    assert_eq!(
        calls[1],
        ["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"],
        "{calls:#?}"
    );
    let store = sandbox
        .cwd
        .join(".git")
        .join(".toimija")
        .join("envelopes")
        .join("toimija-handover.v1");
    assert!(store.is_dir(), "the shadow run wrote its envelope");
}
