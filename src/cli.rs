use std::time::Instant;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use tracing::{info, info_span, warn};

use crate::command::{BoundedCommandRunner, CommandRunner, ProcessCommandRunner};
use crate::config::{self, RepoConfig};
use crate::context;
use crate::envelope;
use crate::error::ToimijaError;
use crate::git;
use crate::hook;
use crate::logging::LogFormat;
use crate::pending;
use crate::render;
use crate::session;
use crate::sessions;
use crate::work;
use crate::workspace;
use crate::worktrees;

/// `toimija --version`: the version number and the commit the binary was
/// built from (`build.rs`), so two builds of one version can be told apart.
const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("TOIMIJA_BUILD_COMMIT"),
    ")"
);

#[derive(Debug, Parser)]
#[command(
    name = "toimija",
    version = VERSION,
    about = "Tells a coding agent where the work stands",
    long_about = "Tells a coding agent where the work stands.\n\n\
        Toimija reads Git's state — branch, HEAD, merge-base, staged, unstaged and \
        untracked files — and works out a short packet an agent reads before it \
        touches the repository: what changed, what to read first, who else is \
        working on it and why, and the last handover on the branch. A work is \
        its branch.",
    after_help = "Exit codes: 0 done; 1 failed; 2 wrong usage; 3 refused; 4 partial; 75 busy.\nBusy is reserved. run passes through the agent’s exit status.\n\nTypical agent workflow:\n  \
        toimija run claude                         # start an agent with the packet in its prompt\n  \
        toimija enter --for-diff --budget 4000     # an agent started another way: the packet\n  \
        toimija sessions                           # who is working on this repository, by branch, and why\n  \
        toimija intent \"<why>\" --scope <path>      # a session says why it is here\n  \
        toimija handover --next \"<note>\"           # a note for the next agent on this branch\n\n\
        Boundaries: Toimija reports facts and refuses to decide. It is local-only: \
        it writes only under .toimija/ (session markers), under .toimija/ in the \
        clone's common git dir (the handovers, one per branch) and, for sessions \
        outside any repository or opted-in work titles, its state directory; it runs no checks, \
        starts no daemons, and makes no network calls of its own beyond one bounded, read-only \
        `gh pr list` ask for the branch's open PR where the clone names a GitHub remote (WP-13, \
        toimija#333)."
)]
pub struct Cli {
    /// Increase log verbosity: -v for info, -vv for debug. Logs go to stderr.
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,
    /// Suppress logs. Command output still goes to stdout.
    #[arg(short, long, global = true)]
    pub quiet: bool,
    /// Log format written to stderr.
    #[arg(long, value_enum, default_value_t = LogFormat::Text, global = true)]
    pub log_format: LogFormat,
    /// Disable ANSI colour in logs.
    #[arg(long, global = true)]
    pub no_color: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start an agent as a session, with the packet in its launch prompt, and
    /// exit with its status.
    ///
    /// Use this to start any agent command: `toimija run claude`. It works out
    /// the packet, writes a session marker under `.toimija/sessions/<id>/` so
    /// `toimija sessions` in any worktree of the repository lists this one,
    /// starts the agent at the worktree's root, and exits with the
    /// agent's status (128+signal preserved). A SIGTERM, SIGHUP or SIGINT
    /// sent to `run` goes on to the agent as SIGTERM, and an agent still
    /// running 20 seconds later is killed. While the agent runs, toimija
    /// starts no git process: it stamps the marker once a minute, and removes
    /// it when the agent exits. Known agents (claude, codex, gemini, pi,
    /// opencode, vibe) and those configured under `agents:` in `.toimija/repo.yaml`
    /// get the packet in their launch prompt — pass the task via `--task`;
    /// other commands get only the TOIMIJA_* environment, and `run` says so.
    /// `--intent` says why the session exists; without it other sessions see
    /// `unknown` until `toimija intent` says. `--scope` tells other sessions
    /// what you expect to touch — advisory, never an assignment.
    ///
    /// Outside any Git repository it opens a session with no packet instead
    /// (in a workspace, with the workspace packet): the marker lives in the
    /// machine-local state directory (`$TOIMIJA_STATE_DIR`, else
    /// `$XDG_STATE_HOME/toimija`, else `~/.local/state/toimija`), never in the
    /// folder, and `toimija sessions --outside-repos` lists it.
    #[command(
        after_help = "Examples:\n  toimija run claude   # a session; say why later with `toimija intent`\n  \
        toimija run --intent \"fix the redirect\" --task \"fix the login redirect\" -- claude   # packet + task in the launch prompt\n  \
        toimija run --intent \"fix the redirect\" --scope src/cli.rs -- codex   # declare intent/scope for other sessions\n  \
        toimija run --intent unknown --for-diff --budget 4000 -- sh -c '…'   # tune the packet the agent sees\n  \
        cd ~/projects && toimija run --intent \"cross-repo sweep\" --scope ~/projects/a -- claude   # outside a repo: a session, no packet"
    )]
    Run(RunArgs),
    /// Work out the packet and print it: where the work stands.
    ///
    /// Use this as an agent's first step when `toimija run` did not start it,
    /// and again whenever it needs the state as it is now: branch, HEAD,
    /// merge-base, changed files, what to read first, the validation plan and
    /// the last handover on the branch checked out here, dated. If that
    /// branch is already in the default branch, it says so: the branch adds
    /// no commits of its own, and whether a session or uncommitted changes
    /// are still here. In the main working copy it also lists the
    /// repository's works: open work first — a branch with an open session,
    /// or a handover whose commits the default branch does not have — then
    /// notes on branches it already contains, each newest first. The packet
    /// is worked out each time it is asked for
    /// and never written to disk, so it cannot go stale. Under `toimija run`
    /// it carries the session's intent and scope. In a workspace folder it
    /// prints the workspace packet. Read-only; runs no checks. Where the
    /// clone names a GitHub remote it makes one bounded, read-only
    /// `gh pr list` ask for the branch's open PR and one bounded
    /// `sykli status --pr N --json` ask for its review, gate and CI state
    /// (WP-13, toimija#333); where a read cannot answer, the packet says
    /// `unknown`, never a guessed status.
    #[command(
        after_help = "Examples:\n  toimija enter --for-diff --budget 4000   # the standard agent preflight\n  \
        toimija enter --json                     # the whole packet as JSON\n  \
        toimija enter --identity --json          # only what the repository says it is"
    )]
    Enter(EnterArgs),
    /// List the sessions working on this repository, by work (branch): who, in
    /// which worktree, with what intent and scope, and where they overlap.
    ///
    /// Use this before starting work in a shared repository: it lists the live
    /// sessions, and stale ones (open, but not seen for 90 minutes), of every
    /// worktree of the repository, grouped by the branch each has checked out,
    /// and the sessions opened outside any repository whose declared scope
    /// names it or one of its worktrees, with descriptive overlap warnings. A
    /// session whose process is gone is over and is not listed. Read-only:
    /// assigns nothing, signals nothing, no network. A listing that could not
    /// read every marker or worktree, or work out the finished worktrees, is
    /// printed and exits 4. Outside a repository, or
    /// with `--outside-repos`, it lists the sessions `run` opened outside any
    /// repository instead.
    #[command(
        after_help = "Examples:\n  toimija sessions                   # LIVE / STALE listing + warnings\n  \
        toimija sessions --json            # machine-readable report\n  \
        toimija sessions --outside-repos   # sessions opened outside any repository"
    )]
    Sessions(SessionsArgs),
    /// Show what is cooking in this clone: the graph of its branches, each tip
    /// with whether it is proven, how serious its review is and who is working there.
    ///
    /// Use this to see at a glance which branches are in progress and which
    /// need a person: proof is what sykli's receipts say of the commit, review
    /// is the level sykli keeps for its tree (`refs/notes/sykli/review`; `stale`
    /// when it was read against another base), and the
    /// sessions are the open ones on that branch in any worktree. Read-only:
    /// it runs no check, decides nothing and asks no network.
    #[command(
        after_help = "Examples:\n  toimija graph                        # branches not yet in origin/main\n  \
        toimija graph --base origin/develop --json"
    )]
    Graph(GraphArgs),
    /// Keep the project view on screen in a narrow pane beside your terminal.
    ///
    /// Use this in a workspace folder, or in any of its repositories: it
    /// shows each repository of the workspace's projects with its branch,
    /// uncommitted changes, distance from its base, what sykli's receipts
    /// say and who is working there, and redraws when something moves.
    /// `--open` asks Ghostty (on macOS) or tmux for a pane on the right and
    /// runs there, and again closes it. Under the repositories it shows the
    /// branch graph of the repository picked, with the sessions and agents at
    /// work on each branch; view 4 has what needs you, the agent sessions of
    /// the last day (from vessa) and the knowledge (from ohjaa). It follows the
    /// shell it was opened from: `cd` into a repository and the pane shows
    /// it. Click a view, a repository, or a branch marked `⌂` to take your
    /// shell to its working copy; the wheel scrolls the graph. Keys, once
    /// the pane is clicked: `1` to `4` change view, `r` read again, `q`
    /// quit; in view 1 `j`/`k` pick a repository and `p` steps to the next
    /// project.
    /// It writes nothing and lives only as long as its pane. It asks git and
    /// sykli about a repository when its files move, every 20 seconds where
    /// a session is open or a gate runs and every 3 minutes elsewhere; runs
    /// `git status` every 20 seconds where the shell is; and asks vessa and
    /// ohjaa every 2 minutes for what they already know. Where the shell's
    /// branch has an open PR in a clone that names a GitHub remote, it asks
    /// `gh` and `sykli status --pr` for the PR's context on the same
    /// two-minute cycle — bounded reads, said `unknown` where they cannot
    /// answer (WP-13, toimija#333).
    #[command(
        after_help = "Examples:\n  toimija side --open               # a pane on the right, kept up to date\n  \
        toimija side --project SDLC       # one project\n  \
        toimija side --once               # print it once and exit"
    )]
    Side(SideArgs),
    /// Declare or update this session's intent — tell other sessions why you are here.
    ///
    /// Use this from inside a `toimija run` session (the agent itself,
    /// mid-work): the session id comes from the TOIMIJA_SESSION handshake.
    /// Sets the marker's intent and appends any `--scope` paths, so `toimija
    /// sessions` shows the others why this session exists. Advisory — never an
    /// assignment, never a lock. Can also keep a private local work title; no network.
    #[command(
        after_help = "Examples:\n  toimija intent \"migrating the auth module\"\n  \
        toimija intent \"fix the redirect\" --scope src/cli.rs --scope tests/cli_run.rs"
    )]
    Intent(IntentArgs),
    /// Leave a handover for the next agent on this work, the branch checked
    /// out here.
    ///
    /// Use this before you finish: what is unfinished, what the next agent
    /// should know, what surprised you. It replaces the branch's handover
    /// before it, and the packet of any worktree with the branch checked out
    /// shows it under "Last handover", so the next agent reads it on entering
    /// (`toimija enter`, or the launch prompt of `toimija run`). Works with or
    /// without a session; refused on a detached HEAD, which is no work. Writes
    /// one file in the clone's common git dir,
    /// `.git/.toimija/handovers/<branch>.json`, which removing a worktree
    /// keeps; no network.
    #[command(
        after_help = "Examples:\n  toimija handover --unfinished \"the parser's error tests\" \
        --next \"the lexer is done; start at src/parse.rs\"\n  \
        toimija handover --surprised \"the build writes to a shared target folder\""
    )]
    Handover(HandoverArgs),
    /// List the handovers the clone keeps, one per work (branch): what the
    /// last agent on each left for the next one, dated.
    ///
    /// Use this to see at a glance which work is mid-flight and handed over.
    /// Read-only: it reads the handover files in the clone's common git dir,
    /// runs no check, assigns nothing and asks no network.
    #[command(
        after_help = "Examples:\n  toimija handovers           # one line per work, with its handover\n  \
        toimija handovers --json    # machine-readable report"
    )]
    Handovers(HandoversArgs),
    /// Report what is waiting on a human across the SDLC tools.
    ///
    /// Use this to see, in one place, what needs you: the open handovers in
    /// this clone, the knowledge proposals ohjaa has not accepted, and the
    /// branches sykli has not proven and new or changed traces from vessa.
    /// Read-only: it reads the tools through
    /// their own commands and reports facts; it decides nothing and asks no
    /// network. Exits 4 when a tool could not be read, 0 for a complete report.
    /// Check the items in the report to see what needs you.
    #[command(
        after_help = "Examples:\n  toimija pending            # one line per thing that needs you\n  \
        toimija pending --json     # machine-readable report"
    )]
    Pending(PendingArgs),
    /// Install the post-checkout hook that surfaces what needs a human when a
    /// branch is checked out, in every worktree of the clone.
    ///
    /// Use this once per clone: the hook runs `toimija pending --quick` after each
    /// checkout, so the queue of what needs a person is in view without
    /// asking. It skips traces and bounds each tool it asks (ohjaa and sykli), so
    /// a stalled tool is a gap, never a hang. It refuses to replace a
    /// post-checkout hook something else wrote; run `toimija pending --quick || true` from
    /// that one to add the surfacing.
    #[command(
        after_help = "Examples:\n  toimija hook install   # surface `toimija pending --quick` on every checkout"
    )]
    Hook(HookArgs),
}

