use std::path::{Path, PathBuf};
use serde_yaml::Value;

use crate::gcp::ErrorClass;

/// What happened to one bootstrap step.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StepStatus {
    Created,
    AlreadyExisted,
    Skipped(String),
    /// Attempted, refused, and that is survivable: the estate's own template
    /// declares the same thing, so `tofu apply` does it with the permissions the
    /// caller does have. Unlike `Failed` this never stops the run — an engagement
    /// scoped to a folder or a single project must still be able to bootstrap.
    Deferred(String),
    /// Carries the failure's classification and the API's own message, verbatim.
    Failed(ErrorClass, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StepOutcome {
    label: String,
    status: StepStatus,
}

/// Every bootstrap action is idempotent and re-run on each invocation, so a failure is
/// recorded and the run continues rather than aborting — otherwise fixing one cause only
/// reveals the next. The exception is a permission denial, which every later step would
/// hit too.
#[derive(Debug, Default)]
struct RunSummary {
    steps: Vec<StepOutcome>,
}

impl RunSummary {
    /// Record a step, echoing it as it happens so a long run still streams progress.
    fn record(&mut self, label: impl Into<String>, status: StepStatus) {
        let outcome = StepOutcome { label: label.into(), status };
        match &outcome.status {
            StepStatus::Created => println!("  created  {}", outcome.label),
            StepStatus::AlreadyExisted => println!("  exists   {}", outcome.label),
            StepStatus::Skipped(why) => eprintln!("  skipped  {}: {}", outcome.label, why),
            StepStatus::Deferred(why) => {
                eprintln!("  deferred {}: {}", outcome.label, why);
                eprintln!("           the estate template declares it; tofu will apply it");
            }
            StepStatus::Failed(class, err) => {
                eprintln!("  FAILED   {}: {}", outcome.label, err);
                if *class == ErrorClass::QuotaProject {
                    eprintln!("           hint: {}", QUOTA_HINT);
                }
            }
        }
        self.steps.push(outcome);
    }

    fn failed(&self) -> usize {
        self.steps.iter().filter(|s| matches!(s.status, StepStatus::Failed(..))).count()
    }

    /// True once a step has failed for lack of permission. Later steps need the same or
    /// broader access, so continuing would only repeat the same denial.
    fn has_permission_failure(&self) -> bool {
        self.steps
            .iter()
            .any(|s| matches!(s.status, StepStatus::Failed(ErrorClass::PermissionDenied, _)))
    }
}

/// `default_region` as `presets/estate-core.satz` declares it — the region bootstrap
/// creates the state bucket in, and the one `satz init` writes, when the estate
/// binds none. The one place the region is written in code: what an estate really
/// works in is read from the estate, never from here.
pub(crate) const DEFAULT_REGION: &str = "europe-west3";

/// One shared hint for quota-class 403s: the failure names the billed project,
/// not the caller's permissions, and the fix is one gcloud command.
const QUOTA_HINT: &str = "this 403 is about the billed (quota) project, not a missing permission — \
                          run `gcloud auth application-default set-quota-project <project>`";

/// The note for a sign-in that names no quota project: Google bills such calls to a
/// shared client project, whose quota answers 429 under load. The infrastructure project
/// is the one to name, once it exists.
fn no_quota_project(project_id: &str) -> String {
    format!(
        "note: the sign-in names no quota project, so its calls are billed to a shared one and may be \
         refused with 429 — once {project_id} exists, run `gcloud auth application-default set-quota-project {project_id}`"
    )
}

/// Render the end-of-run report. Pure, so its shape is pinned by tests.
fn render_summary(steps: &[StepOutcome]) -> String {
    let mut out = String::from("\n=== Bootstrap summary ===\n");

    let applied: Vec<&StepOutcome> = steps
        .iter()
        .filter(|s| matches!(s.status, StepStatus::Created | StepStatus::AlreadyExisted))
        .collect();
    if !applied.is_empty() {
        out.push_str("Applied:\n");
        for s in applied {
            let verb = if s.status == StepStatus::Created { "created" } else { "exists " };
            out.push_str(&format!("  {} {}\n", verb, s.label));
        }
    }

    let skipped: Vec<(&str, &str)> = steps
        .iter()
        .filter_map(|s| match &s.status {
            StepStatus::Skipped(why) => Some((s.label.as_str(), why.as_str())),
            _ => None,
        })
        .collect();
    if !skipped.is_empty() {
        out.push_str("Skipped:\n");
        for (label, why) in skipped {
            out.push_str(&format!("  {}: {}\n", label, why));
        }
    }

    let deferred: Vec<(&str, &str)> = steps
        .iter()
        .filter_map(|s| match &s.status {
            StepStatus::Deferred(why) => Some((s.label.as_str(), why.as_str())),
            _ => None,
        })
        .collect();
    if !deferred.is_empty() {
        out.push_str("Deferred to the estate (the template declares these; tofu will apply them):\n");
        for (label, why) in deferred {
            out.push_str(&format!("  {}: {}\n", label, why));
        }
    }

    let errors: Vec<(&str, ErrorClass, &str)> = steps
        .iter()
        .filter_map(|s| match &s.status {
            StepStatus::Failed(class, err) => Some((s.label.as_str(), *class, err.as_str())),
            _ => None,
        })
        .collect();
    if !errors.is_empty() {
        out.push_str("Errors:\n");
        for (label, class, err) in &errors {
            out.push_str(&format!("  {}: {}\n", label, err));
            if *class == ErrorClass::QuotaProject {
                out.push_str(&format!("    hint: {}\n", QUOTA_HINT));
            }
        }
        out.push_str(&format!(
            "{} step(s) failed. Bootstrap is idempotent — fix the causes and re-run.\n",
            errors.len()
        ));
    } else {
        out.push_str("All steps completed.\n");
    }

    out
}

/// Stop the run when a step failed for lack of permission: later steps need
/// the same or broader access, so continuing would only repeat the same denial.
fn permission_gate(summary: &RunSummary) -> Result<(), Box<dyn std::error::Error>> {
    if summary.has_permission_failure() {
        print!("{}", render_summary(&summary.steps));
        return Err("bootstrap stopped: the signed-in identity lacks a required permission".into());
    }
    Ok(())
}

/// True when the sign-in in use is the one the config names. Addresses are
/// compared case-insensitively; the local part of an email is technically
/// case-sensitive, but no identity provider in this path treats it that way, and a
/// spurious mismatch would block a legitimate run.
fn identity_matches(expected: &str, actual: &str) -> bool {
    expected.trim().eq_ignore_ascii_case(actual.trim())
}

/// Materialize a not-yet-existing organization. The documented trigger: an
/// EXISTING Google Cloud user's first project (or billing account) creation
/// auto-provisions the organization for a Workspace/Cloud Identity domain —
/// so the infrastructure project is created parentless, the organization is awaited, its
/// id written into the estate the moment it appears, and the project placed under it
/// (Google usually attaches it itself; satz moves it only when it is not there).
/// A NEW user's trigger (console sign-in + accepting the terms) has no API substitute,
/// which is what the dry run and the timeout say.
///
/// A run that stopped after the organization appeared is continued: the organization of
/// this directory customer is visible and the infrastructure project exists, so the id is
/// written and the project placed, and the bootstrap goes on.
async fn resolve_greenfield_parent(
    client: &reqwest::Client,
    token: &str,
    config_file: &Path,
    project_id: &str,
    customer_id: Option<&str>,
    principal: Option<&str>,
    dry_run: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    println!("--- Greenfield: no organization in the estate ---");
    let Some(customer_id) = customer_id.filter(|c| !c.trim().is_empty()) else {
        return Err("greenfield needs `customer_id` in the estate: the new organization is matched \
                    by its directoryCustomerId, never taken on faith"
            .into());
    };
    let orgs = crate::gcp::resourcemanager::search_organizations(client, token)
        .await
        .map_err(|e| format!("could not search organizations: {}", e))?;
    if !orgs.is_empty() {
        let Some(org) = organization_of_customer(&orgs, customer_id) else {
            let names: Vec<&str> =
                orgs.iter().filter_map(|o| o.get("name").and_then(|n| n.as_str())).collect();
            return Err(format!(
                "{} organization(s) are visible ({}) and none is directory customer {} — fill \
                 `customer_organization_id` (`satz init` derives it from your sign-in) instead of --greenfield",
                orgs.len(),
                names.join(", "),
                customer_id
            )
            .into());
        };
        // the organization exists: a greenfield run that stopped after it appeared
        let parent = crate::gcp::resourcemanager::project_parent(client, token, project_id)
            .await
            .map_err(|e| format!("could not read project {}: {}", project_id, e))?;
        if parent.is_none() {
            return Err(format!(
                "{} is directory customer {}'s organization, and project {} does not exist: the \
                 organization was not created by a greenfield run. Fill `customer_organization_id = \"{}\"` \
                 (`satz init` derives it from your sign-in) and run `satz bootstrap` without --greenfield",
                org,
                customer_id,
                project_id,
                org.trim_start_matches("organizations/")
            )
            .into());
        }
        println!("{} exists and project {} with it: continuing the greenfield run", org, project_id);
        if dry_run {
            println!(
                "would write customer_organization_id = \"{}\" into {}, place {} under {} if it is \
                 not there, and go on with the bootstrap",
                org.trim_start_matches("organizations/"),
                config_file.display(),
                project_id,
                org
            );
            return Ok(org);
        }
        record_organization(config_file, &org)?;
        grant_first_admin(client, token, &org, principal).await?;
        place_under(client, token, project_id, &org).await?;
        return Ok(org);
    }
    if dry_run {
        println!(
            "would create project {} WITHOUT a parent (the documented trigger for organization \
             auto-provisioning), poll organizations:search for directoryCustomerId {}, write the \
             organization's id into {} as soon as it appears, bind roles/resourcemanager.organizationAdmin \
             to the signed-in admin there, and place the project under it",
            project_id,
            customer_id,
            config_file.display()
        );
        println!("{}", TERMS_FIRST);
        return Err(
            "greenfield --dry-run stops here: everything after the parentless create depends on \
             the organization appearing"
                .into(),
        );
    }

    println!(
        "Creating project {} without a parent (triggers organization auto-provisioning)...",
        project_id
    );
    crate::gcp::resourcemanager::create_project(client, token, project_id, None)
        .await
        .map_err(|e| format!("parentless project creation failed: {}", e))?;

    println!(
        "Waiting for the organization to appear (directoryCustomerId {}, up to 5 minutes)...",
        customer_id
    );
    let mut org: Option<String> = None;
    for _ in 0..30u32 {
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        let orgs = crate::gcp::resourcemanager::search_organizations(client, token)
            .await
            .map_err(|e| format!("could not search organizations: {}", e))?;
        if let Some(hit) = organization_of_customer(&orgs, customer_id) {
            org = Some(hit);
            break;
        }
    }
    let Some(org) = org else {
        return Err(format!(
            "the organization did not appear within 5 minutes. {} Project {} exists \
             parentless; re-run `satz bootstrap <estate> --greenfield` once the organization is \
             there, and it continues from the project.",
            TERMS_FIRST, project_id
        )
        .into());
    };
    println!("Organization appeared: {}", org);
    // the id goes into the estate first: whatever fails after it, the estate names its
    // organization, and the next run starts from there
    record_organization(config_file, &org)?;
    grant_first_admin(client, token, &org, principal).await?;
    place_under(client, token, project_id, &org).await?;
    Ok(org)
}

/// What a greenfield run needs before its first project: printed by the dry run and named
/// when the organization does not appear.
const TERMS_FIRST: &str = "Before the run: the tenant's admin signs in to the Google Cloud console once \
     and accepts the terms of service — a user who has not is refused by the APIs with \
     FAILED_PRECONDITION, and for a new user that sign-in is what creates the organization.";

/// A bootstrap that failed on a precondition: the error, and — since the one precondition
/// a first run meets is the terms of service nobody accepted — what to do about it.
pub(crate) fn with_terms_hint(error: String) -> String {
    if error.contains("FAILED_PRECONDITION") {
        format!(
            "{error}\n\nA FAILED_PRECONDITION on a first bootstrap is most often the Google Cloud terms of \
             service: the signed-in admin signs in to the console (https://console.cloud.google.com) \
             once, accepts them, and runs the bootstrap again."
        )
    } else {
        error
    }
}

/// The tenant's first admin holds the new organization's IAM rights as a super admin,
/// with no role bound — the console's organization setup binds
/// `roles/resourcemanager.organizationAdmin` explicitly, and so does a greenfield run, so
/// the rest of the bootstrap works on a role and not on the implicit right alone.
const FIRST_ADMIN_ROLE: &str = "roles/resourcemanager.organizationAdmin";

async fn grant_first_admin(client: &reqwest::Client, token: &str, org: &str, principal: Option<&str>) -> Result<(), String> {
    let Some(principal) = principal else {
        println!(
            "note: the signed-in identity is not known, so {} is not bound on {} — bind it to the \
             admin with `gcloud organizations add-iam-policy-binding {} --member=user:<admin> --role={}`",
            FIRST_ADMIN_ROLE,
            org,
            org.trim_start_matches("organizations/"),
            FIRST_ADMIN_ROLE
        );
        return Ok(());
    };
    let member = format!("user:{}", principal);
    for attempt in 1..=3 {
        let mut policy = crate::gcp::resourcemanager::get_iam_policy(client, token, org)
            .await
            .map_err(|e| format!("could not read the IAM policy of {}: {}", org, e))?;
        if !crate::gcp::add_binding(&mut policy, FIRST_ADMIN_ROLE, &member) {
            println!("{} holds {} on {} already", member, FIRST_ADMIN_ROLE, org);
            return Ok(());
        }
        match crate::gcp::resourcemanager::set_iam_policy(client, token, org, &policy).await {
            Ok(()) => {
                println!("Bound {} to {} on {}, as the console's organization setup does", FIRST_ADMIN_ROLE, member, org);
                return Ok(());
            }
            Err(e) if e.class() == crate::gcp::ErrorClass::Conflict && attempt < 3 => continue,
            Err(e) => return Err(format!("could not bind {} to {} on {}: {}", FIRST_ADMIN_ROLE, member, org, e)),
        }
    }
    Err(format!("could not bind {} on {}: the policy kept changing", FIRST_ADMIN_ROLE, org))
}

/// The organization whose directoryCustomerId is `customer_id`, among those listed.
fn organization_of_customer(orgs: &[serde_json::Value], customer_id: &str) -> Option<String> {
    orgs.iter()
        .find(|o| o.get("directoryCustomerId").and_then(|c| c.as_str()) == Some(customer_id))
        .and_then(|o| o.get("name").and_then(|n| n.as_str()))
        .map(str::to_string)
}

/// Write the organization's id into the estate and say so.
fn record_organization(config_file: &Path, org: &str) -> Result<(), String> {
    let bare = org.trim_start_matches("organizations/");
    write_param_value(config_file, "customer_organization_id", bare)?;
    println!("Wrote customer_organization_id = \"{}\" into {}", bare, config_file.display());
    Ok(())
}

/// Put the project under `org`: read where it stands first, since Google attaches a
/// parentless project to the organization it provisions; move it only when it stands
/// elsewhere, and read again after a refused move — a project that arrived under the
/// organization meanwhile is where it belongs.
async fn place_under(client: &reqwest::Client, token: &str, project_id: &str, org: &str) -> Result<(), String> {
    let parent = |p: Option<String>| p.ok_or_else(|| format!("project {} does not exist", project_id));
    let now = parent(
        crate::gcp::resourcemanager::project_parent(client, token, project_id)
            .await
            .map_err(|e| format!("could not read project {}: {}", project_id, e))?,
    )?;
    if now == org {
        println!("{} is under {} already", project_id, org);
        return Ok(());
    }
    match crate::gcp::resourcemanager::move_project(client, token, project_id, org).await {
        Ok(()) => {
            println!("Moved {} under {}", project_id, org);
            Ok(())
        }
        Err(e) => {
            let after = crate::gcp::resourcemanager::project_parent(client, token, project_id).await;
            match after {
                Ok(Some(p)) if p == org => {
                    println!("{} is under {}", project_id, org);
                    Ok(())
                }
                _ => Err(format!("could not move {} under {}: {}", project_id, org, e)),
            }
        }
    }
}

/// Write the organization the greenfield run created into the estate's params.
fn write_param_value(estate: &Path, param: &str, value: &str) -> Result<(), String> {
    let text = crate::fsx::read_to_string(estate).map_err(|e| format!("{}: {}", estate.display(), e))?;
    let rewritten = fill_param(&text, param, value)?;
    crate::fsx::write_edited_satz(estate, &text, &rewritten).map_err(|e| e.to_string())
}

/// The pure half of the write-back, pinned by tests. The estate binds the param
/// already — greenfield fills what `init` wrote `none` (or an empty id) — and a present,
/// different value is an error, never a silent overwrite. The write itself is `interview::bind`, the
/// one writer of a param, so the line keeps its indentation and its alignment and
/// nothing is ever bound a second time.
fn fill_param(text: &str, param: &str, value: &str) -> Result<String, String> {
    let current = crate::interview::bound_literal(text, param)?
        .ok_or_else(|| format!("param `{}` not found in the estate", param))?;
    let current = if current == satz_core::satz::NONE { "\"\"".to_string() } else { current };
    let Some(current) = current.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
        return Err(format!("param `{}` is not a quoted string in the estate", param));
    };
    if !current.is_empty() && current != value {
        return Err(format!(
            "param `{}` already carries {:?} (expected `none`, empty or {:?}) — not overwriting",
            param, current, value
        ));
    }
    crate::interview::bind(text, param, &Value::String(value.to_string()))
}

