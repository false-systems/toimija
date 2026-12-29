# Provenance: `sykli-status-pr.v1.fixture.json`

**This fixture is a copy of the producer's own golden capture**, copied on
2026-12-29 from the sykli child's worktree (`_worktrees/wp13-sykli`, branch
`wp13-s-review-pr`, `fixtures/sykli-status-pr.v1.fixture.json`) — the capture
of `sykli status --pr 332 --json` from their hermetic world (a bare origin, a
fake `gh`, a fake reviewer), described by their spec
`docs/contracts/sykli-status-pr.v1.md`. At copy time the producer's spec and
fixture were **written but not yet committed** on that branch; re-check the
copied bytes against the committed fixture before landing.

History: the consumer was first built against the *proposed* shape in the
slice instructions (no producer existed), with an authored fixture; it was
then re-aligned against the producer's in-progress `src/pr.rs`, and finally
the authored fixture was replaced by this copy of the real capture.

## Alignment status against the producer's spec (`sykli-status-pr.v1.md`)

Confirmed against the spec and the producer's code:

- Field names and nesting: `schema`, `pr`, `head`, `base`, `head_tree`,
  `review{state,level,findings{blocking,look},note_tree,at,overruled}`,
  `gate{state,receipt}`, `ci{state}`, `missing[]`, `warnings[]` — every
  field present, `null` where nothing is recorded.
- `schema` is exactly `"sykli-status-pr.v1"`; `--json` is required with
  `--pr` (the consumer always passes it).
- `review.state` words: `fresh`, `stale`, `unreviewed`, `unreadable`,
  `no-evidence`, `unknown`. The consumer maps `no-evidence` (a kept review
  whose reviewer evidence the pre-push hook refuses) to **unreadable** — a
  verdict is never displayed from it.
- `review.level` ∈ `fine|look|blocking|null`. The consumer displays a level
  **only** from a `fresh` review — stricter than the spec's rule 1 (which
  forbids rendering `unreadable`/`unknown` as a pass) and consistent with
  toimija's own graph vocabulary, where a stale review shows no level. A
  fresh review without a valid level reads as `unreadable` (spec rule 1:
  any parse failure maps to unreadable, never fine).
- `gate.state` ∈ `proven|unproven|unknown`; `ci.state` ∈
  `green|failing|pending|unknown`; words outside these sets read as
  `unknown` for that part (spec rule 1: a consumer that does not understand
  a token must say so, never render it as green).
- `missing` tokens ∈ `owner-word|re-review|gate|ci` in that canonical order;
  `owner-word` renders as "owner word to merge".
- Exit codes: `0` the document was emitted (read `missing`); `2` the PR
  could not be resolved at all, no document emitted — the consumer reads any
  non-zero exit as unknown.
- Fields the producer emits that the consumer deliberately ignores:
  `review.overruled`, `review.note_tree`, `review.at`, `base`, `head_tree`,
  and the top-level `warnings` (the consumer renders its own said reasons).

Consumer-side choices that are stricter than the spec (fail-closed, listed
so a reviewer can judge them):

- `pr` must be present and equal the PR number asked for; a record for
  another PR (or naming none) is unreadable.
- An absent `missing` key reads as empty; a present non-array or non-string
  entry makes the whole record unreadable.
- `head` is rendered short (7 chars) beside the review verdict only where it
  is a hex OID.
- Findings counts are displayed only when they are JSON numbers.

## Note for the main agent

The producer's spec names its consumers as "`toimija` (graph, pending)" —
this slice wires `enter` and the side pane per its own instructions; wiring
`graph`/`pending` too is a follow-up decision for the owner.
