# 0114 — an unanswered question the transpile reads refuses it

- **Status:** accepted
- **Date:** 2026-12-10
- **Amends:** [0106](0106-none-declares-a-param-without-a-value.md) (what the plain transpile does with a `none` param a question asks)

## Context

ADR 0106 let a param every file declares `none` stand without a value. A read of one stops
the transpile, naming its declarations — unless a question that applies asks it. Then the
plain transpile read it as the empty value, `""` where it is the whole value, so an estate
transpiled while it was being answered; only `transpile --apply` and `bootstrap` refused
the open question.

The empty value went where a value nobody gave should never go:

- A list's pattern judged it and refused with a message about the value, not the question:
  a delegation whose `estate_account_user_group` reads an open group address failed with
  the `delegations` pattern error on `""`.
- Nothing judged it, and the HCL code carried it: `packs/project-budget.satz` with
  `budget_amount` and `budget_currency` open wrote `units = ""` and `currency_code = ""`
  without a message.
- A param without a question gave the clear "has no value — bind it" refusal; the same
  param with a question, which is the better-described case, gave the worse message.

The earlier finding that writing NOTHING for such a param broke a billing account's scope
attribute was about a transpile that writes the HCL code; it does not hold for one that
stops before it writes anything.

## Options

1. **Keep `""`.** The estate transpiles while it is answered, and satz-studio's check on
   every reload is clean. Costs the two failures above: a misleading refusal, or HCL code
   with an empty amount that only Google refuses, at apply.
2. **Warn and read `""`.** The message names the question, but the transpile still writes
   the empty value and every later check still judges it; the warning arrives beside the
   misleading error, or beside HCL code that will fail.
3. **Refuse.** One error per question that applies, asks a param no file gives a value,
   and whose param the transpile reads — at the question, naming the param, its prompt and
   how to answer it (`satz interview`, satz-studio's Decisions view, `params { }`). It
   runs after the transpile's walk and before any check that judges the value: the walk
   records each such read, reads on with the empty value, and the refusal replaces
   whatever the walk said after it. Costs: a fresh estate does not transpile until it is
   interviewed, and every command that transpiles to judge something else must say
   whether it judges the answers too.

## Decision

Option 3. Which questions refuse is the `blocking` of `satz questions` for a param with no
value — a question that applies, not answered by the estate, its param `none` in every
file — so the report, the interview and the transpile name the same ones. A question whose
pack gives a default, `""` with `empty = "…"` among them, is not one; nor is a question
nothing reads. "Read" is ADR 0106's: in a resource, a param's default, an export, an
action, a suppression, a `when`, an `each`, a gate.

The questions walk (`satz questions`, `satz interview`, `satz_interview`) reads no
transpile and keeps reading such a param as the empty value: that state is what it
reports.

Two kinds of caller leave the questions open (`LeftOpen` in `crates/satz-core/src/pipeline.rs`,
`ToolConfig::left_open`):

- **A transpile that judges something else** — an edit that proves itself (`add-preset`,
  `remove-preset`, `add-entry`, `set-entry`, `remove-entry`, `copy-interfaces`), the estate
  `review-preset` builds around a pack, `merge-presets`' comparison of two transpiles —
  reads every open question as the empty value: a pack switched on brings questions the
  interview asks next, and refusing the switch for them would leave no order in which an
  estate can be built.
- **A program's check of its own edit** — satz-studio's check after a write, through
  `satz_transpile_check { leave_questions_open: true }` or `satz transpile --check
  --leave-questions-open` (added 2026-12-14): an answer written in the Decisions view
  leaves the next questions open, and refusing the write for them would roll every answer
  back.
- **A command that answers the question itself** — `bootstrap --greenfield`, which writes
  `customer_organization_id` once the organization exists — leaves that one open.

Everything else refuses: `transpile` with or without `--check`, `--plan` and `--apply`,
the language server (a marker at each question), the MCP tools, `check-request`,
`bootstrap` (its `--dry-run` warns with the refusal), the compliance commands.

## Consequences

- `presets/CHANGELOG.md` lists the refusal under Breaking changes: an estate with such a
  question that transpiled before is refused until it is answered.
- `satz init` writes `none` for what it cannot derive, so its next step is `satz
  interview`, then `satz bootstrap --dry-run`.
- satz-studio runs `satz transpile --check` on every reload: an estate with such a question
  shows one error per question, at the question, until it is answered in the Decisions view.
- `PipelineError` carries the questions (`unanswered`); every reader that shows errors at
  their lines — the CLI's layout, the language server, `satz_transpile_check` — shows each.