#[derive(Debug, Args)]
pub struct EnterArgs {
    /// Emit the packet as JSON instead of Markdown.
    #[arg(long)]
    pub json: bool,
    /// Add a diff-focused section: committed, staged, unstaged, untracked, conflicts.
    #[arg(long)]
    pub for_diff: bool,
    /// Approximate output cap in UTF-8 bytes; optional sections are omitted atomically.
    #[arg(long)]
    pub budget: Option<usize>,
    /// Emit only the packet's `repo` object — what `.toimija/repo.yaml` says
    /// the repository is — as `toimija-identity.v1`, read without collecting
    /// Git state or naming a session. Requires `--json`.
    #[arg(long, requires = "json", conflicts_with_all = ["for_diff", "budget"])]
    pub identity: bool,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Diff-focused packet: committed, staged, unstaged, untracked, conflicts.
    #[arg(long)]
    pub for_diff: bool,
    /// Output budget for the Markdown packet.
    #[arg(long)]
    pub budget: Option<usize>,
    /// Free-text declaration of why this session is here, shown to other
    /// sessions by `toimija sessions`. Advisory only — never an assignment.
    /// At most 4096 bytes (T-7); multiline allowed.
    #[arg(long, value_parser = session::intent_text)]
    pub intent: Option<String>,
    /// Continue a work ID from another launch or laptop. Nested launches inherit it.
    #[arg(long, value_parser = session::parse_work_id)]
    pub work_id: Option<String>,
    /// Keep the short intent as a private local work title after exit.
    #[arg(long, requires = "intent")]
    pub remember_intent: bool,
    /// What this session calls itself, shown by `toimija sessions`: one short
    /// line. Its own word, checked by nothing.
    #[arg(long, value_name = "NAME", value_parser = session::label)]
    pub name: Option<String>,
    /// The part this session says it plays (`reviewer`, `tester`), shown by
    /// `toimija sessions`: one short line. Advisory only — never an assignment.
    #[arg(long, value_name = "ROLE", value_parser = session::label)]
    pub role: Option<String>,
    /// A path this session expects to touch (repeatable). Advisory only — never a
    /// lock. Absence renders as `unknown`.
    #[arg(long = "scope", value_name = "PATH")]
    pub scope: Vec<String>,
    /// The task for the agent, delivered inside the composed launch prompt of a
    /// known agent (`claude`, `codex`, `gemini`, `pi`, `opencode`, `vibe`) or one configured under
    /// `agents:` in `.toimija/repo.yaml`. Pass the task here, not as the agent's
    /// own positional argument. May start with `-`; text that is one of `run`'s
    /// own flags is written `--task=<text>`. A blank task is none.
    #[arg(long, allow_hyphen_values = true)]
    pub task: Option<String>,
    /// Background instructions, separate from an assigned task: appended after
    /// the packet (and the task) in a known or configured agent's launch
    /// prompt. An idle Codex launch receives them with its packet as session
    /// instructions, without starting a model turn. An agent toimija does not
    /// recognise cannot receive them. May start with `-`; text that is one of
    /// `run`'s own flags is written `--briefing=<text>`. A blank briefing is
    /// none.
    #[arg(long, allow_hyphen_values = true)]
    pub briefing: Option<String>,
    /// An urgent line for the agent, the first thing in its launch prompt,
    /// above the contract and the packet (repeatable). For a launcher's flags
    /// and warnings: at most 1024 bytes in total, the rest is cut. Long
    /// background goes in `--briefing`. May start with `-`; text that is one
    /// of `run`'s own flags is written `--alert=<text>`. A blank alert is none.
    #[arg(long = "alert", value_name = "TEXT", allow_hyphen_values = true)]
    pub alert: Vec<String>,
    /// The agent command to run, after `--` (e.g. `-- claude ...`).
    #[arg(trailing_var_arg = true, required = true, value_name = "COMMAND")]
    pub command: Vec<String>,
}

/// The options of `run` whose text may start with `-` (a briefing is
/// Markdown, whose lists do), so clap gives each the next argument whatever
/// that is.
const RUN_TEXT_OPTIONS: [&str; 3] = ["--task", "--briefing", "--alert"];

/// Without this check `--briefing --task "fix it"` takes `--task` as the
/// briefing and launches a program named `fix it`. When the argument after a spaced
/// `--task`, `--briefing` or `--alert` is one of `run`'s own flags, or the
/// `--` before the command, the value was left out, and that is refused as a
/// usage error before anything runs. The `=` form says the value is intended,
/// so `--task=--briefing` passes the text `--briefing`. The flags are read from
/// the command itself, globals included, so a flag added to `run` later is
/// covered without being listed here. Read from the raw arguments, because
/// clap gives a value parser the same text for both forms.
fn missing_run_text(args: &[std::ffi::OsString]) -> Option<clap::Error> {
    use clap::CommandFactory;
    let mut top = Cli::command();
    top.build();
    let mut rest = args.iter().skip(1).map(|arg| arg.to_str());
    // Past the global options to the subcommand.
    loop {
        match rest.next()? {
            Some(token) if token.starts_with('-') && token != "--" => {
                if takes_a_separate_value(&top, token) {
                    rest.next();
                }
            }
            Some("run") => break,
            _ => return None,
        }
    }
    let run = top.find_subcommand("run")?;
    while let Some(token) = rest.next() {
        match token {
            // The command begins: what follows is the agent's.
            None | Some("--") => return None,
            Some(token) if !token.starts_with('-') => return None,
            Some(token) if RUN_TEXT_OPTIONS.contains(&token) => match rest.next() {
                Some(Some(next)) if names_an_option(run, next) => {
                    let given = if next == "--" {
                        "the `--` before the command".to_string()
                    } else {
                        format!("`{next}`, one of `run`'s own flags,")
                    };
                    let message = format!(
                        "`{token}` is missing its value: {given} is not text. Give `{token}` \
                         its text, or write `{token}=<text>` for text that looks like a flag.\n"
                    );
                    return Some(
                        clap::Error::raw(clap::error::ErrorKind::InvalidValue, message)
                            .with_cmd(run),
                    );
                }
                Some(_) => {}
                None => return None,
            },
            Some(token) => {
                if takes_a_separate_value(run, token) {
                    rest.next();
                }
            }
        }
    }
    None
}

/// Whether `token`, an option of `cmd` written without `=`, takes the next
/// argument as its value (`--intent <why>`, `--log-format <format>`).
fn takes_a_separate_value(cmd: &clap::Command, token: &str) -> bool {
    let takes = |arg: &clap::Arg| arg.get_action().takes_values();
    if let Some(long) = token.strip_prefix("--") {
        return !long.contains('=')
            && cmd
                .get_arguments()
                .any(|arg| arg.get_long() == Some(long) && takes(arg));
    }
    let mut chars = token.chars().skip(1);
    match (chars.next(), chars.next()) {
        (Some(short), None) => cmd
            .get_arguments()
            .any(|arg| arg.get_short() == Some(short) && takes(arg)),
        _ => false,
    }
}

/// Whether `text` is `--`, or one of `cmd`'s flags as a user would spell it:
/// `--name`, `--name=value`, or `-x`.
fn names_an_option(cmd: &clap::Command, text: &str) -> bool {
    if text == "--" {
        return true;
    }
    if let Some(long) = text.strip_prefix("--") {
        let name = long.split_once('=').map_or(long, |(name, _)| name);
        return cmd.get_arguments().any(|arg| {
            arg.get_long() == Some(name)
                || arg
                    .get_all_aliases()
                    .is_some_and(|aliases| aliases.contains(&name))
        });
    }
    let mut chars = text.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some('-'), Some(short), None) => cmd
            .get_arguments()
            .any(|arg| arg.get_short() == Some(short)),
        _ => false,
    }
}

#[derive(Debug, Args)]
pub struct IntentArgs {
    /// Save this declaration as the local work title if none exists.
    #[arg(long)]
    pub remember_intent: bool,
    /// Free-text declaration of why this session is here, shown to other
    /// sessions by `toimija sessions`. At most 4096 bytes (T-7); multiline
    /// allowed.
    #[arg(value_parser = session::intent_text)]
    pub text: String,
    /// What this session calls itself from now on, shown by `toimija sessions`: one short
    /// line. Its own word, checked by nothing.
    #[arg(long, value_name = "NAME", value_parser = session::label)]
    pub name: Option<String>,
    /// The part this session says it plays from now on (`reviewer`, `tester`), shown by
    /// `toimija sessions`: one short line. Advisory only — never an assignment.
    #[arg(long, value_name = "ROLE", value_parser = session::label)]
    pub role: Option<String>,
    /// A path this session expects to touch (repeatable, appended to the
    /// declared scope). Advisory only — never a lock.
    #[arg(long = "scope", value_name = "PATH")]
    pub scope: Vec<String>,
}

#[derive(Debug, Args)]
pub struct HandoverArgs {
    /// What is not done, and where to pick it up.
    #[arg(long, value_name = "TEXT")]
    pub unfinished: Option<String>,
    /// What the next agent should know.
    #[arg(long, value_name = "TEXT")]
    pub next: Option<String>,
    /// What caught you out.
    #[arg(long, value_name = "TEXT")]
    pub surprised: Option<String>,
}

#[derive(Debug, Args)]
pub struct HandoversArgs {
    /// Emit the handovers as JSON instead of text.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct PendingArgs {
    /// Skip Vessa's history scan; report the omission as partial (exit 4).
    #[arg(long)]
    pub quick: bool,
    /// Emit the report as JSON instead of text.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct HookArgs {
    #[command(subcommand)]
    pub command: HookCmd,
}

#[derive(Debug, Subcommand)]
pub enum HookCmd {
    /// Write the post-checkout hook into the clone's common git folder, for
    /// every worktree of it. Refuses to replace another hook.
    Install,
    /// Print advisory handover and learning reminders for a pushed branch and commit.
    Remind {
        /// Local branch name without refs/heads/, or HEAD for the checkout.
        branch: String,
        /// Full commit ID being pushed.
        head: String,
    },
}

#[derive(Debug, Args)]
pub struct SideArgs {
    /// Show one project of the workspace, by name.
    #[arg(long)]
    pub project: Option<String>,
    /// Open a pane on the right (Ghostty on macOS, or tmux) and run there.
    #[arg(long, conflicts_with = "once")]
    pub open: bool,
    /// Toggle beside the focused Ghostty terminal from an external shortcut (macOS).
    #[arg(long, requires = "open")]
    pub focused: bool,
    /// The project was inferred from the session that opened this pane, not
    /// named by a person: a pane that follows a shell keeps following.
    #[arg(long, hide = true)]
    pub inferred_project: bool,
    /// Print the view once and exit, as when output is not a terminal.
    #[arg(long)]
    pub once: bool,
    /// Columns to draw in; the pane's width by default.
    #[arg(long)]
    pub width: Option<usize>,
    /// Narrow the pane first. `--open` passes it to the pane it opens.
    #[arg(long, hide = true)]
    pub fit: bool,
    /// The shell to follow. `--open` passes its own to the pane it opens.
    #[arg(long, hide = true)]
    pub follow: Option<u32>,
    /// Where that shell's terminal is. `--open` passes it too.
    #[arg(long, hide = true)]
    pub beside: Option<String>,
}

