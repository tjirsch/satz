# 0117 — a delegation's project id is drawn once and stated in its entry

- **Status:** accepted
- **Date:** 2026-12-16

## Context

`presets/delegation.satz` named each delegation's infrastructure project
`<customer_shortname>-deploy-<name>` and its estate account `svc-deploy-<name>`. Both ids are
limited to 30 characters, so a delegation's name was left 19 characters by the account and
22 minus the short name by the project. The short name and the fixed middle part are there to keep the
id unique across all of Google Cloud, and that costs half of the id.

A project id cannot be changed once the project exists, and satz derives every name again on
every transpile. Whatever replaces the derived id therefore has to give the same value on
every run, also on another machine and after a release changes the preset.

## Options

1. **A random code drawn once and written into the entry** —
   `infrastructure_project_id = "d<four random letters and digits>-<name>"`, drawn by
   `satz add-entry` and written into the estate file. Visible and reviewable, and stable
   because it is text. After a clash with someone else's project, the code is changed by
   hand before the project exists. The cost is a generic addition to `entries`: a field the
   writer generates.
2. **A hash computed at transpile time** from the organization id and the name. Nothing is
   stored, but the id cannot be read in the estate. A clash with a foreign project cannot be
   resolved without adding a stored field after all, and the language would need a hash
   function.
3. **An OpenTofu `random_id` resource.** The value exists only in state, but an interface
   publishes the project id as a literal, and the workload estate's provider block reads it
   before any state exists.
4. **Keep the derived id and shorten its parts** (`<shortname>-d-<name>`). This saves 6
   characters and still ties every id to the short name.

## Decision

Option 1.

- `entries` takes `generated = { <field> = "<template>" }`. A template reads `{each.<field>}`
  of the same entry and `{random<N>}`, which stands for N characters of `a`–`z` and `0`–`9`.
  Only the entry writer (`satz add-entry`, `satz_add_entry`) fills a generated field. A
  transpile never generates one: an entry without it is refused, naming the template. A
  generated field has no default, so a value that has been drawn cannot change silently.
- The code is **4 characters** (36⁴ ≈ 1.7 million codes per name), so clashes stay unlikely
  even for common names like `data`. With 3 characters there would be about 47,000 codes per
  name. `d` comes first because a project id starts with a letter. The name is limited to 24
  characters.
- The estate account is **`svc-estate`** in every delegation's project (field
  `estate_account_id`, default `svc-estate`). An account id only has to be unique within its
  project, and each delegation has a project of its own.
- **Existing delegations state their ids** (`infrastructure_project_id = "<shortname>-deploy-<name>"`,
  `estate_account_id = "svc-deploy-<name>"`), so their plan does not move. That is a one-time
  edit, listed under Breaking changes. It is the same single rule with explicit values, not a
  second naming scheme kept beside the new one.

## Consequences

- `delegation` 3.0 is a breaking change: a minor release, and every existing entry needs
  the edit.
- An entry written by hand needs an id. The refusal shows the template.
- The customer is no longer visible in the id. The project still stands in the customer's
  infrastructure folder and organization.
- `satz interfaces` reports `generated` beside `defaults`, so satz-studio can show the field
  as "generated when left empty".
