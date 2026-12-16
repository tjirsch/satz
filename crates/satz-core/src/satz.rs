//! Satz — the pack/estate language. v0 front-end.
//!
//! "Satz": German for both *sentence* and *theorem* — a file is simultaneously a
//! statement of intent and a provable claim.
//!
//! A file parses to a `File` of params, `use`s, statements and typed resource
//! bodies; the pipeline resolves it into per-file fragments. A param is bound once
//! per estate, in document order across its files (`docs/language.md` §6.3),
//! aliasing is `a = b`, and a string interpolates with `"{param}"` — inside an
//! `each`, with `"{each.<field>}"` too.
//!
//! # Grammar sketch (line-oriented, brace-blocked; `docs/language.md` §6.2 is the reference)
//!
//! ```text
//! file        := { item }
//! item        := "estate" IDENT | "pack" IDENT [ "version" STRING ] [ "multiple" ]
//!              | "params" "{" { param } "}"
//!              | "use" STRING [ "as" IDENT | "named" IDENT ] [ "when" IDENT ]
//!              | statement                one of `STATEMENT_KEYWORDS`: claim, question,
//!                                         action, offers, notice, export, interface,
//!                                         suppress, private, entries, hcl
//!              | "each" IDENT "by" IDENT "{" { interface } "}"   one interface per entry
//!              | block
//! param       := IDENT "=" value
//! block       := IDENT [ IDENT | STRING ] "{" { entry } "}"
//! entry       := IDENT "=" value            attribute
//!              | IDENT "{" { entry } "}"    nested mapping
//!              | IDENT IDENT "{" ... "}"    map entry: name -> body   (folder x {...})
//!              | IDENT STRING "{" ... "}"   interpolated-key map entry
//!              | "each" IDENT "by" IDENT [ "as" STRING ] [ "when" [ "not" ] IDENT ] "{" ... "}"
//!                                           one body per entry of a list param
//!              | IDENT "=" value "when" [ "not" ] IDENT          attribute under a condition
//!              | IDENT [ IDENT | STRING ] "when" [ "not" ] IDENT "{" ... "}"   block under one
//!              | STRING "=" value           interpolated key -> value (IAM grants)
//!              | STRING "{" { entry } "}"
//!              | "use" STRING [...]         include inside this mapping
//! value       := STRING | NUMBER | true | false | IDENT (param ref)
//!              | "[" [ value { "," value } [","] ] "]"
//!              | "{" { entry } "}"          object literal (in lists)
//! STRING      := "..." with {param} interpolation ({{ escapes a literal brace)
//!              | """...""" multi-line
//! comment     := "//" to end of line | "#" to end of line
//! ```
//!
//! Identifiers use snake_case. Resource attribute names are 1:1 the Terraform
//! provider names — the registry docs are the docs.


// ---------------------------------------------------------------------------
// AST
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(Vec<StrPart>),
    Num(String),
    Bool(bool),
    /// Bare identifier: a reference to a param.
    Ref(String),
    List(Vec<Value>),
    Obj(Vec<Entry>),
    /// `none` as a param's value in `params { … }`: the param is declared and this file
    /// proposes no value for it. It stands nowhere else — read anywhere else, `none` is the
    /// bare name of a param, and no param may carry that name.
    None,
}

/// The keyword that declares a param without a value (`p = none`).
pub const NONE: &str = "none";

#[derive(Debug, Clone, PartialEq)]
pub enum StrPart {
    Lit(String),
    /// `{param}` interpolation.
    Param(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    Ident(String),
    /// Interpolated string key.
    Str(Vec<StrPart>),
}

/// The `when` of an `each`: the field an entry must carry for the body to be written, or,
/// with `not`, must not carry.
#[derive(Debug, Clone, PartialEq)]
pub struct EachWhen {
    pub field: String,
    pub not: bool,
}

/// The `when` of an attribute or a block: the param, or inside an `each` the field of
/// the entry (`each.<field>`), that must carry a value for it to be written — with `not`,
/// must not. What counts as a value is what counts for `use … when` and `each … when`.
#[derive(Debug, Clone, PartialEq)]
pub struct Cond {
    pub name: String,
    pub not: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Attr { key: Key, value: Value, line: usize },
    Map { key: Key, name: Option<Key>, body: Vec<Entry>, line: usize },
    /// `key = value when <cond>` or `key [name] when <cond> { … }`: the attribute or the
    /// block is written only where the condition holds. Resolved by the walk before
    /// anything reads the body, so nothing after it sees a condition.
    When { cond: Cond, entry: Box<Entry>, line: usize },
    /// `use "<path>" [as <type>] [named <name>] [when <param>]`. `named` makes the use a
    /// use of the pack under a name, with params of its own: they are bound in the estate's `params` as
    /// `<name>.<param>`, and every resource it declares is written as `<name>__<label>`.
    /// Only at the top level of the estate file, never with `as`.
    Use { path: String, as_key: Option<String>, named: Option<String>, when: Option<String>, line: usize },
    /// `each <list param> by <field> { … }` inside a resource type map: one labeled body
    /// per entry of the list, labeled by the entry's `<field>`; `{each.x}` and `each.x` in
    /// the body read the entry's fields. `each <list> by <field> when <field> { … }` writes the
    /// body only for the entries that carry the second field with a value that is not empty,
    /// `when not <field>` only for the others. `each <list> by <field> as "<label>"` labels
    /// each body with the string instead of the field's value — it reads the entry as the
    /// body does, so several `each` over one list write several resources of one type per
    /// entry. Expanded by the walk, once params are resolved.
    Each { list: String, key: String, label: Option<Vec<StrPart>>, when: Option<EachWhen>, body: Vec<Entry>, line: usize },
}

/// `suppress <tf_type> "<label>"` — estate-level subtractive override: remove a
/// pack-contributed resource (or, with `role`, one grant edge) after the fold.
/// A suppress that matches nothing is a hard error (stale config must surface).
#[derive(Debug, Clone, PartialEq)]
pub struct Suppression {
    pub tf_type: String,
    /// Resource label / grant member — may interpolate params.
    pub label: Vec<StrPart>,
    /// Grant-edge form: remove only this role for the member.
    pub role: Option<Vec<StrPart>>,
    pub line: usize,
}

/// `hcl { … }` — raw Terraform/HCL passed through verbatim. Rust-`unsafe`-style:
/// it composes and creates, but the proof layer cannot see inside it, so nothing
/// in here can carry a claim. Warns on every transpile unless the block states a
/// reason with `hcl trust "<why>" { … }`. Never interpolated — params reach raw
/// HCL as ordinary Terraform variables (`var.<param>`).
#[derive(Debug, Clone, PartialEq)]
pub struct HclBlock {
    /// Body between the outer braces, verbatim.
    pub body: String,
    /// `trust "<reason>"` — reviewed on purpose; downgrades the warning to a note.
    pub trust: Option<String>,
    pub line: usize,
}

/// `action "<name>" { … }` — a deployment step that has no provider resource.
///
/// Satz never runs one while transpiling: an action is inert until `satz run-actions`
/// is invoked. It writes nothing, never enters the fold or the emission manifest, and
/// can carry no claim — the same opacity `hcl { … }` has, with execution on top. That
/// is why `reason` is mandatory and why the warning an action raises cannot be
/// downgraded the way `hcl trust` downgrades its own: HCL only creates, an action runs.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionDecl {
    /// Unique across the estate; a duplicate is an error naming both files.
    pub name: String,
    /// Why this step is not a resource. Quoted back in every warning.
    pub reason: String,
    /// The executable, resolved relative to the directory of the DECLARING file, so a
    /// pack that ships a script is self-contained. Never interpolated: a path assembled
    /// from params is a path no reader can check against the warning.
    pub run: String,
    /// Always passed. `{param}` interpolates.
    pub args: Vec<Vec<StrPart>>,
    /// Appended only under `--execute` — where a script's `--apply` lives.
    pub execute_args: Vec<Vec<StrPart>>,
    /// `before-apply` | `after-apply`. Advisory: it orders the run and selects with
    /// `--phase`, but nothing chains `satz apply`, so satz enforces no relationship.
    pub phase: String,
    pub line: usize,
}

/// What changing an answer costs the ESTATE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reversal {
    /// one line, one apply
    Edit,
    /// a rename plus `state mv`, and whatever the old name is wired into
    StateSurgery,
    /// destroy and recreate — globally unique ids, mail addresses, buckets
    Recreate,
}

/// What changing an answer costs the RUNNING organization. Orthogonal to
/// `Reversal`, and conflating the two is the mistake this design exists to
/// avoid: enforcing OS Login is one boolean to reverse (edit) and cuts every
/// existing SSH path (high).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blast {
    None,
    Low,
    High,
}

impl Reversal {
    pub fn as_str(self) -> &'static str {
        match self {
            Reversal::Edit => "edit",
            Reversal::StateSurgery => "state_surgery",
            Reversal::Recreate => "recreate",
        }
    }
    fn parse(id: &str) -> Option<Self> {
        match id {
            "edit" => Some(Reversal::Edit),
            "state_surgery" => Some(Reversal::StateSurgery),
            "recreate" => Some(Reversal::Recreate),
            _ => None,
        }
    }
}

impl Blast {
    pub fn as_str(self) -> &'static str {
        match self {
            Blast::None => "none",
            Blast::Low => "low",
            Blast::High => "high",
        }
    }
    fn parse(id: &str) -> Option<Self> {
        match id {
            "none" => Some(Blast::None),
            "low" => Some(Blast::Low),
            "high" => Some(Blast::High),
            _ => None,
        }
    }
}

/// One branch of a `question oneof`. Names an existing boolean param, so an
/// answer set stays a plain param map and a question never becomes a second
/// channel for setting values.
#[derive(Debug, Clone, PartialEq)]
pub struct QuestionOption {
    pub param: String,
    pub label: String,
    pub why: Option<String>,
    pub line: usize,
}

/// `question <param> { … }` — what to ask a customer so a param can be filled,
/// and what getting it wrong costs.
///
/// Declared beside `params` and `claims`, in the file that owns the param,
/// because a question that gates a pack cannot live in the gated pack: questions
/// are absorbed after the `use … when` guard, so it would be invisible until the
/// answer is already yes.
#[derive(Debug, Clone, PartialEq)]
pub struct QuestionDecl {
    /// the param this answers — or, for `oneof`, the group's own name
    pub subject: String,
    pub oneof: bool,
    pub prompt: String,
    /// Required where satz will refuse or warn, so it can quote the pack's own
    /// sentence instead of a generic one.
    pub why: Option<String>,
    pub reversal: Reversal,
    pub blast: Blast,
    /// What the interview OFFERS. The `params` default is what applies when
    /// nobody asked — one default, one recommendation, never two channels.
    pub recommend: Option<Value>,
    /// Only ask this when another param is truthy.
    pub ask_when: Option<String>,
    /// `oneof` only: exactly one option must be true, rather than at most one.
    pub required: bool,
    /// What an empty answer MEANS (`empty = "the organization"`), shown beside `""` wherever
    /// the answer or the default is shown. `""` is an answer with it or without it.
    pub empty: Option<String>,
    pub options: Vec<QuestionOption>,
    pub line: usize,
}

/// `offers "<pack path>" { … }` — one pack the library offers an estate, in the map.
///
/// The map is the one file every estate uses to decide which packs it takes, so it
/// is where a pack's gate, its phase, its place in the estate and its adoption order
/// (the entry's position in the file) are written. What a pack needs from another
/// pack is mostly visible in the packs themselves — a param default that reads
/// another pack's param — and `satz preset-graph` derives that; `requires` and
/// `excludes` declare only what the packs cannot show. Writes nothing: the transpile
/// never reads an entry, so it is inert in an estate's fold.
#[derive(Debug, Clone, PartialEq)]
pub struct OffersDecl {
    /// the pack, as a `use` line names it (`presets/…`)
    pub path: String,
    /// the param the pack's line is gated on; only the map's own entry has none
    pub when: Option<String>,
    /// opens a group of lines: what has to be finished before they can go in
    pub phase: Option<String>,
    /// the resource type map the line is written inside
    /// (`google_essential_contacts_contact`), for a pack that is a bare list of
    /// labeled bodies; every other line stands at the top level
    pub block: Option<String>,
    /// the line is written by hand, never by satz; the reason why
    pub by_hand: Option<String>,
    pub requires: Vec<String>,
    pub excludes: Vec<String>,
    pub line: usize,
}

/// The one pack that may carry `offers` entries.
pub const MAP_PACK: &str = "estate_map";

/// The param-name prefix that makes a declaration a CONTRIBUTION rather than a param:
/// `contributes_<target>` adds its entries to the list param `<target>` that another
/// file declares.
///
/// It is a param name and not a statement of its own, so it travels with the pack's
/// contract in `params { … }`, forks an estate when it changes like every other
/// default, and the formatter and the grammar read it as what it is.
pub const CONTRIBUTES_PREFIX: &str = "contributes_";

/// The param a `contributes_…` declaration adds to, or `None` for an ordinary param.
pub fn contribution_target(name: &str) -> Option<&str> {
    name.strip_prefix(CONTRIBUTES_PREFIX).filter(|t| !t.is_empty())
}

/// A value in one canonical line: the text two declarations are compared by, and the text
/// a message quotes. The line numbers inside an object are not part of it.
pub fn value_canonical(v: &Value) -> String {
    canon_value(v)
}

/// Two questions that ask the same thing in the same words, wherever they stand.
pub fn same_question(a: &QuestionDecl, b: &QuestionDecl) -> bool {
    let strip = |q: &QuestionDecl| QuestionDecl {
        line: 0,
        recommend: None,
        options: q.options.iter().map(|o| QuestionOption { line: 0, ..o.clone() }).collect(),
        ..q.clone()
    };
    a.recommend.as_ref().map(canon_value) == b.recommend.as_ref().map(canon_value) && strip(a) == strip(b)
}

/// How much a pack-declared message holds back, declared by the pack that says it.
///
/// The pack sets the floor: a reader may silence an `Info` or a `Warning`, never an
/// `Error`. The transpile says every open message either way; what the severity decides is
/// what a command that WRITES to the organization does about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// every command that writes to the organization refuses while the message is open
    Error,
    /// those commands print it and go on
    Warning,
    /// the transpile says it, and nothing waits for it
    Info,
}

impl Severity {
    /// The word a pack writes, and the word every reader prints.
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        }
    }

    /// The severity of that word, or nothing.
    pub fn parse(word: &str) -> Option<Severity> {
        match word {
            "error" => Some(Severity::Error),
            "warning" => Some(Severity::Warning),
            "info" => Some(Severity::Info),
            _ => None,
        }
    }
}

impl std::fmt::Display for Severity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A message left undeclared is a warning: it is said, and nothing waits for it.
impl Default for Severity {
    fn default() -> Self {
        Severity::Warning
    }
}

/// `notice <param> { text run severity }` — what to run once the pack is switched on.
///
/// A pack that needs one step after it goes in — the CIS org-policy packs need `satz
/// adopt`, because Google sets some of their policies on every new organization and the
/// first apply stops on `409` for each — names that step here. satz shows the notice when
/// the pack is switched on and until the estate acknowledges it by binding `<param> =
/// true`; with `severity = error`, every command that writes to the organization refuses
/// while it is open. The param is the pack's own, declared `false` in the same file, and
/// read by nothing: it is an acknowledgement, not configuration, so it is never written.
#[derive(Debug, Clone, PartialEq)]
pub struct NoticeDecl {
    /// the param the estate binds `true` to acknowledge the notice
    pub param: String,
    /// what to do and why, as the operator reads it
    pub text: String,
    /// the command to run
    pub run: String,
    /// how much an open message holds back; `warning` when the pack declares none
    pub severity: Severity,
    pub line: usize,
}

/// `export "<name>" = <value> [description "…"]` — one value the estate publishes to
/// the workload estates beside it — each with its own repository, config, state and pipeline.
///
/// An export at the top level of a file is a CORE export: a value of every interface
/// under `interfaces/outgoing/`. One inside `interface "<name>" { … }` belongs to that
/// interface alone. Every export is also an output of the HCL code's
/// `outputs.tf`. The value is a param, a literal, or a string that carries
/// `${{type.label.attr}}` references to what the estate writes; the transpile decides per
/// reference whether the value is known now (a literal output) or only in the cloud (a
/// `data` source the project's plan reads). An export is a statement and no resource:
/// it never enters the fold, and two files that export one name with different values
/// are a hard error naming both.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportDecl {
    /// The output name: lowercase letters, digits and `_`, starting with a letter.
    pub name: String,
    pub value: ExportValue,
    /// Carried into the output's `description` and the interface README.
    pub description: Option<String>,
    /// `attach ["<resource type>", …]`: the attachment resource types a project may create
    /// in its own state against the exported object — an attach point. Empty: the export
    /// is read, nothing more.
    pub attach: Vec<String>,
    /// `all <type> under <folder or project>`: the address of the folder or project the
    /// map's resources are placed under
    pub under: Option<String>,
    pub line: usize,
}

/// `entries <list param> { key = "<field>" fields = [ … ] patterns = { <field> = "<regex>" }
/// description = "…" }`: what a team may add to a list param through a contribution
/// (ADR 0051), and the shape of each entry — a field `patterns` names holds a value the
/// whole of which the regular expression matches (ADR 0075). Checked against every entry
/// at every transpile, and by `satz check-request` against a team's file before it is
/// vendored.
#[derive(Debug, Clone, PartialEq)]
pub struct RequestDecl {
    pub param: String,
    /// the field that names an entry, unique across the list
    pub key: String,
    /// every field an entry may carry, `key` among them
    pub fields: Vec<String>,
    /// per field, the regular expression its whole value matches, as written
    pub patterns: Vec<(String, String)>,
    /// per field, the value an entry that does not carry the field takes, as written —
    /// resolved against the params when the list is read, so every reader of
    /// the list (an `each`, the request file's check, the interface, tfvars) sees it filled in
    /// A default may read another field of the same entry, `each.<field>`
    /// (`default_reads_field`).
    pub defaults: Vec<(String, Value, usize)>,
    /// per field, the template the entry writer (`satz add-entry`) fills the field from when
    /// it is not given, as written: `"d{random4}-{each.name}"`. A transpile never generates —
    /// an entry without a generated field is refused. The template reads `each.<field>`, a
    /// field the entry carries as written, and `random<N>`, N characters of `a`–`z` and `0`–`9`.
    pub generated: Vec<(String, String)>,
    pub description: Option<String>,
    pub line: usize,
}

/// What a `generated` template of `entries` reads: a field of the same entry, or random characters.
#[derive(Debug, Clone, PartialEq)]
pub enum GeneratedPart {
    Lit(String),
    /// `{each.<field>}`
    Field(String),
    /// `{random<N>}`: N characters of `a`–`z` and `0`–`9`
    Random(usize),
}

/// A `generated` template read into its parts; the parser has refused every other form.
pub fn generated_parts(template: &str) -> Result<Vec<GeneratedPart>, String> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        if open > 0 {
            out.push(GeneratedPart::Lit(rest[..open].to_string()));
        }
        let close = rest[open..].find('}').map(|c| open + c).ok_or_else(|| format!("`{}`: a `{{` without its `}}`", template))?;
        let name = &rest[open + 1..close];
        if let Some(f) = name.strip_prefix("each.") {
            out.push(GeneratedPart::Field(f.to_string()));
        } else if let Some(n) = name.strip_prefix("random").and_then(|n| n.parse::<usize>().ok()).filter(|n| (1..=16).contains(n)) {
            out.push(GeneratedPart::Random(n));
        } else {
            return Err(format!("`{}`: `{{{}}}` is neither `{{each.<field>}}` nor `{{random<N>}}` with N from 1 to 16", template, name));
        }
        rest = &rest[close + 1..];
    }
    if !rest.is_empty() {
        out.push(GeneratedPart::Lit(rest.to_string()));
    }
    Ok(out)
}

/// The field an `entries` default reads, `display_name = each.name`: the entry's own value
/// of that field, not a param's. `None` for every other value.
pub fn default_reads_field(v: &Value) -> Option<&str> {
    match v {
        Value::Ref(r) => r.strip_prefix("each."),
        _ => None,
    }
}

/// `private <type>.<label>`: the estate keeps that resource — a pack's too — out of every
/// export, as `private = true` in its body would. Read from the estate's own file.
#[derive(Debug, Clone, PartialEq)]
pub struct PrivateDecl {
    pub address: String,
    pub line: usize,
}

/// What an export publishes: one value, or every resource of one type.
#[derive(Debug, Clone, PartialEq)]
pub enum ExportValue {
    /// a param, a literal, a list of them, or a string over `${{type.label.attr}}`
    Value(Value),
    /// `all <resource type>`: a map keyed by resource label, one entry per resource of
    /// the type the estate writes and does not mark `private`
    All(String),
}

/// An export name is an output name a consumer writes as `module.satz.<name>`. `__` is
/// the separator of the HCL code's `<interface>__<export>`, so no export name holds it.
pub fn valid_export_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !name.contains("__")
}

/// The interface that holds the top-level exports, and the folder its module is written to.
pub const CORE_INTERFACE: &str = "core";

/// The folder under `interfaces/outgoing/` that holds the common interfaces alone — the library
/// every project's folder also carries — so no interface takes its name.
pub const COMMON_LIBRARY: &str = "common";

/// An interface name is a folder name: `interfaces/outgoing/<project>/<name>/`.
pub fn valid_interface_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `interface "<name>" [common] { export … }` — the exports one project reads, written to
/// its own folder `interfaces/outgoing/<name>/` beside the core exports every interface carries. The
/// same name in two files is one interface: their exports merge. `common` puts it into the
/// library every project's folder carries; an interface a pack declares is common without
/// the word, unless an `each` writes it — one per entry, each one project's.
#[derive(Debug, Clone, PartialEq)]
pub struct InterfaceDecl {
    /// the name; for an interface an `each` writes, the name as written, `{each.name}`
    pub name: String,
    /// written `interface "<name>" common { … }`
    pub common: bool,
    pub exports: Vec<ExportDecl>,
    /// `use interface "<name>"` / `use interface ["<a>", "<b>"]` lines, in file order
    pub uses: Vec<InterfaceUse>,
    /// written inside `each <list> by <field> { … }` at the top level of a file: one
    /// interface per entry of the list, expanded by the transpile once params are resolved
    pub each: Option<EachInterface>,
    pub line: usize,
}

/// `each <list param> by <field> { interface "{each.<field>}" { … } }` at the top level of
/// a file: the interface is written once per entry of the list. The name and the export
/// values read the entry through `{each.x}` and `each.x`, as a resource body an `each`
/// expands does.
#[derive(Debug, Clone, PartialEq)]
pub struct EachInterface {
    pub list: String,
    pub key: String,
    /// the interface's name, its text and `{each.x}` parts
    pub name: Vec<StrPart>,
    /// the line of `each`
    pub line: usize,
}

/// `use interface "<name>" [when <param>]`, or the list form `use interface ["<a>",
/// "<b>"] [when <param>]`, inside an `interface` block: the project's interface carries the
/// exports of the named interfaces too. The argument is an interface NAME, not a path,
/// so it is no pack line and no tool that reads `use "<path>"` lines sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct InterfaceUse {
    pub names: Vec<String>,
    /// the param that gates the line, as on a pack line
    pub when: Option<String>,
    pub line: usize,
}

/// A generated interface file, `interfaces/outgoing/<project>/<name>/satz/interface.satz`: the
/// header `interface "<name>"` alone on its line, then data only — what the organization's estate
/// publishes to a project written in Satz. satz writes it on every transpile of the organization's
/// estate; a workload estate `use`s it and reads a value as `${{interface.<folder>.<value>}}`.
///
/// ```text
/// interface "archive"
///
/// central {
///   estate        = "showcase"
///   organizations = ["organizations/123456789012"]
/// }
///
/// output "archive_project_id" {
///   value       = "corp-archive-001"
///   attach      = ["google_project_iam_member"]
///   targets     = ["google_project.archive"]
///   description = "The project's Google project"
/// }
///
/// lookup "data.google_project.archive" {
///   reads      = "google_project.archive"
///   permission = "resourcemanager.projects.get"
///   arguments {
///     project_id = "corp-archive-001"
///   }
/// }
///
/// managed "google_project.archive" {
///   ids = ["sha256:3f1a…"]
///   keys {
///     project_id = "sha256:3f1a…"
///   }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Default)]
pub struct InterfaceFile {
    pub name: String,
    /// the name of the organization's estate
    pub estate: String,
    /// the organizations the organization's estate manages, `organizations/<id>`
    pub organizations: Vec<String>,
    pub outputs: Vec<OfferedOutput>,
    pub lookups: Vec<OfferedLookup>,
    pub managed: Vec<ManagedFact>,
    pub line: usize,
}

/// One value of an interface file. `value` is what `${{interface.<folder>.<value>}}` stands for in a
/// project: a literal, or text over `${data.<type>.<label>.<attr>}` of the file's lookups.
#[derive(Debug, Clone, PartialEq)]
pub struct OfferedOutput {
    pub name: String,
    pub value: serde_yaml::Value,
    pub description: Option<String>,
    /// the attachment resource types a project may create against it
    pub attach: Vec<String>,
    /// the resources of the organization's estate the value names, by address
    pub targets: Vec<String>,
    pub line: usize,
}

/// A `data` block a value reads: written once into the project's HCL code when a value
/// the project reads needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct OfferedLookup {
    /// `data.<data source>.<label>`
    pub address: String,
    /// the resource of the organization's estate it reads back
    pub reads: String,
    pub permission: String,
    /// argument → text, `${…}` where it reads another lookup
    pub arguments: Vec<(String, String)>,
    pub line: usize,
}

impl OfferedLookup {
    /// (data source, label)
    pub fn source_and_label(&self) -> (&str, &str) {
        let rest = self.address.strip_prefix("data.").unwrap_or(&self.address);
        rest.split_once('.').unwrap_or((rest, ""))
    }
}

/// A resource the organization's estate declares, as far as a project's transpile needs to tell it
/// apart: the identities it carries and the natural keys the interface reads it by.
#[derive(Debug, Clone, PartialEq)]
pub struct ManagedFact {
    /// `<type>.<label>`
    pub address: String,
    /// the values satz writes as its identity (`project_id`, `name`, `account_id`, …) —
    /// in an interface file `sha256:<hex>` of each, so the file names no other project's ids
    pub ids: Vec<String>,
    /// natural key → the value satz writes, hashed the same way in an interface file
    pub keys: std::collections::BTreeMap<String, String>,
    /// natural key → the address of the central resource it names
    pub refs: std::collections::BTreeMap<String, String>,
    pub line: usize,
}

/// A Satz string literal holding `text` exactly: quotes, backslashes, line ends and braces
/// escaped, so no `{…}` reads a param.
pub fn quote(text: &str) -> String {
    let mut s = String::from("\"");
    for ch in text.chars() {
        match ch {
            '{' => s.push_str("{{"),
            '}' => s.push_str("}}"),
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

#[derive(Debug, Default)]
pub struct File {
    pub estate: Option<String>,
    /// true when the header keyword was `pack` (estate and pack share the name slot)
    pub is_pack: bool,
    /// `pack <name> version "1.2"` — the pack file's own revision, deliberately kept
    /// OUT of the filename (framework/standard versions live in claims and are
    /// orthogonal: multiple internal revisions may implement the same standard).
    pub version: Option<String>,
    /// `pack <name> … multiple` — the pack's author promises that the cloud names of what
    /// it creates come from its params, so it may be used several times with `named`.
    pub multiple: bool,
    pub params: Vec<(String, Value, usize)>,
    /// `inputs { … }` — a template's contract: params the using document or the command
    /// line binds and the emitter writes as variables, in source order
    pub inputs: Vec<InputDecl>,
    /// `locals { … }` — the file's local values: read by their bare names inside this
    /// file only, never bound by a using document and never a variable, in source order
    pub locals: Vec<(String, Value, usize)>,
    pub items: Vec<Entry>,
    pub claims: Vec<ClaimDecl>,
    pub suppressions: Vec<Suppression>,
    /// `private <type>.<label>` statements, in source order
    pub privates: Vec<PrivateDecl>,
    /// `entries <list param> { … }` statements, in source order
    pub requests: Vec<RequestDecl>,
    pub hcl_blocks: Vec<HclBlock>,
    pub actions: Vec<ActionDecl>,
    pub questions: Vec<QuestionDecl>,
    /// `offers` entries, in file order — only the map (`pack estate_map`) has any
    pub offers: Vec<OffersDecl>,
    /// `notice` statements — only a pack has any
    pub notices: Vec<NoticeDecl>,
    /// top-level `export` statements — the core exports — in file order
    pub exports: Vec<ExportDecl>,
    /// `interface` blocks, in file order
    pub interfaces: Vec<InterfaceDecl>,
    /// the file is a generated interface file (`interface "<name>"` as its header); it
    /// carries this and nothing else
    pub interface_file: Option<InterfaceFile>,
}

/// One entry of `inputs { … }`: a param that is the template's contract. The default is
/// the example value; the line comments directly above it are its description
/// (`significant_with_descriptions`).
#[derive(Debug, Clone, PartialEq)]
pub struct InputDecl {
    pub name: String,
    pub value: Value,
    pub line: usize,
    pub description: Option<String>,
}

/// A control claim as language syntax:
/// `claim "cis-gcp" "4.0" "2.2" implements { resources = [...] duty "id" = "text" ... }`
/// Read by the compliance plane straight from the source through the front end.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaimDecl {
    pub framework: String,
    pub version: String,
    pub control: String,
    /// `implements` | `contributes` | `deviates`
    ///
    /// `deviates` is a DELIBERATE, reasoned non-conformance: the estate knowingly
    /// does not meet this control (a policy declared but `enforce = "FALSE"`, a
    /// pristine resource `suppress`ed). It is disclosed, not a gap —
    /// the whole point of a `.local` fork is that the customer had a reason, and
    /// the report must carry that reason instead of showing a hole that looks
    /// like an oversight.
    pub coverage: String,
    pub resources: Vec<String>,
    /// Required for `deviates`, rejected otherwise: why the deviation exists.
    pub reason: Option<String>,
    pub interpretation: Option<String>,
    pub duties: Vec<(String, String)>,
    /// The measure without satz: gcloud commands that meet the control the way this
    /// claim's resources do, one command per entry. Empty when the pack states none.
    pub gcloud: Vec<String>,
    /// gcloud commands that show whether the control is met, one command per entry.
    pub gcloud_check: Vec<String>,
    /// What goes wrong without this measure, in one sentence.
    pub risk: Option<String>,
    pub line: usize,
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(String),
    /// Raw `hcl { … }` body plus its optional `trust` reason.
    Hcl(String, Option<String>),
    Str(Vec<StrPart>),
    Num(String),
    LBrace,
    RBrace,
    LBrack,
    RBrack,
    Eq,
    Comma,
    /// Trivia, lexed only for the formatter: a comment, verbatim, and a line end.
    Comment(String),
    Newline,
}

#[derive(Debug)]
pub struct SatzError {
    pub line: usize,
    pub msg: String,
}
impl std::fmt::Display for SatzError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "satz: line {}: {}", self.line, self.msg)
    }
}
impl std::error::Error for SatzError {}