#[derive(Debug, Args)]
pub struct GraphArgs {
    /// Ref the branches are heading for; its own history is left out.
    #[arg(long, default_value = "origin/main")]
    pub base: String,
    /// In a workspace folder: show one project, by name.
    #[arg(long)]
    pub project: Option<String>,
    /// Emit the graph as JSON instead of text.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct SessionsArgs {
    /// Emit the report as JSON instead of the human-readable listing.
    #[arg(long)]
    pub json: bool,
    /// List the sessions `run` opened outside any Git repository (kept in the
    /// machine-local state directory) instead of this repository's. The
    /// default when not inside a repository.
    #[arg(long)]
    pub outside_repos: bool,
}

/// Keep diagnostics off stdout: it may already hold a receipt or a partial report.
fn json_requested() -> bool {
    // `run` owns no JSON flag. Even without a separator, the agent may
    // have one; skip global options when identifying the subcommand.
    let mut args = std::env::args_os().skip(1).take_while(|arg| arg != "--");
    while let Some(arg) = args.next() {
        if arg == "--log-format" {
            args.next();
        } else if arg == "--json" {
            return true;
        } else if !arg.as_encoded_bytes().starts_with(b"-") {
            return arg != "run" && args.any(|value| value == "--json");
        }
    }
    false
}

pub fn diagnostic(code: i32, message: &str, cause: Option<&str>) {
    if json_requested() {
        eprintln!(
            "{}",
            serde_json::json!({"code":code,"message":message,"cause":cause})
        );
    } else if let Some(why) = cause {
        eprintln!("{message}: {why}");
    } else {
        eprintln!("{message}");
    }
}

fn usage(error: clap::Error) -> ! {
    if error.use_stderr() && json_requested() {
        diagnostic(2, "wrong usage", Some(error.to_string().trim()));
        std::process::exit(2);
    }
    error.exit()
}

impl Cli {
    pub fn parse_args() -> Self {
        let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
        if let Some(refusal) = missing_run_text(&args) {
            usage(refusal);
        }
        Self::try_parse_from(args).unwrap_or_else(|e| usage(e))
    }
}

/// Dispatch the parsed command and return the process exit code. `run` picks
/// its own code (the agent's); everything else maps success to 0. Returning
/// the code — instead of calling `process::exit` inside a handler — keeps the
/// `toimija.command.finish` bookend and the span guard on every exit path.
pub fn run(cli: Cli) -> Result<i32> {
    let started = Instant::now();
    let command_name = cli.command.name();
    let output_format = match &cli.command {
        Command::Enter(args) if args.json => "json",
        Command::Sessions(args) if args.json => "json",
        Command::Graph(args) if args.json => "json",
        Command::Handovers(args) if args.json => "json",
        Command::Pending(args) if args.json => "json",
        _ => "text",
    };
    let span = info_span!(
        "toimija.command",
        command = command_name,
        output_format,
        config_path = config::CONFIG_PATH
    );
    let _guard = span.enter();
    info!(event = "toimija.command.start");

    let result = match cli.command {
        Command::Run(args) => run_run(args),
        Command::Enter(args) => run_enter(args),
        Command::Sessions(args) => run_sessions(args),
        Command::Graph(args) => run_graph(args),
        Command::Side(args) => run_side(args),
        Command::Intent(args) => run_intent(args),
        Command::Handover(args) => run_handover(args),
        Command::Handovers(args) => run_handovers(args),
        Command::Pending(args) => run_pending(args),
        Command::Hook(args) => run_hook(args),
    };

    // A failure's finish event is at info, beside the start event: `main`
    // says the error to the person once, and `-v` shows both bookends.
    match &result {
        Ok(exit_code) => info!(
            event = "toimija.command.finish",
            duration_ms = started.elapsed().as_millis() as u64,
            exit_code
        ),
        Err(error) => info!(
            event = "toimija.command.finish",
            duration_ms = started.elapsed().as_millis() as u64,
            error = %error
        ),
    }

    result
}

impl Command {
    fn name(&self) -> &'static str {
        match self {
            Command::Run(_) => "run",
            Command::Enter(_) => "enter",
            Command::Sessions(_) => "sessions",
            Command::Graph(_) => "graph",
            Command::Side(_) => "side",
            Command::Intent(_) => "intent",
            Command::Handover(_) => "handover",
            Command::Handovers(_) => "handovers",
            Command::Pending(_) => "pending",
            Command::Hook(_) => "hook",
        }
    }
}

/// The folder the command runs in. A terminal can sit in a folder that was
/// deleted after it moved in, such as a removed worktree; that is said in
/// words, never as the bare "No such file or directory".
fn current_dir() -> Result<std::path::PathBuf> {
    std::env::current_dir().map_err(|error| folder_unreadable(error, std::env::var_os("PWD")))
}

fn folder_unreadable(error: std::io::Error, pwd: Option<std::ffi::OsString>) -> anyhow::Error {
    if error.kind() != std::io::ErrorKind::NotFound {
        return anyhow::Error::new(error).context("cannot read the folder you are in");
    }
    // PWD is the shell's word for where it is. It is named only when that
    // path is gone too, so a stale or unrelated PWD names nothing.
    let folder = pwd
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute() && !path.exists())
        .map(|path| format!(" ({})", path.display()))
        .unwrap_or_default();
    anyhow::anyhow!(
        "the folder you are in{folder} no longer exists, it was deleted or moved: \
         cd into a folder that exists and run it again"
    )
}

/// A session may start without saying why: said once, before the agent has the
/// terminal, with how to say it. Missing stays missing, never a made-up intent.
fn say_no_intent(args: &RunArgs) {
    if args.intent.is_none() {
        eprintln!(
            "toimija run: no intent given: other sessions see `unknown` until one is declared \
             (`toimija intent \"<why>\"`, or `--intent` at launch)"
        );
    }
}

fn run_enter(args: EnterArgs) -> Result<i32> {
    let cwd = current_dir()?;
    let runner = ProcessCommandRunner;
    if args.identity {
        print_identity(&runner, &cwd)?;
        return Ok(0);
    }
    let worktree = match git::discover(&runner, &cwd) {
        Ok(worktree) => worktree,
        // Outside any repository: the workspace's packet, from files.
        Err(ToimijaError::NotGitRepo) => return print_workspace_packet(&runner, &cwd, &args),
        Err(error) => return Err(error).context("failed to work out the packet"),
    };
    let mut packet = context::work_out(&runner, &worktree, args.for_diff)?;
    context::for_ambient_session(&mut packet);
    // WP-13 (toimija#333): the open PR of the branch checked out here,
    // asked in one bounded `gh` read and one bounded `sykli status --pr`
    // read through the side-pane-class runner. Absent where there is
    // nothing to ask about (no GitHub remote, a detached HEAD, no open
    // PR); unknown where a read could not answer — never a fabricated
    // status, and never unbounded: a hung `gh` is killed at the deadline.
    packet.pr = crate::pr::context(
        &BoundedCommandRunner,
        &worktree,
        packet.git.branch.as_deref(),
    );
    if args.json {
        println!("{}", serde_json::to_string_pretty(&packet)?);
    } else {
        println!("{}", render_packet(&packet, args.budget));
    }
    // WP-08B TOI-002: a handover that could not be read is partial status —
    // the packet is printed all the same, but automation receives exit 4.
    Ok(
        if packet
            .warnings
            .iter()
            .any(|warning| warning.starts_with(context::HANDOVER_UNREADABLE_PREFIX))
        {
            4
        } else {
            0
        },
    )
}

/// What the repository says it is, from `.toimija/repo.yaml` alone: one git
/// process finds the root, and nothing is written or registered. A tool that
/// asks only that (ohjaa's perimeter) pays for no Git state.
fn print_identity(runner: &ProcessCommandRunner, cwd: &std::path::Path) -> Result<()> {
    let repo_root = git::discover_repo_root(runner, cwd)
        .map_err(anyhow::Error::from)
        .context("failed to build context packet")?;
    let identity = context::identity(&repo_root).context("failed to build context packet")?;
    println!("{}", serde_json::to_string_pretty(&identity)?);
    Ok(())
}

/// The packet as Markdown, capped at `budget`, else the repository's
/// configured budget.
fn render_packet(packet: &context::ContextPacket, budget: Option<usize>) -> String {
    let budget = budget
        .or(packet.config_default_budget())
        .unwrap_or(config::DEFAULT_BUDGET);
    render::render_context_markdown(packet, budget)
}

/// Outside any repository: print the packet of the workspace the current
/// directory is in. Built from files, with no git process. With no workspace
/// above, the error says how to make one.
fn print_workspace_packet(
    runner: &ProcessCommandRunner,
    cwd: &std::path::Path,
    args: &EnterArgs,
) -> Result<i32> {
    let Some(root) = workspace::find(cwd) else {
        anyhow::bail!(
            "not a Git repository, and no workspace above it: move into a repository, or \
             write {} to make this folder a workspace",
            workspace::WORKSPACE_PATH
        );
    };
    if args.for_diff || args.budget.is_some() {
        anyhow::bail!(
            "{} is a workspace, not a Git repository: --for-diff and --budget shape a \
             repository's packet",
            root.display()
        );
    }
    let packet = workspace::build(runner, &root)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&packet)?);
    } else {
        print!("{}", workspace::render_markdown(&packet));
    }
    // WP-08B TOI-002: a handover that could not be read is partial status.
    Ok(
        if packet.not_read.iter().any(|note| note.what == "handover") {
            4
        } else {
            0
        },
    )
}

/// How often `run` stamps its session marker while the agent runs: a file
/// write, never a git process.
const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(60);

