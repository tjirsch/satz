# satz language

The complete specification of Satz, the language an estate is written in.

---

## 1. The layers

satz is four layers, and each one is a strictly stronger statement about the
estate than the one below it. HCL holds the resources. Satz decides which
resources exist and under whose policy. Claims say which control each resource
is *for*. Evidence checks that the control is *actually in force* — live, by
value.

![The four layers: HCL foundation, Satz, controls (declared), evidence (proven)](satz-layers.svg)

| layer | what it holds | what it proves | command |
|---|---|---|---|
| **HCL** | resources, providers, state — the IaC layer's assembly language, run by OpenTofu (preferred) or Terraform, with providers from Google and others | that a resource *exists* as declared | `tofu plan` / `apply` |
| **Satz** | estate + packs, params, composition, suppressions | that the estate is a consistent, conflict-free fold of named, versioned parts — and that every organization policy in it is *declared* explicitly | `transpile` |
| **Controls** | claims against a catalog | that each declared control has its witnesses *written* — a claim with a missing witness is reported as broken, never as satisfied | `require` |
| **Evidence** | the goal view joined with the live estate | that each witness is live and — for organization policies — *enforcing*, by value, and on `compute.skipDefaultNetworkCreation` that no project holds a `default` network; a policy switched off in the console is **NOT ENFORCED**, which outranks DRIFTED | `report-compliance` |

In the Satz layer, organization policies are ordinary resources in versioned packs. A
semantic upstream change to a pack the estate includes forks the pack and repoints
the estate, checked by transpile identity. Declining a control is a `deviates`
claim with its reason. `hcl { … }` warns on every transpile until it is marked
`hcl trust "<reason>"`.

---

## 2. HCL is the foundation

HCL is the language of the IaC layer: the assembly code that OpenTofu (the
preferred tool) or Terraform executes against provider plugins from Google and
others. satz transpiles Satz to it. Satz does not wrap it, rename it, or hide it.

**Satz has no provider documentation of its own.** The OpenTofu registry
and the HashiCorp registry are the documentation. Resource type names are the
provider's, to the underscore. Attribute names are the provider's, to the
underscore — across six real resource pairs from fleet estates (bucket, organization
policy, IAM grants, conditional grant, log metric + alert policy, folder/project
hierarchy) **not one attribute name differs**. What you know about
`google_storage_bucket` from the registry page is what you write.

### 2.1 One resource, both ways

The audit-log bucket from the shipped `organization-audit-logsink` pack, as
the pack writes it in Satz and as satz writes it to the HCL code:

```satz
google_storage_bucket {
  org_audit_logs {
    project                     = "${{google_project.logsink_project.project_id}}"
    name                        = logsink_bucket_name
    location                    = logsink_bucket_location
    storage_class               = "NEARLINE"
    uniform_bucket_level_access = true
    public_access_prevention    = "enforced"
    lifecycle_rule = [
      {
        action { type = "Delete" }
        condition { age = logsink_retention_days }
      },
    ]
  }
}
```

```hcl
resource "google_storage_bucket" "org_audit_logs" {
  provider = google.google
  project = "${google_project.logsink_project.project_id}"
  name = "acme-organization-audit-bucket"
  location = "europe-west3"
  storage_class = "NEARLINE"
  uniform_bucket_level_access = true
  public_access_prevention = "enforced"

  lifecycle_rule {
    action {
      type = "Delete"
    }

    condition {
      age = 400
    }
  }
}
```

Every attribute — `project`, `name`, `location`, `storage_class`,
`uniform_bucket_level_access`, `public_access_prevention`, `lifecycle_rule`,
`action.type`, `condition.age` — is the provider's name. Where the text differs:

| HCL | Satz | why |
|---|---|---|
| `resource "google_storage_bucket" "org_audit_logs" {` | `google_storage_bucket { org_audit_logs { … } }` | the type is a **map** of resources, so two files can contribute to it and the fold can merge them |
| `provider = google.google` | *(not written)* | derived from where the resource sits — organization, folder, or project — never repeated by hand |
| `name = "acme-organization-audit-bucket"` | `name = logsink_bucket_name` | a bare identifier is a **param**; the estate binds it, the pack declares the default |
| `"${google_project…}"` | `"${{google_project…}}"` | `{…}` interpolates params, so a literal brace is doubled |
| `lifecycle_rule { } lifecycle_rule { }` | `lifecycle_rule = [ { … }, { … } ]` | a repeated block is a **list value** — it can be overridden as one thing, and the fold can compare it |
| *(quoted label if it has `-`)* | `"compute-managed-requireOsLogin" {` | labels are identifiers or strings; hyphens become underscores in the address |

### 2.2 The complete list of transformations

Nine syntactic ones — and, below them, the short list of attributes the transpile
*derives* for you. Beside them, three things the transpile does before it writes HCL code: `each`
expands a list into labeled bodies (§6.4), `private` is read from a body and never
written (§6.17), and `depends_on` edges are derived where a resource must wait for
another (§6.5). If it is not on these lists, Satz did not change it.

1. `resource "T" "L" {` → `T { L { } }`. Label quoted only when it is not an
   identifier; `-` → `_` in the written address.
2. `provider = …` is written by satz; the estate does not write it.
3. A bare identifier is a param and is written as its resolved **literal** —
   never `var.x` (params also become `variable`s in `variables.tf` with values in
   `terraform.tfvars`, for reference; resources do not point at them).
4. `"{param}"` in a string interpolates; `${{…}}` → `${…}`.
5. A list of objects `x = [ {…}, {…} ]` writes repeated `x { }` blocks. A
   single block `x { }` is unchanged.
6. `labels { k = "v" }` (block syntax) → `labels = { "k" = "v" }` (map attribute).
7. **IAM grants** — the one shape that is not 1:1: `"member" = [roles…]` writes one
   `*_iam_member` resource per (member, role, condition), with a hashed label and
   `role` / `member` / `org_id`-or-`project` synthesized. A type scoped by
   neither the organization nor its node writes that scope in the map
   (`bucket = …`, `service_account_id = …`), and it namespaces the grant.
8. Hierarchy **is** the parent reference: a `google_folder` inside a folder writes
   `parent = google_folder.<outer>.name`; a `google_project` inside a folder
   writes `folder_id = …`; a top-level folder gets `parent = "organizations/<id>"`.
9. Organization policy `name` is the bare constraint in Satz
   (`compute.managed.requireOsLogin`) and the full
   `organizations/<id>/policies/<constraint>` in the HCL code — the one attribute whose *value*
   is expanded.

**Derived, never written** (each is a consequence of context, not a rewrite):

- a project without `billing_account` gets `billing_account_infra`; a project
  without `name` gets its `project_id`;
- a `google_cloud_identity_group` label becomes `group_key { id = "<label>@{customer_domain}" }`,
  `parent = "customers/{customer_id}"`, the discussion-forum labels, and
  `lifecycle { ignore_changes = [initial_group_config] }` (merged with a
  declared `lifecycle`); its `member` / `manager` / `owner` lists become
  `google_cloud_identity_group_membership` resources (§6.4);
- `project_service = [ … ]` explodes into one `google_project_service` per
  service; each project gets its own provider alias, scoped to it (§6.8); a list
  naming `compute.googleapis.com` writes the project with `auto_create_network =
  false` unless the estate states it (§6.6);
- an organization policy's structured `parameters { … }` is JSON-encoded into the
  string the provider wants;
- the backend is chosen by `deployment_mode` (§6.8); `"import-id"` becomes an
  `import` block in `imports.tf` (§6.7); param names are kebab-cased in
  `variables.tf` / `terraform.tfvars`.

Everything else is the provider's, unchanged.

---

## 3. What Satz adds on top

The layers diagram reads bottom-up; this section reads the same way. Each
addition is one line or a few, shown against the shipped CIS pack.

**Include a pack** — the CIS baseline, one line:

```satz
use "presets/cis/CIS-GCP-Foundation-4.0.satz" when use_cis_baseline
```

**Tune it without forking** — the pack declares a default, the estate binds it.
An estate whose contact addresses are on a different domain than its organization
binds:

```satz
params {
  essential_contacts_allowed_domains = ["@example.net"]
}
```

**Decline one control it provides** — no fork, one line; if upstream removes the
policy, the `suppress` matches nothing and the transpile fails:

```satz
suppress google_org_policy_policy "compute-managed-requireOsLogin"
```

**Record the reason** — the control then reads ⚠ *deviation* in every report,
not ✓ or ✗:

```satz
claim "cis-gcp" "4.0" "4.4" deviates {
  resources     = ["google_org_policy_policy.compute_managed_requireOsLogin"]
  reason        = "A service here depends on metadata SSH keys; enforcing OS Login breaks it."
  duty_reassess = "Re-assess when that service supports OS Login."
}
```

**Include a bare list as a map's content**, or **conditionally**
(`tests/smoke/yaml/showcase.satz`):

```satz
use "showcase-policies.satz" as google_org_policy_policy
use "showcase-optional.satz" when want_optional
```

---

## 4. What makes the layers possible

Each layer exists because a handful of language features make it expressible.

**Params with interpolation** are why a pack can be pristine and still fit a
customer. Outer beats inner; everything globally unique derives from
`customer_shortname`, everything org-scoped from `customer_organization_id`.

**Schema-typed resources** are what the fold relies on. Block keys are matched
exactly against the loaded provider schemas, so the transpile tells a resource
map from a nested attribute block without guessing, and an unknown type — or an
argument a type does not have — is a parse-time error, not a plan-time one.

**`use` and the ⊕ fold** are why an estate is a composition rather than a copy.
Two files defining the *same address differently* is a conflict naming both
locations — composition is something the transpile checks.

**`suppress`** is why customization stays small: subtractive, one line, and a
hard error when it matches nothing.

**`claim` / `deviates`** are why the controls layer is language, not a sidecar:
read from the same transpile, naming written addresses.

**`hcl trust`** is why raw HCL is visible: it warns on every transpile until the
block carries a reason.

**Provenance by suffix** is what lets a fleet take pack updates: the filename says
who owns the file, the tooling enforces it, and the diff file is regenerated on
every merge.

---

## 5. How much shorter, measured

Three numbers — the first two measured across the fleet — counting code lines (blank and comment-only lines
removed on both sides):

| what is compared | median | range | typical estate |
|---|---|---|---|
| **the estate file a customer writes** vs the HCL it becomes | **6.3×** | 2.9× – 10.6× | 174 → 1 100 lines, 127 resources |
| all Satz sources incl. packs vs HCL | 1.8× | 1.4× – 3.7× | 618 → 1 100 |
| the CIS pack alone vs its 25 policies' HCL | 0.48× | — | 523 → 252 |

The first row is what is maintained per organization: a sixth of what runs. The high end (~10×) are the
estates that `use` the most pristine packs; the low end (~3×) are estates with forked or
inlined packs.

The second row explains the first. Packs are *not* short — they carry their
params' reasoning as comments and their control claims and questions in-file,
none of which writes HCL — and the third row is the extreme case: the CIS pack is
about twice as long as the policies it produces, because 164 of its code lines
are claims and 60 are questions.

**What changes** for common tasks:

| to… | HCL | Satz |
|---|---|---|
| decline one control a pack provides | fork the pack | one `suppress` line in the estate |
| override one preset value | copy-edit, or define the anchor above the include in order | bind the param, any order |
| say why a control is not met | nowhere | `claim … deviates { reason = "…" }` |
| know whether a pack changed upstream | diff by hand | `check-presets` — canonical form of the parsed pack |
| keep the compliance story with the code | a sidecar file | claims in the pack, same transpile |

---

## 6. Language reference

Two complete estates transpile in CI on every pull request and every push to `main`
and are the examples the
sections below cite instead of carrying loose snippets:

- **the smallest complete estate** — `tests/corpus/override-chain/main.satz`
  (18 lines: header, `params`, `terraform`, one `use`, one `use … when` with a
  declared-false switch) with `pack.satz` and `optional.satz` beside it;
  snapshot-gated (`tests/corpus/override-chain/expected.sorted.txt`).
- **the showcase** — `tests/smoke/yaml/showcase.satz` with
  `showcase-pack.satz`, `showcase-policies.satz`, `showcase-optional.satz`:
  comments of all three kinds, params of every shape, `terraform` +
  `providers`, `use` in all three positions (`as`, `when`), two `suppress`
  forms, a group with a member and an `"import-id"`, grants incl. a
  conditional one, folder → project → bucket nesting with a list-of-objects
  block, a bucket-scoped grant in both forms (labeled and member map with its
  own scope), `hcl trust`, questions including a required choice, one that is
  not and one whose empty answer means something, and claims of all three kinds with
  duties and an `interpretation`; its `export`s, an `interface … common`, `use interface`,
  `all … under`, a `private` statement, an `entries` statement and an `each` over it are the
  interface plane's features (§6.17, §6.4). `scripts/smoke.sh` transpiles it,
  validates the HCL and checks each feature's effect.

Every snippet in this section is either one of those files or transpiles the
same way (`terraform { backend { … } }` is required by the transpile — the
snippets omit it for brevity where they are fragments of a larger estate).

Where HCL is shown, it is the written text.

### 6.1 Lexical structure

**Line endings** — a CRLF line ending is a line ending: a file checked out with CRLF
transpiles, formats and compares exactly as its LF twin, triple-quoted strings and
`hcl { }` bodies included. Every file satz writes has LF line endings.

**Comments**

```satz
# hash to end of line
// slashes to end of line
/* block comment,
   may span lines */
```

**Identifiers** — `[A-Za-z_][A-Za-z0-9_.]*`, conventionally `snake_case`; the
dot is for dotted pack names (`pack monitoring.audit_logsink`), a resource address in
`private <type>.<label>` and `all … under <type>.<label>`, and `each.<field>` inside an
`each`. Used for param
names, block keywords, resource types, map keys and param references.

**Numbers and booleans** — bare literals (`400`, `1.5`, `-1`) and `true` / `false`. A number is
digits with at most one `.` and a leading `-`: an exponent, a suffix or a unit directly after it
(`1e5`, `10m`) is refused, and so is an integer below -9223372036854775808 or above
18446744073709551615 — an id that long is text, written in quotes.

**A byte-order mark** (U+FEFF) as the first character of a file is read past, and `satz fmt`
writes the file without it; anywhere else it is refused.

**Strings** — single-line, double-quoted; multi-line, triple-quoted (the only
form that may contain a raw newline; `{param}` interpolates in both forms —
the doubled-brace escape is under **Interpolation** below):

```satz-fragment
"europe-west3"

"""
first line
second line
"""
```

**Escapes** (single-line only): `\n`, `\"`, `\\`. Any other escape is an error.

**Interpolation** — `{param_name}` inside a string splices a param's value. The name is
`[A-Za-z0-9_]+`, terminated by `}`; inside an `each` it may be `each.<field>` (§6.4), and
any other dotted name is an unknown param. Interpolation works in values and keys, in an
`action`'s `args` and `execute_args`, and in a `suppress` label and role. Every other
statement string — a `use` path, a claim's header, `reason`, `interpretation`, duties,
`gcloud`, `gcloud_check` and `risk`, a
question's texts, an export's or interface's name, an action's name and `run` — is literal,
and `{…}` in one is refused: `no interpolation allowed`.

```satz
parent = "organizations/{customer_organization_id}"
email  = "essential-contacts-all@{customer_domain}"
```

**Literal braces are doubled**, because Terraform's `${…}` and JSON policy
parameters both contain braces:

```satz-fragment
parameters = "{{\"allowedDomains\" : [\"@{customer_domain}\"]}}"
             ↑↑ literal { }                      ↑ interpolated param

value = "${{google_project.x.project_id}}"   # a literal Terraform reference
```

**`{x}` interpolates a param; `{{` is a literal brace.** A lone `}` is literal text; only
`{` must be doubled.

**A `${…}` or `%{…}` in a value is a Terraform template sequence in `main.tf`** and is
written as it stands, wherever the text came from — a param spliced into a value brings
its sequences with it. It ends at its own `}`: a `}` inside a string of the expression
(`${replace(x, "}", "")}`) and the braces of an object (`${jsonencode({ a = 1 })}`)
do not end it. `$${…}` and `%%{…}` are the two characters and start nothing. In
`terraform.tfvars` no template is read, so a param's value is written there as literal
text: `${` as `$${`, `%{` as `%%{`. The text around a sequence, and text without one, is
escaped as HCL escapes it — a quote, a backslash, a line break, a tab, and any other
control character as `\u00XX`.

**A reference must name something the estate writes.** Every `${{…}}` is checked
against what was actually written — including a project's expanded services and
an exploded grant, which are addresses satz writes to the HCL code that the estate
never wrote as blocks. A reference naming nothing is a transpile error that says where it was
written and lists the labels of that type that do exist:

```text
references to resources this estate does not write (1)

error    written-reference  satz/main.satz:26
    google_service_account_iam_member.onboarding_user writes
    `${google_service_account.onbaording.name}`
      written `google_service_account` labels: onboarding

1 error
```

Without the check, Terraform catches most typos one cycle later, pointing at
generated HCL code instead of the Satz line, and cannot catch a typo that names a
different real resource. Suppressing a resource that something else references
is the same error: the estate does not write it.

**A whole-value reference is recorded as a reference.** When a value is *nothing but*
one reference — `service_account_id = "${{google_service_account.onb.name}}"` —
the transpile's manifest records it as a reference, so `satz adopt` follows it to
the resource it names and `report-compliance` scopes a witness through it. When
the reference is *embedded* in a longer string —
`"principalSet://…/projects/${{google_project.mgmt.number}}/…"` — it is not a
reference to a resource but a string that mentions one, and its value is only
known after apply. Those are reported as unresolvable, naming the reference,
rather than matched against live state as if the `${…}` text were literal.

### 6.2 File structure

```ebnf
file    := [ header ] { item }
header  := "estate" IDENT [ "version" STRING ]
         | "pack" IDENT [ "version" STRING ] [ "multiple" ]   # multiple: used several times (§6.9)
         | "interface" STRING                          # a generated interface file (§6.17)
item    := "params" "{" { param } "}"
         | "inputs" "{" { param } "}"
         | "locals" "{" { param } "}"
         | "use" STRING { "as" IDENT | "named" IDENT | "when" IDENT }
                                                         # each clause once, in any order; `as` or `named`,
                                                         # never both; named: the estate file only
         | "claim" STRING STRING STRING COVERAGE "{" { claim-entry } "}"
         | "question" [ "oneof" ] IDENT "{" { question-entry } "}"
         | "suppress" IDENT STRING [ "role" STRING ]
         | "hcl" [ "trust" STRING ] "{" … "}"
         | "action" STRING "{" { action-entry } "}"
         | "notice" IDENT "{" { notice-entry } "}"        # a pack only
         | "offers" STRING "{" { offers-entry } "}"      # the map only
         | export
         | interface-block
         | "private" IDENT "." IDENT
         | "entries" IDENT "{" { entries-key } "}"       # the keys in any order; `key` and `fields` required
         | "each" IDENT "by" IDENT "{" { interface-block } "}"   # one interface per entry (§6.17)
         | block

entries-key := "key" "=" STRING
         | "fields" "=" "[" { STRING } "]"
         | "patterns" "=" "{" { IDENT "=" STRING } "}"
         | "defaults" "=" "{" { IDENT "=" value } "}"
         | "description" "=" STRING
interface-block := "interface" STRING [ "common" ] "{" { export | use-interface } "}"

export  := "export" STRING "=" ( value | "all" IDENT [ "under" IDENT "." IDENT ] )
           [ "attach" "[" { STRING } "]" ] [ "description" STRING ]
use-interface := "use" "interface" ( STRING | "[" { STRING } "]" ) [ "when" IDENT ]

block   := KEY [ NAME ] "{" { entry } "}"             # entry, KEY, NAME and value: §6.4
```

An `item` stands at the top level of a file and nowhere else (an `export` also inside an
`interface` block). A `use` is the one
statement that is also an `entry`: it stands in `google_folder { … }` and in a resource
type map (§6.9).

**Header**

```satz-fragment
estate acme                        # a customer estate
pack   monitoring.audit_logsink version "1.1"
```

- `estate` — one customer organization. Usually one per repo.
- `pack` — a reusable unit. `version` is the pack's own revision, **in-file,
  never in the filename** (framework versions live in claims and are independent
  of it: several pack revisions may implement the same standard). `multiple` says the
  pack may be used several times, each a named use (§6.9):
  `pack vm version "1.2" multiple`.

The header is a name, a version and, in a pack, `multiple`: another word on its line is an
error, and so is `multiple` in an estate's header.

The header is optional in fragment files that are only ever `use`d.

### 6.3 Params

Params are **declarations with defaults**:

```satz
params {
  customer_organization_id = "123456789012"
  customer_shortname       = "acme"
  retention_days           = 400
  versioning_enabled       = true
  extra_members            = []
  audit_bucket_name        = "{customer_shortname}-audit-001"
  log_bucket_name          = audit_bucket_name # bare identifier = param reference
  billing_account_infra    = none              # declared, no value proposed
}
```

**`none` declares a param without a value.** The file reads the param and proposes nothing
for it: the estate binds it, or another file's default is its value. It stands for a param
of any type — a string, a number, a bool, a list — and only as a param's value in
`params { … }`. `""` and `[]` are values: an empty string, an empty list.

- A read of a param no file gives a value — the estate binds nothing, every declaration is
  `none` — stops the transpile at the read, naming every declaration. Declared and read by
  nothing, it stops nothing.
- A question in the declaring file that applies and asks it makes it `blocking` instead
  (§6.14): `satz questions` lists it, and a transpile that reads it stops with one error
  per such question, at the question — after its walk and before anything is checked
  against the param, so a list's pattern or a resource's arguments never judge a value
  nobody gave:

  ```text
  error    front-end  packs/project-budget.satz:57  budget_amount
      question `budget_amount` is not answered: "The monthly budget of the project, in whole units of the currency" — the transpile reads it (packs/project-budget.satz:123) and no file gives it a value. `satz interview acme.satz` asks it, so does satz-studio's Decisions view; or bind it in the estate's `params { … }`
  ```

  A question nothing reads stops nothing, and neither does one whose param another file
  gives a default — `""` included (`empty = "…"`), which is a value. Every command that
  transpiles refuses it the same way — `transpile`, `--check`, the language server's
  markers, the MCP tools, `check-request` and `bootstrap`, whose `--dry-run` warns with
  it. An edit that
  proves itself by a transpile — `add-preset`, `remove-preset`, `add-entry`, `set-entry`,
  `remove-entry`, `copy-interfaces`, and `review-preset`'s estate — and `merge-presets`'
  comparison read an unanswered question as the empty value — `""` where the param is the
  whole value, nothing inside a text, a false condition, an empty list: what they judge is
  the edit, and the questions are the interview's. So does `bootstrap --greenfield` for
  `customer_organization_id`, which it writes into the estate itself.
- A param with no value is never in `variables.tf` or `terraform.tfvars`.
- **Its shape is read from where it is read** — the shape `satz questions` reports and an
  answer is typed in (§6.14). An attribute of a resource gives its type in the provider
  schema: a list or a set is a list, a map or an object a map, a string, a number or a bool
  itself; an element of a list value is the element's type, a field of an object value the
  field's. A rule's `parameters` in an organization policy gives the type of that parameter
  of the managed constraint (`presets/managed-constraint-parameters.txt`). `each p by …`
  gives a list, `when p`, `use … when p` and `ask_when = p` a bool, `"…{p}…"` a string. A
  param declared as it (`x = p`) and a local value `l = p` carry their reads to it. A string
  agrees with a number and a bool, and the more specific one is the shape; any other two
  shapes are refused by the transpile and by `satz questions`, naming the param and both
  places. A param read nowhere with a shape takes its question's `recommend`, else none;
  the estate's binding is an answer and gives no shape. A param a file gives a default has
  the shape of that default.
- An estate may write `p = none` too: it binds nothing, the packs' default applies and a
  question about it stays open. `satz init` writes it for a value it could not derive.
- Refused: `none` as an input's value (an input carries its example value), as a local
  value's (nothing binds a local value), as a `contributes_<param>`, and a param, an input or
  a local value named `none`. Anywhere else `none` is read as a param's bare name, which no
  param carries.

Resolution rules:

1. A value bound by the *using* document wins over the file's own default
   (outer beats inner — that is what makes a pack configurable).
2. Params may reference each other **regardless of declaration order**; the
   transpile sorts them by dependency.
3. The namespace is one document-ordered space: packs see every earlier file's
   params; there is no per-pack scope.
   A pack's **default may therefore reference another pack's param**, and that is
   the right way to wire two packs that share a value — the CIS alert pack
   defaults its project to the audit-logsink pack's `logsink_project_id`, so an
   estate using both sets nothing, and renaming the logsink project moves the
   alerts with it; a repeated literal would keep pointing at the old name. Used
   without the pack that declares the name, the reference stops with
   `unknown param`, and the estate has to bind the value.

   Two used files may declare the same param only when they agree: the same default —
   `none` agrees with any default, and that default is then the value from the start of the
   walk, in the files walked before it too — and the same question if both ask one. That is a shared param — one value several
   packs declare alike, as the two security-group models declare the group names.
   Two different defaults for one name are refused, naming both files, their lines
   and both values — `""` and `"eu"` are two defaults — because the param is one value and one pack would read the
   other's. A binding in the estate does not lift
   the refusal: it picks one value, and the two packs still mean different things by
   one name. A file that uses another, directly or through others, binds that file's
   param — rule 1 — and is no second declaration. So a param that belongs to one pack
   carries the pack's name as its prefix (`vm_zone` in a `vm` pack), and a shared
   param carries none. A value a pack only reads itself, and that no estate is meant to
   set, is a local value instead (`locals`, below): no other file sees it, so it
   cannot collide with another pack's param.

   A **named use** (§6.9) is the exception to one namespace: every param its pack declares
   is the use's own, bound in the estate as `<name>.<param>` (`web.vm_zone`), and every
   other name it reads is read from the estate's namespace. The agreement above is judged
   among the files of one named use, and among the files used without a name — a use's
   `vm_zone` and a flat pack's `vm_zone` are two params. A param's name holds a dot only
   as such a binding: a dotted name whose first part is no named use of the file is
   refused.
4. Overriding a **list replaces it** — Satz has no list concatenation — so an estate
   that adds to a pack's list repeats the entries it keeps. A PACK adds to one instead
   of replacing it, through `contributes_<param>`, below.

#### `contributes_<param>` — a pack's entries in another file's list

A param named `contributes_<param>` is not a param: it is a **contribution**, the entries
a pack adds to the list param `<param>` that another file declares.

```satz
pack billing_export version "1.0"

params {
  contributes_allowed_policy_member_subjects = [
    "serviceAccount:billing-export-bigquery@system.gserviceaccount.com",
  ]
}
```

What it does:

- The entries are added after whatever `<param>` holds — the estate's binding, else the
  default of the file that declares it. The list stays the estate's; a contribution only
  adds.
- A pack behind a false `use … when` gate contributes nothing, like everything else it
  declares. Switching the pack off takes its entries out.
- An entry the list already holds is not added twice, whoever wrote it.
- The merge happens **before** the transpile walks the estate, so where the contributing
  `use` line stands decides nothing.
- It is no value of its own: it is never a `variable`, never in `terraform.tfvars`, and
  no `question` may ask it — what a customer answers is `<param>`.
- Where no file the estate uses declares `<param>`, the entries are dropped. The pack
  graph carries the requirement as a `data` edge, and `satz presets` names it.

What a pack writes it as is checked where it is written: it belongs in a pack, its value
is a list, and a file that declares `<param>` itself writes the entries into that default
instead. A `<param>` that is not a list is refused, naming the contributing file.

`satz presets <estate>` prints each pack's contributions, so every entry in a list has a
pack beside it; a pack's own page under `presets/docs/` lists them under **Contributes**.

What the transpile does with them: every param becomes a typed `variable` in
`variables.tf` (underscores → hyphens) with its resolved value in
`terraform.tfvars`, for anyone reading the HCL — but a resource that references a
param is written with the **literal**, never `var.x`. The type follows the value: a
string, a number or a bool is its own type; a list or a map of scalars is
`list(string)` or `map(string)`; a list or a map holding lists or objects is `any`,
because its elements need not share one shape — the CIS baseline's
`cis_sa_key_creation_rules` is a list of rules, and an exemption rule carries a
`condition` the enforcing rule does not.

```hcl
# variables.tf
variable "audit-bucket-name" { type = string }
variable "retention-days"    { type = number }
variable "extra-members"     { type = list(string) }
variable "sa-key-rules"      { type = any }

# terraform.tfvars
audit-bucket-name = "acme-audit-001"
log-bucket-name   = "acme-audit-001"      # the alias resolved fully

# main.tf — the resource carries the value
resource "google_storage_bucket" "probe" {
  provider = google.google
  name = "acme-audit-001"
  location = "EU"
}
```

A pack's params are its contract, and the comment travels with the default.
From the shipped CIS pack:

```satz
params {
  // essentialcontacts.managed.allowedContactDomains: the DOMAINS whose
  // addresses may be set as essential contacts (each entry `@domain`).
  // Default = the customer's own domain. Some customers keep contacts on a
  // different domain, or on several; the param is a list, so neither case
  // forks the pack.
  essential_contacts_allowed_domains = [
    "@{customer_domain}",
  ]
}
```

#### `inputs` — a template's contract, the values a reader binds

```satz
inputs {
  // the application the project serves: lowercase letters, digits and `-`
  application = "shop"
  // the stage: dev, test or prod
  stage       = "dev"
  // the four-digit cost center the project is billed to
  cost_center = "4711"
}

google_project {
  project {
    name            = "{application}-{stage}"
    project_id      = "${{interface.customer_shortname}}-{application}-{stage}"
    labels          = { cost_center = cost_center }
  }
}
```

(Lines of the template `examples/acme/simple-project/satz/simple-project.satz`;
`tests/smoke/yaml/showcase.satz` declares the input `showcase_retention`.)

An input is a param with one more meaning: it is the contract of a template, bound by
whoever instantiates it. It is declared like a param, in the same namespace (a name in
both blocks is refused), and holds a string, a number, a bool or a list of them — what a
variable holds; an object is refused. The value in the block is the example value.

- **For everything that judges, an input is its value.** The fold, the manifest, the
  prerequisite check and the interface rules read the bound value — the example until a
  reader binds one — so a template transpiles and checks as it stands.
- **The transpile writes the variable.** `variables.tf` declares `variable "<name>"`, its
  name as written and its description the `//` or `#` comment lines that end on the line
  before the input's name, each on a line of its own, with
  the type its value has; `terraform.tfvars` carries the bound value as `<name> = …`; and
  every resource that reads the input reads `var.<name>` — bare where the input is the
  whole value (`labels = { cost_center = var.cost_center }`), inside a template where text
  holds it (`project_id = "${local.interface_static.customer_shortname}-shop-${var.stage}"`).
  A `google_project` whose id reads an input gets a provider alias that reads it too. A
  team working in OpenTofu alone edits `terraform.tfvars`, or passes `-var`, and the HCL
  follows; the Satz file is unchanged.
- **Bound two ways.** A using document's `params { … }` binds a pack's input as it binds
  any param — a thin estate, `params { cost_center = "4711" } use "simple-project.satz"`, is the
  committed form. `satz transpile <template> --input cost_center=4711` (repeatable;
  `--plan` and `--apply` run on the result) binds one for the run, winning over every
  file: a string is taken as written, a number, a bool or a list read as Satz writes one
  (`--input regions='["europe-west3"]'`), checked against the input's kind. A name no file
  declares in an `inputs` block is refused, listing the inputs.
- **An input decides no structure.** Refused, each at its line: an input read in a key or
  a label (a Terraform resource name), in a grant's member, role or scope (a binding's
  address derives from them), as the list of an `each` or the param of a `when` (they
  decide what the estate holds), in an `export` (an interface carries values), in a
  `question` (a reader binds an input, nobody is asked), in an `entries` statement, in an
  `action`'s args, in a `suppress`, in one of satz's own keys (`"import-id"`, `private`,
  `lifecycle`, `provider`, `project_service` — satz reads those, not the plan), in the
  `terraform` block (a backend takes no variable), and by a param (`x = "{cost_center}"`:
  the param would fix the example value where the HCL reads the variable). The `providers`
  block may read one.
- **A pack's inputs are its contract** in the canonical form: an input's default or its
  being an input moving is a pack change, and the pack's page lists its inputs with their
  examples and descriptions.

#### `locals` — values a file keeps to itself

```satz
params {
  customer_shortname = "corp"
}

locals {
  audit_bucket = "{customer_shortname}-audit-logs"
}

google_storage_bucket_iam_member {
  bucket = "{audit_bucket}-archive"
  "group:gcp-auditors@{customer_domain}" = [
    "roles/storage.objectViewer",
  ]
}
```

(`tests/smoke/yaml/showcase.satz`; `tests/corpus/locals/`.)

A local value is a value of the file that declares it, read there by its bare name —
`audit_bucket`, `"{audit_bucket}-archive"`, `each audit_buckets by name`, `when keep_logs` — exactly
as a param is read. It stands in a pack or in an estate, and nothing outside the file sees
it:

- **No other file reads it.** A file the declaring file uses does not see it, and neither
  does the file that uses it; reading it there is `unknown param`. Inside the file it is
  read wherever a param is: in a resource body, in the body of an `each`, as the list of an
  `each`, as the condition of a `when`, in an `export`, an `action`'s args, a `suppress`, a
  contribution and the `defaults` of an `entries` statement.
- **Nothing binds it.** A using file that names it in its `params` is refused, naming both
  files; `satz transpile --input` binds inputs only.
- **It is no variable.** It is never in `variables.tf` or `terraform.tfvars`: every read is
  written as the value, the way a param's read is (§6.3), and the HCL holds no `locals`
  block for it.
- **Nobody is asked for it.** No `question` asks it, and the interview, the decisions sheet
  and `satz questions` do not list it.

What a local value reads: the params as the file sees them — the using document's binding
applied, every earlier file's params included — the other local values of the file, in
any order (they are sorted by what they read), and an interface value
(`"${{interface.<export>}}"`).

**Its name is one thing in the whole estate.** A local value is read by its bare name, so a
param, an input or another file's local value of the same name is refused, naming both
files and lines. A file used twice declares its local values once.

Refused, each at its line, with what to write instead:

- a local value that reads `each.<field>` — it is one value for the whole file; write the
  value inside the `each` body;
- a local value that reads an input — it is fixed at transpile time, and an input is a
  variable the plan reads;
- a local value that reads itself, or two that read each other;
- a name that is also a param or an input of the file, or a name declared twice;
- a param's default or an input that reads a local value — a param's default is read by
  every file that uses the declaring one;
- a `question`, an `ask_when` or a `use … when` that names a local value — the interview and
  the presets report decide from params alone;
- an `entries` statement or a `contributes_<param>` whose list is a local value, in this
  file or another — a list another file adds to is a list param;
- a local value named `contributes_<param>`.

A local value is part of the pack's canonical form: a changed one is a change of what the
pack writes, which `check-presets` reports and `merge-presets` forks on. A pack's page under
`presets/docs/` does not list its local values; a param another pack declares that a local
value reads is a need of the pack, as any read is.

### 6.4 Blocks, entries and resources

```ebnf
block   := KEY [ NAME ] "{" { entry } "}"
entry   := KEY "=" value                  attribute
         | KEY "{" { entry } "}"          nested mapping
         | KEY NAME "{" { entry } "}"     named map entry
         | "use" STRING { "as" IDENT | "when" IDENT }
                                          include inside this mapping; each clause once, in any order
         | "each" IDENT "by" IDENT [ "as" STRING ] [ "when" [ "not" ] IDENT ] "{" { entry } "}"
                                          one labeled body per entry of a list param
         | KEY "=" value "when" [ "not" ] IDENT
         | KEY [ NAME ] "when" [ "not" ] IDENT "{" { entry } "}"
                                          an attribute or a block under a condition
KEY     := IDENT | STRING                 (a string key may interpolate)
NAME    := IDENT | STRING
value   := STRING | NUMBER | true | false | IDENT
         | "[" [ value { "," value } [ "," ] ] "]"
         | "{" { entry } "}"
```

List items are separated by commas, newlines or nothing at all — the comma is optional and
a trailing one is allowed; `satz fmt` writes commas.

**The resource types are the ones the provider schemas declare**, matched
exactly: `google_org_policy_policy`, `google_folder`, `google_project`. A key
the loaded schemas do not know is a hard error. That applies to types nested
inside a `google_project { … }` or `google_folder { … }` body as well, which
are otherwise indistinguishable from a nested attribute block such as
`labels { … }` — the schema is what tells the two apart.

**A resource type followed by a label is one resource.** At the top level of a file
`google_storage_bucket logs { … }` is the resource `google_storage_bucket { logs { … } }`
writes, for `google_folder` and `google_project` as for every other type. Inside a
`google_folder { … }` or a `google_project { … }` map an entry is a folder's or a project's
label and its body, `<label> { … }` or `"<label>" { … }`; an entry of two words,
`<word> "<label>" { … }`, is refused at its line.

**The keys inside a resource body are the schema's too**, level by level: an
argument or block the provider does not have is a parse error naming the file,
the line and the key. A block's own body is checked the same way
(`spec { … }` of an organization policy, `condition { … }` under its rules); what an
attribute carries is a value, so the keys of a `labels` map are the estate's
own. A repeated block is written as a list of objects (below): on a key the schema
declares as a block each object of the list is one block of that name, and one object
written with `=` (`lifecycle_rule = { … }`) is one block; its keys
are checked as the block's are, and anything in the list that is not an object is refused.
The keys of an object on any other key, alone or in a list,
are the estate's own, and so are the entries of a list a param holds. A list or a map on
a key the schema declares as an attribute is written as that attribute, on a project as
on every other resource. Ten keys are satz's rather than the provider's and are written in any body
they belong to:

| key | what it is |
| --- | --- |
| `"import-id"` | the live id of the resource this block adopts — it becomes an `import` block (§6.7) |
| `lifecycle` | Terraform's meta-argument, a block written to the HCL code as the estate writes it; `ignore_changes` and `replace_triggered_by` are a list of attribute names or references in quotes (`["labels"]`), or one word (`"all"`) |
| `provider` | Terraform's meta-argument, written as a reference (`google.google`) |
| `private` | `true` keeps the resource out of the interface: `export … = all <type>` skips it and an export naming it is refused (§6.17); never written |
| `project_service` | on `google_project`: the APIs to enable, one `google_project_service` each — a list whose entries are a service in quotes or an object `{ service = "…" … }` with the service's own arguments |
| `org` | on `google_project`: the organization the project states as its parent, written as `org_id`; a project states `org` or `org_id`, not both |
| `member`, `manager`, `owner` | on `google_cloud_identity_group`: the memberships to create (§6.4) — a list whose entries are a member in quotes or an object `{ id = "…" "import-id" = "…" }`, or one member in quotes |
| `email` | on `google_cloud_identity_group`: the group address, where the label is not it |

The only bare block keywords are Satz's own: `estate`, `pack`, `params`, `inputs`, `locals`,
`terraform`, `providers`, `use`, `suppress`, `claim`, `question`, `action`, `notice`, `offers`,
`hcl`, `export`, `interface`, `private`, `entries` — and `each`, an entry of a resource type
map (§6.4). `private = true` inside a body is the table's attribute, not the statement.
`terraform` and `providers` are blocks and `use` also stands inside a block (§6.9);
the rest are statements, written at the top level of a file, and an error as the key of a
block anywhere else. Some of these words are keywords by where they stand: `hcl` before `{`
or `trust`; `each` when the second word after it is `by` (`each { … }` and
`each <name> { … }` are a label named `each`); `all` after `export … =` when a word follows
it on the same line (`all` alone is a param of that name); `private` when a
`<type>.<label>` follows on its line; and `multiple` and `under` on the line of the header
or the export they belong to.

**Simple** — one organization policy:

```satz
google_org_policy_policy {
  "compute-managed-requireOsLogin" {
    name   = "compute.managed.requireOsLogin"
    parent = "organizations/{customer_organization_id}"
    spec {
      rules = [{ enforce = "TRUE" }]
    }
  }
}
```

```hcl
resource "google_org_policy_policy" "compute_managed_requireOsLogin" {
  provider = google.google
  name = "organizations/123456789012/policies/compute.managed.requireOsLogin"
  parent = "organizations/123456789012"

  spec {
    rules {
      enforce = "TRUE"
    }
  }
}
```

The label has a hyphen, so it is quoted; the address has an underscore, and
that address — `google_org_policy_policy.compute_managed_requireOsLogin` — is
what a claim names.

A policy on a custom constraint names it the same way — `name =
"custom.cisCloudSqlDeletionProtection"` — and when the estate declares that
constraint (`google_org_policy_custom_constraint` with the same `name`), the
written policy carries `depends_on` on it, so the apply creates the constraint
first: the API refuses a policy on a constraint that does not exist yet.

**The policies on one parent apply one at a time.** The Organization Policy API refuses a write
to a parent's policies while another is in flight (`409 CONCURRENT_POLICY_CHANGES`), and
`tofu` writes ten resources at once. So every `google_org_policy_policy` carries
`depends_on` on the policy before it on the same `parent`, in address order — whichever
pack or file declared it. Policies on different parents, and every other resource, still
apply in parallel; `depends_on` changes no plan.

**Nested blocks** — a bucket with a nested block, a single block, and a
*repeated* block:

```satz
google_storage_bucket {
  audit_logs {
    name                        = audit_bucket_name
    location                    = "EU"
    uniform_bucket_level_access = true
    versioning { enabled = true }
    retention_policy { retention_period = 34560000 }
    lifecycle_rule = [
      {
        action { type = "Delete" }
        condition { age = 730 }
      },
      {
        action { type = "SetStorageClass" storage_class = "COLDLINE" }
        condition { age = 90 }
      },
    ]
  }
}
```

```hcl
resource "google_storage_bucket" "audit_logs" {
  provider = google.google
  name = "acme-audit-001"
  location = "EU"
  uniform_bucket_level_access = true

  versioning {
    enabled = true
  }

  retention_policy {
    retention_period = 34560000
  }

  lifecycle_rule {
    action {
      type = "Delete"
    }

    condition {
      age = 730
    }
  }

  lifecycle_rule {
    action {
      type = "SetStorageClass"
      storage_class = "COLDLINE"
    }

    condition {
      age = 90
    }
  }
}
```

**A repeated block is a list of objects.** `lifecycle_rule { … }` written
twice in one body is an error naming both lines. The list form is the only
one. Resource-type maps (`google_…`) may repeat — two
`google_org_policy_policy { … }` groups in one file are one map, folded by address.

`google_cloud_identity_group` is a Satz abstraction that shares a Terraform
type name: it is expanded into a group resource (deriving `group_key`, `parent =
customers/<id>` and the discussion_forum/security labels) rather than passed
through.
Every group block also carries `lifecycle { ignore_changes = [initial_group_config] }`
(merged with a lifecycle you declare): `initial_group_config` is create-only and a
live group does not report it, so without this an *adopted* group would plan as
"must be replaced" — destroyed and recreated with its memberships.

#### `each` — one labeled body per entry of a list

```satz
params {
  event_topics = [
    { name = "orders" retention = "86400s" },
    { name = "billing" retention = "604800s" },
  ]
}

google_pubsub_topic {
  each event_topics by name {
    name                       = "{customer_shortname}-{each.name}"
    project                    = infra_project_name
    message_retention_duration = each.retention
  }
}
```

`each <list param> by <field> { … }` stands inside a resource type map — a type's map,
`google_folder { … }` or `google_project { … }`, at the top level or in a folder's or a
project's body — and writes one labeled body per entry of the list. The label is the
entry's `<field>`; in the body, `{each.x}` in a string or a key is the field's text and a
bare `each.x` is its value, a list or an object included. The example writes
`google_pubsub_topic.orders` and `google_pubsub_topic.billing`: the HCL two hand-written
bodies give, with no `for_each` in it, so adoption, claims, attach points and the
interface read them as any other resource. Resources nested in the body are expanded with
it; a label that must differ per entry is a quoted key, `"{each.name}_iac" { … }`.

`each <list> by <field> when <field> { … }` writes the body only for the entries that
carry the second field with a value: an entry without it, or with `""`, an empty list or
object, or `false`, is skipped. `when not <field>` writes it for exactly those entries.
Two `each` over one list, one `when` and one `when not`, write every entry once — a body
that names a resource only some entries have, beside one that names none:

```satz
google_pubsub_subscription {
  each event_topics by name when subscription {
    name    = "{each.subscription}"
    project = infra_project_name
    topic   = "${{google_pubsub_topic.{each.name}.id}}"
  }
}
```

A field an entry may leave out takes a default from the list's `entries` statement,
`defaults = { <field> = <value> }` (§6.17), so a body reads it from every entry.

`each <list> by <field> as "<label>" { … }` labels each body with the string instead of
the field's value. The string reads the entry as the body does, `{each.x}`, and text; it
is written before a `when`. Several `each` over one list then write several resources of
one type per entry, each under a label that says which one it is:

```satz
google_pubsub_topic {
  each event_topics by name {
    name    = "{customer_shortname}-{each.name}"
    project = infra_project_name
  }
  each event_topics by name as "{each.name}_dead_letter" {
    name    = "{customer_shortname}-{each.name}-dead-letter"
    project = infra_project_name
  }
}
```

The example writes `google_pubsub_topic.orders` and `google_pubsub_topic.orders_dead_letter`
for the entry `orders`. A label is a resource's address, so what the string leaves fixed
stays fixed whatever else the entry carries: a name read from another field of the entry
can change without the address moving.

The list is the param as the transpile sees it, a pack's `contributes_<param>` entries
included (ADR 0051), so a project's or a pack's entry expands like the estate's own. A label
is the entry's field, never its place in the list: reordering the list moves nothing,
and renaming an entry's label moves that resource, as renaming a written label does. A
folder's or a project's label reaches the HCL with `-` as `_` (§2.2), so `payments-app` is
the address `google_project.payments_app`.

Refused, at the `each` line: a list param no file declares, a param that is no list, an
entry that is no object, one without the field or whose field is no label (a letter,
then letters, digits, `_` and `-`), two entries with one label, `{each.x}` of a field the
entry lacks or of a list or an object inside a string, a `use` or a second `each` inside
the body, `each` in a resource body, `when` with no field after it, `as` followed by
anything but a string, an `as` label that reads a param, that is no label, or that two
entries make the same, and `{each.x}` outside an `each`.
At the top level of a file `each` writes interfaces, not resources (§6.17). A label an `each` writes that the map also writes by hand is
one address declared twice. `each` without `by`, or `each { … }`, is a label named
`each`.

#### `when` — an attribute or a block under a condition

```satz
google_storage_bucket {
  documents {
    name     = "{customer_shortname}-documents"
    location = "EU"
    encryption when use_cmek {
      default_kms_key_name = cmek_key
    }
    force_destroy = true when not keep_documents
  }
  scratch when want_scratch {
    name     = "{customer_shortname}-scratch"
    location = "EU"
  }
}
```

`key = value when <param>` and `key [name] when <param> { … }` write the attribute or the
block only where the param carries a value: `false`, `""`, an empty list and an empty
object do not count, as for `use … when`. `when not <param>` writes it where the param
carries none. A block is a nested block of a resource, or a labeled resource in its type
map — `scratch` above is a bucket the estate has only while `want_scratch` is true. What
the condition leaves out is not in the HCL: no `count`, no empty block.

Inside an `each`, a condition also reads the entry: `when each.<field>` writes the
attribute or the block for the entries that carry the field with a value.

```satz
google_pubsub_topic {
  each event_topics by name as "{each.name}_dead_letter" {
    name    = "{customer_shortname}-{each.dead_letter}-dead-letter"
    project = infra_project_name
    message_storage_policy when each.subscription {
      allowed_persistence_regions = [default_region]
    }
  }
}
```

(The `each` example: `tests/smoke/yaml/showcase.satz`, which also writes
`labels = { optional = "on" } when want_optional`.)

A whole pack is gated with `use … when` (§6.9), a whole `each` body with `each … when`;
this is for the one attribute or block that differs inside a body that otherwise stays.
A key written twice in one body is an error under a condition too, so the two values of
one attribute are two params, not two lines.

Refused, at the line: a param no file declares — never read as `false`; an input (it
decides no structure, §6.3); `each.<field>` outside an `each`; a condition inside an
object that is a value (`labels = { a = "b" when p }` — write it on `labels`); and a
condition at the top level of a file.

### 6.5 IAM grants

Grant resources take a **member → roles** shape. The member is the key, usually
interpolated; a role is a string, or an object when it carries a condition:

```satz
google_organization_iam_member {
  "group:gcp-org-admins@{customer_domain}" = [
    "roles/resourcemanager.organizationAdmin",
    "roles/iam.organizationRoleAdmin",
  ]
  "group:gcp-auditors@{customer_domain}" = [
    {
      role = "roles/storage.objectViewer"
      condition {
        title      = "audit-objects-only"
        expression = "resource.name.startsWith(\"projects/_/buckets/x/objects/y\")"
      }
    },
  ]
}
```

```hcl
resource "google_organization_iam_member" "iam_group_gcp_auditors_example_com_96115764c9f71ca9" {
  role = "roles/storage.objectViewer"
  member = "group:gcp-auditors@example.com"
  org_id = "123456789012"

  condition {
    title = "audit-objects-only"
    expression = "resource.name.startsWith(\"projects/_/buckets/x/objects/y\")"
  }

  provider = google.google
}

resource "google_organization_iam_member" "iam_group_gcp_org_admins_example_com_3fb0828564be6711" {
  role = "roles/iam.organizationRoleAdmin"
  member = "group:gcp-org-admins@example.com"
  org_id = "123456789012"
  provider = google.google
}

resource "google_organization_iam_member" "iam_group_gcp_org_admins_example_com_21d2774f810ee5df" {
  role = "roles/resourcemanager.organizationAdmin"
  member = "group:gcp-org-admins@example.com"
  org_id = "123456789012"
  provider = google.google
}
```

One resource per (member, role, condition). `org_id` comes from
`customer_organization_id`; inside a `google_project { … }` it is `project =
google_project.<label>.project_id` and a per-project provider alias instead.
The condition is hashed into the address, so the same role to the same member
under two conditions is two resources. Emission order is by address, not by
source order.

**A member that names a service account the estate declares waits for it.** When the
member is `serviceAccount:<account_id>@<project>.iam.gserviceaccount.com` of a
`google_service_account` in the same estate, the grant carries
`depends_on = [google_service_account.<label>]`, so the apply creates the account before
the grant and destroys the grant before the account. Without it `tofu` runs both at
once: the API refuses a member that does not exist yet, and an account deleted first
leaves `deleted:serviceAccount:…` bindings behind. A group membership whose member key
names such an account waits for it the same way.

**A member that names a group the estate declares waits for it the same way.** When
the member is `group:<key>@<customer_domain>` of a `google_cloud_identity_group` in the
same estate, the grant carries `depends_on = [google_cloud_identity_group.<label>]`, and
so does a membership whose member key names that group. Without it a fresh organization
fails on apply: the grants run beside the group creations, the IAM API refuses a member
that does not exist yet, and the first refusal stops the groups still queued from being
created at all.

**A resource waits for the service that enables the API it needs.** Every resource
type satz can write is served by an API (`google_billing_budget` by
`billingbudgets.googleapis.com`, `google_monitoring_alert_policy` by
`monitoring.googleapis.com`), and the written resource carries `depends_on` on each
`google_project_service` in the estate that enables one — bounded to the two projects
that can matter: the project the resource lives in, and the infrastructure project the default
provider bills its calls to. `google_project_service` itself is never ordered behind
another service, and no edge is added into a service block's own dependency closure,
so the project a service is declared on and the folder above it never wait for it.
Without the ordering `tofu` runs both at once and the apply dies on an API that was
about to be switched on. A resource whose API no `google_project_service` enables
gets no edge — the transpile reports that instead, because a dependency on nothing is
not a thing.