/// A token, a value or an entry as the author wrote it — what a message says was found.
/// Never Rust's debug form: `=`, not `Some(Eq)`.
trait Written {
    /// The text itself, without quotation.
    fn bare(&self) -> String;
    /// The text as a message cites it.
    fn written(&self) -> String {
        format!("`{}`", self.bare())
    }
}

/// A string's parts back as source text, cut after a line's worth.
fn str_source(parts: &[StrPart]) -> String {
    let mut out = String::from("\"");
    for p in parts {
        match p {
            StrPart::Lit(s) => {
                for c in s.chars() {
                    match c {
                        '\n' => out.push_str("\\n"),
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '{' => out.push_str("{{"),
                        '}' => out.push_str("}}"),
                        c => out.push(c),
                    }
                }
            }
            StrPart::Param(r) => out.push_str(&format!("{{{}}}", r)),
        }
    }
    if out.chars().count() > 60 {
        out = out.chars().take(60).collect::<String>() + "…";
    }
    out.push('"');
    out
}

impl Written for Tok {
    fn bare(&self) -> String {
        match self {
            Tok::Ident(id) => id.clone(),
            Tok::Hcl(..) => "hcl { … }".into(),
            Tok::Str(parts) => str_source(parts),
            Tok::Num(n) => n.clone(),
            Tok::LBrace => "{".into(),
            Tok::RBrace => "}".into(),
            Tok::LBrack => "[".into(),
            Tok::RBrack => "]".into(),
            Tok::Eq => "=".into(),
            Tok::Comma => ",".into(),
            Tok::Comment(c) => c.clone(),
            Tok::Newline => "a line end".into(),
        }
    }
}

impl Written for (Tok, usize) {
    fn bare(&self) -> String {
        self.0.bare()
    }
}

impl Written for Key {
    fn bare(&self) -> String {
        match self {
            Key::Ident(k) => k.clone(),
            Key::Str(parts) => str_source(parts),
        }
    }
}

impl Written for Value {
    fn bare(&self) -> String {
        match self {
            Value::Str(parts) => str_source(parts),
            Value::Num(n) => n.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Ref(r) => r.clone(),
            Value::List(_) => "[ … ]".into(),
            Value::Obj(_) => "{ … }".into(),
            Value::None => NONE.into(),
        }
    }
}

impl Written for Entry {
    fn bare(&self) -> String {
        match self {
            Entry::Attr { key, value, .. } => format!("{} = {}", key.bare(), value.bare()),
            Entry::Map { key, name: Some(name), .. } => format!("{} {} {{ … }}", key.bare(), name.bare()),
            Entry::Map { key, name: None, .. } => format!("{} {{ … }}", key.bare()),
            Entry::When { entry, .. } => format!("{} when …", entry.bare()),
            Entry::Use { path, .. } => format!("use \"{}\"", path),
            Entry::Each { list, key, .. } => format!("each {} by {} {{ … }}", list, key),
        }
    }
}

impl<T: Written> Written for &T {
    fn bare(&self) -> String {
        (*self).bare()
    }
    fn written(&self) -> String {
        (*self).written()
    }
}

/// What stands where something else was expected: the token, or the end of the file.
impl<T: Written> Written for Option<T> {
    fn bare(&self) -> String {
        match self {
            Some(t) => t.bare(),
            None => "the end of the file".into(),
        }
    }
    fn written(&self) -> String {
        match self {
            Some(t) => t.written(),
            None => "the end of the file".into(),
        }
    }
}

fn err<T>(line: usize, msg: impl Into<String>) -> Result<T, SatzError> {
    Err(SatzError { line, msg: msg.into() })
}

/// A string that must not interpolate. Used where a value has to be readable in a
/// warning exactly as it is written in the file.
/// A list's pattern as the regular expression it is matched by: the whole value.
pub fn whole(pattern: &str) -> String {
    format!("^(?:{})$", pattern)
}

fn lit_str(parts: &[StrPart], line: usize, what: &str) -> Result<String, SatzError> {
    match parts {
        [StrPart::Lit(v)] => Ok(v.clone()),
        _ => err(line, format!("{}: no interpolation allowed", what)),
    }
}

/// The inside of one HCL template sequence, copied verbatim into `out`: from the character
/// after its `${` or `%{` at `start` to the `}` that closes it. Braces nest — an object
/// `{ a = 1 }` inside it does not end it — and a quoted string inside it is a string of its
/// own (`scan_hcl_string`), whose braces and quotes count for nothing here. Returns the
/// index after the closing `}`, or `None` when the text ends before it. The emitter reads
/// a value's `${…}` through this, so a sequence ends at the same `}` in an `hcl { }` block
/// and in a value.
pub fn scan_template_sequence(b: &[char], start: usize, line: &mut usize, out: &mut String, nesting: usize) -> Result<Option<usize>, SatzError> {
    let mut i = start;
    let mut depth = 1usize;
    while depth > 0 {
        match b.get(i) {
            None => return Ok(None),
            Some('"') => i = scan_hcl_string(b, i, line, out, nesting + 1)?,
            Some(&ch) => {
                match ch {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    '\n' => *line += 1,
                    _ => {}
                }
                out.push(ch);
                i += 1;
            }
        }
    }
    Ok(Some(i))
}

/// One quoted HCL string, copied verbatim into `out`: from the `"` at `open` to the `"`
/// that closes it. A `${ … }` or `%{ … }` inside it is a template sequence, whose braces
/// nest and which may hold strings of its own — `"${replace("x", "}", "")}"` is one
/// string — so the first `"` after the opening one is not necessarily its end, and a
/// brace inside it never counts for the block. `$${` and `%%{` are the literal `${` and
/// `%{`. Returns the index after the closing quote.
fn scan_hcl_string(b: &[char], open: usize, line: &mut usize, out: &mut String, nesting: usize) -> Result<usize, SatzError> {
    let open_line = *line;
    if nesting > MAX_NESTING {
        return err(open_line, format!("strings and template sequences nested more than {} deep inside an hcl block", MAX_NESTING));
    }
    out.push('"');
    let mut i = open + 1;
    while i < b.len() {
        match b[i] {
            '\\' => {
                out.push('\\');
                if let Some(&n) = b.get(i + 1) {
                    out.push(n);
                    if n == '\n' {
                        *line += 1;
                    }
                }
                i += 2;
            }
            '"' => {
                out.push('"');
                return Ok(i + 1);
            }
            c @ ('$' | '%') if b.get(i + 1) == Some(&c) && b.get(i + 2) == Some(&'{') => {
                out.extend([c, c, '{']);
                i += 3;
            }
            c @ ('$' | '%') if b.get(i + 1) == Some(&'{') => {
                out.extend([c, '{']);
                i = match scan_template_sequence(b, i + 2, line, out, nesting)? {
                    Some(end) => end,
                    None => return err(open_line, "unterminated template sequence in a string inside an hcl block — a `${` or `%{` without its `}`"),
                };
            }
            ch => {
                if ch == '\n' {
                    *line += 1;
                }
                out.push(ch);
                i += 1;
            }
        }
    }
    err(open_line, "unterminated string inside an hcl block")
}

/// Raw-capture the body of `hcl { … }`: everything between the outer braces,
/// verbatim. Brace counting steps over quoted strings (`scan_hcl_string`), comments and heredocs so
/// ordinary Terraform bodies survive unharmed. Returns (body, next_index, line).
fn scan_hcl_body(b: &[char], open_brace: usize, open_line: usize) -> Result<(String, usize, usize), SatzError> {
    let mut i = open_brace + 1;
    let mut line = open_line;
    let mut depth = 1usize;
    let mut out = String::new();
    while i < b.len() {
        match b[i] {
            '\n' => {
                line += 1;
                out.push('\n');
                i += 1;
            }
            '#' => {
                while i < b.len() && b[i] != '\n' {
                    out.push(b[i]);
                    i += 1;
                }
            }
            '/' if b.get(i + 1) == Some(&'/') => {
                while i < b.len() && b[i] != '\n' {
                    out.push(b[i]);
                    i += 1;
                }
            }
            '/' if b.get(i + 1) == Some(&'*') => {
                out.push_str("/*");
                i += 2;
                while i < b.len() && !(b[i] == '*' && b.get(i + 1) == Some(&'/')) {
                    if b[i] == '\n' {
                        line += 1;
                    }
                    out.push(b[i]);
                    i += 1;
                }
                if i < b.len() {
                    out.push_str("*/");
                    i += 2;
                }
            }
            '"' => i = scan_hcl_string(b, i, &mut line, &mut out, 0)?,
            '<' if b.get(i + 1) == Some(&'<') => {
                out.push_str("<<");
                i += 2;
                if b.get(i) == Some(&'-') {
                    out.push('-');
                    i += 1;
                }
                let mut tag = String::new();
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == '_') {
                    tag.push(b[i]);
                    out.push(b[i]);
                    i += 1;
                }
                if tag.is_empty() {
                    continue;
                }
                while i < b.len() && b[i] != '\n' {
                    out.push(b[i]);
                    i += 1;
                }
                loop {
                    if i >= b.len() {
                        return err(line, format!("unterminated heredoc <<{} inside hcl block", tag));
                    }
                    out.push('\n');
                    line += 1;
                    i += 1;
                    let start = i;
                    while i < b.len() && b[i] != '\n' {
                        i += 1;
                    }
                    let text: String = b[start..i].iter().collect();
                    out.push_str(&text);
                    if text.trim() == tag {
                        break;
                    }
                }
            }
            '{' => {
                depth += 1;
                out.push('{');
                i += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Ok((out, i + 1, line));
                }
                out.push('}');
                i += 1;
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    err(open_line, "unterminated hcl { … } block")
}

/// A lexed `hcl { … }` block plus where the lexer resumes.
struct LexedHcl {
    body: String,
    trust: Option<String>,
    next: usize,
    line: usize,
}

/// After the `hcl` keyword: optional `trust "<reason>"`, then the raw body.
/// Returns None (consuming nothing) when `hcl` is not followed by a block, so the
/// word stays usable as an ordinary identifier.
fn try_lex_hcl(b: &[char], after_kw: usize, line: usize) -> Result<Option<LexedHcl>, SatzError> {
    let mut i = after_kw;
    let mut ln = line;
    let skip_ws = |i: &mut usize, ln: &mut usize| {
        while *i < b.len() {
            match b[*i] {
                '\n' => {
                    *ln += 1;
                    *i += 1;
                }
                ' ' | '\t' | '\r' => *i += 1,
                '#' => {
                    while *i < b.len() && b[*i] != '\n' {
                        *i += 1;
                    }
                }
                '/' if b.get(*i + 1) == Some(&'/') => {
                    while *i < b.len() && b[*i] != '\n' {
                        *i += 1;
                    }
                }
                _ => break,
            }
        }
    };
    skip_ws(&mut i, &mut ln);

    let mut trust = None;
    if b[i..].starts_with(&['t', 'r', 'u', 's', 't']) {
        let after = i + 5;
        let boundary = b.get(after).is_none_or(|c| !c.is_ascii_alphanumeric() && *c != '_');
        if boundary {
            i = after;
            skip_ws(&mut i, &mut ln);
            if b.get(i) != Some(&'"') {
                return err(ln, "hcl trust: expected a quoted reason, e.g. hcl trust \"reviewed 2026-08\" { … }");
            }
            i += 1;
            let mut reason = String::new();
            while i < b.len() && b[i] != '"' {
                if b[i] == '\n' {
                    return err(ln, "hcl trust: newline in reason string");
                }
                reason.push(b[i]);
                i += 1;
            }
            if i >= b.len() {
                return err(ln, "hcl trust: unterminated reason string");
            }
            i += 1;
            trust = Some(reason);
            skip_ws(&mut i, &mut ln);
        }
    }

    if b.get(i) != Some(&'{') {
        // Not a passthrough block (and `trust` was not consumed unless we matched it).
        if trust.is_some() {
            return err(ln, "hcl trust \"…\": expected '{' to open the block");
        }
        return Ok(None);
    }
    let (body, next, end_line) = scan_hcl_body(b, i, ln)?;
    Ok(Some(LexedHcl { body, trust, next, line: end_line }))
}

/// A token with where it sits in the source: `line` (1-based) and the char range
/// `start..end` into `src.chars()`. Trivia — comments and newlines — is lexed only
/// on request: for the formatter, the language server, and the parser's reading of an
/// input's description.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

const BYTE_ORDER_MARK: char = '\u{feff}';

pub fn lex_spanned(src: &str, trivia: bool) -> Result<Vec<Token>, SatzError> {
    let mut toks = Vec::new();
    let b: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut line = 1;
    while i < b.len() {
        let c = b[i];
        let start = i;
        let start_line = line;
        let tok = match c {
            '\n' => {
                line += 1;
                i += 1;
                if !trivia {
                    continue;
                }
                Tok::Newline
            }
            ' ' | '\t' | '\r' => {
                i += 1;
                continue;
            }
            // A UTF-8 byte-order mark, which some editors put first in a file: read past.
            // It is no token, so `satz fmt` writes the file without it.
            BYTE_ORDER_MARK if i == 0 => {
                i += 1;
                continue;
            }
            '/' if b.get(i + 1) == Some(&'/') => {
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
                if !trivia {
                    continue;
                }
                Tok::Comment(b[start..i].iter().collect())
            }
            '/' if b.get(i + 1) == Some(&'*') => {
                i += 2;
                loop {
                    if i >= b.len() {
                        return Err(SatzError { line: start_line, msg: "unterminated block comment".into() });
                    }
                    if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                        i += 2;
                        break;
                    }
                    if b[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
                if !trivia {
                    continue;
                }
                Tok::Comment(b[start..i].iter().collect())
            }
            '#' => {
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
                if !trivia {
                    continue;
                }
                Tok::Comment(b[start..i].iter().collect())
            }
            '{' => {
                i += 1;
                Tok::LBrace
            }
            '}' => {
                i += 1;
                Tok::RBrace
            }
            '[' => {
                i += 1;
                Tok::LBrack
            }
            ']' => {
                i += 1;
                Tok::RBrack
            }
            '=' => {
                i += 1;
                Tok::Eq
            }
            ',' => {
                i += 1;
                Tok::Comma
            }
            '"' => {
                // Triple-quoted multi-line or normal string; both interpolate {param}.
                let triple = b.get(i + 1) == Some(&'"') && b.get(i + 2) == Some(&'"');
                i += if triple { 3 } else { 1 };
                let mut parts = Vec::new();
                let mut lit = String::new();
                loop {
                    if i >= b.len() {
                        return err(start_line, "unterminated string");
                    }
                    let done = if triple {
                        b[i] == '"' && b.get(i + 1) == Some(&'"') && b.get(i + 2) == Some(&'"')
                    } else {
                        b[i] == '"'
                    };
                    if done {
                        i += if triple { 3 } else { 1 };
                        break;
                    }
                    match b[i] {
                        '\n' => {
                            line += 1;
                            if !triple {
                                return err(start_line, "newline in single-line string (use \"\"\" for multi-line)");
                            }
                            lit.push('\n');
                            i += 1;
                        }
                        '{' if b.get(i + 1) == Some(&'{') => {
                            lit.push('{');
                            i += 2;
                        }
                        '}' if b.get(i + 1) == Some(&'}') => {
                            lit.push('}');
                            i += 2;
                        }
                        '{' => {
                            // interpolation
                            if !lit.is_empty() {
                                parts.push(StrPart::Lit(std::mem::take(&mut lit)));
                            }
                            i += 1;
                            let mut name = String::new();
                            // a dot reads a field: `{each.name}`
                            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == '_' || b[i] == '.') {
                                name.push(b[i]);
                                i += 1;
                            }
                            if b.get(i) != Some(&'}') {
                                return err(line, format!("unterminated interpolation '{{{}'", name));
                            }
                            if name.is_empty() {
                                return err(line, "empty interpolation {} (use {{}} for a literal brace)");
                            }
                            i += 1;
                            parts.push(StrPart::Param(name));
                        }
                        '\\' if !triple => {
                            // minimal escapes in single-line strings
                            match b.get(i + 1) {
                                Some('n') => lit.push('\n'),
                                Some('"') => lit.push('"'),
                                Some('\\') => lit.push('\\'),
                                Some(other) => return err(line, format!("unknown escape `\\{}` — a string reads `\\n`, `\\\"` and `\\\\`; write a backslash as `\\\\`", other)),
                                None => return err(line, "a `\\` at the end of the file — the string is not closed"),
                            }
                            i += 2;
                        }
                        ch => {
                            lit.push(ch);
                            i += 1;
                        }
                    }
                }
                if !lit.is_empty() || parts.is_empty() {
                    parts.push(StrPart::Lit(lit));
                }
                Tok::Str(parts)
            }
            c if c.is_ascii_digit() || (c == '-' && b.get(i + 1).is_some_and(|d| d.is_ascii_digit())) => {
                let mut n = String::new();
                n.push(c);
                i += 1;
                while i < b.len() && (b[i].is_ascii_digit() || b[i] == '.') {
                    n.push(b[i]);
                    i += 1;
                }
                let dots = n.matches('.').count();
                if dots > 1 || n.ends_with('.') {
                    return Err(SatzError { line, msg: format!("malformed number `{}`", n) });
                }
                // `1e5` is not `1` and then a param `e5`: a number ends where a word cannot go on
                if b.get(i).is_some_and(|c| c.is_alphanumeric() || *c == '_') {
                    let mut rest = String::new();
                    while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_' || b[i] == '.') {
                        rest.push(b[i]);
                        i += 1;
                    }
                    return err(line, format!("malformed number `{}{}` — a number is digits with at most one `.` and a leading `-` (`400`, `1.5`, `-1`), without exponent, suffix or unit; write the number out, quote it if it is text, and put a space or a comma between a number and a name", n, rest));
                }
                Tok::Num(n)
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut id = String::new();
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == '_' || b[i] == '.') {
                    id.push(b[i]);
                    i += 1;
                }
                if id == "hcl" {
                    if let Some(h) = try_lex_hcl(&b, i, line)? {
                        i = h.next;
                        line = h.line;
                        toks.push(Token { tok: Tok::Hcl(h.body, h.trust), line: start_line, start, end: i });
                        continue;
                    }
                }
                Tok::Ident(id)
            }
            BYTE_ORDER_MARK => return err(line, "a byte-order mark (U+FEFF) inside the file — it is read only as the first character of a file; delete it"),
            other if other.is_control() || other.is_whitespace() => return err(line, format!("unexpected character U+{:04X}", other as u32)),
            other => return err(line, format!("unexpected character '{}'", other)),
        };
        toks.push(Token { tok, line: start_line, start, end: i });
    }
    Ok(toks)
}

// ---------------------------------------------------------------------------
// Parser (recursive descent)
// ---------------------------------------------------------------------------

/// How deep lists and blocks may nest in one file. The parser, the formatter and the
/// lowering all recurse once per level, so an unbounded file would end the process on
/// its stack instead of in a message. The deepest file in this repository nests 9
/// levels; nothing a provider's schema describes comes near this.
pub const MAX_NESTING: usize = 256;

struct P {
    toks: Vec<(Tok, usize)>,
    i: usize,
    /// How many lists and blocks are open at `i`.
    depth: usize,
}

