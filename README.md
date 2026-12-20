<img src="docs/assets/toimija.svg" alt="toimija: Facts for agents. No decisions." width="100%">

# toimija

**Toimija is a command-line tool with one job: it tells a coding agent where the
work stands in the Git repository it works in.**

It is for a person who works with coding agents such as Claude Code, Codex, pi
or opencode, at the moment they start one in a repository and want it to know
where it is. It needs `git`, an agent CLI, and Rust for a source install.

> We do not ask the model to understand the repo first. We ask Git what state the repo is in.

A coding agent usually enters a repository by listing, searching and guessing.
That is slow, and every agent repeats it. Toimija asks Git instead and works
out a short packet: the branch, the changed files, what to read first, how to
validate, and the note the last agent on this branch left. It starts the
agent with that packet in its prompt, shows which other sessions are working
on the same repository, in any of its worktrees, and why, and carries a note
from one agent to the next on the same branch. A work is its branch. Which
agents `run` knows, and how each takes the packet, is declared data rather
than a table in the code: harness.v1 profiles, merged built-in, then
`$XDG_CONFIG_HOME/toimija/harnesses/`, then `.toimija/harnesses/`, then the
`agents:` table of `.toimija/repo.yaml` — so a new agent CLI receives the
packet from a profile file alone, and an unknown one is told honestly that
delivery is not guaranteed. The packet
is worked out each time it is asked for and never saved, so it cannot go
stale. In a folder that holds several repositories, it gives the agent the
facts of the folder instead: each repository, its branch, and its works: open
work first — a branch with a session at work, or a note whose commits the
default branch does not have — then notes on branches it already contains, so
a merged branch's note never hides work that is still open, including each
session's declared scope. The workspace can declare
connections between repositories; Toimija also reads dependency evidence
from Cargo manifests and Cargo, Mix and Rebar lockfiles. Declared connections
and inferred dependencies are labelled separately, with their source files.

Git is not a save button here. Git is the substrate.
Git gives us the graph of what happened. Toimija turns that graph into operational context for agents.

## See it

<img src="docs/assets/see-it.svg" alt="One terminal runs an agent with toimija run. In another, toimija sessions lists the session as live under its work, the branch, with its intent, and toimija handover leaves a note for the next agent on that branch." width="100%">

<details><summary>The same, as text</summary>

```console
# one terminal:  toimija run --intent "tidy the README" claude

$ toimija sessions
LIVE
  work tidy-readme (here)
    claude  1794350046-58479
      intent: tidy the README

$ toimija handover --next "the intro is done; the examples still to check"
Handover written for the next agent on tidy-readme: for the next agent
```

</details>

The packet an agent reads (shortened here):

```console
$ toimija enter
# Toimija Context
- compiled-from: 2 changed file(s), 3 recent commit(s) — reading this replaces that discovery

## Repo
- name: demo
- role: service that signs users in
- kind: Rust

## Last handover
- written: 2026-11-10 14:30 UTC on fix/login-redirect at 0cb97f9
- for the next agent: the redirect is fixed; tests still to write

## Git
- branch: fix/login-redirect
- merge-base: main @ 199d5873d4180dfb0c076ac555e1686e74920b7a
- dirty: true
- staged: 0
- unstaged: 1
- untracked: 0

## Read first
- README.md (important doc)
- .toimija/repo.yaml (changed)
- src/auth.rs (changed)
- tests/auth.rs (matching test heuristic)

## Validation plan
- source: inferred
### Fast
- cargo test --workspace
```

### Where the work stands

A note on a branch the default branch already contains is not open work. The
packet says so where you look first, and never lets such a note take a slot
from a branch that still has work:

```console
$ toimija enter
## Branch state
- already in origin/main at 6aad637: the branch adds no commits of its own. No committed work is here to continue.

## Works
Newest first: open work — a branch with an open session, or a handover whose commits the default branch does not have — then notes on branches it already has, in any of this repository's worktrees.
  - work feat/report
    - handover, 2026-12-02 09:53 UTC: the report is half done; the totals still to write
  - work fix/login
    - handover, 2026-12-02 12:28 UTC: PR #40 merged
    - already in origin/main at 6aad637; the branch adds no commits of its own
  - 1 note(s) already in the default branch, not shown
```

