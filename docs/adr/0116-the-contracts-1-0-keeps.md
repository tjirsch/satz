# 0116 — the contracts 1.0 keeps, in three tiers

- **Status:** accepted
- **Date:** 2026-12-14

## Context

1.0 promises that an upgrade within 1.x brings no estate work unless the version says so.
That promise needs a list of what it covers; without one, every change after 1.0 is a
debate about whether it breaks something. ADR 0010 makes a release a minor when the same
estate or input needs an edit, is refused, or plans differently — a rule for before 1.0.

The surfaces differ in who relies on them and how often they must move. The language,
the commands and the MCP tools are read by estates, scripts and programs; the library's
packs change whenever Google or a control changes; the text of a message changes with
every improvement of its wording.

## Options

1. **A strict contract per surface** — every command, flag, JSON field, pack param and
   export listed, each with its own compatibility rule. Costs a long document that has to
   be kept current with every release, and freezes the library, which has to follow
   Google.
2. **Three tiers, one rule each** — what is kept until 2.0, what changes in a minor with a
   changelog entry, what is free. The existing documents (language reference, README
   command table, MCP page) stay the lists; the contracts page says which tier each is
   in. Costs: an edge case is decided by the tier's sentence, not a line of its own.
3. **No contract**, only the version rule. Costs: nothing says what a major protects.

## Decision

Option 2, written as `docs/contracts.md`:

- **Tier 1, kept until 2.0:** the language, the plan an estate makes, commands and
  documented flags, exit codes, the files a person writes (`config.toml`, estate, pack,
  `origin.toml`), MCP tool names and arguments, the library's interface exports.
- **Tier 2, a minor with a changelog entry:** the library's packs (by their own versions,
  and `merge-presets` never takes a change unasked), machine-readable output (fields
  added freely, others changed only in a minor), a new refusal, the provider version.
- **Tier 3, free:** message wording, HCL code layout with the same plan, files satz
  writes for itself, the Rust code including `satz-core`.

From 1.0 a tier-1 break is a major version; ADR 0010's rule then applies to tier 2. The
ADR that supersedes 0010 at the release says so.

## Consequences

- A pull request that touches a tier-1 surface says so; a tier-1 break before 1.0 stays
  a minor (ADR 0010).
- satz-studio relies on `satz-core` and the MCP answers; it pins its lowest satz version,
  so tier 2 and 3 changes reach it in lock-step.
- The library may keep following Google after 1.0 without a major.