impl P {
    /// One level deeper — a `[` or a `{` just read at `line` — or the refusal.
    fn enter(&mut self, line: usize) -> Result<(), SatzError> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return err(line, format!("lists and blocks nested more than {} deep — a missing `]` or `}}`, or a generated file that never closes one?", MAX_NESTING));
        }
        Ok(())
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.i).map(|(t, _)| t)
    }
    fn line(&self) -> usize {
        self.toks.get(self.i).map(|(_, l)| *l).unwrap_or_else(|| {
            self.toks.last().map(|(_, l)| *l).unwrap_or(1)
        })
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.i).cloned();
        self.i += 1;
        t.map(|(t, _)| t)
    }
    fn expect(&mut self, want: Tok, what: &str) -> Result<(), SatzError> {
        let line = self.line();
        match self.next() {
            Some(t) if t == want => Ok(()),
            other => err(line, format!("expected {} but found {}", what, other.written())),
        }
    }

    fn value(&mut self) -> Result<Value, SatzError> {
        let line = self.line();
        match self.next() {
            Some(Tok::Str(parts)) => Ok(Value::Str(parts)),
            Some(Tok::Num(n)) => Ok(Value::Num(n)),
            Some(Tok::Ident(id)) if id == "true" => Ok(Value::Bool(true)),
            Some(Tok::Ident(id)) if id == "false" => Ok(Value::Bool(false)),
            Some(Tok::Ident(id)) => Ok(Value::Ref(id)),
            Some(Tok::LBrack) => {
                self.enter(line)?;
                let mut items = Vec::new();
                loop {
                    if self.peek() == Some(&Tok::RBrack) {
                        self.next();
                        self.depth -= 1;
                        break;
                    }
                    items.push(self.value()?);
                    match self.peek() {
                        Some(Tok::Comma) => {
                            self.next();
                        }
                        Some(Tok::RBrack) => {}
                        _ => {} // newline-separated is fine: no comma required
                    }
                }
                Ok(Value::List(items))
            }
            Some(Tok::LBrace) => {
                let body = self.entries()?;
                Ok(Value::Obj(body))
            }
            other => err(line, format!("expected a value, found {}", other.written())),
        }
    }

    /// Entries until the matching `}` (consumed).
    fn entries(&mut self) -> Result<Vec<Entry>, SatzError> {
        // the `{` is the token before this one
        let opened = self.toks.get(self.i.saturating_sub(1)).map(|(_, l)| *l).unwrap_or(1);
        self.enter(opened)?;
        let body = self.entries_open();
        self.depth -= 1;
        body
    }

    fn entries_open(&mut self) -> Result<Vec<Entry>, SatzError> {
        let mut out = Vec::new();
        // (key, name) → first line. A key that repeats inside ONE body is an error
        // naming both lines (`lifecycle_rule { A } lifecycle_rule { B }` would
        // otherwise write only B). Resource-type maps
        // (`google_…`) may repeat — two `google_org_policy_policy { … }` groups
        // in one file are the same map, folded by address.
        let mut seen: Vec<(String, Option<String>, usize)> = Vec::new();
        loop {
            let line = self.line();
            match self.peek() {
                None => return err(line, "unexpected end of file: missing '}'"),
                Some(Tok::RBrace) => {
                    self.next();
                    return Ok(out);
                }
                Some(Tok::Ident(id)) if id == "use" => {
                    self.next();
                    let u = self.use_stmt(line)?;
                    if let Entry::Use { path, named: Some(n), .. } = &u {
                        return err(line, format!("use \"{}\" named {}: a named use stands at the top level of the estate file — inside a block the file is the block's content, and a named use is a pack used under a name, with params of its own", path, n));
                    }
                    out.push(u);
                }
                // `each <list> by <field> { … }` — `each` alone, or `each <name> { … }`, is an
                // ordinary label
                Some(Tok::Ident(id))
                    if id == "each"
                        && matches!(self.toks.get(self.i + 1), Some((Tok::Ident(_), _)))
                        && matches!(self.toks.get(self.i + 2), Some((Tok::Ident(b), _)) if b == "by") =>
                {
                    self.next();
                    let list = match self.next() {
                        Some(Tok::Ident(l)) => l,
                        _ => unreachable!("matched above"),
                    };
                    self.next();
                    let key = match self.next() {
                        Some(Tok::Ident(k)) if !k.contains('.') => k,
                        other => return err(line, format!("each {} by: expected the field of each entry that labels its body, found {}", list, other.written())),
                    };
                    let label = if matches!(self.peek(), Some(Tok::Ident(a)) if a == "as") {
                        self.next();
                        match self.next() {
                            Some(Tok::Str(parts)) => Some(parts),
                            other => {
                                return err(line, format!("each {} by {} as: expected the label of each body as a string that reads the entry, `\"{{each.{}}}_…\"`, found {}", list, key, key, other.written()))
                            }
                        }
                    } else {
                        None
                    };
                    let when = if matches!(self.peek(), Some(Tok::Ident(w)) if w == "when") {
                        self.next();
                        // `when not <field>`; a field named `not` is `when not {`
                        let not = matches!(self.peek(), Some(Tok::Ident(n)) if n == "not")
                            && matches!(self.toks.get(self.i + 1), Some((Tok::Ident(_), _)));
                        if not {
                            self.next();
                        }
                        match self.next() {
                            Some(Tok::Ident(f)) if !f.contains('.') => Some(EachWhen { field: f, not }),
                            other => {
                                return err(line, format!("each {} by {} when: expected the field an entry must carry for its body to be written, found {}", list, key, other.written()))
                            }
                        }
                    } else {
                        None
                    };
                    self.expect(Tok::LBrace, "'{' after `each <list> by <field>`, optionally followed by `as \"<label>\"` and `when <field>` or `when not <field>`")?;
                    let body = self.entries()?;
                    out.push(Entry::Each { list, key, label, when, body, line });
                }
                Some(Tok::Ident(_)) | Some(Tok::Str(_)) => {
                    let key = match self.next().unwrap() {
                        Tok::Ident(id) => Key::Ident(id),
                        Tok::Str(s) => Key::Str(s),
                        _ => unreachable!(),
                    };
                    match self.peek() {
                        Some(Tok::Eq) => {
                            self.next();
                            let value = self.value()?;
                            note_key(&mut seen, &key, None, line)?;
                            let attr = Entry::Attr { key, value, line };
                            // `key = value when <cond>`. `when <name> {` after a value is
                            // the next entry, a map named `<name>` under the key `when`.
                            out.push(if self.cond_ahead(false) { self.conditional(attr, line)? } else { attr });
                        }
                        // `key when <cond> { … }`
                        Some(Tok::Ident(_)) if self.cond_ahead(true) => {
                            let cond = self.cond(line)?;
                            self.expect(Tok::LBrace, "'{' after `when <param>`")?;
                            let body = self.entries()?;
                            note_key(&mut seen, &key, None, line)?;
                            out.push(Entry::When { cond, entry: Box::new(Entry::Map { key, name: None, body, line }), line });
                        }
                        Some(Tok::LBrace) => {
                            self.next();
                            let body = self.entries()?;
                            note_key(&mut seen, &key, None, line)?;
                            out.push(Entry::Map { key, name: None, body, line });
                        }
                        Some(Tok::Ident(_)) | Some(Tok::Str(_)) => {
                            let name = match self.next().unwrap() {
                                Tok::Ident(id) => Key::Ident(id),
                                Tok::Str(s) => Key::Str(s),
                                _ => unreachable!(),
                            };
                            if let (Key::Ident(k), false) = (&key, matches!(self.peek(), Some(Tok::LBrace))) {
                                if STATEMENT_KEYWORDS.contains(&k.as_str()) {
                                    return err(line, statement_in_a_block(k));
                                }
                            }
                            // `key name when <cond> { … }`
                            let cond = if self.cond_ahead(true) { Some(self.cond(line)?) } else { None };
                            self.expect(Tok::LBrace, "'{' after map entry name")?;
                            let body = self.entries()?;
                            note_key(&mut seen, &key, Some(&name), line)?;
                            let map = Entry::Map { key, name: Some(name), body, line };
                            out.push(match cond {
                                Some(cond) => Entry::When { cond, entry: Box::new(map), line },
                                None => map,
                            });
                        }
                        other => {
                            return err(line, format!("after key: expected '=', '{{' or a name, found {}", other.written()))
                        }
                    }
                }
                Some(Tok::Hcl(..)) => return err(line, statement_in_a_block("hcl")),
                Some(other) => return err(line, format!("unexpected {} in block", other.written())),
            }
        }
    }

    /// Whether a condition stands here: `when <name>` or `when not <name>`. Before a block
    /// (`before_brace`) a `{` follows it; after an attribute's value none does — there
    /// `when <name> {` is the next entry, a map.
    fn cond_ahead(&self, before_brace: bool) -> bool {
        let ident = |at: usize| matches!(self.toks.get(self.i + at), Some((Tok::Ident(_), _)));
        let brace = |at: usize| matches!(self.toks.get(self.i + at), Some((Tok::LBrace, _)));
        let opens = |at: usize| brace(at) || matches!(self.toks.get(self.i + at), Some((Tok::Eq, _)));
        if !matches!(self.peek(), Some(Tok::Ident(w)) if w == "when") || !ident(1) {
            return false;
        }
        let not = matches!(self.toks.get(self.i + 1), Some((Tok::Ident(n), _)) if n == "not") && ident(2);
        let after = if not { 3 } else { 2 };
        if before_brace { brace(after) } else { !opens(after) }
    }

    /// `when [not] <name>`, where [`Self::cond_ahead`] saw one.
    fn cond(&mut self, line: usize) -> Result<Cond, SatzError> {
        self.next();
        let not = matches!(self.peek(), Some(Tok::Ident(n)) if n == "not") && matches!(self.toks.get(self.i + 1), Some((Tok::Ident(_), _)));
        if not {
            self.next();
        }
        match self.next() {
            Some(Tok::Ident(name)) if !name.contains('.') || (name.starts_with("each.") && name.matches('.').count() == 1 && name.len() > 5) => Ok(Cond { name, not }),
            other => err(line, format!("when: expected a param, or inside an `each` a field of the entry as `each.<field>`, found {}", other.written())),
        }
    }

    fn conditional(&mut self, entry: Entry, line: usize) -> Result<Entry, SatzError> {
        let cond = self.cond(line)?;
        Ok(Entry::When { cond, entry: Box::new(entry), line })
    }

    fn claim_stmt(&mut self, line: usize) -> Result<ClaimDecl, SatzError> {
        let take_str = |what: &str, p: &mut P| -> Result<String, SatzError> {
            match p.next() {
                Some(Tok::Str(parts)) => match parts.as_slice() {
                    [StrPart::Lit(v)] => Ok(v.clone()),
                    _ => err(line, format!("claim {}: no interpolation allowed", what)),
                },
                other => err(line, format!("claim: expected {} string, found {}", what, other.written())),
            }
        };
        let framework = take_str("framework", self)?;
        let version = take_str("version", self)?;
        let control = take_str("control", self)?;
        let coverage = match self.next() {
            Some(Tok::Ident(c)) if c == "implements" || c == "contributes" || c == "deviates" => c,
            other => {
                return err(line, format!("claim: expected implements|contributes|deviates, found {}", other.written()))
            }
        };
        self.expect(Tok::LBrace, "'{' after claim header")?;
        let body = self.entries()?;
        let mut decl = ClaimDecl {
            framework, version, control, coverage,
            resources: Vec::new(), reason: None, interpretation: None, duties: Vec::new(),
            gcloud: Vec::new(), gcloud_check: Vec::new(), risk: None, line,
        };
        for e in body {
            match e {
                Entry::Attr { key: Key::Ident(k), value: Value::List(items), .. } if k == "resources" => {
                    for it in items {
                        match it {
                            Value::Str(parts) => match parts.as_slice() {
                                [StrPart::Lit(r)] => decl.resources.push(r.clone()),
                                _ => return err(line, "claim resources: no interpolation allowed (addresses are static)"),
                            },
                            _ => return err(line, "claim resources: expected strings"),
                        }
                    }
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l, .. } if k == "reason" => {
                    decl.reason = Some(lit_str(&parts, l, "claim: reason")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l, .. } if k == "interpretation" => {
                    decl.interpretation = Some(lit_str(&parts, l, "claim: interpretation")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l, .. } if k == "risk" => {
                    decl.risk = Some(lit_str(&parts, l, "claim: risk")?);
                }
                Entry::Attr { key: Key::Ident(k), value, line: l, .. } if k == "gcloud" || k == "gcloud_check" => {
                    let Value::List(items) = value else {
                        return err(l, format!("claim: {k} = [\"…\"] is a list of commands, one per entry"));
                    };
                    if items.is_empty() {
                        return err(l, format!("claim: {k} = [] states nothing; leave it out when the pack has no command to name"));
                    }
                    let mut cmds = Vec::with_capacity(items.len());
                    for it in items {
                        match it {
                            Value::Str(parts) => cmds.push(lit_str(&parts, l, &format!("claim: {k}"))?),
                            _ => return err(l, format!("claim: {k}: expected strings")),
                        }
                    }
                    if k == "gcloud" { decl.gcloud = cmds } else { decl.gcloud_check = cmds }
                }
                Entry::Map { key: Key::Ident(k), name: Some(Key::Str(_)), .. } if k == "duty" => {
                    // the block form `duty "id" { text = "..." }` is refused in favor of the attribute
                    return err(line, "duty: write it as an attribute, `duty_<id> = \"text\"`");
                }
                Entry::Attr { key: Key::Str(_), .. } => {
                    return err(line, "claim: unexpected string key (a duty is `duty_<id> = \"text\"`)")
                }
                Entry::Attr { key: Key::Ident(k), line: l, .. } if k == "duty" => {
                    return err(l, "duty: write it as an attribute, `duty_<id> = \"text\"`");
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l, .. } if k.starts_with("duty_") => {
                    let text = lit_str(&parts, l, &format!("claim: {}", k))?;
                    decl.duties.push((k.trim_start_matches("duty_").replace('_', "-"), text));
                }
                other => return err(line, format!("claim: unexpected entry {}", other.written())),
            }
        }
        if decl.coverage == "deviates" {
            if decl.reason.is_none() {
                return err(line, "claim … deviates: reason = \"…\" is required (a deviation is a disclosed decision, and the report carries the reason)");
            }
        } else {
            if decl.reason.is_some() {
                return err(line, "claim: reason = \"…\" belongs to a `deviates` claim; use interpretation for the others");
            }
            // A positive claim must ship its witnesses. A deviation need not: the
            // resource may be present-but-not-enforcing (witnessed) OR absent
            // because the estate suppressed it (nothing to witness).
            if decl.resources.is_empty() {
                return err(line, "claim: resources = [...] is required (a claim ships its witnesses)");
            }
        }
        Ok(decl)
    }

    fn question_stmt(&mut self, line: usize) -> Result<QuestionDecl, SatzError> {
        let oneof = matches!(self.peek(), Some(Tok::Ident(id)) if id == "oneof");
        if oneof {
            self.next();
        }
        let subject = match self.next() {
            Some(Tok::Ident(id)) => id,
            other => {
                return err(
                    line,
                    format!(
                        "question: expected the {} name, found {}",
                        if oneof { "group" } else { "param" },
                        other.written()
                    ),
                );
            }
        };
        self.expect(Tok::LBrace, "'{' after the question name")?;
        let body = self.entries()?;

        let mut prompt = None;
        let mut why = None;
        let mut reversal = None;
        let mut blast = None;
        let mut recommend = None;
        let mut ask_when = None;
        let mut required = false;
        let mut empty = None;
        let mut options: Vec<QuestionOption> = Vec::new();

        for e in body {
            match e {
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l } if k == "prompt" => {
                    prompt = Some(lit_str(&parts, l, "question: prompt")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l } if k == "why" => {
                    why = Some(lit_str(&parts, l, "question: why")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Ref(id), line: l } if k == "reversal" => {
                    reversal = Some(Reversal::parse(&id).ok_or_else(|| {
                        SatzError { line: l, msg: format!(
                            "question {}: reversal = {} is not one of edit | state_surgery | recreate",
                            subject, id) }
                    })?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Ref(id), line: l } if k == "blast" => {
                    blast = Some(Blast::parse(&id).ok_or_else(|| {
                        SatzError { line: l, msg: format!(
                            "question {}: blast = {} is not one of none | low | high", subject, id) }
                    })?);
                }
                Entry::Attr { key: Key::Ident(k), value: v, .. } if k == "recommend" => {
                    recommend = Some(v);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Ref(id), .. } if k == "ask_when" => {
                    ask_when = Some(id);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Bool(b), .. } if k == "required" => {
                    required = b;
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l } if k == "empty" => {
                    let meaning = lit_str(&parts, l, "question: empty")?;
                    if meaning.trim().is_empty() {
                        return err(l, format!(
                            "question {}: empty = \"…\" says what an empty answer means, and says nothing", subject));
                    }
                    empty = Some(meaning);
                }
                Entry::Map { key: Key::Ident(k), name: Some(Key::Ident(param)), body, line: l }
                    if k == "option" =>
                {
                    let mut label = None;
                    let mut owhy = None;
                    for oe in body {
                        match oe {
                            Entry::Attr { key: Key::Ident(ok), value: Value::Str(parts), line: ol }
                                if ok == "label" =>
                            {
                                label = Some(lit_str(&parts, ol, "question option: label")?);
                            }
                            Entry::Attr { key: Key::Ident(ok), value: Value::Str(parts), line: ol }
                                if ok == "why" =>
                            {
                                owhy = Some(lit_str(&parts, ol, "question option: why")?);
                            }
                            other => {
                                return err(l, format!(
                                    "question option {}: unexpected entry {} (only label and why)",
                                    param, other.written()));
                            }
                        }
                    }
                    let label = label.ok_or_else(|| SatzError {
                        line: l,
                        msg: format!("question option {}: label = \"…\" is required", param),
                    })?;
                    if let Some(first) = options.iter().find(|o| o.param == param) {
                        return err(l, format!(
                            "question oneof {}: option {} appears twice (line {} and line {})",
                            subject, param, first.line, l));
                    }
                    options.push(QuestionOption { param, label, why: owhy, line: l });
                }
                other => {
                    return err(line, format!(
                        "question {}: unexpected entry {} — the keys are prompt, why, reversal, \
                         blast, recommend, ask_when{}",
                        subject, other.written(),
                        if oneof { ", required and `option <param> { … }`" } else { " and empty" }));
                }
            }
        }

        let prompt = prompt.ok_or_else(|| SatzError {
            line,
            msg: format!("question {}: prompt = \"…\" is required — it is what a human is asked", subject),
        })?;
        let reversal = reversal.ok_or_else(|| SatzError {
            line,
            msg: format!(
                "question {}: reversal = edit | state_surgery | recreate is required (what changing \
                 the answer costs the estate)", subject),
        })?;
        let blast = blast.ok_or_else(|| SatzError {
            line,
            msg: format!(
                "question {}: blast = none | low | high is required (what changing the answer costs \
                 the running organization — orthogonal to reversal)", subject),
        })?;
        // Where satz will refuse or warn, it must be able to quote the pack's own
        // sentence. Same rule as `claim … deviates` requiring a reason.
        if why.is_none() && (reversal == Reversal::Recreate || blast == Blast::High) {
            return err(line, format!(
                "question {}: why = \"…\" is required when reversal is recreate or blast is high — \
                 that is the sentence satz quotes when it refuses to derive on a deferred answer",
                subject));
        }
        if oneof {
            // A choice offers at least two answers. Without `required`, no branch set is
            // one of them — so one option is a choice, and it is the form a choice takes
            // before a second option exists.
            let least = if required { 2 } else { 1 };
            if options.len() < least {
                return err(line, format!(
                    "question oneof {}: needs at least {} `option <param> {{ … }}` branch{} (found {}){}",
                    subject,
                    if required { "two" } else { "one" },
                    if required { "es" } else { "" },
                    options.len(),
                    if required { " — a required choice with one option is that option, not a choice" } else { "" }));
            }
        } else {
            if !options.is_empty() {
                return err(line, format!(
                    "question {}: `option` belongs to a `question oneof <group>`", subject));
            }
            if required {
                return err(line, format!(
                    "question {}: `required` belongs to a `question oneof <group>`", subject));
            }
        }
        if oneof && empty.is_some() {
            return err(line, format!(
                "question oneof {}: `empty` belongs to a question about one param — a choice's \"none\" is its empty answer",
                subject));
        }

        Ok(QuestionDecl {
            subject, oneof, prompt, why, reversal, blast, recommend, ask_when, required, empty, options, line,
        })
    }

    fn action_stmt(&mut self, line: usize) -> Result<ActionDecl, SatzError> {
        let name = match self.next() {
            Some(Tok::Str(parts)) => lit_str(&parts, line, "action: the name")?,
            other => return err(line, format!("action: expected a quoted name, found {}", other.written())),
        };
        if name.is_empty() {
            return err(line, "action: the name is empty (it is how `run-actions --only` selects it)");
        }
        self.expect(Tok::LBrace, "'{' after the action name")?;
        let body = self.entries()?;

        let mut reason = None;
        let mut run = None;
        let mut args = Vec::new();
        let mut execute_args = Vec::new();
        let mut phase = None;

        // A list of plain-or-interpolated strings; anything else is refused rather
        // than stringified, because an argument list is what gets executed.
        let arg_list = |items: Vec<Value>, what: &str| -> Result<Vec<Vec<StrPart>>, SatzError> {
            let mut out = Vec::new();
            for it in items {
                match it {
                    Value::Str(parts) => out.push(parts),
                    other => {
                        return err(line, format!("action {}: expected strings, found {}", what, other.written()))
                    }
                }
            }
            Ok(out)
        };

        for e in body {
            match e {
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), .. } if k == "reason" => {
                    reason = Some(lit_str(&parts, line, "action reason")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), .. } if k == "run" => {
                    run = Some(lit_str(&parts, line, "action run")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), .. } if k == "phase" => {
                    phase = Some(lit_str(&parts, line, "action phase")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::List(items), .. } if k == "args" => {
                    args = arg_list(items, "args")?;
                }
                Entry::Attr { key: Key::Ident(k), value: Value::List(items), .. } if k == "execute_args" => {
                    execute_args = arg_list(items, "execute_args")?;
                }
                other => {
                    return err(
                        line,
                        format!(
                            "action: unexpected entry {} (keys are reason, run, args, execute_args, phase)",
                            other.written()
                        ),
                    )
                }
            }
        }

        let Some(reason) = reason else {
            return err(line, format!("action \"{}\": reason = \"…\" is required (it is what the execution warning quotes)", name));
        };
        let Some(run) = run else {
            return err(line, format!("action \"{}\": run = \"…\" is required (the executable to run)", name));
        };
        if run.is_empty() {
            return err(line, format!("action \"{}\": run = \"\" is empty", name));
        }
        let phase = phase.unwrap_or_else(|| "after-apply".to_string());
        if phase != "before-apply" && phase != "after-apply" {
            return err(line, format!("action \"{}\": phase = \"{}\" — expected \"before-apply\" or \"after-apply\"", name, phase));
        }
        Ok(ActionDecl { name, reason, run, args, execute_args, phase, line })
    }

    fn notice_stmt(&mut self, line: usize) -> Result<NoticeDecl, SatzError> {
        let param = match self.next() {
            Some(Tok::Ident(id)) => id,
            other => return err(line, format!("notice: expected the param that acknowledges it, found {}", other.written())),
        };
        self.expect(Tok::LBrace, "'{' after the notice's param")?;
        let body = self.entries()?;
        let (mut text, mut run, mut severity) = (None, None, None);
        for e in body {
            match e {
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l } if k == "text" => {
                    text = Some(lit_str(&parts, l, "notice: text")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l } if k == "run" => {
                    run = Some(lit_str(&parts, l, "notice: run")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Ref(id), line: l } if k == "severity" => {
                    match Severity::parse(&id) {
                        Some(s) => severity = Some(s),
                        None => {
                            return err(
                                l,
                                format!("notice {}: severity = {} — the three are error, warning and info", param, id),
                            )
                        }
                    }
                }
                // `before = apply` said the same thing and said it as a phase. The
                // severity says it once, for every command that writes to the
                // organization rather than for two named ones.
                Entry::Attr { key: Key::Ident(k), line: l, .. } if k == "before" => {
                    return err(l, format!("notice {}: `before` is no notice key — write `severity = error`", param))
                }
                other => {
                    return err(
                        line,
                        format!(
                            "notice {}: unexpected entry {} — the keys are text, run and severity = error | warning | info",
                            param, other.written()
                        ),
                    )
                }
            }
        }
        let text = match text {
            Some(t) if !t.trim().is_empty() => t,
            _ => return err(line, format!("notice {}: text = \"…\" is required — it is what the operator reads", param)),
        };
        let run = match run {
            Some(r) if !r.trim().is_empty() => r,
            _ => return err(line, format!("notice {}: run = \"…\" is required — the command the notice names", param)),
        };
        Ok(NoticeDecl { param, text, run, severity: severity.unwrap_or_default(), line })
    }

    fn request_stmt(&mut self, line: usize) -> Result<RequestDecl, SatzError> {
        let param = match self.next() {
            Some(Tok::Ident(p)) if !p.contains('.') => p,
            other => return err(line, format!("entries: expected the list param a project adds to, found {}", other.written())),
        };
        self.expect(Tok::LBrace, "'{' after the list param")?;
        let body = self.entries()?;
        let (mut key, mut fields, mut description) = (None, None, None);
        let mut patterns: Vec<(String, String)> = Vec::new();
        let mut defaults: Vec<(String, Value, usize)> = Vec::new();
        let mut generated: Vec<(String, String, usize)> = Vec::new();
        for e in body {
            match e {
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l } if k == "key" => {
                    key = Some(lit_str(&parts, l, "entries: key")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l } if k == "description" => {
                    description = Some(lit_str(&parts, l, "entries: description")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::List(items), line: l } if k == "fields" => {
                    let mut out = Vec::new();
                    for it in items {
                        match it {
                            Value::Str(parts) => out.push(lit_str(&parts, l, "entries: a field")?),
                            other => return err(l, format!("entries {}: fields lists field names as strings, found {}", param, other.written())),
                        }
                    }
                    fields = Some(out);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Obj(entries), line: l } if k == "patterns" => {
                    for p in entries {
                        match p {
                            Entry::Attr { key: Key::Ident(f), value: Value::Str(parts), line: pl } => {
                                let re = lit_str(&parts, pl, &format!("entries {}: the pattern of `{}`", param, f))?;
                                if let Err(e) = regex::Regex::new(&whole(&re)) {
                                    return err(pl, format!("entries {}: the pattern of `{}` is no regular expression — {}", param, f, e));
                                }
                                if patterns.iter().any(|(g, _)| *g == f) {
                                    return err(pl, format!("entries {}: the pattern of `{}` is written twice", param, f));
                                }
                                patterns.push((f, re));
                            }
                            other => return err(l, format!("entries {}: patterns maps a field to a regular expression, `<field> = \"<regex>\"`, found {}", param, other.written())),
                        }
                    }
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Obj(entries), line: l } if k == "defaults" => {
                    for d in entries {
                        match d {
                            Entry::Attr { key: Key::Ident(f), value, line: dl } => {
                                if defaults.iter().any(|(g, _, _)| *g == f) {
                                    return err(dl, format!("entries {}: the default of `{}` is written twice", param, f));
                                }
                                defaults.push((f, value, dl));
                            }
                            other => return err(l, format!("entries {}: defaults maps a field to the value an entry without it takes, `<field> = <value>`, found {}", param, other.written())),
                        }
                    }
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Obj(entries), line: l } if k == "generated" => {
                    for g in entries {
                        match g {
                            Entry::Attr { key: Key::Ident(f), value: Value::Str(parts), line: gl } => {
                                if generated.iter().any(|(h, _, _)| *h == f) {
                                    return err(gl, format!("entries {}: `{}` is generated twice", param, f));
                                }
                                let text: String = parts.iter().map(|p| match p { StrPart::Lit(l) => l.clone(), StrPart::Param(n) => format!("{{{}}}", n) }).collect();
                                generated.push((f, text, gl));
                            }
                            other => return err(l, format!("entries {}: generated maps a field to the template the entry writer fills it from, `<field> = \"…{{each.<field>}}…{{random<N>}}…\"`, found {}", param, other.written())),
                        }
                    }
                }
                other => {
                    return err(
                        line,
                        format!(
                            "entries {}: unexpected entry {} — the keys are key = \"<field>\", fields = [\"<field>\", …], patterns = {{ <field> = \"<regex>\" }}, defaults = {{ <field> = <value> }}, generated = {{ <field> = \"<template>\" }} and description = \"…\"",
                            param, other.written()
                        ),
                    )
                }
            }
        }
        let key = key.ok_or_else(|| SatzError { line, msg: format!("entries {}: `key` names the field that names an entry", param) })?;
        let fields = fields.ok_or_else(|| SatzError { line, msg: format!("entries {}: `fields` lists every field an entry may carry", param) })?;
        if !fields.contains(&key) {
            return err(line, format!("entries {}: the key `{}` is not among the fields [{}]", param, key, fields.join(", ")));
        }
        if let Some(d) = fields.iter().enumerate().find_map(|(i, f)| fields[..i].contains(f).then_some(f)) {
            return err(line, format!("entries {}: the field `{}` is named twice", param, d));
        }
        if let Some((f, _)) = patterns.iter().find(|(f, _)| !fields.contains(f)) {
            return err(line, format!("entries {}: the pattern of `{}` is no field's — the fields: {}", param, f, fields.join(", ")));
        }
        if let Some((f, _, dl)) = defaults.iter().find(|(f, _, _)| !fields.contains(f)) {
            return err(*dl, format!("entries {}: the default of `{}` is no field's — the fields: {}", param, f, fields.join(", ")));
        }
        if let Some((_, _, dl)) = defaults.iter().find(|(f, _, _)| *f == key) {
            return err(*dl, format!("entries {}: the key `{}` has no default — it names the entry, so every entry carries it", param, key));
        }
        for (f, v, dl) in &defaults {
            let Some(read) = default_reads_field(v) else { continue };
            if !fields.iter().any(|x| x == read) {
                return err(*dl, format!("entries {}: the default of `{}` reads `each.{}`, which is no field's — the fields: {}", param, f, read, fields.join(", ")));
            }
            if read == f {
                return err(*dl, format!("entries {}: the default of `{}` reads the field itself", param, f));
            }
            if defaults.iter().any(|(g, _, _)| g == read) {
                return err(*dl, format!("entries {}: the default of `{}` reads `{}`, which takes a default itself — a default reads a field the entry carries as written", param, f, read));
            }
        }
        for (f, template, gl) in &generated {
            if !fields.contains(f) {
                return err(*gl, format!("entries {}: generated `{}` is no field — the fields: {}", param, f, fields.join(", ")));
            }
            if *f == key {
                return err(*gl, format!("entries {}: the key `{}` is not generated — it names the entry, so the writer is given it", param, key));
            }
            if defaults.iter().any(|(d, _, _)| d == f) {
                return err(*gl, format!("entries {}: `{}` takes a default and is generated — a field is one or the other", param, f));
            }
            let parts = generated_parts(template).map_err(|m| SatzError { line: *gl, msg: format!("entries {}: generated `{}`: {}", param, f, m) })?;
            if !parts.iter().any(|p| matches!(p, GeneratedPart::Random(_))) {
                return err(*gl, format!("entries {}: generated `{}` draws nothing — a template that reads fields alone is a default, `{} = each.<field>`", param, f, f));
            }
            for p in &parts {
                let GeneratedPart::Field(read) = p else { continue };
                if !fields.contains(read) || read == f {
                    return err(*gl, format!("entries {}: generated `{}` reads `each.{}`, which is no other field — the fields: {}", param, f, read, fields.join(", ")));
                }
                if defaults.iter().any(|(d, _, _)| d == read) || generated.iter().any(|(g, _, _)| g == read) {
                    return err(*gl, format!("entries {}: generated `{}` reads `{}`, which takes a default or is generated itself — a template reads a field the entry carries as written", param, f, read));
                }
            }
        }
        let generated = generated.into_iter().map(|(f, t, _)| (f, t)).collect();
        Ok(RequestDecl { param, key, fields, patterns, defaults, generated, description, line })
    }

    fn offers_stmt(&mut self, line: usize) -> Result<OffersDecl, SatzError> {
        let path = match self.next() {
            Some(Tok::Str(parts)) => lit_str(&parts, line, "offers: the pack path")?,
            other => return err(line, format!("offers: expected the pack's path as a quoted string, found {}", other.written())),
        };
        if !path.ends_with(".satz") {
            return err(line, format!("offers \"{}\": the path names a pack, a `.satz` file", path));
        }
        self.expect(Tok::LBrace, "'{' after the offered pack's path")?;
        let body = self.entries()?;
        let mut o = OffersDecl {
            path,
            when: None,
            phase: None,
            block: None,
            by_hand: None,
            requires: Vec::new(),
            excludes: Vec::new(),
            line,
        };
        let paths = |items: Vec<Value>, key: &str, path: &str, l: usize| -> Result<Vec<String>, SatzError> {
            let mut out = Vec::new();
            for it in items {
                match it {
                    Value::Str(parts) => out.push(lit_str(&parts, l, key)?),
                    other => {
                        return err(l, format!("offers \"{}\": {} lists pack paths as strings, found {}", path, key, other.written()))
                    }
                }
            }
            Ok(out)
        };
        for e in body {
            match e {
                Entry::Attr { key: Key::Ident(k), value: Value::Ref(p), .. } if k == "when" => o.when = Some(p),
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l } if k == "phase" => {
                    o.phase = Some(lit_str(&parts, l, "offers: phase")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l } if k == "block" => {
                    let b = lit_str(&parts, l, "offers: block")?;
                    if b.contains('.') {
                        return err(
                            l,
                            format!(
                                "offers \"{}\": block = \"{}\" names a node of the estate, and a pack is used at the top level — \
                                 `block` names the resource type map a bare list of labeled bodies is written inside, \
                                 `google_essential_contacts_contact`",
                                o.path, b
                            ),
                        );
                    }
                    o.block = Some(b);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::Str(parts), line: l } if k == "by_hand" => {
                    o.by_hand = Some(lit_str(&parts, l, "offers: by_hand")?);
                }
                Entry::Attr { key: Key::Ident(k), value: Value::List(items), line: l } if k == "requires" => {
                    o.requires = paths(items, "requires", &o.path, l)?;
                }
                Entry::Attr { key: Key::Ident(k), value: Value::List(items), line: l } if k == "excludes" => {
                    o.excludes = paths(items, "excludes", &o.path, l)?;
                }
                other => {
                    return err(
                        line,
                        format!(
                            "offers \"{}\": unexpected entry {} — the keys are when = PARAM, phase, block, \
                             by_hand and requires / excludes = [\"<pack path>\", …]",
                            o.path, other.written()
                        ),
                    )
                }
            }
        }
        if o.by_hand.is_some() && (o.block.is_some() || o.phase.is_some()) {
            return err(
                line,
                format!("offers \"{}\": a `by_hand` pack has no line satz writes, so it takes no phase and no block", o.path),
            );
        }
        Ok(o)
    }

    fn export_stmt(&mut self, line: usize) -> Result<ExportDecl, SatzError> {
        let name = match self.next() {
            Some(Tok::Str(parts)) => lit_str(&parts, line, "export: the name")?,
            other => return err(line, format!("export: expected a quoted name, found {}", other.written())),
        };
        if !valid_export_name(&name) {
            return err(
                line,
                format!(
                    "export \"{}\": the name is an output name — lowercase letters, digits and `_`, starting with a letter",
                    name
                ),
            );
        }
        self.expect(Tok::Eq, "'=' after the export name")?;
        // `all <type>`: `all` followed by a word on the same line; `all` alone is a param
        // of that name
        let all = match (self.toks.get(self.i), self.toks.get(self.i + 1)) {
            (Some((Tok::Ident(a), l1)), Some((Tok::Ident(t), l2))) if a == "all" && l1 == l2 && !matches!(t.as_str(), "attach" | "description") => {
                Some((t.clone(), *l2))
            }
            _ => None,
        };
        let mut under = None;
        let value = match all {
            Some((t, at)) => {
                self.next();
                self.next();
                let ident = t.len() > "google_".len() && t.starts_with("google_") && t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
                if !ident {
                    return err(line, format!("export \"{}\" = all {}: `all` takes a provider resource type, `all google_…`", name, t));
                }
                // `under <folder or project>`, on the line of the type
                if let Some((Tok::Ident(u), lu)) = self.toks.get(self.i) {
                    if u == "under" && *lu == at {
                        self.next();
                        let target = match self.next() {
                            Some(Tok::Ident(a)) => a,
                            other => return err(line, format!("export \"{}\" = all {} under: expected the folder or project it stands under, `google_folder.<label>`, found {}", name, t, other.written())),
                        };
                        let shape = match target.split_once('.') {
                            Some((ty, label)) => matches!(ty, "google_folder" | "google_project") && !label.is_empty() && !label.contains('.'),
                            None => false,
                        };
                        if !shape {
                            return err(line, format!("export \"{}\" = all {} under {}: `under` names a folder or a project of the estate, `google_folder.<label>` or `google_project.<label>`", name, t, target));
                        }
                        under = Some(target);
                    }
                }
                ExportValue::All(t)
            }
            None => {
                let value = self.value()?;
                if let Value::Obj(_) = value {
                    return err(line, format!("export \"{}\": the value is a string, a number, a bool, a param or a list — an object is no output value here", name));
                }
                ExportValue::Value(value)
            }
        };
        // `attach [ … ]` and `description "…"` follow the value, each once, in either order.
        let mut description = None;
        let mut attach: Option<Vec<String>> = None;
        loop {
            match self.peek() {
                Some(Tok::Ident(d)) if d == "description" => {
                    self.next();
                    if description.is_some() {
                        return err(line, format!("export \"{}\": `description` is given twice", name));
                    }
                    match self.next() {
                        Some(Tok::Str(parts)) => description = Some(lit_str(&parts, line, "export … description")?),
                        other => return err(line, format!("export \"{}\" description: expected a quoted text, found {}", name, other.written())),
                    }
                }
                Some(Tok::Ident(d)) if d == "attach" => {
                    self.next();
                    if attach.is_some() {
                        return err(line, format!("export \"{}\": `attach` is given twice", name));
                    }
                    attach = Some(self.attach_list(&name, line)?);
                }
                _ => break,
            }
        }
        Ok(ExportDecl { name, value, description, attach: attach.unwrap_or_default(), under, line })
    }

    /// `["<resource type>", …]` after `attach`: at least one, each a provider resource type
    /// and named once.
    fn attach_list(&mut self, export: &str, line: usize) -> Result<Vec<String>, SatzError> {
        if self.next() != Some(Tok::LBrack) {
            return err(line, format!("export \"{}\" attach: expected a list of resource types, `attach [\"google_…\"]`", export));
        }
        let mut types: Vec<String> = Vec::new();
        loop {
            match self.next() {
                Some(Tok::RBrack) => break,
                Some(Tok::Comma) => {}
                Some(Tok::Str(parts)) => {
                    let t = lit_str(&parts, line, "export … attach")?;
                    let ident = t.len() > "google_".len() && t.starts_with("google_") && t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
                    if !ident {
                        return err(line, format!("export \"{}\" attach: \"{}\" is no provider resource type — `google_…`", export, t));
                    }
                    if types.contains(&t) {
                        return err(line, format!("export \"{}\" attach: \"{}\" is named twice", export, t));
                    }
                    types.push(t);
                }
                other => return err(line, format!("export \"{}\" attach: expected a quoted resource type, found {}", export, other.written())),
            }
        }
        if types.is_empty() {
            return err(line, format!("export \"{}\" attach []: names no resource type — leave `attach` out for an export a project only reads", export));
        }
        Ok(types)
    }

    /// `interface "<name>" [common] { … }`, after `interface`. Inside a top-level `each`
    /// (`each` is `(list, key, line of each)`) the name reads the entry, `"{each.<field>}"`,
    /// and is judged once the transpile has expanded it.
    fn interface_stmt(&mut self, line: usize, each: Option<(&str, &str, usize)>) -> Result<InterfaceDecl, SatzError> {
        let parts = match self.next() {
            Some(Tok::Str(parts)) => parts,
            other => return err(line, format!("interface: expected a quoted name, found {}", other.written())),
        };
        let (name, each) = match each {
            None => (lit_str(&parts, line, "interface: the name")?, None),
            Some((list, key, each_line)) => {
                if let Some(StrPart::Param(p)) = parts.iter().find(|p| matches!(p, StrPart::Param(n) if !n.starts_with("each."))) {
                    return err(line, format!("interface \"…{{{}}}…\" inside `each {} by {}`: the name reads the entry alone, `{{each.<field>}}` — a param is no part of it", p, list, key));
                }
                if !parts.iter().any(|p| matches!(p, StrPart::Param(_))) {
                    return err(
                        line,
                        format!("interface inside `each {} by {}`: the name is one per entry, so it reads the entry — `interface \"{{each.{}}}\"`", list, key, key),
                    );
                }
                let text: String = parts.iter().map(|p| match p { StrPart::Lit(l) => l.clone(), StrPart::Param(n) => format!("{{{}}}", n) }).collect();
                (text, Some(EachInterface { list: list.to_string(), key: key.to_string(), name: parts, line: each_line }))
            }
        };
        if each.is_none() && !valid_interface_name(&name) {
            return err(
                line,
                format!(
                    "interface \"{}\": the name is the folder interfaces/outgoing/<name>/ — lowercase letters, digits and `-`, starting with a letter",
                    name
                ),
            );
        }
        if name == CORE_INTERFACE {
            return err(
                line,
                format!("interface \"{}\": the name is reserved — the exports outside every `interface` block are the core ones", name),
            );
        }
        if name == COMMON_LIBRARY {
            return err(
                line,
                format!("interface \"{}\": the name is reserved — interfaces/outgoing/{}/ holds the common interfaces alone", name, COMMON_LIBRARY),
            );
        }
        let common = matches!(self.peek(), Some(Tok::Ident(c)) if c == "common");
        if common {
            self.next();
        }
        self.expect(Tok::LBrace, "'{' after the interface name")?;
        let mut exports: Vec<ExportDecl> = Vec::new();
        let mut uses: Vec<InterfaceUse> = Vec::new();
        loop {
            let at = self.line();
            match self.next() {
                Some(Tok::RBrace) => break,
                Some(Tok::Ident(id)) if id == "use" => {
                    let u = self.interface_use(&name, at)?;
                    for n in &u.names {
                        if let Some(first) = uses.iter().find(|x| x.names.contains(n)) {
                            return err(
                                u.line,
                                format!(
                                    "interface \"{}\": `use interface \"{}\"` is written twice (line {} and line {})",
                                    name, n, first.line, u.line
                                ),
                            );
                        }
                    }
                    uses.push(u);
                }
                Some(Tok::Ident(id)) if id == "export" => {
                    let x = self.export_stmt(at)?;
                    if let Some(first) = exports.iter().find(|e| e.name == x.name) {
                        return err(
                            x.line,
                            format!(
                                "interface \"{}\": export \"{}\" is declared twice (line {} and line {})",
                                name, x.name, first.line, x.line
                            ),
                        );
                    }
                    exports.push(x);
                }
                other => {
                    return err(
                        at,
                        format!("interface \"{}\": holds `export` statements and `use interface` lines only, found {}", name, other.written()),
                    )
                }
            }
        }
        Ok(InterfaceDecl { name, common, exports, uses, each, line })
    }

    /// `use interface "<name>" [when <param>]` or `use interface ["<a>", …] [when <param>]`,
    /// after the `use`.
    fn interface_use(&mut self, within: &str, line: usize) -> Result<InterfaceUse, SatzError> {
        match self.next() {
            Some(Tok::Ident(k)) if k == "interface" => {}
            other => {
                return err(
                    line,
                    format!(
                        "interface \"{}\": a `use` here brings in another interface — `use interface \"<name>\"`; a pack is used at the top level of a file, found {}",
                        within, other.written()
                    ),
                )
            }
        }
        let name_of = |parts: &[StrPart]| -> Result<String, SatzError> {
            let n = lit_str(parts, line, "use interface: the name")?;
            if !valid_interface_name(&n) {
                return err(line, format!("use interface \"{}\": an interface name is lowercase letters, digits and `-`, starting with a letter", n));
            }
            if n == CORE_INTERFACE {
                return err(line, "use interface \"core\": every interface carries the core exports already — the line brings in nothing");
            }
            if n == within {
                return err(line, format!("interface \"{}\": uses itself", within));
            }
            Ok(n)
        };
        let mut names = Vec::new();
        match self.next() {
            Some(Tok::Str(parts)) => names.push(name_of(&parts)?),
            Some(Tok::LBrack) => loop {
                match self.next() {
                    Some(Tok::RBrack) => break,
                    Some(Tok::Comma) => {}
                    Some(Tok::Str(parts)) => {
                        let n = name_of(&parts)?;
                        if names.contains(&n) {
                            return err(line, format!("use interface: \"{}\" is named twice", n));
                        }
                        names.push(n);
                    }
                    other => return err(line, format!("use interface [ … ]: expected a quoted interface name, found {}", other.written())),
                }
            },
            other => return err(line, format!("use interface: expected a quoted interface name or a list of them, found {}", other.written())),
        }
        if names.is_empty() {
            return err(line, "use interface []: names no interface");
        }
        let when = match self.peek() {
            Some(Tok::Ident(w)) if w == "when" => {
                self.next();
                match self.next() {
                    Some(Tok::Ident(p)) => Some(p),
                    other => return err(line, format!("use interface … when: expected param name, found {}", other.written())),
                }
            }
            _ => None,
        };
        Ok(InterfaceUse { names, when, line })
    }

    fn use_stmt(&mut self, line: usize) -> Result<Entry, SatzError> {
        let path = match self.next() {
            Some(Tok::Str(parts)) => match parts.as_slice() {
                [StrPart::Lit(p)] => p.clone(),
                _ => return err(line, "use: path must be a plain string (no interpolation)"),
            },
            other => return err(line, format!("use: expected a path string, found {}", other.written())),
        };
        let mut as_key = None;
        let mut named = None;
        let mut when = None;
        loop {
            match self.peek() {
                Some(Tok::Ident(id)) if id == "named" => {
                    self.next();
                    if named.is_some() {
                        return err(line, "use ... named: given twice");
                    }
                    match self.next() {
                        Some(Tok::Ident(n)) => named = Some(n),
                        other => return err(line, format!("use ... named: expected the name of the use, found {}", other.written())),
                    }
                }
                Some(Tok::Ident(id)) if id == "as" => {
                    self.next();
                    if as_key.is_some() {
                        return err(line, "use ... as: given twice");
                    }
                    match self.next() {
                        Some(Tok::Ident(k)) => as_key = Some(k),
                        other => return err(line, format!("use ... as: expected identifier, found {}", other.written())),
                    }
                }
                Some(Tok::Ident(id)) if id == "when" => {
                    self.next();
                    if when.is_some() {
                        return err(line, "use ... when: given twice");
                    }
                    match self.next() {
                        Some(Tok::Ident(p)) => when = Some(p),
                        other => return err(line, format!("use ... when: expected param name, found {}", other.written())),
                    }
                }
                _ => break,
            }
        }
        if let (Some(n), Some(k)) = (&named, &as_key) {
            return err(line, format!("use \"{}\" as {} named {}: a named use is a pack used under a name at the top level of the estate file, and `as` makes the file the content of a resource type map — write one of the two", path, k, n));
        }
        if let Some(n) = &named {
            check_use_name(n, line)?;
        }
        Ok(Entry::Use { path, as_key, named, when, line })
    }
}

/// The separator between a named use's name and what it prefixes: `web__vm`,
/// `web__vm_zone`.
pub const NAMED_SEP: &str = "__";

/// A named use's name: a lowercase letter, then lowercase letters, digits and `_`, and no
/// `__`, which separates the name from the label it prefixes.
fn check_use_name(n: &str, line: usize) -> Result<(), SatzError> {
    let mut chars = n.chars();
    let shaped = chars.next().is_some_and(|c| c.is_ascii_lowercase()) && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !shaped {
        return err(line, format!("use … named {}: a use's name is a lowercase letter, then lowercase letters, digits and `_` — it becomes part of every address and variable the use writes", n));
    }
    if n.contains(NAMED_SEP) || n.ends_with('_') {
        return err(line, format!("use … named {}: `__` separates a use's name from the label it prefixes (`{}__<label>`), so the name holds no `__` and does not end in `_`", n, n));
    }
    Ok(())
}

/// The named use a dotted param binding names, and the param: `web.vm_zone` is
/// `("web", "vm_zone")`. `None` for a name with no dot.
pub fn named_binding(name: &str) -> Option<(&str, &str)> {
    name.split_once('.')
}

/// The named uses at the top level of a file, in file order: `(name, path, line)`.
pub fn named_uses(file: &File) -> Vec<(&str, &str, usize)> {
    file.items
        .iter()
        .filter_map(|e| match e {
            Entry::Use { named: Some(n), path, line, .. } => Some((n.as_str(), path.as_str(), *line)),
            _ => None,
        })
        .collect()
}

/// The text of a key for the duplicate check: an identifier as is, a string
/// key by its literal parts with `{…}` for an interpolation.
fn key_text(k: &Key) -> String {
    match k {
        Key::Ident(s) => s.clone(),
        Key::Str(parts) => parts
            .iter()
            .map(|p| match p {
                StrPart::Lit(s) => s.clone(),
                StrPart::Param(r) => format!("{{{}}}", r),
            })
            .collect(),
    }
}

/// Record a body entry's key; a repeat of a non-resource key is an error.
fn note_key(seen: &mut Vec<(String, Option<String>, usize)>, key: &Key, name: Option<&Key>, line: usize) -> Result<(), SatzError> {
    let k = key_text(key);
    if k.starts_with("google_") {
        return Ok(());
    }
    let n = name.map(key_text);
    if let Some((_, _, first)) = seen.iter().find(|(sk, sn, _)| *sk == k && *sn == n) {
        let what = match &n {
            Some(n) => format!("`{} {}`", k, n),
            None => format!("`{}`", k),
        };
        return err(line, format!("{} is given twice in this block (first at line {}) — a repeated key would silently last-win; write a list (`{} = [ … ]`) or remove one", what, first, k));
    }
    seen.push((k, n, line));
    Ok(())
}

/// Satz text as the language reads it: a CRLF line ending is a line ending. A file
/// checked out on Windows transpiles to exactly what its LF twin does — without this, a
/// `\r` survived inside `"""` strings and `hcl { }` bodies and moved the emission.
pub fn lf(src: &str) -> std::borrow::Cow<'_, str> {
    if src.contains('\r') {
        std::borrow::Cow::Owned(src.replace("\r\n", "\n"))
    } else {
        std::borrow::Cow::Borrowed(src)
    }
}

/// A statement the block parser meets inside `{ … }` in a shape it cannot read as an
/// entry — `hcl { … }`, which the lexer passes on whole, and `suppress <type> "…"` or
/// `claim "…" "…" "…"`, whose third word is no `{`. The shapes it CAN read as an entry
/// (`params { … }`, `question x { … }`) are refused by the walk, which knows the position.
fn statement_in_a_block(keyword: &str) -> String {
    format!("`{}` is a Satz statement: it is written at the top level of a file, never inside a block — move it out", keyword)
}

/// Every keyword that opens a top-level statement in Satz, sorted.
///
/// The tree-sitter grammar mirrors the parser by hand, and a keyword it has no rule for
/// parses as a resource block rather than an error — a green parse is no proof that the
/// tree means what satz means. `scripts/check-grammar.sh` reads this list and fails by
/// name on a keyword the grammar's `node-types.json` does not declare, so a new statement
/// cannot reach a release ungrammared.
///
/// It is derived, not remembered: `statement_keywords_are_the_parser_s_own_dispatch`
/// below reads the dispatch in `parse` out of this file's source and fails when the two
/// differ.
pub const STATEMENT_KEYWORDS: &[&str] =
    &["action", "claim", "entries", "estate", "export", "hcl", "inputs", "interface", "locals", "notice", "offers", "pack", "params", "private", "question", "suppress", "use"];

/// Whether the bare `word`, written as a key, is read as that key — at the top level of a
/// file or inside a block, opening a `{ … }` block or carrying a value. `use = "batch"`
/// inside a body is a `use` statement and `hcl { … }` is raw HCL anywhere; the same words
/// in quotes are keys. The printer asks before it writes a key bare.
///
/// Only a statement keyword can be read as anything else, and for those the answer is the
/// parser's own: the word is parsed where it would stand.
pub fn bare_word_is_a_key(word: &str, top_level: bool, block: bool) -> bool {
    if !STATEMENT_KEYWORDS.contains(&word) {
        return true;
    }
    let entry = if block { format!("{} {{\n}}\n", word) } else { format!("{} = 1\n", word) };
    let src = if top_level { entry } else { format!("probe {{\n{}}}\n", entry) };
    let Ok(file) = parse(&src) else { return false };
    let items = match (top_level, file.items.as_slice()) {
        (true, items) => items,
        (false, [Entry::Map { body, .. }]) => body.as_slice(),
        (false, _) => return false,
    };
    matches!(items, [Entry::Attr { key: Key::Ident(k), .. } | Entry::Map { key: Key::Ident(k), name: None, .. }] if k == word)
}

/// The description written above a token, by the token's index among the significant ones.
type Descriptions = std::collections::HashMap<usize, String>;

/// The significant tokens of a file as the parser reads them, and for each token that
/// has one, the description written above it: the line comments (`//` or `#`) that stand
/// each on a line of its own and end on the line before the token, markers stripped and
/// joined with a space.
///
/// It is read from the token stream, never from line numbers: a comment belongs to the
/// token that follows it after one line end, whatever else shares that token's line. The
/// formatter keeps every line end the author wrote and adds one only before a token that
/// follows `{` or `[` on the same line — a token no comment can precede that way — so a
/// description is the same before and after `satz fmt`.
fn significant_with_descriptions(src: &str) -> Result<(Vec<(Tok, usize)>, Descriptions), SatzError> {
    let all = lex_spanned(src, true)?;
    let mut toks = Vec::new();
    let mut descriptions = std::collections::HashMap::new();
    for (k, t) in all.iter().enumerate() {
        if matches!(t.tok, Tok::Comment(_) | Tok::Newline) {
            continue;
        }
        let mut texts = Vec::new();
        let mut at = k;
        // … <line end or start of file> <line comment> <line end> <this token>
        while at >= 2 && all[at - 1].tok == Tok::Newline {
            let Tok::Comment(c) = &all[at - 2].tok else { break };
            let Some(text) = c.strip_prefix("//").or_else(|| c.strip_prefix('#')) else { break };
            if at >= 3 && all[at - 3].tok != Tok::Newline {
                break; // a comment that ends another entry's line describes that entry
            }
            texts.push(text.trim().to_string());
            at -= 2;
        }
        if !texts.is_empty() {
            texts.reverse();
            descriptions.insert(toks.len(), texts.join(" "));
        }
        toks.push((t.tok.clone(), t.line));
    }
    Ok((toks, descriptions))
}

pub fn parse(src: &str) -> Result<File, SatzError> {
    let src = lf(src);
    let (toks, descriptions) = significant_with_descriptions(&src)?;
    let mut p = P { toks, i: 0, depth: 0 };
    let mut file = File::default();
    loop {
        let line = p.line();
        // ---- statement dispatch: one arm per STATEMENT_KEYWORDS entry ----------------
        match p.peek() {
            None => break,
            Some(Tok::Ident(id)) if id == "estate" || id == "pack" => {
                let is_pack = id == "pack";
                let keyword = if is_pack { "pack" } else { "estate" };
                p.next();
                match p.next() {
                    Some(Tok::Ident(name)) => {
                        if let Some(first) = &file.estate {
                            return err(line, format!("a second `{}` header ({}) — the file is already `{}`", keyword, name, first));
                        }
                        file.estate = Some(name);
                        file.is_pack = is_pack;
                    }
                    other => return err(line, format!("estate: expected a name, found {}", other.written())),
                }
                if matches!(p.peek(), Some(Tok::Ident(m)) if m == "version") {
                    p.next();
                    match p.next() {
                        Some(Tok::Str(parts)) => match parts.as_slice() {
                            [StrPart::Lit(v)] => file.version = Some(v.clone()),
                            _ => return err(line, "version: plain string required"),
                        },
                        other => return err(line, format!("version: expected string, found {}", other.written())),
                    }
                }
                // `multiple`: the pack may be used several times, each a named use
                if matches!(p.peek(), Some(Tok::Ident(m)) if m == "multiple") && p.line() == line {
                    p.next();
                    if !is_pack {
                        return err(line, "estate header: `multiple` is a word of a pack's header — it says the pack may be used several times, each a named use; delete it");
                    }
                    file.multiple = true;
                }
                // The header is a name, a version and `multiple`. A word after it on the
                // same line would otherwise open the next block under a key nobody wrote.
                if let Some(Tok::Ident(m)) = p.peek() {
                    if p.line() == line {
                        return err(
                            line,
                            format!("{} header: `{}` is not a header word — the header is `{} <name> [version \"…\"]{}`; delete `{}`", keyword, m, keyword, if is_pack { " [multiple]" } else { "" }, m),
                        );
                    }
                }
            }
            Some(Tok::Ident(id)) if id == "params" => {
                p.next();
                p.expect(Tok::LBrace, "'{' after params")?;
                loop {
                    let line = p.line();
                    match p.peek() {
                        Some(Tok::RBrace) => {
                            p.next();
                            break;
                        }
                        Some(Tok::Ident(_)) => {
                            let name = match p.next().unwrap() {
                                Tok::Ident(n) => n,
                                _ => unreachable!(),
                            };
                            p.expect(Tok::Eq, "'=' in param")?;
                            if name == NONE {
                                return err(line, "params: a param named `none` — `none` is the keyword of a param with no value; rename it");
                            }
                            let v = match p.value()? {
                                Value::Ref(r) if r == NONE => Value::None,
                                v => v,
                            };
                            if let Some((_, _, first)) = file.params.iter().find(|(n, _, _)| n == &name) {
                                return err(
                                    line,
                                    format!(
                                        "params: `{}` is declared twice — line {} and line {}; the second binding would be ignored, so delete the one that is not meant",
                                        name, first, line
                                    ),
                                );
                            }
                            if let Some(i) = file.inputs.iter().find(|i| i.name == name) {
                                return err(line, format!("params: `{}` is also an input (line {}) — a name is one or the other; delete the one that is not meant", name, i.line));
                            }
                            file.params.push((name, v, line));
                        }
                        other => return err(line, format!("params: expected name or '}}', found {}", other.written())),
                    }
                }
            }
            Some(Tok::Ident(id)) if id == "inputs" => {
                p.next();
                p.expect(Tok::LBrace, "'{' after inputs")?;
                loop {
                    let line = p.line();
                    match p.peek() {
                        Some(Tok::RBrace) => {
                            p.next();
                            break;
                        }
                        Some(Tok::Ident(_)) => {
                            let description = descriptions.get(&p.i).cloned();
                            let name = match p.next().unwrap() {
                                Tok::Ident(n) => n,
                                _ => unreachable!(),
                            };
                            p.expect(Tok::Eq, "'=' in input")?;
                            if name == NONE {
                                return err(line, "inputs: an input named `none` — `none` is the keyword of a param with no value; rename it");
                            }
                            let v = p.value()?;
                            if v == Value::Ref(NONE.to_string()) {
                                return err(line, format!("inputs: `{}` = none — an input carries its example value, which the template transpiles with; write one", name));
                            }
                            let scalar = |v: &Value| matches!(v, Value::Str(_) | Value::Num(_) | Value::Bool(_) | Value::Ref(_));
                            let shape = match &v {
                                v if scalar(v) => None,
                                Value::List(items) if items.iter().all(scalar) => None,
                                Value::List(_) => Some("a list of lists or objects"),
                                Value::Obj(_) => Some("an object"),
                                _ => None,
                            };
                            if let Some(shape) = shape {
                                return err(line, format!("inputs: `{}` is {} — an input is a string, a number, a bool or a list of them, what a variable holds; bind an object as a param", name, shape));
                            }
                            if let Some(first) = file.inputs.iter().find(|i| i.name == name) {
                                return err(line, format!("inputs: `{}` is declared twice — line {} and line {}; delete the one that is not meant", name, first.line, line));
                            }
                            if let Some((_, _, first)) = file.params.iter().find(|(n, _, _)| n == &name) {
                                return err(line, format!("inputs: `{}` is also a param (line {}) — a name is one or the other; delete the one that is not meant", name, first));
                            }
                            file.inputs.push(InputDecl { name, value: v, line, description });
                        }
                        other => return err(line, format!("inputs: expected name or '}}', found {}", other.written())),
                    }
                }
            }
            Some(Tok::Ident(id)) if id == "locals" => {
                p.next();
                p.expect(Tok::LBrace, "'{' after locals")?;
                loop {
                    let line = p.line();
                    match p.peek() {
                        Some(Tok::RBrace) => {
                            p.next();
                            break;
                        }
                        Some(Tok::Ident(_)) => {
                            let name = match p.next().unwrap() {
                                Tok::Ident(n) => n,
                                _ => unreachable!(),
                            };
                            p.expect(Tok::Eq, "'=' in local value")?;
                            if name == NONE {
                                return err(line, "locals: a local value named `none` — `none` is the keyword of a param with no value; rename it");
                            }
                            let v = p.value()?;
                            if v == Value::Ref(NONE.to_string()) {
                                return err(line, format!("locals: `{}` = none — nothing binds a local value, so it would never have one; write the value, or make `{}` a param", name, name));
                            }
                            if let Some((_, _, first)) = file.locals.iter().find(|(n, _, _)| n == &name) {
                                return err(line, format!("locals: `{}` is declared twice — line {} and line {}; delete the one that is not meant", name, first, line));
                            }
                            file.locals.push((name, v, line));
                        }
                        other => return err(line, format!("locals: expected name or '}}', found {}", other.written())),
                    }
                }
            }
            Some(Tok::Ident(id)) if id == "use" => {
                p.next();
                let u = p.use_stmt(line)?;
                file.items.push(u);
            }
            Some(Tok::Hcl(..)) => {
                let (body, trust) = match p.next().unwrap() {
                    Tok::Hcl(b, t) => (b, t),
                    _ => unreachable!(),
                };
                file.hcl_blocks.push(HclBlock { body, trust, line });
            }
            Some(Tok::Ident(id)) if id == "claim" => {
                p.next();
                file.claims.push(p.claim_stmt(line)?);
            }
            // Before the generic `IDENT IDENT "{"` arm below, which would other-
            // wise swallow `question foo { … }` as a resource map and fail later
            // in the walk with an error about a type nobody wrote.
            Some(Tok::Ident(id)) if id == "question" => {
                p.next();
                let q = p.question_stmt(line)?;
                if let Some(first) = file.questions.iter().find(|x| x.subject == q.subject) {
                    return err(q.line, format!(
                        "question {}: declared twice in this file (line {} and line {})",
                        q.subject, first.line, q.line));
                }
                file.questions.push(q);
            }
            Some(Tok::Ident(id)) if id == "action" => {
                p.next();
                let a = p.action_stmt(line)?;
                if let Some(first) = file.actions.iter().find(|x| x.name == a.name) {
                    return err(
                        a.line,
                        format!(
                            "action \"{}\": declared twice in this file (line {} and line {})",
                            a.name, first.line, a.line
                        ),
                    );
                }
                file.actions.push(a);
            }
            // Before the generic arm, which would read `notice p { … }` as a resource
            // map named `notice`.
            Some(Tok::Ident(id)) if id == "notice" => {
                p.next();
                let n = p.notice_stmt(line)?;
                if let Some(first) = file.notices.iter().find(|x| x.param == n.param) {
                    return err(
                        n.line,
                        format!("notice {}: declared twice in this file (line {} and line {})", n.param, first.line, n.line),
                    );
                }
                file.notices.push(n);
            }
            // Before the generic arm, which would read `offers "p" { … }` as a
            // resource map named `offers`.
            Some(Tok::Ident(id)) if id == "offers" => {
                p.next();
                let o = p.offers_stmt(line)?;
                file.offers.push(o);
            }
            // Before the generic arm, which would read `export "x"` as a resource map named
            // `export` and then fail on the `=`.
            Some(Tok::Ident(id)) if id == "export" => {
                p.next();
                let x = p.export_stmt(line)?;
                if let Some(first) = file.exports.iter().find(|e| e.name == x.name) {
                    return err(
                        x.line,
                        format!("export \"{}\": declared twice in this file (line {} and line {})", x.name, first.line, x.line),
                    );
                }
                file.exports.push(x);
            }
            // Before the generic arm, which would read `interface "x" { … }` as a resource
            // map named `interface` and its exports as entries.
            Some(Tok::Ident(id)) if id == "interface" => {
                p.next();
                // `interface "<name>"` with nothing after the name is the header of a
                // generated interface file; `{` or `common {` after it opens a block
                let header = matches!(p.toks.get(p.i), Some((Tok::Str(_), _)))
                    && !matches!(p.toks.get(p.i + 1), Some((Tok::LBrace, _)))
                    && !matches!(p.toks.get(p.i + 1), Some((Tok::Ident(c), _)) if c == "common");
                if header {
                    let name = match p.next() {
                        Some(Tok::Str(parts)) => lit_str(&parts, line, "interface: the name")?,
                        _ => unreachable!(),
                    };
                    if !valid_interface_name(&name) {
                        return err(line, format!("interface \"{}\": an interface name is lowercase letters, digits and `-`, starting with a letter", name));
                    }
                    if let Some(first) = &file.interface_file {
                        return err(line, format!("a second `interface` header (\"{}\") — the file is already interface \"{}\"", name, first.name));
                    }
                    if p.line() == line && p.peek().is_some() {
                        return err(line, format!("interface header: the header is `interface \"<name>\"` alone on its line, found {} after it", p.peek().written()));
                    }
                    file.interface_file = Some(InterfaceFile { name, line, ..InterfaceFile::default() });
                    continue;
                }
                let i = p.interface_stmt(line, None)?;
                if let Some(first) = file.interfaces.iter().find(|x| x.name == i.name) {
                    return err(
                        i.line,
                        format!(
                            "interface \"{}\": declared twice in this file (line {} and line {}) — write its exports in one block",
                            i.name, first.line, i.line
                        ),
                    );
                }
                file.interfaces.push(i);
            }
            // `private <type>.<label>`: a word with a dot follows, on the same line — a
            // top-level map named `private` is followed by `{`
            Some(Tok::Ident(id)) if id == "private" && matches!(p.toks.get(p.i + 1), Some((Tok::Ident(a), l)) if a.contains('.') && *l == line) => {
                p.next();
                let address = match p.next() {
                    Some(Tok::Ident(a)) => a,
                    other => return err(line, format!("private: expected `<resource type>.<label>`, found {}", other.written())),
                };
                let shape = match address.split_once('.') {
                    Some((ty, label)) => ty.starts_with("google_") && !label.is_empty() && !label.contains('.'),
                    None => false,
                };
                if !shape {
                    return err(line, format!("private {}: the statement names one resource of the estate, `google_<type>.<label>`", address));
                }
                if let Some(first) = file.privates.iter().find(|x| x.address == address) {
                    return err(line, format!("private {}: written twice (line {} and line {})", address, first.line, line));
                }
                file.privates.push(PrivateDecl { address, line });
            }
            Some(Tok::Ident(id)) if id == "entries" => {
                p.next();
                let r = p.request_stmt(line)?;
                if let Some(first) = file.requests.iter().find(|x| x.param == r.param) {
                    return err(line, format!("entries {}: declared twice in this file (line {} and line {})", r.param, first.line, line));
                }
                file.requests.push(r);
            }
            Some(Tok::Ident(id)) if id == "suppress" => {
                p.next();
                let tf_type = match p.next() {
                    Some(Tok::Ident(t)) => t,
                    other => return err(line, format!("suppress: expected a resource type, found {}", other.written())),
                };
                let label = match p.next() {
                    Some(Tok::Str(parts)) => parts,
                    other => return err(line, format!("suppress: expected a quoted name, found {}", other.written())),
                };
                let role = match p.peek() {
                    Some(Tok::Ident(r)) if r == "role" => {
                        p.next();
                        match p.next() {
                            Some(Tok::Str(parts)) => Some(parts),
                            other => return err(line, format!("suppress … role: expected a quoted role, found {}", other.written())),
                        }
                    }
                    _ => None,
                };
                file.suppressions.push(Suppression { tf_type, label, role, line });
            }
            // Top-level items: identifier-keyed blocks, and — for fragment packs whose
            // top level is an entry map (CIS constraints, alias-named groups, IAM
            // member grants) — string/interpolated keys with a block or `= value`.
            Some(Tok::Ident(_)) | Some(Tok::Str(_)) => {
                let key = match p.next().unwrap() {
                    Tok::Ident(id) => Key::Ident(id),
                    Tok::Str(parts) => Key::Str(parts),
                    _ => unreachable!(),
                };
                match p.peek() {
                    Some(Tok::LBrace) => {
                        p.next();
                        let body = p.entries()?;
                        file.items.push(Entry::Map { key, name: None, body, line });
                    }
                    Some(Tok::Eq) => {
                        p.next();
                        let value = p.value()?;
                        file.items.push(Entry::Attr { key, value, line });
                    }
                    Some(Tok::Ident(_)) | Some(Tok::Str(_)) => {
                        let name = match p.next().unwrap() {
                            Tok::Ident(id) => Key::Ident(id),
                            Tok::Str(s) => Key::Str(s),
                            _ => unreachable!(),
                        };
                        // `each <list> by <field> { interface "{each.<field>}" { … } }`: one
                        // interface per entry. A resource's `each` stands inside its type map.
                        if let (Key::Ident(k), Key::Ident(list), Some(Tok::Ident(b))) = (&key, &name, p.peek()) {
                            if k == "each" && b == "by" {
                                let list = list.clone();
                                p.next();
                                let field = match p.next() {
                                    Some(Tok::Ident(f)) if !f.contains('.') => f,
                                    other => return err(line, format!("each {} by: expected the field of each entry that names its interface, found {}", list, other.written())),
                                };
                                p.expect(Tok::LBrace, "'{' after `each <list> by <field>`")?;
                                let mut written = 0;
                                loop {
                                    let at = p.line();
                                    match p.next() {
                                        Some(Tok::RBrace) => break,
                                        Some(Tok::Ident(id)) if id == "interface" => {
                                            let i = p.interface_stmt(at, Some((&list, &field, line)))?;
                                            // The same written name under two `each` over DIFFERENT lists is two
                                            // sets of interfaces, one per list — a pack publishes `"{each.name}"`
                                            // for the entries of each of its lists. Two entries that come to one
                                            // name are refused where the names are known, after the expansion.
                                            let same_list = |x: &&InterfaceDecl| x.each.as_ref().is_none_or(|e| e.list == list);
                                            if let Some(first) = file.interfaces.iter().filter(same_list).find(|x| x.name == i.name) {
                                                return err(i.line, format!("interface \"{}\": declared twice in this file (line {} and line {})", i.name, first.line, i.line));
                                            }
                                            file.interfaces.push(i);
                                            written += 1;
                                        }
                                        other => {
                                            return err(
                                                at,
                                                format!(
                                                    "`each {} by {}` at the top level of a file holds `interface` blocks, one per entry — found {}; a resource's `each` stands inside its type map, `google_x {{ each … }}`",
                                                    list, field, other.written()
                                                ),
                                            )
                                        }
                                    }
                                }
                                if written == 0 {
                                    return err(line, format!("`each {} by {} {{ }}` writes nothing — it holds the `interface` blocks written once per entry", list, field));
                                }
                                continue;
                            }
                        }
                        p.expect(Tok::LBrace, "'{' after block name")?;
                        let body = p.entries()?;
                        file.items.push(Entry::Map { key, name: Some(name), body, line });
                    }
                    other => return err(line, format!("top-level: expected '{{', '=' or name after key, found {}", other.written())),
                }
            }
            Some(other) => return err(line, format!("unexpected {} at top level", other.written())),
        }
        // ---- end of the statement dispatch ------------------------------------------
    }

    if file.interface_file.is_some() {
        return interface_file_of(file);
    }

    check_named_uses(&file)?;

    // A question must live in the file that declares its param. Questions are
    // absorbed AFTER the `use … when` guard, so a question gating a pack would be
    // invisible until the answer was already yes — the chicken-and-egg is made
    // unrepresentable here rather than documented. (The repo already avoided it by
    // accident: `cis_require_shielded_vm` is declared in the CIS pack, not in the
    // extension it gates.)
    // What the library offers is the map's to say: an estate or another pack that
    // offered packs would be a second menu nobody reads.
    if let Some(o) = file.offers.first() {
        if !(file.is_pack && file.estate.as_deref() == Some(MAP_PACK)) {
            return err(
                o.line,
                format!(
                    "offers \"{}\": an `offers` entry belongs in the map (`pack {}`, presets/estate-map.satz) — \
                     it says what the library offers every estate",
                    o.path, MAP_PACK
                ),
            );
        }
    }

    check_locals(&file)?;
    let declared: std::collections::BTreeSet<&str> =
        file.params.iter().map(|(n, _, _)| n.as_str()).collect();
    let inputs: std::collections::BTreeSet<&str> = file.inputs.iter().map(|i| i.name.as_str()).collect();
    for q in &file.questions {
        // an input is bound by whoever instantiates the template; nobody is asked
        let asked = std::iter::once(q.subject.as_str()).chain(q.options.iter().map(|o| o.param.as_str()));
        for p in asked {
            if inputs.contains(p) {
                return err(q.line, format!("question {}: `{}` is an input — the reader binds it, nobody is asked; make `{}` a param", q.subject, p, p));
            }
        }
        if q.oneof {
            for o in &q.options {
                if !declared.contains(o.param.as_str()) {
                    return err(o.line, format!(
                        "question oneof {}: option {} names no param declared in this file — a \
                         question travels with the param it answers",
                        q.subject, o.param));
                }
            }
        } else if !declared.contains(q.subject.as_str()) {
            return err(q.line, format!(
                "question {}: no param of that name is declared in this file — a question travels \
                 with the param it answers, because a question that gates a pack cannot live in the \
                 gated pack",
                q.subject));
        }
        if let Some(w) = &q.ask_when {
            if !declared.contains(w.as_str()) {
                return err(q.line, format!(
                    "question {}: ask_when names {}, which this file does not declare",
                    q.subject, w));
            }
        }
    }
    // A notice is shown when its pack is switched on, so it lives in a pack; the estate
    // acknowledges it by binding the pack's param, which the pack declares `false`, so an
    // estate that never looked has it open. A question on the same param would make an
    // acknowledgement a customer decision, which it is not.
    for n in &file.notices {
        if !file.is_pack {
            return err(n.line, format!("notice {}: a notice belongs in a pack — it is shown when the pack is switched on", n.param));
        }
        match file.params.iter().find(|(name, _, _)| name == &n.param) {
            Some((_, Value::Bool(false), _)) => {}
            Some((_, _, l)) => {
                return err(
                    *l,
                    format!("notice {}: the param is declared `false` — the estate acknowledges the notice by binding it true", n.param),
                )
            }
            None => {
                return err(
                    n.line,
                    format!("notice {}: no param of that name is declared in this file — declare `{} = false` in its params", n.param, n.param),
                )
            }
        }
        if file.questions.iter().any(|q| q.subject == n.param || q.options.iter().any(|o| o.param == n.param)) {
            return err(n.line, format!("notice {}: a question asks this param — an acknowledgement is no customer decision", n.param));
        }
    }
    // `contributes_<target>` adds entries to a list param another file declares, so it
    // is no param of its own: it belongs in a pack, its value is a list, the file that
    // declares the target writes its entries into that default instead, and no question
    // asks it — what a customer answers is the target, not a pack's contribution to it.
    for (name, v, line) in &file.params {
        if !name.starts_with(CONTRIBUTES_PREFIX) {
            continue;
        }
        let Some(target) = contribution_target(name) else {
            return err(*line, format!("`{}` names no param — a contribution is written `{}<param>`", name, CONTRIBUTES_PREFIX));
        };
        if !file.is_pack {
            return err(*line, format!("{}: a contribution belongs in a pack — an estate binds `{}` itself", name, target));
        }
        if !matches!(v, Value::List(_)) {
            return err(*line, format!("{}: a contribution is a list of the entries added to `{}`", name, target));
        }
        if declared.contains(target) {
            return err(*line, format!("{}: this file declares `{}` itself — its entries belong in that default", name, target));
        }
        if file.questions.iter().any(|q| q.subject == *name || q.options.iter().any(|o| o.param == *name)) {
            return err(*line, format!("{}: a question asks this — what a customer answers is `{}`, not a pack's contribution to it", name, target));
        }
    }
    Ok(file)
}

/// Every name a value reads — bare references and interpolations, inside lists and
/// objects, keys included — in the order written.
pub(crate) fn value_reads(v: &Value, out: &mut Vec<String>) {
    let key = |k: &Key, out: &mut Vec<String>| {
        if let Key::Str(parts) = k {
            out.extend(parts.iter().filter_map(|p| match p {
                StrPart::Param(n) => Some(n.clone()),
                StrPart::Lit(_) => None,
            }));
        }
    };
    match v {
        Value::Ref(r) => out.push(r.clone()),
        Value::Str(parts) => out.extend(parts.iter().filter_map(|p| match p {
            StrPart::Param(n) => Some(n.clone()),
            StrPart::Lit(_) => None,
        })),
        Value::Num(_) | Value::Bool(_) | Value::None => {}
        Value::List(items) => items.iter().for_each(|i| value_reads(i, out)),
        Value::Obj(entries) => {
            for e in entries {
                match e {
                    Entry::Attr { key: k, value, .. } => {
                        key(k, out);
                        value_reads(value, out);
                    }
                    Entry::Map { key: k, body, .. } => {
                        key(k, out);
                        value_reads(&Value::Obj(body.clone()), out);
                    }
                    _ => {}
                }
            }
        }
    }
}

/// What a `locals { … }` block may hold, judged in the file that declares it: a local
/// value is one value of this file, read by its bare name here and nowhere else. Its name
/// is no param or input of the file and no contribution; it reads no field of an `each`
/// entry, no input of the file and no local value that reads it back. Nothing of the file
/// that another file or the interview reads may read it: a param or an input default, a
/// question, an `ask_when`, a `use … when`, an `entries` statement, a contribution. The
/// rules that span files — a name unique in the whole estate, a binding, a contribution
/// or an `entries` statement of another file — are the walk's (`pipeline`).
/// What a file's named uses and their bindings must be, read from the file alone: a named
/// use stands in an estate file — a pack used under a name holds no named use of its own — under a
/// name no other named use of the file carries; a dotted param binds a param of a named use
/// of this file, `<name>.<param>`, and nothing else is dotted. What the used pack declares is
/// the pipeline's to judge.
fn check_named_uses(file: &File) -> Result<(), SatzError> {
    let named = named_uses(file);
    if let Some((n, path, line)) = named.first() {
        if file.is_pack {
            return err(*line, format!("use \"{}\" named {}: a named use stands at the top level of the estate file, and this is a pack — a pack used under a name holds no named use of its own", path, n));
        }
    }
    for (i, (n, _, line)) in named.iter().enumerate() {
        if let Some((_, first_path, first)) = named[..i].iter().find(|(m, _, _)| m == n) {
            return err(*line, format!("use … named {}: the name is given twice — line {} (\"{}\") and line {}; a use's name is the prefix of what it writes, so each named use has its own", n, first, first_path, line));
        }
    }
    let names: Vec<&str> = named.iter().map(|(n, _, _)| *n).collect();
    for (name, _, line) in &file.params {
        let Some((use_name, param)) = named_binding(name) else { continue };
        if let Some(target) = contribution_target(use_name) {
            return err(*line, format!("params: `{}` — a contribution adds entries to a list of the estate's flat namespace, and the list `{}.{}` of a named use is the use's own, which the estate binds; the estate adds an entry with `satz add-entry <estate> {}.{}`", name, target, param, target, param));
        }
        if param.is_empty() || param.contains('.') || use_name.is_empty() {
            return err(*line, format!("params: `{}` — a dotted param is `<named use>.<param>`, one dot", name));
        }
        if !names.contains(&use_name) {
            let known = if names.is_empty() {
                "this file has none".to_string()
            } else {
                format!("this file's are {}", names.iter().map(|n| format!("`{}`", n)).collect::<Vec<_>>().join(", "))
            };
            return err(*line, format!("params: `{}` binds the param `{}` of a named use `{}`, and no `use … named {}` stands at the top level of this file — {}. A param's name holds no dot otherwise", name, param, use_name, use_name, known));
        }
        if contribution_target(param).is_some() {
            return err(*line, format!("params: `{}` — a contribution belongs in the pack that adds the entries, not in a binding of a named use", name));
        }
    }
    let dotted = |n: &str| n.contains('.');
    if let Some(i) = file.inputs.iter().find(|i| dotted(&i.name)) {
        return err(i.line, format!("inputs: `{}` — an input's name holds no dot; a dotted name binds a param of a named use, in `params`", i.name));
    }
    if let Some((n, _, line)) = file.locals.iter().find(|(n, _, _)| dotted(n)) {
        return err(*line, format!("locals: `{}` — a local value's name holds no dot; a dotted name binds a param of a named use, in `params`", n));
    }
    if let Some(q) = file.questions.iter().find(|q| dotted(&q.subject)) {
        return err(q.line, format!("question {}: a question asks a param of the file that declares it — the pack's own question asks `{}` for every named use", q.subject, named_binding(&q.subject).map(|(_, p)| p).unwrap_or_default()));
    }
    Ok(())
}

fn check_locals(file: &File) -> Result<(), SatzError> {
    if file.locals.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = file.locals.iter().map(|(n, _, _)| n.as_str()).collect();
    let inputs: Vec<&str> = file.inputs.iter().map(|i| i.name.as_str()).collect();
    for (name, v, line) in &file.locals {
        if let Some((_, _, l)) = file.params.iter().find(|(n, _, _)| n == name) {
            return err(*line, format!("locals: `{}` is also a param (line {}) — a name is one or the other; delete the one that is not meant", name, l));
        }
        if let Some(i) = file.inputs.iter().find(|i| &i.name == name) {
            return err(*line, format!("locals: `{}` is also an input (line {}) — a name is one or the other; delete the one that is not meant", name, i.line));
        }
        if name.starts_with(CONTRIBUTES_PREFIX) {
            return err(*line, format!("locals: `{}` — a contribution is a param of a pack, `{}<param>` in its `params`; a local value is read in this file only", name, CONTRIBUTES_PREFIX));
        }
        let mut read = Vec::new();
        value_reads(v, &mut read);
        if let Some(each) = read.iter().find(|r| r.starts_with("each.")) {
            return err(*line, format!("local value `{}` reads `{}` — a local value is one value for the whole file, and `{}` is a field of one entry of an `each`; write the value inside the `each` body", name, each, each));
        }
        if let Some(input) = read.iter().find(|r| inputs.contains(&r.as_str())) {
            return err(*line, format!("local value `{}` reads the input `{}` — a local value is fixed at transpile time, and an input is a variable the plan reads; make `{}` an input too, or write the value", name, input, name));
        }
    }
    // the locals in dependency order: a local that reads one declared after it comes
    // after it, and two that read each other are refused
    let mut done: Vec<&str> = Vec::new();
    for (name, v, line) in sort_params_by_deps(&file.locals) {
        let mut read = Vec::new();
        value_reads(v, &mut read);
        if let Some(r) = read.iter().find(|r| names.contains(&r.as_str()) && !done.contains(&r.as_str())) {
            let what = if r == name { format!("local value `{}` reads itself", name) } else { format!("local values `{}` and `{}` read each other, directly or through others", name, r) };
            return err(*line, format!("{} — a local value reads params and the local values before it in that order; write one of them as a literal", what));
        }
        done.push(name);
    }
    for (name, v, line) in &file.params {
        // a contribution is no param: merged into its list before the walk, it reads the
        // file's local values as the file's exports do
        if let Some(l) = reads_any(v, &names).filter(|_| contribution_target(name).is_none()) {
            return err(*line, format!("param `{}` reads the local value `{}` — a param's default is read by every file that uses this one, and a local value is this file's alone; make `{}` a param, or write the value", name, l, l));
        }
        if let Some(target) = contribution_target(name) {
            if names.contains(&target) {
                return err(*line, format!("{}: `{}` is a local value of this file — a contribution adds entries to a list param; make `{}` a param", name, target, target));
            }
        }
    }
    for i in &file.inputs {
        if let Some(l) = reads_any(&i.value, &names) {
            return err(i.line, format!("input `{}` reads the local value `{}` — an input is bound by whoever uses the file, and a local value is this file's alone; write the value", i.name, l));
        }
    }
    for q in &file.questions {
        let asked = std::iter::once(q.subject.as_str()).chain(q.options.iter().map(|o| o.param.as_str()));
        for p in asked {
            if names.contains(&p) {
                return err(q.line, format!("question {}: `{}` is a local value — nobody is asked for it, because no using file can bind it; make `{}` a param", q.subject, p, p));
            }
        }
        if let Some(w) = q.ask_when.as_deref().filter(|w| names.contains(w)) {
            return err(q.line, format!("question {}: ask_when names the local value `{}` — the interview reads params only; make `{}` a param", q.subject, w, w));
        }
    }
    for r in &file.requests {
        if names.contains(&r.param.as_str()) {
            return err(r.line, format!("entries {}: `{}` is a local value — an `entries` statement describes a list param the estate owns; make `{}` a param", r.param, r.param, r.param));
        }
    }
    fn gates<'e>(items: &'e [Entry], out: &mut Vec<(&'e str, usize)>) {
        for e in items {
            match e {
                Entry::Use { when: Some(w), line, .. } => out.push((w.as_str(), *line)),
                Entry::Map { body, .. } => gates(body, out),
                _ => {}
            }
        }
    }
    let mut used_when = Vec::new();
    gates(&file.items, &mut used_when);
    if let Some((w, line)) = used_when.into_iter().find(|(w, _)| names.contains(w)) {
        return err(line, format!("use … when {}: `{}` is a local value — a gate decides which files the estate uses, and the interview and the presets report decide it from params alone; make `{}` a param", w, w, w));
    }
    Ok(())
}

/// The body of a generated interface file, read into its `InterfaceFile`: `central`,
/// `output`, `lookup` and `managed` blocks and nothing else, so nothing of it is a resource,
/// a param or a statement of an estate.
fn interface_file_of(mut file: File) -> Result<File, SatzError> {
    let mut iface = file.interface_file.take().expect("the caller saw the header");
    let header = iface.line;
    let other = [
        (file.estate.is_some(), if file.is_pack { "a `pack` header" } else { "an `estate` header" }),
        (!file.params.is_empty(), "`params`"),
        (!file.locals.is_empty(), "`locals`"),
        (!file.claims.is_empty(), "a `claim`"),
        (!file.suppressions.is_empty(), "a `suppress`"),
        (!file.privates.is_empty(), "a `private`"),
        (!file.requests.is_empty(), "an `entries`"),
        (!file.hcl_blocks.is_empty(), "an `hcl` block"),
        (!file.actions.is_empty(), "an `action`"),
        (!file.questions.is_empty(), "a `question`"),
        (!file.offers.is_empty(), "an `offers` entry"),
        (!file.notices.is_empty(), "a `notice`"),
        (!file.exports.is_empty(), "an `export`"),
        (!file.interfaces.is_empty(), "an `interface` block"),
    ];
    if let Some((_, what)) = other.iter().find(|(has, _)| *has) {
        return err(
            header,
            format!(
                "interface \"{}\": an interface file satz generates holds `central`, `output`, `lookup` and `managed` blocks, and this one holds {} — regenerate it with `satz transpile` of the organization's estate",
                iface.name, what
            ),
        );
    }
    let mut central = false;
    for item in std::mem::take(&mut file.items) {
        let (kind, name, body, line) = match item {
            Entry::Map { key: Key::Ident(k), name, body, line } => (k, name, body, line),
            Entry::Map { line, .. } | Entry::Attr { line, .. } | Entry::Use { line, .. } | Entry::Each { line, .. } | Entry::When { line, .. } => {
                return err(line, format!("interface \"{}\": holds `central`, `output`, `lookup` and `managed` blocks only", iface.name));
            }
        };
        let named = |what: &str| -> Result<String, SatzError> {
            match &name {
                Some(Key::Str(parts)) => lit_str(parts, line, what),
                _ => err(line, format!("{} \"…\" {{ … }}: the block takes a quoted name", what)),
            }
        };
        let mut fields: std::collections::BTreeMap<String, (Option<Value>, Option<Vec<Entry>>)> = std::collections::BTreeMap::new();
        for e in body {
            match e {
                Entry::Attr { key: Key::Ident(k), value, .. } => {
                    fields.insert(k, (Some(value), None));
                }
                Entry::Map { key: Key::Ident(k), name: None, body, .. } => {
                    fields.insert(k, (None, Some(body)));
                }
                Entry::Attr { line, .. } | Entry::Map { line, .. } | Entry::Use { line, .. } | Entry::Each { line, .. } | Entry::When { line, .. } => {
                    return err(line, format!("{}: an unexpected entry", kind));
                }
            }
        }
        let text = |fields: &mut std::collections::BTreeMap<String, (Option<Value>, Option<Vec<Entry>>)>, k: &str, required: bool| -> Result<Option<String>, SatzError> {
            match fields.remove(k) {
                Some((Some(Value::Str(parts)), None)) => lit_str(&parts, line, k).map(Some),
                Some(_) => err(line, format!("{}: `{}` is a quoted text", kind, k)),
                None if required => err(line, format!("{}: `{}` is missing", kind, k)),
                None => Ok(None),
            }
        };
        let texts = |fields: &mut std::collections::BTreeMap<String, (Option<Value>, Option<Vec<Entry>>)>, k: &str| -> Result<Vec<String>, SatzError> {
            match fields.remove(k) {
                Some((Some(Value::List(items)), None)) => items
                    .iter()
                    .map(|i| match i {
                        Value::Str(parts) => lit_str(parts, line, k),
                        _ => err(line, format!("{}: `{}` is a list of quoted texts", kind, k)),
                    })
                    .collect(),
                Some(_) => err(line, format!("{}: `{}` is a list of quoted texts", kind, k)),
                None => Ok(Vec::new()),
            }
        };
        let map = |fields: &mut std::collections::BTreeMap<String, (Option<Value>, Option<Vec<Entry>>)>, k: &str| -> Result<Vec<(String, String)>, SatzError> {
            match fields.remove(k) {
                Some((None, Some(body))) => body
                    .into_iter()
                    .map(|e| match e {
                        Entry::Attr { key: Key::Ident(a), value: Value::Str(parts), line } => Ok((a, lit_str(&parts, line, k)?)),
                        _ => err(line, format!("{}: `{}` holds `<argument> = \"…\"` lines", kind, k)),
                    })
                    .collect(),
                Some(_) => err(line, format!("{}: `{} {{ … }}` is a block", kind, k)),
                None => Ok(Vec::new()),
            }
        };
        match kind.as_str() {
            "central" => {
                if central {
                    return err(line, "central: written twice — an interface file has one");
                }
                central = true;
                iface.estate = text(&mut fields, "estate", true)?.unwrap_or_default();
                iface.organizations = texts(&mut fields, "organizations")?;
            }
            "output" => {
                let name = named("output")?;
                if let Some(first) = iface.outputs.iter().find(|o| o.name == name) {
                    return err(line, format!("output \"{}\": written twice (line {} and line {})", name, first.line, line));
                }
                let value = match fields.remove("value") {
                    Some((Some(v), None)) => plain_value(&v, line)?,
                    _ => return err(line, format!("output \"{}\": `value = …` is missing", name)),
                };
                iface.outputs.push(OfferedOutput {
                    description: text(&mut fields, "description", false)?,
                    attach: texts(&mut fields, "attach")?,
                    targets: texts(&mut fields, "targets")?,
                    name,
                    value,
                    line,
                });
            }
            "lookup" => {
                let address = named("lookup")?;
                if address.split('.').count() != 3 || !address.starts_with("data.") {
                    return err(line, format!("lookup \"{}\": the name is the data block's address, `data.<data source>.<label>`", address));
                }
                if let Some(first) = iface.lookups.iter().find(|l| l.address == address) {
                    return err(line, format!("lookup \"{}\": written twice (line {} and line {})", address, first.line, line));
                }
                iface.lookups.push(OfferedLookup {
                    reads: text(&mut fields, "reads", true)?.unwrap_or_default(),
                    permission: text(&mut fields, "permission", true)?.unwrap_or_default(),
                    arguments: map(&mut fields, "arguments")?,
                    address,
                    line,
                });
            }
            "managed" => {
                let address = named("managed")?;
                if let Some(first) = iface.managed.iter().find(|m| m.address == address) {
                    return err(line, format!("managed \"{}\": written twice (line {} and line {})", address, first.line, line));
                }
                iface.managed.push(ManagedFact {
                    ids: texts(&mut fields, "ids")?,
                    keys: map(&mut fields, "keys")?.into_iter().collect(),
                    refs: map(&mut fields, "refs")?.into_iter().collect(),
                    address,
                    line,
                });
            }
            other => {
                return err(line, format!("interface \"{}\": `{}` — an interface file holds `central`, `output`, `lookup` and `managed` blocks only", iface.name, other));
            }
        }
        if let Some(k) = fields.keys().next() {
            return err(line, format!("{}: `{}` is no field of it", kind, k));
        }
    }
    if !central {
        return err(header, format!("interface \"{}\": the `central {{ estate = \"…\" }}` block is missing", iface.name));
    }
    file.interface_file = Some(iface);
    Ok(file)
}

/// A value with no param in it, as data: an interface file's values are literals.
fn plain_value(v: &Value, line: usize) -> Result<serde_yaml::Value, SatzError> {
    Ok(match v {
        Value::Str(parts) => serde_yaml::Value::String(lit_str(parts, line, "a value")?),
        Value::Num(n) => serde_yaml::from_str::<serde_yaml::Value>(n).map_err(|e| SatzError { line, msg: format!("`{}`: {}", n, e) })?,
        Value::Bool(b) => serde_yaml::Value::Bool(*b),
        Value::Ref(r) => return err(line, format!("`{}`: a value in an interface file is a literal, never a param", r)),
        Value::None => return err(line, "`none`: a value in an interface file is a literal"),
        Value::List(items) => serde_yaml::Value::Sequence(items.iter().map(|i| plain_value(i, line)).collect::<Result<_, _>>()?),
        Value::Obj(entries) => {
            let mut m = serde_yaml::Mapping::new();
            for e in entries {
                match e {
                    Entry::Attr { key, value, line } => {
                        let k = match key {
                            Key::Ident(k) => k.clone(),
                            Key::Str(parts) => lit_str(parts, *line, "a key")?,
                        };
                        m.insert(serde_yaml::Value::String(k), plain_value(value, *line)?);
                    }
                    Entry::Map { line, .. } | Entry::Use { line, .. } | Entry::Each { line, .. } | Entry::When { line, .. } => {
                        return err(*line, "an object value holds `key = value` entries only")
                    }
                }
            }
            serde_yaml::Value::Mapping(m)
        }
    })
}

/// The first of `names` a value reads — a bare reference, an interpolation in a string,
/// anywhere inside a list or an object.
pub(crate) fn reads_any(v: &Value, names: &[&str]) -> Option<String> {
    match v {
        Value::Ref(r) => names.contains(&r.as_str()).then(|| r.clone()),
        Value::Str(parts) => parts.iter().find_map(|p| match p {
            StrPart::Param(n) if names.contains(&n.as_str()) => Some(n.clone()),
            _ => None,
        }),
        Value::Num(_) | Value::Bool(_) | Value::None => None,
        Value::List(items) => items.iter().find_map(|i| reads_any(i, names)),
        Value::Obj(entries) => entries.iter().find_map(|e| match e {
            Entry::Attr { key, value, .. } => reads_key(key, names).or_else(|| reads_any(value, names)),
            Entry::Map { key, body, .. } => reads_key(key, names).or_else(|| reads_any(&Value::Obj(body.clone()), names)),
            _ => None,
        }),
    }
}

pub(crate) fn reads_key(k: &Key, names: &[&str]) -> Option<String> {
    match k {
        Key::Ident(_) => None,
        Key::Str(parts) => parts.iter().find_map(|p| match p {
            StrPart::Param(n) if names.contains(&n.as_str()) => Some(n.clone()),
            _ => None,
        }),
    }
}

/// Params in dependency order (stable Kahn topological sort): a param may reference
/// any other param regardless of declaration order — the emitter linearizes so YAML's
/// backward-only aliases always resolve. Cycles fall back to source order; the
/// pipeline then reports the first unresolvable reference as an unknown param.
pub(crate) fn sort_params_by_deps(
    params: &[(String, Value, usize)],
) -> Vec<&(String, Value, usize)> {
    fn deps_of(v: &Value, names: &std::collections::HashSet<&str>, out: &mut Vec<String>) {
        match v {
            Value::Ref(r) if names.contains(r.as_str()) => out.push(r.clone()),
            Value::Str(parts) => {
                for p in parts {
                    if let StrPart::Param(n) = p {
                        if names.contains(n.as_str()) {
                            out.push(n.clone());
                        }
                    }
                }
            }
            Value::List(items) => items.iter().for_each(|i| deps_of(i, names, out)),
            Value::Obj(entries) => {
                for e in entries {
                    if let Entry::Attr { value, .. } = e {
                        deps_of(value, names, out);
                    }
                }
            }
            _ => {}
        }
    }
    let names: std::collections::HashSet<&str> =
        params.iter().map(|(n, _, _)| n.as_str()).collect();
    let mut emitted: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut out: Vec<&(String, Value, usize)> = Vec::new();
    let mut remaining: Vec<&(String, Value, usize)> = params.iter().collect();
    while !remaining.is_empty() {
        let before = out.len();
        remaining.retain(|p| {
            let mut d = Vec::new();
            deps_of(&p.1, &names, &mut d);
            if d.iter().all(|n| emitted.contains(n.as_str()) || n == &p.0) {
                emitted.insert(p.0.as_str());
                out.push(p);
                false
            } else {
                true
            }
        });
        if out.len() == before {
            // cycle: keep source order for the rest, let YAML report it with context
            out.append(&mut remaining);
        }
    }
    out
}

/// The `.satz` files a parsed file `use`s, as written (any depth).
pub fn use_paths(file: &File) -> Vec<String> {
    let mut out = Vec::new();
    collect_satz_deps(&file.items, &mut out);
    out
}

// ---------------------------------------------------------------------------
// Canonical form
//
// What `check-presets` / `merge-presets` compare: the parsed file printed
// deterministically, without comments, formatting or line numbers — so two
// files that MEAN the same thing print the same. The pack `version` is metadata
// and deliberately not part of it: a version bump with no content change must
// read as a comment-only upgrade, which is what the staleness check reports
// separately. This replaced the YAML twin as the canonical form (M5).
// ---------------------------------------------------------------------------

/// A file in canonical form, split the way drift classification needs it:
/// params (name → canonical value) and everything else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Canonical {
    pub params: Vec<(String, String)>,
    pub body: String,
}

/// Canonical text of the whole file (params + body).
pub fn canonical(file: &File) -> String {
    let c = canonical_parts(file);
    let mut s = String::new();
    for (n, v) in &c.params {
        s.push_str(n);
        s.push('=');
        s.push_str(v);
        s.push('\n');
    }
    s.push_str(&c.body);
    s
}

/// The questions of a file, canonically — a THIRD product beside `canonical_parts`,
/// deliberately not folded into `canonical.body`.
///
/// `canonical` means "what this file writes". A pack whose questions changed writes
/// byte-identical HCL, so putting them in the body would auto-fork every estate that
/// uses the pack over a prompt typo, and report it as "N resource line(s) differ" —
/// which is a lie. Leaving them out of everything would be worse: a
/// `reversal: recreate → edit` downgrade is a governance fact and must not ship
/// silently. So it is reported loudly and separately, and never forks.
pub fn canonical_questions(file: &File) -> String {
    let mut out = String::new();
    let mut qs: Vec<&QuestionDecl> = file.questions.iter().collect();
    qs.sort_by(|a, b| a.subject.cmp(&b.subject));
    for q in qs {
        out.push_str(&format!(
            "question({}|{}|{}|{}|{}|{}|{}|{}|[{}])\n",
            if q.oneof { "oneof" } else { "param" },
            q.subject,
            q.prompt,
            q.why.as_deref().unwrap_or(""),
            q.reversal.as_str(),
            q.blast.as_str(),
            q.recommend.as_ref().map(canon_value).unwrap_or_default(),
            q.ask_when.as_deref().unwrap_or(""),
            q.options
                .iter()
                .map(|o| format!("{}={}", o.param, o.label))
                .collect::<Vec<_>>()
                .join(",")
        ));
        if let Some(e) = &q.empty {
            out.push_str(&format!("question-empty({}|{})\n", q.subject, e));
        }
    }
    out
}

/// The `offers` entries of a file, canonically, in file order (the order is the
/// adoption order, so it is meaning). A FOURTH product, beside the questions and
/// for the same reason: an entry writes nothing, so a changed entry is reported and
/// never forks the map the way an emission change would.
pub fn canonical_offers(file: &File) -> String {
    let mut out = String::new();
    for o in &file.offers {
        out.push_str(&format!(
            "offers({}|{}|{}|{}|{}|[{}]|[{}])\n",
            o.path,
            o.when.as_deref().unwrap_or(""),
            o.phase.as_deref().unwrap_or(""),
            o.block.as_deref().unwrap_or(""),
            o.by_hand.as_deref().unwrap_or(""),
            o.requires.join(","),
            o.excludes.join(",")
        ));
    }
    out
}

/// The notices of a file, canonically, by param. A FIFTH product, for the reason the
/// questions are one: a notice writes nothing, so a changed wording is reported and never
/// forks an estate that uses the pack.
pub fn canonical_notices(file: &File) -> String {
    let mut ns: Vec<&NoticeDecl> = file.notices.iter().collect();
    ns.sort_by(|a, b| a.param.cmp(&b.param));
    ns.iter().map(|n| format!("notice({}|{}|{}|{})\n", n.param, n.text, n.run, n.severity)).collect()
}

/// The measure texts of a file's claims — `gcloud`, `gcloud_check` and `risk` —
/// canonically, in file order. A SIXTH product, for the reason the notices are one: they
/// tell a reader how the control is met without satz and what its absence costs, they
/// write nothing and decide no verdict, so a changed command is reported and never forks
/// an estate that uses the pack. `canonical_parts` leaves them out for the same reason.
pub fn canonical_measures(file: &File) -> String {
    file.claims
        .iter()
        .filter(|c| !c.gcloud.is_empty() || !c.gcloud_check.is_empty() || c.risk.is_some())
        .map(|c| {
            format!(
                "measure({}|{}|{}|{}|[{}]|[{}]|{})\n",
                c.framework,
                c.version,
                c.control,
                c.coverage,
                c.gcloud.join("\u{1f}"),
                c.gcloud_check.join("\u{1f}"),
                c.risk.as_deref().unwrap_or("")
            )
        })
        .collect()
}

pub fn canonical_parts(file: &File) -> Canonical {
    // A notice's param is an acknowledgement and never written, so it belongs to the
    // notice's canonical form: a pack gaining a notice does not change what it writes.
    let params = file
        .params
        .iter()
        .filter(|(n, _, _)| !file.notices.iter().any(|x| &x.param == n))
        .map(|(n, v, _)| (n.clone(), canon_value(v)))
        .chain(file.inputs.iter().map(|i| (i.name.clone(), canon_value(&i.value))))
        .collect();
    let mut body = String::new();
    match (&file.estate, file.is_pack) {
        (Some(n), true) => {
            body.push_str("pack ");
            body.push_str(n);
            // `multiple` only where written, so a pack without it keeps its canonical form
            if file.multiple {
                body.push_str(" multiple");
            }
            body.push('\n');
        }
        (Some(n), false) => {
            body.push_str("estate ");
            body.push_str(n);
            body.push('\n');
        }
        (None, _) => {}
    }
    if let Some(i) = &file.interface_file {
        body.push_str(&canonical_interface_file(i));
    }
    // An input's description is written — it is the variable's `description` — so it is
    // part of what the file writes, and the formatter's proof holds it still.
    for i in &file.inputs {
        if let Some(d) = &i.description {
            body.push_str(&format!("input-description({}|{})\n", i.name, d));
        }
    }
    for e in &file.items {
        canon_entry(e, &mut body);
        body.push('\n');
    }
    for i in &file.inputs {
        body.push_str(&format!("input({})\n", i.name));
    }
    let mut locals: Vec<&(String, Value, usize)> = file.locals.iter().collect();
    locals.sort_by(|a, b| a.0.cmp(&b.0));
    for (n, v, _) in locals {
        body.push_str(&format!("local({}={})\n", n, canon_value(v)));
    }
    for c in &file.claims {
        body.push_str(&format!(
            "claim({}|{}|{}|{}|[{}]|{}|{}|[{}])\n",
            c.framework,
            c.version,
            c.control,
            c.coverage,
            c.resources.join(","),
            c.reason.as_deref().unwrap_or(""),
            c.interpretation.as_deref().unwrap_or(""),
            c.duties.iter().map(|(a, b)| format!("{}={}", a, b)).collect::<Vec<_>>().join(",")
        ));
    }
    for s in &file.suppressions {
        body.push_str(&format!(
            "suppress({}|{}|{})\n",
            s.tf_type,
            canon_str(&s.label),
            s.role.as_ref().map(|r| canon_str(r)).unwrap_or_default()
        ));
    }
    for x in &file.privates {
        body.push_str(&format!("private({})\n", x.address));
    }
    for r in &file.requests {
        body.push_str(&format!(
            "request({}|{}|{}|[{}]|{})\n",
            r.param,
            r.key,
            r.fields.join(","),
            r.patterns.iter().map(|(f, p)| format!("{}={}", f, p)).collect::<Vec<_>>().join(","),
            r.description.as_deref().unwrap_or("")
        ));
        // defaults change what the list holds, so they are body; only where written, so a
        // request without them keeps the canonical form it had
        if !r.defaults.is_empty() {
            body.push_str(&format!(
                "request-defaults({}|[{}])\n",
                r.param,
                r.defaults.iter().map(|(f, v, _)| format!("{}={}", f, canon_value(v))).collect::<Vec<_>>().join(",")
            ));
        }
        // what the entry writer generates changes the entries a pack's list is given
        if !r.generated.is_empty() {
            body.push_str(&format!("request-generated({}|[{}])\n", r.param, r.generated.iter().map(|(f, t)| format!("{}={}", f, t)).collect::<Vec<_>>().join(",")));
        }
    }
    for h in &file.hcl_blocks {
        body.push_str(&format!("hcl({}){{{}}}\n", h.trust.as_deref().unwrap_or(""), h.body.trim()));
    }
    for a in &file.actions {
        body.push_str(&format!(
            "action({}|{}|{}|[{}]|[{}]|{})\n",
            a.name,
            a.reason,
            a.run,
            a.args.iter().map(|p| canon_str(p)).collect::<Vec<_>>().join(","),
            a.execute_args.iter().map(|p| canon_str(p)).collect::<Vec<_>>().join(","),
            a.phase
        ));
    }
    // An export changes what the estate writes (an output), so it belongs to the body.
    // The order of the statements means nothing: by name.
    let mut exports: Vec<(&str, &ExportDecl)> = file.exports.iter().map(|x| (CORE_INTERFACE, x)).collect();
    for i in &file.interfaces {
        exports.extend(i.exports.iter().map(|x| (i.name.as_str(), x)));
    }
    exports.sort_by(|a, b| (a.0, &a.1.name).cmp(&(b.0, &b.1.name)));
    for (i, x) in exports {
        body.push_str(&format!(
            "export({}|{}|{}|{}|[{}])\n",
            i,
            x.name,
            match &x.value {
                ExportValue::Value(v) => canon_value(v),
                ExportValue::All(t) => format!("all {}{}", t, x.under.as_ref().map(|u| format!(" under {}", u)).unwrap_or_default()),
            },
            x.description.as_deref().unwrap_or(""),
            x.attach.join(",")
        ));
    }
    // What a project's interface carries changes with the interfaces it uses.
    let mut uses: Vec<String> = file
        .interfaces
        .iter()
        .flat_map(|i| i.uses.iter().flat_map(move |u| u.names.iter().map(move |n| format!("use_interface({}|{}|{})\n", i.name, n, u.when.as_deref().unwrap_or("")))))
        .collect();
    uses.sort();
    uses.into_iter().for_each(|u| body.push_str(&u));
    // Where an interface is written — the library or one project's folder — is part of
    // what the estate writes.
    let mut common: Vec<&str> = file.interfaces.iter().filter(|i| i.common).map(|i| i.name.as_str()).collect();
    common.sort();
    common.dedup();
    common.into_iter().for_each(|c| body.push_str(&format!("common_interface({})\n", c)));
    // An interface an `each` writes is one per entry of its list.
    let mut each: Vec<String> =
        file.interfaces.iter().filter_map(|i| i.each.as_ref().map(|e| format!("each_interface({}|{}|{})\n", i.name, e.list, e.key))).collect();
    each.sort();
    each.into_iter().for_each(|e| body.push_str(&e));
    Canonical { params, body }
}

/// An interface file's data, in a fixed order and without line numbers.
fn canonical_interface_file(i: &InterfaceFile) -> String {
    let y = |v: &serde_yaml::Value| serde_yaml::to_string(v).unwrap_or_default().trim().replace('\n', "\\n");
    let mut s = format!("interface_file({}|{}|[{}])\n", i.name, i.estate, i.organizations.join(","));
    for o in &i.outputs {
        s.push_str(&format!(
            "output({}|{}|{}|[{}]|[{}])\n",
            o.name,
            y(&o.value),
            o.description.as_deref().unwrap_or(""),
            o.attach.join(","),
            o.targets.join(",")
        ));
    }
    for l in &i.lookups {
        let args: Vec<String> = l.arguments.iter().map(|(k, v)| format!("{}={}", k, v)).collect();
        s.push_str(&format!("lookup({}|{}|{}|[{}])\n", l.address, l.reads, l.permission, args.join(",")));
    }
    for m in &i.managed {
        let kv = |b: &std::collections::BTreeMap<String, String>| b.iter().map(|(k, v)| format!("{}={}", k, v)).collect::<Vec<_>>().join(",");
        s.push_str(&format!("managed({}|[{}]|[{}]|[{}])\n", m.address, m.ids.join(","), kv(&m.keys), kv(&m.refs)));
    }
    s
}

fn canon_str(parts: &[StrPart]) -> String {
    let mut s = String::from("\"");
    for p in parts {
        match p {
            StrPart::Lit(l) => {
                for ch in l.chars() {
                    match ch {
                        '{' => s.push_str("{{"),
                        '}' => s.push_str("}}"),
                        '"' => s.push_str("\\\""),
                        '\\' => s.push_str("\\\\"),
                        '\n' => s.push_str("\\n"),
                        c => s.push(c),
                    }
                }
            }
            StrPart::Param(p) => {
                s.push('{');
                s.push_str(p);
                s.push('}');
            }
        }
    }
    s.push('"');
    s
}

fn canon_key(k: &Key) -> String {
    match k {
        Key::Ident(i) => i.clone(),
        Key::Str(parts) => canon_str(parts),
    }
}

fn canon_value(v: &Value) -> String {
    match v {
        Value::Str(parts) => canon_str(parts),
        Value::Num(n) => n.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Ref(r) => r.clone(),
        Value::None => NONE.to_string(),
        Value::List(items) => {
            let inner: Vec<String> = items.iter().map(canon_value).collect();
            format!("[{}]", inner.join(","))
        }
        Value::Obj(entries) => {
            let mut s = String::from("{");
            for e in entries {
                canon_entry(e, &mut s);
                s.push(';');
            }
            s.push('}');
            s
        }
    }
}

fn canon_entry(e: &Entry, out: &mut String) {
    match e {
        Entry::Attr { key, value, .. } => {
            out.push_str(&canon_key(key));
            out.push('=');
            out.push_str(&canon_value(value));
        }
        Entry::Map { key, name, body, .. } => {
            out.push_str(&canon_key(key));
            if let Some(n) = name {
                out.push(' ');
                out.push_str(&canon_key(n));
            }
            out.push('{');
            for b in body {
                canon_entry(b, out);
                out.push(';');
            }
            out.push('}');
        }
        Entry::Use { path, as_key, named, when, .. } => {
            // `named` only where written, so a use without it keeps its canonical form
            out.push_str(&format!(
                "use({}|{}|{}{})",
                path,
                as_key.as_deref().unwrap_or(""),
                when.as_deref().unwrap_or(""),
                named.as_deref().map(|n| format!("|named:{}", n)).unwrap_or_default()
            ));
        }
        Entry::When { cond, entry, .. } => {
            out.push_str(&format!("when({}{}){{", if cond.not { "!" } else { "" }, cond.name));
            canon_entry(entry, out);
            out.push('}');
        }
        Entry::Each { list, key, label, when, body, .. } => {
            // `when` and `as` only where written, so an `each` without them keeps the
            // canonical form it had, and no pack forks in an estate for a change it did
            // not make
            let label = match label {
                Some(parts) => format!("|as:{}", canon_key(&Key::Str(parts.clone()))),
                None => String::new(),
            };
            match when {
                Some(w) => out.push_str(&format!("each({}|{}{}|{}{}){{", list, key, label, if w.not { "!" } else { "" }, w.field)),
                None => out.push_str(&format!("each({}|{}{}){{", list, key, label)),
            }
            for b in body {
                canon_entry(b, out);
                out.push(';');
            }
            out.push('}');
        }
    }
}

fn collect_satz_deps(entries: &[Entry], out: &mut Vec<String>) {
    for e in entries {
        match e {
            Entry::Use { path, .. } if path.ends_with(".satz") => out.push(path.clone()),
            Entry::Map { body, .. } => collect_satz_deps(body, out),
            _ => {}
        }
    }
}


// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    // ---- nesting ----------------------------------------------------------

    /// `levels` lists inside one another, as a param's value on the line after `params {`.
    fn nested_lists(levels: usize) -> String {
        format!("estate e\n\nparams {{\n  a = {}{}\n}}\n", "[".repeat(levels), "]".repeat(levels))
    }

    /// `levels` blocks inside one another, the outermost being the resource type's.
    fn nested_blocks(levels: usize) -> String {
        format!("estate e\n\ngoogle_folder {{\n  x {}= 1 {}\n}}\n", "{ y ".repeat(levels - 1), "}".repeat(levels - 1))
    }

    #[test]
    fn nesting_up_to_the_cap_parses_and_one_level_more_is_a_message_at_its_line() {
        parse(&nested_lists(MAX_NESTING)).expect("the cap itself parses");
        let e = parse(&nested_lists(MAX_NESTING + 1)).expect_err("one more list is refused");
        assert!(e.msg.contains(&format!("nested more than {} deep", MAX_NESTING)), "{}", e.msg);
        assert_eq!(e.line, 4, "the line the list that went too deep opens on");

        parse(&nested_blocks(MAX_NESTING)).expect("the cap itself parses");
        // what parses is safe to walk: the formatter recurses once per level too
        crate::fmt::format(&nested_lists(MAX_NESTING)).expect("the cap formats");
        crate::fmt::format(&nested_blocks(MAX_NESTING)).expect("the cap formats");
        let e = parse(&nested_blocks(MAX_NESTING + 1)).expect_err("one more block is refused");
        assert!(e.msg.contains(&format!("nested more than {} deep", MAX_NESTING)), "{}", e.msg);
        assert_eq!(e.line, 4);
    }

    #[test]
    fn a_file_nested_without_bound_is_a_parse_error_not_a_stack_overflow() {
        for src in [nested_lists(40_000), nested_blocks(40_000)] {
            let e = parse(&src).expect_err("refused");
            assert!(e.msg.contains("nested more than"), "{}", e.msg);
        }
        // a list inside blocks counts the blocks it stands in
        let mixed = format!("estate e\n\ngoogle_folder {{\n  x {{\n    a = {}{}\n  }}\n}}\n", "[".repeat(MAX_NESTING), "]".repeat(MAX_NESTING));
        assert!(parse(&mixed).expect_err("blocks and lists share the cap").msg.contains("nested more than"));
    }

    // ---- `question` -------------------------------------------------------

    fn q(body: &str) -> String {
        format!("pack demo version \"1.0\"\n\nparams {{\n  region = \"eu\"\n  a = true\n  b = false\n}}\n\n{}\n", body)
    }

    #[test]
    fn a_question_parses_with_its_two_costs() {
        let f = parse(&q("question region {\n  prompt = \"Which region?\"\n  reversal = state_surgery\n  blast = low\n  recommend = \"europe-west3\"\n}")).expect("parse");
        assert_eq!(f.questions.len(), 1);
        let x = &f.questions[0];
        assert_eq!(x.subject, "region");
        assert!(!x.oneof);
        assert_eq!(x.reversal, Reversal::StateSurgery);
        assert_eq!(x.blast, Blast::Low);
        assert!(x.recommend.is_some());
    }

    /// A question that GATES a pack cannot live in the gated pack — questions are
    /// absorbed after the `use … when` guard, so it would be invisible until the
    /// answer was already yes. Making it a parse error makes that unrepresentable.
    #[test]
    fn a_question_must_travel_with_its_param() {
        let e = parse(&q("question nowhere {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n}")).unwrap_err();
        assert!(e.msg.contains("nowhere"), "{}", e.msg);
        assert!(e.msg.contains("travels with the param it answers"), "{}", e.msg);
    }

    /// Where satz will refuse or warn it must quote the pack's OWN sentence, not a
    /// generic one — the same rule that makes `reason` mandatory on a deviation.
    #[test]
    fn a_one_way_door_must_say_why() {
        let e = parse(&q("question region {\n  prompt = \"?\"\n  reversal = recreate\n  blast = none\n}")).unwrap_err();
        assert!(e.msg.contains("why"), "{}", e.msg);
        let e = parse(&q("question region {\n  prompt = \"?\"\n  reversal = edit\n  blast = high\n}")).unwrap_err();
        assert!(e.msg.contains("why"), "{}", e.msg);
        // and it parses once the sentence is there
        parse(&q("question region {\n  prompt = \"?\"\n  why = \"ids are global\"\n  reversal = recreate\n  blast = none\n}")).expect("parse");
    }

    #[test]
    fn the_cost_vocabularies_are_closed() {
        for (rev, blast) in [("rename", "none"), ("edit", "medium")] {
            let e = parse(&q(&format!(
                "question region {{\n  prompt = \"?\"\n  reversal = {}\n  blast = {}\n}}",
                rev, blast
            )))
            .unwrap_err();
            // the error names the vocabulary rather than saying "invalid"
            assert!(e.msg.contains("is not one of"), "{}/{}: {}", rev, blast, e.msg);
        }
    }

    #[test]
    fn an_unknown_key_is_refused_naming_the_keys() {
        let e = parse(&q("question region {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n  urgency = \"high\"\n}")).unwrap_err();
        assert!(e.msg.contains("prompt, why, reversal"), "{}", e.msg);
    }

    #[test]
    fn prompt_reversal_and_blast_are_all_required() {
        for missing in [
            "question region {\n  reversal = edit\n  blast = none\n}",
            "question region {\n  prompt = \"?\"\n  blast = none\n}",
            "question region {\n  prompt = \"?\"\n  reversal = edit\n}",
        ] {
            assert!(parse(&q(missing)).is_err(), "{}", missing);
        }
    }

    #[test]
    fn a_question_declared_twice_names_both_lines() {
        let e = parse(&q("question region {\n  prompt = \"a\"\n  reversal = edit\n  blast = none\n}\n\nquestion region {\n  prompt = \"b\"\n  reversal = edit\n  blast = none\n}")).unwrap_err();
        assert!(e.msg.contains("declared twice"), "{}", e.msg);
    }

    #[test]
    fn a_oneof_needs_two_answers_and_its_branches_must_be_declared_params() {
        // required: two options, because one would be that option and not a choice
        let one_required = "question oneof m {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n  required = true\n  option a { label = \"A\" }\n}";
        let e = parse(&q(one_required)).unwrap_err();
        assert!(e.msg.contains("at least two"), "{}", e.msg);
        // not required: one option and "none" are the two answers
        let one = "question oneof m {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n  option a { label = \"A\" }\n}";
        let f = parse(&q(one)).expect("one option and none is a choice");
        assert_eq!(f.questions[0].options.len(), 1);
        let none = "question oneof m {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n}";
        let e = parse(&q(none)).unwrap_err();
        assert!(e.msg.contains("at least one"), "{}", e.msg);

        let undeclared = "question oneof m {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n  option a { label = \"A\" }\n  option zz { label = \"Z\" }\n}";
        let e = parse(&q(undeclared)).unwrap_err();
        assert!(e.msg.contains("zz"), "{}", e.msg);

        let good = "question oneof m {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n  required = true\n  option a { label = \"A\" }\n  option b { label = \"B\" why = \"for the other case\" }\n}";
        let f = parse(&q(good)).expect("parse");
        assert!(f.questions[0].oneof);
        assert!(f.questions[0].required);
        assert_eq!(f.questions[0].options.len(), 2);
    }

    /// `none` is a param's value in `params` and nothing else: a param of any type, in a pack
    /// or an estate; refused as an input's or a local value's value, and as a name.
    #[test]
    fn none_is_a_param_s_value_and_no_name() {
        let f = parse("pack p version \"1.0\"\n\nparams {\n  region = none\n  size   = none\n  list   = [none]\n}\n").expect("parse");
        assert_eq!(f.params[0].1, Value::None);
        assert_eq!(f.params[1].1, Value::None);
        assert_eq!(f.params[2].1, Value::List(vec![Value::Ref("none".into())]), "inside a list it is a read");
        assert_eq!(value_canonical(&f.params[0].1), "none");
        let f = parse("estate e\n\nparams {\n  region = none\n}\n").expect("an estate may write it");
        assert_eq!(f.params[0].1, Value::None);
        for (src, says) in [
            ("params {\n  none = 1\n}\n", "a param named `none`"),
            ("inputs {\n  none = 1\n}\n", "an input named `none`"),
            ("locals {\n  none = 1\n}\n", "a local value named `none`"),
            ("inputs {\n  stage = none\n}\n", "an input carries its example value"),
            ("locals {\n  bucket = none\n}\n", "nothing binds a local value"),
            ("pack p version \"1.0\"\n\nparams {\n  contributes_xs = none\n}\n", "a contribution is a list"),
        ] {
            let e = parse(src).unwrap_err();
            assert!(e.msg.contains(says), "{}: {}", src, e.msg);
        }
    }

    /// `empty = "…"` says what an empty answer means; it is a string that says something,
    /// on a question about one param.
    #[test]
    fn empty_names_what_an_empty_answer_means() {
        let f = parse(&q("question region {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n  empty = \"the default region\"\n}")).expect("parse");
        assert_eq!(f.questions[0].empty.as_deref(), Some("the default region"));
        let f = parse(&q("question region {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n}")).expect("parse");
        assert_eq!(f.questions[0].empty, None);
        let e = parse(&q("question region {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n  empty = \" \"\n}")).unwrap_err();
        assert!(e.msg.contains("says nothing"), "{}", e.msg);
        let e = parse(&q("question oneof m {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n  empty = \"x\"\n  option a { label = \"A\" }\n}")).unwrap_err();
        assert!(e.msg.contains("`empty` belongs to a question about one param"), "{}", e.msg);
    }

    #[test]
    fn option_belongs_to_a_oneof_only() {
        let e = parse(&q("question region {\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n  option a { label = \"A\" }\n}")).unwrap_err();
        assert!(e.msg.contains("`option` belongs to"), "{}", e.msg);
    }

    /// Before this statement existed, `question foo { … }` fell into the generic
    /// `IDENT IDENT "{"` arm, became a resource map, and failed later in the walk
    /// with an error about a type nobody wrote.
    #[test]
    fn a_malformed_question_reports_a_question_error() {
        let e = parse(&q("question region {\n  prompt = \"?\"\n}")).unwrap_err();
        assert!(e.msg.starts_with("question region"), "{}", e.msg);
    }

    /// Questions are a THIRD canonical product. In `canonical.body` a prompt typo
    /// would auto-fork every estate using the pack and report it as a resource
    /// difference; out of everything, a `recreate → edit` downgrade would ship
    /// silently.
    #[test]
    fn questions_are_canonical_separately_from_the_body() {
        let a = parse(&q("question region {\n  prompt = \"A\"\n  reversal = edit\n  blast = none\n}")).unwrap();
        let b = parse(&q("question region {\n  prompt = \"B\"\n  reversal = edit\n  blast = none\n}")).unwrap();
        assert_eq!(canonical(&a), canonical(&b), "a prompt change must not read as an emission change");
        assert_ne!(
            canonical_questions(&a),
            canonical_questions(&b),
            "but it must be visible somewhere"
        );
    }

    #[test]
    fn long_string_param_with_escaped_quotes_round_trips() {
        let src = "pack demo version \"1.1\"\n\nparams {\n  logsink_filter = \"log_id(\\\"cloudaudit.googleapis.com/activity\\\") OR log_id(\\\"cloudaudit.googleapis.com/policy\\\")\"\n}\n\ngoogle_logging_organization_sink {\n  s {\n    filter = logsink_filter\n  }\n}\n";
        let f = parse(src).expect("parse");
        let (_, v, _) = f.params.iter().find(|(n, _, _)| n == "logsink_filter").expect("param");
        // the escaped quotes survive as quotes in the param value
        let s = format!("{:?}", v);
        assert!(s.contains("log_id(\\\"cloudaudit.googleapis.com/activity\\\")"), "{}", s);
    }

    #[test]
    fn pack_header_takes_a_version_and_no_other_word() {
        let f = parse("pack demo version \"2.1\"\n\nparams {\n  a = \"1\"\n}\n").unwrap();
        assert_eq!(f.version.as_deref(), Some("2.1"));
        assert_eq!(f.params.len(), 1);
        // A word on the header's line would open the next block under a key nobody
        // wrote: `content params { … }` parses, and the params are gone.
        for src in [
            "pack demo version \"1.0\" content\n\nparams {\n  a = \"1\"\n}\n",
            "pack demo content version \"1.0\"\n\nparams {\n  a = \"1\"\n}\n",
        ] {
            let e = parse(src).expect_err(src);
            assert_eq!(e.line, 1, "{}", src);
            assert!(e.msg.contains("`content` is not a header word") && e.msg.contains("delete `content`"), "{}: {}", src, e.msg);
        }
        // a label on its own line is a label, whatever it is called
        let f = parse("pack demo version \"1.0\"\ncontent {\n  a = \"1\"\n}\n").unwrap();
        assert_eq!(f.items.len(), 1);
    }

    #[test]
    fn a_statement_inside_a_block_is_named_as_one() {
        for (src, kw) in [
            ("estate e\ngoogle_x {\n  hcl {\n    # raw\n  }\n}\n", "hcl"),
            ("estate e\ngoogle_x {\n  suppress google_y \"z\"\n}\n", "suppress"),
            ("estate e\ngoogle_x {\n  claim \"f\" \"1\" \"1.1\" implements {\n  }\n}\n", "claim"),
        ] {
            let e = parse(src).expect_err(src);
            assert_eq!(e.line, 3, "{}", src);
            assert!(e.msg.contains(&format!("`{}` is a Satz statement", kw)), "{}: {}", src, e.msg);
        }
    }

    use super::*;


    /// Claims are language syntax read straight from the parsed file — no
    /// sidecar is generated any more; the front end carries them to the
    /// compliance plane. Witnesses mandatory.
    #[test]
    fn claims_are_parsed_from_the_source() {
        let f = parse(
            r#"
pack demo.pack
claim "cis-gcp" "4.0" "2.2" implements {
  resources = ["google_logging_organization_sink.archive"]
  duty_lock_it = "lock the bucket"
  interpretation = "why this counts"
}
"#,
        )
        .unwrap();
        assert_eq!(f.claims.len(), 1, "{:?}", f.claims);
        let c = &f.claims[0];
        assert_eq!((c.framework.as_str(), c.version.as_str(), c.control.as_str()), ("cis-gcp", "4.0", "2.2"));
        assert_eq!(c.resources, vec!["google_logging_organization_sink.archive".to_string()]);
        assert_eq!(c.duties.len(), 1, "{:?}", c.duties);
    }


    /// An action is the deployment's `unsafe` block: satz will execute it, so the
    /// declaration has to carry everything a reader needs to judge it before it runs.
    #[test]
    fn an_action_is_parsed_with_its_two_argument_lists() {
        let f = parse(
            r#"
estate demo
action "scc-services" {
  reason       = "SCC service enablement has no provider resource"
  run          = "scc-enable-all.sh"
  args         = ["--organization", "{customer_organization_id}"]
  execute_args = ["--apply"]
  phase        = "before-apply"
}
"#,
        )
        .unwrap();
        assert_eq!(f.actions.len(), 1, "{:?}", f.actions);
        let a = &f.actions[0];
        assert_eq!(a.name, "scc-services");
        assert_eq!(a.run, "scc-enable-all.sh");
        assert_eq!(a.phase, "before-apply");
        assert_eq!(a.args.len(), 2);
        // The second argument interpolates; the first is literal.
        assert_eq!(a.args[0], vec![StrPart::Lit("--organization".to_string())]);
        assert_eq!(a.args[1], vec![StrPart::Param("customer_organization_id".to_string())]);
        assert_eq!(a.execute_args, vec![vec![StrPart::Lit("--apply".to_string())]]);
    }

    #[test]
    fn an_action_defaults_to_after_apply_and_rejects_any_other_phase() {
        let f = parse("action \"a\" {\n  reason = \"r\"\n  run = \"x.sh\"\n}\n").unwrap();
        assert_eq!(f.actions[0].phase, "after-apply");
        let e = parse("action \"a\" {\n  reason = \"r\"\n  run = \"x.sh\"\n  phase = \"whenever\"\n}\n")
            .unwrap_err();
        assert!(e.msg.contains("before-apply"), "{}", e.msg);
    }

    /// Both are mandatory: `run` because there is nothing to do without it, `reason`
    /// because it is what the execution warning quotes back to whoever is about to
    /// run the thing.
    #[test]
    fn an_action_without_a_reason_or_a_run_is_refused() {
        let e = parse("action \"a\" {\n  run = \"x.sh\"\n}\n").unwrap_err();
        assert!(e.msg.contains("reason"), "{}", e.msg);
        let e = parse("action \"a\" {\n  reason = \"r\"\n}\n").unwrap_err();
        assert!(e.msg.contains("run"), "{}", e.msg);
    }

    #[test]
    fn an_action_name_and_run_path_may_not_interpolate() {
        let e = parse("action \"{x}\" {\n  reason = \"r\"\n  run = \"x.sh\"\n}\n").unwrap_err();
        assert!(e.msg.contains("no interpolation"), "{}", e.msg);
        let e = parse("action \"a\" {\n  reason = \"r\"\n  run = \"{x}.sh\"\n}\n").unwrap_err();
        assert!(e.msg.contains("no interpolation"), "{}", e.msg);
    }

    #[test]
    fn two_actions_of_one_name_in_one_file_name_both_lines() {
        let e = parse(
            "action \"a\" {\n  reason = \"r\"\n  run = \"x.sh\"\n}\naction \"a\" {\n  reason = \"r\"\n  run = \"y.sh\"\n}\n",
        )
        .unwrap_err();
        assert!(e.msg.contains("declared twice"), "{}", e.msg);
    }

    #[test]
    fn an_unknown_action_key_is_refused_rather_than_ignored() {
        let e = parse("action \"a\" {\n  reason = \"r\"\n  run = \"x.sh\"\n  timeout = \"30\"\n}\n")
            .unwrap_err();
        assert!(e.msg.contains("reason, run, args, execute_args, phase"), "{}", e.msg);
    }

    /// `check-presets` compares packs by canonical form. An action that did not
    /// appear there would let a pack grow — or lose — an executable step while the
    /// drift check called the two versions identical.
    #[test]
    fn an_export_is_a_name_a_value_and_an_optional_description() {
        let f = parse("estate e\nexport \"org_id\" = customer_organization_id description \"The organization\"\nexport \"folder\" = \"${{google_folder.a.name}}\"\nexport \"regions\" = [\"a\", \"b\"]\n").unwrap();
        assert_eq!(f.exports.len(), 3);
        assert_eq!(f.exports[0].name, "org_id");
        assert_eq!(f.exports[0].value, ExportValue::Value(Value::Ref("customer_organization_id".into())));
        assert_eq!(f.exports[0].description.as_deref(), Some("The organization"));
        assert_eq!(f.exports[1].value, ExportValue::Value(Value::Str(vec![StrPart::Lit("${google_folder.a.name}".into())])));
        assert_eq!(f.exports[1].description, None);
        assert!(matches!(f.exports[2].value, ExportValue::Value(Value::List(_))));
        assert_eq!(f.exports[2].line, 4);
    }

    #[test]
    fn an_export_is_refused_twice_named_badly_named_or_an_object() {
        let e = parse("estate e\nexport \"a\" = \"1\"\nexport \"a\" = \"2\"\n").unwrap_err();
        assert!(e.msg.contains("declared twice") && e.msg.contains("line 2 and line 3"), "{}", e.msg);
        for bad in ["A", "1a", "a-b", "_a"] {
            let e = parse(&format!("estate e\nexport \"{}\" = \"1\"\n", bad)).unwrap_err();
            assert!(e.msg.contains("output name"), "{}: {}", bad, e.msg);
        }
        let e = parse("estate e\nexport \"a\" = { b = 1 }\n").unwrap_err();
        assert!(e.msg.contains("an object is no output value"), "{}", e.msg);
        let e = parse("estate e\nexport \"a\" \"1\"\n").unwrap_err();
        assert!(e.msg.contains("'=' after the export name"), "{}", e.msg);
    }

    /// `all <type>` publishes every resource of the type; `all` alone is a param.
    #[test]
    fn an_export_of_all_resources_of_a_type() {
        let f = parse("estate e\nexport \"folders\" = all google_folder description \"d\"\nexport \"a\" = all\nexport \"b\" = all attach [\"google_folder_iam_member\"]\n").unwrap();
        assert_eq!(f.exports[0].value, ExportValue::All("google_folder".into()));
        assert_eq!(f.exports[0].description.as_deref(), Some("d"));
        assert_eq!(f.exports[1].value, ExportValue::Value(Value::Ref("all".into())));
        assert_eq!(f.exports[2].value, ExportValue::Value(Value::Ref("all".into())));
        assert!(canonical(&f).contains("export(core|folders|all google_folder|d|[])"), "{}", canonical(&f));
        let f = parse("estate e\nexport \"a\" = all\ngoogle_folder {\n  x {}\n}\n").unwrap();
        assert_eq!(f.exports[0].value, ExportValue::Value(Value::Ref("all".into())), "the type stands on the line of `all`");
        let e = parse("estate e\nexport \"x\" = all folders\n").unwrap_err();
        assert!(e.msg.contains("`all` takes a provider resource type"), "{}", e.msg);
    }

    /// `attach [ … ]` names the attachment types a team may create against the export; it
    /// and `description` follow the value in either order, each once.
    #[test]
    fn an_export_declares_its_attach_points() {
        let f = parse("estate e\nexport \"vpc\" = \"v\" attach [\"google_compute_shared_vpc_service_project\", \"google_project_iam_member\"] description \"d\"\nexport \"b\" = \"x\" description \"d\" attach [\"google_project_iam_member\"]\n").unwrap();
        assert_eq!(f.exports[0].attach, ["google_compute_shared_vpc_service_project", "google_project_iam_member"]);
        assert_eq!(f.exports[0].description.as_deref(), Some("d"));
        assert_eq!((f.exports[1].attach.len(), f.exports[1].description.as_deref()), (1, Some("d")));
        assert!(canonical(&f).contains("export(core|vpc|\"v\"|d|[google_compute_shared_vpc_service_project,google_project_iam_member])"), "{}", canonical(&f));
        for (bad, says) in [
            ("attach []", "names no resource type"),
            ("attach [\"aws_x\"]", "no provider resource type"),
            ("attach [\"google_a\", \"google_a\"]", "named twice"),
            ("attach \"google_a\"", "expected a list"),
            ("attach [\"google_a\"] attach [\"google_b\"]", "`attach` is given twice"),
            ("description \"a\" description \"b\"", "`description` is given twice"),
        ] {
            let e = parse(&format!("estate e\nexport \"x\" = \"1\" {}\n", bad)).unwrap_err();
            assert!(e.msg.contains(says), "{}: {}", bad, e.msg);
        }
    }

    #[test]
    fn an_interface_holds_exports_and_is_named_like_a_folder() {
        let f = parse("estate e\ninterface \"team-a\" {\n  export \"folder\" = \"x\" description \"d\"\n  export \"n\" = 1\n}\n").unwrap();
        assert_eq!(f.interfaces.len(), 1);
        assert_eq!(f.interfaces[0].name, "team-a");
        assert_eq!(f.interfaces[0].exports.len(), 2);
        assert_eq!(f.interfaces[0].exports[0].description.as_deref(), Some("d"));
        assert!(f.exports.is_empty(), "an export inside an interface is no core export");
        for bad in ["Team", "1a", "team_a", ""] {
            let e = parse(&format!("estate e\ninterface \"{}\" {{\n}}\n", bad)).unwrap_err();
            assert!(e.msg.contains("folder"), "{}: {}", bad, e.msg);
        }
        let e = parse("estate e\ninterface \"core\" {\n}\n").unwrap_err();
        assert!(e.msg.contains("reserved"), "{}", e.msg);
        let e = parse("estate e\ninterface \"a\" {\n  x = 1\n}\n").unwrap_err();
        assert!(e.msg.contains("`export` statements and `use interface` lines only"), "{}", e.msg);
        let e = parse("estate e\ninterface \"a\" {\n  export \"x\" = 1\n  export \"x\" = 2\n}\n").unwrap_err();
        assert!(e.msg.contains("declared twice"), "{}", e.msg);
        let e = parse("estate e\ninterface \"a\" {\n}\ninterface \"a\" {\n}\n").unwrap_err();
        assert!(e.msg.contains("declared twice in this file"), "{}", e.msg);
        let e = parse("estate e\nexport \"a__b\" = 1\n").unwrap_err();
        assert!(e.msg.contains("output name"), "{}", e.msg);
        let c = canonical(&f);
        assert!(c.contains("export(team-a|folder|\"x\"|d|[])"), "{}", c);
    }

    /// `interface "<name>"` alone on its line heads a generated interface file, whose body
    /// is data; `interface "<name>" common { … }` is a block in the library; `common` is no
    /// interface name.
    #[test]
    fn an_interface_file_is_a_header_and_data_and_common_marks_a_block() {
        let src = "interface \"pay\"\n\ncentral {\n  estate        = \"central\"\n  organizations = []\n}\n\noutput \"folders\" {\n  value = {\n    \"a\" = \"${{data.x.a.name}}\"\n  }\n  targets = [\"google_folder.a\"]\n}\n\nmanaged \"google_folder.a\" {\n  keys {\n    display_name = \"A\"\n  }\n  refs {\n    parent = \"google_folder.root\"\n  }\n}\n";
        let f = parse(src).unwrap();
        let i = f.interface_file.as_ref().expect("an interface file");
        assert_eq!((i.name.as_str(), i.estate.as_str(), i.line), ("pay", "central", 1));
        assert!(f.items.is_empty() && f.estate.is_none() && use_paths(&f).is_empty(), "nothing of it is a pack, an estate or a resource");
        let mut want = serde_yaml::Mapping::new();
        want.insert("a".into(), "${data.x.a.name}".into());
        assert_eq!(i.outputs[0].value, serde_yaml::Value::Mapping(want));
        assert_eq!(i.managed[0].refs.get("parent").map(String::as_str), Some("google_folder.root"));
        assert!(canonical(&f).contains("interface_file(pay|central|[])") && canonical(&f).contains("managed(google_folder.a|[]|[display_name=A]|[parent=google_folder.root])"));
        for (bad, msg) in [
            ("estate e\ninterface \"pay\"\ncentral {\n  estate = \"c\"\n}\n", "holds an `estate` header"),
            ("interface \"pay\"\n", "`central { estate = \"…\" }` block is missing"),
            ("interface \"pay\"\ncentral {\n  estate = \"c\"\n}\ngoogle_folder {\n}\n", "`google_folder`"),
            ("interface \"pay\"\ncentral {\n  estate = \"c\"\n}\noutput \"x\" {\n  value = x\n}\n", "never a param"),
            ("interface \"pay\"\ncentral {\n  estate = \"c\"\n}\noutput \"x\" {\n  value = 1\n  color = \"r\"\n}\n", "`color` is no field"),
            ("interface \"pay\"\ncentral {\n  estate = \"c\"\n}\nlookup \"google_x.y\" {\n  reads = \"r\"\n  permission = \"p\"\n}\n", "data.<data source>.<label>"),
            ("interface \"pay\" x\n", "alone on its line"),
        ] {
            let e = parse(bad).unwrap_err();
            assert!(e.msg.contains(msg), "{}: {}", bad, e.msg);
        }
        let f = parse("estate e\ninterface \"dns\" common {\n  export \"zone\" = \"z\"\n}\ninterface \"pay\" {\n}\n").unwrap();
        assert_eq!(f.interfaces.iter().map(|i| i.common).collect::<Vec<_>>(), [true, false]);
        assert!(canonical(&f).contains("common_interface(dns)"));
        let e = parse("estate e\ninterface \"common\" {\n}\n").unwrap_err();
        assert!(e.msg.contains("interfaces/outgoing/common/ holds the common interfaces alone"), "{}", e.msg);
        assert_eq!(quote("a{b}\"c\\"), "\"a{{b}}\\\"c\\\\\"");
        assert_eq!(parse(&format!("interface \"q\"\ncentral {{\n  estate = {}\n}}\n", quote("x{y}\"\\z"))).unwrap().interface_file.unwrap().estate, "x{y}\"\\z");
    }

    /// One written name under two `each`: two lists are two sets of interfaces, one list
    /// is the same interface twice.
    #[test]
    fn two_lists_may_write_an_interface_of_the_same_written_name() {
        let two = "estate e\neach a by name {\n  interface \"{each.name}\" {\n    export \"x\" = 1\n  }\n}\neach b by name {\n  interface \"{each.name}\" {\n    export \"x\" = 2\n  }\n}\n";
        let f = parse(two).expect("two lists, one written name");
        assert_eq!(f.interfaces.iter().filter(|i| i.name == "{each.name}").count(), 2);
        let one = two.replace("each b by name", "each a by name");
        let e = parse(&one).unwrap_err();
        assert!(e.msg.contains("declared twice in this file"), "{}", e.msg);
    }

    /// `use interface` takes a name or a list of names and an optional `when`; it is no
    /// pack line — `use_paths` never sees it — and it is part of the canonical form.
    #[test]
    fn an_interface_uses_another_by_name_or_by_list() {
        let f = parse("estate e\ninterface \"team-a\" {\n  use interface \"network\"\n  use interface [\"dns\", \"logs\"] when want_logs\n  export \"x\" = 1\n}\n").unwrap();
        let u = &f.interfaces[0].uses;
        assert_eq!(u.len(), 2);
        assert_eq!((u[0].names.clone(), u[0].when.clone(), u[0].line), (vec!["network".to_string()], None, 3));
        assert_eq!((u[1].names.clone(), u[1].when.as_deref()), (vec!["dns".to_string(), "logs".to_string()], Some("want_logs")));
        assert!(use_paths(&f).is_empty(), "an interface name is no pack path");
        let c = canonical(&f);
        assert!(c.contains("use_interface(team-a|network|)") && c.contains("use_interface(team-a|logs|want_logs)"), "{}", c);
        // an interface of uses alone is an interface
        let f = parse("estate e\ninterface \"team-a\" {\n  use interface \"network\"\n}\n").unwrap();
        assert!(f.interfaces[0].exports.is_empty() && f.interfaces[0].uses.len() == 1);
        for (bad, says) in [
            ("use \"x.satz\"", "a pack is used at the top level"),
            ("use interface \"core\"", "carries the core exports already"),
            ("use interface \"team-a\"", "uses itself"),
            ("use interface \"Net\"", "lowercase letters"),
            ("use interface []", "names no interface"),
            ("use interface [\"a\", \"a\"]", "named twice"),
            ("use interface \"a\"\n  use interface [\"a\"]", "written twice (line 3 and line 4)"),
        ] {
            let e = parse(&format!("estate e\ninterface \"team-a\" {{\n  {}\n}}\n", bad)).unwrap_err();
            assert!(e.msg.contains(says), "{}: {}", bad, e.msg);
        }
    }

    #[test]
    fn the_canonical_form_carries_the_exports_by_name() {
        let a = canonical(&parse("estate e\nexport \"b\" = \"2\"\nexport \"a\" = \"1\" description \"d\"\n").unwrap());
        let b = canonical(&parse("estate e\n\nexport \"a\" = \"1\" description \"d\"\nexport \"b\" = \"2\"\n").unwrap());
        assert_eq!(a, b, "the order of the statements means nothing");
        assert!(a.contains("export(core|a|\"1\"|d|[])"), "{}", a);
        let c = canonical(&parse("estate e\nexport \"a\" = \"1\"\nexport \"b\" = \"2\"\n").unwrap());
        assert_ne!(a, c, "a description is meaning: it reaches the output");
    }

    #[test]
    fn the_canonical_form_carries_the_action() {
        let with = parse("pack p\naction \"a\" {\n  reason = \"r\"\n  run = \"x.sh\"\n}\n").unwrap();
        let without = parse("pack p\n").unwrap();
        let changed = parse("pack p\naction \"a\" {\n  reason = \"r\"\n  run = \"y.sh\"\n}\n").unwrap();
        assert_ne!(canonical(&with), canonical(&without));
        assert_ne!(canonical(&with), canonical(&changed));
    }

    #[test]
    fn claim_without_witnesses_is_rejected() {
        let e = parse("claim \"cis-gcp\" \"4.0\" \"2.2\" implements { interpretation = \"x\" }")
            .unwrap_err();
        assert!(e.msg.contains("witnesses"), "{e}");
    }

    #[test]
    fn a_claim_carries_its_measure_without_satz_and_emits_nothing_by_it() {
        let src = "pack p version \"1.0\"\n\nclaim \"cis-gcp\" \"5.0\" \"1.5\" implements {\n  resources    = [\"google_org_policy_policy.x\"]\n  gcloud       = [\"gcloud org-policies set-policy policy.yaml\", \"echo '{{}}'\"]\n  gcloud_check = [\"gcloud org-policies describe iam.x --organization=ORGANIZATION_ID\"]\n  risk         = \"A key leaves the platform.\"\n}\n";
        let f = parse(src).unwrap();
        let c = &f.claims[0];
        assert_eq!(c.gcloud, vec!["gcloud org-policies set-policy policy.yaml".to_string(), "echo '{}'".to_string()]);
        assert_eq!(c.gcloud_check.len(), 1);
        assert_eq!(c.risk.as_deref(), Some("A key leaves the platform."));
        // the measure texts are their own canonical product: a changed command never forks
        let bare = parse(&src.replace("  risk         = \"A key leaves the platform.\"\n", "")).unwrap();
        assert_eq!(canonical(&f), canonical(&bare));
        assert_ne!(canonical_measures(&f), canonical_measures(&bare));
        for (bad, says) in [
            ("gcloud = \"one\"", "a list of commands"),
            ("gcloud = []", "states nothing"),
            ("gcloud_check = [1]", "expected strings"),
            ("risk = \"{x}\"", "no interpolation"),
        ] {
            let e = parse(&format!("claim \"cis-gcp\" \"5.0\" \"1.5\" implements {{\n  resources = [\"a.b\"]\n  {bad}\n}}\n")).unwrap_err();
            assert!(e.msg.contains(says), "{bad}: {}", e.msg);
        }
    }

    #[test]
    fn satz_pack_uses_are_reported() {
        let f = parse("use \"packs/logsink.satz\"\nuse \"plain.yaml\"\n").unwrap();
        assert_eq!(use_paths(&f), vec!["packs/logsink.satz".to_string()]);
    }

    #[test]
    fn errors_carry_line_numbers() {
        let e = parse("params {\n  broken =\n}").unwrap_err();
        assert_eq!(e.line, 3, "{e}"); // value missing, found '}' on line 3
        let e = parse("x = ").unwrap_err();
        assert!(e.line >= 1);
    }

    #[test]
    fn hcl_passthrough_captures_body_verbatim() {
        let f = parse(concat!(
            "estate e\n",
            "hcl {\n",
            "  # brace in a comment }\n",
            "  resource \"google_storage_bucket\" \"raw\" {\n",
            "    name = \"a-}-b\"\n",
            "    lifecycle {\n",
            "      prevent_destroy = true\n",
            "    }\n",
            "    doc = <<-EOT\n",
            "      { still inside }\n",
            "    EOT\n",
            "  }\n",
            "}\n",
        ))
        .unwrap();
        assert_eq!(f.hcl_blocks.len(), 1);
        let b = &f.hcl_blocks[0];
        assert!(b.trust.is_none());
        // Every brace-bearing construct survived: the block did not end early.
        assert!(b.body.contains("prevent_destroy = true"), "{}", b.body);
        assert!(b.body.contains("{ still inside }"), "{}", b.body);
        assert!(b.body.contains("name = \"a-}-b\""), "{}", b.body);
        // …and nothing after the block leaked into it.
        assert!(!b.body.contains("estate"), "{}", b.body);
    }

    #[test]
    fn hcl_trust_carries_its_reason_and_blocks_still_follow() {
        let f = parse(concat!(
            "estate e\n",
            "hcl trust \"reviewed 2026-08 by TJ\" {\n",
            "  output \"x\" { value = 1 }\n",
            "}\n",
            "google_storage_bucket {\n",
            "  b { location = \"EU\" }\n",
            "}\n",
        ))
        .unwrap();
        assert_eq!(f.hcl_blocks.len(), 1);
        assert_eq!(f.hcl_blocks[0].trust.as_deref(), Some("reviewed 2026-08 by TJ"));
        // parsing resumed correctly after the raw block
        assert_eq!(f.items.len(), 1);
    }

    #[test]
    fn hcl_stays_usable_as_an_ordinary_identifier() {
        // `hcl` only opens a passthrough when a block (or `trust`) follows it.
        let f = parse(concat!(
            "estate e\n",
            "params {\n",
            "  hcl = \"not a block\"\n",
            "}\n",
        ))
        .unwrap();
        assert!(f.hcl_blocks.is_empty());
        assert_eq!(f.params.len(), 1);
        assert_eq!(f.params[0].0, "hcl");
    }

    #[test]
    fn unterminated_hcl_block_is_an_error() {
        let e = parse("estate e\nhcl {\n  resource \"x\" \"y\" {\n").unwrap_err();
        assert!(e.msg.contains("unterminated hcl"), "{}", e.msg);
    }

    #[test]
    fn hcl_blocks_are_collected() {
        let f = parse("estate e\nhcl {\n  output \"x\" { value = 1 }\n}\n").unwrap();
        assert_eq!(f.hcl_blocks.len(), 1);
        assert!(parse("estate e\n").unwrap().hcl_blocks.is_empty());
    }

}

#[cfg(test)]
mod empty_collection_tests {
    use super::*;

    /// An empty list param is an empty list — it used to vanish into null on
    /// the way through the (now gone) YAML twin.
    #[test]
    fn empty_list_param_stays_an_empty_list() {
        let src = "pack p\n\nparams {\n  subjects = []\n}\n\n\
                   google_org_policy_policy {\n  x {\n    name = \"c\"\n    members = subjects\n  }\n}\n";
        let f = parse(src).expect("parse");
        let c = canonical(&f);
        assert!(c.contains("subjects=[]"), "canonical must show the empty list:\n{}", c);
    }

    /// The canonical form is what drift classification compares: comments,
    /// formatting and the pack version must not move it; a param default or a
    /// resource body must.
    /// A local value is what its file writes: a changed one is a body change, which
    /// `check-presets` reports as drift, and its order in the block is no meaning.
    #[test]
    fn a_local_value_is_part_of_the_canonical_form() {
        let a = canonical_parts(&parse("pack p version \"1.0\"\nlocals {\n  x = \"a\"\n  y = 2\n}\n").unwrap());
        let b = canonical_parts(&parse("pack p version \"1.1\"\n// churn\nlocals {\n  y = 2\n  x = \"a\"\n}\n").unwrap());
        let c = canonical_parts(&parse("pack p version \"1.0\"\nlocals {\n  x = \"b\"\n  y = 2\n}\n").unwrap());
        assert_eq!(a, b);
        assert!(a.params.is_empty(), "a local value is no param");
        assert_ne!(a.body, c.body, "a changed local value is a body change");
    }

    #[test]
    fn canonical_ignores_churn_and_version_but_sees_meaning() {
        let base = "pack demo version \"1.0\"\nparams {\n  bucket_name = \"demo-audit\"\n}\ngoogle_storage_bucket {\n  b { name = bucket_name location = \"EU\" }\n}\n";
        let churn = "// note\npack demo   version \"1.1\"\n\nparams {\n\n  bucket_name = \"demo-audit\" // default\n}\n\ngoogle_storage_bucket {\n  b {\n    name     = bucket_name\n    location = \"EU\"\n  }\n}\n";
        let a = canonical_parts(&parse(base).unwrap());
        let b = canonical_parts(&parse(churn).unwrap());
        assert_eq!(a, b, "comment/format/version churn must be canonical-equal");

        let param = base.replace("\"demo-audit\"", "\"customer-audit\"");
        let c = canonical_parts(&parse(&param).unwrap());
        assert_eq!(a.body, c.body, "a default change is not a body change");
        assert_ne!(a.params, c.params);
        assert_eq!(c.params[0], ("bucket_name".to_string(), "\"customer-audit\"".to_string()));

        let body = base.replace("\"EU\"", "\"US\"");
        let d = canonical_parts(&parse(&body).unwrap());
        assert_eq!(a.params, d.params);
        assert_ne!(a.body, d.body, "a resource change is a body change");

        let deps = use_paths(&parse("estate e\nuse \"a.satz\"\ngoogle_folder { f { use \"b.satz\" } }\n").unwrap());
        assert_eq!(deps, vec!["a.satz".to_string(), "b.satz".to_string()]);
    }
}

/// One minimal file per statement keyword, each carrying that statement. Shared by the
/// tests that hold a per-statement table against `STATEMENT_KEYWORDS`.
#[cfg(test)]
pub(crate) fn statement_probe(kw: &str) -> String {
    match kw {
        "estate" => "estate e\n".into(),
        "pack" => "pack p version \"1.0\"\n".into(),
        "params" => "estate e\nparams { a = \"1\" }\n".into(),
        "inputs" => "estate e\ninputs { a = \"1\" }\n".into(),
        "locals" => "estate e\nlocals { a = \"1\" }\n".into(),
        "use" => "estate e\nuse \"p.satz\"\n".into(),
        "hcl" => "estate e\nhcl {\n  # raw\n}\n".into(),
        "claim" => "estate e\nclaim \"f\" \"1\" \"1.1\" implements {\n  resources = [\"google_x.y\"]\n}\n".into(),
        "question" => {
            "pack p version \"1.0\"\nparams { a = false }\nquestion a {\n  prompt   = \"?\"\n  reversal = edit\n  blast    = none\n}\n".into()
        }
        "action" => "estate e\naction \"a\" {\n  reason = \"no provider resource does it\"\n  run    = \"a.sh\"\n}\n".into(),
        "notice" => "pack p version \"1.0\"\nparams { a = false }\nnotice a {\n  text = \"t\"\n  run = \"satz adopt\"\n  severity = error\n}\n".into(),
        "offers" => "pack estate_map\noffers \"presets/a.satz\" {\n  when = use_a\n}\n".into(),
        "suppress" => "estate e\nsuppress google_x \"y\"\n".into(),
        "private" => "estate e\nprivate google_x.y\n".into(),
        "entries" => "pack p version \"1.0\"\nparams { xs = [] }\nentries xs {\n  key    = \"name\"\n  fields = [\"name\"]\n}\n".into(),
        "export" => "estate e\nexport \"a\" = \"1\"\n".into(),
        "interface" => "estate e\ninterface \"team-a\" {\n  export \"a\" = \"1\"\n}\n".into(),
        other => panic!("no probe for the statement `{}` — add one", other),
    }
}

#[cfg(test)]
mod inputs_tests {
    use super::*;

    /// `inputs { … }` parses like `params`: the comment above an entry is its description, a
    /// scalar or a list of scalars is its value; an object, a name twice, and a name that is
    /// also a param are refused naming both lines.
    #[test]
    fn inputs_parse_like_params_with_the_comment_as_the_description() {
        let f = parse("estate t\n\ninputs {\n  // the four-digit cost center\n  // the project is billed to\n  cost_center = \"4711\"\n  stage       = \"dev\"\n  retention   = 7\n  regions     = [\"europe-west3\"]\n}\n").unwrap();
        let names: Vec<&str> = f.inputs.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["cost_center", "stage", "retention", "regions"]);
        assert_eq!(f.inputs[0].description.as_deref(), Some("the four-digit cost center the project is billed to"));
        assert_eq!(f.inputs[1].description, None, "a blank or code line above is no description");
        assert_eq!(f.inputs[0].line, 6);
        let e = parse("estate t\ninputs {\n  x = { a = 1 }\n}\n").unwrap_err();
        assert!(e.msg.contains("`x` is an object") && e.msg.contains("bind an object as a param"), "{}", e.msg);
        let e = parse("estate t\ninputs {\n  x = [[1]]\n}\n").unwrap_err();
        assert!(e.msg.contains("a list of lists or objects"), "{}", e.msg);
        let e = parse("estate t\ninputs {\n  x = \"1\"\n  x = \"2\"\n}\n").unwrap_err();
        assert!(e.msg.contains("`x` is declared twice — line 3 and line 4"), "{}", e.msg);
        let e = parse("estate t\nparams {\n  x = \"1\"\n}\ninputs {\n  x = \"2\"\n}\n").unwrap_err();
        assert!(e.msg.contains("inputs: `x` is also a param (line 3)"), "{}", e.msg);
        let e = parse("estate t\ninputs {\n  x = \"2\"\n}\nparams {\n  x = \"1\"\n}\n").unwrap_err();
        assert!(e.msg.contains("params: `x` is also an input (line 3)"), "{}", e.msg);
        // the canonical form carries an input as a value of the contract and as structure
        let c = canonical_parts(&f);
        assert!(c.params.iter().any(|(n, _)| n == "cost_center"), "{:?}", c.params);
        assert!(c.body.contains("input(cost_center)\n"), "{}", c.body);
    }
}