/// What the state manages: every address, and the live object behind each one.
///
/// A set of addresses answers "is THIS address managed". It cannot answer the
/// question a pack rename asks — "is this LIVE object already managed, under
/// some other name" — and that is the question whose wrong answer imports one
/// live policy into the state twice (E08, 2026-09-09: CIS 2.6 renamed six
/// superseded blocks, adopt re-imported the live policies under the new
/// addresses, and the next plan proposed to DESTROY the old ones, which would
/// have deleted the policies for real).
#[derive(Debug, Default, Clone)]
pub(crate) struct StateIndex {
    addresses: std::collections::BTreeSet<String>,
    /// `(type, live id)` → the address managing it. Keyed by type as well as
    /// id because an id is only unique within its type.
    by_object: std::collections::BTreeMap<(String, String), String>,
    /// Organization policies whose state holds rules. Switching one of these to
    /// `reset = true` in place is refused by the API — whatever `reset` the state
    /// records beside the rules.
    holding_rules: std::collections::BTreeSet<String>,
}

impl StateIndex {
    pub(crate) fn manages(&self, address: &str) -> bool {
        self.addresses.contains(address)
    }

    /// The address this exact live object is managed under, if any. Exact
    /// match on both halves: a near-match is not evidence of sameness, and
    /// guessing here would move the wrong resource.
    pub(crate) fn address_of(&self, tf_type: &str, id: &str) -> Option<&str> {
        self.by_object.get(&(tf_type.to_string(), id.to_string())).map(String::as_str)
    }