fn run_run(mut args: RunArgs) -> Result<i32> {
    args.task = args.task.filter(|task| !task.trim().is_empty());
    args.briefing = args.briefing.filter(|briefing| !briefing.trim().is_empty());
    args.alert.retain(|alert| !alert.trim().is_empty());

    // Armed before a session can exist, not after: a signal that arrives
    // while the marker is being written must not kill the wrapper and strand
    // the marker of a session that never ran.
    let termination =
        TerminationWatch::install().context("failed to register termination signal handlers")?;

    let cwd = current_dir()?;
    let runner = ProcessCommandRunner;
    let worktree = match git::discover(&runner, &cwd) {
        Ok(worktree) => worktree,
        // Git ran and said no: a session outside any repository.
        // A missing git stays an error — that is not the same as "no repo".
        Err(ToimijaError::NotGitRepo) => {
            return run_outside_repo(args, &cwd, &termination);
        }
        Err(error) => return Err(error).context("not a Git repository"),
    };
    let repo_root = worktree.root.clone();
    say_no_intent(&args);
    // The packet first: a repository whose state cannot be read starts no
    // session and no agent.
    let mut packet = context::work_out(&runner, &worktree, args.for_diff)?;
    let repo_config = RepoConfig::load_optional(&repo_root)?
        .unwrap_or_else(|| RepoConfig::default_for(&repo_root));
    // Which harnesses are known and how each takes the prompt: harness.v1
    // profiles, merged built-in < global < repository, with the legacy
    // `agents:` table last at the repository level.
    let harnesses =
        crate::adapters::harness::Harnesses::load(Some(&repo_root), &repo_config.agents)?;
    // Asked to stop before any marker exists: leave without creating one.
    if let Some(number) = termination.requested() {
        eprintln!("toimija run: termination requested before the session opened");
        return Ok(i32::try_from(128 + number).unwrap_or(1));
    }

    let mut session = session::Session::open(
        &repo_root,
        &args.command,
        args.intent.clone(),
        args.scope.clone(),
    )
    .context("failed to open the toimija session")?;
    if args.name.is_some() || args.role.is_some() {
        // The marker is on disk already: a failure here ends the session,
        // so none is left for an agent that never launched.
        if let Err(error) = session.record_identity(args.name.clone(), args.role.clone()) {
            end_after_startup_failure(session);
            return Err(error);
        }
    }
    // The branch and HEAD at entry stay on the marker, so a later packet can
    // show drift.
    if let Err(error) = session.record_git(packet.git.branch.clone(), packet.git.head_oid.clone()) {
        end_after_startup_failure(session);
        return Err(error);
    }
    packet.session = Some(context::SessionBlock::of(session.marker()));
    prune_ended_beside(&runner, &repo_root);
    let markdown = render_packet(&packet, args.budget);
    println!("{markdown}");

    if let Some(number) = termination.requested() {
        end_after_startup_failure(session);
        eprintln!("toimija run: termination requested before the agent launched — session ended");
        return Ok(i32::try_from(128 + number).unwrap_or(1));
    }

    let (program, rest) = args
        .command
        .split_first()
        .expect("clap `required = true` guarantees at least one argument");
    // For a known or configured agent the packet travels in argv — in context
    // by construction. Anything else gets only the environment handshake, and
    // says so instead of silently degrading. The `agents:` section of
    // repo.yaml extends the built-in table, so any harness can be taught
    // delivery without patching this crate.
    let mut composed = crate::adapters::agents::compose_launch_prompt(
        program,
        &markdown,
        args.task.as_deref(),
        &harnesses,
    );
    finish_prompt(&mut composed, &args);
    match &composed {
        Some(_)
            if crate::adapters::agents::idle_codex(
                program,
                rest,
                args.task.is_some(),
                &harnesses,
            ) =>
        {
            eprintln!(
                "toimija run: delivery: Codex session instructions; waiting for your first task"
            );
        }
        Some(_) => {
            eprintln!(
                "toimija run: delivery: launch prompt with the packet inlined for `{program}`"
            );
            say_own_codex_instructions_kept(program, rest, &args, &harnesses);
        }
        None => {
            eprintln!("toimija run: delivery: env-var only — not guaranteed for `{program}`");
            let items = undelivered(true, &args);
            warn_undelivered(
                program,
                "is not a known or configured agent",
                &items,
                "or teach toimija its prompt under `agents:` in .toimija/repo.yaml",
            );
            record_undelivered(&mut session, items);
        }
    }
    // The prompt travels where the agent reads it (`launch_args`): last
    // positional argument, or after the flag a built-in takes or its `agents:`
    // entry names. A nested launch (inside this session) is made headless
    // where the agent supports it, so no tab opens in the person's windows.
    let work = session::work_id(args.work_id.as_deref());
    let mut handshake = session.env();
    handshake.push(("TOIMIJA_WORK_ID", work.clone().into()));
    // A daemon may have inherited another launch's state directory. Only
    // representable paths can go in its text configuration. Never substitute
    // a lossy spelling or let an optional title prevent a repository launch.
    let mut shell = handshake.clone();
    shell.push((
        session::STATE_DIR_ENV,
        session::outside_root()
            .and_then(|p| p.into_os_string().into_string().ok())
            .unwrap_or_default()
            .into(),
    ));
    let launch_rest = crate::adapters::agents::launch_rest(
        crate::adapters::agents::inside_session(),
        program,
        rest,
        &harnesses,
    );
    let child_args = match crate::adapters::agents::shell_env_args(program, &shell, &[]).and_then(
        |mut child_args| {
            child_args.extend_from_slice(&launch_rest);
            if let Some(prompt) = composed {
                child_args.extend(crate::adapters::agents::launch_args(
                    program,
                    &launch_rest,
                    prompt,
                    args.task.is_some(),
                    &harnesses,
                )?);
            }
            Ok(child_args)
        },
    ) {
        Ok(child_args) => child_args,
        Err(error) => {
            end_after_startup_failure(session);
            return Err(error);
        }
    };
    eprintln!(
        "toimija run: launching `{program}` (session {})",
        session.id
    );
    declare_work(&args, &work);
    let started = || {
        let mut occurrence = crate::occurrence::work_started(&session.id, program);
        occurrence.correlation_keys.push(work.clone());
        let common = worktree
            .common_dir
            .clone()
            .unwrap_or_else(|| repo_root.join(".git"));
        if let Err(error) = crate::occurrence::store::save(&common, &occurrence) {
            eprintln!("toimija: occurrence write failed: {error}");
        }
    };
    let mut child = std::process::Command::new(program);
    child
        .args(&child_args)
        .current_dir(&repo_root)
        .envs(handshake);
    let mut heartbeat = Heartbeat::new(&repo_root, &session.id);
    let launched = supervise_agent(&mut child, &termination, started, || heartbeat.beat());
    heartbeat.report();

    // The agent is gone: so is its session. What it declared while it ran
    // comes back with the marker, for the summary.
    let ended = end_session(session);
    if launched.is_ok() {
        // One `git status`: where the agent left the work.
        match git::status_state(&runner, &worktree) {
            Ok(exit) => eprint!(
                "\n{}",
                render_run_summary(&packet.git, &exit, &consumption(ended.as_ref(), &args))
            ),
            Err(error) => eprintln!("toimija run: could not compute exit summary: {error:#}"),
        }
    }
    let status = launched.with_context(|| format!("failed to launch `{program}`"))?;
    Ok(wrapped_exit_code(status))
}

/// `run` outside any Git repository: a visible session with no packet (in a
/// workspace, the workspace's packet). The marker lives under the
/// machine-local state root, never in `folder`, and `toimija sessions
/// --outside-repos` lists it.
fn run_outside_repo(
    args: RunArgs,
    folder: &std::path::Path,
    termination: &TerminationWatch,
) -> Result<i32> {
    say_no_intent(&args);
    if args.for_diff || args.budget.is_some() {
        anyhow::bail!(
            "not a Git repository: --for-diff and --budget shape the context packet, and \
             outside a repository there is none"
        );
    }
    // In a workspace the launch prompt carries the workspace packet. It is
    // read before the session opens, so a workspace file that does not parse
    // stops the launch instead of starting an agent with no context.
    let runner = ProcessCommandRunner;
    let workspace_packet = match workspace::find(folder) {
        Some(root) => Some(
            workspace::build(&runner, &root)
                .map(|packet| workspace::render_markdown(&packet))
                .context("failed to build the workspace packet")?,
        ),
        None => None,
    };
    // Profiles are read before the session opens, so a profile that does not
    // parse stops the launch instead of leaving a marker for an agent that
    // never launched — the same rule the workspace packet above follows.
    // No repo, so no repository profiles: built-in and global only.
    let harnesses = crate::adapters::harness::Harnesses::load(None, &Default::default())?;
    let state_root = session::outside_root().with_context(|| {
        format!(
            "not a Git repository, and no state directory for a session outside one: set {} \
             or HOME to an absolute path",
            session::STATE_DIR_ENV
        )
    })?;
    if let Some(number) = termination.requested() {
        eprintln!("toimija run: termination requested before the session opened");
        return Ok(i32::try_from(128 + number).unwrap_or(1));
    }
    let mut session = session::Session::open_outside(
        &state_root,
        folder,
        &args.command,
        args.intent.clone(),
        args.scope.clone(),
    )
    .context("failed to open the toimija session")?;
    if args.name.is_some() || args.role.is_some() {
        // The marker is on disk already: a failure here ends the session,
        // so none is left for an agent that never launched.
        if let Err(error) = session.record_identity(args.name.clone(), args.role.clone()) {
            end_after_startup_failure(session);
            return Err(error);
        }
    }
    if workspace_packet.is_some() {
        eprintln!(
            "toimija run: {} is in a workspace, not a Git repository — session {} gets the \
             workspace packet; it is recorded under {} and listed by `toimija sessions \
             --outside-repos`",
            folder.display(),
            session.id,
            state_root.display()
        );
    } else {
        eprintln!(
            "toimija run: {} is not inside a Git repository — session {} has no context packet; \
             it is recorded under {} and listed by `toimija sessions --outside-repos`",
            folder.display(),
            session.id,
            state_root.display()
        );
    }
    prune_ended_beside(&runner, &state_root);

    if let Some(number) = termination.requested() {
        end_after_startup_failure(session);
        eprintln!("toimija run: termination requested before the agent launched — session ended");
        return Ok(i32::try_from(128 + number).unwrap_or(1));
    }

    let (program, rest) = args
        .command
        .split_first()
        .expect("clap `required = true` guarantees at least one argument");
    let mut composed = crate::adapters::agents::compose_outside_prompt(
        program,
        folder,
        workspace_packet.as_deref(),
        args.task.as_deref(),
        &harnesses,
    );
    finish_prompt(&mut composed, &args);
    match &composed {
        Some(_)
            if crate::adapters::agents::idle_codex(
                program,
                rest,
                args.task.is_some(),
                &harnesses,
            ) =>
        {
            eprintln!(
                "toimija run: delivery: Codex session instructions; waiting for your first task"
            );
        }
        Some(_) => {
            if workspace_packet.is_some() {
                eprintln!(
                    "toimija run: delivery: launch prompt with the workspace packet inlined for `{program}`"
                );
            } else {
                eprintln!("toimija run: delivery: launch prompt (no packet) for `{program}`");
            }
            say_own_codex_instructions_kept(program, rest, &args, &harnesses);
        }
        None => {
            eprintln!("toimija run: delivery: env-var only — not guaranteed for `{program}`");
            // No packet outside a repository, so only what the caller passed
            // can be lost here.
            let items = undelivered(workspace_packet.is_some(), &args);
            warn_undelivered(
                program,
                "is not a known agent",
                &items,
                "or run a known agent",
            );
            record_undelivered(&mut session, items);
        }
    }
    let work = session::work_id(args.work_id.as_deref());
    let mut handshake = session.env_outside();
    handshake.push(("TOIMIJA_WORK_ID", work.clone().into()));
    let cleared: Vec<&str> = session::REPO_ONLY_ENV.to_vec();
    let launch_rest = crate::adapters::agents::launch_rest(
        crate::adapters::agents::inside_session(),
        program,
        rest,
        &harnesses,
    );
    let child_args = match crate::adapters::agents::shell_env_args(program, &handshake, &cleared)
        .and_then(|mut child_args| {
            child_args.extend_from_slice(&launch_rest);
            if let Some(prompt) = composed {
                child_args.extend(crate::adapters::agents::launch_args(
                    program,
                    &launch_rest,
                    prompt,
                    args.task.is_some(),
                    &harnesses,
                )?);
            }
            Ok(child_args)
        }) {
        Ok(child_args) => child_args,
        Err(error) => {
            end_after_startup_failure(session);
            return Err(error);
        }
    };
    eprintln!(
        "toimija run: launching `{program}` (session {}, outside any repository)",
        session.id
    );
    let mut child = std::process::Command::new(program);
    child.args(&child_args).current_dir(folder).envs(handshake);
    for key in &cleared {
        child.env_remove(key);
    }
    declare_work(&args, &work);
    let mut heartbeat = Heartbeat::new(&state_root, &session.id);
    let launched = supervise_agent(&mut child, termination, || {}, || heartbeat.beat());
    heartbeat.report();
    end_session(session);
    let status = launched.with_context(|| format!("failed to launch `{program}`"))?;
    Ok(wrapped_exit_code(status))
}

/// Stamps the session marker while the agent runs. A failure is kept, not
/// printed, while the agent owns the terminal, and reported once it exits.
struct Heartbeat<'a> {
    root: &'a std::path::Path,
    id: &'a str,
    failures: usize,
    last_error: Option<String>,
}

impl<'a> Heartbeat<'a> {
    fn new(root: &'a std::path::Path, id: &'a str) -> Self {
        Self {
            root,
            id,
            failures: 0,
            last_error: None,
        }
    }

    fn beat(&mut self) {
        if let Err(error) = session::touch(self.root, self.id) {
            self.failures += 1;
            self.last_error = Some(format!("{error:#}"));
        }
    }

    fn report(&self) {
        if let Some(error) = &self.last_error {
            eprintln!(
                "toimija run: the session marker could not be stamped {} time(s), so other \
                 sessions may have seen this one as stale: {error}",
                self.failures
            );
        }
    }
}

/// Remove the markers beside this session whose process is provably gone:
/// sessions whose `run` was killed before it could remove its own. Best
/// effort: a failure is logged, and never stops the launch.
fn prune_ended_beside(runner: &ProcessCommandRunner, root: &std::path::Path) {
    if let Err(error) = sessions::prune_ended(runner, root) {
        warn!(event = "toimija.session.prune_failed", error = %format!("{error:#}"));
    }
}

