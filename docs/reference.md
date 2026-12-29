# Toimija reference

Exit codes: 0 done; 1 failed; 2 wrong usage; 3 refused; 4 partial; 75 busy.
Busy is reserved. `run` returns the wrapped program’s status. A conflicting hook exits 3.
With `--json`, command errors on stderr have `code`, `message` and `cause`.
A report on stdout can still carry warnings. A partial report is not complete.


This is the manual: every command, the packet, sessions, configuration and
the guarantees behind them. For a first look, read the [README](../README.md).

Toimija has one job: it tells an agent where the work stands. It reads Git
state through the Git command line, combines it with what `.toimija/repo.yaml`
says about the repository, and works out a packet when it is asked for. It
keeps no copy of the packet and no index of its own, so nothing it says can
go stale. When something cannot be read, the packet says so.

Contents:

- [Files](#files)
- [Starting an agent: `run`](#starting-an-agent-run)
- [The packet: `enter`](#the-packet-enter)
- [Sessions](#sessions)
- [Workspaces](#workspaces)
- [Commands](#commands)
- [Configuration](#configuration)
- [Security](#security)
- [Limits](#limits)
- [Working on Toimija](#working-on-toimija)

## Files

Toimija writes under `.toimija/` in the working copy and keeps handovers
under `.toimija/` in the clone's common git dir. That git dir also holds
the newest 200 local events shared by the tools. Sessions opened outside any
repository live in a state directory on the machine.

```text
.toimija/repo.yaml                     yours     what the repository is, its boundaries, validation commands
.toimija/workspace.yaml                yours     in a folder of repositories: what the folder is for and what to read first
.toimija/sessions/<id>/                Toimija   one running session's marker; removed when the session ends
.toimija/tmp/                          Toimija   staging for atomic writes; it ignores itself
.git/.toimija/handovers/<branch>.json  Toimija   the note for the next agent on that branch, for every worktree of the clone
.git/.toimija/envelopes/<schema>/<id>.json  Toimija   durable intent/handover envelopes, content-addressed (default-off shadow, below)
.git/false/occurrences/<id>.json       shared    local events, including one work.started per launch
AGENTS.md, CLAUDE.md                   yours     Toimija never writes them
```

A work is its branch. The handover of a branch is kept once for the whole
clone, in its common git dir, so every worktree of the clone reads the same
one and removing a worktree keeps it. In the file name every character of the
branch but lowercase letters, digits, `_`, `-` and a `.` that does not lead
is written `%XX` (`feat/login` is `feat%2Flogin.json`, `Fix` is
`%46ix.json`), so branches that differ only in case never share a file, even
where the disk folds case.

Toimija needs no setup and installs nothing on a repository: no Git hook, no
agent document, no harness setting. Both files marked yours are optional and
written by hand. Toimija's own files are not for Git. Keep them out with two
lines in the repository's `.gitignore`:

```text
/.toimija/*
!/.toimija/repo.yaml
```

Where they are not ignored, Git lists them, and Toimija still never counts
them as the repository's work.

## Starting an agent: `run`

```bash
toimija run claude
toimija run --intent "fix the login redirect" claude --model opus
toimija run --intent "fix the login redirect" --scope src/auth/ --task "repair the expired-session redirect" -- codex
```

`run` takes the agent's command. What follows the agent's name belongs to the
agent, flags included. A `--` before the agent is accepted and not needed.

`run` does this:

1. Finds the repository and works out its packet.
2. Opens a session: writes its marker under `.toimija/sessions/<id>/`, and
   removes the markers beside it whose process is gone.
3. Prints the packet, and starts the agent directly, with no shell in
   between, with the packet in its launch prompt. The agent starts at the
   root of the worktree, not in the folder `run` was typed in.
4. While the agent runs, starts no git process. Once a minute it stamps the
   session's marker, a file write.
5. When the agent exits, removes the marker, reads `git status` once, prints a
   summary and exits with the agent's status. An agent ended by a signal is
   reported the same way: SIGTERM gives 143.

`run` signals its own agent, and no other process. A SIGTERM, SIGHUP or
SIGINT sent to `run` is passed on to the agent as SIGTERM, and an agent still
running 20 seconds later is killed. Ctrl-C at the terminal reaches the agent
directly, as the agent shares `run`'s process group to keep the terminal.

`run` launches whatever state Git is in. A merge, rebase, cherry-pick, revert
or bisect in progress, and conflicted files, are in the packet for the agent
to read first.

### Options

| Option | Meaning |
| --- | --- |
| `--intent <TEXT>` | Why the session exists. Other sessions see it. Without it they see `unknown` until the agent runs `toimija intent`. At most 4096 bytes; multiline allowed. |
| `--work-id <ID>` | Continue work, including on a second laptop. Otherwise inherit a valid ID or start a new one. |
| `--remember-intent` | With `--intent`, save the declaration locally before launch. Also available on `toimija intent`. |
| `--scope <PATH>` | A path the session expects to touch. Repeatable. Advisory, never a lock. |
| `--name <NAME>` | What the session calls itself. One line of at most 40 characters. Other sessions see it. |
| `--role <ROLE>` | The part the session says it plays, such as `reviewer` or `tester`. One line of at most 40 characters. Advisory, never an assignment; nothing checks it. |
| `--task <TASK>` | The task, delivered in the launch prompt. Pass it here, not as the agent's own argument. |
| `--briefing <BRIEFING>` | Background instructions, kept apart from the task. They go at the end of the launch prompt. |
| `--alert <TEXT>` | An urgent line that opens the launch prompt. Repeatable. |
| `--for-diff` | Add the diff-focused section to the packet. |
| `--budget <BUDGET>` | The size cap of the Markdown packet, in bytes. |

`--task`, `--briefing` and `--alert` may start with `-`. When the next
argument is one of `run`'s own flags, or `--`, the value is missing: `run`
refuses with exit 2 and starts nothing. Write text that is a flag's name with
`=`, as in `--task=--briefing`. A blank task, briefing or alert counts as
none.

Alerts appear under `## Before anything else (from the launcher)`, above the
workset contract and the packet. They are capped at 1024 bytes in total. The
rest is cut at a character boundary, the block says so, and `run` warns on
stderr. A launcher can detect `--alert` by reading `toimija run --help`.

### How the packet reaches the agent

For a known agent, `run` adds one argument to the agent's command: the launch
prompt. It holds the alerts, the workset contract, the packet at the session's
budget, the task and the briefing.

Known agents are `claude`, `codex`, `gemini`, `pi`, `opencode` and `vibe`
(Mistral Vibe), matched by
the base name of the command. `opencode` takes the prompt after `--prompt`,
because its one positional argument is a folder; `opencode run` takes it as
its message. The others take it as a positional argument. A `run` started
from inside a session (an agent starting another) launches a bare built-in
`opencode` as `opencode run` and a bare built-in `vibe` as `vibe -p`: it
prints its result and opens no tab in the
person's windows. Flags, a subcommand or a repository-declared style
mean the caller chose the mode, and are left as given.

Which agents are known is data, not a table in the code: harness.v1 profiles
(shape: false-brain `agent-tooling/contracts/harness.v1.md`), merged by name,
most specific wins — the built-in profiles the crate ships, then
`$XDG_CONFIG_HOME/toimija/harnesses/*.yaml` (or `~/.config/toimija/harnesses/`),
then `.toimija/harnesses/*.yaml`, then the `agents:` table below. A profile
declares `schema: harness.v1`, a `name` (the executable's basename, never a
path), and a `launch` facet whose `prompt`
is `positional` or a flag; a nested launch adds the profile's `launch.headless`
flags. A profile that fails validation fails at load, named. A command no
profile names stays unknown.

An `agents:` entry in `.toimija/repo.yaml` tells `run` how any other command
takes a prompt: `prompt: positional`, or a flag such as `prompt: --message`.
It stays the highest-specificity repository declaration during the transition
to profile files. It never supplies an executable path: the agent is always
the command you name.

A command `run` does not know gets only the environment handshake. `run` says
so (`delivery: env-var only — not guaranteed`) and names what was not
delivered (`not delivered: packet, task, briefing`). The session marker
records the same under `undelivered`, and `sessions --json` shows it.

The launch prompt tells the agent to use the delivered facts instead of
repeating discovery, to declare scope before it reads outside the workset, and
to run `toimija enter` again for the state as it is now: the packet in the
prompt is the state at launch.

### Codex

Without `--task`, an interactive Codex launch receives the packet and the
briefing as per-session `developer_instructions` and no positional message.
Codex opens and waits for the first message. No model turn is spent on an
acknowledgement.

- Codex adds this setting to its own developer instructions, so the slot
  carries only the packet and the briefing.
- A `developer_instructions` in your own Codex configuration is replaced for
  that session. One passed on the command line (`-c developer_instructions=…`)
  is kept. The launch is then not idle: the packet goes in the first message,
  and `run` says so.
- With `--task`, or with an `agents.codex` entry, delivery follows the prompt
  style. `codex exec` and `codex resume` always get the prompt.

Codex may run tool commands in a process that is already running and does not
inherit the terminal's environment. So `run` also passes each handshake
variable as `-c shell_environment_policy.set.<name>=<value>`. This passes only
this session's identity. It changes no global Codex configuration,
inheritance policy or sandbox setting. A variable `run` removes from the
agent's environment is set to an empty string for Codex tools, because `set`
can only add. Toimija reads an empty handshake value as unset, and other
readers should too. A value that is not valid UTF-8 stops the launch.

### Environment handshake

`run` sets these for the agent. For a known agent they are a second channel
beside the launch prompt. For any other command they are the only one.

| Variable | Meaning |
| --- | --- |
| `TOIMIJA_RUN=1` | The agent runs under `run`. |
| `TOIMIJA_SESSION` | The session's id, `<unix-seconds>-<pid>`. `intent`, `enter` and `handover` use it to find the session. |
| `TOIMIJA_RUN_ID` | The same as `TOIMIJA_SESSION`. |
| `TOIMIJA_WORK_ID` | Shared work ID (`wid.` plus 32 lowercase hex digits), including outside repositories. |
| `TOIMIJA_WORK_STARTED_ID` | The start event ID, `work-<session>`. Use `TOIMIJA_SESSION` as the operation key. |
| `TOIMIJA_REPO_ROOT` | Absolute path of the repository root. |

After the child starts, `run` records `work.started` in the clone's common
Git directory under `false/occurrences/` (the newest 200 events). A failed
spawn records no event. A declared title precedes spawn so a nested agent
cannot name its parent’s work first. A write failure warns without stopping the child:
the ID alone is not evidence that the start was recorded.

The work ID is an additional correlation key, not an operation, parent,
assignment or proof. Copy it to resume elsewhere; there is no sync. Only
the ID travels, never the task text. An opted-in title is one line of up to
160 characters, stored once in the outside state directory under
`.toimija/work/<ID>`. It stays until you delete that file. A later session
cannot overwrite the title. No title is retained by default. To opt in on
this machine for both launch and mid-session declarations, create an empty
regular file `.toimija/remember-intent` in the outside state directory
(normally `~/.local/state/toimija`). Remove it to stop keeping new titles.
If the process was killed during a write, a private staging file named
`.toimija/work/.<ID>.<pid>` can remain in the state directory. When deleting a title, also
remove any such files for that ID after the writer exits.

### The session marker

Each session writes `.toimija/sessions/<id>/session.json`: id, pid, when the
process started (`pid_start`), the agent's command, worktree, branch and HEAD
at entry, intent, scope, the name and role it declared (absent when it
declared none), when it started and when it was last seen. `toimija
sessions`, in any worktree of the repository, reads it. `run` removes it when
the agent exits, so a marker on disk
is a session that is running, or one whose `run` was killed before it could
remove it.

The entry branch and HEAD stay fixed. When Git state moves away from them, a
packet worked out for the session shows a `Session drift` block.

### The exit summary

```text
toimija run: session summary
  branch:    fix/login-redirect
  worktree:  0 staged, 1 unstaged, 0 untracked
  intent:    "fix the login redirect" (declared at launch)
  expansions: none declared
```

The summary compares Git state at entry with one `git status` at exit. A
switched branch and a moved HEAD are shown as `before → after`. The intent and
expansion lines come from the session marker, never from watching the agent.
The worktree line counts the repository's own work, never Toimija's files or
`.sykli/`, where sykli keeps its receipts.

### Outside a repository

A folder with a workspace file is a [workspace](#workspaces): `run` opens the
same kind of session there and puts the workspace packet in the launch
prompt. The rest of this section is about a folder with no workspace file.

In a folder that is not inside a Git repository, `run` opens a session with no
packet. There is no Git state to read, so there is no packet and no exit
summary, and `--for-diff` and `--budget` are refused. What remains makes the
session visible:

- The marker, in the state directory: `$TOIMIJA_STATE_DIR`, else
  `$XDG_STATE_HOME/toimija`, else `~/.local/state/toimija`. It sits at
  `<state>/.toimija/sessions/<id>/session.json`, with `worktree` set to the
  folder. Nothing is written in the folder itself.
- The same stamp once a minute, and the marker removed when the agent exits.
- `TOIMIJA_RUN`, `TOIMIJA_SESSION`, `TOIMIJA_RUN_ID` and `TOIMIJA_STATE_DIR`.
  `TOIMIJA_REPO_ROOT` and `TOIMIJA_WORK_STARTED_ID` are cleared, so a value from an outer session cannot leak
  in.
- For a known agent, a launch prompt that says there is no packet, then the
  task. A session with no task waits for work and spends no model calls on
  discovery.

`toimija sessions --outside-repos` lists these sessions. `toimija intent`
finds its session there even after the agent moves into a repository.
`toimija sessions` in a repository lists such a session too when its declared
scope names that repository or one of its worktrees — a catch-all that would
swallow sibling repositories names nothing, as below — so the agent should
declare its scope.

### After installing a new version

A running `toimija run` keeps the code it started with. `toimija --version`
names the commit a binary was built from.

## The packet: `enter`

```bash
toimija enter
toimija enter --for-diff --budget 4000
toimija enter --json
```

`enter` works out the packet and prints it: Markdown, or with `--json` the
whole packet as JSON. It writes nothing. An agent that `run` did not start
runs it first; any agent runs it again for the state as it is now. Under
`run` it carries the session's intent and scope, as the marker says them now.
`--for-diff` adds a section that lists committed, staged, unstaged, untracked
and conflicted files apart, and `--budget` caps the Markdown. When a handover
in the clone could not be read, the packet is printed all the same with the
warning, and `enter` exits 4 — partial status, not a clean packet (WP-08B
TOI-002); a whole packet exits 0.

Where the clone's config names a GitHub remote, `enter` also composes the
**PR block** (WP-13, toimija#333): one bounded, read-only `gh pr list` ask
for the open PR of the branch checked out here, and one bounded
`sykli status --pr N --json` ask for its review, gate and CI state — both
pinned to the clone's own GitHub remote (the `gh` read with
`--repo github.com/<owner>/<repo>`, the sykli read with `--remote <name>`),
so neither can answer for another repository's pull request. Only a
PR whose head repository matches the clone's own remote is shown — a
fork's PR with the same branch name is not this branch's. It is
fail-closed — no GitHub remote, a detached HEAD or no open PR means no block
at all; a `gh` that cannot answer means one line `PR state: unknown`; a
sykli answer that fails or does not validate leaves every state unknown, and
a verdict (including `fine`) is shown only from a record that parsed and
validated as `sykli-status-pr.v1`. Both reads go through the bounded runner
(10s deadline, 1 MiB cap, kill and reap), so a hung `gh` is killed and said
unknown, never waited on. Toimija writes nothing, posts nothing, and parses
no PR page.

### What it holds

- **Repository**: name, role, what it is not, its kind, and other languages
  found.
- **Session**, under `run`: id, the name and role it declared (no line where
  it declared none), intent, scope, and drift from the entry branch and HEAD.
- **Last handover**: the note the previous agent on this work, the branch
  checked out here, left, with when it was written. A detached HEAD is no
  work and has none.
- **Branch state**: when the branch checked out here has nothing its default
  branch lacks, the packet says so early: `already in origin/main at
  6aad637: the branch adds no commits of its own.` It names a session it can
  see (the caller's own, or one the Works list) and says when this worktree
  has uncommitted changes; otherwise it says no committed work is here to
  continue. The JSON has `in_base` with `base` and `tip`.
- **PR**, where the branch checked out here has an open PR in a clone that
  names a GitHub remote (WP-13, toimija#333): `PR #332 feat/x — open`, then
  `review: fine @ 2b21aad (fresh) · 0 blocking · 2 look`, `gate: proven ·
  CI: green`, and `missing: …` where something waits. Absent where there is
  no open PR; one `PR state: unknown` line where `gh` could not answer;
  every state unknown where sykli could not.
- **Works**, in the main working copy only: the repository's branches with a
  handover or an open session in any of its worktrees. Open work comes
  first — a branch with an open session, or a handover whose commits the
  default branch does not have — newest first, then notes on branches the
  default branch already contains. At most three are shown, each session and
  handover dated. A note in base is marked (`already in origin/main at
  cd6ffd3; the branch adds no commits of its own`; the default branch itself says `the
  trunk; already in origin/main`) and never takes a slot from open work. A
  work whose branch was deleted keeps its handover and says so (`work feat/x
  (branch deleted; its handover is kept)`, and `branch_deleted: true` in the
  JSON), read from the clone's ref files; where they cannot say (a reftable
  store, a ref that cannot be read, or a `packed-refs` that is not as git
  writes it), nothing is claimed. The JSON has them under `works`, with
  `in_base` (`base`, `tip`) where the branch is in base. `more_works` counts
  open work not shown — a session, or a note not known to be in base — and
  `more_in_base` counts notes in base not shown. A note whose ancestry could
  not be read (a failed question, a pruned recorded head) is shown as open
  and counted under `more_works`; the gap is named under **Not read** in a
  workspace packet and under **Warnings** inside a repository.
- **How "in base" is known**: one `git for-each-ref --merged=<default
  branch>` per clone with a work, and a `git config` read, one `git cat-file` and one `git rev-list`
  where a handover's branch was deleted (all such heads in one process, never
  one per branch).
  The default branch is
  `origin/HEAD`'s target, else `origin/main`, `origin/master`, `main` or
  `master`, read from the ref files; where they name none (a reftable
  clone), git is asked for the full ref (up to four processes). A ref
  file that exists but cannot be read — unreadable or not UTF-8 — or a
  packed-refs that is unreadable, over the read cap, or malformed, is
  said as a gap in the warnings and notes, never read as an absence
  (WI-6b quick win, #326); a missing file is the normal absence and says
  nothing, and a readable HEAD file whose content names no remote ref
  simply falls through to the listing. No
  network call, and no fetch: a merge
  that has not been fetched yet is not claimed. Git runs with
  `GIT_NO_LAZY_FETCH=1`; in a partial clone a deleted branch's recorded head
  is not looked up at all, and the gap is named, so no lazy fetch can reach
  the network. A squash merge leaves the branch's own commits outside the
  default branch, so it is shown as open until something proves otherwise;
  toimija claims only what it can prove.
- **Workset contract**: the rule for reading. Work from the changed surface
  and Read first. Configured exclusions are not scanned. Reading outside the
  workset is allowed when a concrete dependency needs it, and is declared
  first with `toimija intent "<why>" --scope <path>`.
- **Git**: branch, HEAD, upstream, ahead and behind, merge-base, recent
  commits, and an operation in progress: a merge, rebase, cherry-pick, revert
  or bisect. When the repository's other worktrees include finished ones, one
  line counts them (`- finished worktrees: 2 elsewhere (`toimija sessions`
  lists them)`); see [Finished worktrees](#finished-worktrees).
- **Working tree**: staged, unstaged, untracked, renamed and conflicted paths,
  with rename origins and conflict stages where Git reports them.
- **Changed surface**: working-tree changes together with the files changed by
  commits on this branch since the merge-base. A clean tree on a feature
  branch still reports its diff.
- **Read first**: see [Read first](#read-first).
- **Validation plan**: see [Validation plan](#validation-plan).
- **Coverage** of the branch diff: `available`, `degraded` or `failed`, with a
  reason. An empty list from a failed read is never shown as an observation.
- **Warnings**, **configured exclusions** and **boundaries**.

Ahead and behind are counted from local refs, with no fetch: against the
upstream, else `origin/<default>`, else the default branch of the only remote.
`git.ahead_behind_ref` names which. In a shallow repository the counts are
null and the line says `unknown — the repository is shallow`.

Ref and branch names, and oids, are identities: Toimija decodes them
strictly, never lossily (WP-08B FS-005 / WI-6b, ratified 2026-12-27). A name
that is not UTF-8 cannot be represented in Toimija's `&str`/JSON identities,
so the affected fact is said as a gap — never a U+FFFD string, never silently
omitted, never misread as an absence (not detached, not unborn, not "no
upstream"). The gaps travel in `git.identity_gaps` (absent from the JSON when
empty, so ordinary repositories are unchanged) and are said in the warnings
and in the rendered lines, e.g. `ahead/behind: unknown — branch.upstream is
not UTF-8 …`. Lossy decoding remains for display-only text only.

`dirty` counts the repository's work. A path in a generated-state folder
(`.toimija/`, except `repo.yaml`, and `.sykli/`) never makes a state dirty.
The JSON file lists still show everything `git status` reported. The Markdown
counts generated paths apart (`- untracked: 0 (+2 generated, not counted)`),
and they are in neither the changed surface nor Read first.

### Example

`toimija enter` in a small repository with one unstaged change:

```text
# Toimija Context
- compiled-from: 2 changed file(s), 3 recent commit(s) — reading this replaces that discovery

## Repo
- name: demo
- role: service that signs users in
- not: (unset — add to .toimija/repo.yaml)
- kind: Rust

## Languages
- primary: Rust (Cargo.toml at root)
- also present: none

## Last handover
- written: 2026-11-10 14:30 UTC on fix/login-redirect at 0cb97f9
- for the next agent: the redirect is fixed; tests still to write

## Workset contract
Work from this packet's Changed surface and Read first; they are your working
set, not a preamble. A session's declared scope is intent, not evidence.
Configured exclusions are do-not-scan. You MAY read outside the
workset when a concrete unresolved dependency requires it — but you MUST
declare the expansion first: `toimija intent "<why>" --scope <path>` (or, if
you are not under a session, state the expansion and its reason in your
visible output). Expansion is never forbidden; invisible expansion is.

## Git
- branch: fix/login-redirect
- HEAD: 9edfc14e60af8fe7a655146568b120f30a63863a
- detached: false
- upstream: unavailable
- ahead/behind: unknown — no upstream and no remote default branch
- merge-base: main @ 199d5873d4180dfb0c076ac555e1686e74920b7a
- dirty: true
- staged: 0
- unstaged: 1
- untracked: 0
- conflicts: 0

## Git state
Toimija starts from Git’s state machine: HEAD, index, working tree, branch, and merge-base.

## Branch surface
- compared against: main
- merge-base: 199d5873d4180dfb0c076ac555e1686e74920b7a
- files changed since merge-base: 2

## Read first
- README.md (important doc)
- .toimija/repo.yaml (changed)
- src/auth.rs (changed)
- tests/auth.rs (matching test heuristic)

## Validation plan
- source: inferred
### Focused (from changed surface)
- derived from the changed surface — a fast first pass, not a substitute for the full run
- cargo test -p demo
### Fast
- cargo test --workspace
### Strict
- cargo fmt --check
- cargo clippy --workspace --all-targets -- -D warnings
### Full
- cargo test --workspace
### Privileged
- none
### Notes
- Validation inferred from Rust repo shape, not proven by Sykli

## Warnings
- No upstream detected. Branch divergence is unavailable.
- Validation inferred from Rust repo shape, not proven by Sykli
- Working tree has unstaged changes.

## Configured exclusions
- none

## Changed surface
- source: branch diff since merge-base
- 2 files — see Read first

## Recent commits
- 9edfc14 chore: describe the repository
- 0cb97f9 chore: toimija config
- 199d587 feat: add login

## Working tree
### Staged
- none
### Unstaged
- modified src/auth.rs
### Untracked
- none
### Conflicts
- none
```

During a merge, the Git section has one more line, `- operation: merge in
progress`.

### Read first

Read first is a list of files, built from paths. Toimija does not scan the
repository, read history for it, or parse source code. The order is:
configured `read_first` paths, important docs, changed files, then tests that
match a changed file. A path appears once. Configured and important entries
that exist always appear; changed files and tests fill the rest of the
25-entry cap. A configured `read_first` path that does not exist is warned
about; an important doc that does not exist is left out.

Matching tests are found by path, and only when the file exists:

- **Rust**: `src/foo.rs` points to `tests/foo.rs`, `tests/foo_test.rs`,
  `src/tests.rs` or `src/foo_test.rs`. `src/foo/bar.rs` points to
  `tests/foo/bar.rs` and sibling test files. `src/foo/mod.rs` points to
  `tests/foo.rs` or `tests/foo_test.rs`.
- **Elixir**: `lib/foo/bar.ex` points to `test/foo/bar_test.exs`. `mix.exs`
  points to `test/test_helper.exs`.
- **Go, Python, JavaScript and TypeScript**: `pkg/foo.go` points to
  `pkg/foo_test.go`; `src/foo.py` to `src/test_foo.py` or
  `tests/test_foo.py`; `app/foo.ts` to `app/foo.test.ts` or
  `app/foo.spec.ts`.

A file that is itself a test is never given a test hint.

### Validation plan

The packet names how to validate, and Toimija never runs it. The agent runs
the commands and reports the output.

The plan has tiers: `Focused`, `Fast`, `Strict`, `Full` and `Privileged`. They
come from the `validation` section of `.toimija/repo.yaml`, and from the kind
of repository where the configuration leaves them empty. Configured commands
are added to the inferred ones, and duplicates are removed without reordering.
`validation.replace_inferred: true` drops the inferred commands, and the plan
says so.

With changed paths and a declared gate, Fast adds a preview, for example
`sykli plan sykli.json --changed=src/main.rs --changed=README.md`. It includes
both names of a rename. If coverage is unknown, paths are excluded or unsafe,
or the command exceeds 2 KiB, use the full gate instead. This runs no checks. A `partial` proof in the graph
or the ◐ mark in the side pane never counts as proven.

**A declared gate.** A repository with a `sykli.json` at its root has declared
its checks, so the plan is that gate and nothing is inferred beside it:

```bash
mkdir -p .sykli && sykli run sykli.json --json > .sykli/receipt.json && sykli verify .sykli/receipt.json --contract sykli.json
```

The plan lists the task names the contract declares, with `source:
sykli.json`. Commands in `repo.yaml` add to it. `replace_inferred: true` keeps
the gate. Only `validation.gate` changes it: `gate: false` names no gate, and
a string names that command instead, for example `mise exec -- sykli …`. A
blank string is refused when the configuration loads.

With a declared gate, the plan names the step after it: `- then: sykli
review (sykli's pre-push hook needs it where installed)`, and the JSON gate
has `review: "sykli review"`. It claims no more than that: no hook file is
read for it, and whether a hook is installed is sykli's to say.

**The landing workflow.** What a push to the default branch needs beyond its
proof is the repository's to declare, in the optional `land` object of
`sykli.json` (`sykli plan --land` prints it). Toimija reads it in the same
read as the task names, starts no process for it, and says the steps after
the gate:

```text
### Gate (sykli.json)
- mkdir -p .sykli && sykli run sykli.json --json > .sykli/receipt.json && sykli verify .sykli/receipt.json --contract sykli.json
- tasks: fmt, clippy, test
- then: sykli review (sykli's pre-push hook needs it where installed)
- then: a person's `sykli approve "<why>"` where the change touches: AGENTS.md, .github/**
- waits for a person: AGENTS.md
```

- The review line is `- then: no review (land.review is off)` where `land`
  turns it off. Without `land`, the plan is as before: proof and a review.
- With `land.person` patterns, the plan names them, then the paths this
  working copy and its branch change that a pattern covers: what is
  committed since the merge-base with the base, staged, unstaged, untracked
  or in conflict, a rename by both its paths, nothing excluded (a path
  under `safe_to_ignore` still waits for a person). `none of the paths
  changed here` is said only where all of those are known; where the
  branch's changes are not (no base to measure against), it is `unknown`,
  and a note says why; a changed `sykli.json` among the changes that are
  known is still named.
- Patterns, paths and the reason a workflow cannot be read are written
  escaped, as every path in the packet is: a newline in a filename never
  forges a line. A pattern matches a path's bytes as git lists them.
- Patterns are read as sykli reads them: a path from the repository's root;
  `*` within one segment, a leading dot included; `**` as a whole segment,
  any number of segments, none included; every other character itself,
  case included; a pattern covers what it matches and everything under it.
  What sykli refuses (`?`, `[`, `]`, `{`, `}`, `\`, a leading `!`, an empty
  pattern, a leading or trailing `/`, an empty, `.` or `..` segment, `**`
  inside a segment), an unknown key in `land`, a `review` that is neither
  `required` nor `off`, a `land` named twice or a key named twice inside it
  (JSON keeps the last of them silently, so which workflow is meant is not
  clear), or a contract that cannot be read make the workflow unreadable:
  the plan says `- then: unknown: the landing workflow in sykli.json cannot
  be read (<why>)`, and claims no review step and no person paths.
- This is the working copy's `sykli.json`. sykli's pre-push hook also
  applies the base's `land`, and a change to what `land` means waits for a
  person too; where `sykli.json` is among the changed paths (edited, renamed
  or deleted) a note says so, whether or not a gate remains to be named.
  `sykli status` says what the hook will ask of each branch.

In the JSON packet the gate has `land`, beside `review`:

| Field | Meaning |
| --- | --- |
| `declared` | Whether `sykli.json` has a `land` object; `false` means sykli's defaults |
| `review` | `"required"` or `"off"`; null where the workflow cannot be read |
| `person` | The `land.person` patterns, as written (`[]` when none) |
| `touched` | The changed paths here that a `person` pattern covers, sorted, each written as every packet path is (a string, or `{"bytes_hex": …}` where it is not UTF-8); null where the branch's changes are not known or the workflow cannot be read |
| `unreadable` | Why the workflow cannot be read; absent where it can |

`gate.review` is unchanged: it names the review step with every declared
gate, and `land.review` says whether the contract asks for it.

**The focused tier** is derived from the changed surface. In a Rust repository
it maps changed `.rs` files to the crate that owns them and prints `cargo test
-p <crate>`. In an Elixir umbrella it maps changed files to their app and
prints `mix test apps/<name>/test`. It is a quick first pass, not a substitute
for the full run. It is left out when only manifests or documents changed, or
when the change spans too many crates or apps.

| Language | Detected by | Support |
| --- | --- | --- |
| Rust | `Cargo.toml` | Full: inferred tiers, focused tier, test hints. |
| Elixir | `mix.exs` | Full: inferred tiers, focused tier for umbrellas, test hints. |
| Go | `go.mod` | Minimum: `go test ./...`, `go vet ./...`, test hints. |
| Python | `pyproject.toml` or `setup.py` | Minimum: `pytest`, `ruff check .`, test hints. Each command needs its tool configured. |
| JavaScript, TypeScript | `package.json` | Minimum: `npm test`, `npm run lint`, `npm run typecheck`, test hints. Each command needs a matching script. |
| Terraform | a `.tf` file at the root | Minimum: `terraform fmt -check -recursive`. |

A candidate command that cannot be shown to exist is left out with a note. A
minimum plan carries the note `minimum language pack`. A full adapter outranks
a minimum one in a repository with several languages, and configuration
outranks inference everywhere. Adapters give planning hints and do not parse
source code.

The packet also reports secondary languages. They are found by a walk for
manifests that goes three levels deep and reads at most 4096 entries, skips
`.git`, vendored and build folders and configured exclusions, and follows no
symlinks. Secondary languages are reported only and add no commands.

### Budgets and ordering

The JSON packet is always complete. The Markdown is bounded:

- The budget is an approximate cap in UTF-8 bytes, not tokens.
- Repository identity, the workset contract, Git state, Read first, the
  validation plan, warnings, exclusions and the changed-surface summary are
  mandatory. They are never cut, and they may exceed a very small budget.
- An optional section is included whole or left out whole. Left-out sections
  are named under `Budget omissions`, with item counts, and `toimija enter
  --json` has them all.
- A list is capped at 25 entries and ends with `... and N more (truncated)`.

Output is ordered so that packets can be compared:

- Changed files are sorted by path and listed once. Warnings are sorted and
  listed once.
- Top-level sections are `##`, blocks inside them are `###`, and a blank line
  precedes each top-level section.
- An empty list that is known reads `none`. A value Git could not give reads
  `unavailable`.
- Paths are read from Git as bytes. JSON keeps a UTF-8 path as a string and
  writes any other path as `{ "bytes_hex": "..." }`. Markdown escapes tabs,
  newlines, control characters, backslashes and invalid bytes, so a file name
  cannot forge structure.

### The JSON packet

The JSON packet names its schema in `schema`: `toimija-context.v4`.

- New optional fields may appear without a new schema version.
- Removing, renaming or changing a field gives a new schema version.
- A reader ignores fields it does not know and accepts both path forms.

### What a repository says it is: `--identity`

```bash
toimija enter --identity --json
```

```json
{
  "schema": "toimija-identity.v1",
  "repo": {
    "name": "widget",
    "role": "durable task contract",
    "not_roles": [
      "inbox",
      "tracker"
    ],
    "important_docs": [
      "README.md",
      "AGENTS.md"
    ],
    "boundaries": [
      "Do not add network calls."
    ]
  }
}
```

For a tool that asks only what a repository is (ohjaa reads each role from
it), `--identity` prints the packet's `repo` object under the schema
`toimija-identity.v1`: what `.toimija/repo.yaml` says, with the packet's
defaults where it is absent (`role` is `null`). It costs one git process,
which finds the root, collects no Git state, names no session and writes
nothing. It needs `--json` and takes neither `--for-diff` nor `--budget`
(exit 2). Outside a repository, or with a `repo.yaml` that does not parse or
cannot be read — on Unix a symlink is not followed and the read is bounded at
1 MiB —
it fails with exit 1, naming the file and the reason.

## Sessions

Each `toimija run` opens its own session, so agents working on one
repository can see each other, whichever worktree each is in. A session is a
marker on disk, in the worktree it works in, for exactly as long as its `run`
runs.

### `sessions`

```bash
toimija sessions
toimija sessions --json
toimija sessions --outside-repos
```

```text
LIVE
  work fix/login-redirect (here)
    claude  1794321108-81405
      worktree: /work/demo
      intent: fix the login redirect
      scope: src/auth.rs
      started: 3s ago
      seen: 3s ago
  work docs/setup
    codex  1794321050-81377
      worktree: /work/demo-docs
      intent: write the setup guide
      scope: docs/setup.md
      started: 2m ago
      seen: 40s ago
  outside any repository, naming this repository in scope
    claude  1794320990-81301
      folder: /work
      intent: a sweep across the services
      scope: /work/demo, /work/store
      started: 3m ago
      seen: 1m ago
```

In a repository, `sessions` lists the sessions working on it, by work: a work
is its branch. First the worktree it runs in, then the clone's other
worktrees by branch, then the sessions `run` opened outside any repository
whose declared scope names this repository or one of its worktrees (a scope
path at, inside or around one, so a session scoped to a parent folder names
every worktree under it; `/a/b` is not around `/a/bc`; a relative path is
taken from the session's folder). A catch-all entry — one that resolves to
the folder the session works in or to a folder above it, such as `.` — is
bounded (W-8, ratified 2026-12-29 after the session-overlap incident): it may
not reach above the repository the session works in, and it may not name a
folder that directly holds sibling repositories — a workspace folder, with or
without an accidental empty `.git` there. A refused catch-all names nothing,
and the listing says so in the warnings, never silently.
The other worktrees are named by the files in the clone's common git dir, and
each one's branch is read from its `HEAD` file: no git process. The listing
groups them as LIVE and STALE, then prints warnings where sessions overlap,
across all of them: the same branch, the same worktree, scopes that
intersect (each path taken from the folder its session works in, so
`src/lib.rs` in two worktrees is two places; a warning names the resolved
places that actually conflict, not the spellings each session declared), an
unknown intent, and a refused catch-all. The warnings describe. They are not locks or
assignments, and `sessions` never signals or stops an agent; only `run`
signals its own agent, when `run` itself is told to stop.

- **A session whose process is gone has ended, and is not listed.** Its
  process is probed with `kill -0`, and its start time is compared with the one
  the marker recorded, on Linux and macOS, so a process id that passed to
  another program counts as gone. The next `run` beside it removes its
  marker. A probe that gives no certain answer never counts as gone.
- **Live means seen.** `run` stamps `last_seen_at` once a minute while its
  agent runs, a file write that starts no process; declaring an intent stamps
  it too. A session not seen for 90 minutes whose process is not provably gone
  is stale: its `run` is stopped, or runs where this machine cannot see it.
- **A name and a role are the session's own words.** One that declared them
  (`run --name`, `run --role`, or the same flags on `intent`) is listed with a
  `name:` and a `role:` line, and with `name` and `role` in the JSON. One that
  declared neither has no such line and no such key: toimija fills nothing in,
  checks neither, and gives no session a role.
- **`pid_check`** in the JSON is the process probe on its own: `alive` or
  `unknown`.
- **The JSON keeps `sessions` for the worktree it runs in.** Each session
  there and elsewhere may carry `work`, the branch its worktree has checked
  out now (the marker's `branch` is the one it started on). `elsewhere` lists
  the rest: the other worktrees' sessions (`found`: `worktree`) and those
  outside any repository that name it (`found`: `scope`), with the same
  fields.
- Listing is read-only and never rewrites or removes a marker. The JSON also
  reports how much of the marker scan succeeded, across every worktree and
  the sessions outside any repository; an unreadable marker is named in the
  warnings, never silently dropped.
- A listing that is not the whole picture is printed all the same, in text
  and JSON, and the exit code is 4: a marker or a worktree's sessions that
  could not be read, sessions outside any repository that could not be read
  (`coverage` is then `degraded`), or finished worktrees that could not all
  be worked out (a warning says so). Outside a repository and with
  `--outside-repos` too. A whole listing exits 0. A caller reads the JSON on
  exit 4 as well, as a partial answer: the sessions in it were read, and
  `coverage` and the warnings say what was not.
- Outside a repository, or with `--outside-repos`, `sessions` lists the
  sessions opened outside any repository, and says so. That listing is as it
  was: no `work` and no `elsewhere`.

Under the default-off shadow `TOIMIJA_SESSIONS_V1=1`, the `--json` document
carries `"schema": "toimija-sessions.v1"` and nothing else changes — the
versioned form the owner chose (OQ-5, 2026-12-28), which vessa, leon and
ohjaa already dual-read alongside the unversioned document. The default
output is byte-identical to today; the producer switch is a separate
decision.

Separate worktrees give real isolation: the same code, separate sessions,
one listing.

#### Finished worktrees

A worktree outlives its work: the branch is merged and deleted on the forge,
and the folder stays, with its build output. In a repository, `sessions` ends
with the worktrees whose work is done, each with the command that removes it:

```text
FINISHED WORKTREES (nothing uncommitted, no session uses or names it)
  /work/demo-login  (fix/login-redirect: branch gone on origin)
    git worktree remove /work/demo-login
  /work/demo-docs  (docs/setup: nothing origin/main lacks)
    git worktree remove /work/demo-docs
  Check that no terminal is inside one before removing it. Its branch stays; ignored files such as build output go with the folder.
```

A worktree is listed when all of these hold:

- It is a linked worktree: not the main one, and not the one the command runs
  in.
- Its branch's upstream is gone on origin (Git's `[gone]`: deleted there and
  pruned here by a fetch). "Branch gone on origin" is what Git shows, not
  proof of a merge.
- Or its branch was pushed to an upstream of its own that is still there, and
  the remote default branch already has its HEAD: a merge that kept the
  branch.
- Never a branch that still tracks the default branch or has no upstream, nor
  a detached HEAD: by Git's state alone, such a worktree cannot be told from
  one made a minute ago for work about to start.
- Nothing in it is the repository's work left uncommitted, counted as the
  packet counts `dirty`: tool state under `.toimija/` and `.sykli/` is not.
- It is not locked, and its folder is there.
- No session that is not provably over uses it or names it: none has a marker
  in it, and none in another worktree or outside any repository works in it
  or declares a scope path in it or around it. While any marker, in a worktree or outside
  any repository, cannot be read, it could name any of them, so none is
  listed and a warning says why.

Toimija removes nothing. `--json` lists them under `finished_worktrees`, each
with `path`, `branch`, `reason` (`branch_gone` or
`in_base`) and `against` (the gone upstream, or the default branch). A listing
that could not be worked out whole adds a warning instead of looking complete.

Whether there are other worktrees at all is read from the files in the common
git dir, so a repository with none pays no git process for this. With some,
it costs one `git worktree list`, one `for-each-ref`, one `rev-list` and one
`git status` per worktree that could be finished and that no session holds.
The sessions are read from files. A workspace packet does not list them; its
git process per repository with a work is the `for-each-ref` (plus one
`cat-file` and one `rev-list` where handovers outlive deleted branches) that
separates open work from notes already in base.

### `intent`

```bash
toimija intent "repairing token refresh" --scope src/auth/
toimija intent "reviewing the open pull requests" --name salmon --role reviewer
```

A session declares or sharpens why it is there. `intent` finds its session
through `TOIMIJA_SESSION`, and its marker wherever `run` wrote it: in the
worktree it runs in, in another worktree of the same clone, or outside any
repository. A clone whose git dir has another name than `.git`
(`--separate-git-dir`) does not say where its main working copy is: from its
other worktrees a session there cannot be found, and `intent` says so.
`--scope` adds paths to the declared scope. `--name` and `--role` replace the
name and role the session declared, each one line of at most 40 characters;
without them both stay as they were. The intent text is at most 4096 bytes,
multiline allowed. All
are advisory text on the marker. An ended session has no marker, and `intent`
says so.

Under the default-off shadow `TOIMIJA_ENVELOPES_V1=1`, `intent` also writes a
durable envelope of the declaration at
`.git/.toimija/envelopes/toimija-intent.v1/<id>.json` in the clone's common
git dir — content-addressed (the file is named by its `sha256:` id), in the
CL-01 canonical form, carrying safe identifiers only: the intent text travels
as its SHA-256 digest, never raw. Outside any repository there is no common
git dir, and the shadow says so and writes nothing. The shadow is opt-in; the
default behavior is unchanged, and the producer switch is a separate
decision.

### `handover`

```bash
toimija handover --unfinished "the parser's error tests" --next "the lexer is done; start at src/parse.rs"
toimija handover --surprised "the build writes to a shared folder"
```

Any agent, with or without a session, leaves a note for the next one on this
work: the branch checked out here. At least one of `--unfinished`, `--next`
and `--surprised` is required. The note is kept in the clone's common git dir
(`.git/.toimija/handovers/<branch>.json`) and replaces the one before it on
that branch. The packet of any worktree with that branch checked out shows it
under "Last handover", with when it was written and HEAD at the time;
removing a worktree keeps it, and so does deleting the branch: "Works" then
says the branch was deleted. The main working copy's packet lists it under
"Works", and the workspace packet under the repository. A note on a branch
the default branch already contains is kept and shown, marked `already in
...`, after open work; it never counts as open work, however new it is.

On a detached HEAD there is no work, so `handover` refuses and writes
nothing: switch to the branch the work is on first. On a branch with no
commit yet, the note is kept for that branch, with no HEAD.

Under the default-off shadow `TOIMIJA_ENVELOPES_V1=1`, `handover` also writes
a durable envelope at
`.git/.toimija/envelopes/toimija-handover.v1/<id>.json` after the note file
itself — content-addressed, CL-01 canonical form, the notes as SHA-256
digests only (never raw text), linking the branch's previous envelope heads
forward. A store that cannot be read whole refuses the envelope, says the
gaps, and exits 4 — after the note file stands, so a corrupt store never
costs the note. A failed envelope write is said and leaves no partial file
(the write is an atomic rename); a retry writes a fresh envelope linking the
heads current at that moment (the hashed timestamps and heads are recomputed,
so the id is not necessarily the same). Nothing is ever rolled back: an
envelope becomes visible only as a complete file, and once visible nothing
after it can fail. Concurrent shadow handovers on one branch have no reliable
total order: the note files are authoritative (last writer wins, as today);
the envelope DAG preserves every declaration, but its shape — siblings or a
chain — reflects the order writers happened to observe each other, which need
not match the note files; `written_at` is second-precision advisory metadata,
not an ordering input. A projector exposes conflicts rather than choosing a
winner (ARC-005). Write serialization belongs to the separate producer-switch
decision. The
default behavior is unchanged.

### `handovers`

```bash
toimija handovers
toimija handovers --json
```

Lists the handovers the clone keeps, one line per work (branch): what the last
agent on each left for the next one, dated. Read-only: it reads the handover
files in the clone's common git dir, runs no check, assigns nothing and asks no
network. `--json` emits the same as `toimija-handovers.v1`. A handover that
cannot be read, or whose content names another work than its file, is listed in
the unreadable reasons (on stderr, and in the JSON `unreadable` array) and the
command exits 4 — partial, not a clean report; the readable handovers are
printed all the same (WP-08B TOI-002). A whole report exits 0.

## What needs you: `pending`

```bash
toimija pending
toimija pending --json
toimija pending --quick
```

Reports, in one place, what is waiting on a human across the SDLC tools: the
open handovers in this clone, the knowledge proposals ohjaa has not accepted,
branches sykli has not proven and new or changed sessions for this clone
from `vessa share --dry-run --json`. Only the count is reported
(`source: vessa`, `kind: trace`). Nothing is shared. A partial list keeps
its count and flags the gap, including the number of source warnings.
It reads each tool through its own
command and reports facts; it decides nothing and asks no network. A tool that
is not installed, fails, or reads only part is a gap, never a quiet "none".

Of sykli's branch document (`sykli status --json`) it reads only
`sykli-branch-status.v1`, checked by the document's own `schema` field: any
other version, or none, is a gap and the readable warnings are kept, but the
branches are not interpreted under a version Toimija does not know. The base
is read in three distinct states — present (that branch is left out, being
landed), `null` (a gap: the base is unknown and no branch is guessed to be
it), and absent (its own distinct gap) — and every readable branch item and
warning is retained in each. Proof tokens map to items: `failed`, `conflict`
and `none` name what waits; `pending`, `partial` and `stale` are advisory
items (`partial` says `partial proof; reason unknown` when the document
carries no reason); `proven` and the legacy `passed` need no item; `unknown`,
an unrecognized token, or no token at all is a gap, never a quiet "no proof".
A document is read on every exit path: one that arrives on a nonzero exit
keeps its readable content, and the exit is noted as a gap.

Exits `4` when a tool could not be read, `0` for a complete report. Inspect
`items` to see what needs you. Scripts previously using exit 1 for pending work
must check `items` instead; 1 now indicates a command failure. `--json` emits the report as `toimija-pending.v1`.

## The checkout hook: `hook install`

```bash
toimija hook install
```

Writes a `post-checkout` hook into the clone's common git folder, so every
worktree of it surfaces `toimija pending --quick` after each checkout.
Quick mode skips the history scan and reports this gap (exit 4). Re-run
`toimija hook install` to upgrade an unedited Toimija hook. For a custom
hook, use `toimija pending --quick || true` so this advisory command's
partial result cannot make Git report a failed checkout.
The full command allows Vessa 60 seconds; ohjaa and sykli each have five
seconds. Each report is limited to 16 MiB. A stalled tool is a gap,
never a hang. Installation refuses symlinks, edited hooks and hooks
something else wrote. It writes only the checkout hook.

For a push, `toimija hook remind BRANCH COMMIT` (or `HEAD` for the
checked-out branch) compares that local branch's
handover with the full commit ID being pushed, not with the checkout.
It suggests a handover if no matching note is available and asks whether
anything is worth proposing to ohjaa. It never writes a handover, proposes
or accepts a lesson, reads session traces, or decides whether a push may proceed.
Use a reminder-enabled Sykli pre-push hook to call it automatically.

## The branches in progress: `graph`

`toimija graph` draws the git graph of the base (`origin/main`, or `--base`)
and every local branch not yet in it. Beside each branch tip it puts three
facts and no detail:

- **proof**: what sykli's receipts say of the commit, asked with
  `sykli status --commit`: `proven`, `FAILED`, `not run`, `no gate` (the commit
  carries no `sykli.json`) or `unknown` (sykli could not be asked). Toimija
  runs no check.
- **review**: the level of the review sykli keeps for the commit's tree as a
  git note (`refs/notes/sykli/review`, written by `sykli review`): `fine`,
  `look`, `BLOCKING`, `overruled` (a person let a blocking review cross),
  `stale`, `unreadable` or `none`. Findings are not shown. A verdict is
  displayed only from the typed `sykli-review.v1` record sykli writes — the
  schema, the note's content tree equal to the tree it is attached to, and
  the reviewer evidence it carries; anything else is `unreadable`, with a
  warning, never `fine` (WP-08B REV-001/REV-002). A review answers for the
  base it was read against. `stale` means a review is kept for the tree, but
  it was read against another commit than the one where this tip and the
  base part now, so it says nothing of the tip as it stands. Checking that
  costs one `git merge-base` for each tip that has a review. **Limitation**
  (WP-08B REV-003, owner-ratified 2026-12-27): git notes carry no signature,
  so a note forged with complete well-formed evidence by anyone with write
  access to the clone is indistinguishable from a real review — toimija
  reads what the note says; it does not verify authorship, and no verdict
  here is proof of who wrote it.
- **who is there**: the open sessions on that branch in any worktree of the
  clone, live or stale, each with its intent.
- **person**, only where the branch's landing asks something of a person or
  sykli cannot say: what one `sykli status --json` (for every branch at
  once, against origin's default branch) says of a person's `sykli approve`
  of its change. `person: needed` names what waits, the changed paths a
  `land.person` pattern covers and `land itself` where the change alters
  what `land` means; `stale` is an approval kept against another tip, to be
  given again; `unreadable` a note that is not an approval of the tree;
  `unknown` where sykli says so, cannot read the branch's contract, does
  not list the branch or gives no answer. `unreadable` and `unknown` are
  warnings naming the branches, followed by sykli's own warnings that say
  why (`sykli: …`; only those about landing, not every one it gives), so
  the exit code is 4. The default branch's tip (as sykli names it), a
  commit with no contract (`no gate`) where the base has none either (a
  repository that does not use sykli), and a sykli older than landing
  workflows ask nothing of a person and show nothing. A commit that takes
  the base's contract away is `unknown`: sykli's hook refuses it. Where
  sykli gives no answer, every other gated tip is `unknown`, whatever base
  the graph is drawn against. Paths and sykli's words are written escaped,
  as the packet writes a path.

```text
$ toimija graph
* 553a1ff  feat/review-task  proven   review: fine       person: needed (AGENTS.md)  claude live: "local land step"
| * 77296cc  perf/budgets    not run  review: none
|/
* abf372f  origin/main, main proven   review: none
```

A session on a tip is shown by its agent, then the name and role it
declared, where it declared them: `codex salmon (reviewer) live: "why"`. They
are its own words; toimija checks neither.

`--json` prints `toimija-graph.v1`: the base, the lines in order (a tip with
its commit, branches, subject, proof, review, sessions (each with `name` and
`role` where it declared them) and, where it shows
one, `approval` (`state`, and `waits` where something waits), or a graph
edge) and `warnings` naming what could not be read. With a warning the graph
is still printed and the exit code is 4: it is not the whole picture. A branch
that was squash-merged is not an ancestor of the base, so it stays in the
graph until it is deleted. It is read-only and asks no network.

## Workspaces

A workspace is a folder that holds repositories and is not a repository
itself. It describes itself with one file, `.toimija/workspace.yaml`. In a
workspace, `enter` and `run` work from the folder, and the agent gets a packet
about the folder: its repositories, their branches, and each one's works:
open work first (a branch with a session at work, or a note whose commits the
default branch does not have), then notes on branches it already contains.

### The file

Write `.toimija/workspace.yaml` by hand:

```yaml
role: the services of one product
read_first:
  - NOTES.md
  - docs/architecture.md
projects:
  - name: Evidence
    role: how a fact gets from an agent's machine into the store
    repositories: [recorder, store]
relationships:
  - from: recorder
    to: store
    kind: sends evidence
    contract:
      - store/docs/statement.md
```

- **`role`**: one line that says what the folder is for.
- **`read_first`**: paths, relative to the folder, that an agent starting
  here reads first.
- **`projects`**: named groups of the folder's repositories, each with a
  `name`, a `role` saying what it is, and its `repositories` by folder name.
  A repository may be in several projects. One that is named but is not in
  the folder stays listed and is named under **Not read**.
- **`relationships`**: connections you declare, each with repository folder
  names `from` and `to`, and a nonblank `kind` describing the connection.
  Missing repositories are named under **Not read**, not silently dropped.
  `contract` is optional: the files both sides must keep compatible, relative
  to the folder. One that is not there is shown as `(missing)`.

All fields are optional, and an empty file is a workspace. A field Toimija
does not know is an error that names the field.

The file is read bounded and, on Unix, no-follow: a symlink is refused, never
followed, and at most 1 MiB is read. A `workspace.yaml` that cannot be read that way is
an explicit gap, not a silent default — the packet is still printed, the file
is named under **Not read** with its reason, and the workspace role shows as
`unknown`. One that reads but does not parse remains an error.

### Discovery

Inside a Git repository the repository is nearer, so it wins: `enter` prints
the repository's packet, even when a workspace file sits above it. That
packet then says what the workspace declares about this repository (below). Outside any repository,
Toimija walks up from the current directory to the first folder that has
`.toimija/workspace.yaml`. The nearest one wins. There is no list of
workspaces anywhere else.

### The packet

`toimija enter` in a workspace prints the packet as Markdown, and `--json`
prints it as JSON with the schema `toimija-workspace.v1`. This is a workspace
of three repositories, with a session in a worktree of one, a handover left on
a branch of another, one session in the folder itself that names the first in
its scope:

```text
# Toimija Workspace

## Workspace
- folder: /work
- role: the services of one product

## Read first
- NOTES.md
- docs/architecture.md (missing)

## Repositories
- api
  - role: service that signs users in
  - branch: main
  - work fix/expired-session
    - session claude (live), seen 2026-11-10 14:52 UTC: fix the expired-session redirect
      scope: src/session.rs
  - named in scope from outside any repository: claude (live), seen 2026-11-10 14:50 UTC: plan the release
- web
  - role: not set
  - branch: feat/login
  - work feat/login
    - handover, 2026-11-10 09:12 UTC: the login form is done; the redirect test still fails
- docs
  - role: not set
  - branch: detached at 2e584f3
  - works: none

## Sessions in this folder
- claude (live): plan the release
  scope: api

## Not in this packet
Uncommitted work and validation are per repository: run `toimija enter` inside a repository for them.
```

What it holds:

- **Workspace**: the folder, its role, and its read-first list. A path that
  does not exist is marked `(missing)`.
- **Repositories**: the entries directly inside the folder that have a `.git`
  directory or a `.git` file. Those with an open session or a work come
  first, then the rest by name. For each:
  - its role, from its own `.toimija/repo.yaml`;
  - its branch, read from its `HEAD` file. A `.git` file is followed through
    its `gitdir:` line. A detached HEAD shows as `detached at` and the short
    commit id. A `HEAD` that cannot be read shows as `unknown`;
  - its works: open work first — a branch with an open session, live or
    stale, in any of its worktrees wherever they are, or a handover whose
    commits the default branch lacks — then notes on branches it already
    contains, each newest first and at most three. Each session is dated by
    when it was last seen, with its agent, intent and scope; each handover by
    when it was written, with its first line. A note already in base says so
    (`already in origin/main at cd6ffd3; the branch adds no commits of its own`) and never
    hides open work behind it; the rest of each kind are counted;
  - each session opened outside any repository whose declared scope names it
    or one of its worktrees, dated.

  The JSON keeps `sessions` (every worktree's, and those that name it, each
  with `work` and, when not in the main working copy, `found`), adds `works`
  (each with `in_base: {base, tip}` where it applies), `more_works` for open
  work not shown and `more_in_base` for notes in base not shown, and keeps
  `handover` for the branch the entry's own folder has checked out (its main
  working copy, or the linked worktree the entry is).
- **Sessions in this folder**: the sessions `run` opened in the workspace
  folder or a plain folder below it, including their declared scope.
- **Repository relationships**: declared connections and inferred dependencies,
  separately labelled, each citing the file it came from. The JSON adds
  `relationships` (`from`, `to`, `kind`, `basis`, `source`) and
  `relationship_coverage`. Scope is a `scope` array on each listed session.
- **Not read**: anything that could not be read, with the reason. This
  section appears only when there is something to name.
- **Not in this packet**: one line that says what is left out.

The packet is built by reading files. A repository with no work costs no git
process; one with a work starts a single `git for-each-ref --merged=<default
branch>`, plus a `git config` read, one `git cat-file` and one `git rev-list`
where a handover's branch was deleted; where the ref files cannot name a
default branch (a reftable clone), it asks git for it, up to four git
processes per such repository. A note on a branch the default branch already
contains is then told apart from open work. The one other git process `enter` starts here is the question every
command asks first: is this folder inside a repository? A repository whose
default branch cannot be named, or whose git cannot answer, is named under
**Not read** and no work of it is claimed in base.

### Inside a member repository

When the folder directly above a repository's main working copy has a
workspace file that says something about it, the repository's packet gains a
section. A linked worktree anywhere on the machine gets the same one, since it
belongs to the same repository:

```text
## Project context
- workspace: the services of one product
- part of Evidence: how a fact gets from an agent's machine into the store
  - with: store
- recorder → store: sends evidence
  - contract: store/docs/statement.md
- store is: keeps and serves the facts
- read first: /work/NOTES.md
- declared in /work/.toimija/workspace.yaml; `toimija enter` in that folder shows every repository and the inferred dependencies
```

It holds the workspace's role, the projects this repository is in with their
other members, the declared relationships that touch it, what each repository
at the other end says it is (from its own `.toimija/repo.yaml`), and the
workspace's read-first paths. Other projects and relationships between other
repositories are left out. Inferred dependencies are not read here. The JSON
packet carries the same under `workspace`. It is read from files and costs no
git process. A workspace file that cannot be read is named in the section and
the packet is still printed; one that declares nothing adds nothing.

### Where the work stands across projects: `graph` and `side`

In a workspace folder, `toimija graph` prints one row for each repository of
the workspace's projects (`--project <name>` for one; with no project
declared, every repository of the folder):

```text
Evidence
  how a fact gets from an agent's machine into the store
● recorder
    feat/retry                      2 changed  proven
    3 ahead, 1 behind its base
    claude live: fix the retry loop
○ store
    main                            clean  none

relations
  recorder → store
    sends evidence
```

Each row has the branch, the paths with uncommitted work, how far the branch
is from its base, what sykli's receipts say of it, and the open sessions. A
filled mark means a session is open there. The declared relationships between
the repositories shown follow, with any contract file that is missing. What is
unknown is said as unknown, never as clean or proven; whatever could not be
read is listed under `not read`, and the exit code is then 4. `--json` prints
`toimija-project.v1`.

This view asks more than the workspace packet, so it costs more: one
`git status` and one `sykli status --json` for each repository shown, all
asked at once. In a repository, `graph` is the branch graph described above.

`toimija side` keeps the same view on screen in a narrow pane, from a
workspace folder or any of its repositories:

- `toimija side --open` asks for a pane on the right and runs there, beside
  the terminal it was typed in: under tmux with `tmux split-window`, in
  Ghostty on macOS through its AppleScript interface (macOS asks once for
  permission). Ghostty starts a pane's command without your shell's
  profile, so the pane is handed the `PATH` of the shell it was opened
  from, which is how it finds sykli, vessa and ohjaa. The pane is made 38 columns wide. Elsewhere it prints the
  command to run in a split you open yourself, on standard output, and
  exits 1.
- `--open` is a toggle: when the pane is already there, in this tmux window
  or this Ghostty tab, it closes it instead.
  In Ghostty the view is asked to quit first and the pane then closed, as
  Ghostty can take a pane away without ending the program in it; the view
  also ends by itself when it finds its terminal gone.
- Four views, by number. `1` is the calm one: a line when something needs
  you, each repository of the projects on a line, the files you have not
  committed when there are any, and the branch graph of the repository
  picked, which has the rest of the pane. `2` gives the graph the whole
  pane and everything known of each tip, `3` shows the declared relations
  between the repositories, `4` what needs you in full, every agent
  session of the last day, sessions by agent, and the
  knowledge with what ohjaa flagged. The view on screen is lit in the row
  under the name. The pane opens on `1` and leaves the keyboard in your
  terminal, so it is there without a key.
- A tip of the graph is one line: its branch, `⌂` when a working copy has
  it checked out, how long since it got a commit, any review, and sykli's
  mark. Under the tip your shell has checked out are its commit and
  subject and the handover `toimija handover` left on that branch. Under
  every tip a working copy has checked out are the sessions open there
  (`↳ claude live: why`, or `↳ codex salmon (reviewer) live: why` where the
  session declared a name and a role) and the agent sessions vessa read in that working
  copy, in every view. View `2` adds, for every tip, the commits sykli
  counts it ahead of the base (`+4`), its commit and subject while
  everything fits, what sykli's records say of its gate, and its handover.
  Where sykli gives no count none is shown.
- A gate that is running turns its mark, on the repository's line and on
  the tip, and the tip says under it which task is on (`gate running:
  test`), in every view. View `2` adds under each tip what sykli's records
  say of its gate: `proven 5m ago · took 25s` (or `from cache` where no
  task had to run), `clippy failed 2h ago` with the tasks that failed, and
  the reason behind a `?`. A part sykli does not give is left out.
- A repository's line: `▸` when it is the one picked, sykli's mark for the
  branch checked out, the name, `●` when a session is open there, the
  branch, `±3` for three uncommitted paths (counted as the packet counts
  them: each untracked file, and no Toimija or sykli state), `↑2 ↓40` for commits ahead of
  and behind its base. The marks, which the row above the keys repeats:
  `✓` proven, `✗` failed, `○` not run, `⌂` a working copy; `?` is unknown, and in the graph `–` is a
  commit with no gate, `◉` is the base, and a review that is not `none` is
  written before the mark, and before that `person needed`, `person stale`
  or `person?` (unreadable or unknown) where a tip's landing waits for a
  person's approval or sykli cannot say, as `graph` shows it. What is
  unknown shows `?`, never nothing.
- The agent sessions come from `vessa digest --since 24h --json
  --no-collect` and the knowledge card from the summary line of `ohjaa
  check`, each asked every two minutes in the background. vessa answers from
  the snapshot it already has and is never made to collect; the card says
  when that snapshot was collected (`as vessa collected 30m ago`), marked
  once it is an hour old, and `vessa collect` brings it up to date. A tool
  that is not installed or fails, and a vessa that has collected nothing
  yet, is said so in its card; a count vessa does not know shows as `?` with
  no bar, never as zero, and a partial read is marked partial. A session that
  wrote within the last two minutes has a mark that beats. Toimija reads
  no conversation.
- The pane opened by `--open` from a shell prompt follows that shell: when
  you `cd` into another repository of the workspace, or into one of its
  linked worktrees, that repository is picked and its graph shown, with
  the branch you have checked out lit. It asks the kernel for the shell's
  directory and reads the `.git` above it; no process is started. A key
  that picks another repository holds until you change directory again.
  A pane opened by the Ghostty shortcut (`--focused`) does not follow a
  shell: it reads the focused terminal's directory once, each time it
  opens.
- A band at the top of view `4` gives three numbers: agent sessions running now,
  sessions in the last day (`sessions +?` for incomplete coverage), and knowledge waiting for a person.
- The frame is drawn at once and filled as answers come: a mark turns by
  the clock while git, sykli, vessa or ohjaa is being asked, on threads of
  their own, so keys are taken meanwhile. The pane redraws six times a
  second only while something on it moves, and otherwise waits.
- Colour is exact where `COLORTERM` says the terminal has true colour, and
  the terminal's own sixteen colours elsewhere.
- The mouse does what the keys do, as the keyboard stays in your terminal:
  a click on a view's name goes to it, a click on a repository picks it,
  and the wheel scrolls the graph. A click on a branch marked `⌂` takes
  your shell to the working copy that has it checked out, by typing `cd`
  and Enter there. It types only into a shell waiting at its prompt: while
  a program runs in it nothing is typed, and the row above the keys says
  so. That row says what a click did for a few seconds. To select text in
  the pane, hold Shift.
- Keys, once the pane is clicked: `1` to `4` the views, `r` reads
  everything again, `q` quits. In view `1`, `j` and `k` or the arrows pick
  a repository and `p` steps through the projects; in the other views `p`
  goes back to view `1`, as `1` does.
- Without `--project` the pane starts with the project of the repository
  or linked worktree it opens from (the smallest project that declares it).
  At the workspace root it uses a Toimija session's declared repo paths
  if they point to one smallest project. Otherwise it shows every
  project; use `--project` to choose one. A pane that follows a shell
  updates when the shell changes directory; `p` picks another project
  until then.
- What needs a person is said in sentences, the most pressing first, one
  line of it in the first view and all of it in view `4`: a gate that failed, with the
  task that failed where sykli names it (`toimija: clippy failed on
  feat/x`), a review that blocks, a branch of the picked repository whose
  landing waits for a person's approval (`toimija: feat/x waits for a
  person's approval: AGENTS.md (sykli approve)`), one whose approval is
  stale and is to be given again, an approval kept that cannot be read,
  knowledge with errors, proposals waiting, rules ohjaa flagged.
  In view `4`, what could not be read follows with a `?`: ohjaa not asked
  yet, not installed or its summary not understood, a repository git or
  sykli did not answer for, a repository whose proof sykli could not say
  (none for the branch checked out, or a detached HEAD), and the picked
  repository's branches (whose reviews, gates and approvals it reads) not
  read yet or read with gaps, a branch whose approval sykli cannot say
  among them. It says `✓ nothing right now` only when nothing
  needs you and everything it rests on was read.
- `HERE` shows when your shell is in a working copy with files changed and
  not committed, and names them, from `git status --porcelain`, asked
  when you change directory and every twenty seconds. Toimija's and
  sykli's own files are left out, as everywhere.
- Beside `HERE`, a `PR #…` card shows the open PR of the branch your shell
  is on and where it stands — review, gate, CI, what is missing — the same
  words the `enter` packet renders (WP-13, toimija#333). No card where
  there is no open PR; one said `PR state: unknown` line where `gh` could
  not answer.
- Each tip of the graph says how long since its branch got a commit, and a
  branch left for two weeks is drawn faint.
- **Toggle during a Ghostty agent session (macOS):** needs Ghostty 1.4 or
  newer, for the `pid` and `tty` it asks a terminal for. In Shortcuts, make
  a shortcut named **Work graph** with a **Run Shell Script** action that
  runs `toimija side --open --focused`. Use the absolute path to your installed
  `toimija` and include the directories for your tools in the action's
  `PATH` if Shortcuts cannot find them. Give it a keyboard shortcut. With
  Ghostty focused, press it once to open the graph beside the current
  terminal, and again to close it. macOS may ask to allow automation of
  Ghostty on the first run. The shortcut doesn't type in the agent's
  terminal. It reads the working directory each time it opens the graph.
- **ChatGPT desktop app, Codex mode:** set a local environment action
  named **Work graph** to run `toimija side`. It runs in the session's
  integrated terminal, not in a Ghostty pane. Use the app's **Toggle
  terminal** shortcut to hide and show it without stopping the view.
- It is an ordinary foreground command that redraws in place. It writes
  nothing and ends with its pane.
- It keeps asking while it is open, each on a clock of its own and off the
  thread that draws; `r` asks everything at once:
  - every second and a half, a few file times for each repository shown,
    which starts no process;
  - every 20 seconds, the workspace again: file reads, and one `kill -0`
    for each session marker;
  - git and sykli about a repository (`git status --porcelain=v2 -z` and
    `sykli status --json`; which task of a failed gate failed costs one
    more sykli process, asked only then): when its commits, index, branch,
    receipts or gate runs move, every 20 seconds where a session is open
    or a gate runs, and every three minutes elsewhere, as an uncommitted
    edit moves no file git keeps;
  - the graph of the repository picked (git and sykli, as `graph` asks):
    when its files move, and every 20 seconds while a gate runs there;
  - `git status --porcelain` where your shell is: when you change
    directory, when the repositories are asked again, and every 20 seconds;
  - vessa and ohjaa every two minutes;
  - `gh` and `sykli status --pr` for the open PR of the branch your shell is
    on, every two minutes, where the clone names a GitHub remote (WP-13,
    toimija#333) — bounded reads on a background thread, shown beside the
    HERE card, said `unknown` where they cannot answer.
- `--once` prints the view and exits, as it does whenever the output is not a
  terminal. `--width` sets the columns.

### Dependency evidence

Inference reads only each listed repository's root `Cargo.toml`, `Cargo.lock`,
`mix.lock` and `rebar.lock`, at most 1 MiB per file. It never runs Cargo, Mix,
Rebar, a build script or a network request. On Unix, symbolic links in place of
those files are not followed. Unreadable, oversized and invalid TOML files are
reported under **Not read**; other readable evidence remains available.

Cargo path dependencies are resolved against the manifest folder and matched
to the listed repositories on canonical paths. Git dependencies are shown as
repository URLs, without credentials or revision selectors. Cargo's root
dependency tables, including workspace, target and patch tables, are read;
workspace templates and patch overrides are labelled as candidates that may
be unused, not as dependencies of the package declaring them.
Lockfile Git sources may be transitive and say so. Mix and Rebar lockfiles
contribute only literal Git source tuples, never text inside comments or
quoted examples. Their build definitions are not executed; a missing lockfile
is reported when `mix.exs` or `rebar.config` exists.
Unbalanced containers and incomplete Git tuples are read gaps, not locked
dependencies. Inference requires a literal URL and revision and the expected
Git tuple shape; this structural check does not evaluate either language.
Unsupported Git source variants (such as Rebar's `git_subdir`), non-UTF-8
repository names and unresolvable repository paths are also read gaps.
Declared connections still refer to every listed repository.
Ambiguous Git URLs (including an unencoded `@` in a URL path) are read gaps
without displaying the URL, so malformed userinfo cannot expose credentials.

Coverage is always explicitly **partial**: registry packages, nested manifests,
dynamic path declarations, vendored provenance and runtime connections are not
inferred. Declare those connections when they matter. An empty relationship
list is not evidence that repositories are independent. Toimija reports the
declarations; it does not decide ownership or turn a dependency into a product role.

### Commands in a workspace

| Command | What it does |
| --- | --- |
| `enter` | Print the workspace packet. `--json` prints it as JSON. It writes nothing. |
| `run <agent>` | Open a session as in any folder outside a repository, with the workspace packet in the launch prompt of a known agent. The session is recorded in the state directory, and nothing is written in the folder. |
| `sessions` | List the sessions opened outside any repository, on this machine. |

`--for-diff` and `--budget` shape a repository's packet and are refused in a
workspace. `handover` needs a repository.

### Limits

- A workspace packet does not show uncommitted work, ahead and behind, or a
  validation plan. Run `toimija enter` inside a repository for those.
- A repository's role, a session's intent and a handover are each shown as
  one line of at most 100 characters. The JSON packet carries them whole.
- Only repositories directly inside the folder are listed. A repository two
  levels down is not.
- The branch comes from the `HEAD` file as it is on disk. Toimija does not
  ask Git to interpret it.

## Commands

| Command | What it does |
| --- | --- |
| `run <agent>` | Open a session, start the agent with the packet, end the session and exit with the agent's status. |
| `enter` | Work out the packet and print it. The first step for an agent that is not under `run`, and the way to see the state again. `--identity --json` prints only what the repository says it is. |
| `sessions` | List the sessions working on this repository, by work, in every worktree and from outside naming it, with overlap warnings. |
| `intent "<text>"` | Declare or update this session's intent and scope. |
| `graph` | Draw the branches in progress, each tip with its proof, review level and who is there. In a workspace folder: where each project's repositories stand. |
| `side` | Keep the project view on screen in a narrow pane beside your terminal. |
| `handover` | Leave a note for the next agent on this work, the branch checked out here. |

`toimija <command> --help` lists each command's flags with examples.

Global options: `-v` and `-vv` for more log detail, `-q` for none,
`--log-format text|json`, and `--no-color`. Logs go to stderr and command
output goes to stdout. Text logs are coloured only when stderr is a terminal,
and never with `--no-color` or a non-empty `NO_COLOR`. When toimija cannot do
what was asked, it says why once, on stderr, and exits 1 (`side --open`
with neither tmux nor Ghostty prints the command to run on standard output
instead). When `sessions`,
`graph`, `side --once`, `enter`, `handovers` or `pending` could read only
part of what it shows, it prints it
and exits 4. `run` exits with its agent's status. `-v` also logs when each command starts and
finishes. A command run in a folder that has been deleted, such as
a removed worktree, says so and names the folder.

`toimija --version` prints the version and the build: `toimija 0.9.0
(a1b2c3d)`, the short commit the binary was built from, with `, dirty` when
the built code differed from that commit. A build without Git or outside a
repository says `unknown commit`.

What each command costs in git processes is pinned by
`tests/cli_budgets.rs`: `enter` finds its worktree with one `git rev-parse`,
reads `git status` once, and reads only the refs and history its output shows,
six in all on a feature branch; `enter --identity --json` costs one. `run`
costs `enter`'s six and one `git status` when the agent exits, however long
the agent runs. `sessions` costs one, and `handover` two. Reading the
sessions of the other worktrees, the handovers and the sessions outside any
repository adds none: they are files. In a clone with other worktrees,
`enter`, `run` at launch and `sessions` each add what working out the
finished worktrees costs (one `git worktree list`, one `for-each-ref`, one
`rev-list` where a branch has an upstream of its own, and one `git status`
for each worktree that could be finished and no session holds; see
[Finished worktrees](#finished-worktrees)). `graph` is not
budgeted there: it asks sykli once for each branch tip, and checks a review's
base with one `git merge-base` for each tip that has a review.

## Configuration

`.toimija/repo.yaml` is optional and written by hand:

```yaml
repo:
  name: example
  role: service that processes customer events
  not:
    - deployment controller

context:
  default_budget: 8000
  important_docs:
    - README.md
    - AGENTS.md
  read_first:
    - docs/architecture.md
  safe_to_ignore:
    - generated/

validation:
  replace_inferred: false
  fast:
    - cargo test
  strict:
    - cargo fmt --check
    - cargo clippy --all-targets -- -D warnings
  full:
    - cargo test --workspace
  privileged: []

agents:
  aider:
    prompt: --message

boundaries:
  - Do not add network calls.
```

- **`repo`**: what the repository is and is not. It appears at the top of
  every packet.
- **`context.default_budget`**: the Markdown cap in bytes when `--budget` is
  not given.
- **`context.important_docs`**: documents every packet lists under Read
  first, where they exist.
- **`context.read_first`**: more files to list under Read first, when they
  exist.
- **`context.safe_to_ignore`**: directory rules left out of the changed
  surface and Read first. A rule matches a path segment, or a run of segments,
  anywhere in the tree.
- **`validation`**: see [Validation plan](#validation-plan).
- **`agents`**: how a command takes a launch prompt: `positional` or a flag.
  Names match the base name of the command. A malformed entry is refused when
  the configuration loads.
- **`boundaries`**: sentences that say what the repository must not become.
  Every packet carries them.

A section this version does not read is ignored. Build and vendor folders
(`target`, `_build`, `deps`, `node_modules`, `vendor`) are left out of the
changed surface without configuration, at any depth, and so are the
generated-state folders at the root.

## Security

- Toimija loads no plugins, product code or dynamic libraries.
- The repository cannot choose what runs. `agents:` says how a prompt is
  delivered, and the agent is always the command you name.
- `run` starts the command directly with its arguments. No shell interprets
  them.
- Toimija runs no daemon and leaves nothing of its own running: `run` ends
  with its agent and `side` with its pane. A git, sykli, vessa or ohjaa
  process `side` was still waiting for when its pane closed runs to its own
  end.
- Toimija's own code makes no network calls beyond one bounded, read-only
  `gh pr list` ask for the branch's open PR (and one bounded
  `sykli status --pr` ask for its status), both pinned to the clone's own
  GitHub remote, and only where the clone's config
  names a GitHub remote (WP-13, toimija#333; a clone with no GitHub remote
  never starts `gh`). `side` asks vessa with
  `--no-collect`, so vessa starts no collect, which would reach the network,
  and `sykli status` reads only the clone.
- Toimija reads other tools' stores only through the registered read scopes
  (the read-scope register in `src/read_scope.rs`, per the family contract
  register §6.7): sykli's status documents and review notes, the `sykli.json`
  file, vessa's digest with `--no-collect` and its `share --dry-run --json`
  trace, and ohjaa's `check` and `review --list --json` — plus sykli receipt
  files only at the paths a commit-status document names **inside the
  registered receipt locations** (the working copy's `.sykli/receipt.json`
  and `.sykli/receipts/`, the common git dir's `sykli/receipts/`, and a run's
  own kept `rcpt_*.json` in `sykli/runs/<run>/` — real directories, never
  links), and the three directory
  metadata stats (mtime and length, never content) `side` takes as its
  change fingerprint. A read the register denies is said as a structured
  gap and never performed. The ohjaa home, vessa's raw transcripts and refs,
  and any other `.sykli/` internal or content read are not read.
- Nothing is written or deleted through a symlink. Every directory Toimija
  writes into or deletes from under `.toimija/`, in the working copy or in
  the common git dir, must be a real directory, checked from there down.
  Files are replaced by rename, which replaces a symlink instead of writing
  through it. A `.toimija` that is a symlink makes `run` fail, and one in the
  common git dir makes `handover` fail, and neither writes anything.
- Declared files are not read through a symlink at their own last component
  either, and no read is unbounded: `.toimija/repo.yaml`,
  `.toimija/workspace.yaml` and the dependency manifests a workspace reads go
  through one bounded, no-follow read — opened with `O_NOFOLLOW` on Unix so
  the kernel refuses a last-component link at open time, then validated as a
  regular file, then capped at 1 MiB. (A symlinked *parent* directory is still
  followed on the way to the file; hardening that needs dirfd-relative opens
  and is a separate, recorded decision.) A linked or oversize `repo.yaml`
  fails the command that needs it, as an unparseable one does (exit 1), naming
  the file and the reason. A linked — including dangling — or oversize
  `workspace.yaml` never contributes its target's content and is never
  mistaken for no workspace: the folder is still discovered, the workspace
  packet is still printed, the file is named under **Not read** with its
  reason, and the workspace role shows as `unknown`, never a silent default.
- Text a person or an agent declared — a session's intent, scope, name and
  role, a handover's fields, a workspace's or repository's role — is stored
  whole and shown escaped in human-facing output: control characters and the
  format characters that reorder, overlay, conceal or break display (the bidi
  controls U+061C, U+200E–U+200F, U+202A–U+202E, U+2066–U+2069, the
  invisible spacers U+00AD, U+200B, U+FEFF, and the line and paragraph
  separators U+2028, U+2029, which forge a line in line-oriented consumers)
  appear as visible, non-lossy
  escapes (`\n`, `\u{1b}`, `\u{202e}`, …) rather than forging lines, emitting
  terminal escapes, or reordering what a reader sees. Two format characters
  keep their legitimate rendered role and pass through: U+200C (ZWNJ) and
  U+200D (ZWJ), used in Indic/Persian orthography and emoji ligatures.
  Full-text renderings — the packet's Session and Last handover sections and
  the `sessions` listing — keep every line of a multiline declaration as
  visible escapes. Workspace and repository entries that use `brief()` escape
  the whole declaration first, then cap its width at 100 characters with a
  visible `…`; multiline text therefore appears as visible `\n` escapes, not
  as an unmarked first-line-only drop. Works instead show `brief()`'s capped
  first line of the handover. The `handovers` listing escapes
  `Handover::first_line` and prints it in full — no width cap and no `…`; a
  handover's later lines live in the Last handover section and the JSON, which
  carries each declaration whole. Whether those brief handover views should
  carry more than the first line remains an owner decision. Legitimate text,
  Unicode included, passes through unchanged; the JSON contracts carry the
  declared text as it is, and the escaping is in the human-facing rendering
  only.
- Besides its own files and expired events, `run` removes only session directories that are real
  directories under `.toimija/sessions/`, and only when the process their
  marker names is provably gone.
- Bytes are staged in `.toimija/tmp/` beside what is written, which Git
  ignores, so a tool that lists untracked files never meets a file that is
  about to be renamed away.

## Limits

Toimija does not:

- run validation or checks, or write their receipts. That is sykli's part;
- assign, judge, close or dispatch work;
- call a model provider;
- apply patches, commit or stash;
- fetch from the network;
- observe what an agent reads or does while it works. Delivery happens at
  launch, the summary at exit, and nothing in between;
- write `AGENTS.md`, `CLAUDE.md`, Git hooks or harness settings;
- parse source code, or build an MCP, LSP, SCIP, Kythe or Tree-sitter index;
- coordinate work across repositories. A [workspace](#workspaces) shows the
  repositories of one folder and assigns nothing.

Known limits of what it does:

- Git state is read through the Git command line.
- The primary language comes from a manifest at the repository root.
- Upstream and merge-base can be unavailable in a shallow, new, detached or
  local-only repository. The packet says so.
- The packet in a launch prompt is the state at launch. An agent runs `toimija
  enter` again for the state now.
- The clone's worktrees are read from its common git dir. A main working copy
  whose git dir is not named `.git` (`git clone --separate-git-dir`) is not
  named there, so its sessions are seen only from inside it; from its other
  worktrees the listing says they were not read, and offers no worktree for
  removal.
- A handover's file name is its branch, encoded. A branch whose encoded name
  is longer than the file system allows has no handover: `handover` fails
  and leaves none.
- Some declared or marker-derived text still bypasses the new escaping in
  workspace/membership read-first entries, validation gate contract, command,
  tasks, review string and generic string lists, unreadable-handover reasons,
  sessions WARNINGS, graph `who`/`shorten`/warnings, `pending` item text and
  gaps, the `side` pane (which does no escaping at all), and name/role label
  validation or clap refusal echoes. These are pre-existing owner-review
  surfaces, not claimed fixed by WP-04. The context packet's separate
  read-first renderer already uses path escaping.
- The bounded, no-follow reads are a Unix guarantee for the file's final
  component; parent components remain owner-reviewed hardening, and off Unix
  the symlink check is best-effort (check-then-open), not race-free.
- `brief`'s escape-aware cap can leave a lone trailing backslash where the cap
  falls inside an escape — at a literal-backslash-plus-`u{…}` boundary (several
  cap alignments) and at a plain literal backslash whose `\\` pair the cap
  splits. This is cosmetic: escaping still prevents raw controls, and JSON
  carries the whole declaration. The existing cap test does not cover
  literal-backslash inputs.
- The repo.yaml refusal-versus-unknown wording, brief first-line policy,
  ZWNJ/ZWJ exception, parent-component and off-Unix hardening, and raw surfaces
  above are tracked in the [WP-04 independent review](https://github.com/false-systems/toimija/issues/319#issuecomment-8067167800).
- Coverage says what Toimija read, not what is certain.
- The default-off envelope shadow (`TOIMIJA_ENVELOPES_V1=1`) takes no lock:
  concurrent shadow handovers on one branch have no reliable total order.
  The note files are authoritative (last writer wins, as today); the envelope
  DAG preserves every declaration, but its shape — siblings or a chain —
  reflects the order writers happened to observe each other, which need not
  match the note files; `written_at` is second-precision advisory metadata,
  not an ordering input. A projector exposes conflicts rather than choosing a
  winner (ARC-005). Write serialization belongs to the separate
  producer-switch decision.

## Working on Toimija

Toimija is one Rust crate. The `xtask` crate holds development commands and is
not part of an ordinary build.

```bash
cargo build
cargo run -- enter
cargo install --path .
```

Before a change is done:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo test -p xtask
```

`cargo xtask gate` runs all four, in this order. `cargo xtask install-pre-commit-hook`
installs a Git pre-commit hook, once per clone and again after `xtask`
changes. The hook formats the staged crates, stages the result, then runs
clippy and the tests, and blocks the commit when either fails.

### Landing

Follow the [landing policy in the agent guide](../AGENTS.md#checks). Work lands
with sykli's checks and a plain push, on the committed branch:

```bash
sykli plan --land           # what this repository's landing workflow asks, beyond the proof
sykli run                   # prove the commit: run the declared checks, keep the receipt
sykli review                # a fresh agent reads the change and says fine, look or blocking
git push origin HEAD:main   # sykli's pre-push hook lets it through when proven and reviewed
```

`sykli.json` declares the landing workflow in `land`: a review, and a
person's approval of a change that touches what other tools read (the
commands and flags in `src/cli.rs`, `src/sessions.rs`, `src/repo.rs`, the
packet's `src/context.rs`, `src/render.rs`, `src/validate.rs` and
`src/land.rs`, the encoder of its paths `src/path_codec.rs`, the launch
prompt's `src/adapters/agents.rs`), the agent instructions (`AGENTS.md`,
`CLAUDE.md`, `.toimija/repo.yaml`) or CI (`.github/**`), or that changes
`land` itself. The rule for the list: what other tools read (the JSON and
text contracts and their encoders), agent instructions, and CI. A person gives it at a terminal, on the committed branch:
`sykli approve "<why>"`; an agent never does. `toimija enter` names the
changed paths that wait for it, and `sykli status` what the hook will ask of
each branch.

- `sykli review` starts a fresh agent, another one than the author where one
  is installed, with reading tools only. A reviewer that is missing, fails or
  gives no verdict is no review, never a pass. The verdict is kept as a git
  note on the commit's tree. Only a person at a terminal overrules a blocking
  review, with `sykli review --overrule "<why>"`.
- sykli's pre-push hook (`sykli hook install --pre-push`; plain `install`
  would also take the pre-commit hook xtask installs) refuses a push to `main`
  unless the remote's tip is an ancestor of the commit, its tree has a passing
  receipt, the review of that tree against that tip is not blocking, and,
  where the change touches a `land.person` path or changes `land`, a person
  has approved that tree against that tip. It shares the receipt, the review
  and the approval as git notes, then lets the push through.

A tag `v*` builds the release binaries in CI.

### The sykli contract

The same checks are declared in `sykli.json`, pinned by `sykli.lock`, and run
with `sykli run`. A task whose inputs have not changed is served from cache.

| Task | Runs | After | Reads |
| --- | --- | --- | --- |
| `fmt` | `cargo fmt --check` | | every `.rs` and `Cargo.toml` |
| `clippy` | `cargo clippy --all-targets -- -D warnings` | `fmt` | the code: `.rs`, `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/`, and every file a target reads with `include_str!` |
| `test` | `cargo test` | `fmt` | every tracked file |
| `xtask-test` | `cargo test -p xtask` | `fmt` | every tracked file |
| `installer` | `sh -n install.sh && sh installer/test.sh` | | the installer and its test |

`land` is part of the contract, so changing it needs `sykli lock` too.
Inputs are exact paths, not patterns. A new tracked file goes into `test` and
`xtask-test`, and into `fmt` and `clippy` when it is code. Then `git add -A &&
sykli lock sykli.json` pins the contract again. An input that is not declared
would be served from cache, so `test` declares every tracked file except the
contract and its lock. `tests/contract.rs` checks that every file read with
`include_str!` is an input of `clippy` and `test`, and `tests/docs.rs` that
every command and flag these docs show is one `toimija --help` has.
