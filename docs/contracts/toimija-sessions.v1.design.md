# Design: `toimija-sessions.v1` — the `sessions --json` version/negotiation path

> **Status:** DESIGN ONLY, 28 December 2026 (WP-12-T companion; contract register E-11, edge
> index rows 5-7, open question OQ-5, with the owner's answer). **No producer output changes
> in this change**: `toimija sessions --json` still emits the unversioned document described
> below. Landing any part of this design — the opt-in, the default switch, any shape change —
> is a separate decision requiring the owner's explicit D-15 word. Per D-10: register before
> moving; dual-read during negotiation; no silent relocation or legacy removal.

## 1. Today (verified 2026-12-28 against `src/sessions.rs` and `src/cli.rs` `run_sessions`)

`toimija sessions --json` (and `--outside-repos`) prints `SessionsReport` as pretty JSON and
exits **0** when the report is whole, **4** when partial. The document is **unversioned** — no
`schema` field:

| Field | Type | Meaning |
| --- | --- | --- |
| `sessions` | array | the sessions in this worktree, each its marker flattened plus `liveness` (`active`/`stale`), `pid_check` (`alive`/`dead`/`unknown`) and `work`? |
| `warnings` | array | `{ "severity": "info" \| "warning", "message" }` — descriptive, never prescriptive |
| `coverage` | object | `{ "status": "available" \| "degraded" \| "failed", "reason"?, "source" }` — coverage of the marker scan itself |
| `finished_worktrees` | array \| absent | other worktrees whose work is done here |
| `elsewhere` | array \| absent | sessions of the clone's other worktrees and of outside sessions naming it in scope, each with `found` (`worktree`/`scope`) |

Consumers verified in code parse fields directly with **no schema check**: **ohjaa**
(`src/scan.rs:324` `sessions --json`, `:336` `--outside-repos`; its test payload at
`:425-427` has no `schema` key; it keeps stale sessions of older toimija versions),
**vessa** (`src/cockpit.rs:75-79` per repo; reads `coverage.status`, `warnings`, `sessions`,
`elsewhere`, `liveness`, `agent[0]`, `id`, `work` at `:240-273`), **leon**
(`src/ui/live.rs:351-355` per repo plus `--outside-repos`; accepts exit 0 or 4). This is the
D-10 gap the ratification names: **unversioned public contracts let consumers drift
silently.** A related file edge stays out of scope here: vessa's hook reads the session
marker `.toimija/sessions/<id>/session.json`, likewise unversioned (register E-11).

## 2. The decision (owner's answer to OQ-5)

1. **Name and field.** The versioned document is `toimija-sessions.v1`, carried in a new
   top-level `"schema"` field: `"schema": "toimija-sessions.v1"`.
2. **No shape change in v1.** The v1 document is today's unversioned document **plus the
   `schema` field only**. No field is added, removed, renamed or retyped. Any shape change
   later is a `toimija-sessions.v2` with its own negotiation under this same path.
3. **Consumers dual-read.** ohjaa, vessa and leon each accept **both** the unversioned
   document and `toimija-sessions.v1`. Read order: check `schema` first — absent means the
   legacy unversioned document (today's parse, unchanged); `"toimija-sessions.v1"` means the
   v1 parse; **any other value is a said gap, never a silent misparse** (fail closed, ARC-007:
   no silent downgrade or empty report). Exit-code handling (0 whole / 4 partial) is
   unchanged.
4. **Producer emits v1 default-off first.** Toimija gains an opt-in (mechanism to be confirmed
   at landing — an env var mirroring sykli's shadow pattern E-04, e.g.
   `TOIMIJA_SESSIONS_V1=1`, is the proposed default) that emits the v1 document while the
   **default stays the unversioned document, byte-identical to today**.
5. **Default only after all consumers pass.** The producer default switches to v1 only after
   **all three consumers** (ohjaa, vessa, leon) have landed dual-read and passed against real
   v1 output, and only by a separate owner decision (D-15).
6. **No shape change until then.** Until the default switch, nothing about the default
   document changes; and v1 itself never changes shape — only a v2 may.

## 3. Rollout order (producer-first vectors, dual-read during negotiation)

1. **Consumers first.** ohjaa, vessa and leon each land dual-read with tests pinning three
   cases: unversioned accepted (legacy), `toimija-sessions.v1` accepted, unknown `schema`
   said as a gap. (Companion scope: WP-12-O / WP-12-V / WP-12-L.)
2. **Producer opt-in.** Toimija lands the default-off v1 emission plus a golden fixture
   `toimija-sessions.v1.fixture.json` and a reader test, so the wire shape is pinned before
   any consumer relies on it.
3. **Verification.** With the opt-in on, each consumer is verified end-to-end against real v1
   output; the default remains unversioned throughout.
4. **Default switch.** A separate owner decision (D-15) flips the default to v1 once all
   three consumers pass.
5. **Legacy removal.** Dropping unversioned emission is a separate, later decision; no silent
   legacy removal (issue-map WP-12 migration rule).

## 4. What this design does not change

- Exit codes: 0 whole, 4 partial (leon relies on accepting both).
- Field semantics, the marker file shape, `--outside-repos` behavior, and the text render.
- Any other contract in `docs/contracts/`.

## 5. Open points for the owner at landing

- The opt-in mechanism's name and shape (env var proposed; a `--schema` flag is the
  alternative).
- Whether the session marker file (`session.json`) gets its own schema in the same pass or a
  later one (vessa's hook reads it; register E-11).
- Confirmation of the consumer dual-read order with the ohjaa, vessa and leon owners.
