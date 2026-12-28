# Contract: `toimija-identity.v1`

> **Status:** spec + golden fixture, 28 December 2026 (WP-12-T companion; contract register
> E-08, edge index row 5). Emitter: `toimija enter --identity --json`. Consumer: `ohjaa`
> (`src/perimeter.rs`), which asks only what the repository says it is. Both sides should test
> against [the fixture](../../fixtures/toimija-identity.v1.fixture.json); this spec does not
> install their CI.

The document `toimija enter --identity` answers: **what does this repository say it is?** It
is read from `.toimija/repo.yaml` alone — one `git` process finds the repository root and no
Git state is collected, so a tool that asks only this pays for no Git state. A broken
`repo.yaml` fails here as it fails the packet. The fixture captures a demo repository; it is a
wire example, not a claim about any later repository.

## Top-level fields

| Field | Type | Meaning |
| --- | --- | --- |
| `schema` | string | always `toimija-identity.v1` |
| `repo` | object | the repository's self-description, below |

## `repo`

| Field | Type | Meaning |
| --- | --- | --- |
| `name` | string | the declared name, else the repository folder's name |
| `role` | string \| null | what the repository is, in its own words; `null` when none is declared |
| `not_roles` | array of strings | what the repository explicitly is not (the `not:` list of `repo.yaml`) |
| `important_docs` | array of strings | the docs named as first reads, as declared (`README.md` when none are) |
| `boundaries` | array of strings | the declared boundaries |

## Rules a consumer relies on

1. The identity is the repository's own declaration, checked by nothing. A consumer treats it
   as advisory, never as an ownership or permission decision.
2. Any failure degrades to an unknown role, never a guess (ohjaa `src/perimeter.rs:36-40`).
3. An identity with no role is still an identity (ohjaa `src/perimeter.rs:285-286` test).
4. A missing piece is `null` or empty, never guessed and never zero.
