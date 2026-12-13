# satz contracts

What satz 1.0 promises to keep, and what it keeps free to change. The promise is short on
purpose: it covers what an estate, a script or another program relies on, in three tiers.
The rule that decides a version number follows from it (ADR 0116): a change that breaks
the first tier is a major version, a change in the second tier is at most a minor, the
third tier changes in any release.

Everyone stays on the current version, before 1.0 and after it. A release is the
migration: a change that needs an edit ships with that edit described under Breaking
changes in [the changelog](../presets/CHANGELOG.md), with no deprecation period. What 1.0
adds is that the version number says how much work an upgrade brings.

## Tier 1 — kept until 2.0

An estate that transpiles and plans with 1.x keeps doing both, with the same plan, on
every later 1.x. A program that calls satz keeps working.

| What | The promise |
|---|---|
| **The language** ([language](language.md)) | Every statement, keyword and rule of resolution — `use`, `params`, `entries`, `each`, `when`, `export`, `question`, `claim` and the rest — keeps its meaning. A new statement or keyword may come; an existing one is not removed, renamed or changed in meaning. |
| **The plan an estate makes** | The same estate, the same library and the same provider version plan the same resources with the same values. The HCL code may be laid out differently (tier 3). |
| **Commands and their documented flags** ([README](../README.md#cli-usage)) | Every command and flag in the README's command table keeps its name and meaning. A new command or flag may come. |
| **Exit codes** | 0 for success; non-zero when the command refused, failed, or found something that needs a person — the meaning each command's documentation gives it. |
| **Files satz reads that a person writes** | `config.toml` and its keys; the estate file; a pack; `origin.toml` of fetched packs. |
| **MCP tool names and arguments** ([mcp](mcp.md)) | Every tool keeps its name, its arguments and the capability it needs. |
| **Interface exports** | The names a library pack exports into `interfaces/outgoing/` — what a workload estate reads, the delegation's `infrastructure_project_id`, `estate_account`, `state_bucket` and the others — keep their names and meaning. |

## Tier 2 — kept, changed in a minor with a changelog entry

These change when the work needs them, never silently: the release is a minor, and the
changelog says what changed and what to do.

| What | How it may change |
|---|---|
| **The library's packs** ([library](../presets/README.md)) | What a pack writes, its params and its questions change with the pack's own version and a changelog row. An estate never takes such a change unasked: `merge-presets` forks a pack the estate uses (ADR 0115), and adoption is the operator's step. A param renamed or removed is refused by its old name, naming the new one. |
| **Machine-readable output** — `--format json`, the MCP answers | Fields are added freely. A field is renamed, removed or changed in meaning only in a minor, with a changelog entry. A reader ignores fields it does not know. |
| **What a check refuses** | A new refusal — something satz let through and now stops — is a minor with a Breaking changes entry saying how to find and fix it. A refusal that guards a plan from being wrong may come in any release. |
| **Provider versions and schemas** | The supported provider version moves in a minor; the plan an estate makes may then change as the provider's own defaults change, and the changelog says so. |

## Tier 3 — free to change

No promise; any release may change these.

- The wording of messages, help texts and human-readable reports, and the order of their
  lines. A script reads `--format json` or the exit code, not the text.
- The layout of the HCL code in `hcl/`: file split, order, formatting, comments, the
  names of internal locals — as long as the plan is the same.
- Files satz writes for itself: the adoption deltas `X.diff.satz`, `pack-graph.json`, the
  generated `presets/docs/`, caches.
- The Rust code, `satz-core` included: it is not a library for others. satz-studio builds
  on it and moves with satz in lock-step (its lowest supported satz version).
- Experimental parts a document marks as such.

## What is not promised

- **That an upgrade needs no work at all** across a minor: tier 2 changes bring work, and
  the changelog names it.
- **Old releases.** Only the current version is supported; `prune-releases.yml` keeps the
  five newest.
- **What Google changes.** A provider, an API or an organization policy that changes
  under satz is followed by a release, in the tier the change falls into.