/// `STATEMENT_KEYWORDS` against the parser it is taken from. The list leaves this crate:
/// `scripts/check-grammar.sh` fails on a keyword the tree-sitter grammar declares no node
/// for, so a statement missing here ships ungrammared — which is what `offers` did.
#[cfg(test)]
mod statement_set_tests {
    use super::*;

    /// The keywords the dispatch in `parse` matches on, read out of this file's own
    /// source between the two markers: every `id == "…"` guard, plus `hcl`, whose block
    /// the lexer passes on as one token. The dispatch binds the keyword as `id` and
    /// nothing else in it does — the header's `version` binds `m`, because it opens no
    /// statement.
    fn dispatched_keywords() -> std::collections::BTreeSet<String> {
        const SRC: &str = include_str!("satz.rs");
        // spelled in halves so this function's own source is not the first match
        let begin = concat!("// ---- statement ", "dispatch: one arm per STATEMENT_KEYWORDS entry");
        let end = concat!("// ---- end of the statement ", "dispatch ---");
        let (_, rest) = SRC.split_once(begin).expect("the dispatch in `parse` carries its begin marker");
        let (body, _) = rest.split_once(end).expect("the dispatch in `parse` carries its end marker");
        let mut out = std::collections::BTreeSet::new();
        if body.contains("Tok::Hcl(") {
            out.insert("hcl".to_string());
        }
        let mut rest = body;
        while let Some(at) = rest.find("id == \"") {
            rest = &rest[at + "id == \"".len()..];
            let Some(close) = rest.find('"') else { break };
            out.insert(rest[..close].to_string());
            rest = &rest[close..];
        }
        out
    }