It is a fact about commits, not a landing verdict: a branch is "in base" when
every commit it has is already in the default branch. Toimija asks git that
once per repository that has a work (`for-each-ref`, and a config read, one
`cat-file` and one `rev-list` where a handover's branch was deleted), and
reads everything
else from files. It never fetches, so a merge you have not fetched yet is
shown as open, never guessed as done. A squash merge leaves the branch's own
commits outside the default branch and is also shown as open: the packet
claims only what it can prove.

## Install

Toimija builds from source with cargo. The repository pins its Rust toolchain
(1.98) in `rust-toolchain.toml`, and `rustup` installs that version on the
first build. It also needs `git` on the path.

```bash
git clone https://github.com/false-systems/toimija.git
cd toimija
cargo install --path .
```

Toimija is not on crates.io yet. Once it is published, `cargo install toimija`
installs it with Rust 1.98 or newer; until then, use the commands above.

Toimija runs on macOS and Linux. On Windows, use WSL, where it is the Linux
build; native Windows is not supported.

## Use

With a declared gate, Fast previews changed inputs with `sykli plan`. A `partial` result in the graph covers selected tasks only. Run the full gate for proof.

Toimija needs no setup: it works in any Git repository. Ten commands, in the
order you meet them:

```bash
toimija run claude         # start an agent as a session, with the packet in its prompt
toimija enter              # the packet now, for an agent started some other way
toimija sessions           # who is working on this repository, by branch, and why; which worktrees are finished
toimija graph              # the branches in progress: proven or not, review level, who is there, a person's approval where one is needed
toimija side --open        # projects, a repository's graph and relations in a pane; again to close it
toimija side --open --focused  # Ghostty shortcut: toggle while the agent has the keyboard
toimija intent "fix the login redirect"          # a session says why it is here
toimija intent "review the open pull requests" --name salmon --role reviewer   # and who it is, in its own words
toimija handover --next "tests still to write"   # a note for the next agent on this branch
toimija handovers          # every handover in the clone, one per work
toimija pending            # handovers, proposals, proof and unshared traces
toimija hook install       # surface pending --quick after each checkout (skip traces)
toimija hook remind BRANCH COMMIT  # advisory handover and learning prompt
```

`toimija run` takes any agent command: `toimija run codex`, or
`toimija run --intent "fix the login redirect" claude --model opus`.
In a repository, a successful launch records a local `work.started` event.
The child receives the session key and the start event ID for its checks.

A session that declared a name and a role is shown with them: `toimija sessions` lists a `name:` and a `role:` line,
and `toimija graph` and the side pane put both beside the agent (`codex salmon (reviewer)`). They are the session's
own words.

When a command cannot do what was asked, it says why, once. In a folder that has been deleted, such as a removed worktree, it
names the folder and says to `cd` into one that exists. `-v` adds logs.

Two optional files, both written by hand. `.toimija/repo.yaml` says what the
repository is for and what it must not become; it is committed. In a folder
of repositories, `.toimija/workspace.yaml` makes the folder a workspace. The
rest of `.toimija/` is toimija's own: keep it out of Git with `/.toimija/*`
and `!/.toimija/repo.yaml` in `.gitignore`.

You can start outside Git: `cd ~/projects && toimija run codex`. With a
workspace file, the agent receives the workspace packet; without one, the
session still works but has no repository context. See
[workspaces](docs/reference.md#workspaces) for declaring connections.

## How it fits

Toimija is one of four small tools for working with coding agents. Each one does
one job and works alone.

<img src="docs/assets/loop.svg" alt="Toimija starts a session. Sykli checks and reviews the change. A person or a gated workflow lands it. Vessa traces the commit back to its sessions. Ohjaa records decisions." width="100%">

- **toimija** starts the session and tells the agent where the work stands.
- **sykli** runs the checks, verifies receipts and requests an independent review.
- **ohjaa** holds what agents are told, and writes it into each agent's own instruction file. A person decides it.
- **vessa** links commits to local sessions where the hook finds a match.

[Your first loop](docs/first-loop.md) walks one small change through all four.

## What it does not do

- It does not decide. It assigns no work, judges no result and closes nothing.
- It runs no checks. The packet names the validation commands and toimija
  never runs them, and says what the repository's landing workflow in
  `sykli.json` asks of a push: the review, and a person's approval where the
  change touches a path it names. `toimija graph` shows what sykli's
  receipts say of each branch, and where sykli says a branch waits for a
  person's approval; it asks sykli and judges nothing.
- It does not coordinate agents. Overlap between sessions is a warning, never
  a lock.
- It keeps no copy of the packet. Ask again, with `toimija enter`, to see the
  state as it is now.
- Its own code makes no network calls, and it runs no daemon. `toimija run`
  ends with its agent and `toimija side` with its pane. The tools `side`
  asks are asked for what they already know: vessa with `--no-collect`, so
  it starts no collect, which would reach the network. While an agent runs
  under `toimija run`, it starts no git process. A workspace packet starts
  one `git for-each-ref` for a repository that has a work, and a config read,
  one `cat-file` plus one `rev-list` where a handover's branch was deleted, to
  say which branches
  the default branch already contains; a repository with no work costs none.
- It does not parse source code or keep an index. What to read first comes
  from file paths.

## More

- [Your first loop](docs/first-loop.md): one small change, from a new repository to a deployment.
- [Reference](docs/reference.md): every command, the packet, sessions, workspaces and configuration.
- [Agent guide](AGENTS.md): for agents that work on toimija itself.
- [Licence](LICENSE): MIT.

<p align="center"><sub>Part of <a href="https://false-systems.com">False Systems</a> · computing as craft</sub></p>