/// End the session: its marker is removed, so no reader takes it for a
/// working one. Returns the marker as it stood last, or `None` when it could
/// not be removed, which is said.
fn end_session(session: session::Session) -> Option<session::SessionMarker> {
    let marker_path = session.dir.join("session.json");
    match session.end() {
        Ok(marker) => Some(marker),
        Err(error) => {
            eprintln!(
                "toimija run: could not remove the session marker; it stays on disk until its \
                 process is seen gone. Remove {}: {error:#}",
                marker_path.display()
            );
            None
        }
    }
}

fn end_after_startup_failure(session: session::Session) {
    end_session(session);
}

/// Termination signals set a flag instead of killing the wrapper, for as long
/// as this value lives.
///
/// Registration has to begin before a session marker exists on disk, not when
/// the agent launches. A signal arriving while the session opens would
/// otherwise kill toimija outright and leave the marker of a session that never
/// ran, until a later `run` beside it sees its process gone.
///
/// The flag records *which* signal arrived, so the exit code can stay honest at
/// 128 + signal rather than guessing one.
struct TerminationWatch {
    signal: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(unix)]
    registrations: Vec<signal_hook::SigId>,
}

impl TerminationWatch {
    #[cfg(unix)]
    fn install() -> std::io::Result<Self> {
        use std::sync::Arc;
        use std::sync::atomic::AtomicUsize;

        let signal = Arc::new(AtomicUsize::new(0));
        let registrations = [
            signal_hook::consts::SIGTERM,
            signal_hook::consts::SIGHUP,
            signal_hook::consts::SIGINT,
        ]
        .into_iter()
        .map(|number| {
            signal_hook::flag::register_usize(
                number,
                Arc::clone(&signal),
                usize::try_from(number).unwrap_or(0),
            )
        })
        .collect::<std::io::Result<Vec<_>>>()?;
        Ok(Self {
            signal,
            registrations,
        })
    }

    #[cfg(not(unix))]
    fn install() -> std::io::Result<Self> {
        Ok(Self {
            signal: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        })
    }

    /// The signal that arrived, if one has, leaving the flag set.
    fn requested(&self) -> Option<usize> {
        match self.signal.load(std::sync::atomic::Ordering::SeqCst) {
            0 => None,
            number => Some(number),
        }
    }

    /// The signal that arrived since the last call, clearing the flag so a
    /// second signal is distinguishable from the first.
    fn take(&self) -> Option<usize> {
        match self.signal.swap(0, std::sync::atomic::Ordering::SeqCst) {
            0 => None,
            number => Some(number),
        }
    }
}

impl Drop for TerminationWatch {
    fn drop(&mut self) {
        #[cfg(unix)]
        for id in self.registrations.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

/// Run the wrapped agent to completion, forwarding termination signals to it.
///
/// `Command::status()` alone would orphan the agent: a signal delivered to this
/// process only (`kill <toimija-pid>`, a closing terminal's SIGHUP) kills the
/// wrapper, and the agent tree is reparented to init and keeps running headless.
/// The agent intentionally stays in this process's process group — it is an
/// interactive foreground program and must keep the terminal (a background
/// process group reading the tty is stopped with SIGTTIN) — so Ctrl-C still
/// reaches it directly from the tty; forwarded here are the signals that target
/// this PID specifically. Registering SIGINT also means an interrupt does not
/// kill the wrapper before it can remove the session marker and print the exit
/// summary.
///
/// While the agent runs, `heartbeat` is called once every [`HEARTBEAT`]: the
/// only work this loop does besides waiting, and it starts no process.
#[cfg(unix)]
fn supervise_agent(
    command: &mut std::process::Command,
    termination: &TerminationWatch,
    started: impl FnOnce(),
    mut heartbeat: impl FnMut(),
) -> std::io::Result<std::process::ExitStatus> {
    let mut child = command.spawn()?;
    started();
    let mut forwarded_at: Option<Instant> = None;
    let mut beat_at = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => return Err(error),
        }
        if beat_at.elapsed() >= HEARTBEAT {
            heartbeat();
            beat_at = Instant::now();
        }
        if termination.take().is_some() && forwarded_at.is_none() {
            if let Ok(pid) = i32::try_from(child.id()) {
                // SAFETY: pid is the live child just spawned above; SIGTERM to
                // a single PID we own is the intended forwarding.
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
                eprintln!(
                    "toimija run: termination requested — forwarded to the agent (pid {pid})"
                );
            }
            forwarded_at = Some(Instant::now());
        }
        if let Some(at) = forwarded_at
            && should_force_kill(at.elapsed())
        {
            let _ = child.kill();
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    Ok(status)
}

#[cfg(not(unix))]
fn supervise_agent(
    command: &mut std::process::Command,
    _termination: &TerminationWatch,
    started: impl FnOnce(),
    _heartbeat: impl FnMut(),
) -> std::io::Result<std::process::ExitStatus> {
    let mut child = command.spawn()?;
    started();
    child.wait()
}

/// Escalation policy after SIGTERM has been forwarded to the agent.
///
/// Called once per 50ms poll tick; `since_forward` is how long ago the SIGTERM
/// went out. Return true to SIGKILL the agent now.
///
/// Policy: a fixed grace window. An agent mid-write (session transcript, git
/// index) gets time to flush and exit on the SIGTERM; a hung agent — the
/// battery-drain incident this function exists to end — is force-killed once
/// the window closes. Interactive agents normally exit on SIGTERM well under
/// ten seconds, so twenty is generous without being unbounded.
#[cfg(unix)]
fn should_force_kill(since_forward: std::time::Duration) -> bool {
    const GRACE: std::time::Duration = std::time::Duration::from_secs(20);
    since_forward > GRACE
}

/// Say why a Codex launch with no task starts a turn: the user's own
/// `developer_instructions` holds the slot an idle launch would fill.
fn say_own_codex_instructions_kept(
    program: &str,
    rest: &[String],
    args: &RunArgs,
    harnesses: &crate::adapters::harness::Harnesses,
) {
    use crate::adapters::agents::{CodexStart, codex_start};
    if codex_start(program, rest, args.task.is_some(), harnesses)
        == Some(CodexStart::OwnInstructions)
    {
        eprintln!(
            "toimija run: your own `developer_instructions` is kept; the packet goes in the \
             first message instead, so Codex starts a turn"
        );
    }
}

/// Finish a composed launch prompt: the briefing at the end, after the packet
/// and the task; the alerts in front of everything, capped, saying so on
/// stderr when they were cut.
fn finish_prompt(composed: &mut Option<String>, args: &RunArgs) {
    let Some(prompt) = composed else {
        return;
    };
    if let Some(briefing) = &args.briefing {
        prompt.push_str(&format!("\n{briefing}\n"));
    }
    let (alerts, cut) = crate::adapters::agents::cap_alerts(&args.alert);
    if cut > 0 {
        eprintln!(
            "toimija run: warning: alerts exceed {} bytes; {cut} bytes were cut",
            crate::adapters::agents::ALERT_CAP_BYTES
        );
    }
    crate::adapters::agents::prepend_alerts(prompt, &alerts, cut);
}

/// What `run` had for an agent it cannot deliver to, in the order a launch
/// prompt carries it: the alerts, the packet (inside a repository), the
/// task, the caller's briefing.
fn undelivered(packet: bool, args: &RunArgs) -> Vec<String> {
    [
        (!args.alert.is_empty(), "alert"),
        (packet, "packet"),
        (args.task.is_some(), "task"),
        (args.briefing.is_some(), "briefing"),
    ]
    .into_iter()
    .filter(|(lost, _)| *lost)
    .map(|(_, item)| item.to_string())
    .collect()
}

/// Say, before the launch and while the terminal is still ours, what the
/// agent will not have in its context. Nothing lost, nothing said.
fn warn_undelivered(program: &str, why: &str, items: &[String], remedy: &str) {
    if items.is_empty() {
        return;
    }
    eprintln!(
        "toimija run: warning: `{program}` {why}; not delivered: {}",
        items.join(", ")
    );
    let handed: Vec<&str> = items
        .iter()
        .map(String::as_str)
        .filter(|item| *item != "packet")
        .collect();
    let packet = items.iter().any(|item| item == "packet");
    let mut steps = Vec::new();
    if packet {
        steps.push("have it run `toimija enter` for its packet".to_string());
    }
    if !handed.is_empty() {
        steps.push(format!("give it its {} yourself", handed.join(" and ")));
    }
    eprintln!("toimija run: {}, {remedy}", steps.join(" and "));
}

/// Keep the loss on the session marker, where `sessions --json` shows it.
/// Best-effort: a marker write failing here is reported but does not stop the
/// launch.
fn record_undelivered(session: &mut session::Session, items: Vec<String>) {
    if items.is_empty() {
        return;
    }
    if let Err(error) = session.record_undelivered(items) {
        eprintln!(
            "toimija run: could not record the undelivered briefing on the session: {error:#}"
        );
    }
}

/// What the session consumed of toimija — and nothing else: built only from
/// toimija-owned state (the session marker); nothing observed about the
/// agent's behavior or file access.
struct Consumption {
    /// The intent and where it was said; `None` when none was ever given.
    intent: Option<(String, &'static str)>,
    expansions: usize,
}

/// `ended` is the marker as the session left it; `None` when it could not be
/// read back, and then only what was given at launch is known.
fn consumption(ended: Option<&session::SessionMarker>, args: &RunArgs) -> Consumption {
    let said = ended.and_then(|marker| marker.intent.clone());
    let intent = match (said, args.intent.clone()) {
        (Some(text), Some(launch)) if text == launch => Some((text, "declared at launch")),
        (Some(text), Some(_)) => Some((text, "updated mid-session")),
        (Some(text), None) => Some((text, "declared mid-session")),
        (None, launch) => launch.map(|text| (text, "declared at launch")),
    };
    let expansions = ended
        .map(|marker| marker.scope.len().saturating_sub(args.scope.len()))
        .unwrap_or(0);
    Consumption { intent, expansions }
}

/// Bookend a `run` session: a compact, stderr-bound summary of what the wrapped
/// command did to the repo, by comparing the Git state at entry with the one
/// `git status` read at exit. Only the deltas worth a glance are shown — a
/// switched branch, a moved HEAD (commits made), the working tree at exit,
/// and what the session consumed of toimija (intent, declared expansions).
fn render_run_summary(
    entry: &git::GitState,
    exit: &git::GitState,
    consumption: &Consumption,
) -> String {
    use std::fmt::Write;

    let mut out = String::new();
    let _ = writeln!(out, "toimija run: session summary");

    // Branch — flag a switch, since `run` happily wraps a session that checks
    // out a different branch midway.
    match (&entry.branch, &exit.branch) {
        (Some(before), Some(after)) if before != after => {
            let _ = writeln!(out, "  branch:    {before} → {after}");
        }
        (_, Some(now)) => {
            let _ = writeln!(out, "  branch:    {now}");
        }
        _ => {}
    }

    // HEAD — did commits land while the session ran?
    if let (Some(before), Some(after)) = (&entry.head_oid, &exit.head_oid)
        && before != after
    {
        let _ = writeln!(
            out,
            "  HEAD:      {} → {} (moved)",
            short_oid(before),
            short_oid(after)
        );
    }

    // WP-08B WI-6b: identity fields that could not be represented are said
    // here — this path has no warnings channel of its own.
    for gap in &exit.identity_gaps {
        let _ = writeln!(out, "  identity gap: {gap}");
    }

    // Working tree as the session leaves it: the repository's work, never
    // Toimija's own files, which Git lists where they are not ignored.
    let conflicted = git::work_paths(&exit.conflicted_files).count();
    let conflicts = if conflicted == 0 {
        String::new()
    } else {
        format!(", {conflicted} conflicted")
    };
    let _ = writeln!(
        out,
        "  worktree:  {} staged, {} unstaged, {} untracked{conflicts}",
        git::work_files(&exit.staged_files).count(),
        git::work_files(&exit.unstaged_files).count(),
        git::work_paths(&exit.untracked_files).count(),
    );

    match &consumption.intent {
        Some((intent, source)) => {
            // Declared text, escaped like every other human-facing reading:
            // the summary is stderr-bound output too, and a hostile intent
            // must not forge a line or emit a raw escape or bidi control here.
            let _ = writeln!(
                out,
                "  intent:    \"{}\" ({source})",
                crate::path_codec::escape_text(intent)
            );
        }
        None => {
            let _ = writeln!(out, "  intent:    not given");
        }
    }
    if consumption.expansions == 0 {
        let _ = writeln!(out, "  expansions: none declared");
    } else {
        let _ = writeln!(
            out,
            "  expansions: {} scope path(s) declared while working",
            consumption.expansions
        );
    }
    out
}

/// Short form of a Git OID for display, robust to already-short or empty input.
fn short_oid(oid: &str) -> &str {
    let end = oid.char_indices().nth(7).map_or(oid.len(), |(at, _)| at);
    &oid[..end]
}

/// The exit code a transparent wrapper should adopt for a finished child. On
/// Unix a signal-terminated child has no exit code; follow the shell convention
/// of `128 + signal` (e.g. SIGTERM → 143) so termination is not flattened to 1.
#[cfg(unix)]
fn wrapped_exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(1)
}

#[cfg(not(unix))]
fn wrapped_exit_code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

/// The workspace a command run at `cwd` belongs to: the one above the folder
/// when outside a repository, or the one directly above the repository's
/// main working copy.
fn workspace_of(
    runner: &ProcessCommandRunner,
    cwd: &std::path::Path,
) -> Option<std::path::PathBuf> {
    match git::discover(runner, cwd) {
        Ok(found) => {
            let common = found.common_dir?.canonicalize().ok()?;
            let main = (common.file_name()? == ".git").then(|| common.parent())??;
            let above = main.parent()?;
            // Presence without following links, as `workspace::find`: a
            // linked workspace file is found and reported as a gap, never
            // mistaken for no workspace.
            workspace::has_workspace_file(above).then(|| above.to_path_buf())
        }
        Err(_) => workspace::find(cwd),
    }
}

/// The process this one was started from: the shell `side --open` was
/// typed in, which the pane it opens then follows.
#[cfg(unix)]
fn parent_shell() -> Option<u32> {
    Some(std::os::unix::process::parent_id())
}

#[cfg(not(unix))]
fn parent_shell() -> Option<u32> {
    None
}

fn run_side(args: SideArgs) -> Result<i32> {
    let focused = args
        .focused
        .then(crate::side::focused_ghostty)
        .transpose()?;
    let cwd = match &focused {
        Some(terminal) => terminal.cwd.clone(),
        None => current_dir()?,
    };
    let runner = ProcessCommandRunner;
    let Some(root) = workspace_of(&runner, &cwd) else {
        anyhow::bail!(
            "no workspace here: `toimija side` shows the projects of a workspace. Write {} in \
             the folder that holds your repositories",
            workspace::WORKSPACE_PATH
        );
    };
    let project = match args.project.as_deref() {
        Some(name) => Some(name.to_owned()),
        None => crate::side::session_project(
            &runner,
            &root,
            &cwd,
            focused.as_ref().map(|terminal| terminal.pid),
        )?,
    };
    if args.open {
        let exe = std::env::current_exe().context("failed to find the toimija that is running")?;
        let env = |name: &str| match (args.focused, name) {
            (true, "TERM_PROGRAM") => Some("ghostty".to_owned()),
            (true, "TMUX" | "TMUX_PANE") => None,
            _ => std::env::var(name).ok(),
        };
        let (tty, follow) = match focused {
            Some(terminal) => (Some(terminal.tty), None),
            None => (crate::side::own_tty(), parent_shell()),
        };
        // The pane cannot read the session itself: Ghostty starts it with its
        // own environment. A project a session implied is told to it, marked
        // as inferred so a pane following a shell keeps following.
        let inferred = !args.focused && args.project.is_none() && project.is_some();
        return match crate::side::opener_with(
            &exe,
            &cwd,
            project.as_deref(),
            inferred,
            &env,
            tty.as_deref(),
            follow,
        ) {
            Ok((program, arguments)) => {
                // Bounded like the pane's other tool children (PR #330
                // follow-up, owner item 4): an opener that does not answer
                // within the deadline is killed, reaped and said — never a
                // hang. `Path::new(".")` is the directory the opener would
                // inherit today; its output, far under the cap, is captured
                // rather than inherited.
                let args: Vec<&str> = arguments.iter().map(String::as_str).collect();
                let output = BoundedCommandRunner
                    .run(std::path::Path::new("."), &program, &args)
                    .with_context(|| format!("{program} could not be run"))?;
                let status = output.status;
                if status != 0 {
                    // The captured stderr is said with the failure: an
                    // opener's diagnostics (a Ghostty automation permission
                    // error, say) reached the user when stdio was inherited
                    // (review round 1, look).
                    let stderr = output.stderr_lossy();
                    let stderr = stderr.trim();
                    let detail = if stderr.is_empty() {
                        String::new()
                    } else {
                        format!(": {stderr}")
                    };
                    anyhow::bail!(
                        "{program} did not open the pane (status {status}{detail}). Open a split \
                         yourself and run `toimija side` in it"
                    );
                }
                Ok(0)
            }
            Err(how) => {
                println!("{how}");
                Ok(1)
            }
        };
    }
    crate::side::run(
        &runner,
        &root,
        &cwd,
        crate::side::Options {
            project,
            inferred_project: args.inferred_project,
            once: args.once,
            width: args.width,
            fit: args.fit,
            follow: args.follow,
            beside: args.beside,
        },
    )
}

/// Exit code 4 when part of the picture could not be read: the graph is
/// printed, with what is missing named, but it is not the whole of it.
fn run_graph(args: GraphArgs) -> Result<i32> {
    let cwd = current_dir()?;
    let runner = ProcessCommandRunner;
    let Ok(repo_root) = git::discover_repo_root(&runner, &cwd) else {
        // Outside a repository, in a workspace: where the work stands across
        // its projects.
        let Some(root) = workspace::find(&cwd) else {
            anyhow::bail!(
                "not a Git repository, and no workspace above it: move into a repository, \
                 or write {} to make this folder a workspace",
                workspace::WORKSPACE_PATH
            );
        };
        let view = crate::project::build(&runner, &root, args.project.as_deref())?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&view)?);
        } else {
            print!("{}", crate::project::render_text(&view, 100));
        }
        return Ok(if view.warnings.is_empty() { 0 } else { 4 });
    };
    if args.project.is_some() {
        anyhow::bail!(
            "--project picks a project of a workspace: run `toimija graph --project` in the \
             workspace folder, not inside a repository"
        );
    }
    // A receipt read the read-scope register denied is said in the graph's
    // warnings, never silently dropped (review finding): the prover
    // collects the gate's said gaps and they join the warnings below.
    let denials = std::cell::RefCell::new(Vec::new());
    let prover = |dir: &std::path::Path, commit: &str| {
        let (proof, gate) = crate::graph::sykli_said(dir, commit);
        denials.borrow_mut().extend(gate.gaps.iter().cloned());
        proof
    };
    let mut graph = crate::graph::build(&runner, &repo_root, &args.base, &prover)?;
    for gap in denials.borrow().iter() {
        if !graph.warnings.contains(gap) {
            graph.warnings.push(gap.clone());
        }
    }
    // One more sykli process says, for every branch at once, what its
    // landing waits for from a person.
    crate::graph::with_approvals(
        &mut graph,
        &crate::graph::sykli_branch_status(&repo_root),
        &|commit| crate::graph::carries_contract(&repo_root, commit),
    );
    if args.json {
        println!("{}", serde_json::to_string_pretty(&graph)?);
    } else {
        print!("{}", crate::graph::render_text(&graph));
    }
    Ok(if graph.warnings.is_empty() { 0 } else { 4 })
}

