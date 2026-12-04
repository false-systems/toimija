# Agent guide

This repo is Toimija, a Rust CLI with one job: it tells an agent where the work stands. It reports facts and refuses to decide.

Run `toimija enter` first. Under `toimija run` your launch prompt carries your packet; run `toimija enter` again for the state now, after HEAD, branch, index or unfamiliar worktree changes (not after your own edits). Its Git state is the working truth, and its Read first list names what to read. Say why you are here with `toimija intent "<why>"`.

Keep changes small and reviewable. Toimija has seven commands: `run`, `enter`, `sessions`, `graph`, `side`, `intent` and `handover`. Other tools read its facts through its CLI (`sessions --json`, the packet, the launch prompt), never through imports, plugins or dynamic libraries.

## Boundaries

- Keep Toimija one Rust crate with one job: where the work stands — Git state, changed files, who else is working here and why, the branches in progress, and the last handover. A command outside that job does not belong here.
- Work the packet out when it is asked for; never write it to disk. Nothing Toimija says may need refreshing or verifying.
- Start no git process while an agent runs under `run`, and keep git processes per command minimal; `tests/cli_budgets.rs` pins them.
- No network calls, no background daemons. `run` lives only as long as its agent, and a session's marker only as long as its `run`. `side` is a foreground view that lives only as long as its pane. It asks git and sykli about a repository when its files move, every 20 seconds where a session is open or a gate runs and every 3 minutes elsewhere, runs `git status` every 20 seconds where the shell is, asks vessa (`--no-collect`) and ohjaa, where installed, every two minutes for what they already know, and follows the shell's directory by asking the kernel, not a process.
- Sessions outside any Git repository live in the machine-local state directory, never a `.toimija/` folder where the agent works. A workspace (`.toimija/workspace.yaml`) reports repositories, declared projects, session scopes and declared or inferred relationships from bounded file reads; a repository's packet repeats that and adds one `for-each-ref` with work and one config read plus `cat-file`/`rev-list` for deleted branches, no build execution or persistent index. Dependency evidence is partial, with sources, gaps, never an ownership decision.
- No MCP, LSP, SCIP, Tree-sitter or Kythe integration. Toimija runs no checks and writes no receipts (that is sykli's; `graph` only asks sykli what its receipts say of a commit and what each branch's landing needs, and reads its review notes), and does no dispatch, assignment or closure of work.

## Checks

Before claiming completion: `cargo fmt`, `cargo test`, `cargo test -p xtask`, `cargo clippy --all-targets -- -D warnings`; or the same as `sykli run` (`sykli.json`, cached, with structured failures) or `cargo xtask gate`. Every new tracked file goes into the inputs of `test` and `xtask-test` in `sykli.json`, and of `fmt` and `clippy` if it is code, and of `clippy` if a target reads it with `include_str!` (`tests/contract.rs` checks); stage it, then `sykli lock sykli.json`.

Landing follows Ohjaa's `routine-changes-land-on-proof` decision. Routine changes (docs, tests, fixes in this repository that keep its contracts) land on sykli proof and a `sykli review` of the final change that is not blocking. The review reads the commit messages and the diff, not the pull request, so before landing check that the pull request's description claims only what the change does. A change to anything another tool reads (`sessions --json`, the packet, the launch prompt), to agent instructions or knowledge, to security or permissions, a migration, anything irreversible, or anything whose risk is unclear waits for the person's word. `sykli plan --land` prints what a push needs: a change to a `land.person` path (what other tools read: the JSON and text contracts and their encoders; agent instructions; CI) waits for a person's `sykli approve "<why>"`, never an agent's. On the committed branch run `sykli run`, then `sykli review` of the final change, then `git push origin HEAD:main`. Review starts a fresh agent, another than the author where one is installed, that reads the change since the merge base with `origin/main` with reading tools only and says `fine`, `look` or `blocking`. A reviewer that is missing, fails or gives no verdict is no review (exit 2), never a pass; only a person overrules a blocking one (`sykli review --overrule "<why>"`, at a terminal). sykli's pre-push hook refuses a push that lacks any of these or does not build on the remote's tip, and shares the receipt, review and approval as git notes.

Install the hooks once per clone: `sykli hook install --pre-push`, without which nothing stops a push to `main` that is unproven or unreviewed, and `cargo xtask install-pre-commit-hook` (again after changing `xtask`), which formats the staged crates, then runs clippy and the tests. Update README.md and docs/reference.md when CLI behaviour changes; `tests/docs.rs` fails when they show a command or flag `toimija --help` does not have. When the boundaries change, update `.toimija/repo.yaml` too.

## Working with other agents

- Claim an issue before you start (assign it or comment), once you have checked it has no owner and no open PR.
- Re-orient first: `toimija enter`, `toimija sessions`, `git fetch`, `git log --oneline origin/main`, `gh pr list`. Never branch from a stale main.
- One unit of work, one small PR. To update a branch under review, merge `origin/main` into it; never rebase or force-push it. Merge bottom-up, and delete only leaf branches.
- After a merge, `git pull && cargo install --path .`: a stale binary lies about the code.
- Who does what lives in issues, draft PRs and labels. Toimija shows live sibling sessions; it never coordinates them.

Prefer Rust or Elixir/Erlang; Python and Go are allowed, not preferred.