**Compute waits for `compute.skipDefaultNetworkCreation`.** Google tests that
constraint at the moment Compute is switched on in a project, so every
`google_project_service` enabling `compute.googleapis.com` carries `depends_on` each
`google_org_policy_policy` the estate declares enforcing it, on the organization or on
a folder; a policy declared `enforce = "FALSE"` or `reset = true` orders nothing.
`satz plan`, `satz apply` and `satz bootstrap` keep the same order outside the apply:
they switch Compute on before `tofu` runs only where the organization already enforces
the constraint, and otherwise leave it to the apply and say so ([the API
prerequisites check](workflows.md#the-api-prerequisites-check)).


**The API has to be on the project the call is BILLED to.** The estate's `google`
provider carries `user_project_override = true` with `billing_project =
infra_project_name`, so Google requires the service enabled on the infrastructure project
whatever the resource's own scope is — a budget hangs off the billing account and an
organization policy off the organization, and both still need their API there. A resource
written inside a `google_project { … }` is served by that project's alias, which is
billed to the project itself, so its API has to be on that project. The project's own
`project_service` entries are served by the provider around the project, so
`serviceusage.googleapis.com` for them belongs on the infrastructure project. The transpile checks
each API on the project the resource's provider bills to, read from the written
`providers.tf`, against that project's `project_service` list; a provider that names no
`billing_project` is named in a note and its resources are not checked.

**Every `*_iam_member` type takes the member map.** The organization's scope
comes from `customer_organization_id`, a project's or folder's from the node the
map is written in, and every other type writes its scope in the map — one key
that cannot be a member, because a member is always `<type>:<value>` (or one of
the two reserved forms `allUsers` and `allAuthenticatedUsers`):

```satz
google_storage_bucket_iam_member {
  bucket = "${{google_storage_bucket.audit_logs.name}}"
  "group:gcp-auditors@{customer_domain}" = [
    "roles/storage.objectViewer",
  ]
}

google_service_account_iam_member {
  service_account_id = "${{google_service_account.onboarding.name}}"
  "serviceAccount:{svc_iac_account}@{infra_project_name}.iam.gserviceaccount.com" = [
    "roles/iam.workloadIdentityUser",
  ]
}
```

The scope **namespaces the grant**, so a second map for a second bucket is a
second grant even when the member and role are identical; and it enters the
written label, so the two never collide. One scope per map — repeat the map for
the next one. Order inside the map does not matter: the scope is read before the
members. A misspelled scope attribute is a transpile error naming the type's real
one, and a scope on a type that already has one (`org_id` on an organization
grant, `project` on a map inside a project) is refused.
`google_billing_account_iam_member` is the exception: its `billing_account_id` is estate-wide, pinned once and defaulting to
`billing_account_infra`, not per-map.

A map that writes its scope is written through the provider of the project it stands in
(§6.8), and through the estate's `google` provider outside one. The same map — one scope,
one member — under two different projects is one binding with two providers: refused at
the second in one file, and a composition conflict across files, naming both. Declare it
in one of them. Under one project, or under folders alone, it folds like every grant.

A `google_project_iam_member` map outside a project is written with an empty `project`,
which the provider reads as its own: the grant goes to the project the provider block
names, and the transpile warns at the map. A `google_folder_iam_member` map outside a
folder is refused; write it inside the folder, or name the folder in the map.

**`each` inside a grant map** writes one map per entry of a list param: the scope
attribute and the member keys read the entry (`{each.<field>}` in a key or a string, a bare
`each.<field>` as a value), and a list param stands for the roles. The grants take their
addresses from the scope and the members, so two entries that name one scope and one member
merge into one grant; the entry's label names nothing. The showcase grants a group on every
topic of `event_topics` with one map:

```satz
google_pubsub_topic_iam_member {
  each event_topics by name {
    topic = "${{google_pubsub_topic.{each.name}.id}}"
    "group:gcp-developers@{customer_domain}" = [
      "roles/pubsub.subscriber",
    ]
  }
}
```

The same grant as a **labeled resource** is equally valid, and is the form to
use for a single edge or when the scope differs per member:

```satz
google_storage_bucket_iam_member {
  audit_viewer {
    bucket = "${{google_storage_bucket.audit_logs.name}}"
    role   = "roles/storage.objectViewer"
    member = "group:gcp-auditors@{customer_domain}"
  }
}
```

Memberships stay **out of packs**: packs define groups, humans grant membership.

### 6.6 Folders and hierarchy

Nesting **is** the parent reference — `parent` and `folder_id` follow from the
block a resource stands in:

```satz
google_folder {
  workloads {
    display_name = "Workloads"
    google_folder {
      team_alpha {
        display_name = "Team Alpha"
        google_project {
          alpha_prod {
            name       = "{customer_shortname}-alpha-prod"
            project_id = "{customer_shortname}-alpha-prod-001"
            labels { env = "prod" }
          }
        }
      }
    }
  }
}
```

```hcl
resource "google_folder" "workloads" {
  display_name = "Workloads"
  parent = "organizations/123456789012"
  provider = google.google
}

resource "google_folder" "team_alpha" {
  display_name = "Team Alpha"
  parent = google_folder.workloads.name
  provider = google.google
}

resource "google_project" "alpha_prod" {
  project_id = "acme-alpha-prod-001"
  name = "acme-alpha-prod"
  provider = google.google
  folder_id = google_folder.team_alpha.name
  labels = {
    "env" = "prod"
  }
}
```

Read the two `{ }` bodies inside `alpha_prod` against each other:
`google_folder { … }` is a schema type, so it writes a resource;
`labels { … }` is an attribute, so it writes `labels = { … }`. Same syntax; the
schema decides.

A project may **say** its parent instead of standing in it
(`tests/smoke/yaml/showcase.satz`, "a project whose parent is SAID"):

```satz
params {
  archive_project_folder = "google_folder.infra.name"
}

google_project {
  archive {
    name       = "corp-archive"
    project_id = "{customer_shortname}-archive-001"
    folder_id  = archive_project_folder
  }
}
```

```hcl
resource "google_project" "archive" {
  project_id = "corp-archive-001"
  name = "corp-archive"
  provider = google.google
  billing_account = "012345-6789AB-CDEF01"
  folder_id = google_folder.infra.name
}
```

`folder_id` takes a reference to a folder the estate declares
(`google_folder.<label>.name`) or the id of one that already exists
(`"123456789012"`), and `org_id` takes the organization's id. A value that is
empty says nothing: the node the block stands in decides, which at the top level
is the organization. That is how a pack carries its own parent in a param — the
default says nothing, and an estate that names a folder gets the same project
wherever the pack's `use` line stands.

A top-level folder says its parent the same way
(`tests/smoke/yaml/folder-parent.satz`, ADR 0085):

```satz
params {
  team_folder_parent = "google_folder.workloads.name"
}

google_folder {
  workloads {
    display_name = "Workloads"
  }
  team_alpha {
    display_name = "Team Alpha"
    parent       = team_folder_parent
  }
}
```

```hcl
resource "google_folder" "team_alpha" {
  display_name = "Team Alpha"
  parent = google_folder.workloads.name
  provider = google.google
}
```

`parent` takes a reference to a folder the estate declares
(`google_folder.<label>.name`, or `"${{google_folder.<label>.name}}"`), or the id
of a folder or an organization that already exists (`"folders/123456789012"`,
`"organizations/123456789012"`): a `/` is what makes it an id. Without `parent` a
top-level folder stands under the organization. This is how a pack creates a folder
under one the estate names in a param, and how the entries of a list each name their
own (`each … { parent = "{each.parent}" }`). A folder that is nested takes no
`parent`: the nesting is the parent, and saying both is refused.

A project whose `project_service` names `compute.googleapis.com` is written with
`auto_create_network = false`. Google creates the `default` network, with firewall
rules open to the internet, the moment Compute is switched on in a project where
`compute.skipDefaultNetworkCreation` is not in force, and the provider deletes that
network on create when the attribute is false. An estate that states
`auto_create_network` keeps its value. A project without Compute has no network and
gets no attribute: `false` there would make the provider switch Compute on to delete
it. On a project that already exists the attribute does nothing — the provider reads
it as `true` on import and ignores it on update — so an imported project that enables
Compute plans one in-place change, once, and removes nothing.

### 6.7 Adoption of existing resources

`"import-id"` records the live id so the tool adopts rather than creates. It
is the only adoption surface in the language — the *result* of resolving a
live resource, declarative and visible in `tofu plan` — and it is honored on
every resource the transpile writes:

```satz
google_folder {
  workloads {
    "import-id"  = "folders/123456789"
    display_name = "workloads"
    google_project {
      infra {
        "import-id" = "acme-infra-001"
        project_id  = "acme-infra-001"
        project_service = [
          "logging.googleapis.com",
          { service = "storage.googleapis.com" "import-id" = "acme-infra-001/storage.googleapis.com" },
        ]
      }
    }
  }
}

google_organization_iam_member {
  "group:gcp-org-admins@{customer_domain}" = [
    "roles/viewer",
    { role = "roles/browser" "import-id" = "123456789012 roles/browser group:gcp-org-admins@example.com" },
  ]
}

google_cloud_identity_group {
  gcp_auditors {
    "import-id" = "groups/00abc"
    member = [
      "user:a@{customer_domain}",
      { id = "user:b@{customer_domain}" "import-id" = "groups/00abc/memberships/111" },
    ]
  }
}
```

Every `"import-id"` becomes one `import { to = <address> id = "…" }` block in
`hcl/imports.tf`, addressed exactly as the resource is written (hashed labels
for bindings and memberships included), and is stripped from the resource
body. Where the resource is an *entry* rather than a block — a role in a
grant list, a service in `project_service`, a member of a group — the entry
takes its object form and carries the id there. An IAM binding declared with
and without an id (a pack's grant that the estate adopts) is one resource;
two different ids for the same binding is an error.

An `"import-id"` is text. The empty one, `"import-id" = ""`, adopts nothing: the resource
or the entry is written without an `import` block and created — which is how a pack
that takes an id from a list entry (`"import-id" = each.import_id`) creates the entries
that name none.

You rarely write these by hand: `satz adopt <estate>` resolves the live ids of
everything the estate declares — folders by display name under their parent,
groups by email, organization policies by constraint (activating managed constraints
with `--activate`), any other GCP-assigned id through Cloud Asset Inventory
under the resource's own scope on the row's `match_on` attributes (contacts by
email, alert policies by display name), user-chosen ids from the `import_id`
templates in `presets/import-config.yaml`, IAM grants only when the live IAM
policy of what they are granted on holds them — and `--execute` writes them back: an
`"import-id"` line into a block, the object form into a list entry. A grant the
live policy does not hold is created by `apply` and gets no id. Derived
ids are written too; `tofu plan` verifies each through its import block. It
does not rewrite an entry it cannot find in the source (an interpolated member),
and does not edit a **pristine pack** — packs are upstream-owned, so their
resources come back as hints (`--execute --import`, or fork the pack). A
resolution with more than one live candidate is reported as ambiguous and left
for you to pin.

### 6.8 Estate configuration blocks

`terraform` and `providers` are configuration, not resources. **`terraform` is
required** — an estate without it does not transpile (`Missing 'terraform' block`).
A backend may list both `local` and `gcs`; the transpile writes the ONE that
`deployment_mode` selects (`"local"` / `"cloud"`, see the `migrate` command;
an estate with no `deployment_mode` is `"local"`), never both. Any other value is
an error at the line that binds it, and the transpile refuses. So is `"cloud"` without a
value for `svc_iac_account` or `infra_project_name`: cloud mode runs as the account the
two name, and the error names the one missing. The mode also decides
which identity the estate's live commands run as, so `whoami`, `migrate` and every
command that runs as the estate refuse the same value with the same reason:

```satz
terraform {
  backend {
    local { path = "terraform.tfstate" }
    gcs {
      bucket = infra_bucket_name
      prefix = "hcl/state"
    }
  }
}

providers {
  "google" {
    project               = infra_project_name
    region                = default_region
    alias                 = "google"
    user_project_override = true
    billing_project       = infra_project_name
  }
}
```

**Every `google_project` gets a provider alias.** Beside the blocks the estate
writes, the transpile adds one `provider "google"` per project entity, aliased
`project_<label>`, and every resource written inside that `google_project { … }`
carries `provider = google.project_<label>`. It is the estate's `google`
provider scoped to that project: the same region the estate's `google` block
names — an estate whose block names none gets an alias that names none, and a
regional resource in it writes its own — the same
`impersonate_service_account` in cloud mode, and the project itself as
`project` and as the quota project (`user_project_override = true` with
`billing_project = <that project>`), so the APIs those resources need are the
ones enabled on the project they live in.

### 6.9 `use` — composition

```satz
use "presets/cis/CIS-GCP-Foundation-4.0.satz" # a pack that carries its own types
google_essential_contacts_contact { use "presets/essential-contacts-organization.satz" } # inside a map
use "presets/essential-contacts-organization.satz" as google_essential_contacts_contact # as: same thing
use "showcase-optional.satz" when want_optional # conditionally
use "packs/vm.satz" named web # under a name, with params of its own — below
```

A `use` stands at the top level of a file, in `google_folder { … }` or in a resource
type map. The position decides what the used file's entries are read as and what scopes
the resources it declares:

| where the `use` stands | what the used file's entries are | what scopes them |
|---|---|---|
| the top level of a file | resource type maps, `use` lines | the organization |
| `google_folder { … }` | named folders, `use` lines | the folder the map stands in |
| a resource type map, `google_x { … }` | labeled `google_x` bodies — members, in a grant map — and `use` lines | whatever scopes the map |

`use "…" as google_x` is the third row written flat: the file's entries are the content
of a `google_x` map standing where the `use` stands. It is valid at the top level and in
`google_folder { … }`; inside a resource type map the map's type is the key, and an `as`
naming another type is an error. `google_project { … }` takes projects and no `use`.

**The body of a folder and the body of a project hold the estate's own resources, and
take no `use`.** A pack is used at the top level, where it declares the same resources
whatever else the estate holds; a pack that creates a project names the folder that
project is created in with a param of its own
(`logsink_project_folder`, `mdc_mgmt_project_folder`). A `use` in a node's body is
refused, naming the node and the param to bind:

```text
`use "presets/monitoring/organization-audit-logsink.satz"` stands in the body of `google_folder.infra_folder`, which holds the estate's own resources — a pack is used at the top level of a file. Move the line to the top level. A pack that creates a project names the folder it is created in with a param of its own — `logsink_project_folder` in `presets/monitoring/organization-audit-logsink.satz`, `mdc_mgmt_project_folder` in `presets/integrations/microsoft-defender-for-cloud.satz` — so bind that param to `google_folder.infra_folder.name` in the estate's `params { … }`. Every other pack writes the same resources wherever its line stands
```

A file declares no kind. It is judged by whether its entries fit the position of its
`use`: a pack that declares its own resource types — the CIS baseline and its
extensions, most of the library — is `use`d at the top level, and a file that is a bare
list of labels, like the contacts pack above or `showcase-policies.satz`, is `use`d
inside the map of its type. An entry that does not fit is an error at the `use` line,
naming the entry's line in the used file:

```text
use "presets/cis/cmek.satz" inside `google_folder { … }`: presets/cis/cmek.satz:58 does not belong there — `google_org_policy_policy { … }` opens a map of its own, and directly inside `google_folder { … }` every key is a name — it is read as a folder named `google_org_policy_policy`. A file used inside `google_folder { … }` holds named folders. This one declares its own resource types, so it is written bare, at the top level: `use "presets/cis/cmek.satz"`
```

Each pack states its own line in its header comment, and `presets/docs/` prints it.

**The statements of a used file reach the estate from every position.** Its `params`
join the estate's parameter namespace, where the estate's own binding wins; its
`question`s go to the interview; its `claim`s to the compliance plane; its `notice`s
and `action`s join the estate's; its `hcl` blocks pass through to `main.tf` beside the
resources; its `export`s, `interface`s, `entries` statements and `offers` entries join the
estate's after the `use … when` guard. None of them is written as part of the map the `use` stands in — a bare
list with a `params` block and a `question` is the content of a resource type map, and
the map receives its labeled bodies alone. A file that holds statements and no entry
(`presets/estate-core.satz`, `presets/estate-map.satz`) is `use`d at the top level;
inside `google_folder { … }` or a resource type map it is refused, because it brings
nothing that position takes. `suppress` and `private` are read from the estate's own file: a used
file that carries one is refused.

**An organization-level resource type is written at the top level of a file, and reaches
the organization from wherever that file is `use`d.** A folder, a project, an
organization grant, a Cloud Identity group and a billing grant each hang off something
above the project — the organization, a folder, the Cloud Identity customer, the billing
account — so the position of the `use` does not place them. That is what lets ONE file
declare a project together with the groups that go with it:

```satz
// team-platform.satz
google_project {
  acme_platform_001 {
    project_id      = "acme-platform-001"
    billing_account = billing_account_infra
  }
}

google_cloud_identity_group {
  "platform-admins" { display_name = "Platform Admins" }
}

google_organization_iam_member {
  "group:platform-admins@example.com" = ["roles/monitoring.viewer"]
}
```

`use "team-platform.satz"` creates the project under the organization, and the group and
the grant reach the organization and the Cloud Identity customer. To create the project
in a folder, the file gives it a `folder_id` — a param of the pack, bound by the estate
to `google_folder.<label>.name`. A resource whose type takes a `project` lands in the
project it stands in — an organization policy written inside a project's body gets
`parent = "projects/<id>"`.

**The same type written INSIDE a project's body is refused.** A project is the bottom of
the resource hierarchy, so nothing above it is placed by standing in its body; written
there it would reach the organization anyway, which reads as "in this project" and is
not:

```text
`google_organization_iam_member { … }` stands in the body of a `google_project`, and it belongs to the organization — not to the project. It is written at the top level of a file, the file that declares the project included: one file declares a project together with the organization-level resources that go with it, and those reach the organization from wherever that file is `use`d
```

A folder's body takes them, because a folder has children: a group or an organization
grant written in one reaches the organization exactly once, however many folders declare
it.

**A statement is written at the top level of a file.** Directly inside a resource type
map, `google_folder { … }`, `google_project { … }`, or the body of a folder or a
project, a block whose key is a statement keyword is an error (a `use` is the one
statement that is also an entry, and stands where §6.9 says):

```text
`params` is a Satz statement: it is written at the top level of a file, where it goes to the estate's parameter namespace. Directly inside `google_essential_contacts_contact { … }` it is read as a resource `google_essential_contacts_contact.params`. Move it to the top level of the file; one that really is called `params` is written quoted, `"params" { … }`
```

The same holds for a resource type map written directly inside a map of names
(`google_x { google_y { … } }`, `google_folder { google_x { … } }`): there every key is
a label or a folder name, so the map is refused. Nested blocks of a resource's own
body are the provider's — `action { type = "Delete" }` inside a `lifecycle_rule` is an
attribute block, not the `action` statement.

- **Path** is a plain string, never interpolated. Resolved relative to the using
  file first, then the configured `include_dirs`.
- **`when <param>`** — the file is pulled in only if the param is truthy. A
  skipped file contributes nothing: no resources, no params, no claims, no questions.

A `use` cycle is an error naming the chain; `when` on a param no file declares is an
error, not `false`; an attribute at the top level of a used file is an error.

**In the showcase:** `showcase-pack.satz` declares
`pack_bucket_location = "EU"` and a bucket that uses it; the estate binds
`pack_bucket_location = "europe-west3"` and `use`s the pack bare, so the bucket
writes with `europe-west3` (remove the estate's param and it writes `"EU"`).
`showcase-policies.satz` is a bare list of three policy labels, keyed by
`use "showcase-policies.satz" as google_org_policy_policy`; one of the three is
then removed by `suppress` (§6.10) and one is the subject of a `deviates`
claim (§6.11). `showcase-optional.satz` sits behind `when want_optional`,
declared `false`, and contributes nothing — the smoke run asserts its bucket
is absent.

Composition is a **fold**: two files may contribute to the same resource map
and the results merge. Two files defining the *same address differently* is a
conflict and a hard error naming both source locations.

#### `named` — one pack used several times

```satz
use "vm.satz" named web
use "vm.satz" named db when want_db

params {
  web.vm_name = "acme-web"
  web.vm_zone = "europe-west3-a"
  db.vm_name  = "acme-db"
  db.vm_zone  = "europe-west3-b"
}
```

(`tests/corpus/named-uses/`, where the same pack is also used once without a name. The
showcase, `tests/smoke/yaml/showcase.satz`, uses `showcase-bucket.satz` as `reports` and as
`scratch`; the smoke run's workload estate uses `packs/project-budget.satz` once per project.)

A **named use** is a pack used under a name, with params of its own, so one pack can be
used several times. The pack says that it may be: `multiple` is the last word of its header
(`pack vm version "1.0" multiple`), its author's promise that the cloud names of what it
creates come from its params — two named uses bound differently create two resources, not
one resource twice. A named use of a pack without the word is refused; a pack with it is
used without a name as any other.

- **Where it stands.** At the top level of the estate file, with `when` or without, never
  with `as`. A pack, and a file a pack uses, holds none.
- **Its params.** Every param the pack declares — and every param a file it uses declares, at
  any depth, whatever that file's gate — belongs to the use. The estate binds one as
  `<name>.<param>` in its `params`; the use reads that binding, else the pack's default,
  resolved inside the use. A binding of the same name without the prefix does not reach the
  use. A binding of a param the pack does not declare is refused, naming the pack's params.
- **What it reads besides.** Every other name is read from the estate's namespace as it
  stands at the `use` line, and nothing the use declares reaches that namespace:
  `customer_organization_id`, `default_region` and another pack's param read as they do in a
  pack used without a name, so a pack works in a named use as it stands.
- **Per use.** Its local values are its own. A param declared `none` has no value in the use
  until the estate binds `<name>.<param>`, and the transpile names it so; its shape is read
  where the use reads it. `use … named db when want_db` reads `want_db` from the estate; a
  `when` inside the pack reads the use's params.
- **Addresses.** Every resource the use declares — a resource of a type map, a folder, a
  project, a labeled grant resource — is written as `<name>__<label>`:
  `google_compute_instance.web__vm`, `google_project.web__vm_host`. A reference inside the
  use's files to a resource the use declares names that address —
  `"${{google_compute_disk.boot.self_link}}"` is written `${google_compute_disk.web__boot.self_link}`
  — and so does a text that is a dotted path to one (`google_folder.f.name`); a reference to a
  resource outside the use stays. A claim's witnesses follow the addresses.
- **Grants.** A grant of a grant map is its member, its role and its scope, and is written
  without the prefix: two uses that grant one member one role on one scope write one grant,
  their roles merged. A grant in a folder or a project of the use is on that node.
- **Cloud names** — a machine's name, a bucket's, a project id — are what the use's params
  say; satz changes none.
- **Variables.** A param of the use is written as `<name>__<param>`, with `_` as `-`:
  `variable "web--vm-zone"` in `variables.tf`, described by the param's question, and
  `web--vm-zone = "europe-west3-a"` in `terraform.tfvars`.
- **Contributions.** A file of the use that declares `contributes_<param>` adds its entries to
  the estate's list `<param>`, read inside the use; an entry two uses contribute alike is
  added once.
- **Exports.** A core export of the use's pack (§6.17) is the output `<name>__<export>`: `export
  "bucket" = "${{google_storage_bucket.kept.name}}"` in the use `reports` is the output
  `reports__bucket`, its value `${google_storage_bucket.reports__kept.name}`. Its value is
  resolved inside the use — a param reads the use's, a reference names the use's resource as the
  addresses above do — and it goes wherever a core export goes: `outputs.tf`, every interface
  folder, `satz interfaces` and the interface READMEs.
- **Interfaces.** An `interface "<x>" { … }` block in a file of the use (§6.17) is the use's own
  interface, published as the folder `<name>-<x>` and never common: `interface "project"` in the use
  `books` is the folder `books-project`, which a workload estate reads as
  `"${{interface.books-project.project_id}}"`, and a second use `music` publishes `music-project`. Its
  exports are resolved inside the use as a core export is, and keep their names in the folder; the
  output in the HCL code is `books_project__<export>`. A `use interface "<y>"` line in it names the use's
  own `<name>-<y>` where a file of the use declares `<y>`, else the interface `<y>` of the flat
  namespace, and its `when` reads the use's params. An `each` around an interface expands over the
  use's own list, `<name>-<entry name>`. A use that publishes an interface takes a name without
  `_`: the folder is an interface name.
- **Lists.** A list param of the use's pack is the use's own: the estate binds it as
  `<name>.<list>`, an `each` over it writes one resource per entry of that use's list under the
  use's prefix, and the pack's `entries` statement (§6.17) holds that list, named `web.<list>`
  in its messages. `satz add-entry <estate> web.<list> name=…` writes the entry into the
  estate's `web.<list> = [ … ]`; `satz interfaces` and `satz_add_entry` name the list `web.<list>`,
  with `named`. A `contributes_<list>` from another pack or a request file does not reach it, and
  no interface's README offers it: a contribution adds to a list of the flat namespace by its
  name, and every use of the pack has a list of that name.
- **Questions.** Each question of the use's pack is asked once per use, under the name the
  estate binds (§6.14): `satz questions` reports `web.vm_zone` for the question `vm_zone`,
  answered when the estate binds `web.vm_zone`, its default resolved inside the use, its
  `ask_when` read inside the use; a choice is `web.<choice>` and its options `web.<option>`.
  The interview writes `web.vm_zone = …` into the estate's `params`.
- **Notices.** A notice of the use's pack (§6.15) is acknowledged per use: the estate binds
  `web.<param> = true`, which is no variable. The transpile's message about an open one stands
  at the use's line and names `` `<pack>` named web ``, the check before a command that writes
  to the organization counts each use's, and `satz adopt --execute --import` run over every
  resource binds the acknowledgement of each use whose notice names it.

Refused, each naming the line:

- two resources with one body written by two named uses, or by a named use and the estate —
  one resource in the cloud under two addresses — naming both and the params to bind
  differently; and two whose `import_id` template in `presets/import-config.yaml` renders one
  id from what the estate writes;
- a name that is not a lowercase letter followed by lowercase letters, digits and `_`, holds
  `__` or ends in `_`; a name two named uses carry; a name that is a param, an input or a local
  value of the estate; and, where a named use `<name>` exists, a param, an input or a resource
  label of the estate beginning `<name>__`;
- in a file of the use: `hcl`, an `action`, `inputs`, `interface "<x>" common` (an `each` around
  one too) or an interface file, an `export … = all <type>`, an `offers` entry and a named use —
  a common interface travels into every workload estate's folder, and a use's values are for the
  workload estate its own interface is for;
- a use's interface folder `<name>-<x>` that an interface declared outside the use also names,
  naming both — two declarations of one name are one interface, and the use's values would
  reach the other's readers; and a use whose name holds `_` and whose pack declares an interface;
- an `entries` statement in a file of the use on a list the use does not own;
- a `contributes_<param>` whose list param a named use declares, and a `contributes_<name>.<list>`
  in any file — the estate binds `<name>.<list>` or adds to it with `satz add-entry`;
- a core export of a named use and an interface's export that are one output — the use `web`'s
  `bucket` and the interface `web`'s `bucket` are both `web__bucket`;
- a named use of a preset of the library, or of its `.local` fork: the pack graph offers each
  preset once (§6.16).

Every command reads an estate with a named use:

- `satz presets` lists each named use as an `unmanaged` row of its own with its `named`;
  `satz packs` gives a pack the estate uses under names the list `named`, and counts a read as
  bound by the estate where every use binds `<name>.<param>`.
- `add-preset` and `remove-preset` switch the library's presets in such an estate, and refuse a
  line that uses the preset they switch under a name.
- `merge-presets` repoints a named line at a fork, keeping `named <name>` and its `when`.
- `satz adopt` reads the prefixed addresses; a flat use made a named use is a state move of
  each address. `--execute` writes no `"import-id"` into a file a named use reads — one line
  serves every use — and names `--execute --import` for the resource instead.
- `satz scan` and the adopt table name the use beside the pack line that declared a resource.
- `satz add-entry` adds to a named use's list by its dotted name, `satz interfaces` reports
  the list so with `named`, and `satz check-request` refuses a request to it, naming it.
- The editor completes `<name>.<param>` in the estate's `params`; hover and go-to-definition
  on `web.vm_zone` reach the pack's declaration.

### 6.10 `suppress` — the subtractive channel

An estate declines something a pack provides, without forking the pack:

```satz
suppress google_org_policy_policy "compute-managed-requireOsLogin"
suppress google_organization_iam_member "group:sec@{customer_domain}" role "roles/browser"
```

- Type is the **full** Terraform type name; the label may interpolate. The label and the
  role read the params and local values of the estate's own file: a param a used file
  declares is `unknown param` there.
- `role "<role>"` narrows the suppression to one edge of a grant instead of the
  whole member.
- A grant inside a folder or project is addressed by its node: a bare member
  (`"group:x@…"`) suppresses that member on EVERY node that grants it; a
  node-qualified label (`"shared/prod::group:x@…"`, the folder/project labels
  joined by `/`) suppresses it on that one node. A grant that writes its own
  scope is addressed the same way, by that scope:
  `suppress google_storage_bucket_iam_member "bucket=acme-audit::group:x@…"`.
- `role` on an address that is in conflict (⊥) is an error: suppress the whole
  member, or resolve the conflict.

Against the estate above, the first line removes the policy from `main.tf` and
nothing else changes. Suppressions apply before conflict detection, so
suppressing a conflicted address resolves the conflict.

A suppression that matches nothing is a **hard error**:

```text
suppress google_org_policy_policy "compute-managed-noSuchPolicy" matches nothing — stale suppression (typo or upstream rename)
```

When upstream renames or removes a resource, every estate that suppresses it
fails on the next transpile, so the stale line is removed rather than kept.

### 6.11 `claim` — the compliance plane

Claims are language syntax, read directly from the source by `require` and
`report-compliance`. They leave no trace in `main.tf`.

```satz
claim "cis-gcp" "4.0" "1.4" implements {
  resources = [
    "google_org_policy_policy.iam_managed_disableServiceAccountKeyCreation",
    "google_org_policy_policy.iam_managed_disableServiceAccountKeyUpload",
  ]
  interpretation       = "Service account keys cannot be created or uploaded."
  duty_rotate_existing = "Existing user-managed keys must be removed by hand."
  gcloud_check = [
    "gcloud org-policies describe iam.managed.disableServiceAccountKeyCreation --organization=ORGANIZATION_ID --effective",
  ]
  risk = "A user-managed service account key is a long-lived secret that works from anywhere once it is copied out of the platform."
}
```

```ebnf
claim FRAMEWORK VERSION CONTROL COVERAGE "{" { claim-entry } "}"
COVERAGE    := "implements" | "contributes" | "deviates"
claim-entry := "resources" "=" "[" { STRING } "]"
             | "interpretation" "=" STRING
             | "reason" "=" STRING            (deviates only, required)
             | "duty_" IDENT "=" STRING
             | "gcloud" "=" "[" STRING { "," STRING } "]"
             | "gcloud_check" "=" "[" STRING { "," STRING } "]"
             | "risk" "=" STRING
```

- The three header strings are plain — **no interpolation**; control ids are
  static.
- `resources` are written Terraform addresses. A claim whose witnesses are not
  written is a **broken claim** (‼), never reported as satisfied.
- An organization policy's verdict is its UNCONDITIONAL rule. A conditional rule is an
  exemption — "enforced everywhere except where this tag is bound" — and is reported
  beside the verdict rather than replacing it. A policy with several unconditional
  rules, or a list constraint, yields no verdict at all.
- A claim asserts what its witnesses DO. An `implements` claim naming an organization
  policy that carries `enforce = "FALSE"` or `spec { reset = true }` is a
  **contradicted claim** (‼): the witness exists and discharges nothing. A
  `deviates` claim naming a policy that enforces is contradicted the same way —
  it discloses a non-conformance the estate does not have. `contributes` asserts
  nothing about the value, and a policy whose effect has no single answer — a
  list constraint, several rules — is never contradicted.
- `duty_<name>` records a manual duty; underscores become hyphens in reports
  (`duty_validate_then_lock` → `validate-then-lock`).
- `implements` discharges the control; `contributes` is a necessary part.
- `gcloud`, `gcloud_check` and `risk` state the measure without satz: the gcloud
  commands that meet the control the way the claim's resources do, the commands that
  show whether it is met, and one sentence on what goes wrong without it. Each list
  holds one command per entry; a multi-line command, such as a heredoc that writes a
  policy file, is one triple-quoted entry. Placeholders are uppercase words —
  `ORGANIZATION_ID`, `PROJECT_ID` — because a claim's strings do not interpolate. An
  empty list is refused; a claim without a route leaves the attribute out. They write
  nothing and decide no verdict: `require` and `report-compliance` carry them in the
  `measures` of each control, and a changed text never forks an estate's pack.

The catalog the claim is judged against is data
(`presets/catalogs/cis-gcp-4.0.yaml`): control ids, this project's own
paraphrases, and an `automatability` (`technical` / `partial` /
`organizational`) — never framework prose, which is license-restricted.

A duty is where the claim records what code cannot do. From the shipped pack:

```satz
claim "cis-gcp" "4.0" "4.4" implements {
  resources         = ["google_org_policy_policy.compute_managed_requireOsLogin"]
  interpretation    = "OS Login is required, so VM SSH access is governed by IAM rather than metadata keys."
  duty_existing_vms = "Enforcing OS Login can cut existing SSH access patterns; verify before enabling on an organization with running VMs."
}
```

Until that duty is attested (§8), the control reads ◐ *partial (open duty)* —
witnesses present, human step outstanding.

**`deviates` — declining a control**

```satz
claim "cis-gcp" "4.0" "4.4" deviates {
  resources     = ["google_org_policy_policy.compute_managed_requireOsLogin"]
  reason        = "A service here depends on metadata SSH keys; enforcing OS Login breaks it."
  duty_reassess = "Re-assess when that service supports OS Login."
}
```

`reason` is **mandatory** on a deviation and **rejected** on the other kinds.
Leave it out and the transpile stops:

```text
claim … deviates: reason = "…" is required (a deviation is a disclosed decision, and the report carries the reason)
```

Witnesses are optional here — the resource may be present-but-not-enforcing, or
absent because the estate suppressed it — but any witness the claim *does*
declare must still be written, so deleting the policy outright reports a broken
claim, not a deviation. A deviation renders as ⚠ with its reason, is counted
separately, and does **not** fail the `require` gate. It outranks the claims it contradicts
and can be declared by a pack fork or by the estate itself.

### 6.12 `hcl` — raw passthrough

```satz
hcl {
  resource "google_compute_address" "legacy" {
    name   = "legacy-ip"
    region = "europe-west3"
  }
}

hcl trust "reviewed 2026-08-24, provider gap for static IPs" {
  resource "google_compute_address" "legacy_trusted" {
    name   = "legacy-ip-2"
    region = "europe-west3"
  }
}
```

The body is captured verbatim, is **never interpolated**, and bypasses the fold,
so the compliance plane cannot see into it. The reason after `trust` is read as written
up to the next `"`: it takes no escape and stands on one line. Every transpile says so:

```text
warning  hcl-passthrough  satz/main.satz:14
    raw HCL passthrough (4 lines) written verbatim — opaque to the compliance plane; no claim
    can cover it. Add `hcl trust "<reason>" { … }` once reviewed.

info     hcl-passthrough  satz/main.satz:21
    raw HCL passthrough (4 lines) — trusted: reviewed 2026-08-24, provider gap for static IPs

1 warning, 1 info
```

and so does the output:

```hcl
# --- raw HCL passthrough from satz/main.satz:21 ---
# Opaque to the compliance plane: no claim covers what is written here.
# trusted: reviewed 2026-08-24, provider gap for static IPs
resource "google_compute_address" "legacy_trusted" {
  name   = "legacy-ip-2"
  region = "europe-west3"
}
```

The transpile enforces the opacity: the compliance plane reads the *transpile's manifest*
— the resources the transpile itself built — never the rendered `main.tf`, and
the passthrough is appended to the text after the transpile writes it. A resource that
exists only inside `hcl { … }` is therefore applied but is **not a witness**; a claim
that names it reports **‼ broken claim**, exactly as if the resource were
missing.

#### Running a script from inside the apply

Because the body is verbatim Terraform, the passthrough is also the way to put a
script *in the dependency graph* — the one thing [`action`](#613-action--a-step-with-no-provider-resource)
cannot do:

```satz
hcl trust "SCC enablement has no provider resource (google 7.14.1)" {
  resource "terraform_data" "scc_services" {
    triggers_replace = [var.customer_organization_id]
    provisioner "local-exec" {
      command = "${path.module}/../presets/scc/scc-enable-all.sh --organization ${var.customer_organization_id} --apply"
    }
  }
}
```

This orders the script against satz-written resources through ordinary HCL
references, which nothing else here can. It also has costs:
`tofu plan` cannot show what the script will do, a failure taints state and has
to be cleaned up by hand, the script runs on whichever machine runs `apply`, and
the block is invisible to the compliance plane like any other passthrough.
Use it only when a step has to happen *between* two resources in one apply;
otherwise declare an `action`, which `run-actions` prints, selects by name and
runs in the operator's terminal.

### 6.13 `action` — a step with no provider resource

Some cloud steps cannot be declared at all. Security Command Center service
enablement is one: provider 7.14.1 has 35
`google_scc_*` / `google_securityposture_*` types and **none** of them is service
enablement or tier activation, so no language satz transpiles can express it. The
step is still part of the deployment.

`action` names such a step, binds it to a script, and builds its arguments from
the estate's own parameters:

```satz
action "scc-services" {
  reason       = "SCC service enablement has no provider resource (google 7.14.1)"
  run          = "scc-enable-all.sh"
  args         = ["--organization", "{customer_organization_id}"]
  execute_args = ["--apply"]
  phase        = "before-apply"
}
```

The library ships this action as a pack:
`use "presets/scc/scc-service-enablement.satz"` binds it. The declaration above
is that pack's, with its `reason` shortened.

| key | required | meaning |
|---|---|---|
| `reason` | yes | Why this is not a resource. Quoted back in every warning. |
| `run` | yes | The script. Resolved relative to the directory of the file that **declares** it — so a pack that ships a script is self-contained — then against the include dirs, exactly as a `use` path is. In a `use`d file — a pack — it names a file in that file's own folder or below it: an absolute path, or one that `..` takes out of the folder, is refused. The estate file's own action takes both. Never interpolated. Its extension decides how it is launched: a `.py` runs through `uv run --script`, anything else is spawned as a program. |
| `args` | no | Always passed. `{param}` interpolates; an unknown param is a hard error. |
| `execute_args` | no | Appended **only** under `--execute`. This is where a script's `--apply` lives. |
| `phase` | no | `before-apply` for a prerequisite, `after-apply` for a step that needs what the apply created. Default `after-apply`. It orders the run and selects with `--phase`; `satz apply` does not run actions — see below. |

#### Which phase, and what `phase` does not do

The two values answer one question: does this step have to happen **before** the
estate exists, or **after**?

**`before-apply` — a prerequisite.** The step has to be true before the apply can
succeed, so it cannot wait for it. Enablement is one: the SCC pack above
turns the services on ahead of the resources that depend on them.

**`after-apply` — the step needs what the apply created.** It cannot run earlier,
because the thing it operates on does not exist yet. A per-project setting with no
provider binding is the plain case — it cannot be applied to a project the apply
has not created:

```satz
action "seed-project-settings" {
  reason       = "the setting has no provider resource, and the project it targets is created by this estate"
  run          = "../scripts/seed-settings.sh"
  args         = ["--project", "{infra_project_name}"]
  execute_args = ["--apply"]
  phase        = "after-apply"
}
```

`after-apply` is the default, so the second form needs no `phase` line at all;
write it when it helps a reader, and write `before-apply` whenever the step is a
prerequisite.

**What `phase` does not do:** it does not run anything around `satz apply`.
`satz apply` does not run actions and does not check that a `before-apply`
action ran. The value orders the run (`before-apply` first, then declaration
order) and selects with `--phase before-apply|after-apply`; the operator runs
each phase around the apply:

```bash
satz run-actions estate.satz --phase before-apply --execute
satz apply
satz run-actions estate.satz --phase after-apply --execute
```

**Nothing here runs while transpiling.** The output of `transpile` depends only on
its sources, so the corpus snapshots, `check-presets` and the auto-fork
transpile-identity check compare like with like, and transpiling a cloned estate
runs no script. An action is inert
until [`satz run-actions`](../README.md#run-actions-run-actions) is invoked.

**An action writes nothing and can carry no claim.** It is not in `main.tf`, not
in the transpile's manifest, and no `claim` can name it — the same opacity `hcl`
has, with execution on top. satz records that the step exists and never says
what it did; nothing about an action reaches `report-compliance`.

Every transpile of an estate that declares one says so, and unlike `hcl trust`, a
`reason` does not downgrade the warning, because an action executes a script:

```text
warning  action  presets/scc/enable.satz:12  scc-services
    `satz run-actions` will execute enable.sh — a pack declares it
      reason: SCC service enablement has no provider resource (google 7.14.1)

info     action
    --no-pack-actions ignores pack-declared actions, --no-actions disables all execution, `satz
    silence add action --reason "…"` leaves these messages out of the output.

1 warning, 1 info
```

A pack may declare an action, and the warning says when one did. The two
switches exist because `get-presets` downloads packs from a public repository. A
downloaded script arrives without its executable bit, and satz does not set it;
the error names the `chmod +x` to run once the script has been read. A `.py`
action needs no bit, because uv reads the file.

Names are unique across the estate. Two actions answering to one name is a hard
error naming both files, the rule the ⊕ fold already applies to a repeated
address. An action inside a pack that `use … when` switched off is never
collected at all.

#### When an action runs, and how

**Only `satz run-actions` executes one** — not `transpile`, not `plan`, not
`apply`. `phase` orders the run and selects with `--phase`; it does not make
anything happen around an apply.

When `run-actions` does run, in this order:

1. **The estate is transpiled first.** If it does not transpile, nothing runs: the
   command lines are built from its params.
2. **`{param}` resolves** against the finished namespace. An unknown param is a
   hard error, never an empty argument.
3. **The executable is located** relative to the directory of the file that
   declared it, then against the include dirs — the same search a `use` path
   gets.
4. **Every action is located and checked before any one is spawned** — it exists,
   and it can run: a script satz spawns directly is executable, and `uv` is on PATH
   for a `.py` one. A missing `+x` on the fourth script stops the run before the
   first three change the organization.
5. **Each is spawned**, in phase order (`before-apply`, then `after-apply`) and
   declaration order within a phase — the estate's own actions first, then
   `use`-visit order.
6. **A non-zero exit stops the run** and satz exits with that code. The
   remaining actions do not run.

#### Writing a script for an action

**Write an action in Python**, unless a shell script is genuinely simpler for the
job. satz ships for Windows as well, and a `.sh` action is refused there before the
spawn — the message names the `bash …` to run it by hand from Git Bash or WSL. A
`.py` action runs on every platform, from one file.

What satz provides to a script:

| | |
|---|---|
| **interpreter** | The extension decides. A `.py` file is spawned as `uv run --script <file> <args>`, so it runs everywhere satz does and declares its own dependencies in PEP 723 inline metadata, which uv resolves. Anything else is spawned as a program and runs under whatever its shebang says — `sh`, `bash`, or a native binary. |
| **`uv`** | Required for a `.py` action, and looked for on PATH with every other check before the first action is spawned. Without it the run is refused naming the script; satz does not fall back to a `python` or `python3` on PATH, which is a different interpreter with different packages. |
| **executable bit** | Required for a script satz spawns directly; satz does not set it, and the error names the `chmod +x`. A `.py` action needs none — uv reads the file — so a Python action a pack shipped runs as `get-presets` downloaded it. |
| **working directory** | Always the directory holding `config.toml`, whatever directory the operator invoked satz from. Never assume the caller's cwd. |
| **arguments** | `args`, plus `execute_args` appended under `--execute`. |
| **environment** | Exactly five variables: `SATZ_ACTION` (the name), `SATZ_PHASE`, `SATZ_MODE` (`check` or `execute`), `SATZ_ESTATE` (the estate file), `SATZ_HCL_DIR`. Params are **not** exported — anything a script needs must be named in `args`, so the declaration is the complete record of what the action was told. |
| **exit code** | `0` is success. Anything else stops the run and becomes satz's exit code. |
| **stdout / stderr** | Inherited, so the script's output is the operator's output. satz does not capture, parse or store it. |

Put the form that **reads** in `args` and the flag that **writes** in
`execute_args`: `run-actions --check` then runs the script's own dry run, and only
`--execute` lets it write. Whether the `args` form has side effects is up to the
script; satz cannot see what a script does.

A script written to that contract. `tests/smoke/scripts/showcase-action.py` is
this shape with a few extra echoes the smoke matrix asserts on, and CI runs it on
every pull request and every push to `main`:

```python
# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
import argparse
import os
import sys

# Dry run unless the estate's execute_args said otherwise. The flag is the
# script's own, not satz's: satz only decides whether to pass it.
p = argparse.ArgumentParser()
p.add_argument("--organization", required=True)
p.add_argument("--apply", action="store_true")
a = p.parse_args()

print(f"action {os.environ['SATZ_ACTION']} ({os.environ['SATZ_MODE']}) on organizations/{a.organization}")
if not a.apply:
    print("DRY RUN — re-run with --execute to write.")
    sys.exit(0)

# … the work. A non-zero exit here stops the whole run.
```

`presets/scc/scc-enable-all.sh` has the same shape — dry run by default,
`--apply` to write, non-zero on any failed call. It lives under `presets/`
rather than `scripts/` because `get-presets` downloads only `presets/**`, and the
action must find its script in the estate's copy of the presets. See
[`docs/housekeeping.md`](housekeeping.md#presetssccscc-enable-allsh--security-command-center-services).

### 6.14 `question` — what to ask, and what the answer costs

A pack declares its params, its claims — and what a human must be asked before
those params can be filled. Metadata: a question writes nothing, never enters the
fold, and never reaches the transpile's manifest.

```satz
params {
  customer_shortname         = none
  default_region             = "europe-west3"
  deploys_regional_resources = true
}

question customer_shortname {
  prompt   = "Short name identifying this customer"
  why      = "Project ids, bucket names and group prefixes derive from it, and those ids are globally unique."
  reversal = recreate
  blast    = none
}

question default_region {
  prompt    = "Which region should regional resources default to?"
  reversal  = state_surgery
  blast     = low
  recommend = "europe-west3"
  ask_when  = deploys_regional_resources // optional: only ask when that param is true
}
```

**Two costs.**
`reversal` is what changing the answer does to the *estate* — `edit`,
`state_surgery` or `recreate`. `blast` is what it does to the *running
organization* — `none`, `low` or `high`. They are independent: enforcing OS Login
is one boolean to reverse and cuts every existing SSH path. An answer is only
safely deferred when both are low.

`why` is **required** where `reversal = recreate` or `blast = high`, so that when
satz refuses or warns it can quote the pack's own sentence rather than a generic
one — the same rule that makes `reason` mandatory on a `deviates` claim.

**An empty answer that means something.** `""` is a value: a pack default `""` is offered
like any other, `--accept-defaults` binds it, and a bound `""` is an answer. A question
whose param may be `""` says what `""` means with `empty = "…"`, and `satz questions`, the
interview and the decisions sheet show the meaning beside it. A param the pack cannot know
is declared `none` (§6.3), not `""`. `empty` belongs to a question about one param; a
choice's "none" is its empty answer.

```satz
params {
  team_folder_name = ""
}

question team_folder_name {
  prompt   = "Display name of a folder for the team"
  reversal = edit
  blast    = none
  empty    = "no team folder"
}
```

`recommend` is the answer the pack would give. The interview prints it where it
differs from what is on offer; what Enter accepts, and what `--accept-defaults`
binds, stays the `params` default — so a pack can recommend switching on a service
that costs money without any bulk run switching it on.

**A question must be declared in the file that declares its param.** Questions are
absorbed after the `use … when` guard, exactly like claims — so a question that
*gates* a pack cannot live in the gated pack, or it would be invisible until the
answer was already yes. satz refuses it at parse time.

#### An exclusive choice

```satz
params {
  group_model_flat  = true
  group_model_split = false
}

question oneof group_model {
  prompt   = "Which security-group model does this customer run?"
  why      = "Splitting network authority out later means a new group, membership moves and re-granted roles."
  reversal = state_surgery
  blast    = low
  required = true // exactly one, rather than at most one
  option group_model_flat { label = "Flat — network authority sits with project admins" }
  option group_model_split { label = "Split — a separate network-admins group" why = "For a distinct network team." }
}
```

The options name **existing boolean params**, so an answer set stays a plain param
map and a question never becomes a second way to set a value. satz refuses two
true branches, naming the choice and both params.

A choice that is not `required` has one more answer: none of its options. `satz
interview` offers it as `0) none`, the MCP tool `satz_interview` takes `"none"`, and
either binds every option `false`; while no option is on, `none` is what the choice
offers. So a required choice needs two options and one that is not required needs one
— the option and none are its two answers:

```satz
params {
  notice_pubsub = false
}

question oneof notice {
  prompt   = "How do the projects hear that a value changed?"
  reversal = edit
  blast    = low
  option notice_pubsub { label = "Pub/Sub — a message on a topic" }
}
```

`required` is checked at transpile and only when the choice applies —
a required choice whose `ask_when` param is false has no missing answer. `satz
questions` never refuses a required choice with no branch set: it reports it as
unanswered and blocking, which is what an interview needs in order to ask it.

Composition follows from that: a choice between two packs is two booleans plus the
`use … when` that already exists.

#### Where they show up

- `satz questions <estate> --format … --out <file>` — every question its packs contribute
  with its state:
  `answered` when the estate's own `params {}` binds the param to a value (accepting a
  default is an answer, written as the default; an estate's `none` binds nothing),
  `unanswered` with the default a pack offers — another file's where the asking pack
  declares `none` — or `blocking` when no file gives a value or the default is built from
  a param still open, `not-applicable` when its `ask_when` is false. `--unanswered` is the worklist, `--format markdown` the decisions sheet
  and `--format xlsx` the workbook a customer fills in. Each param question carries its
  `shape`: the shape of the default a file gives the param, else of where the param is read
  (§6.3), else of the question's `recommend`.
  Offline. The walk is schema-free; the provider schema in `schema_dir` is read only when a
  param no file gives a value is read inside a resource, and a missing schema is then
  refused as the transpile refuses it.
- A question of a named use (§6.9) is asked once per use and reported under the name the
  estate binds: the subject `web.vm_zone`, with `named` (`web`) and `param` (`vm_zone`, the
  pack's own name) beside it; a choice's options are `web.<option>`. It is answered when
  the estate binds `web.vm_zone`. The decisions sheet has a section per use, headed
  `web — packs/vm.satz`, and the workbook a `use` column, empty for a question of a pack
  used without a name.
- A transpile **refuses a question it reads that is not answered** and asks a param no
  file gives a value: one error per question, at the question, naming the param, its
  prompt and how to answer it (§6.3). `satz questions` and `satz interview` read no
  transpile and work on such an estate.
- `bootstrap` and `transpile --apply` **refuse while a question is unanswered**, read or
  not; `--dry-run` and `--plan` warn about one the transpile does not read. `satz interview` asks and writes the answers —
  [satz interview](interview.md).
- `satz doc-presets` gives each pack a **Questions** section.
- A question's `prompt` becomes the `description` of the generated
  `variables.tf` variable — the pack already wrote the one-line sentence.
- `check-presets` reports a pack whose questions changed as **`questions`**, not as
  drift: what the pack writes is byte-identical, so the estate is not forked, and the
  change — a `recreate → edit` downgrade included — is still listed. Questions are
  canonicalized separately from the body for that reason.

### 6.15 `notice` — the command a pack asks for once it is on

A pack that needs one step taken after it goes into an estate names it here. satz shows
the notice when the pack is switched on, and keeps showing it until the estate binds the
notice's param `true`.

```satz
pack showcase_pack version "1.0"

params {
  pack_bucket_location = "EU"
  pack_bucket_adopted  = false
}

notice pack_bucket_adopted {
  text     = "The bucket may already exist in the project — creating it again fails. Import what is live first."
  run      = "satz adopt <estate> --execute --import"
  severity = error
}
```

| key | value | meaning |
|---|---|---|
| `text` | a string | what to do and why, as the operator reads it. Required |
| `run` | a string | the command to run. Required |
| `severity` | `error` \| `warning` \| `info` | what an open notice holds back: an `error` refuses every command that writes to the organization, a `warning` is printed and the run goes on, an `info` waits for nothing. `warning` where the pack declares none |

**The binding is the acknowledgement.** The pack declares the param `false`; the estate
binds it `true` when the command has run, in its own `params {}` — the same record an
answer is (§6.14, [ADR 0006](adr/0006-an-answer-is-a-param-the-estate-binds.md)). Git says
who and when, a second operator and CI read the same state, and there is no local file
beside the estate.

**A notice belongs in a pack, and its param is the notice's alone.** It is declared in
the same file, as `false`, and no `question` asks it — an acknowledgement is not a
customer decision. The param is never written: it is in no `variables.tf` and no
`terraform.tfvars`, so binding it moves nothing in the plan. `satz preset-graph` refuses a
library where another pack declares or reads it, or where a notice sits on the bootstrap pack
or the map, which nothing switches on.

#### Where they show up

- **When the pack is switched on** — a yes in `satz interview`, `satz add-preset`, or
  `merge-presets` bringing the pack in — the notice is printed once, and the MCP tools
  `satz_interview` and `satz_add_preset` return it in `notices`.
- **Until it is acknowledged** the transpile warns at the estate's `use` line of the pack —
  a `notice` message whose subject is the param and whose `fix:` line is the pack's `run`,
  with the estate's file name where the pack wrote `<estate>` —
  and every command that writes to the organization — `transpile --apply`, `bootstrap`,
  `run-actions --execute`, `migrate` — refuses while a `severity = error` notice is open.
  `--plan` and `--dry-run` transpile, print the message and go on.
- `satz adopt --execute --import` **acknowledges the notices that name it** when the run
  covers every resource type and nothing failed: it binds their params itself.
- **In a named use** (§6.9) a notice is acknowledged per use, by `<name>.<param> = true`: the
  message names `` `<pack>` named <name> `` at the use's line and its subject is the dotted
  param, and `satz adopt --execute --import` binds it for each use.
- `satz presets` lists each pack's notices with their state, and `satz doc-presets` gives a
  pack a **Notices** section.
- `check-presets` reports a pack whose notices changed as **`questions`**, not as drift:
  a notice writes nothing, so a reworded one never forks an estate.

### 6.16 `offers` — what the library offers an estate

`presets/estate-map.satz` — the map, `pack estate_map` — carries one `offers` entry per
pack in the library. The entry says what an estate's line for that pack looks like and
where it goes; the entries' order is the order the packs can be adopted.

```satz-fragment
offers "presets/essential-contacts-organization.satz" {
  when  = use_essential_contacts
  phase = "once the estate runs as the service account — one contact for Google's notices"
  block = "google_essential_contacts_contact"
}

offers "presets/monitoring/organization-audit-logsink.satz" {
  when  = use_audit_logsink
  phase = """once the estate runs as the service account — the audit archive, which every later
logging pack points at"""
}

offers "presets/cis/cloud-sql-dry-run.satz" {
  when     = cis_cloud_sql_hardening_dry_run
  excludes = ["presets/cis/cloud-sql.satz"]
}
```

| key | value | meaning |
|---|---|---|
| `when` | a param | the gate the pack's line carries (`use "…" when <param>`); every entry but the map's own has one |
| `phase` | a string | opens a group of lines: what has to be finished before they can go in, written as the comment above them |
| `block` | a resource type | the line is written inside that resource type map (`google_essential_contacts_contact`), for a pack that is a bare list of labeled bodies; a value naming a node of the estate is refused |
| `by_hand` | a string | satz writes no line for the pack; the string says how it is used. Takes no `phase` and no `block` |
| `requires` | a list of pack paths | packs this one needs in a way its params do not show |
| `excludes` | a list of pack paths | packs this one never goes in beside |

An entry writes nothing and the transpile never reads one. An `offers` entry anywhere but
in `pack estate_map` is refused at parse time.

`satz preset-graph` reads the entries and writes `presets/pack-graph.json`: every library
file as a node, and the edges between them. Most edges are derived from the packs — a
param one pack reads or contributes to and another declares (`data`), a gate a pack
declares for another (`gate`), an `ask_when` (`asks`), the options of one `question oneof`
(`excludes`) — so
`requires` and `excludes` on an entry name only what the packs cannot show, and
`preset-graph` refuses a declared edge it derives, and an offered pack whose header says
`multiple`: the map offers a pack once, to an estate that uses it once. A `data` edge from a READ also puts the
reading pack's line after the declaring pack's; one from a contribution does not, because
a contribution is merged before the transpile walks anything. Several `requires` on packs that exclude
one another are one requirement: any of them meets it.

The estate commands read that file from the estate's `presets_dir`, and one pack logic
answers them all (`src/preset_lines.rs`). `init` and `interview --create` write the pack menu
from it. `satz presets` reports every node as the estate has it: the gate's answer and
default, the line — `active`, `ungated` (active without `when <gate>`), `commented`,
`absent`, `forked` (naming the `.local` fork) or `misplaced` (outside the block the graph
places it in) — whether the pack creates anything, what it requires and what requires it; a `use`
the graph does not know is `unmanaged`, a named use with its `named`. `satz add-preset` and `satz remove-preset` switch a
pack on or off by its gate or its path. A yes in the interview switches a line on as
`add-preset` does, and `merge-presets` writes the lines the estate lacks from the graph of
its pristine source. An active line of a gated pack that has no `when` is a transpile
message naming the line to write ([workflows](workflows.md#when-a-pack-line-has-no-gate)).
Every line satz writes goes where the graph's order puts it: after
the line of the pack before it in the same place, inside the block the graph names, after
the estate-core line — or, in an estate without one, after its top-level `params`.

A gate's value is the estate's own binding, else the default in the file that declares
it while that file is used. What a pack needs is read from the edges: its `requires` are
one requirement, each `gate` edge one, the map one when the map declares its gate, and
each set of `data` params one. Any pack of a requirement meets it; a `data` requirement is
also met when the estate binds the params the pack reads, or every param of the pack whose
default reads them — the runner grant with `ci_runner_service_account` bound to a runner
that another estate runs. An `asks` edge decides when a question is asked and is no
requirement.

The transpile reports, from the same logic: a gate **the estate itself binds** `true` whose
line is commented or absent — skipping a line written `by_hand`, and counting a pack as
used when an `excludes` neighbor on the same gate is. A default in the map or in a pack
is the library's proposal and not this estate's answer, so a skeleton that has answered
nothing transpiles clean at every validation level and `satz presets` is where the proposals
are read. Then: an active line of a gated pack without its
`when`, where the gate is declared; a pack that creates resources while something it needs is off;
and, as an error before the fold, two packs on two gates that exclude one another both
deploying — a dry-run twin beside its enforcing pack named as the decision it is. A transpile that stops
on `unknown param` adds the requirement that is off, inside the refusal itself, so the
file and line it names stay with it and an editor marks that line. With no graph there,
the transpile notes it once and skips those checks.

`check-presets` reports a map whose entries changed like one whose questions changed:
the map writes the same, so the estate is not forked, and the change is listed.

### 6.17 `export` and `interface` — what the estate publishes to the workload estates beside it

A **workload estate** is an estate that depends on parts of another estate's interface. It
has its own repository, config, state and pipeline, and it may be maintained by a
different team; it is written in HCL or in Satz. The estate whose interface it reads is
the **organization's estate**. "Project" always means a cloud project
(`google_project`), never such an estate.

`export` names a value workload estates read; `interface` groups the ones one workload
estate reads. Each export is an output of the HCL code (`hcl/outputs.tf`, read with `tofu output`)
and a value of the generated interfaces under `interfaces/outgoing/`, beside `hcl/`
([workflows: workload estates beside the estate](workflows.md#workload-estates-beside-the-estate)).

```satz
export "customer_domain"      = customer_domain description "The customer's primary domain"
export "infra_project_id"     = "${{google_project.infra.project_id}}" description "The infrastructure project"
export "infra_folder"         = "${{google_folder.infra.name}}" description "The infrastructure folder, folders/<number>"
export "infra_project_number" = "${{google_project.infra.number}}"
export "audit_bucket_url"     = "${{google_storage_bucket.audit_logs.url}}"
export "regions"              = [default_region, "europe-west4"]

export "folders" = all google_folder description "Every folder, by label"
export "buckets" = all google_storage_bucket

interface "audit" common {
  export "audit_bucket_name" = "${{google_storage_bucket.audit_logs.name}}" description "The audit log bucket"
}

interface "archive" {
  use interface "audit"
  export "archive_project_id"     = "${{google_project.archive.project_id}}" attach ["google_project_iam_member"] description "The project's Google project"
  export "archive_project_number" = "${{google_project.archive.number}}"
}
```

(`tests/smoke/yaml/showcase.satz`.)

- **An export outside every `interface` block is a core export.** Every interface
  carries it, so each workload estate's own interface is complete on its own, and the interface
  `core` carries the core exports alone.
- **An export inside `interface "<name>" { … }`** belongs to that interface — and to every
  interface that uses it. The block holds `export` statements and `use interface` lines,
  and nothing else. The name is a folder name: lowercase letters, digits and `-`,
  starting with a letter; `core` and `common` are refused. An interface declared in two
  files is one interface, and their exports merge; one file declares it once.
- **Common or one workload estate's.** An interface is **common** when the block says so —
  `interface "<name>" common { … }` — or when a pack declares it outside an `each` and outside a
  named use; `core` is common too. An interface of a named use is the use's own, the folder
  `<use>-<name>` (§6.9), and `common` is refused there. `interfaces/outgoing/common/`
  holds the common interfaces alone, and every
  workload estate's folder carries all of them. Every other interface is one workload
  estate's own, and only that workload estate's folder carries it. A common interface uses
  only common ones: one that uses a workload estate's interface is refused, naming both,
  because every workload estate's folder would carry that workload estate's values.
- **`use interface "<name>" [when <param>]`**, or `use interface ["<a>", "<b>"] [when
  <param>]`, inside an interface block puts the exports of the named interfaces into
  this interface too, and those of every interface they use in turn. A shared set — the
  network values a pack publishes as `interface "network"` — is declared once, and each
  workload estate whose interface uses it receives it. `when` gates the line as it gates a pack
  line: a false param brings nothing, and a param no file declares is an error. The name
  is an interface some file of the estate declares, never a path, so no tool that reads
  `use "<path>"` lines treats it as a pack. Refused: a name no file declares (listing
  those that are), `core` (every interface carries it), a cycle (naming the chain), and
  two exports of one name reaching one interface from two interfaces (naming both
  files). An interface of `use interface` lines alone is an interface of its own. The
  README's `From` column names the interface each value comes from; in the HCL code
  each export stays one output, `<interface>__<export>` of the interface that declares
  it.
- **The export's name** is the HCL output's name: lowercase letters, digits and `_`,
  starting with a letter, and no `__`. A workload estate written in HCL reads it as
  `module.satz.<name>`, one written in Satz as `"${{interface.<folder>.<name>}}"`, by the
  name of the interface folder it took (below). An interface's
  export may not take a core export's name: every interface carries both, and the
  transpile refuses it naming both files. A core export of a named use is the output
  `<name>__<export>` (§6.9).
- **The value** is a param, a literal, a list of them, or a string that carries
  `${{type.label.attribute}}` references to resources the estate writes. An estate that
  reads an interface folder may pass on a value it read: `export "lake_project" =
  "${{interface.data-lake.project_id}}"` publishes the value itself, and a read that is
  refused in a resource is refused here, at the export's line. An object is
  refused. A reference names something the estate writes, or the transpile refuses it at
  the export's line, listing the labels of that type that are written; `${{…}}` that is
  not a `type.label.attribute` of a `google_*` resource is refused.
- **`all <resource type>`**, on one line, in place of a value publishes every resource of that type the
  estate writes, as one map keyed by satz's resource label (the `<label>` of
  `<type>.<label>`): a workload estate reads `module.satz.folders["infra"]`, and a new folder is a new
  key without a new export. Each value is the attribute `presets/interface-lookups.yaml`
  names for the type under `all` — a folder's `name` (`folders/<number>`, looked up), a
  Google project's `project_id`, a bucket's `name`, a service account's `email`, a network's or a
  topic's `id` — static where satz writes it, a lookup where the cloud knows it. A type the
  table has no row for is refused, listing the rows; a type the estate writes none of is an
  empty map. The README lists the map's keys. `all <type> under <folder or project>`
  (`all google_project under google_folder.team_a`) keeps the resources placed under that
  folder or project, at any depth — through `folder_id`, `parent` or `project`, by
  reference or by the project id — and refuses an address that is no folder or project
  of the estate. A resource whose body says `private = true` is left out of the map and
  out of everything written for a workload estate, and an export whose value names it is refused:
  the state bucket and the estate account of the estate `satz init` writes carry it.
  `private <type>.<label>`, a statement of the estate's own file, does the same for any
  resource — a pack's too, without forking the pack; one the estate does not write is an
  error, and a used file that carries one is refused. A label is a key workload estates index by,
  so a pack version that renames one is a breaking change for them.
- **`description "…"`** follows the value on the same statement and becomes the
  output's `description` and the README's.
- **`attach ["<resource type>", …]`** follows the value too, before or after the
  description, and makes the export an attach point: the attachment resource types a
  workload estate may create in its own state against the exported object — a
  `google_compute_shared_vpc_service_project` on a host project, a
  `google_access_context_manager_service_perimeter_resource` on a perimeter, a
  `google_<node>_iam_member` on a node. A type `presets/attach-points.yaml` has no row for
  is refused, listing the rows. The transpile refuses the estate's own authoritative form of
  a membership a workload estate attaches to: a perimeter whose `status.resources` the estate sets or
  whose `lifecycle` does not ignore `status[0].resources`, and a `google_<node>_iam_policy`
  or `google_<node>_iam_binding` on the node a member grant attaches to. The README's
  capability table lists each export with what it takes; `satz check-consumer` holds a
  workload estate's HCL to it, and a workload estate's own transpile holds its resources to it
  ([workflows](workflows.md#writing-to-shared-infrastructure)).

**Known now, or looked up.** Per reference, the transpile decides what the value is:

| the attribute | the value in `interfaces/outgoing/…/<name>/` |
|---|---|
| a param or a literal | the literal |
| an attribute satz writes on the resource — a `project_id`, a `name`, a `display_name` | the literal satz writes |
| an attribute derived from ones satz writes — a service account's `email`, a bucket's `url`, a topic's `id` | the literal |
| an attribute only the cloud knows — a folder's `name`, a Google project's `number`, a network's `self_link` | a `data` source that reads the resource back by what satz writes on it, through the workload estate's own provider and estate account |

The derivations and the lookups are the table `presets/interface-lookups.yaml`, transpiled
into satz: per resource type, the data source, the keys it is looked up by, the read
permission the lookup needs, and the attributes it yields. A key that is itself known
only to the cloud chains to that resource's lookup: a folder inside a folder is looked up
under its parent's lookup. An export that needs a lookup of a type the table has no row
for is refused, naming the type and the types the table reads back; so is an attribute
the row does not yield, naming the ones it does. A string that embeds a reference is a
template: `"projects/${{google_project.infra.number}}/x"` is `"projects/${data.google_project.infra.number}/x"`
in the module. An interface holds the lookups its own values read and no other.

**One name is one output.** Exports come from the estate and from every pack it uses; a
pack switched off by its `use … when` exports nothing. The same name in the same
interface — or among the core exports — with the same value and description from two
files is one export, and with a different one it is an error naming both files.
`estate-core.satz` carries the core exports every estate that uses it publishes;
`satz init` writes one core export into the estate, the infrastructure folder, and the
answer to `workload_folder_name` writes `workload_folder`, the workload folder that holds
the delegated resources of workloads
([the library](../presets/README.md#estate-coresatz)).

**What the transpile writes.**

- `outputs.tf` in the HCL code holds every exported value in `local.satz_interface` —
  `{ interface = 1, estate = "<name>", core = { … }, interfaces = { "<name>" = { … } } }` —
  and one output per export that reads it. A core export's output keeps its name; an
  interface's is `<interface>__<export>`, with `-` written `_`
  (`archive__archive_project_id`), so two never meet. `presets/interface-notice.satz`
  publishes that local as an object.
- `interfaces_dir` (`interfaces`, beside `hcl/`; a key of `config.toml`) has two halves
  and nothing else. `outgoing/` is what the estate publishes: satz removes it and writes
  it whole on every transpile. `incoming/` is what the estate was given — the copies of
  other estates' `outgoing/<name>/` folders, which its `use` lines read — and satz
  never writes there. Anything else under `interfaces_dir` is refused by name.
  `outgoing/` holds `common/`, the common interfaces alone, and one folder per workload estate,
  `<name>/`, with its own interface and every common interface beside it:

  ```text
  interfaces/outgoing/
    common/
      README.md
      core/      README.md  hcl/  satz/
      audit/     README.md  hcl/  satz/
    archive/
      README.md
      archive/   README.md  hcl/  satz/
      core/      README.md  hcl/  satz/
      audit/     README.md  hcl/  satz/
  ```

  No other workload estate's interface is in a workload estate's folder. Each interface has the same two
  forms: `<name>/hcl/` — `versions.tf` (the `google` provider and the version the estate
  pins), `main.tf` (the lookups, when there are any) and `outputs.tf`, a module that takes
  no variable, has no backend, reads no state and names no file outside its directory, so
  it works copied, moved or sourced by git URL — and `<name>/satz/interface.satz`, the same
  values as a file a workload estate `use`s. `<name>/README.md` names the interface and
  lists every value with the interface it comes from — `core`, its own, or one it uses —
  how it is obtained and what it takes. The folder's `README.md` lists its interfaces
  and stamps the estate, the satz version and the content hash of every other file in the
  folder: SHA-256 over each file in path order — its path relative to the folder, a NUL
  byte, its length as 8 little-endian bytes, its bytes. An interface copied whole costs
  nothing unused: HCL evaluates a module's lookups only where the workload estate sources it,
  and a workload estate in Satz reads only the files it `use`s. `<name>/CHANGES.md` is there when the
  transpile changed a value of the interface: the previous `satz/interface.satz` on disk
  against the new one, as a todo for a workload estate that reads it — an export renamed (one
  removed and one added that name the same resources in the same shape), one gone, a map
  that lost a key, an attach point dropped, a value now looked up and the permission its
  plan needs, a shape that changed — then what else changed. A description edit is no
  change. One transpile is one step and nothing accumulates: the estate's history of the
  file is the guide across several. The file is not in the content hash.
- `satz transpile` writes `outputs.tf` and `interfaces_dir` whole: the folder of an
  interface the estate no longer declares is removed, and so are both when the estate
  exports nothing. `interfaces_dir` holds nothing else, so an `interfaces_dir` that holds
  `hcl_dir` is refused. `--output` places the HCL code; the interfaces go to
  `interfaces_dir`. The `.tf` files carry the stamp `main.tf` carries.

**The interface file.** `interface.satz` is a file kind of its own: its header is
`interface "<name>"` alone on its line, and its body is data — no param, no resource, no
statement of an estate:

```satz
// Generated by satz v<version> from `showcase.satz` (estate `showcase`) — do not edit: …
interface "archive"

central {
  estate        = "showcase"
  organizations = ["organizations/123456789012"]
}

output "archive_project_id" {
  value       = "corp-archive-001"
  attach      = ["google_project_iam_member"]
  targets     = ["google_project.archive"]
  description = "The project's Google project"
}

output "infra_folder" {
  value       = "${{data.google_active_folder.infra.name}}"
  targets     = ["google_folder.infra"]
  description = "The infrastructure folder, folders/<number>"
}

lookup "data.google_active_folder.infra" {
  reads      = "google_folder.infra"
  permission = "resourcemanager.folders.list on the parent"
  arguments {
    display_name = "Infrastructure"
    parent       = "organizations/123456789012"
  }
}

managed "google_project.archive" {
  ids = ["sha256:b402f051c263375f95b33ce0ce55df688ebb77c5e09c8310e162fe56c3178989"]
  keys {
    project_id = "sha256:b402f051c263375f95b33ce0ce55df688ebb77c5e09c8310e162fe56c3178989"
  }
}
```

`central` names the organization's estate and the organizations it manages. Each `output` is one
value: `value` is what a read of it stands for — a literal, or text over a
lookup's address — with the attach points and the central resources it names. Each
`lookup` is a `data` block a value reads, with the resource it reads back and the read
permission it needs. Each `managed` is a resource the organization's estate declares that a
workload estate can name — one of a type `presets/interface-lookups.yaml` reads back, or one an
export names, never one marked `private` — with the identities satz writes on it
(`project_id`, `name`, `account_id`, `dataset_id`, `email`, `id`) and the natural keys
the interface reads it by, each as `sha256:` of the value, and its `refs` — the addresses it
points at (`parent = "google_folder.infra"`) — in clear: the file travels into every
workload estate's folder, and the rules need equality, not the values of the organization's estate — a workload estate
that writes a value is told it collides, and one that does not learns the estate's resource
addresses and nothing of their values. satz writes the file through its formatter; a file that holds
anything else is refused at its line. It is no estate: `satz transpile` of it is refused,
and so is a copy of it in the preset library (`satz doc-presets`, `satz preset-graph`).

**`${{interface.<folder>.<value>}}` — an estate reads the values of an interface folder.**

```satz
use "interfaces/incoming/archive/archive/satz/interface.satz"

google_project {
  archive_work {
    name            = "corp-archive-work"
    project_id      = "corp-archive-work-001"
    folder_id       = "${{interface.infra_folder}}"
    billing_account = billing_account_infra
  }
}

google_project_iam_member {
  archive_readers {
    project = "${{interface.archive.archive_project_id}}"
    role    = "roles/viewer"
    member  = "group:gcp-auditors@example.com"
  }
}
```

(`tests/smoke/project/satz/archive.satz`, which reads the showcase's `interfaces/outgoing/archive/`
copied to `interfaces/incoming/archive/`.)

- The file is `use`d at the top level of a file, without `as`; `when` gates it like a
  pack line. Used anywhere else it is refused. Its values are then reachable under the
  root `interface.`.
- **A value is read by the name of its interface folder:**
  `${{interface.<folder>.<value>}}`. `<folder>` is the interface's name — the name after
  `interface` in the first line of the folder's `satz/interface.satz`, which is also the
  folder's name under `interfaces/incoming/`: `${{interface.payments.project_id}}`,
  `${{interface.delegation-payments.estate_account}}`. This is the form to write, also in
  an estate that uses one folder. Two used interface files of one interface name are
  refused, naming both files: the name is how a value is told apart.
- **The short form `${{interface.<value>}}`** reads a value every used interface folder
  that carries it agrees on — what the organization says once, such as `default_region`,
  `customer_domain` or `infra_folder` above, which every folder carries with the same
  content. When two used folders carry a value of that name and the two differ, the short
  form is refused: the message names the folders and the two reads to choose from.
- **One estate reads any number of folders.** An estate that runs as the account of the
  delegation `data` and works in the delegated projects `data-lake` and `data-mart` names
  each project by its folder:

  ```satz
  use "interfaces/incoming/delegation-data/delegation-data/satz/interface.satz"
  use "interfaces/incoming/data-lake/data-lake/satz/interface.satz"
  use "interfaces/incoming/data-mart/data-mart/satz/interface.satz"

  google_storage_bucket {
    raw {
      project  = "${{interface.data-lake.project_id}}"
      name     = "${{interface.customer_shortname}}-data-lake-raw"
      location = "${{interface.default_region}}"
    }
  }

  google_project_service {
    mart_bigquery {
      project = "${{interface.data-mart.project_id}}"
      service = "bigquery.googleapis.com"
    }
  }
  ```

  `${{interface.project_id}}` is refused here: `data-lake` and `data-mart` each have a
  `project_id`, and they differ.
- A static value is its literal: a whole-value `"${{interface.regions}}"` is the list
  itself, and one inside a longer string is its text. A looked-up value is the data
  source's address, `${data.google_active_folder.infra.name}`. These are the values the
  transpile judges — the manifest, the prerequisite check and the interface rules read
  them. What it writes is `interface.tf` beside `main.tf`: `locals { interface = {
  <export> = … } }` with every value the estate read — a static one as its literal, a
  looked-up one as the bare address of its `data` block — in two locals, `interface_static`
  with the values satz knows and `interface`, which merges the looked-up ones in — and
  then the `data` blocks those values need, once each, through the provider the project's
  top-level resources carry,
  with the resource each reads back and the permission it needs in a comment above it
  (the same data sources the HCL module reads). `main.tf` reads the local: `folder_id =
  local.interface.infra_folder` for a whole value, `project_id =
  "${local.interface.customer_shortname}-shop"` inside text. A value read by its folder's
  name is the local `<folder>__<value>`, the folder's `-` written as `_`:
  `${{interface.data-lake.project_id}}` is `local.interface.data_lake__project_id`. Two
  reads that would be written as one local — two folders whose names differ only in `-`
  and `_` — are refused, asking for one folder to be renamed. It carries no value of the
  organization's estate, so an `interface.tf` written for another organization re-targets it.
  A Cloud Identity group is the exception: its address derives from its body, so a group
  writes the literal.
- The `terraform` and `providers` blocks read a static value the same way —
  `region = "${{interface.default_region}}"` is `region =
  local.interface_static.default_region` in the provider and in every provider satz
  derives from it, and a project whose id reads the interface gets an alias that reads it
  too. The providers read the static local: a provider is configured before any data
  source is read, and the lookups run through that provider, so a local that holds one
  would be a cycle there. For the same reason a looked-up value is refused at the block —
  bind it as a param, or read it in a resource. The `terraform` block writes the value
  itself, because a backend takes no named value.
- **A param that holds a read is its value where satz composes params into text of its
  own.** The estate account is `{svc_iac_account}@{infra_project_name}.iam.gserviceaccount.com`
  in the providers' and the backend's `impersonate_service_account`, in the project the
  providers bill their calls to, in the prerequisite check and in the identity every live
  command binds; with `svc_iac_account = "${{interface.delegation-payments.estate_account_id}}"`
  and `infra_project_name = "${{interface.delegation-payments.infrastructure_project_id}}"`
  each of these names `svc-estate@da1b2-payments.iam.gserviceaccount.com`. A
  value the organization's estate looks up is refused in these two params, naming the
  param: the account is named before any lookup is read. A resource that reads such a
  param keeps the read, written as `local.interface.<…>`.
- **`variables.tf` and `terraform.tfvars` hold a param that reads an interface folder as
  its value.** `infra_project_name = "${{interface.delegation-payments.infrastructure_project_id}}"`
  is `infra-project-name = "da1b2-payments"`, the value `interface.tf` holds. A param
  that reads a value the organization's estate looks up has no value before the plan and
  no resource reads its variable, so it is in neither file; an input bound to one is
  refused, because the resources read `var.<input>`. A read in a param that does
  not resolve is refused at the param, whether or not a resource reads it.
- Refused, each at the resource that writes it: a folder the estate does not use (listing
  the folders it uses), a value the named folder does not have (listing the ones it has),
  a short form no used folder carries (listing every value they have), a short form two
  folders carry differently (above), a reference with no interface file used, a reference
  that is neither `interface.<value>` nor `interface.<folder>.<value>`, a list or a map
  inside a longer string, and a reference in a resource's label, which is a Terraform
  resource name. A `${{interface.…}}` inside an `hcl { }` block is refused at the block:
  the passthrough is written verbatim, and nothing in it is replaced. A lookup two used
  files read differently is refused, naming both files.
- **The workload estate's transpile holds its own resources to the interface**, with the
  rules `satz check-consumer` holds a workload estate's HCL to, from the interface file's data: an
  attachment resource onto a central resource that no attach point allows, an
  authoritative grant (`*_iam_policy`, `*_iam_binding`) or an organization policy on a
  node the organization's estate manages, the organization included, and a resource the organization's
  estate declares too, by natural key. Each is an error of the kind `interface-use` at
  the resource's line. The resources the workload estate writes are judged; its `hcl { … }` blocks
  are not.

An export writes no resource and is no witness: it never enters the fold, the manifest of
written resources or a claim.

#### `each` around `interface` — one interface per entry of a list

```satz
each event_topics by name {
  interface "{each.name}-events" {
    use interface "audit"
    export "topic" = "${{google_pubsub_topic.{each.name}.id}}" description "The project's Pub/Sub topic"
  }
}
```

(`tests/smoke/yaml/showcase.satz`.)

`each <list param> by <field> { … }` at the top level of a file holds `interface` blocks
and writes each once per entry of the list: the showcase writes `orders-events` and
`billing-events`. The name reads the entry, `"{each.<field>}"`, with text around it, and is
then judged as a written name is. Two `each` over two different lists may write the same
name — a pack publishes `"{each.name}"` for the entries of each of its lists — and two
over one list may not; an export's value reads it as a resource body in an
`each` does (§6.4) — `{each.x}` in a string, a bare `each.x` for the value itself. Inside a
`${{…}}` reference the entry's text is a label, so it is written with `-` as `_`:
`${{google_project.{each.name}.number}}` of the entry `data-lake` reads
`google_project.data_lake`. The list is the param as the transpile sees it, contributions
included, so an entry a workload estate requests is an interface too.

An interface an `each` writes is one workload estate's own, in a pack too — one entry is
one workload estate — unless its block says `common`. One of the same name in another file is the same
interface, and their exports merge: that is how an estate adds to the interfaces a pack
writes. The library's `presets/delegated-projects.satz` writes one per project it delegates access to.

Refused: what the resource `each` refuses about the list and its entries (§6.4), anything
but `interface` blocks inside it, an `each` with none, a name that reads no field of the
entry or reads a param, a name an entry makes that is no interface name or is `core` or
`common`, and an export whose value an entry makes an object.

#### `entries` — what one entry of a list param looks like

```satz
entries event_topics {
  key         = "name"
  fields      = ["name", "retention"]
  patterns    = { name = "[a-z][a-z0-9-]*" retention = "[0-9]+s" }
  description = "A Pub/Sub topic in the infrastructure project"
}
```

`entries <list param> { … }` declares what one entry of a list param looks like, and so what a
workload estate may add to the list: it adds
entries to it through `contributes_<param>` (§6.3) in a file of its own — a pack, since a
contribution is written in one — which the estate `use`s once the pull request that
vendors it is reviewed. `key` is the field that names an entry, `fields` every field an
entry may carry, `key` among them, `description` what an entry is; an entry's key is a
string or a number. `patterns` is optional and maps a field to a regular expression (Rust's
`regex` syntax, no interpolation; a brace is doubled as in every Satz string, `{{4,30}}`)
that the field's whole value matches; a field without one
takes any value. `defaults` is optional and maps a field to the value an entry that leaves
it out takes — any value, a param read by name included, never the key. A default may also
read another field of the same entry, `each.<field>`: `display_name = each.name` gives an
entry without a display name its own name. The field it reads is one the entry carries as
written — the default of a field that takes a default itself is refused — and an entry that
does not carry it is left without the defaulted field too. The defaults are
written into the list when the list is read, before anything reads the list, so
an `each`, the patterns, the interface and `terraform.tfvars` all see the filled entry; a
workload estate's file is checked as written, its entries filled the same way before they are
compared with the estate's. `generated` is optional and maps a field to the template `satz
add-entry` fills it from when the entry it adds leaves it out: `generated = {
infrastructure_project_id = "d{random4}-{each.name}" }` reads the entry's `name` and draws four
characters of `a`–`z` and `0`–`9` (`{random<N>}`, N from 1 to 16). A template reads only
fields the entry carries as written and draws at least once; a generated field takes no
default and is never the key. The transpile generates nothing: every entry carries a
generated field as written, and one without it is refused naming the template, so a value
drawn once stays the value on every later transpile. A pack declares it
beside the list; like an export it reaches the estate from a used file after the `use …
when` guard. An `each` over the list (§6.4) makes each entry a resource, which the
interface then publishes like any other.

Every transpile holds every entry of the list to its `entries` statement, the estate's own and
every contributed one: an object, carrying the key and every generated field, no field `fields` does not name, each
field a pattern names a string or number its pattern matches whole, no key twice. A value
the pattern does not match is refused naming the entry, the field, the value and the
pattern:

```text
entries delegations: entry `payments` has `estate_account_user_group` = "payments-owners", which the list's pattern `[^@: ]+@[^@: ]+` does not match
```

`satz check-request <file> [<estate>]` holds a workload estate's file to it offline,
before the file is vendored: the file holds a `pack` header and `params {
contributes_<param> = [ … ] }` for lists alone, every entry shaped, no key the
list already holds for another entry (the same entry again is the file already
vendored). With the estate named, the check then transpiles the estate with the file in
place, so what the transpile would refuse once the file is vendored — an entry without a
field the pack's `each` body reads — is refused before the pull request. `satz interfaces` reports the lists, and every interface's
`README.md` says what may be requested and how. A list of a named use (§6.9) is the use's
own: its `entries` statement holds the list the estate binds as `<name>.<list>`, `satz add-entry`
adds to it by that name, `satz set-entry` and `satz remove-entry` change and remove its entries
by that name, and it takes no request.

`satz set-entry` and `satz remove-entry` change one entry of a list the estate binds in its own
`params { }`, named by its key, held to the same declaration as `satz add-entry`. An entry the list
holds through a contribution is changed in the file that contributes it, and both commands refuse
it naming that file. The entry is written again on one line with its fields in the declaration's
order; a field not changed keeps its text, a comment inside the entry or after it on its line is
not kept, and the rest of the file is left as it is.

Refused: a list on a param no file declares or that is no list, two `entries`
statements on one list, a `key` not among the `fields`, a field named twice, a pattern for a
field `fields` does not name, a pattern that is no regular expression, a default that reads
`each.<field>` of a field `fields` does not name, of the field itself, or of a field that
takes a default.

### 6.18 Provenance: pristine, fork, ledger

Suffix carries meaning; the tooling enforces it.

| file | meaning |
|---|---|
| `X.satz` | pristine, upstream-owned, always overwritable |
| `X.local.satz` | customer fork, never touched by updates |
| `X.diff.satz` | the current adoption delta (fork vs pristine), rewritten each merge |

- A semantic upstream change to a preset the estate **includes** (the canonical
  form of the parsed pack differs — params or body) auto-forks it and repoints the
  estate. Comment, format and version-line changes upgrade in place. Refused instead of
  forked: a pack the estate uses only through another pack ("fork it by hand"), and an
  estate with uncommitted changes; an existing `.local.satz` gets its pristine tracked and
  its `.diff.satz` refreshed; `--adopt <stem|all>` upgrades in place.
- The repoint is proven by transpile identity, and only the repoint. What the whole run
  does to the transpiled output is a warning naming the resources that move; an estate
  that no longer transpiles afterwards needs attention. `--report-only` previews both in a
  copy of the estate's folder (ADR 0115).
- A file the library lists in its `dropped-files.txt` is removed, or forked and the
  estate repointed when the estate uses it; the `.diff.satz` of a dropped pack is
  removed, its `.local.satz` kept. Any other file in `presets/` that is not the
  library's, a fork or a delta is kept and named in a warning.
- Pack versions live **in-file**; filenames carry only framework versions.
  Never `X.local.2.satz`.
- Most customization is **params**, the rest a `.local` fork. If a fork's whole
  diff could be a param, the param belongs in the pack.

The suffixes are the preset library's, under `presets_dir`. A workload pack in `packs_dir`
carries none: whose it is, is decided by its row in `packs_dir/origin.toml` — a fetched
pack has one, the repository's own has none
([workflows → Workload packs](workflows.md#workload-packs)).

---

## 7. Proof: `require`

`require` says, before anything touches the cloud, which controls the estate
*as written* discharges; a claim whose witness is not written reads as broken.

```bash
satz require cis-gcp-4.0 C0example.satz --config ~/estates/acme --format text --out -
```

```text
require cis-gcp 4.0 — goal view for …/acme/satz/C0example.satz

  ◐ 1.1   Corporate login credentials only              — open duties: legacy-superseded, review-allowlist
  ✓ 1.4   Only GCP-managed service account keys         — google_org_policy_policy.iam_managed_disableServiceAccountKeyCreation, google_org_policy_policy.iam_managed_disableServiceAccountKeyUpload
  ✓ 2.2   Sinks for all log entries                     — google_logging_organization_sink.organization_audit_gcs, google_storage_bucket.org_audit_logs, google_storage_bucket_iam_member.org_audit_sink_writer
  ◐ 2.3   Retention on the log bucket                   — no implements claim included
  ✓ 3.1   Default network does not exist                — google_org_policy_policy.compute_skipDefaultNetworkCreation
  ◐ 4.4   OS Login enabled                              — open duties: existing-vms
  ✓ 5.2   Uniform bucket-level access enabled           — google_org_policy_policy.storage_uniformBucketLevelAccess

18 satisfied, 5 partial, 0 deviation(s), 0 unmet, 0 broken claim(s), 0 contradicted claim(s). Goal view judges the DECLARED estate; live verification is the evidence report.
```

(Trimmed to seven of 23 rows.) Every ✓ carries its witnesses — the written
addresses the claim named and the transpile found. Rows are the catalog's
controls, string-sorted by id.

On an estate that declines two controls (a fork with `enforce = "FALSE"` and a
`deviates` claim for each), the same command reads:

```text
  ⚠ 4.4   OS Login enabled                              — DEVIATION (CIS_GCP_Foundation_4_0) Deliberate: an operational service in this organization depends on metadata SSH keys, which enforcing OS Login would break. The constraint is declared and managed here, with enforce = FALSE, so the decision is visible in the estate rather than absent from it. open: identify-service, reassess
  ⚠ 4.6   IP forwarding not enabled on instances        — DEVIATION (CIS_GCP_Foundation_4_0) Deliberate: workloads in this organization require IP forwarding, so the constraint is declared and managed with enforce = FALSE rather than left undeclared. open: identify-workloads, reassess

7 satisfied, 3 partial, 2 deviation(s), 11 unmet, 0 broken claim(s), 0 contradicted claim(s). …
Deviations are disclosed decisions with a stated reason, not gaps — they do not fail this gate.
```

On an estate with no CIS pack, every row says what would provide it:

```text
  ✗ 1.4   Only GCP-managed service account keys         — unmet. Provides: CIS_GCP_Foundation_4_0
  ✗ 2.2   Sinks for all log entries                     — unmet (no pack in the library provides it)
```

| glyph | status | meaning (`src/compliance.rs`) |
|---|---|---|
| ✓ | satisfied | ≥1 `implements` claim from an included pack, every witness written, no open duties |
| ◐ | partial | witnesses present but duties open, or only `contributes` claims |
| ⚠ | deviation | a declared non-conformance with a stated reason; never counted as a gap |
| ✗ | unmet | no included claim discharges it (none, or only ones that contributed zero witnesses); names the packs in the library that would |
| ‼ | broken claim | an included claim's declared witnesses are not written — ranks above unmet. A `deviates` claim whose declared witness vanished reads ‼ too, not ⚠; and ‼ yields to ✓/◐ when another included claim supplied the witnesses |
| ‼ | contradicted claim | the witnesses are all written and one of them does the opposite of what the claim says: an `implements` over a policy declared `enforce = "FALSE"` or `reset = true`, or a `deviates` over one that enforces. It outranks every other verdict on that control, including another claim's witnesses |
| ↳ | exempted | printed UNDER a control, not instead of it: a witness policy carries a conditional rule — a tag-conditional exemption — so the control is enforced and named resources are let out. The verdict comes from the policy's unconditional rule |
| ○ | organizational | the catalog marks it as having no IaC witness |

Exit code is **1 when anything is unmet, broken or contradicted**, 0 otherwise;
deviations do not fail it. In CI, an estate that drops a witness a claim depends on fails the
build, and an estate that declines a control with a `deviates` claim does not.

---

## 8. Evidence: `report-compliance`

The goal view joined with the cloud. Every witness of a
satisfied or partial control is looked up through Cloud Asset Inventory **in
its own scope** — a log metric by `projects/<number>/metrics/<name>` from the
`project` it is written with, an organization sink under the organization, a
bucket by its global name; a same-named resource in another project never
verifies a witness, and a project-scoped witness written without a `project`
reads *unverifiable* with that reason — and for organization policies, compared **by
value**, because an inventory lists a switched-off policy like an enforced one.

```bash
satz report-compliance cis-gcp-4.0 C0example.satz --config ~/estates/acme \
  --format markdown --out evidence/cis-4.0.md
satz report-compliance C0example.satz --config ~/estates/acme \
  --format markdown --out evidence/held-to.md
```

The framework is optional. Named, the report is that catalog's. Left out, it is every
framework the estate is HELD TO — the catalog ids its `compliance_frameworks` param
names ([§8.1](#81-compliance_frameworks--what-the-customer-answers-to)) — one section per
framework in the one file `--out` names, each section the report that framework alone
produces. `--format json` then answers `{frameworks, reports}`, one report per framework,
whether the estate names one or three; named a framework, it answers that one report.
An estate that binds no `compliance_frameworks` is refused with the catalogs it could
name. One evidence record is appended per framework, named as it always is.

The report has seven columns — `Control | Title | Status | Witnesses (declared →
live) | Duties | Prowler | Checkov`; the title cell carries the catalog's own
`paraphrase` of the control under it, the witness cell the `interpretation` the
included claims give of what their resources prove, and an open duty prints
its text beside its id. Three rows, one of each shape (the two tool columns
omitted):

| Control | Status | Witnesses (declared → live) | Duties |
|---|---|---|---|
| 1.4 | **verified** | `google_org_policy_policy.iam_managed_disableServiceAccountKeyCreation` → ✓ `organizations/123456789012/policies/iam.managed.disableServiceAccountKeyCreation` · `…KeyUpload` → ✓ `…KeyUpload` | – |
| 2.1 | **verified** | two organization policies → ✓ · `google_organization_iam_audit_config.org_all_services` → ✓ `organizations/123456789012` (the live policy audits `allServices` for every declared log type) | – |
| 2.3 | partial (open duty) | `google_storage_bucket.org_audit_logs` → ✓ `acme-organization-audit-bucket` | open: validate-then-lock — apply the bucket lock after the 30-day validation |

Status precedence, highest first:

1. **NOT ENFORCED** — a witness is live but not doing what the estate declares
   (an organization policy's `enforce` differs), or the `compute.skipDefaultNetworkCreation`
   witness is enforced and a project holds a `default` network all the same (the
   row names the projects). Outranks DRIFTED: a missing resource is absent from
   the inventory, while a switched-off one is listed like an enforced one.
2. **DRIFTED** — a declared witness is not live.
3. **partial (open duty)** — unattested duties remain.
4. **partial (contributes)** — only `contributes` claims.
5. **unverified (reason)** — no witness of the row could be checked at all
   (no sign-in, inventory unavailable,
 no `project` to scope a witness).
6. **verified\* (n of m)** — some witnesses matched live, the rest have no
   live check for their type (Cloud Asset Inventory serves no witness for it).
7. **declared** — `--no-live`.
8. **verified** — every witness matched live.

(An inventory that was fetched and is empty is not "declared": the
witnesses are then *missing*, and the row reads DRIFTED.)

Plus **deviation (accepted)**, **deviation is STALE** (declared as a deviation,
but the live policy enforces — the fork no longer matches the organization),
**BROKEN CLAIM**, **CONTRADICTED CLAIM**, **unmet**, and organizational. The verdict of an organization policy is
its one unconditional rule; its conditional rules (a tag-conditional exemption,
for one) are listed beside the verdict. A policy with no unconditional rule or more
than one, or a list constraint, yields no verdict, and a policy whose live state
cannot be read reports *unverifiable*, never *verified*.

**Undeclared exemption bindings.** An estate that declares the exemption key —
`google_tags_tag_key.exemption`, from `presets/exemptions/exemption-tag.satz` — gets a
section after the table. `report-compliance` lists every
`cloudresourcemanager.googleapis.com/TagBinding` of the organization through Cloud Asset
Inventory, keeps those whose value's namespaced name is `<org>/<key short name>/…`, and
subtracts the `google_tags_tag_binding` resources the estate declares on the key's values.
Bindings of any other tag key are not exemptions and are not listed. A live binding
matches a declared one when the value and the target agree; the target is compared as the
estate writes it and with its project id replaced by the project's number, the form Cloud
Asset gives a project. A reference in a declared `parent` resolves through the manifest —
a `google_project` to its `project_id`, an adopted `google_folder` to its `import-id`, a
`google_service_account` to its email; any other reference is not known before an apply,
and a live binding of the same value is listed with that declaration named beside it.

Each binding that remains is listed with its value's namespaced name and its target. A
claimed control whose witness policy has a conditional rule naming the value — a
`${{google_tags_tag_value.<x>.name}}` reference, `matchTag('<org>/<key>', '<value>')`, or
a literal `tagValues/<id>` — is named beside the binding, and its row's witness cell
carries `**undeclared exemption**: <value> bound to <target>`. The row's status stays
what its witnesses make it. `--fail-on undeclared-exemption` fails the run on any binding
the section lists, and on a section that was not checked — `--no-live`, a refused read, no
organization id — because a gate asked to look that could not look has not passed; `any`
does not include it, so a pipeline names it. A read that is refused
makes the section **NOT CHECKED** with the reason and adds a warning; `--no-live` and an
estate without a customer-organization-id say so in the section. An estate without the
key has no section.

**Attestations** discharge manual duties. `attestations.yaml` beside
`config.toml`, one entry per duty id:

```yaml
validate-then-lock:
  by:   "first.admin@example.com"
  date: "2026-08-20"
  note: "bucket lock applied after 30-day pipeline validation"
```

An attested duty moves from `open: validate-then-lock` to
`attested: validate-then-lock (first.admin@example.com, 2026-08-20)` and stops holding the
control at partial.

**Evidence history.** Every run appends `evidence/<framework>-<timestamp>.json`
beside the config; a run in a minute that already has a record takes the next free
name, `…_002.json`, `…_003.json`, so no record is ever replaced and the history listed
by name is in the order the runs wrote it. A record holds `estate`, `framework`, `version`, `live`, `live_status`,
`warnings`, `verified_at`, `estate_commit` (`sha` + `dirty`) — and one row per
control with `control`, `title`, `status`, `responsibility`, `duties`,
`paraphrase`, `interpretation`, `prowler`, `checkov` and `witnesses`, each of
those an OBJECT: `address`, `state` (`verified` · `missing` · `diverged` ·
`unverifiable` · `not-checked`), `live_id`, `detail`, `conditional` (an organization
policy's conditional rules, one line each) and `declared_at`
(`file` + `line`), `undeclared_exemptions` — one `{value, target, policy}` per
undeclared exemption binding that lets one of the row's witness policies out — and
`measures`: every claim in the estate or the preset library that names the control, each
with `pack`, `use` (the `presets/…` path an estate's `use` line names, `null` for a claim
the estate declares itself), the claim's `framework`, `version`, `control` and
`coverage`, `included` (the estate uses it), `resources`, `interpretation`, `gcloud`,
`gcloud_check` and `risk` — each of the last four `null` where the claim states none. A
control that takes its evidence through a cross-walk lists the measures of the controls
it reads. `satz require --format json` carries the same `measures` on each control.
`exemption_bindings` is `null` for an estate without the exemption key, and otherwise
`status` (`checked` · `skipped` · `no-organization-id` · `unavailable`), `key`,
`declared`, `live` (the live bindings of the key), `reason` and `undeclared` — each
`value`, `value_id`, `target`, `controls` and `unresolved_declared` — which is `null`
unless the check ran, so a refused read never reads as none found. The report's witness column is markdown; the data carries
none, so an agent can build an audit list from it. `responsibility` is `inherited`, `customer`,
`shared`, `satz-managed` or `unassigned` — the shared-responsibility split as a
derived fact, not a written-up matrix; `unassigned` means nobody has taken the
control yet, which is not the same as `customer`. Each run also writes
the report (`evidence/<framework>-latest.md`, or `--format pdf`; `--format
json` writes only the history entry, no markdown). `--prowler findings.json`
ingests the OCSF export of Prowler 5 (`prowler gcp --output-formats json-ocsf`) as
corroboration and records the Prowler version in `prowler_version`; an export from an
older Prowler is refused with the version it carries, and one that is not one JSON
document with the line, column and byte offset where it breaks — two scans written into
one file are named as the cause. FAIL findings whose check maps to
no control of the framework are counted per check in `prowler_unmapped`. `--checkov`
adds a column from a Checkov run over `hcl_dir`. `--no-live` produces a
declared-only report (statuses read *declared*) but still appends to the
history. `live` records whether the inventory was READ, not whether it was
requested: a run whose read was refused reports `live: false`,
`live_status: "unavailable"` and the reason in `warnings`, and its report header
reads **NOT VERIFIED** instead of naming the service it never reached. The other
outcomes are `verified`, `skipped` (`--no-live`), `no-organization-id` and
`no-witnesses`. The exit code is 0 whatever the verdicts; `--fail-on
not-enforced,drifted` (any status word, or `any`) makes the run fail for CI
after the report is written; `undeclared-exemption` beside them fails it on an exemption
binding the estate does not declare. The report states check semantics: "a resource with
these properties was verified at this time".

### 8.1 `compliance_frameworks` — what the customer answers to

What an estate CLAIMS comes from its packs. What its customer is HELD TO — a contract,
an auditor, a regulator — is a different fact, and the estate states it as a bootstrap param
declared by `presets/estate-core.satz`:

```satz
params {
  compliance_frameworks = ["cis-gcp-5.0", "iso27001-2022"]
}
```

The values are catalog ids — the file stems in `<presets_dir>/catalogs/`: `cis-gcp-4.0`,
`cis-gcp-5.0`, `iso27001-2022`. A value naming no catalog is a transpile error at the line
that binds it, with the catalogs that exist. The param decides what reports are written
against; it switches no pack on. It is read by `report-compliance` with no framework, by
`satz prowler`, and by a pack like any other param.

---

## 9. Quick reference

| I want to… | Write |
|---|---|
| declare an estate | `estate acme` |
| declare a versioned pack | `pack monitoring.logsink version "1.2"` |
| declare a tunable | `params { region = "europe-west3" }` |
| reference a param in a string | `"organizations/{customer_organization_id}"` |
| reference a param as a value | `bucket = infra_bucket_name` |
| write a literal brace | `"{{"` / `"}}"` |
| write a Terraform reference | `"${{google_project.x.project_id}}"` |
| compose an interface from another | `interface "payments" { use interface "network" }` |
| declare an attach point | `export "host" = "${{google_project.host.project_id}}" attach ["google_compute_shared_vpc_service_project"]` |
| include a pack | `use "presets/x.satz"` |
| include as a resource map's content | `use "presets/x.satz" as google_org_policy_policy` |
| include conditionally | `use "presets/x.satz" when want_x` |
| declare a resource | `type { "label" { attr = … } }` |
| repeat a nested block | `lifecycle_rule = [ { … }, { … } ]` |
| grant roles | `google_organization_iam_member { "group:x@{domain}" = ["roles/viewer"] }` |
| grant on a bucket, service account, … | the same map plus its scope: `google_storage_bucket_iam_member { bucket = "b" "group:x@{domain}" = ["roles/storage.objectViewer"] }` |
| grant conditionally | role becomes `{ role = "…" condition { title = … expression = … } }` |
| adopt an existing resource | `"import-id" = "folders/123"` |
| drop one pack resource | `suppress google_org_policy_policy "label"` |
| drop one grant edge | `suppress google_organization_iam_member "member" role "roles/x"` |
| claim a control | `claim "cis-gcp" "4.0" "1.4" implements { resources = [...] }` |
| record a manual duty | `duty_lock_bucket = "…"` inside a claim |
| decline a control | `claim … deviates { resources = [...] reason = "…" }` |
| escape into raw HCL | `hcl { … }` — warns unless `hcl trust "…" { … }` |
| declare a step no resource can express | `action "scc" { reason = "…" run = "../scripts/x.sh" args = ["--org", "{customer_organization_id}"] }` |
| run a script inside the apply instead | `hcl trust "…" { resource "terraform_data" … provisioner "local-exec" { … } }` |
| multi-line string | `"""…"""` |
| offer a pack from the map | `offers "presets/x.satz" { when = use_x phase = "…" }` |
| name the command a pack needs once it is on | `notice x_adopted { text = "…" run = "satz adopt <estate> --execute --import" severity = error }` |
| add a pack's entries to another file's list param | `params { contributes_allowed_policy_member_subjects = ["serviceAccount:…"] }` |
| publish a value to the workload estates beside the estate | `export "infra_folder" = "${{google_folder.infra.name}}" description "…"` |
| publish values to one workload estate's interface alone | `interface "payments" { export "folder" = "${{google_folder.payments.name}}" }` |
| publish every Google project under one folder | `export "team" = all google_project under google_folder.team_a` |
| keep a pack's resource out of every export | `private google_storage_bucket.logs` |
| one resource per entry of a list param | `google_pubsub_topic { each event_topics by name { name = "{each.name}" } }` |
| one interface per entry of a list param | `each delegated_projects by name { interface "{each.name}" { export "project_id" = "${{google_project.{each.name}.project_id}}" } }` |
| let a workload estate add entries to a list | `entries event_topics { key = "name" fields = ["name", "retention"] }` |
| put an interface among the common interfaces every workload estate's folder carries | `interface "network" common { export "vpc" = "${{google_compute_network.shared.self_link}}" }` |
| read a value of an interface folder | `use "interfaces/incoming/payments/payments/satz/interface.satz"` and `project = "${{interface.payments.project_id}}"` |
| comment | `#`, `//`, `/* … */` |

### Commands that consume this language

| command | layer | does |
|---|---|---|
| `transpile <estate>.satz` | Satz → HCL | write `hcl/` and `interfaces/outgoing/`; `--check` transpiles in memory and writes nothing, and with `--leave-questions-open` reads each unanswered question as the empty value instead of refusing it (the check of an edit, ADR 0114); `--plan` / `--apply` run the tool afterwards, `--scan` runs Checkov, `--print-variables` prints the tfvars; `--format json` prints the transpile as data — estate, addresses, files written, messages — and exits 1 on a refusal |
| `require <framework> <estate>.satz --format text\|json --out f` | Controls | goal view — declared estate vs catalog; exit 1 on unmet/broken |
| `report-compliance [<framework>] <estate>.satz --format markdown\|json\|pdf --out f` | Evidence | evidence report, verified against live; `--no-live`, `--prowler`, `--fail-on <statuses>` (exit code as the CI gate). With no framework it reports each one the estate's `compliance_frameworks` names, one section per framework in the one file, and `--format json` answers `{frameworks, reports}`. `pdf` is typeset by satz itself: no tool on PATH and nothing to install, and the same report renders to the same bytes on every machine |
| `questions <estate>.satz --format text\|markdown\|pdf\|json\|xlsx --out f [--unanswered]` | Satz | every question the estate's packs declare, with its state; `markdown` is the decisions sheet and `pdf` the same sheet typeset, `xlsx` the workbook a customer fills in |
| `interview <estate>.satz [--create] [--all] [--accept-defaults]` | Satz | asks the open questions at the terminal and binds each answer as a param; `--create` writes the estate from `estate-core` first |
| `presets <estate>.satz --format text\|markdown\|pdf\|json --out f` | Satz | every pack the pack graph offers as the estate has it: the choice, the line, whether it creates anything, what it needs and what needs it, and the transpile's pack messages; a `use` the graph does not know is `unmanaged` |
| `add-preset <estate>.satz <gate\|path> [--with-requirements] [--format text\|json]` | Satz | binds the gate true and makes the line active where the graph places it, with the packs that follow its gate; refused, naming them, while a pack it needs is off or one it excludes is on. The edited estate is transpiled and restored when it does not transpile |
| `remove-preset <estate>.satz <gate\|path> [--cascade] [--format text\|json]` | Satz | binds the gate false and leaves the line; refused, naming them, while a pack that needs it is on (`--cascade` switches those off too) or while its line is not gated on its gate |
| `add-entry <estate>.satz <list> <field>=<value>… [--format text\|json]` | Satz | adds one entry to a list a pack declares with `entries` (§6.17): every field declared, each value matching its field's pattern, the key not yet in the list; a list's values are comma-separated. The edited estate is transpiled and restored when it does not transpile |
| `set-entry <estate>.satz <list> <key field>=<key> [<field>=<value>…] [--unset <field>]… [--rename <key>] [--format text\|json]` | Satz | changes one entry the estate binds in its own params: the named fields take their new values, `--unset` removes a field so it takes the declaration's default, `--rename` changes the key; the other fields keep their text, a comment inside the entry is not kept. Refused: a key the list does not hold, an undeclared field, a value or new key its pattern does not match, the key field unset, a new key the list holds, an entry a pack contributes (naming its file). The edited estate is transpiled and restored when it does not transpile |
| `remove-entry <estate>.satz <list> <key> [--format text\|json]` | Satz | removes one entry the estate binds in its own params; refused for a key the list does not hold and an entry a pack contributes (naming its file). The edited estate is transpiled and restored when it does not transpile |
| `update-prerequisites [<estate>.satz] [--report-only] [--format text\|json]` | Satz | what the estate's resource types oblige it to declare: the roles the estate account needs against what it grants, and the APIs each billed project must enable against what it declares there. Writes both into the estate; `--report-only` lists them instead. A workload estate's roles are listed as information for the organization's team, never checked or written |
| `whoami [<estate>.satz]` | — | the account satz is signed in as and, with an estate, what that estate runs as — its estate account, impersonated by the signed-in person, in cloud mode; the signed-in person in local mode — with the live checks that decide whether the next call works |
| `prowler <estate>.satz [--format text\|json]` | Evidence | prints the Prowler invocation this estate needs — scope, the frameworks its claims name, the OCSF output path — and never runs it |
| `remediation-plan <framework> <estate>.satz --prowler f [--checkov] [--out-dir d] [--merge f]` | Evidence | the remediation dossier: items per control and resource from the triage and the report, written as JSON, CSV and XLSX; `--merge` fills the authored columns from an `authored.json` written against the run's dossier |
| `check-presets <estate>.satz --format text\|json --out f` | Satz | drift of packs vs upstream |
| `fmt <paths…> [--check] [--stdin]` | Satz | rewrite Satz files in the canonical layout (§12.3); `--check` names the files that are not, `--stdin` formats one file from stdin to stdout |
| `lsp` | Satz | the language server on stdio, started by the editor: messages in the editor, completion, hover, go-to-definition, formatting |
| `init [flags] [--interview]` / `init --from <folder>… [--name <n>]` | Satz | write a new estate from the bootstrap values, or a workload estate from the interface folders of a delegation and the delegated resources it works in (§6.17) |
| `interfaces <estate>.satz --format text\|json --out f` | Satz | every export, interface and list the estate publishes (§6.17) |
| `check-request <file> [<estate>.satz]` | Satz | a workload estate's request file against the estate's list params, and the estate's transpile with the file in place, before the pull request that vendors it |
| `check-consumer <dir> [<estate>.satz]` | HCL | a workload estate's HCL against the interface it reads: attach points, authoritative grants, duplicates |
| `mcp [--allow read,write,exec] [--root d]` / `mcp-config <estate>.satz` | — | serve the estate over the Model Context Protocol (`docs/mcp.md`); write the client's configuration |
| `merge-presets` | Satz | reconcile pack updates; forks + repoints on semantic change |
| `adopt <estate>.satz [--execute] [--import] [--activate] [--only t,…]` | Satz | resolve live ids of declared resources, write `"import-id"`s or import; `adopt-org-policies` is an alias |
| `plan` / `apply` / `hcl-init` | HCL | run the configured tool (`tf_tool`, OpenTofu by default) in `hcl_dir`; the estate is the one `--config` names and every other argument is the tool's, so a `.satz` file among them is refused |
| `run-actions <estate>.satz [--check\|--execute] [--only n,…] [--phase p]` | Satz | run the estate's declared `action`s (§6.13). Prints and stops by default; `--check` runs each action's own dry-run form, `--execute` the form that writes. Global `--no-actions`, `--no-pack-actions` |
| `import [<source>] [--all] [--only t,…] [--exclude t,…] [--import-config f] [-o <file>] [--into <estate>] [--as <estate>] [--organization <n>] [--wrap-all]` | — | create an estate from what exists (§12): a state file, `organizations/<n>` / `folders/<n>` / `projects/<id>` live, or a directory of `.tf`; `--from` forces the shape; `--into` imports only what the estate does not declare, as packs it `use`s; `--as` reads the scope as that estate's estate account; checked by `transpile` + `tofu plan` |
| `triage <framework> <estate>.satz --prowler f --format markdown\|pdf\|json --out f` | Evidence | every Prowler FAIL sorted into buckets A–E (a pack covers it / Satz declares it / declared exception / unmanaged / manual) — the remediation plan's skeleton; `--fix` adds the estate delta the buckets imply to the report (markdown only) |
| `scan [<estate>.satz]` | HCL | Checkov over `hcl_dir`, findings pointed at the Satz line that declared the resource; failed checks exit 1 |
| `review-preset <pack>.satz --format text\|json --out f [--against <estate>.satz]` | Satz | one pack against the library's bar — parses, formatted, a header sentence, a version with its changelog row, no value shaped like private data, no membership, no legacy constraint beside its managed replacement, a prerequisite row for every type it writes, and it transpiles. A pack is a fragment, so it is folded into a synthesized estate (the documented example params, the pack's own defaults) unless `--against` names a real one |
| `preset-graph [--presets-dir d] [--check]` | Satz | builds the library's pack graph from the map's `offers` entries and the packs' own param references and `ask_when`, checks it, and writes `<presets_dir>/pack-graph.json`; nothing is written while a check fails, and `--check` fails when the file is behind the library |
| `doc-presets [--out-dir d] [--check]` | Satz | one page per pristine pack derived from the pack file (what it does, the `use` block, params, resources, claims with their catalog titles, duties, version history) + a grouped index with framework coverage; `--check` is the CI gate, and it also refuses an off-catalog claim, a header that says nothing and a pack version with no changelog row |
| `silence list [<estate>.satz]` / `silence add <kind>[:<subject>] --reason "…" [--machine]` / `silence remove <kind>[:<subject>] [--machine]` | — | what an estate or this machine leaves out of its printed output, named by a message's `kind` and `subject`. `list` with an estate says what each row still silences, or that it is stale. A silenced message stays in `--format json` and in what MCP returns; an error is never silenced. `--silence <kind>[:<subject>]` and `SATZ_SILENCE` do it for one run |
| `map-types [--only t,…]` | — | derive the API→Terraform field map per type into `presets/type-map.yaml` (from the Discovery Documents and the provider schema) |
| `bootstrap <estate>.satz [--dry-run] [--greenfield] [--no-default-grants]` | Satz | first apply for a new organization: infrastructure project, state bucket, billing link |
| `migrate <estate>.satz [--mode local\|cloud]` | Satz | rewrite `deployment_mode` in the estate's params and move the state |
| `export-organizational-policies <estate>.satz [--output f]`; `diff-` / `report-organizational-policies <estate>.satz --format … --out f [--recursive]` | Evidence | the org-policy specialist tools: snapshot live policies as a pack, diff desired vs live by (parent, constraint), inventory report |

All of them accept `--config <estate-dir-or-config.toml>` and run from anywhere. A command
that produces a report takes `--format`, the rendering, and `--out`, the file it lands in:
one invocation, one file, one named path, and nothing on the console but the line on
stderr saying where it went — `--out -` pipes. `update-prerequisites`, `prowler`, `add-preset`
and `remove-preset` answer on the console instead: an exit code and a command line to paste are not documents.
The estate file is a positional argument, relative to `yaml_dir`.

---

## 10. Errors

Every error carries the file and line and, where a fix exists, names it.
Verbatim:

```text
unterminated interpolation '{custome'
empty interpolation {} (use {{}} for a literal brace)
newline in single-line string (use """ for multi-line)
unterminated block comment
malformed number `1.2.3`
malformed number `1e5` — a number is digits with at most one `.` and a leading `-` (`400`, `1.5`, `-1`), without exponent, suffix or unit; write the number out, quote it if it is text, and put a space or a comma between a number and a name
number `99999999999999999999999` is outside what satz reads — an integer from -9223372036854775808 to 18446744073709551615, or a decimal; an id that long is text: write it in quotes
unknown escape `\t` — a string reads `\n`, `\"` and `\\`; write a backslash as `\\`
a byte-order mark (U+FEFF) inside the file — it is read only as the first character of a file; delete it
expected a value, found `}`
expected a value, found the end of the file
unexpected `}` at top level
use: expected a path string, found `=`
unterminated string inside an hcl block
unterminated template sequence in a string inside an hcl block — a `${` or `%{` without its `}`
unknown param 'no_such_param'
params: `a` is declared twice — line 3 and line 7; the second binding would be ignored, so delete the one that is not meant
param `par01`: two used files declare it with different defaults — "from-a" in a.satz (line 4), "from-b" in b.satz (line 4). A param is one value in the whole estate, so b.satz would read the value of a.satz. A binding in the estate does not settle it: the two files mean different things by one name. Rename the param in the pack it belongs to, with the pack's name as its prefix, or give both the same default
param `region` has no value — a.satz (line 4), b.satz (line 4) declare it `none`, the estate binds none, and this reads it. Bind it in the estate's `params { … }`, or give it a default in one of those files
param `approvers` is read as a list and as a string — a.satz:12 (`notification_emails` of `google_organization_access_approval_settings`) and a.satz:20 (inside a string). A param no file gives a value takes its shape from where it is read, and these two places disagree: read it as one shape in both
`none` stands only as a param's value in `params { … }` — the param is declared, and this file proposes no value for it
params: a param named `none` — `none` is the keyword of a param with no value; rename it
inputs: `stage` = none — an input carries its example value, which the template transpiles with; write one
locals: `bucket` = none — nothing binds a local value, so it would never have one; write the value, or make `bucket` a param
question par01: two used files ask it differently — in a.satz (line 7) and in b.satz (line 7). A param is one value in the whole estate, asked once. Rename the param in the pack it belongs to, with the pack's name as its prefix, or ask the same question in both
locals: `x` is declared twice — line 4 and line 5; delete the one that is not meant
locals: `x` is also a param (line 4) — a name is one or the other; delete the one that is not meant
local value `x` reads `each.name` — a local value is one value for the whole file, and `each.name` is a field of one entry of an `each`; write the value inside the `each` body
local value `x` reads the input `stage` — a local value is fixed at transpile time, and an input is a variable the plan reads; write the value
local values `a` and `b` read each other, directly or through others — a local value reads params and the local values before it in that order; write one of them as a literal
param `p` reads the local value `x` — a param's default is read by every file that uses this one, and a local value is this file's alone; make `x` a param, or write the value
question x: `x` is a local value — nobody is asked for it, because no using file can bind it; make `x` a param
use … when x: `x` is a local value — a gate decides which files the estate uses, and the interview and the presets report decide it from params alone; make `x` a param
entries xs: `xs` is a local value of h.satz (line 4) — an `entries` statement describes a list param the estate owns; make `xs` a param there
contributes_xs: `xs` is a local value of h.satz (line 4) — a contribution adds entries to a list param; make `xs` a param there
`p_bucket` is a local value of p.satz (line 8); it cannot be bound — main.satz names it in its params (line 5), and a local value is read inside the file that declares it and set nowhere else. Delete the binding, or make `p_bucket` a param of p.satz
local value `p_bucket` of p.satz (line 8) has the name of the param `p_bucket` of o.satz (line 4) — a local value is read by its bare name, as a param is, so its name is one thing in the whole estate; rename the local value
local value `p_bucket` is declared in p.satz (line 8) and in w.satz (line 4) — a local value is read by its bare name, as a param is, so its name is one thing in the whole estate; rename one of them
a second `estate` header (f) — the file is already `e`
use ... as: given twice
`lifecycle_rule` is given twice in this block (first at line 12) — a repeated key would silently last-win; write a list (`lifecycle_rule = [ … ]`) or remove one
block `folder`: unknown resource type. Satz names Terraform types in full — write `google_folder`.
`x` is an attribute at the top level of the file — attributes live inside a resource block
pack header: `content` is not a header word — the header is `pack <name> [version "…"] [multiple]`; delete `content`
`hcl` is a Satz statement: it is written at the top level of a file, never inside a block — move it out
use "presets/estate-core.satz" inside `google_essential_contacts_contact { … }`: that file holds no entry — only `export`, `params`, `question`, which reach the estate from any position. A file used inside `google_essential_contacts_contact { … }` holds labeled `google_essential_contacts_contact` bodies. Write this one at the top level of the estate: `use "presets/estate-core.satz"`
use "x.satz": x.satz:3 is a `suppress`, which is read from the estate alone — in a used file it is never applied. Write it in the estate, or take the resource out of the used file
use … when want_cs: unknown param `want_cs` — a `when` on a param nobody declares would silently drop the pack
use … as google_cloud_identity_group inside `google_org_policy_policy { … }`: the pack is this map's content; move the `use` to the folder or top level to re-key it
use "old-pack.yaml": a pack is Satz — satz v0.71.0 is the last release that converts the pre-Satz YAML dialect
use "x.satz": file not found
cyclic `use`: main.satz → a.satz → b.satz → a.satz
use "p64.satz": `use` nested more than 64 files deep — a file that uses itself, directly or through another?
use "vm.satz" named web: the pack `vm` does not say `multiple` in its header — the word is its author's promise that the cloud names of what the pack creates come from its params, so that two named uses create two resources and not one resource twice. A named use takes a pack whose header is `pack <name> version "…" multiple`; use this one without `named`
params: `web.vm_nmae` binds the param `vm_nmae` of the named use `web`, and vm.satz declares no param `vm_nmae` — its params are `vm_name`, `vm_zone`
params: `web.vm_zone` binds the param `vm_zone` of a named use `web`, and no `use … named web` stands at the top level of this file — this file has none. A param's name holds no dot otherwise
use "vm.satz" named web: vm.satz:12 holds an `hcl` block, and a named use takes none — raw HCL is written as it stands, so what it declares cannot take the use's prefix. Use the pack without `named`
params: `contributes_web.vm_disks` — a contribution adds entries to a list of the estate's flat namespace, and the list `web.vm_disks` of a named use is the use's own, which the estate binds; the estate adds an entry with `satz add-entry <estate> web.vm_disks`
the named uses `web` and `db` write the same resource — `google_storage_bucket.web__data` (vm.satz:25) and `google_storage_bucket.db__data` (vm.satz:25) have one body, which is one resource in the cloud under two addresses: an apply creates it twice and a destroy of either removes it. Bind `web.vm_name`, `db.vm_name` differently
use "vm.satz" named web: the param `web__x`, declared in main.satz (line 4) begins with `web__`, which is how the HCL code names a param of the named use `web` — rename the param or the use
add-preset presets/organization-budget.satz: line 9 uses `presets/organization-budget.satz` named team — a preset of the library is used once, by one line without `named`: no preset says `multiple`, the word a pack says to be used several times. Write `use "presets/organization-budget.satz"` on that line, then switch it
`terraform` is declared twice — one block per estate
google_org_policy_policy.p is declared twice in this file with different bodies (first at line 7)
`whatever "team" { … }` inside a `google_folder` map: an entry there is a folder's label and its body, `team { … }` or `"team" { … }` — `whatever` before the label is read by nothing; delete it
`whatever "app" { … }` inside a `google_project` map: an entry there is a project's label and its body, `app { … }` or `"app" { … }` — `whatever` before the label is read by nothing; delete it
google_storage_bucket lifecycle_rule: unknown key `bogus_key` — the provider schema names no such argument or block here
write: two resources write the same address `google_folder.a_b` (main.satz:15 and main.satz:18) — one would silently overwrite the other in main.tf
google_folder.shared is declared twice in this file under different parents: under folder "alpha" at line 17 and under folder "beta" here — one address is one resource, so give each its own label
grant: unknown key `description` in a conditional grant object — the keys are `role`, `condition`, "import-id"
claim: resources = [...] is required (a claim ships its witnesses)
claim … deviates: reason = "…" is required (a deviation is a disclosed decision, and the report carries the reason)
suppress google_org_policy_policy "x" matches nothing — stale suppression (typo or upstream rename)
suppress … role on google_organization_iam_member "group:x@example.com": the address is in conflict (⊥); suppress the whole member or resolve the conflict first
<type>.<label>: 2 disagreeing definitions — a.satz:12, b.satz:40   (under `composition conflicts`, at each site)
<type>.<label>: declared under 2 different parents — under folder "alpha" (a.satz:12), under folder "beta" (b.satz:40); one address is one resource, so give each its own label   (under `composition conflicts`, at each site)
google_storage_bucket_iam_member `bucket=acme-logs`, member group:a@example.com: the grant map is declared under different projects — under project "app" (a.satz:12), under the top level (b.satz:40); a grant map that names its scope is written through the provider of the project it stands in, and one binding is written once, so declare it in one of them   (under `composition conflicts`, at each site)
google_storage_bucket_iam_member `bucket=acme-logs`, member group:a@example.com: the grant map is declared twice in this file under different projects: under project "app" at line 12 and under project "web" here — a grant map that names its scope is written through the provider of the project it stands in, and one binding is written once; declare it in one of them
lists and blocks nested more than 256 deep — a missing `]` or `}`, or a generated file that never closes one?
write: main.satz:22: google_folder.ops: `parent` is text, got the number 123456789012 — a folder's parent is an id ("folders/…", "organizations/…") or a reference (google_folder.<label>.name)
write: main.satz:18: google_folder.finance: `"import-id"` is text, got the number 123456789012 — an import id is written in quotes
write: main.satz:30: google_project.app: `project_id` is text, got the number 4711 — a project id is written in quotes ("acme-app-001")
write: main.satz:30: google_project.app: `org` and `org_id` both state the organization the project is under — write one of them
write: main.satz:30: google_project.app: `project_service` is a list of services (`project_service = ["compute.googleapis.com"]`) — got the text "compute.googleapis.com"
write: main.satz:30: google_project.app: an entry of `project_service` is a service in quotes ("compute.googleapis.com") or an object `{ service = "compute.googleapis.com" … }` — got the number 3
write: main.satz:30: google_project.app: an entry of `project_service` is a service in quotes ("compute.googleapis.com") or an object `{ service = "compute.googleapis.com" … }` — this object names no `service`
write: main.satz:30: google_project.app: `lifecycle` is a block, written `lifecycle { … }` — got the number 3
write: main.satz:30: google_project.app: `lifecycle.ignore_changes`: an entry is an attribute name or a reference in quotes ("labels", "google_folder.x.name") — got the number 5
write: main.satz:30: google_project.app: `lifecycle.ignore_changes` is a list of attribute names or references in quotes, or one word ("all") — got the number 7
write: main.satz:41: google_cloud_identity_group.auditors: `member`: an entry is a member in quotes ("user:a@example.com") or an object `{ id = "user:a@example.com" "import-id" = "…" }` — got the number 5
write: main.satz:41: google_cloud_identity_group.auditors: `owner` is a list of members, or one member in quotes — got a block
write: main.satz:41: google_cloud_identity_group.auditors: `email` is text, got the number 5 — a group's address is written in quotes ("team@example.com")
write: main.satz:52: google_storage_bucket.logs: `lifecycle_rule` is a block, and a list on it holds one object `{ … }` per block — got the text "x" in the list
write: main.satz:52: google_storage_bucket.logs: `lifecycle_rule`: `condition` is a block, written `condition { … }` — got the text "x"
write: main.satz:60: google_org_policy_policy.p: `spec.rules`: a rule is an object `{ … }` — got the text "x"
write: main.satz:66: google_folder_iam_member.group:a@example.com: the member map stands inside no folder, so the grant has nothing to be on — write it inside the `google_folder` it grants on, or name the folder in the map (`folder = …`)
write: param `customer_organization_id` is text, got the number 123456789012 — write the value in quotes: it is written to the HCL code as text
no HCL code is written: `customer_organization_id` has no value, and 1 resource(s) would be written under an organization with no id (google_folder.ops); `customer_id` has no value, and 1 group(s) would be written under a directory with no id (google_cloud_identity_group.team). Bind the value in `params { }` — `satz init` derives it from the sign-in, and `satz interview` asks for it; for a tenant that has no organization yet, `satz bootstrap <estate> --greenfield` creates the first project without one and writes the id into the estate. `satz transpile --check` judges the estate without writing
write: main.satz:70: google_billing_account_iam_member.group:a@example.com: param `billing_account_infra` is text, got the number 5 — a billing account id is written in quotes ("012345-6789AB-CDEF01")
terraform: `backend` is a block, written `backend { … }` — got the number 5
provider `google` is a block, written `google { … }`, or a list of them, one per alias — got the number 5
`deployment_mode = "boot"`: the mode is "local" (the state in a file) or "cloud" (the state in the gcs bucket), and no backend is written for anything else
`deployment_mode = "cloud"` without a value for `svc_iac_account`: cloud mode runs every live call and `tofu` as `{svc_iac_account}@{infra_project_name}.iam.gserviceaccount.com`, so the estate binds both — bind it in `params {}`, or keep `deployment_mode = "local"`
transpile: estate.yaml is written in the pre-Satz YAML dialect, which satz does not read. satz v0.71.0 is the last release that converts it
question x: unexpected entry … — the keys are prompt, why, reversal, blast, recommend, ask_when and empty
notice want_x: unexpected entry … — the keys are text, run and severity = error | warning | info
notice want_x: `before` is no notice key — write `severity = error`
offers "presets/x.satz": the path names a pack, a `.satz` file
offers "presets/x.satz": a `by_hand` pack has no line satz writes, so it takes no phase and no block
export "Vpc": the name is an output name — lowercase letters, digits and `_`, starting with a letter
export "vpc": the value is a string, a number, a bool, a param or a list — an object is no output value here
export "nets" = all networks: `all` takes a provider resource type, `all google_…`
interface "network": holds `export` statements and `use interface` lines only, found …
use interface "core": every interface carries the core exports already — the line brings in nothing
`each topics by name { }` writes nothing — it holds the `interface` blocks written once per entry
when: expected a param, or inside an `each` a field of the entry as `each.<field>`, found …
private google_folder.x.y: the statement names one resource of the estate, `google_<type>.<label>`
private google_folder.x: written twice (line 28 and line 29)
entries topics: `key` names the field that names an entry
entries topics: the key `name` is not among the fields [topic, region]
duty: write it as an attribute, `duty_<id> = "text"`
```

The same address declared twice with the SAME body is idempotent, in one file and
across files, when both declarations stand under the same folder or project. A
resource that lives where it is written — a folder, a project, whatever is declared
inside one — takes its parent and its provider from the node around it, so the same
address under two nodes is two resources: refused at the second declaration in one
file, and the fold's conflict across files. A type satz places by its kind — a group,
an organization-level grant — has no such position and folds from anywhere.

Lists and blocks nest 256 levels deep in one file.

---

### Actions

| message | cause |
|---|---|
| `action "x": reason = "…" is required` | An action must say why the step is not a resource; it is what the warning quotes. |
| `action "x": run = "…" is required` | Nothing to run. |
| `action "x": phase = "…" — expected "before-apply" or "after-apply"` | Those are the two phases. |
| `action: unexpected entry … (keys are reason, run, args, execute_args, phase)` | An unknown key is refused. |
| `action: the name: no interpolation allowed`, `action run: …`, `action reason: …` | The name, `run`, `reason` and `phase` are literal; only `args` and `execute_args` interpolate. |
| `action "x": declared twice — a.satz:3 and b.satz:9` | Names are unique across the estate. |
| `run = "x.sh" not found. Looked in: …` | Every place that was tried, in order: the declaring file's directory, then the include dirs. |
| `run = "../x.sh" leaves the pack's folder`, `run = "/opt/x.sh" is an absolute path` | An action a `use`d file declares runs a file in that file's own folder or below it. The estate file's own action takes both forms. |
| `… is not executable. chmod +x …` | satz does not set the bit; a script that arrived via `get-presets` becomes executable when someone runs the `chmod +x`. |
| `… is a Python action, and satz runs one with uv, which is not on PATH` | Install uv. satz runs no other interpreter for a `.py` action. |

## 11. Known limits

- **Param scoping is document-ordered, not lexical.** Packs see every earlier
  file's params.
- **No list concatenation.** Overriding a list param replaces it. A pack adds to one
  with `contributes_<param>`; an estate repeats the entries it keeps.
- **`use … when` is followed unconditionally when computing which presets an
  estate uses** (`check-presets`), so a conditionally-disabled pack may be
  reported as included, so drift is over-reported rather than missed.
- **No `force` / priority channel.** "Keep my version of one pack resource" is
  a fork; `suppress` + redeclare cannot express it because the
  redeclaration lands at the same address and folds to a conflict.
- **`each` expands one level.** The label comes from a string field; a `use` or a second
  `each` inside the body is refused; and `each` stands in a resource type map, in a grant
  map (§6.5), or at the top level of a file around `interface` blocks — not in a resource's
  body, so a bare-list pack cannot hold one. `when` reads one field of the entry; there is no condition on two.
- **A condition reads one name.** `… when <param>` and `… when each.<field>` test one param
  or one field for carrying a value; there is no comparison, no `and` and no `or`, and no
  condition inside an object that is a value.
- **A pack used without a name is used once.** Its params join one estate-wide namespace,
  and the same pack used twice without a name is the same resources. A pack used several
  times is a named use (§6.9, ADR 0109), which stands in the estate file only and takes no
  `hcl`, `action`, `inputs`, `interface`, `export … = all <type>` or `offers`; its list params
  take no contribution.
- **`private` and `suppress` are read from the estate's own files**, never from a used one.
- **`satz apply` does not run actions.** `run-actions` is a separate verb, and
  `phase` only orders and selects — nothing enforces that a `before-apply`
  action ran before the apply. Coupling the two would change what `plan` means,
  which is the same reason `plan` does not transpile.
- **An action produces no evidence.** Nothing is recorded when one runs, and no
  claim can rest on it: satz cannot tell whether a given step ran against an
  organization.
- **`suppress` cannot remove an action.** `--no-pack-actions` drops every
  pack-declared one; there is no per-action subtraction.

---

## 12. Importing what exists

`satz import <source>` writes a Satz estate from something that already
exists. The shape is read off the source; the check is always the same —
`satz transpile`, then `tofu plan` against the real state must show no
destroy for what was already managed. Import ids for the live shape are the
asset path; for the others, `satz adopt` resolves them afterwards. A nested value
the API does not return while it holds the provider's default (a subnet's
`log_config.filter_expr`, default `"true"`) plans once as an in-place update to
that default; the first apply writes it and nothing about the resource changes.

| shape | when | what you get | limitations |
|---|---|---|---|
| `import state.json` (or `-` for `tofu show -json` on stdin) | you already run Terraform/OpenTofu and want the estate that reproduces its state | folders/projects nested, grants collapsed to member → roles with one line per edge, services into `project_service` with one line per service, a single nested block as a block, the organization — named by a resource (`organizations/<n>`, `org_id`) or by a top-level folder's parent, else by `--organization <n>` — referenced as `customer_organization_id`, the bootstrap params bound from what the state implies (the live row says which rules; the sign-in's facts are not read here) with inferred values marked `// inferred:`, every resource with its `"import-id"` from the state id; labels are the state's own (they are its addresses) | only `tofu show -json` output (a raw `.tfstate` is refused); a state that names no organization and no `--organization <n>` is refused and nothing is written; `--organization <n>` against a state that names another organization is refused naming both; a grant whose scope the state does not carry (`org_id`, `billing_account_id`, `folder`, `project`, `bucket`) is refused, naming the resource; a resource without `id` gets no import id; grant conditions are not carried; a row's attribute `exclude`/`map` are not applied to this shape; rows with `import: false` are skipped and listed (`type off`) unless `--all` takes every row; a grant one principal holds on two folders or two projects is refused (the map form writes one address per member and role) unless `--on-collision counter` writes the second and later as labeled resources with a running number |
| `import organizations/<n>` \| `folders/<n>` \| `projects/<id>` (or bare `import` with `root:` in `import-config.yaml`) | brownfield: nothing is in Terraform yet | one Cloud Asset sweep of the scope; every enabled type; folders and projects nested, folders labeled by display name (the number appended only where two share one), grants collapsed to member → roles with one line per edge (a bucket's or a service account's pinned to its scope in the map, one map per scope), services into `project_service` with one line per service, an organization policy as its bare constraint with `spec { … }`, a single nested block as a block, the organization referenced as `customer_organization_id` wherever its number was written; what the platform owns — the built-in `_Default`/`_Required` sinks, service agents' grants, the legacy bucket grants, Google-created service accounts — skipped and listed under the `skip:` pattern of its import-config row that matched; a folder or project that is no longer ACTIVE, everything inside one and a service Service Usage does not report enabled skipped as `not live`; an API a resource written inside a project needs and that project has off added to its `project_service` with its import id and named, which `satz plan` switches on before `tofu` starts; a subnet's local route (`nextHopNetwork`) as `platform-managed`; the providers' quota project is the first project (by id) that enables the Organization Policy and Service Usage APIs, and the report names it, or says that none does; the bootstrap params (`presets/estate-core.satz`) bound from what the identity the sweep reads as states (`customer_id`, `customer_domain`, `first_admin`, a single open billing account) — under `--as` that identity is the estate's estate account, which is nobody's `first_admin`, and `customer_domain` is the organization's — and what the sweep implies — the service account granted organizationAdmin at the organization gives `svc_iac_account` and `infra_project_name`, that project gives `infra_folder_name`, `infra_bucket_name` (its one versioned bucket) and `billing_account_infra`, the members give `estate_account_user_group`, the regional resources give `default_region`, the leading token of the project and bucket names gives `customer_shortname` (`--customer-shortname` wins) — an inferred value carrying `// inferred:` with its rule, a value nothing states left out and reported (`customer_longname` always), and every bound literal referenced wherever the body repeats it (`"serviceAccount:{svc_iac_account}@{infra_project_name}.iam.gserviceaccount.com"`); import ids = the one derivation of §12.2 — the asset path with a project number replaced by the project's id and a DNS zone's number by its name, rendered through the row's `import_id` template where it has one (`{project} {name}` for a log metric), a template placeholder nothing fills refusing the resource; required attributes the asset lacks derived (`parent`, `org_id`/`folder`/`project`, `location`/`region` from the asset name, and from the row's `import_id` template matched against the asset path segment for segment — which tells a parent's id from the resource's own, a workload identity provider's `workload_identity_pool_id` from its `workload_identity_pool_provider_id` — else a `*_id` from the path's last segment, a service account's `account_id` from its email); API vocabulary the provider spells differently is renamed per the row's `map:` (a firewall's `allowed[].IPProtocol` → `allow { protocol }`), what the API nests is flattened onto the attribute the provider names — a value whose name is an attribute of the resource, or an object of that name holding a single `enabled`/`value` (`iamConfiguration.uniformBucketLevelAccess.enabled` → `uniform_bucket_level_access`, `iamConfiguration.publicAccessPrevention` → `public_access_prevention`, `billing.requesterPays` → `requester_pays`) —, a fact the API states in other terms is converted (a lifecycle condition's `isLive` → `with_state = "LIVE"` / `"ARCHIVED"`, an empty `expirationPolicy` → `expiration_policy { ttl = "" }`, which is never expires), an empty string on a REQUIRED attribute is a value and is carried (a subscription's `expiration_policy.ttl = ""`) while an empty string on an optional attribute — which the provider reads as unset, and which an enum it validates refuses — and an empty value on a key the schema does not name are dropped, and self-link `region`/`zone`, a disk's `type` and full-name `name` values are shortened to what the provider takes; the API's shape is the provider's — a `{ fingerprint, items }` wrapper is the set or the map the attribute is (an instance's `tags`, `metadata`), a plural list whose singular is a block is that block (`networkInterfaces` → `network_interface`), an instance's `disks` are `boot_disk`/`attached_disk` by `source`, a DNS zone's `visibility` is lower case; a log bucket config's parent is written as the provider holds it (`projects/<id>`, `folders/<n>`, `organizations/<n>`), a reference naming a project by its number names it by its id, and a disk's `architecture`, which the provider does not read back on import, is left out and listed; where the asset's parent does not decide between two types that name none, the provider schema does (a `project` argument serves a project, a `parent` of its own an organization or a folder) | only rows with `import: true` AND an `asset_type` are swept, and never a row with `importable: false` (the provider has no import for it: a service account key), which `--all` leaves off (21 enabled by default — the landing-zone types plus VPC network/subnet/firewall, Pub/Sub topic, Secret Manager secret, log metric, Artifact Registry repository, each verified live to plan as import-only; `--all` switches on every row with an `asset_type`; `--only` narrows, never widens; `--exclude` leaves types out; an enabled row with `asset_type: TODO` is an error, and an enabled row with no `asset_type` — a firewall-policy rule or association, which Cloud Asset carries inside its policy's asset — is named as state shape only); IAM conditions are not carried; no Cloud Identity groups (not in Cloud Asset — state shape or `adopt`); a resource whose required attribute cannot be derived is skipped and named; an asset type Cloud Asset Inventory does not serve is found by halving the refused request, left out and named at the end of the run with the rows that asked for it, while any other fetch error aborts the run, and so does a sweep in which EVERY type asked for was refused — that is the scope, however few types were asked; the run prints as whom it sweeps before the first request; a page is 1000 assets; a grant one principal holds on two folders or two projects is refused (the map form writes one address per member and role) unless `--on-collision counter` writes the second and later as labeled resources with a running number; a type no row maps is skipped as `unmapped` — `--generate-unmapped` asks the provider for its configuration instead (§12.2); `force_destroy` is a Terraform-only switch no API reports and is never imported — an estate that wants it declares it; a key the provider does not speak is dropped, counted per type and named with `--verbose`, while an attribute the provider schema DOES name whose value the import could not place is printed per resource with its reason on every run, because an apply would reset it |
| `--into <estate>` | the estate exists; take over what it does not declare yet | packs `imported-<scope>[-<container>].satz` plus `use` lines inserted at the declaring folder/project, and `imported-<scope>-generated.satz` with `--generate-unmapped` (§12.2) | live shape only; the scope must be the estate's `customer_organization_id` or inside it (a folder or project is walked up through Resource Manager as the estate's identity), else refused before the sweep; runs as the estate's estate account, or as the signed-in person for a local-mode estate or under `--no-impersonate`, and says which; if ANY declared resource fails to resolve live (error, ambiguity), nothing is written — except a declared IAM grant whose import id cannot be composed, which is named, left unsubtracted, and does not stop the run; a grant whose member is a log sink's `writer_identity` resolves with the identity the live sink carries; the packs, the `use` lines and the removal of a pack nothing is left in are written only after every step that can refuse has run; the packs are regenerated wholesale on every run — hand edits go into the estate, never into an `imported-*` pack; a `use` is inserted automatically only where the container is declared in the estate file itself |
| `--as <estate>` | the estate exists and holds the role, and you want a new file rather than the delta | the same sweep as a bare `import`, read as that estate's estate account | live shape only; refused together with `--into`, which names an estate already; refused for an estate that impersonates no service account — a local-mode estate, or any estate under `--no-impersonate` — since the sweep would read as the caller, which a bare `import` does; the scope must be the estate's `customer_organization_id` or inside it, else refused before the sweep; the estate is read for its `svc_iac_account`, `infra_project_name`, `deployment_mode` and `customer_organization_id` and nothing else, and nothing is written into it |
| `import ./hcl/ [--wrap-all]` | hand-written or generated `.tf` (`gcloud beta resource-config bulk-export`, `tofu plan -generate-config-out` — run by hand, or by `import --generate-unmapped`) | `variable` promoted to params, a `locals` entry to a local value (`local.y` read as `y`), one used as the organization to `customer_organization_id`; schema-known, identifier-labeled `resource` blocks whose values are literals, params or `${…}` references as Satz resources placed under the folder/project they reference; a `count = length(<promoted list>)` whose entry is read as `<list>[count.index]` or `element(<list>, count.index)` expanded into one resource per distinct entry, labeled after the entry, a repeated entry folded with a note; a variable used as the organization bound to `customer_organization_id`; what a converted resource took from the default `google` provider carried (the project as placement or as its `project`, the region and zone into the estate's `providers`); everything else verbatim in `hcl trust "imported from <file>:<line>"`; the report says why per block, naming the block that started a chain of wraps | the `terraform` block is dropped (the transpile writes it); a `provider` block is carried verbatim when a verbatim block or a resource naming it uses it and dropped otherwise — under `--wrap-all` every one is carried but one whose alias the estate declares itself (`google.google`, `google-beta.google-beta`), which the header and the report name; `--wrap-all` promotes nothing, since a param is a conversion; services and grants lose their labels (they become list/map entries); a `project_service` with more than `service` is wrapped; a scope written as an expression satz cannot place is wrapped; the estate gets a local backend and google/google-beta providers to edit, and is bound to the one organization the configuration names (a literal `organizations/<n>` parent, an `org_id`, an organization policy's parent) or `--organization <n>` names — refused, writing nothing, when neither does, when the two disagree, or when the configuration names two; `--wrap-all` names none, so it needs the flag; no import ids (`adopt`); a `${…}` reference is opaque to the compliance plane; a `${…}` from a converted block to a wrapped one, or to an address no block declares, refuses the whole import |

### 12.1 From existing Terraform (`./hcl/`)

Three tiers. A `variable` with a literal `default` becomes a **param** — params are
Satz's variables, so the result stays re-parameterizable — and a `locals` entry with a
literal value, or a template over those, a **local value** of the estate (§6.3). A `resource` block of a schema-known type becomes a **Satz
resource** when every value is a literal, a promoted param, or a reference to a
managed resource; the folder/project it references (`parent`, `folder_id`,
`project`) decides where it is placed. Every other block is carried **verbatim**
inside `hcl trust "imported from <file>:<line>" { … }` — it is applied exactly as
written, but the fold cannot compose it and the compliance plane cannot see into
it. The report accounts for every block.

A promoted declaration that a wrapped block still reads is **carried verbatim as
well**, so the wrapped block's `var.x` keeps resolving. A `${…}` reference is
opaque to the compliance plane: a claim cannot reason about it.

A converted resource may reference only another converted one. satz writes no
address for a verbatim block — `hcl trust` is text, and the transpile's manifest
does not hold it — so a `${…}` that crosses from a converted block to a wrapped
one, or names an address no block in the import declares, is an estate
`satz transpile` refuses with `written-reference`. The import refuses first,
names both sides with the reason the other one is verbatim, and writes nothing:
make the referenced block convertible, import the file that declares it too, or
carry everything verbatim with `--wrap-all`.

| HCL | Becomes |
|---|---|
| `resource` of a schema-known type, identifier label, values that are literals, promoted params or `${…}` references | a Satz resource: attributes as written, repeated nested blocks → a list of objects, `lifecycle` as declared; the label kept for plain resources (services and grants become list/map entries and lose theirs) |
| `variable "x" { default = <literal> }` | **promoted** to `params { x = … }`; `var.x` becomes a bare param reference, `"a-${var.x}"` the interpolation `"a-{x}"` |
| `locals { y = <literal> }` | **promoted** to `locals { y = … }`; `local.y` becomes the bare name `y`, `"a-${local.y}"` the interpolation `"a-{y}"` |
| `variable "x"` with no `default` | named in the header, given no value — `satz transpile` stops with `unknown param 'x'` until it is bound, which is the same gate the source had |
| a variable or local used as the organization — `org_id = var.x` on any resource, `parent = "organizations/${var.x}"` | **bound** to the organization: `params { x = customer_organization_id }`. One with no `default` binds to the organization `--organization` names; without the flag, a project or folder it places wraps with that reason. One whose value is an organization number binds the estate to that number, like a literal `org_id`. Carried verbatim for a wrapped block that reads it, a declaration with no `default` is given the organization as its `default` |
| a reference to a managed resource (`google_project.p.number`), anywhere in a value | carried verbatim as Satz `${{…}}`, which writes back byte-identically |
| a `*_iam_member` whose scope is neither project, folder nor organization (a service account's, a bucket's) | the **scope-pinned member map** of §6.5, one map per scope value (`bucket = "${{google_storage_bucket.logs.name}}"` beside the members); a grant type whose schema singles out no scope attribute stays a labeled resource |
| a resource whose `project` is a **literal** id of a `google_project` in the input (`gcloud … bulk-export` and `tofu plan -generate-config-out` write literals) | placed under that project, the attribute dropped — the same as a reference; a literal id no project in the input carries stays an attribute at the top level |
| `google_folder` (`parent` = the organization, or a reference to a folder in the input), `google_project` (`folder_id` a folder reference, or `org_id`), `google_project_service` / `google_project_iam_member` / any project-scoped resource whose `project` references a project in the input, `google_folder_iam_member`, `google_organization_iam_member` | placed: nested under the folder/project they reference; grants become grant-map entries (a `condition` block travels in the object form), services the project's `project_service` list; `customer_organization_id` is inferred from the literals |
| a project whose `folder_id` is a folder *number*, a resource whose parent is wrapped (its reason names the block that started the chain and that block's own reason), a scope written as any other expression, groups, memberships, `*_iam_binding` / `_policy` / `_audit_config` (authoritative: they own every binding on their target), billing grants (they hoist to the estate's billing scope), a grant without a resolvable `member`/`role`, a `project_service` carrying more than `service` | wrapped, with the reason (closure by dependency: a child of a wrapped container is wrapped too) |
| `provider = google-beta.google-beta` on a resource | kept as the Satz body key `provider`, which writes back as the reference it was. The estate's own `google.google` is left out — the transpile writes it on every resource that names no other. A folder, a project, a project's service list, a group and a grant map are built from a form with no room for an alias: there an alias that is not the estate's own wraps the block |
| `depends_on = [google_project_service.x]` | dropped, and reported per block (`--verbose`). satz derives a plan's ordering from the estate — a grant on a declared service account or group waits for it, the policies on one parent are chained, a resource waits for the services that enable its APIs. An edge naming a block this import does not carry wraps the block instead: nothing can re-derive it |
| `count = length(var.x)` over a promoted list of scalars, each entry read as `var.x[count.index]` or `element(var.x, count.index)` | **expanded**: one Satz resource per distinct entry, labeled after it (`state_europe_west3`), by its position when the entry makes no identifier or two entries shorten to one label. A list naming one entry twice is one resource: the repeat is folded and the report notes it — Satz writes one resource per address |
| a `resource` using `count` of any other form (the reason names the forms that expand)/`for_each`/`dynamic`, a function call, a conditional (`? :`), an arithmetic or `for` expression, a `data.`/`module.` reference, a name no `variable` or `locals` declares, a string holding a literal `${` (written `$${`), a type not in the schema, a label that is not an identifier (letters, digits and `_`), a grant whose `member` is not `<type>:<value>` (a grant map reads a key with no `:` as the scope it pins) | wrapped, with the reason |
| `module`, `data`, `output`, `moved`, `import` | wrapped |
| a `variable` or `locals` whose value is not literal | wrapped, and the names it declares stay Terraform variables |
| `terraform` | dropped, also under `--wrap-all`: the transpile writes it |
| `provider` | the transpile writes the estate's own providers, all aliased (`google.google`), and every converted resource names one. A converted resource that names no provider relied on the source's default `google` provider, so what it took from it is carried: the default **project** as placement — into the imported project whose `project_id` it folds to, through params and templates (`"${var.prefix}${var.org_id}"`) — or, when no imported project has that id, as the resource's own `project`; the **region** and **zone** into the estate's `providers { google { … } }`, which the per-project aliases take theirs from. A default satz cannot write (a `data.` reference) wraps each resource that relied on it, naming it. The block itself is carried verbatim when a block that stays verbatim — a resource or `data` block naming it or naming no provider, a `module` — or a converted resource naming it uses its configuration, and dropped otherwise; its row says which, and what was carried. Under `--wrap-all` every `provider` block is carried verbatim, except one whose alias the estate declares itself (`google.google`, `google-beta.google-beta`): that one is dropped, and the header and the report name it and the settings it held |

**Which row an asset is mapped through.** An asset type may be named by several
import-config rows: `logging.googleapis.com/LogSink` is named by
`google_logging_project_sink`, `google_logging_folder_sink`,
`google_logging_organization_sink` and `google_logging_billing_account_sink`, and
`storage.googleapis.com/Bucket` by `google_storage_bucket` and
`google_storage_bucket_iam_member`. Two things decide, in this order:

1. the **content type**: an asset carrying the resource is mapped through a
   `content_type: RESOURCE` row, one carrying an IAM policy through an
   `IAM_POLICY` row;
2. the **parent**, read off the asset's own name — `projects/…`, `folders/…`,
   `organizations/…`, `billingAccounts/…` — and compared with the parent each
   candidate Terraform type is for, which the provider spells into the type name
   (`google_logging_folder_sink` is for a folder). A type that names no parent
   serves any parent, and is taken only where no type that names one fits.

Where the two leave one row, that row maps the asset. Where they leave several —
the provider has `google_compute_router`, `_router_interface`, `_router_nat` and
`_router_peer` for `compute.googleapis.com/Router`, and none of them names a
parent — the asset is reported `ambiguous` with the types named, and `--only
<type>` picks one. Where they leave none because every enabled row is for another
parent, the asset is reported with that reason. The table's own order decides
nothing.

### 12.2 What the live sweep cannot map (`--generate-unmapped`)

The live sweep fetches the asset types the enabled import-config rows name and
maps each asset through its row. What comes back and cannot be expressed is
skipped and listed as `unmapped`: a required attribute that is not in the asset
data and cannot be derived, an asset whose data holds nothing the provider schema
knows, an asset whose content type or parent no enabled row covers, an asset with
no organization/folder/project scope at all. (A type no row names is never
fetched, so it is not among them — give it a row.) `satz import <scope>
--generate-unmapped` hands exactly those to the provider:

```bash
satz import organizations/123456789012 --generate-unmapped
```

It writes a scratch directory — `<base>-generate/` — holding
`imports.tf`: the providers at the versions `config.toml` pins, and one

```hcl
import {
  to = google_dns_managed_zone.corp
  id = "projects/acme-infra-001/managedZones/corp"
}
```

per unmapped resource. Then `tofu init` and `tofu plan
-generate-config-out=generated.tf` run there, and `generated.tf` goes through the
hcl shape of §12.1 into `<base>-generated.satz`. The two files stay separate: one
is what satz converted, the other what the provider wrote, and which of it
belongs in the estate is a reading decision — the generated file carries no `use`
line, and joining it is one.

The id is the one the mapped resources' `"import-id"` carries — one derivation
for both, and for `--into`'s subtraction below:

1. the asset's relative resource name, with a project number replaced by the
   project's id and a DNS managed zone's number by the zone's name, both read off
   the Project and ManagedZone assets of the same sweep;
2. `google_compute_instance_settings` without the `/InstanceSettings` its Cloud
   Asset name appends — the provider imports the singleton by its collection path;
3. rendered through the import-config row's `import_id` template where the row
   has one: each `{placeholder}` from the path segment standing where the
   template puts it, else `{project}` from the path, else the resource's own
   attribute of that name.

| type | template | id |
|---|---|---|
| `google_compute_instance_settings` | `projects/{project}/zones/{zone}/instanceSettings` | `projects/<p>/zones/<z>/instanceSettings` |
| `google_dns_managed_zone` | `projects/{project}/managedZones/{name}` | `projects/<p>/managedZones/<zone name>` |
| `google_dns_record_set` | `projects/{project}/managedZones/{managed_zone}/rrsets/{name}/{type}` | `projects/<p>/managedZones/<zone name>/rrsets/<name>/<type>` |
| `google_logging_metric` | `{project} {name}` | refused: the path does not state `name`, and nothing of an unmapped resource's data is carried |

A record set whose managed zone this sweep did not read is refused with that
reason — sweep `dns.googleapis.com/ManagedZone` as well, or correct the id by hand
in `imports.tf`. A template placeholder that neither the path nor the resource
fills refuses the resource, naming the placeholder.

The child's `provider` blocks name `project` and `billing_project`,
`user_project_override = true`, and `impersonate_service_account` where the run is
bound to an estate. The project is the one the estate the resources are read for
bills to: the `billing_project` of the default `google` provider the estate
transpiles to under `--into`, and the quota project the run writes into the new
estate's `providers` block otherwise. A run with no such project writes a provider
block that names none.

`<base>` is the file the run is named after, and both files are written beside
it. A plain sweep is named after the estate it writes, `discovered.satz` or the
`-o` path, so its files are `discovered-generate/` and `discovered-generated.satz`.
With `--into` it is the scope's top-level pack,
`imported-organizations-123456789012.satz`, so they are
`imported-organizations-123456789012-generate/` and
`imported-organizations-123456789012-generated.satz`, beside the packs of that
run: two scopes imported into one estate keep their own files, the way their
packs do. A `<base>-generated.satz` that is already there is the operator's to
merge: the run is refused, naming it, before anything is swept. Merge what you
keep into the estate, delete the file, and run again.

Only `unmapped` is generated for. A type switched off (`import: false`, `--only`,
`--exclude`), a platform-owned object and a resource whose parent is outside the
import were left out on instruction, and the fallback does not undo it. An
`ambiguous` resource is listed with its reason among the ones it cannot generate
for: no Terraform type was chosen, so there is no `to =` to write.

What it cannot generate for is listed with the reason, one line each:

```text
generate-unmapped: 4 unmapped resource(s) the provider can be asked for, 1 it cannot:
  not generated  //aiplatform.googleapis.com/projects/acme-infra-001/locations/europe-west3/datasets/9 — no import-config
                 row names asset type aiplatform.googleapis.com/Dataset, so there is no Terraform
                 type to import as
```

The provider reads the resources one at a time, writes the configuration for the
ones it could read and reports the rest, so a refused id costs that resource and
not the run. What is on disk decides, never the exit code: every resource satz
asked for gets one of four verdicts, and the ones the provider reported carry its
own words.

```text
generate-unmapped: 33 written, 1 written incomplete, 1 refused, 0 unaccounted for:
  written        //dns.googleapis.com/projects/acme-net/managedZones/1234567890 = google_dns_managed_zone.corp
  incomplete     //cloudasset.googleapis.com/organizations/123456789012/feeds/estate = google_cloud_asset_organization_feed.estate
      │ Error: Missing required argument
      │ The argument "billing_project" is required, but no definition was found.
  refused        //compute.googleapis.com/projects/acme-net/zones/europe-west3-b/instanceSettings/InstanceSettings = google_compute_instance_settings.instancesettings
      │ Error: Cannot import non-existent remote object
```

**written** is a `resource` block in `generated.tf` that no OpenTofu error message names;
**incomplete** is a block the provider still reported — generated, and not
applicable as it stands, the message saying what is missing;
**refused** is no block and an error message, or a block that holds `null` for an
attribute the provider schema requires, whose verdict names those attributes;
**unaccounted for** is no block and no error message, which satz names rather than
counting as either. An error message names a resource by its address, by its block
header, or — when the provider fails to read it — by its import id alone. An error message that names no resource satz asked for is printed
whole. `generated.tf` is read back as Satz without the refused blocks, a `null`
the provider wrote for any other attribute left out as the absent value it is, and
`imports.tf` stays where it is: correcting the
refused ids there and running the two commands by hand — `tofu plan
-generate-config-out=generated.tf`, then `satz import <that file>` — brings the
rest in. `init` failing, and a plan that generated no resource at all, end the
run.

With `--into` the delta's own subtraction applies to the fallback as well: an
unmapped resource whose import id IS a live id the estate already resolved to is
named and not generated for, because the estate has it — a zone Cloud Asset names
by its number and the estate declares by its name included. The test is equality
of the id; a resource the estate declares under an id of another form stays in
the list. That run is bound to the estate's estate account, and the
child reads as it: satz writes `impersonate_service_account` into the provider
block of `imports.tf`. A plain sweep is bound to nothing, and the block
impersonates nobody.

The flag is the live shape's. On a state file it is refused: those resources are
already managed, and their configuration is the `.tf` the state was applied from,
which the hcl shape reads. On the hcl shape it is refused too — that shape is
what READS `-generate-config-out` output.

### 12.3 The pre-Satz YAML dialect

satz reads no YAML estate or pack. `transpile`, `import` and every other command
take `.satz` and refuse a `.yaml` file by name, pointing at satz v0.71.0 — the
last release that converts it:

```text
transpile: estate.yaml is written in the pre-Satz YAML dialect, which satz does not read.
satz v0.71.0 is the last release that converts it:

    cargo install --git https://github.com/tjirsch/satz --tag v0.71.0 --locked
    satz import estate.yaml --kind estate            # --kind pack for a pack
    cargo install --git https://github.com/tjirsch/satz --locked
    satz fmt estate.satz
    satz merge-presets --estate estate.satz
```

`satz fmt` puts the conversion in the canonical layout and `merge-presets` brings
it up to the current preset library. The conversion may need edits; `satz
transpile` and a `tofu plan` that shows no destroy for what the estate already
manages is the check.

`presets/import-config.yaml` and the catalogs under `presets/catalogs/` are data
files, not estates. They are YAML and stay YAML.

A brownfield estate never needs the dialect: the state, live and HCL shapes above
write Satz directly, through the same printer.