/// Exit code 4 when part of the listing could not be read
/// ([`sessions::SessionsReport::whole`]): it is printed all the same.
fn run_sessions(args: SessionsArgs) -> Result<i32> {
    let cwd = current_dir()?;
    let runner = ProcessCommandRunner;
    // One git process names the root and the folders every worktree shares,
    // so the other worktrees can be seen.
    let discovered = (!args.outside_repos).then(|| git::locate(&runner, &cwd));
    let outside = matches!(discovered, None | Some(Err(ToimijaError::NotGitRepo)));
    let print = |report: &sessions::SessionsReport, empty: &str| -> Result<i32> {
        if args.json {
            // T-5: the versioned document rides the default-off env shadow;
            // the default output is byte-identical to today.
            println!(
                "{}",
                sessions::report_json(report, sessions::sessions_schema_shadow())?
            );
        } else {
            print!("{}", sessions::render_text(report, empty));
        }
        Ok(if report.whole() { 0 } else { 4 })
    };
    if outside {
        // Sessions `run` opened outside any repository. Reading them never
        // creates the state directory; an absent one holds none.
        let root = session::outside_root().with_context(|| {
            format!(
                "no state directory for sessions outside repositories: set {} or HOME to an \
                 absolute path",
                session::STATE_DIR_ENV
            )
        })?;
        if !args.json {
            println!("Sessions outside any Git repository ({}):", root.display());
        }
        return print(
            &sessions::report(&runner, &root)?,
            "No open sessions there.",
        );
    }
    let here = discovered
        .expect("a repository was looked for")
        .context("not a Git repository")?;
    // Every worktree of the clone, by work, and the sessions outside any
    // repository that name it: file reads, no git process.
    let report = sessions::clone_report(
        &runner,
        &here.root,
        here.common_dir.as_deref(),
        &sessions::outside(&runner),
    )?;
    let held = report.held.clone();
    let report = report.with_finished(worktrees::find(&runner, &here, || held));
    print(
        &report,
        "No open sessions in any worktree of this repository, nor outside any repository \
         naming it in scope.",
    )
}

fn declare_work(args: &RunArgs, work: &str) {
    eprintln!("toimija run: work {work}");
    if (args.remember_intent || session::keep_titles())
        && let Some(title) = &args.intent
        && let Err(err) = session::remember(work, title)
    {
        eprintln!("toimija: work title not saved: {err:#}");
    }
}

