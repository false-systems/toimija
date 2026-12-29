# Provenance: `sykli-status-pr.v1.fixture.json`

**This fixture is NOT a capture of a real producer run.** It was authored on
2026-12-29 for the WP-13 PR-context consumer slice (toimija#333). It was
first written from the *proposed* shape in the slice instructions, then
**re-aligned on 2026-12-29 against the producer's in-progress code** — the
sykli child's `src/pr.rs` (`StatusPr::to_json`, `status_document`) in
`_worktrees/wp13-sykli`, branch `wp13-s-review-pr` — which was **uncommitted**
at re-alignment time (no spec in `docs/contracts/`, no commits on the
branch yet). The commit ids, receipt id and timestamp are example values.

## Alignment status against the producer's code (uncommitted at the time)

Confirmed against `StatusPr::to_json` / `status_document` in the sykli
child's `src/pr.rs`:

- Field names and nesting: `schema`, `pr`, `head`, `base`, `head_tree`,
  `review{state,level,findings{blocking,look},note_tree,at,overruled}`,
  `gate{state,receipt}`, `ci{state}`, `missing[]`, `warnings[]` — every
  field present, `null` where nothing is recorded ("a missing piece is
  null, never guessed and never zero").
- `schema` is exactly `"sykli-status-pr.v1"`.
- `review.state` words the producer emits: `unknown`, `unreviewed`,
  `unreadable`, `stale`, `no-evidence`, `fresh`. The consumer maps
  `no-evidence` (a kept review whose reviewer evidence is unproven) to
  **unreadable** — a verdict is never displayed from it.
- `review.level` ∈ `fine|look|blocking|null`, displayed **only** from a
  `fresh` review; a fresh review without a valid level reads as
  `unreadable` (sykli-review.v1 rule 1: a parse failure is unreadable,
  never fine).
- `gate.state` ∈ `proven|unproven|unknown`; `ci.state` ∈
  `green|failing|pending|unknown` (the producer validates exactly these
  sets); words outside them read as `unknown` for that part.
- `missing` tokens ∈ `owner-word|re-review|gate|ci` (the producer's
  `MISSING_ORDER`); `owner-word` renders as "owner word to merge".
- Exit codes: 0 when the document is emitted (unfinished work is listed in
  `missing`), non-zero (2) when the PR cannot be resolved at all — the
  consumer reads any non-zero exit as unknown.
- Fields the producer emits that the consumer deliberately ignores:
  `review.overruled`, `review.note_tree`, `review.at`, `base`, `head_tree`,
  and the top-level `warnings` (the consumer renders its own said reasons).

Still assumed (not yet confirmed against a committed spec):

- `pr` is present and equals the PR number asked for; a record for another
  PR (or naming none) is unreadable. (The producer always emits it; the
  consumer's strictness here is its own fail-closed choice.)
- An absent `missing` key reads as empty; a present non-array or
  non-string entry makes the whole record unreadable.
- `head` is rendered short (7 chars) beside the review verdict only where
  it is a hex OID.
- Findings counts are displayed only when they are JSON numbers.

## Re-alignment duty

Before this slice lands together with the sykli slice, re-check the
consumer (`src/pr.rs`, `record_from`) and this fixture against the
**committed** spec/fixture on the sykli child's branch (`docs/contracts/`
there, branch `wp13-s-review-pr`). If no committed spec exists at handover,
the handover says so explicitly.
