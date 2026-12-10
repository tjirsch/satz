# satz interview

The interview asks the questions an estate's packs declare, one at a time, writes each
answer into the estate as it is given, and keeps the estate off the organization until
no question is open.

There are three ways to start an estate, and they end at the same file:

| | who answers | how |
|---|---|---|
| `satz init --customer-id … --customer-shortname … --billing-account-infra …` | whoever runs it, all at once | every answer is a flag or is derived from the sign-in; `--interview` asks for what neither gives, the customer's full name and the workload folder's name |
| `satz interview <estate> [--create]` | a person at a terminal | one question at a time, the default in brackets, Enter accepts it |
| `satz_interview` over MCP | a customer, through an agent | the agent asks in its own words, the human decides, the agent writes the param or passes it as an `answer` |

`init` takes nine of the bootstrap values as flags and writes the rest from its
defaults. The other two ask for every bootstrap value, and also ask every question a pack
adds, which `init` has no flag for.

## What a question is, and what an answer is

A pack that needs a param decided declares a `question` beside it — what to ask, why,
and what changing the answer later costs ([the language reference](language.md#614-question--what-to-ask-and-what-the-answer-costs)
has the syntax). The estate uses the pack; the questions come with it.

**An answer is a param the estate's own `params {}` binds.** To the pack's default or
to anything else. Accepting a default is an answer, and it is recorded by writing the
default into the estate — so a reader of the file can tell "decided" from "never
looked", which the fold alone cannot, because a pack default and an estate's decision
resolve to the same value there.

**A param is bound once.** Every command that writes one — `init` on a re-run, the
interview and `satz_interview`, `add-preset` and `remove-preset`, the notice `adopt
--execute --import` acknowledges, `migrate`'s deployment mode, `bootstrap`'s greenfield
write-back — replaces the binding the estate already has, where it stands: the line
keeps its indentation, its `=` column and its trailing comment. A param nothing binds
yet is appended to the block, and the block is re-aligned. A param bound twice in one
estate is refused by name, with both lines.

The states `satz questions` reports:

| state | meaning |
|---|---|
| `answered` | the estate binds the param (for a `oneof`: binds one of its options) |
| `unanswered` | it does not. The row carries the `default` the pack offers, if one is usable |
| `not-applicable` | the question's `ask_when` param is false; not asked, not counted |

and one flag: **`blocking`** — unanswered *and* no usable default. A directory customer
id, a billing account, a domain: the pack can name the question, it cannot guess the
answer. These need a typed value.

Each param question also carries its **`shape`** — `string`, `number`, `bool`, `list` or
`map` — so an answer to a question with nothing to offer still has a shape. It is the shape
of the default a file gives the param; for a param no file gives a value, the shape of
where the packs read it ([language §6.3](language.md#63-params)):
`access_approval_notification_emails` is written into `notification_emails`, a set of
strings in the provider's schema, so it is a list. Reading that needs the estate's
provider schema, and the report is refused without it. The interview reads a typed answer
in the shape: one address for a list is a list of one — from the terminal, and as one
string through `satz_interview` — and `yes` for a bool is `true`. An answer whose shape
contradicts it — the string `"true"` for a bool, a list for a string — is refused, naming
the param and the shape to use.

**A named use is asked once per use.** A pack used under a name
([language §6.9](language.md#named--one-pack-used-several-times)) asks each of its questions
for each use, under the name the estate binds: `team_a.budget_amount` and
`team_b.budget_amount` for the one question `budget_amount`. Each row carries `named`, the
use (`team_a`), and `param`, the pack's own name (`budget_amount`); a choice is
`team_a.<choice>` and its options `team_a.<option>`. The row is answered when the estate binds
`team_a.budget_amount`; its default, its `ask_when` and its shape are read inside the use.

A default is usable when it is not empty and not built from something still open.
`infra_project_name` defaults to `"{customer_shortname}-infra-001"`; with the short
name unanswered that is `-infra-001`, which is a string and not a default, so the
project name blocks — until the short name is typed, when it offers `acme-infra-001`.
Ask in the pack's order and the derived names arrive as offers.

## The gate

**Every applicable question must be answered before the estate touches an
organization.** `bootstrap` and `transpile --apply` refuse while one is open, naming
it; `bootstrap --dry-run` and `transpile --plan` warn instead about one the transpile
does not read. The gate is on the step that changes the organization.

**A blocking question the transpile reads refuses the transpile.** A param every file
declares `none`, asked by a question that applies and bound by nothing, has no value; a
transpile that reads it — `transpile`, `--check`, the language server, the MCP tools,
satz-studio's check on every reload — stops with one error per such question, at the
question, before any list's pattern or resource is checked against it
([language §6.3](language.md#63-params)):

```
error    front-end  packs/project-budget.satz:57  budget_amount
    question `budget_amount` is not answered: "The monthly budget of the project, in whole units of the currency" — the transpile reads it (packs/project-budget.satz:123) and no file gives it a value. `satz interview acme.satz` asks it, so does satz-studio's Decisions view; or bind it in the estate's `params { … }`
```

A question whose pack gives a default — `""` with `empty = "…"` among them — is not
blocking and refuses nothing, and neither does one nothing reads. `satz questions` and the
interview read no transpile, so they list and ask these on an estate that does not
transpile yet; `satz init` writes `none` for what it cannot derive, so a fresh estate is
interviewed before it transpiles. An edit that proves itself by a transpile —
`add-preset`, `add-entry` and their kin — judges the edit and reads an open question as the
empty value.

```
bootstrap refused: 3 question(s) unanswered — customer_id (needs a value),
billing_account_infra (needs a value), default_region. Every question must be
answered before the estate touches an organization. `satz questions C0example.satz
--unanswered --format text --out -` lists them with their defaults; write the answer (or the default) into
the estate's params.
```

Each named use's questions count on their own: an open `team_b.budget_amount` is named so,
and answered by binding it.

`summary.complete` in the JSON report is the same boolean. Bare `satz plan` and
`satz apply` are not gated: they run the tool in `hcl_dir` and know no estate.

**A pack's notice is the second gate.** A pack can name one command to run once it is
switched on — the CIS org-policy packs name `satz adopt`
([§6.15](language.md#615-notice--the-command-a-pack-asks-for-once-it-is-on)). The
interview prints it when a yes switches the pack on, `satz_interview` returns it in
`notices`, and the estate acknowledges it by binding the notice's param `true` — over
MCP, as an answer to that param. Until then the transpile warns, and `transpile --apply`
and `bootstrap` refuse while a `severity = error` notice is open.

## The path: bootstrap params, then the map, then the packs

An interview follows the estate file's order, and the skeleton is written so that
order is a path:

1. **`presets/estate-core.satz`** — the params `init` writes,
   each with its question. Eight have no possible default and block until typed — the
   workload folder's name, `workload_folder_name`, among them: every organization's
   estate has a workload folder, and an empty answer is refused naming the question; the
   rest offer one, the two derived names once the short name is in. Answering
   `workload_folder_name` also writes the section that declares the folder and publishes
   it as `workload_folder` — `init` leaves it open; an estate that publishes the
   organization as `workload_folder` is refused, not rewritten, because the delegated
   resources sit under it. The pack writes
   nothing. An estate `init` wrote with its flags has every one of them answered but
   `customer_longname` and `workload_folder_name`;
   `init --interview` switches the pack on and asks the rest, and an estate written
   without `--interview` carries the line commented out — `satz interview` offers to
   switch it on, because the pack also declares the core exports every interface
   carries.
2. **`presets/estate-map.satz`** — which packs make up the estate, as questions. The
   first is the CIS baseline (`use_cis_baseline`, on by default): the estate exists
   for its thirty organization policies, and it is asked because they reach the
   organization in one apply. Then the security-group model (S1, S2 with a
   separate network-admins group, or the customer's own groups, for which satz creates
   and grants nothing) as a `question oneof`, and one boolean per optional
   pack, each with what the pack is for and what turning it off later destroys. Four
   more are on by default — the audit-log archive, the central CIS alerts, the billing
   permissions, the essential contact. The rest are off: budget, delegated access
   (`use_delegation`) and the role for delegated budgets (`use_delegated_budgets`), SCC
   enablement and the packs that carry its findings, the security-audit account,
   Defender, Sentinel and its two log paths (which follow the Sentinel answer), the
   verification runner, the exemption tag, the billing export, the shared network, the
   project CIS alerts and the interface change notice. The map declares the choices and offers each pack with an
   `offers` entry; the estate carries one `use … when` line per choice.
3. **Every pack a choice switched on**, with its own questions: the CIS baseline's
   allowed resource locations and policy members and one switch per opt-in extension
   and per dry-run twin, the group names of the chosen model, the archive's project
   and retention, the alert mailbox, and so on. Switch a choice and the rest of the
   interview re-shapes; the report re-reads after every answer.

```satz
use "presets/estate-core.satz"
use "presets/estate-map.satz"

use "presets/cis/CIS-GCP-Foundation-4.0.satz" when use_cis_baseline
use "presets/cis/cmek.satz" when cis_cmek_required
…
use "presets/security-group-models/s1-security-groups.satz" when security_model_s1
use "presets/security-group-models/s2-security-groups.satz" when security_model_s2
use "presets/billing-account-permissions.satz" when use_billing_permissions
use "presets/monitoring/organization-audit-logsink.satz" when use_audit_logsink
use "presets/monitoring/organization-cis-log-alerts-central.satz" when use_central_alerts
…
use "presets/scc/scc-findings-mail.satz" when use_scc_findings_mail
use "presets/integrations/microsoft-sentinel.satz" when use_sentinel
…

google_essential_contacts_contact {
  use "presets/essential-contacts-organization.satz" when use_essential_contacts
}

google_folder {
  infra_folder {
    display_name = infra_folder_name
    google_project { infra { … } }
  }
}
```

Every line stands at the top level, in the order the map offers the packs, bar a pack
that is a bare list of labeled bodies: its line is the content of the map of its type.
The folder holds the estate's own resources and takes no `use`; a pack that creates a
project names the folder it is created in with a param of its own, which `satz init`
binds for the audit archive.

Why the lines live in the estate and not in the map — and what stays hand-wired
(Defender's plan fragments, the MSP-hosted runner, the per-project alert pack) — is
[ADR 0007](adr/0007-the-map-is-a-pack-of-choices-and-the-estate-carries-the-lines.md).
The lines the skeleton writes come from `presets/pack-graph.json`, the pack graph that
ships with the presets, and a test keeps the map's params and the skeleton's lines
equal. With no graph in `presets_dir`, `--create` writes the skeleton without pack
lines and says so; `satz get-presets` then `satz merge-presets` write them.

## At the terminal: `satz interview`

```bash
satz interview new-customer.satz --create
```

The estate is named by its file inside `yaml_dir`; `satz/new-customer.satz` is refused
with `--create`, as a path that would create `satz/satz/new-customer.satz`. The run needs
`config.toml`, the library (`satz get-presets`) and the provider schema (`satz
update-schema`) in the directory.

`--create` writes the estate first when it does not exist: an empty `params {}`, the same
bootstrap resources `init` writes — the folder, the project, the state bucket, the estate
account user group and the estate account — and every pack's `use` line **commented out**, under the phase that has to
be finished before that pack can go in. Every line stands at the top level but the essential
contact's, which stands inside the map of its resource type. A pack that reads a param another
pack declares — the central alerts, Sentinel, its two log paths and the findings mail — has its
line after that pack's: a param is known from the line that declares it on, and a line above it
that reads one stops the transpile with `unknown param` once it is uncommented.

That is why a fresh estate asks eighteen questions and not fifty-seven: the bootstrap is the
scaffold alone. Bootstrap it, apply it, `satz migrate --mode cloud` so the state and the
identity move to the estate account, and only then does a pack go in — one at a time, each with its
own plan. Answering a pack's question `true` switches its line on — uncommented, or written
where the pack graph places it; `satz add-preset` does the same by the pack's gate or path. Both
refuse while a pack it needs is off, naming it, and both refuse a commented line that stands
inside a folder's or a project's body, naming the move to the top level; an answer that would
leave an estate satz refuses is refused and nothing is written; `satz merge-presets` writes the line for a pack the
library has gained since; and the transpile reports a question **this estate** has answered
`true` whose line is still commented or missing, so they never drift apart. An answer is a
binding in the estate's own `params {}`; a default in the map or in a pack is what the
library proposes, so a skeleton that has answered nothing transpiles clean at every
validation level. `satz presets` lists every pack with its answer, the library's default,
its line and what it needs.

An estate `init` wrote without `--interview` has `use "presets/estate-core.satz"`
commented out. The run says so and asks whether to switch it on: Enter, `--accept-defaults`
and an input that has ended switch it on, `n` leaves it, and the run prints what it did
either way. While the library is not in `presets/` the line stays and the run names
`satz get-presets`.

Then the interview:

```
18 open question(s): 8 have a default, 10 need a value.
Accept all defaults now and answer only those 10? [Y/n] — n goes through every question
> y
  accepted 8 default(s).

── estate_core ──
The questions every estate has to answer before the bootstrap, with the params they answer.

customer_id — The Google Workspace / Cloud Identity directory customer id (C0…)
  Every group in the estate is created under this customer. There is no changing it afterwards; a different id is a different estate.
  changing it later: recreate · blast high  ⚠ one-way
  no default — a value is needed
  > C0example
  ✓ customer_id = "C0example"
…
customer_shortname — A short name for this customer — lowercase, no spaces
  > acme
  ✓ customer_shortname = "acme"

infra_project_name — The infrastructure project id
  A project id is immutable. Changing it creates a second project and abandons the first, with the state bucket inside it.
  changing it later: recreate · blast high  ⚠ one-way
  [acme-infra-001] >
  ✓ infra_project_name = "acme-infra-001"
```

- The pack's own description opens its section — for a named use, headed by the use and the
  pack's file, `── team_a — packs/project-budget.satz ──`; a question shows its prompt, its
  `why`, and the cost of changing the answer later. A one-way door is marked.
- **Enter** accepts the default in brackets. A `oneof` lists its options numbered,
  the default marked; answer with the number. A choice that is not required also lists
  `0) none`, which binds every option `false`.
- Where a pack recommends a different answer from the one on offer, it says so —
  `the pack recommends: true`. Enter still takes the offer, and `--accept-defaults`
  binds the offer, so a pack can recommend a service that costs money without a bulk
  run switching it on.
- `skip` leaves a question open and moves on; `q` stops. Every answer is written
  when it is given, and the next run asks what is still open.
- `--accept-defaults` skips the opening offer and accepts them; `--all` re-asks
  answered questions too, with the current answer as the default.
- A typed value takes the shape of what it replaces — a boolean stays a boolean, a
  list is comma-separated. A value with braces is refused: braces interpolate in a
  Satz string, and a customer's answer is a value, not a template.

It ends with where the estate stands, what is still open, and — once `customer_id`
is bound — the name `init` would have given the file, so the interview can start
under any name and the file be renamed at the end (`git mv`, and the `estate` line).

The client is line-mode: it reads stdin, so a piped run drives it in the smoke
matrix. satz calls no model; the human decides every answer.

## Through an agent: `satz_interview`

The MCP tool returns the interview's report and can write the estate and the answers.
Its arguments:

| argument | |
|---|---|
| `estate` | the file; omit for the open estate |
| `filter` | `unanswered` (default) — the worklist; `all` — every question with its state |
| `create` | write the estate first if it does not exist, as `--create` does. Needs `write` |
| `answers` | `{subject: value}` to write before reporting — a param's value, or for a `oneof` the chosen option's param name — or `none` for a choice that is not required. A question of a named use is named as its subject is, `team_a.budget_amount`, and written as that binding. Each must name a question the estate asks; one refused answer means nothing is written. Needs `write` |
| `accept_defaults` | also write every default the report offers. Needs `write` |

The report's `core` says what the call did about a commented-out
`use "presets/estate-core.satz"` line — the one `satz init` writes without
`--interview`: a session with `write` switches it on; otherwise why it was left.

The loop an agent runs:

1. `satz_interview {create: true}` on a new name → every open question of the path —
   the bootstrap ones — eighteen, ten of
   them `blocking` until their inputs land, each with `pack_description`, `prompt`, `why`, `reversal`, `blast`,
   and `default` where one is usable.
2. Ask the human, in whatever order and words fit the conversation. Offer the
   defaults as defaults — "the project will be called acme-infra-001 unless you say
   otherwise" — and **never invent an answer to a `blocking` question or a one-way
   door.**
3. Write what was decided: `satz_interview {answers: {customer_shortname: "acme",
   security_model: "security_model_s2"}, accept_defaults: true}`. The response is the
   report as it now stands — fewer open, and the derived defaults resolved.
4. Repeat until `summary.complete`. Then `satz_transpile_check`, and give the estate to the human.

An agent with a filesystem may write the params itself instead; `answers` exists so a
client with only MCP can close the loop. Either way the record is the estate file.

## The decisions sheet

Before an organization is touched, the customer sees what was decided:

```bash
satz questions C0example.satz --format markdown --out decisions.md
```

One table per pack — per use, for a named use, headed `team_a — packs/project-budget.satz`
— opened by the pack's description: the question, the answer the
estate carries (or the default it would accept, or **needs a value**), and what
changing it later costs.

### What the customer keeps

`satz questions <estate> --format markdown --out <file>` is the decisions sheet (`--format pdf`
typesets it), and it is also the
document the customer keeps afterwards: every question grouped by pack, with the answer the estate
carries, whether that answer was **chosen for this estate** or is the **same as the pack's
default**, WHY the question is asked at all — the pack's own sentence — and what changing it
later costs in words rather than two enum names.

`--format xlsx` writes the same catalog as a workbook, which is the one format a customer can
fill in and send back: the `your answer` column is theirs, and `needs an answer` says which
rows are still waiting. The `use` column names the named use a row is asked for, and is empty
for a pack used without a name. It is a format like the others — one invocation, one rendering, at
the path `--out` names.

Over MCP, `satz_questions` returns the same data as JSON and an agent renders its own — the
two file formats are for the human on the other end.

`satz questions <estate> --unanswered --format text --out <file>` is the same report,
reduced to the open questions.

## Writing a pack that can be interviewed

A pack is interviewable when every param a customer must decide has a `question`,
and every question says what it costs to be wrong about. The rules, from the
[language reference](language.md#614-question--what-to-ask-and-what-the-answer-costs):

- A question lives **in the file that declares its param**. Questions are absorbed
  after the `use … when` guard, so a question that gates a pack cannot live in the
  gated pack — put it in the estate, or in a pack the estate always uses
  (`estate-core` is that pack for the bootstrap choices).

- A choice between packs is **two booleans and a `question oneof`**, with the packs
  behind `use … when`. The pack's `= true` option is the default the interview
  offers; the estate's binding is the answer.
- `why` is required wherever satz will refuse or warn — on every `recreate` and every
  `blast = high` — because that is the sentence the interview reads out before a
  one-way door.
- A param whose value the pack **cannot know** is declared `none`, so it is
  `blocking` and the interview requires a typed value. `""` and `[]` are values: a pack
  default `""` is offered like any other, and an estate that binds `""` has answered.
- A param **derived** from another interpolates it: `"{customer_shortname}-infra-001"`.
  The interview offers it once the input is answered, resolved. Declare the input's
  question first, so the derived one arrives as an offer rather than a block.
- `ask_when = <boolean param>` hides a question that only applies on one branch.
- `recommend` is what the interview shows as advice when it differs from the default;
  the `params` value is what applies.
- A command the pack needs run once it is on is a `notice`, not a question: it names
  the command, and the estate acknowledges it by binding the notice's own param. It is
  no customer decision, so it stays out of the decisions sheet.

The first paragraph of the pack's header comment opens the pack's section of the
interview. Write it for the customer.

## What is not built, and why

- **A deferred state.** "We'll decide later" is not recorded: the question stays open
  and the gate stays closed, so no apply carries a decision nobody made.
- **A lockfile or a derived file.** The estate is the answer record; who accepted
  what, and when, is in git.
- **A full-screen client.** The line-mode client covers the flow and runs from a
  pipe; a terminal UI could read the same report.

The reasoning is [ADR 0006](adr/0006-an-answer-is-a-param-the-estate-binds.md).
