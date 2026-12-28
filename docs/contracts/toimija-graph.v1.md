# Contract: `toimija-graph.v1`

> **Status:** spec + golden fixture, 28 December 2026 (WP-12-T companion; contract register
> E-10, edge index row 1). Emitter: `toimija graph --json`. Consumers: people and agents; **no
> cross-tool consumer is registered** (register E-10) — a future consumer registers before
> relying on this document. Both sides should test against
> [the fixture](../../fixtures/toimija-graph.v1.fixture.json); this spec does not install
> their CI.

The document answers: **what is cooking in this clone?** It is the git graph of the branches
not yet in the base, each tip with three facts beside it: **proof** (what sykli's receipts say
of the commit), **review** (the level of the review sykli keeps for the commit's tree), and
**who is there** (the open sessions on that branch, with their intent). Read-only: it writes
nothing and asks no network. The fixture captures a demo clone whose `work` branch carries a
passed gate while the base predates it; commit ids are example values. It is a wire example,
not a claim about any later clone.

## Top-level fields

| Field | Type | Meaning |
| --- | --- | --- |
| `schema` | string | always `toimija-graph.v1` |
| `base` | string \| null | the base ref asked about (`origin/main`); `null` with a warning when there is none |
| `lines` | array | the graph lines, below |
| `warnings` | array of strings | what could not be read; the graph is partial where these are non-empty |

## `lines`

Each line is one of two untagged shapes:

| Shape | Meaning |
| --- | --- |
| `{ "graph": string, "tip": object }` | a branch tip or the base, after its graph prefix |
| `{ "graph": string }` | a graph edge, or a commit no branch points at |

## `tip`

| Field | Type | Meaning |
| --- | --- | --- |
| `commit` | string | the tip's commit id |
| `branches` | array of strings | the branch names decorating it, the checked-out one included |
| `subject` | string | the commit subject, display-only |
| `proof` | object | what sykli says of the commit, below |
| `review` | string | `fine`, `look`, `blocking`, `overruled`, `stale`, `none` or `unreadable` |
| `sessions` | array | who is there: `{ "agent", "name"?, "role"?, "liveness", "intent", "worktree" }`, `liveness` `active` or `stale`; name, role and intent are the session's own words, checked by nothing |
| `approval` | object \| absent | what sykli says of a person's approval, `{ "state", "waits"? }` — state `needed`, `stale`, `unreadable` or `unknown`. `waits` lists what waits for a person: the changed paths a `land.person` pattern covers, **and the literal `land itself`** where the change alters what `land` means — so not every entry is a path. `waits` is **absent when empty**, including for an unknown state, so a consumer must not require the key. Absent where nothing waits for a person |

## `proof`

`{ "state": string, "detail"?: string }` — `state` is one of:

| State | Meaning |
| --- | --- |
| `passed` | sykli's verdict for the commit's tree is a verified pass |
| `partial` | a subset run; never rendered as passed |
| `failed` | the deciding result is a failure |
| `not_run` | sykli holds no receipt of the commit's tree |
| `no_gate` | the commit carries no `sykli.json`: nothing gates it |
| `other` | a verdict this view does not name; `detail` carries the word |
| `unknown` | sykli could not be asked or gave no readable answer; `detail` says why |

## What this document reads beyond itself (read scope, register E-03 / edge index row 21)

`graph` asks sykli, it does not run checks: `sykli status --commit REV --json`
(`sykli-commit-status.v1`, register E-03) for each tip's proof, `sykli status --json`
(`sykli-branch-status.v1`, E-02) for a tip's `land.approval`, and the review notes at
`refs/notes/sykli/review` (`sykli-review.v1`, E-06), validated before any verdict is shown.

**Direct receipt-file read — registered read scope (owner's OQ-7 answer: register all listed
private-adjacent reads).** On each proof query, toimija also reads sykli's receipt *files*
directly, at the paths the commit-status document names in `current[].receipt`
(`src/graph.rs` `said_from`/`proving_receipts`): entries with `judgement == "verified"`,
newest first by `started_at_ms`, each file read to compute how long the proof took (`took`)
from the receipt's own fields (`started_at_ms`, `tasks[].started_at_ms`,
`tasks[].duration_ms`, `tasks[].outcome`). The receipt files live at `.sykli/receipt.json`,
`.sykli/receipts/` and the Git common directory's `sykli/receipts/` (sykli
`src/status.rs:84-93`). Other consumers reach receipts only through the status documents. The
D-10 read-scope register that names this read explicitly is produced in false-brain; this spec
records toimija's side of the edge. The `took` value is displayed in the side pane
(`src/side/look.rs`); the `graph --json` document itself carries only the `proof` state.

**v2 entry-shape dependency (OQ-10, verified 2026-12-28 against sykli `src/status.rs:755-769`
and `src/evaluate.rs`).** The shadow `sykli-commit-status.v2` (default off, E-04) keeps
`judgement` but replaces the v1 `receipt` path with a sanitized **repo-relative-or-null**
`path`, and uses its own verdict tokens and gap codes. Toimija's read today parses the status
document's fields directly with **no schema check** and locates receipts through the v1
`current[].receipt` path only. Under a v2 document the `receipt` key is absent, so the direct
read finds no paths and `took` is silently absent. Before any v2 default-switch decision,
toimija would need, per the register's OQ-10:

1. a decided equivalent for locating receipt files — a repo-relative-or-null `path` cannot
   name receipts kept in the Git common directory outside the repository root;
2. the duration projected into the status document, or a versioned contract for the receipt
   file's own shape, since `took` depends on sykli-private receipt internals;
3. a schema check with dual-read of v1 and v2 in the consumer, so an unknown document is a
   said gap, never a silent misparse.

This spec reports the dependency; it changes no read. Any switch remains a separate owner
decision (D-15).

## Rules a consumer relies on

1. Proof and review are what sykli says, asked at read time; toimija runs no check and writes
   no receipt. A verdict is a judgement of *evidence* — consistency for the tree — never a
   claim that the work is correct, authored or executed (DOC-001).
2. A missing piece is `unknown` / `null` / absent, never guessed and never zero; an
   unreadable review note maps to `unreadable`, never `fine`, and any validation failure maps
   to unreadable.
3. A consumer that does not understand a `proof.state` or `review` value must say so, never
   render it as green.
4. `warnings` non-empty means the graph is partial; an empty `lines` with no warning is a real
   observation only where the base was read.
