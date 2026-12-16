#!/usr/bin/env bash
# The smoke matrix: every estate-consuming command, end to end, against the
# fixture estate in tests/smoke/. Offline — nobody signed in, no organization. It proves that the
# COMMANDS run, once each, at their core; the unit tests judge the engines and
# pin the fixed bugs.
#
#   scripts/smoke.sh            # builds target/release/satz, then runs it
#   SATZ=path/to/satz scripts/smoke.sh   # …or run a binary you built yourself
#   SMOKE_SKIP_CARGO_TEST=1 scripts/smoke.sh   # CI: the checks job runs cargo test
#
# `tofu` is optional: with it on PATH the transpiled HCL is also `tofu validate`d
# (no state, no cloud). Providers are downloaded once into TF_PLUGIN_CACHE_DIR.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
# Always built, so the working tree answers rather than a leftover binary; cargo is a
# no-op on a warm tree. An explicit SATZ means the caller built it and owns whether it
# is current; that path is never rebuilt.
if [ -n "${SATZ:-}" ]; then
  satz="$SATZ"
  [ -x "$satz" ] || { printf 'SATZ=%s is not an executable\n' "$satz" >&2; exit 1; }
else
  satz="$root/target/release/satz"
  (cd "$root" && cargo build --release --quiet --locked)
fi
# no GitHub update check per invocation (CI runners share the unauthenticated quota)
if [ ! -f "$HOME/.config/satz/satz.toml" ]; then
  mkdir -p "$HOME/.config/satz" && printf 'self_update_frequency = "never"\n' > "$HOME/.config/satz/satz.toml"
fi
# Every `tofu init` below reads the providers from one cache instead of downloading
# them. Its directories have no lock file, and without the second variable tofu
# downloads again to check the cached copy; the lock files it writes here are scratch.
export TF_PLUGIN_CACHE_DIR="${TF_PLUGIN_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/satz-smoke/tofu-plugins}"
export TF_PLUGIN_CACHE_MAY_BREAK_DEPENDENCY_LOCK_FILE=true
mkdir -p "$TF_PLUGIN_CACHE_DIR"
cd "$root/tests/smoke"
rm -rf hcl interfaces project/hcl project/interfaces tmp yaml/imported-*.satz yaml/identity-*.satz evidence
mkdir -p tmp

step() { printf '\n==> %s\n' "$*"; }
fail() { printf '\nSMOKE FAILED: %s\n' "$*" >&2; exit 1; }

# First, on the clean tree: every Satz file in the repository is in its canonical
# layout. Later steps write .satz files of their own under tests/smoke.
step "fmt --check: every Satz file in the repository is formatted; --stdin round-trips"
"$satz" fmt --check "$root/presets" "$root/packs" "$root/tests" "$root/examples" > tmp/fmt-check.txt 2>&1 \
  || fail "satz fmt --check: run \`satz fmt presets packs tests examples\` and commit:\n$(cat tmp/fmt-check.txt)"
grep -q 'fmt --check: OK' tmp/fmt-check.txt || fail "fmt --check did not report OK"
"$satz" fmt --stdin < yaml/showcase.satz > tmp/fmt-stdin.satz || fail "fmt --stdin failed"
cmp -s yaml/showcase.satz tmp/fmt-stdin.satz || fail "fmt --stdin changed an already formatted file"
printf 'a = "open' | "$satz" fmt --stdin > /dev/null 2> tmp/fmt-err.txt && fail "fmt --stdin accepted an unterminated string"
grep -q 'unterminated string' tmp/fmt-err.txt || fail "fmt did not name the parse error:\n$(cat tmp/fmt-err.txt)"

step "lsp: the language server answers an editor — messages, completion, hover, definition, formatting"
python3 "$root/tests/smoke/lsp_client.py" "$satz" yaml/showcase.satz || fail "satz lsp did not answer as an editor expects"

step "init: the estate satz writes is in the canonical layout"
# init fetches the schema of every provider the config names, unless it is already
# there. Seeding the fixture keeps these steps offline — the fetch itself is
# `tofu providers schema`, which `update-schema` shares.
seed_schemas() {
  mkdir -p "$1/schemas"
  cp "$root/tests/schemas/google.json" "$1/schemas/google.json"
  cp "$root/tests/schemas/google.json" "$1/schemas/google-beta.json"
}
# the presets beside the estate carry the pack graph, which is where the menu comes from
rm -rf tmp/init && mkdir -p tmp/init && seed_schemas tmp/init && ln -s "$root/presets" tmp/init/presets
(cd tmp/init && "$satz" init --customer-id C0example --customer-shortname acme \
  --billing-account-infra 012345-6789AB-CDEF01 --default-region europe-west3 \
  --customer-organization-id 123456789012 --customer-domain example.com \
  --infra-project-name acme-infra-001 --infra-bucket-name acme-infra-state > ../init.txt 2>&1) \
  || fail "satz init failed:\n$(cat tmp/init.txt)"
"$satz" fmt --check tmp/init/satz/C0example.satz || fail "satz init wrote an estate that is not in the canonical layout"
# the estate directory init creates, and names in config.toml, is satz/
grep -qx 'yaml_dir = "satz"' tmp/init/config.toml && [ ! -e tmp/init/yaml ] \
  || fail "satz init must create satz/ and name it in config.toml:\n$(cat tmp/init/config.toml)"
grep -qx 'interfaces_dir = "interfaces"' tmp/init/config.toml \
  || fail "satz init must name interfaces_dir in config.toml:\n$(cat tmp/init/config.toml)"
# the workload folder is an answer, not a flag: init leaves `workload_folder_name` open and
# writes no section for it, and the removed flag is refused
grep -q 'workload_folder_name\|export "workload_folder"\|google_folder.workload_folder' tmp/init/satz/C0example.satz \
  && fail "satz init must leave the workload folder to the answer of workload_folder_name:\n$(grep -n workload_folder tmp/init/satz/C0example.satz)"
"$satz" init --workload-folder-name Workloads > tmp/init-flag.txt 2>&1 && fail "satz init took the removed --workload-folder-name"
grep -q -- "--workload-folder-name" tmp/init-flag.txt || fail "the refusal of --workload-folder-name does not name it:\n$(cat tmp/init-flag.txt)"
# init invents nothing: a value nobody supplied and nothing could derive is written `none`.
rm -rf tmp/init-bare && mkdir -p tmp/init-bare && seed_schemas tmp/init-bare
(cd tmp/init-bare && GOOGLE_APPLICATION_CREDENTIALS=/nonexistent CLOUDSDK_CONFIG=/nonexistent \
  "$satz" init --customer-id C0bare > ../init-bare.txt 2>&1) \
  || fail "satz init with nobody signed in must still write an estate:\n$(cat tmp/init-bare.txt)"
grep -qE '^  customer_organization_id += none$' tmp/init-bare/satz/C0bare.satz \
  || fail "an organization id nobody supplied must be none, never a placeholder:\n$(grep organization tmp/init-bare/satz/C0bare.satz)"
grep -qE '^  first_admin += none$' tmp/init-bare/satz/C0bare.satz \
  || fail "an admin nobody supplied must be none:\n$(grep first_admin tmp/init-bare/satz/C0bare.satz)"
grep -q 'nothing could be derived' tmp/init-bare.txt \
  || fail "init must say that it derived nothing:\n$(cat tmp/init-bare.txt)"
# the pack menu is written commented out: an init estate transpiles with no presets fetched
grep -q '// use "presets/estate-map.satz"' tmp/init/satz/C0example.satz \
  || fail "satz init wrote no pack menu — an estate nothing can add a pack to"
# with no presets there is no graph: no menu, and init says which two commands write it
if grep -q '// use "presets/estate-map.satz"' tmp/init-bare/satz/C0bare.satz; then
  fail "an init estate with no pack graph must carry no pack menu"
fi
grep -q 'satz get-presets`, then `satz merge-presets`, write the pack lines' tmp/init-bare.txt \
  || fail "init without a pack graph must say what writes the menu:\n$(cat tmp/init-bare.txt)"
if grep -qE '^use "presets/' tmp/init/satz/C0example.satz; then
  fail "an init estate must transpile with no presets fetched — bootstrap is the next command"
fi

step "transpile, and transpile --check: in memory, the yaml/-prefixed form, nothing written"
"$satz" --config . transpile yaml/smoke.satz --check > tmp/check.txt
grep -q 'transpile --check: OK' tmp/check.txt || fail "--check did not report OK:\n$(cat tmp/check.txt)"
[ ! -d hcl ] || fail "--check wrote hcl/"
"$satz" --config . transpile smoke.satz
for f in main.tf providers.tf variables.tf terraform.tfvars; do
  [ -s "hcl/$f" ] || fail "hcl/$f missing or empty"
done
grep -q 'resource "google_org_policy_policy"' hcl/main.tf || fail "the CIS pack's policies are not in main.tf"
grep -q 'resource "google_cloud_identity_group_membership"' hcl/main.tf || fail "the group member was not written"
grep -q 'ignore_changes' hcl/main.tf || fail "group lifecycle default missing"
# the provenance line, added at write time: which satz written this, and from what
head -1 hcl/main.tf | grep -q 'Generated by satz v.*smoke.satz' \
  || fail "main.tf carries no provenance line naming its estate:\n$(head -1 hcl/main.tf)"

# Every project's provider alias is the estate's provider scoped to that project: its
# own project as the quota project, and the region the estate works in. A literal
# region put regional resources in Frankfurt whatever the estate said, and a central
# quota project had Google test the API on a project the resource is not in.
grep -q 'billing_project = "corp-log-infra-001"' hcl/providers.tf \
  || fail "the log project's alias does not bill to that project:\n$(cat hcl/providers.tf)"
[ "$(grep -c 'region = "europe-west3"' hcl/providers.tf)" = "$(grep -c '^provider "google' hcl/providers.tf)" ] \
  || fail "not every provider block works in the estate's region:\n$(cat hcl/providers.tf)"

if command -v tofu >/dev/null 2>&1; then
  step "tofu validate"
  (cd hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color)
else
  step "tofu not on PATH — validate skipped"
fi

step "a top-level folder says its parent: a reference to a declared folder, or the id of one that exists (ADR 0085)"
"$satz" --config . transpile folder-parent.satz --output "$PWD/tmp/folder-parent-hcl" >/dev/null 2>tmp/folder-parent.err \
  || fail "the folder-parent estate does not transpile:\n$(cat tmp/folder-parent.err)"
fp=tmp/folder-parent-hcl/main.tf
for f in by_param by_reference shop_frontend; do
  grep -A3 "^resource \"google_folder\" \"$f\"" "$fp" | grep -q '^ *parent *= google_folder.workloads.name$' \
    || fail "the folder $f does not name its parent by reference:\n$(grep -A4 "\"google_folder\" \"$f\"" "$fp")"
done
grep -A3 '^resource "google_folder" "shop_data"' "$fp" | grep -q '^ *parent *= "folders/222222222222"$' \
  || fail "a parent that is an id is not written as it is:\n$(grep -A4 '"google_folder" "shop_data"' "$fp")"
grep -A3 '^resource "google_folder" "workloads"' "$fp" | grep -q '^ *parent *= "organizations/123456789012"$' \
  || fail "a top-level folder without a parent is not under the organization"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/folder-parent-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the folder-parent estate does not validate"
fi

step "showcase: every language feature in one estate (the reference cites it)"
"$satz" --config . transpile showcase.satz --output "$PWD/tmp/showcase-hcl" >/dev/null 2>tmp/showcase-transpile.err \
  || fail "the showcase does not transpile:\n$(cat tmp/showcase-transpile.err)"
sc=tmp/showcase-hcl/main.tf
# The reference example puts every resource where it belongs: the pack's bucket is
# declared outside a project and names its own, so the transpile has no scope to warn about.
grep -q 'sets no `project`' tmp/showcase-transpile.err \
  && fail "the showcase declares a resource outside a project without naming one:\n$(cat tmp/showcase-transpile.err)"
awk '/^resource "google_storage_bucket" "pack_bucket"/ { inside = 1 } inside && /^}/ { exit }
     inside && /project = "corp-infra-001"/ { found = 1 } END { exit !found }' "$sc" \
  || fail "the pack's bucket does not name its project"
grep -q 'vmExternalIpAccess' "$sc" && fail "suppressed policy was written"
grep -q 'compute.managed.requireOsLogin' "$sc" || fail "policy from the \`as\` pack missing"
grep -q 'roles/browser' "$sc" && fail "suppressed role was written"
grep -q 'roles/iam.securityReviewer' "$sc" || fail "the member's other role vanished with the suppressed one"
grep -q 'audit-objects-only' "$sc" || fail "conditional grant missing"
grep -q 'trusted: reviewed' "$sc" || fail "hcl trust reason missing"
grep -q 'showcase-action' "$sc" && fail "an action leaked into main.tf — nothing about an action is ever written"
grep -q 'showcase-step' "$sc" && fail "an action name leaked into main.tf"
grep -q 'optional-001' "$sc" && fail "a \`when\`=false pack was pulled in"
grep -q 'corp-pack-bucket-001' "$sc" || fail "top-level pack resource missing"
# `named`: one pack used twice, each under its prefix with params of its own
awk '/^resource "google_storage_bucket" "reports__kept"/ { inside = 1 } inside && /^}/ { exit }
     inside && /name = "corp-reports"/ { n = 1 } inside && /location = "europe-west3"/ { l = 1 } END { exit !(n && l) }' "$sc" \
  || fail "the named use reports is not written under its prefix with its params:\n$(grep -A6 reports__kept "$sc")"
grep -A5 '^resource "google_storage_bucket" "scratch__kept"' "$sc" | grep -q 'location = "EU"' || fail "the named use scratch does not take the pack's default"
grep -q '^reports--bucket-purpose = "reports"$' tmp/showcase-hcl/terraform.tfvars || fail "a named use's param is not <use>--<param> in terraform.tfvars"
grep -q 'bucket-adopted' tmp/showcase-hcl/variables.tf tmp/showcase-hcl/terraform.tfvars && fail "a named use's acknowledgement became a variable"
# a named use's export is the output <use>__<export>, reading the use's own bucket
for u in reports scratch; do
  grep -q "^output \"${u}__bucket\" {" tmp/showcase-hcl/outputs.tf || fail "the named use $u's export is not the output ${u}__bucket:\n$(cat tmp/showcase-hcl/outputs.tf)"
  grep -q "${u}__bucket *= google_storage_bucket.${u}__kept.name" tmp/showcase-hcl/outputs.tf || fail "the export of $u does not read its own bucket:\n$(grep -n "${u}__bucket" tmp/showcase-hcl/outputs.tf)"
done
"$satz" --config . presets showcase.satz --format text --out - 2>/dev/null | grep -q '^  showcase-bucket.satz named scratch (line ' \
  || fail "satz presets does not list the showcase's named use"
grep -q 'location = "europe-west3"' "$sc" || fail "estate param did not override the pack default"
grep -q 'groups/01abcdef2ghijk3' tmp/showcase-hcl/imports.tf || fail "import-id did not reach imports.tf"
grep -q 'num_newer_versions' "$sc" || fail "list-of-objects lifecycle rules missing"
# `each`: one topic per entry of event_topics, labeled by name, the fields read
for t in orders billing; do
  grep -q "resource \"google_pubsub_topic\" \"$t\"" "$sc" || fail "each did not write the topic $t:\n$(grep -A4 google_pubsub_topic "$sc")"
done
grep -q 'name = "corp-billing"' "$sc" && grep -q 'message_retention_duration = "604800s"' "$sc" || fail "each did not read the entry's fields, or the list's default:\n$(grep -A5 'google_pubsub_topic" "billing"' "$sc")"
grep -q 'name = "corp-billing-dead-letter"' "$sc" || fail "the default that reads another field of the entry (dead_letter = each.name) did not fill it:\n$(grep -A3 'google_pubsub_topic" "billing_dead_letter"' "$sc")"
# `each … when subscription`: only the entry that carries the field gets a subscription
grep -q 'resource "google_pubsub_subscription" "orders"' "$sc" || fail "each … when did not write the entry that carries the field"
grep -q 'resource "google_pubsub_subscription" "billing"' "$sc" && fail "each … when wrote an entry that does not carry the field"
grep -q 'google_storage_bucket_iam_member' "$sc" || fail "bucket-scoped grant missing"
grep -q 'bucket = "corp-audit-logs-archive"' "$sc" || fail "the member-map form of a bucket-scoped grant, its scope read from a local value, did not reach main.tf"
[ "$(grep -c 'resource "google_storage_bucket_iam_member"' "$sc")" = 2 ] || fail "both bucket-scoped grant forms should write one resource each"
"$satz" --config . require cis-gcp-4.0 showcase.satz --format text --out tmp/showcase-require.txt 2>/dev/null || true
grep -q 'DEVIATION' tmp/showcase-require.txt || fail "the deviates claim did not read as a deviation"
grep -q '0 contradicted claim(s)' tmp/showcase-require.txt || fail "a claim contradicts its own witness in the showcase estate"
# a question reaches variables.tf as a description and nothing else
grep -q 'description = "Short name identifying this customer"' tmp/showcase-hcl/variables.tf \
  || fail "the question's prompt did not become the variable's description"
grep -q 'question' "$sc" && fail "a question must write nothing into main.tf"
# a local value is written as its value where it is read, and is no variable
grep -q 'audit-bucket' tmp/showcase-hcl/variables.tf tmp/showcase-hcl/terraform.tfvars && fail "a local value became a variable"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/showcase-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "showcase does not validate"
fi

step "named lists: add-entry writes <use>.<list>, satz interfaces reports it dotted, a request to it is refused (ADR 0109)"
cp yaml/showcase.satz tmp/named-ae.satz
"$satz" --config . add-entry "$PWD/tmp/named-ae.satz" reports.bucket_archives name=old > tmp/named-ae.txt 2>&1 || fail "add-entry could not add to a named use's list:\n$(cat tmp/named-ae.txt)"
grep -q '^  reports.bucket_archives *= \[{ name = "old" }\]$' tmp/named-ae.satz || fail "the entry is not bound as reports.bucket_archives:\n$(grep -n bucket_archives tmp/named-ae.satz)"
cp tmp/named-ae.satz tmp/named-ae-before.satz
"$satz" --config . add-entry "$PWD/tmp/named-ae.satz" scratch.bucket_archives name=Old > tmp/named-ae-bad.txt 2>&1 && fail "add-entry accepted an entry the use's pattern refuses"
grep -q 'entries scratch.bucket_archives: entry `Old`' tmp/named-ae-bad.txt || fail "the refusal does not name the use's list:\n$(cat tmp/named-ae-bad.txt)"
cmp -s tmp/named-ae.satz tmp/named-ae-before.satz || fail "a refused entry changed the estate"
# --check: a transpile writing interfaces/ here would replace the showcase's, which the steps below read
"$satz" --config . transpile "$PWD/tmp/named-ae.satz" --check --format json > tmp/named-ae-check.json 2>/dev/null || fail "the estate with the added entry does not transpile:\n$(cat tmp/named-ae-check.json)"
python3 - tmp/named-ae-check.json <<'PY2' || fail "each over the named use's list did not write reports__old alone:\n$(cat tmp/named-ae-check.json)"
import json, sys
text = json.dumps(json.load(open(sys.argv[1]))["addresses"])
assert "google_storage_bucket.reports__old" in text and "scratch__old" not in text, text
PY2
"$satz" --config . interfaces "$PWD/tmp/named-ae.satz" --format json --out tmp/named-ae-interfaces.json >/dev/null 2>&1 || fail "satz interfaces failed on the estate with a named use's list"
python3 - tmp/named-ae-interfaces.json <<'PY2' || fail "the interfaces report does not name a use's list dotted, with its use:\n$(cat tmp/named-ae-interfaces.json)"
import json, sys
r = json.load(open(sys.argv[1]))
q = {x["param"]: x for x in r["list_params"]}
assert q["reports.bucket_archives"]["named"] == "reports" and q["reports.bucket_archives"]["entries"] == 1, q
assert q["scratch.bucket_archives"]["named"] == "scratch" and q["scratch.bucket_archives"]["entries"] == 0, q
assert "named" not in q["event_topics"], q["event_topics"]
assert {"reports__bucket", "scratch__bucket"} <= {e["name"] for e in r["exports"] if "interface" not in e}, r["exports"]
i = {x["name"]: x for x in r["interfaces"]}
assert i["reports-bucket"]["named"] == "reports" and not i["reports-bucket"]["common"], i
assert i["scratch-bucket"]["named"] == "scratch" and "named" not in i["archive"], i
PY2
printf 'pack team version "1"\n\nparams {\n  contributes_bucket_archives = [{ name = "x" }]\n}\n' > tmp/named-request.satz
"$satz" --config . check-request tmp/named-request.satz showcase.satz > tmp/named-request.txt 2>&1 && fail "a request to a named use's list passed check-request"
grep -q '`bucket_archives` is the list `reports.bucket_archives` of the named use `reports`' tmp/named-request.txt || fail "the refusal does not name the use's list:\n$(cat tmp/named-request.txt)"

step "interfaces: the showcase's exports as outputs.tf, the library in interfaces/outgoing/common/, and one folder per project"
si=interfaces/outgoing/archive
for m in core audit archive; do
  for f in README.md hcl/versions.tf hcl/main.tf hcl/outputs.tf satz/interface.satz; do
    [ -f "$si/$m/$f" ] || fail "the showcase exports and interfaces/outgoing/archive/$m/$f was not written"
  done
done
for m in core audit; do
  [ -f "interfaces/outgoing/common/$m/satz/interface.satz" ] || fail "the library lacks interfaces/outgoing/common/$m/"
done
[ -e interfaces/outgoing/common/archive ] && fail "the library carries a project's interface"
[ "$(ls interfaces/outgoing)" = "$(printf 'archive\nbilling-events\ncommon\norders-events\nreports-bucket\nscratch-bucket')" ] || fail "interfaces/outgoing/ holds more than the library and the projects:\n$(ls interfaces/outgoing)"
# a named use's interface is the folder <use>-<interface>, the use's alone, its values read inside the use
nb=interfaces/outgoing/reports-bucket
[ "$(ls $nb)" = "$(printf 'README.md\naudit\ncore\nreports-bucket')" ] || fail "the named use's folder does not carry its interface and the library alone:\n$(ls $nb)"
grep -A1 '^output "bucket_name" {' $nb/reports-bucket/satz/interface.satz | grep -q 'value *= "corp-reports"' || fail "the named use's interface does not read the use's bucket:\n$(cat $nb/reports-bucket/satz/interface.satz)"
grep -q '^| `bucket_name` | reports-bucket |' $nb/reports-bucket/README.md || fail "the named use's interface README does not list its value:\n$(cat $nb/reports-bucket/README.md)"
grep -A1 '^output "bucket_name" {' interfaces/outgoing/scratch-bucket/scratch-bucket/satz/interface.satz | grep -q 'value *= "corp-scratch"' || fail "the use scratch's interface does not read its own bucket:\n$(cat interfaces/outgoing/scratch-bucket/scratch-bucket/satz/interface.satz)"
grep -q 'output "reports_bucket__bucket_name"' tmp/showcase-hcl/outputs.tf || fail "the named use's interface export is not the root output <interface>__<export>:\n$(cat tmp/showcase-hcl/outputs.tf)"
[ -e interfaces/outgoing/common/reports-bucket ] && fail "the library carries a named use's interface"
[ "$(ls interfaces)" = "outgoing" ] || fail "interfaces/ holds more than its outgoing half:\n$(ls interfaces)"
grep -q 'Content hash: `sha256:[0-9a-f]\{64\}`' $si/README.md || fail "the project's folder carries no content hash:\n$(cat $si/README.md)"
[ -f tmp/showcase-hcl/outputs.tf ] || fail "the showcase exports and outputs.tf was not written"
[ -e tmp/showcase-hcl/interfaces ] && fail "the HCL code holds interfaces/"
grep -q 'infra_folder *= google_folder.infra.name' tmp/showcase-hcl/outputs.tf || fail "the root output does not name the folder:\n$(cat tmp/showcase-hcl/outputs.tf)"
grep -q 'output "archive__archive_project_id"' tmp/showcase-hcl/outputs.tf || fail "an interface's root output is not <interface>__<export>:\n$(cat tmp/showcase-hcl/outputs.tf)"
grep -q 'value *= "corp-infra-001"' $si/core/hcl/outputs.tf || fail "a written attribute is not a literal output:\n$(cat $si/core/hcl/outputs.tf)"
grep -q 'value *= data.google_active_folder.infra.name' $si/archive/hcl/outputs.tf || fail "a core export is missing from the project's module:\n$(cat $si/archive/hcl/outputs.tf)"
grep -q 'output "archive_project_number"' $si/core/hcl/outputs.tf && fail "the core module carries a project's export"
grep -q 'value *= data.google_project.archive.number' $si/archive/hcl/outputs.tf || fail "the project's number is not looked up:\n$(cat $si/archive/hcl/outputs.tf)"
grep -q 'output "audit_bucket_name"' $si/archive/hcl/outputs.tf || fail "the project's module lacks the exports of the interface it uses:\n$(cat $si/archive/hcl/outputs.tf)"
grep -q '^| `audit_bucket_name` | audit |' $si/archive/README.md || fail "the README does not name the interface a value comes from:\n$(cat $si/archive/README.md)"
[ "$(grep -c 'output "audit__audit_bucket_name"' tmp/showcase-hcl/outputs.tf)" = 1 ] || fail "a used interface's export is not one root output:\n$(cat tmp/showcase-hcl/outputs.tf)"
grep -q '\.\./\|var\.\|terraform_remote_state\|backend' $si/*/hcl/*.tf && fail "an interface module reaches outside itself:\n$(cat $si/*/hcl/*.tf)"
for m in core audit archive; do
  [ "$(sed -n '/^## Exports/,/^## Capabilities/p' $si/$m/README.md | grep -c '^| `')" = "$(grep -c '^output ' $si/$m/hcl/outputs.tf)" ] || fail "the $m README does not list every output:\n$(cat $si/$m/README.md)"
  [ "$(grep -c '^output ' $si/$m/satz/interface.satz)" = "$(grep -c '^output ' $si/$m/hcl/outputs.tf)" ] || fail "the $m Satz form does not carry every output:\n$(cat $si/$m/satz/interface.satz)"
done
grep -q 'value *= { "infra" = data.google_active_folder.infra.name }' $si/core/hcl/outputs.tf || fail "all google_folder is not a map of the folders keyed by label:\n$(cat $si/core/hcl/outputs.tf)"
# the two named uses' buckets are the estate's under their prefixed labels; the pack's private one is left out
grep -q 'value *= { "audit_logs" = "corp-audit-logs", "reports__kept" = "corp-reports", "scratch__kept" = "corp-scratch" }' $si/core/hcl/outputs.tf || fail "all google_storage_bucket does not leave out the private bucket, or misses a named use's:\n$(cat $si/core/hcl/outputs.tf)"
grep -q 'keys `infra`' $si/core/README.md || fail "the README does not list the map's keys:\n$(cat $si/core/README.md)"
# a named use's export is a core export: every interface carries it, under the use's prefix
for m in core audit archive; do
  grep -A1 '^output "reports__bucket" {' $si/$m/satz/interface.satz | grep -q 'value *= "corp-reports"' || fail "the $m interface file does not carry the named use's export:\n$(cat $si/$m/satz/interface.satz)"
  grep -q '^| `scratch__bucket` | core |' $si/$m/README.md || fail "the $m README does not list the named use's export:\n$(cat $si/$m/README.md)"
done
grep -q 'bucket_archives' $si/README.md $si/*/README.md && fail "a README offers a named use's list to a request:\n$(grep -n bucket_archives $si/README.md $si/*/README.md)"
grep -q 'pack_bucket' $si/*/satz/interface.satz && fail "a private resource reached an interface file"
grep -q 'value *= { "archive" = "corp-archive-001", "infra" = "corp-infra-001" }' $si/core/hcl/outputs.tf || fail "all google_project under google_folder.infra is not the two projects placed in it:\n$(grep -A1 infra_projects $si/core/hcl/outputs.tf)"
cp yaml/showcase.satz tmp/private-stale.satz
printf '%s\n' 'private google_storage_bucket.no_such_bucket' >> tmp/private-stale.satz
"$satz" --config . transpile tmp/private-stale.satz --check > tmp/private-stale.txt 2>&1 && fail "a private statement naming nothing transpiled"
grep -q 'private google_storage_bucket.no_such_bucket: the estate writes no such resource' tmp/private-stale.txt || fail "the stale private statement is not named:\n$(cat tmp/private-stale.txt)"
grep -q 'private' tmp/showcase-hcl/main.tf && fail "private reached main.tf"
grep -q 'resource "google_storage_bucket" "pack_bucket"' tmp/showcase-hcl/main.tf || fail "a private bucket must still be written"
cp yaml/showcase.satz tmp/private-export.satz
printf '%s\n' 'export "pack_bucket" = "${{google_storage_bucket.pack_bucket.name}}"' >> tmp/private-export.satz
"$satz" --config . transpile tmp/private-export.satz --check > tmp/private-export.txt 2>&1 && fail "an export of a private resource transpiled"
grep -q 'is marked `private = true`' tmp/private-export.txt || fail "the refusal does not name the private mark:\n$(cat tmp/private-export.txt)"
grep -q '^| `archive_project_id` | yes | `google_project_iam_member` |' $si/archive/README.md || fail "the README's capability table does not show the attach point:\n$(cat $si/archive/README.md)"
if command -v tofu >/dev/null 2>&1; then
  # moved away from the estate, a project's module still initializes and validates on its own
  rm -rf tmp/relocated && mkdir -p tmp/relocated/elsewhere && cp -R "$si/archive/hcl" tmp/relocated/elsewhere/satz-interface
  (cd tmp/relocated/elsewhere/satz-interface && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) \
    || fail "the archive module does not validate away from the estate"
fi

step "project: a Satz estate takes interfaces/outgoing/archive/ whole and reads the showcase's values as \${{interface.<export>}}"
mkdir -p project/interfaces/incoming && cp -R "$si" project/interfaces/incoming/archive
"$satz" --config project/config.toml transpile archive.satz > tmp/project.txt 2>&1 || fail "the workload estate does not transpile:\n$(cat tmp/project.txt)"
pm=project/hcl/main.tf
pi=project/hcl/interface.tf
# what the transpile judges is in interface.tf, what main.tf reads is the local
grep -q 'archive__archive_project_id = "corp-archive-001"' "$pi" || fail "a static value is not its literal in interface.tf:\n$(cat $pi)"
grep -q 'infra_folder = data.google_active_folder.infra.name' "$pi" || fail "a looked-up value is not its data address in interface.tf:\n$(cat $pi)"
[ "$(grep -c '^data "google_active_folder" "infra"' "$pi")" = 1 ] || fail "the lookup is not one data block in interface.tf:\n$(cat $pi)"
grep -q 'project = local.interface.archive__archive_project_id' "$pm" || fail "a static value is not read as the local:\n$(cat $pm)"
grep -q 'folder_id = local.interface.infra_folder' "$pm" || fail "a looked-up value is not read as the local:\n$(cat $pm)"
grep -q 'parent = local.interface.infra_folder' "$pm" || fail "a folder's looked-up parent is not read as the local:\n$(cat $pm)"
grep -q '"central" = local.interface.customer_domain' "$pm" || fail "a whole value inside a map is not the bare local:\n$(cat $pm)"
grep -q 'corp-archive-001\|^data ' "$pm" && fail "main.tf carries the value of the organization's estate or a lookup:\n$(cat $pm)"
[ -e project/interfaces/outgoing ] && fail "a project that exports nothing wrote interfaces/outgoing/"
[ -f project/interfaces/incoming/archive/archive/satz/interface.satz ] || fail "the transpile of the project touched interfaces/incoming/"
"$satz" --config project/config.toml presets archive.satz --format text --out - > tmp/project-packs.txt 2>&1 || fail "satz presets failed on the project:\n$(cat tmp/project-packs.txt)"
grep -A1 '^interfaces' tmp/project-packs.txt | grep -q 'interfaces/incoming/archive/archive/satz/interface.satz' || fail "satz presets does not name the interface file as an interface:\n$(cat tmp/project-packs.txt)"
sed -n '/^unmanaged/,/^$/p' tmp/project-packs.txt | grep -q 'interface.satz' && fail "satz presets reads the interface file as a pack:\n$(cat tmp/project-packs.txt)"
if command -v tofu >/dev/null 2>&1; then
  (cd project/hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the project's HCL code does not validate"
fi
# the HCL the workload estate wrote reads the estate as `local.interface.<export>`, which check-consumer judges like a module's output
"$satz" --config . check-consumer project/hcl yaml/showcase.satz > tmp/project-consumer.txt 2>&1 || fail "check-consumer refused the HCL a workload estate wrote:\n$(cat tmp/project-consumer.txt)"
# an attachment off an attach point is refused at the project's own transpile
cp project/satz/archive.satz project/satz/tmp-forbidden.satz
cat >> project/satz/tmp-forbidden.satz <<'SATZ'

google_folder_iam_member {
  infra_readers {
    folder = "${{interface.infra_folder}}"
    role   = "roles/viewer"
    member = "group:gcp-auditors@example.com"
  }
}
SATZ
"$satz" --config project/config.toml transpile tmp-forbidden.satz --check > tmp/project-forbidden.txt 2>&1 && fail "the project transpiled an attachment off an attach point"
rm -f project/satz/tmp-forbidden.satz
grep -q 'interface-use' tmp/project-forbidden.txt && grep -q 'no attach point for `google_folder_iam_member`' tmp/project-forbidden.txt \
  || fail "the refusal does not say why:\n$(cat tmp/project-forbidden.txt)"

# CHANGES.md: the previous interface file on disk against the new one, where it changed
sed 's/export "archive_project_number"/export "archive_number"/' yaml/showcase.satz > tmp/renamed.satz
grep -q 'export "archive_number"' tmp/renamed.satz || fail "the showcase has no archive_project_number export to rename"
"$satz" --config . transpile tmp/renamed.satz --output "$PWD/tmp/showcase-hcl" >/dev/null 2>tmp/renamed.err || fail "the renamed showcase does not transpile:\n$(cat tmp/renamed.err)"
[ -f $si/archive/CHANGES.md ] || fail "a renamed export wrote no CHANGES.md for the project's interface:\n$(ls $si/archive)"
grep -qF -- '- [ ] Replace `module.satz.archive_project_number` / `${{interface.archive_project_number}}` with `…archive_number`: renamed, the same `google_project.archive`.' $si/archive/CHANGES.md \
  || fail "the rename is not the todo:\n$(cat $si/archive/CHANGES.md)"
[ -e $si/core/CHANGES.md ] && fail "an unchanged interface carries a CHANGES.md"
[ -e interfaces/outgoing/common/core/CHANGES.md ] && fail "an unchanged library interface carries a CHANGES.md"
grep -q 'CHANGES.md' $si/archive/README.md && grep -q 'CHANGES.md' $si/README.md || fail "the READMEs do not point at CHANGES.md"
hash_before=$(grep -o 'sha256:[0-9a-f]*' $si/README.md)
"$satz" --config . transpile tmp/renamed.satz --output "$PWD/tmp/showcase-hcl" >/dev/null 2>&1 || fail "the second transpile of the renamed showcase failed"
[ -e $si/archive/CHANGES.md ] && fail "a transpile that changed nothing wrote a CHANGES.md"
[ "$(grep -o 'sha256:[0-9a-f]*' $si/README.md)" = "$hash_before" ] || fail "the content hash depends on the previous state"

step "examples: the organization's estate transpiles, and each example beside it transpiles against its interface"
# examples/acme/ is the organization; every subfolder with a config.toml is one example,
# a workload estate that reads the interfaces it takes with copy-interfaces into its
# interfaces/incoming/ — shop-dev through the template it uses, so the folders are found in a
# file the estate uses too.
ex="$root/examples/acme"
rm -rf "$ex/hcl" "$ex/interfaces"
"$satz" --config "$ex" transpile C0example.satz > tmp/example-org.txt 2>&1 || fail "the example organization does not transpile:\n$(cat tmp/example-org.txt)"
[ -f "$ex/interfaces/outgoing/common/core/satz/interface.satz" ] || fail "the example organization wrote no common interface:\n$(cat tmp/example-org.txt)"
examples=0
for cfg in "$ex"/*/config.toml; do
  [ -f "$cfg" ] || continue
  d=$(dirname "$cfg"); n=$(basename "$d"); examples=$((examples + 1))
  rm -rf "$d/hcl" "$d/interfaces/incoming"
  for e in "$d"/satz/*.satz; do
    "$satz" --config "$d" copy-interfaces "$(basename "$e")" --from "$ex" > "tmp/example-$n-copy.txt" 2>&1 || fail "copy-interfaces failed for the example $n:\n$(cat "tmp/example-$n-copy.txt")"
    "$satz" --config "$d" transpile "$(basename "$e")" > "tmp/example-$n.txt" 2>&1 || fail "the example $n does not transpile:\n$(cat "tmp/example-$n.txt")"
  done
  if command -v tofu >/dev/null 2>&1; then
    (cd "$d/hcl" && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the example $n does not validate"
  fi
done
[ "$examples" -gt 0 ] || fail "examples/acme/ holds no example"
# the workload's estate reads its folder and its identity from the two interfaces of the pack
grep -q 'delegated_folder = data.google_active_folder.shop.name' "$ex/simple-project/hcl/interface.tf" || fail "the example does not read its workload's folder:\n$(cat "$ex/simple-project/hcl/interface.tf")"
grep -q 'folder_id = local.interface.shop__delegated_folder' "$ex/simple-project/hcl/main.tf" || fail "the example's project is not created in the workload's folder"
# the template: inputs as variables in the HCL team's form, bound values in the Satz team's,
# one main.tf for both
pt="$ex/simple-project"; sd="$ex/shop-dev"
grep -q 'variable "cost_center" {' "$pt/hcl/variables.tf" && grep -q 'description = "the four-digit cost center the project is billed to"' "$pt/hcl/variables.tf" || fail "the template does not declare its inputs:\n$(cat "$pt/hcl/variables.tf")"
grep -q 'project_id = "${local.interface.customer_shortname}-${var.application}-${var.stage}"' "$pt/hcl/main.tf" || fail "the template's project id does not read the inputs and the organization:\n$(cat "$pt/hcl/main.tf")"
grep -q '"cost_center" = var.cost_center' "$pt/hcl/main.tf" || fail "the template's label does not read the input bare:\n$(cat "$pt/hcl/main.tf")"
grep -q 'project = "${local.interface_static.customer_shortname}-${var.application}-${var.stage}"' "$pt/hcl/providers.tf" || fail "the template's provider alias does not read the inputs:\n$(cat "$pt/hcl/providers.tf")"
# the organization's values stand in interface.tf alone; a provider reads the static local
grep -q 'region = local.interface_static.default_region' "$pt/hcl/providers.tf" || fail "the providers block does not read the interface's region:\n$(cat "$pt/hcl/providers.tf")"
grep -q 'local.interface\.' "$pt/hcl/providers.tf" && fail "a provider reads the local that holds the lookup it runs:\n$(cat "$pt/hcl/providers.tf")"
grep -q 'customer_shortname = "acme"' "$pt/hcl/interface.tf" && grep -q 'interface = merge(local.interface_static, {' "$pt/hcl/interface.tf" && grep -q 'delegated_folder = data.google_active_folder.shop.name' "$pt/hcl/interface.tf" || fail "interface.tf does not hold the organization's values:\n$(cat "$pt/hcl/interface.tf")"
grep -q ' = "acme' "$pt/hcl/main.tf" && fail "main.tf carries the organization's value:\n$(cat "$pt/hcl/main.tf")"
for r in owner editor viewer; do
  grep -q "member = \"group:\${local.interface.customer_shortname}-\${var.application}-\${var.stage}-$r@\${local.interface.customer_domain}\"" "$pt/hcl/main.tf" || fail "the $r group is not granted over the local and the inputs:\n$(cat "$pt/hcl/main.tf")"
done
grep -q '^cost_center = "4711"' "$pt/hcl/terraform.tfvars" && grep -q '^cost_center = "4711"' "$sd/hcl/terraform.tfvars" || fail "the example value is not in both tfvars"
cmp -s <(sed 1d "$pt/hcl/main.tf") <(sed 1d "$sd/hcl/main.tf") || fail "the thin estate's main.tf differs from the template's:\n$(diff "$pt/hcl/main.tf" "$sd/hcl/main.tf")"
"$satz" --config "$pt" transpile simple-project.satz --input stage=test --print-variables --check > tmp/template-input.txt 2>&1 || fail "--input refused the template's input:\n$(cat tmp/template-input.txt)"
grep -q '^stage = "test"' tmp/template-input.txt || fail "--input did not bind the template's input:\n$(cat tmp/template-input.txt)"

step "copy-interfaces: the folders a workload estate reads, each copied whole from the organization's estate, checked before anything is written (ADR 0111)"
# the organization's estate is the example's, its interfaces/outgoing/ written by the step above;
# the workload estate is the template, which reads delegation-shop and shop
ci=tmp/ci; rm -rf "$ci" && mkdir -p "$ci/satz"
sed "s#\.\./\.\./\.\./#$root/#g" "$pt/config.toml" > "$ci/config.toml"
cp "$pt/satz/simple-project.satz" "$ci/satz/"
cic() { "$satz" --config "$ci" copy-interfaces simple-project.satz "$@"; }
tree_of() { (cd "$1" && find . -type f | LC_ALL=C sort | xargs cksum); }
cic --from "$ex" > tmp/ci.txt 2>&1 || fail "copy-interfaces failed:\n$(cat tmp/ci.txt)"
grep -q 'delegation-shop: new' tmp/ci.txt && grep -q 'shop: new' tmp/ci.txt && grep -q 'transpiles with these folders' tmp/ci.txt && grep -q 'copied 2 folder(s)' tmp/ci.txt \
  || fail "copy-interfaces does not report the two new folders and the check:\n$(cat tmp/ci.txt)"
[ "$(ls "$ci/interfaces/incoming")" = "$(printf 'delegation-shop\nshop')" ] || fail "copy-interfaces copied more or less than the two folders the estate reads:\n$(ls "$ci/interfaces/incoming")"
diff -r "$ex/interfaces/outgoing/shop" "$ci/interfaces/incoming/shop" > /dev/null || fail "the copy of shop is not the organization's folder"
[ -e "$ci/interfaces/outgoing" ] || [ -e "$ci/hcl" ] && fail "copy-interfaces wrote outside interfaces/incoming/"
"$satz" --config "$ci" transpile simple-project.satz --check > tmp/ci-check.txt 2>&1 || fail "the estate does not transpile with the copied folders:\n$(cat tmp/ci-check.txt)"
# a value that moved, a stale file, an OS file on the organization's side, a folder nobody reads
python3 - "$ex/interfaces/outgoing/delegation-shop/delegation-shop/satz/interface.satz" <<'PY2'
import re, sys
p = sys.argv[1]
s = open(p, encoding="utf-8").read()
s, n = re.subn(r'(output "estate_account_user_group" \{\n\s*value\s*=\s*)"[^"]*"', r'\1"shop-team@example.com"', s)
assert n == 1, s
open(p, "w", encoding="utf-8").write(s)
PY2
echo stale > "$ci/interfaces/incoming/shop/stale.txt"
touch "$ex/interfaces/outgoing/shop/.DS_Store"
mkdir -p "$ci/interfaces/incoming/retired"
before=$(tree_of "$ci/interfaces")
cic --from "$ex/satz/C0example.satz" --report-only > tmp/ci-report.txt 2>&1 || fail "copy-interfaces --report-only failed:\n$(cat tmp/ci-report.txt)"
[ "$(tree_of "$ci/interfaces")" = "$before" ] || fail "copy-interfaces --report-only wrote"
grep -q 'removed stale.txt' tmp/ci-report.txt && grep -q 'left out .DS_Store' tmp/ci-report.txt \
  && grep -q "\`delegation-shop\`: \`estate_account_user_group\` has a new value" tmp/ci-report.txt \
  && grep -q 'retired is read by no `use` line' tmp/ci-report.txt && grep -q -- '--report-only: nothing was written' tmp/ci-report.txt \
  || fail "copy-interfaces --report-only does not say what would change:\n$(cat tmp/ci-report.txt)"
cic --from "$ex/config.toml" --format json > tmp/ci.json 2>/dev/null || fail "copy-interfaces --format json failed"
python3 - tmp/ci.json <<'PY2' || fail "the JSON report of copy-interfaces is not what was copied:\n$(cat tmp/ci.json)"
import json, sys
r = json.load(open(sys.argv[1]))
assert r["written"] is True and r["check"]["transpiles"] is True, r
f = {x["folder"]: x for x in r["folders"]}
assert f["shop"]["state"] == "changed" and f["shop"]["removed"] == ["stale.txt"] and f["shop"]["left_out"] == [".DS_Store"], f["shop"]
assert any(v["interface"] == "delegation-shop" and "estate_account_user_group" in v["text"] for v in f["delegation-shop"]["values"]), f["delegation-shop"]
assert r["unread"] == ["retired"], r["unread"]
PY2
[ -e "$ci/interfaces/incoming/shop/stale.txt" ] && fail "the copy kept a file the organization's folder lacks"
[ -e "$ci/interfaces/incoming/shop/.DS_Store" ] && fail "the copy took an OS file"
[ -d "$ci/interfaces/incoming/retired" ] || fail "the copy removed a folder the estate does not read"
grep -q 'shop-team@example.com' "$ci/interfaces/incoming/delegation-shop/delegation-shop/satz/interface.satz" || fail "the new value was not copied"
ls -a "$ci/interfaces/incoming" | grep -q 'satz-copy\|satz-old' && fail "the copy left its working folders:\n$(ls -a "$ci/interfaces/incoming")"
# a folder the organization does not publish is refused, naming it and those it has
cp "$ci/satz/simple-project.satz" tmp/ci-estate.bak
printf '\nuse "interfaces/incoming/ghost/ghost/satz/interface.satz"\n' >> "$ci/satz/simple-project.satz"
before=$(tree_of "$ci/interfaces")
cic --from "$ex" > tmp/ci-ghost.txt 2>&1 && fail "copy-interfaces accepted a folder the organization does not publish"
grep -q '`ghost`' tmp/ci-ghost.txt && grep -q '`delegation-shop`, `shop`' tmp/ci-ghost.txt || fail "the refusal does not name the missing folder and those there are:\n$(cat tmp/ci-ghost.txt)"
[ "$(tree_of "$ci/interfaces")" = "$before" ] || fail "a refused copy wrote"
cp tmp/ci-estate.bak "$ci/satz/simple-project.satz"
# a folder the estate no longer transpiles with: refused before anything is written
python3 - "$ex/interfaces/outgoing/shop/shop/satz/interface.satz" <<'PY2'
import re, sys
p = sys.argv[1]
s = open(p, encoding="utf-8").read()
s, n = re.subn(r'\noutput "delegated_folder" \{.*?\n\}\n', '\n', s, flags=re.S)
assert n == 1, s
open(p, "w", encoding="utf-8").write(s)
PY2
cic --from "$ex" > tmp/ci-broken.txt 2>&1 && fail "copy-interfaces copied folders the estate does not transpile with"
grep -q 'does not transpile with the organization' tmp/ci-broken.txt && grep -q 'has no value `delegated_folder`' tmp/ci-broken.txt \
  && grep -q "\`shop\`: \`delegated_folder\` is gone" tmp/ci-broken.txt || fail "the refusal does not say why and what moved:\n$(cat tmp/ci-broken.txt)"
[ "$(tree_of "$ci/interfaces")" = "$before" ] || fail "a copy the check refused changed interfaces/incoming/"
# an estate that reads no folder has nothing to copy
"$satz" --config "$ex" copy-interfaces C0example.satz --from "$ci" > tmp/ci-none.txt 2>&1 && fail "copy-interfaces copied into an estate that reads no folder"
grep -q 'nothing to copy' tmp/ci-none.txt || fail "the refusal does not say there is nothing to copy:\n$(cat tmp/ci-none.txt)"
"$satz" --config "$ex" transpile C0example.satz > tmp/example-org.txt 2>&1 || fail "the example organization does not transpile after the copy-interfaces step"

step "delegation and delegated folders: one account per delegation, granted on the folders the pack creates for it and on nothing above them (ADR 0086, ADR 0093)"
# two delegations, three folders: one delegation with two folders that share no root
fw_lists='  delegations = [{ name = "shop" infrastructure_project_id = "da1b2-shop" estate_account_user_group = "gcp-shop-admins@example.com" }, { name = "rag" infrastructure_project_id = "da1b2-rag" estate_account_user_group = "gcp-rag-admins@example.com" apis = ["iam.googleapis.com", "billingbudgets.googleapis.com"] billing_roles = ["roles/billing.user", "roles/billing.costsManager"] }]\
  delegated_folders = [{ name = "shop" delegation = "shop" display_name = "Shop" }, { name = "shop-data" delegation = "shop" parent = "folders/222222222222" }, { name = "rag-acme" delegation = "rag" }]'
sed -e '/^  delegations  *= /d' -e '/^  delegated_folders  *= /d' -e "s|^  use_delegation  *= true|&\\
$fw_lists|" "$ex/satz/C0example.satz" > tmp/fw-org.satz
grep -q 'name = "rag-acme"' tmp/fw-org.satz || fail "the delegated-folders estate was not written from the example organization"
mkdir -p tmp/fw
fw_run() { "$satz" --config "$ex" transpile "$PWD/$1" --output "$PWD/tmp/fw/hcl" --check; }
"$satz" --config "$ex" transpile "$PWD/tmp/fw-org.satz" --output "$PWD/tmp/fw/hcl" > tmp/fw.txt 2>&1 || fail "the delegated-folders estate does not transpile:\n$(cat tmp/fw.txt)"
fwm=tmp/fw/hcl/main.tf
for f in shop shop_data rag_acme; do
  grep -q "^resource \"google_folder\" \"$f\"" "$fwm" || fail "the pack did not create the folder $f"
  [ "$(grep -c "folder = \"\${google_folder.$f.name}\"" "$fwm")" = 6 ] || fail "the folder $f does not carry the six roles of delegated_folders_roles:\n$(grep -B3 "google_folder.$f.name" "$fwm")"
done
grep -A3 '^resource "google_folder" "shop_data"' "$fwm" | grep -q 'parent *= "folders/222222222222"' || fail "a folder entry's parent that is an id is not written as it is"
grep -A3 '^resource "google_folder" "shop"' "$fwm" | grep -q 'display_name *= "Shop"' || fail "a folder entry's display_name is not the folder's"
grep -A3 '^resource "google_folder" "rag_acme"' "$fwm" | grep -q 'display_name *= "rag-acme"' || fail "a folder entry without display_name is not shown under its name"
[ "$(grep -c '^resource "google_folder_iam_member"' "$fwm")" = 18 ] || fail "a folder grant stands on something other than the three delegated folders:\n$(grep -A4 '^resource "google_folder_iam_member"' "$fwm" | grep 'folder *=' | sort | uniq -c)"
grep -B2 -A4 'google_service_account.deploy_' "$fwm" | grep -q 'folderAdmin\|folderIamAdmin\|orgpolicy\|tagAdmin\|roles/owner' && fail "a delegation's account holds a role that sets folder IAM, policies or tags"
grep -A3 'google_billing_account_iam_member' "$fwm" | grep -B1 'svc-estate@da1b2-rag\.' | grep -q 'roles/billing.costsManager' || fail "a delegation's own billing_roles did not reach the billing account"
grep -A3 'google_billing_account_iam_member' "$fwm" | grep -B1 'svc-estate@da1b2-shop\.' | grep -q 'roles/billing.costsManager' && fail "one delegation's billing role reached another"
# each delegation creates its estate account user group, empty, and the group's grants wait for it
for d in shop:gcp-shop-admins rag:gcp-rag-admins; do
  grep -A4 "^resource \"google_cloud_identity_group\" \"deploy_${d%%:*}_users\"" "$fwm" | grep -q "id = \"${d#*:}@example.com\"" || fail "the delegation ${d%%:*} does not create its estate account user group ${d#*:}@example.com"
done
grep -q 'group = google_cloud_identity_group.deploy_' "$fwm" && fail "a delegation's estate account user group has a membership: who is a member is decided in the directory"
grep -A6 'member = "group:gcp-shop-admins@example.com"' "$fwm" | grep -q 'google_cloud_identity_group.deploy_shop_users,' || fail "the group's grants do not wait for the group:\n$(grep -A6 'member = "group:gcp-shop-admins@example.com"' "$fwm")"
fwi="$ex/interfaces/outgoing"
grep -A1 '^output "delegated_apis"' "$fwi/delegation-rag/delegation-rag/satz/interface.satz" | grep -q '"iam.googleapis.com", "billingbudgets.googleapis.com"' || fail "the delegation's interface does not publish its APIs:\n$(cat "$fwi/delegation-rag/delegation-rag/satz/interface.satz")"
grep -A1 '^output "delegated_billing_roles"' "$fwi/delegation-shop/delegation-shop/satz/interface.satz" | grep -q '\["roles/billing.user"\]' || fail "a delegation without billing_roles does not publish the default"
grep -A1 '^output "delegated_folder_roles"' "$fwi/shop/shop/satz/interface.satz" | grep -q 'roles/resourcemanager.projectCreator' || fail "a folder's interface does not publish the roles on it"
grep -q '^output "delegated_folder_roles"' "$fwi/delegation-shop/delegation-shop/satz/interface.satz" && fail "the delegation's own interface carries a target's roles"
for o in infrastructure_project_id estate_account state_bucket; do
  grep -q "^output \"$o\"" "$fwi/delegation-shop/delegation-shop/satz/interface.satz" || fail "the delegation's interface does not publish $o"
done
grep -A1 '^output "delegated_folder"' "$fwi/shop-data/shop-data/satz/interface.satz" | grep -q 'data.google_active_folder.shop_data.name' || fail "a folder's interface does not publish the folder:\n$(cat "$fwi/shop-data/shop-data/satz/interface.satz")"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/fw/hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the delegated-folders estate does not validate"
fi
# an entry with `create_group = false` leaves its group to the directory: no group, the grants by address, none waits for a group
sed 's|{ name = "rag" infrastructure_project_id = "da1b2-rag" estate_account_user_group = "gcp-rag-admins@example.com" |&create_group = false |' tmp/fw-org.satz > tmp/fw-dirgroup.satz
grep -q 'create_group = false' tmp/fw-dirgroup.satz || fail "the estate with a group the directory owns was not written"
mkdir -p tmp/fw-dirgroup
"$satz" --config "$ex" transpile "$PWD/tmp/fw-dirgroup.satz" --output "$PWD/tmp/fw-dirgroup/hcl" > tmp/fw-dirgroup.txt 2>&1 || fail "the estate with a group the directory owns does not transpile:\n$(cat tmp/fw-dirgroup.txt)"
fdm=tmp/fw-dirgroup/hcl/main.tf
grep -q '^resource "google_cloud_identity_group" "deploy_rag_users"' "$fdm" && fail "an entry with create_group = false created its group"
grep -q 'deploy_rag_users' "$fdm" && fail "the HCL code names a group the estate does not create:\n$(grep -n 'deploy_rag_users' "$fdm")"
grep -q '^resource "google_cloud_identity_group" "deploy_shop_users"' "$fdm" || fail "an entry without create_group did not create its group"
python3 - "$fdm" <<'PY3' || fail "the grants to the directory's group are not three, or one waits for a group"
import re, sys
blocks = re.split(r"\n(?=resource )", open(sys.argv[1]).read())
granted = [b for b in blocks if 'member = "group:gcp-rag-admins@example.com"' in re.sub(r" +", " ", b)]
assert len(granted) == 3, len(granted)
assert not any("google_cloud_identity_group." in b for b in granted), granted
PY3
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/fw-dirgroup/hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the estate with a group the directory owns does not validate"
fi
# a folder entry that names a delegation nobody declared is refused at the transpile
sed 's|{ name = "rag-acme" delegation = "rag" }|{ name = "rag-acme" delegation = "ghost" }|' tmp/fw-org.satz > tmp/fw-ghost.satz
fw_run tmp/fw-ghost.satz > tmp/fw-ghost.txt 2>&1 && fail "a folder for a delegation nobody declared transpiled"
grep -q 'google_service_account.deploy_ghost' tmp/fw-ghost.txt && grep -q 'deploy_rag, deploy_shop' tmp/fw-ghost.txt || fail "the refusal does not name the missing account and those that exist:\n$(cat tmp/fw-ghost.txt)"
sed 's|^  workload_folder_name\( *\)= "Workloads"|  workload_folder_name\1= ""|' tmp/fw-org.satz > tmp/fw-noworkload.satz
grep -q '^  workload_folder_name  *= ""' tmp/fw-noworkload.satz || fail "the estate with an empty workload_folder_name was not written"
fw_run tmp/fw-noworkload.satz > tmp/fw-old.txt 2>&1 && fail "an empty workload_folder_name transpiled"
grep -q '`workload_folder_name` is required' tmp/fw-old.txt || fail "the refusal of an empty workload_folder_name does not name the question:\n$(cat tmp/fw-old.txt)"
grep -q 'infrastructure_project_id' "$fwi/delegation-shop/delegation-shop/satz/interface.satz" && grep -q 'estate_account_user_group' "$fwi/delegation-shop/delegation-shop/satz/interface.satz" || fail "the delegation's interface does not publish the new names:\n$(cat "$fwi/delegation-shop/delegation-shop/satz/interface.satz")"
grep -A6 '^resource "google_project" "deploy_rag"' "$fwm" | grep -q 'folder_id *= google_folder.infra_folder.name' || fail "a delegation's infrastructure project is not in the infrastructure folder:\n$(grep -A6 '^resource "google_project" "deploy_rag"' "$fwm")"
printf 'pack pay_request version "1.0"\n\nparams {\n  contributes_folder_workloads = [\n    { name = "pay" infrastructure_project_id = "da1b2-pay" estate_account_user_group = "gcp-pay@example.com" },\n  ]\n}\n' > tmp/fw-request.satz
"$satz" --config "$ex" check-request "$PWD/tmp/fw-request.satz" "$PWD/tmp/fw-org.satz" > tmp/fw-request.txt 2>&1 && fail "a request for the old list was accepted"
grep -q 'delegations' tmp/fw-request.txt || fail "the request's refusal does not name the lists that take requests:\n$(cat tmp/fw-request.txt)"
# the example organization's own interfaces are what the steps after this one read
"$satz" --config "$ex" transpile C0example.satz > tmp/example-org.txt 2>&1 || fail "the example organization does not transpile after the delegated-folders step"

step "delegated projects: a project per entry, worked by its delegation's account — one account in one project, another in two (ADR 0093)"
python3 - "$ex/satz/C0example.satz" tmp/pw-org.satz <<'PY2'
import sys
s = open(sys.argv[1], encoding="utf-8").read()
old = '  delegations               = [{ name = "shop" infrastructure_project_id = "da1b2-shop" estate_account_user_group = "gcp-shop-admins@example.com" }]\n'
assert s.count(old) == 1
s = s.replace(old, '  delegations = [{ name = "shop" infrastructure_project_id = "da1b2-shop" estate_account_user_group = "gcp-shop-admins@example.com" }, { name = "payments" infrastructure_project_id = "da1b2-payments" estate_account_user_group = "payments-owners@example.com" }]\n  use_delegated_projects = true\n  delegated_projects_folder = "google_folder.workload_folder.name"\n  delegated_projects = [{ name = "payments" delegation = "payments" }, { name = "shop-backend" delegation = "shop" }, { name = "shop-frontend" delegation = "shop" apis = ["run.googleapis.com", "serviceusage.googleapis.com"] }]\n')
old = 'use "presets/delegated-folders.satz" when use_delegated_folders\n'
assert s.count(old) == 1
s = s.replace(old, old + 'use "presets/delegated-projects.satz" when use_delegated_projects\n')
open(sys.argv[2], "w", encoding="utf-8").write(s)
PY2
mkdir -p tmp/pw
"$satz" --config "$ex" transpile "$PWD/tmp/pw-org.satz" --output "$PWD/tmp/pw/hcl" > tmp/pw.txt 2>&1 || fail "the delegated-projects estate does not transpile:\n$(cat tmp/pw.txt)"
pwm=tmp/pw/hcl/main.tf
for p in payments shop_backend shop_frontend; do
  grep -q "^resource \"google_project\" \"$p\"" "$pwm" || fail "the pack did not create the project $p"
done
grep -q '^resource "google_project" "deploy_payments"' "$pwm" && grep -q '^resource "google_service_account" "deploy_payments"' "$pwm" || fail "the delegation payments has no infrastructure project or no account beside the delegated project of the same name"
grep -q '^resource "google_service_account" "payments_iac"\|^resource "google_storage_bucket" "payments_state"\|^resource "google_service_account" "shop_backend_iac"' "$pwm" && fail "a delegated project got an account or a state bucket of its own"
for pair in payments:deploy_payments shop_backend:deploy_shop shop_frontend:deploy_shop; do
  p=${pair%%:*}; acc=${pair##*:}
  [ "$(grep -A4 '^resource "google_project_iam_member"' "$pwm" | grep -A2 "google_service_account.$acc.email" | grep -c "project = \"\${google_project.$p.project_id}\"")" = 2 ] \
    || fail "the delegation's account $acc does not hold the two project roles on $p:\n$(grep -B3 -A3 "$acc.email" "$pwm")"
done
grep -B6 'google_project.shop_frontend.project_id' "$pwm" | grep -q 'service = "run.googleapis.com"' || fail "a project's own apis did not reach it"
pwi="$ex/interfaces/outgoing"
grep -A1 '^output "delegated_project_roles"' "$pwi/shop-backend/shop-backend/satz/interface.satz" | grep -q 'roles/resourcemanager.projectIamAdmin' || fail "a project's interface does not publish what was delegated on it"
for p in shop-backend payments; do
  grep -q '^output "estate_account"\|^output "state_bucket"' "$pwi/$p/$p/satz/interface.satz" && fail "the interface of the project $p publishes an account or a bucket it does not have"
done
for o in project_id project_number delegated_project_roles delegated_budgets; do
  grep -q "^output \"$o\"" "$pwi/payments/payments/satz/interface.satz" || fail "a project's interface does not publish $o"
done
for o in infrastructure_project_id estate_account state_bucket estate_account_user_group delegated_apis delegated_billing_roles; do
  grep -q "^output \"$o\"" "$pwi/delegation-payments/delegation-payments/satz/interface.satz" || fail "the delegation's interface does not publish $o"
done
grep -q '^output "project_id"' "$pwi/delegation-shop/delegation-shop/satz/interface.satz" \
  && fail "the delegation's interface names its infrastructure project project_id, which a project's interface names too"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/pw/hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the delegated-projects estate does not validate"
fi
# the folder that is copied to the workload's team lists each export with its value and says what to do
# with it — the rows are the exports the pack declares, none singled out by its name (ADR 0101)
hr="$pwi/delegation-shop/delegation-shop/README.md"
grep -q "^## For a workload's team" "$hr" && grep -q '| `estate_account_user_group` | `gcp-shop-admins@example.com` |' "$hr" \
  && grep -q 'satz init --from' "$hr" && grep -q 'satz update-prerequisites <estate> --report-only' "$hr" \
  || fail "the README of a delegation's interface does not list its exports or say what to do:\n$(sed -n "/^## For a workload's team/,/^## How to use it/p" "$hr")"
grep -q '| `project_id` | `acme-payments-001` |' "$pwi/payments/payments/README.md" && grep -q 'use "interfaces/incoming/payments/payments/satz/interface.satz"' "$pwi/payments/payments/README.md" \
  && grep -q '| `estate_account_user_group` | `payments-owners@example.com` |' "$pwi/delegation-payments/delegation-payments/README.md" \
  || fail "the READMEs of a workload estate's interface and of its delegation do not list what they carry:\n$(sed -n "/^## For a workload's team/,/^## How to use it/p" "$pwi/payments/payments/README.md")"
grep -q '| `delegated_folder` | looked up |' "$pwi/shop/shop/README.md" || fail "the README of a delegated folder does not say its folder is looked up:\n$(sed -n "/^## For a workload's team/,/^## How to use it/p" "$pwi/shop/shop/README.md")"
grep -q "For a workload's team" "$pwi/common/core/README.md" && fail "the library's README has a section for a workload's team"
# a project for a delegation nobody declared is refused at the transpile
sed 's|{ name = "shop-backend" delegation = "shop" }|{ name = "shop-backend" delegation = "ghost" }|' tmp/pw-org.satz > tmp/pw-ghost.satz
"$satz" --config "$ex" transpile "$PWD/tmp/pw-ghost.satz" --output "$PWD/tmp/pw/hcl" --check > tmp/pw-ghost.txt 2>&1 && fail "a project for a delegation nobody declared transpiled"
grep -q 'google_service_account.deploy_ghost' tmp/pw-ghost.txt && grep -q 'deploy_shop' tmp/pw-ghost.txt || fail "the refusal does not name the missing account and those that exist:\n$(cat tmp/pw-ghost.txt)"
# the estate that works in shop-backend as the delegation's account: it reads two interfaces, and
# its roles are the organization's to grant — no role is checked, and the report lists what it needs
rm -rf tmp/pw/estate && mkdir -p tmp/pw/estate/satz tmp/pw/estate/interfaces/incoming
cp -R "$pwi/delegation-shop" "$pwi/shop-backend" tmp/pw/estate/interfaces/incoming/
sed "s#\.\./\.\./\.\./#$root/#g" "$pt/config.toml" > tmp/pw/estate/config.toml
cat > tmp/pw/estate/satz/backend.satz <<'SATZ'
estate shop_backend

params {
  infra_project_name = "da1b2-shop"
  svc_iac_account    = "svc-estate"
  infra_bucket_name  = "da1b2-shop-state"
  deployment_mode    = "cloud"
}

terraform {
  backend {
    gcs {
      bucket = infra_bucket_name
      prefix = "backend/state"
    }
  }
}

providers {
  "google" {
    alias                 = "google"
    project               = infra_project_name
    region                = "${{interface.default_region}}"
    user_project_override = true
    billing_project       = infra_project_name
  }
}

use "interfaces/incoming/delegation-shop/delegation-shop/satz/interface.satz"
use "interfaces/incoming/shop-backend/shop-backend/satz/interface.satz"

google_storage_bucket {
  assets {
    project  = "${{interface.project_id}}"
    name     = "acme-shop-backend-assets"
    location = "EU"
  }
}
SATZ
"$satz" --config tmp/pw/estate transpile backend.satz > tmp/pw-estate.txt 2>&1 || fail "the delegated project's estate does not transpile:\n$(cat tmp/pw-estate.txt)"
grep -q 'roles/' tmp/pw-estate.txt && fail "a workload estate is checked for roles (ADR 0101):\n$(cat tmp/pw-estate.txt)"
"$satz" --config tmp/pw/estate update-prerequisites backend.satz --report-only > tmp/pw-report.txt 2>&1 || fail "the report of a workload estate is an error:\n$(cat tmp/pw-report.txt)"
grep -q "^a workload estate: its account's roles are the organization's to grant" tmp/pw-report.txt && grep -q '^  roles/storage.admin on the project — for google_storage_bucket' tmp/pw-report.txt \
  && ! grep -q 'roles/browser\|^missing:' tmp/pw-report.txt \
  || fail "the report of a workload estate does not list the roles its resource types need, as information:\n$(cat tmp/pw-report.txt)"
"$satz" --config tmp/pw/estate update-prerequisites backend.satz --report-only --format json > tmp/pw-report.json 2>/dev/null || fail "the JSON report of a workload estate is an error"
python3 - tmp/pw-report.json <<'PY' || fail "the JSON report of a workload estate does not list needed_roles:\n$(cat tmp/pw-report.json)"
import json, sys
r = json.load(open(sys.argv[1]))
assert r["workload"] is True and r["missing"] == [] and r["write"] == [], r
assert {"scope": "project", "roles": ["roles/storage.admin"], "permission": "storage.buckets.create", "reason": ["google_storage_bucket"]} in r["needed_roles"], r["needed_roles"]
for gone in ("delegation", "request", "not_delegated_apis"):
    assert gone not in r, gone
PY
# the example organization's own interfaces are what the steps after this one read
"$satz" --config "$ex" transpile C0example.satz > tmp/example-org.txt 2>&1 || fail "the example organization does not transpile after the delegated-projects step"

step "add-entry: one entry added to a list a pack declares, checked against the declaration, the estate kept only when it transpiles (ADR 0093)"
cp tmp/pw-org.satz tmp/ae-org.satz
ae() { "$satz" --config "$ex" add-entry "$PWD/tmp/ae-org.satz" "$@"; }
ae delegations name=billing estate_account_user_group=billing-team@example.com > tmp/ae.txt 2>&1 || fail "add-entry could not add a delegation:\n$(cat tmp/ae.txt)"
grep -q 'added `billing` to `delegations`' tmp/ae.txt && grep -Eq '\{ name = "billing" infrastructure_project_id = "d[a-z0-9]{4}-billing" estate_account_user_group = "billing-team@example.com" \}' tmp/ae-org.satz || fail "the delegation is not in the estate as an entry:\n$(cat tmp/ae.txt)\n$(grep -n delegations tmp/ae-org.satz)"
# fields in any order, a yes or no and a list as the declaration types them, written in its order
ae delegated_projects budgets=false apis=run.googleapis.com,iam.googleapis.com delegation=billing name=billing-reports > tmp/ae.txt 2>&1 || fail "add-entry could not add a project:\n$(cat tmp/ae.txt)"
grep -q '{ name = "billing-reports" delegation = "billing" apis = \["run.googleapis.com", "iam.googleapis.com"\] budgets = false }' tmp/ae-org.satz || fail "the project's entry is not written in the declaration's order with its kinds:\n$(grep -n delegated_projects tmp/ae-org.satz)"
"$satz" --config "$ex" transpile "$PWD/tmp/ae-org.satz" --output "$PWD/tmp/pw/hcl" --check > tmp/ae-check.txt 2>&1 || fail "the estate with the added entries does not transpile:\n$(cat tmp/ae-check.txt)"
"$satz" --config "$ex" interfaces "$PWD/tmp/ae-org.satz" --format json --out tmp/ae-interfaces.json >/dev/null 2>&1 || fail "satz interfaces failed on the estate with the added entries"
python3 - tmp/ae-interfaces.json <<'PY2' || fail "the interfaces report does not carry the entries and the defaults of a list:\n$(cat tmp/ae-interfaces.json)"
import json, sys
r = json.load(open(sys.argv[1]))
q = {x["param"]: x for x in r["list_params"]}
p = q["delegated_projects"]
assert p["entries"] == len(p["rows"]) == 4, p
row = [x for x in p["rows"] if x["name"] == "billing-reports"][0]
assert row["delegation"] == "billing" and row["budgets"] is False and row["apis"] == ["run.googleapis.com", "iam.googleapis.com"], row
assert p["defaults"]["budgets"] is False and "iam.googleapis.com" in p["defaults"]["apis"], p["defaults"]
assert [x["name"] for x in q["delegations"]["rows"]] == ["shop", "payments", "billing"], q["delegations"]["rows"]
d = q["delegations"]
assert d["generated"] == {"infrastructure_project_id": "d{random4}-{each.name}"}, d
billing = [x for x in d["rows"] if x["name"] == "billing"][0]
assert billing["estate_account_id"] == "svc-estate" and billing["infrastructure_project_id"].endswith("-billing"), billing
PY2
# what it refuses, each with the file as it was
cp tmp/ae-org.satz tmp/ae-before.satz
refused() { # <what the refusal says> <args…>
  local says="$1"; shift
  ae "$@" > tmp/ae-bad.txt 2>&1 && fail "add-entry accepted: $*"
  grep -q "$says" tmp/ae-bad.txt || fail "the refusal of [$*] does not say [$says]:\n$(cat tmp/ae-bad.txt)"
  cmp -s tmp/ae-org.satz tmp/ae-before.satz || fail "a refused entry changed the estate: $*"
}
refused 'is no list a pack of this estate declares' no_such_list name=x
refused '`labels` is no field of an entry of `delegations`' delegations name=x estate_account_user_group=x@example.com labels=y
refused 'holds an entry `billing` already' delegations name=billing estate_account_user_group=other@example.com
refused 'estate_account_user_group' delegations name=lake estate_account_user_group=not-an-address
refused 'infrastructure_project_id' delegations name=lake infrastructure_project_id=Not_An_Id estate_account_user_group=lake@example.com
refused 'name' delegations name=a-name-of-twenty-five-chr estate_account_user_group=lake@example.com
refused 'is named by its `name`' delegated_projects delegation=billing
refused 'google_service_account.deploy_ghost' delegated_projects name=orphan delegation=ghost

step "set-entry and remove-entry: one entry the estate binds changed or removed, the estate kept only when it transpiles"
se() { "$satz" --config "$ex" set-entry "$PWD/tmp/ae-org.satz" "$@"; }
se delegated_projects name=billing-reports apis=run.googleapis.com --unset budgets > tmp/se.txt 2>&1 || fail "set-entry could not change a project:\n$(cat tmp/se.txt)"
grep -q 'changed `billing-reports` of `delegated_projects`' tmp/se.txt && grep -q '{ name = "billing-reports" delegation = "billing" apis = \["run.googleapis.com"\] }' tmp/ae-org.satz || fail "the project's entry was not changed in place:\n$(cat tmp/se.txt)\n$(grep -n delegated_projects tmp/ae-org.satz)"
se delegated_projects name=billing-reports --rename billing-data --format json > tmp/se.json 2>/dev/null || fail "set-entry could not rename a project"
python3 - tmp/se.json <<'PY2' || fail "set-entry --format json does not carry the rename:\n$(cat tmp/se.json)"
import json, sys
r = json.load(open(sys.argv[1]))
assert (r["key"], r["previous_key"], r["entries"]) == ("billing-data", "billing-reports", 4), r
PY2
"$satz" --config "$ex" remove-entry "$PWD/tmp/ae-org.satz" delegated_projects billing-data > tmp/se.txt 2>&1 || fail "remove-entry could not remove a project:\n$(cat tmp/se.txt)"
grep -q 'removed `billing-data` from `delegated_projects`' tmp/se.txt && ! grep -q 'billing-data' tmp/ae-org.satz || fail "the project's entry is still in the estate:\n$(cat tmp/se.txt)"
"$satz" --config "$ex" transpile "$PWD/tmp/ae-org.satz" --output "$PWD/tmp/pw/hcl" --check > tmp/se-check.txt 2>&1 || fail "the estate with the changed entries does not transpile:\n$(cat tmp/se-check.txt)"
cp tmp/ae-org.satz tmp/ae-before.satz
refused_change() { # <what the refusal says> <command> <args…>
  local says="$1"; shift
  "$satz" --config "$ex" "$1" "$PWD/tmp/ae-org.satz" "${@:2}" > tmp/se-bad.txt 2>&1 && fail "$1 accepted: $*"
  grep -q "$says" tmp/se-bad.txt || fail "the refusal of [$*] does not say [$says]:\n$(cat tmp/se-bad.txt)"
  cmp -s tmp/ae-org.satz tmp/ae-before.satz || fail "a refused change changed the estate: $*"
}
refused_change 'holds no entry `ghost`' set-entry delegated_projects name=ghost budgets=true
refused_change '`labels` is no field of an entry of `delegations`' set-entry delegations name=billing labels=y
refused_change 'estate_account_user_group' set-entry delegations name=billing estate_account_user_group=not-an-address
refused_change 'holds an entry `shop` already' set-entry delegations name=billing --rename shop
refused_change '`--rename <new name>` changes it' set-entry delegations name=billing --unset name
refused_change 'google_service_account.deploy_ghost' set-entry delegated_projects name=payments delegation=ghost
refused_change 'holds no entry `ghost`' remove-entry delegations ghost
refused_change 'google_service_account.deploy_shop' remove-entry delegations shop

step "delegated budgets: the role on the project that asked, the budget pack in the workload estate, and what a pack needs (ADR 0091, ADR 0093)"
python3 - "$ex/satz/C0example.satz" tmp/bud-org.satz <<'PY2'
import sys
s = open(sys.argv[1], encoding="utf-8").read()
old = '  delegations               = [{ name = "shop" infrastructure_project_id = "da1b2-shop" estate_account_user_group = "gcp-shop-admins@example.com" }]\n'
assert s.count(old) == 1
# the team's calls are billed to its delegation's infrastructure project: the two APIs a
# budget with a notification channel calls are asked for there
apis = '["cloudbilling.googleapis.com", "cloudresourcemanager.googleapis.com", "iam.googleapis.com", "iamcredentials.googleapis.com", "serviceusage.googleapis.com", "storage.googleapis.com", "billingbudgets.googleapis.com", "monitoring.googleapis.com"]'
s = s.replace(old, '  delegations = [{ name = "shop" infrastructure_project_id = "da1b2-shop" estate_account_user_group = "gcp-shop-admins@example.com" }, { name = "payments" infrastructure_project_id = "da1b2-payments" estate_account_user_group = "payments-owners@example.com" apis = ' + apis + ' }, { name = "plain" infrastructure_project_id = "da1b2-plain" estate_account_user_group = "plain-owners@example.com" apis = ' + apis + ' }]\n  use_delegated_projects = true\n  use_delegated_budgets = true\n  delegated_projects_folder = "google_folder.workload_folder.name"\n  delegated_projects = [{ name = "payments" delegation = "payments" budgets = true }, { name = "plain" delegation = "plain" }]\n')
old = 'use "presets/delegated-folders.satz" when use_delegated_folders\n'
assert s.count(old) == 1
s = s.replace(old, old + 'use "presets/delegated-projects.satz" when use_delegated_projects\nuse "presets/delegated-budget-role.satz" when use_delegated_budgets\n')
open(sys.argv[2], "w", encoding="utf-8").write(s)
PY2
mkdir -p tmp/bud
"$satz" --config "$ex" transpile "$PWD/tmp/bud-org.satz" --output "$PWD/tmp/bud/hcl" > tmp/bud.txt 2>&1 || fail "the estate that delegates budgets does not transpile:\n$(cat tmp/bud.txt)"
bm=tmp/bud/hcl/main.tf
grep -q '^resource "google_organization_iam_custom_role" "delegated_budgets"' "$bm" && grep -q '"billing.resourcebudgets.write"' "$bm" || fail "the budget role is not declared with the project-level permissions"
grep -q '"billing.budgets\.\|"billing.accounts\.' "$bm" && fail "the budget role carries a permission on the billing account"
[ "$(grep -c 'role = "${google_organization_iam_custom_role.delegated_budgets.name}"' "$bm")" = 1 ] || fail "the budget role is granted to something other than the one entry that asked:\n$(grep -B2 -A4 'delegated_budgets.name' "$bm")"
grep -A3 'role = "${google_organization_iam_custom_role.delegated_budgets.name}"' "$bm" | grep -q 'project = "${google_project.payments.project_id}"' || fail "the budget role is not granted on the project that asked"
bi="$ex/interfaces/outgoing"
grep -A1 '^output "delegated_budgets"' "$bi/payments/payments/satz/interface.satz" | grep -q 'value *= true' && grep -A1 '^output "delegated_budgets"' "$bi/plain/plain/satz/interface.satz" | grep -q 'value *= false' \
  || fail "the interfaces do not say which project was delegated budgets"
grep -q '| `delegated_budgets` | `true` |' "$bi/payments/payments/README.md" && grep -q '| `delegated_budgets` | `false` |' "$bi/plain/plain/README.md" || fail "the README of the interface folder does not list whether budgets were delegated"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/bud/hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the estate that delegates budgets does not validate"
fi
# an entry that asks while the role's pack is off names a role nobody declares
sed 's|use_delegated_budgets = true|use_delegated_budgets = false|' tmp/bud-org.satz > tmp/bud-off.satz
"$satz" --config "$ex" transpile "$PWD/tmp/bud-off.satz" --output "$PWD/tmp/bud/hcl" --check > tmp/bud-off.txt 2>&1 && fail "an entry asked for budgets while the role is not declared, and transpiled"
grep -q 'google_organization_iam_custom_role.delegated_budgets' tmp/bud-off.txt || fail "the refusal does not name the missing role:\n$(cat tmp/bud-off.txt)"
# the workload estate in the project that was delegated budgets: the budget pack, nothing missing
bud_estate() { # <dir> <name of the delegation and of its project>
  rm -rf "$1" && mkdir -p "$1/satz" "$1/interfaces/incoming" "$1/packs"
  cp -R "$bi/$2" "$bi/delegation-$2" "$1/interfaces/incoming/" && cp "$root/packs/project-budget.satz" "$1/packs/"
  { grep -v '^presets_dir\|^interfaces_dir' "$pt/config.toml" | sed "s#\.\./\.\./\.\./#$root/#g"; echo 'packs_dir = "packs"'; } > "$1/config.toml"
  cat > "$1/satz/team.satz" <<SATZ
estate team

params {
  infra_project_name = "da1b2-$2"
  infra_bucket_name  = "da1b2-$2-state"
  svc_iac_account    = "svc-estate"
  deployment_engine  = "tofu"
  deployment_mode    = "cloud"
  budget_amount      = "300"
  budget_currency    = "EUR"
  budget_email       = "$2-team@example.com"
}

use "interfaces/incoming/delegation-$2/delegation-$2/satz/interface.satz"
use "interfaces/incoming/$2/$2/satz/interface.satz"
use "packs/project-budget.satz"

terraform {
  backend {
    gcs {
      bucket = infra_bucket_name
      prefix = "hcl/state"
    }
  }
}

providers {
  "google" {
    alias                 = "google"
    project               = infra_project_name
    region                = "\${{interface.default_region}}"
    user_project_override = true
    billing_project       = infra_project_name
  }
}
SATZ
}
bud_estate tmp/bud/team payments
"$satz" --config tmp/bud/team transpile team.satz > tmp/bud-team.txt 2>&1 || fail "the workload estate with the budget pack does not transpile:\n$(cat tmp/bud-team.txt)"
grep -q 'prerequisites' tmp/bud-team.txt && fail "a budget in a project that was delegated budgets has an open prerequisite:\n$(cat tmp/bud-team.txt)"
bt=tmp/bud/team/hcl/main.tf
grep -q '"projects/${local.interface.project_number}"' "$bt" && grep -q 'billing_account = local.interface.billing_account' "$bt" || fail "the budget does not count the delegated project on its billing account:\n$(grep -A12 google_billing_budget "$bt")"
grep -A4 '^resource "google_project_service" "budget_api"' "$bt" | grep -q 'disable_on_destroy = false' || fail "the pack's API switch would switch the API off when the pack is taken out"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/bud/team/hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the workload estate with the budget pack does not validate"
fi
# the amount and the currency left unanswered: one error per question, at the question, and
# nothing written with an empty amount; the address, whose pack gives "", is no error (ADR 0114)
sed 's|^  budget_amount .*||; s|^  budget_currency .*||; s|^  budget_email .*||' tmp/bud/team/satz/team.satz > tmp/bud/team/satz/open.satz
"$satz" --config tmp/bud/team transpile open.satz --check > tmp/bud-open.txt 2>&1 && fail "an estate with two open questions the transpile reads transpiled"
[ "$(grep -c '^error .*front-end .*packs/project-budget.satz:[0-9]* *budget_' tmp/bud-open.txt)" = 2 ] \
  && grep -q 'question `budget_amount` is not answered: "The monthly budget of the project' tmp/bud-open.txt \
  && grep -q 'question `budget_currency` is not answered: "The currency of the budget' tmp/bud-open.txt \
  && grep -q '`satz interview open.satz` asks it' tmp/bud-open.txt && ! grep -q 'budget_email' tmp/bud-open.txt \
  || fail "the refusal is not one error per open question at the question:\n$(cat tmp/bud-open.txt)"
"$satz" --config tmp/bud/team questions open.satz --unanswered --format json --out tmp/bud-open-q.json > /dev/null 2>tmp/bud-open-q.err || fail "satz questions failed on an estate the transpile refuses:\n$(cat tmp/bud-open-q.err)"
python3 - tmp/bud-open-q.json <<'PY2' || fail "satz questions does not list the open questions the transpile refuses:\n$(cat tmp/bud-open-q.json)"
import json, sys
rows = {q["subject"]: q for q in json.load(open(sys.argv[1]))["questions"]}
assert rows["budget_amount"]["blocking"] and rows["budget_currency"]["blocking"], rows
assert not rows["budget_email"]["blocking"] and rows["budget_email"]["default"] == "", rows["budget_email"]
PY2
rm -f tmp/bud/team/satz/open.satz
"$satz" --config tmp/bud/team presets team.satz --format text --out - 2>/dev/null | grep -q 'kind: a workload estate' || fail "the presets report does not say the estate is a workload estate"
"$satz" --config "$pt" presets simple-project.satz --format text --out - 2>/dev/null | grep -q 'kind: a workload estate' || fail "the presets report does not say the example is a workload estate"
"$satz" --config "$pt" presets simple-project.satz --format json --out tmp/pt-presets.json >/dev/null 2>&1 || fail "the presets report of the example workload estate failed"
python3 - tmp/pt-presets.json <<'PY2' || fail "the presets report does not say who delegated:\n$(cat tmp/pt-presets.json)"
import json, sys
by = {d["interface"]: d for d in json.load(open(sys.argv[1]))["delegated_by"]}
base, folder = by["delegation-shop"], by["shop"]
assert base["estate"] == "c0example" and base["organizations"] == ["organizations/123456789012"], base
assert base["estate_account"] == "svc-estate@da1b2-shop.iam.gserviceaccount.com" and base["infrastructure_project"] == "da1b2-shop", base
assert base["estate_account_user_group"] == "gcp-shop-admins@example.com" and base["customer_shortname"] == "acme" and "estate_account" in base["exports"], base
assert "delegated_folder" in folder["exports"] and "estate_account" not in folder, folder
PY2
"$satz" --config "$ex" presets C0example.satz --format text --out - 2>/dev/null | grep -q "kind: an organization's estate" || fail "the presets report does not say the organization's estate works in the organization"
"$satz" --config tmp/bud/team pack-source add repo --dir "$root/packs" > /dev/null 2>&1 || fail "pack-source add failed on the workload estate"
"$satz" --config tmp/bud/team packs --source repo --format text --out - > tmp/bud-packs.txt 2>&1 || fail "satz packs failed on the workload estate:\n$(cat tmp/bud-packs.txt)"
grep -q 'reads: project_id from payments, project_number from payments, billing_account from ' tmp/bud-packs.txt && grep -q 'not given: .*delegated_folder' tmp/bud-packs.txt \
  || fail "satz packs does not say what each pack reads and whether the estate gives it:\n$(cat tmp/bud-packs.txt)"
"$satz" --config tmp/bud/team packs --source repo --format json --out tmp/bud-packs.json > /dev/null 2>&1 || fail "satz packs --format json failed on the workload estate"
python3 - tmp/bud-packs.json <<'PY2' || fail "satz packs does not describe the packs by what they declare:\n$(cat tmp/bud-packs.json)"
import json, sys
report = json.load(open(sys.argv[1]))
folders = {f["name"]: f for f in report["interface_folders"]}
assert report["estate"].endswith("team.satz") and set(folders) == {"delegation-payments", "payments"}, report
assert folders["payments"]["estate"] == "c0example" and {"project_id", "project_number"} <= {e["name"] for e in folders["payments"]["exports"]}, folders
rows = {p["id"]: p for p in report["packs"]}
budget = rows["project-budget"]
assert "needs" not in budget, budget
params = {p["name"]: p for p in budget["params"]}
assert params["budget_project_id"] == {"name": "budget_project_id", "default": '"${{interface.project_id}}"', "question": False, "prompt": None, "why": None}, params
assert params["budget_amount"]["default"] is None and params["budget_amount"]["question"] and params["budget_amount"]["prompt"].startswith("The monthly budget"), params
assert params["budget_amount"]["why"].startswith("A budget stops nothing"), params
assert budget["list_params"] == [] and budget["exports"] == [], budget
# the estate binds none of the three params, so the pack reads them, and the project's folder gives them
reads = {r["value"]: r for r in budget["reads"]}
assert set(reads) == {"project_id", "project_number", "billing_account"}, reads
assert reads["project_id"]["folder"] is None and reads["project_id"]["param"] == "budget_project_id", reads
assert all(r["met_by"] and r["unmet_reason"] is None and not r["bound_by_estate"] for r in reads.values()), reads
assert reads["project_id"]["met_by"] == ["payments"] and reads["project_id"]["description"] == "The project's Google project", reads
# the folder pack reads a folder this estate was not given
folder = rows["workload-project"]["reads"]
assert [(r["value"], r["met_by"], r["description"]) for r in folder] == [("delegated_folder", [], None)] and "delegated_folder" in folder[0]["unmet_reason"], folder
PY2
# --local reads no pack source: the estate's own pack, described as the full listing describes it
"$satz" --config tmp/bud/team packs --local --format json --out tmp/bud-local.json > /dev/null 2>&1 || fail "satz packs --local failed on the workload estate"
python3 - tmp/bud-local.json <<'PY2' || fail "satz packs --local does not describe the estate's own packs:\n$(cat tmp/bud-local.json)"
import json, sys
report = json.load(open(sys.argv[1]))
assert report["sources"] == [], report["sources"]
assert [(p["id"], p["state"], p["source"]) for p in report["packs"]] == [("project-budget", "own", None)], report["packs"]
budget = report["packs"][0]
assert {p["name"] for p in budget["params"]} >= {"budget_project_id", "budget_amount"}, budget
reads = {r["value"]: r for r in budget["reads"]}
assert set(reads) == {"project_id", "project_number", "billing_account"} and reads["project_id"]["met_by"] == ["payments"], reads
assert reads["billing_account"]["description"].startswith("The billing account a new project is linked to"), reads
assert budget["params"][0].keys() == {"name", "default", "question", "prompt", "why"}, budget["params"]
folders = {f["name"]: f for f in report["interface_folders"]}
exports = {n: {e["name"]: e["description"] for e in f["exports"]} for n, f in folders.items()}
assert set(folders) == {"delegation-payments", "payments"} and "estate_account" in exports["delegation-payments"], folders
assert exports["payments"]["project_id"] == "The project's Google project" and all(f["estate"] == "c0example" for f in folders.values()), folders
PY2
if "$satz" --config tmp/bud/team packs --local --source repo --format json --out - > tmp/bud-local-source.txt 2>&1; then fail "satz packs read a source with --local"; fi
grep -q -- '--local reads no pack source and --source names one to read' tmp/bud-local-source.txt || fail "the refusal must say why:\n$(cat tmp/bud-local-source.txt)"
# the same estate in the project that was not: no role is checked in a workload estate (ADR 0101),
# and the report lists the billing role its budget needs, for the organization's team
bud_estate tmp/bud/plain plain
"$satz" --config tmp/bud/plain transpile team.satz --check > tmp/bud-plain.txt 2>&1 || fail "the workload estate without delegated budgets does not transpile:\n$(cat tmp/bud-plain.txt)"
grep -q 'prerequisites\|roles/' tmp/bud-plain.txt && fail "a workload estate is checked for roles:\n$(cat tmp/bud-plain.txt)"
"$satz" --config tmp/bud/plain update-prerequisites team.satz --report-only > tmp/bud-plain-report.txt 2>&1 || fail "the report of a workload estate is an error:\n$(cat tmp/bud-plain-report.txt)"
grep -q '^  roles/billing.admin or roles/billing.costsManager on the billing account — for google_billing_budget' tmp/bud-plain-report.txt \
  || fail "the report does not list the billing role the budget needs:\n$(cat tmp/bud-plain-report.txt)"
step "named uses: the budget pack used once per project, each under a name, with params of its own, its questions asked once per use (ADR 0109)"
# the workload estate of the budgets step, given the folder of a second project: one named use
# of the budget pack per project, each binding the project it counts
nb=tmp/bud/named
bud_estate "$nb" payments
cp -R "$bi/plain" "$nb/interfaces/incoming/"
python3 - "$nb/satz/team.satz" <<'PY2'
import sys
p = sys.argv[1]
s = open(p, encoding="utf-8").read()
old = '  budget_amount      = "300"\n  budget_currency    = "EUR"\n  budget_email       = "payments-team@example.com"\n'
assert s.count(old) == 1
s = s.replace(old, """  team_a.budget_project_id     = "${{interface.payments.project_id}}"
  team_a.budget_project_number = "${{interface.payments.project_number}}"
  team_a.budget_amount         = "300"
  team_a.budget_currency       = "EUR"
  team_a.budget_email          = "team-a@example.com"
  team_b.budget_project_id     = "${{interface.plain.project_id}}"
  team_b.budget_project_number = "${{interface.plain.project_number}}"
  team_b.budget_amount         = "120"
  team_b.budget_currency       = "EUR"
""")
old = 'use "packs/project-budget.satz"\n'
assert s.count(old) == 1
s = s.replace(old, 'use "interfaces/incoming/plain/plain/satz/interface.satz"\nuse "packs/project-budget.satz" named team_a\nuse "packs/project-budget.satz" named team_b\n')
open(p, "w", encoding="utf-8").write(s)
PY2
"$satz" --config "$nb" transpile team.satz > tmp/named.txt 2>&1 || fail "the estate with two named uses of the budget pack does not transpile:\n$(cat tmp/named.txt)"
nm="$nb/hcl/main.tf"
for a in 'google_billing_budget" "team_a__project' 'google_billing_budget" "team_b__project' 'google_project_service" "team_a__budget_api' 'google_project_service" "team_b__budget_api' 'google_monitoring_notification_channel" "team_a__budget'; do
  grep -q "^resource \"$a\"" "$nm" || fail "a named use's resource is not written under its prefix: $a\n$(grep '^resource' "$nm")"
done
grep -q '^resource "google_monitoring_notification_channel" "team_b__budget"' "$nm" && fail "team_b binds no address and still writes a channel"
grep -q 'google_monitoring_notification_channel.team_a__budget.name' "$nm" || fail "the budget's reference to its channel does not name the use's channel:\n$(grep -A20 'team_a__project' "$nm")"
grep -q '"projects/${local.interface.plain__project_number}"' "$nm" || fail "team_b's budget does not count its own project:\n$(grep -A12 'team_b__project' "$nm")"
grep -q '^team-a--budget-amount = "300"$' "$nb/hcl/terraform.tfvars" && grep -q '^team-b--budget-amount = "120"$' "$nb/hcl/terraform.tfvars" \
  || fail "the uses' params are not in terraform.tfvars as <use>--<param>:\n$(cat "$nb/hcl/terraform.tfvars")"
grep -A3 '^variable "team-a--budget-amount"' "$nb/hcl/variables.tf" | grep -q 'description = "The monthly budget of the project' || fail "a use's variable is not described by its question:\n$(cat "$nb/hcl/variables.tf")"
if command -v tofu >/dev/null 2>&1; then
  (cd "$nb/hcl" && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the estate with two named uses does not validate"
fi
# two uses that count one project write one API switch twice: refused, naming what to bind
sed 's|^  team_b.budget_project_id .*||; s|^  team_b.budget_project_number .*||' "$nb/satz/team.satz" > "$nb/satz/same.satz"
sed -i.bak 's|^  team_a.budget_project_id .*||; s|^  team_a.budget_project_number .*||' "$nb/satz/same.satz" && rm -f "$nb/satz/same.satz.bak"
sed -i.bak 's|^use "interfaces/incoming/plain/plain/satz/interface.satz"$||' "$nb/satz/same.satz" && rm -f "$nb/satz/same.satz.bak"
"$satz" --config "$nb" transpile same.satz --check > tmp/named-same.txt 2>&1 && fail "two named uses that count one project transpiled"
grep -q 'the named uses `team_a` and `team_b` write the same resource' tmp/named-same.txt && grep -q 'team_a.budget_project_id' tmp/named-same.txt \
  || fail "the refusal does not name the two uses and the param to bind:\n$(cat tmp/named-same.txt)"
rm -f "$nb/satz/same.satz"
# the questions are asked once per use, under the names the estate binds
"$satz" --config "$nb" questions team.satz --format json --out tmp/named-q.json > /dev/null 2>tmp/named-q.err || fail "satz questions failed on an estate with named uses:\n$(cat tmp/named-q.err)"
python3 - tmp/named-q.json <<'PY2' || fail "satz questions does not report a row per named use:\n$(cat tmp/named-q.json)"
import json, sys
rows = {q["subject"]: q for q in json.load(open(sys.argv[1]))["questions"]}
assert set(rows) == {f"{u}.{p}" for u in ("team_a", "team_b") for p in ("budget_amount", "budget_currency", "budget_email")}, sorted(rows)
a = rows["team_a.budget_amount"]
assert (a["named"], a["param"], a["state"], a["current"], a["pack"]) == ("team_a", "budget_amount", "answered", "300", "project_budget"), a
assert rows["team_b.budget_amount"]["current"] == "120", rows["team_b.budget_amount"]
e = rows["team_b.budget_email"]
assert (e["named"], e["param"], e["state"], e["default"], e["blocking"]) == ("team_b", "budget_email", "unanswered", "", False), e
assert rows["team_a.budget_email"]["state"] == "answered", rows["team_a.budget_email"]
PY2
# an open question of a use is named as the estate binds it, and the interview answers it there
sed 's|^  team_b.budget_amount .*||' "$nb/satz/team.satz" > "$nb/satz/open.satz"
if "$satz" --config "$nb" transpile open.satz --apply --output "$PWD/tmp/named-open-hcl" > tmp/named-apply.txt 2>&1; then fail "apply on an estate with an open question of a named use was not refused"; fi
grep -q 'apply refused: 2 question(s) unanswered — team_b.budget_amount (needs a value), team_b.budget_email' tmp/named-apply.txt || fail "the refusal does not name the open questions of the use:\n$(cat tmp/named-apply.txt)"
"$satz" --config "$nb" transpile open.satz --check > tmp/named-open-check.txt 2>&1 && fail "the check transpiled an open question of a named use the transpile reads"
grep -q 'front-end .*packs/project-budget.satz:[0-9]* *team_b.budget_amount' tmp/named-open-check.txt && grep -q 'question `team_b.budget_amount` is not answered' tmp/named-open-check.txt \
  || fail "the check does not name the open question of the use:\n$(cat tmp/named-open-check.txt)"
printf '120\n' | "$satz" --config "$nb" interview open.satz --accept-defaults > tmp/named-iv.txt 2>&1 || fail "satz interview failed on an estate with named uses:\n$(cat tmp/named-iv.txt)"
grep -q '── team_b — packs/project-budget.satz ──' tmp/named-iv.txt && grep -q '✓ team_b.budget_amount = "120"' tmp/named-iv.txt && grep -q 'complete — every question is answered' tmp/named-iv.txt \
  || fail "the interview does not ask the use's question under its name:\n$(cat tmp/named-iv.txt)"
grep -q '^  team_b.budget_amount *= "120"$' "$nb/satz/open.satz" && grep -q '^  team_b.budget_email *= ""$' "$nb/satz/open.satz" \
  || fail "the interview did not bind the use's params:\n$(cat "$nb/satz/open.satz")"
"$satz" fmt --check "$nb/satz/open.satz" || fail "the interview left the estate with named uses unformatted"
"$satz" --config "$nb" transpile open.satz --check > tmp/named-open.txt 2>&1 || fail "the interviewed estate does not transpile:\n$(cat tmp/named-open.txt)"
"$satz" --config "$nb" questions open.satz --format markdown --out tmp/named-decisions.md > /dev/null 2>&1 || fail "the decisions sheet failed on an estate with named uses"
grep -q '^## team_a — packs/project-budget.satz$' tmp/named-decisions.md && grep -q '^## team_b — packs/project-budget.satz$' tmp/named-decisions.md \
  || fail "the decisions sheet has no section per use:\n$(cat tmp/named-decisions.md)"
rm -f "$nb/satz/open.satz"
# the presets report lists a pack line per use, with its name
"$satz" --config "$nb" presets team.satz --format json --out tmp/named-presets.json > /dev/null 2>tmp/named-presets.err || fail "satz presets failed on an estate with named uses:\n$(cat tmp/named-presets.err)"
python3 - tmp/named-presets.json <<'PY2' || fail "satz presets does not report a line per named use:\n$(cat tmp/named-presets.json)"
import json, sys
rows = [(u["path"], u.get("named")) for u in json.load(open(sys.argv[1]))["unmanaged"]]
assert rows == [("packs/project-budget.satz", "team_a"), ("packs/project-budget.satz", "team_b")], rows
PY2
"$satz" --config "$nb" presets team.satz --format text --out - 2>/dev/null | grep -q '^  packs/project-budget.satz named team_b (line ' || fail "the presets text does not name the use"
# the workload pack list names the uses, and a read is not made where every use binds its param
"$satz" --config "$nb" packs --local --format json --out tmp/named-packs.json > /dev/null 2>tmp/named-packs.err || fail "satz packs failed on an estate with named uses:\n$(cat tmp/named-packs.err)"
python3 - tmp/named-packs.json <<'PY2' || fail "satz packs does not read the named uses:\n$(cat tmp/named-packs.json)"
import json, sys
budget = {p["id"]: p for p in json.load(open(sys.argv[1]))["packs"]}["project-budget"]
assert budget["named"] == ["team_a", "team_b"], budget
reads = {r["value"]: r for r in budget["reads"]}
assert reads["project_id"]["bound_by_estate"] and reads["project_number"]["bound_by_estate"], reads
assert not reads["billing_account"]["bound_by_estate"], reads
PY2
"$satz" --config "$nb" packs --local --format text --out - 2>/dev/null | grep -q '^      used named team_a, team_b$' || fail "satz packs does not name the uses in its text"

step "publish-pack: a pack the repository wrote goes to a folder source, recorded as fetched from it, and update-pack and packs follow the source (ADR 0099)"
# the workload estate of the budgets step, with the budget pack as its own: no row, under another id
bud_estate tmp/pub payments
rm -rf tmp/pub-shared && mkdir -p tmp/pub/packs/team tmp/pub-shared
sed 's/^pack project_budget /pack budget /' tmp/pub/packs/project-budget.satz > tmp/pub/packs/team/budget.satz && rm tmp/pub/packs/project-budget.satz
sed 's#use "packs/project-budget.satz"#use "packs/team/budget.satz"#' tmp/pub/satz/team.satz > tmp/pub/team.satz && mv tmp/pub/team.satz tmp/pub/satz/team.satz
pub() { "$satz" --config tmp/pub "$@"; }
pub transpile team.satz --check > tmp/pub-transpile.txt 2>&1 || fail "the estate with its own budget pack does not transpile:\n$(cat tmp/pub-transpile.txt)"
pub pack-source add shared --dir ../pub-shared > /dev/null 2>&1 || fail "pack-source add failed on the publishing estate"
# a GitHub source is written by a pull request, and a source config.toml does not name is none
if pub publish-pack team/budget --source satz > tmp/pub-github.txt 2>&1; then fail "publish-pack wrote to the satz repository"; fi
grep -q 'a GitHub source is written by a pull request to its repository; publish-pack writes only a folder source' tmp/pub-github.txt || fail "the refusal must say why:\n$(cat tmp/pub-github.txt)"
if pub publish-pack team/budget --source nowhere > tmp/pub-unknown.txt 2>&1; then fail "publish-pack wrote to a source config.toml does not name"; fi
grep -q 'no pack source `nowhere`' tmp/pub-unknown.txt || fail "the refusal must name the source:\n$(cat tmp/pub-unknown.txt)"
# published: the file where get-pack --source reads it, the row get-pack would write
pub publish-pack team/budget --source shared --format json > tmp/pub-published.json 2> tmp/pub-published.err || fail "publish-pack failed:\n$(cat tmp/pub-published.err)"
cmp -s tmp/pub/packs/team/budget.satz tmp/pub-shared/team/budget.satz || fail "publish-pack did not copy the pack into the source's folder"
python3 - <<'PYEOF' || fail "publish-pack did not report what it did:\n$(cat tmp/pub-published.json)"
import json
p = json.load(open("tmp/pub-published.json"))
assert (p["id"], p["version"], p["source"], p["location"], p["action"]) == ("team/budget", "1.2", "shared", "../pub-shared", "copied"), p
assert p["path"].endswith("pub-shared/team/budget.satz") and p["estate"].endswith("team.satz"), p
PYEOF
grep -q '^source = "shared"$' tmp/pub/packs/origin.toml && grep -q '^folder = "../../pub-shared"$' tmp/pub/packs/origin.toml || fail "publish-pack wrote no row naming the source and its folder:\n$(cat tmp/pub/packs/origin.toml)"
pub update-pack team/budget > tmp/pub-update.txt 2>&1 || fail "update-pack failed on a published pack:\n$(cat tmp/pub-update.txt)"
grep -q '^team/budget  1.2  from shared  current$' tmp/pub-update.txt || fail "a published pack is not current against its source:\n$(cat tmp/pub-update.txt)"
pub packs --source shared --format json --out tmp/pub-packs.json > /dev/null 2>&1 || fail "satz packs --source failed on the publishing estate"
python3 - <<'PYEOF' || fail "satz packs does not list the published pack:\n$(cat tmp/pub-packs.json)"
import json
rows = {p["id"]: p for p in json.load(open("tmp/pub-packs.json"))["packs"]}
assert rows["team/budget"]["state"] == "current" and rows["team/budget"]["source"] == "shared", rows
PYEOF
pub packs --local --format json --out tmp/pub-local.json > /dev/null 2>&1 || fail "satz packs --local failed on the publishing estate"
python3 - <<'PYEOF' || fail "satz packs --local does not report the published pack as unchanged and not checked:\n$(cat tmp/pub-local.json)"
import json
rows = {p["id"]: p for p in json.load(open("tmp/pub-local.json"))["packs"]}
assert (rows["team/budget"]["state"], rows["team/budget"]["source"], rows["team/budget"]["upstream_version"]) == ("not-checked", "shared", None), rows
PYEOF
# fetched now: publishing it again is refused until it is detached; then the same file is left as it is
if pub publish-pack team/budget --source shared > tmp/pub-again.txt 2>&1; then fail "publish-pack published a pack that has a row"; fi
grep -q 'detach it first (`satz detach-pack team/budget`)' tmp/pub-again.txt || fail "the refusal must name detach-pack:\n$(cat tmp/pub-again.txt)"
pub detach-pack team/budget > /dev/null 2>&1 || fail "detach-pack failed on the published pack"
pub publish-pack team/budget --source shared > tmp/pub-same.txt 2>&1 || fail "publish-pack of an identical file failed:\n$(cat tmp/pub-same.txt)"
grep -q 'holds the same file, nothing copied' tmp/pub-same.txt || fail "an identical file is not reported as left:\n$(cat tmp/pub-same.txt)"
# another file of that id in the folder: refused naming both, and --force copies over it
pub detach-pack team/budget > /dev/null 2>&1 || fail "detach-pack failed on the published pack"
printf '// theirs\n' >> tmp/pub-shared/team/budget.satz
cp tmp/pub-shared/team/budget.satz tmp/pub-theirs.satz
if pub publish-pack team/budget --source shared > tmp/pub-differs.txt 2>&1; then fail "publish-pack overwrote another file in the source's folder"; fi
grep -q 'pub-shared/team/budget.satz holds another `team/budget` than' tmp/pub-differs.txt || fail "the refusal must name both files:\n$(cat tmp/pub-differs.txt)"
cmp -s tmp/pub-theirs.satz tmp/pub-shared/team/budget.satz || fail "a refused publish-pack wrote the source's file"
pub publish-pack team/budget --source shared --force > tmp/pub-force.txt 2>&1 || fail "publish-pack --force failed:\n$(cat tmp/pub-force.txt)"
cmp -s tmp/pub/packs/team/budget.satz tmp/pub-shared/team/budget.satz || fail "--force did not copy the pack over the source's file"
# a pack the estate does not transpile with is not published
pub detach-pack team/budget > /dev/null 2>&1 || fail "detach-pack failed on the published pack"
printf '\ngoogle_storage_bucket {\n  broken {\n    shade = "EU"\n  }\n}\n' >> tmp/pub/packs/team/budget.satz
if pub publish-pack team/budget --source shared --force > tmp/pub-broken.txt 2>&1; then fail "publish-pack published a pack the estate does not transpile with"; fi
grep -q "does not clear review-pack's bar" tmp/pub-broken.txt || fail "the refusal must say which bar:\n$(cat tmp/pub-broken.txt)"
cmp -s tmp/pub-shared/team/budget.satz tmp/pub/packs/team/budget.satz && fail "a pack that does not transpile reached the source's folder"

# the example organization's own interfaces are what the steps after this one read
"$satz" --config "$ex" transpile C0example.satz > tmp/example-org.txt 2>&1 || fail "the example organization does not transpile after the budgets step"

step "a workload estate has no role check: its roles are the organization's to grant, and update-prerequisites lists them (ADR 0101)"
# the example: no prerequisites message — no role is checked, and its own projects declare their APIs
grep -q 'prerequisites' tmp/example-simple-project.txt && fail "the example workload's estate has an open prerequisite:\n$(cat tmp/example-simple-project.txt)"
grep -q 'pack-requirement' tmp/example-org.txt && fail "the example organization binds the pack's gate itself and is still told the map is off:\n$(cat tmp/example-org.txt)"
"$satz" --config "$pt" update-prerequisites simple-project.satz --report-only > tmp/wl-report.txt 2>&1 || fail "the report of a workload estate is an error:\n$(cat tmp/wl-report.txt)"
grep -q "^a workload estate: its account's roles are the organization's to grant" tmp/wl-report.txt && grep -q "^needed roles, for the organization's team:" tmp/wl-report.txt \
  && ! grep -q '^missing:\|at the organization —\|roles/browser' tmp/wl-report.txt \
  || fail "the report of a workload estate does not list its needed roles as information:\n$(cat tmp/wl-report.txt)"
# a budget needs an API on the delegation's infrastructure project and a billing role: no message,
# nothing written, and the report lists both for the organization's team
{ cat "$pt/satz/simple-project.satz"; printf '\ngoogle_billing_budget {\n  shop_budget {\n    billing_account = billing_account\n    display_name    = "shop"\n    amount {\n      specified_amount { units = "100" currency_code = "EUR" }\n    }\n  }\n}\n'; } > "$pt/satz/tmp-workload-budget.satz"
"$satz" --config "$pt" transpile tmp-workload-budget.satz --output "$PWD/tmp/wl-hcl" > tmp/wl.txt 2>&1 || { rm -f "$pt/satz/tmp-workload-budget.satz"; fail "a workload estate with a budget does not transpile:\n$(cat tmp/wl.txt)"; }
grep -q 'prerequisites\|roles/\|on da1b2-shop' tmp/wl.txt && { rm -f "$pt/satz/tmp-workload-budget.satz"; fail "a workload estate is checked for its roles or for the APIs of the delegation's infrastructure project:\n$(cat tmp/wl.txt)"; }
cp "$pt/satz/tmp-workload-budget.satz" tmp/wl-before.satz
"$satz" --config "$pt" update-prerequisites tmp-workload-budget.satz > tmp/wl-write.txt 2>&1 || { rm -f "$pt/satz/tmp-workload-budget.satz"; fail "update-prerequisites refused a workload estate:\n$(cat tmp/wl-write.txt)"; }
cmp -s "$pt/satz/tmp-workload-budget.satz" tmp/wl-before.satz || { rm -f "$pt/satz/tmp-workload-budget.satz"; fail "update-prerequisites wrote into a workload estate:\n$(diff tmp/wl-before.satz "$pt/satz/tmp-workload-budget.satz")"; }
rm -f "$pt/satz/tmp-workload-budget.satz"
grep -q '^  roles/billing.admin or roles/billing.costsManager on the billing account — for google_billing_budget' tmp/wl-write.txt \
  && grep -q "^needed APIs on da1b2-shop, for the organization's team" tmp/wl-write.txt && grep -q '^  billingbudgets.googleapis.com — for google_billing_budget' tmp/wl-write.txt \
  && ! grep -q '^wrote \|gcloud services enable' tmp/wl-write.txt \
  || fail "the report does not list the billing role and the API as information, or offers to write them:\n$(cat tmp/wl-write.txt)"

step "inputs: the showcase's input is a variable the HCL reads, bound by --input for a run, refused where it is no input"
ih=tmp/inputs-hcl
"$satz" --config . transpile yaml/showcase.satz --output "$PWD/$ih" > tmp/inputs.txt 2>&1 || fail "the showcase does not transpile:\n$(cat tmp/inputs.txt)"
grep -q 'variable "showcase_retention" {' $ih/variables.tf || fail "the input is not declared by its name:\n$(cat $ih/variables.tf)"
grep -q 'description = "how long the showcase.s own topic keeps a message"' $ih/variables.tf || fail "the input's comment is not its description:\n$(cat $ih/variables.tf)"
grep -q 'message_retention_duration = var.showcase_retention' $ih/main.tf || fail "the whole value does not read the variable bare:\n$(grep -n retention $ih/main.tf)"
grep -q '"retention" = "${var.showcase_retention}"' $ih/main.tf || fail "the value inside text does not read the variable as a template:\n$(grep -n retention $ih/main.tf)"
grep -q '^showcase_retention = "86400s"' $ih/terraform.tfvars || fail "the example value is not in terraform.tfvars:\n$(cat $ih/terraform.tfvars)"
"$satz" --config . transpile yaml/showcase.satz --input showcase_retention=600s --print-variables --check > tmp/input.txt 2>&1 || fail "--input refused a declared input:\n$(cat tmp/input.txt)"
grep -q '^showcase_retention = "600s"' tmp/input.txt || fail "--input did not bind the value for the run:\n$(cat tmp/input.txt)"
"$satz" --config . transpile yaml/showcase.satz --input nope=1 --check > tmp/input-bad.txt 2>&1 && fail "--input bound a name no file declares as an input"
grep -q 'no file of the estate declares `nope` in an `inputs` block' tmp/input-bad.txt && grep -q '`showcase_retention`' tmp/input-bad.txt || fail "the refusal does not list the inputs:\n$(cat tmp/input-bad.txt)"

step "delegation: an entry of each list, their interfaces out, and a workload estate written from the folders it takes (init --from)"
python3 - yaml/showcase.satz tmp/with-project.satz <<'PY2'
import sys
s = open(sys.argv[1], encoding="utf-8").read()
s = s.replace("params {\n", 'params {\n  delegations = [{ name = "payments" infrastructure_project_id = "da1b2-payments" estate_account_user_group = "payments-owners@example.com" }]\n  delegated_projects = [{ name = "payments" delegation = "payments" }]\n', 1)
s += '\nuse "presets/delegation.satz"\nuse "presets/delegated-projects.satz"\n\n// the estate adds to the interface the pack writes\ninterface "payments" {\n  use interface "audit"\n}\n'
open(sys.argv[2], "w", encoding="utf-8").write(s)
PY2
# the report satz-studio reads: every export with its interface, and every interface
"$satz" --config . interfaces "$PWD/tmp/with-project.satz" --format json --out tmp/interfaces.json >/dev/null 2>&1 || fail "satz interfaces failed"
python3 - tmp/interfaces.json <<'PY' || fail "the interfaces report is not what the estate declares:\n$(cat tmp/interfaces.json)"
import json, sys
r = json.load(open(sys.argv[1]))
names = {(e.get("interface"), e["name"]): e for e in r["exports"]}
assert names[("payments", "project_id")]["attach"] == ["google_project_iam_member"], names[("payments", "project_id")]
assert names[("payments", "project_number")]["how"] == "lookup"
assert names[(None, "folders")]["how"] == "map"
assert {i["name"] for i in r["interfaces"]} >= {"audit", "archive", "payments", "delegation-payments"}, r["interfaces"]
assert [i for i in r["interfaces"] if i["name"] == "audit"][0]["common"]
q = [x for x in r["list_params"] if x["param"] == "event_topics"]
assert q and q[0]["key"] == "name" and q[0]["fields"] == ["name", "code", "retention", "subscription", "dead_letter"] and q[0]["field_defaults"] == {"dead_letter": "name"} and q[0]["generated"] == {"code": "t{random4}"} and q[0]["entries"] == 2, r["list_params"]
PY
# a project's request file, checked offline against the estate's lists
"$satz" --config . check-request "$root/tests/smoke/requests/ok.satz" "$PWD/tmp/with-project.satz" > tmp/check-request.txt 2>&1 || fail "a fitting request file was refused:\n$(cat tmp/check-request.txt)"
"$satz" --config . check-request "$root/tests/smoke/requests/bad.satz" "$PWD/tmp/with-project.satz" > tmp/check-request-bad.txt 2>&1 && fail "a request file with an undeclared field passed"
grep -q 'has `labels`, which is no field of this list' tmp/check-request-bad.txt || fail "the refusal does not name the field:\n$(cat tmp/check-request-bad.txt)"
grep -q '## What you may request' interfaces/outgoing/common/core/README.md || fail "the interface README does not say what may be requested:\n$(cat interfaces/outgoing/common/core/README.md)"
"$satz" --config . transpile tmp/with-project.satz --output "$PWD/tmp/showcase-hcl" >/dev/null 2>tmp/with-project.err || fail "the estate with a project does not transpile:\n$(cat tmp/with-project.err)"
pi=interfaces/outgoing/payments/payments/satz/interface.satz
[ -f "$pi" ] || fail "the project's interface was not written:\n$(ls interfaces/outgoing)"
for o in project_id project_number audit_bucket_name; do
  grep -q "^output \"$o\"" "$pi" || fail "the interface lacks $o:\n$(cat $pi)"
done
di=interfaces/outgoing/delegation-payments/delegation-payments/satz/interface.satz
for o in infrastructure_project_id estate_account state_bucket; do
  grep -q "^output \"$o\"" "$di" || fail "the delegation's interface lacks $o:\n$(cat $di)"
done
[ -d interfaces/outgoing/common/payments ] && fail "the interface an each writes reached the library"
for t in orders billing; do
  grep -q '^output "topic"' "interfaces/outgoing/$t-events/$t-events/satz/interface.satz" || fail "the showcase's each wrote no interface $t-events:\n$(ls interfaces/outgoing)"
done
grep -q 'resource "google_project" "payments"' tmp/showcase-hcl/main.tf || fail "the project is not written"
out="$PWD/interfaces/outgoing"
rm -rf tmp/payments && mkdir -p tmp/payments && seed_schemas tmp/payments
# a delegated project's folder alone carries no estate account: refused, and the refused run
# writes nothing, so the corrected run below succeeds in the same folder without --force
before=$(cd tmp/payments && find . | sort)
(cd tmp/payments && "$satz" init --from "$out/payments" > ../init-alone.txt 2>&1) && fail "init wrote an estate from a folder that carries no account"
grep -q "none of the folders is a delegation's own" tmp/init-alone.txt || fail "the refusal does not say which folder is missing:\n$(cat tmp/init-alone.txt)"
[ "$(cd tmp/payments && find . | sort)" = "$before" ] || fail "the refused init --from wrote into the folder:\n$(cd tmp/payments && find . | sort)"
(cd tmp/payments && "$satz" init --from "$out/delegation-payments" "$out/payments" > ../init-project.txt 2>&1) || fail "init could not write the workload estate:\n$(cat tmp/init-project.txt)"
for f in delegation-payments payments; do
  [ -f "tmp/payments/interfaces/incoming/$f/$f/satz/interface.satz" ] && [ -f "tmp/payments/interfaces/incoming/$f/core/satz/interface.satz" ] || fail "init did not take the folder $f whole into interfaces/incoming/:\n$(find tmp/payments/interfaces 2>/dev/null)"
  grep -q "^use \"interfaces/incoming/$f/$f/satz/interface.satz\"" tmp/payments/satz/payments.satz || fail "the estate does not use the interface $f:\n$(cat tmp/payments/satz/payments.satz)"
done
grep -q 'prefix = "payments/state"' tmp/payments/satz/payments.satz || fail "the estate's state does not stand under its own name in the delegation's bucket"
# taken again from where it already stands: nothing is copied, the estate is refused without --force
(cd tmp/payments && "$satz" init --from interfaces/incoming/delegation-payments interfaces/incoming/payments > ../init-again.txt 2>&1) && fail "init rewrote an estate that exists"
grep -q 'exists — `--force` rewrites it' tmp/init-again.txt && ! grep -q '^Took ' tmp/init-again.txt || fail "a folder already in interfaces/incoming/ was copied, or the refusal is another:\n$(cat tmp/init-again.txt)"
"$satz" fmt --check tmp/payments/satz/payments.satz || fail "the estate init wrote is not in the canonical layout"
grep -q 'deployment_mode    = "cloud"' tmp/payments/satz/payments.satz || fail "the workload estate does not run in cloud mode:\n$(cat tmp/payments/satz/payments.satz)"
"$satz" --config tmp/payments/config.toml transpile payments.satz > tmp/project-transpile.txt 2>&1 || fail "the workload estate does not transpile:\n$(cat tmp/project-transpile.txt)"
grep -q 'impersonate_service_account = "svc-estate@da1b2-payments.iam.gserviceaccount.com"' tmp/payments/hcl/providers.tf || fail "the workload estate does not run as its delegation's account:\n$(cat tmp/payments/hcl/providers.tf)"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/payments/hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the workload estate's HCL code does not validate"
fi

step "named reads: one workload estate over two delegated projects, each read by the name of its interface folder"
python3 - tmp/with-project.satz tmp/with-two.satz <<'PY2'
import sys
s = open(sys.argv[1], encoding="utf-8").read()
o = 'delegated_projects = [{ name = "payments" delegation = "payments" }]'
assert o in s
open(sys.argv[2], "w", encoding="utf-8").write(s.replace(o, 'delegated_projects = [{ name = "payments" delegation = "payments" }, { name = "ledger" delegation = "payments" }]'))
PY2
"$satz" --config . transpile tmp/with-two.satz --output "$PWD/tmp/showcase-hcl" >/dev/null 2>tmp/with-two.err || fail "the estate with two delegated projects does not transpile:\n$(cat tmp/with-two.err)"
rm -rf tmp/two && mkdir -p tmp/two && seed_schemas tmp/two
(cd tmp/two && "$satz" init --from "$out/delegation-payments" "$out/payments" "$out/ledger" > ../init-two.txt 2>&1) || fail "init refused an estate over two delegated projects:\n$(cat tmp/init-two.txt)"
two=tmp/two/satz/payments.satz
grep -q '^//   in the project `ledger`:  project = "${{interface.ledger.project_id}}"$' "$two" && grep -q '^//   in the project `payments`:  project = "${{interface.payments.project_id}}"$' "$two" && ! grep -q 'infra_project_id\|infra_folder' "$two" || fail "the estate does not say how each project is read:\n$(cat $two)"
cat >> "$two" <<'SATZ'

google_project_service "payments_storage" {
  project = "${{interface.payments.project_id}}"
  service = "storage.googleapis.com"
}

google_project_service "ledger_storage" {
  project = "${{interface.ledger.project_id}}"
  service = "storage.googleapis.com"
}

export "ledger_project" = "${{interface.ledger.project_id}}" description "The ledger's project, passed on"
SATZ
# a param that reads a value the organization's estate looks up: no literal before the plan
python3 - "$two" <<'PY'
import sys
p = sys.argv[1]
s = open(p, encoding="utf-8").read()
o = '  infra_project_name = "${{interface.delegation-payments.infrastructure_project_id}}"\n'
assert o in s, s
open(p, "w", encoding="utf-8").write(s.replace(o, o + '  ledger_project_number = "${{interface.ledger.project_number}}"\n'))
PY
"$satz" --config tmp/two/config.toml transpile payments.satz > tmp/two-transpile.txt 2>&1 || fail "the estate over two projects does not transpile:\n$(cat tmp/two-transpile.txt)"
grep -q 'local.interface.payments__project_id' tmp/two/hcl/main.tf && grep -q 'local.interface.ledger__project_id' tmp/two/hcl/main.tf || fail "the two projects are not read by their folder's name:\n$(cat tmp/two/hcl/main.tf)"
grep -q 'ledger__project_id *= *"corp-ledger-001"' tmp/two/hcl/interface.tf || fail "interface.tf does not hold the ledger's project:\n$(cat tmp/two/hcl/interface.tf)"
grep -q '"corp-ledger-001"' tmp/two/interfaces/outgoing/common/core/satz/interface.satz || fail "the value read was not passed on:\n$(find tmp/two/interfaces/outgoing -name interface.satz | head)"
grep -q '^infra-project-name = "da1b2-payments"$' tmp/two/hcl/terraform.tfvars || fail "terraform.tfvars does not bind the read param to the export's value:\n$(cat tmp/two/hcl/terraform.tfvars)"
grep -q 'interface\.' tmp/two/hcl/terraform.tfvars && fail "terraform.tfvars holds a read as text:\n$(cat tmp/two/hcl/terraform.tfvars)"
grep -q 'ledger-project-number' tmp/two/hcl/terraform.tfvars tmp/two/hcl/variables.tf && fail "a param that reads a looked-up value is written:\n$(cat tmp/two/hcl/terraform.tfvars)"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/two/hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the estate over two projects does not validate"
fi
# by its bare name the project is two different ones
sed -i.bak 's/project = "${{interface.ledger.project_id}}"/project = "${{interface.project_id}}"/' "$two"
"$satz" --config tmp/two/config.toml transpile payments.satz --check > tmp/two-bare.txt 2>&1 && fail "a bare read of a value two folders carry differently transpiled"
grep -q 'they differ' tmp/two-bare.txt && grep -q 'interface.ledger.project_id' tmp/two-bare.txt || fail "the refusal does not name the two reads:\n$(cat tmp/two-bare.txt)"

# an estate that exports nothing keeps neither file from an earlier run
cp yaml/showcase.satz tmp/no-exports.satz
python3 - tmp/no-exports.satz <<'PY'
import re, sys
p = sys.argv[1]
s = open(p, encoding="utf-8").read()
s = re.sub(r'(?ms)^interface "[^"]*"( common)? \{.*?^\}\n', "", s)
s = re.sub(r'(?ms)^each [^\n]*\{\n.*?^\}\n', "", s)
s = re.sub(r'(?m)^export .*\n', "", s)
# the named uses' pack exports `bucket`: the uses go, and their bindings with them
s, uses = re.subn(r'(?m)^use "showcase-bucket\.satz" named .*\n', "", s)
s = re.sub(r'(?m)^  (reports|scratch)\.\S+ *=.*\n', "", s)
assert uses == 2, uses
open(p, "w", encoding="utf-8").write(s)
PY
"$satz" --config . transpile tmp/no-exports.satz --output "$PWD/tmp/showcase-hcl" >/dev/null 2>tmp/no-exports.err \
  || fail "the showcase without exports does not transpile:\n$(cat tmp/no-exports.err)"
[ -e tmp/showcase-hcl/outputs.tf ] && fail "outputs.tf survived a transpile of an estate that exports nothing"
[ -e interfaces ] && fail "interfaces/ survived a transpile of an estate that exports nothing"

step "check-consumer: a project's attachment at an attach point passes, one elsewhere is refused at its line"
"$satz" --config . check-consumer consumer yaml/showcase.satz > tmp/consumer.txt 2>&1 && fail "check-consumer passed an attachment onto an export that takes none:\n$(cat tmp/consumer.txt)"
grep -q 'consumer/main.tf:16' tmp/consumer.txt || fail "the refusal does not name the project's file and line:\n$(cat tmp/consumer.txt)"
grep -q 'no attach point for `google_folder_iam_member`' tmp/consumer.txt || fail "the refusal does not say why:\n$(cat tmp/consumer.txt)"
grep -q 'archive_readers' tmp/consumer.txt && fail "the attachment at an attach point was refused:\n$(cat tmp/consumer.txt)"
mkdir -p tmp/consumer-ok && sed '/^# refused/,$d' consumer/main.tf > tmp/consumer-ok/main.tf
"$satz" --config . check-consumer tmp/consumer-ok yaml/showcase.satz > tmp/consumer-ok.txt 2>&1 || fail "check-consumer refused a project that attaches only at attach points:\n$(cat tmp/consumer-ok.txt)"

step "interface notice: bucket, topic, grant, notification, and the object that holds the interface"
cp yaml/smoke.satz tmp/notice.satz
cat >> tmp/notice.satz <<'SATZ'
use "presets/interface-notice.satz"
SATZ
"$satz" --config . transpile tmp/notice.satz --output "$PWD/tmp/notice-hcl" > tmp/notice.txt 2>&1 || fail "the interface notice pack does not transpile:\n$(cat tmp/notice.txt)"
grep -q 'resource "google_storage_notification" "interface_notice"' tmp/notice-hcl/main.tf || fail "no storage notification"
grep -q 'topic = "${google_pubsub_topic_iam_member.interface_notice_publisher.topic}"' tmp/notice-hcl/main.tf || fail "the notification does not wait for the grant:\n$(grep -A6 'google_storage_notification' tmp/notice-hcl/main.tf)"
grep -q 'content = "${jsonencode(local.satz_interface)}"' tmp/notice-hcl/main.tf || fail "the object does not carry the interface"
grep -q 'value *= "projects/corp-infra-001/topics/corp-satz-interface"' interfaces/outgoing/common/core/hcl/outputs.tf || fail "the topic is not a static export:\n$(cat interfaces/outgoing/common/core/hcl/outputs.tf)"
grep -q 'google_pubsub_subscription' interfaces/outgoing/common/core/README.md || fail "the README does not show the subscription to write"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/notice-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the interface notice does not validate"
fi

step "run-actions: declared, resolved, and never run without being asked"
# Plan mode is the default and must spawn nothing. The fixture script would print
# a line of its own if it ran, so its absence is the assertion.
"$satz" --config . run-actions showcase.satz > tmp/actions-plan.txt 2>&1 \
  || fail "run-actions (plan) failed"
grep -q '3 action(s) declared' tmp/actions-plan.txt || fail "every action should be collected"
grep -q 'optional-step' tmp/actions-plan.txt && fail "a \`when\`=false pack contributed an action"
grep -q 'from a pack' tmp/actions-plan.txt || fail "the pack-declared action is not reported as coming from a pack"
grep -q 'scripts/showcase-action.sh --organization 123456789012' tmp/actions-plan.txt \
  || fail "the estate's param did not reach the resolved command line"
# The extension decides the launcher: a .py action is spawned through uv, and the
# printed line is the one that runs.
grep -q 'uv run --script scripts/showcase-action.py --organization 123456789012' tmp/actions-plan.txt \
  || fail "a .py action is not shown as \`uv run --script\`"
grep -q -- '--apply' tmp/actions-plan.txt || fail "the --execute form should be shown in the plan"
grep -q 'showcase-action: ' tmp/actions-plan.txt && fail "plan mode spawned the script"
grep -q 'nothing was run' tmp/actions-plan.txt || fail "plan mode did not say it ran nothing"

# --check passes `args` only; --execute appends `execute_args`. The fixture prints
# WRITE MODE only when it sees --apply, so the two runs are told apart by effect.
"$satz" --config . run-actions showcase.satz --check > tmp/actions-check.txt 2>&1 \
  || fail "run-actions --check failed"
grep -q 'showcase-action: name=showcase-step phase=after-apply mode=check' tmp/actions-check.txt \
  || fail "the action did not run, or did not receive its environment"
grep -q 'WRITE MODE' tmp/actions-check.txt && fail "--check must not pass execute_args"
grep -q 'customer_domain=not-exported' tmp/actions-check.txt \
  || fail "a param the estate did not put in args reached the script's environment"
# The Python action ran through uv, in the same directory, with the same environment
# and the same --check contract. Its file carries no executable bit: uv reads it.
grep -q 'showcase-python: name=showcase-python-step phase=after-apply mode=check' tmp/actions-check.txt \
  || fail "the .py action did not run through uv, or did not receive its environment"
grep -q 'showcase-python: DRY RUN' tmp/actions-check.txt || fail "--check must not pass execute_args to a .py action"
[ -x scripts/showcase-action.py ] \
  && fail "the .py fixture is executable — a Python action runs without the bit, and this proves it"

"$satz" --config . run-actions showcase.satz --execute > tmp/actions-exec.txt 2>&1 \
  || fail "run-actions --execute failed"
grep -q 'showcase-action: WRITE MODE' tmp/actions-exec.txt || fail "--execute did not append execute_args"
grep -q 'showcase-python: WRITE MODE' tmp/actions-exec.txt \
  || fail "--execute did not append execute_args to the .py action"

# The switches.
"$satz" --config . run-actions showcase.satz --execute --no-actions > tmp/actions-off.txt 2>&1 \
  || fail "run-actions --no-actions failed"
grep -q 'showcase-action: ' tmp/actions-off.txt && fail "--no-actions still executed something"
grep -q 'nothing was run: --no-actions' tmp/actions-off.txt || fail "--no-actions did not report itself"

"$satz" --config . run-actions showcase.satz --no-pack-actions > tmp/actions-nopack.txt 2>&1 \
  || fail "run-actions --no-pack-actions failed"
grep -q '1 pack-declared action(s) skipped' tmp/actions-nopack.txt || fail "--no-pack-actions skipped nothing"

"$satz" --config . run-actions showcase.satz --only nope > tmp/actions-only.txt 2>&1 \
  && fail "--only with an unknown name should fail"
grep -q 'no action by that name' tmp/actions-only.txt || fail "--only did not name the mistake"

step "questions: what the estate can be asked, and what the answers cost"
"$satz" --config . questions showcase.satz --format text --out tmp/questions.txt 2>/dev/null || fail "satz questions failed"
grep -q 'customer_shortname' tmp/questions.txt || fail "the showcase's question is missing"
grep -q 'one-way' tmp/questions.txt || fail "a recreate-reversal question must be marked as a one-way door"
grep -q 'group_model' tmp/questions.txt || fail "the oneof question is missing"
"$satz" --config . questions showcase.satz --format json --out tmp/questions.json 2>/dev/null || true
python3 - <<'PYEOF' || fail "satz questions --format json did not write parseable JSON"
import json
d = json.load(open("tmp/questions.json"))
subs = {q["subject"]: q for q in d["questions"]}
assert "customer_shortname" in subs, subs.keys()
assert subs["customer_shortname"]["reversal"] == "recreate", subs["customer_shortname"]
assert d["summary"]["one_way_doors"] >= 1, d["summary"]
m = subs["group_model"]
assert m["kind"] == "oneof" and len(m["options"]) == 2, m
assert sum(1 for o in m["options"] if o["selected"]) == 1, m
assert m.get("required") is True, m
x = subs["optional_extras"]
assert x["kind"] == "oneof" and len(x["options"]) == 1 and not x.get("required"), x
t = subs["team_folder_name"]
assert t["empty"] == "no team folder" and t["state"] == "answered" and t["current"] == "", t
# ANSWERED means the estate's own params bind it — the showcase binds all five
assert all(q["state"] == "answered" for q in d["questions"]), [(q["subject"], q["state"]) for q in d["questions"]]
assert d["summary"]["complete"] is True and d["summary"]["unanswered"] == 0, d["summary"]
PYEOF
grep -q 'satz v' tmp/questions.json && fail "the version banner is on stdout"
"$satz" --config . questions showcase.satz --unanswered --format text --out tmp/questions-open.txt 2>/dev/null || fail "questions --unanswered failed"
if grep -q 'customer_shortname' tmp/questions-open.txt; then fail "an answered question must not be listed under --unanswered"; fi
"$satz" --config . questions showcase.satz --format markdown --out tmp/decisions.md 2>/dev/null || fail "questions --format markdown failed"
grep -q 'All 5 questions are answered' tmp/decisions.md || fail "the decisions sheet must say the showcase is complete"

step "interview: a skeleton, piped answers, derived defaults, the gate, and the decisions sheet"
# The third way to start an estate. `init` takes every answer as a flag; this asks.
# A SCAFFOLD-ONLY file: the scaffold and nothing else, so the questions are the estate's own
# eighteen. Piped input: accept the opening offer, type the values nobody can default,
# then Enter for each name that became an offer once its inputs landed.
rm -rf tmp/iv && mkdir -p tmp/iv
printf '%s\n' y C0example 123456789012 example.com acme Acme first.admin 012345-6789AB-CDEF01 Workloads '' '' '' '' '' '' '' '' '' '' \
  | "$satz" --config . interview "$PWD/tmp/iv/new.satz" --create > tmp/iv/run.txt 2>&1 \
  || fail "satz interview failed:\n$(cat tmp/iv/run.txt)"
grep -q 'accepted 8 default(s)' tmp/iv/run.txt || fail "a scaffold-only file offers eight defaults, not the whole library's:\n$(cat tmp/iv/run.txt)"
# answering `workload_folder_name` writes the section that declares and publishes the folder
grep -q '^export "workload_folder" = "${{google_folder.workload_folder.name}}"' tmp/iv/new.satz \
  || fail "answering the workload folder must write its export:\n$(tail -5 tmp/iv/new.satz)"
# every pack is commented out, and estate-core is the only `use` that is not
[ "$(grep -c '^use \"presets' tmp/iv/new.satz)" = 1 ] \
  || fail "a scaffold-only estate uses exactly one pack (estate-core):\n$(grep '^use \"presets' tmp/iv/new.satz)"
grep -q '^// use \"presets/estate-map.satz\"' tmp/iv/new.satz \
  || fail "the map must be written commented — it is what asks which packs the estate has"
grep -q '^// use \"presets/scc/scc-export.satz\" when use_scc_export' tmp/iv/new.satz \
  || fail "every optional pack must be written commented, under its phase"
grep -q '\[acme-infra-001\]' tmp/iv/run.txt || fail "the project id must be OFFERED once the short name is typed — before, it is not a default"
grep -q 'complete — every question is answered' tmp/iv/run.txt || fail "the interview did not end complete:\n$(cat tmp/iv/run.txt)"
grep -q 'would have named this file C0example.satz' tmp/iv/run.txt || fail "the rename hint is missing"
# `+=`: the interview keeps a formatted file formatted, so `=` is aligned across the params block
grep -qE 'customer_shortname += "acme"' tmp/iv/new.satz || fail "the answer was not written into params"
grep -qE 'security_model_s1 += true' tmp/iv/new.satz && fail "a scaffold-only file does not answer the map's choices — the map is not in it yet"
"$satz" --config . transpile "$PWD/tmp/iv/new.satz" --check > tmp/iv/check.txt 2>&1 || fail "the interviewed estate does not transpile:\n$(cat tmp/iv/check.txt)"
"$satz" fmt --check "$PWD/tmp/iv/new.satz" || fail "the interview left the skeleton unformatted — an edit keeps a formatted file formatted"
# THE GATE. An estate with an open question is refused by apply and by bootstrap;
# a dry run warns — looking is how you find out.
"$satz" --config . interview "$PWD/tmp/iv/open.satz" --create < /dev/null > /dev/null 2>&1 || fail "--create with no input must still write the skeleton"
"$satz" fmt --check "$PWD/tmp/iv/open.satz" || fail "the skeleton is not in the canonical layout"
if "$satz" --config . transpile "$PWD/tmp/iv/open.satz" --apply --output "$PWD/tmp/iv/open-hcl" > tmp/iv/apply.txt 2>&1; then
  fail "apply on an unanswered estate was not refused"
fi
grep -q 'apply refused: 18 question(s) unanswered' tmp/iv/apply.txt || fail "the refusal must count the open questions:\n$(cat tmp/iv/apply.txt)"
grep -q 'customer_id (needs a value)' tmp/iv/apply.txt || fail "the refusal must say which need a typed value"
# the same estate, written without --apply and checked: the open questions the transpile
# reads refuse both, one error each at its question, and no HCL code reaches the disk (ADR 0114)
if "$satz" --config . transpile "$PWD/tmp/iv/open.satz" --output "$PWD/tmp/iv/open-hcl" > tmp/iv/write.txt 2>&1; then
  fail "an estate with open questions the transpile reads was written"
fi
grep -q 'presets/estate-core.satz:[0-9]* *customer_organization_id' tmp/iv/write.txt && grep -q 'question `customer_organization_id` is not answered: "The organization id' tmp/iv/write.txt \
  || fail "the refusal must name the open question at its line:\n$(cat tmp/iv/write.txt)"
grep -q 'satz interview .*open.satz` asks it' tmp/iv/write.txt || fail "the refusal must name the interview"
[ ! -e tmp/iv/open-hcl/main.tf ] || fail "main.tf was written although the transpile refused"
"$satz" --config . transpile "$PWD/tmp/iv/open.satz" --check > tmp/iv/open-check.txt 2>&1 && fail "--check judged an estate with open questions it reads clean"
grep -q 'question `customer_shortname` is not answered' tmp/iv/open-check.txt || fail "--check must name each open question it reads:\n$(cat tmp/iv/open-check.txt)"
# the check of an edit leaves the questions to the interview: it judges the edit alone
"$satz" --config . transpile "$PWD/tmp/iv/open.satz" --check --leave-questions-open > tmp/iv/open-left.txt 2>&1 \
  || fail "--check --leave-questions-open refused the open questions:\n$(cat tmp/iv/open-left.txt)"
"$satz" --config . transpile "$PWD/tmp/iv/open.satz" --leave-questions-open > tmp/iv/open-left-write.txt 2>&1 \
  && fail "--leave-questions-open was taken without --check: a transpile that writes the HCL code refuses open questions"
if GOOGLE_APPLICATION_CREDENTIALS=/nonexistent "$satz" --config . bootstrap "$PWD/tmp/iv/open.satz" > tmp/iv/boot.txt 2>&1; then
  fail "bootstrap on an unanswered estate was not refused"
fi
grep -q 'bootstrap refused' tmp/iv/boot.txt || fail "bootstrap must refuse before it does anything else:\n$(cat tmp/iv/boot.txt)"
sed '/default_zone/d' tmp/iv/new.satz > tmp/iv/almost.satz
GOOGLE_APPLICATION_CREDENTIALS=/nonexistent "$satz" --config . bootstrap "$PWD/tmp/iv/almost.satz" --dry-run > tmp/iv/dry.txt 2>&1 \
  || fail "bootstrap --dry-run must warn, not refuse:\n$(cat tmp/iv/dry.txt)"
grep -q 'warning: bootstrap refused: 1 question(s) unanswered — default_zone' tmp/iv/dry.txt || fail "the dry run must warn naming the open question:\n$(cat tmp/iv/dry.txt)"
"$satz" --config . questions "$PWD/tmp/iv/almost.satz" --format markdown --out tmp/iv/decisions.md 2>/dev/null || fail "decisions sheet failed"
grep -q '1 of 18 questions are still open' tmp/iv/decisions.md || fail "the sheet must count what is open:\n$(cat tmp/iv/decisions.md)"
# the workbook a customer fills in and sends back
"$satz" --config . questions "$PWD/tmp/iv/almost.satz" --format xlsx --out "$PWD/tmp/iv/decisions.xlsx" > /dev/null 2>tmp/iv/xlsx.txt \
  || fail "the catalog workbook was not written:\n$(cat tmp/iv/xlsx.txt)"
[ -s tmp/iv/decisions.xlsx ] || fail "the catalog workbook is empty"

# the exclusive choice is checked BEFORE the fold reaches a shared address
sed 's/group_model_split        = false/group_model_split        = true/' yaml/showcase.satz > tmp/twochoice.satz
if "$satz" --config . transpile tmp/twochoice.satz --check >tmp/twochoice.txt 2>&1; then
  fail "two branches of a oneof were both accepted"
fi
grep -q 'group_model_flat and group_model_split are both true' tmp/twochoice.txt \
  || fail "the oneof refusal does not name both branches:\n$(cat tmp/twochoice.txt)"

# a used file is judged by where its `use` stands: a pack that declares its own types, used
# in the folder map, built into folders named after those types
{ cat yaml/smoke.satz; printf 'google_folder {\n  use "presets/cis/cmek.satz"\n}\n'; } > tmp/misplaced.satz
if "$satz" --config . transpile tmp/misplaced.satz --check >tmp/misplaced.txt 2>&1; then
  fail "a pack that declares its own types was accepted inside google_folder { … }"
fi
grep -q 'presets/cis/cmek.satz:[0-9]* does not belong there' tmp/misplaced.txt \
  || fail "the refusal does not name the entry in the used file:\n$(cat tmp/misplaced.txt)"

step "require cis-gcp-4.0 (goal view, offline): text, and json where the file carries the answer and the console nothing"
# `require` exits non-zero when a technical control is unmet, and the smoke estate
# leaves controls unmet, so the step asserts on the verdict, not the exit code.
"$satz" --config . require cis-gcp-4.0 smoke.satz --format text --out tmp/require.txt 2>/dev/null || true
grep -q 'satisfied' tmp/require.txt || fail "require printed no verdict line:\n$(cat tmp/require.txt)"
# The artifact is the file `--out` names, and stdout stays EMPTY so
# `--out /dev/stdout | jq` is a clean pipe; the wrote line and the banner are stderr.
"$satz" --config . require cis-gcp-4.0 smoke.satz --format json --out tmp/require.json > tmp/require-stdout.txt 2>tmp/require-stderr.txt || true
[ -s tmp/require-stdout.txt ] && fail "require printed to stdout: $(cat tmp/require-stdout.txt)"
grep -q "wrote tmp/require.json" tmp/require-stderr.txt || fail "the command did not say where it put the report:\n$(cat tmp/require-stderr.txt)"
# `--out -` is stdout on every platform: the report alone, the rest on stderr
"$satz" --config . require cis-gcp-4.0 smoke.satz --format json --out - > tmp/require-dash.json 2>tmp/require-dash-stderr.txt || true
cmp -s tmp/require.json tmp/require-dash.json || fail "--out - did not write the same report to stdout"
grep -q "wrote stdout" tmp/require-dash-stderr.txt || fail "--out - does not say it wrote stdout:\n$(cat tmp/require-dash-stderr.txt)"
[ -e ./- ] && fail "--out - wrote a file named -"
python3 - <<'PY' || fail "require --format json did not write parseable JSON"
import json, sys
d = json.load(open("tmp/require.json"))
assert d["catalog"] == "cis-gcp" and d["version"] == "4.0", d.get("catalog")
assert len(d["controls"]) > 20, len(d["controls"])
s = d["summary"]
# 14 unmet: 2.12 DNS logging and 2.13 CAI, which no pack covers, plus the twelve
# controls the CIS extension fragments cover and this estate does not turn on
assert s["unmet"] == 14, s
assert s["satisfied"] == 18, s
# every row carries a verdict from the closed set
verdicts = {c["verdict"] for c in d["controls"]}
assert verdicts <= {"satisfied","partial","broken","deviation","unmet","organizational","inherited"}, verdicts
PY
grep -q 'satz v' tmp/require.json && fail "the version banner reached the report file"
grep -q 'wrote ' tmp/require.json && fail "a progress line reached the report file"

step "require cis-gcp-5.0: the same pack answers both benchmark versions"
"$satz" --config . require cis-gcp-5.0 smoke.satz --format text --out tmp/require-50.txt 2>/dev/null || true
grep -q 'satisfied' tmp/require-50.txt || fail "require printed no verdict line:\n$(cat tmp/require-50.txt)"
grep -q '0 broken claim' tmp/require-50.txt || fail "a 5.0 claim names a witness the estate does not write:\n$(grep -i broken tmp/require-50.txt)"
# CIS 5.0 §2.14 is the one control whose witness is the SCAFFOLD's, not a pack's: the
# infrastructure project enables the Cloud Asset API, so the estate satisfies it. The
# address is derived from the `infra` project label, which is the same contract
# `bootstrap` imports by, so this fails the moment either half moves.
grep -q '✓ 2.14' tmp/require-50.txt \
  || fail "5.0 2.14 does not resolve — the scaffold's Cloud Asset service or the infra label moved:\n$(grep '2.14' tmp/require-50.txt)"
grep -q 'google_project_service.infra_cloudasset_googleapis_com' tmp/require-50.txt \
  || fail "2.14 resolved against something other than the scaffold's own service"
# the renumbered controls resolve against the SAME resources as their 4.0 twins
grep -qE '✓ 1.5 .*iam_managed_disableServiceAccountKeyCreation' tmp/require-50.txt || fail "4.0 1.4 -> 5.0 1.5 did not carry over:\n$(grep ' 1.5 ' tmp/require-50.txt)"
grep -qE '✓ 1.6 .*preventPrivilegedBasicRoles' tmp/require-50.txt || fail "4.0 1.5 -> 5.0 1.6 did not carry over"
grep -qE '✓ 3.10 .*compute_requireVpcFlowLogs' tmp/require-50.txt || fail "4.0 3.8 -> 5.0 3.10 did not carry over"
# 1.2 keeps the 4.0 claim's duties, so it is partial rather than satisfied — the
# point is that it resolves at all, against the same policy
grep -qE '◐ 1.2 .*legacy-superseded' tmp/require-50.txt || fail "4.0 1.1 -> 5.0 1.2 did not carry over with its duties"
# 1.1.4 asks whether the organization constrains its projects centrally: the whole baseline is the witness
grep -qE '◐ 1.1.4 .*review-baseline' tmp/require-50.txt || fail "the 5.0 §1.1.4 baseline claim is missing:\n$(grep '1.1.4' tmp/require-50.txt)"

step "CIS extensions: opt-in coverage, off by default and on when asked"
# off by default: the baseline must not enforce any of them
grep -q 'compute.requireShieldedVm' hcl/main.tf && fail "an opt-in extension leaked into the baseline"
grep -q 'gcp.restrictNonCmekServices' hcl/main.tf && fail "an opt-in extension leaked into the baseline"
# and on when the estate asks. The three constraint SHAPES differ, and a wrong
# body is a policy that either does nothing or refuses everything — so assert
# each one, not just that something was written.
sed -e 's/^params {/params {\n  cis_require_shielded_vm = true\n  cis_cmek_required = true\n  cis_api_key_services = true\n  allowed_api_key_services = ["storage.googleapis.com"]/' yaml/smoke.satz > tmp/ext.satz
cat >> tmp/ext.satz <<'SATZ'
use "presets/cis/shielded-vm.satz" when cis_require_shielded_vm
use "presets/cis/cmek.satz" when cis_cmek_required
use "presets/cis/api-key-services.satz" when cis_api_key_services
SATZ
"$satz" --config . transpile tmp/ext.satz --output "$PWD/tmp/ext-hcl" > tmp/ext.txt 2>&1 || fail "the extensions do not transpile:\n$(cat tmp/ext.txt)"
grep -q 'name = "organizations/123456789012/policies/compute.requireShieldedVm"' tmp/ext-hcl/main.tf || fail "the plain boolean constraint is missing"
grep -q 'parameters = "{\\"allowedServices\\":\[\\"storage.googleapis.com\\"\]}"' tmp/ext-hcl/main.tf || fail "the parameterized constraint did not JSON-encode its parameters:\n$(grep -A3 disableServiceAccountApiKey tmp/ext-hcl/main.tf)"
grep -q 'denied_values' tmp/ext-hcl/main.tf || fail "the CMEK list constraint lost its values"
"$satz" --config . require cis-gcp-4.0 tmp/ext.satz --format text --out tmp/ext-require.txt 2>/dev/null || true
grep -q '0 broken claim' tmp/ext-require.txt || fail "an extension claims a witness it does not write:\n$(grep -i broken tmp/ext-require.txt)"
grep -qE '✓ 4.8 ' tmp/ext-require.txt || fail "4.8 did not become satisfied with its fragment on"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/ext-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the extensions do not validate"
fi

step "organization firewall: the admin ports are closed to the internet and open to the inside"
grep -q 'cis_block_internet_ssh_rdp = true' ../../presets/cis/CIS-GCP-Foundation-4.0.satz \
  || fail "cis_block_internet_ssh_rdp does not default to true"
cp yaml/smoke.satz tmp/fw.satz
cat >> tmp/fw.satz <<'SATZ'
use "presets/cis/internet-ssh-rdp.satz" when cis_block_internet_ssh_rdp
SATZ
"$satz" --config . transpile tmp/fw.satz --output "$PWD/tmp/fw-hcl" > tmp/fw.txt 2>&1 || fail "the admin-port pack does not transpile:\n$(cat tmp/fw.txt)"
grep -q 'resource "google_compute_firewall_policy" "cis_admin_ports"' tmp/fw-hcl/main.tf || fail "no firewall policy"
grep -q 'resource "google_compute_firewall_policy_association" "cis_admin_ports"' tmp/fw-hcl/main.tf \
  || fail "the policy is not attached — a policy that is not associated enforces nothing"
# four rules: a pass and a deny per address family, passes first
for r in cis_admin_ports_listed cis_admin_ports_listed_ipv6 cis_admin_ports_internet_ipv4 cis_admin_ports_internet_ipv6; do
  grep -q "resource \"google_compute_firewall_policy_rule\" \"$r\"" tmp/fw-hcl/main.tf || fail "rule $r is missing"
done
# the private ranges pass, or SSH between two instances in one subnet dies
grep -q '"10.0.0.0/8"' tmp/fw-hcl/main.tf || fail "the private ranges are not passed: internal SSH would be denied by the 0.0.0.0/0 rule"
grep -q '"35.235.240.0/20"' tmp/fw-hcl/main.tf || fail "IAP's range is not passed"
grep -q '"2600:2d00:1:7::/64"' tmp/fw-hcl/main.tf || fail "IAP's IPv6 range is not passed"
# the control is not TCP-only: SSH is also SCTP 22, RDP is also UDP 3389
grep -q 'ip_protocol = "sctp"' tmp/fw-hcl/main.tf || fail "SCTP 22 is not denied, so the SSH control is half-enforced"
grep -q 'ip_protocol = "udp"' tmp/fw-hcl/main.tf || fail "UDP 3389 is not denied, so the RDP control is half-enforced"
# Google forbids logging on goto_next, so exactly the two denies log
[ "$(grep -c 'enable_logging = true' tmp/fw-hcl/main.tf)" = 2 ] \
  || fail "expected logging on the two deny rules only — Google refuses it on goto_next:\n$(grep -c 'enable_logging' tmp/fw-hcl/main.tf)"
"$satz" --config . require cis-gcp-4.0 tmp/fw.satz --format text --out tmp/fwreq.txt 2>/dev/null || true
grep -q '0 broken claim' tmp/fwreq.txt || fail "the 3.6/3.7 claims name a witness the estate does not write:\n$(grep -i broken tmp/fwreq.txt)"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/fw-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the admin-port policy does not validate"
fi

step "dns logging: the one extension that is on by default, and what it claims"
# The baseline already enforces flow logs (compute.requireVpcFlowLogs, claimed for
# 4.0 3.8 / 5.0 3.10), so the smoke estate carries it without asking for anything.
grep -q 'name = "organizations/123456789012/policies/compute.requireVpcFlowLogs"' hcl/main.tf || fail "the baseline lost its flow-log constraint"
# The flag defaults TRUE — the only extension that does — but a flag alone writes
# nothing: the estate carries the `use … when` line (ADR 0007), and the skeleton writes it.
grep -q 'cis_dns_logging            = true' ../../presets/cis/CIS-GCP-Foundation-4.0.satz \
  || fail "cis_dns_logging does not default to true"
cp yaml/smoke.satz tmp/dns.satz
cat >> tmp/dns.satz <<'SATZ'
use "presets/cis/dns-logging.satz" when cis_dns_logging
SATZ
"$satz" --config . transpile tmp/dns.satz --output "$PWD/tmp/dns-hcl" > tmp/dns.txt 2>&1 || fail "the dns-logging fragment does not transpile:\n$(cat tmp/dns.txt)"
# a CUSTOM constraint, because Google publishes no predefined one for DNS logging
grep -q 'resource "google_org_policy_custom_constraint" "cis_dns_logging"' tmp/dns-hcl/main.tf \
  || fail "the DNS custom constraint is missing"
grep -q 'condition = "resource.enableLogging == true"' tmp/dns-hcl/main.tf \
  || fail "the DNS constraint's condition is not the one measured against the live API"
grep -q '"dns.googleapis.com/Policy"' tmp/dns-hcl/main.tf || fail "the DNS constraint names the wrong resource type"
# it CONTRIBUTES, never implements: no organization policy can require that a network HAS a policy
grep -q 'contributes' ../../presets/cis/dns-logging.satz || fail "the DNS claim must not be an implements"
"$satz" --config . require cis-gcp-5.0 tmp/dns.satz --format text --out tmp/dnsreq.txt 2>/dev/null || true
grep -q '0 broken claim' tmp/dnsreq.txt || fail "the DNS claim names a witness the estate does not write:\n$(grep -i broken tmp/dnsreq.txt)"

step "sentinel: federation without a key, and an audit path whose every grant is there"
sed -e 's/^params {/params {\n  sentinel_project_id = infra_project_name\n  sentinel_workload_pool_id = "22222222222222222222222222222222"\n  sentinel_project_number = "123456789012"/' yaml/smoke.satz > tmp/sent.satz
cat >> tmp/sent.satz <<'SATZ'
use "presets/integrations/microsoft-sentinel.satz"
use "presets/integrations/microsoft-sentinel-auditlogs.satz"
SATZ
"$satz" --config . transpile tmp/sent.satz --output "$PWD/tmp/sent-hcl" > tmp/sent.txt 2>&1 || fail "the sentinel packs do not transpile:\n$(cat tmp/sent.txt)"
# the audience is api://<application id>, which is the form Microsoft's own script writes
grep -q '"api://2041288c-b303-4ca0-9076-9612db3beeb2"' tmp/sent-hcl/main.tf \
  || fail "the provider does not carry Sentinel's audience in the api:// form:\n$(grep -A6 sentinel_identity_provider tmp/sent-hcl/main.tf | head -10)"
grep -q 'issuer_uri = "https://sts.windows.net/33e01921-4d64-4f8c-a055-5bdaffd5e33d"' tmp/sent-hcl/main.tf || fail "the provider does not trust Microsoft's commercial tenant"
# the principal set carries the project NUMBER: a pool id alone grants nothing
grep -q 'principalSet://iam.googleapis.com/projects/123456789012/locations/global/workloadIdentityPools/22222222222222222222222222222222/\*' tmp/sent-hcl/main.tf \
  || fail "the workloadIdentityUser binding does not name the pool's principal set"
grep -q 'include_children = true' tmp/sent-hcl/main.tf || fail "the sink must cover every project under the organization"
# without the publisher grant the sink exists and delegates nothing
grep -q 'role = "roles/pubsub.publisher"' tmp/sent-hcl/main.tf || fail "the sink's writer identity may not publish"
grep -q 'member = "${google_logging_organization_sink.sentinel_auditlogs.writer_identity}"' tmp/sent-hcl/main.tf \
  || fail "the publisher grant does not follow the sink's own writer identity"
# and Sentinel reads ONE subscription, not every subscription in the project
grep -q 'resource "google_pubsub_subscription_iam_member" "sentinel_auditlogs_reader"' tmp/sent-hcl/main.tf || fail "the connector is granted nothing to read"
grep -q 'role = "roles/pubsub.subscriber"' tmp/sent-hcl/main.tf || fail "the connector's read grant is not the subscriber role"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/sent-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the sentinel chain does not validate"
fi

step "sentinel network streams: four sinks, four subscriptions, and no authoritative grant"
sed -e 's/^params {/params {\n  sentinel_project_id = infra_project_name\n  sentinel_workload_pool_id = "22222222222222222222222222222222"\n  sentinel_project_number = "123456789012"/' yaml/smoke.satz > tmp/sentnet.satz
cat >> tmp/sentnet.satz <<'SATZ'
use "presets/integrations/microsoft-sentinel.satz"
use "presets/integrations/microsoft-sentinel-network-logs.satz"
SATZ
"$satz" --config . transpile tmp/sentnet.satz --output "$PWD/tmp/sentnet-hcl" > tmp/sentnet.txt 2>&1 || fail "the sentinel network pack does not transpile:\n$(cat tmp/sentnet.txt)"
# one stream per sink, selected by its own log id — never mixed with the same service's
# audit records, which the audit fragment already carries
for f in 'log_id(\"compute.googleapis.com/vpc_flows\")' 'log_id(\"compute.googleapis.com/firewall\")' 'resource.type=\"dns_query\"' 'log_id(\"compute.googleapis.com/nat_flows\")'; do
  grep -qF "$f" tmp/sentnet-hcl/main.tf || fail "a network stream's filter is missing: $f"
done
for sink in vpc-flow firewall dns nat; do
  grep -q "\"${sink}-logs-organization-sentinel-sink\"" tmp/sentnet-hcl/main.tf || fail "no organization sink for the ${sink} stream"
done
for sub in vpcflowlogs firewalllogs DNSlogs natlogs; do
  grep -q "\"sentinel-subscription-${sub}\"" tmp/sentnet-hcl/main.tf || fail "no subscription for ${sub} — a stream sharing another's subscription splits its messages"
done
# upstream grants publisher with google_project_iam_binding, which is authoritative:
# the second stream applied would remove the first sink's grant and stop delegation
grep -q 'google_project_iam_binding' tmp/sentnet-hcl/main.tf && fail "an authoritative binding would remove another sink's publisher grant"
[ "$(grep -c 'role = "roles/pubsub.publisher"' tmp/sentnet-hcl/main.tf)" = 4 ] || fail "every sink's writer identity must be able to publish"
[ "$(grep -c 'role = "roles/pubsub.subscriber"' tmp/sentnet-hcl/main.tf)" = 4 ] || fail "the connector must be able to read every stream"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/sentnet-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the sentinel network chain does not validate"
fi

step "scc notifications: the chain is topic + grant + config, and the agent is the organization's"
sed -e 's/^params {/params {\n  scc_notification_project = infra_project_name/' yaml/smoke.satz > tmp/scc.satz
cat >> tmp/scc.satz <<'SATZ'
use "presets/scc/scc-notifications.satz"
SATZ
"$satz" --config . transpile tmp/scc.satz --output "$PWD/tmp/scc-hcl" > tmp/scc.txt 2>&1 || fail "the scc notification pack does not transpile:\n$(cat tmp/scc.txt)"
grep -q 'resource "google_pubsub_topic" "scc_findings"' tmp/scc-hcl/main.tf || fail "no topic for the findings"
grep -q 'role = "roles/securitycenter.notificationServiceAgent"' tmp/scc-hcl/main.tf || fail "the notification service agent was not granted on the topic"
# the agent is derived from the estate's own organization id — a hard-coded one
# would publish another organization's findings nowhere
# the PUBLISHER, which is not the agent SCC activation creates — measured live:
# with `security-center-api` here the config publishes nothing and says nothing
grep -q 'member = "serviceAccount:service-org-123456789012@gcp-sa-scc-notification.iam.gserviceaccount.com"' tmp/scc-hcl/main.tf || fail "the grant does not name the publishing agent with the estate's organization id:\n$(grep -A2 notificationServiceAgent tmp/scc-hcl/main.tf)"
grep -q 'resource "google_scc_v2_organization_notification_config"' tmp/scc-hcl/main.tf || fail "the v2 notification config is missing"
grep -q 'location = "global"' tmp/scc-hcl/main.tf || fail "the config must sit at the global location"
grep -q 'pubsub_topic = "${google_pubsub_topic.scc_findings.id}"' tmp/scc-hcl/main.tf || fail "the config does not point at the topic this pack creates"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/scc-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the scc notification chain does not validate"
fi

step "scc findings mail: a subscription so nothing is dropped, a mailbox, and an alert"
sed -e 's/^params {/params {\n  scc_notification_project = infra_project_name/' yaml/smoke.satz > tmp/sccm.satz
cat >> tmp/sccm.satz <<'SATZ'
use "presets/scc/scc-notifications.satz"
use "presets/scc/scc-findings-mail.satz"
SATZ
"$satz" --config . transpile tmp/sccm.satz --output "$PWD/tmp/sccm-hcl" > tmp/sccm.txt 2>&1 || fail "the scc findings-mail pack does not transpile:\n$(cat tmp/sccm.txt)"
# a topic with no subscription drops every message: that is what this pack is for
grep -q 'resource "google_pubsub_subscription" "scc_findings"' tmp/sccm-hcl/main.tf || fail "no subscription on the findings topic"
grep -q 'message_retention_duration = "604800s"' tmp/sccm-hcl/main.tf || fail "the subscription must hold a weekend's findings"
# the address is the central alert pack's, by reference — one security mailbox
grep -A6 'resource "google_monitoring_notification_channel" "scc_findings_mail"' tmp/sccm-hcl/main.tf > tmp/sccm-channel.txt || true
grep -q '"email_address" = "gcp-security@example.com"' tmp/sccm-channel.txt \
  || fail "the mailbox does not default to the address the organization's CIS alerts go to:\n$(grep -A6 'scc_findings_mail' tmp/sccm-hcl/main.tf | head -12)"
grep -q 'resource "google_monitoring_alert_policy" "scc_findings_published"' tmp/sccm-hcl/main.tf || fail "nothing fires when findings arrive"
grep -q '"${google_monitoring_notification_channel.scc_findings_mail.id}"' tmp/sccm-hcl/main.tf \
  || fail "the alert does not reach the mailbox this pack creates"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/sccm-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the scc findings mail chain does not validate"
fi

step "scc findings siem: the connector's own subscription, and the grant without which it reads nothing"
sed -e 's/^params {/params {\n  scc_notification_project = infra_project_name\n  scc_siem_subscriber = "serviceAccount:sentinel-service-account@acme-infra-001.iam.gserviceaccount.com"/' yaml/smoke.satz > tmp/sccs.satz
cat >> tmp/sccs.satz <<'SATZ'
use "presets/scc/scc-notifications.satz"
use "presets/scc/scc-findings-siem.satz"
SATZ
"$satz" --config . transpile tmp/sccs.satz --output "$PWD/tmp/sccs-hcl" > tmp/sccs.txt 2>&1 || fail "the scc findings-siem pack does not transpile:\n$(cat tmp/sccs.txt)"
grep -q 'resource "google_pubsub_subscription" "scc_findings_siem"' tmp/sccs-hcl/main.tf || fail "the connector has no subscription of its own"
# two readers on ONE subscription split the findings, so the mail pack's is not reused
grep -q 'resource "google_pubsub_subscription_iam_member" "scc_findings_siem_reader"' tmp/sccs-hcl/main.tf || fail "nothing grants the connector's identity"
grep -q 'role = "roles/pubsub.subscriber"' tmp/sccs-hcl/main.tf || fail "the connector is granted the wrong role"
grep -q 'member = "serviceAccount:sentinel-service-account@acme-infra-001.iam.gserviceaccount.com"' tmp/sccs-hcl/main.tf \
  || fail "the grant does not name the identity the estate answered with:\n$(grep -A4 scc_findings_siem_reader tmp/sccs-hcl/main.tf | head -8)"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/sccs-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the scc siem chain does not validate"
fi

step "scc export: the API comes first, the dataset keeps its contents, the agent can write"
sed -e 's/^params {/params {\n  scc_export_project = infra_project_name/' yaml/smoke.satz > tmp/scce.satz
cat >> tmp/scce.satz <<'SATZ'
use "presets/scc/scc-export.satz"
SATZ
"$satz" --config . transpile tmp/scce.satz --output "$PWD/tmp/scce-hcl" > tmp/scce.txt 2>&1 || fail "the scc export pack does not transpile:\n$(cat tmp/scce.txt)"
grep -q 'service = "bigquery.googleapis.com"' tmp/scce-hcl/main.tf || fail "the dataset's project does not get the BigQuery API"
# through the service resource, so the API is enabled before the dataset is made
grep -q 'project = "${google_project_service.scc_export_bigquery.project}"' tmp/scce-hcl/main.tf \
  || fail "the dataset does not take its project through the service, so the two race:\n$(grep -A4 google_bigquery_dataset tmp/scce-hcl/main.tf | head -8)"
grep -q 'delete_contents_on_destroy = false' tmp/scce-hcl/main.tf || fail "removing the pack must not delete the finding history"
grep -q 'member = "serviceAccount:service-org-123456789012@gcp-sa-scc-notification.iam.gserviceaccount.com"' tmp/scce-hcl/main.tf \
  || fail "the exporting agent is not granted on the dataset"
grep -q 'resource "google_scc_v2_organization_scc_big_query_export"' tmp/scce-hcl/main.tf || fail "the export itself is missing"
# pinned, because the server assigns it: without it in the config every plan wants to
# null the field and the API refuses the update
grep -q 'name = "organizations/123456789012/locations/global/bigQueryExports/satz-findings"' tmp/scce-hcl/main.tf \
  || fail "the export does not pin the name the server assigns:\n$(grep -A8 'scc_v2_organization_scc_big_query_export' tmp/scce-hcl/main.tf | head -10)"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/scce-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color >/dev/null) || fail "the scc export does not validate"
fi

step "require iso27001-2022 (cross-walk: ISO verdicts folded from the CIS ones)"
"$satz" --config . require iso27001-2022 smoke.satz --format text --out tmp/require-iso.txt 2>/dev/null || true
grep -q 'satisfied' tmp/require-iso.txt || fail "require printed no verdict line:\n$(cat tmp/require-iso.txt)"
# the fold reaches through: an ISO control with no claim of its own is satisfied
# by the CIS witnesses its evidence names
grep -qE '✓ A\.8\.3 .*google_org_policy_policy' tmp/require-iso.txt || fail "A.8.3 was not satisfied through its CIS evidence:\n$(grep 'A.8.3' tmp/require-iso.txt)"
# a duty named on the control caps it at partial even with the evidence green
grep -q '◐ A.5.3 .*role-matrix-reviewed' tmp/require-iso.txt || fail "a control duty did not cap the verdict:\n$(grep 'A.5.3' tmp/require-iso.txt)"
# 7.x is the provider's under shared responsibility, and never a gap
grep -q '◇ A.7.1 .*inherited from the provider' tmp/require-iso.txt || fail "physical controls must read as inherited"
[ "$(grep -c '◇' tmp/require-iso.txt)" = 14 ] || fail "all fourteen 7.x controls should be inherited"
[ "$(grep -cE '^  [✓◐○◇✗⚠]' tmp/require-iso.txt)" = 93 ] || fail "Annex A has 93 controls; the Statement of Applicability must list every one"

step "remediation-plan: the dossier + workbook, offline and deterministic"
rm -rf tmp/plan tmp/plan2
"$satz" --config . remediation-plan cis-gcp-4.0 smoke.satz --prowler prowler.json --out-dir tmp/plan > tmp/plan.txt 2>&1 || fail "remediation-plan failed:\n$(cat tmp/plan.txt)"
for f in dossier.json findings.csv findings.xlsx meta.json; do [ -s "tmp/plan/$f" ] || fail "remediation-plan: $f missing or empty"; done
grep -q '"declared_address": "google_storage_bucket.state"' tmp/plan/dossier.json || fail "the bucket finding was not joined to its declaring block"
grep -q '^\[Authored\] Recommended fix' <(head -1 tmp/plan/findings.csv | tr ',' '\n') || fail "the CSV lacks the [Authored] columns"
"$satz" --config . remediation-plan cis-gcp-4.0 smoke.satz --prowler prowler.json --out-dir tmp/plan2 >/dev/null 2>&1
h1=$(grep -o '"dossier_sha256": "[0-9a-f]*"' tmp/plan/meta.json); h2=$(grep -o '"dossier_sha256": "[0-9a-f]*"' tmp/plan2/meta.json)
[ "$h1" = "$h2" ] || fail "the dossier is not deterministic: $h1 vs $h2"
# The round trip: authored values, pinned to the dossier's hash, rendered beside the
# mechanical columns — and the dossier and its hash unchanged by them.
python3 - <<'PYEOF' || fail "could not write the authored fixture"
import json
meta = json.load(open("tmp/plan/meta.json"))
first = json.load(open("tmp/plan/dossier.json"))["items"][0]["id"]
json.dump({"dossier_sha256": meta["dossier_sha256"], "items": {first: {
    "recommended_fix": "Turn on public access prevention for the state bucket",
    "authored_by": "smoke", "authored_at": "2026-09-11T20:00:00Z"}}}, open("tmp/authored.json", "w"))
json.dump({"dossier_sha256": "0" * 64, "items": {}}, open("tmp/authored-stale.json", "w"))
PYEOF
"$satz" --config . remediation-plan cis-gcp-4.0 smoke.satz --prowler prowler.json --out-dir tmp/plan3 --merge tmp/authored.json > tmp/plan3.txt 2>&1 \
  || fail "remediation-plan --merge failed:\n$(cat tmp/plan3.txt)"
grep -q 'Turn on public access prevention for the state bucket' tmp/plan3/findings.csv || fail "the authored value is not in the CSV"
grep -q 'smoke,2026-09-11T20:00:00Z' tmp/plan3/findings.csv || fail "the CSV does not name who authored the value, and when"
[ -s tmp/plan3/authored.json ] || fail "--merge did not keep authored.json beside the run"
cmp -s tmp/plan/dossier.json tmp/plan3/dossier.json || fail "authoring changed dossier.json — the hash that names the run must not move"
if "$satz" --config . remediation-plan cis-gcp-4.0 smoke.satz --prowler prowler.json --out-dir tmp/plan4 --merge tmp/authored-stale.json > tmp/plan4.txt 2>&1; then
  fail "authored values written against another dossier were merged"
fi
grep -q 'the findings changed' tmp/plan4.txt || fail "the stale-hash refusal does not say why:\n$(cat tmp/plan4.txt)"

step "triage: Prowler FAILs sorted into buckets against the estate's claims"
"$satz" --config . triage cis-gcp-4.0 smoke.satz --prowler prowler.json --format markdown --out tmp/triage.md 2>tmp/triage.err || fail "triage failed:\n$(cat tmp/triage.err)"
grep -q '^## B ·' tmp/triage.md || fail "no bucket headings"
grep -q 'declared as `google_storage_bucket' tmp/triage.md || fail "the bucket finding was not matched to its declaring block:\n$(cat tmp/triage.md)"
# triage writes markdown, so it writes the same document typeset; --out may leave
# the extension off
rm -f tmp/triage.pdf
"$satz" --config . triage cis-gcp-4.0 smoke.satz --prowler prowler.json --format pdf --out tmp/triage 2>tmp/triage-pdf.err \
  || fail "triage --format pdf failed:\n$(cat tmp/triage-pdf.err)"
head -c 5 tmp/triage.pdf | grep -q '%PDF-' || fail "triage --format pdf --out tmp/triage did not write tmp/triage.pdf"
# --fix turns the buckets into the estate edit they imply, inside the report
"$satz" --config . triage cis-gcp-4.0 smoke.satz --prowler prowler.json --fix --format markdown --out tmp/triage-fix.md 2>/dev/null \
  || fail "triage --fix failed:\n$(cat tmp/triage-fix.md)"
grep -q 'proposed estate delta' tmp/triage-fix.md || fail "--fix printed no delta:\n$(cat tmp/triage-fix.md)"

step "report-compliance: the Prowler column, and the envelope says whether live state was read"
"$satz" --config . report-compliance cis-gcp-4.0 smoke.satz --no-live --prowler prowler.json --format markdown --out tmp/ev2.md >/dev/null 2>&1 || fail "report-compliance --prowler failed"
grep -q 'FAIL' tmp/ev2.md || fail "the Prowler column is empty"
grep -q 'Prowler 5.42.0' tmp/ev2.md || fail "the report does not name the Prowler version that wrote the export"
# `live` means "the inventory WAS read", never "live was requested", so a caller with
# no stderr (MCP, a pipeline) can tell a blind run from a verified one. CI has no
# sign-in, so `--no-live` is the case it can assert.
"$satz" --config . report-compliance cis-gcp-4.0 smoke.satz --no-live --format json --out tmp/ev-envelope.json 2>/dev/null || fail "report-compliance --format json failed"
python3 - <<'PYEOF' || fail "the evidence envelope does not describe the live run"
import json
o = json.load(open("tmp/ev-envelope.json"))
for f in ("live", "live_status", "warnings"):
    assert f in o, f"the envelope has no {f}: {sorted(o)}"
assert o["live"] is False, o["live"]
assert o["live_status"] == "skipped", o["live_status"]
assert o["warnings"] == [], o["warnings"]
assert any(r["witnesses"] for r in o["rows"]), "no row carries a witness"
# the estate declares no exemption key: no undeclared-binding section at all
assert o["exemption_bindings"] is None, o["exemption_bindings"]
assert all(r["undeclared_exemptions"] == [] for r in o["rows"])
PYEOF

step "report-compliance with no framework: one section per framework the estate is HELD TO"
# The estate binds `compliance_frameworks = ["cis-gcp-5.0", "iso27001-2022"]`; the packs
# claim CIS 4.0 and 5.0. The two are different facts, and this is the one the customer
# answers to.
"$satz" --config . report-compliance smoke.satz --no-live --format markdown --out tmp/ev-held.md >tmp/ev-held.txt 2>&1 \
  || fail "report-compliance with no framework failed:\n$(cat tmp/ev-held.txt)"
grep -q '^# Evidence report — cis-gcp 5.0' tmp/ev-held.md || fail "no CIS 5.0 section:\n$(head -5 tmp/ev-held.md)"
grep -q '^# Evidence report — iso27001 2022' tmp/ev-held.md || fail "no ISO 27001 section"
grep -q '^---$' tmp/ev-held.md || fail "the sections are not separated"
# The framework the packs claim and the estate is not held to is NOT in the report.
! grep -q '^# Evidence report — cis-gcp 4.0' tmp/ev-held.md \
  || fail "cis-gcp 4.0 is reported, and this estate is not held to it"
# `--format json` asked this way answers the SET, one report per framework.
"$satz" --config . report-compliance smoke.satz --no-live --format json --out tmp/ev-held.json 2>/dev/null \
  || fail "report-compliance with no framework --format json failed"
python3 - <<'PYEOF' || fail "the held-to envelope is not the set"
import json
o = json.load(open("tmp/ev-held.json"))
assert o["frameworks"] == ["cis-gcp-5.0", "iso27001-2022"], o["frameworks"]
got = [r["framework"] + "-" + r["version"] for r in o["reports"]]
assert got == ["cis-gcp-5.0", "iso27001-2022"], got
PYEOF
# A framework the library has no catalog for is refused by the TRANSPILE, with the list.
sed 's/"cis-gcp-5.0", "iso27001-2022"/"cis-gcp-9.9"/' yaml/smoke.satz > tmp/frameworks-typo.satz
if "$satz" --config . transpile ../tmp/frameworks-typo.satz --check >tmp/typo.txt 2>&1; then
  fail "a compliance_frameworks value naming no catalog transpiled"
fi
grep -q 'cis-gcp-9.9' tmp/typo.txt || fail "the refusal does not name the value:\n$(cat tmp/typo.txt)"
grep -q 'cis-gcp-4.0, cis-gcp-5.0, iso27001-2022' tmp/typo.txt \
  || fail "the refusal does not list the catalogs that exist:\n$(cat tmp/typo.txt)"

step "import-config: every derivable asset_type is filled (the CAI list is the source)"
cp "$root/presets/import-config.yaml" tmp/import-config.yaml
uv run --with ruamel.yaml "$root/scripts/update_import_config.py" --config-file tmp/import-config.yaml --cai-types "$root/presets/cai-asset-types.txt" | tee tmp/fill.txt
grep -q '^asset_type filled: 0;' tmp/fill.txt || fail "presets/import-config.yaml is behind presets/cai-asset-types.txt — run the fill and commit it"
grep -q '^import: true with an unresolved asset_type: 0$' tmp/fill.txt || fail "presets/import-config.yaml has a row satz import sweeps whose asset_type is unresolved — every live import is refused"

step "a tag-conditional exemption keeps the verdict and is reported beside it"
# The CIS baseline's OWN constraint, exempted by rebinding one param — no fork, and the
# claim is the pack's rather than one this step wrote to make the assertion pass.
cp "$root/tests/iac/exemption-tag/main.satz" tmp/exemption.satz
"$satz" --config . require cis-gcp-4.0 ../tmp/exemption.satz --format text --out tmp/exemption.txt 2>/dev/null || true
grep -q 'cis_sa_key_creation_rules' "$root/presets/cis/CIS-GCP-Foundation-4.0.satz" \
  || fail "the baseline does not take the SA-key rules from a param — the exemption would need a fork"
grep -qE '^  . 1\.4 ' tmp/exemption.txt || fail "the exempted control is not in the goal view at all"
grep -q '✓ 1.4' tmp/exemption.txt \
  || fail "a conditional exemption unmade the verdict — the unconditional rule decides"
grep -q '↳ exempted:' tmp/exemption.txt \
  || fail "the exemption is not reported beside the verdict"
grep -q '1 control(s) carry a conditional exemption' tmp/exemption.txt \
  || fail "the exemption is not counted in the summary"

step "dry-run twins are derived from their enforcing fragments, not written beside them"
uv run "$root/scripts/build_dry_run_fragments.py" --check \
  || fail "a dry-run twin is stale — run scripts/build_dry_run_fragments.py and commit"

step "prowler: the invocation this estate needs, printed and never run"
"$satz" --config . prowler smoke.satz > tmp/prowler-plan.txt 2> tmp/prowler-notes.txt \
  || fail "satz prowler failed on the smoke estate"
# stdout is the command and nothing else: it gets pasted into a shell or piped to a
# clipboard, so a heading above it would have to be edited out every time.
[ "$(wc -l < tmp/prowler-plan.txt)" -eq 1 ] \
  || fail "satz prowler printed more than the command line:\n$(cat tmp/prowler-plan.txt)"
grep -q '^prowler gcp ' tmp/prowler-plan.txt \
  || fail "stdout does not start with the invocation:\n$(cat tmp/prowler-plan.txt)"
# what the line cannot say rides on stderr
grep -q '^then: satz report-compliance ' tmp/prowler-notes.txt \
  || fail "the fold-back command is not named on stderr:\n$(cat tmp/prowler-notes.txt)"
grep -q 'prowler gcp --organization-id' tmp/prowler-plan.txt || fail "no invocation printed"
grep -q -- '--compliance cis_4.0_gcp cis_5.0_gcp' tmp/prowler-plan.txt \
  || fail "the frameworks the estate CLAIMS did not reach --compliance"
grep -q -- '--output-formats json-ocsf' tmp/prowler-plan.txt \
  || fail "the only export shape report-compliance reads is not requested"
grep -q 'evidence/prowler/' tmp/prowler-plan.txt || fail "the standard output location is not used"
# Read-only means read-only: nothing is created, least of all the evidence directory.
[ ! -e evidence/prowler ] || fail "satz prowler created something — it prints, it does not run"
"$satz" --config . prowler smoke.satz --format json > tmp/prowler-plan.json 2>/dev/null || true
python3 - <<'PYEOF' || fail "satz prowler --format json did not write parseable JSON"
import json, pathlib, re
d = json.loads(pathlib.Path("tmp/prowler-plan.json").read_text())
assert d["command"].startswith("prowler gcp "), d["command"]
assert d["output_path"].endswith(".ocsf.json"), d
# Prowler appends to a file that already exists, so each scan's name carries the UTC minute
assert re.fullmatch(r"org-\d{4}-\d\d-\d\dT\d\d-\d\dZ", d["output_filename"]), d["output_filename"]
assert d["output_directory"] == "evidence/prowler/" + d["output_filename"][4:14], d
assert f"--prowler {d['output_path']} " in d["then"], d["then"]
assert d["compliance"] == ["cis_4.0_gcp", "cis_5.0_gcp"], d
assert d["projects"], "no project reached the plan"
PYEOF

step "mcp-config: the block a client reads to start the server, printed and then written"
"$satz" --config . mcp-config smoke.satz > tmp/mcp-config.json 2> tmp/mcp-config-notes.txt \
  || fail "satz mcp-config failed on the smoke estate"
# stdout is the block and nothing else: it is piped into a file or a clipboard.
python3 - <<'PYEOF' || fail "satz mcp-config did not print the .mcp.json shape"
import json, os, pathlib
d = json.loads(pathlib.Path("tmp/mcp-config.json").read_text())
s = d["mcpServers"]["satz"]
assert s["type"] == "stdio", s
assert os.path.isabs(s["command"]), s["command"]
assert s["args"][:2] == ["mcp", "--root"], s["args"]
assert os.path.isabs(s["args"][2]), s["args"]
# the ceiling is written out even when it is the default
assert s["args"][3:] == ["--allow", "read"], s["args"]
PYEOF
grep -q '^then: satz mcp-config ' tmp/mcp-config-notes.txt \
  || fail "the notes do not name the write:\n$(cat tmp/mcp-config-notes.txt)"
[ ! -e .mcp.json ] || fail "satz mcp-config wrote a file — printing is the default"

"$satz" --config . mcp-config smoke.satz --client claude-desktop --allow read,write > tmp/mcp-desktop.json 2>/dev/null \
  || fail "satz mcp-config --client claude-desktop failed"
python3 - <<'PYEOF' || fail "satz mcp-config --client claude-desktop did not print the block Claude Desktop takes"
import json, pathlib
d = json.loads(pathlib.Path("tmp/mcp-desktop.json").read_text())
(key,) = d["mcpServers"]
assert key == "satz-smoke", key
s = d["mcpServers"][key]
assert "type" not in s, s
assert s["args"][3:] == ["--allow", "read,write"], s["args"]
PYEOF

# --write owns one key of the file and leaves every other server alone; a second run
# writes nothing.
mkdir -p tmp/clients
cat > tmp/clients/claude_desktop_config.json <<'JSONEOF'
{"globalShortcut":"Alt+Space","mcpServers":{"filesystem":{"command":"npx","args":["-y","server-filesystem","/tmp"]}}}
JSONEOF
"$satz" --config . mcp-config smoke.satz --client claude-desktop --write --file tmp/clients/claude_desktop_config.json \
  > /dev/null 2> tmp/mcp-write.txt || fail "satz mcp-config --write failed:\n$(cat tmp/mcp-write.txt)"
grep -q '1 other server(s) untouched' tmp/mcp-write.txt \
  || fail "the write does not say what it left alone:\n$(cat tmp/mcp-write.txt)"
"$satz" --config . mcp-config smoke.satz --client claude-desktop --write --file tmp/clients/claude_desktop_config.json \
  > /dev/null 2> tmp/mcp-write2.txt || fail "a second --write failed:\n$(cat tmp/mcp-write2.txt)"
grep -q '^unchanged ' tmp/mcp-write2.txt || fail "--write is not idempotent:\n$(cat tmp/mcp-write2.txt)"
python3 - <<'PYEOF' || fail "--write did not merge into the client's file"
import json, pathlib
d = json.loads(pathlib.Path("tmp/clients/claude_desktop_config.json").read_text())
assert d["globalShortcut"] == "Alt+Space", d
assert d["mcpServers"]["filesystem"]["args"] == ["-y", "server-filesystem", "/tmp"], d
assert d["mcpServers"]["satz-smoke"]["args"][:2] == ["mcp", "--root"], d
PYEOF
# the same estate at another ceiling is a different server: refused, then replaced
if "$satz" --config . mcp-config smoke.satz --client claude-desktop --allow read,write --write \
   --file tmp/clients/claude_desktop_config.json > /dev/null 2> tmp/mcp-refuse.txt; then
  fail "a satz key with other arguments was overwritten without --force"
fi
grep -q -- '--force replaces it' tmp/mcp-refuse.txt || fail "the refusal does not name --force:\n$(cat tmp/mcp-refuse.txt)"
"$satz" --config . mcp-config smoke.satz --client claude-desktop --allow read,write --write --force \
  --file tmp/clients/claude_desktop_config.json > /dev/null 2> tmp/mcp-force.txt \
  || fail "--force did not replace the key:\n$(cat tmp/mcp-force.txt)"
grep -q '^replaced ' tmp/mcp-force.txt || fail "the replacement is not reported:\n$(cat tmp/mcp-force.txt)"
# and the Claude Code half writes .mcp.json into the estate's own directory
"$satz" --config . mcp-config smoke.satz --write --file tmp/clients/.mcp.json > /dev/null 2>&1 \
  || fail "satz mcp-config --write failed for claude-code"
python3 -c "import json;d=json.load(open('tmp/clients/.mcp.json'));assert d['mcpServers']['satz']['type']=='stdio',d" \
  || fail ".mcp.json does not hold the stdio server"

step "review-preset: the library's own bar, as a command, on a good pack and a bad one"
# A pack every gate in this repository already accepts must clear the command too,
# or the command is not the same bar.
"$satz" --config . review-preset "$root/presets/organization-budget.satz" --format text --out tmp/review-good.txt 2>/dev/null \
  || fail "a shipped pack does not clear its own library's bar:\n$(cat tmp/review-good.txt)"
grep -q 'the pack clears the bar' tmp/review-good.txt || fail "the review does not say so:\n$(cat tmp/review-good.txt)"
grep -q 'writes: google_billing_budget' tmp/review-good.txt || fail "the review did not fold the pack into an estate:\n$(cat tmp/review-good.txt)"
# and it says what adopting it costs — the roles and APIs update-prerequisites writes
grep -q 'billingbudgets.googleapis.com' tmp/review-good.txt || fail "the review does not say what the pack costs an estate:\n$(cat tmp/review-good.txt)"

# The rules, each broken on purpose: no header, no version, a membership, unformatted.
mkdir -p tmp/packs
cat > tmp/packs/bad.satz <<'PACKEOF'
google_cloud_identity_group {
  "auditors" {
    display_name = "Auditors"
    parent = "customers/{customer_id}"
    group_key { id = "auditors@{customer_domain}" }
    labels = { "cloudidentity.googleapis.com/groups.discussion_forum" = "" }
  }
}

google_cloud_identity_group_membership {
  "auditors-first-admin" {
    group = "auditors"
    preferred_member_key { id = "{first_admin}@{customer_domain}" }
    roles = [{ name = "MEMBER" }]
  }
}
PACKEOF
if "$satz" --config . review-preset tmp/packs/bad.satz --format text --out tmp/review-bad.txt 2>/dev/null; then
  fail "a pack breaking four rules cleared the bar:\n$(cat tmp/review-bad.txt)"
fi
grep -q 'not formatted' tmp/review-bad.txt || fail "the layout rule did not fire:\n$(cat tmp/review-bad.txt)"
grep -q 'no header comment' tmp/review-bad.txt || fail "the header rule did not fire:\n$(cat tmp/review-bad.txt)"
grep -q 'no `pack <name> version' tmp/review-bad.txt || fail "the version rule did not fire:\n$(cat tmp/review-bad.txt)"
grep -q 'presets define groups, humans grant membership' tmp/review-bad.txt || fail "the membership rule did not fire:\n$(cat tmp/review-bad.txt)"
# the messages are the shape an editor already reads: severity, kind, file, line
"$satz" --config . review-preset tmp/packs/bad.satz --format json --out tmp/review-bad.json 2>/dev/null || true
python3 - <<'PYEOF' || fail "review-preset --format json is not the messages shape"
import json
r = json.load(open("tmp/review-bad.json"))
assert r["folded_into"] == "synthetic", r["folded_into"]
kinds = {f["kind"] for f in r["findings"]}
assert kinds == {"pack"}, kinds
errs = [f for f in r["findings"] if f["severity"] == "error"]
assert len(errs) >= 4, errs
assert any(f.get("line") for f in errs), "no message is anchored to a line"
assert all(f.get("file", "").endswith("bad.satz") for f in r["findings"]), r["findings"]
PYEOF

step "pack docs are current, claims are on-catalog, every version has a changelog row (satz doc-presets --check)"
"$satz" --config . doc-presets --check || fail "presets/docs is behind the packs — run \`satz doc-presets\` and commit"

step "the packaged skills are current (scripts/build-skills.py --check)"
python3 "$root/scripts/build-skills.py" --check || fail "a skills/<name>.skill is behind its folder — run scripts/build-skills.py and commit"

step "the pack graph passes its checks and is current (satz preset-graph --check)"
"$satz" preset-graph --presets-dir "$root/presets" --check > tmp/preset-graph.txt 2>&1 \
  || fail "satz preset-graph --check:\n$(cat tmp/preset-graph.txt)"
grep -q 'pack-graph.json current' tmp/preset-graph.txt || fail "preset-graph --check did not report the graph current"

step "report-compliance --format pdf: typeset by satz, with nothing on PATH"
"$satz" --config . report-compliance cis-gcp-4.0 smoke.satz --no-live --format pdf --out tmp/evidence.pdf >/dev/null 2>&1 \
  || fail "report-compliance --format pdf failed"
python3 - <<'PYEOF' || fail "what was written is not a PDF"
data = open("tmp/evidence.pdf", "rb").read()
assert data.startswith(b"%PDF-"), data[:16]
assert len(data) > 20_000, f"a whole evidence report in {len(data)} bytes?"
assert b"/Type /Page" in data or b"/Type/Page" in data, "no page objects"
PYEOF

step "check-presets against the repository's own presets (must be clean)"
"$satz" --config . check-presets --pristine-dir "$root/presets" smoke.satz --format text --out /dev/stdout

# and the same verdicts as data — the last reporting command that had no JSON
"$satz" --config . check-presets smoke.satz --pristine-dir "$root/presets" --format json --out tmp/presets.json 2>/dev/null || true
python3 - <<'PYEOF' || fail "check-presets --format json did not write parseable JSON"
import json
d = json.load(open("tmp/presets.json"))
assert d["packs"], "no pack rows"
assert d["summary"]["drift_in_use"] is False, d["summary"]
assert {p["status"] for p in d["packs"]} <= {"clean","stale","edited","questions-changed","fork","dropped","foreign","missing-locally"}
PYEOF
grep -q 'satz v' tmp/presets.json && fail "the version banner reached the report file"

step "get-presets installs the library; merge-presets writes the prerequisites an estate lacks, adopts a pack, and forks one with the emission proven"
rm -rf tmp/prq && mkdir -p tmp/prq/yaml tmp/prq/presets tmp/prq/pristine
cp -R "$root/tests/schemas" tmp/prq/schemas
cat > tmp/prq/config.toml <<'CFGEOF'
yaml_dir = "yaml"
hcl_dir = "hcl"
include_dirs = [".", "yaml"]
schema_dir = "schemas"
presets_dir = "presets"
tf_tool = "tofu"
google_providers = ["google", "google-beta"]
provider_version = "7.14.1"
CFGEOF
prq_pack() { # $1 version, $2 extra resources
  printf '// A log bucket, and what later versions add beside it.\npack logs version "%s"\n\ngoogle_storage_bucket {\n  logs {\n    name     = "acme-logs"\n    project  = "acme-infra-001"\n    location = "EU"\n  }\n}\n%b' "$1" "$2"
}
prq_pack 1.0 '' > tmp/prq/pristine/logs.satz
# a library lists the files it dropped, none yet
: > tmp/prq/pristine/dropped-files.txt
"$satz" --config tmp/prq/config.toml get-presets --pristine-dir tmp/prq/pristine > tmp/prq-get.txt 2>&1 \
  || fail "get-presets failed:\n$(cat tmp/prq-get.txt)"
cmp -s tmp/prq/pristine/logs.satz tmp/prq/presets/logs.satz || fail "get-presets did not install the pack:\n$(cat tmp/prq-get.txt)"
printf 'estate prq\n\nparams {\n  customer_organization_id = "123456789012"\n  billing_account_infra    = "012345-6789AB-CDEF01"\n  svc_iac_account          = "svc-iac-001"\n  infra_project_name       = "acme-infra-001"\n}\n\nterraform {\n  backend {\n    local { path = "terraform.tfstate" }\n  }\n}\n\nproviders {\n  google {\n    alias   = "google"\n    project = "acme-infra-001"\n    region  = "europe-west3"\n  }\n}\n\ngoogle_project {\n  infra {\n    name            = "acme-infra"\n    project_id      = infra_project_name\n    org_id          = customer_organization_id\n    project_service = [\n      "storage.googleapis.com",\n    ]\n  }\n}\n\nuse "presets/logs.satz"\n' > tmp/prq/yaml/prq.satz
(cd tmp/prq && git init -q && git add -A && git -c user.name=smoke -c user.email=smoke@example.com commit -qm estate)
"$satz" --config tmp/prq/config.toml --validation error merge-presets --pristine-dir tmp/prq/pristine > tmp/prq-merge.txt 2>&1 \
  || fail "merge-presets at --validation error stopped on the gap it writes:\n$(cat tmp/prq-merge.txt)"
grep -q 'prerequisite written: roles/storage.admin' tmp/prq-merge.txt \
  || fail "merge-presets did not write the missing role:\n$(cat tmp/prq-merge.txt)"
# The pack's next version adds a topic, whose role and API the estate does not declare.
(cd tmp/prq && git add -A && git -c user.name=smoke -c user.email=smoke@example.com commit -qm prerequisites)
prq_pack 1.1 '\ngoogle_pubsub_topic {\n  logs {\n    name    = "acme-logs"\n    project = "acme-infra-001"\n  }\n}\n' > tmp/prq/pristine/logs.satz
# A report-only run says what the merge would change in the output before anything is
# written: it merges in a copy of the estate's folder.
"$satz" --config tmp/prq/config.toml merge-presets --pristine-dir tmp/prq/pristine --adopt logs --report-only > tmp/prq-preview.txt 2>&1 || true
grep -q 'what this merge would change in the transpiled output' tmp/prq-preview.txt \
  || fail "a report-only run did not preview the change in the output:\n$(cat tmp/prq-preview.txt)"
grep -q '+ google_pubsub_topic.logs' tmp/prq-preview.txt || fail "the preview did not name the added topic:\n$(cat tmp/prq-preview.txt)"
grep -q 'pack logs version "1.0"' tmp/prq/presets/logs.satz || fail "the report-only run wrote the pack"
[ -z "$(cd tmp/prq && git status --porcelain -- yaml presets)" ] || fail "the report-only run changed the estate or its packs:\n$(cd tmp/prq && git status --porcelain)"
# an adoption asks for a plan, so the run exits 1; the report is the check
"$satz" --config tmp/prq/config.toml --validation error merge-presets --pristine-dir tmp/prq/pristine --adopt logs > tmp/prq-adopt.txt 2>&1 || true
grep -q 'adopted logs.satz in place' tmp/prq-adopt.txt || fail "the pack was not adopted:\n$(cat tmp/prq-adopt.txt)"
grep -q 'what this merge changed in the transpiled output' tmp/prq-adopt.txt || fail "the adoption did not show the change in the output:\n$(cat tmp/prq-adopt.txt)"
grep -q 'prerequisite written: roles/pubsub.editor' tmp/prq-adopt.txt \
  || fail "merge-presets did not write the role the adopted pack needs:\n$(cat tmp/prq-adopt.txt)"
grep -q 'prerequisite written: pubsub.googleapis.com' tmp/prq-adopt.txt \
  || fail "merge-presets did not write the API the adopted pack needs:\n$(cat tmp/prq-adopt.txt)"
"$satz" --config tmp/prq/config.toml --validation error transpile prq.satz --check > tmp/prq-adopted.txt 2>&1 \
  || fail "the estate lacks a prerequisite after the adoption:\n$(cat tmp/prq-adopted.txt)"
# Without --adopt a used pack whose upstream changed what it writes is forked, the estate is
# repointed at the fork, and the run proves the emission did not move.
(cd tmp/prq && git add -A && git -c user.name=smoke -c user.email=smoke@example.com commit -qm adopted)
prq_pack 1.2 '\ngoogle_pubsub_topic {\n  logs {\n    name    = "acme-logs-eu"\n    project = "acme-infra-001"\n  }\n}\n' > tmp/prq/pristine/logs.satz
# a fork asks for a look, so the run exits 1; the report is the check
"$satz" --config tmp/prq/config.toml merge-presets --pristine-dir tmp/prq/pristine > tmp/prq-fork.txt 2>&1 || true
grep -q 'forked logs.satz -> logs.local.satz' tmp/prq-fork.txt || fail "the used pack was not forked:\n$(cat tmp/prq-fork.txt)"
grep -q 'estate edit verified: transpiled output identical' tmp/prq-fork.txt || fail "the repoint was not proven:\n$(cat tmp/prq-fork.txt)"
grep -q '^use "presets/logs.local.satz"$' tmp/prq/yaml/prq.satz || fail "the estate was not repointed:\n$(grep -n '^use' tmp/prq/yaml/prq.satz)"
grep -q 'acme-logs-eu' tmp/prq/presets/logs.local.satz && fail "the fork carries upstream's change instead of what the estate created"
[ -f tmp/prq/presets/logs.diff.satz ] || fail "the adoption delta was not written"
(cd tmp/prq && git add -A && git -c user.name=smoke -c user.email=smoke@example.com commit -qm forked)
"$satz" --config tmp/prq/config.toml merge-presets --pristine-dir tmp/prq/pristine > tmp/prq-again.txt 2>&1 \
  || fail "a second merge-presets needs attention:\n$(cat tmp/prq-again.txt)"
# A script a pack's action runs and a `.txt` list are refreshed as they are, never parsed
# as a pack: an older copy of either beside the estate is replaced by upstream's.
printf '#!/usr/bin/env bash\nset -euo pipefail\necho new\n' > tmp/prq/pristine/helper.sh
printf 'a\nb\n' > tmp/prq/pristine/list.txt
printf '#!/usr/bin/env bash\nset -euo pipefail\necho old\n' > tmp/prq/presets/helper.sh
printf 'a\n' > tmp/prq/presets/list.txt
(cd tmp/prq && git add -A && git -c user.name=smoke -c user.email=smoke@example.com commit -qm scripts)
"$satz" --config tmp/prq/config.toml merge-presets --pristine-dir tmp/prq/pristine > tmp/prq-scripts.txt 2>&1 \
  || fail "merge-presets did not take a changed script and list:\n$(cat tmp/prq-scripts.txt)"
grep -q ' 2 artifacts updated' tmp/prq-scripts.txt || fail "the script and the list were not counted as artifacts:\n$(cat tmp/prq-scripts.txt)"
cmp -s tmp/prq/pristine/helper.sh tmp/prq/presets/helper.sh && cmp -s tmp/prq/pristine/list.txt tmp/prq/presets/list.txt \
  || fail "merge-presets left the older script or list in place:\n$(cat tmp/prq-scripts.txt)"
# Every file of the library is taken, whatever its kind — a Python action's script
# among them — and nothing a machine leaves beside the files.
printf 'print("hello")\n' > tmp/prq/pristine/action.py
mkdir -p tmp/prq/pristine/__pycache__ && printf 'x' > tmp/prq/pristine/__pycache__/action.cpython-312.pyc
printf 'x' > tmp/prq/pristine/.DS_Store
"$satz" --config tmp/prq/config.toml merge-presets --pristine-dir tmp/prq/pristine > tmp/prq-py.txt 2>&1 \
  || fail "merge-presets did not take a Python file:\n$(cat tmp/prq-py.txt)"
cmp -s tmp/prq/pristine/action.py tmp/prq/presets/action.py || fail "merge-presets did not install the Python file:\n$(cat tmp/prq-py.txt)"
[ -e tmp/prq/presets/.DS_Store ] || [ -e tmp/prq/presets/__pycache__ ] && fail "merge-presets copied a hidden file or __pycache__"
rm tmp/prq/presets/action.py
"$satz" --config tmp/prq/config.toml get-presets --pristine-dir tmp/prq/pristine > tmp/prq-get-py.txt 2>&1 \
  || fail "get-presets did not take a Python file:\n$(cat tmp/prq-get-py.txt)"
cmp -s tmp/prq/pristine/action.py tmp/prq/presets/action.py || fail "get-presets did not install the Python file:\n$(cat tmp/prq-get-py.txt)"
[ -e tmp/prq/presets/.DS_Store ] || [ -e tmp/prq/presets/__pycache__ ] && fail "get-presets copied a hidden file or __pycache__"
grep -q 'forked logs\|estate edit' tmp/prq-again.txt && fail "a second merge-presets edited the estate again:\n$(cat tmp/prq-again.txt)"

step "merge-presets proves a repoint alone and warns, without rolling back, when the rest of the run changes the output"
# The estate uses `a` and `b`; a stale fork of `b` lies beside it, unused. Upstream changes
# both: `a` is forked and repointed, `b`'s pristine copy is refreshed beside its fork — and
# the estate reads that copy, so its output moves. The repoint stands; the move is a warning.
rm -rf tmp/emi && mkdir -p tmp/emi/yaml tmp/emi/presets tmp/emi/pristine
cp -R "$root/tests/schemas" tmp/emi/schemas
sed 's/^yaml_dir = .*/yaml_dir = "yaml"/' tmp/prq/config.toml > tmp/emi/config.toml
emi_pack() { # $1 name, $2 version, $3 location
  printf '// A bucket.\npack %s version "%s"\n\ngoogle_storage_bucket {\n  %s {\n    name     = "acme-%s"\n    project  = "acme-infra-001"\n    location = "%s"\n  }\n}\n' "$1" "$2" "$1" "$1" "$3"
}
emi_pack a 1.0 EU > tmp/emi/pristine/a.satz
emi_pack b 1.0 EU > tmp/emi/pristine/b.satz
: > tmp/emi/pristine/dropped-files.txt
"$satz" --config tmp/emi/config.toml get-presets --pristine-dir tmp/emi/pristine > tmp/emi-get.txt 2>&1 \
  || fail "get-presets failed:\n$(cat tmp/emi-get.txt)"
cp tmp/emi/presets/b.satz tmp/emi/presets/b.local.satz
printf 'estate emi\n\nparams {\n  customer_organization_id = "123456789012"\n  billing_account_infra    = "012345-6789AB-CDEF01"\n  svc_iac_account          = "svc-iac-001"\n  infra_project_name       = "acme-infra-001"\n}\n\nterraform {\n  backend {\n    local { path = "terraform.tfstate" }\n  }\n}\n\nproviders {\n  google {\n    alias   = "google"\n    project = "acme-infra-001"\n    region  = "europe-west3"\n  }\n}\n\nuse "presets/a.satz"\nuse "presets/b.satz"\n' > tmp/emi/yaml/emi.satz
grep -q '^use "presets/b.satz"$' tmp/emi/yaml/emi.satz || fail "the fixture estate does not use b:\n$(cat tmp/emi/yaml/emi.satz)"
"$satz" --config tmp/emi/config.toml transpile emi.satz --check > tmp/emi-check.txt 2>&1 \
  || fail "the fixture estate does not transpile:\n$(cat tmp/emi-check.txt)"
(cd tmp/emi && git init -q && git add -A && git -c user.name=smoke -c user.email=smoke@example.com commit -qm estate)
emi_pack a 1.1 US > tmp/emi/pristine/a.satz
emi_pack b 1.1 US > tmp/emi/pristine/b.satz
"$satz" --config tmp/emi/config.toml merge-presets --pristine-dir tmp/emi/pristine --report-only > tmp/emi-preview.txt 2>&1 || true
grep -q 'this merge would change what the estate writes' tmp/emi-preview.txt \
  || fail "the preview did not warn that the output moves:\n$(cat tmp/emi-preview.txt)"
# a fork asks for a look, so the run exits 1; the report is the check
"$satz" --config tmp/emi/config.toml merge-presets --pristine-dir tmp/emi/pristine > tmp/emi-merge.txt 2>&1 || true
grep -q 'rolled back' tmp/emi-merge.txt && fail "the run rolled back a good repoint:\n$(cat tmp/emi-merge.txt)"
grep -q 'forked a.satz -> a.local.satz' tmp/emi-merge.txt || fail "a was not forked:\n$(cat tmp/emi-merge.txt)"
grep -q 'estate edit verified: transpiled output identical' tmp/emi-merge.txt || fail "the repoint was not proven:\n$(cat tmp/emi-merge.txt)"
grep -q 'this merge changed what the estate writes' tmp/emi-merge.txt || fail "the run did not warn that the output moved:\n$(cat tmp/emi-merge.txt)"
grep -q 'location = "US"' tmp/emi/presets/b.satz || fail "b's pristine copy was not refreshed:\n$(cat tmp/emi-merge.txt)"

step "merge-presets removes what the library dropped, forks what the estate still uses, keeps forks and names a foreign file"
# Four packs and a page arrive: `gone` the estate uses, `spare` and its page it does not,
# `based` it runs as a fork, whose adoption delta merge-presets writes.
drp_pack() { # $1 name
  printf '// The %s bucket.\npack %s version "1.0"\n\ngoogle_storage_bucket {\n  %s {\n    name     = "acme-%s"\n    project  = "acme-infra-001"\n    location = "EU"\n  }\n}\n' "$1" "$1" "$1" "$1"
}
for p in gone spare based; do drp_pack "$p" > "tmp/prq/pristine/$p.satz"; done
mkdir -p tmp/prq/pristine/docs && printf '# spare\n' > tmp/prq/pristine/docs/spare.md
"$satz" --config tmp/prq/config.toml merge-presets --pristine-dir tmp/prq/pristine > tmp/drp-install.txt 2>&1 \
  || fail "merge-presets did not install the packs:\n$(cat tmp/drp-install.txt)"
drp_pack based | sed 's/acme-based/acme-based-own/' > tmp/prq/presets/based.local.satz
printf 'use "presets/gone.satz"\nuse "presets/based.local.satz"\n' >> tmp/prq/yaml/prq.satz
(cd tmp/prq && git add -A && git -c user.name=smoke -c user.email=smoke@example.com commit -qm uses)
"$satz" --config tmp/prq/config.toml merge-presets --pristine-dir tmp/prq/pristine > tmp/drp-delta.txt 2>&1 || true
[ -f tmp/prq/presets/based.diff.satz ] || fail "the fork's adoption delta was not written:\n$(cat tmp/drp-delta.txt)"
(cd tmp/prq && git add -A && git -c user.name=smoke -c user.email=smoke@example.com commit -qm delta)
# The next library drops all four, lists them, and the folder gains a file of nobody's.
rm tmp/prq/pristine/gone.satz tmp/prq/pristine/spare.satz tmp/prq/pristine/based.satz tmp/prq/pristine/docs/spare.md
printf '# dropped\ngone.satz\nspare.satz\nbased.satz\ndocs/spare.md\n' > tmp/prq/pristine/dropped-files.txt
printf 'my notes\n' > tmp/prq/presets/notes.md
if "$satz" --config tmp/prq/config.toml check-presets prq.satz --pristine-dir tmp/prq/pristine --format text --out tmp/drp-check.txt > /dev/null 2>&1; then
  fail "check-presets passed with a used pack the library dropped:\n$(cat tmp/drp-check.txt)"
fi
for want in \
  'DROPPED [included]: gone.satz — the preset library no longer carries it; `merge-presets` forks it to gone.local.satz' \
  'dropped: spare.satz — the preset library no longer carries it and the estate does not use it' \
  'dropped: docs/spare.md — the preset library no longer carries it' \
  'dropped: based.diff.satz — the preset library no longer carries its original' \
  'based.local.satz (the preset library no longer carries based.satz, so the fork is the estate'"'"'s own file from now on)' \
  'WARNING notes.md: not a file of the preset library, a fork (`.local.satz`) or an adoption delta (`.diff.satz`)'; do
  grep -qF "$want" tmp/drp-check.txt || fail "check-presets did not say: $want\n$(cat tmp/drp-check.txt)"
done
"$satz" --config tmp/prq/config.toml merge-presets --pristine-dir tmp/prq/pristine > tmp/drp-merge.txt 2>&1 || true
for want in \
  'removed spare.satz: the preset library no longer carries it, and the estate does not use it' \
  'removed docs/spare.md: the preset library no longer carries it, and the estate does not use it' \
  'removed based.satz: the preset library no longer carries it, and the estate does not use it' \
  'removed based.diff.satz: the preset library no longer carries based.satz, so there is nothing to compare its fork against' \
  'kept based.local.satz: the preset library no longer carries based.satz, so the fork is the estate'"'"'s own file from now on' \
  'forked gone.satz -> gone.local.satz; estate repointed: the preset library no longer carries gone.satz' \
  'estate edit verified: transpiled output identical' \
  'WARNING notes.md: not a file of the preset library'; do
  grep -qF "$want" tmp/drp-merge.txt || fail "merge-presets did not say: $want\n$(cat tmp/drp-merge.txt)"
done
for f in spare.satz based.satz based.diff.satz gone.satz docs; do
  [ -e "tmp/prq/presets/$f" ] && fail "merge-presets left presets/$f behind:\n$(cat tmp/drp-merge.txt)"
done
[ -f tmp/prq/presets/based.local.satz ] && grep -q 'acme-based-own' tmp/prq/presets/based.local.satz || fail "the fork of a dropped pack was not kept as it was"
grep -q 'acme-gone' tmp/prq/presets/gone.local.satz || fail "the used dropped pack was not forked with its content"
grep -q '^use "presets/gone.local.satz"$' tmp/prq/yaml/prq.satz || fail "the estate was not repointed at the fork:\n$(grep -n '^use' tmp/prq/yaml/prq.satz)"
[ -f tmp/prq/presets/notes.md ] || fail "merge-presets deleted a file that is not the library's"
(cd tmp/prq && git add -A && git -c user.name=smoke -c user.email=smoke@example.com commit -qm dropped)
"$satz" --config tmp/prq/config.toml merge-presets --pristine-dir tmp/prq/pristine > tmp/drp-again.txt 2>&1 \
  || fail "a second merge-presets after the drop needs attention:\n$(cat tmp/drp-again.txt)"
grep -q 'removed \|forked \|kept ' tmp/drp-again.txt && fail "a second merge-presets acted on the dropped files again:\n$(cat tmp/drp-again.txt)"
grep -qF 'WARNING notes.md' tmp/drp-again.txt || fail "the second run did not name the foreign file:\n$(cat tmp/drp-again.txt)"
rm -f tmp/prq/pristine/dropped-files.txt
"$satz" --config tmp/prq/config.toml merge-presets --pristine-dir tmp/prq/pristine > tmp/drp-nolist.txt 2>&1 \
  && fail "merge-presets ran against a library without dropped-files.txt"
grep -q 'dropped-files.txt' tmp/drp-nolist.txt || fail "the refusal does not name the missing list:\n$(cat tmp/drp-nolist.txt)"

step "get-presets reads the preset library [preset_library] names instead of satz's"
rm -rf tmp/lib && mkdir -p tmp/lib/est tmp/lib/library/presets
printf 'presets_dir = "presets"\n\n[preset_library]\ndir = "../library"\n' > tmp/lib/est/config.toml
printf '// A pack of the replacement library.\npack mine version "1.0"\n' > tmp/lib/library/presets/mine.satz
printf '# the library\n' > tmp/lib/library/presets/README.md
"$satz" --config tmp/lib/est/config.toml get-presets > tmp/lib-get.txt 2>&1 || fail "get-presets from [preset_library] failed:\n$(cat tmp/lib-get.txt)"
cmp -s tmp/lib/library/presets/mine.satz tmp/lib/est/presets/mine.satz && [ -f tmp/lib/est/presets/README.md ] || fail "get-presets did not install the library's files:\n$(cat tmp/lib-get.txt)"
rm tmp/lib/library/presets/mine.satz
if "$satz" --config tmp/lib/est/config.toml get-presets > tmp/lib-empty.txt 2>&1; then fail "get-presets took a library without a pack"; fi
grep -q '\[preset_library\] dir = "../library"' tmp/lib-empty.txt || fail "the refusal must name the table:\n$(cat tmp/lib-empty.txt)"

step "workload packs: a folder is a named pack source, get-pack records it, update-pack follows the record and writes a pack that is as fetched and never one that was edited or is the repository's own"
rm -rf tmp/wp && mkdir -p tmp/wp/est/satz tmp/wp/up/sub tmp/wp/other
printf '# the estate'"'"'s settings\ninclude_dirs = [".", "satz"]\nschema_dir = "%s/tests/schemas"\n' "$root" > tmp/wp/est/config.toml
printf 'estate wp\n' > tmp/wp/est/satz/wp.satz
wp_pack() { printf '// A demo pack.\npack %s version "%s"\n' "$1" "$2"; }
wp() { "$satz" --config tmp/wp/est/config.toml "$@"; }
wp_pack demo 1.0 > tmp/wp/up/demo.satz
wp_pack nested 0.3 > tmp/wp/up/sub/nested.satz
# the sources: added to config.toml, which keeps what it held; listed with the built-in one
if wp pack-source add up --dir ../nowhere > tmp/wp/src-bad.txt 2>&1; then fail "pack-source add took a folder that is not there"; fi
wp pack-source add up --dir ../up > tmp/wp/src-add.txt 2>&1 || fail "pack-source add failed:\n$(cat tmp/wp/src-add.txt)"
wp pack-source add other --dir ../other > /dev/null 2>&1 || fail "pack-source add of a second folder failed"
if wp pack-source add up --dir ../other > tmp/wp/src-twice.txt 2>&1; then fail "pack-source add took a name twice"; fi
grep -q "^# the estate's settings$" tmp/wp/est/config.toml && grep -q '^include_dirs = \[".", "satz"\]$' tmp/wp/est/config.toml || fail "pack-source add lost what config.toml held:\n$(cat tmp/wp/est/config.toml)"
wp pack-source list --format json > tmp/wp/sources.json 2> tmp/wp/sources.err || fail "pack-source list failed:\n$(cat tmp/wp/sources.err)"
python3 - <<'PYEOF' || fail "pack-source list did not list the sources:\n$(cat tmp/wp/sources.json)"
import json
rows = json.load(open("tmp/wp/sources.json"))["sources"]
assert [r["name"] for r in rows] == ["satz", "up", "other"], rows
assert rows[0]["builtin"] and rows[0]["github"] and rows[0]["path"] == "packs", rows[0]
assert rows[1] == {"name": "up", "builtin": False, "github": None, "ref": None, "path": None, "dir": "../up"}, rows[1]
PYEOF
wp packs --source up --format json --out tmp/wp/list0.json > /dev/null 2>&1 || fail "satz packs --source failed on an empty packs_dir"
wp get-pack demo --source up > tmp/wp/get.txt 2>&1 || fail "get-pack --source failed:\n$(cat tmp/wp/get.txt)"
cmp -s tmp/wp/up/demo.satz tmp/wp/est/packs/demo.satz || fail "get-pack did not install the pack:\n$(cat tmp/wp/get.txt)"
grep -q 'use "packs/demo.satz"' tmp/wp/get.txt || fail "get-pack did not print the use line:\n$(cat tmp/wp/get.txt)"
grep -q '^source = "up"$' tmp/wp/est/packs/origin.toml && grep -q '^folder = "../../up"$' tmp/wp/est/packs/origin.toml || fail "the origin record names no source and folder:\n$(cat tmp/wp/est/packs/origin.toml)"
if wp get-pack demo --source up > tmp/wp/again.txt 2>&1; then fail "a second get-pack overwrote a pack that is there"; fi
grep -q 'update-pack demo' tmp/wp/again.txt || fail "the refusal must name update-pack:\n$(cat tmp/wp/again.txt)"
if wp get-pack demo --source nowhere > tmp/wp/unknown.txt 2>&1; then fail "get-pack read a source config.toml does not name"; fi
grep -q 'no pack source `nowhere`' tmp/wp/unknown.txt || fail "the refusal must name the source:\n$(cat tmp/wp/unknown.txt)"
# behind: reported and not written with --report-only, written without it — read from the recorded source
wp_pack demo 1.1 > tmp/wp/up/demo.satz
wp update-pack demo --report-only > tmp/wp/report.txt 2>&1 || fail "update-pack --report-only failed:\n$(cat tmp/wp/report.txt)"
grep -q '1.0 → 1.1  from up  behind' tmp/wp/report.txt || fail "the pack is not reported behind:\n$(cat tmp/wp/report.txt)"
grep -q 'version "1.0"' tmp/wp/est/packs/demo.satz || fail "--report-only wrote the pack"
wp update-pack demo > tmp/wp/update.txt 2>&1 || fail "update-pack failed:\n$(cat tmp/wp/update.txt)"
cmp -s tmp/wp/up/demo.satz tmp/wp/est/packs/demo.satz || fail "update-pack did not write the pack:\n$(cat tmp/wp/update.txt)"
grep -q '^version = "1.1"$' tmp/wp/est/packs/origin.toml || fail "the origin record did not follow the update"
# a second estate shares the packs folder and declares the sources in its own config.toml: the
# same folder, spelled from where it stands, is followed; a source it lacks or points elsewhere is refused
mkdir -p tmp/wp/second
wp2() { "$satz" --config tmp/wp/second/config.toml "$@"; }
printf 'yaml_dir = "satz"\npacks_dir = "../est/packs"\nschema_dir = "%s/tests/schemas"\n' "$root" > tmp/wp/second/base.toml
mkdir -p tmp/wp/second/satz && printf 'estate second\n' > tmp/wp/second/satz/second.satz
{ cat tmp/wp/second/base.toml; printf '\n[[pack_source]]\nname = "up"\ndir = "../est/../up/"\n'; } > tmp/wp/second/config.toml
wp2 update-pack --all --report-only > tmp/wp/second.txt 2>&1 || fail "an estate declaring the source alike was refused:\n$(cat tmp/wp/second.txt)"
cp tmp/wp/second/base.toml tmp/wp/second/config.toml
if wp2 update-pack --all --report-only > tmp/wp/second.txt 2>&1; then fail "an estate that does not declare the source was accepted"; fi
grep -q 'origin.toml: the pack `demo` was fetched from the pack source `up`, which .*second/config.toml does not declare — add `\[\[pack_source\]\] name = "up"` with dir = "../up" to' tmp/wp/second.txt || fail "the refusal must name the row and the line to add:\n$(cat tmp/wp/second.txt)"
{ cat tmp/wp/second/base.toml; printf '\n[[pack_source]]\nname = "up"\ndir = "../other"\n'; } > tmp/wp/second/config.toml
if wp2 update-pack --all --report-only > tmp/wp/second.txt 2>&1; then fail "an estate whose source points elsewhere was accepted"; fi
grep -q 'names dir = "../other", the folder .* — write dir = "../up" in that table' tmp/wp/second.txt || fail "the refusal must name both folders and the line to fix:\n$(cat tmp/wp/second.txt)"
if wp2 packs --local --format json --out - > tmp/wp/second.txt 2>&1; then fail "satz packs listed a packs folder whose source points elsewhere"; fi
grep -q 'names dir = "../other"' tmp/wp/second.txt || fail "satz packs must name the line to fix:\n$(cat tmp/wp/second.txt)"
# edited: left byte-identical, exit 1, the difference printed; --take-upstream overwrites
printf '// mine\n' >> tmp/wp/est/packs/demo.satz
cp tmp/wp/est/packs/demo.satz tmp/wp/edited.satz
wp_pack demo 1.2 > tmp/wp/up/demo.satz
if wp update-pack demo > tmp/wp/edited.txt 2>&1; then fail "update-pack exited 0 on an edited pack:\n$(cat tmp/wp/edited.txt)"; fi
cmp -s tmp/wp/edited.satz tmp/wp/est/packs/demo.satz || fail "update-pack wrote a pack that was edited"
grep -q 'edited — left as it is' tmp/wp/edited.txt || fail "the edited pack is not reported:\n$(cat tmp/wp/edited.txt)"
grep -q '^    -// mine$' tmp/wp/edited.txt || fail "the difference is not printed:\n$(cat tmp/wp/edited.txt)"
wp update-pack demo --take-upstream > tmp/wp/take.txt 2>&1 || fail "update-pack --take-upstream failed:\n$(cat tmp/wp/take.txt)"
cmp -s tmp/wp/up/demo.satz tmp/wp/est/packs/demo.satz || fail "--take-upstream did not write the source's file"
# the repository's own pack: no row, never written — also when the source gains one of its id
wp_pack own 9.0 > tmp/wp/est/packs/own.satz
wp_pack own 1.0 > tmp/wp/up/own.satz
wp update-pack --all > tmp/wp/all.txt 2>&1 || fail "update-pack --all failed:\n$(cat tmp/wp/all.txt)"
grep -q '^own' tmp/wp/all.txt && fail "update-pack --all looked at a pack without a row:\n$(cat tmp/wp/all.txt)"
if wp update-pack own > tmp/wp/own.txt 2>&1; then fail "update-pack wrote the repository's own pack"; fi
if wp get-pack own --source up >> tmp/wp/own.txt 2>&1; then fail "get-pack overwrote the repository's own pack"; fi
grep -q 'version "9.0"' tmp/wp/est/packs/own.satz || fail "the repository's own pack was written:\n$(cat tmp/wp/own.txt)"
wp get-pack --all --source up > tmp/wp/getall.txt 2>&1 || fail "get-pack --all failed:\n$(cat tmp/wp/getall.txt)"
[ -f tmp/wp/est/packs/sub/nested.satz ] || fail "get-pack --all did not fetch the nested pack:\n$(cat tmp/wp/getall.txt)"
wp packs --source up --format json --out tmp/wp/list.json > /dev/null 2>&1 || fail "satz packs failed"
python3 - <<'PYEOF' || fail "satz packs did not report the states"
import json
before = {p["id"]: p["state"] for p in json.load(open("tmp/wp/list0.json"))["packs"]}
assert before == {"demo": "available", "sub/nested": "available"}, before
report = json.load(open("tmp/wp/list.json"))
assert [s["name"] for s in report["sources"]] == ["up"] and report["sources"][0]["location"] == "../up", report["sources"]
after = {p["id"]: p for p in report["packs"]}
assert {i: p["state"] for i, p in after.items()} == {"demo": "current", "own": "own", "sub/nested": "current"}, after
assert after["sub/nested"]["use_line"] == 'use "packs/sub/nested.satz"', after["sub/nested"]
assert after["own"]["source"] is None and after["demo"]["source"] == "up", after
PYEOF
# --source on update-pack: the packs of another source are not checked
wp update-pack --all --source other > tmp/wp/only.txt 2>&1 || fail "update-pack --source failed:\n$(cat tmp/wp/only.txt)"
grep -q '^demo .*from up  not checked' tmp/wp/only.txt || fail "a pack of another source was checked:\n$(cat tmp/wp/only.txt)"
# a source an origin record names is not removed; detach, then it is
if wp pack-source remove up > tmp/wp/src-rm.txt 2>&1; then fail "pack-source remove dropped a source the origin record names"; fi
grep -q 'detach-pack' tmp/wp/src-rm.txt || fail "the refusal must name detach-pack:\n$(cat tmp/wp/src-rm.txt)"
# detach: the row goes, the file stays, and no update looks at it again
wp detach-pack demo > tmp/wp/detach.txt 2>&1 || fail "detach-pack failed:\n$(cat tmp/wp/detach.txt)"
[ -f tmp/wp/est/packs/demo.satz ] || fail "detach-pack removed the file"
wp update-pack --all > tmp/wp/after-detach.txt 2>&1 || fail "update-pack --all failed after a detach:\n$(cat tmp/wp/after-detach.txt)"
grep -q '^demo' tmp/wp/after-detach.txt && fail "a detached pack is still updated:\n$(cat tmp/wp/after-detach.txt)"
# the record of an earlier release, a source config.toml does not name, and a record that does not parse
cp tmp/wp/est/packs/origin.toml tmp/wp/origin.good
sed 's/^source = "up"$/source = "dir"/' tmp/wp/origin.good > tmp/wp/est/packs/origin.toml
if wp update-pack --all > tmp/wp/old.txt 2>&1; then fail "a row of the old form was accepted"; fi
grep -q 'satz pack-source add <name> --dir <folder>' tmp/wp/old.txt || fail "the refusal must name the edit:\n$(cat tmp/wp/old.txt)"
sed 's/^source = "up"$/source = "gone"/' tmp/wp/origin.good > tmp/wp/est/packs/origin.toml
if wp update-pack --all > tmp/wp/gone.txt 2>&1; then fail "a row whose source config.toml does not name was accepted"; fi
grep -q 'the pack source `gone`, which .*config.toml does not declare' tmp/wp/gone.txt || fail "the refusal must name the source:\n$(cat tmp/wp/gone.txt)"
# a GitHub row records its repository: one config.toml names another for the source is refused before anything is read
cp tmp/wp/est/config.toml tmp/wp/config.good
printf '\n[[pack_source]]\nname = "remote"\ngithub = "acme/packs"\n' >> tmp/wp/est/config.toml
printf '[[pack]]\nid = "sub/nested"\nsource = "remote"\ngithub = "acme/old-packs"\ncommit = "0123456789abcdef0123456789abcdef01234567"\nversion = "0.3"\nsha256 = "x"\n' > tmp/wp/est/packs/origin.toml
if wp update-pack --all > tmp/wp/repo.txt 2>&1; then fail "a row whose repository config.toml no longer names was accepted"; fi
grep -q 'fetched from github.com/acme/old-packs/packs as `remote`, and the `\[\[pack_source\]\]` `remote` of .*config.toml names github.com/acme/packs/packs — write github = "acme/old-packs" in that table' tmp/wp/repo.txt && grep -q 'write github = "acme/packs" and no `path` in the row' tmp/wp/repo.txt || fail "the refusal must name both repositories and the edit:\n$(cat tmp/wp/repo.txt)"
cp tmp/wp/config.good tmp/wp/est/config.toml
printf 'nonsense = [\n' > tmp/wp/est/packs/origin.toml
if wp update-pack --all > tmp/wp/corrupt.txt 2>&1; then fail "a record that does not parse was accepted"; fi
grep -q 'origin.toml: not a valid origin record' tmp/wp/corrupt.txt || fail "the refusal must name the record:\n$(cat tmp/wp/corrupt.txt)"
rm tmp/wp/est/packs/origin.toml
wp pack-source remove up > /dev/null 2>&1 && wp pack-source remove other > /dev/null 2>&1 || fail "pack-source remove failed"
grep -q 'pack_source' tmp/wp/est/config.toml && fail "pack-source remove left a table:\n$(cat tmp/wp/est/config.toml)"
# a broken source in config.toml stops every command, by what is wrong
printf '[[pack_source]]\nname = "x"\ngithub = "acme/packs"\ndir = "up"\n' >> tmp/wp/est/config.toml
if wp packs --source up --format text --out - > tmp/wp/broken.txt 2>&1; then fail "a source with both github and dir was accepted"; fi
grep -q 'names both `github` and `dir`' tmp/wp/broken.txt || fail "the refusal must say what is wrong:\n$(cat tmp/wp/broken.txt)"

step "the repository's workload packs clear the bar (satz review-pack)"
for pack in "$root"/packs/*.satz; do
  "$satz" --config . review-pack "$pack" --format text --out - > tmp/review-pack.txt 2>&1 \
    || fail "$(basename "$pack") does not clear the bar:\n$(cat tmp/review-pack.txt)"
done

step "each … as writes a second resource per entry under its own label, and a condition leaves an attribute, a block and a resource out"
rm -rf tmp/ext && mkdir -p tmp/ext/satz
cat > tmp/ext/config.toml <<EXTEOF
yaml_dir = "satz"
hcl_dir = "hcl"
include_dirs = [".", "satz"]
schema_dir = "$root/tests/schemas"
tf_tool = "tofu"
provider_version = "7.14.1"
EXTEOF
ext_estate() { # $1 use_key
  cat <<EXTEOF
estate ext

params {
  customer_organization_id = "123456789012"
  customer_id              = "C0example"
  customer_domain          = "example.com"
  infra_project_name       = "acme-infra-001"
  use_key                  = $1
  key_name                 = "projects/acme-infra-001/locations/europe/keyRings/r/cryptoKeys/k"
  spaces = [
    { id = "hr" viewers = "acme-hr-viewers" editors = "acme-hr-editors" email = "hr@example.com" },
    { id = "it" viewers = "acme-it-viewers" editors = "acme-it-editors" email = "" },
  ]
}

terraform {
  backend {
    local { path = "terraform.tfstate" }
  }
}

google_cloud_identity_group {
  each spaces by id as "{each.id}_viewers" {
    email        = "{each.viewers}@{customer_domain}"
    display_name = "{each.id} viewers"
  }
  each spaces by id as "{each.id}_editors" {
    email        = "{each.editors}@{customer_domain}"
    display_name = "{each.id} editors"
  }
}

google_storage_bucket {
  each spaces by id {
    name     = "acme-{each.id}"
    project  = infra_project_name
    location = "EU"
    encryption when use_key {
      default_kms_key_name = key_name
    }
    labels        = { owner = "{each.email}" } when each.email
    force_destroy = true when not use_key
  }
  extra when use_key {
    name     = "acme-extra"
    project  = infra_project_name
    location = "EU"
  }
}
EXTEOF
}
ext_estate false > tmp/ext/satz/e.satz
"$satz" --config tmp/ext/config.toml transpile e.satz > tmp/ext/off.txt 2>&1 || fail "the estate does not transpile:\n$(cat tmp/ext/off.txt)"
for label in hr_viewers hr_editors it_viewers it_editors; do
  grep -q "resource \"google_cloud_identity_group\" \"$label\"" tmp/ext/hcl/main.tf || fail "each … as did not write google_cloud_identity_group.$label"
done
grep -q 'default_kms_key_name\|"google_storage_bucket" "extra"' tmp/ext/hcl/main.tf && fail "a condition on a false param wrote its block or its resource"
[ "$(grep -c 'force_destroy = true' tmp/ext/hcl/main.tf)" = 2 ] || fail "when not on a false param did not write the attribute for both entries"
[ "$(grep -c '"owner" = ' tmp/ext/hcl/main.tf)" = 1 ] || fail "when each.email did not write the attribute for exactly the entry that carries it"
ext_estate true > tmp/ext/satz/e.satz
"$satz" --config tmp/ext/config.toml transpile e.satz > tmp/ext/on.txt 2>&1 || fail "the estate does not transpile with the param on:\n$(cat tmp/ext/on.txt)"
[ "$(grep -c 'default_kms_key_name' tmp/ext/hcl/main.tf)" = 2 ] || fail "a condition on a true param did not write its block for both entries"
grep -q '"google_storage_bucket" "extra"' tmp/ext/hcl/main.tf || fail "a condition on a true param did not write the labeled resource"
grep -q 'force_destroy' tmp/ext/hcl/main.tf && fail "when not on a true param wrote the attribute"
ext_refused() { # $1 what to replace, $2 with what, $3 what the refusal says
  ext_estate true | python3 -c 'import sys; s=sys.stdin.read(); a,b=sys.argv[1],sys.argv[2]; assert a in s, a; sys.stdout.write(s.replace(a,b,1))' "$1" "$2" > tmp/ext/satz/x.satz
  if "$satz" --config tmp/ext/config.toml transpile x.satz --check > tmp/ext/x.txt 2>&1; then fail "accepted: $2"; fi
  grep -qF "$3" tmp/ext/x.txt || fail "the refusal of \`$2\` must say \`$3\`:\n$(cat tmp/ext/x.txt)"
}
ext_refused 'as "{each.id}_viewers"' 'as "viewers"' 'is the label of an earlier entry too'
ext_refused 'as "{each.id}_viewers"' 'as "{customer_id}_{each.id}"' 'the label reads the param `customer_id`'
ext_refused 'as "{each.id}_viewers"' 'as "1{each.id}"' 'is no label'
ext_refused 'encryption when use_key {' 'encryption when nobody_declared {' 'unknown param `nobody_declared`'
ext_refused 'extra when use_key {' 'extra when each.id {' 'this stands in no `each`'
ext_refused 'labels        = { owner = "{each.email}" } when each.email' 'labels        = { owner = "x" env = "y" when use_key }' 'inside an object that is a value'

step "import, state shape"
"$satz" --config . import state.json -o imported-state.satz --verbose | tee tmp/import-state.txt
grep -q 'skipped' tmp/import-state.txt || fail "the skipped report did not print"
"$satz" --config . transpile imported-state.satz --output "$PWD/tmp/imported-state-hcl"
"$satz" fmt --check yaml/imported-state.satz || fail "import wrote an estate that is not in the canonical layout"
grep -q 'import {' tmp/imported-state-hcl/imports.tf || fail "state import produced no import blocks"
grep -q 'id = "organizations/123456789012/policies/compute.skipDefaultNetworkCreation"' tmp/imported-state-hcl/imports.tf || fail "the interpolated import id did not reach imports.tf as the literal"
"$satz" --config . import state.json --customer-shortname acme -o imported-state-named.satz > /dev/null 2>&1 || fail "import with --customer-shortname failed"
grep -qE '^  customer_shortname += "acme"$' yaml/imported-state-named.satz || fail "--customer-shortname did not win over the inference"

step "import, state shape: a state that names no organization is refused, and --organization names it"
# the same state with its organization taken out: folders and projects only,
# the top folder's parent a folder outside the state
python3 - <<'PY'
import json, pathlib

state = json.loads(pathlib.Path("state.json").read_text())
resources = []
for r in state["values"]["root_module"]["resources"]:
    if r["type"] not in ("google_folder", "google_project"):
        continue
    if r["type"] == "google_folder":
        r["values"]["parent"] = "folders/222222222"
    resources.append(r)
state["values"]["root_module"]["resources"] = resources
pathlib.Path("tmp/state-no-org.json").write_text(json.dumps(state))
PY
if "$satz" --config . import tmp/state-no-org.json --from state -o imported-no-org.satz >tmp/import-no-org.txt 2>&1; then
  fail "a state that names no organization must be refused"
fi
grep -q 'no organization id' tmp/import-no-org.txt || fail "the refusal did not say what is missing:\n$(cat tmp/import-no-org.txt)"
grep -q -- '--organization' tmp/import-no-org.txt || fail "the refusal did not say how to supply it:\n$(cat tmp/import-no-org.txt)"
[ -f yaml/imported-no-org.satz ] && fail "a refused import wrote an estate"
"$satz" --config . import tmp/state-no-org.json --from state --organization 123456789012 -o imported-no-org.satz >/dev/null 2>&1 \
  || fail "the same state with --organization must import"
grep -qE '^  customer_organization_id += "123456789012"$' yaml/imported-no-org.satz \
  || fail "--organization did not reach the estate's params"
# the flag names what the state does not carry, never what it contradicts
if "$satz" --config . import state.json --organization 222222222222 -o imported-conflict.satz >tmp/import-conflict.txt 2>&1; then
  fail "--organization against a state that names another organization must be refused"
fi
grep -q '123456789012' tmp/import-conflict.txt || fail "the refusal did not name the organization the state carries:\n$(cat tmp/import-conflict.txt)"
if "$satz" --config . import organizations/123456789012 --organization 123456789012 >tmp/import-org-flag.txt 2>&1; then
  fail "--organization must be refused on the live shape"
fi
grep -q 'applies to the state and hcl shapes' tmp/import-org-flag.txt \
  || fail "the live refusal did not say which shape --organization belongs to:\n$(cat tmp/import-org-flag.txt)"

step "import --generate-unmapped: the fallback is the live shape's, plain or --into; the other shapes say so"
if "$satz" --config . import state.json --generate-unmapped >tmp/gen-state.txt 2>&1; then
  fail "--generate-unmapped must be refused on the state shape"
fi
grep -q 'applies to the live shape' tmp/gen-state.txt || fail "the state refusal did not say which shape it belongs to:\n$(cat tmp/gen-state.txt)"
grep -q 'hcl shape' tmp/gen-state.txt || fail "the state refusal did not name the shape that reads existing .tf:\n$(cat tmp/gen-state.txt)"
if "$satz" --config . import tf --generate-unmapped >tmp/gen-hcl.txt 2>&1; then
  fail "--generate-unmapped must be refused on the hcl shape"
fi
grep -q -- '-generate-config-out' tmp/gen-hcl.txt || fail "the hcl refusal did not say that this shape already reads that output:\n$(cat tmp/gen-hcl.txt)"
# The delta import takes the flag: offline the run gets as far as its first live
# call — switching on the APIs its reads call in the estate's infrastructure
# project — and stops there for want of a sign-in, which is what this can
# assert. The generated file itself needs a live object to read (§12.2).
if GOOGLE_APPLICATION_CREDENTIALS=/nonexistent CLOUDSDK_CONFIG=/nonexistent \
  "$satz" --config . import organizations/123456789012 --into smoke.satz --generate-unmapped >tmp/gen-into.txt 2>&1; then
  fail "a delta import must not succeed with nobody signed in:\n$(cat tmp/gen-into.txt)"
fi
grep -q 'do not go together' tmp/gen-into.txt && fail "--generate-unmapped and --into are refused together again:\n$(cat tmp/gen-into.txt)"
grep -q "the APIs the import's reads call are not on corp-infra-001" tmp/gen-into.txt \
  || fail "the delta import did not start with --generate-unmapped:\n$(cat tmp/gen-into.txt)"
grep -qi 'credential\|token\|auth\|sign' tmp/gen-into.txt \
  || fail "the delta import stopped for a reason other than the sign-in:\n$(cat tmp/gen-into.txt)"
[ -d yaml/imported-state-generate ] && fail "a refused run wrote a scratch directory"
ls yaml | grep -q -- '-generate$' && fail "a run that reached no provider wrote a scratch directory"
ls yaml | grep -q -- '-generated.satz' && fail "a run that reached no provider wrote a generated estate"

step "import --as: the live sweep is told which estate's service account to read as"
# smoke.satz runs in local mode and impersonates nobody: --as would read as the
# caller while naming the estate, so it is refused before anything is swept.
if "$satz" --config . import organizations/123456789012 --as smoke.satz >tmp/import-as-local.txt 2>&1; then
  fail "--as on a local-mode estate must be refused"
fi
grep -q 'runs in local mode' tmp/import-as-local.txt \
  || fail "the --as refusal did not say the estate runs in local mode:\n$(cat tmp/import-as-local.txt)"
# The same estate in cloud mode names an account. Offline the run gets as far as
# its first live call — the APIs its reads call, in the estate's infrastructure
# project — and stops there for want of a sign-in, which is what this can
# assert; the binding itself is unit-tested against a fixture estate
# (`import_identity`, src/main.rs).
sed 's/deployment_mode *= *"local"/deployment_mode = "cloud"/' yaml/smoke.satz > yaml/smoke-cloud.satz
if GOOGLE_APPLICATION_CREDENTIALS=/nonexistent CLOUDSDK_CONFIG=/nonexistent \
  "$satz" --config . import organizations/123456789012 --as smoke-cloud.satz >tmp/import-as.txt 2>&1; then
  fail "a sweep must not succeed with nobody signed in:\n$(cat tmp/import-as.txt)"
fi
grep -q "the APIs the import's reads call are not on" tmp/import-as.txt \
  || fail "--as did not reach the live sweep:\n$(cat tmp/import-as.txt)"
grep -qi 'credential\|token\|auth\|sign' tmp/import-as.txt \
  || fail "the sweep stopped for a reason other than the sign-in:\n$(cat tmp/import-as.txt)"
# the scope must be the estate's organization or inside it
if "$satz" --config . import organizations/222222222222 --as smoke-cloud.satz >tmp/import-as-other.txt 2>&1; then
  fail "--as must refuse a scope outside the estate's organization"
fi
grep -q 'is bound to organizations/123456789012' tmp/import-as-other.txt \
  || fail "the refusal did not name the estate's organization:\n$(cat tmp/import-as-other.txt)"
rm -f yaml/smoke-cloud.satz
# --into names the estate already, so the two together are refused, not reconciled
if "$satz" --config . import organizations/123456789012 --as smoke.satz --into smoke.satz >tmp/import-as-into.txt 2>&1; then
  fail "--as and --into must be refused together"
fi
grep -q 'cannot be used with' tmp/import-as-into.txt \
  || fail "the two flags are not refused together:\n$(cat tmp/import-as-into.txt)"
# the shapes that read a file call no Google API, so there is nobody to be
if "$satz" --config . import state.json --as smoke.satz >tmp/import-as-state.txt 2>&1; then
  fail "--as must be refused on the state shape"
fi
grep -q 'applies to the live shape' tmp/import-as-state.txt \
  || fail "the state refusal did not say which shape --as belongs to:\n$(cat tmp/import-as-state.txt)"

step "a YAML estate is refused by name, with the release that reads it"
printf 'variables:\n  a: &a 1\n' > tmp/old-estate.yaml
if "$satz" --config . import tmp/old-estate.yaml >tmp/yaml-refusal.txt 2>&1; then
  fail "satz import must refuse a YAML-dialect file"
fi
grep -q 'pre-Satz YAML dialect' tmp/yaml-refusal.txt || fail "the refusal did not name the dialect:\n$(cat tmp/yaml-refusal.txt)"
grep -q -- '--tag v' tmp/yaml-refusal.txt || fail "the refusal did not name the release that converts:\n$(cat tmp/yaml-refusal.txt)"
if "$satz" --config . transpile tmp/old-estate.yaml >tmp/yaml-transpile.txt 2>&1; then
  fail "transpile must refuse a YAML-dialect estate"
fi
grep -q 'pre-Satz YAML dialect' tmp/yaml-transpile.txt || fail "transpile's refusal did not name the dialect:\n$(cat tmp/yaml-transpile.txt)"

step "import, hcl shape: literal resources become Satz, positional ones wrap; --wrap-all wraps every block"
# --wrap-all translates nothing, so nothing names the organization but the flag
if "$satz" --config . import tf --wrap-all -o imported-hcl.satz >tmp/import-hcl-no-org.txt 2>&1; then
  fail "--wrap-all without --organization must be refused"
fi
grep -q -- '--organization <n>' tmp/import-hcl-no-org.txt || fail "the refusal did not name the flag:\n$(cat tmp/import-hcl-no-org.txt)"
"$satz" --config . import tf --wrap-all --organization 123456789012 -o imported-hcl.satz --verbose | tee tmp/import-hcl.txt
grep -q 'wrapped verbatim' tmp/import-hcl.txt || fail "hcl import printed no summary"
"$satz" --config . transpile imported-hcl.satz --output "$PWD/tmp/imported-hcl-hcl" 2>&1 | tee tmp/transpile-hcl.txt
grep -q 'resource "google_storage_bucket" "logs"' tmp/imported-hcl-hcl/main.tf || fail "the wrapped bucket did not reach main.tf"
grep -q 'raw HCL passthrough' tmp/transpile-hcl.txt || fail "passthrough blocks must be announced"
"$satz" --config . import tf -o imported-hcl2.satz --verbose | tee tmp/import-hcl2.txt
grep -q '9 block(s) translated' tmp/import-hcl2.txt || fail "folder, project, service, grants and buckets should translate, the count over a list as two:\n$(cat tmp/import-hcl2.txt)"
grep -q '3 promoted to params or local values' tmp/import-hcl2.txt || fail "both variables and the locals block should be promoted, not wrapped:\n$(cat tmp/import-hcl2.txt)"
grep -q 'no longer write the `depends_on`' tmp/import-hcl2.txt || fail "the dropped ordering edges were not reported:\n$(cat tmp/import-hcl2.txt)"
grep -q 'ordering   google_project_iam_member' tmp/import-hcl2.txt || fail "--verbose did not name the dropped edge:\n$(cat tmp/import-hcl2.txt)"
! grep -q 'depends_on' yaml/imported-hcl2.satz || fail "an ordering edge reached the estate; satz derives ordering itself"
"$satz" fmt --check yaml/imported-hcl2.satz || fail "the hcl import wrote a file that is not in the canonical layout"
! grep -q 'count.index' yaml/imported-hcl2.satz || fail "count.index reached the estate"
grep -q '^google_folder {' yaml/imported-hcl2.satz || fail "no translated folder in the estate"
"$satz" --config . transpile imported-hcl2.satz --output "$PWD/tmp/imported-hcl2-hcl" 2>&1 | tee tmp/transpile-hcl2.txt
grep -q 'lifecycle_rule {' tmp/imported-hcl2-hcl/main.tf || fail "the translated bucket lost its lifecycle_rule"
grep -q 'name *= *"corp-logs-001"' tmp/imported-hcl2-hcl/main.tf || fail "the promoted param did not resolve back to the source's literal"
grep -q 'resource "google_organization_iam_member"' tmp/imported-hcl2-hcl/main.tf || fail "the organization grant was not written"
grep -q 'resource "google_storage_bucket_iam_member" "iam_group_gcp_auditors_example_com_' tmp/imported-hcl2-hcl/main.tf || fail "the pinned bucket grant did not write"
grep -q 'provider *= *google-beta.google-beta' tmp/imported-hcl2-hcl/main.tf || fail "the translated bucket lost the provider alias it carried"
if command -v tofu >/dev/null 2>&1; then
  (cd tmp/imported-hcl2-hcl && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color)
fi
# the shape vendors generate for a customer to apply: the organization asked for
# with no default, the provider's project built from it, `element(list,
# count.index)`, one API listed twice, an authoritative grant that stays verbatim
"$satz" --config . import tf-handwritten --organization 123456789012 -o imported-handwritten.satz --verbose | tee tmp/import-handwritten.txt
grep -q '6 block(s) translated' tmp/import-handwritten.txt || fail "the project, three services, the service account and the role should translate:\n$(cat tmp/import-handwritten.txt)"
grep -q 'the repeat is folded, 3 resource(s) for 4 entries' tmp/import-handwritten.txt || fail "the repeated API was not folded with a note:\n$(cat tmp/import-handwritten.txt)"
grep -q 'org_id *= *customer_organization_id' yaml/imported-handwritten.satz || fail "the organization variable was not bound to the organization"
"$satz" fmt --check yaml/imported-handwritten.satz || fail "the hcl import wrote a file that is not in the canonical layout"
"$satz" --config . transpile imported-handwritten.satz --output "$PWD/tmp/imported-handwritten-hcl" >tmp/transpile-handwritten.txt 2>&1 \
  || fail "the imported estate must transpile:\n$(cat tmp/transpile-handwritten.txt)"
grep -A3 'resource "google_service_account" "onboarding"' tmp/imported-handwritten-hcl/main.tf | grep -q 'google.project_infra' \
  || fail "the service account that named no project did not land in the provider's default project"
grep -q 'region *= *"europe-west3"' tmp/imported-handwritten-hcl/providers.tf || fail "the provider's default region was not carried"
grep -q 'project = local.infra_project_id' tmp/imported-handwritten-hcl/main.tf || fail "the provider the verbatim grant uses was not carried"
"$satz" --config . import tf-handwritten --wrap-all --organization 123456789012 -o imported-handwritten-all.satz >tmp/import-handwritten-all.txt 2>&1 \
  || fail "--wrap-all must carry the same input:\n$(cat tmp/import-handwritten-all.txt)"
grep -q 'It is applied as written;' yaml/imported-handwritten-all.satz || fail "--wrap-all dropped a provider block it could carry"
"$satz" --config . transpile imported-handwritten-all.satz --output "$PWD/tmp/imported-handwritten-all-hcl" >/dev/null 2>&1 \
  || fail "the --wrap-all estate must transpile"
if command -v tofu >/dev/null 2>&1; then
  for d in imported-handwritten-hcl imported-handwritten-all-hcl; do
    (cd "tmp/$d" && tofu init -backend=false -input=false -no-color >/dev/null && tofu validate -no-color)
  done
fi

step "import, hcl shape: a reference across the translated/verbatim boundary refuses and writes nothing"
if "$satz" --config . import tf-crossing -o imported-crossing.satz >tmp/import-crossing.txt 2>&1; then
  fail "the import must refuse a reference from a translated block to a wrapped one:\n$(cat tmp/import-crossing.txt)"
fi
grep -q 'so nothing was written' tmp/import-crossing.txt || fail "the refusal did not say that nothing was written:\n$(cat tmp/import-crossing.txt)"
grep -q 'references `google_storage_bucket.state`, which stays verbatim' tmp/import-crossing.txt || fail "the refusal did not name both sides:\n$(cat tmp/import-crossing.txt)"
grep -q -- '--wrap-all' tmp/import-crossing.txt || fail "the refusal did not say what to do:\n$(cat tmp/import-crossing.txt)"
[ ! -f yaml/imported-crossing.satz ] || fail "the refused import wrote an estate"
"$satz" --config . import tf-crossing --wrap-all --organization 123456789012 -o imported-crossing.satz >tmp/import-crossing-wrapped.txt 2>&1 \
  || fail "--wrap-all must still carry the same input:\n$(cat tmp/import-crossing-wrapped.txt)"
"$satz" --config . transpile imported-crossing.satz --output "$PWD/tmp/imported-crossing-hcl" >/dev/null 2>&1 \
  || fail "the --wrap-all estate must transpile"

step "scan: Checkov over the transpiled estate, findings pointed at the Satz source"
# Checkov is a stand-in on PATH that prints a report: the scanner is not what this
# judges, and the MCP step below reuses it.
mkdir -p tmp/fake-checkov
python3 - <<'PYEOF'
import json
report = {"check_type": "terraform", "results": {"failed_checks": [
    {"check_id": "CKV_GCP_62", "check_name": "Bucket should log access", "resource": "google_storage_bucket.state",
     "file_path": "/main.tf", "file_line_range": [1, 2], "guideline": None}]},
    "summary": {"passed": 3, "failed": 1, "skipped": 0, "parsing_errors": 0, "resource_count": 4, "checkov_version": "3.2.0"}}
open("tmp/checkov-fixture.json", "w").write(json.dumps(report))
PYEOF
printf '#!/bin/sh\ncat "%s/tmp/checkov-fixture.json"\nexit 1\n' "$PWD" > tmp/fake-checkov/checkov
chmod +x tmp/fake-checkov/checkov
PATH="$PWD/tmp/fake-checkov:$PATH" "$satz" --config . scan smoke.satz > tmp/scan.txt 2>&1 || true
grep -q '^scan: Checkov' tmp/scan.txt || fail "scan printed no summary:\n$(cat tmp/scan.txt)"
grep -q 'declared at' tmp/scan.txt || fail "findings were not pointed at the Satz source:\n$(cat tmp/scan.txt)"
PATH="$PWD/tmp/fake-checkov:$PATH" "$satz" --config . scan smoke.satz --format json > tmp/scan.json 2>/dev/null || true
python3 - <<'PY' || fail "scan --format json is not the report as data:\n$(cat tmp/scan.json)"
import json
d = json.load(open("tmp/scan.json"))
assert d["failed"] == len(d["findings"]) > 0, d
assert all(f["check_id"] and f["resource"] for f in d["findings"]), d
assert any(f.get("declared_at") for f in d["findings"]), d
PY
"$satz" --config . scan --format json > tmp/scan-noestate.txt 2>&1 && fail "scan --format json ran without an estate"
grep -q 'needs the estate' tmp/scan-noestate.txt || fail "scan --format json without an estate did not say what it needs:\n$(cat tmp/scan-noestate.txt)"
PATH="$PWD/tmp/fake-checkov:$PATH" "$satz" --config . report-compliance cis-gcp-4.0 smoke.satz --no-live --checkov --format markdown --out tmp/evidence.md >/dev/null 2>&1 || fail "report-compliance --checkov failed"
grep -q '| Checkov |' tmp/evidence.md || fail "the evidence report has no Checkov column"

step "adopt, offline dry run must refuse when nobody is signed in rather than guess (folders AND projects)"
for t in google_folder google_project; do
  if GOOGLE_APPLICATION_CREDENTIALS=/nonexistent "$satz" --config . adopt smoke.satz --only $t >tmp/adopt.txt 2>&1; then
    fail "adopt --only $t must not succeed with nobody signed in — a project is a live existence check, never a derived id:\n$(cat tmp/adopt.txt)"
  fi
  grep -qi 'credential\|token\|auth\|sign' tmp/adopt.txt || fail "adopt --only $t failed for a reason other than the sign-in:\n$(cat tmp/adopt.txt)"
done

step "bootstrap --dry-run: offline-safe, the plan prints, the skipped prerequisites check is NAMED"
GOOGLE_APPLICATION_CREDENTIALS=/nonexistent "$satz" --config . bootstrap smoke.satz --dry-run > tmp/boot-dry.txt 2>&1 \
  || fail "bootstrap --dry-run must exit 0 with nobody signed in:\n$(cat tmp/boot-dry.txt)"
grep -q -- '--- Bootstrap Plan ---' tmp/boot-dry.txt || fail "the plan did not print:\n$(cat tmp/boot-dry.txt)"
grep -q 'prerequisites check: SKIPPED' tmp/boot-dry.txt || fail "a prerequisites check that did not run must say so, never pass silently:\n$(cat tmp/boot-dry.txt)"
GOOGLE_APPLICATION_CREDENTIALS=/nonexistent "$satz" --config . bootstrap smoke.satz --dry-run --no-default-grants \
  > tmp/boot-nogrants.txt 2>&1 || fail "bootstrap --no-default-grants must be accepted:\n$(cat tmp/boot-nogrants.txt)"

step "the root help is grouped, on every path that prints it, and the globals have their own heading"
# clap cannot group subcommands, so satz renders the root help itself. Four
# invocations reach that renderer and all four must produce the same groups.
for form in "--help" "-h" "help" ""; do
  # shellcheck disable=SC2086
  out=$(COLUMNS=80 "$satz" $form 2>&1)
  # grep reads the variable itself: `printf … | grep -q` fails under pipefail when
  # grep stops at the match while printf is still writing (SIGPIPE)
  for heading in "Estate:" "HCL:" "Presets:" "Policies:" "Compliance and audit:" "Tool:"; do
    grep -qx "$heading" <<<"$out" \
      || fail "\`satz ${form:-<no args>}\` has no '$heading' section — the grouped root help did not render"
  done
  grep -qx 'Global options:' <<<"$out" \
    || fail "\`satz ${form:-<no args>}\`: the globals lost their own heading"
done
# a command lands under its group, not just anywhere in the output
COLUMNS=80 "$satz" --help > tmp/help-root-80.txt 2>&1
awk '/^Policies:/{f=1;next} /^[A-Z].*:$/{f=0} f' tmp/help-root-80.txt > tmp/help-root-policies.txt
grep -q 'adopt-org-policies' tmp/help-root-policies.txt || fail "adopt-org-policies is not listed under Policies"
awk '/^HCL:/{f=1;next} /^[A-Z].*:$/{f=0} f' tmp/help-root-80.txt > tmp/help-root-hcl.txt
grep -q 'hcl-init' tmp/help-root-hcl.txt || fail "hcl-init is not listed under HCL"

step "update-prerequisites: the estate declares the roles and APIs its own types need, and the write closes a gap"
"$satz" --config . update-prerequisites smoke.satz > tmp/prereq.txt 2>&1 || fail "the smoke estate misses a prerequisite:\n$(cat tmp/prereq.txt)"
grep -q '^missing: none' tmp/prereq.txt || fail "update-prerequisites did not report the roles complete:\n$(cat tmp/prereq.txt)"
grep -q '^missing APIs: none' tmp/prereq.txt || fail "update-prerequisites did not report the APIs complete:\n$(cat tmp/prereq.txt)"
# a complete estate is not edited by a run that finds nothing
cmp -s yaml/smoke.satz "$root/tests/smoke/yaml/smoke.satz" || fail "update-prerequisites edited a complete estate"
# A gap in BOTH halves: the storage role and the monitoring API go, and the
# estate still has a bucket and alert policies.
grep -v '"roles/storage.admin",' yaml/smoke.satz | grep -v '"monitoring.googleapis.com",' > tmp/prereq-gap.satz
cp tmp/prereq-gap.satz tmp/prereq-gap-before.satz
"$satz" --config . transpile tmp/prereq-gap.satz --check > tmp/prereq-warn.txt 2>&1 || fail "a role gap failed the transpile at the default level:\n$(cat tmp/prereq-warn.txt)"
grep -q 'roles/storage.admin at the organization — for google_storage_bucket' tmp/prereq-warn.txt \
  || fail "the warning does not name the role and the type:\n$(cat tmp/prereq-warn.txt)"
grep -q 'monitoring.googleapis.com on corp-infra-001 — needed by google_monitoring_alert_policy' tmp/prereq-warn.txt \
  || fail "the warning does not name the API, the project it is billed to and the type:\n$(cat tmp/prereq-warn.txt)"
if "$satz" --config . --validation error transpile tmp/prereq-gap.satz --check > tmp/prereq-err.txt 2>&1; then
  fail "--validation error transpiled an estate with a role gap"
fi
grep -q 'roles/storage.admin' tmp/prereq-err.txt || fail "the refusal does not name the role:\n$(cat tmp/prereq-err.txt)"
"$satz" --config . --validation none transpile tmp/prereq-gap.satz --check > tmp/prereq-none.txt 2>&1
if grep -q 'lacks roles' tmp/prereq-none.txt; then fail "--validation none still checked roles"; fi
if "$satz" --config . update-prerequisites tmp/prereq-gap.satz --report-only > tmp/prereq-dry.txt 2>&1; then
  fail "--report-only exited 0 on a gap:\n$(cat tmp/prereq-dry.txt)"
fi
# one role and one API, counted together: a prerequisite is a prerequisite
grep -q '2 prerequisite(s) missing' tmp/prereq-dry.txt || fail "--report-only does not count both halves of the gap:\n$(cat tmp/prereq-dry.txt)"
# declaring an API does not switch it on: the report prints the line that does
grep -q 'gcloud services enable monitoring.googleapis.com --project corp-infra-001' tmp/prereq-dry.txt \
  || fail "the report does not print the command that enables the API it would declare:\n$(cat tmp/prereq-dry.txt)"
cmp -s tmp/prereq-gap.satz tmp/prereq-gap-before.satz || fail "--report-only edited the estate"
"$satz" --config . update-prerequisites tmp/prereq-gap.satz > tmp/prereq-write.txt 2>&1 || fail "the write failed:\n$(cat tmp/prereq-write.txt)"
grep -q 'wrote roles/storage.admin in google_organization_iam_member' tmp/prereq-write.txt \
  || fail "update-prerequisites did not write the role:\n$(cat tmp/prereq-write.txt)"
"$satz" fmt --check tmp/prereq-gap.satz || fail "the write left a formatted estate unformatted"
[ "$(grep -c '^google_organization_iam_member {' tmp/prereq-gap.satz)" = 1 ] || fail "update-prerequisites added a second grant block"
"$satz" --config . update-prerequisites tmp/prereq-gap.satz --report-only > /dev/null 2>&1 || fail "a gap survived the write"
"$satz" update-prerequisites --format json > tmp/prereq-table.json
python3 - <<'PYEOF' || fail "update-prerequisites --format json did not print the table"
import json
t = json.load(open("tmp/prereq-table.json"))
assert t["read"], "no read entries"
row = t["types"]["google_project"]
# both halves of a prerequisite, per type: what it takes to be allowed, and what
# has to be switched on
assert any(e["roles"] == ["roles/resourcemanager.projectCreator"] for e in row["roles"]), row["roles"]
assert "cloudresourcemanager.googleapis.com" in row["apis"], row["apis"]
assert t["types"]["google_billing_budget"]["apis"] == ["billingbudgets.googleapis.com"], t["types"]["google_billing_budget"]
PYEOF

step "plan/apply replace an organization policy the state holds with rules and the estate declares reset"
# After adopt moves a legacy twin onto its -superseded address, the state holds its
# rules under a declaration that says reset; updating that in place is refused by
# the API. A stand-in tool shows what satz hands to tofu.
mkdir -p tmp/reset/hcl/.terraform
# an initialized backend is its record, not the folder alone
echo '{}' > tmp/reset/hcl/.terraform/terraform.tfstate
cat > tmp/reset/config.toml <<EOF
yaml_dir = "."
hcl_dir = "hcl"
tf_tool = "$root/tests/smoke/scripts/fake-tofu.sh"
EOF
cat > tmp/reset/hcl/main.tf <<'EOF'
resource "google_org_policy_policy" "twin_superseded" {
  name   = "organizations/123456789012/policies/compute.vmCanIpForward"
  parent = "organizations/123456789012"
  spec {
    reset = true
  }
}
resource "google_org_policy_policy" "kept" {
  name   = "organizations/123456789012/policies/compute.managed.vmCanIpForward"
  parent = "organizations/123456789012"
  spec {
    rules {
      enforce = "TRUE"
    }
  }
}
EOF
cat > tmp/reset/state.json <<'EOF'
{"values": {"root_module": {"resources": [
  {"address": "google_org_policy_policy.twin_superseded", "mode": "managed", "type": "google_org_policy_policy",
   "values": {"id": "organizations/123456789012/policies/compute.vmCanIpForward", "spec": [{"reset": false, "rules": [{"enforce": "TRUE"}]}]}},
  {"address": "google_org_policy_policy.kept", "mode": "managed", "type": "google_org_policy_policy",
   "values": {"id": "organizations/123456789012/policies/compute.managed.vmCanIpForward", "spec": [{"reset": false, "rules": [{"enforce": "TRUE"}]}]}}
]}}}
EOF
export FAKE_TOFU_STATE="$PWD/tmp/reset/state.json"
"$satz" --config tmp/reset/config.toml apply -auto-approve > tmp/reset/apply.txt 2>&1 || fail "satz apply failed:\n$(cat tmp/reset/apply.txt)"
grep -q '^fake-tofu apply -auto-approve -replace=google_org_policy_policy.twin_superseded$' tmp/reset/apply.txt \
  || fail "apply did not replace the twin:\n$(cat tmp/reset/apply.txt)"
grep -q 'google_org_policy_policy.twin_superseded — the state holds it with rules' tmp/reset/apply.txt \
  || fail "apply did not say why it replaces:\n$(cat tmp/reset/apply.txt)"
if grep -q 'replace=google_org_policy_policy.kept' tmp/reset/apply.txt; then fail "a policy that keeps its rules was replaced"; fi
"$satz" --config tmp/reset/config.toml plan > tmp/reset/plan.txt 2>&1 || fail "satz plan failed:\n$(cat tmp/reset/plan.txt)"
grep -q '^fake-tofu plan -replace=google_org_policy_policy.twin_superseded$' tmp/reset/plan.txt \
  || fail "plan does not show the replace apply will make:\n$(cat tmp/reset/plan.txt)"
unset FAKE_TOFU_STATE

step "hcl-init: runs the tool's init in hcl_dir, and an estate among the arguments is refused with the command that works"
"$satz" --config tmp/reset/config.toml hcl-init -reconfigure > tmp/reset/init.txt 2>&1 \
  || fail "satz hcl-init failed:\n$(cat tmp/reset/init.txt)"
grep -q '^fake-tofu init -reconfigure$' tmp/reset/init.txt \
  || fail "hcl-init did not run the tool's init with its arguments:\n$(cat tmp/reset/init.txt)"
# the estate is not an argument for the tool: written like every other satz
# command it would reach `tofu init` as a positional and be refused there
if "$satz" --config tmp/reset/config.toml hcl-init smoke.satz > tmp/reset/init-estate.txt 2>&1; then
  fail "hcl-init handed a Satz estate to the tool:\n$(cat tmp/reset/init-estate.txt)"
fi
grep -q 'is a Satz estate' tmp/reset/init-estate.txt \
  || fail "hcl-init did not say what is wrong with the estate argument:\n$(cat tmp/reset/init-estate.txt)"
grep -q 'try: satz hcl-init' tmp/reset/init-estate.txt \
  || fail "the refusal does not name the command that works:\n$(cat tmp/reset/init-estate.txt)"

step "whoami: refuses when nobody is signed in, naming the fix; reads an impersonating sign-in file offline; answers for an estate"
if GOOGLE_APPLICATION_CREDENTIALS=/nonexistent "$satz" whoami --offline > tmp/who.txt 2>&1; then
  fail "whoami --offline must fail without a sign-in file:\n$(cat tmp/who.txt)"
fi
grep -q 'application-default login' tmp/who.txt || fail "whoami failure did not name the fix:\n$(cat tmp/who.txt)"
printf '{"type":"impersonated_service_account","service_account_impersonation_url":"https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/svc-iac@acme-infra-001.iam.gserviceaccount.com:generateAccessToken","quota_project_id":"acme-infra-001"}\n' > tmp/sign-in.json
GOOGLE_APPLICATION_CREDENTIALS="$PWD/tmp/sign-in.json" "$satz" whoami --offline > tmp/who2.txt 2>&1 \
  || fail "whoami --offline failed on a valid impersonating sign-in file:\n$(cat tmp/who2.txt)"
grep -q 'svc-iac@acme-infra-001' tmp/who2.txt || fail "impersonation target not shown:\n$(cat tmp/who2.txt)"
grep -q 'impersonated service account' tmp/who2.txt || fail "sign-in type not shown:\n$(cat tmp/who2.txt)"
grep -q 'quota project: acme-infra-001' tmp/who2.txt || fail "quota project not shown:\n$(cat tmp/who2.txt)"
# BOTH halves, always: the sign-in, and the account the runs become
grep -q '^runs as: *svc-iac@acme-infra-001.* — no estate given' tmp/who2.txt \
  || fail "without an estate, the runs-as line must name the sign-in and say no estate was given:\n$(cat tmp/who2.txt)"
grep -q 'not checked (--offline)' tmp/who2.txt \
  || fail "--offline must say the live checks were not made, never imply they passed:\n$(cat tmp/who2.txt)"
# Given an estate, it answers who the estate acts as, from the estate file alone.
sed -e 's/^\(  deployment_mode *= *\)"local"/\1"cloud"/' yaml/smoke.satz > tmp/who-cloud.satz
GOOGLE_APPLICATION_CREDENTIALS=/nonexistent "$satz" --config . whoami tmp/who-cloud.satz --offline > tmp/who3.txt 2>&1 \
  || fail "whoami <estate> failed with nobody signed in, but it reads the estate file only:\n$(cat tmp/who3.txt)"
grep -q '^runs as: *svc-iac-001@corp-infra-001.* — impersonated by ' tmp/who3.txt \
  || fail "whoami <estate> did not name the estate's service account and who impersonates it:\n$(cat tmp/who3.txt)"

step "an estate whose identity cannot be derived is refused by migrate and every command that binds it"
# Cloud mode without `svc_iac_account` names no account to run as: each command
# refuses, naming the estate and the reason, and nothing runs as the login instead.
# (bound empty rather than removed: the estate's grants reference the param)
sed -e 's/^\(  deployment_mode *= *\)"local"/\1"cloud"/' -e 's/^\(  svc_iac_account *= *\)"svc-iac-001"/\1""/' \
  yaml/smoke.satz > tmp/mode-noaccount.satz
grep -q '^  svc_iac_account *= *""$' tmp/mode-noaccount.satz || fail "the no-account fixture still names an account"
cp tmp/mode-noaccount.satz tmp/mode-noaccount.before
# (the refusal reaches stderr in its Debug form, quotes escaped: the pattern takes both)
reason='mode-noaccount\.satz:[0-9]+: `deployment_mode = \\?"cloud\\?"` without a value for `svc_iac_account`'
identity_refused() {  # <output> <what was run>
  grep -Eq "$reason" "$1" || fail "$2 does not name the estate and the reason:\n$(cat "$1")"
  grep -q 'satz cannot tell which identity this estate runs as, and runs nothing for it' "$1" \
    || fail "$2 does not say that the identity cannot be derived:\n$(cat "$1")"
}
if "$satz" --config . migrate tmp/mode-noaccount.satz --mode cloud > tmp/id-migrate.txt 2>&1; then
  fail "migrate switched an estate with no identity:\n$(cat tmp/id-migrate.txt)"
fi
identity_refused tmp/id-migrate.txt "migrate"
cmp -s tmp/mode-noaccount.satz tmp/mode-noaccount.before || fail "the refused migrate edited the estate"
# report-compliance and adopt bind the estate's service account before they read anything
if GOOGLE_APPLICATION_CREDENTIALS=/nonexistent "$satz" --config . report-compliance cis-gcp-4.0 tmp/mode-noaccount.satz --no-live \
    --format json --out tmp/id-report.json > tmp/id-report.txt 2>&1; then
  fail "report-compliance ran for an estate with no identity:\n$(cat tmp/id-report.txt)"
fi
identity_refused tmp/id-report.txt "report-compliance"
[ -e tmp/id-report.json ] && fail "the refused report-compliance wrote a report"
if GOOGLE_APPLICATION_CREDENTIALS=/nonexistent "$satz" --config . adopt tmp/mode-noaccount.satz > tmp/id-adopt.txt 2>&1; then
  fail "adopt ran for an estate with no identity:\n$(cat tmp/id-adopt.txt)"
fi
identity_refused tmp/id-adopt.txt "adopt"

step "the privacy gate judges tokens, not lines, and refuses an unusable range"
# the private-looking address is assembled at runtime so the fixture itself
# never carries a domain the gate would reject
printf 'contact ops@example.com or admin@%s.%s\n' "corp-private-host" "de" > tmp/leak.txt
if bash "$root/scripts/check-names.sh" tmp/leak.txt >tmp/gate.txt 2>&1; then fail "an allowed address on the same line shielded a private one"; fi
grep -q 'corp-private-host' tmp/gate.txt || fail "the gate did not name the private address:\n$(cat tmp/gate.txt)"
if bash "$root/scripts/check-names.sh" tmp/does-not-exist.txt >/dev/null 2>&1; then fail "a missing file passed the gate"; fi
if bash "$root/scripts/check-names.sh" --commits deadbeef..HEAD >tmp/gate2.txt 2>&1; then fail "an unusable commit range passed the gate"; fi

step "the privacy gate catches customer identifiers and lets vendor defaults through"
# Assembled at runtime so the fixture itself never carries a value the gate rejects.
pid="$(printf '%s-prod-infra-01' "kunde")"
{
  printf 'tenant = "%s-3d8e-4a56-9b1f-2c4d6e8a0b3c"\n' "7f9c2b41"
  printf 'pool   = "%s3d8e4a569b1f2c4d6e8a0b3c"\n' "7f9c2b41"
  printf 'project = "%s"\n' "$pid"
  printf 'path: projects/%s\n' "$pid"
} > tmp/ids.txt
if bash "$root/scripts/check-names.sh" tmp/ids.txt >tmp/ids-out.txt 2>&1; then fail "customer identifiers passed the gate:\n$(cat tmp/ids-out.txt)"; fi
for want in 'GUID' '32 hex' "projects/$pid" "project = \"$pid\""; do
  grep -q -- "$want" tmp/ids-out.txt || fail "the gate did not report $want:\n$(cat tmp/ids-out.txt)"
done
# and the values that must NOT be rejected: a vendor default, an example customer's
# project, and a value too short to be a project id at all
{
  printf 'issuer = "https://sts.windows.net/33e01921-4d64-4f8c-a055-5bdaffd5e33d"\n'
  printf 'audience = "api://d17a7d74-7e73-4e7d-bd41-8d9525e86cab"\n'
  printf 'project = "acme-infra-001"\n'
  printf 'project = "p"\n'
} > tmp/ok.txt
bash "$root/scripts/check-names.sh" tmp/ok.txt >tmp/ok-out.txt 2>&1 \
  || fail "the gate rejected a vendor default or a documented example:\n$(cat tmp/ok-out.txt)"

step "satz mcp: a client that never says hello is not an error"
# A request driver: send one, wait for its reply, send the next. A batch written
# straight into stdin is dispatched CONCURRENTLY by the server, so `satz_open`
# would race the calls that depend on it — and a racing gate is worse than none.
cat > tmp/mcp-drive.py <<'PYEOF'
import json
import subprocess
import sys

proc = subprocess.Popen(
    sys.argv[1:], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
    stderr=subprocess.DEVNULL, text=True, bufsize=1,
)
seen = []
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    proc.stdin.write(line + "\n")
    proc.stdin.flush()
    if "id" not in req:
        continue
    while True:
        resp = proc.stdout.readline()
        if not resp:
            sys.exit("the server closed the stream")
        seen.append(resp)
        try:
            if json.loads(resp).get("id") == req["id"]:
                break
        except json.JSONDecodeError:
            # Kept in the output on purpose: stdout IS the protocol, and the
            # caller asserts that every line parses.
            continue
proc.stdin.close()
proc.wait(timeout=120)
sys.stdout.write("".join(seen))
PYEOF

# The first thing anyone does to check the command is run it by hand. Closed stdin
# means the client hung up before `initialize`, which is not a failure — exiting
# non-zero there teaches an operator to distrust a server that is working.
if ! printf '' | "$satz" mcp --root . >tmp/mcp-eof.txt 2>&1; then
  fail "a closed stdin made satz mcp exit non-zero:\n$(cat tmp/mcp-eof.txt)"
fi
grep -q 'before the client said hello' tmp/mcp-eof.txt \
  || fail "the EOF message does not explain itself:\n$(cat tmp/mcp-eof.txt)"

step "satz mcp: a real handshake, a real tool call, and the capability gate"
# stdout IS the protocol here, so the assertion is that EVERY line parses as
# JSON-RPC — the version banner or an emitter warning would each be a
# corrupt stream rather than cosmetic noise.
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"satz_estates","arguments":{}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"smoke.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":9,"method":"resources/list","params":{}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":10,"method":"resources/read","params":{"uri":"satz://guide"}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"satz_require","arguments":{"estate":"smoke.satz","framework":"cis-gcp-4.0"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"satz_questions","arguments":{"estate":"showcase.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"satz_interview","arguments":{"estate":"showcase.satz","filter":"all"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"satz_interview","arguments":{"estate":"tmp/none.satz","create":true}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"satz_triage","arguments":{"estate":"smoke.satz","framework":"cis-gcp-4.0","prowler":"prowler.json"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"satz_report_compliance","arguments":{"estate":"smoke.satz","framework":"cis-gcp-4.0","no_live":true}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"satz_transpile","arguments":{"estate":"smoke.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"satz_require","arguments":{"estate":"../../../README.md","framework":"cis-gcp-4.0"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"satz_scan_checkov","arguments":{"estate":"smoke.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":16,"method":"tools/call","params":{"name":"satz_update_prerequisites","arguments":{"estate":"smoke.satz","report_only":true}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":17,"method":"tools/call","params":{"name":"satz_transpile_check","arguments":{"estate":"showcase.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":18,"method":"tools/call","params":{"name":"satz_transpile_check","arguments":{"estate":"tmp/refuse.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":19,"method":"tools/call","params":{"name":"satz_check_consumer","arguments":{"estate":"showcase.satz","dir":"consumer"}}}'
} > tmp/mcp-in.jsonl
# Satz text carries newlines and quotes, which do not survive a shell-quoted JSON
# line: python writes this one.
python3 - >> tmp/mcp-in.jsonl <<'PYEOF'
import json
text = 'estate e\n\nparams {\n  a  =  "1"\n}\n'
print(json.dumps({"jsonrpc": "2.0", "id": 20, "method": "tools/call",
                  "params": {"name": "satz_fmt", "arguments": {"text": text}}}))
PYEOF
# An estate that cannot transpile: it writes a reference to a folder nobody writes.
# The refusal must carry that message at its line, not only the sentence.
sed 's|name *= *"{customer_shortname}-audit-logs"|name = "${{google_folder.nope.name}}"|' yaml/showcase.satz > tmp/refuse.satz
grep -q 'google_folder.nope.name' tmp/refuse.satz || fail "the refusing fixture was not written"
python3 tmp/mcp-drive.py "$satz" mcp --root . < tmp/mcp-in.jsonl > tmp/mcp.jsonl 2>/dev/null || true
python3 - <<'PYEOF' || fail "the MCP handshake did not behave"
import json
lines = [l for l in open("tmp/mcp.jsonl") if l.strip()]
assert lines, "the server answered nothing"
msgs = {}
for l in lines:
    d = json.loads(l)          # every line must parse: stdout is the protocol
    if "id" in d:
        msgs[d["id"]] = d

assert msgs[1]["result"]["serverInfo"]["name"] == "satz", msgs[1]

# A client that only speaks MCP has no repository to read. The language guide has to
# travel with the server, and the instructions have to point at it — otherwise an
# agent knows how to CALL satz and not how to write the language the calls are about.
assert "resources" in msgs[1]["result"]["capabilities"], msgs[1]["result"]["capabilities"]
assert "satz://guide" in msgs[1]["result"].get("instructions", ""), "the instructions do not send the agent to the guide"
# An agent must also learn what it CANNOT do here, or it improvises around it —
# writing HCL by hand because `apply` is absent. MCP_PARITY renders both halves.
instructions = msgs[1]["result"]["instructions"]
assert "transpile -> satz_transpile" in instructions, instructions
assert "apply (it hands stdio to the tool" in instructions, instructions
uris = {r["uri"] for r in msgs[9]["result"]["resources"]}
assert {"satz://guide", "satz://reference", "satz://presets"} <= uris, uris
guide = msgs[10]["result"]["contents"][0]["text"]
assert guide.startswith("# satz llms"), guide[:80]
assert "Never edit `hcl/`" in guide, "the guide lost its hard rules"
tools = {t["name"]: t for t in msgs[2]["result"]["tools"]}
# EXACTLY these: a tool that ships without a step in this matrix is exercised by
# nothing, and `cargo test` only holds the list against MCP_PARITY and the docs
assert set(tools) == {"satz_require", "satz_check_presets", "satz_questions", "satz_interview", "satz_triage",
                      "satz_prowler",
                      "satz_transpile_check", "satz_transpile", "satz_report_compliance",
                      "satz_whoami", "satz_open", "satz_estates", "satz_scan_checkov",
                      "satz_remediation_items", "satz_remediation_annotate", "satz_adopt", "satz_get_presets",
                      "satz_update_prerequisites", "satz_merge_presets", "satz_restrict", "satz_review_preset", "satz_fmt",
                      "satz_presets", "satz_add_preset", "satz_add_entry", "satz_set_entry", "satz_remove_entry", "satz_remove_preset", "satz_check_consumer",
                      "satz_packs", "satz_get_pack", "satz_update_pack", "satz_detach_pack", "satz_review_pack",
                      "satz_pack_sources", "satz_publish_pack"}, sorted(tools)

# The server holds no estate until a client opens one, so it has to be able to
# say which ones it could open — otherwise the first call is a guess at a path.
found = msgs[11]["result"]["structuredContent"]
assert any(e["estate"].endswith("smoke.satz") for e in found["estates"]), found
assert any(e["deployment_mode"] == "local" for e in found["estates"]), found
# satz_fmt: text in, canonical text out, and satz wrote no file
fmt = msgs[20]["result"]["structuredContent"]
assert fmt["changed"] is True, fmt
assert fmt["formatted"] == 'estate e\n\nparams {\n  a = "1"\n}\n', fmt["formatted"]

opened = msgs[12]["result"]["structuredContent"]
assert opened["estate"].endswith("smoke.satz"), opened
assert opened["deployment_mode"] == "local", opened
# A local-mode estate impersonates nothing: the calls ARE the signed-in person.
assert opened["runs_as"] is None, opened

# Every data tool publishes an OUTPUT SCHEMA and is ANNOTATED. The annotations are
# the client's half of the safety model: the server's --allow ceiling says what is
# permitted, readOnlyHint says what an agent may run without stopping to ask.
for name in ("satz_require", "satz_questions", "satz_interview", "satz_triage", "satz_prowler", "satz_check_presets",
             "satz_transpile_check", "satz_transpile", "satz_report_compliance",
             "satz_whoami", "satz_scan_checkov", "satz_remediation_items", "satz_remediation_annotate",
             "satz_adopt", "satz_get_presets", "satz_update_prerequisites", "satz_merge_presets",
             "satz_presets", "satz_add_preset", "satz_add_entry", "satz_set_entry", "satz_remove_entry", "satz_remove_preset", "satz_check_consumer"):
    assert tools[name].get("outputSchema"), f"{name} publishes no output schema"
    ann = tools[name].get("annotations") or {}
    assert "readOnlyHint" in ann, f"{name} carries no annotations: {ann}"
assert tools["satz_require"]["annotations"]["readOnlyHint"] is True
assert tools["satz_transpile"]["annotations"]["readOnlyHint"] is False
assert tools["satz_presets"]["annotations"]["readOnlyHint"] is True
assert tools["satz_check_consumer"]["annotations"]["readOnlyHint"] is True
# satz_check_consumer: the team's one attachment off an attach point, at its line
consumer = msgs[19]["result"]["structuredContent"]
assert consumer["resources"] == 2, consumer
assert [(f["kind"], f["file"].endswith("consumer/main.tf"), f["line"]) for f in consumer["findings"]] == [("consumer", True, 16)], consumer
assert tools["satz_add_preset"]["annotations"]["readOnlyHint"] is False
for name in ("satz_set_entry", "satz_remove_entry"):
    assert tools[name]["annotations"]["destructiveHint"] is True, tools[name]["annotations"]

# the role gap an agent asks about: the smoke estate grants what it writes, and the
# answer names the service account it judged
roles = msgs[16]["result"]["structuredContent"]["report"]
assert roles["service_account"].startswith("serviceAccount:") or "@" in roles["service_account"], roles
assert roles["missing"] == [], f"the smoke estate lacks roles it writes types for: {roles['missing']}"
assert roles["needs"], "no role need was derived at all"
assert msgs[16]["result"]["structuredContent"]["written"] == [], "a read-level call wrote grants"
# What the transpile warned about reaches an agent as data — the showcase declares an
# action and a trusted passthrough, so the check returns both, each at its line.
chk = msgs[17]["result"]["structuredContent"]
assert chk["addresses"], chk
kinds = {f["kind"] for f in chk["findings"]}
assert {"action", "hcl-passthrough"} <= kinds, chk["findings"]
# a message with no site (the pack-actions note) carries no line at all
assert all(f.get("line") for f in chk["findings"] if f["kind"] in ("action", "hcl-passthrough") and f["severity"] != "info"), chk["findings"]
# A REFUSED check is an error result that still carries its messages, each at its
# line — a client shows them where they are instead of parsing the sentence.
bad = msgs[18]["result"]
assert bad.get("isError"), bad
assert "does not write" in bad["content"][0]["text"], bad["content"]
ref = [f for f in bad["structuredContent"]["findings"] if f["kind"] == "written-reference"]
assert ref and ref[0]["severity"] == "error" and ref[0]["line"], bad["structuredContent"]
assert bad["structuredContent"]["addresses"] == [], "a refused transpile written nothing"

# a granted tool returns the report as STRUCTURED content, not a string to parse
rep = msgs[3]["result"]["structuredContent"]
assert rep["summary"]["unmet"] == 14, rep["summary"]
q = msgs[6]["result"]["structuredContent"]
assert q["summary"]["one_way_doors"] >= 1, q["summary"]
# the interview at read level: it reports, and it will not create
iv = msgs[13]["result"]["structuredContent"]
assert iv["created"] is False and iv["written"] == 0 and iv["summary"]["complete"] is True, iv
assert len(iv["questions"]) == 5, "filter: all returns every question"
create = msgs[14]["result"]
assert create["isError"] is True and "needs 'write'" in create["content"][0]["text"], create
rows = msgs[7]["result"]["structuredContent"]["rows"]
assert rows and {"bucket", "control"} <= set(rows[0]), rows[:1]
ev = msgs[8]["result"]["structuredContent"]
assert ev["rows"], "the evidence report came back empty"
assert ev["live"] is False, ev["live"]

# a tool outside the granted level is refused as a tool RESULT, not a protocol
# error — agents recover from the first and give up on the second
assert msgs[4]["result"]["isError"] is True, msgs[4]
assert "needs 'write'" in msgs[4]["result"]["content"][0]["text"], msgs[4]

# and a path that escapes the server's root is refused by name
assert msgs[5]["result"]["isError"] is True, msgs[5]
assert "outside the server's root" in msgs[5]["result"]["content"][0]["text"], msgs[5]

# Checkov is an external tool: the exec group, refused at read, and not read-only —
# a client runs a read-only tool without asking
assert tools["satz_scan_checkov"]["annotations"]["readOnlyHint"] is False
assert msgs[15]["result"]["isError"] is True and "needs 'exec'" in msgs[15]["result"]["content"][0]["text"], msgs[15]

PYEOF

step "satz mcp: satz_transpile writes the HCL it transpiled, at the write level"
rm -f hcl/main.tf
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"smoke.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"satz_transpile","arguments":{}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"satz_remediation_items","arguments":{"framework":"cis-gcp-4.0","prowler":"prowler.json"}}}'
} > tmp/mcp-write-in.jsonl
python3 tmp/mcp-drive.py "$satz" mcp --root . --allow read,write < tmp/mcp-write-in.jsonl > tmp/mcp-write.jsonl 2>/dev/null || true
[ -s hcl/main.tf ] || fail "satz_transpile at the write level wrote no main.tf:\n$(cat tmp/mcp-write.jsonl)"
head -1 hcl/main.tf | grep -q 'Generated by satz v.*smoke.satz' || fail "the MCP-written main.tf carries no provenance line:\n$(head -1 hcl/main.tf)"
python3 - <<'PYEOF' || fail "satz_transpile did not report what it wrote"
import json
msgs = {d["id"]: d for d in (json.loads(l) for l in open("tmp/mcp-write.jsonl") if l.strip()) if "id" in d}
r = msgs[3]["result"]["structuredContent"]
assert any(w.endswith("main.tf") for w in r["written"]), r
assert r["addresses"], r
items = msgs[4]["result"]["structuredContent"]
assert items["items"] and len(items["dossier_sha256"]) == 64, items
# hand the worklist to the next session: the item id and the hash authored values must name
open("tmp/mcp-items.json", "w").write(json.dumps({"id": items["items"][0]["id"], "hash": items["dossier_sha256"]}))
PYEOF
python3 - <<'PYEOF' || fail "could not build the annotate request"
import json
w = json.load(open("tmp/mcp-items.json"))
call = {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "satz_remediation_annotate", "arguments": {
    "framework": "cis-gcp-4.0", "prowler": "prowler.json", "out": "tmp/mcp-plan", "dossier_sha256": w["hash"],
    "items": {w["id"]: {"what_why": "written through MCP", "authored_by": "smoke via satz mcp", "authored_at": "2026-09-11T20:00:00Z"}}}}}
lines = [
    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "smoke", "version": "1"}}},
    {"jsonrpc": "2.0", "method": "notifications/initialized"},
    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "satz_open", "arguments": {"config": ".", "estate": "smoke.satz"}}},
    call,
]
open("tmp/mcp-annotate-in.jsonl", "w").write("\n".join(json.dumps(l) for l in lines) + "\n")
PYEOF
python3 tmp/mcp-drive.py "$satz" mcp --root . --allow read,write < tmp/mcp-annotate-in.jsonl > tmp/mcp-annotate.jsonl 2>/dev/null || true
grep -q 'written through MCP' tmp/mcp-plan/findings.csv 2>/dev/null || fail "satz_remediation_annotate did not render the authored value:\n$(cat tmp/mcp-annotate.jsonl)"
grep -q '"authored_by": "smoke via satz mcp"' tmp/mcp-plan/authored.json || fail "authored.json does not name the author"

step "satz mcp: Checkov runs in satz_scan_checkov, and the read-only remediation tools read its report"
# A client runs a read-only tool without asking, so satz_remediation_items runs
# nothing: satz_scan_checkov (exec, and write for `out`) runs Checkov and writes its
# report, and the worklist reads that file. Checkov is the scan step's stand-in.
rm -f tmp/checkov-report.json
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"smoke.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"satz_scan_checkov","arguments":{"out":"tmp/checkov-report.json"}}}'
} > tmp/mcp-scan-in.jsonl
PATH="$PWD/tmp/fake-checkov:$PATH" python3 tmp/mcp-drive.py "$satz" mcp --root . --allow read,write,exec < tmp/mcp-scan-in.jsonl > tmp/mcp-scan.jsonl 2>/dev/null || true
cmp -s tmp/checkov-fixture.json tmp/checkov-report.json \
  || fail "satz_scan_checkov with out did not write Checkov's report as Checkov wrote it:\n$(cat tmp/mcp-scan.jsonl)"
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"smoke.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"tools/list","params":{}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"satz_remediation_items","arguments":{"framework":"cis-gcp-4.0","prowler":"prowler.json","checkov":"tmp/checkov-report.json"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"satz_remediation_items","arguments":{"framework":"cis-gcp-4.0","prowler":"prowler.json","checkov":true}}}'
} > tmp/mcp-ck-in.jsonl
python3 tmp/mcp-drive.py "$satz" mcp --root . < tmp/mcp-ck-in.jsonl > tmp/mcp-ck.jsonl 2>/dev/null || true
python3 - <<'PYEOF' || fail "the Checkov report did not travel from satz_scan_checkov to satz_remediation_items"
import json
scan = {d["id"]: d for d in (json.loads(l) for l in open("tmp/mcp-scan.jsonl") if l.strip()) if "id" in d}
s = scan[3]["result"]["structuredContent"]
assert s["written"].endswith("checkov-report.json") and s["checkov_version"] == "3.2.0", s
assert s["findings"][0]["declared_at"], "the finding was not pointed at the Satz source"
msgs = {d["id"]: d for d in (json.loads(l) for l in open("tmp/mcp-ck.jsonl") if l.strip()) if "id" in d}
tools = {t["name"]: t for t in msgs[3]["result"]["tools"]}
assert tools["satz_remediation_items"]["annotations"]["readOnlyHint"] is True
assert tools["satz_scan_checkov"]["annotations"]["readOnlyHint"] is False
# at the read level: the report is read, and its finding joins the dossier
items = msgs[4]["result"]["structuredContent"]["items"]
assert any(src.get("scanner") == "checkov" and src["check_id"] == "CKV_GCP_62" for i in items for src in i["sources"]), items[:2]
# a switch is not a report: refused, never read as "no Checkov"
bad = msgs[5]
assert "error" in bad or bad["result"].get("isError"), bad
PYEOF

step "satz mcp: one server works through estates in turn, each as its own identity"
# The identity a live tool runs as is invisible in its output, so it is asserted
# here. Two cloud-mode estates with DIFFERENT service accounts, opened in turn in
# ONE server: each must answer as its own, and re-opening the first must come back
# to the first. Nothing is configured — the account is derived from the estate.
# Offline throughout: whoami reports the target without minting a token.
for c in acme bolt; do
  cat > "yaml/identity-$c.satz" <<EOF
estate identity_$c

params {
  customer_organization_id = "123456789012"
  customer_id = "C0TEST"
  customer_domain = "example.com"
  customer_shortname = "$c"
  infra_project_name = "$c-infra-001"
  svc_iac_account = "svc-iac-001"
  deployment_engine = "tofu"
  deployment_mode = "cloud"
}
EOF
done
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":19,"method":"tools/call","params":{"name":"satz_require","arguments":{"framework":"cis-gcp-4.0"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"identity-acme.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"satz_whoami","arguments":{"offline":true}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":22,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"identity-bolt.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":23,"method":"tools/call","params":{"name":"satz_whoami","arguments":{"offline":true}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":24,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"identity-acme.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":25,"method":"tools/call","params":{"name":"satz_whoami","arguments":{"offline":true}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":26,"method":"tools/call","params":{"name":"satz_whoami","arguments":{"offline":true,"estate":"smoke.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":29,"method":"tools/call","params":{"name":"satz_adopt","arguments":{"estate":"tmp/mode-noaccount.satz"}}}'
} > tmp/mcp-id-in.jsonl
python3 tmp/mcp-drive.py "$satz" mcp --root . < tmp/mcp-id-in.jsonl > tmp/mcp-id.jsonl 2>/dev/null || true
python3 - <<'PYEOF' || fail "the identity did not follow the open estate"
import json
msgs = {}
for l in open("tmp/mcp-id.jsonl"):
    if l.strip():
        d = json.loads(l)      # stdout is still the protocol
        if "id" in d:
            msgs[d["id"]] = d

# Before anything is open there is no estate to be, and the refusal has to say
# how to fix that rather than merely failing.
first = msgs[19]["result"]
assert first.get("isError"), first
assert "satz_open" in first["content"][0]["text"], first

for open_id, who_id, want in ((20, 21, "acme"), (22, 23, "bolt"), (24, 25, "acme")):
    opened = msgs[open_id]["result"]
    assert not opened.get("isError"), f"opening {want} was refused: {opened}"
    sa = f"svc-iac-001@{want}-infra-001.iam.gserviceaccount.com"
    assert opened["structuredContent"]["runs_as"] == sa, opened
    assert opened["structuredContent"]["deployment_mode"] == "cloud", opened

    who = msgs[who_id]["result"]
    assert not who.get("isError"), f"whoami after opening {want} was refused: {who}"
    # BOTH halves: the estate account is what the tools RUN as, and the
    # sign-in is what acts as it. Reporting only one is what this
    # report shape exists to prevent.
    reported = who["structuredContent"]
    assert reported["estate"]["service_account"] == sa, reported
    assert "adc" in reported and "kind" in reported["adc"], reported
    # Offline: the checks were not made, and must not be reported as passed.
    assert reported["estate"]["may_impersonate"] is None, reported
    assert reported["estate"]["impersonated"] is True, reported
    assert reported["estate"]["deployment_mode"] == "cloud", reported

# A local-mode estate named while a cloud-mode one is open: answered for the one
# named, and the data carries what the terminal line says — its mode, the account it
# declares, and that nothing impersonates it.
local = msgs[26]["result"]
assert not local.get("isError"), f"whoami for a named local-mode estate was refused: {local}"
est = local["structuredContent"]["estate"]
assert est["deployment_mode"] == "local", est
assert est["impersonated"] is False, est
assert est["service_account"] == "svc-iac-001@corp-infra-001.iam.gserviceaccount.com", est

# A live tool naming an estate whose identity cannot be derived is refused with the
# reason; nothing runs as the sign-in instead.
r = msgs[29]["result"]
assert r.get("isError"), f"adopt on an estate with no identity was not refused: {r}"
text = r["content"][0]["text"]
assert "without a value for `svc_iac_account`" in text, text
assert "satz cannot tell which identity this estate runs as, and runs nothing for it" in text, text
PYEOF

step "satz mcp: the interview loop closes without a filesystem — create, answer, accept, complete"
# An agent that only speaks MCP cannot edit the estate itself. `answers` and
# `accept_defaults` are how it writes what the human decided; the report it gets
# back is the estate as it now stands.
rm -f tmp/iv/agent.satz
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"smoke.satz"}}}'
  printf '%s\n' "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"satz_interview\",\"arguments\":{\"estate\":\"$PWD/tmp/iv/agent.satz\",\"create\":true}}}"
  printf '%s\n' "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"satz_interview\",\"arguments\":{\"estate\":\"$PWD/tmp/iv/agent.satz\",\"answers\":{\"customer_id\":\"C0example\",\"customer_organization_id\":\"123456789012\",\"customer_domain\":\"example.com\",\"customer_shortname\":\"acme\",\"customer_longname\":\"Acme\",\"first_admin\":\"first.admin\",\"workload_folder_name\":\"Workloads\",\"billing_account_infra\":\"012345-6789AB-CDEF01\"},\"accept_defaults\":true}}}"
  printf '%s\n' "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"satz_interview\",\"arguments\":{\"estate\":\"$PWD/tmp/iv/agent.satz\",\"answers\":{\"nobody\":\"x\"}}}}"
} > tmp/mcp-iv-in.jsonl
python3 tmp/mcp-drive.py "$satz" mcp --root . --allow read,write < tmp/mcp-iv-in.jsonl > tmp/mcp-iv.jsonl 2>/dev/null || true
python3 - <<'PYEOF' || fail "the MCP interview loop did not close"
import json
msgs = {}
for l in open("tmp/mcp-iv.jsonl"):
    if l.strip():
        d = json.loads(l)
        if "id" in d:
            msgs[d["id"]] = d
a = msgs[3]["result"]["structuredContent"]
assert a["created"] is True, a
# `create` over MCP writes the same SCAFFOLD-ONLY file the CLI does: the estate's own eighteen,
# and every pack commented out under its phase. Ten of the eighteen need a typed value
# until their inputs land; the map's choices are not asked at all, because the map is not
# in yet.
assert (a["summary"]["unanswered"], a["summary"]["blocking"]) == (18, 10), a["summary"]
assert len(a["questions"]) == 18 and all(q["state"] == "unanswered" for q in a["questions"]), "the default filter is the worklist"
assert "use_scc_notifications" not in {q["subject"] for q in a["questions"]}, "no pack choice is asked on a scaffold-only file"
assert "security_model" not in {q["subject"] for q in a["questions"]}, "the map is commented out, so its choices are not asked"
by = {q["subject"]: q for q in a["questions"]}
assert by["infra_project_name"]["blocking"] is True, "a name derived from an unanswered input is not a default"
assert by["default_zone"]["default"] == "europe-west3-a", by["default_zone"]
assert "bootstrap" in by["customer_id"]["pack_description"], by["customer_id"]["pack_description"]
b = msgs[4]["result"]["structuredContent"]
# 8 answers, then every remaining default: the estate's own eighteen questions
assert b["written"] == 18 and b["summary"]["complete"] is True, b["summary"]
assert "security_model" not in str(b), "a scaffold-only file has no map, so no choice is answered here"
assert b["rename_to"] == "C0example.satz", b
assert b["questions"] == [], "nothing is open once every answer landed"
r = msgs[5]["result"]
assert r["isError"] is True and "no pack this estate uses asks that" in r["content"][0]["text"], r
PYEOF
grep -qE '^  security_model_s[12] += ' tmp/iv/agent.satz && fail "a scaffold-only file has no map, so no choice is bound in it"
grep -q '^export "workload_folder" = "${{google_folder.workload_folder.name}}"' tmp/iv/agent.satz \
  || fail "satz_interview must write the workload folder's section as the CLI interview does"
# A SECOND ROUND, once the map is in: an agent answers the exclusive choice, and the tool
# writes it as two booleans AND uncomments that model's pack line. Same code as the CLI —
# `satz_interview` calls `interview::apply` — so this is the parity the table promises.
sed -i.bak 's|^// use "presets/estate-map.satz"|use "presets/estate-map.satz"|' tmp/iv/agent.satz
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"smoke.satz"}}}' \
  "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"satz_interview\",\"arguments\":{\"estate\":\"$PWD/tmp/iv/agent.satz\",\"answers\":{\"security_model\":\"security_model_s2\"},\"accept_defaults\":true}}}" \
  > tmp/mcp-iv2-in.jsonl
python3 tmp/mcp-drive.py "$satz" mcp --root . --allow read,write < tmp/mcp-iv2-in.jsonl > tmp/mcp-iv2.jsonl 2>/dev/null || true
"$satz" fmt --check "$PWD/tmp/iv/agent.satz" || fail "the MCP interview left a formatted estate unformatted"
grep -qE 'security_model_s2 += true' tmp/iv/agent.satz || fail "the oneof answer was not written by the MCP tool"
grep -qE 'security_model_s1 += false' tmp/iv/agent.satz || fail "the oneof must set the siblings false"
grep -q '^use "presets/security-group-models/s2-security-groups.satz" when security_model_s2' tmp/iv/agent.satz \
  || fail "answering the choice must uncomment that model's pack line:\n$(grep 'security-group-models' tmp/iv/agent.satz)"
grep -q '^// use "presets/security-group-models/s1-security-groups.satz"' tmp/iv/agent.satz \
  || fail "the model that was not chosen keeps its line commented"
"$satz" --config . transpile "$PWD/tmp/iv/agent.satz" --check > /dev/null 2>&1 || fail "the agent-interviewed estate does not transpile"

step "packs, add-preset and remove-preset: one pack logic over the shipped graph, the same in the CLI, the transpile and MCP"
# The interviewed scaffold-only estate: the map is commented, so every pack line is inert.
rm -rf tmp/pk && mkdir -p tmp/pk && cp tmp/iv/new.satz tmp/pk/e.satz
"$satz" --config . add-preset "$PWD/tmp/pk/e.satz" presets/estate-map.satz > tmp/pk/map.txt 2>&1 || fail "add-preset of the map failed:\n$(cat tmp/pk/map.txt)"
grep -q '^use "presets/estate-map.satz"' tmp/pk/e.satz || fail "add-preset did not uncomment the map's line"
# a pack whose provider is off is refused, naming the provider's gate
if "$satz" --config . add-preset "$PWD/tmp/pk/e.satz" use_central_alerts > tmp/pk/refused.txt 2>&1; then
  fail "add-preset of the central alerts with the logsink off was not refused"
fi
grep -q 'organization-audit-logsink.satz` (`use_audit_logsink`), which is off' tmp/pk/refused.txt \
  || fail "the refusal must name the logsink's gate:\n$(cat tmp/pk/refused.txt)"
"$satz" --config . add-preset "$PWD/tmp/pk/e.satz" use_central_alerts --with-requirements > tmp/pk/add.txt 2>&1 \
  || fail "add-preset --with-requirements failed:\n$(cat tmp/pk/add.txt)"
grep -qE '^use "presets/monitoring/organization-audit-logsink.satz" when use_audit_logsink' tmp/pk/e.satz \
  || fail "the requirement's line was not switched on at the top level:\n$(grep -n logsink tmp/pk/e.satz)"
grep -q 'cis_central_email' tmp/pk/add.txt || fail "add-preset must name the questions the pack opened:\n$(cat tmp/pk/add.txt)"
"$satz" fmt --check "$PWD/tmp/pk/e.satz" || fail "add-preset left a formatted estate unformatted"
# a pack others need is refused, naming them; --cascade switches them off too
if "$satz" --config . remove-preset "$PWD/tmp/pk/e.satz" use_audit_logsink > tmp/pk/rm.txt 2>&1; then
  fail "remove-preset of the logsink with the central alerts on was not refused"
fi
grep -q 'organization-cis-log-alerts-central.satz` needs' tmp/pk/rm.txt || fail "the refusal must name the dependent:\n$(cat tmp/pk/rm.txt)"
# the transpile names the same requirement when the estate is edited by hand
sed 's/^\(  use_audit_logsink *= \)true/\1false/' tmp/pk/e.satz > tmp/pk/off.satz
if "$satz" --config . transpile "$PWD/tmp/pk/off.satz" --check > tmp/pk/off.txt 2>&1; then
  fail "the estate with the logsink off under the central alerts transpiled"
fi
grep -q 'organization-audit-logsink.satz` (`use_audit_logsink`), which is off' tmp/pk/off.txt \
  || fail "transpile --check must print the pack graph's sentence:\n$(cat tmp/pk/off.txt)"
"$satz" --config . presets "$PWD/tmp/pk/e.satz" --format json --out tmp/pk/packs.json > /dev/null 2>&1 || fail "satz presets failed"
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"smoke.satz"}}}' \
  "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"satz_presets\",\"arguments\":{\"estate\":\"$PWD/tmp/pk/e.satz\"}}}" \
  "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"satz_remove_preset\",\"arguments\":{\"estate\":\"$PWD/tmp/pk/e.satz\",\"pack\":\"use_audit_logsink\",\"cascade\":true}}}" \
  "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"satz_add_preset\",\"arguments\":{\"estate\":\"$PWD/tmp/pk/e.satz\",\"pack\":\"use_audit_logsink\"}}}" \
  > tmp/pk/mcp-in.jsonl
python3 tmp/mcp-drive.py "$satz" mcp --root . --allow read,write < tmp/pk/mcp-in.jsonl > tmp/pk/mcp.jsonl 2>/dev/null || true
python3 - <<'PYEOF' || fail "the pack tools over MCP disagree with the CLI"
import json
msgs = {d["id"]: d for d in (json.loads(l) for l in open("tmp/pk/mcp.jsonl") if l.strip()) if "id" in d}
cli = json.load(open("tmp/pk/packs.json"))
served = msgs[3]["result"]["structuredContent"]
assert served["packs"] == cli["packs"], "satz_presets and `satz presets --format json` report different rows"
row = {p["path"]: p for p in served["packs"]}
assert row["presets/monitoring/organization-cis-log-alerts-central.satz"]["deploys"] is True
assert row["presets/monitoring/organization-cis-log-alerts-central.satz"]["requires"][0]["met"] is True
removed = msgs[4]["result"]["structuredContent"]
assert {b["param"] for b in removed["bound"]} == {"use_audit_logsink", "use_central_alerts"}, removed
added = msgs[5]["result"]["structuredContent"]
assert added["bound"] == [{"param": "use_audit_logsink", "value": True}], added
PYEOF

step "a pack's notice: named when the pack goes on, open until the estate binds its param, and apply refuses"
# The CIS baseline asks for `satz adopt` before the first apply — Google sets some of its
# policies on every new organization, and creating one that exists stops the apply.
"$satz" --config . add-preset "$PWD/tmp/pk/e.satz" use_cis_baseline > tmp/pk/notice.txt 2>&1 \
  || fail "add-preset of the CIS baseline failed:\n$(cat tmp/pk/notice.txt)"
grep -q 'notice — presets/cis/CIS-GCP-Foundation-4.0.satz' tmp/pk/notice.txt \
  || fail "switching the pack on must name its notice:\n$(cat tmp/pk/notice.txt)"
grep -q 'bind `cis_baseline_adopted = true`' tmp/pk/notice.txt || fail "the notice must say how it is acknowledged"
"$satz" --config . transpile "$PWD/tmp/pk/e.satz" --check > tmp/pk/notice-check.txt 2>&1 \
  || fail "the estate with an open notice must transpile:\n$(cat tmp/pk/notice-check.txt)"
grep -q 'notices open — what a pack asks to be run once it is on (1)' tmp/pk/notice-check.txt || fail "the transpile must warn while a notice is open:\n$(cat tmp/pk/notice-check.txt)"
# the layout: the first line, the sentence under it, the command as a last line of its own
grep -q '^warning  notice  *tmp/pk/e.satz:[0-9]*  cis_baseline_adopted$' tmp/pk/notice-check.txt || fail "a message opens with severity, kind, file:line and subject:\n$(cat tmp/pk/notice-check.txt)"
# the estate is named as a command takes it — this one is given as an absolute path, and
# that is what the line has to carry: the file name alone would name yaml/e.satz, another file
grep -q "^    fix: satz adopt $PWD/tmp/pk/e.satz --execute --import$" tmp/pk/notice-check.txt || fail "the command is the message's last line, naming the estate as a command takes it:\n$(cat tmp/pk/notice-check.txt)"
# the acknowledgement is an answer: `satz_interview` takes it, and `satz_presets` reports both states
"$satz" --config . presets "$PWD/tmp/pk/e.satz" --format json --out tmp/pk/notice-packs.json > /dev/null 2>&1 || fail "satz presets failed"
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"smoke.satz"}}}' \
  "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"satz_interview\",\"arguments\":{\"estate\":\"$PWD/tmp/pk/e.satz\",\"answers\":{\"cis_baseline_adopted\":true}}}}" \
  "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"satz_presets\",\"arguments\":{\"estate\":\"$PWD/tmp/pk/e.satz\"}}}" \
  > tmp/pk/notice-in.jsonl
python3 tmp/mcp-drive.py "$satz" mcp --root . --allow read,write < tmp/pk/notice-in.jsonl > tmp/pk/notice-mcp.jsonl 2>/dev/null || true
python3 - <<'PYEOF' || fail "the notice is not carried through satz presets and satz_interview"
import json
cli = {p["path"]: p for p in json.load(open("tmp/pk/notice-packs.json"))["packs"]}
n = cli["presets/cis/CIS-GCP-Foundation-4.0.satz"]["notices"]
assert len(n) == 1 and n[0]["param"] == "cis_baseline_adopted", n
assert n[0]["acknowledged"] is False and n[0]["severity"] == "error", n
assert n[0]["run"].startswith("satz adopt"), n
msgs = {d["id"]: d for d in (json.loads(l) for l in open("tmp/pk/notice-mcp.jsonl") if l.strip()) if "id" in d}
interview = msgs[3]["result"]["structuredContent"]
assert interview["written"] == 1, interview
assert interview["notices"] == [], "answering opened no pack, so it opened no notice"
after = {p["path"]: p for p in msgs[4]["result"]["structuredContent"]["packs"]}
assert after["presets/cis/CIS-GCP-Foundation-4.0.satz"]["notices"][0]["acknowledged"] is True
PYEOF
"$satz" --config . transpile "$PWD/tmp/pk/e.satz" --check > tmp/pk/notice-done.txt 2>&1 \
  || fail "the acknowledged estate does not transpile:\n$(cat tmp/pk/notice-done.txt)"
grep -q 'notices open' tmp/pk/notice-done.txt && fail "the acknowledged notice still warns:\n$(cat tmp/pk/notice-done.txt)"
# and the gate: an estate whose questions are all answered is still refused while a notice is open
rm -rf tmp/nt && mkdir -p tmp/nt
sed 's/pack_bucket_adopted      = true/pack_bucket_adopted      = false/' yaml/showcase.satz > tmp/nt/open-notice.satz
# it transpiles — the command that closes the notice transpiles the estate too — and the
# acknowledgement reaches no written file
"$satz" --config . transpile "$PWD/tmp/nt/open-notice.satz" --output "$PWD/tmp/nt/hcl" > tmp/nt/transpile.txt 2>&1 \
  || fail "an estate with an open notice must transpile:\n$(cat tmp/nt/transpile.txt)"
grep -q 'adopted' tmp/nt/hcl/variables.tf tmp/nt/hcl/terraform.tfvars && fail "an acknowledgement is never written"
# the pack declares `severity = error`, so the run that writes to the organization refuses
if "$satz" --config . transpile "$PWD/tmp/nt/open-notice.satz" --apply --output "$PWD/tmp/nt/hcl" > tmp/nt/apply.txt 2>&1; then
  fail "apply with an open notice was not refused"
fi
grep -qE '^error +notice +.*pack_bucket_adopted$' tmp/nt/apply.txt \
  || fail "the refusal is the message, at its line and by its subject:\n$(cat tmp/nt/apply.txt)"
grep -q 'every command that writes to the organization refuses until then' tmp/nt/apply.txt \
  || fail "the refusal must say what holds the run back:\n$(cat tmp/nt/apply.txt)"
# and no tier may silence it away
if "$satz" --config . --silence notice transpile "$PWD/tmp/nt/open-notice.satz" --apply --output "$PWD/tmp/nt/hcl" > tmp/nt/silenced.txt 2>&1; then
  fail "--silence of an error-severity notice was not refused"
fi
grep -q 'an error is never silenced' tmp/nt/silenced.txt || fail "silencing an error must be refused by name:\n$(cat tmp/nt/silenced.txt)"
# a notice of a named use is acknowledged per use: `scratch` open, `reports` acknowledged
sed 's/scratch.bucket_adopted   = true/scratch.bucket_adopted   = false/' yaml/showcase.satz > tmp/nt/open-named.satz
grep -q 'scratch.bucket_adopted   = false' tmp/nt/open-named.satz || fail "the showcase's acknowledgement for scratch moved; adjust the step"
if "$satz" --config . transpile "$PWD/tmp/nt/open-named.satz" --apply --output "$PWD/tmp/nt/hcl" > tmp/nt/apply-named.txt 2>&1; then
  fail "apply with an open notice of a named use was not refused"
fi
grep -qE '^error +notice +.*scratch\.bucket_adopted$' tmp/nt/apply-named.txt && grep -q '`showcase-bucket.satz` named scratch:' tmp/nt/apply-named.txt \
  || fail "the refusal does not name the use's acknowledgement:\n$(cat tmp/nt/apply-named.txt)"
grep -q 'reports.bucket_adopted' tmp/nt/apply-named.txt && fail "the acknowledged use is still open:\n$(cat tmp/nt/apply-named.txt)"
grep -q 'bucket-adopted' tmp/nt/hcl/variables.tf tmp/nt/hcl/terraform.tfvars 2>/dev/null && fail "an acknowledgement of a named use is a variable"

step "silence: a message is left out of the printed output by its kind and subject, stays in the machine stream, and a rule nothing answers to reads stale"
# The shape this exists for: the CIS extensions all on at once produce eleven messages
# on every transpile — ten open notices and the baseline's requirement — all saying what
# has already been read once.
rm -rf tmp/sil && mkdir -p tmp/sil
printf 'yaml_dir = "."\nhcl_dir = "hcl"\ninclude_dirs = [".", "../../../.."]\nschema_dir = "../../../schemas"\npresets_dir = "../../../../presets"\ntf_tool = "tofu"\ngoogle_providers = ["google", "google-beta"]\nprovider_version = "7.14.1"\n' > tmp/sil/config.toml
cp "$root/tests/corpus/cis-packs/main.satz" tmp/sil/cis.satz
"$satz" --config tmp/sil transpile cis.satz --check > tmp/sil/before.txt 2>&1 \
  || fail "the corpus estate must transpile:\n$(cat tmp/sil/before.txt)"
grep -q 'notices open — what a pack asks to be run once it is on (10)' tmp/sil/before.txt || fail "the ten notices are what this silences:\n$(cat tmp/sil/before.txt)"
grep -q 'packs on while a pack they need is off (1)' tmp/sil/before.txt || fail "the eleventh message is missing"
grep -q '^11 warnings, 2 infos$' tmp/sil/before.txt || fail "the run closes with its count by severity:\n$(cat tmp/sil/before.txt)"
# the two infos: this estate binds neither param the prerequisite check is judged on,
# and a check that cannot run says so rather than nothing
grep -q 'the APIs this estate.s resources need were not checked' tmp/sil/before.txt \
  || fail "the API half of the prerequisite check said nothing at all:\n$(cat tmp/sil/before.txt)"
grep -q 'the roles this estate.s resource types need were not checked' tmp/sil/before.txt \
  || fail "the role half of the prerequisite check said nothing at all:\n$(cat tmp/sil/before.txt)"
# two rows, written by satz into the estate's own config.toml
"$satz" --config tmp/sil silence add notice --reason "satz adopt --execute --import has run" > tmp/sil/add.txt 2>&1 \
  || fail "silence add failed:\n$(cat tmp/sil/add.txt)"
"$satz" --config tmp/sil silence add "pack-requirement:presets/cis/CIS-GCP-Foundation-4.0.satz" \
  --reason "this estate transpiles the baseline without the map on purpose" >> tmp/sil/add.txt 2>&1 \
  || fail "silence add with a subject failed:\n$(cat tmp/sil/add.txt)"
grep -q 'kind = "notice"' tmp/sil/config.toml || fail "the row was not written into config.toml:\n$(cat tmp/sil/config.toml)"
"$satz" --config tmp/sil transpile cis.satz --check > tmp/sil/after.txt 2>&1 \
  || fail "the estate must still transpile:\n$(cat tmp/sil/after.txt)"
grep -q 'notices open' tmp/sil/after.txt && fail "a silenced message was printed:\n$(cat tmp/sil/after.txt)"
grep -q '11 silenced (11 estate)' tmp/sil/after.txt \
  || fail "every run says how many messages it left out, and from which tier:\n$(cat tmp/sil/after.txt)"
# …and an agent is handed all eleven, each marked
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":"tmp/sil","estate":"cis.satz"}}}' \
  '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"satz_transpile_check","arguments":{}}}' \
  > tmp/sil/in.jsonl
python3 tmp/mcp-drive.py "$satz" mcp --root . < tmp/sil/in.jsonl > tmp/sil/mcp.jsonl 2>/dev/null || true
python3 - <<'PYEOF' || fail "the machine stream lost what the terminal left out"
import json
msgs = {d["id"]: d for d in (json.loads(l) for l in open("tmp/sil/mcp.jsonl") if l.strip()) if "id" in d}
f = msgs[3]["result"]["structuredContent"]["findings"]
silenced = [x for x in f if "silenced" in x]
assert len(silenced) == 11, f"the JSON kept {len(silenced)} of eleven silenced messages"
assert {x["silenced"]["tier"] for x in silenced} == {"estate"}, silenced
assert all(x["subject"] for x in silenced), "every one of these messages names what it is about"
# one path, whoever asks: the CLI and MCP spell the estate the same way
assert {x["file"] for x in silenced} == {"cis.satz"}, {x["file"] for x in silenced}
# what was not silenced is what nothing silences: the two prerequisite notes this
# estate earns by binding neither param the check is judged on
rest = [x for x in f if "silenced" not in x]
assert all(x["kind"] == "prerequisites" for x in rest), rest
PYEOF
# a row the estate outgrew says so
"$satz" --config tmp/sil silence add "notice:no_such_param" --reason "a pack that is gone" > /dev/null 2>&1 \
  || fail "silence add of a subject nothing matches must still be written"
"$satz" --config tmp/sil silence list cis.satz > tmp/sil/list.txt 2>&1 || fail "silence list failed:\n$(cat tmp/sil/list.txt)"
grep -q 'silences 10 message(s)' tmp/sil/list.txt || fail "list must say what each row silences:\n$(cat tmp/sil/list.txt)"
grep -q 'STALE' tmp/sil/list.txt || fail "a row nothing answers to must read stale:\n$(cat tmp/sil/list.txt)"
"$satz" --config tmp/sil silence remove "notice:no_such_param" > /dev/null 2>&1 || fail "silence remove failed"
"$satz" --config tmp/sil silence list cis.satz | grep -q 'STALE' && fail "the stale row was not removed"
# an error is never silenced, and the run that asked for it is refused by name
if "$satz" --config tmp/sil --validation error --silence pack-requirement transpile cis.satz --check > tmp/sil/err.txt 2>&1; then
  fail "a --silence naming an error was accepted"
fi
grep -q 'an error is never silenced' tmp/sil/err.txt || fail "the refusal must say why:\n$(cat tmp/sil/err.txt)"
# and the run tier is one run's: a server serving many estates never carries one
if "$satz" --silence action mcp --root . > tmp/sil/srv.txt 2>&1; then
  fail "satz mcp accepted --silence"
fi
grep -q 'one run' tmp/sil/srv.txt || fail "the refusal must say why:\n$(cat tmp/sil/srv.txt)"

step "satz mcp: adopt refuses with nobody signed in; get-presets stays inside the root and fills a library"
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"smoke.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"satz_adopt","arguments":{"only":["google_folder"]}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"satz_get_presets","arguments":{}}}'
} > tmp/mcp-adopt-in.jsonl
GOOGLE_APPLICATION_CREDENTIALS=/nonexistent python3 tmp/mcp-drive.py "$satz" mcp --root . --allow read,write < tmp/mcp-adopt-in.jsonl > tmp/mcp-adopt.jsonl 2>/dev/null || true
rm -rf tmp/gp && mkdir -p tmp/gp/yaml && cp -R "$root/presets" tmp/gp/pristine
cat > tmp/gp/config.toml <<'EOF'
yaml_dir = "yaml"
hcl_dir = "hcl"
include_dirs = [".", "yaml"]
presets_dir = "presets"
tf_tool = "tofu"
EOF
printf '%s\n' 'estate gp' '' 'params {' '  customer_organization_id = "123456789012"' '}' '' 'terraform {' '  backend {' '    local { path = "terraform.tfstate" }' '  }' '}' > tmp/gp/yaml/gp.satz
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"gp.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"satz_get_presets","arguments":{"pristine_dir":"pristine"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"satz_get_presets","arguments":{"pristine_dir":"pristine"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"satz_merge_presets","arguments":{"pristine_dir":"pristine","report_only":true}}}'
} > tmp/mcp-gp-in.jsonl
(cd tmp/gp && python3 ../mcp-drive.py "$satz" mcp --root . --allow read,write < ../mcp-gp-in.jsonl > ../mcp-gp.jsonl 2>/dev/null) || true
python3 - <<'PYEOF' || fail "satz_adopt / satz_get_presets did not behave"
import json
def read(path):
    out = {}
    for l in open(path):
        if l.strip():
            d = json.loads(l)          # every line must parse: stdout is the protocol
            if "id" in d:
                out[d["id"]] = d
    return out
a = read("tmp/mcp-adopt.jsonl")
adopt = a[3]["result"]
assert adopt["isError"] is True, adopt
assert any(w in adopt["content"][0]["text"].lower() for w in ("credential", "token", "sign", "auth")), adopt
gp_outside = a[4]["result"]
assert gp_outside["isError"] is True and "outside the server's root" in gp_outside["content"][0]["text"], gp_outside
g = read("tmp/mcp-gp.jsonl")
first = g[3]["result"]["structuredContent"]
# a pack that binds a script is an action that cannot run without it: the install
# carries the .sh, executable
import os
script = "tmp/gp/presets/scc/scc-enable-all.sh"
assert os.path.exists(script), f"get-presets did not install the pack's script: {sorted(os.listdir('tmp/gp/presets/scc'))}"
assert os.access(script, os.X_OK), "the installed script is not executable — the action would refuse to run it"
assert first["installed"] and not first["refused"], first
second = g[4]["result"]["structuredContent"]
assert not second["installed"] and not second["refreshed"] and second["current"] == len(first["installed"]), second
# the same library through merge-presets: everything current, nothing to do, and the
# report is the walk as events — not a string a client would have to parse
merged = g[5]["result"]["structuredContent"]
assert merged["report_only"] is True, merged
assert merged["counts"]["current"] == second["current"], merged["counts"]
assert merged["attention"] is False, merged
# every event is structured — packs, and the notes the run has to add (an estate
# with no estate account cannot be prerequisite-checked, and says so)
assert all(e["kind"] in ("pack", "note") for e in merged["events"]), [e["kind"] for e in merged["events"]][:5]
PYEOF
[ -s tmp/gp/presets/cis/CIS-GCP-Foundation-4.0.satz ] || fail "satz_get_presets did not install the library"

step "satz mcp: the workload-pack tools list the sources, fetch, update, list, detach and review inside the root"
rm -rf tmp/wpm && mkdir -p tmp/wpm/yaml tmp/wpm/up
cat > tmp/wpm/config.toml <<'WPMEOF'
yaml_dir = "yaml"
hcl_dir = "hcl"
include_dirs = [".", "yaml"]
tf_tool = "tofu"

[[pack_source]]
name = "up"
dir = "up"
WPMEOF
cp -R "$root/tests/schemas" tmp/wpm/schemas
printf '%s\n' 'estate wpm' '' 'params {' '  customer_organization_id = "123456789012"' '}' '' 'terraform {' '  backend {' '    local { path = "terraform.tfstate" }' '  }' '}' > tmp/wpm/yaml/wpm.satz
cp "$root/packs/workload-project.satz" tmp/wpm/up/workload-project.satz
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_open","arguments":{"config":".","estate":"wpm.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"satz_packs","arguments":{"source":"up"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"satz_get_pack","arguments":{"id":"workload-project","source":"up"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"satz_get_pack","arguments":{"id":"workload-project","source":"up"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"satz_packs","arguments":{"local":true}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":15,"method":"tools/call","params":{"name":"satz_packs","arguments":{"local":true,"source":"up"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"satz_update_pack","arguments":{"all":true,"report_only":true}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"satz_review_pack","arguments":{"pack":"packs/workload-project.satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"satz_detach_pack","arguments":{"id":"workload-project"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"satz_packs","arguments":{"source":"up"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"satz_get_pack","arguments":{"id":"x","source":"nowhere"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"satz_pack_sources","arguments":{}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"satz_publish_pack","arguments":{"id":"workload-project","source":"satz"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"satz_publish_pack","arguments":{"id":"workload-project","source":"up"}}}'
} > tmp/mcp-wpm-in.jsonl
(cd tmp/wpm && python3 ../mcp-drive.py "$satz" mcp --root . --allow read,write < ../mcp-wpm-in.jsonl > ../mcp-wpm.jsonl 2>/dev/null) || true
python3 - <<'PYEOF' || fail "the workload-pack tools did not behave"
import json, os
m = {}
for l in open("tmp/mcp-wpm.jsonl"):
    if l.strip():
        d = json.loads(l)
        if "id" in d:
            m[d["id"]] = d
def ok(i):
    r = m[i]["result"]
    assert not r.get("isError"), (i, r)
    return r["structuredContent"]
def refused(i):
    r = m[i]["result"]
    assert r.get("isError"), (i, r)
    return r["content"][0]["text"]
assert [(p["id"], p["state"]) for p in ok(3)["packs"]] == [("workload-project", "available")], ok(3)
got = ok(4)
assert [p["id"] for p in got["installed"]] == ["workload-project"], got
assert got["installed"][0]["use_line"] == 'use "packs/workload-project.satz"', got
assert os.path.exists("tmp/wpm/packs/workload-project.satz"), "the pack was not written"
assert "update-pack workload-project" in refused(5), refused(5)
local = ok(14)
assert local["sources"] == [] and [(p["id"], p["state"], p["source"]) for p in local["packs"]] == [("workload-project", "not-checked", "up")], local
assert "--local reads no pack source" in refused(15), refused(15)
upd = ok(6)
assert [(p["id"], p["action"]) for p in upd["packs"]] == [("workload-project", "current")] and upd["attention"] is False, upd
review = ok(7)
assert not [f for f in review["findings"] if f["severity"] == "error"], review["findings"]
assert got["source"] == "up" and got["location"] == "up" and got["commit"] is None, got
assert [s["name"] for s in upd["sources"]] == ["up"] and upd["packs"][0]["source"] == "up", upd
assert ok(8) == {"id": "workload-project", "source": "up"}, ok(8)
assert [(p["id"], p["state"]) for p in ok(9)["packs"]] == [("workload-project", "own")], ok(9)
assert not os.path.exists("tmp/wpm/packs/origin.toml"), "a record without rows is no file"
assert "no pack source `nowhere`" in refused(10), refused(10)
assert "publish-pack writes only a folder source" in refused(12), refused(12)
# the estate uses no pack: the one the folder holds is not published from it
assert "does not clear review-pack's bar" in refused(13) and "does that estate `use` it" in refused(13), refused(13)
assert [(s["name"], s["builtin"], s["dir"]) for s in ok(11)["sources"]] == [("satz", True, None), ("up", False, "up")], ok(11)
PYEOF

step "satz mcp: the entry tools change a list, satz_prowler returns the invocation, satz_review_preset judges a pack, satz_restrict lowers the level"
# The estate is a copy, as in the add-entry step: the entry tools write the file they are
# given. Every call here is offline — satz_prowler returns the command and runs nothing,
# satz_review_preset reads a file. satz_check_presets downloads the library to compare
# and has no call in this matrix.
cp yaml/showcase.satz tmp/mcp-entries.satz
python3 - "$PWD/tmp/mcp-entries.satz" > tmp/mcp-entries-in.jsonl <<'PYEOF' || fail "could not build the entry-tool requests"
import json, sys
estate = sys.argv[1]
def call(i, name, **arguments):
    return {"jsonrpc": "2.0", "id": i, "method": "tools/call", "params": {"name": name, "arguments": arguments}}
lines = [
    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "smoke", "version": "1"}}},
    {"jsonrpc": "2.0", "method": "notifications/initialized"},
    call(2, "satz_open", config=".", estate="smoke.satz"),
    call(3, "satz_add_entry", estate=estate, list="reports.bucket_archives", fields={"name": "old"}),
    call(4, "satz_add_entry", estate=estate, list="reports.bucket_archives", fields={"name": "cold"}),
    call(5, "satz_set_entry", estate=estate, list="reports.bucket_archives", fields={"name": "cold"}, rename="frozen"),
    call(6, "satz_remove_entry", estate=estate, list="reports.bucket_archives", key="old"),
    call(7, "satz_add_entry", estate=estate, list="scratch.bucket_archives", fields={"name": "Old"}),
    call(8, "satz_remove_entry", estate=estate, list="reports.bucket_archives", key="ghost"),
    call(9, "satz_prowler"),
    call(10, "satz_review_preset", pack="tmp/packs/bad.satz"),
    call(11, "satz_restrict", allow="read"),
    call(12, "satz_add_entry", estate=estate, list="reports.bucket_archives", fields={"name": "late"}),
    call(13, "satz_restrict", allow="read,write"),
    call(14, "satz_prowler"),
]
print("\n".join(json.dumps(l) for l in lines))
PYEOF
python3 tmp/mcp-drive.py "$satz" mcp --root . --allow read,write --self-gated < tmp/mcp-entries-in.jsonl > tmp/mcp-entries.jsonl 2>/dev/null || true
# a server started without --self-gated keeps its level
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"smoke","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"satz_restrict","arguments":{"allow":"read"}}}'
} > tmp/mcp-fixed-in.jsonl
python3 tmp/mcp-drive.py "$satz" mcp --root . --allow read,write < tmp/mcp-fixed-in.jsonl > tmp/mcp-fixed.jsonl 2>/dev/null || true
python3 - <<'PYEOF' || fail "the entry tools, satz_prowler, satz_review_preset or satz_restrict did not behave:\n$(cat tmp/mcp-entries.jsonl)"
import json
def read(path):
    return {d["id"]: d for d in (json.loads(l) for l in open(path) if l.strip()) if "id" in d}
m = read("tmp/mcp-entries.jsonl")
def ok(i):
    r = m[i]["result"]
    assert not r.get("isError"), (i, r)
    return r.get("structuredContent")
def refused(i):
    r = m[i]["result"]
    assert r.get("isError"), (i, r)
    return r["content"][0]["text"]
estate = open("tmp/mcp-entries.satz").read()
added = ok(3)
assert (added["list"], added["key"], added["entries"]) == ("reports.bucket_archives", "old", 1), added
assert ok(4)["entries"] == 2, ok(4)
changed = ok(5)
assert (changed["key"], changed["previous_key"]) == ("frozen", "cold"), changed
removed = ok(6)
assert (removed["key"], removed["entries"]) == ("old", 1), removed
# the file holds what the three calls left: one entry, under its new key
assert 'reports.bucket_archives = [{ name = "frozen" }]' in " ".join(estate.split()), estate
assert '"old"' not in estate and '"cold"' not in estate, estate
# a refused entry names the list as the estate binds it, and leaves the file as it was
assert "entries scratch.bucket_archives: entry `Old`" in refused(7), refused(7)
assert "holds no entry `ghost`" in refused(8), refused(8)
assert "scratch.bucket_archives" not in estate, estate
# satz_prowler: the estate's organization and where the export goes, as data
plan = ok(9)
assert plan["organization_id"] and plan["output_directory"], plan
assert isinstance(plan["projects"], list) and isinstance(plan["compliance"], list), plan
# satz_review_preset: the messages of the review-preset step, as data
review = ok(10)
assert review["pack"].endswith("bad.satz") and review["folded_into"] == "synthetic", review
errors = [f for f in review["findings"] if f["severity"] == "error"]
assert len(errors) >= 4 and {f["kind"] for f in review["findings"]} == {"pack"}, review["findings"]
# satz_restrict: the level shrinks, a write is refused from then on, and it is never raised back
assert "level is now 'read'" in m[11]["result"]["content"][0]["text"], m[11]
assert not m[11]["result"].get("isError"), m[11]
assert "needs 'write'" in refused(12), refused(12)
assert "restrict only ever shrinks" in refused(13), refused(13)
assert ok(14)["organization_id"] == plan["organization_id"], "a read tool is refused after satz_restrict"
fixed = read("tmp/mcp-fixed.jsonl")[2]["result"]
assert fixed.get("isError") and "--self-gated" in fixed["content"][0]["text"], fixed
PYEOF

step "fleet-v1: clean, body delta, moved address set, and an estate nobody checked"
# V1 is the only check that catches an estate which quietly stopped transpiling or
# whose written resource SET moved. Its own four outcomes are worth a gate,
# because the one that matters most — a checkout that was never looked at — is
# the one a naive script reports as success.
mkdir -p tmp/fleet/estate/yaml tmp/fleet/estate/presets
cp -R "$root/tests/schemas" tmp/fleet/estate/schemas
cat > tmp/fleet/estate/config.toml <<'EOF'
yaml_dir = "yaml"
hcl_dir = "hcl"
include_dirs = [".", "yaml"]
schema_dir = "schemas"
presets_dir = "presets"
tf_tool = "tofu"
google_providers = ["google", "google-beta"]
provider_version = "7.14.1"
EOF
cat > tmp/fleet/estate/yaml/fixture.satz <<'EOF'
estate fleet_fixture

params {
  customer_organization_id = "123456789012"
  customer_shortname = "acme"
  infra_project_name = "acme-infra-001"
  deployment_engine = "tofu"
  deployment_mode = "local"
}

terraform {
  backend {
    local { path = "terraform.tfstate" }
  }
}

google_folder {
  first { display_name = "First" }
  second { display_name = "Second" }
}
EOF
# The baseline: what the estate written "before".
"$satz" --config tmp/fleet/estate transpile fixture.satz >/dev/null 2>&1 \
  || fail "the fleet-v1 fixture does not transpile"
cp -R tmp/fleet/estate/hcl tmp/fleet/baseline

run_v1() {  # run_v1 <expected-exit> <label> [args...]
  local want="$1" label="$2"; shift 2
  local rc=0
  SATZ="$satz" bash "$root/scripts/fleet-v1.sh" "$@" > tmp/fleet/out.txt 2>&1 || rc=$?
  [ "$rc" = "$want" ] || fail "fleet-v1 $label: expected exit $want, got $rc:\n$(cat tmp/fleet/out.txt)"
}

# 1 · nothing changed
run_v1 0 "clean" tmp/fleet/estate
grep -q 'no body delta' tmp/fleet/out.txt || fail "fleet-v1 did not report a clean estate:\n$(cat tmp/fleet/out.txt)"

# 2 · a block body differs — the estate is the same shape, an attribute is not
sed -i.bak 's/display_name = "First"/display_name = "Moved"/' tmp/fleet/estate/hcl/main.tf
run_v1 2 "body delta" tmp/fleet/estate
grep -q 'address set identical' tmp/fleet/out.txt || fail "a body delta was not reported as one:\n$(cat tmp/fleet/out.txt)"
grep -q 'google_folder.first' tmp/fleet/out.txt || fail "the changed block was not named:\n$(cat tmp/fleet/out.txt)"
#     ... and --verbose shows WHAT differs, under the block it names.
run_v1 2 "body delta, verbose" -v tmp/fleet/estate
grep -q '^ *+ *display_name = "First"' tmp/fleet/out.txt \
  || fail "--verbose did not print the block diff:\n$(cat tmp/fleet/out.txt)"

# 3 · the address set moved — a resource the baseline never had. BLOCKER.
rm -rf tmp/fleet/estate/hcl
cp -R tmp/fleet/baseline tmp/fleet/estate/hcl
python3 - <<'PYEOF'
import pathlib
p = pathlib.Path("tmp/fleet/estate/hcl/main.tf")
text = p.read_text()
start = text.index('resource "google_folder" "second"')
end = text.index("\n}\n", start) + 3
p.write_text(text[:start] + text[end:])
PYEOF
run_v1 1 "moved address set" tmp/fleet/estate
grep -q 'address set moved' tmp/fleet/out.txt || fail "a new address was not reported as a blocker:\n$(cat tmp/fleet/out.txt)"
grep -q '+ google_folder.second' tmp/fleet/out.txt || fail "the added address was not named:\n$(cat tmp/fleet/out.txt)"

# 4 · an estate nobody checked is not a pass. The roster is read in the markdown
#     table form a fleet note already uses, so no second list has to be kept.
rm -rf tmp/fleet/estate/hcl
cp -R tmp/fleet/baseline tmp/fleet/estate/hcl
cat > tmp/fleet/roster.md <<EOF
| code | repo | path |
|---|---|---|
| E01 | fixture | \`$PWD/tmp/fleet/estate\` |
| E02 | gone | \`$PWD/tmp/fleet/not-here\` |
EOF
run_v1 0 "unavailable is not a failure by default" --roster tmp/fleet/roster.md
grep -q 'UNAVAILABLE' tmp/fleet/out.txt || fail "a missing checkout was not reported:\n$(cat tmp/fleet/out.txt)"
run_v1 1 "--require-all" --roster tmp/fleet/roster.md --require-all
grep -q 'never checked' tmp/fleet/out.txt || fail "--require-all did not fail on an unchecked estate:\n$(cat tmp/fleet/out.txt)"

step "scan-plan and generate-migration: a rename is paired by its identity, an unpaired delete is named, and the script hands each address over as one word"
"$satz" --config . scan-plan state-migration/plan.json --output tmp/mapping.yaml > tmp/scan-plan.txt 2>&1 \
  || fail "scan-plan failed:\n$(cat tmp/scan-plan.txt)"
grep -qx '2 state move(s) out of 3 resource(s) to delete and 2 to create' tmp/scan-plan.txt \
  || fail "scan-plan did not count the plan:\n$(cat tmp/scan-plan.txt)"
grep -qx 'google_pubsub_topic.events_old: google_pubsub_topic.events' tmp/mapping.yaml \
  || fail "scan-plan did not pair the topic with the one of the same name and project:\n$(cat tmp/mapping.yaml)"
grep -q "by_team\[\"team's\"\]" tmp/mapping.yaml && grep -q "teams\[\"team's\"\]" tmp/mapping.yaml \
  || fail "scan-plan did not pair the keyed topic:\n$(cat tmp/mapping.yaml)"
[ "$(grep -c . tmp/mapping.yaml)" = 2 ] || fail "the mapping holds a line that is no pair:\n$(cat tmp/mapping.yaml)"
grep -q '^not matched (1)' tmp/scan-plan.txt \
  && grep -qx '  google_storage_bucket.retired: the plan creates no google_storage_bucket' tmp/scan-plan.txt \
  || fail "scan-plan did not name the delete it could not pair, with the reason:\n$(cat tmp/scan-plan.txt)"
if grep -q 'google_storage_bucket' tmp/mapping.yaml; then fail "a delete nothing pairs with is in the mapping:\n$(cat tmp/mapping.yaml)"; fi
"$satz" --config . generate-migration tmp/mapping.yaml --output tmp/migrate.sh > tmp/generate-migration.txt 2>&1 \
  || fail "generate-migration failed:\n$(cat tmp/generate-migration.txt)"
# the address holds a `'`, which ends a single-quoted word: it is written '\'' inside one
grep -qF "mv_state 'google_pubsub_topic.by_team[\"team'\\''s\"]' 'google_pubsub_topic.teams[\"team'\\''s\"]'" tmp/migrate.sh \
  || fail "generate-migration did not quote the address that holds a quote:\n$(grep mv_state tmp/migrate.sh)"
# and the script, run against a stand-in for the tool, hands every address over whole
rm -rf tmp/fake-state-mv tmp/migrate-hcl && mkdir -p tmp/fake-state-mv tmp/migrate-hcl
printf '#!/bin/sh\nprintf "%%s|%%s|%%s|%%s|%%s\\n" "$#" "$1" "$2" "$3" "$4" >> "$STATE_MV_LOG"\n' > tmp/fake-state-mv/tofu
chmod +x tmp/fake-state-mv/tofu
sed "s|^HCL_DIR=.*|HCL_DIR='$PWD/tmp/migrate-hcl'|" tmp/migrate.sh > tmp/migrate-run.sh
STATE_MV_LOG="$PWD/tmp/state-mv.log" PATH="$PWD/tmp/fake-state-mv:$PATH" bash tmp/migrate-run.sh > tmp/migrate-run.txt 2>&1 \
  || fail "the generated script failed against a tool that moves everything:\n$(cat tmp/migrate-run.txt)"
grep -qxF "4|state|mv|google_pubsub_topic.by_team[\"team's\"]|google_pubsub_topic.teams[\"team's\"]" tmp/state-mv.log \
  || fail "the address that holds a quote did not reach \`state mv\` as one word:\n$(cat tmp/state-mv.log)"
grep -qxF "4|state|mv|google_pubsub_topic.events_old|google_pubsub_topic.events" tmp/state-mv.log \
  || fail "the plain move did not reach \`state mv\`:\n$(cat tmp/state-mv.log)"
grep -qx 'state moves: 2 moved, 0 failed (of 2)' tmp/migrate-run.txt \
  || fail "the generated script did not end with the count of moves:\n$(cat tmp/migrate-run.txt)"

step "completion: a script for each shell on stdout, and a shell it does not know is refused"
for sh_marker in "bash:_satz()" "zsh:#compdef satz" "fish:__fish_satz" "powershell:Register-ArgumentCompleter"; do
  sh="${sh_marker%%:*}"; marker="${sh_marker#*:}"
  "$satz" completion "$sh" > "tmp/completion.$sh" 2> "tmp/completion.$sh.err" \
    || fail "completion $sh failed:\n$(cat "tmp/completion.$sh.err")"
  grep -qF -- "$marker" "tmp/completion.$sh" || fail "completion $sh printed no $sh script (no '$marker'):\n$(head -5 "tmp/completion.$sh")"
  grep -q 'report-compliance' "tmp/completion.$sh" || fail "the $sh completion script does not complete the commands"
done
"$satz" completion nushell > tmp/completion.unknown 2>&1 && fail "completion took a shell it has no script for"
grep -q "Unknown shell 'nushell'. Supported shells: bash, zsh, fish, powershell" tmp/completion.unknown \
  || fail "the refusal of an unknown shell does not name the supported ones:\n$(cat tmp/completion.unknown)"

step "open-readme: the documentation site is handed to the system's opener, and an opener that fails is an error"
docs_url="$(sed -n 's/^pub(crate) const DOCS_URL: &str = "\(.*\)";$/\1/p' "$root/src/github.rs")"
[ -n "$docs_url" ] || fail "could not read DOCS_URL from src/github.rs"
rm -rf tmp/fake-open && mkdir -p tmp/fake-open
for opener in open xdg-open; do
  printf '#!/bin/sh\nprintf "%%s\\n" "$@" >> "$OPENED_LOG"\nexit "${OPENER_EXIT:-0}"\n' > "tmp/fake-open/$opener"
  chmod +x "tmp/fake-open/$opener"
done
OPENED_LOG="$PWD/tmp/opened.log" PATH="$PWD/tmp/fake-open:$PATH" "$satz" open-readme > tmp/open-readme.txt 2>&1 \
  || fail "open-readme failed:\n$(cat tmp/open-readme.txt)"
grep -qxF "$docs_url" tmp/opened.log || fail "open-readme did not open $docs_url:\n$(cat tmp/opened.log 2>/dev/null)"
OPENER_EXIT=3 OPENED_LOG="$PWD/tmp/opened.log" PATH="$PWD/tmp/fake-open:$PATH" "$satz" open-readme > tmp/open-readme-fail.txt 2>&1 \
  && fail "open-readme reported success although the opener failed"
grep -q "could not open $docs_url" tmp/open-readme-fail.txt || fail "open-readme did not say what it could not open:\n$(cat tmp/open-readme-fail.txt)"

step "update-schema: the schema the tool prints is written per provider; one for another provider is refused"
# `update-schema` runs `<tf_tool> init` (the provider download) and `<tf_tool> providers schema -json`.
# The stand-in answers for the provider main.tf asks for, or — SCHEMA_OF set — for that one.
rm -rf tmp/update-schema && mkdir -p tmp/update-schema/bin
cat > tmp/update-schema/bin/tofu <<'TOFU'
#!/bin/sh
[ "$1" = init ] && exit 0
source="${SCHEMA_OF:-$(sed -n 's/^ *source = "\(.*\)"$/\1/p' main.tf)}"
printf '{"format_version":"1.0","provider_schemas":{"registry.opentofu.org/%s":{"resource_schemas":{}}}}\n' "$source"
TOFU
chmod +x tmp/update-schema/bin/tofu
printf 'yaml_dir = "yaml"\nschema_dir = "schemas"\ngoogle_providers = ["google", "google-beta"]\nprovider_version = "7.14.1"\n' > tmp/update-schema/config.toml
(cd tmp/update-schema && "$satz" --config . update-schema --tf-tool "$PWD/bin/tofu" > ../update-schema.txt 2>&1) \
  || fail "update-schema failed:\n$(cat tmp/update-schema.txt)"
for provider in google google-beta; do
  grep -q "\"registry.opentofu.org/hashicorp/$provider\"" "tmp/update-schema/schemas/$provider.json" 2>/dev/null \
    || fail "update-schema did not write the $provider schema:\n$(cat tmp/update-schema.txt)"
  grep -q "Updating schema for $provider version 7.14.1" tmp/update-schema.txt || fail "update-schema did not name $provider and the version of the config:\n$(cat tmp/update-schema.txt)"
done
[ -z "$(find tmp/update-schema -name '.temp_schema_gen_*')" ] || fail "update-schema left its working folder behind"
(cd tmp/update-schema && SCHEMA_OF=hashicorp/google "$satz" --config . update-schema --providers google-beta --tf-tool "$PWD/bin/tofu" > ../update-schema-wrong.txt 2>&1) \
  && fail "update-schema took the google schema as google-beta's"
grep -q "delivered the wrong provider" tmp/update-schema-wrong.txt || fail "update-schema did not say that the schema is another provider's:\n$(cat tmp/update-schema-wrong.txt)"

# The commands below work against an organization, GitHub or Google's Discovery service,
# and the matrix runs offline: what it holds of each is the refusal — with the reason, and
# with nothing written — when there is nobody signed in or nothing answers.
# docs/housekeeping.md (`smoke.sh` — the command matrix) names them.
step "the organization policy commands refuse with nobody signed in, naming the sign-in, and write nothing"
live_refusal() { # <what it must not leave behind, or ""> <command and arguments…>
  local leaves="$1"; shift
  if GOOGLE_APPLICATION_CREDENTIALS=/nonexistent "$satz" --config . "$@" > tmp/live-refusal.txt 2>&1; then
    fail "$1 must not succeed with nobody signed in:\n$(cat tmp/live-refusal.txt)"
  fi
  grep -qi 'credential\|token\|auth\|sign' tmp/live-refusal.txt || fail "$1 failed for a reason other than the sign-in:\n$(cat tmp/live-refusal.txt)"
  [ -z "$leaves" ] || [ ! -e "$leaves" ] || fail "$1 was refused and still wrote $leaves"
}
live_refusal yaml/smoke-orgpolicies-export.satz export-organizational-policies smoke.satz --output smoke-orgpolicies-export.satz
live_refusal tmp/org-diff.md diff-organizational-policies smoke.satz --format markdown --out tmp/org-diff.md
live_refusal tmp/org-report.md report-organizational-policies smoke.satz --format markdown --out tmp/org-report.md
cp yaml/smoke.satz tmp/smoke-before-adopt.satz
live_refusal "" adopt-org-policies smoke.satz --dry-run
live_refusal "" adopt-org-policies smoke.satz
cmp -s yaml/smoke.satz tmp/smoke-before-adopt.satz || fail "adopt-org-policies was refused and still changed the estate"

step "map-types without an import configuration and self-update without GitHub are errors that say so"
rm -rf tmp/map-types && mkdir -p tmp/map-types/presets
printf 'yaml_dir = "yaml"\nschema_dir = "schemas"\npresets_dir = "presets"\n' > tmp/map-types/config.toml
(cd tmp/map-types && "$satz" --config . map-types > ../map-types.txt 2>&1) && fail "map-types ran without an import configuration"
grep -q 'import-config.yaml' tmp/map-types.txt || fail "map-types did not name the import configuration it lacks:\n$(cat tmp/map-types.txt)"
[ ! -e tmp/map-types/presets/type-map.yaml ] || fail "map-types was refused and still wrote a type map"
# a proxy nothing listens on: the request fails on this machine and reaches nobody
env -u NO_PROXY -u no_proxy HTTPS_PROXY=http://127.0.0.1:1 https_proxy=http://127.0.0.1:1 \
  "$satz" self-update --check-only > tmp/self-update.txt 2>&1 && fail "self-update --check-only succeeded without reaching GitHub"
grep -q '^Current version: ' tmp/self-update.txt || fail "self-update did not print the version it runs:\n$(cat tmp/self-update.txt)"
grep -q '^error: .*api.github.com' tmp/self-update.txt || fail "self-update did not name the request that failed:\n$(cat tmp/self-update.txt)"
if grep -qi 'latest version\|up to date' tmp/self-update.txt; then fail "self-update named a latest version it never read:\n$(cat tmp/self-update.txt)"; fi

step "documentation site renders (what pages.yml publishes)"
uv run "$root/scripts/build-site.py" tmp/site >/dev/null || fail "scripts/build-site.py failed"
for f in index.html docs/language.html presets/index.html; do [ -s "tmp/site/$f" ] || fail "site: $f missing"; done
# The menu always carries href="docs/language.html", so the rewrite is judged by a link
# only the README's text has: one into a section of the language reference.
grep -q 'href="docs/language.html#' tmp/site/index.html || fail "site: README's links into the language reference were not rewritten to HTML"
if grep -rqE 'href="[^":#]+\.md(#[^"]*)?"' tmp/site; then
  fail "site: a relative .md link survived the build, and it 404s on the site:\n$(grep -rhoE 'href="[^":#]+\.md(#[^"]*)?"' tmp/site | sort -u | head -5)"
fi
grep -q 'blob/main/docs/adr/0006-' tmp/site/docs/interview.html \
  || fail "site: a link to an ADR, which the site does not publish, does not go to GitHub"
# `satz <cmd> --html-help` opens the front page at #cmd-<cmd>, else at #cli-usage: the
# binary's list is the contract, read from the source rather than copied here.
documented="$(sed -n '/const DOCUMENTED: &\[&str\] = &\[/,/\];/p' "$root/src/main.rs" | grep -o '"[a-z-]*"' | tr -d '"')"
[ -n "$documented" ] || fail "site: could not read the --html-help command list from src/main.rs"
for cmd in $documented; do
  grep -q "id=\"cmd-$cmd\"" tmp/site/index.html || fail "site: --html-help opens #cmd-$cmd, which the front page does not carry"
done
grep -q 'id="cli-usage"' tmp/site/index.html || fail "site: --html-help falls back to #cli-usage, which the front page does not carry"

# CI sets SMOKE_SKIP_CARGO_TEST=1: its `checks` job runs the same tests on the same commit.
if [ -n "${SMOKE_SKIP_CARGO_TEST:-}" ]; then
  step "corpus + unit tests skipped (SMOKE_SKIP_CARGO_TEST)"
else
  step "corpus + unit tests"
  (cd "$root" && cargo test --workspace --locked --quiet 2>&1 | tail -3)
fi

rm -rf hcl interfaces project/hcl project/interfaces tmp yaml/imported-*.satz yaml/identity-*.satz evidence
printf '\nsmoke: every command ran.\n'