fn run_intent(args: IntentArgs) -> Result<i32> {
    let cwd = current_dir()?;
    let runner = ProcessCommandRunner;
    // The wrapped agent's own session id, injected by `run`'s env handshake.
    let id = std::env::var("TOIMIJA_SESSION")
        .ok()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "TOIMIJA_SESSION is not set — `toimija intent` speaks for a wrapped session, \
                 so run it from inside `toimija run -- <agent>` (the handshake provides the id)"
            )
        })?;
    let work = session::inherited_work();
    if args.remember_intent && work.is_none() {
        anyhow::bail!("no work ID; start with toimija run");
    }
    let (root, common) = session_root(&runner, &cwd, &id)?;
    // T-2/T-3 shadow (default off): the durable intent envelope lives in the
    // clone's common git dir; outside any repository there is none, and the
    // shadow says so before anything is written.
    if envelope::envelopes_shadow() && common.is_none() {
        anyhow::bail!(
            "{} is set, but no common git dir could be resolved — the durable intent envelope \
             (T-3) lives at <common>/.toimija/envelopes/; no intent envelope is written outside \
             a repository",
            envelope::ENVELOPES_ENV
        );
    }
    let marker = session::declare_intent(&root, &id, args.text, args.scope, args.name, args.role)?;
    // The retention steps belong to the primary declaration, which already
    // stands (the marker is written): they run **before** any shadow-envelope
    // step, so a later envelope failure never rolls them back. The wiring
    // order is the primary artifact first, then the envelope, and nothing is
    // rolled back (review finding: a failed shadow write used to skip
    // `--remember-intent` and the machine-wide title retention even though
    // the session marker already recorded the declaration).
    if (args.remember_intent || session::keep_titles())
        && let Some(work) = work
        && let Err(err) = session::remember(&work, marker.intent.as_deref().unwrap_or_default())
    {
        eprintln!("toimija: work title not saved: {err:#}");
    }
    if envelope::envelopes_shadow() {
        let common = common.expect("checked above");
        if let Some(code) = write_intent_envelope(&common, &marker)? {
            return Ok(code);
        }
    }
    info!(event = "toimija.session.intent_declared", session = %marker.id);
    // The echo is human-facing output too: declared text is escaped
    // ([`crate::path_codec::escape_text`]), so accepting a multiline intent
    // never forges a line or emits a raw terminal escape. The marker keeps
    // the text whole; every reading of it escapes the same way.
    let escape = crate::path_codec::escape_text;
    println!(
        "session {}: intent — {}",
        marker.id,
        escape(marker.intent.as_deref().unwrap_or("unknown"))
    );
    if let Some(name) = &marker.name {
        println!("  name: {}", escape(name));
    }
    if let Some(role) = &marker.role {
        println!("  role: {}", escape(role));
    }
    if !marker.scope.is_empty() {
        println!(
            "  scope: {}",
            marker
                .scope
                .iter()
                .map(|path| escape(path))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(0)
}

/// Write the session's durable intent envelope (T-2/T-3) under the shadow
/// gate, after the marker is written (the envelope records the marker's
/// post-declaration name and role). Returns `Ok(Some(code))` when the store
/// could not be read whole — the gaps said on stderr, nothing written, and
/// the reading's exit code (T-9/X-7: the reader exits 4 whenever coverage is
/// not complete); `Ok(None)` when the envelope was written; `Err` when the
/// write itself failed (said; the marker already stands, and a retry is
/// idempotent — the store is content-addressed).
fn write_intent_envelope(
    common: &std::path::Path,
    marker: &session::SessionMarker,
) -> Result<Option<i32>> {
    let now = envelope::now_rfc3339();
    let build = |previous: Vec<String>| {
        envelope::intent_envelope(&envelope::Intent {
            session: &marker.id,
            // X-6: a declared name or role is human-typed text that can be
            // an absolute path, so it travels as a digest, never verbatim.
            name_sha256: marker
                .name
                .as_ref()
                .map(|name| envelope::content_digest(name.as_bytes())),
            role_sha256: marker
                .role
                .as_ref()
                .map(|role| envelope::content_digest(role.as_bytes())),
            intent_sha256: envelope::content_digest(
                marker.intent.as_deref().unwrap_or_default().as_bytes(),
            ),
            previous,
            observed_at: &now,
            recorded_at: &now,
        })
    };
    // The subject key does not depend on `previous`, so a probe build names
    // it; the heads are read only from a store read whole (X-5).
    let (probe, _) = build(Vec::new()).map_err(anyhow::Error::msg)?;
    let subject = envelope::subject_key(&probe)
        .ok_or_else(|| anyhow::anyhow!("the intent envelope has no readable subject"))?;
    let previous = match envelope::heads(common, envelope::INTENT_SCHEMA, &subject) {
        Ok(previous) => previous,
        Err(reading) => {
            say_reading_gaps("intent envelope not written", &reading);
            return Ok(Some(reading.exit_code()));
        }
    };
    let (value, _) = build(previous).map_err(anyhow::Error::msg)?;
    let written = envelope::write_envelope(common, envelope::INTENT_SCHEMA, &value)
        .map_err(anyhow::Error::msg)?;
    info!(event = "toimija.envelope.written", schema = envelope::INTENT_SCHEMA, id = %written.id);
    Ok(None)
}

/// Say a reading's gaps on stderr, in safe words (X-6).
fn say_reading_gaps(what: &str, reading: &crate::coverage::Reading) {
    for gap in &reading.gaps {
        eprintln!("toimija: {what}: {} [{}]", gap.message, gap.scope);
    }
}

/// Build and write the work's durable handover envelope (T-2/T-3) under the
/// shadow gate, called **after** the handover file is written. The notes
/// travel as content digests only (X-6); the text stays in the handover
/// file. Returns `Ok(Some(code))` when the store could not be read whole —
/// the gaps said on stderr, nothing written, and the reading's exit code
/// (T-9/X-7) — and `Ok(None)` when the envelope was written.
///
/// The ordering is the primary file first, then the envelope, and nothing
/// is ever deleted: an envelope becomes visible only through the atomic
/// rename of a complete file, and once it is visible nothing after it can
/// fail — so no concurrent writer can ever link `previous` to an envelope
/// that is later rolled back (review round 2, look). A failed envelope write
/// is said as an error after the primary file stands and leaves no partial
/// file; a retry writes a fresh envelope linking the heads current then (the
/// hashed timestamps and heads are recomputed, so the id is not necessarily
/// the same — review round 3, look). Concurrent shadow handovers on one
/// branch have no reliable total order: the files are authoritative, the DAG
/// preserves every declaration but its shape — siblings or a chain — reflects
/// the order writers happened to observe each other, which need not match the
/// files, and `written_at` is advisory second-precision metadata, not an
/// ordering input (review rounds 4-5, looks) — a projector exposes conflicts
/// rather than choosing a winner (ARC-005), and write serialization belongs
/// to the producer-switch decision. (ohjaa
/// orders its decision envelope before the node write because ohjaa commits
/// both into git history in one commit; this store is plain files, where the
/// primary artifact standing without its shadow envelope is said and
/// retryable.)
fn write_handover_envelope(
    common: &std::path::Path,
    handover: &work::Handover,
) -> Result<Option<i32>> {
    let digest = |note: &Option<String>| {
        note.as_ref()
            .map(|text| envelope::content_digest(text.as_bytes()))
    };
    let now = envelope::now_rfc3339();
    let build = |previous: Vec<String>| {
        envelope::handover_envelope(&envelope::HandoverNote {
            branch: handover.branch.as_deref().unwrap_or_default(),
            head: handover.head.as_deref(),
            written_at: handover.written_at,
            unfinished_sha256: digest(&handover.unfinished),
            next_sha256: digest(&handover.next),
            surprised_sha256: digest(&handover.surprised),
            previous,
            observed_at: &now,
            recorded_at: &now,
        })
    };
    let (probe, _) = build(Vec::new()).map_err(anyhow::Error::msg)?;
    let subject = envelope::subject_key(&probe)
        .ok_or_else(|| anyhow::anyhow!("the handover envelope has no readable subject"))?;
    let previous = match envelope::heads(common, envelope::HANDOVER_SCHEMA, &subject) {
        Ok(previous) => previous,
        Err(reading) => {
            say_reading_gaps("handover envelope not written", &reading);
            return Ok(Some(reading.exit_code()));
        }
    };
    let (value, _) = build(previous).map_err(anyhow::Error::msg)?;
    let written = envelope::write_envelope(common, envelope::HANDOVER_SCHEMA, &value)
        .map_err(anyhow::Error::msg)?;
    info!(event = "toimija.envelope.written", schema = envelope::HANDOVER_SCHEMA, id = %written.id);
    Ok(None)
}

/// Where session `id` lives: the worktree the command runs in when its
/// marker is there, else another worktree of the same clone (`run` writes
/// the marker where it started, and its agent may have moved), else the
/// state root when `run` opened it outside any repository — so an agent
/// from such a session can still speak after changing into a repo. The root
/// is found by looking, never taken from the environment, so a handshake
/// cannot steer writes elsewhere. One git process; the clone's worktrees are
/// read from its common git dir's files. Returns the root and the clone's
/// common git dir (`None` outside any repository) — the same single lookup,
/// so the durable envelope layout (T-3) costs no new git process (T-9).
fn session_root(
    runner: &ProcessCommandRunner,
    cwd: &std::path::Path,
    id: &str,
) -> Result<(std::path::PathBuf, Option<std::path::PathBuf>)> {
    let here = git::locate(runner, cwd);
    if let Ok(here) = &here {
        if session::marker_exists(&here.root, id) {
            return Ok((here.root.clone(), here.common_dir.clone()));
        }
        let (copies, _) = here
            .common_dir
            .as_deref()
            .map(crate::work::checkouts)
            .unwrap_or_default();
        if let Some(copy) = copies
            .into_iter()
            .find(|copy| session::marker_exists(&copy.dir, id))
        {
            return Ok((copy.dir, here.common_dir.clone()));
        }
    }
    if let Some(outside) = session::outside_root().filter(|root| session::marker_exists(root, id)) {
        return Ok((outside, None));
    }
    let here = here.context("not a Git repository")?;
    // A git dir kept apart under another name than `.git` does not say where
    // its main working copy is, to git or to toimija: from another worktree
    // a session there cannot be found, which is not a session that ended.
    if let Some(common) = here.common_dir.as_deref()
        && crate::work::main_copy_unnamed(common)
        && here
            .absolute_git_dir
            .as_deref()
            .and_then(|own| std::fs::canonicalize(own).ok())
            != std::fs::canonicalize(common).ok()
    {
        anyhow::bail!(
            "no session marker for {id} in this worktree, the clone's other worktrees it \
             could find, or outside any repository; the clone's main working copy could not \
             be looked in, as a git dir not named .git does not say where its main working \
             copy is ({}): if the session runs there, run `toimija intent` there",
            common.display()
        );
    }
    // None holds it: let the worktree's path report the missing marker.
    Ok((here.root, here.common_dir))
}

fn run_handovers(args: HandoversArgs) -> Result<i32> {
    let cwd = current_dir()?;
    let runner = ProcessCommandRunner;
    // One git process names the clone's common git dir, where the handover of
    // each work is kept.
    let here = git::locate(&runner, &cwd).context("not a Git repository")?;
    let common = here
        .common_dir
        .clone()
        .context("the repository's common git dir could not be read")?;
    let report = work::handovers_report(&common);
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        if report.handovers.is_empty() && report.unreadable.is_empty() {
            println!("No handovers in this clone.");
        }
        for entry in &report.handovers {
            let when = work::utc_minute(entry.written_at);
            // Branch and first line come from a hand-writable handover file:
            // escaped, so neither forges a line nor emits a raw escape.
            let branch = crate::path_codec::escape_text(&entry.branch);
            let first_line = crate::path_codec::escape_text(&entry.first_line);
            if entry.first_line.is_empty() {
                println!("{branch}  {when}");
            } else {
                println!("{branch}  {when}  {first_line}");
            }
        }
        for reason in &report.unreadable {
            eprintln!("handover unreadable: {reason}");
        }
    }
    // WP-08B TOI-002: a handover that could not be read is partial status,
    // not a clean report — the readable ones are printed all the same.
    Ok(if report.unreadable.is_empty() { 0 } else { 4 })
}

fn run_pending(args: PendingArgs) -> Result<i32> {
    let cwd = current_dir()?;
    let runner = ProcessCommandRunner;
    let here = git::locate(&runner, &cwd).context("not a Git repository")?;
    let common = here
        .common_dir
        .clone()
        .context("the repository's common git dir could not be read")?;
    let report = pending::read(&runner, &here.root, &common, args.quick);
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", pending::render_text(&report));
    }
    Ok(if report.partial() { 4 } else { 0 })
}

fn run_hook(args: HookArgs) -> Result<i32> {
    let cwd = current_dir()?;
    let runner = ProcessCommandRunner;
    match args.command {
        HookCmd::Install => hook::install(&runner, &cwd),
        HookCmd::Remind { branch, head } => {
            anyhow::ensure!(
                !branch.is_empty()
                    && !branch.chars().any(char::is_control)
                    && matches!(head.len(), 40 | 64)
                    && head.bytes().all(|b| b.is_ascii_hexdigit()),
                "expected a local branch name and full commit ID"
            );
            let here = git::locate(&runner, &cwd).context("not a Git repository")?;
            let branch = if branch == "HEAD" {
                let reference = runner.run(&here.root, "git", &["symbolic-ref", "-q", "HEAD"])?;
                // A nonzero exit (a detached or unborn HEAD) is a known answer,
                // not a gap: no handover lookup happens.
                if reference.status != 0 {
                    return Ok(0);
                }
                // WP-08B FS-005 / WI-6b: the branch name is an identity — it
                // becomes the handover's file name — so it decodes strictly,
                // never lossily. A name that is not UTF-8 cannot be represented
                // as this architecture's &str identities, so it is a said gap,
                // not a U+FFFD name that could alias another branch's handover.
                let name = match git::strict_name(&reference.stdout, "HEAD symbolic-ref output") {
                    Ok(name) => name,
                    Err(reason) => {
                        println!(
                            "HEAD: the branch name git gave could not be represented ({reason}); no handover lookup is possible."
                        );
                        return Ok(0);
                    }
                };
                // A ref outside refs/heads/ is a known answer too, not a gap.
                let Some(name) = name.trim().strip_prefix("refs/heads/") else {
                    return Ok(0);
                };
                name.to_owned()
            } else {
                branch
            };
            let common = here
                .common_dir
                .context("cannot locate the clone's handovers")?;
            // WP-08B TOI-002: say which of the three it is — an unreadable
            // or mismatched handover is not "no handover".
            match work::look_handover(&common, &branch) {
                work::HandoverLook::Read(handover) if handover.head.as_ref() == Some(&head) => {}
                work::HandoverLook::Unreadable(reason) => println!(
                    "{branch:?}: the handover kept here could not be read ({reason}). Leave one with `toimija handover` on that branch."
                ),
                work::HandoverLook::Mismatch(named) => println!(
                    "{branch:?}: the handover file here names work {named:?}, not this branch, so it is not shown as this branch's. Leave one with `toimija handover` on that branch."
                ),
                _ => println!(
                    "{branch:?}: no matching handover found for this commit. Leave one with `toimija handover` on that branch."
                ),
            }
            println!("Learned something reusable? Suggest it with `ohjaa propose`.");
            Ok(0)
        }
    }
}