    /// Whether the state holds this organization policy with rules.
    pub(crate) fn holds_rules(&self, address: &str) -> bool {
        self.holding_rules.contains(address)
    }

    #[cfg(test)]
    pub(crate) fn with_rules(mut self, addresses: &[&str]) -> Self {
        self.holding_rules.extend(addresses.iter().map(|a| a.to_string()));
        self
    }

    #[cfg(test)]
    pub(crate) fn from_objects(objects: &[(&str, &str, &str)]) -> Self {
        let mut idx = Self::default();
        for (address, tf_type, id) in objects {
            idx.addresses.insert((*address).to_string());
            idx.by_object.insert(((*tf_type).to_string(), (*id).to_string()), (*address).to_string());
        }
        idx
    }
}

/// The state as `tf_tool show -json` in `working_dir` reports it. An unreadable
/// state comes back as the error string — the caller decides whether that is
/// fatal; on a first adopt there is no state yet, which is not an error
/// condition.
pub(crate) fn state_index(
    tf_tool: &str,
    working_dir: &std::path::Path,
) -> Result<StateIndex, String> {
    let output = std::process::Command::new(tf_tool)
        .current_dir(working_dir)
        .args(["show", "-json"])
        .output()
        .map_err(|e| format!("could not run {} show -json: {}", tf_tool, e))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    parse_state_json(&String::from_utf8_lossy(&output.stdout))
}

/// The pure half of the state read. An empty state prints no `values` at all,
/// which is an empty index and not a parse failure.
fn parse_state_json(stdout: &str) -> Result<StateIndex, String> {
    let mut idx = StateIndex::default();
    if stdout.trim().is_empty() {
        return Ok(idx);
    }
    let doc: serde_json::Value = serde_json::from_str(stdout)
        .map_err(|e| format!("the state did not parse as JSON: {}", e))?;
    if let Some(root) = doc.get("values").and_then(|v| v.get("root_module")) {
        index_module(root, &mut idx);
    }
    Ok(idx)
}

fn index_module(module: &serde_json::Value, idx: &mut StateIndex) {
    if let Some(resources) = module.get("resources").and_then(|r| r.as_array()) {
        for res in resources {
            let Some(address) = res.get("address").and_then(|a| a.as_str()) else { continue };
            idx.addresses.insert(address.to_string());
            // A data source is read, not managed: it can be neither imported
            // nor moved, so indexing it could only produce a wrong match.
            if res.get("mode").and_then(|m| m.as_str()) == Some("data") {
                continue;
            }
            if res.get("type").and_then(|t| t.as_str()) == Some("google_org_policy_policy") {
                // Rules in the state are what the API refuses to update into a reset,
                // and `reset` beside them does not change that. `adopt` imports a live
                // policy that holds rules onto the `-superseded` address, whose state
                // then reads `reset = true` WITH rules — the one shape that needs the
                // replace, and the one a `!reset` term here filtered out.
                let spec = res.get("values").and_then(|v| v.get("spec")).and_then(|s| s.get(0));
                let rules = spec.and_then(|s| s.get("rules")).and_then(|r| r.as_array()).is_some_and(|r| !r.is_empty());
                if rules {
                    idx.holding_rules.insert(address.to_string());
                }
            }
            let (Some(tf_type), Some(id)) = (
                res.get("type").and_then(|t| t.as_str()),
                res.get("values").and_then(|v| v.get("id")).and_then(|i| i.as_str()),
            ) else {
                continue;
            };
            // First address wins. One live object under two addresses is
            // already the damage this index exists to prevent; reading it back
            // is not the moment to repair it.
            idx.by_object
                .entry((tf_type.to_string(), id.to_string()))
                .or_insert_with(|| address.to_string());
        }
    }
    if let Some(children) = module.get("child_modules").and_then(|c| c.as_array()) {
        for child in children {
            index_module(child, idx);
        }
    }
}

/// `tf_tool state mv <old> <new>`: the same live object, under the name the
/// estate now gives it. Returns whether the move succeeded.
pub(crate) fn run_state_mv(
    tf_tool: &str,
    working_dir: &std::path::Path,
    old_address: &str,
    new_address: &str,
) -> bool {
    println!("Moving {} -> {} (same live object)...", old_address, new_address);
    let output = std::process::Command::new(tf_tool)
        .current_dir(working_dir)
        .arg("state")
        .arg("mv")
        .arg(old_address)
        .arg(new_address)
        .output();
    match output {
        Ok(out) if out.status.success() => {
            println!("- {}: moved from {}.", new_address, old_address);
            true
        }
        Ok(out) => {
            println!(
                "- {}: move failed. (stderr: {})",
                new_address,
                String::from_utf8_lossy(&out.stderr).trim()
            );
            false
        }
        Err(e) => {
            println!("- {}: could not run {} state mv: {}", new_address, tf_tool, e);
            false
        }
    }
}