    /// `STATEMENT_KEYWORDS` is what `parse` dispatches on, and nothing else.
    #[test]
    fn statement_keywords_are_the_parser_s_own_dispatch() {
        let derived = dispatched_keywords();
        let listed: std::collections::BTreeSet<String> = STATEMENT_KEYWORDS.iter().map(|s| s.to_string()).collect();
        assert_eq!(
            derived, listed,
            "STATEMENT_KEYWORDS and the dispatch in `parse` disagree — add the keyword to the list \
             (and a rule for it to the tree-sitter grammar, which scripts/check-grammar.sh checks)"
        );
        let mut sorted: Vec<&&str> = STATEMENT_KEYWORDS.iter().collect();
        sorted.sort();
        assert_eq!(sorted, STATEMENT_KEYWORDS.iter().collect::<Vec<_>>(), "STATEMENT_KEYWORDS is sorted");
    }

    /// Every listed keyword is a statement to the parser, not a resource block: the shape
    /// that hid `offers` from the grammar gate hides a stale entry from this list.
    #[test]
    fn every_statement_keyword_parses_as_a_statement_not_a_block() {
        for kw in STATEMENT_KEYWORDS {
            let src = statement_probe(kw);
            let f = parse(&src).unwrap_or_else(|e| panic!("`{}` probe: {}:{}", kw, e.line, e.msg));
            let as_block = f.items.iter().any(|e| match e {
                Entry::Map { key: Key::Ident(k), .. } | Entry::Attr { key: Key::Ident(k), .. } => k == kw,
                _ => false,
            });
            assert!(!as_block, "`{}` parsed as a resource block, so it is no statement", kw);
        }
    }
}

