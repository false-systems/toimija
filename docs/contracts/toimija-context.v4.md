# Contract: `toimija-context.v4`

> **Status:** spec + golden fixture, 28 December 2026 (WP-12-T companion; contract register
> E-09, edge index rows 5-7). Emitter: `toimija enter --json` (the packet; `toimija enter`
> renders the same packet as Markdown, and `toimija run` delivers it in the launch prompt).
> Consumers: the agent or person reading it, and — as prompt *text*, not JSON — `vessa`
> (`src/import.rs`), which recognises the launch prompt's fixed openings. Both sides should
> test against [the fixture](../../fixtures/toimija-context.v4.fixture.json); this spec does
> not install their CI.

The packet answers: **where does the work stand?** It is worked out from Git when asked for
and never written to disk, so it cannot go stale. The fixture captures a demo repository with
a declared `sykli.json` gate on a branch `work` ahead of `origin/main`; the local path prefix
is removed and the commit ids are example values. It is a wire example, not a claim about any
later repository.

## Top-level fields

| Field | Type | Meaning |
| --- | --- | --- |
| `schema` | string | always `toimija-context.v4` |
| `repo` | object | the repository's self-description — the same `repo` object as `toimija-identity.v1` |
| `repo_kind` | string | the primary language kind: `Rust`, `Elixir`, `Go`, `Python`, `Node`, `Terraform` or `Generic` |
| `secondary_languages` | array | other recognized languages found, each `{ "kind", "root", "manifest" }`; bounded, never a validation claim |
| `git` | object | the Git state, below |
| `changed_surface` | array of strings | the paths the work touches, repo-relative |
| `changed_surface_source` | string | `branch_diff_since_merge_base`, `working_tree_and_index`, or `unknown` — named honestly, never branch-diff evidence that is lacking |
| `read_first` | array | `{ "path", "reason" }` entries: important docs and changed files, with why |
| `safe_to_ignore` | array of strings | configured do-not-scan paths |
| `validation_plan` | object | what validates the change, below; advisory, never a run |
| `warnings` | array of strings | what could not be read or said; the packet is partial where these are non-empty |
| `git_operation` | object | `{ "kind": "none" \| "merge" \| "rebase" \| "cherry_pick" \| "revert" \| "bisect" \| "unverifiable" }`, with `reason` on `unverifiable`; read from the git dir's files, no git process |
| `for_diff` | bool | whether the packet was worked out for a diff view |
| `default_budget` | number \| null | the configured rendering budget (8000 unless the repository declares one) |
| `session` | object \| absent | under `toimija run`: the session's declared `id`, `name`, `role`, `intent`, `scope`, `entry_branch`, `entry_head`; advisory, distinct from the Git-derived surface |
| `handover` | object \| absent | what the last agent on this work left for the next one |
| `in_base` | object \| absent | the branch checked out here has nothing its default branch lacks; a note, not a landing verdict |
| `works` | array \| absent | the repository's works with a handover or an open session, open work first |
| `more_works` | number \| absent | how many more works than `works` shows; a work whose state could not be read is counted here |
| `more_in_base` | number \| absent | how many more in-base notes than `works` shows |
| `finished_worktrees` | array \| absent | other worktrees whose work is done here |
| `workspace` | object \| absent | what the workspace above this repository declares about it |
| `pr` | object \| absent | WP-13 (toimija#333): the open PR of the branch checked out here and where it stands — below; absent where there is nothing to ask about (no GitHub remote in the clone's config, a detached HEAD, no open PR) |

Optional fields are absent (not `null`) when they have nothing to say; `role`, `upstream` and
similar always-present keys are `null` when unknown.

## `git`

| Field | Type | Meaning |
| --- | --- | --- |
| `repo_root` | string | the working copy's absolute root |
| `git_dir` | string \| null | the git dir, relative to the root where it can be |
| `branch` | string \| null | the checked-out branch, from Git's `# branch.head`; `null` when detached or unrepresentable (a said gap). An **unborn branch keeps its name** — consumers distinguish an unborn branch by `head_oid`, never by `branch` |
| `head_oid` | string \| null | HEAD's commit id; `null` for an unborn HEAD (`(initial)`) and when unrepresentable (a said gap, never read as unborn) |
| `upstream` | string \| null | the upstream ref, when one is configured |
| `ahead` / `behind` | number \| null | commits counted from local refs only, against `ahead_behind_ref`; `null` where they cannot be counted (shallow) |
| `ahead_behind_ref` | string \| null | what `ahead`/`behind` are counted against |
| `base` | string \| null | the default branch ref used as the base |
| `merge_base` | string \| null | the merge base with the base |
| `detached` / `dirty` | bool | HEAD detached; working tree or index not clean |
| `staged_files` / `unstaged_files` | array | `{ "path", "status", "original_path"?, "similarity"?, "index_entry"? }`, status one of `Added`, `Modified`, `Deleted`, `Renamed`, `Copied`, `Untracked`, or `Unknown` (carrying the raw word) |
| `untracked_files` / `conflicted_files` | array of strings | repo-relative paths |
| `conflict_entries` | array \| absent | during a conflicted state, each `{ "path", "stages": [{ "stage", "mode", "oid" }] }`; absent when there are none |
| `branch_files` | array | files changed by commits since `merge_base`; empty is a real observation only where `branch_diff_coverage` says so |
| `branch_diff_coverage` | object | `{ "status": "available" \| "degraded" \| "failed", "reason"?, "source" }` — coverage of the diff behind `branch_files`; absence of evidence is not evidence of absence |
| `recent_commits` | array | `{ "oid", "summary" }`, newest first |
| `identity_gaps` | array \| absent | identity fields (branch, head oid, upstream) whose git output was not UTF-8; the field itself is `null` and a gap is never read as an absence |

## `validation_plan`

| Field | Type | Meaning |
| --- | --- | --- |
| `source` | string | `repo_config`, `inferred`, `inferred_and_repo_config`, `sykli`, `sykli_and_repo_config` or `unknown` |
| `gate` | object \| absent | the declared gate: `{ "contract", "command", "tasks", "review", "land" }` read from `sykli.json` — `review` and `land` are present with every named gate (`land` may be an unreadable workflow, said in its `unreadable`); the declared gate is the fact, the inference a guess |
| `focused` | array of strings | commands derived from the changed surface; advisory and additive |
| `fast` / `strict` / `full` / `privileged` | array of strings | the validation tiers, as configured or inferred |
| `notes` | array of strings | what the plan is and is not — e.g. inference "not proven by Sykli" |

## `pr` (WP-13, toimija#333)

Composed by `enter` from **one bounded `gh pr list --head <branch> --state open --limit 100
--repo github.com/<owner>/<repo> --json number,title,state,url,headRefName,headRepositoryOwner,headRepository`
read** and, where that finds an open PR **of this clone's own GitHub remote**, **one bounded
`sykli status --pr N --json --remote <name>` read** — both through the bounded runner (10s deadline, 1 MiB
cap, kill and reap; issue #328). Toimija stays a read-only composer: it writes nothing,
posts nothing, and parses no PR page. `gh` is asked only where the clone's config files name
a GitHub remote in a `[remote "..."]` section (read from the files, no git process), scoped
to the remote the branch tracks (else origin, else the first remote — the resolution gh itself
makes). The `gh` read is pinned to that repository with `--repo github.com/<owner>/<repo>` —
the `[HOST/]OWNER/REPO` form — so a different gh default repository (GH_REPO, another remote)
cannot silently hide the tracked repository's open PR, and a configured `GH_HOST` (a GitHub
Enterprise host) cannot receive the lookup meant for github.com. The `sykli` read is pinned to
the same remote by name with `--remote <name>`, so sykli cannot resolve the PR number in a
different default repository and display another repository's review, gate and CI against this
PR; a sykli that does not know `--pr` or `--remote` fails the read, which reads as unknown.
Only PRs whose head repository matches that remote are displayed — a fork's PR with the same
branch name is silent absence, and a listed PR whose head repository gh did not name is
unknown, never displayed. The config files are read in git's own order — the common config,
the worktree's own, then `config.worktree` where `extensions.worktreeConfig` is set — with
single-valued keys taking the later file's value and a remote's FIRST url winning across
files (git fetches from the first url), and **any** config file that cannot be read
says unknown **without** asking `gh`: the scope is unverifiable while a file cannot be read,
so such a read is not made. A config with an `[include]`/`[includeIf]` section is the same
class — git reads the included file, this read does not follow includes, so the scope is
unverifiable and the answer is unknown without asking `gh`. Section keywords are matched
case-insensitively as git does (`[Branch "work"]` is the branch section); quoted names stay
case-sensitive. A scope remote whose host is not github.com is silent absence
(observed not GitHub); a GitHub url that names no owner/repository is unknown — the scope
cannot be verified, so nothing is asked and nothing is displayed. Raw remote urls and
configured remote values are never
echoed into diagnostics — they can carry embedded credentials. An all-numeric owner
(`https://github.com/12345/repo.git`) is parsed as an owner, never mistaken for a port.

Adjacently tagged: `{"state": "open", "detail": {...}}` or `{"state": "unknown", "detail":
"<reason>"}`.

- `open.detail`: `{number, branch, title, state, url, status}` — the PR as `gh` reported it,
  and `status`, adjacently tagged again: `{"state": "read", "detail": <record>}` or
  `{"state": "unknown", "detail": "<reason>"}`.
- The record is a validated `sykli-status-pr.v1` document (contract owned by sykli; see
  `fixtures/sykli-status-pr.v1.fixture.PROVENANCE.md` for the assumptions this consumer made
  and the re-alignment against the producer's in-progress code): `{head?, review: {state,
  level?, blocking?, look?}, gate, ci, missing[]}` — `missing` is always present, empty
  included, so a confirmed nothing-missing stays distinguishable from an incomplete record —
  with `review.state` ∈
  `fresh|stale|unreviewed|unreadable|no-evidence|unknown` (`no-evidence` — a kept review
  whose reviewer evidence is unproven — reads as `unreadable`), `level` ∈
  `fine|look|blocking` displayed **only** from a `fresh` review, `gate` ∈
  `proven|unproven|unknown`, `ci` ∈ `green|failing|pending|unknown`.

## The launch-prompt text (a prose contract, kept per D-14)

The packet also travels as text: `toimija run` composes a launch prompt whose fixed openings
`vessa` recognises (vessa `src/import.rs` `LAUNCH`/`ALERTS`, register E-09/E-16). The openings
are pinned word for word on both sides — toimija `src/adapters/agents.rs` tests and
`tests/cli_run.rs`, vessa `src/import.rs` tests — and a text change must land with both sides'
tests:

- inside a repository: `Your toimija session packet is below. It is your workset contract:`
- outside any repository: `You are in a toimija session outside any Git repository (`
- in a workspace: `You are in a toimija session in a workspace, a folder that holds repositories (`
- the alerts heading, in front of everything: `## Before anything else (from the launcher)`
- the task separator after the packet: `\nTask: <task>\n`, then the briefing

## Rules a consumer relies on

1. The packet reports facts and refuses to decide: nothing in it is an ownership, permission
   or landing decision.
2. A missing piece is `null`, absent or `unknown`, never guessed and never zero; a failed read
   is a warning or a coverage gap, never an empty result rendered as clean.
3. The validation plan is advisory: toimija runs no check and writes no receipt. What a
   receipt establishes is consistency of evidence for the tree, not execution, authorship or
   provenance (DOC-001).
4. Identity fields that cannot be represented are said gaps (`identity_gaps`, warnings),
   never lossy strings and never silence.
5. The `pr` block is fail-closed (WP-13): absent ≠ empty ≠ unreadable ≠ unknown. No GitHub
   remote, a detached HEAD or no open PR of this repository is silent absence (no `pr` key);
   a `gh` that cannot be asked or answered is `{"state": "unknown"}` — one said line, never a
   fabricated status; a `sykli status --pr` that fails or does not validate leaves every state
   unknown — including an absent `missing` list, which the spec never emits. A verdict —
   including `fine` — is displayed only from a record that parsed and validated as
   `sykli-status-pr.v1` (sykli-review.v1 rule 1: a parse failure is unreadable, never fine).