/// Read a bootstrap config the same way `transpile` does: expand `!include` directives,
/// then resolve the `!join` / `!format` custom tags.
///
/// Reading it any other way is what made bootstrap fail on configs that include the
/// shipped presets: those reference anchors defined in the parent file, so an
/// un-expanded parse dies on an undefined alias, and their `!format` members stay as
/// tagged values that `as_str()` refuses to read.
///
/// Returns `(vars_view, resolved)`. `merge_variables` strips `variables:` blocks and
/// promotes them to the root, so `vars_view` is kept as the pre-merge view for lookups
/// that address `variables:` directly; `resolved` is the merged document.
fn load_bootstrap_yaml(
    config_file: &Path,
    include_dirs: &[String],
) -> Result<(Value, Value), Box<dyn std::error::Error>> {
    // The estate reads as Satz. Bootstrap only ever addresses the parameter
    // table — every `lookup` below names a param, never a document position —
    // so the table synthesized into the two shapes the lookups expect serves
    // it exactly.
    if config_file.extension().and_then(|e| e.to_str()) != Some("satz") {
        return Err(format!(
            "{} is not a Satz estate — bootstrap reads Satz only; convert with `satz import <file>.yaml`",
            config_file.display()
        )
        .into());
    }
    let params = crate::satz_estate_params(config_file, include_dirs)?;
    let mut flat = serde_yaml::Mapping::new();
    for (k, v) in params {
        flat.insert(Value::String(k), v);
    }
    let mut with_block = serde_yaml::Mapping::new();
    with_block.insert(Value::String("variables".into()), Value::Mapping(flat.clone()));
    Ok((Value::Mapping(with_block), Value::Mapping(flat)))
}