#[cfg(test)]
mod review_2026_08_29_tests {
    use super::*;

    #[test]
    fn duplicate_params_and_headers_are_errors() {
        assert!(parse("estate e\nparams { a = \"1\" a = \"2\" }\n").unwrap_err().msg.contains("declared twice"));
        // both bindings are named, so the one to delete can be read off the error
        let e = parse("estate e\nparams {\n  a = \"1\"\n}\n\nparams {\n  a = \"2\"\n}\n").unwrap_err();
        assert_eq!(e.line, 7);
        assert!(e.msg.contains("line 3 and line 7"), "{}", e.msg);
        assert!(parse("estate e\nestate f\n").unwrap_err().msg.contains("second `estate` header"));
        assert!(parse("estate e\nuse \"p\" as x as y\n").unwrap_err().msg.contains("given twice"));
    }

    #[test]
    fn malformed_numbers_are_errors_and_block_comments_lex() {
        assert!(parse("estate e\ngoogle_x { a { v = 1.2.3 } }\n").unwrap_err().msg.contains("malformed number"));
        assert!(parse("estate e\ngoogle_x { a { v = 1. } }\n").unwrap_err().msg.contains("malformed number"));
        let f = parse("estate e\n/* a block\n   comment */\ngoogle_x { a { v = 1 } }\n").unwrap();
        assert_eq!(f.items.len(), 1);
        assert!(parse("estate e\n/* never closed\n").unwrap_err().msg.contains("unterminated"));
    }