fn run_handover(args: HandoverArgs) -> Result<i32> {
    let given = |text: Option<String>| {
        text.map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    };
    let (unfinished, next, surprised) = (
        given(args.unfinished),
        given(args.next),
        given(args.surprised),
    );
    anyhow::ensure!(
        unfinished.is_some() || next.is_some() || surprised.is_some(),
        "say at least one thing for the next agent: --unfinished, --next or --surprised"
    );
    let cwd = current_dir()?;
    let runner = ProcessCommandRunner;
    // One git process names the root and the clone's common git dir, where
    // the handover of each work is kept.
    let here = git::locate(&runner, &cwd).context("not a Git repository")?;
    let common = here
        .common_dir
        .clone()
        .context("the repository's common git dir could not be read")?;
    // HEAD's id, then the full name of its branch: `--symbolic-full-name`
    // applies to the arguments after it, and never abbreviates (`--abbrev-ref`
    // says `heads/x` where a tag is named `x` too). An unborn HEAD answers
    // neither; a detached one names no branch.
    let (head, branch) = match runner.run(
        &here.root,
        "git",
        &["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"],
    ) {
        Ok(output) if output.status == 0 => match head_and_branch(&output.stdout) {
            Ok(pair) => pair,
            Err(reason) => {
                return Err(anyhow::anyhow!(
                    "HEAD could not be represented: {reason}; no handover is written"
                ));
            }
        },
        _ => (None, None),
    };
    // A branch with no commit yet: Git names no HEAD, and the HEAD file
    // still names the branch.
    let branch = branch.or_else(|| {
        head.is_none()
            .then(|| here.absolute_git_dir.as_deref().and_then(work::branch_at))
            .flatten()
    });
    let Some(branch) = branch else {
        anyhow::bail!(
            "HEAD is detached, and a handover belongs to a work, which is a branch: switch to \
             the branch the work is on (`git switch <branch>`) and write it again"
        );
    };
    let handover = work::Handover {
        written_at: session::now_secs(),
        session: session::ambient_session(&here.root).map(|(id, _)| id),
        branch: Some(branch.clone()),
        head,
        unfinished,
        next,
        surprised,
    };
    // T-2/T-3 shadow (default off): the primary file first, then the durable
    // envelope (see write_handover_envelope for the ordering rationale — once
    // an envelope is visible nothing after it can fail, so nothing is ever
    // rolled back and no concurrent writer can link to a deleted predecessor).
    work::write_handover(&common, &handover)?;
    if envelope::envelopes_shadow()
        && let Some(code) = write_handover_envelope(&common, &handover)?
    {
        return Ok(code);
    }
    info!(event = "toimija.handover.written", path = %work::handover_path(&common, &branch).display());
    println!(
        "Handover written for the next agent on {branch}: {}",
        [
            handover.unfinished.as_ref().map(|_| "unfinished"),
            handover.next.as_ref().map(|_| "for the next agent"),
            handover.surprised.as_ref().map(|_| "surprised by"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
    );
    Ok(0)
}

/// HEAD's oid and branch name from `git rev-parse HEAD --symbolic-full-name
/// HEAD`, decoded strictly (WP-08B FS-005 / WI-6b #324, review round 1
/// look): both are identities — the branch becomes the handover's file
/// name, the oid is recorded and compared — so an unrepresentable answer
/// is a said error, never a lossy name that could overwrite another
/// branch's handover. An unborn HEAD answers neither line; a detached one
/// names no branch.
fn head_and_branch(stdout: &[u8]) -> Result<(Option<String>, Option<String>), String> {
    // As str::trim: the ASCII whitespace off both ends of each line.
    fn trim(line: &[u8]) -> &[u8] {
        let start = line
            .iter()
            .position(|byte| !byte.is_ascii_whitespace())
            .unwrap_or(line.len());
        let end = line
            .iter()
            .rposition(|byte| !byte.is_ascii_whitespace())
            .map_or(start, |at| at + 1);
        &line[start..end]
    }
    let mut lines = stdout.split(|byte| *byte == b'\n');
    let head = Some(git::strict_name(
        trim(lines.next().unwrap_or_default()),
        "HEAD oid",
    )?)
    .filter(|head| !head.is_empty());
    let branch = match lines.next() {
        Some(line) => git::strict_name(trim(line), "HEAD branch name")?
            .strip_prefix("refs/heads/")
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        None => None,
    };
    Ok((head, branch))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::GitState;
    use std::path::PathBuf;

    /// WP-08B WI-6b (review round 1, look): HEAD's oid and branch name
    /// decode strictly — the branch becomes the handover's file name, so a
    /// lossy name could overwrite another branch's handover. The strict
    /// decodes removed, the lossy values appear and this goes red.
    #[test]
    fn head_and_branch_decode_strictly() {
        let (head, branch) = head_and_branch(b"abc123\nrefs/heads/feat/x\n").expect("decodes");
        assert_eq!(head.as_deref(), Some("abc123"));
        assert_eq!(branch.as_deref(), Some("feat/x"));
        // A detached HEAD names no branch; an unborn one answers neither.
        let (head, branch) = head_and_branch(b"abc123\nHEAD\n").expect("decodes");
        assert_eq!(head.as_deref(), Some("abc123"));
        assert_eq!(branch, None);
        let (head, branch) = head_and_branch(b"").expect("decodes");
        assert_eq!(head, None);
        assert_eq!(branch, None);
        // An unrepresentable oid or branch name is a said error.
        let error = head_and_branch(b"bad\xffoid\nrefs/heads/x\n").unwrap_err();
        assert!(error.contains("HEAD oid"), "{error}");
        assert!(error.contains("not UTF-8"), "{error}");
        let error = head_and_branch(b"abc123\nrefs/heads/bad\xffname\n").unwrap_err();
        assert!(error.contains("HEAD branch name"), "{error}");
        assert!(error.contains("not UTF-8"), "{error}");
    }

    fn not_found() -> std::io::Error {
        std::io::Error::from(std::io::ErrorKind::NotFound)
    }

    #[test]
    fn a_deleted_folder_is_named_from_pwd_only_when_that_path_is_gone() {
        let parent = tempfile::tempdir().unwrap();
        let gone = parent.path().join("removed-worktree");
        let said = format!(
            "{:#}",
            folder_unreadable(not_found(), Some(gone.clone().into()))
        );
        assert_eq!(
            said,
            format!(
                "the folder you are in ({}) no longer exists, it was deleted or moved: \
                 cd into a folder that exists and run it again",
                gone.display()
            )
        );

        // A PWD that still exists, is relative or is missing names nothing.
        for pwd in [
            Some(parent.path().as_os_str().to_owned()),
            Some("gone".into()),
            None,
        ] {
            let said = format!("{:#}", folder_unreadable(not_found(), pwd.clone()));
            assert!(
                said.starts_with("the folder you are in no longer exists"),
                "{pwd:?}: {said}"
            );
        }
    }

    #[test]
    fn an_unreadable_folder_that_is_not_gone_keeps_the_os_reason() {
        let error = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let said = format!("{:#}", folder_unreadable(error, None));
        assert!(
            said.starts_with("cannot read the folder you are in: "),
            "{said}"
        );
        assert!(!said.contains("no longer exists"), "{said}");
    }

    /// `run --help` names the built-in agents twice, in the command's
    /// description and in `--task`'s: both lists are the table, in its
    /// order, so neither falls behind when an agent is added.
    #[test]
    fn run_help_names_every_builtin_agent() {
        use clap::CommandFactory;
        let mut run = Cli::command()
            .find_subcommand("run")
            .expect("run is a subcommand")
            .clone();
        let help = run.render_long_help().to_string();
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        let listed = |opening: &str| -> Vec<String> {
            let start = help
                .find(opening)
                .unwrap_or_else(|| panic!("no {opening:?} in: {help}"))
                + opening.len();
            let end = start + help[start..].find(')').expect("a closing parenthesis");
            help[start..end]
                .split(", ")
                .map(|name| name.trim_matches('`').to_owned())
                .collect()
        };
        let builtin: Vec<String> = crate::adapters::harness::Harnesses::builtin_names();
        assert_eq!(listed("Known agents ("), builtin);
        assert_eq!(listed("of a known agent ("), builtin);
    }

    /// A minimal `GitState` for summary tests: clean tree on `branch` at `head`.
    fn state(branch: &str, head: &str) -> GitState {
        GitState {
            repo_root: PathBuf::from("/repo"),
            git_dir: None,
            branch: Some(branch.to_string()),
            head_oid: Some(head.to_string()),
            upstream: None,
            ahead: None,
            behind: None,
            ahead_behind_ref: None,
            base: None,
            merge_base: None,
            detached: false,
            dirty: false,
            staged_files: Vec::new(),
            unstaged_files: Vec::new(),
            untracked_files: Vec::new(),
            conflicted_files: Vec::new(),
            conflict_entries: Vec::new(),
            branch_files: Vec::new(),
            branch_diff_coverage: crate::coverage::Coverage::unrecorded(),
            recent_commits: Vec::new(),
            identity_gaps: Vec::new(),
        }
    }

    fn quiet_consumption() -> Consumption {
        Consumption {
            intent: Some(("test".to_string(), "declared at launch")),
            expansions: 0,
        }
    }

    #[test]
    fn summary_flags_a_moved_head_and_branch_switch() {
        let entry = state("main", "aaaaaaaaaa");
        let exit = state("feature", "bbbbbbbbbb");
        let out = render_run_summary(&entry, &exit, &quiet_consumption());
        assert!(out.contains("branch:    main → feature"), "{out}");
        assert!(
            out.contains("HEAD:      aaaaaaa → bbbbbbb (moved)"),
            "{out}"
        );
    }

    #[test]
    fn summary_omits_head_line_when_head_is_unchanged() {
        let unchanged = state("main", "abc1234");
        let out = render_run_summary(&unchanged, &unchanged, &quiet_consumption());
        // No commits landed → no HEAD line, and no spurious "→" on the branch.
        assert!(!out.contains("HEAD:"), "{out}");
        assert!(out.contains("branch:    main\n"), "{out}");
        assert!(
            out.contains("worktree:  0 staged, 0 unstaged, 0 untracked"),
            "{out}"
        );
    }

    #[test]
    fn summary_reports_consumption_honestly_in_both_directions() {
        let unchanged = state("main", "abc1234");
        let quiet = render_run_summary(&unchanged, &unchanged, &quiet_consumption());
        assert!(
            quiet.contains("intent:    \"test\" (declared at launch)"),
            "{quiet}"
        );
        assert!(quiet.contains("expansions: none declared"), "{quiet}");

        let busy = Consumption {
            intent: Some(("widened".to_string(), "updated mid-session")),
            expansions: 2,
        };
        let out = render_run_summary(&unchanged, &unchanged, &busy);
        assert!(
            out.contains("intent:    \"widened\" (updated mid-session)"),
            "{out}"
        );
        assert!(
            out.contains("expansions: 2 scope path(s) declared while working"),
            "{out}"
        );
    }

    #[test]
    fn short_oid_is_safe_for_short_input() {
        assert_eq!(short_oid("abc"), "abc");
        assert_eq!(short_oid(""), "");
        assert_eq!(short_oid("0123456789"), "0123456");
    }
}
