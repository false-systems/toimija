<img src="docs/assets/toimija.svg" alt="toimija · Git context for coding agents" width="100%">

# Where did we leave off?

**Toimija gives a coding agent a starting point in a Git repository.**
It shows the current branch, what changed, which files to read first and
the last handover, if there is one. You can read the same summary
before starting an agent.

## Install

On macOS or Linux (including WSL), use Git and [rustup](https://rustup.rs/).
The checkout pins Rust 1.98.

```sh
git clone https://github.com/false-systems/toimija.git
(cd toimija &&
  cargo install --locked --path .)
```

## See it

In the repository you want to work on, run:

```sh
toimija enter
```

Look for **Git**, **Read first** and **Validation plan**. If someone left a
note on this branch, you'll also see **Last handover**. Where the branch has
an open PR in a clone that names a GitHub remote, a **PR** block shows where
it stands — review, gate, CI, what is missing — from one bounded, read-only
`gh pr list` ask and one bounded `sykli status --pr` ask (WP-13, toimija#333);
no block where there is no open PR, one `PR state: unknown` line where a read
cannot answer, never a guessed status. No setup or agent
is needed to inspect the repository. If a handover in the clone cannot be
read, `enter` still prints the packet with the warning and exits 4 —
partial, not clean — and `toimija handovers` lists what could not be read
and exits 4 the same way (WP-08B TOI-002). Ref and branch names and oids
are decoded strictly, never lossily: a name that is not UTF-8 is said as a
gap in the warnings and in `git.identity_gaps`, never a U+FFFD string and
never misread as an absence (WP-08B FS-005 / WI-6b). The same rule covers
the default branch's ref-file reads: a file that exists but cannot be read
is said as a gap, never read as an absence (WI-6b quick win, #326).

<img src="docs/assets/see-it.svg" alt="Example on fix/login: Git says login.rs changed. A handover says to add a retry test." width="100%">

In this example, Git shows an edit to `login.rs`. The handover says what
still needs doing: a test for the retry case. [See a full example](docs/reference.md#example).

## Use

Start Codex with the summary and a task. `--intent` tells other sessions
why you're here. `--task` is the request Codex actually receives.

```sh
toimija run \
  --intent "Fix login" \
  --task "Fix the login redirect" \
  -- codex
```

You can use Claude Code, pi, opencode or Mistral Vibe instead. [Agent profiles](docs/reference.md#how-the-packet-reaches-the-agent)
describe how each CLI receives the summary. Name a profile after the command
(`codex`), even when launching it by path (`/opt/bin/codex`). A successful launch in a
repository records a local `work.started` event.

Each launch prints a work ID. Nested agents inherit it, even outside a
repository. Use `toimija run --work-id <ID> -- codex` to continue elsewhere.
Add `--remember-intent` alongside `--intent` to keep a short local title.
The intent is at most 4096 bytes, multiline allowed. Two default-off shadows
ride the envelope plane: `TOIMIJA_SESSIONS_V1=1` adds `"schema":
"toimija-sessions.v1"` to `sessions --json` and nothing else, and
`TOIMIJA_ENVELOPES_V1=1` makes `intent` and `handover` also write
content-addressed durable envelopes under `.git/.toimija/envelopes/`, with
the declared texts as SHA-256 digests only. [The manual](docs/reference.md)
has the details.

| When | Run |
| --- | --- |
| Another agent might be working here | `toimija sessions` in a second terminal |
| You switched branches or changed the index | `toimija enter` for fresh context |
| You're stopping mid-task | `toimija handover --next "Add a retry test"` |
| You want to see work across branches | `toimija graph` |
| You want to see what's waiting for you | `toimija pending` |

`toimija sessions` lists the sessions working on this repository and warns
where they overlap — the same branch, the same worktree, declared scopes
that intersect. Each scope path is taken from the folder its session works
in, and a warning names the resolved places that actually conflict, not the
spellings declared. A catch-all entry — one that resolves to the folder the
session works in or to a folder above it, such as `.` — is bounded (W-8,
after the 2026-12-29 session-overlap incident): it may not reach above the
repository the session works in, and it may not name a folder that directly
holds sibling repositories, accidental empty `.git` or not. A refused
catch-all names nothing, and the listing says so in the warnings. The
warnings describe; they are not locks or assignments. [The
manual](docs/reference.md) has the details.

## Where the work stands

> We do not ask the model to understand the repo first. We ask Git what state the repo is in.

Git is not a save button here. Git is the substrate.
Git gives us the graph of what happened. Toimija turns that graph into operational context for agents.

The summary is built from local state when you ask for it. Toimija doesn't
fetch, index source code or save a copy of the summary. Sessions and branch
handovers are kept separately. A session's stated intent is a note, not a
lock on the files.

Toimija lists validation commands but doesn't run them. With Sykli installed,
`toimija graph` can show check results, reviews and required approvals.
A partial check covers selected tasks only. It doesn't prove the branch.

`toimija pending` collects what waits on a person — handovers, proposals,
unproven branches, new sessions — and reports facts, not decisions. A source
that is missing, unreadable, or speaks a version Toimija does not know is a
gap (exit 4), never a quiet "none": readable items and warnings survive,
pending and partial proofs are visible advisories, and an unknown proof is
never shown as proven. Reads are bounded and no-follow at the file's own
final component on Unix (parent components are a separate hardening
question): a link or an oversized file is refused, not followed — a refused
`repo.yaml` fails the command, a refused `workspace.yaml` is a named gap in
the packet.

<details>
<summary>Optional setup for a team or a folder of repositories</summary>

Commit `.toimija/repo.yaml` to explain the repository's purpose and boundaries.
Keep local state out of Git with these two lines in `.gitignore`:

```gitignore
/.toimija/*
!/.toimija/repo.yaml
```

In a parent folder, a [workspace](docs/reference.md#workspaces) file at
`.toimija/workspace.yaml` lets you see open work across repositories.
Declared connections and dependencies inferred from files are shown separately.

</details>

## How it fits

<img src="docs/assets/loop.svg" alt="Toimija shows where work stopped. Sykli checks a change. Ohjaa supplies rules. Vessa traces a commit." width="100%">

Each tool works on its own. [Try one change with all four](docs/first-loop.md) or explore
[Sykli](https://github.com/false-systems/sykli),
[Ohjaa](https://github.com/false-systems/ohjaa) and
[Vessa](https://github.com/false-systems/vessa).

## More

[Reference](docs/reference.md) · [Agent guide](AGENTS.md) · [MIT licence](LICENSE)

<p align="center"><sub>Part of <a href="https://false-systems.com">False Systems</a> · computing as craft</sub></p>
