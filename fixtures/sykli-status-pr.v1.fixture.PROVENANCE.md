# Provenance: `sykli-status-pr.v1.fixture.json`

**This fixture is a copy of the producer's own golden capture**, copied on
2026-12-29 from the sykli child's worktree (`_worktrees/wp13-sykli`, branch
`wp13-s-review-pr`, `fixtures/sykli-status-pr.v1.fixture.json`) — the capture
of `sykli status --pr 332 --json` from their hermetic world (a bare origin, a
fake `gh`, a fake reviewer), described by their spec
`docs/contracts/sykli-status-pr.v1.md`.

History: the consumer was first built against the *proposed* shape in the
slice instructions (no producer existed), with an authored fixture; it was
then re-aligned against the producer's in-progress `src/pr.rs`, and the
authored fixture was replaced by a copy of the real capture (producer commit
`2afd19e`). The producer's review round 2 (`edae019`) regenerated the capture
(new head/base/receipt/at values, same shape) and added the `--remote NAME`
pin to the emitter; this copy was re-copied from `edae019`.

Re-alignment at this slice's handover, against the producer's branch HEAD
(`e3c9d2c`, including their review round 3, `49db0e8`): the fixture is still
byte-identical (re-verified with `diff`); the emitter's CLI is unchanged
(`sykli status --pr N --json [--remote NAME]`); the word sets are unchanged;
and the round-3 tightenings are fail-closed on this consumer — a remote whose
URL is not a recognized GitHub form is now refused with exit 2 and no
document, which this consumer reads as unknown (any non-zero exit), and
`findings: null` when no note reads is displayed as no counts (counts are
shown only when they are JSON numbers).

Re-verified again after the consumer merged origin/main (CL-02-T, PR #334),
against the producer's then-HEAD `fa92358` (their review rounds 4–6): the
fixture is still byte-identical (`diff` re-run), the emitter CLI and word sets
are unchanged, and the rounds 4–6 spec edits are producer-internal semantics
only (which receipt decides the gate verdict; CI `total_count` accounting) —
this consumer displays the record's words as emitted and stays fail-closed.
The producer noted one further round (removing the CI job) may still move
their branch; the `status --pr` document shape this consumer reads is not
affected by that job.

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
- The `missing` list must be present and an array of strings — the spec
  keeps every field present, so an absent or malformed list makes the record
  unreadable, never "nothing missing" (review round 1, blocking).
- `head` is rendered short (7 chars) beside the review verdict only where it
  is a hex OID.
- Findings counts are displayed only when they are JSON numbers.
- A review `level` is displayed only from a `fresh` review — stricter than
  the spec's rule 1, and consistent with toimija's graph vocabulary, where a
  stale review shows no level.

Consumer-side read scope (review rounds 1–12):

- `gh` is asked only where a `[remote "..."]` section's url has host exactly
  github.com with a parseable owner/repository; a submodule or `insteadOf`
  url, a local path containing the text `github.com`, or a lookalike host
  does not trigger the read.
- The scope is the remote the branch tracks (`branch.<name>.remote`), else
  origin, else the first remote — the resolution gh itself makes — so a
  multi-remote clone is never verified against the wrong remote. A scope
  remote observed not to be GitHub is silent absence.
- Only PRs whose head repository matches that remote are displayed — a
  fork's PR with the same branch name is silent absence; a listed PR whose
  head repository gh did not name is unknown, never displayed. The read
  passes `--limit 100` so the filter cannot miss a match beyond gh's
  default 30, and `--repo github.com/<owner>/<repo>` — the `[HOST/]OWNER/REPO`
  form — so a different gh default repository cannot silently hide the
  tracked repository's open PR (review round 3, blocking) and a configured
  `GH_HOST` (a GitHub Enterprise host) cannot receive the lookup meant for
  github.com (review round 4, blocking).
- A config that cannot be read, or a GitHub remote whose url names no
  owner/repository, says unknown WITHOUT asking `gh`: a read whose scope
  cannot be verified is not made, and absence is not assumed either. Raw
  remote urls AND configured remote values (`branch.<name>.remote` can
  itself be a url with credentials) are never echoed into diagnostics —
  they can carry embedded credentials (review round 3, blocking).
- An all-numeric owner (`https://github.com/12345/repo.git`,
  `git@github.com:12345/repo.git`) is parsed as an owner, never mistaken
  for a port; only URL-form urls with an explicit `:port` separator have
  the port stripped (review round 3, look).
- The `sykli status --pr N --json` read is pinned to the same remote by
  name with `--remote <name>` (the producer's flag, added in their review
  round 2, `edae019`), so sykli cannot resolve the PR number in a different
  default repository and display another repository's review, gate and CI
  against this PR (review round 4, blocking). A sykli that does not know
  `--pr` or `--remote` fails the read, which reads as unknown — fail-closed.
- The config files are read in git's own order — common config, worktree
  config, then `config.worktree` where `extensions.worktreeConfig` is set,
  later files overriding earlier ones for the same key (review round 8,
  blocking: ignoring `config.worktree` could scope the lookup to the wrong
  repository). ANY config file that cannot be read makes the scope
  unverifiable: unknown WITHOUT asking `gh`, even beside a readable GitHub
  remote (review round 8, blocking).
- The packet record always serializes `missing`, empty included, so a
  confirmed nothing-missing stays distinguishable from an incomplete record
  downstream (review round 8, blocking).
- Git config syntax is read as git reads it (review round 9, blocking):
  `remote.<name>.url` is multi-valued and git fetches from the FIRST url,
  so the first value wins (a later url line must not move the scope);
  `branch.<name>.remote` is single-valued, so a later file overrides;
  inline comments (`worktreeConfig = true # enabled`), bare keys (a bare
  `worktreeConfig` is boolean true) and quoted values are all honored, and
  comment lines add no settings. Round 10 extends this: section headers may
  carry trailing comments (`[extensions] # note`), and quoted value segments
  concatenate with unquoted parts (`"…/widget"-private.git` is one value),
  with leading/trailing whitespace outside quotes discarded. Round 11:
  section keywords are matched case-insensitively as git does
  (`[Branch "work"]`), and an `[include]`/`[includeIf]` section makes the
  scope unverifiable — unknown WITHOUT asking `gh`, because git reads the
  included file and this read does not follow includes (flagged for the
  owner: repos using includes get `PR state: unknown` rather than a block).
  Round 12: any whitespace (a tab included) separates a section keyword
  from its quoted name, so a tab-separated header parses the same and
  cannot bypass the include guarantee or mis-select a remote.

## Note for the main agent

The producer's spec names its consumers as "`toimija` (graph, pending)" —
this slice wires `enter` and the side pane per its own instructions; wiring
`graph`/`pending` too is a follow-up decision for the owner.
