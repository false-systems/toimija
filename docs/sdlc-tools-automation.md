# SDLC tools automation: making System 2 run the loop

**Status:** Design record. Proposal — not a decision, not a contract, not a plan.
**Date:** 15 December 2026.
**Scope:** System 2 — the private SDLC tools `toimija`, `sykli`, `ohjaa`, `vessa`.

**Supersession note — 21 December 2026.** [False Brain PR #50](https://github.com/false-systems/false-brain/pull/50)
proposes a derived Occurrence evidence layer beside the authoritative state below.
The statements in sections 3 and 7 that there is no event stream or there are no
events are superseded by the existing local `sdlc.v1` Occurrences and this
[canonical contract](../vendor/sdlc.v1/sdlc.v1.md). The pending/trigger design
remains a proposal: Occurrences are derived evidence, not authoritative state,
permission, or a conductor.

## 1. Goal and non-goals

**Goal:** the loop — orient → work → verify → learn → account → handoff — happens
without a human remembering to run each tool.

**Non-goals (load-bearing boundaries):**

- No daemon, no server, no background service.
- No dispatch, coordination, or tool that decides. Each tool keeps its one job.
- The person still accepts knowledge (`ohjaa`) and approves landings (`sykli`).
- Automation only **surfaces, reminds, and chains**. It never decides.

## 2. Current state

Four tools, each the authority over its own state, each read through its CLI:

| Tool | State it owns | Location |
|---|---|---|
| toimija | session markers, handovers, intent | `.toimija/`, `.toimija/` in the git dir |
| sykli | receipts | `.sykli/receipts/` |
| ohjaa | knowledge, proposals | `~/.config/ohjaa/`, per-repo `## Lessons` |
| vessa | shared traces | `refs/vessa/traces/` |

Already in place:

- They cross-read as CLIs (`vessa` → `sykli status`, `ohjaa review --list`;
  `ohjaa` → `toimija`; `side` → all four).
- Two real trigger points exist: **git hooks** (sykli pre-commit/pre-push, vessa
  prepare-commit-msg) and **the launch prompt** (`toimija run`).
- `side` already polls git + sykli + vessa + ohjaa every 20s–3min. **The
  aggregation already exists; it is not queryable.**

## 3. The design: two layers

```
                 TRIGGERS   git hooks · launch prompt · shell cd   (compose, never decide)
                                    │  invoke CLIs
                 SURFACE    `toimija pending`  (read-only aggregation; reports, never decides)
                             │ reads --json    │ reads --json
                  ohjaa proposals             sykli receipts · vessa traces
                             │                 │
                             └── toimija: open handovers, live sibling sessions
```

One read-only command (`toimija pending`) and one trigger surface (hooks + prompt).
No new binary, no new event stream, no new daemon.

## 4. Decisions

**D1 — the pending view lives in `toimija`.** A new `toimija pending` command.
Within toimija's job — "reports facts and refuses to decide" — and `side`
already aggregates all four. The alternative is a fifth binary, which costs an
install and a fifth "job" for no gain. Accepted trade-off: toimija's scope grows
from "where the work stands (in a repo)" to "what is pending (across the
workshop)", staying strictly read-only.

**D2 — the conductor is a trigger surface, not a tool.** The "conductor" is a
small set of hook scripts plus a launch-prompt snippet that chain the existing
CLIs. A conductor *tool* would be coordination/dispatch — the capability sykli
removed and ohjaa forbids. Hooks already compose tools today; extending them to
ohjaa and toimija keeps one-job-per-tool intact. The hooks are installed by
`toimija hook install`.

**D3 — the integration contract is "pending items as --json".** Each tool
exposes a minimal machine-readable query surface (`sessions --json`,
`sykli status --json`, vessa `--json`); `toimija pending` reads `--json` and
never parses another tool's internals. Where a tool lacks the flag (ohjaa's
proposal list, toimija's open handovers), add a small `--json` flag — a MINOR
change under the family's own versioning rules.

## 5. The pending model

What counts as "waiting on a human":

| Source | Pending item |
|---|---|
| ohjaa | proposals not yet accepted / rejected / retired |
| sykli | receipts whose tree no longer matches HEAD; `land` items awaiting `sykli approve` |
| vessa | sessions recorded but not yet shared |
| toimija | open handovers; live sibling sessions on the same work |

## 6. Trigger mapping

| Gap | Trigger |
|---|---|
| Entering a repo | post-checkout hook + shell `cd` hook: `toimija enter` + `ohjaa check` + `toimija pending` |
| Finishing work | pre-push hook (non-blocking): warn "no handover / no lesson / traces unshared"; sykli stays the *only* blocking gate |
| Launch prompt | `toimija run` already carries the packet; append the pending view as a "before you start" block |
| Periodic | `side` already polls; promote the pending view into what `side` surfaces |

## 7. Why not the alternatives

**Not conduit.** Conduit is event-push + a pre-declared workflow + a server, and
it *decides* (breaches a run). System 2 needs state-read + no declaration +
report. Same intent (flag absence), opposite mechanism — and a server is the
one thing the boundaries exclude.

**Not broadening sykli's graph.** sykli proves the *tree* (content-addressed
receipt); `toimija pending` reports the *process*. A "handover present?" task
is not a property of the tree, so it cannot be content-addressed — broadening
would either weaken the receipt ("proof sometimes kept") or add a second-class
node kind. The broad graph is coordination, a capability sykli already removed
("does not return without a named user and a written condition").

**Not CDEvents.** System 2 has no events — only state and triggers. CDEvents is
an envelope for events that do not exist here.

**The composition is the boundary.** "Done" is the AND of two narrow tools,
composed in a hook, not grown into either:

> done = `sykli` receipt green **AND** `toimija pending` empty

## 8. Sequencing

1. `toimija pending` — the surfacing; the one command everything else calls.
2. Pre-push loop-closure warnings — closes learn/handoff/account the way sykli's
   pre-push closes verification.
3. Entering-repo trigger (post-checkout + shell profile).
4. Launch-prompt block.
5. Cross-repo lesson propagation — last; it nudges ohjaa's "messaging no"
   boundary and needs its own design.

## 9. Open questions

- The exact shape of the `--json` pending contract (fields, nesting, exit codes).
- Cross-repo lesson propagation (deferred to its own design record).