    #[test]
    fn a_repeated_key_in_one_body_is_an_error_but_resource_maps_may_repeat() {
        let e = parse("estate e\ngoogle_storage_bucket { b { name = \"x\" lifecycle_rule { action { type = \"Delete\" } } lifecycle_rule { action { type = \"Delete\" } } } }\n").unwrap_err();
        assert!(e.msg.contains("`lifecycle_rule` is given twice") && e.msg.contains("first at line 2"), "{}", e.msg);
        let e = parse("estate e\ngoogle_storage_bucket { b { name = \"x\"\n name = \"y\" } }\n").unwrap_err();
        assert!(e.msg.contains("`name` is given twice"), "{}", e.msg);
        parse("estate e\ngoogle_org_policy_policy { a { name = \"a\" } }\ngoogle_org_policy_policy { b { name = \"b\" } }\n").expect("two groups of one resource type are one map");
        parse("estate e\ngoogle_folder { a { display_name = \"A\" } b { display_name = \"B\" } }\n").expect("different labels");
    }

    // ---- `offers` ---------------------------------------------------------

    #[test]
    fn the_map_offers_packs_in_file_order_and_nothing_else_may() {
        let map = "pack estate_map version \"1.0\"\n\nparams {\n  use_a = true\n}\n\noffers \"presets/a.satz\" {\n  when     = use_a\n  phase    = \"\"\"first\nsecond\"\"\"\n  block    = \"google_essential_contacts_contact\"\n  excludes = [\"presets/b.satz\"]\n}\n\noffers \"presets/b.satz\" {\n  when    = use_a\n  by_hand = \"why\"\n}\n";
        let f = parse(map).unwrap();
        assert_eq!(f.offers.len(), 2);
        let a = &f.offers[0];
        assert_eq!((a.path.as_str(), a.when.as_deref(), a.phase.as_deref()), ("presets/a.satz", Some("use_a"), Some("first\nsecond")));
        assert_eq!(a.block.as_deref(), Some("google_essential_contacts_contact"));
        assert_eq!(a.excludes, vec!["presets/b.satz".to_string()]);
        assert_eq!(f.offers[1].by_hand.as_deref(), Some("why"));
        assert!(f.items.is_empty(), "an entry is no resource map");
        // the order is the adoption order: swapping two entries is a change
        let swapped = map.replacen("presets/a.satz\" {", "presets/c.satz\" {", 1);
        assert_ne!(canonical_offers(&f), canonical_offers(&parse(&swapped).unwrap()));
        assert_eq!(canonical(&f), canonical(&parse(&swapped).unwrap()), "an entry writes nothing");
        // anywhere but the map it is refused
        let e = parse("pack other version \"1.0\"\n\noffers \"presets/a.satz\" {\n  when = x\n}\n").unwrap_err();
        assert!(e.msg.contains("belongs in the map"), "{}", e.msg);
        let e = parse("estate e\n\noffers \"presets/a.satz\" {\n  when = x\n}\n").unwrap_err();
        assert!(e.msg.contains("belongs in the map"), "{}", e.msg);
        // an unknown key, and a line in two places
        let e = parse("pack estate_map\n\noffers \"presets/a.satz\" {\n  gate = x\n}\n").unwrap_err();
        assert!(e.msg.contains("the keys are when"), "{}", e.msg);
        // `block` names a resource type map, never a node of the estate
        let e = parse("pack estate_map\n\noffers \"presets/a.satz\" {\n  block = \"google_folder.infra_folder\"\n}\n").unwrap_err();
        assert!(e.msg.contains("a pack is used at the top level"), "{}", e.msg);
        let e = parse("pack estate_map\n\noffers \"presets/a.satz\" {\n  block = \"b\"\n  by_hand = \"why\"\n}\n").unwrap_err();
        assert!(e.msg.contains("no phase and no block"), "{}", e.msg);
    }

