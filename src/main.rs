#![cfg_attr(test, allow(clippy::disallowed_methods))]
mod config;
mod fsx;
mod schema;
mod settings;
#[cfg(test)]
mod source_gate;
#[cfg(test)]
mod language_examples;
#[cfg(test)]
mod adr_index;
#[cfg(test)]
mod pack_commands;
mod emit_shared;
mod emitter;
mod interface;
mod interface_changes;
mod copy_interfaces;
mod project;
mod entries;
mod interface_report;
mod consumer;
mod manifest;
mod state_migration;
mod discovery;
mod vocabulary;
mod delta;
mod align;
mod scan;
mod actions;
mod template;
mod adopt;
mod bootstrap;
mod preflight;
mod day_zero;
mod default_grants;
mod init;
mod init_params;
mod prerequisites;
mod review_pack;
mod privacy_shapes;
mod gcp;
mod org_policy;
mod cloud_identity;
mod compliance;
mod exemption_bindings;
mod frameworks;
mod questions;
mod interview;
mod findings;
mod silence;
mod lsp;
mod mcp;
mod mcp_config;
mod dossier;
mod presets;
mod doc_packs;
mod pack_graph;
mod preset_lines;
mod workload_packs;
mod pack_sources;
mod notices;
mod org_write;
mod github;
mod import;
mod generate_config;
mod self_update;
mod policy_tree;
mod prowler;
mod out;
mod pdf;

use clap::{Parser, Subcommand, CommandFactory};
// the one output vocabulary: what a caller may ask for, and where it goes
pub(crate) use out::{OutFormat, pdf_from_markdown, write_report};
// the MCP output schema of `IacRolesReport`; schemars reaches the crate through rmcp
use rmcp::schemars;
use clap_complete::Shell as CompletionShell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use crate::schema::ResourceRegistry;
use crate::config::ImportConfig;
use crate::adopt::run_adopt;
use crate::settings::{load_global_settings, parse_tool_config, resolved_config, ToolConfig};
use crate::import::{detect_import_shape, import_delta, import_hcl, import_org, import_state, map_types, missing_import_config, resolve_import_parent};
use crate::self_update::{checks_for_updates, maybe_check_for_updates, open_url, run_self_update};






#[derive(Parser)]
#[command(author, version, about, long_about = None, max_term_width = 110)]
pub(crate) struct Cli {
    /// Project config.toml, or the estate directory containing it
    ///
    /// Every path in the config resolves against the config's own directory,
    /// so any command can be run from anywhere.
    #[arg(long, global = true, help_heading = "Global options")]
    config: Option<PathBuf>,

    /// Validation level: warn (default), error, or none
    #[arg(long, global = true, help_heading = "Global options")]
    validation: Option<String>,

    /// Open the documentation site in the browser at this command's section
    /// (`satz transpile --html-help`); alone, the site's front page
    #[arg(long, global = true, help_heading = "Global options")]
    html_help: bool,

    /// Enable verbose output
    #[arg(long, global = true, help_heading = "Global options")]
    verbose: bool,

    /// Live commands: call the APIs as the signed-in person instead of
    /// impersonating the estate account
    #[arg(long, global = true, help_heading = "Global options")]
    no_impersonate: bool,

    /// `plan` and `apply`: do not ask Service Usage which of the APIs the estate
    /// declares are off, and enable none — for a run that must reach the tool
    /// without satz calling Google
    #[arg(long, global = true, help_heading = "Global options")]
    no_api_preflight: bool,

    /// Never execute a declared `action`, whatever `run-actions` was asked to do
    #[arg(long, global = true, help_heading = "Global options")]
    no_actions: bool,

    /// Consider only the estate's own actions; ignore any a `use`d pack declares
    #[arg(long, global = true, help_heading = "Global options")]
    no_pack_actions: bool,

    /// Leave a message out of this run's output by what it is: `<kind>` or
    /// `<kind>:<subject>`, repeatable
    ///
    /// The run tier of `satz silence`, for a CI pipeline; `SATZ_SILENCE` takes the
    /// same selectors, comma-separated, where the command line cannot be changed. The
    /// message is still produced, still counted and still in `--format json`. An error
    /// is never silenced, and a `--silence` that names one refuses the run.
    #[arg(long, global = true, help_heading = "Global options", value_name = "KIND[:SUBJECT]")]
    silence: Vec<String>,

    #[command(subcommand)]
    command: Option<Commands>,
}

/// The `satz --help` groups. The ONE place the command taxonomy lives: the root
/// help renders them in this order, and `satz --verbose` walks the per-command
/// help in it too. A command the CLI has and this table does not — or the other
/// way round — fails `command_groups_cover_the_cli`, so the help cannot drift
/// away from the binary the way a hand-kept list would.
const COMMAND_GROUPS: &[(&str, &[&str])] = &[
    ("Estate", &["init", "bootstrap", "transpile", "import", "adopt", "update-prerequisites", "presets", "add-preset", "remove-preset", "add-entry", "set-entry", "remove-entry", "interfaces", "check-request", "copy-interfaces"]),
    ("HCL", &["hcl-init", "plan", "apply", "migrate", "scan-plan", "generate-migration", "run-actions", "check-consumer"]),
    ("Presets", &["get-presets", "merge-presets", "check-presets", "doc-presets", "preset-graph", "review-preset"]),
    ("Workload packs", &["packs", "get-pack", "update-pack", "detach-pack", "publish-pack", "pack-source", "review-pack"]),
    (
        "Policies",
        &[
            "export-organizational-policies",
            "diff-organizational-policies",
            "report-organizational-policies",
            "adopt-org-policies",
        ],
    ),
    ("Compliance and audit", &["require", "questions", "interview", "report-compliance", "scan", "prowler", "triage", "remediation-plan"]),
    ("Tool", &["update-schema", "map-types", "fmt", "lsp", "silence", "self-update", "completion", "open-readme", "whoami", "help", "mcp", "mcp-config"]),
];

#[derive(Subcommand)]
pub(crate) enum Commands {
    /// Run the estate's declared `action`s — the deployment steps that have no provider resource
    ///
    /// Prints what it would run and stops. `--check` runs each action's own
    /// dry-run form; `--execute` runs the form that writes. Whether an action's
    /// check form is side-effect-free is the action's contract, not satz's.
    RunActions {
        /// Estate file, .satz (inside yaml_dir if relative)
        input: String,
        /// Run each action's dry-run form (`args` only)
        #[arg(long, conflicts_with = "execute")]
        check: bool,
        /// Run the form that writes (`args` + `execute_args`)
        #[arg(long)]
        execute: bool,
        /// Run only these actions, by name
        #[arg(long, value_delimiter = ',')]
        only: Option<Vec<String>>,
        /// Run only actions of this phase: before-apply or after-apply
        #[arg(long)]
        phase: Option<String>,
    },
    /// Transpile an estate to HCL code (a `.yaml` estate is refused, naming the last release that converts one)
    Transpile {
        /// Estate file, .satz (inside yaml_dir if relative)
        ///
        /// Not the tool config — that is --config
        input: String,
        /// The directory the HCL code is written into (inside hcl_dir if relative)
        #[arg(long)]
        output: Option<String>,
        /// Schema directory containing provider JSON files
        #[arg(long)]
        schema_dir: Option<PathBuf>,
        /// Print the resolved variable table (terraform.tfvars) to stdout after transpilation
        #[arg(long)]
        print_variables: bool,
        /// After transpiling, run `<tf_tool> plan` in hcl_dir (initializing it first if needed)
        #[arg(long)]
        plan: bool,
        /// After transpiling, run `<tf_tool> apply` in hcl_dir (initializing it first if needed)
        #[arg(long)]
        apply: bool,
        /// After transpiling, run Checkov over hcl_dir and point each finding at
        /// the Satz block that declared the resource (failed checks exit 1)
        #[arg(long)]
        scan: bool,
        /// Transpile only: parse, fold and write in memory, write nothing —
        /// the estate either transpiles or the error says why
        #[arg(long)]
        check: bool,
        /// With --check: read every unanswered question as the empty value instead of
        /// refusing it — the check of an edit on an estate still being answered (ADR 0114)
        #[arg(long, requires = "check")]
        leave_questions_open: bool,
        /// Bind an input of the template for this run, `<name>=<value>` (repeatable): the
        /// value a reader gives, winning over every file's binding; a number, a bool or a
        /// list is read as Satz writes one, a string as written
        #[arg(long = "input", value_name = "NAME=VALUE")]
        inputs: Vec<String>,
        /// `json` prints the transpile as data on stdout — the estate, the addresses it
        /// writes, the files written and every message, silenced ones included — and
        /// nothing on stderr but the version line. A refused transpile prints the same
        /// object with its errors in `findings`, and exits 1
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// Scan Tofu plan JSON for resource renames
    ScanPlan {
        /// Path to plan JSON file
        plan_json: PathBuf,
        /// Output mapping YAML path
        #[arg(long, default_value = "mapping.yaml")]
        output: PathBuf,
    },
    /// Generate a shell script with state mv commands from mapping
    GenerateMigration {
        /// Path to mapping YAML file
        #[arg(default_value = "mapping.yaml")]
        mapping: PathBuf,
        /// Output shell script path
        #[arg(long, default_value = "migrate.sh")]
        output: PathBuf,
    },
    /// Initialize project structure and config
    Init {
        /// Default sets to include (e.g., google)
        #[arg(long, value_delimiter = ',')]
        defaults: Option<Vec<String>>,
        /// Explicit providers to include
        #[arg(long, value_delimiter = ',')]
        providers: Option<Vec<String>>,
        #[arg(long)]
        tf_tool: Option<String>,
        /// Customer ID (workspace organization ID) to generate template for a new organization
        #[arg(long)]
        customer_id: Option<String>,
        /// Short name for the organization/customer
        #[arg(long)]
        customer_shortname: Option<String>,
        /// Billing account ID
        #[arg(long)]
        billing_account_infra: Option<String>,
        /// GCP Region
        #[arg(long)]
        default_region: Option<String>,
        /// Numeric Organization ID
        #[arg(long)]
        customer_organization_id: Option<String>,
        /// Primary Domain
        #[arg(long)]
        customer_domain: Option<String>,
        /// Infrastructure Project ID
        #[arg(long)]
        infra_project_name: Option<String>,
        /// Infrastructure Bucket Name
        #[arg(long)]
        infra_bucket_name: Option<String>,
        /// The first admin's address (default: the signed-in person; `none` when nobody is signed in)
        #[arg(long)]
        iac_user: Option<String>,
        /// Write a WORKLOAD estate instead, from the interface folders an organization's
        /// estate wrote for a delegation: the delegation's own folder of its
        /// `interfaces/outgoing/`, `delegation-<name>`, and that of every delegated folder and
        /// delegated project this estate works in
        /// (`presets/delegation.satz`, `presets/delegated-folders.satz`,
        /// `presets/delegated-projects.satz`). Each is copied to `interfaces/incoming/`
        /// here, unless it is already there, and the estate runs as the delegation's account
        #[arg(long, num_args = 1.., value_name = "FOLDER")]
        from: Vec<PathBuf>,
        /// With `--from`: the estate's name. Without it the delegation's
        #[arg(long, requires = "from")]
        name: Option<String>,
        /// Rewrite the estate file this run writes — `<yaml_dir>/<customer-id>.satz`, or with
        /// `--from` `<yaml_dir>/<name>.satz` — when it exists, instead of merging the params
        /// named here into it (an organization's estate) or refusing (a workload estate). No
        /// other file is rewritten: `config.toml`, `.gitignore` and a schema that exist are
        /// kept, with or without it
        #[arg(long)]
        force: bool,
        /// Ask for what is still unbound: hand the estate to `satz interview` when a
        /// bootstrap param was neither stated nor derivable
        #[arg(long)]
        interview: bool,
    },
    /// Bootstrap the organization: folder, project, billing link, core APIs and state bucket, after a prerequisites check
    Bootstrap {
        /// Estate file, e.g. C0example.satz (inside yaml_dir if relative)
        ///
        /// Not the tool config — that is --config
        estate: PathBuf,
        /// Read-only: print the plan, verify who is signed in and run the
        /// prerequisites check; create nothing
        #[arg(long)]
        dry_run: bool,
        /// Materialize a not-yet-existing organization: create the infrastructure
        /// project WITHOUT a parent (Google's documented auto-provisioning
        /// trigger for a directory user), wait for the organization, move the
        /// project under it and write the id back into the estate
        #[arg(long)]
        greenfield: bool,
        /// Never widen the caller's own IAM: report the roles an administrator
        /// must grant and stop, instead of self-granting them at the scope root
        #[arg(long)]
        no_default_grants: bool,
    },
    /// Export the current live Organization Policies to a Satz pack
    #[command(visible_alias = "export-org-policies")]
    ExportOrganizationalPolicies {
        /// Estate file providing the parameter table, incl. customer-organization-id (inside yaml_dir if relative)
        ///
        /// Not the tool config — that is --config
        estate: PathBuf,
        /// Organization id override (numeric or organizations/<id>); else read from config
        #[arg(long)]
        customer_organization_id: Option<String>,
        /// Output path inside yaml_dir, always .satz (default: <Cxxxx>-orgpolicies.satz)
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Diff a desired Organization Policy preset against the live organization state
    #[command(visible_alias = "diff-org-policies")]
    DiffOrganizationalPolicies {
        /// Estate file providing the parameter table (inside yaml_dir if relative)
        ///
        /// Not the tool config — that is --config
        estate: PathBuf,
        /// Organization id override; else read from config
        #[arg(long)]
        customer_organization_id: Option<String>,
        /// Report format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Markdown, OutFormat::Pdf, OutFormat::Json]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes, the format's extension added
        /// when the name has none (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        /// Audit the whole resource hierarchy (organization, folders, projects) via Cloud Asset Inventory, classifying node-level overrides against the baseline
        ///
        /// Needs roles/cloudasset.viewer on the organization
        #[arg(short = 'r', long)]
        recursive: bool,
    },
    /// Produce a human-readable report of Organization Policies with explanatory text
    #[command(visible_alias = "report-org-policies")]
    ReportOrganizationalPolicies {
        /// Estate file providing the parameter table, incl. customer-organization-id (inside yaml_dir if relative)
        ///
        /// Not the tool config — that is --config
        estate: PathBuf,
        /// Organization id override; else read from config
        #[arg(long)]
        customer_organization_id: Option<String>,
        /// Which policies to include
        #[arg(long, default_value = "active", value_parser = ["active", "inactive", "full"])]
        scope: String,
        /// Report format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Markdown, OutFormat::Pdf, OutFormat::Json]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes, the format's extension added
        /// when the name has none (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        /// Inventory declared policies across the whole resource hierarchy (organization, folders, projects) via Cloud Asset Inventory
        ///
        /// --scope's "available but not set" section stays organization-level. Needs
        /// roles/cloudasset.viewer
        #[arg(short = 'r', long)]
        recursive: bool,
    },
    /// Fetch schemas and update config
    UpdateSchema {
        /// The providers to fetch, comma-separated (default: the config's)
        #[arg(long, value_delimiter = ',')]
        providers: Option<Vec<String>>,
        /// The provider version to fetch (default: the config's)
        #[arg(long)]
        version: Option<String>,
        /// The Terraform/OpenTofu binary that fetches them (default: the config's `tf_tool`)
        #[arg(long)]
        tf_tool: Option<String>,
    },
    /// Create a Satz estate from what exists
    ///
    /// The source decides the shape: a state file (`state.json`, `*.tfstate`,
    /// `-` for `tofu show -json` on stdin), a live scope
    /// (`organizations/<n>`, `folders/<n>`, `projects/<id>`), or a directory of
    /// `.tf` files. With no source the live root comes from the import config.
    /// Every import ends with `satz transpile` and `tofu plan` — the plan is the
    /// check
    Import {
        /// What to import from (see above); omit to use the import config's `root`
        source: Option<String>,
        /// Force the shape when the source does not tell: state | org | hcl
        #[arg(long)]
        from: Option<String>,
        /// Resource types to import, comma-separated, `*` wildcards allowed
        /// (overrides `only` in the import config)
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// Take every type the source can deliver, not only the rows marked
        /// `import: true` (live: every type with a Cloud Asset Inventory name)
        #[arg(long)]
        all: bool,
        /// Resource types to leave out, comma-separated, `*` wildcards allowed
        /// (overrides `exclude` in the import config)
        #[arg(long, value_delimiter = ',')]
        exclude: Vec<String>,
        /// Output file inside yaml_dir (default discovered.satz,
        /// imported-hcl.satz for hcl)
        #[arg(long, short)]
        output: Option<PathBuf>,
        /// Import configuration (default: <presets_dir>/import-config.yaml)
        #[arg(long)]
        import_config: Option<PathBuf>,
        /// live shape: import only what this estate does not already declare
        /// (matched by live id), as packs the estate `use`s
        #[arg(long)]
        into: Option<PathBuf>,
        /// live shape: read the scope as this estate's estate account,
        /// writing a new file rather than into the estate
        ///
        /// The account the estate applies with is the one that holds
        /// roles/cloudasset.viewer on the organization. Without an estate the
        /// sweep runs as your own sign-in. `--into` names an estate
        /// already, and binds the same way. Refused for a local-mode estate and
        /// under `--no-impersonate`: there is no account to borrow. Either flag
        /// sweeps only the estate's organization or a folder/project inside it.
        #[arg(long = "as", value_name = "ESTATE", conflicts_with = "into")]
        as_estate: Option<PathBuf>,
        /// hcl shape: carry every block verbatim inside `hcl trust` (the
        /// zero-risk form; the estate applies exactly as the source did)
        #[arg(long)]
        wrap_all: bool,
        /// state/live shapes: a grant one principal holds on two folders or
        /// two projects — `error` refuses the import naming them, `counter`
        /// writes the second and later as labeled resources with a running
        /// number (the map form writes one address per member and role)
        #[arg(long, value_enum, default_value_t)]
        on_collision: crate::discovery::OnCollision,
        /// state/live shapes: the customer's short name, which no platform
        /// fact carries — wins over the inference from the names found
        #[arg(long)]
        customer_shortname: Option<String>,
        /// state and hcl shapes: the organization the source belongs to, for a
        /// state or a `.tf` tree that names none (every `--wrap-all` import) —
        /// a live sweep reads it from its own root
        #[arg(long, value_name = "N")]
        organization: Option<String>,
        /// live shape: ask the provider for the resources this import leaves
        /// unmapped — `tofu plan -generate-config-out` writes their
        /// configuration and satz reads it back as <estate>-generated.satz
        #[arg(long)]
        generate_unmapped: bool,
    },

    /// Migrate state and configuration between local and cloud modes
    Migrate {
        /// Estate file (inside yaml_dir if relative): binds `deployment_mode`
        /// in its params
        input: String,
        /// Target mode; without it, the other of the two
        #[arg(long, value_parser = ["local", "cloud"])]
        mode: Option<String>,
    },
    /// Check for and install new releases from GitHub
    SelfUpdate {
        /// Do not open the documentation site after installing
        #[arg(long)]
        no_open_readme: bool,
        /// Only check if an update is available; do not install
        #[arg(long)]
        check_only: bool,
        /// Skip SHA-256 checksum verification (use only if the release predates sidecar support)
        #[arg(long)]
        skip_checksum: bool,
    },
    /// Fetch the upstream preset library into presets_dir: installs what is missing and refreshes what the estate does not use
    ///
    /// Packs the estate DOES use are refused (they create resources — use
    /// `merge-presets`), unless --force. The library is the satz repository's
    /// `presets/`, or the one `[preset_library]` in config.toml names.
    GetPresets {
        /// Overwrite presets the estate uses as well
        ///
        /// Lists each one first.
        #[arg(long)]
        force: bool,
        /// Take the library from this directory instead of downloading it
        #[arg(long)]
        pristine_dir: Option<PathBuf>,
    },
    /// Reconcile the library with the estate: refresh a pack that is behind upstream,
    /// turn one edited locally into an `X.local.satz` fork with its delta in
    /// `X.diff.satz` and repoint the estate at it, and write the commented `use` line
    /// for every pack the library has and the estate lacks.
    MergePresets {
        /// Compare against this directory instead of downloading upstream
        #[arg(long)]
        pristine_dir: Option<PathBuf>,
        /// Estate file providing the used-preset context (default: the single
        /// `estate` .satz in yaml_dir)
        #[arg(long)]
        estate: Option<PathBuf>,
        /// Print what would happen without writing anything
        #[arg(long)]
        report_only: bool,
        /// Adopt upstream IN PLACE for these packs instead of forking them — the deliberate upgrade
        ///
        /// Pass a pack stem (`CIS-GCP-Foundation-4.0`), repeatable; or `all`
        /// for every pack that is merely BEHIND. `all` never touches a pack
        /// that differs at the SAME version — that is an edit, and it must be
        /// named explicitly.
        #[arg(long)]
        adopt: Vec<String>,
    },
    /// Goal view against a compliance framework: which catalog controls are
    /// satisfied / partial / unmet by the declared estate, with witnesses and,
    /// for unmet controls, the packs that would provide them.
    Require {
        /// Catalog id, e.g. cis-gcp-4.0 (a file in <presets_dir>/catalogs/)
        framework: String,
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes, the format's extension added
        /// when the name has none (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Evidence report: the goal view joined with LIVE verification (Cloud Asset
    /// Inventory), manual-duty attestations and optional Prowler corroboration —
    /// written as an auditor-shaped report plus an append-only evidence history.
    ReportCompliance {
        /// Catalog id, e.g. cis-gcp-5.0. Given ALONE — with no estate after it — this
        /// argument is the estate, and the report covers every framework the estate's
        /// `compliance_frameworks` names, one section each
        #[arg(value_name = "FRAMEWORK")]
        framework: String,
        /// Estate file (.satz, inside yaml_dir if relative)
        #[arg(value_name = "ESTATE")]
        input: Option<String>,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Markdown, OutFormat::Pdf, OutFormat::Json]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes, the format's extension added
        /// when the name has none (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        /// Prowler 5 OCSF export to ingest as corroboration (`prowler gcp --output-formats json-ocsf`)
        #[arg(long)]
        prowler: Option<PathBuf>,
        /// Run Checkov over hcl_dir (transpile first) and add a column: failed
        /// checks on a control's witnesses are evidence against it
        #[arg(long)]
        checkov: bool,
        /// Skip live verification (declared-estate report only)
        #[arg(long)]
        no_live: bool,
        /// Exit non-zero when a row's status contains one of these (comma list, e.g. `not-enforced,drifted,unmet`; `any` = anything that is not verified/declared), or with `undeclared-exemption` when a live exemption binding is undeclared or could not be checked
        ///
        /// The report is written either way.
        #[arg(long, value_delimiter = ',')]
        fail_on: Vec<String>,
    },
    /// Compare local presets against the pristine upstream library and report drift:
    /// which included presets were edited locally, and the params block to add to
    /// the estate so the pristine preset can be restored.
    CheckPresets {
        /// Estate file (inside yaml_dir if relative) whose `use` graph decides which
        /// presets count as "in use"
        input: String,
        /// Compare against this directory instead of downloading the upstream presets
        #[arg(long)]
        pristine_dir: Option<PathBuf>,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes, the format's extension added
        /// when the name has none (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Adopt what already exists: resolve the live ids of the resources this estate declares (folders by name, groups by email, organization policies by constraint, everything else by its rule in import-config.yaml) and bring them under management
    ///
    /// A dry run unless --execute
    Adopt {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// Resource types to adopt, comma-separated (default: every type)
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// Apply: write verified "import-id"s into the estate (default), or
        /// with --import run `<tf_tool> import` now
        #[arg(long)]
        execute: bool,
        /// With --execute: import into state now instead of writing "import-id"s
        #[arg(long)]
        import: bool,
        /// Activate GCP managed org-policy constraints the organization has
        /// never had, so they can be imported (mutates the organization)
        #[arg(long)]
        activate: bool,
    },
    /// What the estate's resource types oblige it to declare and does not — the roles its estate account is missing, and the APIs not enabled on the project their resources' calls are billed to — written into the estate file
    ///
    /// Writing is the point: the declarations have to be there either way. The
    /// estate must transpile and come out complete afterwards, or the file is
    /// restored. `--report-only` lists the gap instead, for an engagement where
    /// satz may not grant those roles itself; it exits non-zero while anything is
    /// missing. Without an estate: the table itself (--format json for
    /// scripts/check_prerequisites.py)
    #[command(visible_alias = "prerequisites")]
    UpdatePrerequisites {
        /// Estate file (.satz, inside yaml_dir if relative); omit to print the table
        input: Option<String>,
        /// List what is missing and write nothing; exits non-zero while anything is
        #[arg(long)]
        report_only: bool,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// Derive the API→Terraform field map per resource type from the API's Discovery Document and the provider schema, into <presets_dir>/type-map.yaml — what the live import applies so imported resources plan clean
    ///
    /// Review the rows it marks renamed or unmatched; re-run after a provider
    /// bump
    MapTypes {
        /// Resource types to map, comma-separated (default: every row with import: true)
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// Import configuration (default: <presets_dir>/import-config.yaml)
        #[arg(long)]
        import_config: Option<PathBuf>,
    },
    /// Alias of `adopt --only google_org_policy_policy --activate --execute --import`
    AdoptOrgPolicies {
        /// Estate file (inside yaml_dir if relative)
        input: String,
        /// Show what would be activated and imported, change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Sort every Prowler FAIL into the bucket that says who fixes it and how
    /// (a pack covers it / Satz declares it / accepted exception / bring
    /// under management / manual) — the skeleton of the remediation plan
    Triage {
        /// Catalog id, e.g. cis-gcp-4.0
        framework: String,
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// Prowler 5 OCSF export (`prowler gcp --output-formats json-ocsf`)
        #[arg(long)]
        prowler: PathBuf,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Markdown, OutFormat::Pdf, OutFormat::Json]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes, the format's extension added
        /// when the name has none (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        /// Add the estate delta the messages imply — `use` lines to add, resources
        /// to bring under management, and what has nothing to edit — to the report.
        /// Proposed only: satz never writes the estate or the cloud from a message.
        /// Markdown only: the delta is prose, and a JSON caller parses rows
        #[arg(long)]
        fix: bool,
    },
    /// Build the remediation dossier — the findings workbook minus the prose
    ///
    /// Every Prowler FAIL/MANUAL (and Checkov finding) triaged against the
    /// estate's claims, joined per resource, counted, and written under the
    /// estate's evidence/ directory as JSON, CSV and XLSX. The mechanical
    /// columns are filled; the `[Authored]` columns and the Review column are the
    /// consultant's — written back with `--merge`, or over MCP. Offline and
    /// deterministic: the dossier hash names the run
    RemediationPlan {
        /// Catalog id, e.g. cis-gcp-4.0
        framework: String,
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// Prowler 5 OCSF export (`prowler gcp --output-formats json-ocsf`)
        #[arg(long)]
        prowler: PathBuf,
        /// Also run Checkov over hcl_dir and join its findings
        #[arg(long)]
        checkov: bool,
        /// Output directory — several files (default: a new folder <config dir>/evidence/plan/<framework>-<UTC minute>, e.g. cis-gcp-4.0-2026-09-13T08-30Z, or cis-gcp-4.0-2026-09-13T08-30Z_002 when that minute has one)
        #[arg(long, value_name = "DIR")]
        out_dir: Option<PathBuf>,
        /// An authored.json written against this run's dossier: its values fill the [Authored] columns
        #[arg(long, value_name = "AUTHORED_JSON")]
        merge: Option<PathBuf>,
    },
    /// Run Checkov over the transpiled HCL code in hcl_dir and point each finding at the Satz block that declared the resource
    ///
    /// Failed checks exit 1
    Scan {
        /// Estate file (inside yaml_dir if relative) — transpiled for the source
        /// locations of the findings; without it, findings name the HCL only
        estate: Option<String>,
        /// Output format — json is the report as data, for a program, and needs the estate
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// One Markdown page per pristine pack, derived from the pack file (purpose, params, resources, claims, duties) plus an index — into `<presets_dir>/docs/`
    ///
    /// `--check` fails when the pages are behind the packs
    DocPresets {
        /// Output directory — one page per pack (default: `<presets_dir>/docs`)
        #[arg(long, value_name = "DIR")]
        out_dir: Option<PathBuf>,
        /// Verify instead of write: exit 1 when a page is behind its pack
        #[arg(long)]
        check: bool,
    },
    /// Check the library's packs and write `<presets_dir>/pack-graph.json`: every pack, its gate, phase, block and adoption order from the map's `offers` entries, and the edges between them — derived from the packs' param references and `ask_when`, declared in the map where the packs do not show them
    ///
    /// Nothing is written while a check fails; `--check` fails when the file is behind the library
    PresetGraph {
        /// The library to read and write into (default: presets_dir from the config)
        #[arg(long, value_name = "DIR")]
        presets_dir: Option<PathBuf>,
        /// Verify instead of write: exit 1 when pack-graph.json is behind the library
        #[arg(long)]
        check: bool,
    },
    /// Check a project's HCL beside the estate against the estate's interface: attachments only at attach points, no authoritative grant or policy on a node the estate manages, no resource the estate declares too
    ///
    /// Read-only, offline: parses the `.tf` files under DIR and transpiles the estate in
    /// memory. Each message names the project's file and line; any message exits 1. A project
    /// written in Satz is held to the same rules by its own transpile.
    CheckConsumer {
        /// The project's configuration: a directory of `.tf` files, read with its subdirectories
        dir: PathBuf,
        /// Estate file (.satz, inside yaml_dir if relative); default: the one estate in yaml_dir
        estate: Option<String>,
    },
    /// Every pack the pack graph offers, as this estate has it: the choice (its gate's answer and default), the line (active, ungated, commented, absent, forked or misplaced), whether it creates anything, what it needs and what needs it
    ///
    /// Read-only, offline. A `use` the pack graph does not know is listed as
    /// unmanaged; the messages are the transpile's own pack messages.
    Presets {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// Output format — json is the report an agent or satz-studio reads, markdown and
        /// pdf the table a person reads
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Markdown, OutFormat::Pdf, OutFormat::Json]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes, the format's extension added
        /// when the name has none (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Switch a pack on: bind its gate true and make its `use` line active where the pack graph places it, the packs that follow its gate with it
    ///
    /// Refused, naming them, while a pack it needs is off — `--with-requirements`
    /// switches those on too where there is one to choose — or a pack it excludes is
    /// on. The edited estate is transpiled, and restored when it does not transpile.
    AddPreset {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// The pack: its gate (`use_audit_logsink`) or its path (`presets/monitoring/organization-audit-logsink.satz`)
        pack: String,
        /// Switch on what the pack needs too, where the pack graph names one pack for it
        #[arg(long)]
        with_requirements: bool,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// Add one entry to a list a pack declares with `entries` — a delegation, a delegated
    /// folder or project, a subnet, a budget: `satz add-entry <estate> delegated_projects
    /// name=payments delegation=payments budgets=true`. A field the declaration generates and the
    /// call leaves out is drawn from its template (a delegation's `infrastructure_project_id`).
    /// Checked against the declaration (its fields, their patterns, the key new), written into
    /// the estate's params, and the estate is transpiled and restored when it does not
    /// transpile. `satz interfaces` lists the lists.
    AddEntry {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// The list param, as the pack's `entries` statement names it; a named use's list as the
        /// estate binds it, `<name>.<list>`
        list: String,
        /// The entry's fields, each `<field>=<value>`; a list's values are separated by commas
        #[arg(required = true, value_name = "FIELD=VALUE")]
        fields: Vec<String>,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// Change one entry of a list the estate binds in its own params: `satz set-entry <estate>
    /// delegated_projects name=payments budgets=true`. The key field's pair names the entry; the
    /// other pairs are its new values, `--unset` removes a field so it takes the declaration's
    /// default, `--rename` changes the key. Checked against the declaration, written into the
    /// estate's params, and the estate is transpiled and restored when it does not transpile.
    SetEntry {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// The list param, as the pack's `entries` statement names it; a named use's list as the
        /// estate binds it, `<name>.<list>`
        list: String,
        /// `<key field>=<key>` naming the entry, then the fields to change, each `<field>=<value>`;
        /// a list's values are separated by commas
        #[arg(required = true, value_name = "FIELD=VALUE")]
        fields: Vec<String>,
        /// A field to remove from the entry, which then takes the declaration's default; repeatable
        #[arg(long, value_name = "FIELD")]
        unset: Vec<String>,
        /// The entry's new key; refused when the list holds an entry with that key
        #[arg(long, value_name = "KEY")]
        rename: Option<String>,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// Remove one entry from a list the estate binds in its own params: `satz remove-entry
    /// <estate> delegated_projects payments`. The estate is transpiled and restored when it does
    /// not transpile without the entry.
    RemoveEntry {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// The list param, as the pack's `entries` statement names it; a named use's list as the
        /// estate binds it, `<name>.<list>`
        list: String,
        /// The value of the entry's key field
        key: String,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// A project's request file, checked offline against the estate's lists before it is vendored into the estate
    CheckRequest {
        /// The request file: `params { contributes_<param> = [ … ] }` for the estate's lists
        file: PathBuf,
        /// Estate file (.satz, inside yaml_dir if relative); the one estate in yaml_dir when left out
        estate: Option<String>,
    },
    /// Copy the interface folders a workload estate reads from the organization's estate, each whole, into its interfaces/incoming/
    ///
    /// The folders are the ones the estate's `use` lines read under `interfaces/incoming/`,
    /// in the estate file and in the files it uses. Each is copied whole from the
    /// organization's `interfaces/outgoing/`: a file the new copy lacks is removed, and
    /// `.DS_Store`, `Thumbs.db`, `*~` and `.*.swp` are left out. The estate is transpiled
    /// against the new folders first; when that check fails nothing is copied. A folder under
    /// `interfaces/incoming/` the estate does not read is reported and left as it is.
    CopyInterfaces {
        /// Estate file of the workload estate (.satz, inside yaml_dir if relative)
        input: String,
        /// The organization's estate: its folder, its config.toml or its estate file. Its
        /// config's `interfaces_dir` says where `outgoing/` is
        #[arg(long, value_name = "PATH")]
        from: PathBuf,
        /// Report what would change and the check's result, and write nothing
        #[arg(long)]
        report_only: bool,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// What the estate publishes to the workload estates beside it: every export, with the interface it stands in, how a workload estate reads it and what may be attached to it, every interface, and every list
    Interfaces {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// Output format — json is the report satz-studio reads
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Switch a pack off: bind its gate false and leave its line — a gated line with a false gate creates nothing
    ///
    /// Refused, naming them, while a pack that needs it is on — `--cascade` switches
    /// those off too — or while its line is not gated on its gate. The edited estate
    /// is transpiled, and restored when it does not transpile.
    RemovePreset {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// The pack: its gate or its path
        pack: String,
        /// Switch off the packs that need it too
        #[arg(long)]
        cascade: bool,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// Judge one pack against the library's own bar: it parses, it is formatted, its header says what it is, its version has a changelog row, it carries no value shaped like private data, it declares no membership, it runs no legacy constraint beside its managed replacement, every type it writes has a prerequisite row, and it transpiles
    ///
    /// A pack is a fragment, so satz folds it into an estate to see what it writes:
    /// a synthesized one — the documented example params, the pack's own declared
    /// defaults — unless `--against` names a real estate. Exits non-zero when the
    /// pack does not clear the bar.
    ReviewPreset {
        /// The pack file to review (.satz)
        pack: PathBuf,
        /// Judge it inside this estate instead of a synthesized one
        #[arg(long, value_name = "ESTATE")]
        against: Option<PathBuf>,
        /// Output format — json carries the messages an editor already reads
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes, the format's extension added
        /// when the name has none (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Every workload pack in `packs_dir` with its state — the repository's own, current, behind, edited, gone from the source — and every pack the source holds that `packs_dir` does not
    ///
    /// A workload pack is one `.satz` file an estate `use`s. `packs_dir/origin.toml`
    /// records the ones `get-pack` fetched and the pack source of each; a pack without a
    /// row is the repository's own. Reads every pack source — `satz`, the satz
    /// repository's `packs/`, and each `[[pack_source]]` of config.toml — or the one
    /// `--source` names; `--local` reads none. Each pack is described by what it
    /// declares — its params with their defaults and questions, its list params, its
    /// exports — and the interface values it reads, each matched against the interface
    /// folders the estate uses, which the report lists with the organization's estate
    /// that wrote each and the values it exports.
    Packs {
        /// Read only this pack source: `satz`, or a name `satz pack-source list` lists
        #[arg(long, value_name = "NAME")]
        source: Option<String>,
        /// Read no pack source: only the packs in `packs_dir`, each fetched one `edited`
        /// or `not-checked` by the sha256 its origin row records
        #[arg(long)]
        local: bool,
        /// The estate each pack's reads are matched against (.satz, inside yaml_dir if
        /// relative); the one estate in yaml_dir when left out
        #[arg(long, value_name = "ESTATE")]
        estate: Option<String>,
        /// Output format — json is the report an agent reads
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Fetch one workload pack into `packs_dir` and record where it came from, so `update-pack` keeps it current
    ///
    /// Refused when `packs_dir` already holds a pack of that id. `--all` fetches every
    /// pack the source holds that `packs_dir` lacks. An interface value a fetched pack
    /// reads that the estate does not give is a warning.
    GetPack {
        /// The pack's id: its path under the source's folder without `.satz`
        id: Option<String>,
        /// Every pack the source holds that `packs_dir` does not
        #[arg(long)]
        all: bool,
        /// The pack source to fetch from: a name `satz pack-source list` lists; `satz`, the
        /// satz repository's `packs/`, without it
        #[arg(long, value_name = "NAME")]
        source: Option<String>,
        /// The estate the pack's reads are matched against (.satz, inside yaml_dir if
        /// relative); the one estate in yaml_dir when left out
        #[arg(long, value_name = "ESTATE")]
        estate: Option<String>,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// Bring one fetched workload pack up to date with its source: a pack unchanged since it was fetched is overwritten, a pack edited here is left as it is and reported with its difference
    ///
    /// Each pack is read from the pack source its row in `packs_dir/origin.toml` names.
    /// A pack without a recorded origin is the repository's own and is never
    /// written. `--all` covers every recorded pack. Exits 1 when a pack is edited
    /// or gone from the source.
    UpdatePack {
        /// The pack's id: its path under the source's folder without `.satz`
        id: Option<String>,
        /// Every pack with a recorded origin
        #[arg(long)]
        all: bool,
        /// Only the packs fetched from this pack source; the others are reported as not checked
        #[arg(long, value_name = "NAME")]
        source: Option<String>,
        /// Print what would happen without writing anything
        #[arg(long)]
        report_only: bool,
        /// Overwrite a pack edited here with the source's file
        #[arg(long)]
        take_upstream: bool,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// The pack sources workload packs are fetched from: `satz`, the satz repository's `packs/`, and the `[[pack_source]]` tables of config.toml
    ///
    /// A pack source is a GitHub repository — read with this machine's GitHub sign-in,
    /// `gh auth login`, when it is private — or a folder. Its name is what
    /// `packs_dir/origin.toml` records, so a fetched pack is followed by every clone of
    /// the repository.
    PackSource {
        #[command(subcommand)]
        sub: PackSourceSub,
    },
    /// Forget where a fetched workload pack came from: its file stays, and it is the repository's own pack from here on
    DetachPack {
        /// The pack's id: its path under `packs/` without `.satz`
        id: String,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// Copy one of the repository's own workload packs into a folder pack source, and record it as fetched from there, so other estates fetch it with `get-pack --source` and `update-pack` follows the source from then on
    ///
    /// The pack is one of `packs_dir` without a row in `packs_dir/origin.toml`; a pack
    /// fetched from somewhere is detached first. The source is a `[[pack_source]]` with
    /// `dir`: a GitHub source is written by a pull request to its repository. Before
    /// anything is copied the pack clears `review-pack`'s bar inside the estate — it is
    /// formatted, and the estate transpiles with it. A file of that id in the source's
    /// folder that differs is refused unless `--force`; an identical one is left as it is.
    PublishPack {
        /// The pack's id: its path under `packs_dir` without `.satz`
        id: String,
        /// The folder pack source to copy it to: a name `satz pack-source list` lists
        #[arg(long, value_name = "NAME")]
        source: String,
        /// The estate the pack is checked in (.satz, inside yaml_dir if relative); the one
        /// estate in yaml_dir when left out
        #[arg(long, value_name = "ESTATE")]
        estate: Option<String>,
        /// Copy the pack over a different file of that id in the source's folder
        #[arg(long)]
        force: bool,
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// Judge one workload pack: it parses, it is formatted, its header says what it is, it states its version, it carries no value shaped like private data, it declares no membership, every type it writes has a prerequisite row, and it transpiles
    ///
    /// The bar of `review-preset` without the two checks that belong to the preset
    /// library: the changelog row and the adoption rule. Exits non-zero when the
    /// pack does not clear the bar.
    ReviewPack {
        /// The pack file to review (.satz)
        pack: PathBuf,
        /// Judge it inside this estate instead of a synthesized one
        #[arg(long, value_name = "ESTATE")]
        against: Option<PathBuf>,
        /// Output format — json carries the messages an editor already reads
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes, the format's extension added
        /// when the name has none (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Run `<tf_tool> plan` in the estate's hcl dir (extra args are passed through)
    Plan {
        /// Arguments passed straight to the tool, e.g. `-target=…`, `-out=plan.tfplan`
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Run `<tf_tool> apply` in the estate's hcl dir (extra args are passed through)
    Apply {
        /// Arguments passed straight to the tool, e.g. `-target=…`, a saved plan file
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Run `<tf_tool> init` in the estate's hcl dir (extra args are passed through)
    HclInit {
        /// Arguments passed straight to the tool, e.g. `-reconfigure`, `-migrate-state`
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// What this estate can be asked: the questions its packs declare, joined with the answers its params already carry
    ///
    /// Read-only. Each question is `answered`, `unanswered` or `not-applicable`, and
    /// `blocking` while no default is possible, with what changing the answer would cost.
    Questions {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// Output format — markdown and pdf are the decisions sheet a human reads
        /// before an organization is touched
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Markdown, OutFormat::Pdf, OutFormat::Json, OutFormat::Xlsx]))]
        format: OutFormat,
        /// Where it goes — the one file this run writes, the format's extension added
        /// when the name has none (`-` for stdout)
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        /// Only the questions the estate has not answered yet — the interview's worklist
        #[arg(long)]
        unanswered: bool,
    },
    /// The Prowler invocation this estate needs — printed, never run
    ///
    /// satz does not run Prowler: the scan spends API quota in every project of the
    /// estate, and Prowler reads as whoever is signed in rather than as the estate's
    /// service account. What this answers is which frameworks, which projects, which
    /// formats and which output path — read from what the estate actually declares.
    Prowler {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// Output format — json is for an agent
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// Format Satz files in place: indentation, spacing, `=` alignment, list commas
    ///
    /// The layout is the corpus's own — two spaces per brace or bracket that spans
    /// lines, `=` aligned over a run of attributes, every item of a list laid out
    /// over lines ending in a comma, a construct that spans lines opening at the end
    /// of its line and closing on a line of its own. The author's line breaks stay;
    /// strings and `hcl { … }` bodies are verbatim. Meaning never changes: the
    /// canonical form `check-presets` compares is the same before and after.
    Fmt {
        /// Files or directories to format (.satz; a directory is walked, *.diff.satz skipped)
        paths: Vec<PathBuf>,
        /// Name the files that are not formatted and exit 1; write nothing
        #[arg(long)]
        check: bool,
        /// Read one file from stdin and write it formatted to stdout
        #[arg(long, conflicts_with_all = ["check", "paths"])]
        stdin: bool,
    },
    /// What this estate, or this machine, has said "seen, move on" to — and say it
    ///
    /// A message is silenced by what it IS: its `kind`, as `--format json` spells it,
    /// and optionally its `subject` — the pack, the notice's param, the action's name,
    /// the `hcl` block's `file:line`. Never by its wording. The estate's `config.toml`
    /// holds the rows a review reads, with a reason each; `--machine` holds this
    /// operator's, whole kinds only. A silenced message is still produced, still
    /// counted and still in `--format json`; only the printed output leaves it out,
    /// and every run says how many. An error is never silenced.
    Silence {
        #[command(subcommand)]
        sub: SilenceSub,
    },
    /// The language server behind an editor's Satz support (Language Server Protocol, stdio)
    ///
    /// Started by the editor, never by hand. Messages from the parser on every
    /// change and from the whole pipeline on every open and save — the errors
    /// `transpile --check` prints, at the file and line they name; completion and
    /// hover from the provider schema the estate's config.toml points at;
    /// go-to-definition for `use` paths and params; formatting is `satz fmt`.
    Lsp,
    /// Answer what the estate's packs ask, one question at a time, writing each answer
    /// into the estate's params. The third way to start an estate: `init` takes every
    /// answer as a flag, an agent asks over MCP, this asks a person at a terminal
    Interview {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// Write the estate first if it does not exist: a skeleton that uses
        /// presets/estate-core.satz, with every question open
        #[arg(long)]
        create: bool,
        /// Ask every question, answered ones too, with the current answer as the default
        #[arg(long)]
        all: bool,
        /// Accept every offered default up front and ask only what needs a value
        #[arg(long)]
        accept_defaults: bool,
    },
    /// Serve this estate over the Model Context Protocol (stdio), so an agent drives satz
    ///
    /// satz never calls a model; this is the other direction. `--allow` sets a ceiling the
    /// client cannot raise: read (transpile and report), write (writes files in the estate),
    /// exec (runs external tools or changes a live organization).
    Mcp {
        /// Directory the server may work under: every config and estate it opens
        /// must live inside it (default: the current directory). The server has
        /// no estate until a client opens one, so one server serves a fleet
        #[arg(long)]
        root: Option<PathBuf>,
        /// Capability groups to grant, comma-separated: read, write, exec
        #[arg(long, default_value = "read")]
        allow: String,
        /// Let the client LOWER its own level at runtime (never raise it)
        #[arg(long)]
        self_gated: bool,
    },
    /// The MCP client configuration this estate needs — printed, or written with --write
    ///
    /// `satz mcp` is the server; this is the block a client reads to start it. The
    /// binary is the satz that prints it, named by absolute path; the root is the
    /// directory holding the estate's config.toml; and the capability ceiling is always
    /// written out, so no configuration hands an agent a level nobody chose. Without
    /// `--write` it prints the block and changes nothing; `--write` puts it where the
    /// client reads it — satz's own key, every other key of the file kept as it is.
    McpConfig {
        /// Estate file (.satz, inside yaml_dir if relative)
        input: String,
        /// The client whose file this is for: claude-code (`.mcp.json` in the directory
        /// holding config.toml) or claude-desktop (the `mcpServers` block of its own file)
        #[arg(long, value_enum, default_value = "claude-code")]
        client: crate::mcp_config::Client,
        /// Capability groups the server is granted, comma-separated: read, write, exec
        #[arg(long, default_value = "read")]
        allow: String,
        /// Write the server into the client's file instead of printing it
        #[arg(long)]
        write: bool,
        /// Replace satz's own key where it is already there with other arguments
        #[arg(long)]
        force: bool,
        /// Write into this file instead of the one that client reads
        #[arg(long)]
        file: Option<PathBuf>,
        /// The key to write the server under, instead of the one derived from the estate
        #[arg(long)]
        name: Option<String>,
    },
    /// Open the documentation site in the browser
    OpenReadme,
    /// Show which identity, sign-in type and quota project the sign-in on this
    /// computer resolves to
    Whoami {
        /// Estate to answer FOR (.satz, inside yaml_dir if relative): a
        /// cloud-mode estate runs as its estate account, impersonated by the
        /// sign-in; a local-mode one runs as the sign-in, and names the
        /// account `satz migrate --mode cloud` switches to. Omit to report the
        /// ambient sign-in.
        input: Option<PathBuf>,
        /// Read the sign-in file only — no network, no token minted
        #[arg(long)]
        offline: bool,
    },
    /// Generate shell completion script
    Completion {
        /// Shell to generate completions for: bash, zsh, fish, powershell
        /// (auto-detected from $SHELL if omitted)
        shell: Option<String>,
        /// Install the completion script to the default location for the shell
        /// (auto-enabled on macOS when no shell is specified)
        #[arg(long)]
        install: bool,
    },
}

#[derive(Subcommand)]
enum PackSourceSub {
    /// Add a pack source to config.toml: a GitHub repository or a folder
    Add {
        /// Its name: a lowercase letter, then lowercase letters, digits and `-`
        name: String,
        /// A GitHub repository, `owner/repository`
        #[arg(long, value_name = "OWNER/REPOSITORY", required_unless_present = "dir", conflicts_with = "dir")]
        github: Option<String>,
        /// The branch or tag to read; the repository's default branch without it
        #[arg(long = "ref", value_name = "REF", requires = "github")]
        git_ref: Option<String>,
        /// The folder of the repository that holds the packs; `packs` without it
        #[arg(long, value_name = "PATH", requires = "github")]
        path: Option<String>,
        /// A folder holding packs, relative to config.toml
        #[arg(long, value_name = "FOLDER")]
        dir: Option<String>,
    },
    /// Every pack source, the built-in `satz` first
    List {
        /// Output format
        #[arg(long, value_parser = crate::out::formats(&[OutFormat::Text, OutFormat::Json]), default_value = "text")]
        format: OutFormat,
    },
    /// Remove a pack source from config.toml; refused while `packs_dir/origin.toml` names it
    Remove {
        /// The source's name
        name: String,
    },
}

#[derive(Subcommand)]
enum SilenceSub {
    /// Every silence in force, with its reason and what it still silences
    List {
        /// Estate file, .satz (inside yaml_dir if relative) — transpile it, and say per
        /// row how many messages it silences, or that nothing answers to it any more
        input: Option<String>,
    },
    /// Silence a kind, or one subject of a kind
    Add {
        /// `<kind>` or `<kind>:<subject>` — `satz silence list` and `--format json`
        /// spell both
        selector: String,
        /// Why — mandatory: this is what a review reads months later
        #[arg(long)]
        reason: String,
        /// Write it to this machine (~/.config/satz/satz.toml) instead of the estate;
        /// whole kinds only
        #[arg(long)]
        machine: bool,
    },
    /// Remove a silence, by the same selector
    Remove {
        /// `<kind>` or `<kind>:<subject>`
        selector: String,
        /// Remove it from this machine instead of the estate
        #[arg(long)]
        machine: bool,
    },
}








/// An error is printed as what it says. Returned from `main`, it would be printed by
/// the `Debug` formatter: a message in quotes with its newlines escaped, and a refused
/// transpile as a struct dump of every message.
#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            match crate::findings::as_refusal(e.as_ref()) {
                // the errors in the layout the warnings above them were printed in
                Some(refusal) => crate::findings::report_refusal(refusal),
                None => eprintln!("error: {}", e),
            }
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    // stderr, not stdout: stdout carries the ANSWER. A banner in front of it makes
    // `--format json` unparseable by anything downstream, and once `satz mcp` speaks
    // JSON-RPC over stdout a stray line there is a corrupt protocol stream rather
    // than cosmetic noise. A human still sees it; a pipe no longer does.
    eprintln!("satz v{} (built {})", env!("CARGO_PKG_VERSION"), env!("BUILD_DATE"));
    // A root-level help request is answered before parsing, because clap prints
    // and exits inside get_matches() and would print its own flat command list.
    // A request that names a command stays clap's: `satz help transpile` and
    // `satz transpile --help` never reach here.
    if let Some(long) = root_help_request() {
        print_root_help(long);
        std::process::exit(0);
    }
    // parse into matches first: the subcommand NAME is what --html-help needs,
    // and clap only hands it out at this level
    let matches = cli_command().get_matches();
    let subcommand = matches.subcommand_name().map(|s| s.to_string());
    let cli = <Cli as clap::FromArgMatches>::from_arg_matches(&matches)?;
    if cli.html_help {
        return open_html_help(subcommand.as_deref());
    }
    // The run tier of `satz silence`. Refused for the two servers: `satz mcp` and
    // `satz lsp` live for many estates and many calls at once, and a silence given
    // once on their command line would hold for all of them. What CI hides, an agent
    // and an editor still see.
    let run_silences = silence::run_tier(&cli.silence, std::env::var("SATZ_SILENCE").ok().as_deref())?;
    if !run_silences.is_empty() && matches!(subcommand.as_deref(), Some("mcp") | Some("lsp")) {
        return Err(format!(
            "satz {}: --silence and SATZ_SILENCE are one run's, and a server serves many estates in one \
             process. Silence it in the estate's config.toml (`satz silence add … --reason \"…\"`) or on \
             this machine (`satz silence add … --machine --reason \"…\"`).",
            subcommand.unwrap_or_default()
        )
        .into());
    }
    silence::set_run(run_silences);

    // Load/create global settings on first run (creates ~/.config/satz/satz.toml with defaults)
    let mut global_settings = load_global_settings()?;
    silence::set_machine(global_settings.silence.clone());

    let cmd_choice = match cli.command {
        Some(c) => c,
        None => {
            if cli.verbose {
                print_recursive_help(false);
            } else {
                print_root_help(false);
            }
            std::process::exit(0);
        }
    };


    let config_file_path = crate::settings::config_file_path(cli.config.as_ref(), &cmd_choice)?;

    // Optional: check for updates per global settings — never for the commands that
    // own stdout as a protocol or that are the update itself.
    if checks_for_updates(&cmd_choice) {
        if let Err(e) = maybe_check_for_updates(&mut global_settings).await {
            eprintln!("⚠️  update check: {}", e);
        }
    }

    // --no-impersonate wins over everything: pinning the process to the
    // signed-in person here makes every later per-command binding a no-op rather than a
    // conflict — the operator asked for this, so an estate does not override it.
    if cli.no_impersonate {
        crate::gcp::disable_impersonation();
    }

    // `--no-api-preflight`: `plan` and `apply` run the tool without asking
    // Service Usage anything. Carried to `run_tf`, which is the one place that
    // checks the APIs, and ignored by `init`, which checks nothing.
    let api_preflight = !cli.no_api_preflight;

    let config_dir = config_file_path.parent().unwrap_or(Path::new(".")).to_path_buf();

    let tool_config: ToolConfig = match parse_tool_config(&config_file_path) {
        Ok(c) => c,
        Err(described) => {
            return Err(format!("could not parse '{}' as TOML.\n\n{}", config_file_path.display(), described).into())
        }
    };
    let mut runtime_config = resolved_config(&tool_config, &config_dir);
    if let Some(level) = &cli.validation {
        runtime_config.validation_level = level.clone();
    }
    if !["warn", "error", "none"].contains(&runtime_config.validation_level.as_str()) {
        return Err(format!(
            "validation level `{}`: expected warn, error or none",
            runtime_config.validation_level
        )
        .into());
    }

    // One rule in front of every command that changes a customer's organization: a pack
    // says what has to be done before its resources are applied, and a message it
    // declared an `error` refuses the run until the estate acknowledges it
    // (`src/org_write.rs`).
    org_write::refuse(&cmd_choice, &tool_config, &runtime_config)?;

    match cmd_choice {
        Commands::Transpile { input, output, schema_dir, print_variables, plan, apply, scan, check, leave_questions_open, inputs, format } => {
            if leave_questions_open {
                runtime_config = leaving_questions_open(&runtime_config);
            }
            runtime_config.inputs = parse_inputs(&inputs)?;
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            if let Some(sd) = &schema_dir {
                runtime_config.schema_dir = if Path::new(sd).is_absolute() {
                    sd.to_string_lossy().to_string()
                } else {
                    config_dir.join(sd).to_string_lossy().to_string()
                };
            }
            reject_yaml_dialect(&input_path, "transpile")?;
            if format == OutFormat::Json {
                if print_variables || plan || apply || scan {
                    return Err("--format json is the transpile as data; --print-variables, --plan, --apply and --scan print their own output — run them without it".into());
                }
                return transpile_as_json(&input_path, &input, output.as_deref(), check, &tool_config, &runtime_config);
            }
            if apply {
                // An apply refuses an estate with open questions, and says which — every
                // one, read by the transpile or not — before the transpile, which names only
                // the ones it reads: the refusal that names them all is the one to read.
                if let Err(e) = crate::questions::require_complete(&input_path, &runtime_config, "apply") {
                    return Err(e.into());
                }
            }
            let out = pipeline_b_generate(&input_path, &tool_config, &runtime_config)?;
            if print_variables {
                println!("{}", out.tfvars);
            }
            if check {
                println!(
                    "transpile --check: OK — {} transpiles; nothing was written",
                    input_path.display()
                );
                return Ok(());
            }
            let base_output_path = hcl_target(output.as_deref(), &runtime_config);
            for p in write_hcl(&out, &base_output_path, Path::new(&runtime_config.interfaces_dir), &input)? {
                println!("Created {}", p.display());
            }
            if plan || apply {
                // Same gate as bootstrap: apply refuses, plan warns.
                match crate::questions::require_complete(&input_path, &runtime_config, if apply { "apply" } else { "plan" }) {
                    Ok(()) => {}
                    Err(e) if !apply => eprintln!("warning: {}", e),
                    Err(e) => return Err(e.into()),
                }
                // And the same for an API nothing enables: the apply would run until
                // it reached that resource and then fail, leaving half an estate.
                match prerequisites_report(&input_path, &tool_config, &runtime_config, PrerequisiteFindings::Report)
                    .map_err(|e| e.to_string())
                    .and_then(|r| require_apis_declared(&r, if apply { "apply" } else { "plan" }))
                {
                    Ok(()) => {}
                    Err(e) if !apply => eprintln!("warning: {}", e),
                    Err(e) => return Err(e.into()),
                }
                // one tool: transpile, then the tool, in the estate's hcl dir
                if output.is_some() {
                    return Err("--plan/--apply run in hcl_dir; drop --output".into());
                }
                let hcl_dir = Path::new(&runtime_config.hcl_dir);
                if !backend_initialized(hcl_dir) {
                    run_tf(&runtime_config, "init", &["-input=false".to_string()], api_preflight).await?;
                }
                run_tf(&runtime_config, if apply { "apply" } else { "plan" }, &[], api_preflight).await?;
            }
            if scan {
                if output.is_some() {
                    return Err("--scan runs over hcl_dir; drop --output".into());
                }
                let report = crate::scan::run(Path::new(&runtime_config.hcl_dir))?;
                print!("{}", crate::scan::render(&report, Some(&out.manifest)));
                if report.failed > 0 {
                    std::process::exit(1);
                }
            }
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        Commands::Init {
            defaults,
            providers,
            tf_tool,
            customer_id,
            customer_shortname,
            billing_account_infra,
            default_region,
            customer_organization_id,
            customer_domain,
            infra_project_name,
            infra_bucket_name,
            iac_user,
            from,
            name,
            force,
            interview,
        } => {
            // Everything init produces is anchored to config.toml: its directory when the
            // file names no locations, or the locations it names when it does — both folded
            // into runtime_config, so the directories, the config file and the estate stand
            // in one place.
            let args = crate::init::Args {
                defaults,
                providers,
                tf_tool,
                customer_id,
                customer_shortname,
                billing_account_infra,
                default_region,
                customer_organization_id,
                customer_domain,
                infra_project_name,
                infra_bucket_name,
                iac_user,
                from,
                name,
                force,
                interview,
            };
            let fetch = |tool: &str, provider: &str, version: &str, out: &str| crate::schema::ResourceRegistry::generate_schema(tool, provider, version, out);
            let ctx = crate::init::Ctx {
                tool_config: &tool_config,
                runtime_config: &runtime_config,
                config_file_path: &config_file_path,
                config_dir: &config_dir,
                fetch_schema: &fetch,
            };
            crate::init::run(args, &ctx).await
        }
        Commands::UpdateSchema { providers, version, tf_tool } => {
            let tool = tf_tool.unwrap_or_else(|| tool_config.tf_tool.clone());
            // A fresh clone has no schema_dir yet (it is git-ignored).
            fsx::create_dir_all(&runtime_config.schema_dir)?;
            
            // If explicit providers are given, use them with CLI version or default
            // If not, iterate all providers from config and use their specific versions
            
            if let Some(p_list) = providers {
                 let def_ver = version.unwrap_or_else(|| tool_config.provider_version.clone());
                 for prov in p_list {
                     let (p_name, p_ver) = ToolConfig::parse_provider_string_with_default(&prov, &def_ver);
                     let out = PathBuf::from(format!("{}/{}.json", runtime_config.schema_dir, p_name.split('/').next_back().unwrap_or(&p_name)));
                     println!("Updating schema for {} version {} using {}...", p_name, p_ver, tool);
                     ResourceRegistry::generate_schema(&tool, &p_name, &p_ver, out.to_str().ok_or_else(|| format!("{}: the schema path is not UTF-8", out.display()))?)?;
                 }
            } else {
                 // Use parsed config
                 for (p_name, p_ver) in tool_config.parsed_providers() {
                      // Override if version passed (unlikely for bulk update but possible)
                      let usage_ver = version.clone().unwrap_or(p_ver);
                      let out = PathBuf::from(format!("{}/{}.json", runtime_config.schema_dir, p_name.split('/').next_back().unwrap_or(&p_name)));
                      println!("Updating schema for {} version {} using {}...", p_name, usage_ver, tool);
                      ResourceRegistry::generate_schema(&tool, &p_name, &usage_ver, out.to_str().ok_or_else(|| format!("{}: the schema path is not UTF-8", out.display()))?)?;
                 }
            }
            println!("Done.");
            Ok(())
        }
        Commands::ScanPlan { plan_json, output } => {
            let p_json = if plan_json.is_absolute() { plan_json } else { config_dir.join(plan_json) };
            let scan = crate::state_migration::scan_plan(&p_json)?;
            let yaml = serde_yaml::to_string(&scan.mapping)?;

            let final_output = if output.is_absolute() { output } else { config_dir.join(output) };
            fsx::write(&final_output, yaml)?;
            print!("{}", scan.report());
            println!("Mapping generated: {}", final_output.display());
            Ok(())
        }
        Commands::GenerateMigration { mapping, output } => {
            let m_path = if mapping.is_absolute() { mapping } else { config_dir.join(mapping) };
            let final_output = if output.is_absolute() { output } else { config_dir.join(output) };
            crate::state_migration::generate_migration(&m_path, &final_output, &tool_config.tf_tool, &runtime_config.hcl_dir)?;
            println!("Migration script generated: {}", final_output.display());
            Ok(())
        }
        Commands::Import { source, from, only, all, exclude, output, import_config, into, as_estate, wrap_all, on_collision, customer_shortname, organization, generate_unmapped } => {
            let cfg_opt = load_import_config(import_config, &tool_config, &runtime_config.presets_dir)?;
            let shape = match from {
                Some(f) => f,
                None => detect_import_shape(source.as_deref(), cfg_opt.as_ref().and_then(|c| c.root.as_ref()))?,
            };
            // `--as` answers "as whom", and only a live sweep asks anyone: the
            // state and hcl shapes read a file and call no Google API. Refused
            // here, for every shape at once, rather than accepted and ignored.
            if as_estate.is_some() && shape != "org" {
                return Err("--as applies to the live shape (organizations/…, folders/…, projects/…): it names the estate whose estate account reads the scope, and the state and hcl shapes read a file, calling no Google API".into());
            }
            // The live shape reads the organization from the root it sweeps and
            // from the assets' ancestors. A state and a `.tf` tree can name none,
            // so those two take the flag, and refuse to write an estate without one.
            if organization.is_some() && shape == "org" {
                return Err("--organization applies to the state and hcl shapes: a live sweep reads the organization from its root (organizations/<n>) and from the assets' ancestors".into());
            }
            match shape.as_str() {
                "yaml" => {
                    let src = source.ok_or("the yaml shape needs a file")?;
                    Err(yaml_dialect_refusal(Path::new(&src), "import"))
                }
                "hcl" => {
                    let src = source.ok_or("the hcl shape needs a directory of .tf files, or one file")?;
                    if generate_unmapped {
                        return Err("--generate-unmapped is the live shape's: the hcl shape already READS `tofu plan -generate-config-out` output — point `satz import` at the file it wrote".into());
                    }
                    let output = output.unwrap_or_else(|| PathBuf::from("imported-hcl.satz"));
                    let final_output = crate::import::satz_output_path(&runtime_config.yaml_dir, output);
                    import_hcl(&src, final_output, wrap_all, organization.as_deref(), cli.verbose, &runtime_config)
                }
                "state" | "org" => {
                    let mut cfg = cfg_opt.ok_or_else(|| missing_import_config(&runtime_config.presets_dir))?;
                    if all {
                        let on = cfg.apply_all(shape == "org");
                        println!("import: --all — {} type(s) switched on beside the table's defaults", on);
                    }
                    let filter: Vec<String> = if only.is_empty() { cfg.only.clone().unwrap_or_default() } else { only };
                    let mut filtered: std::collections::HashSet<String> = std::collections::HashSet::new();
                    if !filter.is_empty() {
                        let off = cfg.apply_only(&filter);
                        println!("import: only {} — {} type(s) switched off by the filter", filter.join(","), off.len());
                        if cli.verbose {
                            for t in &off { println!("  filtered: {}", t); }
                        }
                        filtered = off.into_iter().collect();
                        if !cfg.resource_types.values().any(|r| r.import) {
                            return Err(format!("import: --only {} matches no enabled type — nothing would be imported", filter.join(",")).into());
                        }
                    }
                    let leave_out: Vec<String> = if exclude.is_empty() { cfg.exclude.clone().unwrap_or_default() } else { exclude };
                    if !leave_out.is_empty() {
                        let off = cfg.apply_exclude(&leave_out);
                        println!("import: excluding {} — {} type(s) switched off", leave_out.join(","), off.len());
                        if cli.verbose {
                            for t in &off { println!("  excluded: {}", t); }
                        }
                        filtered.extend(off);
                        if !cfg.resource_types.values().any(|r| r.import) {
                            return Err(format!("import: --exclude {} leaves no enabled type — nothing would be imported", leave_out.join(",")).into());
                        }
                    }
                    let output = output.unwrap_or_else(|| PathBuf::from("discovered.satz"));
                    if into.is_some() && shape != "org" {
                        return Err("--into applies to the live shape (organizations/…, folders/…, projects/…)".into());
                    }
                    if generate_unmapped && shape != "org" {
                        return Err("--generate-unmapped applies to the live shape (organizations/…, folders/…, projects/…): `tofu plan -generate-config-out` reads each resource from the platform. A state's resources are already managed, and their configuration is the `.tf` the state was applied from — import that directory with the hcl shape".into());
                    }
                    if shape == "state" {
                        let state_json = match source.as_deref() {
                            None | Some("-") => None,
                            Some(p) => Some(PathBuf::from(p)),
                        };
                        import_state(state_json, output, cfg, filtered, on_collision, customer_shortname.as_deref(), organization.as_deref(), cli.verbose, &tool_config, &runtime_config)
                    } else {
                        // A live sweep reads a customer's organization, so it runs
                        // as that organization's estate account — the account
                        // that holds `roles/cloudasset.viewer` on an estate satz set
                        // up. Two flags name the estate it is: `--into`, which also
                        // writes the delta into it, and `--as`, which only borrows
                        // the identity and writes a new file. Given neither, there is
                        // no estate to be and the sweep reads as the caller, like
                        // `init` — which is what the organization has to allow.
                        let into_path = into.map(|estate| estate_path(estate, &runtime_config));
                        let as_only = as_estate.is_some();
                        let bind = import_binds_to(into_path.clone(), as_estate.map(|estate| estate_path(estate, &runtime_config)));
                        // `--generate-unmapped` runs `tofu` against the platform, so it
                        // is told the same answer: the binding is satz's own, and the
                        // provider block the child reads with carries it.
                        let mut impersonate = None;
                        let mut identity = crate::discovery::SweepIdentity::Caller;
                        let mut infra = None;
                        if let Some(estate) = &bind {
                            // `--as` that borrows no account is refused before anything
                            // is bound or swept: it would read as the caller, which the
                            // bare form already does, while claiming to be the estate
                            let target = estate_impersonation_target(estate, &runtime_config)?;
                            identity = sweep_identity(estate, target, crate::gcp::impersonation_disabled(), as_only)?;
                            impersonate = configure_estate_impersonation(estate, &runtime_config)?;
                            // every read the import makes is billed to the estate's
                            // infrastructure project (ADR 0074)
                            infra = estate_infra_project(estate, &runtime_config)?;
                            match &infra {
                                Some(infra) => crate::gcp::bill_reads_to(infra)?,
                                None => println!(
                                    "import: {} binds no infra_project_name — the reads are billed to the caller's quota project",
                                    estate.display()
                                ),
                            }
                        }
                        let parent = resolve_import_parent(source.as_deref(), cfg.root.as_ref()).await?;
                        // the scope has to be the estate's organization or inside it: a
                        // sweep of another one would write that organization's
                        // resources into this estate, read as this estate's account
                        if let Some(estate) = &bind {
                            let org = estate_organization(estate, &runtime_config)?;
                            crate::import::refuse_scope_outside(&parent, &org, estate).await?;
                        }
                        // the infrastructure project switches on the APIs the reads
                        // call before the sweep and the estate's lookups make them
                        if let Some(infra) = &infra {
                            crate::import::enable_read_apis(infra).await?;
                        }
                        match into_path {
                            Some(estate) => import_delta(&parent, estate, cfg, filtered, on_collision, cli.verbose, generate_unmapped, &identity, impersonate, &tool_config, &runtime_config).await,
                            None => import_org(&parent, output, cfg, filtered, on_collision, customer_shortname.as_deref(), cli.verbose, generate_unmapped, &identity, impersonate, &tool_config, &runtime_config).await,
                        }
                    }
                }
                other => Err(format!("unknown import shape {:?} — one of state, org, hcl", other).into()),
            }
        }
        Commands::Bootstrap { estate, dry_run, greenfield, no_default_grants } => {
            // The vars table and the declared policy set both come from the
            // fragment pipeline.
            let config_path = estate_path(estate, &runtime_config);
            // The quality gate: an estate may not touch an organization while a
            // question is open. A dry run is how you look, so it warns instead.
            // `--greenfield` is for a tenant whose organization does not exist yet: its
            // first project creates it, and the run writes the id into the estate, so that
            // one question stands open here and every other must be answered.
            let left_open: &[&str] = if greenfield { &[crate::questions::ORGANIZATION_ID] } else { &[] };
            // the transpile below reads that one as the empty value rather than refusing it
            let mut runtime_config = runtime_config;
            runtime_config.left_open = satz_core::pipeline::LeftOpen::These(left_open.iter().map(|q| q.to_string()).collect());
            match crate::questions::require_complete_but(&config_path, &runtime_config, "bootstrap", left_open) {
                Ok(()) => {}
                Err(e) => {
                    // the organization's id among the open ones: say the way that leaves it open
                    let without_it =
                        crate::questions::require_complete_but(&config_path, &runtime_config, "bootstrap", &[crate::questions::ORGANIZATION_ID]);
                    let organization_open = !greenfield && without_it.err().as_ref() != Some(&e);
                    let e = if organization_open { format!("{} {}", e, crate::questions::GREENFIELD_LEAVES_IT_OPEN) } else { e };
                    if dry_run {
                        eprintln!("warning: {}", e);
                    } else {
                        return Err(e.into());
                    }
                }
            }
            // The same shape for the other prerequisite: what bootstrap enables
            // before `tofu` runs is what the estate declares, so an estate whose
            // resources need an API it declares nowhere is refused here rather than
            // halfway through the first apply.
            let (services, deferred) = match prerequisites_report(&config_path, &tool_config, &runtime_config, PrerequisiteFindings::Report) {
                Ok(r) => {
                    if let Err(e) = require_apis_declared(&r, "bootstrap") {
                        if dry_run {
                            eprintln!("warning: {}", e);
                        } else {
                            return Err(e.into());
                        }
                    }
                    // Compute waits for the policy that stops the `default` network: at
                    // the bootstrap nothing is live, so the first apply switches it on (ADR 0080)
                    let deferred = r
                        .compute_deferral
                        .map(|d| vec![(crate::prerequisites::COMPUTE_API.to_string(), d.bootstrap_reason())])
                        .unwrap_or_default();
                    (r.infra_services, deferred)
                }
                // An estate that does not transpile is refused HERE, before a folder, a
                // project or a bucket exists. This arm used to fall back to an empty list
                // and carry on: bootstrap then enabled only the six APIs it calls itself,
                // created everything, and the transpile failure surfaced afterwards, at the
                // first resource that needed a type. A dry run creates nothing, so it warns.
                Err(e) if dry_run => {
                    eprintln!("warning: bootstrap would refuse: the estate does not transpile — {}", e);
                    (Vec::new(), Vec::new())
                }
                Err(e) => {
                    return Err(format!("bootstrap refused before creating anything: the estate does not transpile — {}", e).into())
                }
            };
            crate::bootstrap::bootstrap(
                config_path,
                &services,
                &deferred,
                dry_run,
                greenfield,
                no_default_grants,
                runtime_config,
                cli.config.clone(),
                cli.validation.clone(),
                cli.verbose,
            )
            .await
            .map_err(|e| crate::bootstrap::with_terms_hint(e.to_string()))?;
            Ok(())
        }
        Commands::ExportOrganizationalPolicies { estate, customer_organization_id, output } => {
            // Satz-native: no .gen.yaml twin build. The vars table and the
            // declared policy set both come from the fragment pipeline.
            let config_path = estate_path(estate, &runtime_config);
            configure_estate_impersonation(&config_path, &runtime_config)?;
            crate::org_policy::export_org_policies(
                config_path,
                customer_organization_id,
                output,
                runtime_config,
            )
            .await?;
            Ok(())
        }
        Commands::DiffOrganizationalPolicies { estate, customer_organization_id, out, format, recursive } => {
            let out = crate::out::target(out, format)?;
            // The params table and the declared policy set both come from the
            // fragment pipeline; the desired set is what the estate writes.
            let config_path = estate_path(estate, &runtime_config);
            configure_estate_impersonation(&config_path, &runtime_config)?;
            crate::org_policy::diff_org_policies(
                config_path,
                customer_organization_id,
                &out,
                format,
                recursive,
                runtime_config,
            )
            .await?;
            Ok(())
        }
        Commands::ReportOrganizationalPolicies { estate, customer_organization_id, scope, format, out, recursive } => {
            let out = crate::out::target(out, format)?;
            // Satz-native: bootstrap needs the variable table, nothing more.
            let config_path = estate_path(estate, &runtime_config);
            configure_estate_impersonation(&config_path, &runtime_config)?;
            crate::org_policy::report_org_policies(
                config_path,
                customer_organization_id,
                scope,
                format,
                &out,
                recursive,
                runtime_config,
            )
            .await?;
            Ok(())
        }
        Commands::Migrate { input, mode } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);

            if !input_path.exists() {
                return Err(format!("Input file not found: {}", input_path.display()).into());
            }

            reject_yaml_dialect(&input_path, "migrate")?;
            let switch = mode_switch(&input_path, &runtime_config, mode)?;
            let target_mode = switch.to.clone();
            let Some(after) = &switch.after else {
                println!("Already in {} mode. No changes needed.", target_mode);
                return Ok(());
            };

            println!("Migrating from {} to {} mode...", switch.from, target_mode);
            fsx::write_edited_satz(&input_path, &switch.before, after)?;
            println!("Updated estate: {}", input_path.display());

            // Transpile
            println!("Regenerating HCL...");
            let mut cmd = std::process::Command::new(std::env::current_exe()?);
            if let Some(config_path) = &cli.config {
                cmd.arg("--config").arg(config_path);
            }
            if let Some(validation) = &cli.validation {
                cmd.arg("--validation").arg(validation);
            }
            if cli.verbose {
                cmd.arg("--verbose");
            }
            let res = cmd.arg("transpile")
                .arg(&input)
                .status()?;

            if !res.success() {
                return Err("Failed to regenerate HCL".into());
            }

            // From here the estate account manages the estate's Cloud Identity
            // groups, and that needs Groups Admin — a Workspace role IAM can neither grant
            // nor test. Assigned as the operator, because the account cannot give itself
            // an admin role; when the login may not, the migration goes on and says how.
            if target_mode == "cloud" {
                assign_groups_admin(&input_path, &runtime_config).await;
            }

            // Run Init with migrate-state
            println!("Running {} init -migrate-state...", tool_config.tf_tool);
            let res = std::process::Command::new(&tool_config.tf_tool)
                .current_dir(&runtime_config.hcl_dir)
                .arg("init")
                .arg("-migrate-state")
                .arg("-force-copy") // Automate the "yes" for state copy
                .status()?;

            if !res.success() {
                return Err(format!("Failed to migrate state using {}", tool_config.tf_tool).into());
            }

            println!("Migration to {} mode complete.", target_mode);
            match estate_impersonation_target(&input_path, &runtime_config)? {
                Some(sa) => println!(
                    "next: `satz whoami {input}` — must name {sa} — then `satz transpile {input} --plan`, which must plan \"No changes\" as the service account"
                ),
                None => println!("next: `satz transpile {input} --plan` — your own sign-in again, against the local state"),
            }
            Ok(())
        }
        Commands::SelfUpdate { no_open_readme, check_only, skip_checksum } => {
            run_self_update(!no_open_readme, check_only, skip_checksum).await
        }
        Commands::GetPresets { force, pristine_dir } => {
            crate::presets::run_get_presets(&runtime_config.presets_dir, &runtime_config, force, pristine_dir).await
        }
        Commands::MergePresets { pristine_dir, estate, report_only, adopt } => {
            let report = crate::presets::run_merge_presets(
                &runtime_config.presets_dir, pristine_dir, estate, &tool_config, &runtime_config, report_only, &adopt,
            ).await?;
            print!("{}", crate::presets::render_merge(&report));
            if report.attention {
                std::process::exit(1);
            }
            Ok(())
        }
        Commands::Silence { sub } => match sub {
            SilenceSub::List { input } => {
                let estate = input.map(|i| estate_path(PathBuf::from(&i), &runtime_config));
                silence::list(estate.as_deref(), &tool_config, &runtime_config, &config_file_path)
            }
            SilenceSub::Add { selector, reason, machine } => silence::add(&selector, &reason, machine, &config_file_path),
            SilenceSub::Remove { selector, machine } => silence::remove(&selector, machine, &config_file_path),
        },
        Commands::Fmt { paths, check, stdin } => run_fmt(&paths, check, stdin, Path::new(&runtime_config.yaml_dir)),
        Commands::Lsp => lsp::run().map_err(|e| e as Box<dyn std::error::Error>),
        Commands::Prowler { input, format } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            let (manifest, included_claims, org_id, held_to) =
                compliance_inputs(&input_path, &tool_config, &runtime_config)?;
            let now = crate::compliance::chrono_free_timestamp();
            let plan = crate::prowler::plan(
                &manifest,
                &included_claims,
                held_to.as_deref().unwrap_or_default(),
                org_id.as_deref(),
                &now,
            );
            match format {
                OutFormat::Json => println!("{}", serde_json::to_string_pretty(&plan)?),
                // stdout is the command and nothing else, so it can be piped into a
                // shell or a clipboard; what the line does not say goes to stderr.
                _ => {
                    print!("{}", crate::prowler::render(&plan));
                    eprint!("{}", crate::prowler::notes(&plan));
                }
            }
            Ok(())
        }
        Commands::Require { framework, input, format, out } => {
            let out = crate::out::target(out, format)?;
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            // This command REPORTS, it does not write — it needs `main.tf` as a
            // value, never on disk. The stage-B block belongs in `transpile`
            // only; pasted here it once made the command silently regenerate
            // hcl/ and return without a report.
            let (manifest, included_claims, _org_id, _held_to) =
                compliance_inputs(&input_path, &tool_config, &runtime_config)?;

            let report = crate::compliance::require_report(
                &framework,
                &input_path,
                &runtime_config.presets_dir,
                &included_claims,
                &manifest,
            )?;
            let text = match format {
                OutFormat::Json => serde_json::to_string_pretty(&report)?,
                _ => crate::compliance::render_require(&report),
            };
            write_report(&out, text.as_bytes(), &format!("{} control(s)", report.controls.len()))?;
            if report.gaps() {
                std::process::exit(1);
            }
            Ok(())
        }
        Commands::ReportCompliance { framework, input, format, out, prowler, no_live, checkov, fail_on } => {
            // One positional is the estate; two are the framework and then the estate.
            // The count decides it, never the shape of the word — but a lone argument
            // that names a catalog is a forgotten estate, and says so.
            let (named, input) = match input {
                Some(estate) => (Some(framework), estate),
                None => {
                    let as_estate = estate_path(PathBuf::from(&framework), &runtime_config);
                    if !as_estate.exists() && crate::frameworks::available(&runtime_config.presets_dir).contains(&framework) {
                        return Err(format!(
                            "{} is a framework, not an estate: name the estate after it, or give the estate alone to report every framework it is held to",
                            framework
                        )
                        .into());
                    }
                    (None, framework)
                }
            };
            let out = crate::out::target(out, format)?;
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            configure_estate_impersonation(&input_path, &runtime_config)?;
            // Reports, never writes — see the note in `require`.
            let (manifest, included_claims, org_id, held_to) =
                compliance_inputs(&input_path, &tool_config, &runtime_config)?;
            let frameworks = crate::compliance::frameworks_to_report(
                named.as_deref(),
                held_to.as_deref(),
                &input_path,
                &runtime_config.presets_dir,
            )?;
            let checkov_report = if checkov { Some(crate::scan::run(Path::new(&runtime_config.hcl_dir))?) } else { None };

            crate::compliance::run_report_compliance(
                &frameworks,
                named.is_some(),
                &input_path,
                &runtime_config.presets_dir,
                &included_claims,
                &manifest,
                org_id.as_deref(),
                &config_dir,
                format,
                &out,
                prowler,
                checkov_report.as_ref(),
                no_live,
                &fail_on,
            )
            .await?;
            Ok(())
        }
        Commands::Adopt { input, only, execute, import, activate } => {
            run_adopt(&input, only, execute, import, activate, &tool_config, &runtime_config).await
        }
        Commands::MapTypes { only, import_config } => {
            let cfg = load_import_config(import_config, &tool_config, &runtime_config.presets_dir)?
                .ok_or_else(|| missing_import_config(&runtime_config.presets_dir))?;
            map_types(cfg, only, cli.verbose, &runtime_config).await
        }
        Commands::AdoptOrgPolicies { input, dry_run } => {
            run_adopt(
                &input,
                vec!["google_org_policy_policy".to_string()],
                !dry_run,
                true,
                true,
                &tool_config,
                &runtime_config,
            )
            .await
        }
        Commands::Triage { framework, input, prowler, format, out, fix } => {
            let out = crate::out::target(out, format)?;
            if fix && format == OutFormat::Json {
                return Err("triage --fix renders the estate delta as prose; \
                            use --format markdown or pdf, or read the rows from --format json"
                    .into());
            }
            let input_path = if Path::new(&input).is_absolute() { PathBuf::from(&input) } else { PathBuf::from(&runtime_config.yaml_dir).join(&input) };
            let (manifest, included_claims, _org_id, _held_to) = compliance_inputs(&input_path, &tool_config, &runtime_config)?;
            crate::compliance::run_triage(&framework, &runtime_config.presets_dir, &included_claims, &manifest, &prowler, format, &out, fix)
        }
        Commands::RemediationPlan { framework, input, prowler, checkov, out_dir, merge } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            let (manifest, included_claims, _org_id, _held_to) = compliance_inputs(&input_path, &tool_config, &runtime_config)?;
            let checkov_report = if checkov { Some(crate::scan::run(Path::new(&runtime_config.hcl_dir))?) } else { None };
            crate::compliance::run_remediation_dossier(
                &framework,
                &runtime_config.presets_dir,
                &included_claims,
                &manifest,
                &input_path,
                &prowler,
                checkov_report.as_ref(),
                out_dir.as_deref(),
                &config_dir,
                merge.as_deref(),
            )
        }
        Commands::DocPresets { out_dir, check } => {
            let presets = PathBuf::from(&runtime_config.presets_dir);
            let out_dir = out_dir.unwrap_or_else(|| presets.join("docs"));
            crate::doc_packs::run(&presets, &out_dir, check)
        }
        Commands::PresetGraph { presets_dir, check } => {
            let presets = presets_dir.unwrap_or_else(|| PathBuf::from(&runtime_config.presets_dir));
            crate::pack_graph::run(&presets, check)
        }
        Commands::RunActions { input, check, execute, only, phase } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            reject_yaml_dialect(&input_path, "run-actions")?;
            if let Some(p) = &phase {
                if p != "before-apply" && p != "after-apply" {
                    return Err(format!(
                        "--phase {}: expected before-apply or after-apply",
                        p
                    )
                    .into());
                }
            }
            // Transpile first, always. An estate that does not transpile is an estate
            // whose parameters cannot be trusted, and an action's arguments are
            // built from them.
            let out = pipeline_b_generate(&input_path, &tool_config, &runtime_config)?;
            let mode = if execute {
                crate::actions::Mode::Execute
            } else if check {
                crate::actions::Mode::Check
            } else {
                crate::actions::Mode::Plan
            };
            let estate_root = config_file_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));
            let include_dirs: Vec<PathBuf> =
                runtime_config.include_dirs.iter().map(PathBuf::from).collect();
            let opts = crate::actions::RunOptions {
                mode,
                only,
                phase,
                no_actions: cli.no_actions,
                no_pack_actions: cli.no_pack_actions,
                estate_root: &estate_root,
                include_dirs: &include_dirs,
                estate_file: &input_path,
                hcl_dir: Path::new(&runtime_config.hcl_dir),
            };
            crate::actions::run(&out.actions, &opts)?;
            Ok(())
        }
        Commands::Scan { estate, format } => {
            let estate = match estate {
                Some(e) => {
                    let path = estate_path(PathBuf::from(e), &runtime_config);
                    reject_yaml_dialect(&path, "scan")?;
                    let manifest = pipeline_b_generate(&path, &tool_config, &runtime_config)?.manifest;
                    Some((path, manifest))
                }
                None => None,
            };
            let hcl_dir = Path::new(&runtime_config.hcl_dir);
            let failed = match (format, estate) {
                (OutFormat::Json, None) => {
                    return Err("scan --format json needs the estate: the report says which Satz block declared each resource".into());
                }
                (OutFormat::Json, Some((path, manifest))) => {
                    let report = crate::mcp::ScanReport::new(&path, hcl_dir, crate::scan::run(hcl_dir)?, &manifest, None);
                    println!("{}", serde_json::to_string_pretty(&report)?);
                    report.failed
                }
                (_, estate) => {
                    let report = crate::scan::run(hcl_dir)?;
                    print!("{}", crate::scan::render(&report, estate.as_ref().map(|(_, m)| m)));
                    report.failed
                }
            };
            if failed > 0 {
                std::process::exit(1);
            }
            Ok(())
        }
        Commands::Packs { source, local, estate, format, out } => {
            let out = crate::out::target(out, format)?;
            let estate = pack_estate(&named_or_sole_estate(estate, &runtime_config)?, &runtime_config)?;
            let report = crate::workload_packs::list(&runtime_config, source.as_deref(), local, &estate).await?;
            let text = match format {
                OutFormat::Json => serde_json::to_string_pretty(&report)?,
                _ => crate::workload_packs::render_list(&report),
            };
            write_report(&out, text.as_bytes(), &format!("{} pack(s)", report.packs.len()))?;
            Ok(())
        }
        Commands::GetPack { id, all, source, estate, format } => {
            let which = crate::workload_packs::Which::new(id, all, "get-pack")?;
            let estate = pack_estate(&named_or_sole_estate(estate, &runtime_config)?, &runtime_config)?;
            let report = crate::workload_packs::get(&runtime_config, source.as_deref(), &which, &estate).await?;
            match format {
                OutFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
                _ => print!("{}", crate::workload_packs::render_get(&report)),
            }
            Ok(())
        }
        Commands::UpdatePack { id, all, source, report_only, take_upstream, format } => {
            let which = crate::workload_packs::Which::new(id, all, "update-pack")?;
            let report = crate::workload_packs::update(&runtime_config, source.as_deref(), &which, report_only, take_upstream).await?;
            match format {
                OutFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
                _ => print!("{}", crate::workload_packs::render_update(&report)),
            }
            if report.attention {
                std::process::exit(1);
            }
            Ok(())
        }
        Commands::PackSource { sub } => match sub {
            PackSourceSub::Add { name, github, git_ref, path, dir } => {
                let entry = crate::pack_sources::PackSourceEntry { name, github, git_ref, path, dir };
                let def = crate::pack_sources::add(&config_file_path, &runtime_config, entry)?;
                println!("added the pack source `{}`: {}\n  {}", def.name, def.describe(), config_file_path.display());
                Ok(())
            }
            PackSourceSub::List { format } => {
                let report = crate::pack_sources::list(&runtime_config)?;
                match format {
                    OutFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
                    _ => print!("{}", crate::pack_sources::render_list(&report)),
                }
                Ok(())
            }
            PackSourceSub::Remove { name } => {
                crate::pack_sources::remove(&config_file_path, &runtime_config, &name)?;
                println!("removed the pack source `{name}`\n  {}", config_file_path.display());
                Ok(())
            }
        },
        Commands::DetachPack { id, format } => {
            let detached = crate::workload_packs::detach(&runtime_config, &id)?;
            match format {
                OutFormat::Json => println!("{}", serde_json::to_string_pretty(&detached)?),
                _ => println!("detached {}: it was fetched from `{}` and is this repository's own pack now — no update writes it", detached.id, detached.source),
            }
            Ok(())
        }
        Commands::PublishPack { id, source, estate, force, format } => {
            let estate = named_or_sole_estate(estate, &runtime_config)?;
            let published = crate::workload_packs::publish(&tool_config, &runtime_config, &id, &source, &estate, force)?;
            match format {
                OutFormat::Json => println!("{}", serde_json::to_string_pretty(&published)?),
                _ => print!("{}", crate::workload_packs::render_publish(&published)),
            }
            Ok(())
        }
        Commands::ReviewPreset { pack, against, format, out } => {
            run_review(&pack, against.as_deref(), crate::review_pack::Bar::Library, format, out, &tool_config, &runtime_config)
        }
        Commands::ReviewPack { pack, against, format, out } => {
            run_review(&pack, against.as_deref(), crate::review_pack::Bar::Workload, format, out, &tool_config, &runtime_config)
        }
        Commands::Plan { args } => run_tf(&runtime_config, "plan", &args, api_preflight).await,
        Commands::Apply { args } => run_tf(&runtime_config, "apply", &args, api_preflight).await,
        Commands::HclInit { args } => run_tf(&runtime_config, "init", &args, api_preflight).await,
        Commands::CheckPresets { input, pristine_dir, format, out } => {
            let out = crate::out::target(out, format)?;
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            let report = crate::presets::check_presets_report(&input_path, &runtime_config, pristine_dir)
            .await?;
            let text = match format {
                OutFormat::Json => serde_json::to_string_pretty(&report)?,
                _ => crate::presets::render_check_presets(&report),
            };
            write_report(&out, text.as_bytes(), &format!("{} clean, {} stale", report.summary.clean, report.summary.stale))?;
            if report.summary.drift_in_use {
                std::process::exit(1);
            }
            Ok(())
        }
        Commands::Interview { input, create, all, accept_defaults } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            if !input_path.exists() {
                if !create {
                    return Err(format!(
                        "{}: no such estate. `satz interview {} --create` writes it first — a skeleton that uses \
                         presets/estate-core.satz, with every question open",
                        input_path.display(),
                        input
                    )
                    .into());
                }
                // creating the file is where the doubled directory becomes permanent:
                // `yaml/x.satz` lands at `yaml/yaml/x.satz` and nothing looks there again
                if let Some(bare) = redundant_yaml_dir(&input, &runtime_config.yaml_dir) {
                    return Err(format!(
                        "{}: an estate path already resolves inside {}/, so this would create {} — \
                         pass `{}` instead",
                        input,
                        runtime_config.yaml_dir,
                        input_path.display(),
                        bare
                    )
                    .into());
                }
                let stem = input_path.file_stem().and_then(|s| s.to_str()).unwrap_or("estate");
                if let Some(dir) = input_path.parent() {
                    crate::fsx::create_dir_all(dir)?;
                }
                let presets_dir = Path::new(&runtime_config.presets_dir);
                let graph = crate::pack_graph::read(presets_dir)?;
                crate::fsx::write_generated_satz(&input_path, &crate::template::skeleton(stem, graph.as_ref()))?;
                eprintln!("wrote {}", input_path.display());
                if graph.is_none() {
                    eprintln!("{}", crate::pack_graph::no_menu_note(presets_dir));
                }
            }
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let mut out = std::io::stdout();
            crate::interview::run(&input_path, &runtime_config, all, accept_defaults, &mut input, &mut out)?;
            Ok(())
        }
        Commands::CheckConsumer { dir, estate } => {
            let input_path = match estate {
                Some(e) => estate_path(PathBuf::from(e), &runtime_config),
                None => sole_estate(Path::new(&runtime_config.yaml_dir))?,
            };
            let blocks = crate::consumer::read(&dir)?;
            let out = pipeline_b_compile(&input_path, &tool_config, &runtime_config, PrerequisiteFindings::Report, FindingsOutput::Silent)?;
            let findings = crate::consumer::check(&blocks, out.interface.as_ref(), &out.manifest);
            let n = blocks.iter().filter(|b| b.kind == "resource").count();
            if !findings.is_empty() {
                eprint!("{}", crate::findings::lay_out(&findings, crate::findings::Shown::Errors, crate::findings::Width::of_stderr()));
                return Err(format!("check-consumer: {} message(s) in {} resource(s) under {}", findings.len(), n, dir.display()).into());
            }
            eprintln!("check-consumer: {} resource(s) under {} checked against {}: no message", n, dir.display(), input_path.display());
            Ok(())
        }
        Commands::Presets { input, format, out } => {
            let out = crate::out::target(out, format)?;
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            let report = crate::preset_lines::report(&input_path, &runtime_config)?;
            let text = match format {
                OutFormat::Json => serde_json::to_string_pretty(&report)?,
                OutFormat::Markdown | OutFormat::Pdf => crate::preset_lines::render_markdown(&report),
                _ => crate::preset_lines::render_text(&report, crate::out::width(&out)),
            };
            let creating = report.packs.iter().filter(|p| p.deploys).count();
            let what = format!("{} pack(s), {} creating, {} message(s)", report.packs.len(), creating, report.findings.len());
            if format == OutFormat::Pdf {
                pdf_from_markdown(&text, &out, &what)?;
            } else {
                write_report(&out, text.as_bytes(), &what)?;
            }
            Ok(())
        }
        Commands::AddPreset { input, pack, with_requirements, format } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            let change = match crate::preset_lines::add(&input_path, &tool_config, &runtime_config, &pack, with_requirements) {
                Ok(c) => c,
                Err(e) => return Err(format!("add-preset {}: nothing changed.\n\n{}", pack, e).into()),
            };
            match format {
                OutFormat::Json => println!("{}", serde_json::to_string_pretty(&change)?),
                _ => print!("{}", crate::preset_lines::render_change(&change)),
            }
            Ok(())
        }
        Commands::AddEntry { input, list, fields, format } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            let pairs = fields.iter().map(|f| crate::entries::pair(f)).collect::<Result<Vec<_>, _>>()?;
            let added = crate::entries::add(&input_path, &tool_config, &runtime_config, &list, &pairs).map_err(|e| format!("add-entry {}: nothing changed.\n\n{}", list, e))?;
            match format {
                OutFormat::Json => println!("{}", serde_json::to_string_pretty(&added)?),
                _ => println!("added `{}` to `{}` in {} — {} entr{} now:\n  {}", added.key, added.list, added.estate, added.entries, if added.entries == 1 { "y" } else { "ies" }, added.entry),
            }
            Ok(())
        }
        Commands::SetEntry { input, list, fields, unset, rename, format } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            let pairs = fields.iter().map(|f| crate::entries::pair(f)).collect::<Result<Vec<_>, _>>()?;
            let set = crate::entries::set(&input_path, &tool_config, &runtime_config, &list, &pairs, &unset, rename.as_deref()).map_err(|e| format!("set-entry {}: nothing changed.\n\n{}", list, e))?;
            match format {
                OutFormat::Json => println!("{}", serde_json::to_string_pretty(&set)?),
                _ => println!("{}", crate::entries::render_set(&set)),
            }
            Ok(())
        }
        Commands::RemoveEntry { input, list, key, format } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            let removed = crate::entries::remove(&input_path, &tool_config, &runtime_config, &list, &key).map_err(|e| format!("remove-entry {}: nothing changed.\n\n{}", list, e))?;
            match format {
                OutFormat::Json => println!("{}", serde_json::to_string_pretty(&removed)?),
                _ => println!("removed `{}` from `{}` in {} — {} entr{} now", removed.key, removed.list, removed.estate, removed.entries, if removed.entries == 1 { "y" } else { "ies" }),
            }
            Ok(())
        }
        Commands::CheckRequest { file, estate } => {
            let input_path = match estate {
                Some(e) => estate_path(PathBuf::from(e), &runtime_config),
                None => sole_estate(Path::new(&runtime_config.yaml_dir))?,
            };
            let compiled = pipeline_b_compile(&input_path, &tool_config, &runtime_config, PrerequisiteFindings::Report, FindingsOutput::Silent)?;
            let src = fsx::read_to_string(&file).map_err(|e| format!("{}: {}", file.display(), e))?;
            let found = satz_core::pipeline::check_request_file(&src, &compiled.requests, &compiled.env);
            if !found.is_empty() {
                let findings: Vec<crate::findings::Finding> = found
                    .into_iter()
                    .map(|(line, msg)| crate::findings::Finding::new(crate::findings::Severity::Error, crate::findings::Kind::Consumer, msg).located(file.display().to_string(), line as u32))
                    .collect();
                eprint!("{}", crate::findings::lay_out(&findings, crate::findings::Shown::Errors, crate::findings::Width::of_stderr()));
                return Err(format!("check-request: {} message(s) in {}", findings.len(), file.display()).into());
            }
            // the file fits the points; now the transpile with it in place — what the estate
            // would refuse once the file is vendored (an entry without a field the pack's
            // `each` body reads) is refused here, before the pull request
            let absolute = std::path::absolute(&file).map_err(|e| format!("{}: {}", file.display(), e))?;
            let used = absolute.to_string_lossy().to_string();
            if let Err(e) = pipeline_b_compile_using(&input_path, &[used.as_str()], &[], &tool_config, &runtime_config, PrerequisiteFindings::Report, FindingsOutput::Silent) {
                return Err(format!("check-request: {} fits the lists of {}, and the estate refuses it once used — {}", file.display(), input_path.display(), e).into());
            }
            eprintln!("check-request: {} fits the lists of {}, and the estate transpiles with it", file.display(), input_path.display());
            Ok(())
        }
        Commands::CopyInterfaces { input, from, report_only, format } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            reject_yaml_dialect(&input_path, "copy-interfaces")?;
            let report = crate::copy_interfaces::run(&input_path, &from, report_only, &tool_config, &runtime_config).map_err(|e| format!("copy-interfaces: {}", e))?;
            match format {
                OutFormat::Json => println!("{}", serde_json::to_string_pretty(&report)?),
                _ => print!("{}", crate::copy_interfaces::render_text(&report)),
            }
            if !report.check.transpiles {
                if format == OutFormat::Json {
                    std::process::exit(1);
                }
                let why = crate::findings::refusal(&report.check.findings).err().unwrap_or_default();
                return Err(format!(
                    "copy-interfaces: {} does not transpile with the organization's folders, so nothing was copied and {} is as it was.\n\n{}",
                    input_path.display(),
                    report.incoming,
                    why
                )
                .into());
            }
            Ok(())
        }
        Commands::Interfaces { input, format, out } => {
            let out = crate::out::target(out, format)?;
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            let compiled = pipeline_b_compile(&input_path, &tool_config, &runtime_config, PrerequisiteFindings::Report, FindingsOutput::Silent)?;
            let estate = input_path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
            let report = crate::interface_report::report(&estate, compiled.interface.as_ref(), &compiled.exports, &compiled.interfaces, &compiled.requests);
            let text = match format {
                OutFormat::Json => serde_json::to_string_pretty(&report)?,
                _ => crate::interface_report::render_text(&report),
            };
            let what = format!("{} export(s), {} interface(s)", report.exports.len(), report.interfaces.len());
            write_report(&out, text.as_bytes(), &what)?;
            Ok(())
        }
        Commands::RemovePreset { input, pack, cascade, format } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            let change = match crate::preset_lines::remove(&input_path, &tool_config, &runtime_config, &pack, cascade) {
                Ok(c) => c,
                Err(e) => return Err(format!("remove-preset {}: nothing changed.\n\n{}", pack, e).into()),
            };
            match format {
                OutFormat::Json => println!("{}", serde_json::to_string_pretty(&change)?),
                _ => print!("{}", crate::preset_lines::render_change(&change)),
            }
            Ok(())
        }
        Commands::Questions { input, format, out, unanswered } => {
            let out = crate::out::target(out, format)?;
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            let mut report = crate::questions::questions_report(&input_path, &runtime_config)?;
            if unanswered {
                // The summary stays whole: it describes the estate, not the filter.
                report.questions.retain(|q| q.state == "unanswered");
            }
            let bytes = match format {
                // The workbook is the catalog a customer fills in and sends back: one
                // format among the others since it stopped being a flag of its own.
                OutFormat::Xlsx => crate::questions::xlsx(&report)?,
                OutFormat::Json => serde_json::to_string_pretty(&report)?.into_bytes(),
                OutFormat::Markdown | OutFormat::Pdf => crate::questions::render_decisions(&report).into_bytes(),
                OutFormat::Text => crate::questions::render_questions(&report).into_bytes(),
            };
            let what = if format == OutFormat::Xlsx {
                format!("{} decision(s); the `your answer` column is the customer's", report.questions.len())
            } else {
                format!("{} question(s)", report.questions.len())
            };
            if format == OutFormat::Pdf {
                pdf_from_markdown(&String::from_utf8(bytes)?, &out, &what)?;
            } else {
                write_report(&out, &bytes, &what)?;
            }
            Ok(())
        }
        Commands::Mcp { root, allow, self_gated } => {
            // A server started the old way would silently root itself at the
            // working directory instead of the estate, and answer confidently
            // about the wrong tree. Refuse and name the replacement.
            if cli.config.is_some() {
                return Err("`satz mcp` takes --root, not --config: the server holds no estate \
                            until a client opens one, so it is given a boundary rather than a \
                            configuration. Use `satz mcp --root <dir>`, and open estates inside \
                            it with the satz_open tool."
                    .into());
            }
            let ceiling = crate::mcp::Level::parse(&allow)?;
            // The server starts with no estate. A client opens one, and with it
            // that estate's own config — presets, schemas, provider version —
            // which is the only way one server can serve estates that do not
            // share a config.toml.
            let root = match root {
                Some(r) => r,
                None => std::env::current_dir()?,
            };
            let root = crate::fsx::canonicalize(&root).map_err(|e| format!("{}: {}", root.display(), e))?;
            crate::mcp::serve(root, ceiling, self_gated).await
        }
        Commands::McpConfig { input, client, allow, write, force, file, name } => {
            let input_path = estate_path(PathBuf::from(&input), &runtime_config);
            reject_yaml_dialect(&input_path, "mcp-config")?;
            if !input_path.exists() {
                return Err(format!("mcp-config: {}: no such estate", input_path.display()).into());
            }
            if force && !write {
                return Err("--force replaces what --write would refuse to; without --write nothing is written".into());
            }
            let ceiling = crate::mcp::Level::parse(&allow)?;
            // The root is the estate's own directory — the one holding config.toml,
            // its presets and its schemas — canonicalized, because the client starts
            // the server from a working directory of its own.
            let root = crate::fsx::canonicalize(&config_dir)
                .map_err(|e| format!("{}: {}", config_dir.display(), e))?;
            let exe = std::env::current_exe()?;
            let typed = estate_as_typed(&input_path, &runtime_config);
            let cfg = crate::mcp_config::plan(client, &typed, &root, ceiling, &exe, name.as_deref(), file.as_deref())?;
            if write {
                let what = crate::mcp_config::write(&cfg, force)?;
                eprint!("{}", crate::mcp_config::wrote(&cfg, &what));
            } else {
                // stdout is the block and nothing else, so it can be piped into a file
                // or a clipboard; what it cannot say goes to stderr.
                print!("{}", cfg.block());
                eprint!("{}", crate::mcp_config::notes(&cfg));
            }
            Ok(())
        }
        Commands::OpenReadme => open_url(DOCS_URL),
        Commands::UpdatePrerequisites { input, report_only, format } => {
            match input {
                None => {
                    match format {
                        OutFormat::Json => println!("{}", serde_json::to_string_pretty(&crate::prerequisites::table_json())?),
                        _ => print!("{}", crate::prerequisites::render_table()),
                    }
                    Ok(())
                }
                Some(estate) => {
                    let path = estate_path(PathBuf::from(&estate), &runtime_config);
                    run_update_prerequisites(&path, report_only, format, &tool_config, &runtime_config)
                }
            }
        }
        Commands::Whoami { input, offline } => {
            // An estate changes the question from "who is the human" to "who
            // does this estate act as". A path that does not resolve says so, with
            // the form that asks the other question.
            if let Some(estate) = input {
                let named = estate.display().to_string();
                let path = estate_path(estate, &runtime_config);
                if !path.exists() {
                    return Err(format!(
                        "estate not found: {} — `satz whoami` without an estate reports the \
                         ambient sign-in",
                        path.display()
                    )
                    .into());
                }
                // An estate whose params cannot be read, or whose mode the transpile
                // refuses, has no answer: both refuse, and nothing is bound.
                let declared = estate_declaration(&path, named, &runtime_config)?;
                configure_estate_impersonation(&path, &runtime_config)?;
                // Online, the estate's resource types say which permissions to test.
                // An estate that does not transpile still gets its identity answered.
                let probe = if offline {
                    None
                } else {
                    match iac_probe(&path, &tool_config, &runtime_config) {
                        Ok(p) => Some(p),
                        Err(e) => {
                            eprintln!("note: permissions not tested — the estate does not transpile: {}", e);
                            None
                        }
                    }
                };
                return crate::gcp::identity::whoami(offline, Some(declared), probe).await;
            }
            crate::gcp::identity::whoami(offline, None, None).await
        }
        Commands::Completion { shell, install } => {
            let using_default = shell.is_none();
            let shell = match shell {
                Some(s) => s,
                None => detect_default_shell()?,
            };
            // Mirror gcloud-switch: a bare `completion` on macOS installs straight away.
            let install = install || (using_default && cfg!(target_os = "macos"));
            run_completion(&shell, install)
        }
    }?;

    Ok(())
}

/// Satz front-end, shared by every command that takes an estate input: a .satz file
/// transpiles to its generated .gen.yaml sibling (inspectable, never hand-edited) and
/// the returned path feeds the unchanged YAML pipeline.
/// Generation: satz estate -> fragments -> fold -> write, schema-driven.
/// Returns every generated file; every command that reads an estate goes
/// through it (transpile, require, report-compliance, adopt, import --into).
struct PipelineBOut {
    main_tf: String,
    /// `interface.tf` of a workload estate: what it read from the interface of the
    /// organization's estate as `local.interface.<export>`, with the lookups. Empty otherwise.
    interface_tf: String,
    /// what the references in `providers_tf` stand for, for the billing check
    names: crate::prerequisites::Names,
    /// the estate uses an interface file: a workload estate, whose roles are the organization's
    /// to grant (ADR 0101)
    workload: bool,
    /// What `main_tf` contains, as structure (resource blocks only — the raw
    /// `hcl { … }` passthrough is text appended afterwards and is not in it,
    /// which is exactly the "opaque to the proof layer" contract). Every
    /// consumer that needs the written resource set reads this, never the text.
    manifest: crate::manifest::Manifest,
    providers_tf: String,
    variables_tf: String,
    tfvars: String,
    imports_tf: String,
    /// What the estate publishes to the workload estates beside it: the root `outputs.tf` and the
    /// folders under `interfaces_dir`. `None` when it exports nothing.
    interface: Option<crate::interface::Interface>,
    /// the exports and interfaces as declared, with where — what `satz interfaces` reports
    exports: Vec<satz_core::pipeline::ResolvedExport>,
    interfaces: Vec<satz_core::pipeline::ResolvedInterface>,
    /// what a team may add to a list param (`entries`), with the entries the list holds
    requests: Vec<satz_core::pipeline::ResolvedRequest>,
    /// Claims declared by the estate and every pack it actually used — the
    /// compliance plane's input, produced by the same transpile that produced
    /// main_tf, so witnesses and claims can never come from different reads.
    claims: Vec<satz_core::pipeline::PackClaims>,
    org_id: Option<String>,
    /// Every `google_org_policy_policy` the estate declares, as (label, body)
    /// straight off the folded IR — the same value the emitter renders into
    /// main.tf. The org-policy commands used to recover this by parsing a
    /// generated YAML twin back into a `Config`.
    org_policies: Vec<(String, serde_yaml::Value)>,
    /// The Cloud Identity customer id the estate declares ("" when absent) —
    /// the tenant adoption lists when a group lookup is refused.
    customer_id: String,
    /// Declared `action`s, arguments resolved. Nothing is written for them and
    /// nothing runs them here — `run-actions` is the only thing that does.
    actions: Vec<satz_core::pipeline::ResolvedAction>,
    /// What the transpile found and did not refuse on — the warnings and notes the
    /// CLI printed — as data, for MCP. An error never reaches here: the transpile is
    /// `Err` instead.
    findings: Vec<crate::findings::Finding>,
    /// The estate's resolved params. The compliance plane reads `compliance_frameworks`
    /// from here — what a pack reads as a param, a command reads as the same value off
    /// the same transpile.
    env: satz_core::pipeline::Env,
}

use satz_core::pipeline::ResolvedType;

/// Schema-driven resolver: tf-type facts come from the loaded provider
/// schemas; the intrinsic scopes and grant classes are the same facts
/// HoistTable / the auto-explode list encode in the walk.
pub(crate) struct EstateResolver<'a> {
    pub(crate) registry: &'a ResourceRegistry,
}
impl satz_core::pipeline::TypeResolver for EstateResolver<'_> {
    fn resolve(&self, key: &str) -> Option<ResolvedType> {
        match key {
            "terraform" | "providers" | "variables" | "include" => return None,
            _ => {}
        }
        // Existence is the schema's call. EXACT lookup only: Satz names
        // Terraform types in full, so `org_policy_policy` is not a resource key
        // here. `find_resource` falls back to a `google_` prefix, which is how a
        // discovered document's short keys are normalized, so this path must not
        // go through it.
        if !self.registry.resources.contains_key(key) {
            return None;
        }
        let (class, scope) = satz_core::pipeline::type_facts(key);
        Some(ResolvedType { tf_type: key.to_string(), class, scope })
    }

    fn body_keys(&self, tf_type: &str, path: &[&str]) -> Option<satz_core::pipeline::BodyKeys> {
        let block = self.registry.block_at(tf_type, path)?;
        Some(satz_core::pipeline::BodyKeys {
            blocks: block.block_types.keys().cloned().collect(),
            attributes: block.attributes.keys().cloned().collect(),
        })
    }

    fn attribute_type(&self, tf_type: &str, path: &[&str], key: &str) -> Option<satz_core::pipeline::AttrType> {
        let attr = self.registry.block_at(tf_type, path)?.attributes.get(key)?;
        crate::schema::attr_type(attr.type_.as_ref()?)
    }

    fn constraint_parameter(&self, constraint: &str, parameter: &str) -> Option<satz_core::pipeline::AttrType> {
        crate::schema::constraint_parameter(constraint, parameter)
    }
}
impl satz_core::algebra::TypeTable for EstateResolver<'_> {
    fn merge_class(&self, t: &str) -> satz_core::MergeClass {
        use satz_core::pipeline::TypeResolver as _;
        self.resolve(t).map(|r| r.class).unwrap_or(satz_core::MergeClass::Entity)
    }
    fn scope(&self, t: &str) -> satz_core::Scope {
        use satz_core::pipeline::TypeResolver as _;
        self.resolve(t).map(|r| r.scope).unwrap_or(satz_core::Scope::Node)
    }
}

/// Whether a transpile reports the estate's missing prerequisites as messages. A caller
/// that reports them as its own output — `whoami`'s live check of the prerequisites,
/// `update-prerequisites` — transpiles with `Quiet`, so the transpile neither says the same
/// thing twice nor refuses on the gap the caller is there to name or close.
///
/// A parameter of one transpile, never a process-wide flag: `satz mcp` transpiles for many
/// calls in one process, concurrently, and a flag one call set would silence every
/// other call's messages — at validation level `error`, their refusal too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrerequisiteFindings {
    Report,
    Quiet,
}

/// Whether a transpile prints its warnings and notes to stderr, where the CLI shows them.
/// `review-preset` transpiles `Silent`: the messages are its report, and printing them
/// beside it would say everything twice. A refusal reads the same either way.
///
/// A parameter of one transpile for the reason `PrerequisiteFindings` is: `satz mcp`
/// serves `satz_review_preset` beside every other call, concurrently, and a flag one
/// review set would stop every other transpile in the process from printing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FindingsOutput {
    Stderr,
    Silent,
}

/// A message's `file`, relative to the estate's own directory.
///
/// A pack names itself as the `use` line wrote it, which is already estate-relative; the
/// estate file reaches the transpile as the caller spelled it — a path relative to the
/// terminal's directory from the CLI, an absolute one from `satz mcp`. One message,
/// named two ways, is a message no `[[silence]]` row and no editor can match, so the
/// estate's directory decides the spelling for every reader. A path that is not under
/// it — a preset read from the library — is left as it is written.
pub(crate) fn estate_relative_file(mut f: crate::findings::Finding, dir: Option<&Path>) -> crate::findings::Finding {
    let (Some(file), Some(dir)) = (f.file.as_deref(), dir) else { return f };
    let (Ok(full), Ok(root)) = (std::fs::canonicalize(file), std::fs::canonicalize(dir)) else { return f };
    if let Ok(rel) = full.strip_prefix(&root) {
        f.file = Some(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"));
        // an `hcl` block is named by where it stands, so its subject is that same path:
        // one spelling whoever transpiles, or a `[[silence]]` row written from an agent's
        // JSON would not answer to the CLI's message
        if let (crate::findings::Kind::HclPassthrough, Some(file), Some(line)) = (f.kind, &f.file, f.line) {
            f.subject = Some(format!("{}:{}", file, line));
        }
    }
    f
}

/// `transpile --format json`: the transpile as the object `satz_transpile_check` and
/// `satz_transpile` return — one run, read by a person as the layout or by a program as
/// this. The transpile prints nothing: the messages are in the object, silenced ones
/// marked. A refused transpile is the same object with nothing written and its errors
/// among the messages, and the exit code says it refused.
fn transpile_as_json(
    input_path: &Path,
    input: &str,
    output: Option<&str>,
    check: bool,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
) -> Result<(), Box<dyn std::error::Error>> {
    let (summary, refused) = compile_summary(input_path, input, output, check, tool_config, runtime_config)?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    if refused {
        std::process::exit(1);
    }
    Ok(())
}

/// The transpile as data, and whether it refused. `Err` is a failure that is no verdict
/// on the estate — a schema directory that is not there.
fn compile_summary(
    input_path: &Path,
    input: &str,
    output: Option<&str>,
    check: bool,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
) -> Result<(crate::mcp::CompileSummary, bool), Box<dyn std::error::Error>> {
    let estate = input_path.display().to_string();
    let compiled = pipeline_b_compile(input_path, tool_config, runtime_config, PrerequisiteFindings::Report, FindingsOutput::Silent);
    match compiled {
        Ok(out) => {
            let written = if check { Vec::new() } else { write_hcl(&out, &hcl_target(output, runtime_config), Path::new(&runtime_config.interfaces_dir), input)? };
            let summary = crate::mcp::CompileSummary {
                estate,
                addresses: out.manifest.addresses().into_iter().collect(),
                written: written.iter().map(|p| p.display().to_string()).collect(),
                findings: out.findings,
            };
            Ok((summary, false))
        }
        Err(e) => match crate::findings::as_refusal(e.as_ref()) {
            Some(r) => {
                Ok((crate::mcp::CompileSummary { estate, addresses: Vec::new(), written: Vec::new(), findings: r.findings.clone() }, true))
            }
            None => Err(e),
        },
    }
}

/// Where `transpile` writes: `--output` relocates the transpiled HCL code, relative to hcl_dir.
fn hcl_target(output: Option<&str>, runtime_config: &ToolConfig) -> PathBuf {
    match output {
        Some(o) if Path::new(o).is_absolute() => PathBuf::from(o),
        Some(o) => PathBuf::from(&runtime_config.hcl_dir).join(o),
        None => PathBuf::from(&runtime_config.hcl_dir),
    }
}

/// What a `use` line reads: the path beside the estate, else under the first include dir
/// that holds it. Each `(from, to)` of `redirect` reads a path under `from` — absolute, as
/// `copy_interfaces::lexical` writes it — at the same place under `to`: `copy-interfaces`
/// checks the estate against the organization's folders before it copies them.
fn use_loader(input_path: &Path, runtime_config: &ToolConfig, redirect: &[(PathBuf, PathBuf)]) -> impl Fn(&str) -> Result<String, String> {
    let base_dir = input_path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let include_dirs = runtime_config.include_dirs.clone();
    let redirect = redirect.to_vec();
    let redirected = move |c: PathBuf| -> PathBuf {
        if redirect.is_empty() {
            return c;
        }
        let Ok(at) = crate::copy_interfaces::lexical(&c) else { return c };
        redirect.iter().find_map(|(from, to)| at.strip_prefix(from).ok().map(|rest| to.join(rest))).unwrap_or(c)
    };
    move |p: &str| -> Result<String, String> {
        let mut candidates = vec![base_dir.join(p)];
        candidates.extend(include_dirs.iter().map(|d| Path::new(d).join(p)));
        for c in candidates.into_iter().map(&redirected) {
            if c.exists() {
                return std::fs::read_to_string(&c).map_err(|e| e.to_string());
            }
        }
        Err(format!("use \"{}\": file not found", p))
    }
}

/// The estate workload packs are matched against: the params its own file binds and the
/// interface files it uses, loaded by the transpile's front end. An estate the front end
/// refuses is an error naming the place.
pub(crate) fn pack_estate(estate: &Path, runtime_config: &ToolConfig) -> Result<crate::workload_packs::Estate, String> {
    let registry = ResourceRegistry::load_all(&runtime_config.schema_dir).map_err(|e| e.to_string())?;
    let resolver = EstateResolver { registry: &registry };
    let src = fsx::read_to_string(estate).map_err(|e| format!("{}: {}", estate.display(), e))?;
    let loader = use_loader(estate, runtime_config, &[]);
    let fe = satz_core::pipeline::compile_estate_bound(&estate.to_string_lossy(), &src, &[], &runtime_config.inputs, &runtime_config.left_open, &resolver, &loader)
        .map_err(|e| format!("{}:{}: {} — the packs are matched against the interface folders this estate uses, and its transpile stops here", e.file, e.line, e.msg))?;
    let bound = satz_core::satz::parse(&src).map_err(|e| format!("{}:{}: {}", estate.display(), e.line, e.msg))?.params.into_iter().map(|(name, _, _)| name).collect();
    let uses = crate::preset_lines::scan(&src).uses.into_iter().filter(|l| !l.commented && l.blocks.is_empty()).map(|l| (l.written, l.named)).collect();
    Ok(crate::workload_packs::Estate { path: estate.to_path_buf(), bound, interfaces: fe.interface_files, uses })
}

/// `runtime` for a transpile that judges an edit, or compares two transpiles, on an estate
/// that may still be being answered: every unanswered question it reads is read as the
/// empty value rather than refused. What it judges is the edit; the questions are the
/// interview's, and the transpile that writes the HCL code refuses them.
pub(crate) fn leaving_questions_open(runtime: &ToolConfig) -> ToolConfig {
    let mut runtime = runtime.clone();
    runtime.left_open = satz_core::pipeline::LeftOpen::Every;
    runtime
}

/// The transpile every command runs: its messages reported in full, and printed.
fn pipeline_b_generate(
    input_path: &Path,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
) -> Result<PipelineBOut, Box<dyn std::error::Error>> {
    pipeline_b_compile(input_path, tool_config, runtime_config, PrerequisiteFindings::Report, FindingsOutput::Stderr)
}

fn pipeline_b_compile(
    input_path: &Path,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
    prerequisites: PrerequisiteFindings,
    output: FindingsOutput,
) -> Result<PipelineBOut, Box<dyn std::error::Error>> {
    pipeline_b_compile_using(input_path, &[], &[], tool_config, runtime_config, prerequisites, output)
}

/// `transpile --check` of `input_path` with the paths under each `from` of `redirect` read
/// under its `to` (`use_loader`): whether it transpiles, and its messages. `Err` is a failure
/// that is no verdict on the estate — a schema directory that is not there.
pub(crate) fn check_redirected(
    input_path: &Path,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
    redirect: Vec<(PathBuf, PathBuf)>,
) -> Result<(bool, Vec<crate::findings::Finding>), Box<dyn std::error::Error>> {
    match pipeline_b_compile_using(input_path, &[], &redirect, tool_config, runtime_config, PrerequisiteFindings::Report, FindingsOutput::Silent) {
        Ok(out) => Ok((true, out.findings)),
        Err(e) => match crate::findings::as_refusal(e.as_ref()) {
            Some(r) => Ok((false, r.findings.clone())),
            None => Err(e),
        },
    }
}

/// `pipeline_b_compile` with files the estate is read as if it `use`d them at its top
/// level — `check-request`'s request file, absolute paths.
fn pipeline_b_compile_using(
    input_path: &Path,
    extra_uses: &[&str],
    redirect: &[(PathBuf, PathBuf)],
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
    prerequisites: PrerequisiteFindings,
    output: FindingsOutput,
) -> Result<PipelineBOut, Box<dyn std::error::Error>> {
    let registry = ResourceRegistry::load_all(&runtime_config.schema_dir)?;

    let resolver = EstateResolver { registry: &registry };
    let src = fsx::read_to_string(input_path)?;
    let loader = use_loader(input_path, runtime_config, redirect);
    let graph = crate::pack_graph::shipped(Path::new(&runtime_config.presets_dir));
    let fe = match satz_core::pipeline::compile_estate_bound(&input_path.to_string_lossy(), &src, extra_uses, &runtime_config.inputs, &runtime_config.left_open, &resolver, &loader) {
        Ok(fe) => fe,
        // An `unknown param` is most often a pack whose provider is off: the pack graph
        // names it beside the parser's error, inside the typed error so the location
        // reaches every reader.
        // The parser's error is a message like any other — one row with its file and
        // line — so every reader gets a front-end refusal in the shape of any refusal.
        Err(e) => {
            let hinted = crate::preset_lines::hinted(
                e,
                &graph,
                &input_path.to_string_lossy(),
                &estate_as_typed(input_path, runtime_config),
                &src,
                &runtime_config.validation_level,
            );
            let mut refusal = crate::findings::CompileRefusal::front_end(hinted, &estate_as_typed(input_path, runtime_config));
            refusal.findings = refusal.findings.into_iter().map(|f| estate_relative_file(f, runtime_config.dir.as_deref())).collect();
            return Err(Box::new(refusal));
        }
    };
    let tail = compile_tail(
        &fe,
        &resolver,
        &registry,
        tool_config,
        &graph,
        &runtime_config.presets_dir,
        &runtime_config.validation_level,
        input_path,
        &estate_as_typed(input_path, runtime_config),
        &src,
    );
    // A caller that reports the prerequisites itself is the one check that DROPS its
    // messages: it is about to say the same thing in its own output. Everything else a
    // reader asked not to see is silenced below — kept, marked and counted.
    let mut findings: Vec<crate::findings::Finding> = tail
        .findings
        .into_iter()
        .filter(|f| !(f.kind == crate::findings::Kind::Prerequisites && prerequisites == PrerequisiteFindings::Quiet))
        .map(|f| estate_relative_file(f, runtime_config.dir.as_deref()))
        .collect();
    let silences = crate::silence::in_force(tool_config);
    silences.apply(&mut findings);
    crate::silence::refuse_run_silence_of_an_error(&silences, &findings)?;
    let verdict = match output {
        FindingsOutput::Stderr => crate::findings::render(&findings),
        FindingsOutput::Silent => crate::findings::refusal(&findings),
    };
    if verdict.is_err() {
        return Err(Box::new(crate::findings::CompileRefusal { findings }));
    }
    let out = tail.out.expect("no error message, so the emitter ran");
    let interface = tail.interface;
    let providers_tf = tail.providers_tf.expect("no error message, so the providers were written");
    let folded = tail.folded;
    let org_policies: Vec<(String, serde_yaml::Value)> = folded
        .slots
        .iter()
        .filter_map(|(addr, slot)| match slot {
            satz_core::algebra::Slot::Ok(e) if addr.tf_type == "google_org_policy_policy" => {
                match &e.body {
                    satz_core::algebra::Body::Attrs(v) => Some((addr.label.clone(), v.clone())),
                    // A grant-class body is impossible for this type; skip rather
                    // than invent a shape the caller would misread.
                    _ => None,
                }
            }
            _ => None,
        })
        .collect();
    // computed before the struct below takes ownership of `fe`'s fields, `env` included
    let (customer_id, org_id) = {
        let ctx = crate::emitter::EmitCtx::from_front_end(&fe);
        (ctx.customer_id.clone(), ctx.org_id.clone())
    };
    let descriptions = question_descriptions(&fe);
    Ok(PipelineBOut {
        workload: !fe.interface_files.is_empty(),
        actions: fe.actions,
        main_tf: append_hcl_passthrough(out.main_tf, &fe.hcl),
        interface_tf: out.interface_tf,
        names: out.names,
        manifest: out.manifest,
        providers_tf,
        variables_tf: crate::emitter::emit_variables(&fe.tfvars, &descriptions, &fe.inputs),
        tfvars: crate::emitter::emit_tfvars(&fe.tfvars, &fe.inputs).map_err(|e| format!("write: terraform.tfvars: {}", e))?,
        imports_tf: out.imports_tf,
        interface,
        exports: fe.exports,
        interfaces: fe.interfaces,
        requests: fe.requests,
        claims: fe.claims,
        org_policies,
        customer_id,
        // EmitCtx defaults it to the empty string when the estate declares no
        // customer_organization_id; the compliance plane wants None there so it
        // reports "no customer-organization-id" instead of querying organization "".
        org_id: Some(org_id).filter(|s| !s.is_empty()),
        findings,
        env: fe.env,
    })
}

/// Two of the conflicting files are a fragment and its own dry-run twin, if they are.
///
/// The fold reports one address defined twice and names the files; when those files are
/// `X.satz` and `X-dry-run.satz` the real fault is a decision, not a composition
/// accident, and the message says so.
fn dry_run_pair(files: &[String]) -> Option<(String, String)> {
    let stem = |f: &str| f.rsplit('/').next().unwrap_or(f).to_string();
    for f in files {
        let twin = stem(f);
        let Some(base) = twin.strip_suffix("-dry-run.satz") else { continue };
        let want = format!("{}.satz", base);
        if files.iter().any(|o| stem(o) == want) {
            return Some((want, twin));
        }
    }
    None
}

/// Everything the transpile checks after the front end, collected rather than
/// stopped at: the CLI renders it (`findings::render`), the language server maps
/// it to messages in the editor, MCP returns it. `estate_src` is the estate's text as the
/// caller has it — the editor's buffer or the file — for the checks that read the
/// estate's own lines to say where.
pub(crate) struct Tail {
    pub folded: satz_core::algebra::Folded,
    /// `None` when an error message stopped the transpile before or at the emitter.
    pub out: Option<crate::emitter::EmitOut>,
    pub providers_tf: Option<String>,
    /// The estate's interface, when it exports anything and every export is one satz can
    /// publish.
    pub interface: Option<crate::interface::Interface>,
    pub findings: Vec<crate::findings::Finding>,
}

/// `graph` is the pack graph of the estate's presets: the estate's pack lines are judged
/// against it by `crate::packs` — two excluded packs both on, a pack answered for and not
/// used, a line without its gate, a pack on while one it needs is off — and a graph that
/// is missing or unreadable is one message instead.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_tail(
    fe: &satz_core::pipeline::FrontEnd,
    resolver: &EstateResolver,
    registry: &ResourceRegistry,
    tool_config: &ToolConfig,
    graph: &crate::pack_graph::Shipped,
    // the library as this run resolved it: the catalogs `compliance_frameworks` is
    // judged against live here, not the possibly-relative path in the config file
    presets_dir: &str,
    level: &str,
    estate: &Path,
    // the same estate as a command takes it (`estate_as_typed`): what a message's `fix`
    // names, which is not the path the messages are located at
    estate_arg: &str,
    estate_src: &str,
) -> Tail {
    use crate::findings::{Finding, Kind, Severity};
    let mut f: Vec<Finding> = Vec::new();
    // The estate's pack lines against the pack graph (`crate::packs`). Two packs that
    // exclude one another are found before the fold, because the fold would refuse the
    // same thing as two disagreeing definitions of one address and name the files instead
    // of the decision; the rest are reported after the emitter.
    let label = estate.to_string_lossy().into_owned();
    let (exclusions, pack_findings) = match graph {
        crate::pack_graph::Shipped::Graph(g, dir) => crate::preset_lines::compile_findings(g, dir, &label, estate_arg, estate_src, level),
        _ => (Vec::new(), Vec::new()),
    };
    f.extend(exclusions);
    if !f.is_empty() {
        return Tail { folded: satz_core::pipeline::fold_fragments(resolver, &[]), out: None, providers_tf: None, interface: None, findings: f };
    }
    // After the dry-run check, which stops at any message; before the suppressions, the
    // conflicts and the emitter, so a transpile one of them stops still names a mode it
    // has no backend for.
    let mode_ok = deployment_mode_finding(&fe.env, estate, estate_src, &mut f);
    compliance_frameworks_finding(&fe.env, presets_dir, estate, estate_src, &mut f);
    let mut folded = satz_core::pipeline::fold_fragments(resolver, &fe.fragments);
    // Subtractive override channel: estate suppressions apply before conflict
    // reporting (suppressing a conflicted address resolves the conflict).
    if let Err(e) = satz_core::pipeline::apply_suppressions(&mut folded, &fe.suppressions) {
        f.push(Finding::new(Severity::Error, Kind::Suppression, e.msg).located(e.file, e.line as u32));
        return Tail { folded, out: None, providers_tf: None, interface: None, findings: f };
    }
    if conflict_findings(&folded, &mut f) {
        return Tail { folded, out: None, providers_tf: None, interface: None, findings: f };
    }
    // A `${interface.<export>}` inside an `hcl { }` block would reach Terraform as it
    // stands: the passthrough is appended after emission, and nothing in it is replaced.
    let stray: Vec<&satz_core::pipeline::HclPassthrough> = fe.hcl.iter().filter(|b| b.body.contains("${interface.") || b.body.contains("${{interface.")).collect();
    if !stray.is_empty() {
        for b in stray {
            f.push(
                Finding::new(
                    Severity::Error,
                    Kind::InterfaceUse,
                    "the `hcl` block writes `${interface.<export>}` — a value of an organization's estate is replaced in resource bodies only, and the block is written verbatim. Write what needs the value as a resource, where satz replaces it".to_string(),
                )
                .about(format!("{}:{}", b.file, b.line))
                .located(b.file.clone(), b.line as u32),
            );
        }
        return Tail { folded, out: None, providers_tf: None, interface: None, findings: f };
    }
    // A project reads the values of an organization's estate as `${{interface.<export>}}`: replaced
    // before the emitter, which then writes a literal or the lookup's data address — and,
    // beside each value, its rendering `local.interface.<export>` for the text.
    let mut read = match satz_core::pipeline::resolve_interface_references(&mut folded, &fe.interface_files) {
        Ok(r) => r,
        Err(errors) => {
            for e in errors {
                f.push(Finding::new(Severity::Error, Kind::InterfaceUse, e.msg).located(e.file, e.line as u32));
            }
            return Tail { folded, out: None, providers_tf: None, interface: None, findings: f };
        }
    };
    // the same values in the `terraform` and `providers` blocks, which the providers file reads
    let mut config = fe.config.clone();
    let config_rendering = match satz_core::pipeline::resolve_interface_in_config(&mut config, &fe.config_sites, &fe.interface_files, &fe.config_rendering) {
        Ok(r) => r,
        Err(errors) => {
            for e in errors {
                f.push(Finding::new(Severity::Error, Kind::InterfaceUse, e.msg).located(e.file, e.line as u32));
            }
            return Tail { folded, out: None, providers_tf: None, interface: None, findings: f };
        }
    };
    read.extend(config_rendering.read.iter().cloned());
    let locals = match satz_core::pipeline::interface_locals(&read, &fe.interface_files) {
        Ok(l) => l,
        Err(e) => {
            f.push(Finding::new(Severity::Error, Kind::InterfaceUse, e.msg).located(e.file, e.line as u32));
            return Tail { folded, out: None, providers_tf: None, interface: None, findings: f };
        }
    };
    let mut ctx = crate::emitter::EmitCtx::from_front_end(fe);
    ctx.registry = Some(registry);
    let mut out = match crate::emitter::emit(&folded, &ctx) {
        Ok(o) => o,
        Err(e) => {
            f.push(Finding::new(Severity::Error, Kind::Emit, format!("write: {}", e)));
            return Tail { folded, out: None, providers_tf: None, interface: None, findings: f };
        }
    };
    if let Some(e) = named_import_ids(fe, &out.manifest, tool_config, presets_dir, estate) {
        f.push(e);
        return Tail { folded, out: None, providers_tf: None, interface: None, findings: f };
    }
    // `private <type>.<label>`: the resource joins the ones the interface publishes nothing of
    for x in &fe.privates {
        if out.manifest.resources.contains_key(&x.address) {
            out.manifest.private.insert(x.address.clone());
        } else {
            f.push(
                Finding::new(
                    Severity::Error,
                    Kind::Export,
                    format!("private {}: the estate writes no such resource — a stale or mistyped address keeps nothing out", x.address),
                )
                .about(x.address.clone())
                .located(x.file.clone(), x.line as u32),
            );
        }
    }
    if !fe.interface_files.is_empty() {
        out.interface_tf = match crate::emitter::interface_tf(&locals, &fe.interface_files) {
            Ok(text) => text,
            Err(e) => {
                f.push(Finding::new(Severity::Error, Kind::Emit, format!("write: {}", e)));
                return Tail { folded, out: None, providers_tf: None, interface: None, findings: f };
            }
        };
        out.names = locals
            .values
            .iter()
            .filter_map(|(name, v)| match v {
                serde_yaml::Value::String(s) if !s.contains("${") => Some((name, s)),
                _ => None,
            })
            .flat_map(|(name, s)| {
                [satz_core::pipeline::INTERFACE_LOCAL, satz_core::pipeline::INTERFACE_STATIC_LOCAL].map(|root| (format!("{}.{}", root, name), s.clone()))
            })
            .collect();
        f.extend(crate::consumer::check_project(&out.manifest, &fe.interface_files));
    }
    written_reference_findings(&folded, &out.manifest, &mut f);
    workload_folder_findings(fe, &out.manifest, estate, estate_src, &mut f);
    let (provider_sources, provider_versions) = provider_maps(tool_config);
    let interface = interface_of(fe, &out.manifest, &provider_sources, &provider_versions, &mut f);
    missing_required_findings(&out.missing_required, level, &mut f);
    unscoped_findings(&out.unscoped, &mut f);
    wrong_shape_findings(&out.wrong_shapes, &fe.env, level, &mut f);
    alert_filter_findings(&out.unrestricted_alert_filters, &mut f);
    // a mode with no backend is already the message at its line; the providers are not
    // written without one. The prerequisite check reads the text built from the judged
    // values: it names the project each provider bills its calls to. The file on disk is
    // the rendering — a value of an organization's estate as `local.interface.<export>` — where the
    // estate read one.
    let (providers_judged, providers_written) = if !mode_ok {
        (None, None)
    } else {
        let judged = match crate::emitter::emit_providers(&config, &folded, &fe.env, &provider_sources, &provider_versions, None) {
            Ok(t) => Some(t),
            Err(e) => {
                f.push(Finding::new(Severity::Error, Kind::Providers, format!("emit_providers: {}", e)));
                None
            }
        };
        let written = if judged.is_some() && (config_rendering.providers.is_some() || crate::emitter::has_rendering(&folded)) {
            let view = config_rendering.providers.as_ref().and_then(|v| v.as_mapping());
            match crate::emitter::emit_providers(&config, &folded, &fe.env, &provider_sources, &provider_versions, Some(view)) {
                Ok(t) => Some(t),
                Err(e) => {
                    f.push(Finding::new(Severity::Error, Kind::Providers, format!("emit_providers: {}", e)));
                    None
                }
            }
        } else {
            judged.clone()
        };
        (judged, written)
    };
    let providers_tf = providers_written;
    let workload = !fe.interface_files.is_empty();
    prerequisite_findings(&out.manifest, providers_judged.as_deref(), &out.names, &fe.env, workload, estate, estate_arg, estate_src, level, &mut f);
    f.extend(pack_findings);
    f.extend(crate::notices::compile_findings(&fe.notices, &fe.env, estate, estate_arg, estate_src, crate::notices::Doing::Reading));
    match graph {
        crate::pack_graph::Shipped::Graph(..) => {}
        crate::pack_graph::Shipped::Missing(_) if crate::findings::at_level(level).is_none() => {}
        // a workload estate — one that reads an interface folder, which `satz presets` reports
        // as working in a delegated resource — uses no preset, and has no pack line to check
        crate::pack_graph::Shipped::Missing(_) if !fe.interface_files.is_empty() => {}
        crate::pack_graph::Shipped::Missing(path) => f.push(Finding::new(
            Severity::Info,
            Kind::UnadoptedPack,
            format!("{} is not here, so no pack line is checked against its answer", path.display()),
        ).fix("satz get-presets")),
        crate::pack_graph::Shipped::Unreadable(why) => {
            f.push(Finding::new(Severity::Warning, Kind::UnadoptedPack, format!("{} — no pack line is checked against its answer", why)))
        }
    }
    action_findings(&fe.actions, &mut f);
    hcl_findings(&fe.hcl, &mut f);
    Tail { folded, out: Some(out), providers_tf, interface, findings: f }
}

/// The estate's interface (`crate::interface`), or `None` when it exports nothing. An
/// export satz cannot publish is an error at its declaration, and the interface is then
/// not written at all: a module missing one output is a consumer's plan failing later.
fn interface_of(
    fe: &satz_core::pipeline::FrontEnd,
    manifest: &crate::manifest::Manifest,
    provider_sources: &HashMap<String, String>,
    provider_versions: &HashMap<String, String>,
    f: &mut Vec<crate::findings::Finding>,
) -> Option<crate::interface::Interface> {
    use crate::findings::{Finding, Kind, Severity};
    if fe.exports.is_empty() {
        return None;
    }
    let group = "exports this estate cannot publish";
    let Some(source) = provider_sources.get("google") else {
        let x = &fe.exports[0];
        f.push(
            Finding::new(Severity::Error, Kind::Export, "the interface module needs the `google` provider, and the configuration names none in `google_providers`")
                .in_group(group)
                .located(x.file.clone(), x.line as u32),
        );
        return None;
    };
    let estate = fe.estate.clone().unwrap_or_default();
    let mut exports = fe.exports.clone();
    if let Err(errors) = satz_core::pipeline::resolve_interface_in_exports(&mut exports, &fe.interface_files) {
        for e in errors {
            f.push(Finding::new(Severity::Error, Kind::Export, e.msg).in_group(group).located(e.file, e.line as u32));
        }
        return None;
    }
    match crate::interface::build(&estate, &exports, &fe.interfaces, manifest, source, provider_versions.get("google").map(String::as_str)) {
        Ok(i) => Some(i),
        Err(refusals) => {
            for r in refusals {
                let what = match &r.interface {
                    Some(i) => format!("interface \"{}\": export \"{}\"", i, r.name),
                    None => format!("export \"{}\"", r.name),
                };
                f.push(
                    Finding::new(Severity::Error, Kind::Export, format!("{}: {}", what, r.msg))
                        .about(r.name.clone())
                        .in_group(group)
                        .located(r.file, r.line as u32),
                );
            }
            None
        }
    }
}

/// A `deployment_mode` the emitter has no backend for is an error at the line the
/// estate binds it on — at no line when a pack binds it. `false` when it is one.
fn deployment_mode_finding(
    env: &satz_core::pipeline::Env,
    estate: &Path,
    estate_src: &str,
    f: &mut Vec<crate::findings::Finding>,
) -> bool {
    use crate::findings::{Finding, Kind, Severity};
    match crate::emitter::deployment_mode(env) {
        Ok(_) => true,
        Err(e) => {
            f.push(
                Finding::new(Severity::Error, Kind::DeploymentMode, e)
                    .maybe_at(estate.to_string_lossy().into_owned(), crate::findings::param_line(estate_src, "deployment_mode")),
            );
            false
        }
    }
}

/// `workload_folder_name` against the section that publishes `workload_folder`
/// (`template::workload_folder_section`). An organization's estate has a workload folder;
/// an estate that neither binds the name nor publishes the folder has the question open,
/// which the gate before bootstrap and apply names. Every other disagreement is an error
/// at the line to edit:
///
/// - the name bound empty, or empty with the export published: the name is required;
/// - a name, and no `export "workload_folder"`: the folder is neither declared nor published;
/// - a name, and an export of the organization: the export says the organization;
/// - the folder's export reading a `google_folder` whose `display_name` is not the name.
fn workload_folder_findings(
    fe: &satz_core::pipeline::FrontEnd,
    manifest: &crate::manifest::Manifest,
    estate: &Path,
    estate_src: &str,
    f: &mut Vec<crate::findings::Finding>,
) {
    use crate::findings::{Finding, Kind, Severity};
    const NAME: &str = crate::template::WORKLOAD_FOLDER_NAME;
    let label = estate.to_string_lossy().into_owned();
    let name = fe.env.get(NAME).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let name_line = crate::findings::param_line(estate_src, NAME);
    let export = fe.exports.iter().find(|x| x.interface.is_none() && x.name == "workload_folder");
    // the folder the export reads, when it reads one: `${{google_folder.<label>.name}}`
    let reads = export.and_then(|x| x.value.as_str()).and_then(|v| {
        let rest = v.split("google_folder.").nth(1)?;
        rest.split('.').next().map(str::to_string)
    });
    let err = |msg: String| Finding::new(Severity::Error, Kind::WorkloadFolder, msg).about(NAME);
    let at_name = |line: Option<u32>| match line {
        Some(l) => format!(" (line {})", l),
        None => String::new(),
    };
    let folder_lines = "`google_folder { workload_folder { display_name = workload_folder_name } }` and `export \"workload_folder\" = \"${{google_folder.workload_folder.name}}\"`";
    let required = |line: Option<u32>| err(crate::template::WORKLOAD_FOLDER_REQUIRED.to_string()).maybe_at(label.clone(), line);
    match (name.is_empty(), export, reads) {
        // unbound and unpublished: the question is open, and the gate before bootstrap and
        // apply names it
        (true, None, _) if name_line.is_none() => {}
        (true, None, _) => f.push(required(name_line)),
        (true, Some(x), _) => f.push(match name_line {
            Some(_) => required(name_line),
            None => required(None).located(x.file.clone(), x.line as u32),
        }),
        (false, None, _) => f.push(
            err(format!(
                "`{} = \"{}\"`, and the estate publishes no `workload_folder`: the folder is neither declared nor exported. Add {}",
                NAME, name, folder_lines
            ))
            .maybe_at(label.clone(), name_line),
        ),
        (false, Some(x), None) => f.push(
            err(format!(
                "`{} = \"{}\"`{}, but `export \"workload_folder\"` ({}:{}) publishes the organization; an organization's estate has a workload folder. Replace the export with {}: the delegated resources that stood directly under the organization move into the folder in place",
                NAME, name, at_name(name_line), x.file, x.line, folder_lines
            ))
            .located(x.file.clone(), x.line as u32),
        ),
        (false, Some(x), Some(read)) => {
            let shown = manifest
                .of_type("google_folder")
                .find(|r| r.label == read)
                .and_then(|r| r.attrs.get("display_name").cloned());
            // a folder the estate does not declare is the export check's message
            if let Some(shown) = shown.filter(|d| d.as_str() != name) {
                f.push(
                    err(format!(
                        "`export \"workload_folder\"` ({}:{}) reads `google_folder.{}`, whose display_name is \"{}\", not `{}` (\"{}\"). Declare the folder with `display_name = {}`",
                        x.file, x.line, read, shown, NAME, name, NAME
                    ))
                    .located(x.file.clone(), x.line as u32),
                );
            }
        }
    }
}

/// `compliance_frameworks` against the catalogs the library actually holds.
///
/// The frameworks an estate is HELD TO are what `report-compliance` reports with no
/// argument, what `satz prowler` scans for and what an audit pack reads. A value that
/// names no catalog is refused here, at the transpile every one of those commands runs
/// first, rather than at the point a report is written: a typo found in the report is a
/// framework that was silently out of scope until an audit.
fn compliance_frameworks_finding(
    env: &satz_core::pipeline::Env,
    presets_dir: &str,
    estate: &Path,
    estate_src: &str,
    f: &mut Vec<crate::findings::Finding>,
) {
    use crate::findings::{Finding, Kind, Severity};
    if let Err(e) = crate::frameworks::resolve(env, presets_dir) {
        f.push(
            Finding::new(Severity::Error, Kind::ComplianceFramework, e)
                .about(crate::frameworks::PARAM)
                .maybe_at(estate.to_string_lossy().into_owned(), crate::findings::param_line(estate_src, crate::frameworks::PARAM)),
        );
    }
}

/// The fold's conflicts, one message per site so an editor marks every file involved;
/// a fragment and its dry-run twin get the decision named beside the files.
fn conflict_findings(folded: &satz_core::algebra::Folded, f: &mut Vec<crate::findings::Finding>) -> bool {
    use crate::findings::{Finding, Kind, Severity};
    let conflicts = folded.conflicts();
    if conflicts.is_empty() {
        return false;
    }
    let mut files: Vec<String> = Vec::new();
    for c in &conflicts {
        let message = c.message();
        for candidate in &c.candidates {
            for sp in &candidate.provenance {
                files.push(sp.file.clone());
                f.push(
                    Finding::new(
                        Severity::Error,
                        Kind::Conflict,
                        message.clone(),
                    )
                    .in_group("composition conflicts")
                    .located(sp.file.clone(), sp.line),
                );
            }
        }
    }
    if let Some(pair) = dry_run_pair(&files) {
        f.push(
            Finding::new(
                Severity::Error,
                Kind::Conflict,
                format!(
                    "`{}` is the dry-run twin of `{}` and declares the same policies with \
                     `dry_run_spec`. A dry run REPLACES enforcement while it measures — use one or the other, \
                     never both.",
                    pair.1, pair.0
                ),
            )
            .in_group("composition conflicts"),
        );
    }
    true
}

/// A `"${{…}}"` reference to an address this estate does not write — at the line that
/// writes it.
fn written_reference_findings(
    folded: &satz_core::algebra::Folded,
    manifest: &crate::manifest::Manifest,
    f: &mut Vec<crate::findings::Finding>,
) {
    use crate::findings::{Finding, Kind, Severity};
    let emitted = manifest.addresses();
    for r in satz_core::pipeline::written_references(folded).into_iter().filter(|r| !emitted.contains(&r.address)) {
        let (tf_type, _) = r.address.split_once('.').unwrap_or((r.address.as_str(), ""));
        let mut same: Vec<&str> = emitted
            .iter()
            .filter_map(|a| a.strip_prefix(tf_type).and_then(|rest| rest.strip_prefix('.')))
            .collect();
        same.sort();
        let hint = if same.is_empty() {
            format!("no `{}` is written here at all", tf_type)
        } else {
            format!("written `{}` labels: {}", tf_type, same.join(", "))
        };
        f.push(
            Finding::new(
                Severity::Error,
                Kind::WrittenReference,
                format!("{} writes `${{{}}}`\n  {}", r.site, r.traversal, hint),
            )
            .in_group("references to resources this estate does not write")
            .located(r.file, r.line),
        );
    }
}

/// An written resource missing what its schema requires — at the declaring block,
/// at the validation level: `warn` says so, `error` refuses, `none` skips.
fn missing_required_findings(missing: &[crate::emitter::MissingRequired], level: &str, f: &mut Vec<crate::findings::Finding>) {
    use crate::findings::{Finding, Kind, Severity};
    let Some(sev) = crate::findings::at_level(level) else { return };
    for m in missing {
        let text = format!("{}: the provider requires {}", m.address, m.missing.join(", "));
        let mut finding = if sev == Severity::Error {
            Finding::new(sev, Kind::MissingRequired, text).in_group("required arguments missing")
        } else {
            Finding::new(sev, Kind::MissingRequired, format!("{} — `tofu plan` refuses it (validation_level = \"error\" refuses it here)", text))
        };
        if let Some((fl, l)) = &m.origin {
            finding = finding.located(fl.clone(), *l);
        }
        f.push(finding);
    }
}

/// A resource whose type takes a project or a folder, declared outside one and setting
/// none — a warning at the declaring block, whatever the validation level: a
/// project-scoped resource goes to the project the provider block names, which is a
/// valid plan when that is where it belongs.
fn unscoped_findings(unscoped: &[crate::emitter::Unscoped], f: &mut Vec<crate::findings::Finding>) {
    use crate::findings::{Finding, Kind, Severity};
    for u in unscoped {
        let text = match u.scope {
            "project" => format!(
                "{}: declared outside a project and sets no `project` — it goes to the project the provider block names",
                u.address
            ),
            scope => format!("{}: declared outside a {} and sets no `{}`", u.address, scope, scope),
        };
        let mut finding = Finding::new(Severity::Warning, Kind::MissingScope, text);
        if let Some((fl, l)) = &u.origin {
            finding = finding.located(fl.clone(), *l);
        }
        f.push(finding);
    }
}

/// An alert condition Monitoring refuses at apply: an error at every validation level,
/// because the plan passes it and the apply fails on it, after the metrics it reads are
/// created. The message names the policy, the condition and the metric, and the edit.
fn alert_filter_findings(unrestricted: &[crate::emitter::UnrestrictedAlertFilter], f: &mut Vec<crate::findings::Finding>) {
    use crate::findings::{Finding, Kind, Severity};
    for u in unrestricted {
        let text = format!(
            "{}: the filter of condition {} names the log-based metric `{}` and no `resource.type` — Monitoring refuses it at apply (Error 400); \
             end the filter in ` AND resource.type=\\\"<type>\\\"`, the monitored resource type of the metric's log entries, or `global` where Monitoring knows none",
            u.address, u.condition, u.metric
        );
        let mut finding = Finding::new(Severity::Error, Kind::AlertFilter, text).about(u.address.clone()).in_group("alert filters Monitoring refuses");
        if let Some((fl, l)) = &u.origin {
            finding = finding.located(fl.clone(), *l);
        }
        f.push(finding);
    }
}

/// An written attribute whose value the provider refuses by its shape — at the declaring
/// block, at the validation level like a missing argument. The message names the param
/// where the declaring file binds the attribute to a bare one: the operator edits the
/// param in the estate, and the HCL line `tofu apply` would name is generated.
fn wrong_shape_findings(
    wrong: &[crate::emitter::WrongShape],
    env: &satz_core::pipeline::Env,
    level: &str,
    f: &mut Vec<crate::findings::Finding>,
) {
    use crate::findings::{Finding, Kind, Severity};
    let Some(sev) = crate::findings::at_level(level) else { return };
    for w in wrong {
        let leaf = w.attribute.rsplit('.').next().unwrap_or(&w.attribute);
        let param = w.origin.as_ref().and_then(|(file, line)| bound_param(file, *line, leaf)).filter(|p| env.contains_key(p));
        let via = match &param {
            Some(p) => format!(" — it comes from the param `{}`, which the estate binds as a {}", p, w.got),
            None => String::new(),
        };
        let text = format!("{}: `{}` is a {}, and the provider wants {}{}", w.address, w.attribute, w.got, w.expected, via);
        let mut finding = if sev == Severity::Error {
            Finding::new(sev, Kind::AttributeShape, text).in_group("attribute values the provider refuses")
        } else {
            Finding::new(sev, Kind::AttributeShape, format!("{} — `tofu plan` refuses it (validation_level = \"error\" refuses it here)", text))
        };
        if let Some((fl, l)) = &w.origin {
            finding = finding.located(fl.clone(), *l);
        }
        f.push(finding);
    }
}

/// The param a declaring block binds `attribute` to, when it is a bare one
/// (`notification_emails = access_approval_notification_emails`): the first such line
/// after the block's start. `None` when the file cannot be read or the value is anything
/// else.
fn bound_param(file: &str, line: u32, attribute: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    text.lines().skip(line.saturating_sub(1) as usize).take(200).find_map(|l| {
        let (key, value) = l.split_once('=')?;
        if key.trim() != attribute {
            return None;
        }
        let v = value.trim();
        (!v.is_empty() && v.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            && v.chars().next().is_some_and(|c| c.is_ascii_lowercase()))
        .then(|| v.to_string())
    })
}

/// What the estate's resource types oblige it to declare and does not: the roles
/// its estate account is missing, and the APIs no `google_project_service`
/// enables. Both at the validation level — `warn` names them and the command that
/// writes them, `error` refuses, `none` skips. A type the table does not know is a
/// note, never an error: satz cannot say what it needs. The role line is the
/// estate's `svc_iac_account` param, the nearest thing the grant has to a site.
///
/// The API half judges each API on the project the resource's provider bills its
/// calls to, read from the written `providers.tf`: a resource inside a
/// `google_project` node on that project, every other one on the default
/// provider's `billing_project`. The role half is judged on the estate
/// account. What either half cannot judge — a provider that names no billing
/// project, an unbound service account — is a note naming what is missing: a
/// check that says nothing reads as a check that passed.
///
/// A workload estate — one that uses an interface file — gets no role half: its account's
/// roles are granted by the organization's estate, through the delegation pack that created
/// what the workload builds in, and a missing one is Google's refusal at the apply. Its API
/// half judges its own projects; the project its calls are billed to, the delegation's
/// infrastructure project, is the organization's estate's to declare (ADR 0101).
#[allow(clippy::too_many_arguments)]
fn prerequisite_findings(
    manifest: &crate::manifest::Manifest,
    providers_tf: Option<&str>,
    names: &crate::prerequisites::Names,
    env: &satz_core::pipeline::Env,
    workload: bool,
    estate: &Path,
    estate_arg: &str,
    estate_src: &str,
    level: &str,
    f: &mut Vec<crate::findings::Finding>,
) {
    use crate::findings::{Finding, Kind, Severity};
    let Some(sev) = crate::findings::at_level(level) else { return };
    let get = |k: &str| env.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string);
    let update = "satz update-prerequisites <estate>";
    match providers_tf.map(|t| crate::prerequisites::Billing::parse(t, names)) {
        // the message that stopped the emission is already there
        None => f.push(Finding::new(
            Severity::Info,
            Kind::Prerequisites,
            "the APIs this estate's resources need were not checked: `providers.tf` was not written, \
             and it is what names the project each provider bills its calls to",
        )),
        Some(Err(e)) => f.push(Finding::new(Severity::Error, Kind::Prerequisites, e)),
        Some(Ok(billing)) => api_findings(manifest, &billing, workload, sev, update, estate_arg, f),
    }
    if !workload {
        prerequisite_role_findings(manifest, get, estate, estate_arg, estate_src, sev, update, f);
    }
}

/// The API half of [`prerequisite_findings`]. A workload estate's APIs on the project its
/// calls are billed to are not judged: that project is the delegation's infrastructure
/// project, which the organization's estate declares.
fn api_findings(
    manifest: &crate::manifest::Manifest,
    billing: &crate::prerequisites::Billing,
    workload: bool,
    sev: crate::findings::Severity,
    update: &str,
    estate_arg: &str,
    f: &mut Vec<crate::findings::Finding>,
) {
    use crate::findings::{Finding, Kind, Severity};
    let check = crate::prerequisites::apis(manifest, billing);
    let missing: Vec<_> = check.missing().into_iter().filter(|a| !(workload && Some(a.project.as_str()) == billing.default_project())).collect();
    if !missing.is_empty() {
        f.push(
            Finding::new(
                sev,
                Kind::Prerequisites,
                format!(
                    "{} API(s) this estate's resources need are not enabled on the project their calls \
                     are billed to, and each is a `project_service` entry on that project: a resource \
                     inside a `google_project` node is billed to that project, every other resource to \
                     {}:\n  {}",
                    missing.len(),
                    billing
                        .default_project()
                        .map(|p| format!("{} (the default provider's `billing_project`)", p))
                        .unwrap_or_else(|| "the default provider's `billing_project`".to_string()),
                    missing
                        .iter()
                        .map(|a| format!("{} on {} — needed by {}", a.api, a.project, a.reason.join(", ")))
                        .collect::<Vec<_>>()
                        .join("\n  ")
                ),
            )
            .fix_in(update, estate_arg),
        );
    }
    for u in &check.unbilled {
        f.push(Finding::new(
            Severity::Info,
            Kind::Prerequisites,
            format!(
                "the APIs this estate's resources need were not checked for the ones `{}` serves ({}): \
                 {}, so there is no project their calls are billed to to judge them on. The default \
                 `google` provider bills to `infra_project_name`; bind it in `params {{ }}` and \
                 declare the provider in `providers {{ }}` to have them checked.",
                u.provider,
                u.reason.join(", "),
                if u.configured {
                    "that provider names no `billing_project`"
                } else {
                    "`providers.tf` configures no such provider"
                }
            ),
        ));
    }
}

/// The role half of [`prerequisite_findings`]: what the estate account is
/// missing for the types the estate writes. It is judged on that account, so an
/// estate that binds neither param it is derived from gets a note naming them
/// instead of no output.
#[allow(clippy::too_many_arguments)]
fn prerequisite_role_findings(
    manifest: &crate::manifest::Manifest,
    get: impl Fn(&str) -> Option<String> + Copy,
    estate: &Path,
    estate_arg: &str,
    estate_src: &str,
    sev: crate::findings::Severity,
    update: &str,
    f: &mut Vec<crate::findings::Finding>,
) {
    use crate::findings::{Finding, Kind, Severity};
    let Some(sa) = crate::prerequisites::service_account_of(get) else {
        let unbound: Vec<String> = ["svc_iac_account", "infra_project_name"]
            .into_iter()
            .filter(|k| get(k).is_none())
            .map(|k| format!("`{}`", k))
            .collect();
        f.push(Finding::new(
            Severity::Info,
            Kind::Prerequisites,
            format!(
                "the roles this estate's resource types need were not checked: they are judged on \
                 the estate account `{{svc_iac_account}}@{{infra_project_name}}.iam.gserviceaccount.com`, \
                 and the estate binds no {}. Bind {} in `params {{ }}` to have them checked.",
                unbound.join(" or "),
                if unbound.len() == 1 { "it" } else { "them" }
            ),
        ));
        return;
    };
    let (needs, unknown) = crate::prerequisites::needs(manifest);
    let granted = crate::prerequisites::granted(manifest, &sa);
    let missing = crate::prerequisites::missing(&needs, &granted);
    if !missing.is_empty() {
        f.push(
            Finding::new(
                sev,
                Kind::Prerequisites,
                format!(
                    "the estate account {} lacks roles this estate's resource types need:\n  {}",
                    sa,
                    crate::prerequisites::describe(&crate::prerequisites::plan(&missing, &granted)).join("\n  ")
                ),
            )
            .fix_in(update, estate_arg)
            .maybe_at(estate.to_string_lossy().into_owned(), crate::findings::param_line(estate_src, "svc_iac_account")),
        );
    }
    if !granted.owner() && !unknown.is_empty() {
        f.push(Finding::new(
            Severity::Info,
            Kind::Prerequisites,
            format!(
                "no role is known for {} — grant the one it needs to the estate account in the estate",
                unknown.into_iter().collect::<Vec<_>>().join(", ")
            ),
        ));
    }
}

/// Every declared action, at its line: `satz run-actions` will execute it, and the
/// difference between "my estate declares this" and "a pack I downloaded declares
/// this" is the whole of the trust story. A `reason` does not downgrade this to a
/// note — HCL is only applied, an action executes.
fn action_findings(actions: &[satz_core::pipeline::ResolvedAction], f: &mut Vec<crate::findings::Finding>) {
    use crate::findings::{Finding, Kind, Severity};
    for a in actions {
        f.push(
            Finding::new(
                Severity::Warning,
                Kind::Action,
                format!(
                    "`satz run-actions` will execute {}{}\n  reason: {}",
                    a.run,
                    if a.from_pack { " — a pack declares it" } else { "" },
                    a.reason
                ),
            )
            .about(a.name.clone())
            .located(a.file.clone(), a.line as u32),
        );
    }
    if actions.iter().any(|a| a.from_pack) {
        f.push(Finding::new(
            Severity::Info,
            Kind::Action,
            "--no-pack-actions ignores pack-declared actions, --no-actions disables all execution, \
             `satz silence add action --reason \"…\"` leaves these messages out of the output.",
        ));
    }
}

/// Every raw `hcl { … }` block, at its line: written verbatim, opaque to the
/// compliance plane — a warning until `hcl trust` says it was reviewed, a note after.
fn hcl_findings(blocks: &[satz_core::pipeline::HclPassthrough], f: &mut Vec<crate::findings::Finding>) {
    use crate::findings::{Finding, Kind, Severity};
    for b in blocks {
        let lines = dedent_hcl(&b.body).lines().count();
        let finding = match &b.trust {
            Some(reason) => Finding::new(
                Severity::Info,
                Kind::HclPassthrough,
                format!("raw HCL passthrough ({} lines) — trusted: {}", lines, reason),
            ),
            None => Finding::new(
                Severity::Warning,
                Kind::HclPassthrough,
                format!(
                    "raw HCL passthrough ({} lines) written verbatim — opaque to the compliance plane; no claim can cover it. Add `hcl trust \"<reason>\" {{ … }}` once reviewed.",
                    lines
                ),
            ),
        };
        // one block, named by where it stands: two blocks in one file are two messages
        // and two silences, and moving one is a new block to review
        f.push(finding.about(format!("{}:{}", b.file, b.line)).located(b.file.clone(), b.line as u32));
    }
}

/// `migrate --mode cloud`: give the estate account Groups Admin when the
/// regenerated HCL code manages Cloud Identity groups. Never fails the migration: the state
/// move is independent of it, and every outcome is printed with what to do.
async fn assign_groups_admin(estate: &Path, runtime_config: &ToolConfig) {
    let main_tf = Path::new(&runtime_config.hcl_dir).join("main.tf");
    let manages_groups = std::fs::read_to_string(&main_tf).is_ok_and(|t| {
        t.contains("resource \"google_cloud_identity_group\"") || t.contains("resource \"google_cloud_identity_group_membership\"")
    });
    if !manages_groups {
        return;
    }
    let params = match estate_param_strings(estate, runtime_config) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("⚠️  Groups Admin not checked: {}", e);
            return;
        }
    };
    let get = |k: &str| params.get(k).filter(|v| !v.is_empty()).cloned();
    let Some(sa) = crate::prerequisites::service_account_of(get) else {
        eprintln!("⚠️  Groups Admin not checked: the estate names no estate account (svc_iac_account, infra_project_name)");
        return;
    };
    let customer = get("customer_id");
    println!("Checking Groups Admin for {} (the groups are its to manage from here)...", sa);
    match crate::gcp::workspace::groups_admin(customer.as_deref(), &sa, true).await {
        crate::gcp::workspace::GroupsAdmin::Held => println!("Groups Admin: {} holds it", sa),
        crate::gcp::workspace::GroupsAdmin::Assigned => println!("Groups Admin: assigned to {}", sa),
        crate::gcp::workspace::GroupsAdmin::NotDone(why) => {
            eprintln!("⚠️  Groups Admin not assigned — until it is, an apply that touches a group is refused:\n  {}", why)
        }
    }
}

/// What `whoami <estate>` tests live: the estate's needs, and its organization,
/// infrastructure project and billing account to test them on.
pub(crate) fn iac_probe(
    path: &Path,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
) -> Result<crate::prerequisites::Probe, Box<dyn std::error::Error>> {
    // whoami reports the permissions live; the transpile's own note would repeat them
    let out = pipeline_b_compile(path, tool_config, runtime_config, PrerequisiteFindings::Quiet, FindingsOutput::Stderr)?;
    let params = estate_param_strings(path, runtime_config)?;
    let get = |k: &str| params.get(k).filter(|v| !v.is_empty()).cloned();
    // A workload's account holds its roles on what its delegation pack created, whose ids
    // exist only once the plan has looked them up, and none at the organization: the live
    // test covers the billing account, and the rest is listed, not tested.
    let (needs, skipped) = if out.workload {
        (
            crate::prerequisites::needs_of(&out.manifest, false)
                .0
                .into_iter()
                .filter(|n| matches!(n.scope, crate::prerequisites::Scope::BillingAccount | crate::prerequisites::Scope::Workspace))
                .collect(),
            vec!["the permissions on folders and projects: a workload estate's account holds them on what the organization's estate created for it — `satz update-prerequisites --report-only` lists the roles its resource types need".to_string()],
        )
    } else {
        (crate::prerequisites::needs(&out.manifest).0, Vec::new())
    };
    Ok(crate::prerequisites::Probe {
        needs,
        skipped,
        scope_root: get("customer_organization_id").map(|o| crate::org_policy::normalize_parent(&o)),
        project: get("infra_project_name").map(|p| format!("projects/{}", p)),
        billing_account: get("billing_account_infra"),
        service_account: crate::prerequisites::service_account_of(get),
        customer: get("customer_id"),
    })
}

/// An estate may not be applied while a resource type it writes is served by an API
/// nothing enables: the apply runs until it reaches that resource and fails there,
/// leaving half an estate. The same two-speed rule as the unanswered-question gate —
/// `apply` and `bootstrap` refuse, `plan` and `--dry-run` warn.
fn require_apis_declared(report: &PrerequisitesReport, action: &str) -> Result<(), String> {
    if report.missing_apis.is_empty() {
        return Ok(());
    }
    let list = |apis: &[crate::prerequisites::ApiNeed]| apis.iter().map(|a| format!("{} on {}", a.api, a.project)).collect::<Vec<_>>().join(", ");
    Err(format!(
        "{} refused: {} API(s) this estate's resources need are not enabled on the project their calls are billed to — {}. \
         `satz update-prerequisites {}` writes them into the estate.",
        action,
        report.missing_apis.len(),
        list(&report.missing_apis),
        Path::new(&report.estate).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()
    ))
}

/// What `update-prerequisites <estate>` reports: both halves of what the estate's
/// own resource types oblige it to declare.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct PrerequisitesReport {
    pub estate: String,
    pub service_account: String,
    /// the project the default provider bills its calls to — the infrastructure
    /// project; empty when the providers name none
    pub default_billing_project: String,
    /// every API the written types need, per project their provider bills the
    /// calls to, each marked declared there or not
    pub apis: Vec<crate::prerequisites::ApiNeed>,
    /// the APIs a billed project does not enable — what the write adds. For a workload
    /// estate, its own projects alone: the default provider's project is `needed_apis`
    pub missing_apis: Vec<crate::prerequisites::ApiNeed>,
    /// the estate uses an interface file: a workload estate. Its account's roles are the
    /// organization's estate's to grant, through the delegation pack that created what it
    /// builds in, so they are not checked: `missing` and `write` are empty, and
    /// `needed_roles` and `needed_apis` list what its resource types need (ADR 0101)
    pub workload: bool,
    /// a workload estate alone: the roles its resource types need, by where each is
    /// granted, for the organization's team — information, never checked or written
    pub needed_roles: Vec<crate::prerequisites::NeededRole>,
    /// a workload estate alone: the APIs its resources need on the default provider's
    /// project, the delegation's infrastructure project, that it does not declare — the
    /// organization's estate enables them there
    pub needed_apis: Vec<crate::prerequisites::ApiNeed>,
    /// the types whose APIs were not judged, by the provider that serves them:
    /// it names no billing project
    pub unbilled: Vec<crate::prerequisites::Unbilled>,
    /// the estate's `infra_project_name`: the project `bootstrap` creates;
    /// empty when the estate binds none
    pub infra_project: String,
    /// every service the estate declares on `infra_project`, whatever needs it:
    /// what `bootstrap` enables before `tofu` runs
    pub infra_services: Vec<String>,
    /// the enforcing `compute.skipDefaultNetworkCreation` the estate declares, when it
    /// does: `bootstrap` and the `plan`/`apply` API prerequisites check then leave
    /// `compute.googleapis.com` to the apply, which creates the policy first
    pub compute_deferral: Option<crate::prerequisites::ComputeDeferral>,
    /// one `gcloud services enable` line per project in `missing_apis` — what an
    /// operator who applies with `tofu` directly runs, since writing the
    /// declaration into the estate does not switch anything on. Empty when
    /// nothing is missing. `satz plan` and `satz apply` do it themselves.
    pub enable_missing_apis: Vec<String>,
    pub granted: crate::prerequisites::Granted,
    pub needs: Vec<crate::prerequisites::Need>,
    pub missing: Vec<crate::prerequisites::Need>,
    /// the roles `--execute` writes for `missing`
    pub write: Vec<crate::prerequisites::Pick>,
    /// written types the table has no entry for
    pub unknown_types: Vec<String>,
}

impl PrerequisitesReport {
    /// How many declarations `update-prerequisites` would write: the roles and the APIs
    /// on the estate's own projects.
    pub(crate) fn writable_gap(&self) -> usize {
        let (org, bill) = crate::prerequisites::to_write(&self.write);
        org.len() + bill.len() + self.missing_apis.len()
    }
}

/// The estate's params as strings, snake_case — what `{param}` interpolation reads.
fn estate_param_strings(path: &Path, runtime_config: &ToolConfig) -> Result<HashMap<String, String>, Box<dyn std::error::Error>> {
    Ok(satz_estate_params(path, &runtime_config.include_dirs)?
        .into_iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
        .collect())
}

/// `prerequisites` is what the transpile behind the report does with the same gap:
/// `update-prerequisites` (the command and its MCP tool) passes `Quiet`, since the
/// report IS its output; every other caller keeps the transpile's messages.
pub(crate) fn prerequisites_report(
    path: &Path,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
    prerequisites: PrerequisiteFindings,
) -> Result<PrerequisitesReport, Box<dyn std::error::Error>> {
    let out = pipeline_b_compile(path, tool_config, runtime_config, prerequisites, FindingsOutput::Stderr)?;
    let params = estate_param_strings(path, runtime_config)?;
    let sa = crate::prerequisites::service_account_of(|k| params.get(k).cloned()).ok_or_else(|| {
        format!(
            "{}: the estate names no estate account (svc_iac_account and infra_project_name)",
            path.display()
        )
    })?;
    let workload = out.workload;
    let (needs, unknown) = crate::prerequisites::needs_of(&out.manifest, !workload);
    let granted = crate::prerequisites::granted(&out.manifest, &sa);
    // a workload's account is granted by the organization's estate: nothing is missing here,
    // and nothing is written
    let missing = if workload { Vec::new() } else { crate::prerequisites::missing(&needs, &granted) };
    let infra = params.get("infra_project_name").cloned().unwrap_or_default();
    let billing = crate::prerequisites::Billing::parse(&out.providers_tf, &out.names)?;
    let check = crate::prerequisites::apis(&out.manifest, &billing);
    // a workload's default provider's project is the delegation's infrastructure project,
    // which the organization's estate declares
    let (needed_apis, missing_apis): (Vec<_>, Vec<_>) =
        check.missing().into_iter().partition(|a| workload && Some(a.project.as_str()) == billing.default_project());
    Ok(PrerequisitesReport {
        estate: path.display().to_string(),
        service_account: sa,
        default_billing_project: billing.default_project().unwrap_or_default().to_string(),
        enable_missing_apis: crate::prerequisites::by_project(&missing_apis)
            .into_iter()
            .map(|(project, apis)| crate::prerequisites::enable_command(&project, &apis.into_iter().collect::<Vec<_>>()))
            .collect(),
        missing_apis,
        needed_apis,
        needed_roles: if workload { crate::prerequisites::needed_roles(&needs) } else { Vec::new() },
        workload,
        apis: check.needs,
        unbilled: check.unbilled,
        infra_services: if infra.is_empty() {
            Vec::new()
        } else {
            crate::prerequisites::declared_apis(&out.manifest, &infra)
        },
        compute_deferral: crate::prerequisites::compute_deferral(&out.manifest),
        infra_project: infra,
        unknown_types: if granted.owner() { Vec::new() } else { unknown.into_iter().collect() },
        write: crate::prerequisites::plan(&missing, &granted),
        granted,
        needs,
        missing,
    })
}

fn render_prerequisites(r: &PrerequisitesReport) -> String {
    let mut out = format!("estate account: {}\n", r.service_account);
    if r.workload {
        out.push_str(
            "a workload estate: its account's roles are the organization's to grant, through the delegation pack \
             that created what this estate builds in, and are not checked here\n",
        );
        let listed: Vec<&crate::prerequisites::NeededRole> =
            r.needed_roles.iter().filter(|n| n.scope != crate::prerequisites::Grant::Workspace).collect();
        if listed.is_empty() {
            out.push_str("needed roles: none\n");
        } else {
            out.push_str("needed roles, for the organization's team:\n");
            for n in listed {
                let at = match n.scope {
                    crate::prerequisites::Grant::Project => "on the project",
                    crate::prerequisites::Grant::Folder => "on the folder",
                    crate::prerequisites::Grant::Organization => "at the organization",
                    crate::prerequisites::Grant::BillingAccount => "on the billing account",
                    crate::prerequisites::Grant::Workspace => unreachable!("filtered above"),
                };
                out.push_str(&format!("  {} {} — for {}\n", n.roles.join(" or "), at, n.reason.join(", ")));
            }
        }
    } else {
        out.push_str(&format!(
            "the estate grants it {} role(s) at the organization and {} on the billing account; satz's reads and its resource types need {} permission(s)\n",
            r.granted.organization.len(),
            r.granted.billing_account.len(),
            r.needs.iter().filter(|n| n.permission.is_some()).count()
        ));
        if r.granted.owner() {
            out.push_str("roles/owner at the organization meets every organization and project need\n");
        }
        if r.missing.is_empty() {
            out.push_str("missing: none\n");
        } else {
            out.push_str("missing:\n");
            for l in crate::prerequisites::describe(&r.write) {
                out.push_str(&format!("  {}\n", l));
            }
        }
    }
    let workspace: std::collections::BTreeSet<String> = r
        .needs
        .iter()
        .filter(|n| n.scope == crate::prerequisites::Scope::Workspace)
        .flat_map(|n| n.reason.iter().map(move |t| format!("{} — {}", t, n.roles[0])))
        .collect();
    for w in workspace {
        out.push_str(&format!("not checked: {} (not an IAM role)\n", w));
    }
    if !r.unknown_types.is_empty() {
        out.push_str(&format!(
            "no prerequisite known for: {} — grant the role it needs, and enable its API, in the estate\n",
            r.unknown_types.join(", ")
        ));
    }
    // the other half: the APIs, each on the project its resources' calls are billed to —
    // for a workload estate its own projects; the default provider's is listed apart
    let projects: std::collections::BTreeSet<&str> =
        r.apis.iter().map(|a| a.project.as_str()).filter(|p| !(r.workload && *p == r.default_billing_project)).collect();
    for p in &projects {
        let here: Vec<&crate::prerequisites::ApiNeed> = r.apis.iter().filter(|a| a.project == *p).collect();
        let what = if *p == r.default_billing_project { "default provider's project" } else { "project" };
        out.push_str(&format!(
            "{} {}: {} of {} API(s) the resources billed there need are enabled\n",
            what,
            p,
            here.iter().filter(|a| a.declared).count(),
            here.len()
        ));
    }
    for u in &r.unbilled {
        out.push_str(&format!(
            "APIs not checked for {}: {}\n",
            u.reason.join(", "),
            if u.configured {
                format!("{} names no billing_project", u.provider)
            } else {
                format!("providers.tf configures no {}", u.provider)
            }
        ));
    }
    if !r.needed_apis.is_empty() {
        out.push_str(&format!("needed APIs on {}, for the organization's team — its estate enables them there:\n", r.default_billing_project));
        for a in &r.needed_apis {
            out.push_str(&format!("  {} — for {}\n", a.api, a.reason.join(", ")));
        }
    }
    // the ones the estate declares itself
    if r.missing_apis.is_empty() {
        if projects.is_empty() && r.unbilled.is_empty() && r.needed_apis.is_empty() {
            out.push_str("APIs: the resource types need none\n");
        } else if !projects.is_empty() {
            out.push_str("missing APIs: none\n");
        }
    } else {
        out.push_str("missing APIs:\n");
        for a in &r.missing_apis {
            out.push_str(&format!("  {} on {} — for {}\n", a.api, a.project, a.reason.join(", ")));
        }
        // Declaring an API is not enabling it. `satz plan` and `satz apply`
        // switch on what the estate declares before the tool refreshes; an
        // apply run with `tofu` directly needs these lines first.
        out.push_str("declared, not enabled — `satz plan` and `satz apply` enable them; for a bare tofu run:\n");
        for line in &r.enable_missing_apis {
            out.push_str(&format!("  {}\n", line));
        }
    }
    out
}

/// `update-prerequisites <estate>`: both halves reported, and — unless
/// `--report-only` — written into the estate file. The edit proves itself: the
/// estate transpiles and nothing is missing afterwards, or the file is restored.
fn run_update_prerequisites(
    path: &Path,
    report_only: bool,
    format: OutFormat,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
) -> Result<(), Box<dyn std::error::Error>> {
    let report = prerequisites_report(path, tool_config, runtime_config, PrerequisiteFindings::Quiet)?;
    let emit = |r: &PrerequisitesReport| -> Result<(), Box<dyn std::error::Error>> {
        match format {
            OutFormat::Json => println!("{}", serde_json::to_string_pretty(r)?),
            _ => print!("{}", render_prerequisites(r)),
        }
        Ok(())
    };
    // counted as DECLARATIONS the estate is missing — the roles the write would add
    // and the APIs beside them — not as permissions, of which one role can carry many
    let gap = report.writable_gap();
    if gap == 0 {
        return emit(&report);
    }
    if report_only {
        emit(&report)?;
        // the escape hatch: an engagement where satz may not grant those roles
        // itself needs the list, not an edit
        return Err(format!(
            "{} prerequisite(s) missing — `satz update-prerequisites {}` writes them into the estate",
            gap,
            path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()
        )
        .into());
    }
    let (written, after) = prerequisites_write(path, &report, tool_config, runtime_config, PrerequisiteFindings::Quiet)?;
    for w in &written {
        println!("wrote {} → {}", w, path.display());
    }
    emit(&after)
}

/// Write the missing roles AND the missing APIs into the estate, then re-check:
/// what was written, and the report the edited estate yields. A gap that survives
/// the write, or an estate that no longer transpiles, restores the file and is an
/// error — the estate is never left half-edited, which is why both halves are
/// written before anything is verified and one restore covers both. Prints
/// nothing, so the MCP tool shares it. `prerequisites` is passed on to the
/// re-check's transpile, as `prerequisites_report` takes it.
pub(crate) fn prerequisites_write(
    path: &Path,
    report: &PrerequisitesReport,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
    prerequisites: PrerequisiteFindings,
) -> Result<(Vec<String>, PrerequisitesReport), Box<dyn std::error::Error>> {
    let (org, bill) = crate::prerequisites::to_write(&report.write);
    let params = estate_param_strings(path, runtime_config)?;
    let before = fsx::read_to_string(path)?;
    let restore = |why: String| -> Box<dyn std::error::Error> {
        match crate::fsx::write_verbatim(path, &before) {
            Ok(()) => format!("{} — {} restored", why, path.display()).into(),
            Err(e) => format!("{} — and restoring {} failed: {}", why, path.display(), e).into(),
        }
    };
    let mut written = crate::prerequisites::write_grants(path, &params, &report.service_account, &org, &bill)?;
    match crate::prerequisites::write_apis(path, &params, &crate::prerequisites::by_project(&report.missing_apis)) {
        Ok(lines) => written.extend(lines),
        // the roles may already be on disk, so a refusal here restores the file
        // rather than leaving the estate half-written
        Err(e) => return Err(restore(e)),
    }
    match prerequisites_report(path, tool_config, runtime_config, prerequisites) {
        Ok(after) if after.writable_gap() == 0 && after.missing.is_empty() => Ok((written, after)),
        Ok(after) => Err(restore(format!(
            "the declarations were written and {} prerequisite(s) are still missing",
            after.missing.len() + after.missing_apis.len()
        ))),
        Err(e) => Err(restore(format!("the declarations were written and the estate no longer transpiles: {}", e))),
    }
}

/// Write a transpile's HCL into `dir`: `main.tf` with its provenance line, the other
/// files when they are non-empty, and no `imports.tf` left from an earlier run; and the
/// interfaces into `interfaces_dir`. Returns the files written. `estate` is what the
/// provenance line names. The CLI and the MCP `satz_transpile` tool both write through here.
pub(crate) fn write_hcl(out: &PipelineBOut, dir: &Path, interfaces_dir: &Path, estate: &str) -> Result<Vec<PathBuf>, Box<dyn std::error::Error>> {
    // An estate may be judged with its identity still open; what it would write under an
    // organization or a directory with no id is not put on disk for a plan to read.
    if let Some(refusal) = crate::manifest::under_nothing_refusal(&out.manifest) {
        return Err(refusal.into());
    }
    if !dir.exists() {
        fsx::create_dir_all(dir)?;
    }
    let imports_path = dir.join("imports.tf");
    if imports_path.exists() {
        fsx::remove_file(&imports_path)?;
    }
    // A provenance line, added at WRITE time rather than by the emitter. The
    // emission itself must not depend on the binary version, or every release
    // would move every corpus snapshot — and the corpus exists to show when the
    // OUTPUT changed, not when the version did.
    //
    // What it is for: telling at a glance which estates across a fleet were last
    // written by an old satz —
    //   grep -h "Generated by satz" ~/estates/*/hcl/main.tf | sort -u
    //
    // What it is NOT: evidence that an estate still transpiles, or that it still
    // writes the same resources. A language tightening can break an estate whose
    // stamp looks current, and leave one alone whose stamp is ancient. Only
    // re-transpiling and comparing answers that. The stamp says where to look
    // first; the fleet check says what is actually true.
    //
    // A comment rather than a value: a block-level comparison strips comment-only
    // lines, so this never reads as a delta.
    let stamped = format!(
        "# Generated by satz v{} — do not edit; transpile again from {}.\n\n{}",
        env!("CARGO_PKG_VERSION"),
        estate,
        out.main_tf
    );
    let mut written = Vec::new();
    for (name, content) in [
        ("main.tf", stamped.as_str()),
        ("interface.tf", out.interface_tf.as_str()),
        ("providers.tf", out.providers_tf.as_str()),
        ("variables.tf", out.variables_tf.as_str()),
        ("terraform.tfvars", out.tfvars.as_str()),
        ("imports.tf", out.imports_tf.as_str()),
    ] {
        if content.trim().is_empty() {
            continue;
        }
        let p = dir.join(name);
        fsx::write(&p, content)?;
        written.push(p);
    }
    written.extend(write_interface(out.interface.as_ref(), &out.manifest, &out.requests, dir, interfaces_dir, estate)?);
    Ok(written)
}

/// The estate's interfaces: the root `outputs.tf` in `dir`, and the outgoing half of
/// `interfaces_dir` — the library in `common/`, and per project `<project>/` with its own
/// interface and the whole library — each interface in both forms, each folder stamped with
/// its content hash. Each is written whole and none left from an earlier run: satz owns
/// `interfaces_dir/outgoing`, so the folder of an interface the estate no longer declares
/// goes with the rest, and it and `outputs.tf` go when the estate exports nothing.
/// `interfaces_dir/incoming` — the copies of what other estates published to this one — is
/// never written; anything else under `interfaces_dir` is refused by name. `hcl/interfaces/`, where
/// the modules stood before `interfaces_dir`, is satz's too and goes.
pub(crate) fn write_interface(
    interface: Option<&crate::interface::Interface>,
    manifest: &crate::manifest::Manifest,
    requests: &[satz_core::pipeline::ResolvedRequest],
    dir: &Path,
    interfaces_dir: &Path,
    estate: &str,
) -> Result<Vec<PathBuf>, Box<dyn std::error::Error>> {
    use crate::interface::{COMMON, HCL_DIR, INCOMING, OUTGOING, SATZ_DIR, SATZ_FILE};
    // `interfaces_dir` has two halves and nothing else: `outgoing/`, which satz removes and
    // writes whole, and `incoming/`, which it never touches
    if dir.starts_with(interfaces_dir) {
        return Err(format!(
            "interfaces_dir {} holds hcl_dir {} — interfaces_dir holds the interfaces alone, so it is a directory of its own (`interfaces`, beside `hcl`)",
            interfaces_dir.display(),
            dir.display()
        )
        .into());
    }
    if interfaces_dir.is_dir() {
        let mut strays: Vec<String> = std::fs::read_dir(interfaces_dir)
            .map_err(|e| format!("{}: {}", interfaces_dir.display(), e))?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n != OUTGOING && n != INCOMING && !n.starts_with('.'))
            .collect();
        strays.sort();
        if !strays.is_empty() {
            let d = interfaces_dir.display();
            return Err(format!(
                "{d} holds {}: only `{OUTGOING}/` and `{INCOMING}/` belong there. satz writes what the estate publishes into {d}/{OUTGOING}/, whole on every transpile, \
                 and a transpile never touches {d}/{INCOMING}/, the copies of what the estate was given, which `satz copy-interfaces` writes. Remove an interface folder an older satz wrote here — it is written \
                 again under {OUTGOING}/ — and move a copy of another estate's interface into {INCOMING}/",
                strays.iter().map(|n| format!("`{}`", n)).collect::<Vec<_>>().join(", "),
            )
            .into());
        }
    }
    let outgoing = interfaces_dir.join(OUTGOING);
    // the interface files the last transpile left, by name: what each `CHANGES.md` is
    // diffed against — read before the directory goes
    let previous = crate::interface_changes::previous(&outgoing)?;
    let outputs = dir.join("outputs.tf");
    if outputs.exists() {
        fsx::remove_file(&outputs)?;
    }
    let old = dir.join("interfaces");
    if old.exists() {
        fsx::remove_dir_all(&old)?;
    }
    if outgoing.exists() {
        fsx::remove_dir_all(&outgoing)?;
    }
    // with nothing given either, the directory goes with its outgoing half
    if interface.is_none() && interfaces_dir.is_dir() && std::fs::read_dir(interfaces_dir).map(|mut d| d.next().is_none()).unwrap_or(false) {
        std::fs::remove_dir(interfaces_dir)?;
    }
    let Some(i) = interface else { return Ok(Vec::new()) };
    let version = env!("CARGO_PKG_VERSION");
    let stamp = crate::interface::stamp(version, estate);
    let notice = crate::interface::notice(i);
    let facts = crate::consumer::Facts::of_estate(&i.estate, Some(i), manifest);
    let mut written = Vec::new();
    fsx::write(&outputs, format!("{}{}", stamp, i.root_outputs_tf()))?;
    written.push(outputs);
    // one interface's files, by path relative to the folder it stands in
    let files_of = |m: &str| -> Result<std::collections::BTreeMap<String, Vec<u8>>, Box<dyn std::error::Error>> {
        let mut files = std::collections::BTreeMap::new();
        files.insert(format!("{}/README.md", m), format!("{}{}", i.readme(m, version, estate, notice.as_ref()), crate::interface_report::requests_readme(requests)).into_bytes());
        for (name, content) in i.module_files(m) {
            files.insert(format!("{}/{}/{}", m, HCL_DIR, name), format!("{}{}", stamp, content).into_bytes());
        }
        let satz = satz_core::fmt::format(&i.satz_file(m, &facts, version, estate))
            .map_err(|e| format!("the interface file of `{}` does not parse ({}:{}) — a generator defect", m, e.line, e.msg))?;
        files.insert(format!("{}/{}/{}", m, SATZ_DIR, SATZ_FILE), satz.into_bytes());
        Ok(files)
    };
    let mut folders: Vec<(String, Vec<String>)> = vec![(COMMON.to_string(), i.library())];
    for p in i.projects() {
        let mut members = vec![p.clone()];
        members.extend(i.library());
        folders.push((p, members));
    }
    for (folder, members) in folders {
        let mut files = std::collections::BTreeMap::new();
        for m in &members {
            files.extend(files_of(m)?);
        }
        let hash = crate::interface::content_hash(&files);
        let root = outgoing.join(&folder);
        for (rel, bytes) in &files {
            let p = root.join(rel);
            if let Some(parent) = p.parent() {
                fsx::create_dir_all(parent)?;
            }
            if rel.ends_with(".satz") {
                fsx::write_generated_satz(&p, std::str::from_utf8(bytes)?)?;
            } else {
                fsx::write(&p, bytes)?;
            }
            written.push(p);
        }
        // what this transpile changed in each interface, for a project that reads it —
        // beside the README and outside the hash, which is the interface's content and
        // not the state it replaced
        for m in &members {
            let Some(old) = previous.get(m) else { continue };
            let text = std::str::from_utf8(&files[&format!("{}/{}/{}", m, SATZ_DIR, SATZ_FILE)])?;
            let new = satz_core::satz::parse(text)
                .map_err(|e| format!("the interface file of `{}` does not parse ({}:{}) — a generator defect", m, e.line, e.msg))?
                .interface_file
                .ok_or_else(|| format!("the interface file of `{}` is no interface file — a generator defect", m))?;
            let changes = crate::interface_changes::changes(old, &new);
            if !changes.is_empty() {
                let p = root.join(m).join(crate::interface_changes::FILE);
                fsx::write(&p, crate::interface_changes::render(m, version, estate, &changes))?;
                written.push(p);
            }
        }
        let index = root.join("README.md");
        fsx::write(&index, i.index_readme(&folder, version, estate, &hash))?;
        written.push(index);
    }
    Ok(written)
}

/// Resources the provider will refuse for a missing required argument or block,
/// reported at the validation level: `error` refuses the transpile, `warn` (the
/// default) prints one warning per resource, `none` says nothing.
/// `plan -x --config <dir>` puts `--config` inside the pass-through args, where
/// clap never sees it. Detect that and print the command that would have worked.
pub(crate) fn misplaced_config_hint(cmd: &Commands) -> Option<String> {
    let (sub, args) = match cmd {
        Commands::Plan { args } => ("plan", args),
        Commands::Apply { args } => ("apply", args),
        Commands::HclInit { args } => ("hcl-init", args),
        _ => return None,
    };
    let i = args.iter().position(|a| a == "--config" || a.starts_with("--config="))?;
    let mut rest = args.clone();
    let cfg = if args[i].starts_with("--config=") {
        rest.remove(i)
    } else {
        let flag = rest.remove(i);
        let value = if i < rest.len() { rest.remove(i) } else { String::new() };
        format!("{} {}", flag, value).trim_end().to_string()
    };
    Some(
        format!(
            "--config must come BEFORE the arguments passed through to the tool: everything after \
             `{}` is passed on verbatim, so a `--config` there never reaches satz.\n  try: \
             satz {} {} {}",
            sub, sub, cfg, rest.join(" ")
        )
        .trim_end()
        .to_string(),
    )
}

/// The Satz estate among the arguments `plan`, `apply` and `hcl-init` pass
/// through, with the command that works instead.
///
/// These three take the estate through `--config` — what they run in is
/// `hcl_dir`, which the config names — and hand everything else to the tool
/// verbatim. `satz hcl-init C0example.satz`, written like every other satz
/// command, therefore reaches `tofu init` as a positional argument, which it
/// refuses: the operator sees the tool's usage text and not what is wrong.
fn estate_among_tf_args(sub: &str, args: &[String]) -> Option<String> {
    let estate = args.iter().find(|a| a.ends_with(".satz"))?;
    let rest: Vec<&str> = args.iter().filter(|a| *a != estate).map(String::as_str).collect();
    // The estate written with a directory names the one to pass; written bare it
    // was found beside the working directory, and the command without it is the
    // whole fix.
    let dir = Path::new(estate).parent().filter(|p| !p.as_os_str().is_empty());
    let mut try_line = format!("satz {}", sub);
    if let Some(d) = dir {
        try_line.push_str(&format!(" --config {}", d.display()));
    }
    for a in &rest {
        try_line.push(' ');
        try_line.push_str(a);
    }
    Some(format!(
        "`{}` is a Satz estate, and `{}` takes no estate: it runs `<tf_tool> {}` in the estate's hcl dir, \
         which `--config` names, and hands every other argument to the tool verbatim.\n  try: {}",
        estate,
        sub,
        if sub == "hcl-init" { "init" } else { sub },
        try_line
    ))
}

/// Run the configured Terraform tool in the estate's hcl dir.
///
/// A thin wrapper: the point is not to reimplement `plan`/`apply` but to make
/// them location-independent like every other command, so
/// `satz apply --config <estate>` works from anywhere. stdio is inherited, so
/// apply's approval prompt and the usual colored output behave normally, and the
/// tool's own exit code is propagated — a failed plan must fail the caller.
///
/// Three things it adds, all before the tool starts and all only for `plan` and
/// `apply`:
///
/// - The APIs. Every API the estate declares on the project the provider bills
///   to is switched on if it is off (`api_preflight`, ADR 0036), as the estate's
///   estate account. `init` does not: it configures a backend and talks to
///   no Google API of the estate's.
/// - The default grants. The domain's Project Creator and Billing Account Creator
///   entries on the organization — a new organization's defaults — are taken off by
///   `apply` once every holder the estate declares for the role is live
///   (`remove_default_grants`, ADR 0081); `plan` says what `apply` would do. The
///   same `api_preflight` switch covers it: off, satz calls no Google API before the tool.
/// - The replacements. An organization policy that the state holds with rules and the
///   estate now declares reset is replaced (`reset_replacements`, ADR 0011), and
///   satz says so. The written `main.tf` names the same `-replace` in a comment
///   above each policy declared reset, for an apply that does not run through
///   satz.
///
/// It does NOT transpile first: `hcl/` is generated, but coupling generation to
/// the apply step would change what `plan` means and hide a diff the operator
/// should see. Transpile, look, then plan.
/// Whether the tool has initialized `hcl_dir` for its backend: `.terraform/terraform.tfstate`
/// is where it records the backend `init` set up. A `.terraform/` folder alone is not that —
/// it may hold only a provider cache, from an `init` before the estate had its backend (a
/// workload estate copied or generated before its delegation existed), and a plan there
/// fails with "Backend initialization required". satz writes a backend for every estate, so
/// the record is always there after an `init`.
fn backend_initialized(hcl_dir: &Path) -> bool {
    hcl_dir.join(".terraform").join("terraform.tfstate").is_file()
}

async fn run_tf(
    runtime_config: &ToolConfig,
    subcommand: &str,
    args: &[String],
    api_preflight: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let named = if subcommand == "init" { "hcl-init" } else { subcommand };
    if let Some(hint) = estate_among_tf_args(named, args) {
        return Err(hint.into());
    }
    let hcl_dir = Path::new(&runtime_config.hcl_dir);
    if !hcl_dir.is_dir() {
        return Err(format!(
            "hcl dir '{}' does not exist — run `transpile` first (or check hcl_dir in the config)",
            hcl_dir.display()
        )
        .into());
    }
    if subcommand != "init" && !backend_initialized(hcl_dir) {
        return Err(format!(
            "'{}' is not initialized — run `satz hcl-init` (same --config) first",
            hcl_dir.display()
        )
        .into());
    }
    let mut args = args.to_vec();
    if (subcommand == "plan" || subcommand == "apply") && api_preflight {
        // both steps run as what `tofu` is about to act as: one binding, read from the
        // written provider block
        configure_emitted_impersonation(&emitted_provider(hcl_dir)?)?;
        enable_declared_apis(hcl_dir, &runtime_config.tf_tool).await?;
        remove_default_grants(hcl_dir, subcommand == "apply").await?;
    }
    if subcommand == "plan" || subcommand == "apply" {
        for address in reset_replacements_for(runtime_config, hcl_dir, &args)? {
            eprintln!(
                "note: {} — the state holds it with rules and the estate declares it reset; \
                 replacing it (-replace), because the API refuses to switch a policy with rules to reset in place",
                address
            );
            args.push(format!("-replace={}", address));
        }
    }
    eprintln!("{} {} (in {})", runtime_config.tf_tool, subcommand, hcl_dir.display());
    let status = std::process::Command::new(&runtime_config.tf_tool)
        .current_dir(hcl_dir)
        .arg(subcommand)
        .args(&args)
        .status()
        .map_err(|e| format!("could not run '{}': {}", runtime_config.tf_tool, e))?;
    match status.code() {
        Some(0) => Ok(()),
        // Propagate rather than wrap: `plan -detailed-exitcode` uses 2 to mean
        // "changes present", which a caller may be keying on.
        Some(code) => std::process::exit(code),
        None => Err(format!("{} {} was terminated by a signal", runtime_config.tf_tool, subcommand).into()),
    }
}

/// The organization policies `plan` and `apply` replace instead of updating in place: each
/// one the state holds with rules while the configuration declares it `reset`.
/// The provider updates such a policy by sending the rules it holds together with
/// `reset = true`, and the API refuses the pair (`Cannot set PolicyRules if reset
/// is true`). That is the state after `adopt` moved a legacy twin onto its
/// `-superseded` address. A replace deletes the policy and creates it reset.
fn reset_replacements(manifest: &crate::manifest::Manifest, state: &crate::bootstrap::StateIndex) -> Vec<String> {
    manifest
        .of_type("google_org_policy_policy")
        .filter(|r| r.reset && state.holds_rules(&r.address()))
        .map(|r| r.address())
        .collect()
}

/// Flags of `tofu plan`/`apply` that take their value as the next argument when
/// written without `=`. Every other flag is a switch.
const TF_VALUE_FLAGS: &[&str] =
    &["-var", "-var-file", "-target", "-exclude", "-replace", "-lock-timeout", "-parallelism", "-state", "-state-out", "-backup", "-out", "-generate-config-out"];

/// The addresses these arguments already replace, or `None` when satz must not add
/// `-replace`: a saved plan (a positional argument) cannot take one, and a destroy
/// or a refresh-only run replaces nothing.
fn replace_args(args: &[String]) -> Option<std::collections::BTreeSet<String>> {
    let mut replaced = std::collections::BTreeSet::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let bare = a.trim_start_matches('-');
        if !a.starts_with('-') {
            return None;
        }
        let (flag, value) = match a.split_once('=') {
            Some((f, v)) => (format!("-{}", f.trim_start_matches('-')), Some(v.to_string())),
            None => (format!("-{}", bare), None),
        };
        if flag == "-destroy" || flag == "-refresh-only" {
            return None;
        }
        let value = match value {
            Some(v) => Some(v),
            None if TF_VALUE_FLAGS.contains(&flag.as_str()) => it.next().cloned(),
            None => None,
        };
        if flag == "-replace" {
            replaced.extend(value);
        }
    }
    Some(replaced)
}

/// `reset_replacements` for the estate in `hcl_dir`, minus what the arguments
/// already replace. The state is read only when the written configuration declares
/// a reset policy at all.
fn reset_replacements_for(
    runtime_config: &ToolConfig,
    hcl_dir: &Path,
    args: &[String],
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let Some(already) = replace_args(args) else {
        return Ok(Vec::new());
    };
    let main_tf = hcl_dir.join("main.tf");
    let text = match std::fs::read_to_string(&main_tf) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {}", main_tf.display(), e).into()),
    };
    let body = hcl::parse(&text).map_err(|e| format!("{}: {}", main_tf.display(), e))?;
    let manifest = crate::manifest::Manifest::from_blocks(body.blocks());
    if !manifest.of_type("google_org_policy_policy").any(|r| r.reset) {
        return Ok(Vec::new());
    }
    let state = crate::bootstrap::state_index(&runtime_config.tf_tool, hcl_dir)
        .map_err(|e| format!("reading the state for organization policies that must be replaced: {}", e))?;
    Ok(reset_replacements(&manifest, &state).into_iter().filter(|a| !already.contains(a)).collect())
}

/// What the written provider configuration says the next `tofu` run will do:
/// which project it bills every call to, and which identity it acts as.
///
/// Read from `providers.tf` rather than derived from the estate again, because
/// this is the file the tool itself reads — `plan` and `apply` are given no
/// estate, they are given a directory, and satz must act as what is in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct EmittedProvider {
    /// `billing_project` of the default `google` provider — the project
    /// `user_project_override` bills every call to, so the project the APIs must
    /// be on. `None` when the estate declares no literal one.
    billing_project: Option<String>,
    /// `impersonate_service_account` — `None` in local mode, where `tofu` runs
    /// as the signed-in person.
    impersonate: Option<String>,
}

/// The default provider's billing project and identity, out of `providers.tf`.
///
/// The DEFAULT provider is the block labeled `google` whose `alias` is
/// `"google"`: the one every written resource without a provider of its own
/// uses. Each per-project alias bills to its own project, so taking whichever
/// block came first would make the answer depend on emission order.
fn emitted_provider(hcl_dir: &Path) -> Result<EmittedProvider, String> {
    let path = hcl_dir.join("providers.tf");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(EmittedProvider::default()),
        Err(e) => return Err(format!("{}: {}", path.display(), e)),
    };
    let body = hcl::parse(&text).map_err(|e| format!("{}: {}", path.display(), e))?;
    Ok(default_google_provider(body.blocks()))
}

/// The `billing_project` of the default `google` provider in an written
/// `providers.tf` text — what `import --into --generate-unmapped` bills its child
/// to, so it bills where the estate does.
pub(crate) fn emitted_billing_project(providers_tf: &str) -> Result<Option<String>, String> {
    let body = hcl::parse(providers_tf).map_err(|e| format!("the written providers.tf: {}", e))?;
    Ok(default_google_provider(body.blocks()).billing_project)
}

/// [`emitted_provider`]'s reading, over parsed blocks.
fn default_google_provider<'a>(blocks: impl IntoIterator<Item = &'a hcl::Block>) -> EmittedProvider {
    let string_attr = |b: &hcl::Block, key: &str| -> Option<String> {
        b.body.attributes().find(|a| a.key() == key).and_then(|a| match &a.expr {
            hcl::Expression::String(s) => Some(s.clone()),
            _ => None,
        })
    };
    for b in blocks {
        if b.identifier() != "provider" || b.labels().first().map(|l| l.as_str()) != Some("google") {
            continue;
        }
        if string_attr(b, "alias").as_deref() != Some("google") {
            continue;
        }
        return EmittedProvider {
            billing_project: string_attr(b, "billing_project"),
            impersonate: string_attr(b, "impersonate_service_account"),
        };
    }
    EmittedProvider::default()
}

/// Bind the identity `plan` and `apply` run as: the service account the written
/// provider impersonates, which is what `tofu` is about to act as in the same
/// directory.
///
/// The estate commands derive it from the estate's params
/// (`configure_estate_impersonation`); these two are handed a directory and no
/// estate, so they read the artifact instead. Same rule, same identity — the
/// emitter writes that attribute from those same params.
fn configure_emitted_impersonation(provider: &EmittedProvider) -> Result<(), String> {
    crate::gcp::configure_impersonation(provider.impersonate.clone())
}

/// Before `plan` or `apply`: on every project a provider bills its calls to, every
/// API the estate declares there, switched on where it is off — the default
/// provider's project, and each project node's own (ADR 0059, ADR 0072). The
/// Service Usage calls are billed to the default provider's project, the
/// infrastructure project, which switches the APIs on for all of them.
///
/// Says on stderr what it found and what it changed, beside the tool's own note:
/// stdout belongs to the plan. A refusal prints the APIs and the `gcloud
/// services enable` line that does it by hand, and fails — `tofu` is never
/// started with an API off, because its refresh would stop halfway through,
/// having already reported half an estate as drifted.
///
/// A project node's project that neither the state holds nor an `import` block
/// adopts does not exist yet: this run creates it, and its `project_service`
/// entries after it, so there is nothing to refresh on it and nothing to enable
/// before. It is named and skipped. The default provider's project is always
/// checked — `bootstrap` creates it before any apply.
///
/// Every path says what it did, the ones that check nothing included: a
/// prerequisites check that prints nothing is read as one that passed.
async fn enable_declared_apis(hcl_dir: &Path, tf_tool: &str) -> Result<(), Box<dyn std::error::Error>> {
    let billing = emitted_billing(hcl_dir)?;
    let projects = billing.projects();
    if projects.is_empty() {
        // A local-mode estate with no infrastructure project and no project node
        // bills nothing through its providers; each resource's own project carries
        // its APIs, and `tofu` creates them.
        eprintln!(
            "APIs: not checked — no provider in {} names a `billing_project`, so there is no \
             billed project to check them on",
            hcl_dir.join("providers.tf").display()
        );
        return Ok(());
    }
    let Some(manifest) = emitted_manifest(hcl_dir)? else {
        eprintln!("APIs: not checked — there is no {}", hcl_dir.join("main.tf").display());
        return Ok(());
    };
    let mut state: Option<crate::bootstrap::StateIndex> = None;
    // Compute goes on only where the organization already enforces
    // `compute.skipDefaultNetworkCreation`, when the estate declares it (ADR 0080)
    let deferral = crate::prerequisites::compute_deferral(&manifest);
    for step in api_preflight_steps(&billing, &manifest) {
        let (project, declared) = match step {
            ApiPreflightStep::NoneDeclared(project) => {
                eprintln!("APIs on {}: the estate declares none there — nothing to check", project);
                continue;
            }
            ApiPreflightStep::Check(project, declared) => (project, declared),
            ApiPreflightStep::IfManaged(project, address, declared) => {
                if state.is_none() {
                    state = Some(
                        crate::bootstrap::state_index(tf_tool, hcl_dir)
                            .map_err(|e| format!("reading the state for the projects whose APIs to check: {}", e))?,
                    );
                }
                if !state.as_ref().is_some_and(|s| s.manages(&address)) {
                    eprintln!(
                        "APIs on {}: not checked — {} is neither in the state nor adopted by an import \
                         block, so this run creates it and its {} declared API(s) after it",
                        project,
                        address,
                        declared.len()
                    );
                    continue;
                }
                (project, declared)
            }
        };
        match crate::prerequisites::enable_declared_apis(&project, declared, billing.default_project(), deferral.as_ref()).await {
            Ok(done) => eprint!("{}", done.render()),
            Err(refusal) => return Err(format!("{}\n{}", refusal.summary(), refusal.render().trim_end()).into()),
        }
    }
    Ok(())
}

/// The written `main.tf` as a manifest, with `imports.tf` attached when there is one;
/// `None` when there is no `main.tf`.
fn emitted_manifest(hcl_dir: &Path) -> Result<Option<crate::manifest::Manifest>, String> {
    let main_tf = hcl_dir.join("main.tf");
    let text = match std::fs::read_to_string(&main_tf) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {}", main_tf.display(), e)),
    };
    let body = hcl::parse(&text).map_err(|e| format!("{}: {}", main_tf.display(), e))?;
    let mut manifest = crate::manifest::Manifest::from_blocks(body.blocks());
    // a project named through the interface or an input is its literal here, as it is
    // in the transpile's own manifest
    manifest.resolve_projects(&emitted_names(hcl_dir));
    let imports_tf = hcl_dir.join("imports.tf");
    match std::fs::read_to_string(&imports_tf) {
        Ok(t) => {
            let imports = hcl::parse(&t).map_err(|e| format!("{}: {}", imports_tf.display(), e))?;
            manifest.attach_imports(imports.blocks());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {}", imports_tf.display(), e)),
    }
    Ok(Some(manifest))
}

/// After the APIs, before `plan` or `apply`: the two grants a new organization gives its
/// whole domain — Project Creator and Billing Account Creator — taken off the domain by
/// `apply` once every holder the estate declares for that role on the organization is
/// live, and nothing else of the policy touched (ADR 0081). `plan` reads and says what
/// `apply` would do. The organization and the domain are read from the written
/// `terraform.tfvars`, the declared holders from `main.tf`; a folder-scoped estate, a
/// workload estate (no organization or domain of its own) and an estate that declares no
/// holder of either role are named and skipped. Runs as the identity `run_tf` bound
/// for the API prerequisites check: what `tofu` is about to act as.
async fn remove_default_grants(hcl_dir: &Path, write: bool) -> Result<(), Box<dyn std::error::Error>> {
    let Some(manifest) = emitted_manifest(hcl_dir)? else {
        eprintln!("default grants: not checked — there is no {}", hcl_dir.join("main.tf").display());
        return Ok(());
    };
    let tfvars = hcl_dir.join("terraform.tfvars");
    let names = match std::fs::read_to_string(&tfvars) {
        Ok(t) => crate::prerequisites::names_in_tfvars(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
        Err(e) => return Err(format!("{}: {}", tfvars.display(), e).into()),
    };
    let (org, domain) = match (names.get("var.customer-organization-id"), names.get("var.customer-domain")) {
        (Some(o), Some(d)) if !o.is_empty() && !d.is_empty() => (o.clone(), d.clone()),
        _ => {
            eprintln!(
                "default grants: not checked — {} names no customer-organization-id and customer-domain, so this estate has no organization of its own",
                tfvars.display()
            );
            return Ok(());
        }
    };
    if org.starts_with("folders/") {
        eprintln!("default grants: not checked — the estate installs under {}, and the grants are the organization's", org);
        return Ok(());
    }
    let org_id = org.trim_start_matches("organizations/").to_string();
    let declared = crate::default_grants::declared_holders(&manifest, &org_id);
    if declared.is_empty() {
        eprintln!(
            "default grants on organizations/{}: not checked — the estate declares no holder of {} on the organization",
            org_id,
            crate::default_grants::ROLES.join(" or ")
        );
        return Ok(());
    }
    let token = crate::gcp::access_token().await.map_err(|e| format!("default grants on organizations/{}: satz has no sign-in to read the policy with: {}", org_id, e))?;
    let client = reqwest::Client::new();
    let report = crate::default_grants::reconcile(&client, &token, &org_id, &domain, &declared, write).await?;
    eprint!("{}", report.render());
    Ok(())
}

/// What the API prerequisites check does on one billed project.
#[derive(Debug, PartialEq, Eq)]
enum ApiPreflightStep {
    /// the estate declares no API there
    NoneDeclared(String),
    /// enable what is declared: the project exists
    Check(String, Vec<String>),
    /// enable what is declared if the state holds the project's `google_project`
    /// (its address), else this run creates the project
    IfManaged(String, String, Vec<String>),
}

/// The API prerequisites check's steps, one per project a provider bills to: the default
/// provider's project always exists, a project the estate adopts by an `import`
/// block does too, a project node's own project otherwise only when the state
/// holds it, and a billed project the estate declares nowhere is somebody else's
/// that exists.
fn api_preflight_steps(billing: &crate::prerequisites::Billing, manifest: &crate::manifest::Manifest) -> Vec<ApiPreflightStep> {
    billing
        .projects()
        .into_iter()
        .map(|project| {
            let declared = crate::prerequisites::declared_apis(manifest, project);
            if declared.is_empty() {
                return ApiPreflightStep::NoneDeclared(project.to_string());
            }
            if billing.default_project() == Some(project) {
                return ApiPreflightStep::Check(project.to_string(), declared);
            }
            match manifest.of_type("google_project").find(|r| r.attrs.get("project_id").map(String::as_str) == Some(project)) {
                Some(node) if node.import_id.is_none() => ApiPreflightStep::IfManaged(project.to_string(), node.address(), declared),
                _ => ApiPreflightStep::Check(project.to_string(), declared),
            }
        })
        .collect()
}

/// `--input <name>=<value>`, split at the first `=`; a value without one is refused.
fn parse_inputs(args: &[String]) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
    args.iter()
        .map(|a| match a.split_once('=') {
            Some((n, v)) if !n.is_empty() => Ok((n.to_string(), v.to_string())),
            _ => Err(format!("--input {}: written `<name>=<value>` — the input's name, `=`, the value", a).into()),
        })
        .collect()
}

/// The project each provider in the written `providers.tf` bills to. A workload estate's
/// providers read `interface.tf` and `terraform.tfvars`, which stand beside the file.
/// What the references in the written files stand for: the static values of
/// `interface.tf` and the bindings of `terraform.tfvars`.
fn emitted_names(hcl_dir: &Path) -> crate::prerequisites::Names {
    let mut names = crate::prerequisites::Names::new();
    if let Ok(text) = std::fs::read_to_string(hcl_dir.join("interface.tf")) {
        names.extend(crate::prerequisites::names_in_interface_tf(&text));
    }
    if let Ok(text) = std::fs::read_to_string(hcl_dir.join("terraform.tfvars")) {
        names.extend(crate::prerequisites::names_in_tfvars(&text));
    }
    names
}

fn emitted_billing(hcl_dir: &Path) -> Result<crate::prerequisites::Billing, String> {
    let path = hcl_dir.join("providers.tf");
    let names = emitted_names(hcl_dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => crate::prerequisites::Billing::parse(&text, &names).map_err(|e| format!("{}: {}", path.display(), e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
        Err(e) => Err(format!("{}: {}", path.display(), e)),
    }
}

/// satz reads Satz. A `.yaml` estate or pack is written in the pre-Satz dialect,
/// which no command reads: name the release that converts it and the two
/// commands that bring the conversion up to date.
/// Two resources of named uses — or of a named use and the estate — whose `import_id`
/// template in `import-config.yaml` renders one id from what the estate writes are one
/// resource in the cloud under two addresses: refused, naming both. The bodies may differ in
/// what the id does not read; identical bodies the front end has refused already. Without
/// the library's `import-config.yaml` there is no template to render and nothing to judge.
fn named_import_ids(
    fe: &satz_core::pipeline::FrontEnd,
    manifest: &crate::manifest::Manifest,
    tool_config: &ToolConfig,
    presets_dir: &str,
    estate: &Path,
) -> Option<crate::findings::Finding> {
    use crate::findings::{Finding, Kind, Severity};
    if fe.named.is_empty() {
        return None;
    }
    let rules = load_import_config(None, tool_config, presets_dir).ok().flatten()?;
    let owner = |address: &str| {
        fe.named.iter().find(|u| u.addresses.keys().any(|a| format!("{}.{}", a.tf_type, a.label.replace('-', "_")) == address))
    };
    let mut seen: std::collections::BTreeMap<(String, String), (String, Option<&satz_core::pipeline::NamedUse>)> = std::collections::BTreeMap::new();
    for (address, r) in &manifest.resources {
        let Some(id) = crate::adopt::offline_import_id(&rules, r, manifest) else { continue };
        let me = owner(address);
        match seen.get(&(r.tf_type.clone(), id.clone())) {
            Some((first, other)) if other.map(|u| &u.name) != me.map(|u| &u.name) && (other.is_some() || me.is_some()) => {
                let who = |u: Option<&satz_core::pipeline::NamedUse>| u.map(|u| format!("the named use `{}`", u.name)).unwrap_or_else(|| "the estate".to_string());
                let line = me.or(*other).map(|u| u.line).unwrap_or(0);
                return Some(
                    Finding::new(
                        Severity::Error,
                        Kind::Conflict,
                        format!(
                            "{} and {} write the same resource — `{}` and `{}` are imported by one id, `{}`, which is one resource in the cloud under two addresses: an apply creates it twice and a destroy of either removes it. Bind the params of the pack that name it differently in each named use",
                            who(*other),
                            who(me),
                            first,
                            address,
                            id
                        ),
                    )
                    .located(estate.display().to_string(), line as u32),
                );
            }
            Some(_) => {}
            None => {
                seen.insert((r.tf_type.clone(), id), (address.clone(), me));
            }
        }
    }
    None
}

fn reject_yaml_dialect(input: &Path, what: &str) -> Result<(), Box<dyn std::error::Error>> {
    if input.extension().and_then(|e| e.to_str()) == Some("satz") {
        return Ok(());
    }
    Err(yaml_dialect_refusal(input, what))
}

/// The refusal itself, for the callers that already know the file is the
/// dialect and take no `.satz` at all.
fn yaml_dialect_refusal(input: &Path, what: &str) -> Box<dyn std::error::Error> {
    let name = input.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let stem = input.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let last = satz_core::LAST_YAML_CONVERTING_RELEASE;
    format!(
        "{what}: {name} is written in the pre-Satz YAML dialect, which satz does not read.\n\
         satz {last} is the last release that converts it:\n\
         \n    cargo install --git https://github.com/tjirsch/satz --tag {last} --locked\n\
         \x20   satz import {name} --kind estate            # --kind pack for a pack\n\
         \x20   cargo install --git https://github.com/tjirsch/satz --locked\n\
         \x20   satz fmt {stem}.satz\n\
         \x20   satz merge-presets --estate {stem}.satz\n\
         \nThe conversion may need edits; `satz transpile` and a `tofu plan` that shows no\n\
         destroy for what the estate already manages is the check."
    )
    .into()
}





/// What every compliance tool starts from: the emission manifest, the claims of the
/// packs the estate really uses, the organization it declares, and the frameworks it
/// says it is HELD TO (`None` when the estate binds no `compliance_frameworks`).
type ComplianceInputs = (
    crate::manifest::Manifest,
    Vec<(String, crate::compliance::Claim)>,
    Option<String>,
    Option<Vec<crate::frameworks::Framework>>,
);

/// The one-line description for each param a question asks about. A pack that
/// bothered to write a prompt has already written the sentence `variables.tf`
/// wants; nothing else in the pipeline had one.
fn question_descriptions(
    fe: &satz_core::pipeline::FrontEnd,
) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    for pq in &fe.questions {
        for q in &pq.questions {
            if q.oneof {
                for o in &q.options {
                    out.entry(o.param.clone()).or_insert_with(|| o.label.clone());
                }
            } else {
                out.entry(q.subject.clone()).or_insert_with(|| q.prompt.clone());
            }
        }
    }
    out
}

fn compliance_inputs(
    input_path: &Path,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
) -> Result<ComplianceInputs, Box<dyn std::error::Error>> {
    reject_yaml_dialect(input_path, "this command")?;
    let out = pipeline_b_generate(input_path, tool_config, runtime_config)?;
    let claims = crate::compliance::claims_from_frontend(&out.claims);
    // The transpile already refused an entry that names no catalog, so this only fails
    // when the library moved under the run — which is still an error, never an empty
    // list that would read as an estate held to nothing.
    let held_to = crate::frameworks::resolve(&out.env, &runtime_config.presets_dir)?;
    Ok((out.manifest, claims, out.org_id, held_to))
}

/// Append `hcl { … }` bodies verbatim to the generated main.tf, each under a
/// provenance header, and report them: raw HCL is applied but the compliance plane
/// cannot see inside it, so every block warns unless it states a `trust` reason.
/// Every `${…}` reference the estate writes must name a resource it writes.
/// Checked against the EMISSION MANIFEST, not the fold: a project's services
/// and an exploded grant are real written addresses that were never fold
/// entities, and referencing one is legitimate.
///
/// Without this a typo transpiles and ships. Terraform catches most of them at
/// plan time, one cycle later and pointing at generated HCL code instead of the
/// line someone wrote; the one it cannot catch is a typo that happens to name
/// a different real resource.
/// The raw blocks appended to main.tf, verbatim; what they mean for the compliance
/// plane is said by `hcl_findings`.
fn append_hcl_passthrough(mut main_tf: String, blocks: &[satz_core::pipeline::HclPassthrough]) -> String {
    for b in blocks {
        let body = dedent_hcl(&b.body);
        if !main_tf.ends_with('\n') {
            main_tf.push('\n');
        }
        main_tf.push_str(&format!(
            "\n# --- raw HCL passthrough from {}:{} ---\n# Opaque to the compliance plane: no claim covers what is written here.\n",
            b.file, b.line
        ));
        if let Some(reason) = &b.trust {
            main_tf.push_str(&format!("# trusted: {}\n", reason));
        }
        main_tf.push_str(&body);
        if !body.ends_with('\n') {
            main_tf.push('\n');
        }
    }
    main_tf
}

/// Strip the common leading indentation a passthrough body inherited from its
/// position in the .satz file, so the transpiled HCL code reads like hand-written HCL.
fn dedent_hcl(body: &str) -> String {
    let indent = body
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    let out: Vec<String> = body
        .lines()
        .map(|l| if l.len() >= indent { l[indent..].to_string() } else { l.trim_start().to_string() })
        .collect();
    out.join("\n").trim_matches('\n').to_string()
}

/// Provider source/version maps from tool config — shared by transpile and
/// the stage-B providers emitter.
fn provider_maps(tool_config: &ToolConfig) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut provider_sources = HashMap::new();
    let mut provider_versions = HashMap::new();
    let def_ver = tool_config.provider_version.clone();
    for p in &tool_config.google_providers {
        let (name, ver) = ToolConfig::parse_provider_string_with_default(p, &def_ver);
        let source = if name.contains('/') { name.clone() } else { format!("hashicorp/{}", name) };
        provider_sources.insert(name.clone(), source);
        provider_versions.insert(name, ver);
    }
    for p in &tool_config.aws_providers {
        let (name, ver) = ToolConfig::parse_provider_string_with_default(p, &def_ver);
        let source = if name.contains('/') { name.clone() } else { format!("hashicorp/{}", name) };
        provider_sources.insert(name.clone(), source);
        provider_versions.insert(name, ver);
    }
    for p in &tool_config.azure_providers {
        let (name, ver) = ToolConfig::parse_provider_string_with_default(p, &def_ver);
        let source = if name.contains('/') { name.clone() } else { "hashicorp/azurerm".to_string() };
        provider_sources.insert(name.clone(), source);
        provider_versions.insert(name, ver);
    }
    for p in &tool_config.alibaba_providers {
        let (name, ver) = ToolConfig::parse_provider_string_with_default(p, &def_ver);
        provider_sources.insert(name.clone(), "aliyun/alicloud".to_string());
        provider_versions.insert(name, ver);
    }
    (provider_sources, provider_versions)
}



/// A relative estate path that already names `yaml_dir`, and the bare form it should have
/// been. Paths resolve INSIDE `yaml_dir`, so `estate_path` joins it a second time: naming it
/// yourself writes `yaml/yaml/x.satz`, which every later command misses because they all look
/// in `yaml/`. Returns `None` when the path is absolute, or does not start with the directory.
fn redundant_yaml_dir(estate: &str, yaml_dir: &str) -> Option<String> {
    if std::path::Path::new(estate).is_absolute() {
        return None;
    }
    // segment by segment, not by string: the configured directory reaches here as
    // `./yaml` as often as `yaml`, and a textual prefix misses that
    let parts = |s: &str| -> Vec<String> {
        std::path::Path::new(s)
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(x) => Some(x.to_string_lossy().to_string()),
                _ => None,
            })
            .collect()
    };
    let dir = parts(yaml_dir);
    let est = parts(estate);
    let last = dir.last()?;
    if est.len() < 2 || &est[0] != last {
        return None;
    }
    Some(est[1..].join("/"))
}

/// Resolve an estate argument: absolute stays as given; a relative path that
/// exists from the current directory is taken as given too (the runbooks'
/// long-standing `yaml/X.satz` form, which unconditional yaml_dir-prefixing
/// turned into `yaml/yaml/X.satz → not found`); otherwise it is looked up
/// inside yaml_dir. When both exist, the current-directory file wins and the
/// shadowing is named.
/// The one estate in `yaml_dir`, for a command whose estate argument is optional: a
/// `.satz` file whose header is `estate`. None, or more than one, is refused naming them.
/// The estate a flag names, read as every estate argument is, or the one estate in yaml_dir.
fn named_or_sole_estate(estate: Option<String>, runtime_config: &ToolConfig) -> Result<PathBuf, String> {
    match estate {
        Some(e) => Ok(estate_path(PathBuf::from(e), runtime_config)),
        None => sole_estate(Path::new(&runtime_config.yaml_dir)),
    }
}

fn sole_estate(yaml_dir: &Path) -> Result<PathBuf, String> {
    let entries = std::fs::read_dir(yaml_dir).map_err(|e| format!("{}: {} — name the estate", yaml_dir.display(), e))?;
    let mut found: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("satz"))
        .filter(|p| std::fs::read_to_string(p).ok().and_then(|t| satz_core::satz::parse(&t).ok()).is_some_and(|f| f.estate.is_some() && !f.is_pack))
        .collect();
    found.sort();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(format!("{} holds no estate — name the estate", yaml_dir.display())),
        _ => Err(format!(
            "{} holds {} estates — name one: {}",
            yaml_dir.display(),
            found.len(),
            found.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
        )),
    }
}

pub(crate) fn estate_path(estate: PathBuf, runtime_config: &ToolConfig) -> PathBuf {
    if estate.is_absolute() {
        return estate;
    }
    if estate.exists() {
        let in_yaml_dir = PathBuf::from(&runtime_config.yaml_dir).join(&estate);
        if in_yaml_dir.exists() && crate::fsx::canonicalize(&in_yaml_dir).ok() != crate::fsx::canonicalize(&estate).ok() {
            eprintln!(
                "note: using ./{} (a different {} also exists inside yaml_dir)",
                estate.display(),
                in_yaml_dir.display()
            );
        }
        return estate;
    }
    PathBuf::from(&runtime_config.yaml_dir).join(estate)
}

/// The estate as a command takes it: what an operator types for this path, which is what
/// a message's `fix` line has to name for the line to run.
///
/// `estate_path` resolves a relative name inside `yaml_dir`, so the way back is to drop
/// that prefix; a path that does not lie under it — an absolute one, or one given from
/// another directory — is already what was typed. The file name alone is wrong for an
/// estate in a subdirectory: `yaml/pk/e.satz` is `satz adopt pk/e.satz`, and `satz adopt
/// e.satz` finds nothing.
pub(crate) fn estate_as_typed(estate: &Path, runtime_config: &ToolConfig) -> String {
    let bare = |p: &Path| p.strip_prefix(".").unwrap_or(p).to_path_buf();
    let estate = bare(estate);
    let yaml_dir = bare(Path::new(&runtime_config.yaml_dir));
    estate.strip_prefix(&yaml_dir).unwrap_or(&estate).to_string_lossy().into_owned()
}

/// Which estate a live import runs as, from the two flags that name one:
/// `--into`, which also writes the delta into it, and `--as`, which borrows the
/// identity alone and writes a new file. `None` is the answer when neither is
/// given: the sweep has no estate to be and reads as the caller's own
/// sign-in, which is what an organization must allow for the bare form to
/// work. clap refuses the two flags together, so the order here settles nothing.
fn import_binds_to(into: Option<PathBuf>, as_estate: Option<PathBuf>) -> Option<PathBuf> {
    into.or(as_estate)
}

/// As whom a live import given an estate reads the scope, from what the estate
/// impersonates (`target`, `estate_impersonation_target`) and `--no-impersonate`.
///
/// `--as` exists to borrow the estate account, so an `--as` that
/// borrows none is refused: a local-mode estate impersonates nobody, and
/// `--no-impersonate` keeps the run off the account — either way the sweep would
/// read as the caller, which the bare form already does. `--into` writes into the
/// estate, and runs as whatever the estate runs as: its account, or the caller's
/// sign-in for a local-mode estate or under `--no-impersonate`, said as such.
fn sweep_identity(
    estate: &Path,
    target: Option<String>,
    no_impersonate: bool,
    as_only: bool,
) -> Result<crate::discovery::SweepIdentity, String> {
    use crate::discovery::SweepIdentity;
    let named = estate.display().to_string();
    let refused = |why: &str, instead: &str| {
        format!(
            "--as {}: {}, so the sweep would read as yourself, signed in, while naming the estate. \
             Drop --as to sweep as your own sign-in{}. Nothing was swept.",
            named, why, instead
        )
    };
    match (target, no_impersonate) {
        (None, _) if as_only => Err(refused("the estate runs in local mode and impersonates no service account", "")),
        (Some(_), true) if as_only => Err(refused(
            "--no-impersonate keeps the run off the service account the estate names",
            ", or drop --no-impersonate to read the scope as that account",
        )),
        (None, _) => Ok(SweepIdentity::LocalMode { estate: named }),
        (Some(_), true) => Ok(SweepIdentity::NoImpersonate { estate: named }),
        (Some(account), false) => Ok(SweepIdentity::Estate { account, estate: named }),
    }
}

/// The organization an estate is bound to — its `customer_organization_id` — which
/// every live import given the estate checks the swept scope against. Refused
/// when the estate binds none, because the check then has nothing to compare.
fn estate_organization(estate: &Path, runtime_config: &ToolConfig) -> Result<String, Box<dyn std::error::Error>> {
    let params = satz_estate_params(estate, &runtime_config.include_dirs)?;
    params
        .get("customer_organization_id")
        .and_then(|v| match v {
            serde_yaml::Value::String(s) => Some(s.clone()),
            serde_yaml::Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .map(|o| o.trim_start_matches("organizations/").to_string())
        .filter(|o| !o.is_empty())
        .ok_or_else(|| {
            format!(
                "{} binds no customer_organization_id, so satz cannot tell whether the scope is inside the organization the estate is bound to. \
                 Bind it in the estate's params. Nothing was swept.",
                estate.display()
            )
            .into()
        })
}

/// The estate's infrastructure project — its `infra_project_name` — or `None` when
/// it binds none, as a local-mode estate may.
fn estate_infra_project(estate: &Path, runtime_config: &ToolConfig) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let params = satz_estate_params(estate, &runtime_config.include_dirs)?;
    Ok(params.get("infra_project_name").and_then(|v| v.as_str()).map(str::to_string).filter(|p| !p.is_empty()))
}

/// Configure the identity live estate commands run as: on a
/// `deployment_mode = "cloud"` estate, the estate account
/// (`{svc_iac_account}@{infra_project_name}.iam.gserviceaccount.com` — the
/// emitter's own provider rule), exactly what `tofu` applies with, so the
/// human needs no organization-wide read roles. Local mode and `--no-impersonate`
/// stay on the signed-in person. Bootstrap never calls this: before the bootstrap
/// the estate account does not exist.
///
/// THE RULE: post-init, anything that reads or writes a customer's estate runs
/// as that estate's service account. The exceptions are deliberate and few —
/// bare `whoami` (it asks about the human; given an estate it binds like
/// everything else), `bootstrap` and `init` (no SA exists yet), and
/// `map-types` (no sign-in at all). A live command that calls neither this
/// nor `disable_impersonation` runs as the human by accident, which is what
/// `the_estate_commands_are_the_ones_that_bind` gates.
///
/// Errors, binding nothing, when the estate's identity cannot be derived — see
/// `estate_impersonation_target` — and when the process is already acting as a
/// different estate — see `gcp::configure_impersonation`.
///
/// Hands back WHO it bound, for the caller that has to tell a child process the
/// same answer: `import --into --generate-unmapped` writes it into the provider
/// block `tofu` reads with. `None` is the signed-in person — a local-mode estate, or
/// `--no-impersonate`, which outranks the estate.
fn configure_estate_impersonation(
    input_path: &Path,
    runtime_config: &ToolConfig,
) -> Result<Option<String>, String> {
    let target = estate_impersonation_target(input_path, runtime_config)?;
    crate::gcp::configure_impersonation(target.clone())?;
    Ok(target.filter(|_| !crate::gcp::impersonation_disabled()))
}

/// WHICH service account an estate's live calls run as — the derivation alone,
/// with nothing bound. `None` is an answer: a local-mode estate impersonates
/// nothing.
///
/// An estate whose params cannot be read, or whose `deployment_mode` the transpile
/// refuses, has no answer, and the error says why. Every caller refuses on it: a
/// command that ran on regardless would run as whoever is signed in.
///
/// The CLI binds it for the process; `satz mcp` scopes it to one call, because
/// it works through estates in turn. Both need the same answer, and deriving it
/// in one place is what keeps them from disagreeing.
pub(crate) fn estate_impersonation_target(
    input_path: &Path,
    runtime_config: &ToolConfig,
) -> Result<Option<String>, String> {
    Ok(estate_declaration(input_path, input_path.display().to_string(), runtime_config)?
        .impersonation_target()
        .map(str::to_string))
}

/// What an estate declares about its identity — its `deployment_mode` and its estate
/// account — read off its params. `named` is the estate as the operator
/// named it, which is what `whoami` repeats in the `satz migrate` it suggests.
///
/// Refused, naming the estate and the reason, when its params cannot be read or it
/// binds a mode the transpile refuses.
pub(crate) fn estate_declaration(
    input_path: &Path,
    named: String,
    runtime_config: &ToolConfig,
) -> Result<crate::gcp::identity::EstateDeclaration, String> {
    let refused = |e: String| format!("{} — satz cannot tell which identity this estate runs as, and runs nothing for it", e);
    // a read or parse error names the file and the line already; an `unknown param` gets
    // what the pack graph says about it, as the transpile's own refusal does — most often a
    // pack whose provider is off, which is the one thing that makes the refusal fixable
    let src = fsx::read_to_string(input_path).map_err(|e| refused(format!("{}: {}", input_path.display(), e)))?;
    let loader = satz_loader(input_path, &runtime_config.include_dirs);
    let env = satz_core::pipeline::estate_params(&input_path.to_string_lossy(), &src, &loader).map_err(|e| {
        let graph = crate::pack_graph::shipped(Path::new(&runtime_config.presets_dir));
        let hinted = crate::preset_lines::hinted(
            e,
            &graph,
            &input_path.to_string_lossy(),
            &estate_as_typed(input_path, runtime_config),
            &src,
            &runtime_config.validation_level,
        );
        refused(hinted.to_string())
    })?;
    crate::gcp::identity::EstateDeclaration::from_env(named, &env).map_err(|e| {
        // at the line the estate binds it on — at none when a pack binds it, as the transpile says it
        let at = crate::findings::param_line(&src, "deployment_mode").map(|l| format!(":{}", l)).unwrap_or_default();
        refused(format!("{}{}: {}", input_path.display(), at, e))
    })
}

/// What `satz migrate` changes in an estate file to switch its deployment mode.
struct ModeSwitch {
    /// the mode the estate runs in now
    from: String,
    to: String,
    before: String,
    /// the file with `deployment_mode` bound to `to`; `None` when it runs in `to` already
    after: Option<String>,
}

/// The mode an estate runs in is read as the emitter and `whoami` read it — its
/// `deployment_mode`, `local` when it declares none — and the switch binds the new one in
/// the estate's own `params {}`: the value is replaced where the estate binds it, and the
/// line is added where the mode came from a pack's default or from nowhere. `to` is
/// `mode`, or the other of `local` and `cloud`.
fn mode_switch(
    input_path: &Path,
    runtime_config: &ToolConfig,
    mode: Option<String>,
) -> Result<ModeSwitch, Box<dyn std::error::Error>> {
    let before = fsx::read_to_string(input_path)?;
    let from = estate_declaration(input_path, input_path.display().to_string(), runtime_config)?.mode;
    let to = mode.unwrap_or_else(|| if from == "local" { "cloud" } else { "local" }.to_string());
    if from == to {
        return Ok(ModeSwitch { from, to, before, after: None });
    }
    // the mode the estate would run in is judged by the transpile's reader before the file
    // is touched: cloud mode without `svc_iac_account` and `infra_project_name` is refused
    let (_, mut env) = satz_estate_env(input_path, &runtime_config.include_dirs)?;
    env.insert("deployment_mode".to_string(), serde_yaml::Value::String(to.clone()));
    crate::emitter::deployment_mode(&env).map_err(|e| {
        format!("{}: {} — the estate stays in {} mode, and nothing was changed", input_path.display(), e, from)
    })?;
    let after =crate::interview::bind(&before, "deployment_mode", &serde_yaml::Value::String(to.clone()))
        .map_err(|e| format!("{}: deployment_mode cannot be written: {}", input_path.display(), e))?;
    Ok(ModeSwitch { from, to, before, after: Some(after) })
}

/// The parameter table of a `.satz` estate, keyed the way the estate spells a
/// param: `snake_case`, the transpile's own names.
pub(crate) fn satz_estate_params(
    input: &Path,
    include_dirs: &[String],
) -> Result<HashMap<String, serde_yaml::Value>, Box<dyn std::error::Error>> {
    Ok(satz_estate_env(input, include_dirs)?.1.into_iter().collect())
}

/// The source of a `.satz` estate and its parameter table as the transpile reads it:
/// snake_case, every `use`d pack's defaults under the estate's own bindings.
fn satz_estate_env(
    input: &Path,
    include_dirs: &[String],
) -> Result<(String, satz_core::pipeline::Env), Box<dyn std::error::Error>> {
    let src = fsx::read_to_string(input)?;
    let loader = satz_loader(input, include_dirs);
    let env = satz_core::pipeline::estate_params(&input.to_string_lossy(), &src, &loader)?;
    Ok((src, env))
}

/// Resolve a `use` path the way the compiler does: beside the using file first,
/// then the configured include dirs.
pub(crate) fn satz_loader(
    input: &Path,
    include_dirs: &[String],
) -> impl Fn(&str) -> Result<String, String> {
    let base_dir = input.parent().unwrap_or(Path::new(".")).to_path_buf();
    let dirs = include_dirs.to_vec();
    move |p: &str| -> Result<String, String> {
        let mut candidates = vec![base_dir.join(p)];
        candidates.extend(dirs.iter().map(|d| Path::new(d).join(p)));
        for c in candidates {
            if c.exists() {
                return std::fs::read_to_string(&c).map_err(|e| e.to_string());
            }
        }
        Err(format!("use \"{}\": file not found", p))
    }
}

/// The organization policies a `.satz` estate declares, read off the folded IR.
///
/// Runs the full generation so the answer is exactly what `transpile` would
/// write — a policy suppressed or lost to a conflict must not show up as
/// desired. `tool_config` only feeds providers.tf, which is discarded here, so
/// the runtime config stands in for it.
pub(crate) fn satz_org_policy_bodies(
    input: &Path,
    runtime_config: &ToolConfig,
) -> Result<Vec<(String, serde_yaml::Value)>, Box<dyn std::error::Error>> {
    Ok(pipeline_b_generate(input, runtime_config, runtime_config)?.org_policies)
}

/// The written files as sorted lines, for comparing two transpiles of one estate.
/// `findings` is whether its messages print: a run that transpiles one estate several
/// times prints them once. `prerequisites` is what that transpile does with a missing role or API: `merge-presets`,
/// which writes those at its end, passes `Quiet`, so a transpile before that step does not
/// refuse on the gap the step is there to close.
pub(crate) fn transpile_sorted_b(
    input: &Path,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
    prerequisites: PrerequisiteFindings,
    findings: FindingsOutput,
) -> Result<String, Box<dyn std::error::Error>> {
    let out = pipeline_b_compile(input, tool_config, &leaving_questions_open(runtime_config), prerequisites, findings)?;
    fn sorted(s: &str) -> String {
        let mut lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
        lines.sort_unstable();
        lines.join("\n")
    }
    let mut sections: Vec<String> = [&out.main_tf, &out.imports_tf, &out.variables_tf, &out.tfvars].iter().map(|s| sorted(s)).collect();
    // The interface, when there is one — an estate that exports nothing keeps its snapshot.
    if let Some(i) = &out.interface {
        sections.push(i.root_outputs_tf());
        for m in i.modules() {
            for (name, content) in i.module_files(&m) {
                sections.push(format!("{}/{}/{}\n{}", m, crate::interface::HCL_DIR, name, content));
            }
        }
    }
    Ok(sections.join("\n---\n"))
}




/// Resolve a user-supplied path against the directory that owns its kind — estates against
/// `yaml_dir`, schemas against `schema_dir` — leaving absolute paths untouched.
///
/// Relative paths are never interpreted against the caller's working directory, so a
/// command behaves identically wherever it is run from. `base` must already be resolved
/// from config.toml's directory, i.e. come from `runtime_config`, not `tool_config`.
/// Human-readable output (reports, diffs) deliberately does not use this — those land in
/// the working directory, where the caller is looking.
pub(crate) fn resolve_against(base: &str, path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        PathBuf::from(base).join(path)
    }
}

/// `presets_dir` must come from `runtime_config` so `--config <dir>/config.toml` is honored.
/// No fallback to pre-presets_dir layouts — if the library is not where the config says,
/// this fails visibly rather than quietly reading from a legacy location.
fn load_import_config(
    path: Option<PathBuf>,
    tool_config: &ToolConfig,
    presets_dir: &str,
) -> Result<Option<ImportConfig>, Box<dyn std::error::Error>> {
    let config_path = if let Some(p) = path {
        resolve_against(presets_dir, p)
    } else if let Some(p_str) = &tool_config.import_config {
        resolve_against(presets_dir, PathBuf::from(p_str))
    } else {
        // `get-presets` writes the presets library to presets_dir (beside config.toml).
        let default = resolve_against(presets_dir, PathBuf::from("import-config.yaml"));
        if default.exists() {
            default
        } else {
            return Ok(None);
        }
    };

    if !config_path.exists() {
         return Err(format!("import configuration file not found at: {}", config_path.display()).into());
    }

    let content = fsx::read_to_string(&config_path)?;
    let mut config: ImportConfig = serde_yaml::from_str(&content)?;
    // the generated field maps ride in a sibling file so the hand-maintained
    // rows (and their comments) are never rewritten by a generator
    let type_map_path = config_path.with_file_name("type-map.yaml");
    if type_map_path.exists() {
        let maps: std::collections::BTreeMap<String, crate::align::TypeMap> =
            serde_yaml::from_str(&fsx::read_to_string(&type_map_path)?)
                .map_err(|e| format!("{}: {}", type_map_path.display(), e))?;
        for (t, tm) in maps {
            if let Some(row) = config.resource_types.get_mut(&t) {
                if !tm.map.is_empty() {
                    // the generated rows join the hand-maintained ones, which
                    // win where both name a field: the table is where a wrong
                    // alignment is corrected, and a refresh never undoes that
                    let mut merged = tm.map;
                    merged.extend(row.map.take().unwrap_or_default());
                    row.map = Some(merged);
                }
            }
        }
    }
    Ok(Some(config))
}

/// Is this invocation asking for the ROOT help, and in the long form? `Some(true)`
/// for `--help`, `Some(false)` for `-h` and for `satz help`, `None` for everything
/// else — including `satz help transpile` and `satz transpile --help`, which clap
/// answers itself.
///
/// The test is "no argument names a command", and the value of an option is not
/// an argument for this purpose: `satz --config plan --help` asks for the root
/// help about a directory called `plan`, not for `plan`'s. Which options take a
/// value is read off the command rather than listed here. Bare `satz` is not a
/// root-help request at all — it parses, and the `None` command arm prints the
/// same help afterwards.
fn root_help_request() -> Option<bool> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut cmd = Cli::command();
    cmd.build();
    let names: std::collections::HashSet<String> = cmd
        .get_subcommands()
        .filter(|s| s.get_name() != "help")
        .flat_map(|s| {
            std::iter::once(s.get_name().to_string())
                .chain(s.get_all_aliases().map(|a| a.to_string()))
        })
        .collect();
    let takes_value: std::collections::HashSet<String> = cmd
        .get_arguments()
        .filter(|a| a.get_num_args().is_none_or(|n| n.takes_values()))
        .filter_map(|a| a.get_long())
        .map(|l| format!("--{l}"))
        .collect();

    let mut skip_next = false;
    for arg in &argv {
        if std::mem::take(&mut skip_next) {
            continue;
        }
        // `--config=x` carries its value; `--config x` eats the token after it
        if takes_value.contains(arg) {
            skip_next = true;
            continue;
        }
        if names.contains(arg) {
            return None;
        }
    }
    if argv.iter().any(|a| a == "--help") {
        return Some(true);
    }
    if argv.iter().any(|a| a == "-h") || argv.first().is_some_and(|a| a == "help") {
        return Some(false);
    }
    None
}

/// One group of `COMMAND_GROUPS`, rendered BY clap so the block matches the rest
/// of the help in styling and wrapping — down to the `[aliases: …]` suffix the
/// org-policy commands carry. The heading is clap's too: a
/// `subcommand_help_heading` over an `{all-args}` template that has no args to
/// print, which is what keeps it bold on a terminal and plain in a pipe.
///
/// The one adjustment to the clones is `display_order`. `write_subcommands`
/// orders by `(display_order, name)` and every command defaults to the same 999,
/// so without it a group would come out alphabetical instead of in the order the
/// table names it.
///
/// Each group aligns to its own widest name rather than to the widest in the
/// whole CLI. The heading already separates the blocks, so the column need not be
/// shared, and not sharing it buys the short groups back the ~20 characters that
/// `export-organizational-policies` would otherwise cost every one of them.
fn print_group_block(heading: &'static str, names: &[&'static str], subcommands: &[clap::Command]) {
    let mut block = clap::Command::new("satz")
        .help_template("{all-args}")
        .subcommand_help_heading(heading)
        .max_term_width(110)
        // no `help` command and no `-h` of its own: this throwaway exists to render
        // one Commands block, and either would add an Options section under it
        .disable_help_subcommand(true)
        .disable_help_flag(true);
    for (order, name) in names.iter().enumerate() {
        let sub = subcommands
            .iter()
            .find(|s| s.get_name() == *name)
            .unwrap_or_else(|| panic!("COMMAND_GROUPS names `{name}`, which is not a satz command"));
        block = block.subcommand(sub.clone().display_order(order));
    }
    let _ = block.print_help();
    println!();
}

/// `satz`, `satz -h`, `satz --help` and `satz help`: the help clap would print,
/// with the one flat list of thirty commands replaced by the groups of
/// `COMMAND_GROUPS`.
///
/// Printed in three parts rather than assembled into one template, because clap
/// 4 can express neither half of this: a subcommand has no help heading to set
/// (only `subcommand_help_heading`, which renames the single `Commands:` block
/// as a whole), and `{options}` in a template deliberately flattens the
/// `Global options` heading away. So head and tail are printed by clap off two
/// throwaway copies and the groups go between them. The tail copy hides every
/// subcommand — that is what makes `{all-args}` skip the flat list while still
/// printing `Options:` and `Global options:` natively — and it is local to this
/// function, so parsing, shell completion and clap's did-you-mean suggestions
/// never see a hidden command.
fn print_root_help(long: bool) {
    let mut canonical = Cli::command();
    canonical.build(); // `help` is generated here, and `COMMAND_GROUPS` lists it
    let subcommands: Vec<clap::Command> = canonical.get_subcommands().cloned().collect();

    // the about and the usage line, off an untouched copy so usage keeps [COMMAND]
    let mut head =
        Cli::command().help_template("{before-help}{about-with-newline}\n{usage-heading} {usage}\n");
    let _ = if long { head.print_long_help() } else { head.print_help() };
    println!();

    for (heading, names) in COMMAND_GROUPS {
        print_group_block(heading, names, &subcommands);
    }

    let mut tail = Cli::command()
        .help_template("{all-args}{after-help}")
        .disable_help_subcommand(true)
        .mut_subcommands(|s| s.hide(true));
    let _ = if long { tail.print_long_help() } else { tail.print_help() };
    println!();
}

/// The CLI as it parses and as a command's help shows it: the global options hidden
/// below the root. clap copies every global option into every command, so
/// `satz transpile --help` repeated the options that belong to `satz` itself under
/// each command. They are listed once, by `satz --help`, and still parse after any
/// command — hiding changes the help and nothing else.
///
/// clap copies a global option into a command only when the command has no option
/// of that id yet, so each command is given a HIDDEN copy before the build. Hiding
/// the copies after the build is not possible: a built command's name lookup is
/// computed once, and re-adding an option moves it.
fn cli_command() -> clap::Command {
    fn hide_below(cmd: clap::Command, globals: &[clap::Arg]) -> clap::Command {
        cmd.mut_subcommands(|mut sub| {
            for global in globals {
                if sub.get_arguments().all(|a| a.get_id() != global.get_id()) {
                    sub = sub.arg(global.clone());
                }
            }
            hide_below(sub, globals)
        })
    }
    let cmd = Cli::command();
    let globals: Vec<clap::Arg> =
        cmd.get_arguments().filter(|a| a.is_global_set()).map(|a| a.clone().hide(true)).collect();
    hide_below(cmd, &globals)
}

/// `satz --verbose` with no command: the grouped root help, then every command's
/// own help, walked in `COMMAND_GROUPS` order so the long form reads like the
/// short one.
fn print_recursive_help(long: bool) {
    print_root_help(long);
    println!();

    let canonical = cli_command();
    let subcommands: Vec<clap::Command> = canonical.get_subcommands().cloned().collect();
    // the rule matches what clap wraps to: the terminal, capped like max_term_width
    let width = terminal_size::terminal_size().map(|(w, _)| w.0 as usize).unwrap_or(100).min(110);

    for name in COMMAND_GROUPS.iter().flat_map(|(_, names)| names.iter()) {
        // `help` would print the very thing we are already inside
        if *name == "help" {
            continue;
        }
        let Some(mut sub) = subcommands.iter().find(|s| s.get_name() == *name).cloned() else {
            continue;
        };
        println!("\n{}", "=".repeat(width));
        println!("COMMAND: {name}");
        println!("{}\n", "=".repeat(width));
        let _ = if long { sub.print_long_help() } else { sub.print_help() };
        println!();
    }
}


use crate::github::DOCS_URL;




/// `--html-help`: the documentation site, at the section of the invoked
/// command when the README has one (`id="cmd-<name>"`, stamped by
/// `scripts/build-site.py`), else the front page — said, not assumed.
/// `satz fmt`: every `.satz` under the given paths, rewritten in its canonical
/// layout — or, with `--check`, named when it is not. `*.diff.satz` files are
/// unified diffs and are skipped.
/// `fmt` takes PATHS — files, directories, several at once — and resolves no estate
/// name: it formats the whole tree, packs and library files included, most of which lie
/// outside `yaml_dir`, and it rewrites in place, so the file it touches is the one named.
/// A name that only exists inside `yaml_dir` is therefore not taken; the refusal says so
/// and names the path that works (ADR 0049).
fn run_fmt(paths: &[PathBuf], check: bool, stdin: bool, yaml_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if stdin {
        let mut src = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut src)?;
        print!("{}", satz_core::fmt::format(&src).map_err(|e| format!("fmt: <stdin>: {}", e))?);
        return Ok(());
    }
    if paths.is_empty() {
        return Err("fmt: name the files or directories to format (or --stdin)".into());
    }
    fn collect(p: &Path, yaml_dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
        if p.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(p)?.map(|e| e.map(|e| e.path())).collect::<Result<_, _>>()?;
            entries.sort();
            for e in entries {
                collect(&e, yaml_dir, out)?;
            }
        } else if p.is_file() {
            let name = p.to_string_lossy();
            if name.ends_with(".satz") && !name.ends_with(".diff.satz") {
                out.push(p.to_path_buf());
            }
        } else {
            let in_yaml_dir = yaml_dir.join(p);
            let where_it_is = if p.is_relative() && in_yaml_dir.is_file() {
                format!(" — {} is there: name it, or a directory to walk", in_yaml_dir.display())
            } else {
                String::new()
            };
            return Err(format!(
                "fmt: {}: no such file or directory. fmt takes paths, and resolves no estate name inside {}{}",
                p.display(),
                yaml_dir.display(),
                where_it_is
            )
            .into());
        }
        Ok(())
    }
    let mut files = Vec::new();
    for p in paths {
        collect(p, yaml_dir, &mut files)?;
    }
    if files.is_empty() {
        return Err("fmt: no .satz file under the given paths".into());
    }
    let mut errors = Vec::new();
    let mut changed = Vec::new();
    for f in &files {
        let src = std::fs::read_to_string(f)?;
        match satz_core::fmt::format(&src) {
            Err(e) => errors.push(format!("{}: {}", f.display(), e)),
            Ok(out) if out == src => {}
            Ok(out) => {
                if !check {
                    fsx::write_verbatim(f, out)?;
                }
                changed.push(f.display().to_string());
            }
        }
    }
    if check {
        for c in &changed {
            println!("{}", c);
        }
    } else {
        for c in &changed {
            println!("fmt: rewrote {}", c);
        }
    }
    for e in &errors {
        eprintln!("{}", e);
    }
    let unchanged = files.len() - changed.len() - errors.len();
    if check {
        if !changed.is_empty() || !errors.is_empty() {
            return Err(format!(
                "fmt --check: {} file(s) not formatted, {} with errors, {} formatted — run `satz fmt` on them",
                changed.len(),
                errors.len(),
                unchanged
            )
            .into());
        }
        println!("fmt --check: OK — {} file(s) formatted", files.len());
    } else {
        println!("fmt: {} file(s) rewritten, {} already formatted", changed.len(), unchanged);
        if !errors.is_empty() {
            return Err(format!("fmt: {} file(s) could not be formatted", errors.len()).into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod fmt_arguments {
    //! `fmt` takes paths, not estate names (ADR 0049), and the refusal is where that is
    //! said: it used to report "no such file or directory" for a name every other command
    //! resolves, leaving the reader to guess that this one resolves differently.
    use super::*;

    #[test]
    fn a_bare_estate_name_is_refused_with_the_path_that_works() {
        let dir = std::env::temp_dir().join(format!("satz-fmt-args-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("yaml")).unwrap();
        let yaml_dir = dir.join("yaml");
        let estate = yaml_dir.join("e.satz");
        std::fs::write(&estate, "estate e\n").unwrap();

        let said = run_fmt(&[PathBuf::from("e.satz")], true, false, &yaml_dir).unwrap_err().to_string();
        assert!(said.contains("fmt takes paths, and resolves no estate name inside"), "{said}");
        assert!(said.contains(&estate.display().to_string()), "the path that works is named: {said}");

        // a name nothing holds says the same about `fmt` and names no path
        let said = run_fmt(&[PathBuf::from("absent.satz")], true, false, &yaml_dir).unwrap_err().to_string();
        assert!(said.contains("fmt takes paths") && !said.contains("is there"), "{said}");

        // and the path itself formats
        run_fmt(std::slice::from_ref(&estate), true, false, &yaml_dir).expect("the estate is formatted");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// `review-preset` and `review-pack`: one review, judged by the bar the command names.
fn run_review(
    pack: &Path,
    against: Option<&Path>,
    bar: crate::review_pack::Bar,
    format: OutFormat,
    out: PathBuf,
    tool_config: &ToolConfig,
    runtime_config: &ToolConfig,
) -> Result<(), Box<dyn std::error::Error>> {
    let out = crate::out::target(out, format)?;
    let review = crate::review_pack::review(pack, against, bar, tool_config, runtime_config)?;
    let text = match format {
        OutFormat::Json => serde_json::to_string_pretty(&review)?,
        _ => crate::review_pack::render(&review, crate::out::width(&out)),
    };
    let what = format!(
        "{} message(s) on {}",
        review.findings.len(),
        pack.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()
    );
    write_report(&out, text.as_bytes(), &what)?;
    if !review.passed() {
        std::process::exit(1);
    }
    Ok(())
}

fn open_html_help(subcommand: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    const DOCUMENTED: &[&str] = &[
        "init", "bootstrap", "transpile", "migrate", "import", "update-schema", "get-presets", "require",
        "report-compliance", "merge-presets", "check-presets", "self-update", "open-readme", "completion",
        "scan-plan", "generate-migration", "run-actions", "update-prerequisites", "review-preset", "fmt", "lsp",
    ];
    match subcommand {
        Some(cmd) if DOCUMENTED.contains(&cmd) => open_url(&format!("{}#cmd-{}", DOCS_URL, cmd)),
        Some(cmd) => {
            println!("no dedicated section for `{}` in the README yet — opening the command table", cmd);
            open_url(&format!("{}#cli-usage", DOCS_URL))
        }
        None => open_url(DOCS_URL),
    }
}




/// Best-effort detection of the user's shell when none is passed to `completion`.
/// Prefers `$SHELL`; falls back to zsh on macOS (its default login shell) and
/// PowerShell on Windows. Returns an error elsewhere so the user passes one.
fn detect_default_shell() -> Result<String, Box<dyn std::error::Error>> {
    if cfg!(windows) {
        return Ok("powershell".to_string());
    }
    if let Ok(shell_path) = std::env::var("SHELL") {
        if let Some(name) = Path::new(&shell_path).file_name().and_then(|s| s.to_str()) {
            match name {
                "zsh" => return Ok("zsh".to_string()),
                "bash" => return Ok("bash".to_string()),
                "fish" => return Ok("fish".to_string()),
                _ => {}
            }
        }
    }
    if cfg!(target_os = "macos") {
        return Ok("zsh".to_string());
    }
    Err("Could not detect your shell from $SHELL. \
         Pass one explicitly: satz completion <bash|zsh|fish|powershell>"
        .into())
}

fn run_completion(shell_str: &str, install: bool) -> Result<(), Box<dyn std::error::Error>> {
    use clap::CommandFactory;
    use clap_complete::{generate, Shell};
    use std::str::FromStr;

    let shell = Shell::from_str(shell_str)
        .map_err(|_| format!("Unknown shell '{}'. Supported shells: bash, zsh, fish, powershell", shell_str))?;

    let mut cmd = Cli::command();
    let bin_name = "satz";

    if install {
        let (path, post_install_msg) = completion_install_path(shell)?;
        if let Some(parent) = path.parent() {
            fsx::create_dir_all(parent)?;
        }
        let mut script = Vec::new();
        generate(shell, &mut cmd, bin_name, &mut script);
        fsx::write(&path, script)?;
        println!("Completion script installed to: {}", path.display());
        if let Some(msg) = post_install_msg {
            println!("{}", msg);
        }
    } else {
        generate(shell, &mut cmd, bin_name, &mut std::io::stdout());
    }

    Ok(())
}


fn completion_install_path(shell: CompletionShell) -> Result<(PathBuf, Option<String>), Box<dyn std::error::Error>> {
    use clap_complete::Shell;
    let home = std::env::var("HOME").unwrap_or_else(|_| "~".to_string());
    let (path, msg): (PathBuf, Option<String>) = match shell {
        Shell::Bash => (
            PathBuf::from(format!("{}/.local/share/bash-completion/completions/satz", home)),
            Some("Ensure bash-completion is installed and sourced in your ~/.bashrc".to_string()),
        ),
        Shell::Zsh => (
            PathBuf::from(format!("{}/.zsh/completions/_satz", home)),
            Some("Ensure ~/.zsh/completions is in your fpath — add to ~/.zshrc:\n  fpath=(~/.zsh/completions $fpath)\n  autoload -Uz compinit && compinit".to_string()),
        ),
        Shell::Fish => (
            PathBuf::from(format!("{}/.config/fish/completions/satz.fish", home)),
            None,
        ),
        Shell::PowerShell => {
            let userprofile = std::env::var("USERPROFILE").unwrap_or_else(|_| home.clone());
            (
                PathBuf::from(format!(r"{}\Documents\PowerShell\Completions\satz.ps1", userprofile)),
                Some("Add to your $PROFILE:\n  . \"$env:USERPROFILE\\Documents\\PowerShell\\Completions\\satz.ps1\"".to_string()),
            )
        },
        _ => return Err(format!("Unsupported shell: {:?}", shell).into()),
    };
    Ok((path, msg))
}

#[cfg(test)]
mod command_groups {
    //! `COMMAND_GROUPS` is what `satz --help` prints, and nothing about it is
    //! derived: a command lands in a group because the table says so. So the one
    //! thing that can go wrong is the table falling behind the CLI — a new
    //! command that no group names would simply not be printed, and a help page
    //! that quietly omits a command is worse than one that never grouped at all.
    //! These tests make that a build failure instead of a discovery.

    use super::*;
    use std::collections::BTreeSet;

    fn declared() -> Vec<&'static str> {
        COMMAND_GROUPS.iter().flat_map(|(_, names)| names.iter().copied()).collect()
    }

    /// Which identity a command's Google API calls run as.
    ///
    /// This exists because the boundary used to be implicit — five call sites of
    /// `configure_estate_impersonation` — and two commands fell outside it by
    /// accident rather than by decision: `import --into` ran `adopt`'s exact read
    /// path as the human, and every MCP tool did too.
    #[derive(Debug, PartialEq)]
    enum Identity {
        /// Binds the estate account, as `tofu` applies with.
        EstateSa,
        /// Deliberately the signed-in person. The reason is the point of the entry.
        Human(&'static str),
        /// satz itself calls no Google API. It may still shell out to `tofu` or
        /// Checkov, or talk to GitHub — neither is a Google sign-in.
        NoGoogleApi,
        /// `mcp` binds per tool call, from the estate each tool names.
        PerTool,
        /// The human by default, the estate's service account when the command
        /// is GIVEN an estate to answer for. One command, two questions.
        HumanOrEstate(&'static str),
        /// Calls no Google API of its own; a flag that runs `plan` or `apply`
        /// for the operator binds the estate's service account through the same
        /// site those two bind at.
        EstateSaWhenItRuns(&'static str),
    }

    /// EVERY command, classified. A new one fails `every_command_declares_an_identity`
    /// until it is listed here, which is the point: running as the wrong principal is
    /// not visible in output, in tests, or in a diff — only in an audit log, months later.
    const IDENTITIES: &[(&str, Identity)] = &[
        ("export-organizational-policies", Identity::EstateSa),
        ("diff-organizational-policies", Identity::EstateSa),
        ("report-organizational-policies", Identity::EstateSa),
        ("adopt-org-policies", Identity::EstateSa),
        ("report-compliance", Identity::EstateSa),
        ("adopt", Identity::EstateSa),
        // Two flags name an estate: `--into`, which writes the delta into it, and
        // `--as`, which only reads the scope as it. Either binds that estate's estate
        // account, which is the account that holds
        // `roles/cloudasset.viewer` on an organization satz set up. Given neither,
        // the sweep writes a NEW file and has no estate to be, exactly like `init`.
        // `--generate-unmapped` runs `tofu plan -generate-config-out` as whatever
        // the run is bound to: the provider block it writes carries the estate's
        // service account when one was named and impersonates nobody otherwise, so
        // the child reads the platform as the principal the sweep read it as.
        (
            "import",
            Identity::HumanOrEstate(
                "bare, the scope is read with the caller's own sign-in; given an estate — `--into` or `--as` — as that estate runs: its service account, or the caller's sign-in for a local-mode `--into` (an `--as` that lends no account is refused)",
            ),
        ),
        ("bootstrap", Identity::Human("the bootstrap — the estate account does not exist yet")),
        ("init", Identity::Human("derives the estate's values from the signed-in person before an estate exists")),
        (
            "whoami",
            Identity::HumanOrEstate(
                "bare, the question IS who the human is; given an estate, who that estate acts as",
            ),
        ),
        ("map-types", Identity::Human("Discovery documents are public — no sign-in at all")),
        ("mcp", Identity::PerTool),
        ("transpile", Identity::EstateSaWhenItRuns("only --plan/--apply reach an API, through run_tf")),
        ("update-prerequisites", Identity::NoGoogleApi),
        ("review-preset", Identity::NoGoogleApi),
        ("packs", Identity::NoGoogleApi),
        ("get-pack", Identity::NoGoogleApi),
        ("update-pack", Identity::NoGoogleApi),
        ("detach-pack", Identity::NoGoogleApi),
        ("publish-pack", Identity::NoGoogleApi),
        ("pack-source", Identity::NoGoogleApi),
        ("review-pack", Identity::NoGoogleApi),
        ("hcl-init", Identity::NoGoogleApi),
        ("interfaces", Identity::NoGoogleApi),
        ("check-request", Identity::NoGoogleApi),
        ("copy-interfaces", Identity::NoGoogleApi),
        // The API prerequisites check: as the identity the written provider impersonates,
        // which is the identity `tofu` is about to act as in the same directory.
        ("plan", Identity::EstateSa),
        ("apply", Identity::EstateSa),
        (
            "migrate",
            Identity::Human("--mode cloud assigns Groups Admin to the estate account, which cannot give itself an admin role"),
        ),
        ("scan-plan", Identity::NoGoogleApi),
        ("generate-migration", Identity::NoGoogleApi),
        ("run-actions", Identity::NoGoogleApi),
        ("get-presets", Identity::NoGoogleApi),
        ("merge-presets", Identity::NoGoogleApi),
        ("check-presets", Identity::NoGoogleApi),
        ("doc-presets", Identity::NoGoogleApi),
        ("preset-graph", Identity::NoGoogleApi),
        ("require", Identity::NoGoogleApi),
        ("prowler", Identity::NoGoogleApi),
        ("mcp-config", Identity::NoGoogleApi),
        ("fmt", Identity::NoGoogleApi),
        ("lsp", Identity::NoGoogleApi),
        ("silence", Identity::NoGoogleApi),
        ("questions", Identity::NoGoogleApi),
        ("interview", Identity::NoGoogleApi),
        ("presets", Identity::NoGoogleApi),
        ("check-consumer", Identity::NoGoogleApi),
        ("add-preset", Identity::NoGoogleApi),
        ("add-entry", Identity::NoGoogleApi),
        ("set-entry", Identity::NoGoogleApi),
        ("remove-entry", Identity::NoGoogleApi),
        ("remove-preset", Identity::NoGoogleApi),
        ("scan", Identity::NoGoogleApi),
        ("triage", Identity::NoGoogleApi),
        ("remediation-plan", Identity::NoGoogleApi),
        ("update-schema", Identity::NoGoogleApi),
        ("self-update", Identity::NoGoogleApi),
        ("completion", Identity::NoGoogleApi),
        ("open-readme", Identity::NoGoogleApi),
        ("help", Identity::NoGoogleApi),
    ];

    /// The rule: post-init, anything that reads or writes a customer's estate runs
    /// as that estate's service account. Every exception is named, with its reason.
    #[test]
    fn every_command_declares_an_identity() {
        let mut cmd = Cli::command();
        cmd.build();
        let cli: BTreeSet<&str> =
            cmd.get_subcommands().filter(|s| !s.is_hide_set()).map(|s| s.get_name()).collect();
        let classified: BTreeSet<&str> = IDENTITIES.iter().map(|(n, _)| *n).collect();

        let missing: Vec<_> = cli.difference(&classified).collect();
        assert!(
            missing.is_empty(),
            "these commands do not say which identity their live calls run as: {missing:?} — \
             add each to IDENTITIES in src/main.rs. If it touches a customer's estate the answer \
             is EstateSa (call configure_estate_impersonation at its arm); if it deliberately \
             stays on the signed-in person, say why."
        );
        let unknown: Vec<_> = classified.difference(&cli).collect();
        assert!(unknown.is_empty(), "IDENTITIES names commands the CLI does not have: {unknown:?}");
    }

    /// Which dispatch site binds which commands. Not one site per command:
    /// `adopt` and `adopt-org-policies` are both served by `run_adopt`, so seven
    /// commands are bound by six sites. Spelling that out is what lets the test
    /// below compare the table against the code instead of guessing a number.
    const BINDING_SITES: &[&[&str]] = &[
        &["export-organizational-policies"],
        &["diff-organizational-policies"],
        &["report-organizational-policies"],
        &["report-compliance"],
        &["adopt", "adopt-org-policies"],
        &["import"],
        &["whoami"],
        // `run_tf`'s API prerequisites check, reached by all three routes into the tool.
        // It binds from the written provider rather than from an estate file,
        // because these commands are given a directory and no estate.
        &["plan", "apply", "transpile"],
    ];

    /// The classification is a claim about the code, so check it against the code.
    /// A command that claims the service account and does not bind it runs as the
    /// human — which shows up in no output, no test and no diff, only in an audit
    /// log months later.
    /// `mcp` and `lsp` own stdout as a protocol and are started by a client; the
    /// update itself, `init` and `whoami` never checked. Everything else does, and
    /// hears about it on stderr.
    #[test]
    fn the_protocol_servers_never_check_for_updates() {
        let parse = |args: &[&str]| {
            let mut argv = vec!["satz"];
            argv.extend_from_slice(args);
            Cli::try_parse_from(argv).expect("parses").command.expect("a subcommand")
        };
        for args in [&["mcp"][..], &["lsp"], &["self-update"], &["whoami"]] {
            assert!(!checks_for_updates(&parse(args)), "{args:?} must not check");
        }
        for args in [&["questions", "x.satz", "--format", "text", "--out", "q.txt"][..], &["transpile", "x.satz"]] {
            assert!(checks_for_updates(&parse(args)), "{args:?} checks");
        }
    }

    #[test]
    fn the_estate_commands_are_the_ones_that_bind() {
        let bound: BTreeSet<&str> = BINDING_SITES.iter().flat_map(|s| s.iter().copied()).collect();
        let claimed: BTreeSet<&str> = IDENTITIES
            .iter()
            .filter(|(_, i)| {
                matches!(
                    i,
                    Identity::EstateSa | Identity::HumanOrEstate(_) | Identity::EstateSaWhenItRuns(_)
                )
            })
            .map(|(n, _)| *n)
            .collect();
        assert_eq!(
            bound, claimed,
            "IDENTITIES and BINDING_SITES disagree about which commands run as the estate's \
             service account"
        );

        // One binding call per site, plus each function's own definition. Two
        // functions, because a command given an estate derives the identity from
        // its params and a command given only the written directory reads it out
        // of the artifact `tofu` reads.
        // Both definitions live in main.rs; the arms that call them live in main.rs and,
        // since `run_adopt` moved, in adopt.rs. Each file contributes its calls, and the
        // two definitions are subtracted once.
        let body = crate::source_gate::production_only(include_str!("main.rs"))
            + &crate::source_gate::production_only(include_str!("adopt.rs"));
        let calls = body.matches("configure_estate_impersonation(").count() - 1
            + body.matches("configure_emitted_impersonation(").count()
            - 1;
        assert_eq!(
            calls,
            BINDING_SITES.len(),
            "{} dispatch sites are declared in BINDING_SITES but the code binds at {} — either a \
             command was added without binding, or a binding was added without saying which \
             commands it serves",
            BINDING_SITES.len(),
            calls
        );
    }

    #[test]
    fn command_groups_cover_the_cli() {
        let mut cmd = Cli::command();
        cmd.build(); // `help` is generated here, and the table lists it too
        // a hidden command is a command the help does not show, so none is exempt
        let cli: BTreeSet<&str> = cmd.get_subcommands().map(|s| s.get_name()).collect();
        let table: BTreeSet<&str> = declared().into_iter().collect();

        let missing: Vec<_> = cli.difference(&table).collect();
        let unknown: Vec<_> = table.difference(&cli).collect();
        assert!(
            missing.is_empty(),
            "these commands exist but no COMMAND_GROUPS group names them, so `satz --help` \
             would not print them: {missing:?} — put each one in a group in src/main.rs"
        );
        assert!(
            unknown.is_empty(),
            "COMMAND_GROUPS names commands the CLI does not have: {unknown:?}"
        );
    }

    /// `satz --help` lists the global options; a command's own help does not repeat
    /// them, at any depth, whichever way the help is asked for.
    #[test]
    fn a_command_s_help_leaves_the_global_options_to_the_root() {
        let mut cmd = cli_command();
        cmd.build();
        let globals: Vec<String> = Cli::command()
            .get_arguments()
            .filter(|a| a.is_global_set())
            .map(|a| a.get_id().to_string())
            .collect();
        assert!(globals.len() >= 5, "found only {globals:?}");
        fn walk(cmd: &mut clap::Command, globals: &[String], checked: &mut usize) {
            for sub in cmd.get_subcommands_mut() {
                let help = sub.render_long_help().to_string();
                assert!(!help.contains("Global options"), "`satz {} --help` repeats the global options", sub.get_name());
                for id in globals {
                    if let Some(arg) = sub.get_arguments().find(|a| a.get_id() == id.as_str()) {
                        assert!(arg.is_hide_set(), "`{id}` shows under `{}`", sub.get_name());
                    }
                }
                *checked += 1;
                walk(sub, globals, checked);
            }
        }
        let mut checked = 0;
        walk(&mut cmd, &globals, &mut checked);
        assert!(checked >= 30, "checked only {checked} commands");
    }

    /// Hiding changes the help and nothing else: a global option after the command
    /// still reaches the root, as it did before.
    #[test]
    fn a_global_option_after_a_command_still_takes_effect() {
        for argv in [
            ["satz", "transpile", "x.satz", "--check", "--config", "estate-dir"],
            ["satz", "--config", "estate-dir", "transpile", "x.satz", "--check"],
        ] {
            let matches = cli_command().try_get_matches_from(argv).unwrap_or_else(|e| panic!("{argv:?}: {e}"));
            let cli = <Cli as clap::FromArgMatches>::from_arg_matches(&matches).unwrap();
            assert_eq!(cli.config.as_deref(), Some(Path::new("estate-dir")), "{argv:?}");
        }
        // and a command's --help is still its help, not a missing-argument refusal
        let err = cli_command().try_get_matches_from(["satz", "prowler", "--help"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::DisplayHelp, "{err}");
    }

    #[test]
    fn no_command_is_in_two_groups() {
        let declared = declared();
        let unique: BTreeSet<&str> = declared.iter().copied().collect();
        assert_eq!(
            declared.len(),
            unique.len(),
            "a command appears in more than one COMMAND_GROUPS group, so the help would list it twice"
        );
    }
}

// Presets ship to users verbatim via `get-presets`, so a malformed one reaches everybody.



#[cfg(test)]
mod satz_vars_parity {
    //! The org-policy commands read an estate's variable table. Until v0.40 they
    //! got it by transpiling the estate to a `.gen.yaml` twin and parsing the
    //! `variables:` block back out; they now read it from the fragment pipeline.
    //!
    //! Both routes must agree, because a divergence would be invisible: the
    //! commands would silently address a different organization, or resolve a preset
    //! against different values than the ones `transpile` writes. This pins the
    //! two together — including the snake_case -> kebab-case rename, which lives
    //! in the Satz YAML emitter and therefore has to be reproduced by hand on the
    //! pipeline side.
    use super::*;

    fn write(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, body).expect("write fixture");
        p
    }

    #[test]
    fn both_routes_agree_on_the_variable_table() {
        let dir = std::env::temp_dir().join(format!("satz-vars-parity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        // first-definition-wins: the estate's widget_name must beat the pack's,
        // and the pack's own params must still reach the table.
        let estate = write(
            &dir,
            "estate.satz",
            "estate vars_parity\n\n\
             params {\n\
             \x20 customer_organization_id = \"123456789\"\n\
             \x20 customer_domain = \"example.com\"\n\
             \x20 widget_name = \"overridden-widget\"\n\
             }\n\n\
             use \"pack.satz\"\n\n\
             google_organization_iam_member {\n\
             \x20 use \"grants.satz\"\n\
             }\n",
        );
        write(
            &dir,
            "pack.satz",
            "pack vars_parity_widgets\n\n\
             params {\n\
             \x20 widget_name = \"default-widget\"\n\
             \x20 widget_location = \"europe-west3\"\n\
             \x20 contact_email = \"ops@{customer_domain}\"\n\
             }\n",
        );
        // A grant pack used from inside a resource map. This is the shape that
        // exposed the classification bug: a params-only walk that calls
        // google_organization_iam_member an Entity rejects the whole file.
        write(
            &dir,
            "grants.satz",
            "pack vars_parity_grants\n\n\
             params {\n\
             \x20 admins_group = \"gcp-organization-admins\"\n\
             }\n\n\
             \"group:{admins_group}@{customer_domain}\" = [\n\
             \x20 \"roles/resourcemanager.organizationAdmin\",\n\
             ]\n",
        );

        let via_pipeline = satz_estate_params(&estate, &[]).expect("pipeline route");

        // The facts that matter: a `use`d pack's params reach the table under the
        // names the estate spells, first-definition-wins held, and interpolation
        // was resolved.
        assert_eq!(
            via_pipeline.get("customer_organization_id").and_then(|v| v.as_str()),
            Some("123456789")
        );
        assert_eq!(via_pipeline.get("widget_name").and_then(|v| v.as_str()), Some("overridden-widget"));
        assert_eq!(via_pipeline.get("widget_location").and_then(|v| v.as_str()), Some("europe-west3"));
        assert_eq!(via_pipeline.get("contact_email").and_then(|v| v.as_str()), Some("ops@example.com"));
        assert_eq!(
            via_pipeline.get("admins_group").and_then(|v| v.as_str()),
            Some("gcp-organization-admins"),
            "a grant pack's params must reach the table — the walk has to classify \
             google_organization_iam_member as a grant map to get that far"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}


#[cfg(test)]
mod corpus {
    //! The corpus: every composition scenario battle-proven in the field,
    //! snapshot-gated (`tests/corpus/<case>/expected.sorted.txt`). This is the
    //! contract any refactor of composition semantics must honor byte-for-byte
    //! on sorted output. Regenerate deliberately with UPDATE_CORPUS=1 and review
    //! the snapshot diff like production code.
    use super::*;
    use std::path::Path;

    /// The corpus schema fixture — a real provider schema trimmed to the types
    /// the fixtures use. The corpus classifies types through THIS, the same way
    /// production does, instead of a hand-written table guessing at what a
    /// resource is.
    pub(super) fn schema_dir() -> String {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/schemas").to_string_lossy().into_owned()
    }

    pub(super) fn registry() -> ResourceRegistry {
        ResourceRegistry::load_all(&schema_dir()).expect("corpus schema fixture")
    }

    pub(super) fn sorted_lines(s: &str) -> Vec<String> {
        let mut v: Vec<String> =
            s.lines().filter(|l| !l.trim().is_empty()).map(|l| l.to_string()).collect();
        v.sort_unstable();
        v
    }

    /// Transpile `<case>/main.satz` through the fragment pipeline, the way
    /// `transpile` does, and return
    /// `sorted(main.tf) ---tfvars--- sorted(tfvars) ---imports--- sorted(imports.tf)`:
    /// an `"import-id"` is emission too, and one written as an interpolation
    /// must reach `imports.tf` as the literal.
    pub(super) fn run_case(case: &Path) -> String {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let name = case.file_name().unwrap().to_string_lossy().to_string();
        let src = std::fs::read_to_string(case.join("main.satz")).unwrap();
        let reg = registry();
        let resolver = crate::EstateResolver { registry: &reg };
        let fe = satz_core::pipeline::compile_estate("main.satz", &src, &resolver, &|p| {
            std::fs::read_to_string(case.join(p))
                .or_else(|_| std::fs::read_to_string(root.join(p)))
                .map_err(|e| e.to_string())
        })
        .unwrap_or_else(|e| panic!("{}: front-end failed: {}", name, e));
        let mut folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
        assert!(
            folded.conflicts().is_empty(),
            "{}: conflicts on a conflict-free case: {:?}",
            name,
            folded.conflicts()
        );
        // a project case reads interface files, the way `compile_tail` does
        let read = satz_core::pipeline::resolve_interface_references(&mut folded, &fe.interface_files)
            .unwrap_or_else(|e| panic!("{}: interface references refused: {:?}", name, e.iter().map(|x| &x.msg).collect::<Vec<_>>()));
        let locals = satz_core::pipeline::interface_locals(&read, &fe.interface_files).unwrap_or_else(|e| panic!("{}: {}", name, e.msg));
        let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
        // Same as production: without the registry the emitter drops
        // schema-derived detail (it once silently lost every alert policy's
        // notification_channels).
        ctx.registry = Some(&reg);
        let mut out = crate::emitter::emit(&folded, &ctx).unwrap_or_else(|e| panic!("{}: write failed: {}", name, e));
        // an alert condition Monitoring refuses at apply is no snapshot to keep
        assert!(out.unrestricted_alert_filters.is_empty(), "{}: alert filters with no resource.type: {:?}", name, out.unrestricted_alert_filters);
        if !fe.interface_files.is_empty() {
            out.interface_tf = crate::emitter::interface_tf(&locals, &fe.interface_files).unwrap_or_else(|e| panic!("{}: interface.tf: {}", name, e));
            let findings = crate::consumer::check_project(&out.manifest, &fe.interface_files);
            assert!(findings.is_empty(), "{}: a project case is held to its interface: {:?}", name, findings.iter().map(|f| &f.message).collect::<Vec<_>>());
        }
        let mut snapshot = format!(
            "{}\n---tfvars---\n{}\n---imports---\n{}",
            sorted_lines(&out.main_tf).join("\n"),
            sorted_lines(&crate::emitter::emit_tfvars(&fe.tfvars, &fe.inputs).unwrap_or_else(|e| panic!("{}: terraform.tfvars: {}", name, e))).join("\n"),
            sorted_lines(&out.imports_tf).join("\n")
        );
        // a project case's interface.tf is emission too
        if !out.interface_tf.is_empty() {
            snapshot.push_str("\n---interface.tf---\n");
            snapshot.push_str(&sorted_lines(&out.interface_tf).join("\n"));
        }
        // The interface is emission too, in its files' own order: a case that exports
        // nothing keeps its snapshot.
        if !fe.exports.is_empty() {
            let i = crate::interface::build(fe.estate.as_deref().unwrap_or_default(), &fe.exports, &fe.interfaces, &out.manifest, "hashicorp/google", Some("7.14.1"))
                .unwrap_or_else(|r| panic!("{}: an export refused: {:?}", name, r));
            snapshot.push_str("\n---outputs.tf---\n");
            snapshot.push_str(&i.root_outputs_tf());
            let facts = crate::consumer::Facts::of_estate(&i.estate, Some(&i), &out.manifest);
            for m in i.modules() {
                for (file, content) in i.module_files(&m) {
                    snapshot.push_str(&format!("---{}/{}/{}---\n{}", m, crate::interface::HCL_DIR, file, content));
                }
                // without its stamp, which names the binary's version
                let text = satz_core::fmt::format(&i.satz_file(&m, &facts, "0", "main.satz")).unwrap_or_else(|e| panic!("{}: the interface file of {} does not parse: {}", name, m, e.msg));
                let body: Vec<&str> = text.lines().filter(|l| !l.starts_with("//")).collect();
                snapshot.push_str(&format!("---{}/{}/{}---\n{}\n", m, crate::interface::SATZ_DIR, crate::interface::SATZ_FILE, body.join("\n")));
            }
        }
        snapshot
    }

    /// THE corpus gate: every case's emission must reproduce its snapshot.
    #[test]
    fn every_case_reproduces_its_snapshot() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
        let mut cases: Vec<_> = std::fs::read_dir(&corpus)
            .expect("corpus dir")
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.join("main.satz").exists())
            .collect();
        cases.sort();
        assert!(!cases.is_empty(), "no corpus case found");
        for case in cases {
            let name = case.file_name().unwrap().to_string_lossy().to_string();
            let got = run_case(&case);
            let expected_path = case.join("expected.sorted.txt");
            if std::env::var("UPDATE_CORPUS").is_ok() {
                std::fs::write(&expected_path, &got).unwrap();
                eprintln!("{}: snapshot regenerated — review the diff", name);
            }
            let expected = std::fs::read_to_string(&expected_path).unwrap();
            assert_eq!(expected, got, "{}: emission diverged from the snapshot", name);
        }
    }
}

#[cfg(test)]
mod named_uses_gate {
    //! A named use (ADR 0109) writes what the flat use of its pack writes, under its prefix:
    //! the property, over every pack of the library and the corpus that a named use takes;
    //! the variables the HCL code declares for a use's params; and the refusal of two
    //! resources that one import id names.
    use super::*;
    use std::path::{Path, PathBuf};

    fn root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
    }

    const BASE: &str = "estate e\n\nparams {\n  customer_organization_id = \"123456789012\"\n  customer_id              = \"C0example\"\n  customer_domain          = \"example.com\"\n  customer_shortname       = \"acme\"\n  billing_account_infra    = \"012345-6789AB-CDEF01\"\n  default_region           = \"europe-west3\"\n  infra_project_name       = \"acme-infra-001\"\n  infra_bucket_name        = \"acme-infra-001-state\"\n  svc_iac_account          = \"svc-iac-001\"\n}\n\nterraform {\n  backend {\n    local { path = \"terraform.tfstate\" }\n  }\n}\n\n";

    /// `main.tf` and `terraform.tfvars` of `src`, sorted, the pack at `pack` read with
    /// `multiple` in its header. `None` where the front end or the emitter refuses.
    fn emit(src: &str, pack: &str, dir: &Path) -> Option<String> {
        let reg = crate::corpus::registry();
        let resolver = crate::EstateResolver { registry: &reg };
        let load = |p: &str| -> Result<String, String> {
            let text = std::fs::read_to_string(dir.join(p)).or_else(|_| std::fs::read_to_string(root().join(p))).map_err(|e| e.to_string())?;
            if p != pack {
                return Ok(text);
            }
            // the header, `multiple` added
            Ok(text
                .lines()
                .map(|l| if l.starts_with("pack ") && !l.ends_with(" multiple") { format!("{} multiple", l) } else { l.to_string() })
                .collect::<Vec<_>>()
                .join("\n"))
        };
        let fe = satz_core::pipeline::compile_estate("e.satz", src, &resolver, &load).ok()?;
        let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
        if !folded.conflicts().is_empty() || !fe.interface_files.is_empty() {
            return None;
        }
        let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
        ctx.registry = Some(&reg);
        let out = crate::emitter::emit(&folded, &ctx).ok()?;
        Some(format!(
            "{}\n---tfvars---\n{}",
            crate::corpus::sorted_lines(&out.main_tf).join("\n"),
            crate::corpus::sorted_lines(&crate::emitter::emit_tfvars(&fe.tfvars, &fe.inputs).ok()?).join("\n")
        ))
    }

    /// A grant's label without its hash: the hash of a grant in a node of a named use reads
    /// the node, the flat one's does not (`EmitCtx::named`).
    fn unhashed(text: &str) -> String {
        text.lines()
            .map(|l| match l.find("\"iam_") {
                Some(i) if l.starts_with("resource ") => {
                    let label = &l[i + 1..];
                    let end = label.find('"').unwrap_or(label.len());
                    let cut = label[..end].rfind('_').unwrap_or(end);
                    format!("{}{}{}", &l[..i + 1], &label[..cut], &label[end..])
                }
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn packs() -> Vec<(PathBuf, String)> {
        let mut out = Vec::new();
        let mut dirs = vec![root().join("presets"), root().join("packs")];
        for case in std::fs::read_dir(root().join("tests/corpus")).unwrap().flatten() {
            dirs.push(case.path());
        }
        while let Some(d) = dirs.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && d.starts_with(root().join("presets")) {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "satz") && p.file_name().is_some_and(|n| n != "main.satz") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    if text.lines().any(|l| l.starts_with("pack ")) {
                        // a `use` path is written with `/` on every system
                        let rel = p.strip_prefix(root()).unwrap().to_string_lossy().replace('\\', "/");
                        out.push((p.parent().unwrap().to_path_buf(), rel));
                    }
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn a_named_use_writes_what_the_flat_use_writes_under_its_prefix() {
        let mut held = Vec::new();
        let base = satz_core::satz::parse(BASE).unwrap();
        for (dir, rel) in packs() {
            // a pack that declares a param the estate binds — the estate's own vocabulary, which
            // `estate-core.satz` declares — gives a named use a value of its own where the flat
            // use reads the estate's binding: what review-preset warns about, not this property
            let declared = satz_core::satz::parse(&std::fs::read_to_string(root().join(&rel)).unwrap()).map(|f| f.params).unwrap_or_default();
            if declared.iter().any(|(n, _, _)| base.params.iter().any(|(b, _, _)| b == n)) {
                continue;
            }
            let flat = format!("{}use \"{}\"\n", BASE, rel);
            let named = format!("{}use \"{}\" named x\n", BASE, rel);
            let Some(a) = emit(&flat, &rel, &dir) else { continue };
            let Some(b) = emit(&named, &rel, &dir) else { continue };
            let renamed = b.replace("x__", "").replace("x--", "");
            let (mut a, mut renamed): (Vec<String>, Vec<String>) = (unhashed(&a).lines().map(str::to_string).collect(), unhashed(&renamed).lines().map(str::to_string).collect());
            a.sort();
            renamed.sort();
            assert_eq!(a, renamed, "{}: `use … named x` is not the flat use under the prefix `x__`", rel);
            assert!(b.contains("x__") || !a.iter().any(|l| l.starts_with("resource ")), "{}: the named use wrote no prefixed address", rel);
            held.push(rel);
        }
        assert!(held.len() >= 10, "too few packs qualify to hold the property: {:?}", held);
    }

    #[test]
    fn a_param_of_a_named_use_is_a_variable_described_by_its_question() {
        let case = root().join("tests/corpus/named-uses");
        let src = std::fs::read_to_string(case.join("main.satz")).unwrap();
        let reg = crate::corpus::registry();
        let resolver = crate::EstateResolver { registry: &reg };
        let fe = satz_core::pipeline::compile_estate("main.satz", &src, &resolver, &|p| std::fs::read_to_string(case.join(p)).map_err(|e| e.to_string())).unwrap();
        let vars = crate::emitter::emit_variables(&fe.tfvars, &question_descriptions(&fe), &fe.inputs);
        let block = |name: &str| {
            let at = vars.find(&format!("variable \"{}\"", name)).unwrap_or_else(|| panic!("no variable {}:\n{}", name, vars));
            vars[at..].split("\n}").next().unwrap().to_string()
        };
        assert!(block("web--vm-zone").contains("description = \"The zone the machine runs in\""), "{}", block("web--vm-zone"));
        assert!(block("db--vm-zone").contains("type = string"));
        assert!(block("vm-zone").contains("description = \"The zone the machine runs in\""));
        let tfvars = crate::emitter::emit_tfvars(&fe.tfvars, &fe.inputs).expect("the params render");
        assert!(tfvars.contains("web--vm-zone = \"europe-west3-a\"\n") && tfvars.contains("db--vm-zone = \"europe-west3-b\"\n"), "{}", tfvars);
    }

    #[test]
    fn two_resources_one_import_id_names_are_refused() {
        // two buckets of two uses whose bodies differ but whose names — the import id — are one
        let dir = std::env::temp_dir().join(format!("satz-named-ids-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pack = "pack b version \"1.0\" multiple\n\nparams {\n  b_name     = \"acme-b\"\n  b_location = \"EU\"\n}\n\ngoogle_storage_bucket {\n  b {\n    name     = b_name\n    location = b_location\n    project  = infra_project_name\n  }\n}\n";
        std::fs::write(dir.join("b.satz"), pack).unwrap();
        let estate = format!("{}  \nuse \"b.satz\" named one\nuse \"b.satz\" named two\n", BASE).replace("  svc_iac_account          = \"svc-iac-001\"\n", "  svc_iac_account          = \"svc-iac-001\"\n  two.b_location           = \"US\"\n");
        let reg = crate::corpus::registry();
        let resolver = crate::EstateResolver { registry: &reg };
        let fe = satz_core::pipeline::compile_estate("e.satz", &estate, &resolver, &|p| std::fs::read_to_string(dir.join(p)).map_err(|e| e.to_string())).unwrap_or_else(|e| panic!("{}", e));
        let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
        let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
        ctx.registry = Some(&reg);
        let out = crate::emitter::emit(&folded, &ctx).unwrap();
        // the manifest names the use that wrote each resource: one pack line serves both
        let named: Vec<(&str, Option<&str>)> = out.manifest.resources.values().filter(|r| r.tf_type == "google_storage_bucket").map(|r| (r.label.as_str(), r.named.as_deref())).collect();
        assert_eq!(named, [("one__b", Some("one")), ("two__b", Some("two"))]);
        // the origin of a use's resource is the `use` path as written — the key `satz adopt`
        // keeps the files a named use reads by, on every platform — so no id is written into it
        let files = crate::adopt::named_use_files(&estate, &|p| std::fs::read_to_string(dir.join(p)).map_err(|e| e.to_string())).unwrap();
        for label in ["one__b", "two__b"] {
            let (origin, _) = out.manifest.resources[&format!("google_storage_bucket.{label}")].origin.clone().expect("declared in the pack");
            assert!(files.contains_key(&origin), "origin {origin} is not a key of {files:?}");
        }
        let presets = root().join("presets").to_string_lossy().into_owned();
        let f = named_import_ids(&fe, &out.manifest, &toml::from_str::<ToolConfig>("").unwrap(), &presets, Path::new("e.satz")).expect("one import id names both");
        assert!(f.message.contains("the named use `one` and the named use `two` write the same resource"), "{}", f.message);
        assert!(f.message.contains("`google_storage_bucket.one__b` and `google_storage_bucket.two__b` are imported by one id"), "{}", f.message);
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod placement_gate {
    //! What a `use` places, and what it never writes, through the emitter — the rules
    //! that hold by construction and that nothing pinned: a pack is used at the top level
    //! and its resources land at the organization, a pack that creates a project names the
    //! folder it is created in, an organization-level resource hoists to the organization
    //! from every position an author may write it, a folder or a project written in a
    //! project's body is refused, and a pack's `params`, `question` and `claim` statements
    //! reach the estate and never `main.tf`.
    use super::*;

    const PACK: &str = r#"pack hosting version "1.0"

params {
  host_project_id     = "acme-host-001"
  host_project_folder = ""
  host_is_wanted      = true
}

question host_is_wanted {
  prompt   = "Is the hosting project wanted here?"
  reversal = edit
  blast    = low
}

claim "cis-gcp" "4.0" "2.2" contributes {
  resources = ["google_project.host"]
}

google_project {
  host {
    name            = host_project_id
    project_id      = host_project_id
    folder_id       = host_project_folder
    billing_account = "012345-6789AB-CDEF01"
  }
}
"#;

    /// A pack of CONTENT, no node of its own: one project-scoped resource, one whose
    /// scope is a Resource Manager path, and one that belongs to the organization
    /// whatever encloses it. `CONTENT_BODY` is the same three maps without the header, so
    /// the same resources can be written by hand where a `use` no longer stands.
    const CONTENT_BODY: &str = r#"google_storage_bucket {
  evidence {
    name                        = "acme-evidence-001"
    location                    = "EU"
    uniform_bucket_level_access = true
  }
}

google_org_policy_policy {
  os_login {
    name = "compute.requireOsLogin"
    spec {
      rules = [
        { enforce = "TRUE" },
      ]
    }
  }
}

google_organization_iam_member {
  "group:gcp-auditors@example.com" = ["roles/viewer"]
}
"#;

    /// The same three maps, project-scoped only: a project's body takes neither the
    /// organization grant nor anything else that hangs off something above the project.
    const CONTENT_BODY_IN_A_PROJECT: &str = r#"google_storage_bucket {
  evidence {
    name                        = "acme-evidence-001"
    location                    = "EU"
    uniform_bucket_level_access = true
  }
}

google_org_policy_policy {
  os_login {
    name = "compute.requireOsLogin"
    spec {
      rules = [
        { enforce = "TRUE" },
      ]
    }
  }
}
"#;

    fn content_pack() -> String {
        format!("pack content version \"1.0\"\n\n{}", CONTENT_BODY)
    }

    fn load(p: &str) -> Result<String, String> {
        match p {
            "hosting.satz" => Ok(PACK.to_string()),
            "content.satz" => Ok(content_pack()),
            other => Err(format!("no load: {}", other)),
        }
    }

    fn try_emit(estate: &str) -> Result<(String, String, satz_core::pipeline::FrontEnd), String> {
        let reg = corpus::registry();
        let resolver = crate::EstateResolver { registry: &reg };
        let fe = satz_core::pipeline::compile_estate("main.satz", estate, &resolver, &load)
            .map_err(|e| e.to_string())?;
        let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
        assert!(folded.conflicts().is_empty(), "{:?}", folded.conflicts());
        let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
        ctx.registry = Some(&reg);
        let out = crate::emitter::emit(&folded, &ctx).map_err(|e| format!("write: {}", e))?;
        Ok((out.main_tf, crate::emitter::emit_tfvars(&fe.tfvars, &fe.inputs)?, fe))
    }

    fn emit(estate: &str) -> (String, String, satz_core::pipeline::FrontEnd) {
        try_emit(estate).unwrap_or_else(|e| panic!("front end: {}", e))
    }

    /// The one resource block of `main_tf` with this type and label — the label as a
    /// prefix, so a grant found by its hashed label is named by what it grants.
    fn block(main_tf: &str, tf_type: &str, label: &str) -> String {
        let head = format!("\"{}\" \"{}", tf_type, label);
        format!("\n{}", main_tf)
            .split("\nresource ")
            .find(|r| r.starts_with(&head))
            .map(str::to_string)
            .unwrap_or_else(|| panic!("{}.{} is not in main.tf:\n{}", tf_type, label, main_tf))
    }

    const HEAD: &str = "estate t\n\nparams {\n  customer_organization_id = \"123456789012\"\n}\n\n";

    fn in_folder() -> String {
        format!("google_folder {{\n  shared {{\n    display_name = \"Shared\"\n\n{}  }}\n}}\n", CONTENT_BODY)
    }

    fn in_project() -> String {
        format!(
            "google_project {{\n  outer {{\n    name            = \"acme-outer-001\"\n    project_id      = \"acme-outer-001\"\n    \
             billing_account = \"012345-6789AB-CDEF01\"\n\n{}  }}\n}}\n",
            CONTENT_BODY_IN_A_PROJECT
        )
    }

    #[test]
    fn a_pack_is_used_at_the_top_level_and_its_statements_never_reach_main_tf() {
        let (main_tf, tfvars, fe) = emit(&format!("{}{}", HEAD, "use \"hosting.satz\"\n"));
        let host = block(&main_tf, "google_project", "host");
        assert!(host.contains("org_id = \"123456789012\""), "a pack used at the top level creates its project at the organization:\n{}", host);
        // the statements: in the estate, resolved — and nowhere in the HCL
        assert_eq!(fe.questions.len(), 1);
        assert_eq!(fe.questions[0].questions[0].subject, "host_is_wanted");
        assert_eq!(fe.claims.len(), 1);
        assert!(tfvars.contains("host-project-id = \"acme-host-001\""), "the param is a variable with its value:\n{}", tfvars);
        for word in ["question", "prompt", "Is the hosting project wanted", "reversal", "blast", "params", "claim", "cis-gcp", "host_is_wanted"] {
            assert!(!main_tf.contains(word), "`{}` of the used pack reached main.tf:\n{}", word, main_tf);
        }
    }

    /// A folder's and a project's body hold the estate's own resources (ADR 0046). The
    /// refusal names the line, the node and the edit — the param to bind, because the
    /// folder was what put a pack's project there.
    #[test]
    fn a_use_in_the_body_of_a_folder_or_a_project_is_refused() {
        for (form, tail, node, advice) in [
            (
                "a folder's body",
                "google_folder {\n  shared {\n    display_name = \"Shared\"\n    use \"hosting.satz\"\n  }\n}\n".to_string(),
                "google_folder.shared",
                "bind that param to `google_folder.shared.name`",
            ),
            (
                "a project's body",
                "google_project {\n  outer {\n    name            = \"acme-outer-001\"\n    project_id      = \"acme-outer-001\"\n    \
                 billing_account = \"012345-6789AB-CDEF01\"\n    use \"hosting.satz\"\n  }\n}\n"
                    .to_string(),
                "google_project.outer",
                "names the project itself",
            ),
        ] {
            let Err(err) = try_emit(&format!("{}{}", HEAD, tail)) else {
                panic!("{}: a `use` was accepted there", form);
            };
            assert!(err.contains(&format!("stands in the body of `{}`", node)), "{}: {}", form, err);
            assert!(err.contains("a pack is used at the top level of a file"), "{}: {}", form, err);
            assert!(err.contains("Move the line to the top level"), "{}: {}", form, err);
            assert!(err.contains(advice), "{}: the refusal does not name the edit — {}", form, err);
            assert!(
                err.contains("`logsink_project_folder`") && err.contains("`mdc_mgmt_project_folder`"),
                "{}: the refusal names the two packs whose project the folder placed — {}",
                form,
                err
            );
        }
    }

    /// A pack's project names the folder it is created in, and that param is what an
    /// enclosure used to say. The proof is the project written BY HAND inside the folder:
    /// the two write the same `google_project` block, so an estate that moves a pack's line
    /// to the top level and binds the param plans nothing.
    #[test]
    fn a_pack_s_project_is_created_in_the_folder_its_param_names() {
        let bare = concat!(
            "estate t\n\nparams {\n",
            "  customer_organization_id = \"123456789012\"\n",
            "  host_project_folder      = \"google_folder.shared.name\"\n",
            "}\n\n",
            "google_folder {\n  shared {\n    display_name = \"Shared\"\n  }\n}\n\n",
            "use \"hosting.satz\"\n"
        );
        let by_hand = format!(
            "{}{}",
            HEAD,
            "google_folder {\n  shared {\n    display_name = \"Shared\"\n    google_project {\n      host {\n        \
             name            = \"acme-host-001\"\n        project_id      = \"acme-host-001\"\n        \
             billing_account = \"012345-6789AB-CDEF01\"\n      }\n    }\n  }\n}\n"
        );
        let (bare_tf, _, _) = emit(bare);
        let (by_hand_tf, _, _) = emit(&by_hand);
        assert_eq!(
            block(&bare_tf, "google_project", "host"),
            block(&by_hand_tf, "google_project", "host"),
            "the param does not reproduce what the enclosure wrote"
        );
        assert!(
            block(&bare_tf, "google_project", "host").contains("folder_id = google_folder.shared.name"),
            "a folder named as a dotted path is a reference, not a quoted string:\n{}",
            bare_tf
        );

        // The default says nothing, so a pack that names no folder creates its project at
        // the organization.
        let (top_tf, _, _) = emit(&format!("{}{}", HEAD, "use \"hosting.satz\"\n"));
        let host = block(&top_tf, "google_project", "host");
        assert!(host.contains("org_id = \"123456789012\""), "{}", host);
        assert!(!host.contains("folder_id"), "an empty folder_id is not written:\n{}", host);
    }

    /// Per SCOPE, where a resource lands: a pack used at the top level reaches the
    /// organization, and a node's body places what it encloses — including an organization policy,
    /// whose parent is the Resource Manager path `projects/<id>` and not the bare id a
    /// project reference gives. An organization-level resource keeps the organization
    /// from every position an author may write it in: that hoist is what lets an author
    /// write one beside the project it serves.
    #[test]
    fn a_nodes_body_places_what_it_encloses_and_an_organization_level_resource_hoists() {
        let forms = [
            (
                "a pack used at the top level",
                "use \"content.satz\"".to_string(),
                None,
                "\"organizations/123456789012\"",
                "\"organizations/123456789012/policies/compute.requireOsLogin\"",
                true,
            ),
            (
                "written in a folder's body",
                in_folder(),
                None,
                "google_folder.shared.name",
                "\"${google_folder.shared.name}/policies/compute.requireOsLogin\"",
                true,
            ),
            (
                "written in a project's body",
                in_project(),
                Some("project = google_project.outer.project_id"),
                "\"projects/${google_project.outer.project_id}\"",
                "\"projects/${google_project.outer.project_id}/policies/compute.requireOsLogin\"",
                false,
            ),
        ];
        for (form, tail, bucket_project, policy_parent, policy_name, grants) in forms {
            let (main_tf, _, _) = emit(&format!("{}{}", HEAD, tail));

            // project-scoped: the project the `use` stands in, or none at all
            let bucket = block(&main_tf, "google_storage_bucket", "evidence");
            match bucket_project {
                Some(p) => assert!(bucket.contains(p), "{}: the bucket is not in the project it stands in:\n{}", form, bucket),
                None => assert!(!bucket.contains("project ="), "{}: the bucket took a project from nowhere:\n{}", form, bucket),
            }

            // a Resource Manager path: organization, folder or project, in that form
            let policy = block(&main_tf, "google_org_policy_policy", "os_login");
            assert!(
                policy.contains(&format!("parent = {}", policy_parent)),
                "{}: the policy's parent is not the node it stands in:\n{}",
                form,
                policy
            );
            assert!(
                policy.contains(&format!("name = {}", policy_name)),
                "{}: the policy's name is not built from its parent:\n{}",
                form,
                policy
            );

            // organization-level: the organization, from every position it may stand in
            if grants {
                let grant = block(&main_tf, "google_organization_iam_member", "iam_group_gcp_auditors_example_com_");
                assert!(grant.contains("org_id = \"123456789012\""), "{}: the organization grant did not hoist:\n{}", form, grant);
                assert!(grant.contains("provider = google.google"), "{}: the organization grant took a project's provider:\n{}", form, grant);
            }
        }
    }

    /// A type that belongs above a project, written IN a project's body. It used to be
    /// written at the organization, which reads as "in this project" and is not.
    /// The same type at a file's top level is the hoist the rule above proves, so the
    /// refusal is of the position, never of the type.
    #[test]
    fn a_type_that_belongs_above_a_project_is_refused_in_its_body() {
        for (block, belongs) in [
            ("google_folder {\n      inner {\n        display_name = \"Inner\"\n      }\n    }", "a folder hangs off the organization or another folder"),
            ("google_project {\n      inner {\n        project_id = \"acme-inner-001\"\n      }\n    }", "a project hangs off the organization or a folder"),
            ("google_organization_iam_member {\n      \"group:gcp-auditors@example.com\" = [\"roles/viewer\"]\n    }", "it belongs to the organization"),
            ("google_cloud_identity_group {\n      \"log-admins\" { display_name = \"Log Admins\" }\n    }", "it belongs to the Cloud Identity customer"),
            ("google_billing_account_iam_member {\n      \"group:billing@example.com\" = [\"roles/billing.admin\"]\n    }", "it belongs to the billing account"),
        ] {
            let estate = format!(
                "{}google_project {{\n  outer {{\n    name            = \"acme-outer-001\"\n    project_id      = \"acme-outer-001\"\n    billing_account = \"012345-6789AB-CDEF01\"\n    {}\n  }}\n}}\n",
                HEAD, block
            );
            let Err(err) = try_emit(&estate) else {
                panic!("accepted in a project's body:\n{}", estate);
            };
            assert!(err.contains("stands in the body of a `google_project`"), "{}", err);
            assert!(err.contains(belongs), "{}", err);
        }

        // the same types at the top level of a file, beside the project that file declares
        let estate = format!(
            "{}google_project {{\n  outer {{\n    name            = \"acme-outer-001\"\n    project_id      = \"acme-outer-001\"\n    billing_account = \"012345-6789AB-CDEF01\"\n  }}\n}}\n\ngoogle_organization_iam_member {{\n  \"group:gcp-auditors@example.com\" = [\"roles/viewer\"]\n}}\n",
            HEAD
        );
        let (main_tf, _, _) = emit(&estate);
        let grant = block(&main_tf, "google_organization_iam_member", "iam_group_gcp_auditors_example_com_");
        assert!(grant.contains("org_id = \"123456789012\""), "the grant beside the project did not reach the organization:\n{}", grant);
    }
}

#[cfg(test)]
mod manifest_gate {
    //! The emission manifest replaced four line scanners over `main.tf`
    //! (`emitted_addresses`, `extract_witness_attrs`, `declared_enforcement`,
    //! `declared_org_policies`). The scanners survive here as oracles: over
    //! every corpus case the manifest must say exactly what they said, so the
    //! compliance plane's verdicts cannot move. The one intended difference is
    //! pinned separately — raw `hcl { … }` passthrough is not in the manifest.
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    fn legacy_addresses(main_tf: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for line in main_tf.lines() {
            let t = line.trim_start();
            if let Some(rest) = t.strip_prefix("resource \"") {
                let mut parts = rest.split('"');
                let tf_type = parts.next().unwrap_or("");
                parts.next();
                let label = parts.next().unwrap_or("");
                if !tf_type.is_empty() && !label.is_empty() {
                    out.insert(format!("{}.{}", tf_type, label));
                }
            }
        }
        out
    }

    fn legacy_witness_attrs(main_tf: &str) -> BTreeMap<String, BTreeMap<String, String>> {
        let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        let mut current: Option<String> = None;
        let mut depth = 0usize;
        for line in main_tf.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("resource \"") {
                let mut parts = rest.split('"');
                let tf_type = parts.next().unwrap_or("");
                parts.next();
                let label = parts.next().unwrap_or("");
                current = Some(format!("{}.{}", tf_type, label));
                out.entry(current.clone().unwrap()).or_default();
                depth = 1;
                continue;
            }
            if current.is_none() {
                continue;
            }
            if t == "}" || t == "}," {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    current = None;
                }
                continue;
            }
            if depth == 1 {
                if let (Some(addr), Some(eq)) = (&current, t.find(" = \"")) {
                    let key = t[..eq].trim().to_string();
                    let val = t[eq + 4..].trim_end_matches('"').to_string();
                    if !key.contains(' ') && !val.contains('"') {
                        out.get_mut(addr).unwrap().insert(key, val);
                    }
                }
            }
            if t.ends_with('{') {
                depth += 1;
            }
        }
        out
    }

    fn legacy_enforcement(main_tf: &str) -> BTreeMap<String, bool> {
        let mut out = BTreeMap::new();
        let mut current: Option<String> = None;
        let mut depth = 0usize;
        let mut found: Vec<bool> = Vec::new();
        for line in main_tf.lines() {
            let t = line.trim();
            if current.is_none() {
                if let Some(rest) = t.strip_prefix(r#"resource "google_org_policy_policy" ""#) {
                    if let Some(label) = rest.split('"').next() {
                        current = Some(format!("google_org_policy_policy.{}", label));
                        depth = t.matches('{').count() - t.matches('}').count();
                        found.clear();
                    }
                }
                continue;
            }
            depth = depth + t.matches('{').count() - t.matches('}').count();
            if let Some(v) = t.strip_prefix("enforce") {
                match v.trim_start_matches([' ', '=']).trim().trim_matches('"').to_ascii_uppercase().as_str() {
                    "TRUE" => found.push(true),
                    "FALSE" => found.push(false),
                    _ => {}
                }
            }
            if depth == 0 {
                if let (Some(addr), [only]) = (current.take(), found.as_slice()) {
                    out.insert(addr, *only);
                }
                found.clear();
            }
        }
        out
    }

    /// (address, constraint, parent, enforce) — the old `declared_org_policies`.
    fn legacy_org_policies(main_tf: &str) -> Vec<(String, String, String, Option<bool>)> {
        let mut out = Vec::new();
        let mut cur: Option<(String, String, String, Vec<bool>)> = None;
        let mut depth = 0usize;
        for line in main_tf.lines() {
            let t = line.trim();
            if cur.is_none() {
                if let Some(rest) = t.strip_prefix(r#"resource "google_org_policy_policy" ""#) {
                    if let Some(label) = rest.split('"').next() {
                        cur = Some((format!("google_org_policy_policy.{}", label), String::new(), String::new(), Vec::new()));
                        depth = t.matches('{').count() - t.matches('}').count();
                    }
                }
                continue;
            }
            depth = depth + t.matches('{').count() - t.matches('}').count();
            if let Some((_, name, parent, enf)) = cur.as_mut() {
                if let Some(v) = t.strip_prefix("name") {
                    let v = v.trim_start_matches([' ', '=']).trim().trim_matches('"');
                    if !v.is_empty() {
                        *name = crate::org_policy::constraint_name(v).to_string();
                    }
                } else if let Some(v) = t.strip_prefix("parent") {
                    let v = v.trim_start_matches([' ', '=']).trim().trim_matches('"');
                    if !v.is_empty() {
                        *parent = v.to_string();
                    }
                } else if let Some(v) = t.strip_prefix("enforce") {
                    match v.trim_start_matches([' ', '=']).trim().trim_matches('"').to_ascii_uppercase().as_str() {
                        "TRUE" => enf.push(true),
                        "FALSE" => enf.push(false),
                        _ => {}
                    }
                }
            }
            if depth == 0 {
                if let Some((address, constraint, parent, enf)) = cur.take() {
                    if !constraint.is_empty() {
                        out.push((address, constraint, parent, if enf.len() == 1 { Some(enf[0]) } else { None }));
                    }
                }
            }
        }
        out
    }

    pub(super) fn emit_case(case: &Path, reg: &crate::ResourceRegistry) -> (crate::emitter::EmitOut, satz_core::pipeline::FrontEnd) {
        let src = std::fs::read_to_string(case.join("main.satz")).unwrap();
        let case_dir = case.to_path_buf();
        let resolver = crate::EstateResolver { registry: reg };
        let fe = satz_core::pipeline::compile_estate("main.satz", &src, &resolver, &|p| {
            std::fs::read_to_string(case_dir.join(p))
                .or_else(|_| std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(p)))
                .map_err(|e| e.to_string())
        })
        .unwrap_or_else(|e| panic!("{}: front-end failed: {}", case.display(), e));
        let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
        let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
        ctx.registry = Some(reg);
        let out = crate::emitter::emit(&folded, &ctx).unwrap_or_else(|e| panic!("{}: write failed: {}", case.display(), e));
        (out, fe)
    }

    #[test]
    fn manifest_says_exactly_what_the_text_scanners_said() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
        let reg = super::corpus::registry();
        let mut checked = 0;
        for entry in std::fs::read_dir(&corpus).unwrap().flatten() {
            let case = entry.path();
            if !case.join("main.satz").exists() {
                continue;
            }
            let name = case.file_name().unwrap().to_string_lossy().to_string();
            let (out, _) = emit_case(&case, &reg);
            let m = &out.manifest;
            assert_eq!(m.addresses(), legacy_addresses(&out.main_tf), "{}: addresses", name);
            // Witness attrs: the scanner skipped any value with an escaped quote
            // in it (log filters); the manifest keeps them. Everything the
            // scanner saw the manifest must see identically, and the only
            // extras allowed are exactly those quote-bearing values.
            let got_attrs = m.witness_attrs();
            let legacy_attrs = legacy_witness_attrs(&out.main_tf);
            assert_eq!(
                got_attrs.keys().collect::<Vec<_>>(),
                legacy_attrs.keys().collect::<Vec<_>>(),
                "{}: witness attr addresses",
                name
            );
            let got_refs = m.witness_refs();
            for (addr, legacy) in &legacy_attrs {
                let got = &got_attrs[addr];
                for (k, v) in legacy {
                    // DELIBERATE divergence (ADR 0079): the text is the rendering — an
                    // input as `var.<name>`, a value of an organization's estate as
                    // `local.interface.<export>` — while the manifest holds the value the
                    // fold judged. The scanner reads the rendering; the manifest never does.
                    if v.contains("${var.") || v.contains("${local.interface") {
                        continue;
                    }
                    // DELIBERATE divergence from the text scanner (R9): a value
                    // that is nothing but one interpolation is a REFERENCE, so
                    // the manifest files it under `refs`. The scanner could only
                    // ever see text, and reading `${…}` as a literal is what made
                    // adopt search live state for a string containing `${`.
                    if v.starts_with("${") && v.ends_with('}') && !v[2..].contains("${") {
                        let want = &v[2..v.len() - 1];
                        assert_eq!(
                            got_refs[addr].get(k).map(String::as_str),
                            Some(want),
                            "{}: {} {} should be a reference, not a literal",
                            name,
                            addr,
                            k
                        );
                        assert!(got.get(k).is_none(), "{}: {} {} must not also be an attr", name, addr, k);
                        continue;
                    }
                    assert_eq!(got.get(k), Some(v), "{}: {} {}", name, addr, k);
                }
                // The other extras: numbers and bools, which the scanner never
                // read and an import id fills in (`{priority}`).
                for (k, v) in got {
                    if !legacy.contains_key(k) {
                        let scalar = v == "true" || v == "false" || v.parse::<f64>().is_ok();
                        assert!(v.contains('"') || scalar, "{}: {} {} is new and neither a quote-bearing value nor a number or bool: {}", name, addr, k, v);
                    }
                }
            }
            assert_eq!(m.declared_enforcement(), legacy_enforcement(&out.main_tf), "{}: enforcement", name);
            // What `adopt` reads for an organization policy: address, bare constraint,
            // parent, single enforce — same tuple the old scanner produced.
            let mut got: Vec<_> = m
                .of_type("google_org_policy_policy")
                .filter(|r| r.attrs.get("name").is_some_and(|n| !n.is_empty()))
                .map(|r| {
                    (
                        r.address(),
                        crate::org_policy::constraint_name(r.attrs.get("name").unwrap()),
                        r.attrs.get("parent").cloned().unwrap_or_default(),
                        r.enforce,
                    )
                })
                .collect();
            got.sort();
            let mut want = legacy_org_policies(&out.main_tf);
            want.sort();
            assert_eq!(got, want, "{}: declared organization policies", name);
            checked += 1;
        }
        assert!(checked >= 5, "corpus shrank to {} cases", checked);
    }

    /// The contract the scanners could not keep: raw HCL is applied, but no claim
    /// covers it. A resource that exists only inside `hcl { … }` reaches
    /// `main.tf` and never reaches the manifest.
    #[test]
    fn passthrough_is_emitted_but_is_not_a_witness() {
        let reg = super::corpus::registry();
        let tmp = std::env::temp_dir().join("satz-manifest-passthrough");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("main.satz"),
            r#"estate passthrough_case

params {
  customer_organization_id = "123456789012"
}

terraform {
  backend {
    local { path = "terraform.tfstate" }
  }
}

google_storage_bucket {
  real { name = "real-bucket" location = "EU" }
}

hcl trust "test fixture" {
  resource "google_storage_bucket" "ghost" {
    name = "ghost-bucket"
  }
}
"#,
        )
        .unwrap();
        let (out, fe) = emit_case(&tmp, &reg);
        let main_tf = crate::append_hcl_passthrough(out.main_tf.clone(), &fe.hcl);
        assert!(main_tf.contains(r#"resource "google_storage_bucket" "ghost""#), "passthrough must be applied:\n{}", main_tf);
        let addrs = out.manifest.addresses();
        assert!(addrs.contains("google_storage_bucket.real"), "{:?}", addrs);
        assert!(!addrs.contains("google_storage_bucket.ghost"), "a passthrough resource is not a witness: {:?}", addrs);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod acyclic_gate {
    //! `depends_on` is ordering, and ordering that comes back to where it started
    //! is a plan `tofu` refuses in full — not one broken resource but an estate
    //! that cannot be applied at all. The emitter adds those edges itself
    //! (`order_after_project_services` and the three beside it), so the property
    //! belongs here rather than in the pass that happens to add the last edge:
    //! every case under `tests/corpus/` and `tests/iac/`, graphed over its
    //! references AND its written `depends_on`, is acyclic.
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    /// `google_project.infra.project_id` → `google_project.infra`.
    fn address_of(traversal: &str) -> Option<String> {
        let mut parts = traversal.trim().split('.');
        match (parts.next(), parts.next()) {
            (Some(t), Some(l)) if t.starts_with("google_") => Some(format!("{}.{}", t, l)),
            _ => None,
        }
    }

    fn graph(main_tf: &str) -> BTreeMap<String, BTreeSet<String>> {
        let body = hcl::parse(main_tf).expect("transpiled HCL code parses");
        let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for b in body.blocks() {
            if b.identifier() != "resource" {
                continue;
            }
            let [t, l] = b.labels() else { continue };
            let from = format!("{}.{}", t.as_str(), l.as_str());
            let to = edges.entry(from).or_default();
            for a in b.body().attributes() {
                match a.expr() {
                    hcl::Expression::Traversal(_) => {
                        if let Ok(rendered) = hcl::format::to_string(a.expr()) {
                            to.extend(address_of(&rendered));
                        }
                    }
                    hcl::Expression::Array(items) => {
                        for i in items {
                            if let (hcl::Expression::Traversal(_), Ok(rendered)) = (i, hcl::format::to_string(i)) {
                                to.extend(address_of(&rendered));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        edges
    }

    /// Iterative depth-first search with a color map; the panic names the cycle.
    fn find_cycle(edges: &BTreeMap<String, BTreeSet<String>>) -> Option<Vec<String>> {
        let mut done: BTreeSet<&str> = BTreeSet::new();
        for root in edges.keys() {
            let mut path: Vec<&str> = Vec::new();
            let mut on_path: BTreeSet<&str> = BTreeSet::new();
            let mut stack: Vec<(&str, bool)> = vec![(root.as_str(), false)];
            while let Some((node, leaving)) = stack.pop() {
                if leaving {
                    on_path.remove(node);
                    path.pop();
                    done.insert(node);
                    continue;
                }
                if done.contains(node) {
                    continue;
                }
                if !on_path.insert(node) {
                    let start = path.iter().position(|n| *n == node).unwrap_or(0);
                    let mut cycle: Vec<String> = path[start..].iter().map(|n| n.to_string()).collect();
                    cycle.push(node.to_string());
                    return Some(cycle);
                }
                path.push(node);
                stack.push((node, true));
                for next in edges.get(node).into_iter().flatten() {
                    if let Some((k, _)) = edges.get_key_value(next.as_str()) {
                        stack.push((k.as_str(), false));
                    }
                }
            }
        }
        None
    }

    #[test]
    fn no_case_emits_a_dependency_cycle() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let reg = super::corpus::registry();
        let mut cases = 0;
        for dir in ["tests/corpus", "tests/iac"] {
            for entry in std::fs::read_dir(root.join(dir)).expect(dir).flatten() {
                let case = entry.path();
                if !case.join("main.satz").exists() {
                    continue;
                }
                let (out, _) = super::manifest_gate::emit_case(&case, &reg);
                if let Some(cycle) = find_cycle(&graph(&out.main_tf)) {
                    panic!("{}: dependency cycle — {}", case.display(), cycle.join(" → "));
                }
                cases += 1;
            }
        }
        assert!(cases >= 10, "the gate saw only {} cases", cases);
    }

    /// The property has to be able to FAIL, or it proves nothing about the search.
    #[test]
    fn the_search_finds_a_cycle_that_is_there() {
        let tf = r#"
resource "google_project" "infra" {
  project_id = "acme-infra-001"
  depends_on = [google_project_service.infra_cloudresourcemanager_googleapis_com]
}
resource "google_project_service" "infra_cloudresourcemanager_googleapis_com" {
  project = google_project.infra.project_id
  service = "cloudresourcemanager.googleapis.com"
}
"#;
        let cycle = find_cycle(&graph(tf)).expect("this graph is a cycle");
        assert!(cycle.len() >= 3, "{:?}", cycle);
    }
}

#[cfg(test)]
mod prerequisites_gate {
    //! Every resource type the library can write has a row in the prerequisite
    //! table (`src/prerequisites.rs`) — the roles the estate account needs for
    //! it AND the API that serves it. The cases under `tests/iac/` together use
    //! every pack, each one unconditionally, so a pack added without a case, or a
    //! pack writing a type the table does not know, fails here.
    use std::collections::BTreeSet;
    use std::path::Path;

    /// The `use "…"` paths of a case, refusing a `when`: a pack switched off
    /// writes nothing, and a gate over nothing passes.
    fn uses(case: &Path, src: &str) -> Vec<String> {
        let mut out = Vec::new();
        for line in src.lines().filter(|l| !l.trim_start().starts_with("//")) {
            let mut rest = line;
            while let Some(i) = rest.find("use \"") {
                let after = &rest[i + 5..];
                let end = after.find('"').unwrap_or_else(|| panic!("{}: unterminated use: {}", case.display(), line));
                let tail = after[end + 1..].trim_start();
                assert!(!tail.starts_with("when"), "{}: `{}` — a gate case uses every pack unconditionally", case.display(), line.trim());
                out.push(after[..end].to_string());
                rest = &after[end + 1..];
            }
        }
        out
    }

    #[test]
    fn every_type_the_library_emits_has_its_prerequisites() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let reg = super::corpus::registry();
        let mut used = BTreeSet::new();
        let mut types = BTreeSet::new();
        for entry in std::fs::read_dir(root.join("tests/iac")).expect("tests/iac").flatten() {
            let case = entry.path();
            let src = std::fs::read_to_string(case.join("main.satz"))
                .unwrap_or_else(|e| panic!("{}: {}", case.display(), e));
            used.extend(uses(&case, &src));
            let (out, _) = super::manifest_gate::emit_case(&case, &reg);
            let (_, unknown) = crate::prerequisites::needs(&out.manifest);
            assert!(
                unknown.is_empty(),
                "{}: no role known for {:?} — add the type's row to TYPES in src/prerequisites.rs",
                case.display(),
                unknown
            );
            types.extend(out.manifest.resources.values().map(|r| r.tf_type.clone()));
        }
        // The other half of the row. A type with no API is how a pack ships that
        // enables nothing and fails its first apply on an API nobody named.
        for t in &types {
            let apis = crate::prerequisites::apis_for(t).unwrap_or(&[]);
            assert!(
                !apis.is_empty(),
                "{}: no API known — add the service that serves it to the type's row in src/prerequisites.rs",
                t
            );
            for api in apis {
                assert!(
                    api.ends_with(".googleapis.com"),
                    "{}: {:?} is not an API host — the row names the service to enable, e.g. `logging.googleapis.com`",
                    t,
                    api
                );
            }
        }
        let packs: BTreeSet<String> = crate::doc_packs::packs(&root.join("presets"))
            .expect("the preset library")
            .into_iter()
            .map(|(p, _, _)| format!("presets/{}", crate::fsx::slash(&p)))
            .collect();
        let unused: Vec<&String> = packs.difference(&used).collect();
        assert!(unused.is_empty(), "packs no case under tests/iac/ uses: {:?}", unused);
        assert!(types.len() >= 20, "the gate checked only {} types: {:?}", types.len(), types);

        // The third half of shipping a type: `adopt` can find it live. Found when the
        // SCC notification config 409'd on a re-run and adopt answered "no rule" —
        // a pack that writes a type nobody can adopt has no way back once the object
        // exists, except `tofu import` by hand.
        let cfg: crate::config::ImportConfig =
            serde_yaml::from_str(&std::fs::read_to_string(root.join("presets/import-config.yaml")).expect("import-config.yaml"))
                .expect("import-config.yaml parses");
        let unadoptable: BTreeSet<&str> =
            types.iter().map(String::as_str).filter(|t| !crate::adopt::adoptable(&cfg, t)).collect();
        let excepted: BTreeSet<&str> = NOT_ADOPTABLE_YET.iter().map(|(t, _)| *t).collect();
        let new_gaps: Vec<&&str> = unadoptable.difference(&excepted).collect();
        assert!(
            new_gaps.is_empty(),
            "the library writes types adopt cannot resolve — add `import_id:` or `match_on:` to their rows in presets/import-config.yaml: {:?}",
            new_gaps
        );
        let closed: Vec<&&str> = excepted.difference(&unadoptable).collect();
        assert!(closed.is_empty(), "adopt resolves these now — take them off NOT_ADOPTABLE_YET: {:?}", closed);

        // and every placeholder of a template names something the resource declares: a
        // placeholder the packs never bind would only surface as `unresolvable` on a
        // customer's adopt. A value that is a reference to a folder's, group's or service
        // account's live id, or to an attribute known only after apply, legitimately does
        // not render offline — a placeholder with nothing behind it at all is the data bug.
        let mut rendered = 0;
        for entry in std::fs::read_dir(root.join("tests/iac")).expect("tests/iac").flatten() {
            let (out, _) = super::manifest_gate::emit_case(&entry.path(), &reg);
            for r in out.manifest.resources.values() {
                match crate::adopt::render_rule(&cfg, r, &out.manifest) {
                    Some(Ok(id)) => {
                        assert!(!id.contains('{') && !id.trim().is_empty(), "{}: rendered `{}`", r.address(), id);
                        rendered += 1;
                    }
                    Some(Err(why)) if why.contains(&format!("{} has no `", r.address())) => {
                        panic!("{}: its import_id rule names an attribute the resource does not declare — {}", r.address(), why)
                    }
                    _ => {}
                }
            }
        }
        assert!(rendered >= 20, "only {rendered} template ids rendered");
    }

    /// Types the library writes whose live id is assigned by the server, so no template
    /// can derive it from the estate: adopting one needs a live lookup adopt does not do
    /// yet. Each entry leaves the list with the rule that resolves it.
    const NOT_ADOPTABLE_YET: &[(&str, &str)] = &[
        (
            "google_storage_notification",
            "<bucket>/notificationConfigs/<number>, the number assigned on create — and Cloud Asset Inventory refuses to list the type",
        ),
        ("google_tags_tag_key", "tagKeys/<number>, assigned on create — needs a lookup by short_name under the parent"),
        ("google_tags_tag_value", "tagValues/<number>, assigned on create — needs a lookup by short_name under the key"),
        ("google_tags_tag_binding", "tagBindings/<url-encoded parent>/tagValues/<number> — the value's number is assigned"),
        ("google_tags_tag_value_iam_member", "tagValues/<number> <role> <member> — the value's number is assigned"),
        ("google_compute_firewall_policy", "locations/global/firewallPolicies/<number>, assigned on create — needs a lookup by short_name"),
        ("google_compute_firewall_policy_association", "…/firewallPolicies/<number>/associations/<name> — the policy's number is assigned"),
        ("google_compute_firewall_policy_rule", "…/firewallPolicies/<number>/rules/<priority> — the policy's number is assigned"),
        ("google_cloudbuild_trigger", "projects/<p>/locations/<l>/triggers/<uuid>, assigned on create — needs a lookup by name"),
    ];
}

#[cfg(test)]
mod prerequisite_findings_speak {
    //! The prerequisite check says what it did not check, and judges each API on
    //! the project its resource's provider bills to.
    //!
    //! It is judged on the written providers — the project each one bills to —
    //! and on the estate account, and it used to return at the first sight
    //! of an unbound `svc_iac_account`, taking the API half with it. An estate
    //! missing that one param therefore transpiled with no prerequisite output at
    //! all, which reads as "checked, nothing to report"; binding the param made
    //! the same estate name a missing API. A check that cannot run says so.
    use std::collections::BTreeMap;
    use std::path::Path;

    /// One bucket in a project, which needs `storage.googleapis.com`, and no
    /// `google_project_service` anywhere: the API half has something to say
    /// whenever it can run at all.
    fn manifest() -> crate::manifest::Manifest {
        crate::manifest::Manifest::parse(
            "resource \"google_storage_bucket\" \"state\" {\n  name = \"acme-data-001-state\"\n  project = \"acme-data-001\"\n  provider = google.google\n}\n",
        )
    }

    /// The default provider as the emitter writes it: billed to the infrastructure project
    /// when the estate binds one, to nothing otherwise.
    fn providers(params: &[(&str, &str)]) -> String {
        match params.iter().find(|(k, _)| *k == "infra_project_name") {
            Some((_, p)) => format!("provider \"google\" {{\n  alias = \"google\"\n  billing_project = \"{}\"\n  user_project_override = true\n}}\n", p),
            None => "provider \"google\" {\n  alias = \"google\"\n}\n".to_string(),
        }
    }

    fn findings_for(manifest: &crate::manifest::Manifest, providers_tf: Option<&str>, params: &[(&str, &str)]) -> Vec<crate::findings::Finding> {
        let env: satz_core::pipeline::Env =
            params.iter().map(|(k, v)| ((*k).to_string(), serde_yaml::Value::from(*v))).collect();
        let mut f = Vec::new();
        crate::prerequisite_findings(manifest, providers_tf, &Default::default(), &env, false, Path::new("estate.satz"), "estate.satz", "", "warn", &mut f);
        f
    }

    fn findings(params: &[(&str, &str)]) -> Vec<crate::findings::Finding> {
        findings_for(&manifest(), Some(&providers(params)), params)
    }

    /// A bucket inside a project node is served by that project's alias, which
    /// bills to the project itself: its API is missing THERE, and the infrastructure
    /// project enabling it does not help.
    #[test]
    fn a_resource_in_a_project_node_is_judged_on_its_own_project() {
        let params = [("infra_project_name", "acme-infra-001"), ("svc_iac_account", "svc-iac-001")];
        let providers_tf = format!(
            "{}provider \"google\" {{\n  alias = \"project_data\"\n  project = \"acme-data-001\"\n  billing_project = \"acme-data-001\"\n  user_project_override = true\n}}\n",
            providers(&params)
        );
        let m = crate::manifest::Manifest::parse(
            "resource \"google_project_service\" \"infra_storage\" {\n  project = \"acme-infra-001\"\n  service = \"storage.googleapis.com\"\n  provider = google.google\n}\n\
             resource \"google_storage_bucket\" \"state\" {\n  name = \"acme-data-001-state\"\n  project = \"acme-data-001\"\n  provider = google.project_data\n}\n",
        );
        let f = findings_for(&m, Some(&providers_tf), &params);
        assert!(
            says(&f, "storage.googleapis.com on acme-data-001 — needed by google_storage_bucket")
                && !says(&f, "storage.googleapis.com on acme-infra-001"),
            "{:?}",
            f.iter().map(|x| &x.message).collect::<Vec<_>>()
        );
    }

    /// A workload estate gets no role message — its roles are the organization's to grant
    /// (ADR 0101) — and no API message for the project its calls are billed to, the
    /// delegation's infrastructure project; an API missing on a project of its own is still
    /// found. The same estate as an organization's is judged in full.
    #[test]
    fn a_workload_estate_has_no_role_check_and_keeps_its_own_projects_api_check() {
        let params = [("infra_project_name", "da1b2-shop"), ("svc_iac_account", "svc-estate")];
        let env: satz_core::pipeline::Env = params.iter().map(|(k, v)| ((*k).to_string(), serde_yaml::Value::from(*v))).collect();
        let providers_tf = format!(
            "{}provider \"google\" {{\n  alias = \"project_p\"\n  project = \"acme-shop-dev\"\n  billing_project = \"acme-shop-dev\"\n  user_project_override = true\n}}\n",
            providers(&params)
        );
        let m = crate::manifest::Manifest::parse(
            "resource \"google_billing_budget\" \"b\" {\n  display_name = \"x\"\n  provider = google.google\n}\n\
             resource \"google_storage_bucket\" \"s\" {\n  name = \"s\"\n  project = \"acme-shop-dev\"\n  provider = google.project_p\n}\n",
        );
        let run = |workload: bool| {
            let mut f = Vec::new();
            crate::prerequisite_findings(&m, Some(&providers_tf), &Default::default(), &env, workload, Path::new("estate.satz"), "estate.satz", "", "warn", &mut f);
            f
        };
        let f = run(true);
        let text = f.iter().map(|x| x.message.as_str()).collect::<Vec<_>>().join("\n");
        assert!(text.contains("storage.googleapis.com on acme-shop-dev — needed by google_storage_bucket"), "{}", text);
        assert!(!text.contains("on da1b2-shop") && !text.contains("roles/"), "{}", text);
        let f = run(false);
        assert!(says(&f, "billingbudgets.googleapis.com on da1b2-shop") && says(&f, "lacks roles"), "{:?}", f.iter().map(|x| &x.message).collect::<Vec<_>>());
    }

    /// No `providers.tf` — its emission failed, which is its own message — is no
    /// silent pass for the API half.
    #[test]
    fn no_providers_is_said_not_passed() {
        let f = findings_for(&manifest(), None, &[("infra_project_name", "acme-infra-001")]);
        assert!(says(&f, "`providers.tf` was not written"), "{:?}", f.iter().map(|x| &x.message).collect::<Vec<_>>());
    }

    fn says(f: &[crate::findings::Finding], needle: &str) -> bool {
        f.iter().any(|x| x.message.contains(needle))
    }

    /// The defect itself: an estate that binds the infrastructure project but no service
    /// account gets the API message, and a note for the half that was skipped.
    #[test]
    fn an_estate_without_a_service_account_still_gets_the_api_half() {
        let f = findings(&[("infra_project_name", "acme-infra-001")]);
        assert!(
            says(&f, "storage.googleapis.com") && says(&f, "acme-infra-001"),
            "the API half stayed silent: {:?}",
            f.iter().map(|x| &x.message).collect::<Vec<_>>()
        );
        assert!(
            says(&f, "the roles this estate's resource types need were not checked")
                && says(&f, "`svc_iac_account`"),
            "the half that was skipped said nothing: {:?}",
            f.iter().map(|x| &x.message).collect::<Vec<_>>()
        );
    }

    /// An estate that binds neither param gets one note per half, naming the
    /// param each half needs — and neither note fails a transpile: not being able
    /// to check something is not a message against the estate.
    #[test]
    fn an_estate_without_either_param_is_told_what_is_missing() {
        let f = findings(&[]);
        assert!(
            says(&f, "the APIs this estate's resources need were not checked")
                && says(&f, "`infra_project_name`"),
            "the API half said nothing: {:?}",
            f.iter().map(|x| &x.message).collect::<Vec<_>>()
        );
        assert!(
            says(&f, "the roles this estate's resource types need were not checked"),
            "the role half said nothing: {:?}",
            f.iter().map(|x| &x.message).collect::<Vec<_>>()
        );
        assert!(
            f.iter().all(|x| x.severity == crate::findings::Severity::Info),
            "an unchecked half refuses a transpile: {:?}",
            f.iter().map(|x| (&x.severity, &x.message)).collect::<Vec<_>>()
        );
        assert!(!f.is_empty());
    }

    /// Both params bound: the check runs, and says nothing about not checking.
    #[test]
    fn an_estate_that_binds_both_is_checked() {
        let f = findings(&[("infra_project_name", "acme-infra-001"), ("svc_iac_account", "svc-iac-001")]);
        assert!(!says(&f, "were not checked"), "{:?}", f.iter().map(|x| &x.message).collect::<Vec<_>>());
        assert!(says(&f, "storage.googleapis.com"), "{:?}", f.iter().map(|x| &x.message).collect::<Vec<_>>());
        assert!(
            says(&f, "svc-iac-001@acme-infra-001.iam.gserviceaccount.com"),
            "{:?}",
            f.iter().map(|x| &x.message).collect::<Vec<_>>()
        );
    }

    /// `validation_level = "none"` still skips the whole check — the note is not
    /// a way around that switch.
    #[test]
    fn the_level_none_still_silences_everything() {
        let mut f = Vec::new();
        crate::prerequisite_findings(
            &manifest(),
            Some(&providers(&[])),
            &Default::default(),
            &BTreeMap::new(),
            false,
            Path::new("estate.satz"),
            "estate.satz",
            "",
            "none",
            &mut f,
        );
        assert!(f.is_empty(), "{:?}", f.iter().map(|x| &x.message).collect::<Vec<_>>());
    }
}

#[cfg(test)]
mod variables_gate {
    //! `variables.tf` and `terraform.tfvars` come out of one walk, and `tofu` checks
    //! one against the other before it does anything: a declared type that does not
    //! accept the value beside it refuses the apply, and the operator can fix neither
    //! file. The CIS baseline shipped that way — `cis_sa_key_creation_rules`, a list of
    //! objects, declared `list(string)` — and nothing failed until a customer's first
    //! apply. Here every param of every case, the `tests/iac/` cases using every pack,
    //! meets its declaration.
    use std::path::Path;

    /// Terraform's conversion, for the types `emitter::variable_type` declares: a
    /// string takes any scalar, a bool or a number its own kind or the string that
    /// spells one, a list or a map of strings a collection of scalars, `any` anything.
    fn accepts(ty: &str, v: &serde_yaml::Value) -> bool {
        use serde_yaml::Value;
        let scalar = |v: &Value| matches!(v, Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_));
        match ty {
            "any" => true,
            "string" => scalar(v),
            "bool" => matches!(v, Value::Bool(_)) || matches!(v.as_str(), Some("true" | "false")),
            "number" => matches!(v, Value::Number(_)) || v.as_str().is_some_and(|s| s.parse::<f64>().is_ok()),
            "list(string)" => v.as_sequence().is_some_and(|items| items.iter().all(scalar)),
            "map(string)" => v.as_mapping().is_some_and(|m| m.values().all(scalar)),
            other => panic!("no conversion rule for `{other}` — emitter::variable_type declares a type this gate does not know"),
        }
    }

    #[test]
    fn the_model_refuses_what_tofu_refused() {
        let rules: serde_yaml::Value = serde_yaml::from_str("[{enforce: 'TRUE'}]").unwrap();
        assert!(!accepts("list(string)", &rules), "the declaration the CIS baseline shipped with");
        assert!(accepts(crate::emitter::variable_type(&rules), &rules));
        let names: serde_yaml::Value = serde_yaml::from_str("[a, true, 3]").unwrap();
        assert_eq!(crate::emitter::variable_type(&names), "list(string)", "a list of scalars keeps its type");
    }

    /// The attribute half of the same promise: nothing the library writes has a literal
    /// the provider schema's type refuses. The customer apply that found the check —
    /// `notification_emails` a string where a set belongs — came from an answer; this
    /// holds the packs' own defaults to it.
    #[test]
    fn no_case_emits_an_attribute_the_schema_refuses() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let reg = super::corpus::registry();
        let mut checked = 0;
        for dir in ["tests/iac", "tests/corpus"] {
            for entry in std::fs::read_dir(root.join(dir)).expect("case directory").flatten() {
                let case = entry.path();
                if !case.join("main.satz").exists() {
                    continue;
                }
                let (out, _) = super::manifest_gate::emit_case(&case, &reg);
                assert!(out.wrong_shapes.is_empty(), "{}: {:?}", case.display(), out.wrong_shapes);
                checked += out.manifest.resources.len();
            }
        }
        assert!(checked >= 200, "only {checked} resources checked");
    }

    #[test]
    fn every_param_s_declared_type_accepts_its_value() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let reg = super::corpus::registry();
        let mut checked = 0;
        let mut collections = 0;
        for dir in ["tests/iac", "tests/corpus"] {
            for entry in std::fs::read_dir(root.join(dir)).expect("case directory").flatten() {
                let case = entry.path();
                if !case.join("main.satz").exists() {
                    continue;
                }
                let (_, fe) = super::manifest_gate::emit_case(&case, &reg);
                for (name, value) in &fe.tfvars {
                    let ty = crate::emitter::variable_type(value);
                    assert!(
                        accepts(ty, value),
                        "{}: `{}` is declared `{}` and its value is {:?} — tofu refuses the apply",
                        case.display(),
                        name,
                        ty,
                        value
                    );
                    checked += 1;
                    collections += usize::from(value.is_sequence() || value.is_mapping());
                }
            }
        }
        // a gate over scalars alone would not have met the list of objects
        assert!(checked >= 100 && collections >= 10, "checked {checked} params, {collections} collections");
    }
}

#[cfg(test)]
mod reset_replace {
    //! E14's first apply after the 2.7 pass: adopt had moved a legacy twin onto
    //! its `-superseded` address, the plan updated it in place with its old rules
    //! and `reset = true`, and the API refused. `plan` and `apply` replace it.
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_policy_holding_rules_and_declared_reset_is_replaced() {
        let manifest = crate::manifest::Manifest::parse(
            "resource \"google_org_policy_policy\" \"twin_superseded\" {\n  name = \"a\"\n  spec {\n    reset = true\n  }\n}\n\
             resource \"google_org_policy_policy\" \"fresh_reset\" {\n  name = \"b\"\n  spec {\n    reset = true\n  }\n}\n\
             resource \"google_org_policy_policy\" \"enforced\" {\n  name = \"c\"\n  spec {\n    rules {\n      enforce = \"TRUE\"\n    }\n  }\n}\n",
        );
        let state = crate::bootstrap::StateIndex::default()
            .with_rules(&["google_org_policy_policy.twin_superseded", "google_org_policy_policy.enforced"]);
        // not a reset declaration without rules in the state, and not a policy that keeps its rules
        assert_eq!(reset_replacements(&manifest, &state), ["google_org_policy_policy.twin_superseded"]);
    }

    #[test]
    fn a_saved_plan_a_destroy_and_a_refresh_take_no_replace() {
        assert_eq!(replace_args(&args(&[])), Some(Default::default()));
        assert!(replace_args(&args(&["-auto-approve", "-var-file", "x.tfvars", "-parallelism=4"])).is_some());
        assert_eq!(replace_args(&args(&["plan.tfplan"])), None);
        assert_eq!(replace_args(&args(&["-auto-approve", "plan.tfplan"])), None);
        assert_eq!(replace_args(&args(&["-destroy"])), None);
        assert_eq!(replace_args(&args(&["-refresh-only"])), None);
        // what the operator already replaces is not added twice, in either form
        let r = replace_args(&args(&["-replace=google_org_policy_policy.a", "-replace", "google_org_policy_policy.b"])).unwrap();
        assert_eq!(r.into_iter().collect::<Vec<_>>(), ["google_org_policy_policy.a", "google_org_policy_policy.b"]);
    }
}

#[cfg(test)]
mod api_preflight {
    //! What `plan` and `apply` read out of the written directory before they
    //! start the tool: the project every call is billed to, the identity to ask
    //! as, and the APIs the estate declares there.
    use super::*;

    const PROVIDERS: &str = r#"
provider "google" {
  alias = "google"
  project = "corp-infra-001"
  billing_project = "corp-infra-001"
  user_project_override = true
  impersonate_service_account = "svc-iac-001@corp-infra-001.iam.gserviceaccount.com"
}

provider "google-beta" {
  alias = "google-beta"
  billing_project = "corp-infra-001"
}

provider "google" {
  alias = "project_logsink"
  project = "corp-log-infra-001"
  billing_project = "corp-log-infra-001"
}
"#;

    fn read(text: &str) -> EmittedProvider {
        default_google_provider(hcl::parse(text).expect("parses").blocks())
    }

    #[test]
    fn the_billed_project_and_the_identity_come_from_the_default_provider() {
        // A per-project alias carries its own project in local mode, so taking
        // whichever block came first would make the answer depend on emission
        // order — and enable a project's APIs on another project.
        let p = read(PROVIDERS);
        assert_eq!(p.billing_project.as_deref(), Some("corp-infra-001"));
        assert_eq!(
            p.impersonate.as_deref(),
            Some("svc-iac-001@corp-infra-001.iam.gserviceaccount.com")
        );
    }

    #[test]
    fn a_local_mode_provider_names_no_identity() {
        let p = read("provider \"google\" {\n  alias = \"google\"\n  billing_project = \"corp-infra-001\"\n}\n");
        assert_eq!(p.billing_project.as_deref(), Some("corp-infra-001"));
        assert_eq!(p.impersonate, None);
        // nothing to check where no provider bills centrally
        assert_eq!(read("terraform {\n}\n"), EmittedProvider::default());
    }

    #[test]
    fn the_declared_apis_are_the_ones_on_the_billed_project() {
        // The services of another project are that project's business; the
        // refresh is billed here.
        let manifest = crate::manifest::Manifest::parse(
            "resource \"google_project\" \"infra\" {\n  project_id = \"corp-infra-001\"\n}\n\
             resource \"google_project_service\" \"infra_iam\" {\n  project = google_project.infra.project_id\n  service = \"iam.googleapis.com\"\n}\n\
             resource \"google_project_service\" \"infra_asset\" {\n  project = \"corp-infra-001\"\n  service = \"cloudasset.googleapis.com\"\n}\n\
             resource \"google_project_service\" \"other\" {\n  project = \"corp-log-infra-001\"\n  service = \"logging.googleapis.com\"\n}\n",
        );
        assert_eq!(
            crate::prerequisites::declared_apis(&manifest, "corp-infra-001"),
            ["cloudasset.googleapis.com", "iam.googleapis.com"]
        );
    }

    /// The API prerequisites check works on every project a provider bills to. The default
    /// provider's project always exists; a project node's own does when the estate
    /// adopts it by an `import` block, and otherwise only when the state holds it —
    /// a project this run creates has nothing to refresh and cannot take an API yet.
    #[test]
    fn the_preflight_checks_every_billed_project_that_exists() {
        let billing = crate::prerequisites::Billing::parse(
            "provider \"google\" {\n  alias = \"google\"\n  billing_project = \"corp-infra-001\"\n}\n\
             provider \"google\" {\n  alias = \"project_data\"\n  billing_project = \"corp-data-001\"\n}\n\
             provider \"google\" {\n  alias = \"project_logs\"\n  billing_project = \"corp-logs-001\"\n}\n\
             provider \"google\" {\n  alias = \"project_empty\"\n  billing_project = \"corp-empty-001\"\n}\n",
            &Default::default(),
        )
        .unwrap();
        let mut manifest = crate::manifest::Manifest::parse(
            "resource \"google_project\" \"data\" {\n  project_id = \"corp-data-001\"\n}\n\
             resource \"google_project\" \"logs\" {\n  project_id = \"corp-logs-001\"\n}\n\
             resource \"google_project\" \"empty\" {\n  project_id = \"corp-empty-001\"\n}\n\
             resource \"google_project_service\" \"infra_iam\" {\n  project = \"corp-infra-001\"\n  service = \"iam.googleapis.com\"\n}\n\
             resource \"google_project_service\" \"data_bq\" {\n  project = google_project.data.project_id\n  service = \"bigquery.googleapis.com\"\n}\n\
             resource \"google_project_service\" \"logs_logging\" {\n  project = google_project.logs.project_id\n  service = \"logging.googleapis.com\"\n}\n",
        );
        let imports = hcl::parse("import {\n  to = google_project.logs\n  id = \"corp-logs-001\"\n}\n").unwrap();
        manifest.attach_imports(imports.blocks());
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            super::api_preflight_steps(&billing, &manifest),
            [
                super::ApiPreflightStep::IfManaged("corp-data-001".into(), "google_project.data".into(), v(&["bigquery.googleapis.com"])),
                super::ApiPreflightStep::NoneDeclared("corp-empty-001".into()),
                super::ApiPreflightStep::Check("corp-infra-001".into(), v(&["iam.googleapis.com"])),
                super::ApiPreflightStep::Check("corp-logs-001".into(), v(&["logging.googleapis.com"])),
            ]
        );
    }

    #[test]
    fn a_refusal_prints_the_command_that_does_it_by_hand() {
        let r = crate::prerequisites::ApiRefusal {
            project: "corp-infra-001".to_string(),
            enable: vec!["cloudasset.googleapis.com".to_string(), "iam.googleapis.com".to_string()],
            why: "satz could not enable them".to_string(),
            detail: "403 Forbidden [PERMISSION_DENIED]".to_string(),
        };
        assert!(
            r.render().contains(
                "gcloud services enable cloudasset.googleapis.com iam.googleapis.com --project corp-infra-001"
            ),
            "{}",
            r.render()
        );
        // the reason the operator can act on comes before the body they cannot
        assert!(r.render().find("gcloud").unwrap() < r.render().find("403").unwrap());
        assert!(r.summary().contains("nothing was planned or applied"));
    }

    #[test]
    fn nothing_to_do_says_so_and_a_change_names_every_api() {
        let done = crate::prerequisites::ApiPreflight {
            project: "corp-infra-001".to_string(),
            declared: vec!["iam.googleapis.com".to_string()],
            enabled: Vec::new(),
            deferred: Vec::new(),
        };
        assert_eq!(done.render(), "APIs on corp-infra-001: 1 declared, all enabled\n");
        let changed = crate::prerequisites::ApiPreflight {
            enabled: vec!["iam.googleapis.com".to_string()],
            ..done
        };
        assert!(changed.render().contains("1 declared, 1 off"));
        assert!(changed.render().contains("  enabled iam.googleapis.com\n"));
    }
}

#[cfg(test)]
mod import_id_channels {
    //! `"import-id"` on every kind of written resource. The emitter used to
    //! drop it silently for IAM bindings and nested project services, and
    //! memberships had no channel at all.
    use super::*;

    const ESTATE: &str = r#"estate import_channels

params {
  customer_organization_id = "123456789012"
  customer_id = "C0example"
  customer_domain = "example.com"
}

terraform {
  backend {
    local { path = "terraform.tfstate" }
  }
}

google_organization_iam_member {
  "group:gcp-org-admins@{customer_domain}" = [
    "roles/viewer",
    { role = "roles/browser" "import-id" = "123456789012 roles/browser group:gcp-org-admins@example.com" },
  ]
}

google_project {
  infra {
    "import-id" = "acme-infra-001"
    project_id = "acme-infra-001"
    project_service = [
      "logging.googleapis.com",
      { service = "storage.googleapis.com" "import-id" = "acme-infra-001/storage.googleapis.com" },
    ]
  }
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
"#;

    fn pipeline_b(reg: &ResourceRegistry) -> crate::emitter::EmitOut {
        let resolver = crate::EstateResolver { registry: reg };
        let fe = satz_core::pipeline::compile_estate("main.satz", ESTATE, &resolver, &|p| Err(format!("no use: {}", p)))
            .expect("front-end");
        let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
        assert!(folded.conflicts().is_empty());
        let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
        ctx.registry = Some(reg);
        crate::emitter::emit(&folded, &ctx).expect("emit")
    }

    /// `private` is satz's: it reaches no resource body, the manifest records the
    /// address, and anything but `true` or `false` is refused.
    #[test]
    fn private_marks_the_manifest_and_never_reaches_main_tf() {
        let reg = super::corpus::registry();
        let resolver = crate::EstateResolver { registry: &reg };
        let emit = |private: &str| {
            let src = ESTATE.replace("    \"import-id\" = \"acme-infra-001\"\n", &format!("    \"import-id\" = \"acme-infra-001\"\n    private = {}\n", private));
            let fe = satz_core::pipeline::compile_estate("main.satz", &src, &resolver, &|p| Err(format!("no use: {}", p))).expect("front-end");
            let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
            let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
            ctx.registry = Some(&reg);
            crate::emitter::emit(&folded, &ctx)
        };
        let b = emit("true").expect("emit");
        assert!(!b.main_tf.contains("private"), "{}", b.main_tf);
        assert_eq!(b.manifest.private.iter().collect::<Vec<_>>(), ["google_project.infra"]);
        assert!(emit("false").expect("emit").manifest.private.is_empty());
        let e = emit("\"yes\"").err().expect("refused");
        assert!(e.contains("google_project.infra") && e.contains("it is `true` or `false`"), "{}", e);
    }

    #[test]
    fn every_channel_emits_its_import_block() {
        let reg = super::corpus::registry();
        let b = pipeline_b(&reg);

        let binding = crate::emit_shared::iam_member_label("group:gcp-org-admins@example.com", "roles/browser", None, "");
        let membership = crate::emit_shared::membership_resource_label("gcp_auditors", "user:b@example.com");
        for (to, id) in [
            (format!("google_organization_iam_member.{}", binding), "123456789012 roles/browser group:gcp-org-admins@example.com"),
            ("google_project.infra".to_string(), "acme-infra-001"),
            ("google_project_service.infra_storage_googleapis_com".to_string(), "acme-infra-001/storage.googleapis.com"),
            ("google_cloud_identity_group.gcp_auditors".to_string(), "groups/00abc"),
            (format!("google_cloud_identity_group_membership.{}", membership), "groups/00abc/memberships/111"),
        ] {
            assert!(b.imports_tf.contains(&format!("to = {}", to)), "missing import for {}:\n{}", to, b.imports_tf);
            assert!(b.imports_tf.contains(&format!("id = \"{}\"", id)), "missing id {}:\n{}", id, b.imports_tf);
        }
        assert!(!b.main_tf.contains("import-id"), "import-id must never reach a resource body:\n{}", b.main_tf);
        // the unadopted entries still write as resources
        assert!(b.manifest.addresses().contains("google_project_service.infra_logging_googleapis_com"));
        assert_eq!(b.manifest.of_type("google_cloud_identity_group_membership").count(), 2);
    }

    /// Defect #33, closed: a folder's attributes beyond the fixed set used to
    /// be dropped without a warning.
    #[test]
    fn folder_emits_every_attribute_it_declares() {
        let reg = super::corpus::registry();
        let resolver = crate::EstateResolver { registry: &reg };
        let src = ESTATE.replace(
            "google_project {",
            "google_folder {\n  shared {\n    display_name = \"Shared\"\n    deletion_protection = false\n    tags = { \"123/env\" = \"prod\" }\n  }\n}\n\ngoogle_project {",
        );
        let fe = satz_core::pipeline::compile_estate("main.satz", &src, &resolver, &|p| Err(format!("no use: {}", p)))
            .expect("front-end");
        let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
        let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
        ctx.registry = Some(&reg);
        let out = crate::emitter::emit(&folded, &ctx).expect("emit");
        assert!(out.main_tf.contains("deletion_protection = false"), "{}", out.main_tf);
        assert!(out.main_tf.contains("\"123/env\" = \"prod\""), "{}", out.main_tf);
        assert!(out.main_tf.contains("display_name = \"Shared\""), "{}", out.main_tf);
    }

    /// satz writes no deletion default of its own (ADR 0061): a project and a
    /// folder come out as the estate declares them, so the provider's own
    /// protection stands until the estate says otherwise, and an estate meant to
    /// be torn down says so in one attribute per node.
    #[test]
    fn deletion_protection_is_the_estates_word_and_never_satzs() {
        let reg = super::corpus::registry();
        let emit = |src: &str| {
            let resolver = crate::EstateResolver { registry: &reg };
            let fe = satz_core::pipeline::compile_estate("main.satz", src, &resolver, &|p| Err(format!("no use: {}", p)))
                .expect("front-end");
            let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
            let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
            ctx.registry = Some(&reg);
            crate::emitter::emit(&folded, &ctx).expect("emit").main_tf
        };
        let folder = "google_folder {\n  shared {\n    display_name = \"Shared\"\n  }\n}\n\ngoogle_project {";

        // declared nowhere: written nowhere — `tofu destroy` is refused by the
        // provider, which is what protects a customer's project
        let plain = emit(&ESTATE.replace("google_project {", folder));
        assert!(!plain.contains("deletion_policy"), "satz wrote a deletion policy nobody declared:\n{}", plain);
        assert!(!plain.contains("deletion_protection"), "satz wrote a deletion protection nobody declared:\n{}", plain);

        // declared: written as declared — the teardown edit, one per node
        let torn_down = emit(
            &ESTATE
                .replace("google_project {", &folder.replace("display_name = \"Shared\"", "display_name = \"Shared\"\n    deletion_protection = false"))
                .replace("project_id = \"acme-infra-001\"", "project_id = \"acme-infra-001\"\n    deletion_policy  = \"DELETE\""),
        );
        assert!(torn_down.contains("deletion_protection = false"), "{}", torn_down);
        assert!(torn_down.contains("deletion_policy  = \"DELETE\"") || torn_down.contains("deletion_policy = \"DELETE\""), "{}", torn_down);
    }

    #[test]
    fn two_different_ids_for_one_binding_refuse() {
        use satz_core::algebra::GrantEdge;
        let mut edges = std::collections::BTreeSet::new();
        for id in ["one", "two"] {
            edges.insert(GrantEdge { member: "user:x@example.com".into(), role: "roles/viewer".into(), import_id: id.into(), ..Default::default() });
        }
        let err = crate::emitter::reconciled_edges(&edges).unwrap_err();
        assert!(err.contains("two different import-ids"), "{}", err);

        let mut merged = std::collections::BTreeSet::new();
        merged.insert(GrantEdge { member: "u".into(), role: "r".into(), ..Default::default() });
        merged.insert(GrantEdge { member: "u".into(), role: "r".into(), import_id: "x".into(), ..Default::default() });
        let got = crate::emitter::reconciled_edges(&merged).unwrap();
        assert_eq!(got.len(), 1, "with and without an id is one binding");
        assert_eq!(got[0].import_id, "x");
    }
}

#[cfg(test)]
mod schema_typed_bodies {
    //! Every key of a resource body is the provider's or satz's own. The estate
    //! resolver answers from the real schema fixture, which is what production
    //! transpiles against.

    fn compile(src: &str) -> Result<(), String> {
        let reg = super::corpus::registry();
        let resolver = crate::EstateResolver { registry: &reg };
        satz_core::pipeline::compile_estate("main.satz", src, &resolver, &|p| Err(format!("no use: {}", p)))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    const HEAD: &str = r#"estate body_keys

params {
  customer_organization_id = "123456789012"
  customer_id = "C0example"
  customer_domain = "example.com"
}

terraform {
  backend {
    local { path = "terraform.tfstate" }
  }
}
"#;

    /// A project's parent is `folder_id` or `org_id`; `parent` is the Resource
    /// Manager path, which `google_project` has no attribute for. It used to
    /// transpile and reach `main.tf`, where `tofu validate` was the first to say so.
    #[test]
    fn a_project_body_is_refused_an_argument_the_provider_has_not() {
        let err = compile(&format!(
            "{}\ngoogle_project {{\n  archive {{\n    project_id = \"corp-archive-001\"\n    parent = \"organizations/123456789012\"\n  }}\n}}\n",
            HEAD
        ))
        .expect_err("a key the schema does not name is refused");
        // file, line and key — the estate reads where to go, not just what is wrong
        assert!(err.starts_with("main.satz:18: google_project: unknown key `parent`"), "{}", err);
    }

    /// The same rule one level down: a block's own keys are the schema's too.
    #[test]
    fn a_nested_block_is_refused_a_key_the_schema_does_not_name() {
        let err = compile(&format!(
            "{}\ngoogle_org_policy_policy {{\n  \"compute-disableSerialPortAccess\" {{\n    spec {{\n      bogus = true\n    }}\n  }}\n}}\n",
            HEAD
        ))
        .expect_err("a key the schema does not name is refused");
        assert!(err.contains("google_org_policy_policy spec: unknown key `bogus`"), "{}", err);
    }

    /// What a project body carries besides the provider's own arguments:
    /// `project_service` (satz writes one `google_project_service` per entry),
    /// `"import-id"` (an `import` block) and nested resource types (the project
    /// is the scope they are written in). None of the three is an attribute of
    /// `google_project`, and all three transpile.
    #[test]
    fn a_project_keeps_what_satz_reads_itself() {
        compile(&format!(
            "{}\ngoogle_project {{\n  infra {{\n    \"import-id\" = \"corp-infra-001\"\n    project_id = \"corp-infra-001\"\n    project_service = [\"storage.googleapis.com\"]\n    google_storage_bucket {{\n      audit {{\n        name = \"corp-audit-logs\"\n        location = \"EU\"\n      }}\n    }}\n  }}\n}}\n",
            HEAD
        ))
        .expect("a project body carrying what satz reads itself transpiles");
    }
}

#[cfg(test)]
mod import_skipped_report {
    //! An import may be partial; it may not be silent about it. Every
    //! resource the state had and the estate does not is named with a reason.
    use crate::discovery::{Discoverer, SkipReason};

    const STATE: &str = r#"{"values":{"root_module":{"resources":[
      {"type":"google_project","name":"infra","values":{"project_id":"acme-infra","name":"Infra"}},
      {"type":"google_storage_bucket","name":"logs","values":{"name":"acme-logs","project":"acme-infra"}},
      {"type":"google_storage_bucket","name":"stray","values":{"name":"acme-stray","project":"not-imported"}},
      {"type":"google_compute_network","name":"vpc","values":{"name":"vpc","project":"acme-infra"}},
      {"type":"google_pubsub_topic","name":"t","values":{"name":"t","project":"acme-infra"}}
    ]}}}"#;

    #[test]
    fn every_left_out_resource_is_named_with_its_reason() {
        let state: serde_json::Value = serde_json::from_str(STATE).unwrap();
        let enabled = ["google_project", "google_storage_bucket"].into_iter().map(String::from).collect();
        let filtered = ["google_compute_network"].into_iter().map(String::from).collect();
        let found = Discoverer::new(state, None, Some(enabled), filtered, Default::default()).discover().unwrap();
        let mut got: Vec<(String, String, SkipReason)> =
            found.skipped.iter().map(|s| (s.tf_type.clone(), s.what.clone(), s.reason.clone())).collect();
        got.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        assert_eq!(
            got,
            vec![
                ("google_compute_network".into(), "vpc".into(), SkipReason::Filtered),
                ("google_pubsub_topic".into(), "t".into(), SkipReason::TypeOff),
                ("google_storage_bucket".into(), "stray".into(), SkipReason::ParentNotFound("project not-imported".into())),
            ]
        );
        // and the one that fit is in the estate
        let infra = &found.config.project.as_ref().unwrap()["infra"];
        assert!(infra.extra.contains_key("google_storage_bucket"), "{:?}", infra.extra.keys().collect::<Vec<_>>());
    }

    /// F5a: a key the provider schema does not know is API vocabulary and
    /// would not plan — dropped, and named.
    #[test]
    fn unknown_attributes_are_dropped_and_reported() {
        let reg = super::corpus::registry();
        let state: serde_json::Value = serde_json::from_str(r#"{"values":{"root_module":{"resources":[
          {"type":"google_project","name":"infra","values":{"project_id":"acme-infra","name":"Infra"}},
          {"type":"google_storage_bucket","name":"logs","values":{"name":"acme-logs","project":"acme-infra","location":"EU",
             "lifecycle":{"rule":[{"action":{"type":"Delete"},"condition":{"age":30}}]},
             "versioning":{"enabled":true}}}
        ]}}}"#).unwrap();
        let enabled = ["google_project", "google_storage_bucket"].into_iter().map(String::from).collect();
        let found = Discoverer::new(state, Some(reg), Some(enabled), Default::default(), Default::default()).discover().unwrap();
        let dropped: Vec<(&str, &str, &str)> =
            found.dropped_attrs.iter().map(|d| (d.tf_type.as_str(), d.what.as_str(), d.path.as_str())).collect();
        assert_eq!(dropped, vec![("google_storage_bucket", "logs", "lifecycle.rule")]);
        assert!(
            found.dropped_attrs.iter().all(|d| d.why == crate::discovery::DropReason::Vocabulary),
            "{:?}",
            found.dropped_attrs
        );
        let bucket = &found.config.project.as_ref().unwrap()["infra"].extra["google_storage_bucket"];
        let text = serde_yaml::to_string(bucket).unwrap();
        assert!(!text.contains("lifecycle"), "{}", text);
        assert!(text.contains("versioning"), "a known block survives:\n{}", text);
    }

    #[test]
    fn organization_comes_from_the_ancestor_chain() {
        use crate::discovery::organization_from_ancestors;
        let anc = vec!["projects/123".to_string(), "folders/456".to_string(), "organizations/789".to_string()];
        assert_eq!(organization_from_ancestors(&anc).as_deref(), Some("789"));
        assert_eq!(organization_from_ancestors(&Vec::<String>::new()), None);
    }
}

#[cfg(test)]
mod init_template {
    //! The estate `init` writes must transpile through the fragment pipeline and
    //! write exactly the labels `bootstrap` imports by name.

    #[test]
    fn the_generated_estate_compiles_and_carries_bootstraps_labels() {
        let dir = std::env::temp_dir().join(format!("satz-init-tpl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("C0example.satz");
        crate::template::generate_template(&crate::template::tests::args("first.admin", "example.com"), Some(&crate::template::tests::shipped()), &path).unwrap();
        let src = std::fs::read_to_string(&path).unwrap();

        let reg = super::corpus::registry();
        let resolver = crate::EstateResolver { registry: &reg };
        // An init estate carries no uncommented pack line: it must transpile with no presets
        // fetched, because `satz bootstrap` is the very next command the operator runs.
        let fe = satz_core::pipeline::compile_estate("C0example.satz", &src, &resolver, &|p| Err(format!("no use: {}", p)))
            .unwrap_or_else(|e| panic!("init template does not transpile: {:?}\n{}", e, src));
        let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
        assert!(folded.conflicts().is_empty());
        let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
        ctx.registry = Some(&reg);
        let out = crate::emitter::emit(&folded, &ctx).expect("emit");
        let addrs = out.manifest.addresses();
        for a in [
            "google_folder.infra_folder",
            "google_project.infra",
            "google_storage_bucket.state",
            "google_service_account.provisioner",
            "google_cloud_identity_group.svc_iac_users",
        ] {
            assert!(addrs.contains(a), "bootstrap imports {} by name; got {:?}", a, addrs);
        }
        // The CIS pack claims CIS 5.0 §2.14 (Cloud Asset Inventory enabled) against the
        // service the scaffold enables here, rather than declaring a second
        // `google_project_service` for the same API on the same project. That makes the
        // derived address part of the same contract as the labels above: it is
        // `<project label>_<service, dots to underscores>`, so renaming the project
        // label or dropping the service turns a satisfied control into a broken claim
        // in every estate. Fails here first.
        assert!(
            addrs.contains("google_project_service.infra_cloudasset_googleapis_com"),
            "the CIS pack claims 5.0 §2.14 against this address; got {:?}",
            addrs
        );
        assert!(out.imports_tf.contains("google_storage_bucket.state"), "{}", out.imports_tf);
        // the membership writes the bare email (prefix stripped), the organization grants keep it
        assert!(out.main_tf.contains("id = \"first.admin@example.com\""), "{}", out.main_tf);
        assert!(out.main_tf.contains("member = \"group:svc-iac-users@example.com\""), "{}", out.main_tf);
        assert!(out.main_tf.contains("svc-iac-users@example.com"), "{}", out.main_tf);
        assert_eq!(out.manifest.of_type("google_organization_iam_member").count(), 15);
        // named roles, not owner — and exactly what the template's own resource
        // types need, so a fresh estate has nothing to add
        let get = |k: &str| fe.env.get(k).and_then(|v| v.as_str()).map(str::to_string);
        let sa = crate::prerequisites::service_account_of(get).expect("the template names its estate account");
        let granted = crate::prerequisites::granted(&out.manifest, &sa);
        assert!(!granted.owner(), "the template grants roles/owner");
        let (needs, unknown) = crate::prerequisites::needs(&out.manifest);
        assert!(unknown.is_empty(), "the template writes types the role table does not know: {:?}", unknown);
        let missing = crate::prerequisites::missing(&needs, &granted);
        assert!(missing.is_empty(), "the template misses roles its own types need: {:?}", crate::prerequisites::describe(&crate::prerequisites::cover(&missing)));
        // and the other half of a prerequisite: the APIs its own types are served
        // by, on the project every call is billed to. A fresh estate that warns on
        // its first transpile is a scaffold that was never finished.
        let providers_tf =
            crate::emitter::emit_providers(&fe.config, &folded, &fe.env, &std::collections::HashMap::new(), &std::collections::HashMap::new(), None)
                .expect("the template's providers.tf writes");
        let billing = crate::prerequisites::Billing::parse(&providers_tf, &Default::default()).expect("the template's providers.tf parses");
        assert_eq!(billing.default_project().map(str::to_string), get("infra_project_name"), "the template bills to its infrastructure project");
        let check = crate::prerequisites::apis(&out.manifest, &billing);
        assert!(check.unbilled.is_empty(), "the template has resources no project is billed for: {:?}", check.unbilled);
        let missing_apis = check.missing();
        assert!(
            missing_apis.is_empty(),
            "the template misses APIs its own types need: {:?}",
            missing_apis.iter().map(|a| format!("{} on {}", a.api, a.project)).collect::<Vec<_>>()
        );
        // the estate account user group may act as the estate account, and only that one:
        // TokenCreator and serviceAccountUser on the account, not on the organization
        assert_eq!(out.manifest.of_type("google_service_account_iam_member").count(), 2);
        assert!(
            !out.manifest
                .of_type("google_organization_iam_member")
                .any(|r| r.attrs.get("role").map(String::as_str) == Some("roles/iam.serviceAccountTokenCreator")),
            "TokenCreator is granted at the organization:\n{}",
            out.main_tf
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The change notice is the map's choice `interface_notice`: its Pub/Sub option switches
    /// the pack on, and "none" — the option false — leaves it out, exports and all.
    #[test]
    fn the_notice_choice_gates_the_pubsub_pack() {
        let reg = super::corpus::registry();
        let resolver = crate::EstateResolver { registry: &reg };
        let load = |p: &str| std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(p)).map_err(|e| format!("{}: {}", p, e));
        let dir = std::env::temp_dir().join(format!("satz-notice-choice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("C0example.satz");
        crate::template::generate_template(&crate::template::tests::args("first.admin", "example.com"), None, &path).unwrap();
        let base = std::fs::read_to_string(&path).unwrap();
        for on in [true, false] {
            let src = base
                .replace(
                    "// use \"presets/estate-core.satz\"",
                    "use \"presets/estate-core.satz\"\nuse \"presets/estate-map.satz\"\nuse \"presets/interface-notice.satz\" when interface_notice_pubsub",
                )
                .replacen("params {\n", &format!("params {{\n  interface_notice_pubsub = {}\n", on), 1);
            let fe = satz_core::pipeline::compile_estate("C0example.satz", &src, &resolver, &load)
                .unwrap_or_else(|e| panic!("{}: {:?}", on, e));
            let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
            let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
            ctx.registry = Some(&reg);
            let out = crate::emitter::emit(&folded, &ctx).expect("emit");
            assert_eq!(out.manifest.addresses().contains("google_pubsub_topic.interface_notice"), on, "interface_notice_pubsub = {}", on);
            assert_eq!(fe.exports.iter().any(|x| x.name == "interface_topic"), on, "the pack's exports follow it");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The answer to `workload_folder_name` declares the workload folder, and the core
    /// interface — the one every project reads — carries it as `workload_folder`, a lookup of
    /// the folder the estate declares.
    #[test]
    fn the_core_interface_carries_the_workload_folder_the_answer_wrote() {
        let reg = super::corpus::registry();
        let resolver = crate::EstateResolver { registry: &reg };
        let dir = std::env::temp_dir().join(format!("satz-init-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let args = crate::template::tests::args("first.admin", "example.com");
        let path = dir.join("C0example.satz");
        crate::template::generate_template(&args, Some(&crate::template::tests::shipped()), &path).unwrap();
        let src = crate::template::tests::answered_workload_folder(&std::fs::read_to_string(&path).unwrap(), "Workloads");
        let fe = satz_core::pipeline::compile_estate("C0example.satz", &src, &resolver, &|p| Err(format!("no use: {}", p)))
            .unwrap_or_else(|e| panic!("{:?}\n{}", e, src));
        let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
        let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
        ctx.registry = Some(&reg);
        let out = crate::emitter::emit(&folded, &ctx).expect("emit");
        let i = crate::interface::build("c0example", &fe.exports, &fe.interfaces, &out.manifest, "hashicorp/google", Some("7.14.1")).unwrap();
        let root = i.outputs.iter().find(|o| o.interface.is_none() && o.name == "workload_folder").expect("the core export `workload_folder`");
        let core = i.module_files("core").into_iter().map(|(_, c)| c).collect::<String>();
        assert!(matches!(root.how, crate::interface::How::Lookup(_)), "{:?}", root.how);
        assert!(out.main_tf.contains("display_name = \"Workloads\""), "{}", out.main_tf);
        assert!(core.contains("data \"google_active_folder\" \"workload_folder\""), "{}", core);
        assert!(core.contains("value       = data.google_active_folder.workload_folder.name"), "{}", core);
        assert!(core.contains("output \"workload_folder\""), "{}", core);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod migrate_mode {
    //! `satz migrate` reads an estate's deployment mode as `whoami` and the emitter do —
    //! `local` when the estate declares none — so the migrate `whoami` suggests is one
    //! `migrate` runs.
    use super::*;

    const HEAD: &str = "estate migrating\n\nparams {\n  svc_iac_account    = \"svc-iac-001\"\n  infra_project_name = \"acme-infra-001\"\n";
    const TAIL: &str = "}\n\nterraform {\n  backend {\n    local { path = \"terraform.tfstate\" }\n  }\n}\n";
    const SA: &str = "svc-iac-001@acme-infra-001.iam.gserviceaccount.com";

    /// An estate in its own directory, with `packs` beside it; the config reads nothing else.
    fn estate(case: &str, params: &str, uses: &str, packs: &[(&str, &str)]) -> (PathBuf, ToolConfig) {
        let dir = std::env::temp_dir().join(format!("satz-migrate-mode-{}-{}", std::process::id(), case));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in packs {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let path = dir.join("migrating.satz");
        std::fs::write(&path, format!("{}{}{}{}", HEAD, params, TAIL, uses)).unwrap();
        let mut cfg = parse_tool_config(Path::new("/nonexistent/config.toml")).unwrap();
        cfg.include_dirs = Vec::new();
        (path, cfg)
    }

    /// What `whoami` reads off the file `migrate` would write.
    fn written(path: &Path, cfg: &ToolConfig, text: &str) -> crate::gcp::identity::EstateDeclaration {
        std::fs::write(path, text).unwrap();
        estate_declaration(path, path.display().to_string(), cfg).unwrap()
    }

    #[test]
    fn an_estate_that_declares_no_mode_is_local_and_the_switch_binds_cloud() {
        let (path, cfg) = estate("none", "", "", &[]);
        let whoami = estate_declaration(&path, path.display().to_string(), &cfg).unwrap();
        let switch = mode_switch(&path, &cfg, None).expect("an estate without the param migrates");
        assert_eq!((switch.from.as_str(), switch.to.as_str()), (whoami.mode.as_str(), "cloud"));
        let after = switch.after.expect("local to cloud changes the file");
        assert!(after.contains("  deployment_mode    = \"cloud\"\n}"), "the binding goes into params:\n{}", after);
        let now = written(&path, &cfg, &after);
        assert_eq!(now.impersonation_target(), Some(SA), "the account whoami named is the one now impersonated");
        // and back: the line is there now, so it is replaced, not added again
        let back = mode_switch(&path, &cfg, Some("local".into())).unwrap().after.unwrap();
        assert_eq!(back.matches("deployment_mode").count(), 1, "{}", back);
        assert_eq!(written(&path, &cfg, &back).mode, "local");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_declared_mode_is_replaced_and_its_comment_kept() {
        let (path, cfg) = estate("declared", "  deployment_mode    = \"local\" // switched by `satz migrate`\n", "", &[]);
        let after = mode_switch(&path, &cfg, Some("cloud".into())).unwrap().after.unwrap();
        assert!(after.contains("  deployment_mode    = \"cloud\" // switched by `satz migrate`\n"), "{}", after);
        assert_eq!(after.matches("deployment_mode").count(), 1, "{}", after);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// `presets/estate-core.satz` binds `deployment_mode = "local"` as a default: the switch
    /// binds the new mode in the estate, whose own params come first.
    #[test]
    fn a_mode_a_pack_defaults_is_overridden_in_the_estate() {
        let core = "// Bootstrap params.\npack core version \"1.0\"\n\nparams {\n  deployment_mode = \"local\"\n}\n";
        let (path, cfg) = estate("pack", "", "\nuse \"core.satz\"\n", &[("core.satz", core)]);
        let switch = mode_switch(&path, &cfg, None).unwrap();
        assert_eq!(switch.from, "local");
        let after = switch.after.unwrap();
        assert_eq!(written(&path, &cfg, &after).mode, "cloud", "the pack's default won over the estate:\n{}", after);
        assert_eq!(std::fs::read_to_string(path.parent().unwrap().join("core.satz")).unwrap(), core, "the pack was edited");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// The emitter writes a backend for `local` and for `cloud` and for nothing else, so
    /// those are the values `--mode` takes: the help lists them and clap refuses the rest
    /// before the estate is touched.
    #[test]
    fn the_mode_is_local_or_cloud_and_anything_else_is_refused() {
        let mut cmd = Cli::command();
        cmd.build();
        let migrate = cmd.find_subcommand("migrate").expect("migrate is a command");
        let mode = migrate.get_arguments().find(|a| a.get_id() == "mode").expect("migrate takes --mode");
        let values: Vec<String> = mode.get_possible_values().iter().map(|v| v.get_name().to_string()).collect();
        assert_eq!(values, ["local", "cloud"]);
        let err = Cli::command()
            .try_get_matches_from(["satz", "migrate", "x.satz", "--mode", "foo"])
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid value 'foo'"), "{err}");
        assert!(err.contains("local, cloud"), "{err}");
        let parsed = Cli::try_parse_from(["satz", "migrate", "x.satz", "--mode", "cloud"]).expect("parses").command;
        assert!(matches!(&parsed, Some(Commands::Migrate { mode: Some(m), .. }) if m == "cloud"));
    }

    #[test]
    fn the_mode_the_estate_runs_in_already_changes_nothing() {
        let (path, cfg) = estate("same", "", "", &[]);
        let switch = mode_switch(&path, &cfg, Some("local".into())).unwrap();
        assert!(switch.after.is_none(), "an estate that declares no mode is in local mode already");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    const UNDERIVABLE: &str = "satz cannot tell which identity this estate runs as, and runs nothing for it";

    /// Every reader of an estate's identity refuses one it cannot derive, with the same
    /// words: `whoami` (the declaration), the CLI's binding and `satz mcp`'s per-call scope
    /// (the target), and `migrate` (the switch). Reading it as "impersonates nothing" ran
    /// every live command as whoever was signed in.
    fn refused_everywhere(path: &Path, cfg: &ToolConfig, reason: &str) {
        let said = [
            ("whoami", estate_declaration(path, path.display().to_string(), cfg).map(|_| ()).unwrap_err()),
            ("the target", estate_impersonation_target(path, cfg).map(|_| ()).unwrap_err()),
            ("the binding", configure_estate_impersonation(path, cfg).unwrap_err()),
            ("migrate", mode_switch(path, cfg, Some("cloud".into())).map(|_| ()).unwrap_err().to_string()),
        ];
        for (who, e) in said {
            assert!(e.contains(reason), "{who} does not name the reason `{reason}`: {e}");
            assert!(e.contains(UNDERIVABLE), "{who} does not say the identity cannot be derived: {e}");
        }
    }

    /// A mode the transpile refuses is refused at the line the estate binds it on.
    #[test]
    fn a_mode_the_compile_refuses_is_refused_by_every_reader() {
        let (path, cfg) = estate("boot", "  deployment_mode    = \"boot\"\n", "", &[]);
        refused_everywhere(&path, &cfg, &format!("{}:6: `deployment_mode = \"boot\"`", path.display()));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Bound by a pack, the mode is refused naming the estate, at no line of it.
    #[test]
    fn a_refused_mode_a_pack_binds_is_refused_naming_the_estate() {
        let core = "// Bootstrap params.\npack core version \"1.0\"\n\nparams {\n  deployment_mode = \"boot\"\n}\n";
        let (path, cfg) = estate("boot-pack", "", "\nuse \"core.satz\"\n", &[("core.satz", core)]);
        refused_everywhere(&path, &cfg, &format!("{}: `deployment_mode = \"boot\"`", path.display()));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Params that do not parse have no mode and no account: the parser's error, at its line.
    #[test]
    fn params_that_do_not_parse_are_refused_by_every_reader() {
        let (path, cfg) = estate("unreadable", "  deployment_mode    = \"cloud\n", "", &[]);
        refused_everywhere(&path, &cfg, &format!("{}:6: newline in single-line string", path.display()));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Cloud mode without the account is refused at the line that binds the mode, by
    /// every reader, with the transpile's words.
    #[test]
    fn cloud_mode_without_the_account_is_refused_by_every_reader() {
        let (path, cfg) = estate("no-account", "  deployment_mode    = \"cloud\"\n", "", &[]);
        std::fs::write(&path, fsx::read_to_string(&path).unwrap().replace("  svc_iac_account    = \"svc-iac-001\"\n", "")).unwrap();
        refused_everywhere(
            &path,
            &cfg,
            &format!("{}:5: `deployment_mode = \"cloud\"` without a value for `svc_iac_account`: ", path.display()),
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// `migrate --mode cloud` on a local estate that names no account is refused before
    /// the file is touched, naming the params — not written and then refused by the transpile.
    #[test]
    fn migrating_to_cloud_without_the_account_is_refused_before_the_file_is_touched() {
        let (path, cfg) = estate("migrate-no-account", "", "", &[]);
        let text = fsx::read_to_string(&path).unwrap().replace("  infra_project_name = \"acme-infra-001\"\n", "");
        std::fs::write(&path, &text).unwrap();
        assert_eq!(estate_declaration(&path, path.display().to_string(), &cfg).unwrap().mode, "local");
        let e = mode_switch(&path, &cfg, Some("cloud".into())).map(|_| ()).unwrap_err().to_string();
        assert!(e.contains("`deployment_mode = \"cloud\"` without a value for `infra_project_name`: "), "{e}");
        assert!(e.contains("the estate stays in local mode, and nothing was changed"), "{e}");
        assert_eq!(fsx::read_to_string(&path).unwrap(), text, "the refused switch edited the estate");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}

#[cfg(test)]
mod import_identity {
    //! As whom a live `satz import` reads a customer's organization.
    //!
    //! `roles/cloudasset.viewer` on an organization satz set up is the estate
    //! account's and nobody else's, so a sweep that cannot be that account cannot
    //! read the organization satz itself prescribes: `satz import
    //! organizations/<id>` was refused by Cloud Asset Inventory while the same
    //! sweep through `--into` succeeded. Two flags now name the estate to be, and
    //! either binds the same account `tofu` applies with.
    use super::*;

    const SA: &str = "svc-iac-001@acme-infra-001.iam.gserviceaccount.com";

    /// A cloud-mode estate in its own directory, named as the command line names it.
    fn estate() -> (PathBuf, ToolConfig) {
        let dir = std::env::temp_dir().join(format!("satz-import-identity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("acme.satz");
        std::fs::write(
            &path,
            "estate acme\n\nparams {\n  svc_iac_account    = \"svc-iac-001\"\n  infra_project_name = \"acme-infra-001\"\n  deployment_mode    = \"cloud\"\n}\n\nterraform {\n  backend {\n    local { path = \"terraform.tfstate\" }\n  }\n}\n",
        )
        .unwrap();
        let mut cfg = parse_tool_config(Path::new("/nonexistent/config.toml")).unwrap();
        cfg.include_dirs = Vec::new();
        (path, cfg)
    }

    fn parsed(args: &[&str]) -> Commands {
        let mut argv = vec!["satz"];
        argv.extend_from_slice(args);
        match Cli::try_parse_from(argv) {
            Ok(cli) => cli.command.expect("a subcommand"),
            Err(e) => panic!("{args:?} does not parse: {e}"),
        }
    }

    /// The scope form given an estate binds that estate's service account — the
    /// one the emitter writes into the provider block and `tofu` applies with.
    #[test]
    fn the_scope_form_given_an_estate_reads_as_that_estates_service_account() {
        let (path, cfg) = estate();
        for flag in ["--as", "--into"] {
            let Commands::Import { into, as_estate, .. } =
                parsed(&["import", "organizations/123456789012", flag, "acme.satz"])
            else {
                panic!("{flag} is an import flag")
            };
            let bind = import_binds_to(into.clone(), as_estate.clone()).expect("{flag} names the estate to be");
            assert_eq!(bind, PathBuf::from("acme.satz"), "{flag} binds the estate it names");
            assert_eq!(
                estate_impersonation_target(&path, &cfg).unwrap().as_deref(),
                Some(SA),
                "{flag} does not bind the account the estate applies with"
            );
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Given no estate there is none to be: the sweep writes a new file and reads
    /// as the caller's own sign-in, which is what `IDENTITIES` says.
    #[test]
    fn the_scope_form_given_no_estate_reads_as_the_caller() {
        let Commands::Import { into, as_estate, .. } = parsed(&["import", "organizations/123456789012"]) else {
            panic!("import")
        };
        assert_eq!(import_binds_to(into, as_estate), None);
    }

    /// `--as` borrows the estate's service account; one that borrows none is
    /// refused, naming why and what to run instead. `--into` writes into the
    /// estate and runs as whatever it runs as, said as such — never "no estate
    /// was named".
    #[test]
    fn as_whom_an_estate_sweeps_and_when_as_is_refused() {
        use crate::discovery::SweepIdentity;
        let estate = Path::new("yaml/acme.satz");
        let local = sweep_identity(estate, None, false, true).unwrap_err();
        assert!(local.contains("runs in local mode") && local.contains("Drop --as"), "{local}");
        assert!(local.contains("Nothing was swept"), "{local}");
        let pinned = sweep_identity(estate, Some(SA.into()), true, true).unwrap_err();
        assert!(pinned.contains("--no-impersonate") && pinned.contains("Drop --as"), "{pinned}");
        assert!(pinned.contains("drop --no-impersonate to read the scope as that account"), "{pinned}");
        assert_eq!(
            sweep_identity(estate, Some(SA.into()), false, true),
            Ok(SweepIdentity::Estate { account: SA.into(), estate: "yaml/acme.satz".into() })
        );
        assert_eq!(sweep_identity(estate, None, false, false), Ok(SweepIdentity::LocalMode { estate: "yaml/acme.satz".into() }));
        assert_eq!(
            sweep_identity(estate, Some(SA.into()), true, false),
            Ok(SweepIdentity::NoImpersonate { estate: "yaml/acme.satz".into() })
        );
    }

    /// The scope is checked against the organization the estate binds, and an
    /// estate that binds none cannot be checked, so it is refused.
    #[test]
    fn the_estate_names_the_organization_its_sweeps_are_held_to() {
        // its own directory: `estate()` rewrites the shared one under the other tests
        let dir = std::env::temp_dir().join(format!("satz-import-organization-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("acme.satz");
        let text = "estate acme\n\nparams {\n  deployment_mode = \"local\"\n}\n\nterraform {\n  backend {\n    local { path = \"terraform.tfstate\" }\n  }\n}\n";
        std::fs::write(&path, text).unwrap();
        let mut cfg = parse_tool_config(Path::new("/nonexistent/config.toml")).unwrap();
        cfg.include_dirs = Vec::new();
        let e = estate_organization(&path, &cfg).unwrap_err().to_string();
        assert!(e.contains("binds no customer_organization_id") && e.contains("Nothing was swept"), "{e}");
        std::fs::write(&path, text.replace("params {\n", "params {\n  customer_organization_id = \"123456789012\"\n")).unwrap();
        assert_eq!(estate_organization(&path, &cfg).unwrap(), "123456789012");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `--into --generate-unmapped` bills its child where the estate bills: the
    /// default provider's `billing_project`, not a per-project alias's.
    #[test]
    fn the_child_bills_where_the_estates_default_provider_does() {
        let tf = "provider \"google\" {\n  alias           = \"log\"\n  billing_project = \"acme-log-001\"\n}\n\
                  provider \"google\" {\n  alias           = \"google\"\n  billing_project = \"acme-infra-001\"\n}\n";
        assert_eq!(emitted_billing_project(tf).unwrap().as_deref(), Some("acme-infra-001"));
        assert_eq!(emitted_billing_project("provider \"google\" {\n  alias = \"google\"\n}\n").unwrap(), None);
    }

    /// `--into` names the estate already, and the two answers could differ.
    #[test]
    fn init_takes_no_from_live() {
        let Err(err) = Cli::try_parse_from(["satz", "init", "--from-live"]) else { panic!("init --from-live parses") };
        assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument, "{err}");
    }

    #[test]
    fn naming_the_estate_twice_is_refused() {
        let args = ["satz", "import", "organizations/123456789012", "--into", "acme.satz", "--as", "bolt.satz"];
        let Err(err) = Cli::try_parse_from(args) else { panic!("--into and --as together are refused") };
        assert!(err.to_string().contains("cannot be used with"), "{err}");
    }

}

#[cfg(test)]
mod estate_paths {
    //! An estate path resolves inside `yaml_dir`, so naming the directory yourself
    //! doubles it. Harmless for a file that exists; permanent when one is created.
    use super::*;

    #[test]
    fn a_path_that_names_yaml_dir_is_caught_with_the_bare_form() {
        assert_eq!(redundant_yaml_dir("yaml/SKEL.satz", "yaml").as_deref(), Some("SKEL.satz"));
        assert_eq!(redundant_yaml_dir("yaml/sub/SKEL.satz", "yaml").as_deref(), Some("sub/SKEL.satz"));
        assert_eq!(redundant_yaml_dir("yaml/SKEL.satz", "yaml/").as_deref(), Some("SKEL.satz"));
        // how it actually arrives with `--config .`, which is what the guard missed first
        assert_eq!(redundant_yaml_dir("yaml/SKEL.satz", "./yaml").as_deref(), Some("SKEL.satz"));
        assert_eq!(redundant_yaml_dir("./yaml/SKEL.satz", "./yaml").as_deref(), Some("SKEL.satz"));
        assert_eq!(redundant_yaml_dir("yaml/SKEL.satz", "/abs/estate/yaml").as_deref(), Some("SKEL.satz"));
        // the bare form, another directory, and a path that IS the directory
        assert_eq!(redundant_yaml_dir("SKEL.satz", "yaml"), None);
        assert_eq!(redundant_yaml_dir("estates/SKEL.satz", "yaml"), None);
        assert_eq!(redundant_yaml_dir("yaml", "yaml"), None);
        // an absolute path is taken as given, and a flat layout has nothing to double
        assert_eq!(redundant_yaml_dir("/abs/yaml/SKEL.satz", "yaml"), None);
        assert_eq!(redundant_yaml_dir("yaml/SKEL.satz", "."), None);
        assert_eq!(redundant_yaml_dir("yaml/SKEL.satz", ""), None);
    }

    /// The way back: a message's `fix` is a command to paste, so it names the estate as a
    /// command takes it. The FILE NAME does not do for an estate in a subdirectory of
    /// `yaml_dir` — `yaml/pk/e.satz` gave `satz adopt e.satz`, which resolves to nothing.
    #[test]
    fn a_fix_names_the_estate_the_way_the_command_takes_it() {
        let at = |yaml_dir: &str| {
            let mut c = parse_tool_config(Path::new("/nonexistent/config.toml")).expect("the defaults");
            c.yaml_dir = yaml_dir.to_string();
            c
        };
        let typed = |estate: &str, yaml_dir: &str| estate_as_typed(Path::new(estate), &at(yaml_dir));
        assert_eq!(typed("./yaml/e.satz", "./yaml"), "e.satz");
        assert_eq!(typed("./yaml/pk/e.satz", "./yaml"), "pk/e.satz");
        assert_eq!(typed("yaml/pk/e.satz", "yaml"), "pk/e.satz");
        assert_eq!(typed("/abs/estate/yaml/e.satz", "/abs/estate/yaml"), "e.satz");
        // outside yaml_dir it is already what was typed, and that is what resolves back
        assert_eq!(typed("../other/e.satz", "./yaml"), "../other/e.satz");
        assert_eq!(typed("/abs/other/e.satz", "/abs/estate/yaml"), "/abs/other/e.satz");
    }
}


#[cfg(test)]
mod preset_tests {
    use std::path::{Path, PathBuf};

    fn collect_yaml(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read presets dir") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                collect_yaml(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("yaml") {
                out.push(path);
            }
        }
    }

    /// Presets are fragments: they reference anchors defined by the config that includes
    /// them, so they cannot be parsed standalone. Predefine every referenced anchor so
    /// the file's own structure is the only thing under test.
    fn anchor_prelude(content: &str) -> String {
        fn scan(content: &str, sigil: char) -> Vec<&str> {
            let mut names = Vec::new();
            // Comment lines are skipped: prose legitimately contains `*` (glob paths) and
            // `&`, and feeding those to the prelude writes anchors YAML cannot scan.
            for line in content.lines().filter(|l| !l.trim_start().starts_with('#')) {
                for (i, _) in line.match_indices(sigil) {
                    let rest = &line[i + 1..];
                    let end = rest
                        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
                        .unwrap_or(rest.len());
                    // An anchor name must start alphanumerically, so `*.json`-style matches
                    // are not aliases and must not become `&.json` in the prelude.
                    let name = &rest[..end];
                    let starts_ok = name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                    if starts_ok && !names.contains(&name) {
                        names.push(name);
                    }
                }
            }
            names
        }

        // Only supply anchors the file does not define itself. Redefining one it already
        // declares would change what its own aliases resolve to.
        let defined = scan(content, '&');
        let mut out = String::from("_test_anchors:\n");
        for n in scan(content, '*').into_iter().filter(|n| !defined.contains(n)) {
            // Distinct values: presets use aliases as mapping keys, so a shared
            // placeholder would collide them into a duplicate-key error.
            out.push_str(&format!("  {n}: &{n} \"{n}\"\n"));
        }
        out
    }

    #[test]
    fn every_shipped_preset_parses_as_yaml() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("presets");
        let mut files = Vec::new();
        collect_yaml(&root, &mut files);
        assert!(!files.is_empty(), "no presets found under {}", root.display());

        for path in files {
            let content = std::fs::read_to_string(&path).expect("read preset");
            let doc = format!("{}{}", anchor_prelude(&content), content);
            if let Err(e) = serde_yaml::from_str::<serde_yaml::Value>(&doc) {
                panic!("preset {} does not parse: {e}", path.display());
            }
        }
    }
}




#[cfg(test)]
mod presets_dir_tests {
    use super::*;

    #[test]
    fn presets_dir_defaults_beside_config() {
        // A config.toml without the key gets the library beside config.toml — yaml_dir
        // is reserved for files that are actually used, presets_dir for the copyable set.
        let cfg: ToolConfig = toml::from_str("yaml_dir = \"yaml\"").unwrap();
        assert_eq!(cfg.presets_dir, "presets");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("satz-presets-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const MINI_DISCOVERY: &str = "resource_types:\n  google_project:\n    description: p\n    import: true\n";

    #[test]
    fn import_config_resolves_only_in_presets_dir() {
        // Deliberately NO fallback to the pre-presets_dir layout (<yaml_dir>/presets):
        // if the library is not where config.toml says, that should be visible, not
        // silently papered over by reading a legacy location.
        let root = scratch("disc");
        let presets = root.join("presets");
        let yaml_legacy = root.join("yaml").join("presets");
        std::fs::create_dir_all(&presets).unwrap();
        std::fs::create_dir_all(&yaml_legacy).unwrap();
        let cfg: ToolConfig = toml::from_str("").unwrap();
        let p_dir = presets.to_str().unwrap().to_string();

        // A file in the legacy location alone must NOT be found.
        std::fs::write(yaml_legacy.join("import-config.yaml"), MINI_DISCOVERY).unwrap();
        assert!(load_import_config(None, &cfg, &p_dir).unwrap().is_none());

        // The presets library is the one and only default location.
        std::fs::write(presets.join("import-config.yaml"), MINI_DISCOVERY).unwrap();
        assert!(load_import_config(None, &cfg, &p_dir).unwrap().is_some());

        let _ = std::fs::remove_dir_all(&root);
    }
}


#[cfg(test)]
mod constraint_equivalents {
    //! The rule: where Google replaces a legacy org-policy constraint with a
    //! managed one, a pack runs the REPLACEMENT ALONE and declares the legacy
    //! twin off. Both forms in force means every exemption has to lift two
    //! policies, and for several constraints Google's only exemption path is to
    //! disable the constraint organization-wide, grant, and re-enable.
    //!
    //! The pairing is data, not memory: `presets/managed-constraint-equivalents.txt`,
    //! generated from a live organization by
    //! `scripts/update_constraint_equivalents.py`. Google keeps adding managed
    //! twins, so a rule enforced by re-auditing by hand is a rule enforced when
    //! someone remembers.
    use std::collections::BTreeMap;
    use std::path::Path;

    fn root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
    }

    /// (legacy, managed) pairs, both the generated and the curated ones.
    fn pairs() -> Vec<(String, String)> {
        let path = root().join("presets/managed-constraint-equivalents.txt");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{}: {}", path.display(), e));
        let mut out = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let mut f = line.split('\t');
            let (legacy, managed) = match (f.next(), f.next()) {
                (Some(l), Some(m)) if !l.is_empty() && !m.is_empty() => (l, m),
                _ => panic!("{}: malformed row: {:?}", path.display(), line),
            };
            let origin = f.next().unwrap_or("");
            assert!(
                origin == "GOOGLE" || origin == "OURS",
                "{}: origin must be GOOGLE or OURS, got {:?} in {:?}",
                path.display(),
                origin,
                line
            );
            if origin == "OURS" {
                assert!(
                    f.next().is_some_and(|n| n.trim().len() > 40),
                    "{}: a pairing Google does not declare needs a note saying why: {:?}",
                    path.display(),
                    legacy
                );
            }
            out.push((legacy.to_string(), managed.to_string()));
        }
        assert!(!out.is_empty(), "the equivalence table is empty");
        out
    }

    /// One written organization policy: the constraint it targets, and whether the body
    /// switches it OFF (`reset = true`) rather than enforcing it.
    struct Emitted {
        reset: bool,
        origin: String,
    }

    /// Every `google_org_policy_policy` a corpus case writes, by constraint name.
    /// Parsed from the transpiled HCL code rather than from the pack sources: what the
    /// fold and the params finally produce is what an estate applies.
    fn emitted_policies(case: &Path) -> BTreeMap<String, Emitted> {
        let name = case.file_name().unwrap().to_string_lossy().to_string();
        let src = std::fs::read_to_string(case.join("main.satz")).unwrap();
        let reg = crate::corpus::registry();
        let resolver = crate::EstateResolver { registry: &reg };
        let fe = satz_core::pipeline::compile_estate("main.satz", &src, &resolver, &|p| {
            std::fs::read_to_string(case.join(p))
                .or_else(|_| std::fs::read_to_string(root().join(p)))
                .map_err(|e| e.to_string())
        })
        .unwrap_or_else(|e| panic!("{}: front-end failed: {}", name, e));
        let folded = satz_core::pipeline::fold_fragments(&resolver, &fe.fragments);
        let mut ctx = crate::emitter::EmitCtx::from_front_end(&fe);
        ctx.registry = Some(&reg);
        let out = crate::emitter::emit(&folded, &ctx)
            .unwrap_or_else(|e| panic!("{}: write failed: {}", name, e));

        let mut found = BTreeMap::new();
        let mut block: Option<Vec<String>> = None;
        for line in out.main_tf.lines() {
            if line.starts_with("resource \"google_org_policy_policy\" ") {
                block = Some(Vec::new());
            } else if line == "}" {
                if let Some(b) = block.take() {
                    let body = b.join("\n");
                    if let Some(c) = body
                        .lines()
                        .find_map(|l| l.trim().strip_prefix("name = \""))
                        .and_then(|l| l.trim_end_matches('"').rsplit("/policies/").next())
                    {
                        found.insert(
                            c.to_string(),
                            Emitted {
                                reset: body.contains("reset = true"),
                                origin: name.clone(),
                            },
                        );
                    }
                }
            } else if let Some(b) = block.as_mut() {
                b.push(line.to_string());
            }
        }
        found
    }

    /// THE gate. Would have caught the pre-2.5 CIS pack, which ran the legacy
    /// protocol-forwarding constraint while its managed twin existed, and left
    /// five other superseded twins undeclared.
    #[test]
    fn no_pack_runs_a_superseded_constraint() {
        let pairs = pairs();
        let corpus = root().join("tests/corpus");
        let mut cases: Vec<_> = std::fs::read_dir(&corpus)
            .expect("corpus dir")
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.join("main.satz").exists())
            .collect();
        cases.sort();

        let mut policies: BTreeMap<String, Emitted> = BTreeMap::new();
        for case in &cases {
            policies.extend(emitted_policies(case));
        }
        assert!(
            policies.len() > 20,
            "the corpus stopped exercising the org-policy packs — this gate is judging nothing \
             (found {} policies)",
            policies.len()
        );

        let mut problems = Vec::new();
        for (legacy, managed) in &pairs {
            match (policies.get(legacy.as_str()), policies.get(managed.as_str())) {
                // The legacy form is enforced even though a replacement exists.
                (Some(l), _) if !l.reset => problems.push(format!(
                    "{} enforces the legacy `{}`, replaced by `{}`. Write the managed form and \
                     declare this one `spec {{ reset = true }}`.",
                    l.origin, legacy, managed
                )),
                // The replacement is enforced but nothing says the legacy one is off.
                // Absence is not enough: a legacy policy already set on an organization
                // is invisible to an apply that does not declare it, so it goes on
                // enforcing beside its twin and has to be deleted by hand.
                (None, Some(m)) if !m.reset => problems.push(format!(
                    "{} enables `{}` without declaring its superseded twin `{}` off. Add a block \
                     with `spec {{ reset = true }}`.",
                    m.origin, managed, legacy
                )),
                _ => {}
            }
        }
        assert!(problems.is_empty(), "\n  - {}\n", problems.join("\n  - "));
    }
}


#[cfg(test)]
mod constraint_parameters {
    //! The shape of a param no pack gives a value, read in a managed constraint's
    //! `parameters`, is the type `presets/managed-constraint-parameters.txt` gives that
    //! parameter (ADR 0108). The table is generated from a live organization by
    //! `scripts/update_constraint_equivalents.py`; this holds it to the library, so a
    //! pack that writes a parameter the table does not know fails here, and a row that
    //! disagrees with the default a pack gives fails too.
    use satz_core::pipeline::AttrType;
    use satz_core::satz::{Entry, Key, StrPart, Value};
    use std::path::{Path, PathBuf};

    fn root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
    }

    fn satz_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                satz_files(&p, out);
            } else if p.extension().is_some_and(|x| x == "satz") {
                out.push(p);
            }
        }
    }

    /// (constraint, parameter, value) of every `parameters = { … }` in `entries`.
    fn parameters(entries: &[Entry], constraint: Option<&str>, out: &mut Vec<(String, String, Value)>) {
        let named = entries.iter().find_map(|e| match e {
            Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), .. } if k == "name" => {
                parts.iter().map(|p| match p {
                    StrPart::Lit(s) => Some(s.as_str()),
                    StrPart::Param(_) => None,
                }).collect::<Option<String>>()
            }
            _ => None,
        });
        let constraint = named.as_deref().or(constraint);
        for e in entries {
            match e {
                Entry::Attr { key: Key::Ident(k), value: Value::Obj(fields), .. } if k == "parameters" => {
                    for f in fields {
                        if let Entry::Attr { key, value, .. } = f {
                            let key = match key {
                                Key::Ident(k) => k.clone(),
                                Key::Str(_) => panic!("a parameter named by a string: {:?}", key),
                            };
                            out.push((constraint.unwrap_or_default().to_string(), key, value.clone()));
                        }
                    }
                }
                Entry::Attr { value, .. } => value_parameters(value, constraint, out),
                Entry::Map { body, .. } | Entry::Each { body, .. } => parameters(body, constraint, out),
                Entry::When { entry, .. } => parameters(std::slice::from_ref(entry), constraint, out),
                Entry::Use { .. } => {}
            }
        }
    }

    fn value_parameters(v: &Value, constraint: Option<&str>, out: &mut Vec<(String, String, Value)>) {
        match v {
            Value::List(items) => items.iter().for_each(|i| value_parameters(i, constraint, out)),
            Value::Obj(entries) => parameters(entries, constraint, out),
            _ => {}
        }
    }

    #[test]
    fn every_parameter_a_pack_writes_has_a_row() {
        let mut files = Vec::new();
        satz_files(&root().join("presets"), &mut files);
        satz_files(&root().join("packs"), &mut files);
        let mut problems = Vec::new();
        let mut seen = 0;
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            let file = satz_core::satz::parse(&text).unwrap_or_else(|e| panic!("{}: {}", path.display(), e.msg));
            let mut found = Vec::new();
            parameters(&file.items, None, &mut found);
            for (constraint, parameter, value) in found {
                seen += 1;
                let Some(t) = crate::schema::constraint_parameter(&constraint, &parameter) else {
                    problems.push(format!(
                        "{}: `{}` of `{}` has no row in presets/managed-constraint-parameters.txt — run scripts/update_constraint_equivalents.py",
                        path.display(),
                        parameter,
                        constraint
                    ));
                    continue;
                };
                // the default the pack gives the param it writes there agrees with the row
                let given = match &value {
                    Value::Ref(p) => file.params.iter().find(|(n, _, _)| n == p).map(|(_, v, _)| v.clone()),
                    other => Some(other.clone()),
                };
                let agrees = matches!(
                    (given, &t),
                    (None | Some(Value::None | Value::Ref(_)), _)
                        | (Some(Value::List(_)), AttrType::List(_))
                        | (Some(Value::Str(_)), AttrType::String)
                        | (Some(Value::Bool(_)), AttrType::Bool)
                        | (Some(Value::Num(_)), AttrType::Number)
                );
                if !agrees {
                    problems.push(format!("{}: `{}` of `{}` is given a value of another shape than the table's {:?}", path.display(), parameter, constraint, t));
                }
            }
        }
        assert!(seen >= 6, "the library stopped writing constraint parameters — this gate judges nothing ({} found)", seen);
        assert!(problems.is_empty(), "\n  - {}\n", problems.join("\n  - "));
    }
}

#[cfg(test)]
mod agent_guide_tests {
    /// The agent guide is read by something that will act on it. A syntax error in
    /// an example is not a typo there — it is an instruction to write invalid Satz,
    /// followed by a transpile failure the agent has to debug from a doc it trusted.
    ///
    /// This parses every ```satz block in the guide. It is a PARSE gate, not a
    /// transpile gate: the fragments deliberately show one construct at a time and
    /// have no estate around them, so schema checks (does this attribute exist on
    /// this type?) are out of reach here. Those are covered where the same
    /// constructs appear in `tests/smoke/yaml/showcase.satz`, which is transpiled and
    /// `tofu validate`d by the smoke matrix.
    #[test]
    fn every_example_in_the_agent_guide_parses() {
        let doc = include_str!("../docs/llms.md");
        let mut blocks = Vec::new();
        let mut current: Option<(usize, String)> = None;
        for (n, line) in doc.lines().enumerate() {
            match (&mut current, line.trim_start()) {
                (None, "```satz") => current = Some((n + 2, String::new())),
                (Some(_), "```") => {
                    let (start, body) = current.take().expect("in a block");
                    blocks.push((start, body));
                }
                (Some((_, body)), _) => {
                    body.push_str(line);
                    body.push('\n');
                }
                _ => {}
            }
        }
        assert!(current.is_none(), "an unterminated ```satz block in the guide");
        assert!(
            blocks.len() >= 10,
            "only {} satz examples found — the extractor is looking at the wrong thing",
            blocks.len()
        );
        for (line, body) in &blocks {
            if let Err(e) = satz_core::satz::parse(body) {
                panic!(
                    "docs/llms.md:{}: the example does not parse — {}:{}\n{}",
                    line, e.line, e.msg, body
                );
            }
        }
    }
}

#[cfg(test)]
mod compile_tail_tests {
    //! The checks after the front end, as messages: each at the line it names, at
    //! the severity the validation level gives it. What the CLI prints, the server
    //! shows and MCP returns is this list.
    use super::*;
    use crate::findings::{Kind, Severity};

    const ESTATE: &str = r#"estate tail_case

params {
  customer_organization_id = "123456789012"
  use_budget               = true
}

terraform {
  backend {
    local { path = "terraform.tfstate" }
  }
}

// use "presets/organization-budget.satz" when use_budget

google_storage_bucket {
  no_location {
    name = "no-location-bucket"
  }
  refers {
    name     = "refers-bucket"
    location = "EU"
    labels   = { folder = "${{google_folder.nope.name}}" }
  }
}

action "step" {
  reason = "a step with no resource"
  run    = "step.sh"
}
"#;

    fn tail(level: &str) -> Tail {
        tail_of(ESTATE, level)
    }

    /// The repository's own library, so `compliance_frameworks` is judged against the
    /// catalogs satz ships rather than against nothing.
    fn presets_dir() -> String {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("presets").to_string_lossy().into_owned()
    }

    fn tail_of(src: &str, level: &str) -> Tail {
        let reg = super::corpus::registry();
        let resolver = EstateResolver { registry: &reg };
        let fe = satz_core::pipeline::compile_estate("tail.satz", src, &resolver, &|p| Err(format!("no {}", p)))
            .unwrap_or_else(|e| panic!("front-end failed: {}", e));
        let cfg = parse_tool_config(Path::new("/nonexistent/config.toml")).unwrap();
        let graph = crate::pack_graph::Shipped::Graph(crate::template::tests::shipped(), Path::new(env!("CARGO_MANIFEST_DIR")).join("presets"));
        compile_tail(&fe, &resolver, &reg, &cfg, &graph, &presets_dir(), level, Path::new("tail.satz"), "tail.satz", src)
    }

    /// The per-project CIS alert pack, read from the library, or `edit`ed: the shipped pack
    /// passes, and a condition whose filter loses its `resource.type` is refused at every
    /// validation level, naming the policy, the condition and the metric — Monitoring
    /// refuses it at apply, after the plan passed.
    #[test]
    fn an_alert_filter_on_a_log_metric_without_a_resource_type_is_refused() {
        const PACK: &str = "presets/monitoring/project-cis-log-alerts.satz";
        let src = "estate e\n\nparams {\n  customer_organization_id = \"123456789012\"\n  customer_id              = \"C0example\"\n  customer_domain          = \"example.com\"\n  customer_shortname       = \"acme\"\n  billing_account_infra    = \"012345-6789AB-CDEF01\"\n  default_region           = \"europe-west3\"\n  infra_project_name       = \"acme-infra-001\"\n}\n\nterraform {\n  backend {\n    local { path = \"terraform.tfstate\" }\n  }\n}\n\nuse \"presets/monitoring/project-cis-log-alerts.satz\"\n";
        let shipped = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(PACK)).unwrap();
        let run = |pack: &str, level: &str| {
            let reg = super::corpus::registry();
            let resolver = EstateResolver { registry: &reg };
            let pack = pack.to_string();
            let fe = satz_core::pipeline::compile_estate("tail.satz", src, &resolver, &|p| if p == PACK { Ok(pack.clone()) } else { Err(format!("no {}", p)) })
                .unwrap_or_else(|e| panic!("front-end failed: {}", e));
            let cfg = parse_tool_config(Path::new("/nonexistent/config.toml")).unwrap();
            let graph = crate::pack_graph::Shipped::Graph(crate::template::tests::shipped(), Path::new(env!("CARGO_MANIFEST_DIR")).join("presets"));
            compile_tail(&fe, &resolver, &reg, &cfg, &graph, &presets_dir(), level, Path::new("tail.satz"), "tail.satz", src).findings
        };
        let alerts = |findings: Vec<crate::findings::Finding>| findings.into_iter().filter(|f| f.kind == Kind::AlertFilter).collect::<Vec<_>>();
        assert!(alerts(run(&shipped, "warn")).is_empty(), "the shipped pack pins resource.type on every condition");
        let pinned = "cis_2_5_project_ownership.name}}\\\" AND resource.type=\\\"global\\\"\"";
        assert_eq!(shipped.matches(pinned).count(), 1, "the 2.5 condition's filter as the pack writes it");
        let bare = shipped.replace(pinned, "cis_2_5_project_ownership.name}}\\\"\"");
        for level in ["warn", "error", "none"] {
            let found = alerts(run(&bare, level));
            assert_eq!(found.len(), 1, "level {}: {:?}", level, found);
            let f = &found[0];
            assert_eq!(f.severity, Severity::Error, "level {}", level);
            assert_eq!(f.subject.as_deref(), Some("google_monitoring_alert_policy.cis_2_5_project_ownership"));
            for part in ["\"Project ownership assignment changed\"", "logging.googleapis.com/user/${google_logging_metric.cis_2_5_project_ownership.name}", "resource.type"] {
                assert!(f.message.contains(part), "{} not in: {}", part, f.message);
            }
            assert_eq!(f.file.as_deref(), Some(PACK));
        }
    }

    fn line_of(needle: &str) -> u32 {
        ESTATE.lines().position(|l| l.contains(needle)).map(|i| i as u32 + 1).unwrap()
    }

    #[test]
    fn a_missing_required_attribute_is_a_warning_at_the_declaring_block() {
        let t = tail("warn");
        let f = t.findings.iter().find(|f| f.kind == Kind::MissingRequired).expect("the bucket without a location");
        assert_eq!(f.severity, Severity::Warning);
        assert!(f.message.contains("google_storage_bucket.no_location") && f.message.contains("location"), "{}", f.message);
        assert_eq!((f.file.as_deref(), f.line), (Some("tail.satz"), Some(line_of("no_location {"))));
    }

    #[test]
    fn the_validation_level_turns_it_into_an_error_or_drops_it() {
        assert_eq!(tail("error").findings.iter().find(|f| f.kind == Kind::MissingRequired).map(|f| f.severity), Some(Severity::Error));
        assert!(tail("none").findings.iter().all(|f| f.kind != Kind::MissingRequired));
        assert!(tail("error").findings.iter().find(|f| f.kind == Kind::MissingRequired).unwrap().group.is_some(), "an error is grouped for the CLI");
    }

    #[test]
    fn a_reference_to_an_unemitted_address_is_an_error_at_its_line() {
        let t = tail("warn");
        let f = t.findings.iter().find(|f| f.kind == Kind::WrittenReference).expect("the folder nobody writes");
        assert_eq!(f.severity, Severity::Error);
        assert!(f.message.contains("google_folder.nope.name") && f.message.contains("no `google_folder` is written here at all"), "{}", f.message);
        assert_eq!(f.line, Some(line_of("refers {")), "at the declaring block: a body keeps one site");
    }

    #[test]
    fn a_pack_answered_for_but_commented_out_is_found_at_its_line() {
        let t = tail("warn");
        let f = t.findings.iter().find(|f| f.kind == Kind::UnadoptedPack).expect("the commented budget line");
        assert!(f.message.contains("use_budget") && f.message.contains("still commented out"), "{}", f.message);
        assert_eq!(f.line, Some(line_of("// use \"presets/organization-budget.satz\"")));
        // the command is the message's `fix`, for this estate, and the sentence does not repeat it
        assert_eq!(f.fix.as_deref(), Some("satz add-preset tail.satz presets/organization-budget.satz"));
        assert!(!f.message.contains("satz add-preset"), "{}", f.message);
    }

    /// An organization's estate whose presets carry no `pack-graph.json`: the checks that
    /// read the menu are skipped, and one note says why — never a crash, never silence. A
    /// workload estate gets none (`a_workload_estate_is_not_sent_for_the_preset_library`).
    #[test]
    fn a_missing_pack_graph_is_one_note() {
        let reg = super::corpus::registry();
        let resolver = EstateResolver { registry: &reg };
        let fe = satz_core::pipeline::compile_estate("tail.satz", ESTATE, &resolver, &|p| Err(format!("no {}", p))).unwrap();
        let cfg = parse_tool_config(Path::new("/nonexistent/config.toml")).unwrap();
        let graph = crate::pack_graph::Shipped::Missing(PathBuf::from("presets/pack-graph.json"));
        let t = compile_tail(&fe, &resolver, &reg, &cfg, &graph, &presets_dir(), "warn", Path::new("tail.satz"), "tail.satz", ESTATE);
        let menu: Vec<_> = t.findings.iter().filter(|f| f.kind == Kind::UnadoptedPack).collect();
        assert_eq!(menu.len(), 1, "{menu:?}");
        assert_eq!(menu[0].severity, Severity::Info);
        assert!(menu[0].message.contains("presets/pack-graph.json is not here"), "{}", menu[0].message);
    }

    #[test]
    fn an_action_is_a_warning_at_its_line_and_the_cli_text_is_the_finding() {
        let t = tail("warn");
        let f = t.findings.iter().find(|f| f.kind == Kind::Action).expect("the action");
        assert_eq!((f.severity, f.line), (Severity::Warning, Some(line_of("action \"step\""))));
        // where it stands is the message's location, said once: the sentence does not repeat it
        assert_eq!(f.file.as_deref(), Some("tail.satz"));
        assert_eq!(f.subject.as_deref(), Some("step"));
        assert!(f.message.starts_with("`satz run-actions` will execute"), "{}", f.message);
        // the tail ran to the end: the emitter's output and the providers are there
        assert!(t.out.is_some() && t.providers_tf.is_some());
    }

    /// A bucket declared outside any project, setting none: a message at its block, so
    /// the caller decides whether it is printed — a review's transpile prints nothing. It
    /// stays a warning at every level: the provider block's project is a valid home.
    #[test]
    fn a_resource_outside_a_project_that_sets_none_is_a_warning_at_its_block() {
        for level in ["warn", "error", "none"] {
            let t = tail(level);
            let f = t
                .findings
                .iter()
                .find(|f| f.kind == Kind::MissingScope && f.message.starts_with("google_storage_bucket.no_location"))
                .unwrap_or_else(|| panic!("level {}: no message for the unscoped bucket: {:?}", level, t.findings));
            assert_eq!(f.severity, Severity::Warning, "level {}", level);
            assert!(f.message.contains("sets no `project`"), "{}", f.message);
            assert_eq!((f.file.as_deref(), f.line), (Some("tail.satz"), Some(line_of("no_location {"))));
        }
    }

    /// The emitter writes a backend for `local` and `cloud` only: any other mode is an
    /// error at the line binding it, and the transpile refuses rather than writing
    /// `providers.tf` without a backend.
    #[test]
    fn a_deployment_mode_with_no_backend_is_an_error_at_its_line() {
        let src = ESTATE.replacen(
            "  use_budget               = true\n",
            "  use_budget               = true\n  deployment_mode          = \"boot\"\n",
            1,
        );
        let t = tail_of(&src, "warn");
        let f = t.findings.iter().find(|f| f.kind == Kind::DeploymentMode).expect("the mode no backend is written for");
        assert_eq!(f.severity, Severity::Error);
        assert!(f.message.contains("\"boot\"") && f.message.contains("\"local\"") && f.message.contains("\"cloud\""), "{}", f.message);
        let line = src.lines().position(|l| l.contains("deployment_mode")).map(|i| i as u32 + 1);
        assert_eq!((f.file.as_deref(), f.line), (Some("tail.satz"), line));
        assert!(t.providers_tf.is_none(), "providers.tf was written without a backend");
        let refused = crate::findings::refusal(&t.findings).unwrap_err();
        assert!(refused.contains("deployment_mode = \"boot\""), "{}", refused);
        // the estate binds no mode: local, and the transpile goes through
        assert!(tail("warn").findings.iter().all(|f| f.kind != Kind::DeploymentMode));
    }

    /// A `${interface.<export>}` inside an `hcl { }` block is refused at the block: the
    /// passthrough is appended after emission, and nothing in it is replaced.
    #[test]
    fn an_interface_reference_inside_a_passthrough_is_refused_at_the_block() {
        let src = format!(
            "{}\nhcl trust \"reviewed\" {{\n  resource \"google_compute_address\" \"ip\" {{\n    project = \"${{interface.payments_project}}\"\n  }}\n}}\n",
            ESTATE
        );
        let t = tail_of(&src, "warn");
        let f = t.findings.iter().find(|f| f.kind == Kind::InterfaceUse).expect("the passthrough");
        assert_eq!(f.severity, Severity::Error);
        assert!(f.message.contains("written verbatim"), "{}", f.message);
        let line = src.lines().position(|l| l.starts_with("hcl trust")).map(|i| i as u32 + 1);
        assert_eq!((f.file.as_deref(), f.line), (Some("tail.satz"), line));
        assert!(t.out.is_none(), "the transpile went through with the reference in the block");
    }

    /// `workload_folder_name` and the section that publishes it: each disagreement is
    /// an error at the line to edit; a name with its folder, and an estate that has the
    /// question open, are not messages.
    #[test]
    fn the_workload_folder_name_and_its_section_must_agree() {
        let with = |params: &str, section: &str| {
            let src = ESTATE.replacen("  use_budget               = true\n", &format!("  use_budget               = true\n{}", params), 1);
            format!("{}\n{}", src, section)
        };
        let found = |src: &str| tail_of(src, "warn").findings.into_iter().filter(|f| f.kind == Kind::WorkloadFolder).collect::<Vec<_>>();
        let org = "export \"workload_folder\" = \"organizations/{customer_organization_id}\" description \"x\"\n";
        let folder = crate::template::workload_folder_section();
        let named = "  workload_folder_name = \"Workloads\"\n";
        let empty = "  workload_folder_name = \"\"\n";
        let line = |src: &str, needle: &str| src.lines().position(|l| l.trim_start().starts_with(needle)).map(|i| i as u32 + 1);

        // agreeing, or the question still open
        for (params, section) in [(named, folder.as_str()), ("", "")] {
            let src = with(params, section);
            assert!(found(&src).is_empty(), "{:?}\n{}", found(&src), src);
        }

        // the name bound empty: required, at its line, with or without a section
        for section in ["", org, folder.as_str()] {
            let src = with(empty, section);
            let f = found(&src);
            assert_eq!(f.len(), 1, "{:?}", f);
            assert!(f[0].message.contains("`workload_folder_name` is required"), "{}", f[0].message);
            assert_eq!(f[0].line, line(&src, "workload_folder_name"));
            assert!(crate::findings::refusal(&tail_of(&src, "warn").findings).is_err(), "the transpile is refused");
        }

        // a name, and nothing published
        let src = with(named, "");
        let f = found(&src);
        assert_eq!(f.len(), 1, "{:?}", f);
        assert_eq!(f[0].severity, Severity::Error);
        assert!(f[0].message.contains("publishes no `workload_folder`"), "{}", f[0].message);
        assert_eq!(f[0].line, line(&src, "workload_folder_name"));

        // a name, and the organization published
        let src = with(named, org);
        let f = found(&src);
        assert!(f[0].message.contains("publishes the organization"), "{}", f[0].message);
        assert!(f[0].message.contains(&format!("(line {})", line(&src, "workload_folder_name").unwrap())), "{}", f[0].message);
        assert_eq!(f[0].line, line(&src, "export \"workload_folder\""));

        // a name, and the export reads a folder of another name
        let other = folder.replace("display_name = workload_folder_name", "display_name = \"Elsewhere\"");
        let f = found(&with(named, &other));
        assert!(f[0].message.contains("whose display_name is \"Elsewhere\""), "{}", f[0].message);
    }

    /// Cloud mode runs as `{svc_iac_account}@{infra_project_name}`: an estate that binds
    /// it without both is an error at the `deployment_mode` line naming what is missing,
    /// at every validation level — it would otherwise run as whoever is signed in.
    #[test]
    fn cloud_mode_without_the_account_is_an_error_at_the_mode_line() {
        let src = ESTATE.replacen(
            "  use_budget               = true\n",
            "  use_budget               = true\n  infra_project_name       = \"acme-infra-001\"\n  deployment_mode          = \"cloud\"\n",
            1,
        );
        let line = src.lines().position(|l| l.contains("deployment_mode")).map(|i| i as u32 + 1);
        for level in ["warn", "error", "none"] {
            let t = tail_of(&src, level);
            let f = t.findings.iter().find(|f| f.kind == Kind::DeploymentMode).expect("cloud mode without an account");
            assert_eq!(f.severity, Severity::Error, "level {}", level);
            assert!(f.message.starts_with("`deployment_mode = \"cloud\"` without a value for `svc_iac_account`: "), "{}", f.message);
            assert_eq!((f.file.as_deref(), f.line), (Some("tail.satz"), line));
            assert!(t.providers_tf.is_none(), "providers.tf was written for an estate that runs as nobody");
        }
        let both = src.replacen("  deployment_mode", "  svc_iac_account          = \"svc-iac-001\"\n  deployment_mode", 1);
        assert!(tail_of(&both, "warn").findings.iter().all(|f| f.kind != Kind::DeploymentMode));
    }
}

#[cfg(test)]
mod probe_quiet_tests {
    //! `whoami`'s probe transpiles the estate with its prerequisite messages quiet, since
    //! it tests the permissions live. The quiet is the probe's transpile's alone: `satz mcp`
    //! runs the probe for `satz_whoami` and every later transpile in the same process.
    use super::*;
    use crate::findings::Kind;

    /// A bucket, and no grant or API for it: the estate account lacks the role,
    /// and the infrastructure project does not enable the storage API.
    const ESTATE: &str = r#"estate probe_case

params {
  customer_organization_id = "123456789012"
  svc_iac_account          = "svc-iac-001"
  infra_project_name       = "corp-infra-001"
}

terraform {
  backend {
    local { path = "terraform.tfstate" }
  }
}

google_storage_bucket {
  logs {
    name     = "probe-logs"
    location = "EU"
  }
}
"#;

    fn estate_at(level: &str) -> (PathBuf, ToolConfig) {
        let dir = std::env::temp_dir().join(format!("satz-probe-quiet-{}-{}", std::process::id(), level));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let estate = dir.join("probe.satz");
        std::fs::write(&estate, ESTATE).unwrap();
        let mut cfg = parse_tool_config(Path::new("/nonexistent/config.toml")).unwrap();
        cfg.schema_dir = super::corpus::schema_dir();
        cfg.validation_level = level.to_string();
        (estate, cfg)
    }

    fn reports_the_gap(out: &PipelineBOut) -> bool {
        out.findings.iter().any(|f| f.kind == Kind::Prerequisites)
    }

    fn refuses_on_the_gap(r: Result<PipelineBOut, Box<dyn std::error::Error>>) -> bool {
        match r {
            Ok(_) => false,
            Err(e) => crate::findings::refusal_findings(e.as_ref()).iter().any(|f| f.kind == Kind::Prerequisites),
        }
    }

    #[test]
    fn a_compile_after_the_probe_still_reports_the_missing_prerequisite() {
        let (estate, cfg) = estate_at("warn");
        let before = pipeline_b_generate(&estate, &cfg, &cfg).expect("transpiles at warn");
        assert!(reports_the_gap(&before), "the fixture lacks a prerequisite: {:?}", before.findings);
        let probe = iac_probe(&estate, &cfg, &cfg).expect("the probe transpiles");
        assert!(!probe.needs.is_empty(), "the probe derived no need from the bucket");
        let after = pipeline_b_generate(&estate, &cfg, &cfg).expect("transpiles at warn");
        assert!(reports_the_gap(&after), "the probe silenced a later transpile: {:?}", after.findings);
        let _ = std::fs::remove_dir_all(estate.parent().unwrap());
    }

    /// At `error` the message is a refusal, and the probe that is quiet about it must
    /// not take the refusal away from the transpile that follows.
    #[test]
    fn at_level_error_the_refusal_survives_the_probe() {
        let (estate, cfg) = estate_at("error");
        assert!(refuses_on_the_gap(pipeline_b_generate(&estate, &cfg, &cfg)), "the gap refuses at error");
        iac_probe(&estate, &cfg, &cfg).expect("the probe's own transpile is quiet, so it does not refuse");
        assert!(refuses_on_the_gap(pipeline_b_generate(&estate, &cfg, &cfg)), "the probe removed a refusal");
        let _ = std::fs::remove_dir_all(estate.parent().unwrap());
    }
}

#[cfg(test)]
mod review_quiet_tests {
    //! `review-preset` transpiles its scratch estate with nothing printed: the messages are
    //! its report. The silence is that transpile's alone — `satz mcp` serves
    //! `satz_review_preset` beside every other call, concurrently, and a transpile running
    //! beside a review prints its warnings as it would alone.
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    /// A bucket and no grant for it: at `warn`, the transpile prints that the estate
    /// account lacks the storage role.
    const ESTATE: &str = r#"estate beside_review

params {
  customer_organization_id = "123456789012"
  svc_iac_account          = "svc-iac-001"
  infra_project_name       = "acme-infra-001"
}

terraform {
  backend {
    local { path = "terraform.tfstate" }
  }
}

providers {
  google {
    alias = "google"
  }
}

google_storage_bucket {
  logs {
    name     = "acme-beside-review-logs"
    location = "EU"
  }
}
"#;

    const PACK: &str = r#"// A log bucket, reviewed while another estate transpiles.
pack beside_compile version "1.0"

google_storage_bucket {
  review_logs {
    name     = "acme-review-logs"
    location = "EU"
  }
}
"#;

    /// Stops the reviewer however the test ends, so a failed assertion does not leave it
    /// reviewing through every test after this one.
    struct Stop(Arc<AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    /// `transpile --format json` is the object `satz_transpile_check` returns, whether the
    /// transpile goes on or refuses — and a refusal by the FRONT END is one too, with its
    /// file and line as fields, never only inside a message. It prints nothing.
    #[test]
    fn the_compile_as_data_is_one_shape_whether_it_compiles_or_is_refused() {
        let dir = std::env::temp_dir().join(format!("satz-transpile-summary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = parse_tool_config(Path::new("/nonexistent/config.toml")).unwrap();
        cfg.schema_dir = super::corpus::schema_dir();
        cfg.validation_level = "warn".to_string();
        cfg.dir = Some(dir.clone());
        // the estates stand in `yaml_dir`, so a `fix` names them the way a command takes them
        cfg.yaml_dir = dir.display().to_string();
        let good = dir.join("good.satz");
        std::fs::write(&good, ESTATE).unwrap();
        crate::findings::take_said();
        let (summary, refused) = compile_summary(&good, "good.satz", None, true, &cfg, &cfg).expect("a verdict");
        assert!(crate::findings::take_said().is_empty(), "the messages are in the object; nothing is printed beside it");
        assert!(!refused && !summary.addresses.is_empty() && summary.written.is_empty(), "{:?}", summary);
        let lacks = summary.findings.iter().find(|f| f.kind == crate::findings::Kind::Prerequisites).expect("the roles it lacks");
        assert_eq!(lacks.fix.as_deref(), Some("satz update-prerequisites good.satz"));
        assert!(!lacks.message.contains("satz update-prerequisites"), "the command moved out of the sentence: {}", lacks.message);
        let json = serde_json::to_value(&summary).unwrap();
        let row = json["findings"].as_array().unwrap().iter().find(|f| f["kind"] == "prerequisites").unwrap();
        assert_eq!(row["fix"], "satz update-prerequisites good.satz", "`fix` is a field beside `message`: {}", row);

        let bad = dir.join("bad.satz");
        std::fs::write(&bad, format!("{}\ngoogle_storage_bucket {{\n  params {{\n    a = 1\n  }}\n}}\n", ESTATE)).unwrap();
        let (summary, refused) = compile_summary(&bad, "bad.satz", None, true, &cfg, &cfg).expect("a refusal is a verdict");
        assert!(refused && summary.addresses.is_empty());
        let f = &summary.findings[0];
        assert_eq!((f.severity, f.kind), (crate::findings::Severity::Error, crate::findings::Kind::FrontEnd));
        assert_eq!(f.file.as_deref(), Some("bad.satz"), "relative to the estate's directory, as every message's file is");
        assert!(f.line.is_some() && f.message.contains("`params` is a Satz statement"), "{:?}", f);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_compile_beside_a_review_still_prints_its_warnings() {
        let dir = std::env::temp_dir().join(format!("satz-review-beside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let estate = dir.join("beside.satz");
        std::fs::write(&estate, ESTATE).unwrap();
        let pack = dir.join("beside-transpile.satz");
        std::fs::write(&pack, PACK).unwrap();
        let mut cfg = parse_tool_config(Path::new("/nonexistent/config.toml")).unwrap();
        cfg.schema_dir = super::corpus::schema_dir();
        cfg.validation_level = "warn".to_string();
        let prints_the_warning = || {
            crate::findings::take_said();
            pipeline_b_generate(&estate, &cfg, &cfg).expect("transpiles at warn");
            let said = crate::findings::take_said();
            (said.iter().any(|s| s.contains("roles/storage.admin")), said)
        };
        let (alone, said) = prints_the_warning();
        assert!(alone, "the fixture's transpile prints no warning even alone: {:?}", said);

        let stop = Stop(Arc::new(AtomicBool::new(false)));
        let reviews = Arc::new(AtomicUsize::new(0));
        let reviewer = {
            let (pack, cfg, stop, reviews) = (pack.clone(), cfg.clone(), stop.0.clone(), reviews.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    crate::findings::take_said();
                    crate::review_pack::review(&pack, None, crate::review_pack::Bar::Library, &cfg, &cfg).expect("the review runs");
                    let said = crate::findings::take_said();
                    assert!(said.is_empty(), "the review printed its transpile's messages: {:?}", said);
                    reviews.fetch_add(1, Ordering::Relaxed);
                }
            })
        };
        // Transpiles back to back for as long as ten whole reviews take: a quiet that any
        // review could switch for the whole process lands in some of them.
        let mut n = 0usize;
        while (n < 20 || reviews.load(Ordering::Relaxed) < 10) && !reviewer.is_finished() {
            let (printed, said) = prints_the_warning();
            assert!(printed, "transpile {} beside a review printed no warning: {:?}", n, said);
            n += 1;
        }
        drop(stop);
        reviewer.join().expect("the reviewer failed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}


#[cfg(test)]
mod tf_pass_through_tests {
    //! What `plan`, `apply` and `hcl-init` hand to the tool. They take the
    //! estate through `--config` and pass everything else on verbatim, so an
    //! estate written among those arguments reaches the tool.
    //!
    //! Measured on a live organization: `satz hcl-init C0example.satz`, written
    //! like every other satz command, reached `tofu init` as a positional
    //! argument and the operator got tofu's usage text.
    use super::*;

    #[test]
    fn an_estate_among_the_arguments_is_refused_with_the_command_that_works() {
        let args = vec!["C0example.satz".to_string()];
        let msg = estate_among_tf_args("hcl-init", &args).expect("an estate is refused");
        assert!(msg.contains("C0example.satz") && msg.contains("Satz estate"), "{msg}");
        assert!(msg.contains("--config"), "the message does not name where the estate goes: {msg}");
        assert!(msg.contains("try: satz hcl-init"), "{msg}");
        assert!(!msg.contains("--config C0example.satz"), "a file is not a config directory: {msg}");
    }

    /// An estate named with its directory: that directory is the one to pass,
    /// and the tool's own arguments stay.
    #[test]
    fn the_estates_directory_is_the_config_to_pass() {
        let args = vec!["estates/acme/C0example.satz".to_string(), "-reconfigure".to_string()];
        let msg = estate_among_tf_args("hcl-init", &args).expect("an estate is refused");
        assert!(msg.contains("try: satz hcl-init --config estates/acme -reconfigure"), "{msg}");
    }

    /// Everything the tool takes passes through untouched — flags, a saved plan,
    /// a `-var-file`.
    #[test]
    fn the_tools_own_arguments_are_not_an_estate() {
        for args in [
            vec!["-reconfigure".to_string()],
            vec!["-target=google_folder.shared".to_string(), "-out=tf.plan".to_string()],
            vec!["tf.plan".to_string()],
            vec!["-var-file".to_string(), "extra.tfvars".to_string()],
            vec![],
        ] {
            assert!(estate_among_tf_args("plan", &args).is_none(), "{:?} was refused", args);
        }
    }

    /// `plan` and `apply` take the estate the same way, and their refusal names
    /// the subcommand the operator typed.
    #[test]
    fn plan_and_apply_refuse_an_estate_too() {
        let args = vec!["C0example.satz".to_string()];
        for sub in ["plan", "apply"] {
            let msg = estate_among_tf_args(sub, &args).expect("an estate is refused");
            assert!(msg.contains(&format!("try: satz {}", sub)), "{msg}");
            assert!(msg.contains(&format!("`<tf_tool> {}`", sub)), "{msg}");
        }
    }
}

#[cfg(test)]
mod backend_initialized_tests {
    /// A provider cache alone is not an initialized backend; the backend record is.
    #[test]
    fn only_the_backend_record_counts_as_initialized() {
        let dir = std::env::temp_dir().join(format!("satz-backend-init-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!super::backend_initialized(&dir), "no .terraform");
        std::fs::create_dir_all(dir.join(".terraform").join("providers")).unwrap();
        assert!(!super::backend_initialized(&dir), "a provider cache only");
        std::fs::write(dir.join(".terraform").join("terraform.tfstate"), "{}").unwrap();
        assert!(super::backend_initialized(&dir), "the backend record");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