#[allow(clippy::too_many_arguments)]
pub async fn bootstrap(
    config_file: PathBuf,
    // the services the estate declares on its infrastructure project — enabled
    // before `tofu` runs, so the first apply never races an API
    estate_services: &[String],
    // the ones among them left to the first apply, each with why: Compute, where
    // the estate declares `compute.skipDefaultNetworkCreation` enforcing and the
    // apply has to create the policy before Compute goes on (ADR 0080)
    deferred_services: &[(String, String)],
    dry_run: bool,
    greenfield: bool,
    no_default_grants: bool,
    runtime_config: crate::settings::ToolConfig,
    cli_config: Option<PathBuf>,
    cli_validation: Option<String>,
    cli_verbose: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    println!("Loading configuration from {}...", config_file.display());
    let (vars_view, resolved) = load_bootstrap_yaml(&config_file, &runtime_config.include_dirs)?;

    // A value may live in the config's own `variables:` block, or — once includes are
    // expanded and merged — at the root of the merged document. Check both, trying each
    // accepted spelling in turn.
    let lookup = |names: &[&str]| -> Option<Value> {
        let block = vars_view.get("variables").and_then(|v| v.as_mapping());
        for name in names {
            if let Some(v) = block.and_then(|m| m.get(Value::String((*name).to_string()))) {
                return Some(v.clone());
            }
            if let Some(v) = resolved.get(*name) {
                return Some(v.clone());
            }
        }
        None
    };
    let lookup_str = |names: &[&str]| -> Option<String> {
        lookup(names).and_then(|v| match v {
            // Numeric ids (organization, billing) are routinely written unquoted in YAML.
            Value::String(s) => Some(s),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
    };

    let sn = lookup_str(&["customer_shortname"])
        .ok_or_else(|| format!("Missing `customer_shortname` in {}", config_file.display()))?;
    let bid = lookup_str(&["billing_account_infra"])
        .ok_or_else(|| format!("Missing `billing_account_infra` in {}", config_file.display()))?;
    // the default `presets/estate-core.satz` declares, taken — and said — for an estate
    // that binds none and does not use the pack
    let r = lookup_str(&["default_region"]).unwrap_or_else(|| {
        println!("default_region not set — using {}, the documented default", DEFAULT_REGION);
        DEFAULT_REGION.to_string()
    });
    // Empty = greenfield territory: allowed only with --greenfield, checked
    // below before any sign-in is needed.
    let oid_val = lookup_str(&["customer_organization_id"]).unwrap_or_default();
    let final_proj_id = lookup_str(&["infra_project_name"]);
    let final_bucket = lookup_str(&["infra_bucket_name"]);

    let org_known = !oid_val.trim().is_empty();
    let parent = if org_known {
        crate::org_policy::normalize_parent(&oid_val)
    } else {
        "(no organization yet — greenfield)".to_string()
    };

    if !org_known && !greenfield {
        return Err("no organization id in the estate: `customer_organization_id` is empty — there is no organization to install into.\n\
             If the organization exists: `satz init` derives the id from your sign-in, or fill the param.\n\
             If this is a brand-new tenant (directory + billing, no organization yet), run\n\
             `satz bootstrap <estate> --greenfield`: it creates the infrastructure project WITHOUT a parent — the\n\
             documented trigger for Google's organization auto-provisioning — waits for the organization,\n\
             moves the project under it and writes the id back into the estate."
            .into());
    }

    // No default for either name: the estate declares the project under its own
    // `infra_project_name` and the state bucket under its own `infra_bucket_name`, so a
    // project or bucket bootstrap named itself is one the estate does not know. The
    // default lives in one place, `presets/estate-core.satz`
    // (`{customer_shortname}-infra-001-state`), and the estate that uses the pack
    // resolves it. Unset, each is refused by the gate below, by name.
    let bucket_name = final_bucket;
    // the address the provider impersonates once the estate is in cloud mode — the
    // emitter's own derivation, so what bootstrap prints is what every later run acts as
    let sa_email = lookup_str(&["svc_iac_account"])
        .filter(|a| !a.trim().is_empty())
        .zip(final_proj_id.as_deref())
        .map(|(a, p)| format!("{}@{}.iam.gserviceaccount.com", a, p));

    println!("--- Bootstrap Plan ---");
    println!("Parent:          {}", parent);
    println!("Shortname:       {}", sn);
    println!("Billing ID:      {}", bid);
    println!("Region:          {}", r);
    println!("Project ID:      {}", final_proj_id.as_deref().unwrap_or("(not set)"));
    println!("Bucket:          {}", bucket_name.as_deref().unwrap_or("(not set)"));
    println!("Service Account: {}", sa_email.as_deref().unwrap_or("(the estate declares no svc_iac_account)"));
    println!("----------------------");
    println!("{}", TERMS_FIRST);

    // The gate, before a sign-in is asked for: an empty or malformed param
    // used to reach Google inside a URL and come back as an HTML 404, and a
    // plausible-but-wrong organization id used to produce an ordinary-looking
    // prerequisites check against somebody else's organization.
    if let Err(detail) = crate::day_zero::gate(&crate::day_zero::DayZero {
        shortname: &sn,
        organization_id: oid_val.trim(),
        greenfield,
        billing_account: &bid,
        project_id: final_proj_id.as_deref(),
        bucket_name: bucket_name.as_deref(),
    }) {
        return Err(detail.into());
    }
    let (Some(project_id), Some(bucket_name)) = (final_proj_id, bucket_name) else {
        unreachable!("the gate refuses an estate that sets no infra_project_name or infra_bucket_name")
    };

    if dry_run {
        println!("Dry run: nothing will be created; the identity check and the prerequisites check are read-only.");
    }

    // 1. Get Authentication Token. On a dry run, a missing sign-in ends the
    // run with a NAMED skip: the plan above is still useful offline, but a
    // prerequisites check that silently did not happen must never read as one that
    // passed.
    println!("Authenticating with the sign-in of this computer...");
    let token = match crate::gcp::access_token().await {
        Ok(t) => t,
        Err(e) if dry_run => {
            println!(
                "prerequisites check: SKIPPED — no usable sign-in ({}). Run `gcloud auth \
                 application-default login`, then re-run --dry-run to check permissions.",
                e
            );
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };

    let client = reqwest::Client::new();
    if crate::org_policy::resolve_quota_project().is_none() {
        println!("{}", no_quota_project(&project_id));
    }

    // 1.5 Verify we are running as the admin this config expects.
    // Every call below is made as the signed-in principal, so running as anyone else either
    // fails on a missing permission or, worse, succeeds against the wrong identity.
    // Check before touching anything.
    let expected_admin = match (lookup_str(&["first_admin"]), lookup_str(&["customer_domain"])) {
        (Some(local), Some(domain)) if !local.is_empty() && !domain.is_empty() => {
            // `first-admin` is normally the local part, but accept a full address too.
            Some(if local.contains('@') { local } else { format!("{}@{}", local, domain) })
        }
        _ => None,
    };

    // The identity is resolved even when the config cannot be verified against
    // it: the prerequisites check needs the principal for its self-grant member string.
    let resolved_identity = crate::gcp::identity::resolve_adc_identity(&client, &token).await;
    match (&expected_admin, &resolved_identity) {
        (Some(expected), None) => {
            return Err(format!(
                "could not verify the signed-in identity, so it cannot be \
                 checked against the configured admin '{expected}'.\n\n\
                 Authenticate with:  gcloud auth application-default login {expected}"
            )
            .into());
        }
        (Some(expected), Some((actual, source))) => {
            if !identity_matches(expected, actual) {
                return Err(format!(
                    "the signed-in identity '{actual}' does not match the configured admin '{expected}'.\n\
                     The sign-in belongs to '{actual}' (determined via {}), \
                     and bootstrap performs every action as the signed-in identity, so it will not continue.\n\n\
                     Authenticate with:  gcloud auth application-default login {expected}",
                    source.label()
                )
                .into());
            }
            println!("Running as {} (via {}), matching the configured admin.", actual, source.label());
        }
        (None, _) => {
            eprintln!(
                "Warning: this config defines no 'first-admin' / 'customer-domain', so the identity \
                 of your sign-in cannot be verified. Continuing."
            );
        }
    }

    // 1.7 Greenfield: materialize the organization before anything is
    // tested against it.
    let parent = if greenfield {
        if org_known {
            return Err(format!(
                "the estate already names {} — drop --greenfield; it exists only to materialize a \
                 not-yet-existing organization",
                parent
            )
            .into());
        }
        let customer_id = lookup_str(&["customer_id"]);
        // The organization-scope prerequisites check needs the organization, which the parentless
        // create below brings into being; the billing half does not, so it runs
        // before anything exists.
        crate::preflight::billing(&client, &token, &bid).await?;
        let principal = resolved_identity.as_ref().map(|(email, _)| email.as_str());
        resolve_greenfield_parent(&client, &token, &config_file, &project_id, customer_id.as_deref(), principal, dry_run).await?
    } else {
        parent
    };

    // 2. Prerequisites check: the REQUIRED permissions on the scope root and the
    // billing account, tested before anything is created — and self-granted
    // where the caller holds setIamPolicy there. Read-only on a dry run.
    let infra_folder_name = lookup_str(&["infra_folder_name"]).filter(|s| !s.is_empty());
    let infra_folder_name = infra_folder_name.as_deref();
    let principal = resolved_identity.as_ref().map(|(email, _)| email.as_str());
    // the estate binds the directory customer id as well: the prerequisites check cross-checks
    // the two, so an organization that is not this customer's is named as that
    let estate_customer_id = lookup_str(&["customer_id"]);
    crate::preflight::run(
        &client,
        &token,
        &parent,
        infra_folder_name.is_some(),
        &bid,
        principal,
        estate_customer_id.as_deref(),
        no_default_grants,
        dry_run,
    )
    .await?;

    if dry_run {
        println!("Dry run complete: nothing was created.");
        return Ok(());
    }

    println!("Starting bootstrap process...");
    let mut summary = RunSummary::default();

    // 2. Create Folder (if specified)    // 3. Create Folder (if specified)
    let mut current_parent = parent.clone();

    if let Some(folder_display_name) = infra_folder_name {
        let step = format!("Folder \"{}\"", folder_display_name);
        println!("Checking for existing Infrastructure Folder: {}...", folder_display_name);

        // 3a. Search for folder by display name in the parent — every page,
        // and exactly one match. A failed search must not fall through to
        // creation: that would try to create a folder that may already exist,
        // and the real cause (usually a denied list call) would never be reported.
        match crate::gcp::resourcemanager::list_folders(&client, &token, &parent).await {
            Err(e) => summary.record(
                &step,
                StepStatus::Failed(e.class(), format!("could not list folders under {}: {}", parent, e)),
            ),
            Ok(folders) => {
                match crate::gcp::resourcemanager::find_folder_by_display_name(&folders, folder_display_name) {
                    Err(err) => summary.record(&step, StepStatus::Failed(ErrorClass::Other, err)),
                    Ok(Some(folder_id)) => {
                        current_parent = folder_id;
                        summary.record(&step, StepStatus::AlreadyExisted);
                    }
                    Ok(None) => {
                        // 3b. Not found, proceed with creation.
                        println!("Creating Infrastructure Folder: {}...", folder_display_name);
                        match crate::gcp::resourcemanager::create_folder(&client, &token, &parent, folder_display_name).await {
                            Ok(name) => {
                                current_parent = name;
                                summary.record(&step, StepStatus::Created);
                            }
                            Err(e) => summary.record(&step, StepStatus::Failed(e.class(), e.into())),
                        }
                    }
                }
            }
        }
    }

    // Later steps all target resources inside this folder, so a permission problem here
    // would just repeat itself with a less informative message.
    permission_gate(&summary)?;

    // 4. Create Project Shell
    println!("Creating Project: {}...", project_id);
    let project_step = format!("Project {}", project_id);
    // Billing, API enablement and the bucket all live inside this project, so track
    // whether it exists explicitly rather than inferring it from the last recorded step.
    let mut project_usable = true;
    // The project NUMBER: the create operation's response carries it, and it
    // is the id every folder-scoped or project-scoped adoption needs. It used
    // to be discarded here — the only place the tool ever had it.
    let mut project_number: Option<String> = None;
    match crate::gcp::resourcemanager::create_project(&client, &token, &project_id, Some(&current_parent)).await {
        Ok(crate::gcp::resourcemanager::ProjectOutcome::Created { number }) => {
            project_number = number;
            summary.record(&project_step, StepStatus::Created);
        }
        Ok(crate::gcp::resourcemanager::ProjectOutcome::AlreadyExists) => {
            summary.record(&project_step, StepStatus::AlreadyExisted);
            match crate::gcp::resourcemanager::get_project_number(&client, &token, &project_id).await {
                Ok(n) => project_number = n,
                Err(e) => eprintln!("warning: could not read project {}: {}", project_id, e),
            }
        }
        Err(e) => {
            project_usable = false;
            summary.record(&project_step, StepStatus::Failed(e.class(), e.into()));
        }
    }
    if let Some(n) = &project_number {
        println!("Project number: {}", n.trim_start_matches("projects/"));
    }

    permission_gate(&summary)?;

    // 5. Link Billing Account
    let billing_step = format!("Billing link {} -> {}", project_id, bid);
    if !project_usable {
        summary.record(&billing_step, StepStatus::Skipped(format!("{} was not created", project_id)));
    } else {
        // `PUT billingInfo` is an upsert that returns 200 whether or not anything changed,
        // so read first — otherwise every re-run reports the link as newly created.
        // An unreadable current state is not evidence of anything; fall through to
        // the write rather than reporting a state we did not confirm.
        let current = crate::gcp::billing::project_billing_account(&client, &token, &project_id, None)
            .await
            .ok()
            .flatten();
        if current.as_deref() == Some(bid.as_str()) {
            summary.record(&billing_step, StepStatus::AlreadyExisted);
        } else {
            println!("Linking Billing Account: {}...", bid);
            match crate::gcp::billing::set_project_billing_account(&client, &token, &project_id, &bid).await {
                Ok(()) => summary.record(&billing_step, StepStatus::Created),
                Err(e) => summary.record(&billing_step, StepStatus::Failed(e.class(), e.into())),
            }
        }
    }
    permission_gate(&summary)?;

    // 6. Enable Foundation APIs (The "Chicken-and-Egg" Fix)
    //
    // Two lists, because they fail differently.
    //
    // REQUIRED are the APIs bootstrap ITSELF calls before `tofu` ever runs — it
    // creates the project, links billing, impersonates a service account and
    // writes the state bucket. Without these `tofu` has nothing to start from, so a
    // permission denial here still stops the run.
    //
    // The rest are enabled because `google_project_service` carries no
    // `depends_on`: inside one apply, Terraform can create a resource before the
    // API it needs is on. Enabling them up front dodges that race — but every one
    // of them is ALSO declared in the estate template, so if the caller may not
    // enable them here, tofu can. On an engagement scoped to a folder or a single
    // project that is the normal case, not an error, and `init` must not die on
    // it.
    let required_services = [
        "serviceusage.googleapis.com",
        "cloudresourcemanager.googleapis.com",
        "iam.googleapis.com",
        "iamcredentials.googleapis.com",
        "storage.googleapis.com",
        "cloudbilling.googleapis.com",
    ];
    // The rest are the estate's own: every service its infrastructure project
    // declares. Derived rather than listed, because the list a pack brings with it is
    // exactly the one a hardcoded table would be missing — the budget pack's
    // `billingbudgets`, the alert pack's `monitoring`. An estate that declares none
    // falls back to the six above and `tofu` enables the rest.
    let template_services: Vec<&str> =
        estate_services.iter().map(String::as_str).filter(|s| !required_services.contains(s)).collect();

    for service in required_services.iter().copied().chain(template_services.iter().copied()) {
        let required = required_services.contains(&service);
        let step = format!("API {}", service);
        if !project_usable {
            summary.record(&step, StepStatus::Skipped(format!("{} was not created", project_id)));
            continue;
        }

        // `services:enable` succeeds whether or not the API was already on, so read the
        // current state first to keep the summary honest about what this run changed.
        // A failed read is not evidence of anything; fall through to the enable, which
        // reports the real error.
        let already_enabled = crate::gcp::serviceusage::service_enabled(&client, &token, &project_id, service)
            .await
            .unwrap_or(false);
        if already_enabled {
            summary.record(&step, StepStatus::AlreadyExisted);
            continue;
        }
        if let Some((_, reason)) = deferred_services.iter().find(|(api, _)| api == service) {
            summary.record(&step, StepStatus::Deferred(reason.clone()));
            continue;
        }

        println!("Enabling core service: {}...", service);
        // Collected rather than fatal, so one run reports every API that could not be
        // enabled instead of stopping at the first.
        match crate::gcp::serviceusage::enable_service(&client, &token, &project_id, service).await {
            Ok(()) => summary.record(&step, StepStatus::Created),
            Err(e) if !required => {
                let msg: String = e.into();
                summary.record(&step, StepStatus::Deferred(msg));
            }
            Err(e) => summary.record(&step, StepStatus::Failed(e.class(), e.into())),
        }
    }
    permission_gate(&summary)?;

    // 7. Create GCS State Bucket
    let bucket_step = format!("State bucket {}", bucket_name);
    if !project_usable {
        summary.record(&bucket_step, StepStatus::Skipped(format!("{} was not created", project_id)));
    } else {
        println!("Creating GCS State Bucket: {}...", bucket_name);
        match crate::gcp::storage::create_bucket(&client, &token, &project_id, &bucket_name, &r).await {
            Ok(crate::gcp::storage::BucketOutcome::Created) => summary.record(&bucket_step, StepStatus::Created),
            Ok(crate::gcp::storage::BucketOutcome::AlreadyExists) => summary.record(&bucket_step, StepStatus::AlreadyExisted),
            Err(e) => summary.record(&bucket_step, StepStatus::Failed(e.class(), e.into())),
        }
    }

    // The summary is printed before the automatic setup below so that, if a step failed,
    // the cause is visible above whatever transpile/init/import go on to report.
    print!("{}", render_summary(&summary.steps));
    if summary.failed() > 0 {
        return Err(format!("bootstrap finished with {} failed step(s)", summary.failed()).into());
    }
    println!("Core Infrastructure (Folder, Project, Billing, Foundation APIs, State Bucket) is now ready.");

    // 8. Automatic setup: Transpile -> Init -> Import
    println!("Running automatic setup...");

    // 8a. Transpile
    println!("Transpiling to HCL...");
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(&exe);

    // Forward global CLI flags so relative paths and validation behave consistently
    if let Some(cfg_path) = cli_config {
        cmd.arg("--config").arg(cfg_path);
    }
    if let Some(validation) = cli_validation {
        cmd.arg("--validation").arg(validation);
    }
    if cli_verbose {
        cmd.arg("--verbose");
    }

    // `config_file` is already yaml_dir-joined, and transpile would join a relative
    // positional onto yaml_dir a second time. Hand it an absolute path, which transpile
    // passes through untouched. Taking `file_name()` instead discarded every directory
    // segment — defeating the absolute paths bootstrap explicitly accepts — and
    // panicked outright on a path ending in "..".
    let transpile_target =
        crate::fsx::canonicalize(&config_file).unwrap_or_else(|_| config_file.clone());

    let status = cmd
        .arg("transpile")
        .arg(&transpile_target)
        .current_dir(std::env::current_dir()?) // Run from the original working directory
        .status()?;

    if !status.success() {
        return Err("Transpilation failed. Cannot proceed with imports.".into());
    }

    // 8b. Init
    let target_hcl_dir = std::path::Path::new(&runtime_config.hcl_dir);
    if target_hcl_dir.exists() && target_hcl_dir.is_dir() {
        println!("Initializing OpenTofu/Terraform in {}...", target_hcl_dir.display());
        let status = std::process::Command::new(&runtime_config.tf_tool)
            .current_dir(target_hcl_dir)
            .arg("init")
            .status()?;

        if !status.success() {
             return Err(format!("{} init failed. Cannot proceed with imports.", runtime_config.tf_tool).into());
        }

        println!("Detected existing HCL directory at {}. Running automatic imports...", target_hcl_dir.display());

        // Import Folder
        if current_parent.starts_with("folders/") {
            run_import(&runtime_config.tf_tool, target_hcl_dir, "google_folder.infra_folder", &current_parent);
        }

        // Import Project
        run_import(&runtime_config.tf_tool, target_hcl_dir, "google_project.infra", &project_id);

        // Import Bucket
        run_import(&runtime_config.tf_tool, target_hcl_dir, "google_storage_bucket.state", &bucket_name);
    } else {
        println!("Warning: HCL directory not found after transpilation. Skipping imports.");
    }

    let estate = config_file
        .strip_prefix(&runtime_config.yaml_dir)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| config_file.display().to_string());
    print!("{}", next_steps(&estate, sa_email.as_deref(), &bucket_name));
    Ok(())
}

/// What follows bootstrap, with this estate's own values, in the order the bootstrap run
/// takes them. Bootstrap ends where the operator has the most choices in front of them,
/// and the one bootstrap prerequisite no check can see — Groups Admin, a Workspace role that
/// `testIamPermissions` cannot test — belongs to the step before the estate account
/// starts managing the estate's groups. A placeholder would be documentation; the
/// estate's own names are the next command.
pub(crate) fn next_steps(estate: &str, sa_email: Option<&str>, bucket: &str) -> String {
    let sa = sa_email.unwrap_or("the estate account (the estate declares no svc_iac_account)");
    format!(
        "\nnext, in this order:\n\
         \x20 1. satz update-prerequisites {estate}\n\
         \x20      writes the roles and APIs the estate's packs need into the estate\n\
         \x20 2. satz transpile {estate} --plan, then satz transpile {estate} --apply\n\
         \x20      as you, in local mode: creates the groups, {sa} and its roles\n\
         \x20 3. satz migrate {estate} --mode cloud\n\
         \x20      moves the state into gs://{bucket}, makes every run impersonate {sa},\n\
         \x20      and, unless it holds it already, assigns it Groups Admin (a Workspace role, not an IAM grant)\n\
         \x20      when your login may — else it says how\n\
         \x20 4. satz whoami {estate}, then satz transpile {estate} --plan\n\
         \x20      must report {sa} impersonated by your login, and plan \"No changes\"\n"
    )
}

pub(crate) fn run_import(tf_tool: &str, working_dir: &std::path::Path, resource_address: &str, resource_id: &str) -> bool {
    println!("Importing {} (ID: {})...", resource_address, resource_id);
    let output = std::process::Command::new(tf_tool)
        .current_dir(working_dir)
        .arg("import")
        .arg(resource_address)
        .arg(resource_id)
        .output();

    match output {
        Ok(out) => {
            if out.status.success() {
                println!("- {}: Successfully imported.", resource_address);
                true
            } else {
                let stderr = String::from_utf8_lossy(&out.stderr);
                if stderr.contains("Resource already managed by OpenTofu") {
                    println!("- {}: Already managed by OpenTofu.", resource_address);
                    true
                } else {
                    println!("- {}: Import failed or skipped. (stderr: {})", resource_address, stderr.trim());
                    false
                }
            }
        }
        Err(e) => {
            println!("- {}: Failed to execute {} import: {}", resource_address, tf_tool, e);
            false
        }
    }
}

// Tests (pure layer only — no network, no filesystem mutation).
#[cfg(test)]
mod tests {
    use super::*;

    // --- what follows bootstrap ----------------------------------------------

    /// Operator feedback from a greenfield run: the lines that end `init` and
    /// `interview` carried it forward, and bootstrap ended silent at the fork with the
    /// most choices. And the Groups Admin role, which no check can test, surfaced only
    /// as a refused apply.
    #[test]
    fn bootstrap_ends_with_the_next_commands_in_this_estate_s_values() {
        let text = next_steps("C0example.satz", Some("svc-iac-001@acme-infra-001.iam.gserviceaccount.com"), "acme-infra-001-state");
        let order = [
            "satz update-prerequisites C0example.satz",
            "satz transpile C0example.satz --apply",
            "satz migrate C0example.satz --mode cloud",
            "Groups Admin",
            "satz whoami C0example.satz",
        ];
        let at: Vec<usize> = order.iter().map(|n| text.find(n).unwrap_or_else(|| panic!("no `{n}` in:\n{text}"))).collect();
        assert!(at.windows(2).all(|w| w[0] < w[1]), "out of order:\n{text}");
        assert!(text.contains("impersonate svc-iac-001@acme-infra-001.iam.gserviceaccount.com"), "{text}");
        assert!(text.contains("gs://acme-infra-001-state"), "{text}");
        assert!(text.contains("not an IAM grant"), "{text}");
        // an estate without the param says so instead of printing an address it made up
        assert!(next_steps("e.satz", None, "b").contains("declares no svc_iac_account"));
    }

    #[test]
    fn the_organization_of_a_greenfield_run_is_the_customer_s_and_no_other() {
        let orgs = vec![
            serde_json::json!({"name": "organizations/42", "directoryCustomerId": "C0other"}),
            serde_json::json!({"name": "organizations/123456789012", "directoryCustomerId": "C0example"}),
        ];
        assert_eq!(organization_of_customer(&orgs, "C0example").as_deref(), Some("organizations/123456789012"));
        assert_eq!(organization_of_customer(&orgs, "C0nobody"), None);
        assert_eq!(organization_of_customer(&[], "C0example"), None);
    }

    #[test]
    fn a_sign_in_without_a_quota_project_is_told_the_command_with_the_infrastructure_project() {
        let note = no_quota_project("acme-infra-001");
        assert!(note.contains("gcloud auth application-default set-quota-project acme-infra-001"), "{note}");
    }

    #[test]
    fn a_failed_precondition_names_the_terms_of_service_and_nothing_else_does() {
        let e = with_terms_hint("could not create acme-infra-001: 400 Bad Request [FAILED_PRECONDITION]: …".to_string());
        assert!(e.contains("accepts them, and runs the bootstrap again"), "{e}");
        let other = "could not create acme-infra-001: 403 Forbidden [PERMISSION_DENIED]: …".to_string();
        assert_eq!(with_terms_hint(other.clone()), other);
    }

    // --- greenfield write-back ---------------------------------------------

    #[test]
    fn filling_a_param_with_no_value_preserves_the_alignment() {
        let none = "params {\n  customer_organization_id = none\n  other = \"x\"\n}\n";
        assert_eq!(fill_param(none, "customer_organization_id", "123456789012").unwrap(), "params {\n  customer_organization_id = \"123456789012\"\n  other = \"x\"\n}\n");
        let text = "params {\n  customer_organization_id = \"\"\n  other = \"x\"\n}\n";
        let out = fill_param(text, "customer_organization_id", "123456789012").unwrap();
        assert_eq!(
            out,
            "params {\n  customer_organization_id = \"123456789012\"\n  other = \"x\"\n}\n"
        );
        // Idempotent: the value already written is accepted.
        let again = fill_param(&out, "customer_organization_id", "123456789012").unwrap();
        assert_eq!(again, out);
    }

    #[test]
    fn filling_never_overwrites_a_different_value() {
        let text = "params {\n  customer_organization_id = \"222222222222\"\n}\n";
        let err = fill_param(text, "customer_organization_id", "123456789012").unwrap_err();
        assert!(err.contains("not overwriting"), "{err}");
    }

    #[test]
    fn filling_fails_on_a_param_the_estate_does_not_bind() {
        assert!(fill_param("params {\n  other = \"x\"\n}\n", "customer_organization_id", "1").is_err());
        // A param that merely starts with the name is not a match.
        let prefixed = "params {\n  customer_organization_id_backup = \"\"\n}\n";
        assert!(fill_param(prefixed, "customer_organization_id", "1").is_err());
        // A value that is not a string is not the one greenfield fills.
        let typed = "params {\n  customer_organization_id = 222222222222\n}\n";
        assert!(fill_param(typed, "customer_organization_id", "1").unwrap_err().contains("not a quoted string"));
    }

    // --- state parsing -----------------------------------------------------

    const STATE_JSON: &str = r#"{
      "format_version": "1.0",
      "values": {
        "root_module": {
          "resources": [
            {"address": "google_project.infra", "mode": "managed", "type": "google_project",
             "values": {"id": "projects/acme-infra-001"}},
            {"address": "google_org_policy_policy.forwarding", "mode": "managed",
             "type": "google_org_policy_policy",
             "values": {"id": "organizations/1/policies/compute.restrictProtocolForwardingCreationForTypes"}},
            {"address": "data.google_project.lookup", "mode": "data", "type": "google_project",
             "values": {"id": "projects/bolt-infra-001"}}
          ],
          "child_modules": [
            {"resources": [
              {"address": "module.vpc_stack.google_compute_network.vpc", "mode": "managed",
               "type": "google_compute_network", "values": {"id": "projects/acme-infra-001/global/networks/vpc"}}
            ]}
          ]
        }
      }
    }"#;

    #[test]
    fn state_json_indexes_addresses_and_objects() {
        let idx = parse_state_json(STATE_JSON).unwrap();
        assert!(idx.manages("google_project.infra"));
        assert!(idx.manages("module.vpc_stack.google_compute_network.vpc"), "child modules are walked");
        assert_eq!(
            idx.address_of(
                "google_org_policy_policy",
                "organizations/1/policies/compute.restrictProtocolForwardingCreationForTypes"
            ),
            Some("google_org_policy_policy.forwarding")
        );
    }

    #[test]
    fn state_json_does_not_index_data_sources() {
        let idx = parse_state_json(STATE_JSON).unwrap();
        // The address is known — it IS in the state — but it is not a movable
        // object, so a resource resolving to the same id must not match it.
        assert!(idx.manages("data.google_project.lookup"));
        assert_eq!(idx.address_of("google_project", "projects/bolt-infra-001"), None);
    }

    #[test]
    fn state_json_names_the_org_policies_that_hold_rules() {
        let idx = parse_state_json(
            r#"{"values": {"root_module": {"resources": [
              {"address": "google_org_policy_policy.ruled", "mode": "managed", "type": "google_org_policy_policy",
               "values": {"id": "organizations/1/policies/a", "spec": [{"reset": false, "rules": [{"enforce": "TRUE"}]}]}},
              {"address": "google_org_policy_policy.reset", "mode": "managed", "type": "google_org_policy_policy",
               "values": {"id": "organizations/1/policies/b", "spec": [{"reset": true, "rules": []}]}},
              {"address": "google_org_policy_policy.empty", "mode": "managed", "type": "google_org_policy_policy",
               "values": {"id": "organizations/1/policies/c", "spec": [{"reset": false, "rules": []}]}},
              {"address": "google_org_policy_policy.imported_superseded", "mode": "managed", "type": "google_org_policy_policy",
               "values": {"id": "organizations/1/policies/d", "spec": [{"reset": true, "rules": [{"enforce": "TRUE"}]}]}}
            ]}}}"#,
        )
        .unwrap();
        assert!(idx.holds_rules("google_org_policy_policy.ruled"));
        assert!(!idx.holds_rules("google_org_policy_policy.reset"));
        assert!(!idx.holds_rules("google_org_policy_policy.empty"));
        // found on a vanilla organization: adopt imported a live policy with rules onto
        // the `-superseded` address, and the state holds `reset` AND rules — the update
        // is refused ("Cannot set PolicyRules if reset is true"), so it must be replaced
        assert!(idx.holds_rules("google_org_policy_policy.imported_superseded"));
    }

    #[test]
    fn state_json_type_is_part_of_the_key() {
        let idx = parse_state_json(STATE_JSON).unwrap();
        assert_eq!(idx.address_of("google_folder", "projects/acme-infra-001"), None);
    }

    #[test]
    fn empty_state_is_an_empty_index_not_a_failure() {
        assert!(!parse_state_json("").unwrap().manages("anything"));
        let empty = parse_state_json(r#"{"format_version":"1.0"}"#).unwrap();
        assert_eq!(empty.address_of("google_project", "projects/acme-infra-001"), None);
    }

    #[test]
    fn unparsable_state_is_an_error_not_an_empty_index() {
        assert!(parse_state_json("not json at all").is_err());
    }

    // --- identity comparison -----------------------------------------------------

    #[test]
    fn identity_matches_exactly_and_ignoring_case() {
        assert!(identity_matches("admin@example.com", "admin@example.com"));
        assert!(identity_matches("Admin@Example.com", "admin@example.com"));
        assert!(identity_matches(" admin@example.com ", "admin@example.com"));
    }

    #[test]
    fn identity_mismatch_is_rejected() {
        // The reported bug: bootstrap ran as one identity while the config named another.
        assert!(!identity_matches("admin@example.com", "someone.else@example.com"));
        assert!(!identity_matches("admin@example.com", "admin@example.org"));
        assert!(!identity_matches("admin@example.com", ""));
    }

    // --- summary rendering -------------------------------------------------------

    fn outcome(label: &str, status: StepStatus) -> StepOutcome {
        StepOutcome { label: label.to_string(), status }
    }

    #[test]
    fn summary_groups_outcomes_and_counts_failures() {
        let steps = vec![
            outcome("Folder \"Infrastructure\"", StepStatus::Created),
            outcome("Project acme-iac-infra", StepStatus::AlreadyExisted),
            outcome("Billing link", StepStatus::Skipped("project was not created".into())),
            outcome("API storage.googleapis.com", StepStatus::Failed(ErrorClass::QuotaProject, "SERVICE_DISABLED".into())),
            outcome("State bucket acme", StepStatus::Failed(ErrorClass::PermissionDenied, "PERMISSION_DENIED".into())),
        ];
        let out = render_summary(&steps);

        assert!(out.contains("Applied:"), "{out}");
        assert!(out.contains("Folder \"Infrastructure\""), "{out}");
        assert!(out.contains("Project acme-iac-infra"), "{out}");
        assert!(out.contains("Skipped:"), "{out}");
        assert!(out.contains("project was not created"), "{out}");
        assert!(out.contains("Errors:"), "{out}");
        // The API's own message must survive verbatim — it is the actionable part.
        assert!(out.contains("SERVICE_DISABLED"), "{out}");
        // A quota-class failure carries its hint — the raw 403 alone reads like a denial.
        assert!(out.contains("set-quota-project"), "{out}");
        assert!(out.contains("2 step(s) failed"), "{out}");
    }

    #[test]
    fn summary_omits_empty_sections() {
        let steps = vec![outcome("Project p", StepStatus::Created)];
        let out = render_summary(&steps);
        assert!(out.contains("Applied:"), "{out}");
        assert!(!out.contains("Errors:"), "{out}");
        assert!(!out.contains("Skipped:"), "{out}");
        assert!(out.contains("All steps completed."), "{out}");
    }

    /// An engagement scoped to a folder or a single project cannot enable the
    /// org-adjacent APIs, and must still bootstrap: the estate template declares
    /// every one of them, so tofu applies them with the access the caller has.
    /// A deferral is therefore neither an error nor a reason to stop.
    #[test]
    fn a_deferred_api_neither_fails_nor_stops_the_run() {
        let mut s = RunSummary::default();
        s.record("Project acme-iac-infra", StepStatus::Created);
        s.record(
            "API orgpolicy.googleapis.com",
            StepStatus::Deferred("PERMISSION_DENIED on the infrastructure project".into()),
        );

        assert_eq!(s.failed(), 0, "a deferral must not make bootstrap exit non-zero");
        assert!(
            !s.has_permission_failure(),
            "a deferral must not trip the permission gate — that is the whole point"
        );
        assert!(permission_gate(&s).is_ok(), "the run must continue");

        let out = render_summary(&s.steps);
        assert!(out.contains("Deferred to the estate"), "{out}");
        assert!(out.contains("orgpolicy.googleapis.com"), "{out}");
        // it is not an error, so the run still reads as complete
        assert!(!out.contains("Errors:"), "{out}");
        assert!(out.contains("All steps completed."), "{out}");
    }

    /// The APIs bootstrap itself needs before tofu exists keep the hard gate:
    /// without serviceusage or storage `tofu` has nothing to start from.
    #[test]
    fn a_required_api_still_stops_the_run() {
        let mut s = RunSummary::default();
        s.record(
            "API storage.googleapis.com",
            StepStatus::Failed(ErrorClass::PermissionDenied, "PERMISSION_DENIED".into()),
        );
        assert!(s.has_permission_failure());
        assert!(permission_gate(&s).is_err(), "a required API must still stop the run");
    }

    #[test]
    fn failed_count_drives_the_exit_code() {
        let mut s = RunSummary::default();
        s.record("Folder", StepStatus::Created);
        s.record("Project", StepStatus::AlreadyExisted);
        s.record("Billing", StepStatus::Skipped("no project".into()));
        assert_eq!(s.failed(), 0, "non-failures must not make bootstrap exit non-zero");

        s.record("Bucket", StepStatus::Failed(ErrorClass::Other, "boom".into()));
        s.record("API x", StepStatus::Failed(ErrorClass::Other, "boom".into()));
        assert_eq!(s.failed(), 2);
    }

    #[test]
    fn permission_failure_is_detected_only_for_permission_denials() {
        let mut s = RunSummary::default();
        s.record("Project", StepStatus::Failed(ErrorClass::Conflict, "ALREADY_EXISTS".into()));
        assert!(!s.has_permission_failure());

        // A quota-class 403 is not a permission problem and must not stop the run.
        s.record("API x", StepStatus::Failed(ErrorClass::QuotaProject, "SERVICE_DISABLED".into()));
        assert!(!s.has_permission_failure());

        s.record("Folder", StepStatus::Failed(ErrorClass::PermissionDenied, "PERMISSION_DENIED on folders.create".into()));
        assert!(s.has_permission_failure(), "a real denial must stop the run");
    }
}