    // ---- `notice` ---------------------------------------------------------

    #[test]
    fn a_notice_travels_with_its_false_param_and_emits_nothing() {
        let pack = "pack p version \"1.0\"\n\nparams {\n  p_adopted = false\n}\n\nnotice p_adopted {\n  text     = \"Adopt what exists.\"\n  run      = \"satz adopt <estate> --execute --import\"\n  severity = error\n}\n";
        let f = parse(pack).unwrap();
        assert_eq!(f.notices.len(), 1);
        let n = &f.notices[0];
        assert_eq!((n.param.as_str(), n.severity), ("p_adopted", Severity::Error));
        assert!(f.items.is_empty(), "a notice is no resource map");
        // the notice and its param are outside what the pack writes
        let bare = parse("pack p version \"1.0\"\n").unwrap();
        assert_eq!(canonical(&f), canonical(&bare), "a notice writes nothing");
        let reworded = parse(&pack.replace("Adopt what exists.", "Adopt it.")).unwrap();
        assert_ne!(canonical_notices(&f), canonical_notices(&reworded));
        // the param: declared here, `false`, asked by no question
        let e = parse("pack p\n\nnotice x {\n  text = \"t\"\n  run = \"r\"\n}\n").unwrap_err();
        assert!(e.msg.contains("no param of that name"), "{}", e.msg);
        let e = parse(&pack.replace("p_adopted = false", "p_adopted = true")).unwrap_err();
        assert!(e.msg.contains("declared `false`"), "{}", e.msg);
        let asked = format!("{}\nquestion p_adopted {{\n  prompt = \"?\"\n  reversal = edit\n  blast = none\n}}\n", pack);
        assert!(parse(&asked).unwrap_err().msg.contains("no customer decision"));
        // only in a pack, once, with its two texts
        let e = parse(&pack.replace("pack p version \"1.0\"", "estate e")).unwrap_err();
        assert!(e.msg.contains("belongs in a pack"), "{}", e.msg);
        let twice = format!("{}\nnotice p_adopted {{\n  text = \"t\"\n  run = \"r\"\n}}\n", pack);
        assert!(parse(&twice).unwrap_err().msg.contains("declared twice"));
        assert!(parse(&pack.replace("  run      = \"satz adopt <estate> --execute --import\"\n", "")).unwrap_err().msg.contains("run = "));
        // the severity: one of three words, `warning` when the pack declares none, and
        // the phase it replaced names the edit rather than being read again
        assert!(parse(&pack.replace("severity = error", "severity = blocking")).unwrap_err().msg.contains("error, warning and info"));
        assert!(parse(&pack.replace("severity = error", "before = apply")).unwrap_err().msg.contains("write `severity = error`"));
        assert!(parse(&pack.replace("severity = error", "when = apply")).unwrap_err().msg.contains("the keys are"));
        let unsaid = parse(&pack.replace("  severity = error\n", "")).unwrap();
        assert_eq!(unsaid.notices[0].severity, Severity::Warning, "a message nobody rated is said and waited for by nothing");
        assert_ne!(canonical_notices(&f), canonical_notices(&unsaid), "the severity is part of what a pack declares");
    }

    #[test]
    fn all_takes_under_a_folder_or_project_and_private_names_one_resource() {
        let f = parse("estate e\nexport \"team\" = all google_project under google_folder.team_a description \"d\"\nprivate google_storage_bucket.logs\n").unwrap();
        assert_eq!(f.exports[0].value, ExportValue::All("google_project".into()));
        assert_eq!(f.exports[0].under.as_deref(), Some("google_folder.team_a"));
        assert_eq!(f.exports[0].description.as_deref(), Some("d"));
        assert_eq!(f.privates, [PrivateDecl { address: "google_storage_bucket.logs".into(), line: 3 }]);
        let e = parse("estate e\nexport \"x\" = all google_project under google_storage_bucket.b\n").unwrap_err();
        assert!(e.msg.contains("names a folder or a project"), "{}", e.msg);
        let e = parse("estate e\nprivate google_storage_bucket.logs\nprivate google_storage_bucket.logs\n").unwrap_err();
        assert!(e.msg.contains("written twice"), "{}", e.msg);
        let e = parse("estate e\nprivate bucket.logs\n").unwrap_err();
        assert!(e.msg.contains("google_<type>.<label>"), "{}", e.msg);
        // a pack's drift sees both
        let a = canonical_parts(&parse("estate e\nexport \"x\" = all google_project\n").unwrap());
        let b = canonical_parts(&parse("estate e\nexport \"x\" = all google_project under google_folder.f\n").unwrap());
        assert_ne!(a, b);
        let c = canonical_parts(&parse("estate e\nprivate google_storage_bucket.logs\n").unwrap());
        assert_ne!(canonical_parts(&parse("estate e\n").unwrap()), c);
    }

    #[test]
    fn each_parses_and_its_canonical_form_carries_it() {
        let f = parse("estate e\ngoogle_x {\n  each xs by name {\n    a = \"{each.name}\"\n    b = each.size\n  }\n}\n").unwrap();
        let Entry::Map { body, .. } = &f.items[0] else { panic!("{:?}", f.items) };
        let Entry::Each { list, key, when, body, line, .. } = &body[0] else { panic!("{:?}", body) };
        assert_eq!((list.as_str(), key.as_str(), *line), ("xs", "name", 3));
        assert_eq!(when, &None);
        assert_eq!(body.len(), 2);
        let Entry::Attr { value: Value::Str(parts), .. } = &body[0] else { panic!() };
        assert_eq!(parts, &[StrPart::Param("each.name".into())]);
        let with = canonical_parts(&f);
        let without = canonical_parts(&parse("estate e\ngoogle_x {\n  name {\n    a = \"x\"\n  }\n}\n").unwrap());
        assert_ne!(with, without);
        let e = parse("estate e\ngoogle_x {\n  each xs by name\n}\n").unwrap_err();
        assert!(e.msg.contains("'{' after `each <list> by <field>`"), "{}", e.msg);
    }

    #[test]
    fn each_when_parses_and_only_a_written_when_moves_the_canonical_form() {
        let src = "estate e\ngoogle_x {\n  each xs by name when budget {\n    a = each.budget\n  }\n}\n";
        let f = parse(src).unwrap();
        let Entry::Map { body, .. } = &f.items[0] else { panic!("{:?}", f.items) };
        let Entry::Each { when, .. } = &body[0] else { panic!("{:?}", body) };
        assert_eq!(when, &Some(EachWhen { field: "budget".into(), not: false }));
        let negated = parse(&src.replace("when budget", "when not budget")).unwrap();
        let Entry::Map { body: nb, .. } = &negated.items[0] else { panic!() };
        let Entry::Each { when, .. } = &nb[0] else { panic!() };
        assert_eq!(when, &Some(EachWhen { field: "budget".into(), not: true }));
        assert_ne!(canonical_parts(&negated), canonical_parts(&f));
        // a field named `not`
        let named_not = parse(&src.replace("when budget", "when not")).unwrap();
        let Entry::Map { body: nn, .. } = &named_not.items[0] else { panic!() };
        let Entry::Each { when, .. } = &nn[0] else { panic!() };
        assert_eq!(when, &Some(EachWhen { field: "not".into(), not: false }));
        let plain = canonical_parts(&parse("estate e\ngoogle_x {\n  each xs by name {\n    a = each.budget\n  }\n}\n").unwrap());
        assert_ne!(canonical_parts(&f), plain);
        assert!(plain.body.contains("each(xs|name){"), "{}", plain.body);
        let e = parse("estate e\ngoogle_x {\n  each xs by name when {\n  }\n}\n").unwrap_err();
        assert!(e.msg.contains("expected the field an entry must carry"), "{}", e.msg);
    }

    #[test]
    fn entries_generated_reads_fields_and_random_characters_and_nothing_else() {
        let head = "pack p\nparams {\n  xs = []\n}\nentries xs {\n  key      = \"name\"\n  fields   = [\"name\", \"id\", \"tier\"]\n";
        let f = parse(&format!("{}  generated = {{ id = \"d{{random4}}-{{each.name}}\" }}\n}}\n", head)).unwrap();
        assert_eq!(f.requests[0].generated, [("id".to_string(), "d{random4}-{each.name}".to_string())]);
        assert_eq!(
            generated_parts("d{random4}-{each.name}").unwrap(),
            [GeneratedPart::Lit("d".into()), GeneratedPart::Random(4), GeneratedPart::Lit("-".into()), GeneratedPart::Field("name".into())]
        );
        let generated = canonical_parts(&f);
        assert!(generated.body.contains("request-generated(xs|[id=d{random4}-{each.name}])"), "{}", generated.body);
        for (body, msg) in [
            ("  generated = { size = \"{random4}\" }\n", "generated `size` is no field"),
            ("  generated = { name = \"{random4}\" }\n", "the key `name` is not generated"),
            ("  generated = { id = \"{each.name}\" }\n", "draws nothing"),
            ("  generated = { id = \"{random0}\" }\n", "N from 1 to 16"),
            ("  generated = { id = \"{customer}\" }\n", "neither `{each.<field>}` nor `{random<N>}`"),
            ("  generated = { id = \"{random4}-{each.size}\" }\n", "reads `each.size`, which is no other field"),
            ("  generated = { id = \"{random4}-{each.tier}\" }\n  defaults = { tier = \"a\" }\n", "takes a default or is generated itself"),
            ("  generated = { id = \"{random4}\" }\n  defaults = { id = \"a\" }\n", "takes a default and is generated"),
        ] {
            let e = parse(&format!("{}{}}}\n", head, body)).unwrap_err();
            assert!(e.msg.contains(msg), "{} — {}", msg, e.msg);
        }
    }

    #[test]
    fn entries_defaults_parse_and_name_a_field_that_is_not_the_key() {
        let f = parse("pack p\nparams {\n  xs = []\n}\nentries xs {\n  key      = \"name\"\n  fields   = [\"name\", \"apis\"]\n  defaults = { apis = [\"a\"] }\n}\n").unwrap();
        assert_eq!(f.requests[0].defaults.len(), 1);
        assert_eq!(f.requests[0].defaults[0].0, "apis");
        for (body, msg) in [
            ("  defaults = { size = 1 }\n", "the default of `size` is no field's"),
            ("  defaults = { name = \"x\" }\n", "the key `name` has no default"),
        ] {
            let src = format!("pack p\nparams {{\n  xs = []\n}}\nentries xs {{\n  key      = \"name\"\n  fields   = [\"name\", \"apis\"]\n{}}}\n", body);
            let e = parse(&src).unwrap_err();
            assert!(e.msg.contains(msg), "{}", e.msg);
        }
    }

    /// A default reads another field of the entry as `each.<field>`: a field the entry
    /// carries as written, never the field itself, a field the entries do not have, or a
    /// field that takes a default of its own.
    #[test]
    fn entries_default_reads_a_field_of_the_entry() {
        let f = parse("pack p\nparams {\n  xs = []\n}\nentries xs {\n  key      = \"name\"\n  fields   = [\"name\", \"title\"]\n  defaults = { title = each.name }\n}\n").unwrap();
        assert_eq!(default_reads_field(&f.requests[0].defaults[0].1), Some("name"));
        for (body, msg) in [
            ("  defaults = { title = each.size }\n", "reads `each.size`, which is no field's"),
            ("  defaults = { title = each.title }\n", "reads the field itself"),
            ("  defaults = { title = each.apis apis = [] }\n", "reads `apis`, which takes a default itself"),
        ] {
            let src = format!("pack p\nparams {{\n  xs = []\n}}\nentries xs {{\n  key      = \"name\"\n  fields   = [\"name\", \"title\", \"apis\"]\n{}}}\n", body);
            let e = parse(&src).unwrap_err();
            assert!(e.msg.contains(msg), "{}", e.msg);
        }
    }

    /// At the top level `each` holds interface blocks, named from the entry; the canonical
    /// form carries it; anything else inside it, and a name that reads no field, is refused.
    #[test]
    fn each_as_parses_and_only_a_written_label_moves_the_canonical_form() {
        let plain = parse("pack p version \"1\"\ngoogle_pubsub_topic {\n  each topics by name {\n    name = \"{each.name}\"\n  }\n}\n").unwrap();
        let labelled = parse("pack p version \"1\"\ngoogle_pubsub_topic {\n  each topics by name as \"{each.name}_dlq\" when sub {\n    name = \"{each.name}\"\n  }\n}\n").unwrap();
        let Entry::Map { body, .. } = &labelled.items[0] else { panic!("{:?}", labelled.items) };
        let Entry::Each { label, when, .. } = &body[0] else { panic!("{:?}", body) };
        assert_eq!(label.as_deref(), Some(&[StrPart::Param("each.name".into()), StrPart::Lit("_dlq".into())][..]));
        assert_eq!(when.as_ref().map(|w| (w.field.as_str(), w.not)), Some(("sub", false)));
        assert!(canonical(&labelled).contains("|as:"), "{}", canonical(&labelled));
        assert!(!canonical(&plain).contains("|as:"), "{}", canonical(&plain));
        let e = parse("pack p version \"1\"\ngoogle_pubsub_topic {\n  each topics by name as dlq {\n  }\n}\n").unwrap_err();
        assert!(e.msg.contains("as: expected the label"), "{}", e.msg);
    }

    #[test]
    fn a_condition_stands_on_an_attribute_and_on_a_block() {
        let src = "pack p version \"1\"\ngoogle_storage_bucket {\n  b {\n    name = \"n\"\n    force_destroy = true when not keep\n    encryption when use_key {\n      default_kms_key_name = key\n    }\n    lifecycle_rule first when each.rule {\n    }\n  }\n  extra when want {\n    name = \"x\"\n  }\n}\n";
        let f = parse(src).unwrap();
        let Entry::Map { body: types, .. } = &f.items[0] else { panic!() };
        let Entry::Map { body, .. } = &types[0] else { panic!("{:?}", types) };
        assert!(matches!(&body[0], Entry::Attr { .. }));
        let cond = |e: &Entry| match e {
            Entry::When { cond, entry, .. } => (cond.name.clone(), cond.not, matches!(entry.as_ref(), Entry::Map { .. })),
            other => panic!("no condition: {:?}", other),
        };
        assert_eq!(cond(&body[1]), ("keep".to_string(), true, false));
        assert_eq!(cond(&body[2]), ("use_key".to_string(), false, true));
        assert_eq!(cond(&body[3]), ("each.rule".to_string(), false, true));
        assert_eq!(cond(&types[1]), ("want".to_string(), false, true));
        assert!(canonical(&f).contains("when(!keep){") && canonical(&f).contains("when(use_key){"), "{}", canonical(&f));
    }

    /// `when` after a value is a condition only where no `{` or `=` follows its name:
    /// a map keyed `when`, and an attribute named `when`, read as they always did.
    #[test]
    fn a_key_named_when_is_still_a_key() {
        let f = parse("pack p version \"1\"\nblock {\n  a = 1\n  when x {\n    b = 2\n  }\n  c = 3\n  when = 4\n}\n").unwrap();
        let Entry::Map { body, .. } = &f.items[0] else { panic!() };
        assert!(matches!(&body[0], Entry::Attr { .. }), "{:?}", body);
        assert!(matches!(&body[1], Entry::Map { key: Key::Ident(k), name: Some(_), .. } if k == "when"), "{:?}", body);
        assert!(matches!(&body[2], Entry::Attr { .. }));
        assert!(matches!(&body[3], Entry::Attr { key: Key::Ident(k), .. } if k == "when"), "{:?}", body);
        let e = parse("pack p version \"1\"\nblock {\n  a = 1 when a.b\n}\n").unwrap_err();
        assert!(e.msg.contains("when: expected a param"), "{}", e.msg);
    }

    #[test]
    fn each_at_the_top_level_writes_interfaces() {
        let f = parse("pack p\neach xs by name {\n  interface \"{each.name}-api\" {\n    export \"a\" = \"${{google_x.{each.name}.id}}\"\n  }\n}\n").unwrap();
        assert_eq!(f.interfaces.len(), 1);
        let i = &f.interfaces[0];
        assert_eq!(i.name, "{each.name}-api");
        let e = i.each.as_ref().expect("an each");
        assert_eq!((e.list.as_str(), e.key.as_str(), e.line), ("xs", "name", 2));
        assert_eq!(e.name, [StrPart::Param("each.name".into()), StrPart::Lit("-api".into())]);
        let plain = parse("pack p\ninterface \"x-api\" {\n  export \"a\" = \"${{google_x.x.id}}\"\n}\n").unwrap();
        assert_ne!(canonical_parts(&f), canonical_parts(&plain));
        for (src, says) in [
            ("each xs by name {\n  google_x {\n  }\n}\n", "holds `interface` blocks"),
            ("each xs by name {\n}\n", "writes nothing"),
            ("each xs by name {\n  interface \"fixed\" {\n  }\n}\n", "reads the entry"),
            ("each xs by name {\n  interface \"{p}-{each.name}\" {\n  }\n}\n", "a param is no part of it"),
        ] {
            let e = parse(&format!("pack p\n{}", src)).unwrap_err();
            assert!(e.msg.contains(says), "{}: {}", src, e.msg);
        }
        // `each` alone is still a key
        assert!(parse("estate e\neach {\n  a = 1\n}\n").is_ok());
    }

    #[test]
    fn an_entries_statement_names_its_list_its_key_and_its_fields() {
        let f = parse("pack p version \"1.0\"\nparams { subnets = [] }\nentries subnets {\n  key         = \"name\"\n  fields      = [\"name\", \"cidr\"]\n  description = \"A subnet\"\n}\n").unwrap();
        assert_eq!(
            f.requests,
            [RequestDecl { param: "subnets".into(), key: "name".into(), fields: vec!["name".into(), "cidr".into()], patterns: vec![], defaults: vec![], generated: vec![], description: Some("A subnet".into()), line: 3 }]
        );
        let refused = |src: &str, needle: &str| {
            let e = parse(src).unwrap_err();
            assert!(e.msg.contains(needle), "wanted `{}` in: {}", needle, e.msg);
        };
        refused("pack p\nentries s {\n  fields = [\"a\"]\n}\n", "`key` names the field");
        refused("pack p\nentries s {\n  key = \"a\"\n}\n", "`fields` lists every field");
        refused("pack p\nentries s {\n  key = \"b\"\n  fields = [\"a\"]\n}\n", "the key `b` is not among the fields");
        refused("pack p\nentries s {\n  key = \"a\"\n  fields = [\"a\", \"a\"]\n}\n", "named twice");
        // a pattern per field: a regular expression, of a declared field, once
        let f = parse("pack p\nentries s {\n  key = \"a\"\n  fields = [\"a\", \"b\"]\n  patterns = { b = \"[^@]+@[^@]+\" }\n}\n").unwrap();
        assert_eq!(f.requests[0].patterns, [("b".to_string(), "[^@]+@[^@]+".to_string())]);
        let without = parse("pack p\nentries s {\n  key = \"a\"\n  fields = [\"a\", \"b\"]\n}\n").unwrap();
        assert_ne!(canonical_parts(&f), canonical_parts(&without), "a pattern is part of the pack's canonical form");
        refused("pack p\nentries s {\n  key = \"a\"\n  fields = [\"a\"]\n  patterns = { c = \"x\" }\n}\n", "the pattern of `c` is no field's");
        refused("pack p\nentries s {\n  key = \"a\"\n  fields = [\"a\"]\n  patterns = { a = \"(\" }\n}\n", "is no regular expression");
        refused("pack p\nentries s {\n  key = \"a\"\n  fields = [\"a\"]\n  patterns = { a = \"x\" a = \"y\" }\n}\n", "");
        refused("pack p\nentries s {\n  key = \"a\"\n  fields = [\"a\"]\n  size = 3\n}\n", "unexpected entry");
        let a = canonical_parts(&parse("pack p\nentries s {\n  key = \"a\"\n  fields = [\"a\"]\n}\n").unwrap());
        let b = canonical_parts(&parse("pack p\nentries s {\n  key = \"a\"\n  fields = [\"a\", \"b\"]\n}\n").unwrap());
        assert_ne!(a, b);
    }

}

/// What the lexer and the parser say and read at the edges: an input's description, the
/// strings of an `hcl { … }` body, a number's end, a byte-order mark, and a message that
/// names what was found as the author wrote it.
#[cfg(test)]
mod reading_tests {
    use super::*;

    fn descriptions(src: &str) -> Vec<(String, Option<String>)> {
        parse(src).unwrap().inputs.into_iter().map(|i| (i.name, i.description)).collect()
    }

    #[test]
    fn an_input_s_description_is_the_line_comments_that_end_on_the_line_before_it() {
        let d = descriptions("estate e\ninputs {\n  // the workload\n  # served\n  workload = \"shop\"\n  stage = \"dev\" // trailing\n  plain = 1\n\n  // apart\n\n  far = 2\n  /* block */\n  blocked = 3\n}\n");
        assert_eq!(
            d,
            vec![
                ("workload".to_string(), Some("the workload served".to_string())),
                ("stage".to_string(), None),
                ("plain".to_string(), None),
                ("far".to_string(), None),
                ("blocked".to_string(), None),
            ]
        );
    }

    /// The comment belongs to the token after it, not to the line under it: the same
    /// tokens in another layout carry the same descriptions.
    #[test]
    fn an_input_s_description_does_not_depend_on_what_shares_its_line() {
        // the comment stands before `inputs`, so it describes no input — wherever the
        // first input is written
        for src in [
            "estate e\n// the workload served\ninputs { workload = \"shop\"\n}\n",
            "estate e\n// the workload served\ninputs {\n  workload = \"shop\"\n}\n",
            "estate e\n// the workload served\ninputs\n{\nworkload\n=\n\"shop\" }\n",
        ] {
            assert_eq!(descriptions(src), vec![("workload".to_string(), None)], "{}", src);
        }
        // and one before the input describes it, whatever follows the name
        for src in [
            "estate e\ninputs {\n// the workload served\nworkload = \"shop\" }\n",
            "estate e\ninputs {\n    // the workload served\n  workload\n  = \"shop\"\n}\n",
        ] {
            assert_eq!(descriptions(src), vec![("workload".to_string(), Some("the workload served".to_string()))], "{}", src);
        }
        // the description is part of what the file writes
        let with = parse("estate e\ninputs {\n  // d\n  a = 1\n}\n").unwrap();
        let without = parse("estate e\ninputs {\n  a = 1\n}\n").unwrap();
        assert_ne!(canonical(&with), canonical(&without));
    }

    fn hcl_body(src: &str) -> String {
        let f = parse(src).unwrap_or_else(|e| panic!("{}\n{}", e, src));
        assert_eq!(f.hcl_blocks.len(), 1, "{}", src);
        assert!(f.items.is_empty(), "nothing but the block: {:?}", f.items);
        f.hcl_blocks[0].body.clone()
    }

    #[test]
    fn a_brace_inside_an_hcl_string_or_its_template_sequence_does_not_count() {
        for inner in [
            r#"a = "${replace("x", "}", "")}""#,
            r#"a = "${replace("x", "{", "")}""#,
            r#"a = "}" "#,
            r#"a = "$${not} %%{not} }" "#,
            r#"a = "%{ if x == "}" }yes%{ endif }""#,
            r#"a = "${ { k = "}" }["k"] }""#,
            r#"a = "${"${"}"}"}""#,
            r#"a = "\"}" "#,
        ] {
            let src = format!("estate e\nhcl trust \"reviewed\" {{\n  locals {{\n    {}\n  }}\n}}\n", inner);
            assert!(hcl_body(&src).contains(inner), "{}", inner);
        }
        // a heredoc is verbatim to its closing tag, braces and quotes included
        let src = "estate e\nhcl {\n  locals {\n    a = <<-EOT\n      } \" ${x\n    EOT\n  }\n}\n";
        assert!(hcl_body(src).contains("} \" ${x"));
        // the line after the block is still counted right
        let f = parse("estate e\nhcl {\n  a = \"${f(\"}\")}\"\n}\nparams {\n  p = 1\n}\n").unwrap();
        assert_eq!(f.params[0].2, 6);
    }

    #[test]
    fn an_hcl_string_that_does_not_end_is_named_at_its_line() {
        let e = parse("estate e\nhcl {\n  a = \"${f(\n").unwrap_err();
        assert_eq!(e.line, 3, "{}", e.msg);
        assert!(e.msg.contains("unterminated template sequence in a string inside an hcl block"), "{}", e.msg);
        let e = parse("estate e\nhcl {\n  a = \"x\n}\n").unwrap_err();
        assert_eq!((e.line, e.msg.as_str()), (3, "unterminated string inside an hcl block"));
    }

    #[test]
    fn a_number_ends_where_a_word_cannot_go_on() {
        for (src, shown) in [("p = [1e5]", "1e5"), ("p = 10m", "10m"), ("p = 1_000", "1_000"), ("p = -2x.y", "-2x.y"), ("p = 1.5e3", "1.5e3"), ("p = 0x1F", "0x1F")] {
            let e = parse(&format!("estate e\nparams {{\n  {}\n}}\n", src)).unwrap_err();
            assert_eq!(e.line, 3, "{}", src);
            assert!(e.msg.starts_with(&format!("malformed number `{}` — a number is digits with at most one `.` and a leading `-`", shown)), "{}: {}", src, e.msg);
        }
        // a param named `e5` after a number is two items only where something separates them
        let f = parse("estate e\nparams {\n  e5 = 2\n  p = [1 e5, 1.5, -1]\n}\n").unwrap();
        assert_eq!(f.params[1].1, Value::List(vec![Value::Num("1".into()), Value::Ref("e5".into()), Value::Num("1.5".into()), Value::Num("-1".into())]));
    }

    #[test]
    fn a_byte_order_mark_is_read_past_at_the_start_and_named_anywhere_else() {
        let plain = "estate e\nparams {\n  p = 1\n}\n";
        let marked = format!("\u{feff}{}", plain);
        assert_eq!(canonical(&parse(&marked).unwrap()), canonical(&parse(plain).unwrap()));
        // the formatter writes the file without it, once
        assert_eq!(crate::fmt::format(&marked).unwrap(), plain);
        assert!(!crate::fmt::is_formatted(&marked).unwrap());
        let e = parse("estate e\n\u{feff}params {\n}\n").unwrap_err();
        assert_eq!(e.line, 2);
        assert!(e.msg.starts_with("a byte-order mark (U+FEFF) inside the file"), "{}", e.msg);
        let e = parse("estate e\n\u{0}\n").unwrap_err();
        assert_eq!(e.msg, "unexpected character U+0000");
    }

    /// A message names what stands there the way the author wrote it. None carries Rust's
    /// debug form of a token.
    #[test]
    fn a_message_says_the_token_as_it_is_written() {
        for (src, line, msg) in [
            ("estate e\ngoogle_folder {\n  f {\n    display_name == \"x\"\n  }\n}\n", 4, "expected a value, found `=`"),
            ("estate e\ngoogle_folder {\n  f {\n    display_name =\n  }\n}\n", 5, "expected a value, found `}`"),
            ("estate e\nparams {\n  p =", 3, "expected a value, found the end of the file"),
            ("estate e\n}\n", 2, "unexpected `}` at top level"),
            ("estate e\ngoogle_folder {\n  ]\n}\n", 3, "unexpected `]` in block"),
            ("estate e\nuse google_folder\n", 2, "use: expected a path string, found `google_folder`"),
            ("estate e\nuse \"a.satz\" when \"b\"\n", 2, "use ... when: expected param name, found `\"b\"`"),
            ("estate e\ngoogle_folder {\n  labels = { use = \"batch\" }\n}\n", 3, "use: expected a path string, found `=`"),
            ("estate e\nparams {\n  p = \"a\\tb\"\n}\n", 3, "unknown escape `\\t` — a string reads `\\n`, `\\\"` and `\\\\`; write a backslash as `\\\\`"),
            ("estate e\nparams {\n  = 1\n}\n", 3, "params: expected name or '}', found `=`"),
            ("estate e\nparams p\n", 2, "expected '{' after params but found `p`"),
            ("estate e\nsuppress 5 \"x\"\n", 2, "suppress: expected a resource type, found `5`"),
            ("estate e\nexport 5\n", 2, "export: expected a quoted name, found `5`"),
        ] {
            let e = parse(src).unwrap_err();
            assert_eq!((e.line, e.msg.as_str()), (line, msg), "{}", src);
        }
        let e = parse("pack p\nparams { n = false }\nnotice n {\n  text = \"t\"\n  bogus { x = 1 }\n}\n").unwrap_err();
        assert!(e.msg.starts_with("notice n: unexpected entry `bogus { … }` — the keys are"), "{}", e.msg);
        let e = parse("pack p\nparams { n = false }\nnotice n {\n  text = \"t\"\n  bogus = [1]\n}\n").unwrap_err();
        assert!(e.msg.starts_with("notice n: unexpected entry `bogus = [ … ]` — the keys are"), "{}", e.msg);
    }

    /// No error text is composed from a debug form: the source of this file and of the
    /// pipeline holds no `{:?}` outside the tests.
    #[test]
    fn no_message_is_composed_from_a_debug_form() {
        for (name, src) in [("satz.rs", include_str!("satz.rs")), ("pipeline.rs", include_str!("pipeline.rs"))] {
            let marker = concat!("#[cfg(", "test)]");
            let code = src.split(marker).next().unwrap();
            let debug = concat!("{", ":?}");
            let hits: Vec<usize> = code.lines().enumerate().filter(|(_, l)| l.contains(debug) && (l.contains("err(") || l.contains("format!"))).map(|(n, _)| n + 1).collect();
            assert!(hits.is_empty(), "{}: a message written with a debug form at line(s) {:?}", name, hits);
        }
    }

    /// The printer asks this before it writes a key bare.
    #[test]
    fn a_statement_keyword_is_a_key_only_where_the_parser_reads_it_as_one() {
        assert!(bare_word_is_a_key("labels", false, false) && bare_word_is_a_key("each", false, true));
        assert!(!bare_word_is_a_key("use", false, false), "`use = …` in a body is a use statement");
        assert!(!bare_word_is_a_key("hcl", false, true), "`hcl {{ … }}` is raw HCL anywhere");
        assert!(bare_word_is_a_key("action", false, false), "`action = \"allow\"` is a firewall rule's argument");
        for kw in ["params", "inputs", "locals"] {
            assert!(!bare_word_is_a_key(kw, true, true), "`{} {{ … }}` at the top level is the statement", kw);
        }
        assert!(!bare_word_is_a_key("use", true, false) && !bare_word_is_a_key("estate", true, false));
    }
}
