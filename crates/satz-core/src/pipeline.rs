//! Stage B pipeline: Satz sources → per-file `Fragment`s → `algebra::fold` →
//! emission from `Folded`. (docs/stage-b.md is the plan of record.)
//!
//! Per-file fragments need parameters with real scoping, which Satz has: a pack
//! parses standalone. Params resolve here, in the front-end; the fold never sees
//! a parameter, only canonical bodies.
//!
//! v0 (increment I0) covers: param resolution (pack defaults, user of the pack
//! wins), `use` recursion (one Fragment per source file), the `folder` tree,
//! entity and grant bodies. Emission is a minimal deterministic rendering —
//! byte-parity with the walk emitter is increment I1+ and is gated by the
//! differential harness, not by this module's tests.

use crate::algebra::{fold, Body, Entity, Folded, Fragment, GrantEdge, TypeTable, Rendering};
use crate::satz::{self, Entry, File, Key, StrPart, Value};
use crate::{Address, MergeClass, Scope, Span};
use std::collections::BTreeMap;

mod named;
mod param_kind;
mod position;
pub use named::{bound_name as named_bound_name, named_use_params, reads_of_value as value_reads, refused_in_named, NamedUse};
use named::{NamedBindings, NamedPack};
pub use param_kind::{AttrType, ParamUses, Shape};
use param_kind::{map_seg, Seg};
use position::Position;

/// How a source-level mapping key becomes a Terraform type. Schema-driven in
/// production (the harness/bin supplies it); explicit tables in tests. Returning
/// `None` marks the key as config-layer (terraform/providers/…) — not an entity.
pub trait TypeResolver {
    fn resolve(&self, key: &str) -> Option<ResolvedType>;

    /// The keys the provider schema names in one body of `tf_type`: `path` empty is the
    /// resource's own body, each further element a block key one level down
    /// (`["spec", "rules"]`). `None` where the schema has no such type or no such
    /// block — a level with no schema gets no verdict, and the walk checks nothing
    /// there.
    fn body_keys(&self, tf_type: &str, path: &[&str]) -> Option<BodyKeys>;

    /// The type of attribute `key` in one body of `tf_type` (`path` as for
    /// [`TypeResolver::body_keys`]). `None` where the schema has no such attribute — a
    /// block, an unknown key — and from a resolver that carries no types.
    fn attribute_type(&self, _tf_type: &str, _path: &[&str], _key: &str) -> Option<AttrType> {
        None
    }

    /// The type of one parameter of a managed organization policy constraint
    /// (`iam.managed.disableServiceAccountApiKeyCreation`, `allowedServices`): the JSON in a
    /// rule's `parameters`, which the provider types as a string.
    fn constraint_parameter(&self, _constraint: &str, _parameter: &str) -> Option<AttrType> {
        None
    }
}

/// One body level as the schema names it: the keys that open a nested block, and the
/// keys that carry a value. The walk needs both apart — it descends into a block and
/// stops at an attribute, whose own content is data (`labels`, a JSON string) and not
/// the schema's to judge.
#[derive(Debug, Clone, Default)]
pub struct BodyKeys {
    pub blocks: std::collections::BTreeSet<String>,
    pub attributes: std::collections::BTreeSet<String>,
}

impl BodyKeys {
    fn knows(&self, key: &str) -> bool {
        self.blocks.contains(key) || self.attributes.contains(key)
    }
}

/// Keys a resource body carries that no provider schema names, and what each one is.
/// Everything else is checked against the schema, so this list is the whole of what
/// satz adds to a resource type's own vocabulary:
///
/// - `"import-id"` — the live id `satz adopt --execute` writes back; it becomes an
///   `import` block, never an attribute.
/// - `private = true` — keeps the resource out of the interface: `export … = all <type>`
///   skips it, and an export that names it is refused. Never written.
/// - `lifecycle` and `provider` — the two Terraform meta-arguments satz writes from a
///   body; they belong to no resource schema. `depends_on` is not among them: satz
///   derives the ordering a plan needs itself.
/// - `project_service` on a project — the list of APIs satz turns into
///   `google_project_service` resources beside the project.
/// - `organization` on a project — the organization a project states as its parent where the
///   estate has no enclosing node; the emitter reads it beside `org_id`.
/// - `member`, `manager`, `owner` and `email` on a group — the membership lists satz
///   turns into `google_cloud_identity_group_membership` resources, and the address the
///   group's `group_key` is built from.
fn satz_body_key(tf_type: &str, key: &str) -> bool {
    match key {
        "import-id" | "lifecycle" | "provider" | "private" => true,
        "project_service" | "org" => tf_type == "google_project",
        "member" | "manager" | "owner" | "email" => tf_type == "google_cloud_identity_group",
        _ => false,
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedType {
    pub tf_type: String,
    pub class: MergeClass,
    pub scope: Scope,
}

#[derive(Debug)]
pub struct PipelineError {
    pub file: String,
    pub line: usize,
    pub msg: String,
}

impl std::fmt::Display for PipelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}: {}", self.file, self.line, self.msg)
    }
}
impl std::error::Error for PipelineError {}

fn perr<T>(file: &str, line: usize, msg: impl Into<String>) -> Result<T, PipelineError> {
    Err(PipelineError { file: file.to_string(), line, msg: msg.into() })
}

/// A resolved parameter environment: name → canonical value. Built once per
/// source file — the using file's bindings win over the pack's defaults
/// (Default < Set: the using document's binding wins).
pub type Env = BTreeMap<String, serde_yaml::Value>;

/// A param no file gives a value (`p = none` wherever it is declared, nothing bound), as
/// it stands in a namespace while the walk runs: tagged, carrying the param's name, the
/// declarations and whether a question that applies asks it. A later file's default
/// replaces it (`absorb`); every read checks it (`read_no_value`); no namespace a caller gets
/// back holds one (`drop_no_values`), so `variables.tf` and `terraform.tfvars` never do.
const NO_VALUE_TAG: &str = "none";

fn no_value(param: &str, declared: Vec<String>, asked: bool) -> serde_yaml::Value {
    let mut m = serde_yaml::Mapping::new();
    m.insert("param".into(), param.into());
    m.insert("declared".into(), serde_yaml::Value::Sequence(declared.into_iter().map(serde_yaml::Value::String).collect()));
    m.insert("asked".into(), asked.into());
    serde_yaml::Value::Tagged(Box::new(serde_yaml::value::TaggedValue { tag: serde_yaml::value::Tag::new(NO_VALUE_TAG), value: serde_yaml::Value::Mapping(m) }))
}

/// Whether `v` is a param with no value.
fn is_no_value(v: &serde_yaml::Value) -> bool {
    matches!(v, serde_yaml::Value::Tagged(t) if t.tag == NO_VALUE_TAG)
}

/// The param, its declarations and whether a question asks it, for a param with no value.
fn no_value_of(v: &serde_yaml::Value) -> Option<(String, Vec<String>, bool)> {
    let serde_yaml::Value::Tagged(t) = v else { return None };
    if t.tag != NO_VALUE_TAG {
        return None;
    }
    let m = t.value.as_mapping()?;
    let param = m.get("param").and_then(|p| p.as_str()).unwrap_or_default().to_string();
    let declared = m.get("declared").and_then(|d| d.as_sequence()).map(|d| d.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let asked = m.get("asked").and_then(|a| a.as_bool()).unwrap_or(false);
    Some((param, declared, asked))
}

/// A read of a param with no value, at `file`:`line`. A question that applies asks it: the
/// estate is still being answered, and the read is of the empty value — `""` where the
/// param is the whole value, nothing inside a text, a false condition, an empty list —
/// while `satz questions` reports it `blocking`, `transpile --plan` warns and `transpile
/// --apply` and `bootstrap` refuse. No question asks it: the transpile stops here, naming
/// it.
fn read_no_value(v: &serde_yaml::Value, file: &str, line: usize) -> Result<bool, PipelineError> {
    match no_value_of(v) {
        None => Ok(false),
        Some((_, _, true)) => Ok(true),
        Some((param, declared, false)) => perr(
            file,
            line,
            format!(
                "param `{}` has no value — {} declare{} it `none`, the estate binds none, and this reads it. Bind it in the estate's `params {{ … }}`, or give it a default in one of those files",
                param,
                declared.join(", "),
                if declared.len() == 1 { "s" } else { "" }
            ),
        ),
    }
}

/// `env` without its params that have no value: what a caller of the pipeline gets back.
fn drop_no_values(env: &mut Env) {
    env.retain(|_, v| !is_no_value(v));
}

/// A file's params into `env`, in dependency order, first definition wins — the one step
/// every walk takes. A `none` declares the param and proposes nothing: it stands as a
/// param with no value until a file gives one (a later default replaces it) or nothing
/// does. Returns the params whose `none` this file's default replaced.
fn absorb(file: &File, file_name: &str, env: &mut Env) -> Result<Vec<String>, PipelineError> {
    // A question that applies asks a param with no value: it is blocking, read as the empty
    // value. A question whose `ask_when` reads a param not resolved yet is judged again below.
    let asks = |name: &str, env: &Env| {
        file.questions.iter().any(|q| !q.oneof && q.subject == name && q.ask_when.as_ref().is_none_or(|gate| truthy(env.get(gate))))
    };
    let mut filled = Vec::new();
    for (name, v, line) in satz::sort_params_by_deps(&file.params) {
        if satz::contribution_target(name).is_some() {
            continue;
        }
        if let Some(e) = renamed_param(name, file_name, *line) {
            return Err(e);
        }
        let site = format!("{} (line {})", file_name, line);
        match (env.get(name).and_then(no_value_of), v) {
            (Some((param, mut declared, asked)), Value::None) => {
                if !declared.contains(&site) {
                    declared.push(site);
                }
                let asked = asked || asks(name, env);
                env.insert(name.clone(), no_value(&param, declared, asked));
                continue;
            }
            (None, _) if env.contains_key(name) => continue, // the using document's binding wins (Default < Set)
            (None, Value::None) => {
                let asked = asks(name, env);
                env.insert(name.clone(), no_value(name, vec![site], asked));
                continue;
            }
            (Some(_), _) => filled.push(name.clone()),
            (None, _) => {}
        }
        // a bare read of a param with no value is that param with no value, not nothing
        let resolved = match v {
            Value::Ref(r) if env.get(r).is_some_and(is_no_value) => env[r].clone(),
            v => resolve_value(v, env, file_name, *line)?,
        };
        if let Some(msg) = renamed_field_in(name, &resolved) {
            return perr(file_name, *line, msg);
        }
        env.insert(name.clone(), resolved);
    }
    for (name, v, _) in &file.params {
        let Some((param, declared, false)) = env.get(name).and_then(no_value_of) else { continue };
        if *v == Value::None && asks(name, env) {
            env.insert(name.clone(), no_value(&param, declared, true));
        }
    }
    Ok(filled)
}

fn resolve_str(parts: &[StrPart], env: &Env, file: &str, line: usize) -> Result<String, PipelineError> {
    let mut out = String::new();
    for p in parts {
        match p {
            StrPart::Lit(s) => out.push_str(s),
            StrPart::Param(name) => match env.get(name) {
                Some(v) if read_no_value(v, file, line)? => {}
                Some(serde_yaml::Value::String(s)) => out.push_str(s),
                Some(serde_yaml::Value::Number(n)) => out.push_str(&n.to_string()),
                Some(serde_yaml::Value::Bool(b)) => out.push_str(if *b { "true" } else { "false" }),
                // an input in the rendering environment: the variable, inside the text
                Some(serde_yaml::Value::Tagged(t)) if t.tag == "!expr" => match &t.value {
                    serde_yaml::Value::String(e) => {
                        out.push_str("${");
                        out.push_str(e);
                        out.push('}');
                    }
                    other => return perr(file, line, format!("param '{}' is not a scalar ({:?}) — cannot interpolate", name, other)),
                },
                Some(v) => {
                    return perr(file, line, format!("param '{}' is not a scalar ({:?}) — cannot interpolate", name, v))
                }
                None if name.starts_with("each.") => {
                    return perr(file, line, format!("`{{{}}}` reads a field of the entry an `each` expands, and stands inside its body", name))
                }
                None => return perr(file, line, format!("unknown param '{}'", name)),
            },
        }
    }
    Ok(out)
}

fn resolve_value(v: &Value, env: &Env, file: &str, line: usize) -> Result<serde_yaml::Value, PipelineError> {
    Ok(match v {
        Value::Str(parts) => serde_yaml::Value::String(resolve_str(parts, env, file, line)?),
        Value::Num(n) => serde_yaml::from_str(n)
            .map_err(|e| PipelineError { file: file.to_string(), line, msg: format!("bad number '{}': {}", n, e) })?,
        Value::Bool(b) => serde_yaml::Value::Bool(*b),
        Value::Ref(name) => match env.get(name) {
            Some(v) if read_no_value(v, file, line)? => serde_yaml::Value::String(String::new()),
            Some(v) => v.clone(),
            None if name == satz::NONE => return perr(file, line, "`none` stands only as a param's value in `params { … }` — the param is declared, and this file proposes no value for it"),
            None => return perr(file, line, format!("unknown param '{}'", name)),
        },
        Value::List(items) => serde_yaml::Value::Sequence(
            items.iter().map(|i| resolve_value(i, env, file, line)).collect::<Result<_, _>>()?,
        ),
        Value::Obj(entries) => serde_yaml::Value::Mapping(resolve_obj(entries, env, file)?),
        // the walks put a param declared `none` into the namespace themselves (`absorb`)
        Value::None => return perr(file, line, "`none` stands only as a param's value in `params { … }`"),
    })
}

/// An expression as a value: `!expr`-tagged text, which the emitter writes bare and
/// `resolve_str` writes as `${…}` inside text.
pub fn expr_value(expr: &str) -> serde_yaml::Value {
    serde_yaml::Value::Tagged(Box::new(serde_yaml::value::TaggedValue { tag: serde_yaml::value::Tag::new("expr"), value: serde_yaml::Value::String(expr.to_string()) }))
}

/// A key the rendering holds and the judged body does not, at any depth: a key that read
/// an input. `None` when the keys agree.
fn key_differs(real: &serde_yaml::Value, twin: &serde_yaml::Value) -> Option<String> {
    let (serde_yaml::Value::Mapping(a), serde_yaml::Value::Mapping(b)) = (real, twin) else { return None };
    for (k, v) in b {
        match a.get(k) {
            None => return k.as_str().map(|x| x.to_string()),
            Some(av) => {
                if let Some(d) = key_differs(av, v) {
                    return Some(d);
                }
            }
        }
    }
    None
}

/// One entry with its list's defaults written in: a field it leaves out takes the default's
/// value, or the value of the field of its own the default reads. A field a default reads
/// takes no default itself (the parser refuses it), so the order does not matter; an entry
/// without that field is left without the defaulted one too.
fn fill_entry(e: &mut serde_yaml::Value, values: &[(String, serde_yaml::Value)], reads: &[(String, String)]) {
    let serde_yaml::Value::Mapping(fields) = e else { return };
    for (field, value) in values {
        let k = serde_yaml::Value::String(field.clone());
        if !fields.contains_key(&k) {
            fields.insert(k, value.clone());
        }
    }
    for (field, read) in reads {
        let k = serde_yaml::Value::String(field.clone());
        if fields.contains_key(&k) {
            continue;
        }
        if let Some(v) = fields.get(serde_yaml::Value::String(read.clone())).cloned() {
            fields.insert(k, v);
        }
    }
}

fn resolve_key(k: &Key, env: &Env, file: &str, line: usize) -> Result<String, PipelineError> {
    match k {
        Key::Ident(s) => Ok(s.clone()),
        Key::Str(parts) => resolve_str(parts, env, file, line),
    }
}

/// Every `entries` statement against the list it names, as the transpile sees it — contributions
/// included: the list is declared and is a list, and every entry is an object that
/// carries the key, uses the declared fields only, and names itself uniquely. One param
/// has one list.
fn resolve_requests(declared: &[(String, satz::RequestDecl)], env: &Env, locals_of: &BTreeMap<String, Env>) -> Result<Vec<ResolvedRequest>, PipelineError> {
    let mut out: Vec<ResolvedRequest> = Vec::new();
    for (file, r) in declared {
        if let Some(first) = out.iter().find(|x| x.param == r.param) {
            return perr(file, r.line, format!("entries {}: declared twice — here and {}:{}; a list has one `entries` statement", r.param, first.file, first.line));
        }
        let none = Vec::new();
        let entries = match env.get(&r.param) {
            Some(v) if read_no_value(v, file, r.line)? => &none,
            Some(serde_yaml::Value::Sequence(s)) => s,
            Some(other) => return perr(file, r.line, format!("entries {}: `{}` is {} — a list is a list param", r.param, r.param, yaml_kind(other))),
            None => return perr(file, r.line, format!("entries {}: unknown param '{}' — the list names a list param a file of the estate declares", r.param, r.param)),
        };
        if let Err(msg) = check_request_entries(r, entries, &[]) {
            return perr(file, r.line, msg);
        }
        let (mut defaults, mut field_defaults) = (Vec::new(), Vec::new());
        for (f, v, line) in &r.defaults {
            match satz::default_reads_field(v) {
                Some(read) => field_defaults.push((f.clone(), read.to_string())),
                None => defaults.push((f.clone(), resolve_value(v, &scoped(env, locals_of, file), file, *line)?)),
            }
        }
        out.push(ResolvedRequest {
            param: r.param.clone(),
            key: r.key.clone(),
            fields: r.fields.clone(),
            patterns: r.patterns.clone(),
            defaults,
            field_defaults,
            description: r.description.clone(),
            entries: entries.clone(),
            file: file.clone(),
            line: r.line,
            named: None,
        });
    }
    Ok(out)
}

/// The entries of a list's list, or the ones a team asks for (`existing` then
/// holds the list as it is, an entry equal to its own not a collision — the file is
/// already vendored): each an object carrying the key, the declared fields only, each
/// field a pattern names a string or number the whole of which the pattern matches, keys
/// unique.
pub fn check_request_entries(r: &satz::RequestDecl, entries: &[serde_yaml::Value], existing: &[serde_yaml::Value]) -> Result<(), String> {
    let mut seen: Vec<String> = Vec::new();
    for (n, e) in entries.iter().enumerate() {
        let serde_yaml::Value::Mapping(fields) = e else {
            return Err(format!("entries {}: entry {} is {} — an entry is an object with the fields {}", r.param, n + 1, yaml_kind(e), r.fields.join(", ")));
        };
        let key = match fields.get(r.key.as_str()) {
            Some(serde_yaml::Value::String(s)) => s.clone(),
            Some(serde_yaml::Value::Number(v)) => v.to_string(),
            Some(other) => return Err(format!("entries {}: entry {} has `{}` = {} — the key is a string or a number", r.param, n + 1, r.key, yaml_text(other))),
            None => return Err(format!("entries {}: entry {} has no `{}`, the field that names an entry", r.param, n + 1, r.key)),
        };
        if let Some((_, from, to)) = RENAMED_FIELDS.iter().find(|(list, from, _)| *list == r.param && fields.contains_key(*from)) {
            return Err(format!(
                "entries {}: entry `{}` has `{}`, which was renamed to `{}` — rename the field in this entry: `{{ {} = \"{}\" {} = \"…\" … }}`",
                r.param, key, from, to, r.key, key, to
            ));
        }
        if let Some(f) = fields.keys().filter_map(|k| k.as_str()).find(|k| !r.fields.iter().any(|f| f == k)) {
            return Err(format!("entries {}: entry `{}` has `{}`, which is no field of this list — its fields: {}", r.param, key, f, r.fields.join(", ")));
        }
        for (f, pattern) in &r.patterns {
            let text = match fields.get(f.as_str()) {
                None => continue,
                Some(serde_yaml::Value::String(s)) => s.clone(),
                Some(serde_yaml::Value::Number(v)) => v.to_string(),
                Some(other) => return Err(format!("entries {}: entry `{}` has `{}` = {} — a field with a pattern holds a string", r.param, key, f, yaml_text(other))),
            };
            // the parser built the pattern once already, and refused one that is no regular expression
            let re = regex::Regex::new(&satz::whole(pattern)).map_err(|e| format!("entries {}: the pattern of `{}`: {}", r.param, f, e))?;
            if !re.is_match(&text) {
                return Err(format!("entries {}: entry `{}` has `{}` = \"{}\", which the list's pattern `{}` does not match", r.param, key, f, text, pattern));
            }
        }
        if seen.contains(&key) {
            return Err(format!("entries {}: two entries are `{}` = \"{}\" — the key names one entry", r.param, r.key, key));
        }
        let taken = existing.iter().any(|x| {
            let same_key = match x.get(r.key.as_str()) {
                Some(serde_yaml::Value::String(s)) => *s == key,
                Some(serde_yaml::Value::Number(v)) => v.to_string() == key,
                _ => false,
            };
            same_key && x != e
        });
        if taken {
            return Err(format!("entries {}: `{}` = \"{}\" is taken — the estate's list holds another entry of that name", r.param, r.key, key));
        }
        seen.push(key);
    }
    Ok(())
}

/// A team's request file against the estate's lists: it holds `params { … }`
/// with `contributes_<param>` entries alone (a `pack` header allowed), every param one
/// the estate declares a list for, every entry shaped by it. Each message is
/// (line, message).
pub fn check_request_file(src: &str, requests: &[ResolvedRequest], env: &Env) -> Vec<(usize, String)> {
    let file = match satz::parse(src) {
        Ok(f) => f,
        Err(e) => return vec![(e.line, e.msg)],
    };
    let mut out = Vec::new();
    let other = [
        (!file.items.is_empty(), "a resource or a `use`"),
        (!file.exports.is_empty() || !file.interfaces.is_empty(), "an `export` or an `interface`"),
        (!file.claims.is_empty(), "a `claim`"),
        (!file.hcl_blocks.is_empty(), "an `hcl` block"),
        (!file.actions.is_empty(), "an `action`"),
        (!file.questions.is_empty() || !file.notices.is_empty() || !file.offers.is_empty(), "a `question`, `notice` or `offers`"),
        (!file.suppressions.is_empty() || !file.privates.is_empty() || !file.requests.is_empty(), "a `suppress`, `private` or `entries`"),
        (file.estate.is_some() && !file.is_pack, "an `estate` header"),
    ];
    for (found, what) in other {
        if found {
            out.push((1, format!("the file holds {} — a request file holds `params {{ contributes_<param> = [ … ] }}` alone", what)));
        }
    }
    if file.params.is_empty() {
        out.push((1, "the file requests nothing — it holds no `params { contributes_<param> = [ … ] }`".to_string()));
    }
    for (name, value, line) in &file.params {
        let Some(param) = name.strip_prefix("contributes_") else {
            out.push((*line, format!("`{}` is no contribution — a request file adds entries through `contributes_<param>`", name)));
            continue;
        };
        // a list of a named use takes no request: it is the use's own, which the estate binds
        let flat: Vec<&ResolvedRequest> = requests.iter().filter(|r| r.named.is_none()).collect();
        let Some(point) = flat.iter().find(|r| r.param == param) else {
            let of_use = requests.iter().find(|r| r.named.as_ref().is_some_and(|n| r.param == named::bound_name(n, param)));
            let msg = match of_use {
                Some(r) => format!(
                    "`{}`: `{}` is the list `{}` of the named use `{}` — a request adds entries to a list of the estate's flat namespace, and the list of a named use is the use's own: the estate adds to it with `satz add-entry <estate> {}`",
                    name,
                    param,
                    r.param,
                    r.named.as_deref().unwrap_or_default(),
                    r.param
                ),
                None => format!(
                    "`{}`: the estate declares no list for `{}` — it takes requests for: {}",
                    name,
                    param,
                    if flat.is_empty() { "nothing".to_string() } else { flat.iter().map(|r| format!("`{}`", r.param)).collect::<Vec<_>>().join(", ") }
                ),
            };
            out.push((*line, msg));
            continue;
        };
        let entries = match resolve_value(value, env, "", *line) {
            Ok(serde_yaml::Value::Sequence(s)) => s,
            Ok(other) => {
                out.push((*line, format!("`{}` is {} — a contribution is a list of entries", name, yaml_kind(&other))));
                continue;
            }
            Err(e) => {
                out.push((*line, e.msg));
                continue;
            }
        };
        if let Err(msg) = check_new_entries(point, entries) {
            out.push((*line, msg));
        }
    }
    out
}

/// Entries to be added to the list `point`, against it: each shaped as its `entries`
/// statement says, no key the list holds for another entry. A field an entry leaves out
/// takes the list's default first, as the estate's transpile fills it in — so an entry
/// already in the list compares equal to its copy there. What `check-request` holds a
/// request file's entries to, and `add-entry` the one entry it writes.
pub fn check_new_entries(point: &ResolvedRequest, mut entries: Vec<serde_yaml::Value>) -> Result<(), String> {
    for e in entries.iter_mut() {
        fill_entry(e, &point.defaults, &point.field_defaults);
    }
    let decl = satz::RequestDecl {
        param: point.param.clone(),
        key: point.key.clone(),
        fields: point.fields.clone(),
        patterns: point.patterns.clone(),
        defaults: Vec::new(),
        description: None,
        line: point.line,
    };
    check_request_entries(&decl, &entries, &point.entries)
}

/// The entries of the list param `list` an `each … by <key>` expands, each with its label —
/// the entry's `key` field. The list is the param as `env` holds it, contributions merged
/// (ADR 0051). Refused at the `each` line: a list no file declares, a param that is no
/// list, an entry that is no object, one without the field or whose field is no label, and
/// two entries with one label.
/// A label an `each` may write: a letter, then letters, digits, `_` and `-`.
fn is_label(label: &str) -> bool {
    label.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// What a condition that reached a value is told: it stands on an attribute or a block of
/// a body, never inside an object that is a value.
fn when_in_a_value(cond: &satz::Cond) -> String {
    format!(
        "`when {}{}` inside an object that is a value — a condition stands on an attribute or a block of a resource body, so write it on the attribute that holds the object",
        if cond.not { "not " } else { "" },
        cond.name
    )
}

fn each_list<'e>(env: &'e Env, list: &str, key: &str, file_name: &str, line: usize) -> Result<Vec<(String, &'e serde_yaml::Mapping)>, PipelineError> {
    let what = format!("each {} by {}", list, key);
    let entries = match env.get(list) {
        Some(v) if read_no_value(v, file_name, line)? => return Ok(Vec::new()),
        Some(serde_yaml::Value::Sequence(s)) => s,
        Some(other) => return perr(file_name, line, format!("`{}`: `{}` is {} — `each` expands a list of objects", what, list, yaml_kind(other))),
        None => return perr(file_name, line, format!("`{}`: unknown param '{}' — declare the list in `params {{ … }}` before the map that expands it", what, list)),
    };
    let mut out: Vec<(String, &serde_yaml::Mapping)> = Vec::new();
    for (n, entry) in entries.iter().enumerate() {
        let serde_yaml::Value::Mapping(fields) = entry else {
            return perr(file_name, line, format!("`{}`: entry {} of `{}` is {} — each entry is an object, `{{ {} = \"…\" … }}`", what, n + 1, list, yaml_kind(entry), key));
        };
        let label = match fields.get(key) {
            Some(serde_yaml::Value::String(s)) => s.clone(),
            Some(other) => return perr(file_name, line, format!("`{}`: entry {} of `{}` has `{}` = {} — a label is a string", what, n + 1, list, key, yaml_text(other))),
            None => return perr(file_name, line, format!("`{}`: entry {} of `{}` has no `{}`, the field that labels its body", what, n + 1, list, key)),
        };
        if !is_label(&label) {
            return perr(file_name, line, format!("`{}`: `{}` = \"{}\" is no label — a letter, then letters, digits, `_` and `-`", what, key, label));
        }
        if let Some(first) = out.iter().position(|(l, _)| *l == label) {
            return perr(file_name, line, format!("`{}`: entries {} and {} of `{}` are both `{}` = \"{}\" — one label is one resource", what, first + 1, n + 1, list, key, label));
        }
        out.push((label, fields));
    }
    Ok(out)
}

/// A file's interfaces, each with whether a pack's declaration makes it common: an
/// interface a pack declares is common, one an `each` writes is one project's. An `each`'s
/// interface is written once per entry of its list, its name and its export values read
/// from the entry; the name is then judged as a written one is.
fn interfaces_of(file: &satz::File, file_name: &str, env: &Env) -> Result<Vec<(satz::InterfaceDecl, bool)>, PipelineError> {
    let mut out = Vec::new();
    for i in &file.interfaces {
        let Some(each) = &i.each else {
            out.push((i.clone(), file.is_pack));
            continue;
        };
        let what = format!("each {} by {}", each.list, each.key);
        for (label, fields) in each_list(env, &each.list, &each.key, file_name, each.line)? {
            let at = |line: usize, msg: String| PipelineError { file: file_name.to_string(), line, msg: format!("`{}`, entry `{}`: {}", what, label, msg) };
            let name: String = each_parts(&each.name, fields)
                .map_err(|m| at(i.line, m))?
                .iter()
                .map(|p| match p {
                    StrPart::Lit(l) => l.clone(),
                    StrPart::Param(n) => format!("{{{}}}", n),
                })
                .collect();
            if !satz::valid_interface_name(&name) || name == satz::CORE_INTERFACE || name == satz::COMMON_LIBRARY {
                return Err(at(
                    i.line,
                    format!(
                        "interface \"{}\": an interface name is the folder interfaces/outgoing/<name>/ — lowercase letters, digits and `-`, starting with a letter, and not `{}` or `{}`",
                        name,
                        satz::CORE_INTERFACE,
                        satz::COMMON_LIBRARY
                    ),
                ));
            }
            let mut exports = Vec::new();
            for x in &i.exports {
                let value = match &x.value {
                    satz::ExportValue::Value(v) => {
                        let v = each_value(v, fields, x.line).map_err(|m| at(x.line, m))?;
                        if let Value::Obj(_) = v {
                            return Err(at(x.line, format!("export \"{}\": the value is an object — an export is a string, a number, a bool or a list", x.name)));
                        }
                        satz::ExportValue::Value(v)
                    }
                    all => all.clone(),
                };
                exports.push(satz::ExportDecl { value, ..x.clone() });
            }
            out.push((satz::InterfaceDecl { name, exports, each: None, ..i.clone() }, false));
        }
    }
    Ok(out)
}

/// The body of an `each` for one entry: `{each.x}` in a string or a key becomes the
/// field's text, a bare `each.x` the field's value. A `use` and a second `each` inside the
/// body are refused.
fn each_entries(entries: &[Entry], fields: &serde_yaml::Mapping, line: usize) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    for e in entries {
        match e {
            Entry::Attr { key, value, line } => out.push(Entry::Attr { key: each_key(key, fields)?, value: each_value(value, fields, *line)?, line: *line }),
            Entry::Map { key, name, body, line } => out.push(Entry::Map {
                key: each_key(key, fields)?,
                name: name.as_ref().map(|n| each_key(n, fields)).transpose()?,
                body: each_entries(body, fields, *line)?,
                line: *line,
            }),
            // `… when each.<field>`: settled against this entry, here. A condition on a
            // param stays for the walk, which knows the params.
            Entry::When { cond, entry, line } => {
                let inner = each_entries(std::slice::from_ref(entry.as_ref()), fields, *line)?;
                match cond.name.strip_prefix("each.") {
                    Some(field) => {
                        if carries(fields, field) != cond.not {
                            out.extend(inner);
                        }
                    }
                    None => out.extend(inner.into_iter().map(|entry| Entry::When { cond: cond.clone(), entry: Box::new(entry), line: *line })),
                }
            }
            Entry::Use { .. } => return Err("a `use` inside `each` — a pack is used at the top level of a file".to_string()),
            Entry::Each { .. } => return Err(format!("an `each` inside `each` (line {}) — one level expands", line)),
        }
    }
    Ok(out)
}

/// `each … when <field>`: the entry carries the field with a value — absent, `""`, an empty
/// list or object and `false` do not count; a number does.
fn carries(fields: &serde_yaml::Mapping, field: &str) -> bool {
    match fields.get(field) {
        None | Some(serde_yaml::Value::Null) => false,
        Some(serde_yaml::Value::String(s)) => !s.is_empty(),
        Some(serde_yaml::Value::Sequence(s)) => !s.is_empty(),
        Some(serde_yaml::Value::Mapping(m)) => !m.is_empty(),
        Some(v) => truthy(Some(v)),
    }
}

fn each_field<'f>(name: &str, fields: &'f serde_yaml::Mapping) -> Result<Option<&'f serde_yaml::Value>, String> {
    let Some(field) = name.strip_prefix("each.") else { return Ok(None) };
    match fields.get(field) {
        Some(v) => Ok(Some(v)),
        None => Err(format!(
            "`each.{}`: the entry has no field `{}` — it has {}{}",
            field,
            field,
            fields.keys().filter_map(|k| k.as_str()).map(|k| format!("`{}`", k)).collect::<Vec<_>>().join(", "),
            RENAMED_FIELDS
                .iter()
                .find(|(_, from, to)| *to == field && fields.contains_key(*from))
                .map(|(list, from, to)| format!(". `{}` of an entry of `{}` was renamed to `{}` — rename the field in the entry", from, list, to))
                .unwrap_or_default()
        )),
    }
}

/// `{each.x}` in a string as the field's text. Inside a `${{type.label.attribute}}`
/// reference the text is a label, and a label reaches the HCL with `-` as `_` (§2.2), so
/// there it is written that way: `${{google_project.{each.name}.number}}` of `data-lake`
/// names `google_project.data_lake`.
fn each_parts(parts: &[StrPart], fields: &serde_yaml::Mapping) -> Result<Vec<StrPart>, String> {
    let mut in_reference = false;
    parts
        .iter()
        .map(|p| match p {
            StrPart::Param(name) => {
                let text = match each_field(name, fields)? {
                    Some(serde_yaml::Value::String(s)) => s.clone(),
                    Some(serde_yaml::Value::Number(n)) => n.to_string(),
                    Some(serde_yaml::Value::Bool(b)) => b.to_string(),
                    Some(other) => return Err(format!("`{{{}}}` is {} — a string holds a scalar; write `{}` alone as the value", name, yaml_kind(other), name)),
                    None => return Ok(p.clone()),
                };
                Ok(StrPart::Lit(if in_reference { text.replace('-', "_") } else { text }))
            }
            StrPart::Lit(l) => {
                for (i, c) in l.char_indices() {
                    if c == '$' && l[i + 1..].starts_with('{') {
                        in_reference = true;
                    } else if c == '}' {
                        in_reference = false;
                    }
                }
                Ok(p.clone())
            }
        })
        .collect()
}

fn each_key(k: &Key, fields: &serde_yaml::Mapping) -> Result<Key, String> {
    match k {
        Key::Str(parts) => Ok(Key::Str(each_parts(parts, fields)?)),
        Key::Ident(_) => Ok(k.clone()),
    }
}

fn each_value(v: &Value, fields: &serde_yaml::Mapping, line: usize) -> Result<Value, String> {
    Ok(match v {
        Value::Str(parts) => Value::Str(each_parts(parts, fields)?),
        Value::Ref(name) => match each_field(name, fields)? {
            Some(field) => ast_of(field, line)?,
            None => v.clone(),
        },
        Value::List(items) => Value::List(items.iter().map(|i| each_value(i, fields, line)).collect::<Result<_, _>>()?),
        Value::Obj(entries) => Value::Obj(each_entries(entries, fields, line)?),
        Value::Num(_) | Value::Bool(_) | Value::None => v.clone(),
    })
}

/// A resolved value as the syntax it could have been written as: a string stays literal
/// text (`${…}` in it stays a reference to what the estate writes), a mapping an object.
fn ast_of(v: &serde_yaml::Value, line: usize) -> Result<Value, String> {
    Ok(match v {
        serde_yaml::Value::String(s) => Value::Str(vec![StrPart::Lit(s.clone())]),
        serde_yaml::Value::Number(n) => Value::Num(n.to_string()),
        serde_yaml::Value::Bool(b) => Value::Bool(*b),
        serde_yaml::Value::Sequence(items) => Value::List(items.iter().map(|i| ast_of(i, line)).collect::<Result<_, _>>()?),
        serde_yaml::Value::Mapping(m) => Value::Obj(
            m.iter()
                .map(|(k, v)| {
                    let k = k.as_str().ok_or_else(|| format!("an object key is a string, found {}", yaml_text(k)))?;
                    Ok(Entry::Attr { key: Key::Str(vec![StrPart::Lit(k.to_string())]), value: ast_of(v, line)?, line })
                })
                .collect::<Result<_, String>>()?,
        ),
        serde_yaml::Value::Null => return Err("a field holds no value".to_string()),
        serde_yaml::Value::Tagged(t) => ast_of(&t.value, line)?,
    })
}

fn yaml_kind(v: &serde_yaml::Value) -> &'static str {
    match v {
        serde_yaml::Value::Null => "empty",
        serde_yaml::Value::Bool(_) => "a bool",
        serde_yaml::Value::Number(_) => "a number",
        serde_yaml::Value::String(_) => "a string",
        serde_yaml::Value::Sequence(_) => "a list",
        serde_yaml::Value::Mapping(_) => "an object",
        serde_yaml::Value::Tagged(_) => "a tagged value",
    }
}

fn yaml_text(v: &serde_yaml::Value) -> String {
    serde_yaml::to_string(v).unwrap_or_default().trim().to_string()
}

fn resolve_obj(entries: &[Entry], env: &Env, file: &str) -> Result<serde_yaml::Mapping, PipelineError> {
    let mut map = serde_yaml::Mapping::new();
    for e in entries {
        match e {
            Entry::Attr { key, value, line } => {
                map.insert(
                    serde_yaml::Value::String(resolve_key(key, env, file, *line)?),
                    resolve_value(value, env, file, *line)?,
                );
            }
            Entry::Map { key, name, body, line } => {
                let inner = serde_yaml::Value::Mapping(resolve_obj(body, env, file)?);
                let k = resolve_key(key, env, file, *line)?;
                match name {
                    None => {
                        map.insert(serde_yaml::Value::String(k), inner);
                    }
                    Some(n) => {
                        let mut named = serde_yaml::Mapping::new();
                        named.insert(serde_yaml::Value::String(resolve_key(n, env, file, *line)?), inner);
                        map.insert(serde_yaml::Value::String(k), serde_yaml::Value::Mapping(named));
                    }
                }
            }
            Entry::Use { line, .. } => {
                return perr(file, *line, "use inside a resource body is not supported")
            }
            Entry::Each { list, key, line, .. } => {
                return perr(file, *line, format!("`each {} by {} {{ … }}` inside a resource body — it writes labelled bodies, so it stands directly inside a resource type map", list, key))
            }
            Entry::When { cond, line, .. } => return perr(file, *line, when_in_a_value(cond)),
        }
    }
    Ok(map)
}

/// Build the file's param environment: `outer` (the user of this file) wins over
/// the file's own defaults; params may reference earlier params of either origin.
/// A param that read an input would carry the example value where the HCL reads a
/// variable: refused, before the params are resolved (an input is resolved after them).
fn refuse_params_reading_inputs(file: &File, file_name: &str) -> Result<(), PipelineError> {
    let input_names: Vec<&str> = file.inputs.iter().map(|i| i.name.as_str()).collect();
    if input_names.is_empty() {
        return Ok(());
    }
    for (name, v, line) in &file.params {
        if let Some(read) = satz::reads_any(v, &input_names) {
            return perr(file_name, *line, format!("param `{}` reads the input `{}` — a param is a value the transpile fixes, an input a variable the plan reads; make `{}` an input too, or write the value", name, read, name));
        }
    }
    Ok(())
}

fn build_env(file: &File, outer: &Env, file_name: &str) -> Result<Env, PipelineError> {
    refuse_params_reading_inputs(file, file_name)?;
    let mut env = outer.clone();
    // Params may reference each other regardless of declaration order — the same
    // dependency-ordered resolution the YAML emitter uses. A `contributes_<target>`
    // declaration is no param: it is merged into the target before this env is built
    // (`contribution_seed`). A param a release renamed stops the transpile here, whether
    // it is the estate's own binding or a fork's default.
    absorb(file, file_name, &mut env)?;
    // An input is a param the using document binds, resolved after the params it may
    // read, the binding winning as for any param.
    for i in &file.inputs {
        if env.contains_key(&i.name) {
            continue;
        }
        let resolved = resolve_value(&i.value, &env, file_name, i.line)?;
        env.insert(i.name.clone(), resolved);
    }
    Ok(env)
}

/// One `inputs { … }` entry as the transpile sees it: the value as bound, and where it is
/// declared. What `satz transpile --input` binds and `variables.tf` declares.
#[derive(Debug, Clone, PartialEq)]
pub struct DeclaredInput {
    pub name: String,
    pub value: serde_yaml::Value,
    pub file: String,
    pub line: usize,
    pub description: Option<String>,
}

/// A file's local values, resolved in dependency order against `env` — the params as the
/// file sees them. What an editor shows for a local value; the transpile resolves them in
/// its walk (`Walk::open_frame`).
pub fn file_locals(file: &File, env: &Env, file_name: &str) -> Result<Env, PipelineError> {
    let mut scope = env.clone();
    let mut out = Env::new();
    for (name, v, line) in satz::sort_params_by_deps(&file.locals) {
        let resolved = resolve_value(v, &scope, file_name, *line)?;
        scope.insert(name.clone(), resolved.clone());
        out.insert(name.clone(), resolved);
    }
    Ok(out)
}

/// The namespace `file` reads once the walk is over: the params, and the file's own local
/// values beside them.
fn scoped<'e>(env: &'e Env, locals_of: &BTreeMap<String, Env>, file: &str) -> std::borrow::Cow<'e, Env> {
    match locals_of.get(file) {
        Some(locals) if !locals.is_empty() => {
            let mut scope = env.clone();
            scope.extend(locals.iter().map(|(k, v)| (k.clone(), v.clone())));
            std::borrow::Cow::Owned(scope)
        }
        _ => std::borrow::Cow::Borrowed(env),
    }
}

/// A list another file adds to is a list param: an `entries` statement and a
/// `contributes_<param>` that name a local value of another file are refused, naming both.
/// (The same file's is the parser's refusal.)
fn check_local_targets(
    file: &File,
    file_name: &str,
    walked: &[(String, satz::RequestDecl)],
    contributions: &[Contribution],
    names: &BTreeMap<String, Vec<NameSite>>,
) -> Result<(), PipelineError> {
    let local = |name: &str| names.get(name).and_then(|sites| sites.iter().find(|s| s.kind == LOCAL));
    let requests = file.requests.iter().map(|r| (file_name, r)).chain(walked.iter().map(|(f, r)| (f.as_str(), r)));
    for (f, r) in requests {
        if let Some(site) = local(&r.param) {
            return perr(f, r.line, format!("entries {}: `{}` is a local value of {} (line {}) — an `entries` statement describes a list param the estate owns; make `{}` a param there", r.param, r.param, site.file, site.line, r.param));
        }
    }
    for c in contributions {
        if let Some(site) = local(&c.param) {
            return perr(&c.file, c.line, format!("{}{}: `{}` is a local value of {} (line {}) — a contribution adds entries to a list param; make `{}` a param there", satz::CONTRIBUTES_PREFIX, c.param, c.param, site.file, site.line, c.param));
        }
    }
    Ok(())
}

/// Front-end result for an estate: its fragments and its resolved parameter
/// environment (the emitter needs config-level facts like customer ids).
pub struct FrontEnd {
    pub fragments: Vec<Fragment>,
    pub env: Env,
    /// Estate-level config blocks (terraform, providers), resolved.
    pub config: BTreeMap<String, serde_yaml::Value>,
    /// Where each config block stands, `(file, line)`, for a message about it.
    pub config_sites: BTreeMap<String, (String, usize)>,
    /// The `providers` block as it is written when an input is read in it: the same
    /// mapping with `var.<input>` where the value stands. Empty when none is read.
    pub config_rendering: BTreeMap<String, serde_yaml::Value>,
    /// Every input the estate and its used files declare, by name.
    pub inputs: Vec<DeclaredInput>,
    /// Union of every included file's declared params (resolved values), first
    /// definition wins — the estate declares before its packs, each read of an interface
    /// folder as [`resolve_interface_in_tfvars`] leaves it. Feeds `variables.tf` and
    /// `terraform.tfvars`.
    pub tfvars: Env,
    /// Resolved estate-level suppressions (subtractive override channel).
    pub suppressions: Vec<ResolvedSuppression>,
    /// The estate's `private <type>.<label>` statements: resources no export publishes.
    pub privates: Vec<ResolvedPrivate>,
    /// What a team may add to a list param, from the estate and every file it uses.
    pub requests: Vec<ResolvedRequest>,
    /// Raw `hcl { … }` blocks, in source order, from the estate and every file it
    /// uses. They bypass the fold entirely — that is what "opaque to the proof
    /// layer" means — and are appended verbatim at emission.
    pub hcl: Vec<HclPassthrough>,
    /// Claims declared by the estate and by every file it actually `use`s, in
    /// source order. This is the compliance plane's input: the packs that are
    /// really in this estate, with the witnesses they claim.
    pub claims: Vec<PackClaims>,
    /// Declared `action`s from the estate and every file it actually `use`s, with
    /// their arguments resolved. Like `hcl`, they bypass the fold and never reach
    /// the emission manifest; unlike `hcl`, nothing writes them at all — they are
    /// inert until `satz run-actions` is invoked.
    pub actions: Vec<ResolvedAction>,
    /// Declared `question`s from the estate and every file it actually `use`s.
    /// Metadata only: they write nothing and never reach the fold.
    pub questions: Vec<PackQuestions>,
    /// Declared `notice`s from every pack the estate actually `use`s. Their params
    /// are not in `tfvars`: an acknowledgement is never written.
    pub notices: Vec<PackNotices>,
    /// What the packs contributed to the estate's list params, with the pack that
    /// contributed each entry. Already merged into `env` and `tfvars`; this is the
    /// record a reader is shown.
    pub contributions: Vec<Contribution>,
    /// Declared `export`s from the estate and every file it actually `use`s — the core
    /// ones and those inside `interface` blocks — values resolved against the finished
    /// parameter namespace, one per interface and name. Like actions, they bypass the
    /// fold: the emitter turns them into outputs.
    pub exports: Vec<ResolvedExport>,
    /// Every `interface` the estate and its used files declare, by name, with the
    /// interfaces it uses — transitively, `when` applied. A project's interface carries its own
    /// exports, the core ones and those of every interface here.
    pub interfaces: Vec<ResolvedInterface>,
    /// The name in the estate's header.
    pub estate: Option<String>,
    /// The generated interface files the estate `use`s — a project reading the interface of
    /// an organization's estate — each with the path it was used by. Their values are what
    /// `${{interface.<export>}}` reads.
    pub interface_files: Vec<UsedInterfaceFile>,
    /// The named uses the walk passed, `when` applied, in file order: each with the
    /// addresses it wrote, prefixed, and its params as `terraform.tfvars` writes them.
    pub named: Vec<NamedUse>,
}

/// A named use's name is the prefix of what it writes, so nothing of the estate's flat
/// namespace may carry it: a param, an input or a local value named as the use, and — where
/// a named use `<name>` exists — a param, an input or a resource label beginning `<name>__`,
/// which would read as one of the use's.
fn check_named_names(
    uses: &[NamedUse],
    tfvars: &Env,
    inputs: &BTreeMap<String, DeclaredInput>,
    names: &BTreeMap<String, Vec<NameSite>>,
    own: &Fragment,
    all: &[Fragment],
    file_name: &str,
) -> Result<(), PipelineError> {
    for u in uses {
        if let Some(site) = names.get(&u.name).and_then(|s| s.iter().find(|s| s.kind == LOCAL)) {
            return perr(file_name, u.line, format!(
                "use \"{}\" named {}: `{}` is also the name of the {} declared in {} (line {}) — `{}.<param>` would read as a param of either; rename the use",
                u.path, u.name, u.name, site.kind, site.file, site.line, u.name
            ));
        }
        if tfvars.contains_key(&u.name) || inputs.contains_key(&u.name) {
            let site = names.get(&u.name).and_then(|s| s.first()).map(|s| format!(", declared in {} (line {})", s.file, s.line)).unwrap_or_default();
            return perr(file_name, u.line, format!("use \"{}\" named {}: `{}` is also a param of the estate{} — `{}.<param>` would read as a param of either; rename the use", u.path, u.name, u.name, site, u.name));
        }
        let prefix = format!("{}{}", u.name, satz::NAMED_SEP);
        let flat_param = tfvars.keys().chain(inputs.keys()).find(|k| k.starts_with(&prefix));
        if let Some(k) = flat_param {
            let site = names.get(k).and_then(|s| s.first()).map(|s| format!(", declared in {} (line {})", s.file, s.line)).unwrap_or_default();
            return perr(file_name, u.line, format!(
                "use \"{}\" named {}: the param `{}`{} begins with `{}`, which is how the HCL code names a param of the named use `{}` — rename the param or the use",
                u.path, u.name, k, site, prefix, u.name
            ));
        }
        let named = |a: &Address| uses.iter().any(|u| u.addresses.contains_key(a));
        let flat = std::iter::once(own).chain(all.iter()).flat_map(|f| f.entities.iter());
        for (addr, e) in flat {
            if named::declares(addr, e) && !named(addr) && addr.label.starts_with(&prefix) {
                let site = e.provenance.first().map(|s| format!(" ({}:{})", s.file, s.line)).unwrap_or_default();
                return perr(file_name, u.line, format!(
                    "use \"{}\" named {}: `{}.{}`{} begins with `{}`, which is how the HCL code names a resource of the named use `{}` — rename the resource or the use",
                    u.path, u.name, addr.tf_type, addr.label, site, prefix, u.name
                ));
            }
        }
    }
    Ok(())
}

/// One interface file an estate uses, with the path of the `use`.
#[derive(Debug, Clone, PartialEq)]
pub struct UsedInterfaceFile {
    pub file: String,
    pub interface: satz::InterfaceFile,
}

/// One `export "…" = …` with its value resolved, carried with the file that declared it.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedExport {
    /// the `interface` block it stands in; `None` for a core export
    pub interface: Option<String>,
    pub name: String,
    /// The value with every `{param}` resolved. A string may still carry `${…}`
    /// references to what the estate writes; the emitter decides what each one is.
    /// `Null` for `all <type>`, which `all` carries.
    pub value: serde_yaml::Value,
    /// `all <resource type>`: every resource of the type, as a map keyed by label
    pub all: Option<String>,
    pub description: Option<String>,
    /// the attachment types a project may create against it (`attach [ … ]`)
    pub attach: Vec<String>,
    /// `all <type> under <address>`: the folder or project the map's resources stand under
    pub under: Option<String>,
    pub file: String,
    pub line: usize,
}

/// One interface, as every file that declares it adds up: where it is first declared,
/// and the interfaces its module also carries.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedInterface {
    pub name: String,
    /// in the library every project's folder carries: marked `common`, or declared in a pack
    pub common: bool,
    /// the interfaces it uses, directly or through another, first reached first
    pub uses: Vec<String>,
    pub file: String,
    pub line: usize,
    /// the named use whose interface this is, published as `<use>-<interface>` (ADR 0109);
    /// `None` for an interface of the flat namespace
    pub named: Option<String>,
}

/// An `entries` statement with the file that declares it.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedRequest {
    pub param: String,
    pub key: String,
    pub fields: Vec<String>,
    /// per field, the regular expression its whole value matches
    pub patterns: Vec<(String, String)>,
    /// per field, the value an entry without it takes, resolved
    pub defaults: Vec<(String, serde_yaml::Value)>,
    /// per field, the field of the same entry whose value an entry without it takes
    /// (`display_name = each.name`)
    pub field_defaults: Vec<(String, String)>,
    pub description: Option<String>,
    /// the entries the list holds now, contributions included, defaults filled in
    pub entries: Vec<serde_yaml::Value>,
    pub file: String,
    pub line: usize,
    /// The named use whose list this is (ADR 0109): `param` is then the name the estate
    /// binds, `web.event_topics`. `None` for a list of the flat namespace.
    pub named: Option<String>,
}

/// A `private <type>.<label>` statement of the estate, where it is written.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPrivate {
    pub address: String,
    pub file: String,
    pub line: usize,
}

/// One pack's notices, carried with the file that declared them (a fork declares its own).
#[derive(Debug, Clone, PartialEq)]
pub struct PackNotices {
    pub pack: String,
    pub file: String,
    pub notices: Vec<satz::NoticeDecl>,
    /// The named use whose notices these are (ADR 0109): each is acknowledged per use, by
    /// `<name>.<param>`. `None` for a flat use.
    pub named: Option<String>,
}

impl PackNotices {
    /// The param the estate binds `true` to acknowledge `n`: the notice's own, or for a
    /// named use the name the estate binds it under, `web.<param>`.
    pub fn acknowledged_by(&self, n: &satz::NoticeDecl) -> String {
        match &self.named {
            Some(u) => named::bound_name(u, &n.param),
            None => n.param.clone(),
        }
    }
}

/// A notice is acknowledged when the estate binds its param `true` — the pack declares
/// it `false`, so nothing else can.
pub fn acknowledged(env: &Env, param: &str) -> bool {
    env.get(param) == Some(&serde_yaml::Value::Bool(true))
}

fn pack_notices(file: &satz::File, file_name: &str, named: Option<&str>) -> PackNotices {
    PackNotices { pack: file.estate.clone().unwrap_or_default(), file: file_name.to_string(), notices: file.notices.clone(), named: named.map(str::to_string) }
}

/// One file's declared claims, carried with the file that declared them.
///
/// The pack NAME is not a sufficient key: a fork (`X.local.satz`) declares the
/// same `pack` name as its pristine twin but may claim different witnesses, so
/// looking claims up by name after the fact can attribute the pristine pack's
/// claims to an estate running the fork. Travelling with the used file removes
/// that whole class of mistake.
#[derive(Debug, Clone, PartialEq)]
pub struct PackClaims {
    pub pack: String,
    pub version: String,
    pub file: String,
    pub claims: Vec<satz::ClaimDecl>,
}

/// One file's declared questions, carried with the file that declared them.
///
/// Same reasoning as `PackClaims`: a fork declares the same `pack` name as its
/// pristine twin and may ask different questions, so a name is not a key.
#[derive(Debug, Clone, PartialEq)]
pub struct PackQuestions {
    pub pack: String,
    pub version: String,
    pub file: String,
    pub questions: Vec<satz::QuestionDecl>,
    /// The named use whose questions these are (ADR 0109): each is asked once per use, its
    /// params named as the estate binds them. `None` for a flat use.
    pub named: Option<String>,
    /// The params the named use owns — every param a file of its pack declares — as the
    /// pack names them; empty for a flat use.
    pub named_params: std::collections::BTreeSet<String>,
}

/// One `hcl { … }` block with the file it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct HclPassthrough {
    pub file: String,
    pub body: String,
    pub trust: Option<String>,
    pub line: usize,
}

/// One `action "…" { … }` with its arguments resolved, carried with the file that
/// declared it.
///
/// The declaring file is not decoration: it is what tells an operator whether the
/// step they are about to run came from their own estate or from a downloaded pack,
/// and `--no-pack-actions` skips exactly the ones where `from_pack` is true.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedAction {
    pub file: String,
    pub name: String,
    pub reason: String,
    pub run: String,
    pub args: Vec<String>,
    pub execute_args: Vec<String>,
    pub phase: String,
    /// Declared by a `use`d file rather than by the estate itself.
    pub from_pack: bool,
    pub line: usize,
}

/// A suppress statement with its interpolations resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedSuppression {
    pub tf_type: String,
    pub label: String,
    pub role: Option<String>,
    /// the estate file that declares it — errors point there, not at "suppress"
    pub file: String,
    pub line: usize,
}

/// Apply the estate's suppressions to the folded result. Each one must match —
/// a suppress that stops matching (typo, upstream rename) is a hard error, so
/// stale subtractive config can never silently create what it meant to remove.
/// One `${…}` reference the estate writes, and where it was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenRef {
    /// The Terraform address it names (`google_project.mgmt`).
    pub address: String,
    /// The full traversal, for the message (`google_project.mgmt.number`).
    pub traversal: String,
    /// The address whose body carries it.
    pub site: String,
    pub file: String,
    pub line: u32,
}

/// Every `${…}` reference in the folded estate, wherever it is written: a plain
/// attribute, a nested block, an element of a list, a grant's member or role,
/// embedded in a longer string. The caller checks them against what is actually
/// written — a reference naming nothing is a typo that would otherwise transpile
/// and only fail at plan time, or quietly name a real but different resource.
pub fn written_references(folded: &Folded) -> Vec<WrittenRef> {
    let mut out = Vec::new();
    for (addr, slot) in &folded.slots {
        let crate::algebra::Slot::Ok(e) = slot else { continue };
        let (file, line) = match e.provenance.first() {
            Some(s) => (s.file.clone(), s.line),
            None => (String::new(), 0),
        };
        // A grant's label is machinery — its structural path or scope pin, the
        // separator, then the member. Naming the type is what a reader needs;
        // the file and line already say which one.
        let site = if addr.label.contains(GRANT_SCOPE_SEP) {
            addr.tf_type.clone()
        } else {
            format!("{}.{}", addr.tf_type, addr.label)
        };
        let mut strings: Vec<&str> = Vec::new();
        match &e.body {
            Body::Attrs(v) => collect_strings(v, &mut strings),
            Body::Grant(edges) => {
                for ed in edges {
                    strings.push(&ed.member);
                    strings.push(&ed.role);
                    strings.push(&ed.condition);
                }
            }
        }
        // the label of a node-scoped grant carries its member, and a pinned
        // grant its scope — both can be references
        strings.push(&addr.label);
        for text in strings {
            for traversal in references_in(text) {
                let mut parts = traversal.splitn(3, '.');
                let (Some(t), Some(l)) = (parts.next(), parts.next()) else { continue };
                out.push(WrittenRef {
                    address: format!("{}.{}", t, l),
                    traversal,
                    site: site.clone(),
                    file: file.clone(),
                    line,
                });
            }
        }
    }
    out.sort_by(|a, b| (&a.file, a.line, &a.address).cmp(&(&b.file, b.line, &b.address)));
    out.dedup();
    out
}

/// The reference root a project names a value of an organization's estate by: `${interface.<export>}`,
/// written `"${{interface.<export>}}"` in Satz.
pub const INTERFACE_ROOT: &str = "interface";

/// The local `interface.tf` holds every value the estate read in, which `main.tf` reads as
/// `local.interface.<export>`.
pub const INTERFACE_LOCAL: &str = "local.interface";

/// The local that holds the values satz knows and none the cloud looks up, which the
/// `providers` block reads: a provider is configured before any data source is read, and
/// a lookup runs through that provider, so a local that holds one is a cycle there.
pub const INTERFACE_STATIC_LOCAL: &str = "local.interface_static";

/// Every `${interface.<export>}` in the folded estate, replaced by what the used interface
/// files say it is: a whole-value reference by the value itself (a list stays a list), one
/// inside a longer string by its text. A value the organization's estate looks up is text over
/// `${data.<type>.<label>.<attr>}`. The body is what every check judges; beside it, each
/// entity that read a value gets its rendering — the same body with `local.interface.<export>`
/// where the value was spliced — which is what the emitter writes, `interface.tf` holding the
/// local. Returned are the exports read, sorted, for [`interface_locals`].
///
/// An export no used file carries, a reference that is not `interface.<export>`, a list or
/// object spliced into a longer string, and a reference in a resource's label are refused,
/// each at the resource that writes it.
pub fn resolve_interface_references(folded: &mut Folded, files: &[UsedInterfaceFile]) -> Result<Vec<String>, Vec<PipelineError>> {
    let mut errors: Vec<PipelineError> = Vec::new();
    let mut read: Vec<String> = Vec::new();
    let mut relabel: Vec<Address> = Vec::new();
    for slot in folded.slots.values_mut() {
        let crate::algebra::Slot::Ok(e) = slot else { continue };
        let (file, line) = e.provenance.first().map(|s| (s.file.clone(), s.line)).unwrap_or_default();
        let site = format!("{}.{}", e.addr.tf_type, e.addr.label);
        let mut fail = |msg: String| errors.push(PipelineError { file: file.clone(), line: line as usize, msg: format!("{}: {}", site, msg) });
        match &mut e.body {
            Body::Attrs(v) => {
                // a label is a Terraform resource name: a value has no place in it
                if e.addr.label.contains(&format!("${{{}.", INTERFACE_ROOT)) {
                    fail(format!(
                        "`${{{}.<export>}}` in a label — a label is a Terraform resource name and takes no interface value; write a literal label and read the value in the body",
                        INTERFACE_ROOT
                    ));
                    continue;
                }
                // the twin an input left (`var.<name>` where the input stands) is the one
                // the interface values are rendered into; a body that read none starts
                // from the judged body
                let mut twin = e.rendering.as_ref().and_then(|r| r.attrs.clone()).unwrap_or_else(|| v.clone());
                match substitute_value(v, files, &mut read) {
                    Ok(true) => {
                        render_interface_value(&mut twin, INTERFACE_LOCAL);
                        e.rendering = Some(Rendering { attrs: Some(twin), scope: None });
                    }
                    Ok(false) => {}
                    Err(m) => fail(m),
                }
            }
            Body::Grant(edges) => {
                let mut out = std::collections::BTreeSet::new();
                for mut ed in std::mem::take(edges) {
                    let rendered_member = render_interface_text(&ed.member, INTERFACE_LOCAL);
                    let rendered_role = render_interface_text(&ed.role, INTERFACE_LOCAL);
                    for text in [&mut ed.member, &mut ed.role, &mut ed.condition] {
                        match substitute_text(text, files, &mut read) {
                            Ok(Some(t)) => *text = t,
                            Ok(None) => {}
                            Err(m) => fail(m),
                        }
                    }
                    ed.rendered_member = rendered_member.unwrap_or_default();
                    ed.rendered_role = rendered_role.unwrap_or_default();
                    out.insert(ed);
                }
                *edges = out;
            }
        }
        // a grant map's scope (`project = "${{interface.project_id}}"`) and member live in
        // its label, which is where the emitter reads the scope from: replaced there too,
        // and the pin's rendering kept beside the entity
        if matches!(e.body, Body::Grant(_)) {
            let scope = pin_value_of_label(&e.addr.label).and_then(|v| render_interface_text(&v, INTERFACE_LOCAL));
            match substitute_text(&e.addr.label, files, &mut read) {
                Ok(Some(label)) => {
                    e.addr.label = label;
                    relabel.push(e.addr.clone());
                    e.rendering = Some(Rendering { attrs: None, scope });
                }
                Ok(None) => {}
                Err(m) => fail(m),
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    // a slot is keyed by its address: the relabelled ones move to their new key
    let moved: Vec<Address> = folded
        .slots
        .iter()
        .filter_map(|(k, s)| match s {
            crate::algebra::Slot::Ok(e) if &e.addr != k && relabel.contains(&e.addr) => Some(k.clone()),
            _ => None,
        })
        .collect();
    for k in moved {
        if let Some(slot) = folded.slots.remove(&k) {
            let crate::algebra::Slot::Ok(e) = &slot else { unreachable!("filtered to Ok above") };
            let key = e.addr.clone();
            if folded.slots.contains_key(&key) {
                return Err(vec![PipelineError { file: String::new(), line: 0, msg: format!("{}: two grant maps name one scope once `${{interface.…}}` is replaced — write them as one map", key.tf_type) }]);
            }
            folded.slots.insert(key, slot);
        }
    }
    read.sort();
    Ok(read)
}

/// The scope pin a grant map's label carries, `<attr>=<value>` before the separator: its
/// value. `None` for a structural prefix and for an organization grant.
fn pin_value_of_label(label: &str) -> Option<String> {
    let (prefix, _) = label.split_once(GRANT_SCOPE_SEP)?;
    let (_, value) = prefix.split_once('=')?;
    (!value.is_empty()).then(|| value.to_string())
}

/// The rendering of one text: every `${interface.<export>}` in it written
/// `${<root>.<export>}`, or `None` when it reads none. Run on the text before it is
/// substituted; what the references name was judged by the substitution.
fn render_interface_text(s: &str, root: &str) -> Option<String> {
    let opener = format!("${{{}", INTERFACE_ROOT);
    if !s.contains(&opener) {
        return None;
    }
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[i..]);
            return Some(out);
        };
        let inner = after[..end].trim();
        match inner.strip_prefix(INTERFACE_ROOT).and_then(|r| r.strip_prefix('.')) {
            Some(name) => out.push_str(&format!("${{{}.{}}}", root, interface_local_attr(name))),
            None => out.push_str(&rest[i..i + 2 + end + 1]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// A value's rendering: a whole-value reference becomes the expression `<root>.<export>`
/// (an `!expr`-tagged string, which the emitter writes bare, so a list stays a list), text
/// with a reference inside keeps its shape.
fn render_interface_value(v: &mut serde_yaml::Value, root: &str) {
    match v {
        serde_yaml::Value::String(s) => {
            if let Some(name) = whole_interface_reference(s) {
                let expr = format!("{}.{}", root, interface_local_attr(name));
                *v = serde_yaml::Value::Tagged(Box::new(serde_yaml::value::TaggedValue { tag: serde_yaml::value::Tag::new("expr"), value: serde_yaml::Value::String(expr) }));
            } else if let Some(t) = render_interface_text(s, root) {
                *s = t;
            }
        }
        serde_yaml::Value::Sequence(items) => items.iter_mut().for_each(|i| render_interface_value(i, root)),
        serde_yaml::Value::Mapping(m) => m.iter_mut().for_each(|(_, val)| render_interface_value(val, root)),
        _ => {}
    }
}

/// Whether a value the interface gives is one the cloud looks up: it reads a `data` block.
pub fn reads_lookup(v: &serde_yaml::Value) -> bool {
    let mut texts = Vec::new();
    collect_strings(v, &mut texts);
    texts.iter().any(|t| !data_addresses(t).is_empty())
}

/// What `interface.tf` holds for a workload estate: each export the estate read with its
/// value — a literal, or text over `${data.<type>.<label>.<attr>}` for a value the organization's
/// estate looks up — and the lookups those values need, with the ones their arguments
/// read, in dependency order, once each.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InterfaceLocals {
    pub values: Vec<(String, serde_yaml::Value)>,
    pub lookups: Vec<satz::OfferedLookup>,
}

/// The locals for the exports `read` (as [`resolve_interface_references`] and
/// [`resolve_interface_in_config`] return them). A lookup a value reads that no used file
/// carries, and lookups that read each other in a cycle, are refused at the export's line.
pub fn interface_locals(read: &[String], files: &[UsedInterfaceFile]) -> Result<InterfaceLocals, PipelineError> {
    let lookups: BTreeMap<&str, &satz::OfferedLookup> =
        files.iter().flat_map(|f| f.interface.lookups.iter().map(|l| (l.address.as_str(), l))).collect();
    let mut names: Vec<&str> = read.iter().map(|s| s.as_str()).collect();
    names.sort();
    names.dedup();
    let mut needed: Vec<satz::OfferedLookup> = Vec::new();
    fn visit(
        address: &str,
        lookups: &BTreeMap<&str, &satz::OfferedLookup>,
        needed: &mut Vec<satz::OfferedLookup>,
        chain: &mut Vec<String>,
    ) -> Result<(), String> {
        if needed.iter().any(|n| n.address == address) {
            return Ok(());
        }
        let Some(l) = lookups.get(address) else {
            return Err(format!("`{}` is read by a value of the used interface files, and none of them carries its lookup — regenerate them with `satz transpile` of the organization's estate", address));
        };
        if chain.iter().any(|c| c == address) {
            return Err(format!("the lookups read each other in a cycle: {} → {}", chain.join(" → "), address));
        }
        chain.push(address.to_string());
        for (_, text) in &l.arguments {
            for d in data_addresses(text) {
                visit(&d, lookups, needed, chain)?;
            }
        }
        chain.pop();
        needed.push((*l).clone());
        Ok(())
    }
    let mut values = Vec::new();
    for export in names {
        let o = interface_output(export, files).map_err(|msg| PipelineError { file: String::new(), line: 0, msg })?;
        let attr = interface_local_attr(export);
        if let Some((other, _)) = values.iter().find(|(a, _): &&(String, serde_yaml::Value)| *a == attr) {
            return Err(PipelineError {
                file: String::new(),
                line: 0,
                msg: format!("`interface.{}` and another value read here are both written as `local.interface.{}` — two interface folders whose names differ only in `-` and `_`, or a value named like one of them; rename one folder", export, other),
            });
        }
        let mut texts = Vec::new();
        collect_strings(&o.value, &mut texts);
        for t in texts {
            for d in data_addresses(t) {
                if let Err(msg) = visit(&d, &lookups, &mut needed, &mut Vec::new()) {
                    let file = files.iter().find(|f| f.interface.outputs.iter().any(|x| std::ptr::eq(x, o))).map(|f| f.file.clone()).unwrap_or_default();
                    return Err(PipelineError { file, line: o.line, msg });
                }
            }
        }
        values.push((attr, o.value.clone()));
    }
    Ok(InterfaceLocals { values, lookups: needed })
}

/// Every `${interface.…}` in the values the estate publishes, replaced by the value: an
/// estate may pass on what it read, such as the id of the project it was given.
pub fn resolve_interface_in_exports(exports: &mut [ResolvedExport], files: &[UsedInterfaceFile]) -> Result<(), Vec<PipelineError>> {
    let mut errors = Vec::new();
    for x in exports.iter_mut() {
        if let Err(msg) = substitute_value(&mut x.value, files, &mut Vec::new()) {
            errors.push(PipelineError { file: x.file.clone(), line: x.line, msg: format!("export \"{}\": {}", x.name, msg) });
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// The params satz composes into text of its own: the estate account,
/// `{svc_iac_account}@{infra_project_name}.iam.gserviceaccount.com`, which the providers,
/// the backend, the prerequisite check and every live call name, and the project the
/// estate's calls are billed to.
pub const COMPOSED_PARAMS: [&str; 2] = ["svc_iac_account", "infra_project_name"];

/// What a param that reads an interface folder, `${interface.…}`, reads as.
enum ParamRead {
    /// Every read resolved: the value with each read replaced by the export's value.
    Resolved(serde_yaml::Value),
    /// A read of a value the organization's estate looks up, named by its export: known
    /// only at plan time.
    LookedUp(String),
    /// A read that does not resolve, with the message saying why.
    Unresolved(String),
}

/// Every param whose value reads an interface folder, with what it reads as. A param that
/// reads none is not in the list.
fn param_reads(env: &Env, files: &[UsedInterfaceFile]) -> Vec<(String, ParamRead)> {
    let opener = format!("${{{}", INTERFACE_ROOT);
    let mut out = Vec::new();
    for (name, value) in env {
        let mut texts = Vec::new();
        collect_strings(value, &mut texts);
        if !texts.iter().any(|t| t.contains(&opener)) {
            continue;
        }
        let mut resolved = value.clone();
        let mut read = Vec::new();
        let outcome = match substitute_value(&mut resolved, files, &mut read) {
            Err(msg) => ParamRead::Unresolved(msg),
            Ok(_) => match read.iter().find(|r| interface_output(r, files).is_ok_and(|o| reads_lookup(&o.value))) {
                Some(r) => ParamRead::LookedUp(r.clone()),
                None => ParamRead::Resolved(resolved),
            },
        };
        out.push((name.clone(), outcome));
    }
    out
}

/// Every param whose value reads an interface folder, `${interface.…}`, with the read
/// replaced by the export's value: what satz itself reads a param as where it composes
/// one into text. A resource body keeps the read, because the front end spliced the
/// params into it before.
///
/// A read the organization's estate looks up, or one that does not resolve, stays as
/// written, and a resource that holds it is judged where it stands; in a param of
/// [`COMPOSED_PARAMS`] it is refused, naming the param and the value, because the estate
/// account is named before any lookup is read. The error is the param and the message.
pub fn resolve_interface_in_params(env: &mut Env, files: &[UsedInterfaceFile]) -> Result<(), (String, String)> {
    for (name, outcome) in param_reads(env, files) {
        let composed = COMPOSED_PARAMS.contains(&name.as_str());
        match outcome {
            ParamRead::Resolved(v) => {
                env.insert(name, v);
            }
            ParamRead::Unresolved(msg) if composed => return Err((name.clone(), format!("param `{}`: {}", name, msg))),
            ParamRead::LookedUp(r) if composed => {
                return Err((
                    name.clone(),
                    format!(
                        "param `{}`: `interface.{}` is a value the organization's estate looks up, and satz names the estate account `{{svc_iac_account}}@{{infra_project_name}}.iam.gserviceaccount.com` and the project its calls are billed to before any lookup is read — read a value the folder publishes as written, or bind the param as a literal",
                        name, r
                    ),
                ))
            }
            ParamRead::Unresolved(_) | ParamRead::LookedUp(_) => {}
        }
    }
    Ok(())
}

/// The params as `variables.tf` declares them and `terraform.tfvars` binds them: a read of
/// an interface folder is replaced by the export's value, the value `interface.tf` holds and
/// the rest of the HCL code reads. A param that reads a value the organization's estate
/// looks up has no literal before the plan, and the HCL code reads no `var.<param>`: it is
/// left out of both files. An input is the exception, since the resources read
/// `var.<input>`: one bound to a looked-up value is refused. A read that does not resolve
/// is refused, naming the param, since either file would hold it as text. The error is the
/// param and the message.
pub fn resolve_interface_in_tfvars(tfvars: &mut Env, inputs: &[DeclaredInput], files: &[UsedInterfaceFile]) -> Result<(), (String, String)> {
    for (name, outcome) in param_reads(tfvars, files) {
        match outcome {
            ParamRead::Resolved(v) => {
                tfvars.insert(name, v);
            }
            ParamRead::LookedUp(r) if inputs.iter().any(|i| i.name == name) => {
                return Err((
                    name.clone(),
                    format!(
                        "input `{}`: `interface.{}` is a value the organization's estate looks up, and `terraform.tfvars` binds the variable `var.{}` the resources read before any lookup is read — read a value the folder publishes as written, or read the looked-up value in the resource",
                        name, r, name
                    ),
                ))
            }
            ParamRead::LookedUp(_) => {
                tfvars.remove(&name);
            }
            ParamRead::Unresolved(msg) => return Err((name.clone(), format!("param `{}`: {}", name, msg))),
        }
    }
    Ok(())
}

/// What [`resolve_interface_in_config`] leaves beside the substituted blocks: the
/// `providers` block as it is written when a value was spliced into it, and the exports
/// read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConfigRendering {
    pub providers: Option<serde_yaml::Value>,
    pub read: Vec<String>,
}

/// Every `${interface.<export>}` in the estate's `terraform` and `providers` blocks, replaced
/// as in a resource body: a whole-value reference by the value, one inside a longer string
/// by its text. A value the organization's estate looks up is refused at the block: a provider is
/// configured before any data source is read, and the lookup is read through that provider.
/// The `providers` block gets a rendering like an entity's, over `local.interface_static`
/// for the same reason; the `terraform` block is written as substituted, because a backend
/// takes no named value.
pub fn resolve_interface_in_config(
    config: &mut BTreeMap<String, serde_yaml::Value>,
    sites: &BTreeMap<String, (String, usize)>,
    files: &[UsedInterfaceFile],
    prior: &BTreeMap<String, serde_yaml::Value>,
) -> Result<ConfigRendering, Vec<PipelineError>> {
    let mut errors = Vec::new();
    let mut out = ConfigRendering::default();
    for (block, value) in config.iter_mut() {
        let (file, line) = sites.get(block).cloned().unwrap_or_default();
        let mut read = Vec::new();
        // the block as written so far — an input's rendering, when one is read in it
        let mut twin = prior.get(block).cloned().unwrap_or_else(|| value.clone());
        let msg = match substitute_value(value, files, &mut read) {
            Err(m) => Some(m),
            Ok(changed) => {
                let looked_up = read.iter().find(|name| {
                    let mut texts = Vec::new();
                    if let Ok(o) = interface_output(name, files) {
                        collect_strings(&o.value, &mut texts);
                    }
                    texts.iter().any(|t| !data_addresses(t).is_empty())
                });
                match looked_up {
                    Some(name) => Some(format!(
                        "`interface.{}` is a value the organization's estate looks up, and a provider is configured before any lookup is read — bind the value as a param, or read it in a resource",
                        name
                    )),
                    None => {
                        if (changed || prior.contains_key(block)) && block == "providers" {
                            render_interface_value(&mut twin, INTERFACE_STATIC_LOCAL);
                            out.providers = Some(twin);
                        }
                        out.read.extend(read);
                        None
                    }
                }
            }
        };
        if let Some(m) = msg {
            errors.push(PipelineError { file, line, msg: format!("{}: {}", block, m) });
        }
    }
    if errors.is_empty() {
        out.read.sort();
        out.read.dedup();
        Ok(out)
    } else {
        Err(errors)
    }
}

/// The `data.<type>.<label>` addresses a text reads inside `${…}`.
fn data_addresses(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("${") {
        rest = &rest[i + 2..];
        let Some(end) = rest.find('}') else { break };
        let inner = rest[..end].trim();
        rest = &rest[end + 1..];
        let parts: Vec<&str> = inner.split('.').collect();
        if let ["data", t, l, ..] = parts.as_slice() {
            let a = format!("data.{}.{}", t, l);
            if !out.contains(&a) {
                out.push(a);
            }
        }
    }
    out
}

/// One value with its `${interface.…}` references replaced; `true` when it held any.
fn substitute_value(
    v: &mut serde_yaml::Value,
    files: &[UsedInterfaceFile],
    read: &mut Vec<String>,
) -> Result<bool, String> {
    let mut changed = false;
    match v {
        serde_yaml::Value::String(s) => {
            if let Some(name) = whole_interface_reference(s) {
                let o = interface_output(name, files)?;
                note_read(read, name);
                *v = o.value.clone();
                changed = true;
            } else if let Some(t) = substitute_text(s, files, read)? {
                *s = t;
                changed = true;
            }
        }
        serde_yaml::Value::Sequence(items) => {
            for i in items {
                changed |= substitute_value(i, files, read)?;
            }
        }
        serde_yaml::Value::Mapping(m) => {
            for (_, val) in m.iter_mut() {
                changed |= substitute_value(val, files, read)?;
            }
        }
        _ => {}
    }
    Ok(changed)
}

fn note_read(read: &mut Vec<String>, name: &str) {
    if !read.iter().any(|r| r == name) {
        read.push(name.to_string());
    }
}

/// `Some(key)` when the text is one `${interface.<value>}` or
/// `${interface.<folder>.<value>}` and nothing else. The key is what stands after
/// `interface.`: the value's name, or the interface folder's name, a dot and the value's.
fn whole_interface_reference(s: &str) -> Option<&str> {
    let inner = s.strip_prefix("${")?.strip_suffix('}')?.trim();
    let key = inner.strip_prefix(INTERFACE_ROOT)?.strip_prefix('.')?;
    let (folder, value) = match key.rsplit_once('.') {
        Some((f, v)) => (Some(f), v),
        None => (None, key),
    };
    let word = |t: &str, dash: bool| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || (dash && c == '-'));
    (word(value, false) && folder.is_none_or(|f| word(f, true))).then_some(key)
}

/// The attribute of `local.interface` a key is written as: the value's name, or
/// `<folder>__<value>` with the folder's `-` as `_`.
pub fn interface_local_attr(key: &str) -> String {
    match key.rsplit_once('.') {
        Some((folder, value)) => format!("{}__{}", folder.replace('-', "_"), value),
        None => key.to_string(),
    }
}

/// The text with every `${interface.<export>}` in it spliced, or `None` when it has none.
fn substitute_text(
    s: &str,
    files: &[UsedInterfaceFile],
    read: &mut Vec<String>,
) -> Result<Option<String>, String> {
    let opener = format!("${{{}", INTERFACE_ROOT);
    if !s.contains(&opener) {
        return Ok(None);
    }
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let end = after.find('}').ok_or_else(|| format!("`{}` opens a `${{` that no `}}` closes", s))?;
        let inner = after[..end].trim();
        let is_interface = inner == INTERFACE_ROOT || inner.starts_with(&format!("{}.", INTERFACE_ROOT)) || inner.starts_with(&format!("{}[", INTERFACE_ROOT));
        if !is_interface {
            out.push_str(&rest[i..i + 2 + end + 1]);
            rest = &after[end + 1..];
            continue;
        }
        let whole = format!("${{{}}}", inner);
        let Some(name) = whole_interface_reference(&whole) else {
            return Err(format!(
                "`${{{}}}` is no value of an interface — one is read as `${{{{interface.<folder>.<value>}}}}`",
                inner
            ));
        };
        let o = interface_output(name, files)?;
        note_read(read, name);
        match &o.value {
            serde_yaml::Value::String(t) => out.push_str(t),
            serde_yaml::Value::Number(n) => out.push_str(&n.to_string()),
            serde_yaml::Value::Bool(b) => out.push_str(&b.to_string()),
            _ => {
                return Err(format!(
                    "`${{interface.{}}}` is a list or a map, which a longer text cannot hold — write `\"${{{{interface.{}}}}}\"` as the whole value",
                    name, name
                ))
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(Some(out))
}

/// The value a key names. `<folder>.<value>` is the value of the interface folder of that
/// name. A bare `<value>` is the one every used folder that carries it agrees on — what the
/// organization says once, such as its region; a value two folders carry differently has no
/// bare name, and the message says how to name it.
fn interface_output<'a>(key: &str, files: &'a [UsedInterfaceFile]) -> Result<&'a satz::OfferedOutput, String> {
    interface_read(key, files).map(|(_, o)| o)
}

/// What a key reads and from where: the names of the used interface folders that carry the
/// value — the one folder a named read names, every folder that carries a bare one — and
/// the value. Refused, with what to write instead, as the transpile refuses the read.
pub fn interface_read<'a>(key: &str, files: &'a [UsedInterfaceFile]) -> Result<(Vec<&'a str>, &'a satz::OfferedOutput), String> {
    if files.is_empty() {
        return Err(format!(
            "`${{interface.{}}}` reads an interface folder, and this estate uses none — `use \"<path>/interface.satz\"` brings one in",
            key
        ));
    }
    let folders = || files.iter().map(|f| format!("`{}`", f.interface.name)).collect::<Vec<_>>().join(", ");
    let values = |f: &UsedInterfaceFile| f.interface.outputs.iter().map(|o| format!("`{}`", o.name)).collect::<Vec<_>>().join(", ");
    if let Some((folder, value)) = key.rsplit_once('.') {
        let Some(f) = files.iter().find(|f| f.interface.name == folder) else {
            return Err(format!("`${{interface.{}}}`: no used interface folder is named `{}` — the estate uses {}", key, folder, folders()));
        };
        return f
            .interface
            .outputs
            .iter()
            .find(|o| o.name == value)
            .map(|o| (vec![f.interface.name.as_str()], o))
            .ok_or_else(|| {
                let has = |n: &str| f.interface.outputs.iter().any(|o| o.name == n);
                format!("`${{interface.{}}}`: the interface folder `{}` has no value `{}` — it has {}{}", key, folder, value, values(f), renamed_export_hint(value, &has))
            });
    }
    let carriers: Vec<(&UsedInterfaceFile, &satz::OfferedOutput)> =
        files.iter().filter_map(|f| f.interface.outputs.iter().find(|o| o.name == key).map(|o| (f, o))).collect();
    let Some((_, first)) = carriers.first() else {
        let mut all: Vec<String> = files.iter().flat_map(|f| f.interface.outputs.iter().map(|o| format!("`{}`", o.name))).collect();
        all.sort();
        all.dedup();
        let has = |n: &str| files.iter().any(|f| f.interface.outputs.iter().any(|o| o.name == n));
        return Err(format!("`${{interface.{}}}`: no used interface folder has a value `{}` — they have {}{}", key, key, all.join(", "), renamed_export_hint(key, &has)));
    };
    if carriers.iter().any(|(_, o)| o.value != first.value) {
        return Err(format!(
            "`${{interface.{}}}`: the interface folders {} each have a `{}` and they differ — name the folder: {}",
            key,
            carriers.iter().map(|(f, _)| format!("`{}`", f.interface.name)).collect::<Vec<_>>().join(", "),
            key,
            carriers.iter().map(|(f, _)| format!("`${{{{interface.{}.{}}}}}`", f.interface.name, key)).collect::<Vec<_>>().join(" or ")
        ));
    }
    Ok((carriers.iter().map(|(f, _)| f.interface.name.as_str()).collect(), *first))
}

/// Every string in a value, however deeply nested.
fn collect_strings<'a>(v: &'a serde_yaml::Value, out: &mut Vec<&'a str>) {
    match v {
        serde_yaml::Value::String(s) => out.push(s),
        serde_yaml::Value::Sequence(seq) => {
            for item in seq {
                collect_strings(item, out);
            }
        }
        serde_yaml::Value::Mapping(m) => {
            for (k, val) in m {
                if let serde_yaml::Value::String(k) = k {
                    out.push(k);
                }
                collect_strings(val, out);
            }
        }
        _ => {}
    }
}

/// The resource traversals inside `${…}` in one string. Only `google_*` roots
/// are returned: those are the ones that name an address in this estate.
fn references_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("${") {
        rest = &rest[i + 2..];
        let Some(end) = rest.find('}') else { break };
        let inner = rest[..end].trim();
        rest = &rest[end + 1..];
        if !inner.starts_with("google_") {
            continue;
        }
        let traversal: String = inner
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.' || *c == '-')
            .collect();
        if traversal.matches('.').count() >= 1 {
            out.push(traversal);
        }
    }
    out
}

/// Suppressed resources vanish from emission; any compliance claim whose
/// witness they were then surfaces as broken in `require` — deliberately.
pub fn apply_suppressions(
    folded: &mut Folded,
    suppressions: &[ResolvedSuppression],
) -> Result<(), PipelineError> {
    for sup in suppressions {
        let tf = if sup.tf_type.starts_with("google_") || sup.tf_type.starts_with("__") {
            sup.tf_type.clone()
        } else {
            format!("google_{}", sup.tf_type)
        };
        // Node-scoped grants namespace their labels by structural path; match on
        // the member part. Plain entities match the label exactly.
        let matching: Vec<Address> = folded
            .slots
            .keys()
            .filter(|a| {
                a.tf_type == tf
                    && (a.label == sup.label
                        // `suppress t "folder-a/prj-b::member"` names one node's grant;
                        // a bare member matches that member on every node
                        || a.label
                            .split_once(GRANT_SCOPE_SEP)
                            .is_some_and(|(node, m)| m == sup.label || format!("{}::{}", node, m) == sup.label))
            })
            .cloned()
            .collect();
        if matching.is_empty() {
            return Err(PipelineError {
                file: sup.file.clone(),
                line: sup.line,
                msg: format!(
                    "suppress {} \"{}\" matches nothing — stale suppression (typo or upstream rename)",
                    sup.tf_type, sup.label
                ),
            });
        }
        for addr in matching {
            match &sup.role {
                None => {
                    folded.slots.remove(&addr);
                }
                Some(role) => {
                    let Some(crate::algebra::Slot::Ok(entity)) = folded.slots.get_mut(&addr) else {
                        return Err(PipelineError {
                            file: sup.file.clone(),
                            line: sup.line,
                            msg: format!(
                                "suppress … role on {} \"{}\": the address is in conflict (⊥); suppress the whole member or resolve the conflict first",
                                sup.tf_type, sup.label
                            ),
                        });
                    };
                    let Body::Grant(edges) = &mut entity.body else {
                        return Err(PipelineError {
                            file: sup.file.clone(),
                            line: sup.line,
                            msg: format!(
                                "suppress … role on {} \"{}\": not a grant",
                                sup.tf_type, sup.label
                            ),
                        });
                    };
                    let before = edges.len();
                    edges.retain(|e| &e.role != role);
                    if edges.len() == before {
                        return Err(PipelineError {
                            file: sup.file.clone(),
                            line: sup.line,
                            msg: format!(
                                "suppress {} \"{}\" role \"{}\" matches no edge",
                                sup.tf_type, sup.label, role
                            ),
                        });
                    }
                    if edges.is_empty() {
                        folded.slots.remove(&addr);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Params a release renamed, and what they are called now. A renamed param is a
/// HARD ERROR wherever it is declared, because the failure it prevents is silent:
/// nothing refuses a param no pack reads, so an estate left on the old name keeps
/// transpiling and the pack quietly uses its own default — a different project, a
/// different bucket, an orphaned archive. Every entry stays for one release line and
/// is removed when the fleet is past it; the rule that everyone is on the current
/// version is what makes removal safe.
pub(crate) const RENAMED_PARAMS: &[(&str, &str, &str)] = &[
    (
        "logsink_project_name",
        "logsink_project_id",
        "it is the project id, and the project's display name is now `logsink_project_display_name`",
    ),
    (
        "use_interface_notice",
        "interface_notice_pubsub",
        "the change notice is a choice of delivery forms, `question oneof interface_notice`, and Pub/Sub is its option; the `use \"presets/interface-notice.satz\" when …` line names the new param too",
    ),
    (
        "use_workload_deployer",
        "use_delegation",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "workload_deployers",
        "delegations",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "workload_deployer_folders",
        "delegated_folders",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "deployer_folder_roles",
        "delegated_folders_roles",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "deployer_organization_roles",
        "delegation_organization_roles",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "deployer_group_roles",
        "delegation_group_roles",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "deployer_billing_roles",
        "delegations",
        "the roles a delegation's account holds on the billing account are `billing_roles` of its entry in `delegations` (`presets/delegation.satz`), `roles/billing.user` unless the entry says more (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "use_project_onboarding",
        "use_delegated_projects",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "projects",
        "delegated_projects",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "project_onboarding_folder",
        "delegated_projects_folder",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "use_folder_workload",
        "use_delegation",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "folder_workloads",
        "delegations",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "folder_workload_folders",
        "delegated_folders",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "folder_workload_roles",
        "delegated_folders_roles",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "folder_workload_organization_roles",
        "delegation_organization_roles",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "folder_workload_group_roles",
        "delegation_group_roles",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "use_project_workload",
        "use_delegated_projects",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "project_workload_projects",
        "delegated_projects",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "project_workload_folder",
        "delegated_projects_folder",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "project_workload_shared_projects",
        "delegated_projects",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "project_workload_roles",
        "delegated_projects_roles",
        "delegated access is one base preset and one preset per kind of target: `presets/delegation.satz` (list `delegations`: the account, its infrastructure project, its state bucket and its group), `presets/delegated-folders.satz` (list `delegated_folders`) and `presets/delegated-projects.satz` (list `delegated_projects`), each entry of which names its delegation (`presets/CHANGELOG.md`, Breaking changes, has the steps)",
    ),
    (
        "svc_iac_users_group",
        "estate_account_user_group",
        "the param names the estate account user group, the group whose members may act as the estate account; its value, the group's name, stays as it is (`presets/CHANGELOG.md`, Breaking changes, v0.102.0)",
    ),
];

/// Params a release removed, and why. Refused like a renamed param, for the same reason:
/// a param no pack reads is not an error, so an estate left binding one would transpile
/// and quietly lose the choice it made. An entry stays for one release line.
pub(crate) const REMOVED_PARAMS: &[(&str, &str)] = &[
    (
        "delegation_project_folder",
        "every delegation's infrastructure project is created in the infrastructure folder, `google_folder.infra_folder`, beside the organization's own; there is no choice left to make. Delete the line: a project that stood elsewhere moves into that folder at the next apply, in place (`presets/CHANGELOG.md`, Breaking changes, v0.102.0)",
    ),
    (
        "deployer_project_folder",
        "every delegation's infrastructure project is created in the infrastructure folder, `google_folder.infra_folder`; there is no choice left to make. Delete the line (`presets/CHANGELOG.md`, Breaking changes, v0.102.0)",
    ),
    (
        "folder_workload_project_folder",
        "every delegation's infrastructure project is created in the infrastructure folder, `google_folder.infra_folder`; there is no choice left to make. Delete the line (`presets/CHANGELOG.md`, Breaking changes, v0.102.0)",
    ),
];

/// The fields of a list param's entries a release renamed: (list param, old field, new
/// field). An entry that still carries the old field is refused naming the new one, ahead of
/// the generic "no field of this list" refusal.
pub(crate) const RENAMED_FIELDS: &[(&str, &str, &str)] = &[("delegations", "owner_group", "estate_account_user_group")];

/// The refusal of a list param's binding whose entry still carries a field a release
/// renamed, naming the entry and the new field — at the binding's line, before a pack's
/// `each` would stop on the missing field inside the pack.
fn renamed_field_in(list: &str, value: &serde_yaml::Value) -> Option<String> {
    let serde_yaml::Value::Sequence(entries) = value else { return None };
    RENAMED_FIELDS.iter().filter(|(l, _, _)| *l == list).find_map(|(_, from, to)| {
        entries.iter().enumerate().find_map(|(n, e)| {
            let serde_yaml::Value::Mapping(fields) = e else { return None };
            fields.contains_key(*from).then(|| {
                let which = match fields.get("name").and_then(|v| v.as_str()) {
                    Some(name) => format!("entry `{}`", name),
                    None => format!("entry {}", n + 1),
                };
                format!(
                    "{}: {} has `{}`, which was renamed to `{}` — rename the field in every entry of `{}`",
                    list, which, from, to, list
                )
            })
        })
    })
}

/// The exports a release renamed: (old name, new name). A read of the old name names the
/// new one; a read of the new name from an interface folder that still carries the old one
/// says the folder was copied before the rename.
pub const RENAMED_EXPORTS: &[(&str, &str)] = &[
    ("iac_account", "estate_account"),
    ("account_group", "estate_account_user_group"),
    ("deploy_project_id", "infrastructure_project_id"),
];

/// `Some(error)` if this param name was renamed. Declared anywhere — an estate, a
/// `.local` fork, a pack — it stops the transpile and names the replacement.
pub(crate) fn renamed_param(name: &str, file: &str, line: usize) -> Option<PipelineError> {
    if let Some((_, why)) = REMOVED_PARAMS.iter().find(|(from, _)| *from == name) {
        return Some(PipelineError {
            file: file.to_string(),
            line,
            msg: format!(
                "param `{}` was removed — {}. A param no pack reads is not an error, so leaving it would silently do nothing.",
                name, why
            ),
        });
    }
    RENAMED_PARAMS.iter().find(|(from, _, _)| *from == name).map(|(_, to, why)| PipelineError {
        file: file.to_string(),
        line,
        msg: format!(
            "param `{}` was renamed to `{}` — {}. Rename it here; a param no pack reads is not an error, so leaving it would silently take the new param's default instead.",
            name, to, why
        ),
    })
}

/// What a read of `value` from an interface folder that has no such value is told beyond
/// the values it has, when a release renamed it: the new name, or — the folder carrying
/// the old name — that the folder is to be copied again.
fn renamed_export_hint(value: &str, has: &dyn Fn(&str) -> bool) -> String {
    if let Some((_, to)) = RENAMED_EXPORTS.iter().find(|(from, _)| *from == value) {
        return format!(". `{}` was renamed to `{}` — read `{}`", value, to, to);
    }
    if let Some((from, _)) = RENAMED_EXPORTS.iter().find(|(_, to)| *to == value).filter(|(from, _)| has(from)) {
        return format!(
            ". The folder carries `{}`, the name of `{}` before it was renamed — it was copied from an older transpile of the organization's estate; copy it again",
            from, value
        );
    }
    String::new()
}

/// A pack the library MOVED, and where it lives now. `from` is either an exact
/// path or a directory prefix ending in `/`, which covers the forks and adoption
/// deltas beside it (`<x>.local.satz`, `<x>.diff.satz`) without a row each.
///
/// A `use` of a moved path is refused, and the refusal is the whole of it: satz
/// rewrites no estate for a move. `edit` is the hand edit the refusal names, and
/// `presets/CHANGELOG.md` under `## Breaking changes` carries the same steps in full.
/// Like a renamed param, an entry stays for one release line and is removed once
/// the fleet is past it.
struct MovedPack {
    from: &'static str,
    to: &'static str,
    why: &'static str,
    edit: &'static str,
}

const MOVED_PACKS: &[MovedPack] = &[
    MovedPack {
        from: "presets/cis-extensions/",
        to: "presets/cis/",
        why: "the CIS packs live in one folder, the baseline beside the extensions it gates",
        edit: "Change the path inside the quotes and nothing else on this line; a `.local.satz` fork and its `.diff.satz` move to the new folder as they are, and the pristine copy at the old path is deleted",
    },
    MovedPack {
        from: "presets/CIS-GCP-Foundation-4.0.satz",
        to: "presets/cis/CIS-GCP-Foundation-4.0.satz",
        why: "the CIS packs live in one folder, and the baseline declares its own `google_org_policy_policy { … }` now",
        edit: "Change the path inside the quotes, and move the line of the pristine baseline out of `google_org_policy_policy { … }` to the top level; the line of a `.local.satz` fork stays inside the block, and the fork and its `.diff.satz` move to the new folder as they are. The pristine copy at the old path is deleted, not moved",
    },
    MovedPack {
        from: "presets/workload-deployer.satz",
        to: "presets/delegation.satz",
        why: "delegated access is one base preset, `presets/delegation.satz`, and one preset per kind of target; the folders a delegation's account works in are `presets/delegated-folders.satz`",
        edit: "Change the path inside the quotes, add `use \"presets/delegated-folders.satz\" when use_delegated_folders` for the folders, and rename the params the transpile then names — `presets/CHANGELOG.md` under Breaking changes has the steps",
    },
    MovedPack {
        from: "presets/folder-workload.satz",
        to: "presets/delegation.satz",
        why: "delegated access is one base preset, `presets/delegation.satz`, and one preset per kind of target; the folders a delegation's account works in are `presets/delegated-folders.satz`",
        edit: "Change the path inside the quotes, add `use \"presets/delegated-folders.satz\" when use_delegated_folders` for the folders, and rename the params the transpile then names — `presets/CHANGELOG.md` under Breaking changes has the steps",
    },
    MovedPack {
        from: "presets/project-onboarding.satz",
        to: "presets/delegated-projects.satz",
        why: "a delegated project is worked by the account of a delegation, `presets/delegation.satz`, and has none of its own",
        edit: "Change the path inside the quotes, add `use \"presets/delegation.satz\" when use_delegation` with an entry of `delegations` per account, and rename the params the transpile then names — `presets/CHANGELOG.md` under Breaking changes has the steps",
    },
    MovedPack {
        from: "presets/project-workload.satz",
        to: "presets/delegated-projects.satz",
        why: "a delegated project is worked by the account of a delegation, `presets/delegation.satz`, and has none of its own",
        edit: "Change the path inside the quotes, add `use \"presets/delegation.satz\" when use_delegation` with an entry of `delegations` per account, and rename the params the transpile then names — `presets/CHANGELOG.md` under Breaking changes has the steps",
    },
];

/// Where a `use` path lives now, if the library moved it.
///
/// A directory entry carries everything under it. An exact entry carries the
/// pack's own siblings too — `<stem>.local.satz`, the estate's fork, and
/// `<stem>.diff.satz`, its adoption delta — because a fork left behind at the old
/// path is the worst case of all: nothing would refuse it, and the estate would
/// transpile that copy forever.
fn moved_to(use_path: &str) -> Option<(String, &'static MovedPack)> {
    MOVED_PACKS.iter().find_map(|m| {
        if let Some(rest) = m.from.strip_suffix('/') {
            return use_path
                .strip_prefix(m.from)
                .filter(|_| !rest.is_empty())
                .map(|tail| (format!("{}{}", m.to, tail), m));
        }
        if use_path == m.from {
            return Some((m.to.to_string(), m));
        }
        let from_stem = m.from.strip_suffix(".satz")?;
        let to_stem = m.to.strip_suffix(".satz")?;
        let sibling = use_path
            .strip_prefix(from_stem)
            .filter(|s| s.starts_with('.') && s.ends_with(".satz"))?;
        Some((format!("{}{}", to_stem, sibling), m))
    })
}

/// `Some(error)` if this `use` names a pack that moved.
///
/// Refused rather than followed: the old file is still on disk in every estate
/// that fetched it, so a `use` of the old path keeps transpiling against a copy
/// nothing will ever update again — a pack frozen at the version it had the day
/// the library moved it, with no sign that anything is wrong.
fn moved_pack(use_path: &str, file: &str, line: usize) -> Option<PipelineError> {
    moved_to(use_path).map(|(to, m)| PipelineError {
        file: file.to_string(),
        line,
        msg: format!(
            "use \"{}\": this pack moved to \"{}\" — {}. {}. Commenting the line out instead takes what the pack created off the organization at the next apply. `satz get-presets` installs the pack at its new path; `## Breaking changes` in presets/CHANGELOG.md has every step.",
            use_path, to, m.why, m.edit
        ),
    })
}

/// Transpile an estate source to per-file fragments plus the estate environment.
pub fn compile_estate(
    file_name: &str,
    src: &str,
    types: &dyn TypeResolver,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> Result<FrontEnd, PipelineError> {
    compile_estate_using(file_name, src, &[], types, load)
}

/// `compile_estate` with `extra_uses` at the estate's top level, as if the estate `use`d
/// each of them: `check-request` transpiles the estate with the request file in place, so
/// what the transpile would refuse once the file is vendored is refused before the pull
/// request — an entry without a field the pack's `each` body reads, a key the list holds.
pub fn compile_estate_using(
    file_name: &str,
    src: &str,
    extra_uses: &[&str],
    types: &dyn TypeResolver,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> Result<FrontEnd, PipelineError> {
    compile_estate_bound(file_name, src, extra_uses, &[], types, load)
}

/// `compile_estate_using` with inputs bound from outside — `satz transpile --input
/// <name>=<value>`, the outermost document: it wins over every file's binding. A name no
/// file declares in an `inputs` block is refused, listing the inputs; a value is read by
/// the input's kind — a string as written, a number, a bool, a list in Satz syntax.
pub fn compile_estate_bound(
    file_name: &str,
    src: &str,
    extra_uses: &[&str],
    input_bindings: &[(String, String)],
    types: &dyn TypeResolver,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> Result<FrontEnd, PipelineError> {
    let mut file = satz::parse(src)
        .map_err(|e| PipelineError { file: file_name.to_string(), line: e.line, msg: e.msg })?;
    let bindings = NamedBindings::take(&mut file);
    for path in extra_uses {
        file.items.push(Entry::Use { path: path.to_string(), as_key: None, named: None, when: None, line: 0 });
    }
    if let Some(i) = &file.interface_file {
        return perr(
            file_name,
            i.line,
            format!(
                "interface \"{}\": this is an interface file satz generated from the estate `{}` — a workload estate `use`s it; it is no estate of its own",
                i.name, i.estate
            ),
        );
    }
    let (seed, contributions, declared_inputs, deferred) = seed_or_deferred(&file, file_name, &bindings, load);
    let mut outer = bind_inputs(&file, &declared_inputs, input_bindings, file_name)?;
    for (k, v) in seed {
        outer.entry(k).or_insert(v);
    }
    let env = build_env(&file, &outer, file_name)?;
    let mut own = Fragment::default();
    let mut all = Vec::new();
    let mut w = Walk {
        types,
        load,
        genv: env.clone(),
        config: BTreeMap::new(),
        config_sites: BTreeMap::new(),
        config_rendering: BTreeMap::new(),
        inputs: BTreeMap::new(),
        hcl: Vec::new(),
        claims: Vec::new(),
        questions: Vec::new(),
        notices: Vec::new(),
        actions: Vec::new(),
        exports: Vec::new(),
        requests: Vec::new(),
        named_requests: Vec::new(),
        interfaces: Vec::new(),
        named_interfaces: Vec::new(),
        interface_files: Vec::new(),
        use_chain: vec![file_name.to_string()],
        declared: BTreeMap::new(),
        frame: Env::new(),
        locals_of: BTreeMap::new(),
        names: BTreeMap::new(),
        bindings,
        named: None,
        named_uses: Vec::new(),
        named_tfvars: Env::new(),
        named_acks: Env::new(),
    };
    w.note_inputs(&file, file_name)?;
    w.register_names(&file, file_name)?;
    w.open_frame(&file, file_name)?;
    for r in &file.requests {
        w.fill_defaults(r, file_name)?;
    }
    w.items(&file.items, file_name, &mut own, &mut all, &[])?;
    // the estate's own local values leave the namespace: what remains is the params
    w.stash_frame();
    let locals_of = std::mem::take(&mut w.locals_of);
    check_local_targets(&file, file_name, &w.requests, &contributions, &w.names)?;
    let mut tfvars = w.genv;
    // An acknowledgement is not configuration: nothing reads it (`satz preset-graph`
    // refuses a pack that does), so it is no variable, and binding it moves no line of
    // the emission.
    let notices = w.notices;
    for n in notices.iter().filter(|p| p.named.is_none()).flat_map(|p| &p.notices) {
        tfvars.remove(&n.param);
    }
    // a named use's acknowledgements, as the estate binds them: what its notices are read by
    let named_acks = std::mem::take(&mut w.named_acks);
    let named_uses = w.named_uses;
    check_named_names(&named_uses, &tfvars, &w.inputs, &w.names, &own, &all, file_name)?;
    tfvars.extend(w.named_tfvars);
    let config = w.config;
    let config_sites = w.config_sites;
    let walked_actions = w.actions;
    let walked_exports = w.exports;
    let walked_requests = w.requests;
    let named_requests = w.named_requests;
    let walked_interfaces = w.interfaces;
    let named_interfaces = w.named_interfaces;
    let interface_files = merge_interface_files(w.interface_files)?;
    let mut hcl: Vec<HclPassthrough> = file
        .hcl_blocks
        .iter()
        .map(|h| HclPassthrough {
            file: file_name.to_string(),
            body: h.body.clone(),
            trust: h.trust.clone(),
            line: h.line,
        })
        .collect();
    hcl.extend(w.hcl);
    let mut suppressions = Vec::new();
    let estate_scope = scoped(&env, &locals_of, file_name);
    for sup in &file.suppressions {
        suppressions.push(ResolvedSuppression {
            tf_type: sup.tf_type.clone(),
            label: resolve_str(&sup.label, &estate_scope, file_name, sup.line)?,
            role: sup
                .role
                .as_ref()
                .map(|r| resolve_str(r, &estate_scope, file_name, sup.line))
                .transpose()?,
            file: file_name.to_string(),
            line: sup.line,
        });
    }
    all.insert(0, own);
    named::refuse_identical(&named_uses, &all, file_name)?;
    // The estate's own claims come first: an estate may claim a control it
    // implements inline, exactly as a pack does.
    let mut claims = Vec::new();
    if !file.claims.is_empty() {
        claims.push(pack_claims(&file, file_name));
    }
    claims.extend(w.claims);

    // The estate's own actions come first, then the `use`-visit order — the same
    // order `hcl` is assembled in, so "declaration order" means one thing in this
    // language and not two.
    let mut actions = Vec::new();
    for a in &file.actions {
        actions.push(resolve_action(a, file_name, false, &scoped(&tfvars, &locals_of, file_name))?);
    }
    for (f, a) in &walked_actions {
        actions.push(resolve_action(a, f, true, &scoped(&tfvars, &locals_of, f))?);
    }
    // A name is how `--only` selects one and how a runbook refers to it, so two
    // actions answering to the same name is a hard error naming both files — the
    // rule the fold already applies to a repeated address.
    for (i, a) in actions.iter().enumerate() {
        if let Some(first) = actions[..i].iter().find(|b| b.name == a.name) {
            return Err(PipelineError {
                file: a.file.clone(),
                line: a.line,
                msg: format!(
                    "action \"{}\": declared twice — {}:{} and {}:{}",
                    a.name, first.file, first.line, a.file, a.line
                ),
            });
        }
    }

    // The estate's own exports first, then the `use`-visit order. One name in one
    // interface is one output: the same name with the same value and description is one
    // export (the fold's idempotence), a different one is a hard error naming both files.
    // The same interface in two files is one interface.
    let mut exports: Vec<ResolvedExport> = Vec::new();
    let own_interfaces = interfaces_of(&file, file_name, &scoped(&tfvars, &locals_of, file_name))?;
    let declared = exports_of(&file, file_name, &own_interfaces).into_iter().map(|(f, i, x)| WalkedExport::Declared(f, i, x)).chain(walked_exports);
    for walked in declared {
        let r = match walked {
            WalkedExport::Named(r) => r,
            WalkedExport::Declared(f, interface, x) => ResolvedExport {
                interface,
                name: x.name.clone(),
                value: match &x.value {
                    satz::ExportValue::Value(v) => resolve_value(v, &scoped(&tfvars, &locals_of, &f), &f, x.line)?,
                    satz::ExportValue::All(_) => serde_yaml::Value::Null,
                },
                all: match &x.value {
                    satz::ExportValue::All(t) => Some(t.clone()),
                    satz::ExportValue::Value(_) => None,
                },
                description: x.description.clone(),
                attach: x.attach.clone(),
                under: x.under.clone(),
                file: f,
                line: x.line,
            },
        };
        match exports.iter().find(|e| e.name == r.name && e.interface == r.interface) {
            Some(first) if first.value == r.value && first.all == r.all && first.under == r.under && first.description == r.description && first.attach == r.attach => {}
            Some(first) => {
                let what = match &r.interface {
                    Some(i) => format!("interface \"{}\": export \"{}\"", i, r.name),
                    None => format!("export \"{}\"", r.name),
                };
                return perr(
                    &r.file,
                    r.line,
                    format!(
                        "{}: two different values — {}:{} and {}:{}; one name is one output, so keep one of them or rename the other",
                        what, first.file, first.line, r.file, r.line
                    ),
                );
            }
            None => exports.push(r),
        }
    }
    // Every interface carries the core exports, so a project's export of the same
    // name would be two outputs of one name in one module.
    for r in exports.iter().filter(|e| e.interface.is_some()) {
        if let Some(core) = exports.iter().find(|e| e.interface.is_none() && e.name == r.name) {
            return perr(
                &r.file,
                r.line,
                format!(
                    "interface \"{}\": export \"{}\" has the name of a core export ({}:{}), which every interface carries — rename it",
                    r.interface.as_deref().unwrap_or_default(),
                    r.name,
                    core.file,
                    core.line
                ),
            );
        }
    }

    // A named use's core export is the output `<name>__<export>`, and an interface's is
    // `<interface>__<export>` with `-` as `_`: a use and an interface of one name would
    // write one output twice.
    for u in &named_uses {
        let output = |x: &ResolvedExport| x.interface.as_ref().map(|i| format!("{}{}{}", i.replace('-', "_"), satz::NAMED_SEP, x.name));
        let prefix = format!("{}{}", u.name, satz::NAMED_SEP);
        for core in exports.iter().filter(|e| e.interface.is_none() && e.name.starts_with(&prefix)) {
            if let Some(other) = exports.iter().find(|e| output(e).as_deref() == Some(core.name.as_str())) {
                return perr(
                    file_name,
                    u.line,
                    format!(
                        "use \"{}\" named {}: its export `{}` ({}:{}) is the output `{}`, and so is the export `{}` of the interface \"{}\" ({}:{}) — rename the use or the interface",
                        u.path,
                        u.name,
                        core.name.trim_start_matches(&prefix),
                        core.file,
                        core.line,
                        core.name,
                        other.name,
                        other.interface.as_deref().unwrap_or_default(),
                        other.file,
                        other.line
                    ),
                );
            }
        }
    }

    let declared_interfaces: Vec<(String, satz::InterfaceDecl, bool)> =
        own_interfaces.into_iter().map(|(i, from_pack)| (file_name.to_string(), i, from_pack)).chain(walked_interfaces).collect();
    // a named use's interface is its own folder: one of the same name declared outside the
    // use would merge with it, and the use's values would reach another folder's readers
    let mut named_folders: BTreeMap<String, String> = BTreeMap::new();
    for (n, f, i) in &named_interfaces {
        let u = named_uses.iter().find(|u| &u.name == n).expect("a walked use");
        if let Some((of, oi, _)) = declared_interfaces.iter().find(|(_, o, _)| o.name == i.name) {
            return perr(
                file_name,
                u.line,
                format!(
                    "use \"{}\" named {}: its interface \"{}\" ({}:{}) is the folder `{}`, and so is the interface \"{}\" ({}:{}) — rename the use or the interface",
                    u.path,
                    u.name,
                    i.name.trim_start_matches(&format!("{}-", u.name)),
                    f,
                    i.line,
                    i.name,
                    oi.name,
                    of,
                    oi.line
                ),
            );
        }
        named_folders.insert(i.name.clone(), n.clone());
    }
    let declared_interfaces = declared_interfaces.into_iter().chain(named_interfaces.into_iter().map(|(_, f, i)| (f, i, false))).collect();
    let interfaces = resolve_interfaces(declared_interfaces, &exports, &tfvars, &named_folders)?;

    // the estate's own questions first, then those of the packs it used
    let mut questions = Vec::new();
    if !file.questions.is_empty() {
        questions.push(pack_questions(&file, file_name));
    }
    questions.extend(w.questions);
    check_oneof(&questions, &tfvars, true)?;

    if let Some(e) = deferred {
        return Err(e); // the walk was happy; the seed pass was not, and it is the one with something to say
    }
    check_param_shapes(file_name, src, types, load)?;
    let privates = file.privates.iter().map(|x| ResolvedPrivate { address: x.address.clone(), file: file_name.to_string(), line: x.line }).collect();
    let declared_requests: Vec<(String, satz::RequestDecl)> =
        file.requests.iter().map(|r| (file_name.to_string(), r.clone())).chain(walked_requests).collect();
    let mut requests = resolve_requests(&declared_requests, &tfvars, &locals_of)?;
    requests.extend(named_requests);
    let inputs: Vec<DeclaredInput> = w.inputs.into_values().collect();
    let config_rendering = w.config_rendering;
    // what satz composes from the params reads each one as its value, the read resolved
    let mut env = env;
    env.extend(named_acks);
    drop_no_values(&mut env);
    drop_no_values(&mut tfvars);
    resolve_interface_in_params(&mut env, &interface_files).map_err(|(param, msg)| param_error(&file, file_name, &param, msg))?;
    resolve_interface_in_tfvars(&mut tfvars, &inputs, &interface_files).map_err(|(param, msg)| param_error(&file, file_name, &param, msg))?;
    Ok(FrontEnd { fragments: all, env, config, config_sites, config_rendering, inputs, tfvars, suppressions, privates, requests, hcl, claims, actions, questions, notices, contributions, exports, interfaces, estate: file.estate.clone(), interface_files, named: named_uses })
}

/// The interface files the estate uses, each once. The same file used twice is one. Two
/// files may carry a value of one name: read by its bare name it must be the same in both,
/// which the read judges (`interface_output`). A lookup two files carry must read the same,
/// because both are written as one `data` block; two files of one interface name are
/// refused, because the name is how a value is told apart.
fn merge_interface_files(used: Vec<UsedInterfaceFile>) -> Result<Vec<UsedInterfaceFile>, PipelineError> {
    let mut out: Vec<UsedInterfaceFile> = Vec::new();
    for u in used {
        if out.iter().any(|o| o.file == u.file) {
            continue;
        }
        if let Some(first) = out.iter().find(|o| o.interface.name == u.interface.name) {
            return perr(
                &u.file,
                u.interface.line,
                format!("two used interface files are both named `{}` — {} and {}; a value is read by that name, so use one of them", u.interface.name, first.file, u.file),
            );
        }
        for l in &u.interface.lookups {
            for earlier in &out {
                if let Some(first) = earlier.interface.lookups.iter().find(|x| x.address == l.address) {
                    if first.arguments != l.arguments || first.reads != l.reads {
                        return perr(
                            &u.file,
                            l.line,
                            format!(
                                "{}: two used interface files read it differently — {}:{} and {}:{}; one address is one `data` block, so use one of them",
                                l.address, earlier.file, first.line, u.file, l.line
                            ),
                        );
                    }
                }
            }
        }
        out.push(u);
    }
    Ok(out)
}

/// The interfaces, each with what it uses. A `use interface` names an interface some file
/// of the estate declares, is gated by its `when` like a pack line, and may not close a
/// cycle; two exports of one name reaching one module from two interfaces are refused
/// naming both files.
fn resolve_interfaces(
    declared: Vec<(String, satz::InterfaceDecl, bool)>,
    exports: &[ResolvedExport],
    env: &Env,
    named: &BTreeMap<String, String>,
) -> Result<Vec<ResolvedInterface>, PipelineError> {
    // name -> (first file, first line, direct uses with where each is written)
    type Declared = BTreeMap<String, (String, usize, Vec<(String, String, usize)>)>;
    let mut by_name: Declared = BTreeMap::new();
    // an interface is common when a pack declares it or any declaration marks it
    let mut common: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (f, i, from_pack) in &declared {
        by_name.entry(i.name.clone()).or_insert_with(|| (f.clone(), i.line, Vec::new()));
        if i.common || *from_pack {
            common.insert(i.name.clone());
        }
    }
    for (f, i, _) in &declared {
        for u in &i.uses {
            if let Some(p) = &u.when {
                if let Some(e) = renamed_param(p, f, u.line) {
                    return Err(e);
                }
                if !env.contains_key(p) {
                    return perr(
                        f,
                        u.line,
                        format!("use interface … when {}: unknown param `{}` — a `when` on a param nobody declares would silently drop the interface", p, p),
                    );
                }
                if let Some(v) = env.get(p) {
                    read_no_value(v, f, u.line)?;
                }
                if !truthy(env.get(p)) {
                    continue;
                }
            }
            for n in &u.names {
                if !by_name.contains_key(n) {
                    let known: Vec<&str> = by_name.keys().map(String::as_str).filter(|k| *k != i.name).collect();
                    return perr(
                        f,
                        u.line,
                        format!(
                            "use interface \"{}\": no file this estate uses declares `interface \"{}\"`{}",
                            n,
                            n,
                            if known.is_empty() { String::new() } else { format!(" — the interfaces it declares: {}", known.join(", ")) }
                        ),
                    );
                }
                let direct = &mut by_name.get_mut(&i.name).expect("declared above").2;
                if !direct.iter().any(|(d, _, _)| d == n) {
                    direct.push((n.clone(), f.clone(), u.line));
                }
            }
        }
    }
    // the closure of one interface, refusing a cycle with its chain
    fn reach(
        name: &str,
        by_name: &Declared,
        chain: &mut Vec<String>,
        out: &mut Vec<String>,
    ) -> Result<(), PipelineError> {
        for (n, f, line) in &by_name[name].2 {
            if chain.contains(n) {
                let mut c = chain.clone();
                c.push(n.clone());
                return perr(f, *line, format!("use interface \"{}\": a cycle — {}", n, c.join(" → ")));
            }
            if !out.contains(n) {
                out.push(n.clone());
            }
            chain.push(n.clone());
            reach(n, by_name, chain, out)?;
            chain.pop();
        }
        Ok(())
    }
    let mut out = Vec::new();
    for (name, (file, line, _)) in &by_name {
        let mut uses = Vec::new();
        reach(name, &by_name, &mut vec![name.clone()], &mut uses)?;
        // a common interface travels into every project's folder, so what it carries may
        // be no single project's
        if common.contains(name) {
            if let Some((n, f, l)) = by_name[name].2.iter().find(|(n, _, _)| !common.contains(n)) {
                return perr(
                    f,
                    *l,
                    format!(
                        "interface \"{}\" is common and uses `{}`, which is one project's — every project's folder carries a common interface, and with it `{}`'s values. Mark `{}` common, or use it from the project's own interface",
                        name, n, n, n
                    ),
                );
            }
        }
        // one name, one output of the module: the interface's own exports and those of
        // every interface it uses may not meet
        let mut seen: BTreeMap<&str, &ResolvedExport> = BTreeMap::new();
        for from in std::iter::once(name).chain(uses.iter()) {
            for x in exports.iter().filter(|x| x.interface.as_deref() == Some(from.as_str())) {
                if let Some(first) = seen.get(x.name.as_str()) {
                    return perr(
                        &x.file,
                        x.line,
                        format!(
                            "interface \"{}\": export \"{}\" reaches its module from two interfaces — `{}` ({}:{}) and `{}` ({}:{}); one name is one output, so rename one of them",
                            name,
                            x.name,
                            first.interface.as_deref().unwrap_or_default(),
                            first.file,
                            first.line,
                            from,
                            x.file,
                            x.line
                        ),
                    );
                }
                seen.insert(x.name.as_str(), x);
            }
        }
        out.push(ResolvedInterface { name: name.clone(), common: common.contains(name), uses, file: file.clone(), line: *line, named: named.get(name).cloned() });
    }
    Ok(out)
}

/// Resolve one action's arguments against the finished parameter namespace. An
/// unknown param is a hard error here exactly as it is in a resource body — an
/// argument list that silently loses a value is a command run against the wrong
/// organization.
fn resolve_action(
    a: &satz::ActionDecl,
    file_name: &str,
    from_pack: bool,
    env: &Env,
) -> Result<ResolvedAction, PipelineError> {
    let resolve_all = |parts: &[Vec<StrPart>]| -> Result<Vec<String>, PipelineError> {
        parts.iter().map(|p| resolve_str(p, env, file_name, a.line)).collect()
    };
    Ok(ResolvedAction {
        file: file_name.to_string(),
        name: a.name.clone(),
        reason: a.reason.clone(),
        run: a.run.clone(),
        args: resolve_all(&a.args)?,
        execute_args: resolve_all(&a.execute_args)?,
        phase: a.phase.clone(),
        from_pack,
        line: a.line,
    })
}

/// A `question oneof` names existing boolean params, so the answer set stays a
/// plain param map — and satz gains a check it could not make before: at most one
/// branch may be true, or exactly one when the group says `required`.
///
/// Without it the same mistake surfaces as an opaque fold conflict on whatever
/// address the two branches happen to share, which names neither the choice nor
/// the question. This is a user-visible win with no interview built at all.
///
/// Two true branches are a contradiction wherever they are met. A `required`
/// choice with NO branch set is refused only with `require_answer` — at transpile.
/// The questions report passes `false`: that state is exactly the one it exists
/// to report, as an unanswered, blocking question an interview can still ask.
pub fn check_oneof(questions: &[PackQuestions], env: &Env, require_answer: bool) -> Result<(), PipelineError> {
    for pq in questions {
        for q in &pq.questions {
            if !q.oneof {
                continue;
            }
            let on: Vec<&str> = q
                .options
                .iter()
                .filter(|o| truthy(env.get(&o.param)))
                .map(|o| o.param.as_str())
                .collect();
            if on.len() > 1 {
                return Err(PipelineError {
                    file: pq.file.clone(),
                    line: q.line,
                    msg: format!(
                        "{}: {} — but {} are both true. Exactly one branch of this choice may be set.",
                        q.subject,
                        q.prompt,
                        on.join(" and ")
                    ),
                });
            }
            // A choice nobody is asked — its `ask_when` param is false — is not
            // one nobody made: the branches it would pick between are off with
            // it. The contradiction check above still applies; this one does not.
            let asked = q.ask_when.as_ref().map(|gate| truthy(env.get(gate))).unwrap_or(true);
            if require_answer && q.required && asked && on.is_empty() {
                return Err(PipelineError {
                    file: pq.file.clone(),
                    line: q.line,
                    msg: format!(
                        "{}: {} — no branch is set, and this choice is required. Set one of: {}.",
                        q.subject,
                        q.prompt,
                        q.options.iter().map(|o| o.param.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                });
            }
        }
    }
    Ok(())
}

fn pack_questions(file: &satz::File, file_name: &str) -> PackQuestions {
    PackQuestions {
        pack: file.estate.clone().unwrap_or_default(),
        version: file.version.clone().unwrap_or_else(|| "unversioned".to_string()),
        file: file_name.to_string(),
        questions: file.questions.clone(),
        named: None,
        named_params: Default::default(),
    }
}

/// A named use's questions under the names the HCL code gives its params: `web__vm_zone`
/// for `vm_zone`, so the description of `variable "web--vm-zone"` is the question's prompt
/// and a choice is judged against the use's own params.
fn named_questions(pq: PackQuestions, name: &str, owned: &std::collections::BTreeSet<String>) -> PackQuestions {
    renamed_questions(pq, name, owned, named::variable_name)
}

/// A named use's questions under the names the estate binds: `web.vm_zone` for `vm_zone`, and
/// a choice's name `web.<choice>` — what `satz questions` reports and an answer is written as.
fn bound_questions(pq: PackQuestions, name: &str, owned: &std::collections::BTreeSet<String>) -> PackQuestions {
    let mut pq = renamed_questions(pq, name, owned, named::bound_name);
    for q in pq.questions.iter_mut().filter(|q| q.oneof) {
        q.subject = named::bound_name(name, &q.subject);
    }
    pq
}

/// `pq` of the named use `name`: every param it names that the use owns, renamed by `to`. A
/// question asks only params of the file that declares it, so every one is the use's.
fn renamed_questions(mut pq: PackQuestions, name: &str, owned: &std::collections::BTreeSet<String>, to: fn(&str, &str) -> String) -> PackQuestions {
    let rename = |p: &mut String| {
        if owned.contains(p.as_str()) {
            *p = to(name, p);
        }
    };
    for q in &mut pq.questions {
        rename(&mut q.subject);
        q.options.iter_mut().for_each(|o| rename(&mut o.param));
        if let Some(w) = q.ask_when.as_mut() {
            rename(w);
        }
    }
    pq.named = Some(name.to_string());
    pq.named_params = owned.clone();
    pq
}

fn pack_claims(file: &satz::File, file_name: &str) -> PackClaims {
    PackClaims {
        pack: file.estate.clone().unwrap_or_default(),
        version: file.version.clone().unwrap_or_else(|| "unversioned".to_string()),
        file: file_name.to_string(),
        claims: file.claims.clone(),
    }
}

/// The estate's merged parameter table: its own params plus those of every file
/// it `use`s, first definition wins. Commands that need only the variable table
/// — the org-policy trio, bootstrap — can stop here instead of routing the
/// estate through generated YAML to read a `variables:` block back out.
///
/// It resolves no types at all, and that is the point: a parameter table does
/// not depend on merge class or intrinsic scope, so demanding a loaded schema
/// registry would be dead weight — and a resolver that GUESSES instead is worse
/// than none. Two attempts at guessing failed on real estates: one called
/// `google_organization_iam_member` an Entity and rejected every grant pack in
/// the fleet, the other read `labels { … }` inside a project as a resource map
/// named `google_labels`. Nested attribute blocks and resource maps are the same
/// syntax; only a schema tells them apart, and this walk does not need to know.
///
/// `both_routes_agree_on_the_variable_table` in the bin pins the result against
/// the YAML route it replaced.
pub fn estate_params(
    file_name: &str,
    src: &str,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> Result<Env, PipelineError> {
    let mut file = satz::parse(src)
        .map_err(|e| PipelineError { file: file_name.to_string(), line: e.line, msg: e.msg })?;
    let bindings = NamedBindings::take(&mut file);
    let (seed, _, _, deferred) = seed_or_deferred(&file, file_name, &bindings, load);
    let mut env = build_env(&file, &seed, file_name)?;
    let mut sink = Vec::new();
    let mut inputs = Vec::new();
    let mut used = Vec::new();
    collect_params(&file.items, file_name, load, &mut env, 0, &mut sink, &mut inputs, &mut used, &mut Vec::new(), Some(&bindings))?;
    if let Some(e) = deferred {
        return Err(e);
    }
    drop_no_values(&mut env);
    let used = merge_interface_files(used)?;
    resolve_interface_in_params(&mut env, &used).map_err(|(param, msg)| param_error(&file, file_name, &param, msg))?;
    Ok(env)
}

/// An error about a param, at the line the estate binds it on — at the estate's top when
/// a pack declares it.
fn param_error(file: &File, file_name: &str, param: &str, msg: String) -> PipelineError {
    let line = file.params.iter().find(|(n, _, _)| n == param).map(|(_, _, l)| *l).unwrap_or(0);
    PipelineError { file: file_name.to_string(), line, msg }
}

/// One pack's contribution to a list param another file declares: what a pack needs
/// allowed, added where the estate's own binding of that param is.
///
/// `applied` is false when no file this estate uses declares `param` — the pack that
/// declares it is off, so there is nothing to add to and nothing enforcing either. The
/// pack graph carries the requirement (a `data` edge to the pack that declares the
/// param) and `satz presets` names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Contribution {
    /// the list param the entries are added to
    pub param: String,
    /// the contributing pack's own `pack` name
    pub pack: String,
    /// the file that declared it
    pub file: String,
    pub line: usize,
    /// the entries, as the contributing pack wrote them, resolved
    pub values: Vec<String>,
    /// the same entries as values, for a reader that looks one up by its key
    pub entries: Vec<serde_yaml::Value>,
    /// whether they reached the param
    pub applied: bool,
}

/// A contribution as parsed, before the whole `use` graph has been walked: its value is
/// resolved against the FINISHED param table, so a contribution may read any param.
struct RawContribution {
    param: String,
    pack: String,
    file: String,
    line: usize,
    value: Value,
    /// the contributing file's local values as written, which the value may read
    locals: Vec<(String, Value, usize)>,
    /// the namespace of the named use the contributing file belongs to, which the value is
    /// resolved against; `None` for the estate's flat namespace
    scope: Option<Env>,
}

fn take_contributions(file: &File, file_name: &str, out: &mut Vec<RawContribution>) {
    let pack = file.estate.clone().unwrap_or_default();
    for (name, value, line) in &file.params {
        if let Some(target) = satz::contribution_target(name) {
            out.push(RawContribution {
                param: target.to_string(),
                pack: pack.clone(),
                file: file_name.to_string(),
                line: *line,
                value: value.clone(),
                locals: file.locals.clone(),
                scope: None,
            });
        }
    }
}

/// One entry of a contribution, as a reader sees it.
fn contributed_entry(v: &serde_yaml::Value) -> String {
    match v {
        serde_yaml::Value::String(s) => s.clone(),
        other => serde_yaml::to_string(other).unwrap_or_default().trim().to_string(),
    }
}

/// The param table the packs' contributions produce: for every list param a pack
/// contributes to, the estate's own value (its binding, else the declaring pack's
/// default) with the contributed entries after it, duplicates dropped.
///
/// It is a pass of its own, before the transpile's walk, because the walk resolves a
/// resource body against the namespace as it stands when it reaches that body — the CIS
/// baseline's line comes before the packs that contribute to it, so a value completed
/// during the walk would reach the policy in some estates and not in others. Seeding the
/// estate's outermost env instead makes the merged value the only one anything sees.
///
/// An estate no pack contributes to gets an EMPTY seed, so nothing about its transpile
/// changes.
/// `contribution_seed`, with its error held back rather than raised.
///
/// The seed pass walks the same `use` graph the transpile does, but without the transpile's
/// own refusals — a pack that MOVED, the `use` chain a cycle is reported with. Raising
/// its error first would replace those messages with a worse one for the same estate, so
/// the caller lets the transpile speak and returns the held-back error only if the transpile
/// has nothing to say.
fn seed_or_deferred(
    file: &File,
    file_name: &str,
    bindings: &NamedBindings,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> (Env, Vec<Contribution>, Vec<RawInput>, Option<PipelineError>) {
    match contribution_seed(file, file_name, bindings, load) {
        Ok((seed, records, inputs)) => (seed, records, inputs, None),
        Err(e) => (Env::new(), Vec::new(), Vec::new(), Some(e)),
    }
}

/// The bindings `--input` gives, each read by the kind of the input it names: a string
/// as written, a number, a bool, a list in Satz syntax. Refused: a name no file declares
/// as an input, a value that is no number, bool or list where one is declared.
fn bind_inputs(file: &File, used: &[RawInput], bindings: &[(String, String)], file_name: &str) -> Result<Env, PipelineError> {
    let mut env = Env::new();
    if bindings.is_empty() {
        return Ok(env);
    }
    let declared: Vec<(&str, &Value)> = file
        .inputs
        .iter()
        .map(|i| (i.name.as_str(), &i.value))
        .chain(used.iter().map(|i| (i.name.as_str(), &i.value)))
        .collect();
    for (name, text) in bindings {
        let Some((_, default)) = declared.iter().find(|(n, _)| n == name) else {
            let mut names: Vec<&str> = declared.iter().map(|(n, _)| *n).collect();
            names.sort();
            names.dedup();
            return perr(
                file_name,
                0,
                format!(
                    "--input {}: no file of the estate declares `{}` in an `inputs` block — {}",
                    name,
                    name,
                    if names.is_empty() { "it declares none".to_string() } else { format!("the inputs are {}", names.iter().map(|n| format!("`{}`", n)).collect::<Vec<_>>().join(", ")) }
                ),
            );
        };
        let value = match default {
            Value::Str(_) | Value::Ref(_) | Value::None => serde_yaml::Value::String(text.clone()),
            Value::Num(_) => match serde_yaml::from_str::<serde_yaml::Value>(text) {
                Ok(v @ serde_yaml::Value::Number(_)) => v,
                _ => return perr(file_name, 0, format!("--input {}={}: `{}` is a number, and `{}` is none", name, text, name, text)),
            },
            Value::Bool(_) => match text.as_str() {
                "true" => serde_yaml::Value::Bool(true),
                "false" => serde_yaml::Value::Bool(false),
                _ => return perr(file_name, 0, format!("--input {}={}: `{}` is a bool, `true` or `false`", name, text, name)),
            },
            Value::List(_) => {
                let parsed = satz::parse(&format!("estate b\nparams {{ v = {} }}\n", text)).ok().and_then(|f| f.params.into_iter().next()).map(|(_, v, _)| v);
                match parsed {
                    Some(v @ Value::List(_)) => resolve_value(&v, &Env::new(), file_name, 0)?,
                    _ => return perr(file_name, 0, format!("--input {}={}: `{}` is a list, written as Satz writes one, `[\"a\", \"b\"]`", name, text, name)),
                }
            }
            Value::Obj(_) => return perr(file_name, 0, format!("--input {}: `{}` is an object, which no input is", name, name)),
        };
        env.insert(name.clone(), value);
    }
    Ok(env)
}

/// An input a used file declares, as written: what a binding is checked against.
#[derive(Debug, Clone, PartialEq)]
pub struct RawInput {
    pub name: String,
    pub value: Value,
    pub file: String,
    pub line: usize,
}

fn contribution_seed(
    file: &File,
    file_name: &str,
    bindings: &NamedBindings,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> Result<(Env, Vec<Contribution>, Vec<RawInput>), PipelineError> {
    let mut raw = Vec::new();
    let mut inputs = Vec::new();
    let mut env = build_env(file, &Env::new(), file_name)?;
    let mut filled = Vec::new();
    collect_params(&file.items, file_name, load, &mut env, 0, &mut raw, &mut inputs, &mut Vec::new(), &mut filled, Some(bindings))?;
    // A param one file declares `none` and a later file gives a default has that default
    // from the start: a file walked before the default's is read with it, not without. One
    // no file gives a value has its every declaration from the start, so a read names them.
    let mut seed: Env = env
        .iter()
        .filter(|(n, v)| filled.contains(n) || is_no_value(v))
        .map(|(n, v)| (n.clone(), v.clone()))
        .collect();
    if raw.is_empty() {
        return Ok((seed, Vec::new(), inputs));
    }
    let mut records = Vec::new();
    for r in raw {
        // A list a release renamed: no pack declares the old name any more, so the
        // entries would reach nothing and nothing would say so.
        if let Some((from, to, why)) = RENAMED_PARAMS.iter().find(|(from, _, _)| *from == r.param) {
            return perr(
                &r.file,
                r.line,
                format!(
                    "{}{}: the list `{}` was renamed to `{}` — {}. Rename the declaration to `{}{}`; left as it is, its entries reach no pack.",
                    satz::CONTRIBUTES_PREFIX, from, from, to, why, satz::CONTRIBUTES_PREFIX, to
                ),
            );
        }
        // the contributing file's local values, resolved against the params as the seed
        // pass holds them — a named use's, for a file of one
        let mut scope = std::borrow::Cow::Borrowed(r.scope.as_ref().unwrap_or(&env));
        for (name, v, line) in satz::sort_params_by_deps(&r.locals) {
            let resolved = resolve_value(v, &scope, &r.file, *line)?;
            scope.to_mut().insert(name.clone(), resolved);
        }
        let entries = match resolve_value(&r.value, &scope, &r.file, r.line)? {
            serde_yaml::Value::Sequence(s) => s,
            // `parse` refuses a contribution that is not a list.
            other => return perr(&r.file, r.line, format!("{}{}: expected a list, found {:?}", satz::CONTRIBUTES_PREFIX, r.param, other)),
        };
        let values: Vec<String> = entries.iter().map(contributed_entry).collect();
        let base = seed.get(&r.param).or_else(|| env.get(&r.param)).cloned();
        if base.is_none() {
            // a list only a named use declares is the use's: entries to it are bound per use
            for (n, path, line) in satz::named_uses(file) {
                let pack = named::named_pack(n, path, file_name, line, load)?;
                if let Some((f, l)) = pack.owned.get(&r.param) {
                    return perr(
                        &r.file,
                        r.line,
                        format!(
                            "{}{}: `{}` is a list param of the named use `{}` ({}:{}) — a contribution adds entries to a list of the estate's flat namespace, and the list of a named use is the use's own, which the estate binds: bind `{}.{}` in the estate, or add an entry with `satz add-entry <estate> {}.{}`",
                            satz::CONTRIBUTES_PREFIX, r.param, r.param, n, f, l, n, r.param, n, r.param
                        ),
                    );
                }
            }
        }
        if let Some((_, declared, _)) = base.as_ref().and_then(no_value_of) {
            return perr(
                &r.file,
                r.line,
                format!(
                    "{}{}: `{}` has no value — {} declare{} it `none` and the estate binds none; a contribution adds entries to a list a file gives a value",
                    satz::CONTRIBUTES_PREFIX,
                    r.param,
                    r.param,
                    declared.join(", "),
                    if declared.len() == 1 { "s" } else { "" }
                ),
            );
        }
        let contributed = entries.clone();
        let applied = match base {
            None => false,
            Some(serde_yaml::Value::Sequence(mut list)) => {
                for v in entries {
                    if !list.contains(&v) {
                        list.push(v);
                    }
                }
                seed.insert(r.param.clone(), serde_yaml::Value::Sequence(list));
                true
            }
            Some(_) => {
                return perr(
                    &r.file,
                    r.line,
                    format!(
                        "{}{}: `{}` is not a list — a contribution adds entries to a list param",
                        satz::CONTRIBUTES_PREFIX, r.param, r.param
                    ),
                )
            }
        };
        records.push(Contribution { param: r.param, pack: r.pack, file: r.file, line: r.line, values, entries: contributed, applied });
    }
    Ok((seed, records, inputs))
}

/// Depth cap for the `use` recursion. It cannot fire for a real estate — the
/// fleet's deepest chain is two — and exists only so a cyclic `use` reports an
/// error instead of overflowing the stack.
const MAX_USE_DEPTH: usize = 64;

/// Absorb params from every `use`d file, depth-first in document order, first
/// definition wins. Descends through resource maps and folders because `use` is
/// legal in all three positions, but deliberately does NOT resolve types: a
/// resource body's nested attribute blocks (`labels { … }`, `spec { … }`) are
/// indistinguishable from resource maps without a schema, and guessing made this
/// walk reject `google_labels` on estates `transpile` transpiles happily.
/// The questions an estate can be asked, from itself and every pack it actually
/// uses — with the params they answer, resolved. A named use's questions are asked once
/// per use under the names the estate binds (`web.vm_zone`), and the params are those
/// names too: every param a named use owns, resolved inside the use, as `<name>.<param>`.
///
/// Schema-free on purpose, like `estate_params`: an interview happens before
/// anyone has run `update-schema`, and a question is metadata about a param, not
/// about a resource. Requiring the provider registry here would make the first
/// thing a new customer touches depend on a download.
pub fn estate_questions(
    file_name: &str,
    src: &str,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> Result<(Vec<PackQuestions>, Vec<PackNotices>, Env), PipelineError> {
    let file = satz::parse(src).map_err(|e| PipelineError { file: file_name.to_string(), line: e.line, msg: e.msg })?;
    questions_walk(file, file_name, load).map(|(q, n, env, _)| (q, n, env))
}

/// `estate_questions`, with every read of a param the walk passed: what the shape of a
/// param no file gives a value is read from ([`ParamUses::shapes`], ADR 0108). The walk
/// itself stays schema-free; only the shapes need the provider schema.
pub fn estate_questions_and_uses(
    file_name: &str,
    src: &str,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> Result<(Vec<PackQuestions>, Vec<PackNotices>, Env, ParamUses), PipelineError> {
    let file = satz::parse(src)
        .map_err(|e| PipelineError { file: file_name.to_string(), line: e.line, msg: e.msg })?;
    questions_walk(file, file_name, load)
}

/// The walk behind `estate_questions_and_uses`: the transpile reads the shapes off it
/// (`check_param_shapes`), each named use's reads under its own params.
fn questions_walk(
    mut file: File,
    file_name: &str,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> Result<(Vec<PackQuestions>, Vec<PackNotices>, Env, ParamUses), PipelineError> {
    let bindings = NamedBindings::take(&mut file);
    let (seed, _, _, deferred) = seed_or_deferred(&file, file_name, &bindings, load);
    let mut env = build_env(&file, &seed, file_name)?;
    let mut out = (Vec::new(), Vec::new());
    if !file.questions.is_empty() {
        out.0.push(pack_questions(&file, file_name));
    }
    let mut uses = ParamUses::default();
    uses.note_params(&file, file_name, true);
    let mut named_env = Env::new();
    let mut walk = QuestionsWalk { load, env: &mut env, out: &mut out, uses: &mut uses, bindings: &bindings, named: None, named_env: &mut named_env };
    walk.items(&file.items, &file, file_name, &mut Vec::new(), 0)?;
    env.extend(named_env);
    // Contradictions only: a required choice nobody has made yet is what this
    // report is for.
    check_oneof(&out.0, &env, false)?;
    if let Some(e) = deferred {
        return Err(e);
    }
    drop_no_values(&mut env);
    Ok((out.0, out.1, env, uses))
}

/// The transpile's check of the params no file gives a value: two places that read one as
/// two shapes are refused, naming both (ADR 0108).
fn check_param_shapes(
    file_name: &str,
    src: &str,
    types: &dyn TypeResolver,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> Result<(), PipelineError> {
    let file = satz::parse(src).map_err(|e| PipelineError { file: file_name.to_string(), line: e.line, msg: e.msg })?;
    let (_, _, _, uses) = questions_walk(file, file_name, load)?;
    uses.shapes(types).map(|_| ())
}

/// What the packs this estate uses contribute to other files' list params — the
/// records the transpile merges, from the same schema-free walk. A switch that turns a
/// pack on compares these before and after to say what it added to a list the estate
/// does not write itself.
pub fn estate_contributions(
    file_name: &str,
    src: &str,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> Result<Vec<Contribution>, PipelineError> {
    let mut file = satz::parse(src)
        .map_err(|e| PipelineError { file: file_name.to_string(), line: e.line, msg: e.msg })?;
    let bindings = NamedBindings::take(&mut file);
    Ok(contribution_seed(&file, file_name, &bindings, load)?.1)
}

/// The `use` walk of `collect_params`, gathering questions and notices on the way. A
/// pack behind a false `when` contributes neither params, questions nor notices.
struct QuestionsWalk<'a, 'b> {
    load: &'a dyn Fn(&str) -> Result<String, String>,
    env: &'b mut Env,
    out: &'b mut (Vec<PackQuestions>, Vec<PackNotices>),
    uses: &'b mut ParamUses,
    bindings: &'b NamedBindings,
    /// the named use being walked: its name and the params it owns
    named: Option<(String, std::collections::BTreeSet<String>)>,
    /// every param of every named use walked, resolved inside the use, as `<name>.<param>`
    named_env: &'b mut Env,
}

impl QuestionsWalk<'_, '_> {
    /// One body of `file` at `segs`: the questions and notices of every file it `use`s, the
    /// params they declare, and where each param is read.
    fn items(&mut self, items: &[Entry], file: &File, file_name: &str, segs: &mut Vec<Seg>, depth: usize) -> Result<(), PipelineError> {
        if depth > MAX_USE_DEPTH {
            return perr(file_name, 0, format!("`use` nested more than {} deep — cyclic?", MAX_USE_DEPTH));
        }
        for item in items {
            self.uses.note_entry(item, segs, file, file_name);
            match item {
                Entry::Attr { .. } => {}
                // an `each` body declares no param, asks no question and uses no pack
                Entry::Each { body, .. } => {
                    segs.push(Seg::EachBody);
                    self.items(body, file, file_name, segs, depth)?;
                    segs.pop();
                }
                Entry::When { entry, .. } => self.items(std::slice::from_ref(entry), file, file_name, segs, depth)?,
                Entry::Use { path, as_key, named, when, line } => {
                    if let Some(p) = when {
                        self.uses.note_use_gate(p, file_name, *line);
                        if let Some(e) = renamed_param(p, file_name, *line) {
                            return Err(e);
                        }
                        if !self.env.contains_key(p) {
                            return perr(file_name, *line, format!("use … when {}: unknown param `{}`", p, p));
                        }
                        if let Some(v) = self.env.get(p) {
                            read_no_value(v, file_name, *line)?;
                        }
                        if !truthy(self.env.get(p)) {
                            continue;
                        }
                    }
                    if let Some(n) = named {
                        if depth != 0 || self.named.is_some() {
                            return perr(file_name, *line, format!("use \"{}\" named {}: a named use stands at the top level of the estate file", path, n));
                        }
                        let ne = named_use_env(n, path, self.env, self.bindings, self.load, file_name, *line)?;
                        let owned: std::collections::BTreeSet<String> = ne.pack.owned.keys().cloned().collect();
                        let mut env = ne.start;
                        std::mem::swap(self.env, &mut env);
                        self.named = Some((n.clone(), owned.clone()));
                        self.uses.scope(Some((n.clone(), owned.clone())));
                        let entry = Entry::Use { path: path.clone(), as_key: None, named: None, when: None, line: *line };
                        let walked = self.items(std::slice::from_ref(&entry), file, file_name, segs, depth + 1);
                        self.uses.scope(None);
                        self.named = None;
                        std::mem::swap(self.env, &mut env);
                        walked?;
                        for p in &owned {
                            if let Some(v) = env.remove(p) {
                                self.named_env.insert(named::bound_name(n, p), v);
                            }
                        }
                        continue;
                    }
                    let src = (self.load)(path)
                        .map_err(|e| PipelineError { file: file_name.to_string(), line: *line, msg: e })?;
                    let used = satz::parse(&src)
                        .map_err(|e| PipelineError { file: path.to_string(), line: e.line, msg: e.msg })?;
                    absorb(&used, path, self.env)?;
                    self.uses.note_params(&used, path, false);
                    if !used.questions.is_empty() {
                        let pq = pack_questions(&used, path);
                        self.out.0.push(match &self.named {
                            Some((n, owned)) => bound_questions(pq, n, owned),
                            None => pq,
                        });
                    }
                    if !used.notices.is_empty() {
                        self.out.1.push(pack_notices(&used, path, self.named.as_ref().map(|(n, _)| n.as_str())));
                    }
                    // `use "…" as <type>`: the file's entries are the content of that map
                    let pushed = as_key.as_ref().map(|k| segs.push(Seg::Map { key: k.clone(), named: false, name: None })).is_some();
                    self.items(&used.items, &used, path, segs, depth + 1)?;
                    if pushed {
                        segs.pop();
                    }
                }
                Entry::Map { key, name, body, .. } => {
                    segs.push(map_seg(key, name, body));
                    self.items(body, file, file_name, segs, depth)?;
                    segs.pop();
                }
            }
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_params(
    items: &[Entry],
    file_name: &str,
    load: &dyn Fn(&str) -> Result<String, String>,
    env: &mut Env,
    depth: usize,
    contributions: &mut Vec<RawContribution>,
    inputs: &mut Vec<RawInput>,
    interface_files: &mut Vec<UsedInterfaceFile>,
    filled: &mut Vec<String>,
    bindings: Option<&NamedBindings>,
) -> Result<(), PipelineError> {
    if depth > MAX_USE_DEPTH {
        return perr(file_name, 0, format!("`use` nested more than {} deep — cyclic?", MAX_USE_DEPTH));
    }
    for item in items {
        match item {
            // an `each` body declares no param, asks no question and uses no pack
            Entry::Attr { .. } | Entry::Each { .. } | Entry::When { .. } => {}
            Entry::Use { path, when, line, named, .. } => {
                if let Some(p) = when {
                    if let Some(e) = renamed_param(p, file_name, *line) {
                        return Err(e);
                    }
                    if !env.contains_key(p) {
                        return perr(file_name, *line, format!("use … when {}: unknown param `{}` — a `when` on a param nobody declares would silently drop the pack", p, p));
                    }
                    if inputs.iter().any(|i| &i.name == p) {
                        return perr(file_name, *line, format!("use … when {}: `{}` is an input — a gate decides what the estate holds, and an input is a variable the plan reads; make `{}` a param", p, p, p));
                    }
                    if let Some(v) = env.get(p) {
                        read_no_value(v, file_name, *line)?;
                    }
                    if !truthy(env.get(p)) {
                        continue;
                    }
                }
                // a named use adds nothing to the flat namespace; what its files contribute
                // to a flat list is resolved inside it
                if let Some(n) = named {
                    let Some(bindings) = bindings.filter(|_| depth == 0) else {
                        return perr(file_name, *line, format!("use \"{}\" named {}: a named use stands at the top level of the estate file", path, n));
                    };
                    contributions.extend(named_use_env(n, path, env, bindings, load, file_name, *line)?.contributions);
                    continue;
                }
                if path.ends_with(".yaml") || path.ends_with(".yml") {
                    return perr(file_name, *line, format!("use \"{}\": a pack is Satz — satz {} is the last release that converts the pre-Satz YAML dialect", path, crate::LAST_YAML_CONVERTING_RELEASE));
                }
                let src = (load)(path)
                    .map_err(|e| PipelineError { file: file_name.to_string(), line: *line, msg: e })?;
                let used = satz::parse(&src)
                    .map_err(|e| PipelineError { file: path.to_string(), line: e.line, msg: e.msg })?;
                take_contributions(&used, path, contributions);
                if let Some(i) = &used.interface_file {
                    interface_files.push(UsedInterfaceFile { file: path.clone(), interface: i.clone() });
                }
                filled.extend(absorb(&used, path, env)?);
                for i in &used.inputs {
                    inputs.push(RawInput { name: i.name.clone(), value: i.value.clone(), file: path.clone(), line: i.line });
                    if !env.contains_key(&i.name) {
                        let resolved = resolve_value(&i.value, env, path, i.line)?;
                        env.insert(i.name.clone(), resolved);
                    }
                }
                collect_params(&used.items, path, load, env, depth + 1, contributions, inputs, interface_files, filled, None)?;
            }
            Entry::Map { body, .. } => collect_params(body, file_name, load, env, depth, contributions, inputs, interface_files, filled, bindings)?,
        }
    }
    Ok(())
}

/// A named use's namespace, before and after its files are read.
struct NamedEnv {
    pack: NamedPack,
    /// What the walk of the use starts with: the flat namespace without the params the use
    /// owns, the estate's bindings `<name>.<param>` in their place, and — as in the estate
    /// — a param one file of the use declares `none` and a later one gives a default, with
    /// that default from the start.
    start: Env,
    /// What the use's files contribute to flat lists, resolved inside the use.
    contributions: Vec<RawContribution>,
}

/// The namespace of `use "<path>" named <name>`, standing at `file_name`:`line` where the
/// estate's flat namespace is `flat`: the pack read whole (`named_pack`), the bindings
/// checked against what it declares, and its params read once without a schema, as the
/// seed pass reads the estate's.
fn named_use_env(
    name: &str,
    path: &str,
    flat: &Env,
    bindings: &NamedBindings,
    load: &dyn Fn(&str) -> Result<String, String>,
    file_name: &str,
    line: usize,
) -> Result<NamedEnv, PipelineError> {
    let pack = named::named_pack(name, path, file_name, line, load)?;
    named::check_bindings(name, path, &pack, bindings, file_name)?;
    let mut start = flat.clone();
    for p in pack.owned.keys() {
        start.remove(p);
    }
    for (p, v, l) in bindings.of(name) {
        // `<name>.<param> = none` binds nothing: the pack's default applies
        if *v == Value::None {
            continue;
        }
        let resolved = match v {
            Value::Ref(r) if flat.get(r).is_some_and(is_no_value) => flat[r].clone(),
            v => resolve_value(v, flat, file_name, *l)?,
        };
        start.insert(p.clone(), resolved);
    }
    let mut env = start.clone();
    let (mut raw, mut inputs, mut filled) = (Vec::new(), Vec::new(), Vec::new());
    let entry = Entry::Use { path: path.to_string(), as_key: None, named: None, when: None, line };
    collect_params(std::slice::from_ref(&entry), file_name, load, &mut env, 1, &mut raw, &mut inputs, &mut Vec::new(), &mut filled, None)?;
    for (p, v) in &env {
        if !pack.owned.contains_key(p) || !(filled.contains(p) || is_no_value(v)) {
            continue;
        }
        // a param of the use with no value is named as the estate binds it
        let v = match no_value_of(v) {
            Some((param, declared, asked)) => no_value(&named::bound_name(name, &param), declared, asked),
            None => v.clone(),
        };
        start.entry(p.clone()).or_insert(v);
    }
    for c in &mut raw {
        if let Some((f, l)) = pack.owned.get(&c.param) {
            return perr(
                &c.file,
                c.line,
                format!(
                    "{}{}: `{}` is a list param of the named use `{}` ({}:{}) — a contribution adds entries to a list of the estate's flat namespace, and the list of a named use is the use's own, which the estate binds: bind `{}.{}` in the estate",
                    satz::CONTRIBUTES_PREFIX, c.param, c.param, name, f, l, name, c.param
                ),
            );
        }
        c.scope = Some(env.clone());
    }
    Ok(NamedEnv { pack, start, contributions: raw })
}

/// A Satz resource key as its Terraform type name.
pub fn normalized_tf_type(key: &str) -> String {
    if key.starts_with("google_") {
        key.to_string()
    } else {
        format!("google_{}", key)
    }
}

/// The message for a resource key the type table does not know.
///
/// Satz names Terraform types in full. When the `google_`-prefixed form WOULD
/// resolve, the key is the provider prefix left off, so give the exact
/// replacement instead of just refusing.
fn unknown_type_msg(types: &dyn TypeResolver, key: &str, what: &str) -> String {
    let full = normalized_tf_type(key);
    if full != key && types.resolve(&full).is_some() {
        format!(
            "{} `{}`: unknown resource type. Satz names Terraform types in full — write `{}`.",
            what, key, full
        )
    } else {
        format!("{} `{}`: unknown resource type", what, key)
    }
}

/// The message for a body key no schema names. It says where the key stands — the
/// resource type, and the chain of blocks inside it — so a key written one level too
/// deep reads as what it is.
fn unknown_body_key_msg(tf_type: &str, path: &[String], key: &str) -> String {
    let at = if path.is_empty() {
        tf_type.to_string()
    } else {
        format!("{} {}", tf_type, path.join(" "))
    };
    format!("{}: unknown key `{}` — the provider schema names no such argument or block here", at, key)
}

/// Merge class and intrinsic scope for a resolved Terraform type.
///
/// Whether a key names a resource at all is a schema question and stays with the
/// registry; how that resource COMPOSES is this one. Split out so the fact lives
/// in one place instead of inline in a resolver, where a second resolver would
/// be free to disagree with it.
pub fn type_facts(tf_type: &str) -> (crate::MergeClass, crate::Scope) {
    use crate::{MergeClass, Scope};
    match tf_type {
        "google_cloud_identity_group" => (MergeClass::Entity, Scope::Customer),
        "google_organization_iam_member" => (MergeClass::Grant, Scope::Org),
        "google_billing_account_iam_member" => (MergeClass::Grant, Scope::Billing),
        t if t.ends_with("iam_member") => (MergeClass::Grant, Scope::Node),
        _ => (MergeClass::Entity, Scope::Node),
    }
}

/// How a `*_iam_member` type is written in the member-map form
/// (`"member" = [roles…]`, language reference §6.5): scoped by the estate's
/// organization, by its billing account, by the folder/project it is written
/// in, or PINNED — the type's one required attribute that is neither `role`
/// nor `member` names its scope in the map (`bucket = …`,
/// `service_account_id = …`). `Labelled` is a grant type whose scope the
/// schema does not single out; it is written as a labelled resource. The one
/// rule every importer and the delta consult, so none of them keeps its own
/// allow-list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantForm {
    NotAGrant,
    Org,
    Billing,
    Node,
    Pinned(String),
    Labelled,
}

pub fn grant_form(tf_type: &str, required_attrs: &[&str]) -> GrantForm {
    if !tf_type.ends_with("_iam_member") {
        return GrantForm::NotAGrant;
    }
    match tf_type {
        "google_organization_iam_member" => GrantForm::Org,
        "google_billing_account_iam_member" => GrantForm::Billing,
        t if scoped_by_node(t) => GrantForm::Node,
        _ => {
            let pins: Vec<&str> = required_attrs.iter().copied().filter(|a| !matches!(*a, "role" | "member" | "condition")).collect();
            match pins.as_slice() {
                [one] => GrantForm::Pinned((*one).to_string()),
                _ => GrantForm::Labelled,
            }
        }
    }
}

/// One fragment per source file, recursively over `use`. `load` maps a use-path
/// to source text (the bin supplies file access; this module stays pure).
pub fn fragments_from_source(
    file_name: &str,
    src: &str,
    outer_env: &Env,
    types: &dyn TypeResolver,
    load: &dyn Fn(&str) -> Result<String, String>,
) -> Result<Vec<Fragment>, PipelineError> {
    let mut file = satz::parse(src)
        .map_err(|e| PipelineError { file: file_name.to_string(), line: e.line, msg: e.msg })?;
    let bindings = NamedBindings::take(&mut file);
    let env = build_env(&file, outer_env, file_name)?;
    let mut own = Fragment::default();
    let mut all = Vec::new();
    let mut w = Walk { types, load, genv: env, config: BTreeMap::new(), config_sites: BTreeMap::new(), config_rendering: BTreeMap::new(), inputs: BTreeMap::new(), hcl: Vec::new(), claims: Vec::new(), questions: Vec::new(), notices: Vec::new(), actions: Vec::new(), exports: Vec::new(), requests: Vec::new(), named_requests: Vec::new(), interfaces: Vec::new(), named_interfaces: Vec::new(), interface_files: Vec::new(), use_chain: vec![file_name.to_string()], declared: BTreeMap::new(), frame: Env::new(), locals_of: BTreeMap::new(), names: BTreeMap::new(), bindings, named: None, named_uses: Vec::new(), named_tfvars: Env::new(), named_acks: Env::new() };
    w.register_names(&file, file_name)?;
    w.open_frame(&file, file_name)?;
    w.items(&file.items, file_name, &mut own, &mut all, &[])?;
    all.insert(0, own);
    Ok(all)
}

fn truthy(v: Option<&serde_yaml::Value>) -> bool {
    match v {
        Some(serde_yaml::Value::Bool(b)) => *b,
        Some(serde_yaml::Value::String(s)) => !s.is_empty() && s != "false",
        Some(serde_yaml::Value::Null) | None => false,
        Some(v) if is_no_value(v) => false,
        Some(_) => true,
    }
}

/// The recursive walker. A struct so the `use` arm can thread the tfvars
/// accumulator without widening every signature.
struct Walk<'a> {
    types: &'a dyn TypeResolver,
    load: &'a dyn Fn(&str) -> Result<String, String>,
    /// The accumulated parameter namespace: ONE document-ordered namespace, first
    /// definition wins, and a pack sees every earlier file's params — and, while one file
    /// is walked, that file's local values (`frame`).
    genv: Env,
    /// Estate-level config blocks (terraform, providers) — resolved values,
    /// consumed by the providers/variables emitters.
    config: BTreeMap<String, serde_yaml::Value>,
    /// Where each config block stands, `(file, line)`.
    config_sites: BTreeMap<String, (String, usize)>,
    /// The `providers` block as written where an input is read in it.
    config_rendering: BTreeMap<String, serde_yaml::Value>,
    /// Every input declared so far, by name — what is rendered as `var.<name>`.
    inputs: BTreeMap<String, DeclaredInput>,
    /// The `use` chain from the estate down to the file being walked — a path
    /// already on it is a cycle, reported with the chain instead of a stack
    /// overflow.
    use_chain: Vec<String>,
    /// Raw HCL collected from every file the walk visits.
    hcl: Vec<HclPassthrough>,
    claims: Vec<PackClaims>,
    questions: Vec<PackQuestions>,
    notices: Vec<PackNotices>,
    /// Actions collected from every file the walk visits, still unresolved: the
    /// param namespace is only complete once the walk has finished, so resolving
    /// here would judge a pack's argument against a half-built environment.
    actions: Vec<(String, satz::ActionDecl)>,
    /// Exports collected from every file the walk visits, unresolved for the reason
    /// actions are — but a named use's, which are resolved inside the use.
    exports: Vec<WalkedExport>,
    /// `entries` statements of the used files, after the `when` guard
    requests: Vec<(String, satz::RequestDecl)>,
    /// The lists of the named uses walked, resolved inside each use and named as the estate
    /// binds them, `web.event_topics`.
    named_requests: Vec<ResolvedRequest>,
    /// `interface` blocks of every file the walk visits, for their `use interface` lines,
    /// an `each`'s one per entry, each with whether a pack's declaration makes it common.
    interfaces: Vec<(String, satz::InterfaceDecl, bool)>,
    /// `interface` blocks of the named uses walked, each with its use and the file that
    /// declares it, named as the folder `<use>-<interface>` and never common
    named_interfaces: Vec<(String, String, satz::InterfaceDecl)>,
    /// generated interface files the walk visits
    interface_files: Vec<UsedInterfaceFile>,
    /// Every param a used file declares, by name, with its default and its question — what
    /// a later file's declaration of the same name is compared with.
    declared: BTreeMap<String, Vec<Declaration>>,
    /// The local values of the file being walked, resolved. They stand in `genv` too, for
    /// that file's walk alone: `enter_use` takes them out before a used file is read and
    /// `leave_use` puts them back, so a used file never sees them and `tfvars` holds none.
    frame: Env,
    /// Every walked file's local values, by file: what its exports, actions and
    /// suppressions read once the walk is over.
    locals_of: BTreeMap<String, Env>,
    /// Every param, input and local value a walked file declares, by name — what a local
    /// value's name is held unique against.
    names: BTreeMap<String, Vec<NameSite>>,
    /// The estate's bindings of its named uses' params, `<name>.<param>`.
    bindings: NamedBindings,
    /// The named use being walked, while it is.
    named: Option<NamedFrame>,
    /// Every named use walked, in file order.
    named_uses: Vec<NamedUse>,
    /// The params of every named use walked, as the HCL code names them: `web__vm_zone`.
    named_tfvars: Env,
    /// The acknowledgements of the named uses' notices, as the estate binds them:
    /// `web.<param>`. No variable: nothing but the notice reads one.
    named_acks: Env,
}

/// An export the walk met.
enum WalkedExport {
    /// As a file declares it, with the file and the interface it stands in (`None`: core):
    /// resolved against the estate's params once the walk is done.
    Declared(String, Option<String>, satz::ExportDecl),
    /// A named use's core export, resolved inside the use: named `<name>__<export>`, its
    /// references to the use's resources prefixed.
    Named(ResolvedExport),
}

/// What the walk keeps while it walks a named use.
struct NamedFrame {
    name: String,
    /// the params the use owns
    owned: std::collections::BTreeSet<String>,
    /// every address the use writes, unprefixed, with the params of the use it reads
    reads: BTreeMap<Address, std::collections::BTreeSet<String>>,
    /// the claims of the use's files, witnesses unprefixed
    claims: Vec<PackClaims>,
    /// what each local value of each file of the use reads, by file, which a read of it reads
    locals: BTreeMap<String, BTreeMap<String, std::collections::BTreeSet<String>>>,
    /// the exports of the use's files, resolved inside the use, unprefixed, each interface's
    /// under the name its file gives the interface
    exports: Vec<ResolvedExport>,
    /// the `interface` blocks of the use's files, an `each`'s one per entry, by file, under the
    /// names their files give them
    interfaces: Vec<(String, satz::InterfaceDecl)>,
    /// the lists of the use's files, resolved inside the use, named as the estate binds them
    requests: Vec<ResolvedRequest>,
}

impl NamedFrame {
    /// Notes what the resource at `addr` reads of the use's params.
    fn note(&mut self, addr: &Address, entries: &[Entry], file_name: &str) {
        let mut reads = std::collections::BTreeSet::new();
        named::reads_of_entries(entries, &mut reads);
        let locals = self.locals.get(file_name);
        let through: Vec<String> = reads.iter().filter_map(|r| locals.and_then(|l| l.get(r))).flatten().cloned().collect();
        reads.extend(through);
        reads.retain(|p| self.owned.contains(p));
        self.reads.entry(addr.clone()).or_default().extend(reads);
    }
}

/// `kind` of a `NameSite` that is a local value.
const LOCAL: &str = "local value";

/// Where a walked file declares a name: `kind` is `param`, `input` or `local value`.
struct NameSite {
    kind: &'static str,
    file: String,
    line: usize,
}

/// One used file's declaration of a param.
struct Declaration {
    file: String,
    line: usize,
    value: Value,
    question: Option<satz::QuestionDecl>,
}

/// A file's exports with the file and the interface each stands in (`None`: core), the
/// interfaces as `interfaces_of` writes them.
fn exports_of(file: &satz::File, file_name: &str, interfaces: &[(satz::InterfaceDecl, bool)]) -> Vec<(String, Option<String>, satz::ExportDecl)> {
    let mut out: Vec<(String, Option<String>, satz::ExportDecl)> =
        file.exports.iter().map(|x| (file_name.to_string(), None, x.clone())).collect();
    for (i, _) in interfaces {
        out.extend(i.exports.iter().map(|x| (file_name.to_string(), Some(i.name.clone()), x.clone())));
    }
    out
}

impl Walk<'_> {
    /// Every key of one resource body against the provider schema. A key the schema
    /// does not name, and that satz does not read itself (`satz_body_key`), is a parse
    /// error naming the file, the line and the key — it would otherwise reach `main.tf`
    /// as an argument the provider has no such thing as, and `tofu validate` would be
    /// the first to say so.
    ///
    /// A key that opens a nested block is followed one level down; a key that carries a
    /// value is a leaf, because its content is data — a `labels` map's keys are the
    /// customer's, not the schema's.
    fn check_body<'e>(
        &self,
        tf_type: &str,
        entries: impl IntoIterator<Item = &'e Entry>,
        file_name: &str,
    ) -> Result<(), PipelineError> {
        self.check_level(tf_type, &mut Vec::new(), entries, file_name)
    }

    fn check_level<'e>(
        &self,
        tf_type: &str,
        path: &mut Vec<String>,
        entries: impl IntoIterator<Item = &'e Entry>,
        file_name: &str,
    ) -> Result<(), PipelineError> {
        let borrowed: Vec<&str> = path.iter().map(String::as_str).collect();
        let Some(keys) = self.types.body_keys(tf_type, &borrowed) else { return Ok(()) };
        for e in entries {
            let (key, line, body, named) = match e {
                Entry::Attr { key, line, .. } => (key, *line, None, false),
                Entry::Map { key, name, body, line } => (key, *line, Some(body), name.is_some()),
                Entry::Use { .. } => continue,
                Entry::Each { list, key, line, .. } => {
                    return perr(file_name, *line, format!("`each {} by {} {{ … }}` inside a resource body — it stands directly inside a resource type map", list, key))
                }
                Entry::When { cond, line, .. } => return perr(file_name, *line, when_in_a_value(cond)),
            };
            let key = self.key_text(key, file_name, line)?;
            if path.is_empty() && satz_body_key(tf_type, &key) {
                continue;
            }
            if !keys.knows(&key) {
                return perr(file_name, line, unknown_body_key_msg(tf_type, path, &key));
            }
            // A named map (`key name { … }`) inside a body is a map of names, not the
            // block's own level: the names are the author's and the schema has no
            // verdict on them.
            if let (Some(body), false) = (body, named) {
                if keys.blocks.contains(&key) {
                    path.push(key);
                    self.check_level(tf_type, path, body, file_name)?;
                    path.pop();
                }
            }
        }
        Ok(())
    }

    /// Absorb a file's declared params: first definition wins, later files see
    /// earlier definitions. Returns the file's declared names (tfvars dedup is
    /// implicit — genv IS the tfvars namespace).
    /// Raw `hcl { … }` blocks from a used file, kept in visit order.
    fn absorb_hcl(&mut self, file: &satz::File, file_name: &str) {
        for h in &file.hcl_blocks {
            self.hcl.push(HclPassthrough {
                file: file_name.to_string(),
                body: h.body.clone(),
                trust: h.trust.clone(),
                line: h.line,
            });
        }
    }

    /// Actions of a `use`d file. Called only after the `when` guard passed — the
    /// same rule claims follow, and it matters more here: an unused pack that
    /// contributed an action would put an executable step in front of an operator
    /// for a pack the estate deliberately switched off.
    fn absorb_actions(&mut self, file: &satz::File, file_name: &str) {
        for a in &file.actions {
            self.actions.push((file_name.to_string(), a.clone()));
        }
    }

    /// Claims of a `use`d file. Called only after the `when` guard passed, so a
    /// pack the estate did not actually pull in contributes no claims — an
    /// unused pack must never make a control look satisfied.
    fn absorb_claims(&mut self, file: &satz::File, file_name: &str) {
        if file.claims.is_empty() {
            return;
        }
        match self.named.as_mut() {
            // the witnesses are prefixed once the use's addresses are known
            Some(f) => f.claims.push(pack_claims(file, file_name)),
            None => self.claims.push(pack_claims(file, file_name)),
        }
    }

    /// Called from the same place as `absorb_claims` — after the `use … when`
    /// guard, so a pack switched off contributes no questions either. That is
    /// exactly why a question must be declared beside its param: a question that
    /// GATES a pack cannot live in the gated pack.
    fn absorb_questions(&mut self, file: &satz::File, file_name: &str) {
        if file.questions.is_empty() {
            return;
        }
        let pq = pack_questions(file, file_name);
        self.questions.push(match &self.named {
            Some(f) => named_questions(pq, &f.name, &f.owned),
            None => pq,
        });
    }

    /// A list's `defaults` written into the list it names: every entry that does
    /// not carry a defaulted field takes the default, resolved against the params as they
    /// stand. Done when the list is read, before the file's items are walked, so
    /// an `each`, the request file's check, the interface and tfvars all see one list. A list the
    /// walk does not hold yet is left to `resolve_requests`, which names it.
    fn fill_defaults(&mut self, r: &satz::RequestDecl, file_name: &str) -> Result<(), PipelineError> {
        if r.defaults.is_empty() {
            return Ok(());
        }
        let (mut values, mut reads) = (Vec::new(), Vec::new());
        for (field, v, line) in &r.defaults {
            match satz::default_reads_field(v) {
                Some(read) => reads.push((field.clone(), read.to_string())),
                None => values.push((field.clone(), resolve_value(v, &self.genv, file_name, *line)?)),
            }
        }
        let Some(serde_yaml::Value::Sequence(entries)) = self.genv.get_mut(&r.param) else {
            return Ok(());
        };
        for e in entries.iter_mut() {
            fill_entry(e, &values, &reads);
        }
        Ok(())
    }

    /// After the guard too: a pack switched off publishes nothing.
    fn absorb_exports(&mut self, file: &satz::File, file_name: &str) -> Result<(), PipelineError> {
        for r in &file.requests {
            self.fill_defaults(r, file_name)?;
        }
        if self.named.is_some() {
            return self.absorb_named_exports(file, file_name);
        }
        self.requests.extend(file.requests.iter().map(|r| (file_name.to_string(), r.clone())));
        let interfaces = interfaces_of(file, file_name, &self.genv)?;
        self.exports.extend(exports_of(file, file_name, &interfaces).into_iter().map(|(f, i, x)| WalkedExport::Declared(f, i, x)));
        self.interfaces.extend(interfaces.into_iter().map(|(i, from_pack)| (file_name.to_string(), i, from_pack)));
        if let Some(i) = &file.interface_file {
            self.interface_files.push(UsedInterfaceFile { file: file_name.to_string(), interface: i.clone() });
        }
        Ok(())
    }

    /// The exports, the interfaces and the lists of a file of the named use being walked,
    /// resolved inside the use: its params are all in the namespace from the start
    /// (`named_use_env`) and nothing contributes to a list the use owns, so what the walk
    /// holds now is what they read. An `each`'s interfaces expand over the use's lists. A list
    /// is one the use owns, named as the estate binds it; an `entries` statement on a list of
    /// the flat namespace is refused — every use would declare one list. A common interface
    /// and `all <type>` are refused before the walk (`refused_in_named`).
    fn absorb_named_exports(&mut self, file: &satz::File, file_name: &str) -> Result<(), PipelineError> {
        let frame = self.named.as_ref().expect("called inside a named use");
        let name = frame.name.clone();
        let mut requests = Vec::new();
        for r in &file.requests {
            if !frame.owned.contains(&r.param) {
                return perr(
                    file_name,
                    r.line,
                    format!(
                        "entries {}: `{}` is no param of the pack used as `{}` — an `entries` statement in a named use describes a list the use owns, and every use would declare the flat list `{}` once more; declare the statement beside the list, in the file that declares it",
                        r.param, r.param, name, r.param
                    ),
                );
            }
            let bound = named::bound_name(&name, &r.param);
            let mut env = self.genv.clone();
            if let Some(v) = self.genv.get(&r.param) {
                env.insert(bound.clone(), v.clone());
            }
            let decl = satz::RequestDecl { param: bound, ..r.clone() };
            for mut x in resolve_requests(&[(file_name.to_string(), decl)], &env, &BTreeMap::new())? {
                x.named = Some(name.clone());
                requests.push(x);
            }
        }
        let interfaces = interfaces_of(file, file_name, &self.genv)?;
        let mut exports = Vec::new();
        for (_, interface, x) in exports_of(file, file_name, &interfaces) {
            let satz::ExportValue::Value(v) = &x.value else {
                return perr(file_name, x.line, format!("export \"{}\": `all <type>` publishes every resource of the type the estate writes, which is not a named use's to publish", x.name));
            };
            exports.push(ResolvedExport {
                interface,
                name: x.name.clone(),
                value: resolve_value(v, &self.genv, file_name, x.line)?,
                all: None,
                description: x.description.clone(),
                attach: x.attach.clone(),
                under: None,
                file: file_name.to_string(),
                line: x.line,
            });
        }
        let frame = self.named.as_mut().expect("called inside a named use");
        frame.requests.extend(requests);
        frame.exports.extend(exports);
        frame.interfaces.extend(interfaces.into_iter().map(|(i, _)| (file_name.to_string(), i)));
        Ok(())
    }

    /// After the guard too: a pack switched off asks for nothing to be run.
    fn absorb_notices(&mut self, file: &satz::File, file_name: &str) {
        if file.notices.is_empty() {
            return;
        }
        self.notices.push(pack_notices(file, file_name, self.named.as_ref().map(|f| f.name.as_str())));
    }

    /// A param two used files declare is one value in the whole estate, so their defaults
    /// have to agree, and so do their questions: the same default in both is a shared
    /// param, a different one is two packs meaning different things by one name, and the
    /// second would read the first one's value. Refused whatever the estate binds — a
    /// binding picks one value, it does not make the two packs mean the same. A file that
    /// uses the other, directly or through others, binds the param for it: the using
    /// document wins, and that is no disagreement. Called before the file's params are
    /// absorbed, with the chain still ending at the file that uses it.
    fn compare_declarations(&mut self, file: &File, file_name: &str) -> Result<(), PipelineError> {
        for (name, value, line) in &file.params {
            if satz::contribution_target(name).is_some() {
                continue;
            }
            let question = file.questions.iter().find(|q| !q.oneof && &q.subject == name);
            let earlier = self.declared.get(name).into_iter().flatten();
            for d in earlier.filter(|d| d.file != file_name && !self.use_chain.contains(&d.file)) {
                // `none` proposes no value, so it agrees with any default
                let (a, b) = (satz::value_canonical(&d.value), satz::value_canonical(value));
                if a != b && d.value != Value::None && *value != Value::None {
                    return perr(file_name, *line, format!(
                        "param `{}`: two used files declare it with different defaults — {} in {} (line {}), {} in {} (line {}). A param is one value in the whole estate, so {} would read the value of {}. A binding in the estate does not settle it: the two files mean different things by one name. Rename the param in the pack it belongs to, with the pack's name as its prefix, give both the same default, or declare it `none` in the one that proposes no value",
                        name, a, d.file, d.line, b, file_name, line, file_name, d.file
                    ));
                }
                if let (Some(q1), Some(q2)) = (&d.question, question) {
                    if !satz::same_question(q1, q2) {
                        return perr(file_name, q2.line, format!(
                            "question {}: two used files ask it differently — in {} (line {}) and in {} (line {}). A param is one value in the whole estate, asked once. Rename the param in the pack it belongs to, with the pack's name as its prefix, or ask the same question in both",
                            name, d.file, q1.line, file_name, q2.line
                        ));
                    }
                }
            }
            self.declared.entry(name.clone()).or_default().push(Declaration {
                file: file_name.to_string(),
                line: *line,
                value: value.clone(),
                question: question.cloned(),
            });
        }
        Ok(())
    }

    fn absorb_params(&mut self, file: &File, file_name: &str) -> Result<(), PipelineError> {
        refuse_params_reading_inputs(file, file_name)?;
        absorb(file, file_name, &mut self.genv)?;
        self.note_inputs(file, file_name)
    }

    /// The file's inputs: into the namespace like params (the using document's binding
    /// wins), and noted by name, so every value that reads one is rendered as the variable.
    fn note_inputs(&mut self, file: &File, file_name: &str) -> Result<(), PipelineError> {
        for i in &file.inputs {
            if !self.genv.contains_key(&i.name) {
                let resolved = resolve_value(&i.value, &self.genv, file_name, i.line)?;
                self.genv.insert(i.name.clone(), resolved);
            }
            let value = self.genv.get(&i.name).cloned().unwrap_or(serde_yaml::Value::Null);
            self.inputs.entry(i.name.clone()).or_insert(DeclaredInput { name: i.name.clone(), value, file: file_name.to_string(), line: i.line, description: i.description.clone() });
        }
        self.refuse_input_reads(file, file_name)
    }

    /// What an input may not decide, each refused at its line: a list (a list the
    /// estate owns), an action's args (it runs with fixed values), a suppression (it names
    /// a resource), an export (an interface carries values, not variables). A question on
    /// an input is the parser's refusal: a question travels with its param's file.
    fn refuse_input_reads(&self, file: &File, file_name: &str) -> Result<(), PipelineError> {
        if self.inputs.is_empty() {
            return Ok(());
        }
        let names: Vec<&str> = self.inputs.keys().map(|k| k.as_str()).collect();
        for r in &file.requests {
            if names.contains(&r.param.as_str()) {
                return perr(file_name, r.line, format!("entries {}: `{}` is an input — a list is a list param the estate owns, and an input is a variable the plan reads; make `{}` a param", r.param, r.param, r.param));
            }
        }
        for a in &file.actions {
            for arg in &a.args {
                if let Some(n) = satz::reads_any(&Value::Str(arg.clone()), &names) {
                    return perr(file_name, a.line, format!("action \"{}\" reads the input `{}` in its args — an action runs with the values the transpile fixed; make `{}` a param", a.name, n, n));
                }
            }
        }
        for x in &file.suppressions {
            let parts: Vec<&Vec<StrPart>> = std::iter::once(&x.label).chain(x.role.iter()).collect();
            for p in parts {
                if let Some(n) = satz::reads_any(&Value::Str(p.clone()), &names) {
                    return perr(file_name, x.line, format!("suppress {}: reads the input `{}` — a suppression names a resource, which no variable names; make `{}` a param", x.tf_type, n, n));
                }
            }
        }
        let exports = file.exports.iter().chain(file.interfaces.iter().flat_map(|i| i.exports.iter()));
        for e in exports {
            if let satz::ExportValue::Value(v) = &e.value {
                if let Some(n) = satz::reads_any(v, &names) {
                    return perr(file_name, e.line, format!("export \"{}\" reads the input `{}` — an interface carries values, not variables; make `{}` a param", e.name, n, n));
                }
            }
        }
        Ok(())
    }

    /// The namespace with every input as its variable: what a body is resolved against a
    /// second time for its rendering.
    fn render_env(&self) -> Env {
        let mut env = self.genv.clone();
        for name in self.inputs.keys() {
            env.insert(name.clone(), expr_value(&format!("var.{}", name)));
        }
        env
    }

    /// A key's text. A key that reads an input is refused: a key is a name — a label, a
    /// member, an attribute — and a variable names nothing.
    fn key_text(&self, key: &Key, file_name: &str, line: usize) -> Result<String, PipelineError> {
        if !self.inputs.is_empty() {
            let names: Vec<&str> = self.inputs.keys().map(|k| k.as_str()).collect();
            if let Some(n) = satz::reads_key(key, &names) {
                return perr(file_name, line, format!("input `{}` is read in a key — a key is a name, and an input is a variable the plan reads; write a literal, or make `{}` a param", n, n));
            }
        }
        resolve_key(key, &self.genv, file_name, line)
    }

    /// A body's rendering beside its judged form: `None` when no input is read, the twin
    /// otherwise. A key that differs read an input; one of satz's own keys that differs
    /// reads an input where satz reads, not the plan — both refused.
    fn rendering_of(&self, real: &serde_yaml::Mapping, twin: serde_yaml::Mapping, tf_type: &str, file_name: &str, line: usize) -> Result<Option<Rendering>, PipelineError> {
        if twin == *real {
            return Ok(None);
        }
        let (real_v, twin_v) = (serde_yaml::Value::Mapping(real.clone()), serde_yaml::Value::Mapping(twin));
        if let Some(k) = key_differs(&real_v, &twin_v) {
            return perr(file_name, line, format!("an input is read in the key `{}` — a key is a name, and an input is a variable the plan reads; write a literal, or make it a param", k));
        }
        let serde_yaml::Value::Mapping(twin) = twin_v else { unreachable!() };
        for (k, v) in real {
            let Some(ks) = k.as_str() else { continue };
            if satz_body_key(tf_type, ks) && twin.get(k) != Some(v) {
                return perr(file_name, line, format!("`{}` reads an input — it is read by satz, not by the plan; make it a param", ks));
            }
        }
        Ok(Some(Rendering { attrs: Some(serde_yaml::Value::Mapping(twin)), scope: None }))
    }

    /// The rendering of a node's own entries (a folder's, a project's), resolved the way
    /// `split_body` resolved them.
    fn rendering_of_entries(&self, entries: &[&Entry], real: &serde_yaml::Mapping, tf_type: &str, file_name: &str, line: usize) -> Result<Option<Rendering>, PipelineError> {
        if self.inputs.is_empty() {
            return Ok(None);
        }
        let renv = self.render_env();
        let mut twin = serde_yaml::Mapping::new();
        for e in entries {
            match e {
                Entry::Attr { key, value, line } => {
                    twin.insert(serde_yaml::Value::String(resolve_key(key, &renv, file_name, *line)?), resolve_value(value, &renv, file_name, *line)?);
                }
                Entry::Map { key, body, line, .. } => {
                    twin.insert(serde_yaml::Value::String(resolve_key(key, &renv, file_name, *line)?), serde_yaml::Value::Mapping(resolve_obj(body, &renv, file_name)?));
                }
                _ => {}
            }
        }
        self.rendering_of(real, twin, tf_type, file_name, line)
    }
}

impl Walk<'_> {
    /// `use … when <param>`: a param nobody declares is an error, not `false`
    /// — a typo would otherwise drop the pack without a word.
    fn when_holds(&self, param: &str, file_name: &str, line: usize) -> Result<bool, PipelineError> {
        if let Some(e) = renamed_param(param, file_name, line) {
            return Err(e);
        }
        if !self.genv.contains_key(param) {
            return perr(
                file_name,
                line,
                format!("use … when {}: unknown param `{}` — a `when` on a param nobody declares would silently drop the pack", param, param),
            );
        }
        if self.inputs.contains_key(param) {
            return perr(file_name, line, format!("use … when {}: `{}` is an input — a gate decides what the estate holds, and an input is a variable the plan reads; make `{}` a param", param, param, param));
        }
        if let Some(v) = self.genv.get(param) {
            read_no_value(v, file_name, line)?;
        }
        Ok(truthy(self.genv.get(param)))
    }

    /// An entry against the position it stands in (`position`): the one check every
    /// walker makes before it reads an entry as what its position takes.
    /// `body` with every `each <list> by <field> { … }` replaced by one labelled entry per
    /// entry of the list param — `<label> { … }`, the label the entry's `<field>`, the body
    /// with `{each.x}` and `each.x` read from the entry. The list is the param as the walk
    /// sees it, contributions merged (ADR 0051), so an entry a pack contributes expands too.
    /// Every other entry is kept as it stands; `pos` is where the `each` stands, which
    /// `belongs` judges first.
    fn expand_each(&self, body: &[Entry], pos: Position, file_name: &str) -> Result<Vec<Entry>, PipelineError> {
        if !body.iter().any(|e| matches!(e, Entry::Each { .. })) {
            return self.settle_when(body, file_name);
        }
        let mut out = Vec::new();
        for e in body {
            let Entry::Each { list, key, label: as_label, when, body: template, line } = e else {
                out.push(e.clone());
                continue;
            };
            self.belongs(pos, e, file_name)?;
            let what = match when {
                Some(w) => format!("each {} by {} when {}{}", list, key, if w.not { "not " } else { "" }, w.field),
                None => format!("each {} by {}", list, key),
            };
            if self.inputs.contains_key(list) {
                return perr(file_name, *line, format!("`{}`: `{}` is an input — an `each` decides labels at transpile time, and an input is a variable the plan reads; make `{}` a param", what, list, list));
            }
            let mut written: Vec<String> = Vec::new();
            for (entry_label, fields) in each_list(&self.genv, list, key, file_name, *line)? {
                if let Some(w) = when {
                    if carries(fields, &w.field) == w.not {
                        continue;
                    }
                }
                let at = |msg: String| PipelineError { file: file_name.to_string(), line: *line, msg: format!("`{}`, entry `{}`: {}", what, entry_label, msg) };
                // `as "<label>"`: the body's label is the string, read from the entry
                let label = match as_label {
                    None => entry_label.clone(),
                    Some(parts) => {
                        let mut label = String::new();
                        for part in each_parts(parts, fields).map_err(at)? {
                            match part {
                                StrPart::Lit(l) => label.push_str(&l),
                                StrPart::Param(p) => return Err(at(format!("as: the label reads the param `{}` — a label reads the entry, `{{each.<field>}}`, and text", p))),
                            }
                        }
                        if !is_label(&label) {
                            return Err(at(format!("as: \"{}\" is no label — a letter, then letters, digits, `_` and `-`", label)));
                        }
                        if written.contains(&label) {
                            return Err(at(format!("as: \"{}\" is the label of an earlier entry too — one label is one resource, so the label reads `{{each.{}}}`", label, key)));
                        }
                        written.push(label.clone());
                        label
                    }
                };
                let body = each_entries(template, fields, *line).map_err(at)?;
                out.push(Entry::Map { key: Key::Str(vec![StrPart::Lit(label)]), name: None, body, line: *line });
            }
        }
        self.settle_when(&out, file_name)
    }

    /// `entries` with every `… when <param>` settled: the attribute or the block it
    /// stands on is kept where the param carries a value — with `not`, where it does
    /// not — and dropped otherwise, bodies of blocks included. An `each`'s body is left
    /// for its expansion. A param nobody declares is an error, never `false`, and an
    /// input decides no structure.
    fn settle_when(&self, entries: &[Entry], file_name: &str) -> Result<Vec<Entry>, PipelineError> {
        let mut out = Vec::new();
        for e in entries {
            match e {
                Entry::When { cond, entry, line } => {
                    let said = format!("when {}{}", if cond.not { "not " } else { "" }, cond.name);
                    if cond.name.starts_with("each.") {
                        return perr(file_name, *line, format!("`{}`: `{}` reads an entry, and this stands in no `each` — outside one a condition names a param", said, cond.name));
                    }
                    if !self.genv.contains_key(&cond.name) {
                        return perr(file_name, *line, format!("`{}`: unknown param `{}` — a condition on a param nobody declares would silently drop what it stands on", said, cond.name));
                    }
                    if self.inputs.contains_key(&cond.name) {
                        return perr(file_name, *line, format!("`{}`: `{}` is an input — a condition decides what the estate holds, and an input is a variable the plan reads; make `{}` a param", said, cond.name, cond.name));
                    }
                    if let Some(v) = self.genv.get(&cond.name) {
                        read_no_value(v, file_name, *line)?;
                    }
                    if truthy(self.genv.get(&cond.name)) != cond.not {
                        out.extend(self.settle_when(std::slice::from_ref(entry.as_ref()), file_name)?);
                    }
                }
                Entry::Map { key, name, body, line } => out.push(Entry::Map { key: key.clone(), name: name.clone(), body: self.settle_when(body, file_name)?, line: *line }),
                other => out.push(other.clone()),
            }
        }
        Ok(out)
    }

    fn belongs(&self, pos: Position, entry: &Entry, file_name: &str) -> Result<(), PipelineError> {
        match position::misfit(pos, entry, self.types) {
            Some(m) => perr(file_name, m.line, m.message()),
            None => Ok(()),
        }
    }

    /// Load and parse a `use`d file, absorb its params/hcl/claims, and put it
    /// on the chain. A path already on the chain is a cycle, named in full.
    /// The caller pops the chain after descending.
    fn enter_use(&mut self, use_path: &str, file_name: &str, line: usize) -> Result<(satz::File, Env), PipelineError> {
        if use_path.ends_with(".yaml") || use_path.ends_with(".yml") {
            return perr(file_name, line, format!("use \"{}\": a pack is Satz — satz {} is the last release that converts the pre-Satz YAML dialect", use_path, crate::LAST_YAML_CONVERTING_RELEASE));
        }
        if self.use_chain.iter().any(|f| f == use_path) {
            return perr(
                file_name,
                line,
                format!("cyclic `use`: {} → {}", self.use_chain.join(" → "), use_path),
            );
        }
        let src = (self.load)(use_path).map_err(|e| PipelineError { file: file_name.to_string(), line, msg: e })?;
        let file = satz::parse(&src).map_err(|e| PipelineError { file: use_path.to_string(), line: e.line, msg: e.msg })?;
        // the using file's local values leave the namespace before anything of the used
        // file is read: a used file never sees them
        let saved = self.stash_frame();
        self.compare_declarations(&file, use_path)?;
        self.absorb_params(&file, use_path)?;
        self.register_names(&file, use_path)?;
        self.open_frame(&file, use_path)?;
        self.absorb_hcl(&file, use_path);
        self.absorb_claims(&file, use_path);
        self.absorb_questions(&file, use_path);
        self.absorb_notices(&file, use_path);
        self.absorb_actions(&file, use_path);
        self.absorb_exports(&file, use_path)?;
        self.use_chain.push(use_path.to_string());
        Ok((file, saved))
    }

    /// `use "<path>" named <name>`: the pack walked under its name. Its namespace is
    /// the estate's flat one, read-only, with every param the pack owns taken out and
    /// replaced by the estate's binding `<name>.<param>`, else the pack's default as the use
    /// resolves it; a param declared `none` and given a default by a later file of the use
    /// has it from the start, as in the estate (`named_use_env`). The declarations the
    /// ADR 0104 comparison holds are the use's own. What it writes takes the prefix
    /// `<name>__`, its params go to `terraform.tfvars` as `<name>__<param>`, and its claims'
    /// witnesses follow the addresses.
    fn named_use(&mut self, name: &str, use_path: &str, file_name: &str, line: usize, all: &mut Vec<Fragment>) -> Result<(), PipelineError> {
        if self.use_chain.len() != 1 || self.named.is_some() {
            return perr(file_name, line, format!("use \"{}\" named {}: a named use stands at the top level of the estate file — {} is used by {}", use_path, name, file_name, self.use_chain.first().map(String::as_str).unwrap_or_default()));
        }
        // the estate's local values are no part of what the use reads
        let estate_frame = self.stash_frame();
        let ne = named_use_env(name, use_path, &self.genv, &self.bindings, self.load, file_name, line)?;
        let flat = std::mem::replace(&mut self.genv, ne.start);
        let flat_declared = std::mem::take(&mut self.declared);
        self.named = Some(NamedFrame {
            name: name.to_string(),
            owned: ne.pack.owned.keys().cloned().collect(),
            reads: BTreeMap::new(),
            claims: Vec::new(),
            locals: BTreeMap::new(),
            exports: Vec::new(),
            interfaces: Vec::new(),
            requests: Vec::new(),
        });
        let walked = (|| {
            let (file, saved) = self.enter_use(use_path, file_name, line)?;
            position::used_file_fits(Position::File, &file, use_path, file_name, line, self.types)?;
            let mut frags = Vec::new();
            let mut child_own = Fragment::default();
            self.items(&file.items, use_path, &mut child_own, &mut frags, &[])?;
            self.leave_use(saved);
            frags.push(child_own);
            Ok::<_, PipelineError>(frags)
        })();
        let used = std::mem::replace(&mut self.genv, flat);
        self.declared = flat_declared;
        for (k, v) in &estate_frame {
            self.genv.insert(k.clone(), v.clone());
        }
        self.frame = estate_frame;
        let frame = self.named.take().expect("set above");
        let frags = walked?;
        let prefix = named::Prefix::new(name, &frags);
        let frags = prefix.apply(frags);
        // an acknowledgement is no variable: it is read by the use's notices, as `<name>.<param>`
        let acks: std::collections::BTreeSet<&str> =
            self.notices.iter().filter(|n| n.named.as_deref() == Some(name)).flat_map(|n| n.notices.iter().map(|x| x.param.as_str())).collect();
        let mut params = Vec::new();
        for p in &frame.owned {
            if let Some(v) = used.get(p) {
                if acks.contains(p.as_str()) {
                    self.named_acks.insert(named::bound_name(name, p), v.clone());
                    continue;
                }
                let var = named::variable_name(name, p);
                self.named_tfvars.insert(var.clone(), v.clone());
                params.push(var);
            }
        }
        for mut pc in frame.claims {
            for c in &mut pc.claims {
                c.resources = c.resources.iter().map(|w| prefix.witness(w)).collect();
            }
            self.claims.push(pc);
        }
        // an interface of the use is the use's own, the folder `<name>-<interface>`; a
        // `use interface` line names an interface of the use by the name its file gives it,
        // and reads its `when` inside the use
        let own: std::collections::BTreeSet<String> = frame.interfaces.iter().map(|(_, i)| i.name.clone()).collect();
        if let (Some((f, i)), true) = (frame.interfaces.first(), name.contains('_')) {
            return perr(
                file_name,
                line,
                format!(
                    "use \"{}\" named {}: {}:{} declares `interface \"{}\"`, which the use publishes as the folder `<use>-{}` — an interface name is lowercase letters, digits and `-`, so a use that publishes an interface takes a name without `_`",
                    use_path, name, f, i.line, i.name, i.name
                ),
            );
        }
        let folder = |n: &str| named::interface_folder(name, n);
        for (f, mut i) in frame.interfaces {
            i.name = folder(&i.name);
            let mut uses = Vec::new();
            for mut u in std::mem::take(&mut i.uses) {
                if let Some(p) = u.when.take() {
                    let Some(v) = used.get(&p) else {
                        return perr(&f, u.line, format!("use interface … when {}: unknown param `{}` — a `when` on a param nobody declares would silently drop the interface", p, p));
                    };
                    read_no_value(v, &f, u.line)?;
                    if !truthy(Some(v)) {
                        continue;
                    }
                }
                u.names = u.names.iter().map(|n| if own.contains(n) { folder(n) } else { n.clone() }).collect();
                uses.push(u);
            }
            i.uses = uses;
            self.named_interfaces.push((name.to_string(), f, i));
        }
        // a core export of the use is the output `<name>__<export>`, reading the use's
        // resources; an interface's export keeps its name in the use's folder
        for mut x in frame.exports {
            match &x.interface {
                Some(i) => x.interface = Some(folder(i)),
                None => x.name = named::variable_name(name, &x.name),
            }
            x.value = prefix.value(&x.value);
            self.exports.push(WalkedExport::Named(x));
        }
        for (i, r) in frame.requests.iter().enumerate() {
            if let Some(first) = frame.requests[..i].iter().find(|x| x.param == r.param) {
                return perr(&r.file, r.line, format!("entries {}: declared twice — here and {}:{}; a list has one `entries` statement", r.param, first.file, first.line));
            }
        }
        self.named_requests.extend(frame.requests);
        let addresses = frame
            .reads
            .into_iter()
            .map(|(a, r)| (Address { label: format!("{}{}{}", name, satz::NAMED_SEP, a.label), tf_type: a.tf_type }, r))
            .collect();
        self.named_uses.push(NamedUse { name: name.to_string(), path: use_path.to_string(), file: file_name.to_string(), line, addresses, params });
        all.extend(frags);
        Ok(())
    }

    /// Back from a used file: its local values leave the namespace, the using file's return.
    fn leave_use(&mut self, saved: Env) {
        self.use_chain.pop();
        self.stash_frame();
        for (k, v) in &saved {
            self.genv.insert(k.clone(), v.clone());
        }
        self.frame = saved;
    }

    /// Takes the current file's local values out of the namespace and returns them.
    fn stash_frame(&mut self) -> Env {
        for k in self.frame.keys() {
            self.genv.remove(k);
        }
        std::mem::take(&mut self.frame)
    }

    /// The file's local values, resolved in dependency order against the params as the
    /// file sees them and the local values before them, put into the namespace for the
    /// file's own walk. The namespace held no local value when this is called, and a local
    /// value's name is no param anywhere (`register_names`), so none shadows a param.
    fn open_frame(&mut self, file: &File, file_name: &str) -> Result<(), PipelineError> {
        debug_assert!(self.frame.is_empty());
        let inputs: Vec<&str> = self.inputs.keys().map(|k| k.as_str()).collect();
        if let Some(f) = self.named.as_mut() {
            // what a local value reads, through the local values it reads
            let locals = f.locals.entry(file_name.to_string()).or_default();
            for (name, v, _) in satz::sort_params_by_deps(&file.locals) {
                let mut reads = std::collections::BTreeSet::new();
                named::reads_of_value(v, &mut reads);
                let through: Vec<String> = reads.iter().filter_map(|r| locals.get(r)).flatten().cloned().collect();
                reads.extend(through);
                locals.insert(name.clone(), reads);
            }
        }
        for (name, v, line) in satz::sort_params_by_deps(&file.locals) {
            if let Some(i) = satz::reads_any(v, &inputs) {
                return perr(file_name, *line, format!("local value `{}` reads the input `{}` — a local value is fixed at transpile time, and an input is a variable the plan reads; write the value", name, i));
            }
            let resolved = resolve_value(v, &self.genv, file_name, *line)?;
            self.genv.insert(name.clone(), resolved.clone());
            self.frame.insert(name.clone(), resolved);
        }
        // a named use's local values are its own; what is read after the walk reads none
        if self.named.is_none() {
            self.locals_of.entry(file_name.to_string()).or_insert_with(|| self.frame.clone());
        }
        Ok(())
    }

    /// A local value is read by its bare name, as a param is, so its name is one thing in
    /// the whole estate: no param, no input and no other file's local value carries it.
    /// A file that uses the declaring file, directly or through others, and names it in its
    /// `params` is binding it, which a local value refuses. Called for every file the walk
    /// enters, after its params and before its local values are opened; each pair of
    /// declarations is judged when the second of the two is met.
    fn register_names(&mut self, file: &File, file_name: &str) -> Result<(), PipelineError> {
        let params = file
            .params
            .iter()
            .filter(|(n, _, _)| satz::contribution_target(n).is_none())
            .map(|(n, _, l)| (n, *l, "param"))
            .chain(file.inputs.iter().map(|i| (&i.name, i.line, "input")));
        for (name, line, kind) in params {
            let sites = self.names.entry(name.clone()).or_default();
            if let Some(local) = sites.iter().find(|s| s.kind == LOCAL && s.file != file_name) {
                return perr(file_name, line, format!(
                    "{} `{}` has the name of a local value of {} (line {}) — a local value is read by its bare name, as a param is, so its name is one thing in the whole estate; rename one of them",
                    kind, name, local.file, local.line
                ));
            }
            if !sites.iter().any(|s| s.file == file_name && s.kind == kind) {
                sites.push(NameSite { kind, file: file_name.to_string(), line });
            }
        }
        for (name, _, line) in &file.locals {
            let sites = self.names.entry(name.clone()).or_default();
            if let Some(other) = sites.iter().find(|s| s.file != file_name) {
                let msg = if other.kind == LOCAL {
                    format!(
                        "local value `{}` is declared in {} (line {}) and in {} (line {}) — a local value is read by its bare name, as a param is, so its name is one thing in the whole estate; rename one of them",
                        name, other.file, other.line, file_name, line
                    )
                } else if self.use_chain.contains(&other.file) {
                    format!(
                        "`{}` is a local value of {} (line {}); it cannot be bound — {} names it in its {} (line {}), and a local value is read inside the file that declares it and set nowhere else. Delete the binding, or make `{}` a param of {}",
                        name, file_name, line, other.file, if other.kind == "input" { "inputs" } else { "params" }, other.line, name, file_name
                    )
                } else {
                    format!(
                        "local value `{}` of {} (line {}) has the name of the {} `{}` of {} (line {}) — a local value is read by its bare name, as a param is, so its name is one thing in the whole estate; rename the local value",
                        name, file_name, line, other.kind, name, other.file, other.line
                    )
                };
                return perr(file_name, *line, msg);
            }
            if !sites.iter().any(|s| s.file == file_name) {
                sites.push(NameSite { kind: LOCAL, file: file_name.to_string(), line: *line });
            }
        }
        Ok(())
    }

    fn items(
        &mut self,
        items: &[Entry],
        file_name: &str,
        own: &mut Fragment,
        all: &mut Vec<Fragment>,
        path: &[String],
    ) -> Result<(), PipelineError> {
        for item in items {
            self.belongs(Position::File, item, file_name)?;
            match item {
                // A bare attribute at the top of a file belongs to nothing, and
                // `belongs` has refused it — silently ignoring it once made 22
                // project services vanish, so reaching this arm is an error too.
                Entry::Attr { line, .. } => {
                    return perr(file_name, *line, "an attribute reached the walk at the top level of a file");
                }
                Entry::Each { line, .. } => {
                    return perr(file_name, *line, "an `each` reached the walk at the top level of a file");
                }
                Entry::When { line, .. } => {
                    return perr(file_name, *line, "a `when` reached the walk at the top level of a file");
                }
                Entry::Use { path: use_path, as_key, named, when, line } => {
                    // Before the `when` guard: a line gated off still points at a
                    // stale copy, and the fleet migrates once.
                    if let Some(e) = moved_pack(use_path, file_name, *line) {
                        return Err(e);
                    }
                    if let Some(p) = when {
                        if !self.when_holds(p, file_name, *line)? {
                            continue;
                        }
                    }
                    if let Some(n) = named {
                        self.named_use(n, use_path, file_name, *line, all)?;
                        continue;
                    }
                    let (file, saved) = self.enter_use(use_path, file_name, *line)?;
                    let mut child_own = Fragment::default();
                    match as_key {
                        // `use "…" as key`: the pack's top-level entries are the
                        // CONTENT of a resource map keyed by `key`.
                        Some(k) => match self.types.resolve(k) {
                            Some(rt) => {
                                position::used_file_fits(map_position(&rt), &file, use_path, file_name, *line, self.types)?;
                                self.resource_map(&rt, None, &file.items, use_path, &mut child_own, *line, path, None)?
                            }
                            None => {
                                return perr(file_name, *line, unknown_type_msg(self.types, k, "use … as"))
                            }
                        },
                        None => {
                            position::used_file_fits(Position::File, &file, use_path, file_name, *line, self.types)?;
                            self.items(&file.items, use_path, &mut child_own, all, path)?
                        }
                    }
                    self.leave_use(saved);
                    all.push(child_own);
                }
                Entry::Map { key, name, body, line } => {
                    let k = self.key_text(key, file_name, *line)?;
                    // Folders and projects are STRUCTURAL — they open a scope
                    // rather than merely declaring a resource — but they are not
                    // magic bare words. Satz has no keyword resource types: the
                    // truth about what a type is called lives in the provider
                    // schemas, so these are named there like everything else and
                    // a bare `google_folder {` falls through to the same "write
                    // google_folder" error as any other shorthand.
                    if k == "google_folder" {
                        self.folder(name.as_ref(), body, file_name, own, all, *line, path)?;
                        continue;
                    }
                    if k == "google_project" {
                        self.project(name.as_ref(), body, file_name, own, all, *line, path)?;
                        continue;
                    }
                    match self.types.resolve(&k) {
                        None => {
                            if k == "terraform" || k == "providers" {
                                let resolved = serde_yaml::Value::Mapping(resolve_obj(body, &self.genv, file_name)?);
                                if self.config.contains_key(&k) {
                                    return perr(file_name, *line, format!("`{}` is declared twice — one block per estate", k));
                                }
                                // a provider reads an input as the variable; a backend takes none
                                if !self.inputs.is_empty() {
                                    let twin = serde_yaml::Value::Mapping(resolve_obj(body, &self.render_env(), file_name)?);
                                    if twin != resolved {
                                        if k == "terraform" {
                                            return perr(file_name, *line, "`terraform` reads an input — a backend takes no variable; bind the value as a param");
                                        }
                                        self.config_rendering.insert(k.clone(), twin);
                                    }
                                }
                                self.config_sites.insert(k.clone(), (file_name.to_string(), *line));
                                self.config.insert(k, resolved);
                            } else {
                                // Silently dropping a block the author wrote means a
                                // typo deletes infrastructure with no message at all.
                                return perr(file_name, *line, unknown_type_msg(self.types, &k, "block"));
                            }
                        }
                        Some(rt) => {
                            self.resource_map(&rt, name.as_ref(), body, file_name, own, *line, path, None)?
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn folder(
        &mut self,
        name: Option<&Key>,
        body: &[Entry],
        file_name: &str,
        own: &mut Fragment,
        all: &mut Vec<Fragment>,
        line: usize,
        path: &[String],
    ) -> Result<(), PipelineError> {
        match name {
            // `google_folder { a {…} b {…} }` — each named child is a folder node.
            None => {
                let expanded = self.expand_each(body, FOLDER_MAP, file_name)?;
                for e in &expanded {
                    self.belongs(FOLDER_MAP, e, file_name)?;
                    match e {
                        Entry::Map { key, name: None, body, line } => {
                            let fname = self.key_text(key, file_name, *line)?;
                            self.folder_node(&fname, body, file_name, own, all, *line, path)?;
                        }
                        Entry::Map { key, name: Some(n), body, line } => {
                            let fname = self.key_text(n, file_name, *line)?;
                            let _ = self.key_text(key, file_name, *line)?;
                            self.folder_node(&fname, body, file_name, own, all, *line, path)?;
                        }
                        // `google_folder { use "…" }` — the pack's items are folder-map
                        // content (named folder nodes), in their own fragment.
                        Entry::Use { path: use_path, as_key, when, line, .. } => {
                            if let Some(e) = moved_pack(use_path, file_name, *line) {
                                return Err(e);
                            }
                            if let Some(p) = when {
                                if !self.when_holds(p, file_name, *line)? {
                                    continue;
                                }
                            }
                            let (file, saved) = self.enter_use(use_path, file_name, *line)?;
                            let mut child_own = Fragment::default();
                            match as_key {
                                // `use "…" as <type>` inside a folder: the pack is the
                                // content of that resource map, scoped to the folder
                                Some(k) => match self.types.resolve(k) {
                                    Some(rt) => {
                                        position::used_file_fits(map_position(&rt), &file, use_path, file_name, *line, self.types)?;
                                        self.resource_map(&rt, None, &file.items, use_path, &mut child_own, *line, path, None)?
                                    }
                                    None => return perr(file_name, *line, unknown_type_msg(self.types, k, "use … as")),
                                },
                                None => {
                                    position::used_file_fits(FOLDER_MAP, &file, use_path, file_name, *line, self.types)?;
                                    self.folder(None, &file.items, use_path, &mut child_own, all, *line, path)?
                                }
                            }
                            self.leave_use(saved);
                            all.push(child_own);
                        }
                        other => {
                            let l = match other {
                                Entry::Attr { line, .. } => *line,
                                Entry::Map { line, .. } | Entry::Use { line, .. } | Entry::Each { line, .. } | Entry::When { line, .. } => *line,
                            };
                            return perr(file_name, l, "unexpected entry directly under `folder`");
                        }
                    }
                }
                Ok(())
            }
            Some(n) => {
                let fname = self.key_text(n, file_name, line)?;
                self.folder_node(&fname, body, file_name, own, all, line, path)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn folder_node(
        &mut self,
        fname: &str,
        body: &[Entry],
        file_name: &str,
        own: &mut Fragment,
        all: &mut Vec<Fragment>,
        line: usize,
        path: &[String],
    ) -> Result<(), PipelineError> {
        // The folder itself is a Node-scoped entity. Entries whose key names a
        // resource type (or `folder`/`project`/`use`) are children; everything
        // else — attrs, labels-style maps — is folder body.
        let (attrs, children, rendering) = self.split_body(body, file_name, "google_folder", fname, line)?;
        if let Some(f) = self.named.as_mut() {
            f.note(&Address { tf_type: "google_folder".to_string(), label: fname.to_string() }, body, file_name);
        }
        insert_entity(
            own,
            Address { tf_type: "google_folder".to_string(), label: fname.to_string() },
            Scope::Node,
            Body::Attrs(serde_yaml::Value::Mapping(attrs)),
            rendering,
            file_name,
            line,
            path,
        )?;
        let mut child_path = path.to_vec();
        child_path.push(format!("folder:{}", fname));
        self.items(&children, file_name, own, all, &child_path)
    }

    /// Split a structural node's body into (body attrs, child resource entries).
    fn split_body(
        &mut self,
        body: &[Entry],
        file_name: &str,
        node: &'static str,
        label: &str,
        line: usize,
    ) -> Result<(serde_yaml::Mapping, Vec<Entry>, Option<Rendering>), PipelineError> {
        let mut attrs = serde_yaml::Mapping::new();
        let mut children = Vec::new();
        // The node's own keys — what is left once the children are routed away — are
        // checked against the schema like any other resource body.
        let mut own_entries: Vec<&Entry> = Vec::new();
        for e in body {
            self.belongs(Position::NodeBody { node, label }, e, file_name)?;
            match e {
                Entry::Attr { key, value, line } => {
                    own_entries.push(e);
                    attrs.insert(
                        serde_yaml::Value::String(self.key_text(key, file_name, *line)?),
                        resolve_value(value, &self.genv, file_name, *line)?,
                    );
                }
                // `belongs` has refused it: a pack is used at the top level of a file,
                // never in the body of a folder or a project (ADR 0046).
                Entry::Use { line, .. } => {
                    return perr(file_name, *line, "a `use` reached the walk in the body of a folder or a project")
                }
                Entry::Each { line, .. } => {
                    return perr(file_name, *line, "an `each` reached the walk in the body of a folder or a project")
                }
                Entry::When { line, .. } => {
                    return perr(file_name, *line, "a `when` reached the walk in the body of a folder or a project")
                }
                Entry::Map { key, line, .. } => {
                    let k = self.key_text(key, file_name, *line)?;
                    // Routing, not validation. A key that resolves only in its
                    // `google_`-prefixed form is still ROUTED to the children —
                    // where `items` rejects it by name with the exact
                    // replacement. Deciding "attribute" here instead would file
                    // a resource block away as a nested attribute of its parent
                    // and write nothing, which is how the first cut of this
                    // change quietly deleted 60 folder_iam_member bindings from
                    // one estate's bindings and most of another's project resources: transpile
                    // returned 0 and the HCL just got smaller.
                    // A key spelled like a provider type is a child whether or
                    // not it resolves: an unknown `google_…` is a typo `items`
                    // rejects by name, never an attribute of its parent.
                    let is_child = k == "google_folder"
                        || k == "google_project"
                        || k.starts_with("google_")
                        || (k != "project_service"
                            && (self.types.resolve(&k).is_some()
                                || self.types.resolve(&normalized_tf_type(&k)).is_some()));
                    if is_child {
                        children.push(e.clone());
                    } else if let Entry::Map { body, .. } = e {
                        own_entries.push(e);
                        attrs.insert(
                            serde_yaml::Value::String(k),
                            serde_yaml::Value::Mapping(resolve_obj(body, &self.genv, file_name)?),
                        );
                    }
                }
            }
        }
        self.check_body(node, own_entries.iter().copied(), file_name)?;
        let rendering = self.rendering_of_entries(&own_entries, &attrs, node, file_name, line)?;
        Ok((attrs, children, rendering))
    }

    /// `google_project { name {…} }` — structural like folder: the project entity's body
    /// keeps attrs (incl. labels / project_service); resource children recurse
    /// with the project pushed onto the node path.
    #[allow(clippy::too_many_arguments)]
    fn project(
        &mut self,
        name: Option<&Key>,
        body: &[Entry],
        file_name: &str,
        own: &mut Fragment,
        all: &mut Vec<Fragment>,
        line: usize,
        path: &[String],
    ) -> Result<(), PipelineError> {
        let expanded: Vec<Entry>;
        let named: Vec<(String, &[Entry], usize)> = match name {
            Some(n) => vec![(self.key_text(n, file_name, line)?, body, line)],
            None => {
                expanded = self.expand_each(body, Position::NodeMap { node: "google_project" }, file_name)?;
                let mut v = Vec::new();
                for e in &expanded {
                    self.belongs(Position::NodeMap { node: "google_project" }, e, file_name)?;
                    match e {
                        Entry::Map { key, name: None, body, line } => {
                            v.push((self.key_text(key, file_name, *line)?, body.as_slice(), *line))
                        }
                        other => {
                            let l = match other {
                                Entry::Attr { line, .. } | Entry::Use { line, .. } | Entry::Each { line, .. } | Entry::When { line, .. } => *line,
                                Entry::Map { line, .. } => *line,
                            };
                            return perr(file_name, l, "unexpected entry directly under `project`");
                        }
                    }
                }
                v
            }
        };
        for (pname, pbody, pline) in named {
            let (mut attrs, children, mut rendering) = self.split_body(pbody, file_name, "google_project", &pname, pline)?;
            if let Some(f) = self.named.as_mut() {
                f.note(&Address { tf_type: "google_project".to_string(), label: pname.clone() }, pbody, file_name);
            }
            // project_service may arrive as an Attr list (already in attrs) or as
            // a Map — split_body routed non-resource maps into attrs already.
            if !attrs.contains_key(serde_yaml::Value::String("project_id".into())) {
                attrs.insert(
                    serde_yaml::Value::String("project_id".into()),
                    serde_yaml::Value::String(pname.clone()),
                );
                if let Some(serde_yaml::Value::Mapping(twin)) = rendering.as_mut().and_then(|r| r.attrs.as_mut()) {
                    twin.insert(serde_yaml::Value::String("project_id".into()), serde_yaml::Value::String(pname.clone()));
                }
            }
            insert_entity(
                own,
                Address { tf_type: "google_project".to_string(), label: pname.to_string() },
                Scope::Node,
                Body::Attrs(serde_yaml::Value::Mapping(attrs)),
                rendering,
                file_name,
                pline,
                path,
            )?;
            let mut child_path = path.to_vec();
            child_path.push(format!("project:{}", pname));
            self.items(&children, file_name, own, all, &child_path)?;
        }
        Ok(())
    }
}

impl Walk<'_> {
    /// The scope attribute a grant map pins, if any — read before the members
    /// so declaration order does not matter. `google_billing_account_iam_member`
    /// keeps its own channel: its account is estate-wide, pinned once as a
    /// synthetic entity (idempotent, conflicting pins = ⊥) with a fallback to
    /// `billing_account_infra`, not per-map like every other scope.
    /// Whether a body under a grant map is a grant map itself: any key in it is a member
    /// (`<type>:<value>`). A labelled grant resource carries `role` and `member` instead.
    fn holds_members(&self, body: &[Entry], file_name: &str) -> Result<bool, PipelineError> {
        for e in body {
            let Entry::Attr { key, line, .. } = e else { continue };
            if !is_scope_attr_key(&self.key_text(key, file_name, *line)?) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn collect_scope_pin(
        &mut self,
        rt: &ResolvedType,
        name: Option<&Key>,
        body: &[Entry],
        file_name: &str,
        own: &mut Fragment,
        path: &[String],
    ) -> Result<Option<ScopePin>, PipelineError> {
        if rt.class != MergeClass::Grant || name.is_some() {
            return Ok(None);
        }
        let mut pin: Option<(ScopePin, usize)> = None;
        for e in body {
            let Entry::Attr { key, value, line } = e else { continue };
            let key = self.key_text(key, file_name, *line)?;
            if !is_scope_attr_key(&key) {
                continue;
            }
            let value = resolve_value(value, &self.genv, file_name, *line)?;
            if !self.inputs.is_empty() && resolve_value(e_value_of(e), &self.render_env(), file_name, *line)? != value {
                return perr(file_name, *line, format!("`{}` reads an input — a binding's address derives from its scope, and an input is a variable the plan reads; make it a param", key));
            }
            let Some(value) = value.as_str() else {
                return perr(
                    file_name,
                    *line,
                    format!("`{}` is a scope attribute of `{}`, so its value must be a string — a list here reads as a member's roles, and `{}` is not a member (a member is `<type>:<value>`)", key, rt.tf_type, key),
                );
            };
            if rt.tf_type == "google_billing_account_iam_member" && key == "billing_account_id" {
                insert_entity(
                    own,
                    Address { tf_type: BILLING_ID_TYPE.to_string(), label: "billing_account_id".to_string() },
                    Scope::Billing,
                    Body::Attrs(serde_yaml::Value::String(value.to_string())),
                    None,
                    file_name,
                    *line,
                    path,
                )?;
                continue;
            }
            if rt.scope == Scope::Org {
                return perr(
                    file_name,
                    *line,
                    format!("`{}` takes its scope from the estate's `customer_organization_id`; remove `{}`", rt.tf_type, key),
                );
            }
            if scoped_by_node(&rt.tf_type) && !path.is_empty() {
                return perr(
                    file_name,
                    *line,
                    format!(
                        "`{}` inside `{}` is already scoped by that node; remove `{}` or move the map out of the node",
                        rt.tf_type,
                        path.join("/"),
                        key
                    ),
                );
            }
            if let Some((prev, first)) = &pin {
                if prev.attr != key || prev.value != value {
                    return perr(
                        file_name,
                        *line,
                        format!(
                            "`{}` pins two scopes in one map (`{} = \"{}\"` at line {}, `{} = \"{}\"` here) — one scope per map; repeat the map for the second",
                            rt.tf_type, prev.attr, prev.value, first, key, value
                        ),
                    );
                }
                continue;
            }
            pin = Some((ScopePin { attr: key, value: value.to_string() }, *line));
        }
        Ok(pin.map(|(p, _)| p))
    }

    /// One resource-type map: named entities, grant edges, or `use` lines whose
    /// pack content lands in THIS map. Grant addresses of Node-scoped types are
    /// namespaced by their structural path so grants of different projects never
    /// merge; intrinsic scopes (Org/Billing/Customer) hoist globally.
    #[allow(clippy::too_many_arguments)]
    fn resource_map(
        &mut self,
        rt: &ResolvedType,
        name: Option<&Key>,
        body: &[Entry],
        file_name: &str,
        own: &mut Fragment,
        line: usize,
        path: &[String],
        pin: Option<&ScopePin>,
    ) -> Result<(), PipelineError> {
        // A scope attribute applies to the whole map regardless of where it is
        // written, and to the content of any pack `use`d inside it; a pack that
        // pins its own scope wins for its own content.
        let own_pin = self.collect_scope_pin(rt, name, body, file_name, own, path)?;
        let pin = own_pin.as_ref().or(pin);
        let expanded: Vec<Entry>;
        let named: Vec<(String, &[Entry], usize)> = match name {
            Some(n) => vec![(self.key_text(n, file_name, line)?, body, line)],
            None => {
                expanded = self.expand_each(body, map_position(rt), file_name)?;
                let mut v = Vec::new();
                for e in &expanded {
                    self.belongs(map_position(rt), e, file_name)?;
                    match e {
                        // an `each` in a grant map wrote this body from one entry: members
                        // with their roles, and the entry's scope — a grant map of its own,
                        // whose addresses the members and the scope give, not the entry's name
                        Entry::Map { key: _, name: None, body, line } if rt.class == MergeClass::Grant && self.holds_members(body, file_name)? => {
                            self.resource_map(rt, None, body, file_name, own, *line, path, pin)?;
                            continue;
                        }
                        Entry::Map { key, name: None, body, line } => {
                            v.push((self.key_text(key, file_name, *line)?, body.as_slice(), *line))
                        }
                        Entry::Attr { key, value, line } if rt.class == MergeClass::Grant => {
                            let member = self.key_text(key, file_name, *line)?;
                            // Scope attributes were consumed by the pre-pass.
                            if is_scope_attr_key(&member) {
                                continue;
                            }
                            let roles = resolve_value(value, &self.genv, file_name, *line)?;
                            if !self.inputs.is_empty() && resolve_value(value, &self.render_env(), file_name, *line)? != roles {
                                return perr(file_name, *line, format!("`{}`: its roles read an input — a binding's address derives from its role, and an input is a variable the plan reads; make it a param", member));
                            }
                            insert_grant(own, rt, &member, &roles, file_name, *line, path, pin)?;
                            continue;
                        }
                        Entry::Use { path: use_path, as_key, when, line, .. } => {
                            if let Some(e) = moved_pack(use_path, file_name, *line) {
                                return Err(e);
                            }
                            if let Some(p) = when {
                                if !self.when_holds(p, file_name, *line)? {
                                    continue;
                                }
                            }
                            // inside a resource map the map's type IS the key; an
                            // `as` naming another type cannot be honored here
                            if let Some(k) = as_key {
                                if self.types.resolve(k).map(|t| t.tf_type) != Some(rt.tf_type.clone()) {
                                    return perr(
                                        file_name,
                                        *line,
                                        format!("use … as {} inside `{} {{ … }}`: the pack is this map's content; move the `use` to the folder or top level to re-key it", k, rt.tf_type),
                                    );
                                }
                            }
                            let (file, saved) = self.enter_use(use_path, file_name, *line)?;
                            position::used_file_fits(map_position(rt), &file, use_path, file_name, *line, self.types)?;
                            // pack content lands in this same fragment-map scope;
                            // its own file identity is preserved via provenance.
                            self.resource_map(rt, None, &file.items, use_path, own, *line, path, pin)?;
                            self.leave_use(saved);
                            continue;
                        }
                        other => {
                            let l = match other {
                                Entry::Attr { line, .. } | Entry::Use { line, .. } | Entry::Each { line, .. } | Entry::When { line, .. } => *line,
                                Entry::Map { line, .. } => *line,
                            };
                            return perr(file_name, l, format!("unexpected entry under resource map '{}'", rt.tf_type));
                        }
                    }
                }
                v
            }
        };
        for (label, entries, line) in named {
            self.check_body(&rt.tf_type, entries, file_name)?;
            let real = resolve_obj(entries, &self.genv, file_name)?;
            let rendering = if self.inputs.is_empty() {
                None
            } else {
                let twin = resolve_obj(entries, &self.render_env(), file_name)?;
                self.rendering_of(&real, twin, &rt.tf_type, file_name, line)?
            };
            if let Some(f) = self.named.as_mut() {
                f.note(&Address { tf_type: rt.tf_type.clone(), label: label.clone() }, entries, file_name);
            }
            insert_entity(
                own,
                Address { tf_type: rt.tf_type.clone(), label },
                rt.scope.clone(),
                Body::Attrs(serde_yaml::Value::Mapping(real)),
                rendering,
                file_name,
                line,
                path,
            )?;
        }
        Ok(())
    }
}

const FOLDER_MAP: Position = Position::NodeMap { node: "google_folder" };

fn map_position(rt: &ResolvedType) -> Position<'_> {
    Position::ResourceMap { tf_type: &rt.tf_type, grant: rt.class == MergeClass::Grant }
}

/// Separator between a Node-scoped grant's structural path and its member key
/// in the fold address label. The emitter splits on it.
pub const GRANT_SCOPE_SEP: char = '\u{1}';

/// An explicit scope for a grant map: the resource's own scope attribute and
/// its value (`service_account_id = "projects/p/serviceAccounts/x@y"`). Types
/// whose scope is neither the organization nor the structural node it sits in
/// carry it this way, so the member-map form works for every `*_iam_member`
/// type and not only the hierarchy ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopePin {
    pub attr: String,
    pub value: String,
}

impl ScopePin {
    /// The address prefix a pinned grant is namespaced by — visible, because
    /// `suppress` addresses one with `"<attr>=<value>::<member>"`.
    fn prefix(&self) -> String {
        format!("{}={}", self.attr, self.value)
    }
}

/// The value of an attribute entry; the scope-pin loop holds the entry, not the value.
fn e_value_of(e: &Entry) -> &Value {
    match e {
        Entry::Attr { value, .. } => value,
        _ => unreachable!("the scope-pin loop reads attribute entries only"),
    }
}

/// A key inside a grant map is the scope attribute rather than a member when it
/// cannot be an IAM member: every member is `<type>:<value>` except the two
/// reserved all-principal forms, and no Terraform attribute name contains `:`.
pub fn is_scope_attr_key(key: &str) -> bool {
    !key.contains(':') && key != "allUsers" && key != "allAuthenticatedUsers"
}

/// Whether a grant type takes its scope from the folder/project it is written
/// in. Mirrors the emitter's test, so both agree on what a pin may override.
fn scoped_by_node(tf_type: &str) -> bool {
    tf_type.contains("project") || tf_type.contains("folder")
}

/// Synthetic address type for an explicitly pinned billing account id
/// (mirrors the walk's BILLING_ID_TYPE) — consumed by the emitter, never written.
pub const BILLING_ID_TYPE: &str = "__billing_account_id";

#[allow(clippy::too_many_arguments)]
fn insert_grant(
    own: &mut Fragment,
    rt: &ResolvedType,
    member: &str,
    roles: &serde_yaml::Value,
    file_name: &str,
    line: usize,
    path: &[String],
    pin: Option<&ScopePin>,
) -> Result<(), PipelineError> {
    let list = match roles {
        serde_yaml::Value::Sequence(s) => s.clone(),
        one @ serde_yaml::Value::String(_) => vec![one.clone()],
        other => return perr(file_name, line, format!("grant roles must be a list, got {:?}", other)),
    };
    let mut edges = std::collections::BTreeSet::new();
    for r in list {
        let (role, condition, import_id) = match r {
            serde_yaml::Value::String(s) => (s, String::new(), String::new()),
            // Conditional binding: `{ role = "…", condition = { … } }`.
            // The condition is part of the binding's IDENTITY — the written label
            // hashes it — so it travels with the edge through the fold.
            serde_yaml::Value::Mapping(m) => {
                let mut role = String::new();
                let mut condition = String::new();
                let mut import_id = String::new();
                for (k, v) in &m {
                    let Some(k) = k.as_str() else { continue };
                    match k {
                        "condition" => {
                            condition = serde_yaml::to_string(v)
                                .map_err(|e| PipelineError { file: file_name.to_string(), line, msg: format!("condition is not serializable: {}", e) })?
                                .trim_end()
                                .to_string();
                        }
                        // Adoption of an existing binding: rides the edge to the
                        // emitter, which writes the `import` block. Used to be
                        // dropped here without a word.
                        "import-id" => {
                            import_id = match v.as_str() {
                                Some(id) => id.to_string(),
                                None => return perr(file_name, line, format!("grant: \"import-id\" must be a string, got {:?}", v)),
                            }
                        }
                        "role" => {
                            role = match v.as_str() {
                                Some(r) => r.to_string(),
                                None => return perr(file_name, line, format!("grant: `role` must be a string, got {:?}", v)),
                            }
                        }
                        other => {
                            return perr(
                                file_name,
                                line,
                                format!("grant: unknown key `{}` in a conditional grant object — the keys are `role`, `condition`, \"import-id\"", other),
                            )
                        }
                    }
                }
                if role.is_empty() {
                    return perr(file_name, line, format!("conditional grant has no role: {:?}", m));
                }
                (role, condition, import_id)
            }
            other => return perr(file_name, line, format!("grant role must be a string or a conditional mapping, got {:?}", other)),
        };
        edges.insert(GrantEdge { member: member.to_string(), role, condition, import_id, ..Default::default() });
    }
    // An explicit scope namespaces the address, so two maps pinning different
    // scopes never merge into one grant; otherwise a Node-scoped grant is
    // namespaced by the structural path, exactly as before (no address moves).
    let label = match pin {
        Some(p) => format!("{}{}{}", p.prefix(), GRANT_SCOPE_SEP, member),
        None if rt.scope == Scope::Node && !path.is_empty() => {
            // `=` is what tells a pinned prefix from a structural one, so a node
            // label may not contain one. Quoted labels make this reachable.
            if let Some(bad) = path.iter().find(|seg| seg.contains('=')) {
                return perr(
                    file_name,
                    line,
                    format!("`{}` is not a usable folder or project label for a grant: `=` separates a grant's own scope from its member", bad),
                );
            }
            format!("{}{}{}", path.join("/"), GRANT_SCOPE_SEP, member)
        }
        None => member.to_string(),
    };
    let addr = Address { tf_type: rt.tf_type.clone(), label };
    let span = Span { file: file_name.to_string(), line: line as u32 };
    match own.entities.get_mut(&addr) {
        Some(Entity { body: Body::Grant(existing), provenance, .. }) => {
            existing.extend(edges);
            provenance.push(span);
        }
        Some(_) => return perr(file_name, line, "grant address already carries a non-grant body"),
        None => {
            own.entities.insert(
                addr.clone(),
                Entity { addr, scope: rt.scope.clone(), body: Body::Grant(edges), provenance: vec![span], node_path: path.to_vec(), rendering: None },
            );
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn insert_entity(
    own: &mut Fragment,
    addr: Address,
    scope: Scope,
    body: Body,
    rendering: Option<Rendering>,
    file: &str,
    line: usize,
    node_path: &[String],
) -> Result<(), PipelineError> {
    let span = Span { file: file.to_string(), line: line as u32 };
    // Within one source file the same address may recur only with the SAME
    // body in the SAME position (idempotent, provenance accumulates); a different
    // body or, for a type that lives where it is written, a different enclosing
    // node is the conflict the fold would raise across files, raised here with
    // both lines.
    let here: &[String] = if scope == Scope::Node { node_path } else { &[] };
    match own.entities.get_mut(&addr) {
        Some(existing) if existing.body == body && crate::algebra::position(existing) == here => existing.provenance.push(span),
        Some(existing) if existing.body == body => {
            let first = existing.provenance.first().map(|s| s.line).unwrap_or(0);
            return perr(
                file,
                line,
                format!(
                    "{}.{} is declared twice in this file under different parents: under {} at line {} and under {} here — one address is one resource, so give each its own label",
                    addr.tf_type,
                    addr.label,
                    crate::algebra::position_text(crate::algebra::position(existing)),
                    first,
                    crate::algebra::position_text(here),
                ),
            );
        }
        Some(existing) => {
            let first = existing.provenance.first().map(|s| s.line).unwrap_or(0);
            return perr(
                file,
                line,
                format!("{}.{} is declared twice in this file with different bodies (first at line {})", addr.tf_type, addr.label, first),
            );
        }
        None => {
            own.entities.insert(
                addr.clone(),
                Entity { addr, scope, body, provenance: vec![span], node_path: node_path.to_vec(), rendering },
            );
        }
    }
    Ok(())
}

/// Fold the fragments. Thin wrapper so callers never touch `algebra` directly.
pub fn fold_fragments(table: &dyn TypeTable, frags: &[Fragment]) -> Folded {
    fold(table, frags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_renamed_param_is_refused_by_name_wherever_it_is_declared() {
        // The failure this prevents is silent: nothing refuses a param no pack reads,
        // so an estate left on the old name would transpile and quietly take the new
        // param's default — a different project, and an archive nobody writes to.
        let err = renamed_param("logsink_project_name", "e.satz", 3).expect("the old name is refused");
        assert!(err.msg.contains("logsink_project_id"), "the error names the new param: {}", err.msg);
        assert!(err.msg.contains("logsink_project_display_name"), "and where the display name went: {}", err.msg);
        assert!(err.msg.contains("silently"), "and why it is an error at all: {}", err.msg);
        assert_eq!((err.file.as_str(), err.line), ("e.satz", 3), "with the line to edit");
        assert!(renamed_param("logsink_project_id", "e.satz", 3).is_none(), "the new name is fine");
        assert!(renamed_param("customer_shortname", "e.satz", 3).is_none(), "and so is every other param");
    }

    /// The renames before 1.0 (ADR 0096): a param, a removed param, an entry field and an
    /// export are each refused naming what holds now.
    #[test]
    fn the_names_renamed_before_1_0_are_refused_and_name_the_new_ones() {
        let err = renamed_param("svc_iac_users_group", "e.satz", 3).expect("the old name is refused");
        assert!(err.msg.contains("renamed to `estate_account_user_group`"), "{}", err.msg);
        let err = renamed_param("delegation_project_folder", "e.satz", 4).expect("the removed param is refused");
        assert!(err.msg.contains("was removed") && err.msg.contains("infrastructure folder"), "{}", err.msg);
        assert_eq!(err.line, 4);
        let list: serde_yaml::Value = serde_yaml::from_str("[{ name: shop, owner_group: a@example.com }]").unwrap();
        let msg = renamed_field_in("delegations", &list).expect("the old field is refused");
        assert!(msg.contains("entry `shop` has `owner_group`, which was renamed to `estate_account_user_group`"), "{}", msg);
        assert!(renamed_field_in("delegated_folders", &list).is_none(), "the field is renamed in its own list only");
        let none = |_: &str| false;
        assert!(renamed_export_hint("iac_account", &none).contains("renamed to `estate_account`"));
        let old = |n: &str| n == "deploy_project_id";
        assert!(renamed_export_hint("infrastructure_project_id", &old).contains("copy it again"));
        assert!(renamed_export_hint("state_bucket", &old).is_empty());
    }

    #[test]
    fn the_names_of_the_packs_before_delegation_are_refused_and_name_the_delegation_ones() {
        // The packs were replaced twice: every param of either generation, and the lists a
        // team's request file adds to, are each refused with the name that holds today.
        for (from, to) in [
            ("use_workload_deployer", "use_delegation"),
            ("workload_deployers", "delegations"),
            ("workload_deployer_folders", "delegated_folders"),
            ("deployer_project_folder", "infrastructure folder"),
            ("deployer_folder_roles", "delegated_folders_roles"),
            ("deployer_organization_roles", "delegation_organization_roles"),
            ("deployer_group_roles", "delegation_group_roles"),
            ("deployer_billing_roles", "billing_roles"),
            ("use_project_onboarding", "use_delegated_projects"),
            ("projects", "delegated_projects"),
            ("project_onboarding_folder", "delegated_projects_folder"),
            ("use_folder_workload", "use_delegation"),
            ("folder_workloads", "delegations"),
            ("folder_workload_folders", "delegated_folders"),
            ("folder_workload_project_folder", "infrastructure folder"),
            ("folder_workload_roles", "delegated_folders_roles"),
            ("use_project_workload", "use_delegated_projects"),
            ("project_workload_projects", "delegated_projects"),
            ("project_workload_shared_projects", "delegated_projects"),
            ("project_workload_roles", "delegated_projects_roles"),
        ] {
            let err = renamed_param(from, "e.satz", 3).unwrap_or_else(|| panic!("`{}` must be refused", from));
            assert!(err.msg.contains(to), "`{}`: the error names `{}` — got {}", from, to, err.msg);
        }
        let load = |p: &str| match p {
            "requests/pay.satz" => Ok("pack pay_request version \"1\"\nparams {\n  contributes_folder_workloads = [\n    { name = \"pay\" },\n  ]\n}\n".to_string()),
            other => Err(format!("no load: {}", other)),
        };
        for (path, now) in [
            ("presets/workload-deployer.satz", "presets/delegation.satz"),
            ("presets/folder-workload.satz", "presets/delegation.satz"),
            ("presets/folder-workload.local.satz", "presets/delegation.local.satz"),
            ("presets/project-onboarding.satz", "presets/delegated-projects.satz"),
            ("presets/project-workload.satz", "presets/delegated-projects.satz"),
        ] {
            let estate = format!("estate t\n\nuse \"{}\"\n", path);
            let Err(err) = compile_estate("t.satz", &estate, &Table, &load) else {
                panic!("{}: the old path must be refused", path);
            };
            assert!(err.msg.contains(now), "{}: {}", path, err.msg);
        }
        // a vendored request file that still adds to the old list: silent before, because a
        // contribution to a list no pack declares is how a pack that is off is skipped
        let Err(err) = compile_estate("t.satz", "estate t\n\nuse \"requests/pay.satz\"\n", &Table, &load) else {
            panic!("a contribution to a renamed list must be refused");
        };
        assert!(err.msg.contains("contributes_delegations"), "{}", err.msg);
        assert_eq!((err.file.as_str(), err.line), ("requests/pay.satz", 3), "{}", err.msg);
    }

    #[test]
    fn the_notice_boolean_is_refused_as_a_binding_and_as_a_gate() {
        // The change notice became a choice: `use_interface_notice` is refused wherever it
        // stands, bound in `params {}` or named by the `use … when` line, and both name the
        // option that replaced it.
        let bound = "estate e\n\nparams {\n  use_interface_notice = true\n}\n";
        let load = |p: &str| Err(format!("no load: {}", p));
        let Err(err) = compile_estate("e.satz", bound, &Table, &load) else {
            panic!("the old binding must be refused")
        };
        assert!(err.msg.contains("interface_notice_pubsub"), "{}", err.msg);
        assert_eq!(err.line, 4, "the binding's line: {}", err.msg);
        let gated = "estate e\n\nuse \"x.satz\" when use_interface_notice\n";
        let Err(err) = compile_estate("e.satz", gated, &Table, &load) else {
            panic!("the old gate must be refused")
        };
        assert!(err.msg.contains("interface_notice_pubsub"), "{}", err.msg);
        assert!(err.msg.contains("oneof interface_notice"), "{}", err.msg);
    }

    /// `contributes_<target>` — one pack adding entries to another pack's list param.
    ///
    /// Everything about the mechanism is here: a pack that is ON contributes, one behind
    /// a false gate does not, two packs merge without a duplicate, the estate's own
    /// binding stays the base, an estate with no contributing pack has an untouched
    /// param table, and a target nobody declares is dropped rather than refused — the
    /// pack graph carries that requirement, and there is nothing enforcing to be let
    /// past when the pack that declares the param is off.
    mod contributions {
        use super::*;

        const BASE: &str = r#"pack base version "1"
params {
  subjects = [ "a" ]
}
"#;
        const ONE: &str = r#"pack one version "1"
params {
  contributes_subjects = [ "one" ]
}
"#;
        const TWO: &str = r#"pack two version "1"
params {
  contributes_subjects = [ "one", "two" ]
}
"#;

        fn load(path: &str) -> Result<String, String> {
            match path {
                "base.satz" => Ok(BASE.into()),
                "one.satz" => Ok(ONE.into()),
                "two.satz" => Ok(TWO.into()),
                other => Err(format!("no such use: {}", other)),
            }
        }

        fn subjects(estate: &str) -> Vec<String> {
            let env = estate_params("main.satz", estate, &load).expect("transpiles");
            match env.get("subjects") {
                Some(serde_yaml::Value::Sequence(s)) => s.iter().map(|v| v.as_str().unwrap_or_default().to_string()).collect(),
                other => panic!("subjects is {:?}", other),
            }
        }

        #[test]
        fn a_pack_that_is_on_contributes_and_one_that_is_off_does_not() {
            let estate = |on: bool| {
                format!("estate e\nparams {{\n  want = {}\n}}\nuse \"base.satz\"\nuse \"one.satz\" when want\n", on)
            };
            assert_eq!(subjects(&estate(true)), ["a", "one"]);
            assert_eq!(subjects(&estate(false)), ["a"], "a pack behind a false gate contributes nothing");
        }

        #[test]
        fn two_packs_merge_without_duplicates_and_the_estates_binding_is_the_base() {
            let estate = "estate e\nparams {\n  subjects = [ \"mine\" ]\n}\nuse \"base.satz\"\nuse \"one.satz\"\nuse \"two.satz\"\n";
            assert_eq!(subjects(estate), ["mine", "one", "two"], "the estate's binding first, then each entry once");
        }

        #[test]
        fn a_contribution_reaches_its_param_wherever_the_line_stands() {
            // The contributing line before the declaring one and after it are the same
            // estate: the merge happens before the walk, not during it.
            let before = "estate e\nuse \"one.satz\"\nuse \"base.satz\"\n";
            let after = "estate e\nuse \"base.satz\"\nuse \"one.satz\"\n";
            assert_eq!(subjects(before), ["a", "one"]);
            assert_eq!(subjects(after), ["a", "one"]);
        }

        #[test]
        fn an_estate_with_no_contributing_pack_is_untouched() {
            let env = estate_params("main.satz", "estate e\nuse \"base.satz\"\n", &load).unwrap();
            assert_eq!(env.get("subjects"), Some(&serde_yaml::Value::Sequence(vec!["a".into()])));
            assert!(!env.contains_key("contributes_subjects"), "a contribution is no param of the estate's");
        }

        #[test]
        fn a_target_nobody_declares_is_dropped_and_named_in_the_record() {
            let file = satz::parse("estate e\nuse \"one.satz\"\n").unwrap();
            let (seed, records, _) = contribution_seed(&file, "main.satz", &NamedBindings::default(), &load).unwrap();
            assert!(seed.is_empty(), "nothing to add to, so nothing is added");
            assert_eq!(records.len(), 1);
            assert_eq!((records[0].param.as_str(), records[0].applied), ("subjects", false));
            assert_eq!(records[0].values, ["one"]);
            assert_eq!(records[0].pack, "one");
        }

        #[test]
        fn a_contribution_to_something_that_is_not_a_list_is_refused() {
            let scalar = "pack base version \"1\"\nparams {\n  subjects = \"a\"\n}\n";
            let load = |p: &str| match p {
                "base.satz" => Ok(scalar.to_string()),
                "one.satz" => Ok(ONE.to_string()),
                other => Err(format!("no such use: {}", other)),
            };
            let err = estate_params("main.satz", "estate e\nuse \"base.satz\"\nuse \"one.satz\"\n", &load)
                .expect_err("a contribution adds entries, and a string has none");
            assert!(err.msg.contains("not a list"), "{}", err.msg);
            assert_eq!(err.file, "one.satz", "the refusal names the contributing file");
        }

        #[test]
        fn what_a_contribution_may_be_written_as_is_checked_where_it_is_written() {
            let refused = |src: &str, what: &str| {
                let e = satz::parse(src).expect_err(what);
                assert!(e.msg.contains(what), "{}: {}", what, e.msg);
            };
            refused("estate e\nparams {\n  contributes_x = [ \"v\" ]\n}\n", "belongs in a pack");
            refused("pack p version \"1\"\nparams {\n  contributes_x = \"v\"\n}\n", "a list of the entries");
            refused("pack p version \"1\"\nparams {\n  x = []\n  contributes_x = [ \"v\" ]\n}\n", "declares `x` itself");
            refused("pack p version \"1\"\nparams {\n  contributes_ = [ \"v\" ]\n}\n", "names no param");
        }
    }

    #[test]
    fn a_required_choice_nobody_is_asked_is_not_a_missing_answer() {
        // `required` says exactly one branch once the choice applies; `ask_when`
        // says when it applies. A gated choice with the gate off has no missing
        // answer — but two true branches stay a contradiction either way.
        let src = r#"pack p version "1"
params { plan = false a = false b = false }
question oneof mode {
  prompt = "Which?" reversal = edit blast = low required = true ask_when = plan
  option a { label = "A" }
  option b { label = "B" }
}
"#;
        let file = satz::parse(src).unwrap();
        let qs = vec![pack_questions(&file, "p.satz")];
        let b = serde_yaml::Value::Bool;
        let mut env: Env = BTreeMap::new();
        env.insert("plan".into(), b(false));
        env.insert("a".into(), b(false));
        env.insert("b".into(), b(false));
        assert!(check_oneof(&qs, &env, true).is_ok(), "gate off: no answer is missing");
        env.insert("plan".into(), b(true));
        assert!(check_oneof(&qs, &env, true).unwrap_err().msg.contains("no branch is set"));
        // the questions report does not refuse it — it REPORTS it, as blocking
        assert!(check_oneof(&qs, &env, false).is_ok());
        env.insert("a".into(), b(true));
        assert!(check_oneof(&qs, &env, true).is_ok());
        env.insert("plan".into(), b(false));
        env.insert("b".into(), b(true));
        assert!(check_oneof(&qs, &env, true).unwrap_err().msg.contains("both true"));
        assert!(check_oneof(&qs, &env, false).unwrap_err().msg.contains("both true"));
    }

    struct Table;
    impl TypeResolver for Table {
        // No schema behind this table: no verdict on a body's keys.
        fn body_keys(&self, _tf_type: &str, _path: &[&str]) -> Option<BodyKeys> {
            None
        }
        fn resolve(&self, key: &str) -> Option<ResolvedType> {
            match key {
                "google_cloud_identity_group" => Some(ResolvedType {
                    tf_type: "google_cloud_identity_group".into(),
                    class: MergeClass::Entity,
                    scope: Scope::Customer,
                }),
                "google_organization_iam_member" => Some(ResolvedType {
                    tf_type: "google_organization_iam_member".into(),
                    class: MergeClass::Grant,
                    scope: Scope::Org,
                }),
                _ => None,
            }
        }
    }
    impl TypeTable for Table {
        fn merge_class(&self, t: &str) -> MergeClass {
            if t.ends_with("_iam_member") { MergeClass::Grant } else { MergeClass::Entity }
        }
        fn scope(&self, _t: &str) -> Scope {
            Scope::Node
        }
    }

    const ESTATE: &str = r#"estate t

params {
  customer_domain = "example.com"
}

google_folder {
  a {
    display_name = "A"
    google_cloud_identity_group {
      "log-admins" { display_name = "Log Admins" }
    }
    google_organization_iam_member {
      "group:log-admins@{customer_domain}" = ["roles/logging.admin"]
    }
  }
  b {
    display_name = "B"
    google_cloud_identity_group {
      "log-admins" { display_name = "Log Admins" }
    }
    google_organization_iam_member {
      "group:log-admins@{customer_domain}" = ["roles/logging.admin", "roles/monitoring.admin"]
    }
  }
}
"#;

    #[test]
    fn identical_groups_across_folders_are_one_entity_and_grants_union() {
        let frags = fragments_from_source("t.satz", ESTATE, &Env::new(), &Table, &|p| {
            Err(format!("no loads expected, got {}", p))
        })
        .unwrap();
        assert_eq!(frags.len(), 1);
        let folded = fold_fragments(&Table, &frags);
        assert!(folded.conflicts().is_empty(), "{:?}", folded.conflicts());
        // 2 folders + 1 group (hoisted by idempotence) + 1 grant address
        assert_eq!(folded.slots.len(), 4);
        let grant = folded
            .slots
            .get(&Address {
                tf_type: "google_organization_iam_member".into(),
                label: "group:log-admins@example.com".into(),
            })
            .unwrap();
        match grant {
            crate::algebra::Slot::Ok(Entity { body: Body::Grant(edges), .. }) => {
                let roles: Vec<&str> = edges.iter().map(|e| e.role.as_str()).collect();
                assert_eq!(roles, vec!["roles/logging.admin", "roles/monitoring.admin"]);
            }
            other => panic!("expected grant, got {:?}", other),
        }
    }

    #[test]
    fn pack_defaults_lose_to_the_using_documents_binding() {
        let pack = r#"pack p

params {
  who = "default@example.com"
}

google_organization_iam_member {
  "user:{who}" = ["roles/viewer"]
}
"#;
        let estate = r#"estate t

params {
  who = "set@example.com"
}

use "p.satz"
"#;
        let frags = fragments_from_source("t.satz", estate, &Env::new(), &Table, &|p| {
            assert_eq!(p, "p.satz");
            Ok(pack.to_string())
        })
        .unwrap();
        assert_eq!(frags.len(), 2, "estate fragment + pack fragment");
        let folded = fold_fragments(&Table, &frags);
        assert!(folded
            .slots
            .contains_key(&Address {
                tf_type: "google_organization_iam_member".into(),
                label: "user:set@example.com".into()
            }));
    }

    #[test]
    fn conflicting_entity_bodies_across_files_bottom_out_with_both_origins() {
        let pack = r#"pack p

google_cloud_identity_group {
  "g" { display_name = "Pack view" }
}
"#;
        let estate = r#"estate t

google_cloud_identity_group {
  "g" { display_name = "Estate view" }
}

use "p.satz"
"#;
        let frags = fragments_from_source("t.satz", estate, &Env::new(), &Table, &|_| Ok(pack.to_string())).unwrap();
        let folded = fold_fragments(&Table, &frags);
        let conflicts = folded.conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].candidates.len(), 2);
        assert!(!conflicts[0].is_positional());
        let message = conflicts[0].message();
        assert!(message.contains("2 disagreeing definitions") && message.contains("t.satz:") && message.contains("p.satz:"), "{}", message);
    }

    /// A folder lives where it is written: the emitter derives its parent from the
    /// node it stands under. The same address under two nodes is two resources, and
    /// the fold kept the first and dropped the other.
    #[test]
    fn one_address_under_two_parents_in_one_file_is_refused_with_both_lines() {
        let estate = r#"estate t

google_folder {
  alpha {
    display_name = "Alpha"
    google_folder {
      shared { display_name = "Shared" }
    }
  }
  beta {
    display_name = "Beta"
    google_folder {
      shared { display_name = "Shared" }
    }
  }
}
"#;
        let line = |under: &str| {
            let at = estate.lines().position(|l| l.contains(under)).unwrap();
            at + 1 + estate.lines().skip(at).position(|l| l.contains("shared {")).unwrap()
        };
        let e = fragments_from_source("t.satz", estate, &Env::new(), &Table, &|p| Err(format!("no {}", p))).expect_err("two parents");
        assert_eq!(e.line, line("beta {"), "{}", e);
        assert!(e.msg.contains("google_folder.shared is declared twice in this file under different parents"), "{}", e.msg);
        assert!(e.msg.contains(&format!("under folder \"alpha\" at line {}", line("alpha {"))), "{}", e.msg);
        assert!(e.msg.contains("under folder \"beta\" here"), "{}", e.msg);

        // a type that does not live where it is written still folds from two nodes
        let groups = estate.replace("    google_folder {\n      shared { display_name = \"Shared\" }", "    google_cloud_identity_group {\n      shared { display_name = \"Shared\" }");
        let frags = fragments_from_source("t.satz", &groups, &Env::new(), &Table, &|p| Err(format!("no {}", p))).expect("a group has no position");
        assert!(fold_fragments(&Table, &frags).conflicts().is_empty());
    }

    #[test]
    fn one_address_under_two_parents_across_files_is_a_conflict_naming_both_sites() {
        // each file declares its own folder and the same `shared` under it
        let under = |folder: &str| format!("google_folder {{\n  {} {{\n    display_name = \"Top\"\n    google_folder {{\n      shared {{ display_name = \"Shared\" }}\n    }}\n  }}\n}}\n", folder);
        let estate = "estate t\n\nuse \"a.satz\"\nuse \"b.satz\"\n";
        let load = |p: &str| match p {
            "a.satz" => Ok(under("alpha")),
            "b.satz" => Ok(under("beta")),
            other => Err(format!("no {}", other)),
        };
        let frags = fragments_from_source("t.satz", estate, &Env::new(), &Table, &load).unwrap();
        let folded = fold_fragments(&Table, &frags);
        let conflicts = folded.conflicts();
        assert_eq!(conflicts.len(), 1, "{:?}", folded);
        assert_eq!(conflicts[0].addr, Address { tf_type: "google_folder".into(), label: "shared".into() });
        assert!(conflicts[0].is_positional());
        let message = conflicts[0].message();
        assert!(message.starts_with("google_folder.shared: declared under 2 different parents — "), "{}", message);
        assert!(message.contains("under folder \"alpha\" (a.satz:") && message.contains("under folder \"beta\" (b.satz:"), "{}", message);
    }

    #[test]
    fn the_same_declaration_reached_twice_in_one_position_folds() {
        // two files that say the same thing: `alpha`, and `shared` under it
        let both = "google_folder {\n  alpha {\n    display_name = \"Alpha\"\n    google_folder {\n      shared { display_name = \"Shared\" }\n    }\n  }\n}\n";
        let estate = "estate t\n\nuse \"a.satz\"\nuse \"b.satz\"\n";
        let load = |p: &str| match p {
            "a.satz" | "b.satz" => Ok(both.to_string()),
            other => Err(format!("no {}", other)),
        };
        let frags = fragments_from_source("t.satz", estate, &Env::new(), &Table, &load).unwrap();
        let folded = fold_fragments(&Table, &frags);
        assert!(folded.conflicts().is_empty(), "{:?}", folded.conflicts());
        let crate::algebra::Slot::Ok(e) = &folded.slots[&Address { tf_type: "google_folder".into(), label: "shared".into() }] else { panic!() };
        assert_eq!(e.node_path, vec!["folder:alpha".to_string()]);
        assert_eq!(e.provenance.len(), 2, "both sites are kept: {:?}", e.provenance);
    }
}

#[cfg(test)]
mod estate_channel_tests {
    use super::*;
    use crate::algebra::TypeTable;

    /// One name is one output: the same value from two files folds to one export, a
    /// different value is refused naming both files, and a pack switched off exports
    /// nothing.
    #[test]
    fn an_export_folds_once_and_two_values_for_one_name_are_refused() {
        let load = |p: &str| -> Result<String, String> {
            match p {
                "same.satz" => Ok("pack same version \"1.0\"\n\nexport \"domain\" = \"{customer_domain}\"\n".into()),
                "other.satz" => Ok("pack other version \"1.0\"\n\nexport \"domain\" = \"other.example\"\n".into()),
                "off.satz" => Ok("pack off version \"1.0\"\n\nexport \"off\" = \"x\"\n".into()),
                other => Err(format!("no load: {}", other)),
            }
        };
        let estate = |extra: &str| {
            format!(
                "estate t\n\nparams {{\n  customer_domain = \"example.com\"\n  want_off = false\n}}\n\nexport \"domain\" = customer_domain description \"d\"\nuse \"same.satz\"\nuse \"off.satz\" when want_off\n{}",
                extra
            )
        };
        // the pack's export has no description, the estate's does: two different exports
        let fe = compile_estate("t.satz", &estate(""), &Table, &load);
        let e = fe.err().expect("a description is part of what an export publishes");
        assert!(e.msg.contains("two different values"), "{}", e.msg);

        let plain = estate("").replace(" description \"d\"", "");
        let fe = compile_estate("t.satz", &plain, &Table, &load).unwrap();
        assert_eq!(fe.exports.len(), 1, "{:?}", fe.exports);
        assert_eq!(fe.exports[0].value, serde_yaml::Value::String("example.com".into()));
        assert_eq!(fe.exports[0].file, "t.satz", "the estate's own export comes first");
        assert_eq!(fe.estate.as_deref(), Some("t"));

        let e = compile_estate("t.satz", &format!("{}use \"other.satz\"\n", plain), &Table, &load).err().expect("refused");
        assert!(e.msg.contains("two different values") && e.msg.contains("t.satz:") && e.msg.contains("other.satz:"), "{}", e.msg);
        assert_eq!(e.file, "other.satz");

        let e = compile_estate("t.satz", "estate t\n\nexport \"x\" = nobody\n", &Table, &load).err().expect("refused");
        assert!(e.msg.contains("unknown param 'nobody'"), "{}", e.msg);
    }

    /// A param two packs declare is one value: the same default in both is a shared param,
    /// a different one is refused naming both files and both values, and a binding in the
    /// estate does not lift the refusal. A pack that uses another binds the other's param.
    #[test]
    fn two_packs_declaring_one_param_agree_or_are_refused() {
        let load = |p: &str| -> Result<String, String> {
            match p {
                "a.satz" => Ok("pack a version \"1.0\"\n\nparams {\n  par01 = \"from-a\"\n}\n".into()),
                "b.satz" => Ok("pack b version \"1.0\"\n\nparams {\n  par01 = \"from-b\"\n}\n".into()),
                "same.satz" => Ok("pack same version \"1.0\"\n\nparams {\n  par01 = \"from-a\"\n}\n".into()),
                "outer.satz" => Ok("pack outer version \"1.0\"\n\nparams {\n  par01 = \"from-outer\"\n}\n\nuse \"b.satz\"\n".into()),
                "asked.satz" => Ok("pack asked version \"1.0\"\n\nparams {\n  par01 = \"from-a\"\n}\n\nquestion par01 {\n  prompt   = \"Which one?\"\n  reversal = edit\n  blast    = none\n}\n".into()),
                "asked_else.satz" => Ok("pack asked_else version \"1.0\"\n\nparams {\n  par01 = \"from-a\"\n}\n\nquestion par01 {\n  prompt   = \"Which other one?\"\n  reversal = edit\n  blast    = none\n}\n".into()),
                other => Err(format!("no load: {}", other)),
            }
        };
        let compile = |src: &str| compile_estate("t.satz", src, &Table, &load);

        let e = compile("estate t\n\nuse \"a.satz\"\nuse \"b.satz\"\n").err().expect("two defaults for one name");
        assert_eq!(e.file, "b.satz");
        for part in ["`par01`", "\"from-a\" in a.satz (line", "\"from-b\" in b.satz (line", "does not settle it"] {
            assert!(e.msg.contains(part), "{}", e.msg);
        }

        let e = compile("estate t\n\nparams {\n  par01 = \"mine\"\n}\n\nuse \"a.satz\"\nuse \"b.satz\"\n").err().expect("a binding does not lift it");
        assert!(e.msg.contains("\"from-a\" in a.satz") && e.msg.contains("\"from-b\" in b.satz"), "{}", e.msg);

        let fe = compile("estate t\n\nuse \"a.satz\"\nuse \"same.satz\"\n").expect("the same default is a shared param");
        assert_eq!(fe.tfvars.get("par01"), Some(&serde_yaml::Value::String("from-a".into())));

        let fe = compile("estate t\n\nuse \"outer.satz\"\n").expect("a pack binds the param of the pack it uses");
        assert_eq!(fe.tfvars.get("par01"), Some(&serde_yaml::Value::String("from-outer".into())));

        compile("estate t\n\nuse \"asked.satz\"\nuse \"same.satz\"\n").expect("one question, one shared default");
        let e = compile("estate t\n\nuse \"asked.satz\"\nuse \"asked_else.satz\"\n").err().expect("two questions for one param");
        assert!(e.msg.contains("question par01") && e.msg.contains("asked.satz (line") && e.msg.contains("asked_else.satz (line"), "{}", e.msg);
    }

    /// `none` declares a param and proposes no value: it agrees with one default in another
    /// file, which is the value; two real defaults still disagree; a param every file
    /// declares `none` and something reads is refused with its declarations and the read —
    /// unless a question asks it, when the read is of the empty value.
    #[test]
    fn none_proposes_no_value_and_a_read_of_no_value_is_refused() {
        let group = |param: &str| format!("google_org_policy_policy {{\n  g {{\n    display_name = \"{{{}}}\"\n  }}\n}}\n", param);
        let load = |p: &str| -> Result<String, String> {
            Ok(match p {
                "reads.satz" => format!("pack reads version \"1.0\"\n\nparams {{\n  region = none\n}}\n\n{}", group("region")),
                "eu.satz" => "pack eu version \"1.0\"\n\nparams {\n  region = \"eu\"\n}\n".into(),
                "empty.satz" => "pack empty version \"1.0\"\n\nparams {\n  region = \"\"\n}\n".into(),
                "also_none.satz" => "pack also_none version \"1.0\"\n\nparams {\n  region = none\n}\n".into(),
                "asked.satz" => format!("pack asked version \"1.0\"\n\nparams {{\n  region = none\n}}\n\nquestion region {{\n  prompt   = \"Which region?\"\n  reversal = edit\n  blast    = none\n}}\n\n{}", group("region")),
                "typed.satz" => "pack typed version \"1.0\"\n\nparams {\n  size = none\n  on   = none\n}\n\ngoogle_org_policy_policy {\n  g {\n    display_name = \"{size}\"\n    labels = { on = on }\n  }\n}\n".into(),
                other => return Err(format!("no load: {}", other)),
            })
        };
        let compile = |src: &str| compile_estate("t.satz", src, &Table, &load);
        let name = |fe: &FrontEnd| -> String {
            let g = fe.fragments.iter().flat_map(|f| f.entities.values()).find(|e| e.addr.tf_type == "google_org_policy_policy").expect("the policy");
            match &g.body {
                crate::algebra::Body::Attrs(v) => v.get("display_name").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
                other => panic!("{:?}", other),
            }
        };

        // `none` and one default, in either order: the default is the value
        let fe = compile("estate t\n\nuse \"reads.satz\"\nuse \"eu.satz\"\n").expect("none and one default agree");
        assert_eq!(name(&fe), "eu", "a file walked before the default's reads it with the default");
        assert_eq!(fe.tfvars.get("region"), Some(&serde_yaml::Value::String("eu".into())));
        let fe = compile("estate t\n\nuse \"eu.satz\"\nuse \"reads.satz\"\n").expect("one default and none agree");
        assert_eq!(name(&fe), "eu");
        // the estate's binding wins; an estate's `none` binds nothing
        let fe = compile("estate t\n\nparams {\n  region = \"us\"\n}\n\nuse \"reads.satz\"\nuse \"eu.satz\"\n").unwrap();
        assert_eq!(name(&fe), "us");
        let fe = compile("estate t\n\nparams {\n  region = none\n}\n\nuse \"reads.satz\"\nuse \"eu.satz\"\n").unwrap();
        assert_eq!(name(&fe), "eu");

        // `""` is a value: against another default it disagrees
        let e = compile("estate t\n\nuse \"empty.satz\"\nuse \"eu.satz\"\n").err().expect("\"\" and \"eu\" disagree");
        assert!(e.msg.contains("\"\" in empty.satz (line") && e.msg.contains("\"eu\" in eu.satz (line"), "{}", e.msg);
        let fe = compile("estate t\n\nuse \"reads.satz\"\nuse \"empty.satz\"\n").expect("none and \"\" agree");
        assert_eq!(fe.tfvars.get("region"), Some(&serde_yaml::Value::String(String::new())));

        // `none` and `none`, nothing bound, read: refused, naming every declaration and the read
        let e = compile("estate t\n\nuse \"reads.satz\"\nuse \"also_none.satz\"\n").err().expect("a read of no value");
        assert_eq!((e.file.as_str(), e.line), ("reads.satz", 9), "{:?}", e);
        for part in ["param `region` has no value", "reads.satz (line 4)", "also_none.satz (line 4)", "declare it `none`", "the estate binds none"] {
            assert!(e.msg.contains(part), "{}: {}", part, e.msg);
        }
        // declared and read by nothing: no variable
        let fe = compile("estate t\n\nuse \"also_none.satz\"\n").expect("unread, nothing to refuse");
        assert!(!fe.tfvars.contains_key("region") && !fe.env.contains_key("region"), "{:?}", fe.tfvars);
        // bound by the estate: the value
        compile("estate t\n\nparams {\n  region = \"eu\"\n}\n\nuse \"reads.satz\"\nuse \"also_none.satz\"\n").expect("bound");

        // a question asks it: blocking, read as the empty value, and still no variable
        let fe = compile("estate t\n\nuse \"asked.satz\"\n").expect("a question that asks it lets the transpile run");
        assert_eq!(name(&fe), "");
        assert!(!fe.tfvars.contains_key("region"), "{:?}", fe.tfvars);
        let (asked, _, env) = estate_questions("t.satz", "estate t\n\nuse \"asked.satz\"\n", &load).unwrap();
        assert_eq!(asked.len(), 1);
        assert!(!env.contains_key("region"), "the questions see no value: {:?}", env);

        // a number and a bool declared `none`: one value each, from the estate
        let e = compile("estate t\n\nuse \"typed.satz\"\n").err().expect("no value for size");
        assert!(e.msg.contains("param `size` has no value"), "{}", e.msg);
        let fe = compile("estate t\n\nparams {\n  size = 3\n  on   = true\n}\n\nuse \"typed.satz\"\n").expect("bound");
        assert_eq!(name(&fe), "3");
        assert_eq!(fe.tfvars.get("on"), Some(&serde_yaml::Value::Bool(true)));
        let e = compile("estate t\n\nparams {\n  size = 3\n}\n\nuse \"typed.satz\"\n").err().expect("no value for on");
        assert!(e.msg.contains("param `on` has no value"), "{}", e.msg);
    }

    /// A pack's interface is common without the word; an estate's only with `common`; a
    /// common interface uses only common ones.
    #[test]
    fn a_pack_s_interface_is_common_and_an_estate_s_only_when_marked() {
        let load = |p: &str| -> Result<String, String> {
            match p {
                "p.satz" => Ok("pack p version \"1.0\"\ninterface \"net\" {\n  export \"vpc\" = \"v\"\n}\n".into()),
                other => Err(format!("no load: {}", other)),
            }
        };
        let fe = compile_estate(
            "t.satz",
            "estate t\nuse \"p.satz\"\ninterface \"dns\" common {\n  export \"zone\" = \"z\"\n}\ninterface \"pay\" {\n  use interface \"net\"\n}\n",
            &Table,
            &load,
        )
        .unwrap();
        let common: Vec<(&str, bool)> = fe.interfaces.iter().map(|i| (i.name.as_str(), i.common)).collect();
        assert_eq!(common, [("dns", true), ("net", true), ("pay", false)]);
        let e = compile_estate(
            "t.satz",
            "estate t\ninterface \"dns\" common {\n  use interface \"pay\"\n}\ninterface \"pay\" {\n  export \"a\" = \"1\"\n}\n",
            &Table,
            &load,
        )
        .err()
        .expect("refused");
        assert!(e.msg.contains("is common and uses `pay`"), "{}", e.msg);
    }

    /// `each` around `interface` writes one per entry — a pack's too, each one project's
    /// own — its name and its values from the entry, an entry's text inside `${{…}}` with
    /// `-` as `_`; a contributed entry is an interface too.
    #[test]
    fn each_writes_one_interface_per_entry_and_each_is_a_project_s() {
        let pack = "pack p version \"1.0\"\nparams {\n  teams = []\n}\neach teams by name {\n  interface \"{each.name}\" {\n    use interface \"net\"\n    export \"project\" = \"${{google_project.{each.name}.project_id}}\" description \"d\"\n    export \"owner\"   = each.owner\n  }\n}\ninterface \"net\" {\n  export \"vpc\" = \"v\"\n}\n";
        let asks = "pack asks version \"1.0\"\nparams {\n  contributes_teams = [{ name = \"ops\" owner = \"o\" }]\n}\n";
        let load = |p: &str| -> Result<String, String> {
            match p {
                "p.satz" => Ok(pack.into()),
                "asks.satz" => Ok(asks.into()),
                other => Err(format!("no load: {}", other)),
            }
        };
        let estate = "estate t\nparams {\n  teams = [{ name = \"data-lake\" owner = \"a\" }]\n}\nuse \"p.satz\"\nuse \"asks.satz\"\n";
        let fe = compile_estate("t.satz", estate, &Table, &load).unwrap();
        let common: Vec<(&str, bool)> = fe.interfaces.iter().map(|i| (i.name.as_str(), i.common)).collect();
        assert_eq!(common, [("data-lake", false), ("net", true), ("ops", false)]);
        assert_eq!(fe.interfaces.iter().find(|i| i.name == "ops").unwrap().uses, ["net"]);
        let value = |i: &str, n: &str| fe.exports.iter().find(|x| x.interface.as_deref() == Some(i) && x.name == n).map(|x| x.value.clone()).unwrap();
        assert_eq!(value("data-lake", "project"), serde_yaml::Value::String("${google_project.data_lake.project_id}".into()));
        assert_eq!(value("ops", "owner"), serde_yaml::Value::String("o".into()));
        // the entry's name is judged as a written name is
        let e = compile_estate("t.satz", &estate.replace("data-lake", "Data"), &Table, &load).err().expect("refused");
        assert!(e.msg.contains("entry `Data`") && e.msg.contains("interface name"), "{}", e.msg);
        let e = compile_estate("t.satz", &estate.replace("\"data-lake\" owner = \"a\"", "\"core\" owner = \"a\""), &Table, &load).err().expect("refused");
        assert!(e.msg.contains("not `core`"), "{}", e.msg);
        let e = compile_estate("t.satz", &estate.replace("owner = \"a\"", "owner = { x = 1 }"), &Table, &load).err().expect("refused");
        assert!(e.msg.contains("is an object"), "{}", e.msg);
        let e = compile_estate("t.satz", &estate.replace("owner = \"a\"", "other = 1"), &Table, &load).err().expect("refused");
        assert!(e.msg.contains("no field `owner`"), "{}", e.msg);
    }

    /// `each` inside a grant map writes one map per entry: the member keys read the entry, a
    /// list param stands for the roles, and the grants take their addresses from the members.
    #[test]
    fn each_inside_a_grant_map_writes_one_map_per_entry() {
        let src = "estate t\nparams {\n  teams = [{ name = \"a\" group = \"a@example.com\" }, { name = \"b\" group = \"b@example.com\" }]\n  roles = [\"roles/browser\"]\n}\ngoogle_organization_iam_member {\n  each teams by name {\n    \"serviceAccount:svc-{each.name}@x.iam.gserviceaccount.com\" = roles\n    \"group:{each.group}\" = [\n      \"roles/viewer\",\n    ]\n  }\n}\n";
        let fe = compile_estate("t.satz", src, &Table, &|p| Err(format!("no load: {}", p))).unwrap();
        let folded = fold_fragments(&Table, &fe.fragments);
        let mut grants: Vec<(String, Vec<String>)> = folded
            .slots
            .iter()
            .filter_map(|(a, s)| match s {
                crate::algebra::Slot::Ok(e) if a.tf_type == "google_organization_iam_member" => match &e.body {
                    Body::Grant(edges) => Some((a.label.clone(), edges.iter().map(|x| format!("{} {}", x.member, x.role)).collect())),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        grants.sort();
        assert_eq!(
            grants,
            [
                ("group:a@example.com".to_string(), vec!["group:a@example.com roles/viewer".to_string()]),
                ("group:b@example.com".to_string(), vec!["group:b@example.com roles/viewer".to_string()]),
                ("serviceAccount:svc-a@x.iam.gserviceaccount.com".to_string(), vec!["serviceAccount:svc-a@x.iam.gserviceaccount.com roles/browser".to_string()]),
                ("serviceAccount:svc-b@x.iam.gserviceaccount.com".to_string(), vec!["serviceAccount:svc-b@x.iam.gserviceaccount.com roles/browser".to_string()]),
            ]
        );
        // a body of `role` and `member` is a labelled grant resource, as before
        let src = "estate t\nparams {\n  teams = [{ name = \"a\" }]\n}\ngoogle_organization_iam_member {\n  each teams by name {\n    org_id = \"123456789012\"\n    role   = \"roles/browser\"\n    member = \"serviceAccount:svc-{each.name}@x.iam.gserviceaccount.com\"\n  }\n}\n";
        let fe = compile_estate("t.satz", src, &Table, &|p| Err(format!("no load: {}", p))).unwrap();
        let folded = fold_fragments(&Table, &fe.fragments);
        assert!(folded.slots.contains_key(&Address { tf_type: "google_organization_iam_member".into(), label: "a".into() }), "{:?}", folded.slots.keys().collect::<Vec<_>>());
    }

    const IFACE: &str = "interface \"pay\"\n\ncentral {\n  estate        = \"central\"\n  organizations = [\"organizations/123456789012\"]\n}\n\noutput \"org_id\" {\n  value = \"123456789012\"\n}\n\noutput \"folder\" {\n  value   = \"${{data.google_active_folder.pay.name}}\"\n  attach  = [\"google_folder_iam_member\"]\n  targets = [\"google_folder.pay\"]\n}\n\noutput \"regions\" {\n  value = [\"europe-west3\", \"europe-west4\"]\n}\n\nlookup \"data.google_active_folder.pay\" {\n  reads      = \"google_folder.pay\"\n  permission = \"resourcemanager.folders.list on the parent\"\n  arguments {\n    display_name = \"Pay\"\n    parent       = \"${{data.google_active_folder.infra.name}}\"\n  }\n}\n\nlookup \"data.google_active_folder.infra\" {\n  reads      = \"google_folder.infra\"\n  permission = \"resourcemanager.folders.list on the parent\"\n  arguments {\n    display_name = \"Infrastructure\"\n    parent       = \"organizations/123456789012\"\n  }\n}\n";

    fn project_load(p: &str) -> Result<String, String> {
        match p {
            "i/pay.satz" => Ok(IFACE.to_string()),
            "i/other.satz" => Ok(IFACE.replace("\"123456789012\"\n}\n\noutput \"folder\"", "\"999\"\n}\n\noutput \"folder\"").replace("interface \"pay\"", "interface \"other\"")),
            "i/same.satz" => Ok(IFACE.replace("interface \"pay\"", "interface \"same\"")),
            other => Err(format!("no load: {}", other)),
        }
    }

    /// `${interface.x}`: a static value becomes its literal (a list stays a list), a lookup
    /// becomes its data address, and the lookups it needs come back once each, in the
    /// order they read one another.
    #[test]
    fn an_interface_reference_resolves_to_a_literal_or_a_data_address() {
        let fe = compile_estate(
            "p.satz",
            "estate p\nuse \"i/pay.satz\"\nuse \"i/same.satz\"\ngoogle_org_policy_policy {\n  a {\n    name    = \"x-{{${{interface.org_id}}}}\"\n    folder  = \"${{interface.folder}}\"\n    regions = \"${{interface.regions}}\"\n  }\n}\n",
            &Table,
            &project_load,
        )
        .unwrap();
        assert_eq!(fe.interface_files.len(), 2, "two files that agree are both used");
        let mut folded = fold_fragments(&Table, &fe.fragments);
        let read = resolve_interface_references(&mut folded, &fe.interface_files).unwrap();
        assert_eq!(read, ["folder", "org_id", "regions"], "the exports read, sorted");
        let locals = interface_locals(&read, &fe.interface_files).unwrap();
        let addrs: Vec<&str> = locals.lookups.iter().map(|l| l.address.as_str()).collect();
        assert_eq!(addrs, ["data.google_active_folder.infra", "data.google_active_folder.pay"], "each once, what is read first");
        let crate::algebra::Slot::Ok(e) = folded.slots.values().next().unwrap() else { panic!() };
        let Body::Attrs(v) = &e.body else { panic!() };
        assert_eq!(v["name"], serde_yaml::Value::String("x-{123456789012}".into()));
        assert_eq!(v["folder"], serde_yaml::Value::String("${data.google_active_folder.pay.name}".into()));
        assert_eq!(v["regions"], serde_yaml::Value::Sequence(vec!["europe-west3".into(), "europe-west4".into()]));
    }

    /// `${interface.x}` in the `providers` and `terraform` blocks: a static value becomes its
    /// literal, and a value the organization's estate looks up is refused at the block's line.
    #[test]
    fn an_interface_reference_in_a_config_block_is_its_literal_and_a_lookup_is_refused() {
        let run = |value: &str| {
            let src = format!(
                "estate p\nuse \"i/pay.satz\"\n\nproviders {{\n  google {{\n    alias  = \"google\"\n    region = \"{}\"\n  }}\n}}\n",
                value
            );
            let mut fe = compile_estate("p.satz", &src, &Table, &project_load).unwrap();
            assert_eq!(fe.config_sites["providers"], ("p.satz".to_string(), 4));
            resolve_interface_in_config(&mut fe.config, &fe.config_sites, &fe.interface_files, &BTreeMap::new()).map(|_| fe.config).map_err(|mut e| e.remove(0))
        };
        let config = run("${{interface.regions}}").unwrap();
        assert_eq!(config["providers"]["google"]["region"], serde_yaml::Value::Sequence(vec!["europe-west3".into(), "europe-west4".into()]));
        let config = run("org-${{interface.org_id}}").unwrap();
        assert_eq!(config["providers"]["google"]["region"], serde_yaml::Value::String("org-123456789012".into()));
        // the rendering reads the static local: a provider cannot read a local that holds a lookup it runs
        let src = "estate p\nuse \"i/pay.satz\"\n\nproviders {\n  google {\n    alias  = \"google\"\n    region = \"org-${{interface.org_id}}\"\n  }\n}\n";
        let mut fe = compile_estate("p.satz", src, &Table, &project_load).unwrap();
        let r = resolve_interface_in_config(&mut fe.config, &fe.config_sites, &fe.interface_files, &BTreeMap::new()).unwrap();
        assert_eq!(r.read, ["org_id"]);
        assert_eq!(r.providers.unwrap()["google"]["region"], serde_yaml::Value::String("org-${local.interface_static.org_id}".into()));
        let e = run("${{interface.folder}}").unwrap_err();
        assert_eq!((e.file.as_str(), e.line), ("p.satz", 4));
        assert!(e.msg.starts_with("providers: `interface.folder` is a value the organization's estate looks up"), "{}", e.msg);
        let e = run("${{interface.nope}}").unwrap_err();
        assert!(e.msg.contains("no used interface folder has a value `nope`"), "{}", e.msg);
    }

    /// Beside the judged body, an entity that read a value carries its rendering: the same
    /// body with `local.interface.<export>` — an `!expr` where the whole value was read, a
    /// template where text held it — and none where nothing was read. A grant's member
    /// keeps its rendering on the edge, the member itself the literal the label hashes. A
    /// reference in a resource's label is refused.
    #[test]
    fn an_entity_that_read_a_value_carries_its_rendering_beside_the_judged_body() {
        let fe = compile_estate(
            "p.satz",
            "estate p\nuse \"i/pay.satz\"\ngoogle_org_policy_policy {\n  a {\n    name    = \"x-${{interface.org_id}}\"\n    folder  = \"${{interface.folder}}\"\n    regions = \"${{interface.regions}}\"\n  }\n  b {\n    name = \"plain\"\n  }\n}\ngoogle_organization_iam_member {\n  \"group:ops@${{interface.org_id}}\" = [\n    \"roles/viewer\",\n  ]\n}\n",
            &Table,
            &project_load,
        )
        .unwrap();
        let mut folded = fold_fragments(&Table, &fe.fragments);
        resolve_interface_references(&mut folded, &fe.interface_files).unwrap();
        let entity = |label: &str| match &folded.slots[&Address { tf_type: "google_org_policy_policy".into(), label: label.into() }] {
            crate::algebra::Slot::Ok(e) => e.clone(),
            _ => panic!("ok"),
        };
        let a = entity("a");
        let twin = a.rendering.expect("a read three values").attrs.expect("an attribute body");
        let expr = |name: &str| serde_yaml::Value::Tagged(Box::new(serde_yaml::value::TaggedValue { tag: serde_yaml::value::Tag::new("expr"), value: serde_yaml::Value::String(format!("local.interface.{}", name)) }));
        assert_eq!(twin["name"], serde_yaml::Value::String("x-${local.interface.org_id}".into()), "text keeps its shape");
        assert_eq!(twin["folder"], expr("folder"), "a whole value is the expression, a lookup too");
        assert_eq!(twin["regions"], expr("regions"), "a list is the expression, not the list");
        let Body::Attrs(judged) = &a.body else { panic!() };
        assert_eq!(judged["folder"], serde_yaml::Value::String("${data.google_active_folder.pay.name}".into()), "the body is judged as before");
        assert!(entity("b").rendering.is_none(), "an entity that read nothing is written as it is");
        let grant = folded.slots.values().find_map(|s| match s {
            crate::algebra::Slot::Ok(e) if e.addr.tf_type == "google_organization_iam_member" => Some(e.clone()),
            _ => None,
        }).unwrap();
        let Body::Grant(edges) = &grant.body else { panic!() };
        let edge = edges.iter().next().unwrap();
        assert_eq!((edge.member.as_str(), edge.rendered_member.as_str()), ("group:ops@123456789012", "group:ops@${local.interface.org_id}"));
        assert_eq!(edge.rendered_role, "", "a role that read nothing has no rendering");
        let e = compile_estate("p.satz", "estate p\nuse \"i/pay.satz\"\ngoogle_org_policy_policy {\n  \"p-${{interface.org_id}}\" {\n    name = \"x\"\n  }\n}\n", &Table, &project_load)
            .map_err(|e| e.msg)
            .and_then(|fe| {
                let mut folded = fold_fragments(&Table, &fe.fragments);
                resolve_interface_references(&mut folded, &fe.interface_files).map(|_| ()).map_err(|e| e[0].msg.clone())
            })
            .unwrap_err();
        assert!(e.contains("in a label — a label is a Terraform resource name"), "{}", e);
    }

    /// An input is a param for everything that judges — the using document's binding wins,
    /// a `--input` binding wins over it — and the rendering twin writes it as `var.<name>`:
    /// bare where the input is the whole value, inside a template where text holds it. A
    /// `providers` block that reads one gets its rendering; a `terraform` block is refused.
    #[test]
    fn an_input_is_judged_as_its_value_and_written_as_its_variable() {
        let pack = "pack t version \"1.0\"\ninputs {\n  // the stage\n  stage = \"dev\"\n  size  = 3\n}\ngoogle_org_policy_policy {\n  a {\n    name   = \"x-{stage}\"\n    folder = \"${{google_folder.f.name}}\"\n    count  = size\n  }\n}\n";
        let load = |p: &str| -> Result<String, String> { if p == "t.satz" { Ok(pack.into()) } else { Err(format!("no load: {}", p)) } };
        let thin = "estate e\nparams {\n  stage = \"prod\"\n}\nuse \"t.satz\"\n\nproviders {\n  google {\n    alias  = \"google\"\n    region = \"{stage}-region\"\n  }\n}\n";
        let fe = compile_estate("e.satz", thin, &Table, &load).unwrap();
        let input = |n: &str| fe.inputs.iter().find(|i| i.name == n).unwrap().clone();
        assert_eq!(input("stage").value, serde_yaml::Value::String("prod".into()), "the using document's binding wins");
        assert_eq!(input("stage").description.as_deref(), Some("the stage"));
        assert_eq!(input("size").value, serde_yaml::Value::Number(3.into()));
        let folded = fold_fragments(&Table, &fe.fragments);
        let crate::algebra::Slot::Ok(e) = &folded.slots[&Address { tf_type: "google_org_policy_policy".into(), label: "a".into() }] else { panic!() };
        let Body::Attrs(judged) = &e.body else { panic!() };
        assert_eq!(judged["name"], serde_yaml::Value::String("x-prod".into()), "judged as the bound value");
        let twin = e.rendering.clone().unwrap().attrs.unwrap();
        assert_eq!(twin["name"], serde_yaml::Value::String("x-${var.stage}".into()));
        assert_eq!(twin["count"], expr_value("var.size"), "a whole value is the variable, bare");
        assert_eq!(twin["folder"], judged["folder"], "a value that reads no input is as judged");
        assert_eq!(fe.config_rendering["providers"]["google"]["region"], serde_yaml::Value::String("${var.stage}-region".into()));
        // a binding from outside wins over the file's, read by the input's kind
        let bind = |pairs: &[(&str, &str)]| -> Vec<(String, String)> { pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let fe = compile_estate_bound("e.satz", thin, &[], &bind(&[("stage", "test"), ("size", "9")]), &Table, &load).unwrap();
        assert_eq!(fe.inputs.iter().find(|i| i.name == "stage").unwrap().value, serde_yaml::Value::String("test".into()));
        assert_eq!(fe.inputs.iter().find(|i| i.name == "size").unwrap().value, serde_yaml::Value::Number(9.into()));
        let e = compile_estate_bound("e.satz", thin, &[], &bind(&[("size", "big")]), &Table, &load).map(|_| ()).unwrap_err();
        assert!(e.msg.contains("`size` is a number, and `big` is none"), "{}", e.msg);
        let e = compile_estate_bound("e.satz", thin, &[], &bind(&[("nope", "1")]), &Table, &load).map(|_| ()).unwrap_err();
        assert!(e.msg.contains("no file of the estate declares `nope`") && e.msg.contains("`size`, `stage`"), "{}", e.msg);
        let e = compile_estate("e.satz", "estate e\ninputs {\n  b = \"x\"\n}\nterraform {\n  backend {\n    local { path = \"{b}.tfstate\" }\n  }\n}\n", &Table, &load).map(|_| ()).unwrap_err();
        assert!(e.msg.contains("`terraform` reads an input"), "{}", e.msg);
    }

    /// Where an input decides structure it is refused at its line: a key or label, a grant's
    /// member, roles or scope, an `each` list, a `when` gate, an export, a question, a
    /// list, an action's args, a suppression, one of satz's own keys, and a param
    /// that reads one.
    #[test]
    fn an_input_that_decides_structure_is_refused() {
        let refused = |body: &str, expect: &str| {
            let src = format!("estate e\ninputs {{\n  x = \"v\"\n  xs = [\"a\"]\n}}\nparams {{\n  gate = true\n}}\n{}", body);
            let e = compile_estate("e.satz", &src, &Table, &|p| Err(format!("no load: {}", p))).map(|_| ()).unwrap_err();
            assert!(e.msg.contains(expect), "{}\n--- expected: {}", e.msg, expect);
        };
        refused("google_org_policy_policy {\n  \"p-{x}\" {\n    name = \"n\"\n  }\n}\n", "input `x` is read in a key");
        refused("google_org_policy_policy {\n  a {\n    name = \"n\"\n    labels = { \"{x}\" = \"1\" }\n  }\n}\n", "read in the key");
        refused("google_organization_iam_member {\n  \"group:{x}@example.com\" = [\n    \"roles/viewer\",\n  ]\n}\n", "input `x` is read in a key");
        refused("google_organization_iam_member {\n  \"group:a@example.com\" = xs\n}\n", "its roles read an input");
        refused("google_org_policy_policy {\n  each xs by name {\n    name = \"n\"\n  }\n}\n", "`xs` is an input — an `each` decides labels");
        refused("use \"p.satz\" when x\n", "`x` is an input — a gate decides");
        refused("export \"a\" = x\n", "export \"a\" reads the input `x`");
        refused("question x {\n  prompt   = \"?\"\n  reversal = edit\n  blast    = none\n}\n", "question x: `x` is an input");
        refused("entries xs {\n  key    = \"name\"\n  fields = [\"name\"]\n}\n", "entries xs: `xs` is an input");
        refused("action \"a\" {\n  reason = \"r\"\n  run    = \"a.sh\"\n  args   = [\"{x}\"]\n}\n", "action \"a\" reads the input `x`");
        refused("suppress google_org_policy_policy \"{x}\"\n", "suppress google_org_policy_policy: reads the input `x`");
        refused("google_org_policy_policy {\n  a {\n    name        = \"n\"\n    \"import-id\" = x\n  }\n}\n", "`import-id` reads an input");
        refused("params {\n  y = \"{x}\"\n}\n", "param `y` reads the input `x`");
    }

    /// An export no used file carries, a malformed reference, a list inside a longer text,
    /// a reference with no interface file, and two files that disagree are refused.
    #[test]
    fn an_unknown_export_and_a_clash_between_interface_files_are_refused() {
        let run = |body: &str, uses: &str| -> Result<(), String> {
            let src = format!("estate p\n{}google_org_policy_policy {{\n  a {{\n    name = \"{}\"\n  }}\n}}\n", uses, body);
            let fe = compile_estate("p.satz", &src, &Table, &project_load).map_err(|e| e.msg)?;
            let mut folded = fold_fragments(&Table, &fe.fragments);
            resolve_interface_references(&mut folded, &fe.interface_files).map(|_| ()).map_err(|e| e[0].msg.clone())
        };
        let with = "use \"i/pay.satz\"\n";
        let e = run("${{interface.nope}}", with).unwrap_err();
        assert!(e.contains("no used interface folder has a value `nope`") && e.contains("`folder`"), "{}", e);
        let e = run("${{interface.org_id[0]}}", with).unwrap_err();
        assert!(e.contains("is no value of an interface"), "{}", e);
        // by the folder's name: a folder the estate does not use, a value the folder lacks
        let e = run("${{interface.org_id.x}}", with).unwrap_err();
        assert!(e.contains("no used interface folder is named `org_id`") && e.contains("`pay`"), "{}", e);
        let e = run("${{interface.pay.nope}}", with).unwrap_err();
        assert!(e.contains("the interface folder `pay` has no value `nope`") && e.contains("`org_id`"), "{}", e);
        run("${{interface.pay.org_id}}", with).expect("read by the folder's name");
        let e = run("r-${{interface.regions}}", with).unwrap_err();
        assert!(e.contains("is a list or a map"), "{}", e);
        let e = run("${{interface.org_id}}", "").unwrap_err();
        assert!(e.contains("this estate uses none"), "{}", e);
        // two folders that carry one name differently: the bare name is refused naming both
        // reads, each read by its folder's name is what that folder says
        let both = "use \"i/pay.satz\"\nuse \"i/other.satz\"\n";
        let e = run("${{interface.org_id}}", both).unwrap_err();
        assert!(e.contains("they differ") && e.contains("`${{interface.pay.org_id}}` or `${{interface.other.org_id}}`"), "{}", e);
        run("${{interface.other.org_id}}", both).expect("the other folder's value");
        run("${{interface.folder}}", both).expect("a value both folders agree on keeps its bare name");
        // an interface file is used at the top level, and is no estate
        let e = compile_estate("p.satz", "estate p\ngoogle_org_policy_policy {\n  use \"i/pay.satz\"\n}\n", &Table, &project_load).err().expect("refused");
        assert!(e.msg.contains("is used at the top level"), "{}", e.msg);
        let e = compile_estate("i/pay.satz", IFACE, &Table, &project_load).err().expect("refused");
        assert!(e.msg.contains("it is no estate of its own"), "{}", e.msg);
    }

    /// One interface name in two files is one interface: the exports merge, a different
    /// value for one name is refused naming both files, and a team export may not take a
    /// core export's name.
    #[test]
    fn an_interface_merges_across_files_and_may_not_shadow_a_core_export() {
        let load = |p: &str| -> Result<String, String> {
            match p {
                "a.satz" => Ok("pack a version \"1.0\"\n\ninterface \"team-a\" {\n  export \"bucket\" = \"b\"\n}\n".into()),
                "clash.satz" => Ok("pack clash version \"1.0\"\n\ninterface \"team-a\" {\n  export \"folder\" = \"other\"\n}\n".into()),
                "shadow.satz" => Ok("pack shadow version \"1.0\"\n\ninterface \"team-b\" {\n  export \"domain\" = \"x\"\n}\n".into()),
                other => Err(format!("no load: {}", other)),
            }
        };
        let estate = "estate t\n\nexport \"domain\" = \"example.com\"\n\ninterface \"team-a\" {\n  export \"folder\" = \"f\"\n}\n\nuse \"a.satz\"\n";
        let fe = compile_estate("t.satz", estate, &Table, &load).unwrap();
        let team: Vec<&str> = fe.exports.iter().filter(|e| e.interface.as_deref() == Some("team-a")).map(|e| e.name.as_str()).collect();
        assert_eq!(team, ["folder", "bucket"]);
        assert_eq!(fe.exports.iter().filter(|e| e.interface.is_none()).count(), 1);

        let e = compile_estate("t.satz", &format!("{}use \"clash.satz\"\n", estate), &Table, &load).err().expect("refused");
        assert!(e.msg.contains("interface \"team-a\": export \"folder\": two different values") && e.msg.contains("clash.satz:"), "{}", e.msg);

        let e = compile_estate("t.satz", &format!("{}use \"shadow.satz\"\n", estate), &Table, &load).err().expect("refused");
        assert!(e.msg.contains("name of a core export (t.satz:3)"), "{}", e.msg);
        assert_eq!(e.file, "shadow.satz");
    }

    /// `use interface` brings another interface's exports into a team's module: it reaches
    /// through a chain, a gated line brings nothing while its param is false, and an
    /// unknown name, a cycle, an unknown `when` and two exports of one name are refused.
    #[test]
    fn an_interface_uses_another_through_a_chain_and_a_gate() {
        let load = |p: &str| -> Result<String, String> {
            match p {
                "net.satz" => Ok("pack net version \"1.0\"\n\ninterface \"network\" {\n  use interface \"base\"\n  export \"vpc\" = \"v\"\n}\n\ninterface \"base\" {\n  export \"region\" = \"r\"\n}\n".into()),
                other => Err(format!("no load: {}", other)),
            }
        };
        let estate = |body: &str| format!("estate t\n\nparams {{\n  want_dns = false\n}}\n\nuse \"net.satz\"\n\ninterface \"dns\" {{\n  export \"zone\" = \"z\"\n}}\n\ninterface \"team-a\" {{\n{}}}\n", body);
        let fe = compile_estate("t.satz", &estate("  use interface \"network\"\n  use interface [\"dns\"] when want_dns\n  export \"own\" = 1\n"), &Table, &load).unwrap();
        let team = fe.interfaces.iter().find(|i| i.name == "team-a").unwrap();
        assert_eq!(team.uses, ["network", "base"], "the chain reaches `base`, and the gate keeps `dns` out");
        assert_eq!((team.file.as_str(), team.line), ("t.satz", 13));
        let names: Vec<&str> = fe.interfaces.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["base", "dns", "network", "team-a"]);

        let on = estate("  use interface \"network\"\n  use interface [\"dns\"] when want_dns\n").replace("want_dns = false", "want_dns = true");
        let fe = compile_estate("t.satz", &on, &Table, &load).unwrap();
        assert_eq!(fe.interfaces.iter().find(|i| i.name == "team-a").unwrap().uses, ["network", "base", "dns"]);

        let e = compile_estate("t.satz", &estate("  use interface \"nope\"\n"), &Table, &load).err().expect("an unknown interface");
        assert!(e.msg.contains("no file this estate uses declares `interface \"nope\"`") && e.msg.contains("base, dns, network"), "{}", e.msg);
        assert_eq!((e.file.as_str(), e.line), ("t.satz", 14));
        let e = compile_estate("t.satz", &estate("  use interface \"dns\" when want_nothing\n"), &Table, &load).err().expect("an unknown gate");
        assert!(e.msg.contains("unknown param `want_nothing`"), "{}", e.msg);
        let e = compile_estate("t.satz", &estate("  export \"vpc\" = \"mine\"\n  use interface \"network\"\n"), &Table, &load).err().expect("a clash");
        assert!(e.msg.contains("export \"vpc\" reaches its module from two interfaces") && e.msg.contains("t.satz:") && e.msg.contains("net.satz:"), "{}", e.msg);
        let cyclic = "estate t\n\ninterface \"a\" {\n  use interface \"b\"\n}\n\ninterface \"b\" {\n  use interface \"a\"\n}\n";
        let e = compile_estate("t.satz", cyclic, &Table, &load).err().expect("a cycle");
        assert!(e.msg.contains("a cycle — a → b → a"), "{}", e.msg);
        assert_eq!(e.line, 8);
    }

    #[test]
    fn a_core_export_and_an_interface_export_of_different_names_live_side_by_side() {
        let fe = compile_estate("t.satz", "estate t\n\nexport \"a\" = \"1\"\ninterface \"x\" {\n  export \"b\" = \"2\"\n}\ninterface \"y\" {\n  export \"b\" = \"3\"\n}\n", &Table, &|_| Err("none".into())).unwrap();
        assert_eq!(fe.exports.len(), 3, "the same name in two interfaces is two outputs");
    }

    struct Table;
    impl TypeResolver for Table {
        // No schema behind this table: no verdict on a body's keys.
        fn body_keys(&self, _tf_type: &str, _path: &[&str]) -> Option<BodyKeys> {
            None
        }
        fn resolve(&self, key: &str) -> Option<ResolvedType> {
            match key {
                "google_org_policy_policy" => Some(ResolvedType {
                    tf_type: "google_org_policy_policy".into(),
                    class: MergeClass::Entity,
                    scope: Scope::Node,
                }),
                "google_organization_iam_member" => Some(ResolvedType {
                    tf_type: "google_organization_iam_member".into(),
                    class: MergeClass::Grant,
                    scope: Scope::Org,
                }),
                _ => None,
            }
        }
    }
    impl TypeTable for Table {
        fn merge_class(&self, t: &str) -> MergeClass {
            if t.ends_with("iam_member") { MergeClass::Grant } else { MergeClass::Entity }
        }
        fn scope(&self, _t: &str) -> Scope {
            Scope::Node
        }
    }

    const ESTATE: &str = r#"estate t

params {
  who = "sec@example.com"
}

google_org_policy_policy {
  "keep-me" { name = "keep.me" }
  "drop-me" { name = "drop.me" }
}

google_organization_iam_member {
  "group:{who}" = ["roles/viewer", "roles/browser"]
}

suppress google_org_policy_policy "drop-me"
suppress google_organization_iam_member "group:{who}" role "roles/browser"
"#;

    /// Claims must reach the front end from EVERY `use` site, not just the
    /// top-level one. Estates pull packs in as resource-map content
    /// (`google_org_policy_policy { use "cis.satz" }`) and as folder content — both
    /// arms load and parse the pack, and both must absorb its claims. Missing
    /// this made every CIS control read "unmet" while the witnesses were
    /// written perfectly.
    #[test]
    fn claims_are_absorbed_from_every_use_site() {
        let pack = r#"pack cis version "1.2"

claim "cis-gcp" "4.0" "1.4" implements {
  resources = ["google_org_policy_policy.no_keys"]
}

"no_keys" { name = "iam.disableServiceAccountKeyCreation" }
"#;
        let estate = r#"estate t

google_org_policy_policy {
  use "cis.satz"
}
"#;
        let fe = compile_estate("t.satz", estate, &Table, &|p| {
            if p == "cis.satz" { Ok(pack.to_string()) } else { Err(format!("no load: {}", p)) }
        })
        .unwrap();
        assert_eq!(fe.claims.len(), 1, "pack claims must reach the front end");
        assert_eq!(fe.claims[0].pack, "cis");
        assert_eq!(fe.claims[0].version, "1.2");
        assert_eq!(fe.claims[0].claims[0].control, "1.4");
    }

    /// The other half of the same absorption: an estate keys a bare-list pack
    /// with its own resource map, and the questions that pack declares have to
    /// reach the front end from there — they are what the interview asks and
    /// what satz-studio lists. Pinned beside the claims case because the
    /// nested arm is the one an estate actually uses.
    #[test]
    fn questions_are_absorbed_from_a_nested_use() {
        let pack = r#"pack cis version "1.2"

params { cis_dns_logging = true }

question cis_dns_logging {
  prompt   = "Log DNS queries?"
  reversal = edit
  blast    = low
}

"no_keys" { name = "iam.disableServiceAccountKeyCreation" }
"#;
        let estate = r#"estate t

google_org_policy_policy {
  use "cis.satz"
}
"#;
        let fe = compile_estate("t.satz", estate, &Table, &|p| {
            if p == "cis.satz" { Ok(pack.to_string()) } else { Err(format!("no load: {}", p)) }
        })
        .unwrap();
        assert_eq!(fe.questions.len(), 1, "a nested `use` must absorb the pack's questions");
        assert_eq!(fe.questions[0].pack, "cis");
        assert_eq!(fe.questions[0].questions[0].subject, "cis_dns_logging");
    }

    /// A moved pack is refused wherever it is `use`d, and whether or not its gate
    /// holds. A line gated off still names a path whose local copy nothing will
    /// update again, so letting it pass would leave the hand edit in two rounds:
    /// one for the lines that are on, another whenever somebody answers yes.
    #[test]
    fn a_moved_pack_is_refused_at_every_use_site() {
        let load = |p: &str| Err(format!("no load: {}", p));
        let forms = [
            ("top level", "estate t\n\nuse \"presets/cis-extensions/cmek.satz\"\n"),
            (
                "inside the map",
                "estate t\n\ngoogle_org_policy_policy {\n  use \"presets/cis-extensions/cmek.satz\"\n}\n",
            ),
            (
                "inside a folder",
                "estate t\n\ngoogle_folder {\n  use \"presets/cis-extensions/cmek.satz\"\n}\n",
            ),
            (
                "gated off",
                "estate t\n\nparams { cis_cmek_required = false }\n\nuse \"presets/cis-extensions/cmek.satz\" when cis_cmek_required\n",
            ),
        ];
        for (form, estate) in forms {
            let Err(err) = compile_estate("t.satz", estate, &Table, &load) else {
                panic!("{}: a moved pack must be refused", form);
            };
            assert!(
                err.msg.contains("moved to \"presets/cis/cmek.satz\""),
                "{}: the refusal must name where the pack lives now — got {}",
                form,
                err.msg
            );
            assert!(
                err.msg.contains("Change the path inside the quotes") && err.msg.contains("## Breaking changes"),
                "{}: the refusal must say what to edit and where the steps are — got {}",
                form,
                err.msg
            );
            assert!(!err.msg.contains("merge-presets"), "{}: no command migrates a moved pack — got {}", form, err.msg);
        }
    }

    /// The directory entry covers what sits BESIDE a moved pack: a `.local` fork
    /// and the adoption delta move with it, and an estate pointing at the old
    /// fork is refused by the same rule rather than transpiling a copy that is now
    /// orphaned.
    #[test]
    fn a_moved_fork_path_is_refused_too() {
        let estate = "estate t\n\nuse \"presets/cis-extensions/cmek.local.satz\"\n";
        let Err(err) = compile_estate("t.satz", estate, &Table, &|p| Err(format!("no load: {}", p)))
        else {
            panic!("a fork under a moved directory must be refused");
        };
        assert!(err.msg.contains("presets/cis/cmek.local.satz"), "{}", err.msg);
        // The baseline's exact-path entry resolves as well, and carries the fork
        // and the adoption delta beside it: an estate that forked the baseline
        // points at `…local.satz`, and a fork left behind at the old path would
        // transpile forever with nothing to refuse it.
        for (from, to) in [
            ("presets/CIS-GCP-Foundation-4.0.satz", "presets/cis/CIS-GCP-Foundation-4.0.satz"),
            ("presets/CIS-GCP-Foundation-4.0.local.satz", "presets/cis/CIS-GCP-Foundation-4.0.local.satz"),
            ("presets/CIS-GCP-Foundation-4.0.diff.satz", "presets/cis/CIS-GCP-Foundation-4.0.diff.satz"),
        ] {
            assert_eq!(moved_to(from).map(|(t, _)| t), Some(to.to_string()), "{}", from);
        }
        assert!(moved_to("presets/scc/scc-export.satz").is_none(), "a pack that did not move is not rewritten");
    }

    /// A pack the `when` guard skipped was never pulled in, so its claims must
    /// not make a control look satisfied.
    #[test]
    fn claims_of_a_skipped_pack_are_not_absorbed() {
        let pack = r#"pack cis version "1.0"

claim "cis-gcp" "4.0" "1.4" implements { resources = ["google_org_policy_policy.no_keys"] }

"no_keys" { name = "iam.disableServiceAccountKeyCreation" }
"#;
        let estate = r#"estate t

params { want_cis = false }

google_org_policy_policy {
  use "cis.satz" when want_cis
}
"#;
        let fe = compile_estate("t.satz", estate, &Table, &|p| {
            if p == "cis.satz" { Ok(pack.to_string()) } else { Err(format!("no load: {}", p)) }
        })
        .unwrap();
        assert!(fe.claims.is_empty(), "a skipped pack contributes no claims");
    }

    fn folded_after_suppress(src: &str) -> Result<Folded, PipelineError> {
        let fe = compile_estate("t.satz", src, &Table, &|p| Err(format!("no load: {}", p)))?;
        let mut folded = fold_fragments(&Table, &fe.fragments);
        apply_suppressions(&mut folded, &fe.suppressions)?;
        Ok(folded)
    }

    #[test]
    fn suppress_removes_the_resource_and_the_edge_and_interpolates() {
        let folded = folded_after_suppress(ESTATE).unwrap();
        assert!(folded.slots.contains_key(&Address {
            tf_type: "google_org_policy_policy".into(),
            label: "keep-me".into()
        }));
        assert!(!folded.slots.contains_key(&Address {
            tf_type: "google_org_policy_policy".into(),
            label: "drop-me".into()
        }));
        let grant = folded
            .slots
            .get(&Address {
                tf_type: "google_organization_iam_member".into(),
                label: "group:sec@example.com".into(),
            })
            .unwrap();
        match grant {
            crate::algebra::Slot::Ok(Entity { body: Body::Grant(edges), .. }) => {
                let roles: Vec<&str> = edges.iter().map(|e| e.role.as_str()).collect();
                assert_eq!(roles, vec!["roles/viewer"]);
            }
            other => panic!("{:?}", other),
        }
    }

    #[test]
    fn stale_suppression_is_a_hard_error() {
        let src = ESTATE.replace(r#"suppress google_org_policy_policy "drop-me""#, r#"suppress google_org_policy_policy "renamed-upstream""#);
        let err = folded_after_suppress(&src).unwrap_err();
        assert!(err.msg.contains("matches nothing"), "{}", err.msg);
    }

    #[test]
    fn suppressing_the_last_edge_removes_the_grant_entity() {
        let extra = concat!(
            r#"suppress google_organization_iam_member "group:{who}" role "roles/browser""#,
            "\n",
            r#"suppress google_organization_iam_member "group:{who}" role "roles/viewer""#,
        );
        let src = ESTATE.replace(
            r#"suppress google_organization_iam_member "group:{who}" role "roles/browser""#,
            extra,
        );
        let folded = folded_after_suppress(&src).unwrap();
        assert!(!folded
            .slots
            .keys()
            .any(|a| a.tf_type == "google_organization_iam_member"));
    }

    #[test]
    fn hcl_passthrough_is_collected_from_estate_and_packs_in_order() {
        let estate = concat!(
            "estate e\n",
            "params { customer_organization_id = \"1\" }\n",
            "hcl { output \"from_estate\" { value = 1 } }\n",
            "use \"p.satz\"\n",
        );
        let pack = concat!(
            "pack p version \"1.0\"\n",
            "hcl trust \"vendor snippet, reviewed\" { output \"from_pack\" { value = 2 } }\n",
        );
        let fe = compile_estate("t.satz", estate, &Table, &|_| Ok(pack.to_string())).unwrap();
        assert_eq!(fe.hcl.len(), 2);
        // estate's own block first, then the used pack's
        assert_eq!(fe.hcl[0].file, "t.satz");
        assert!(fe.hcl[0].body.contains("from_estate"));
        assert!(fe.hcl[0].trust.is_none());
        assert_eq!(fe.hcl[1].file, "p.satz");
        assert!(fe.hcl[1].body.contains("from_pack"));
        assert_eq!(fe.hcl[1].trust.as_deref(), Some("vendor snippet, reviewed"));
        // Opaque to the proof layer: raw HCL never becomes an entity.
        let folded = fold_fragments(&Table, &fe.fragments);
        assert!(folded.slots.is_empty(), "{:?}", folded.slots.keys().collect::<Vec<_>>());
    }


    #[test]
    fn conditional_grants_carry_their_condition_through_the_fold() {
        // The explicit `{ role = …, condition = … }` object folds to one edge
        // carrying its condition; the plain role beside it is a second edge.
        let satz_form = concat!(
            "estate e\n",
            "params { customer_organization_id = \"1\" }\n",
            "google_organization_iam_member {\n",
            "  \"serviceAccount:svc@p.iam.gserviceaccount.com\" = [\n",
            "    \"roles/viewer\",\n",
            "    {\n",
            "      role = \"roles/storage.objectViewer\"\n",
            "      condition {\n",
            "        title = \"Read reports only\"\n",
            "        expression = \"resource.name.startsWith(x)\"\n",
            "      }\n",
            "    },\n",
            "  ]\n",
            "}\n",
        );
        let fe = compile_estate("t.satz", satz_form, &Table, &|p| Err(format!("no load: {}", p))).unwrap();
        let folded = fold_fragments(&Table, &fe.fragments);
        let edges = folded
            .slots
            .values()
            .find_map(|s| match s {
                crate::algebra::Slot::Ok(e) => match &e.body {
                    crate::algebra::Body::Grant(edges) => Some(edges.clone()),
                    _ => None,
                },
                _ => None,
            })
            .expect("a grant entity");
        assert_eq!(edges.len(), 2, "{:?}", edges);
        let plain = edges.iter().find(|e| e.role == "roles/viewer").expect("plain role");
        assert!(plain.condition.is_empty());
        let cond = edges
            .iter()
            .find(|e| e.role == "roles/storage.objectViewer")
            .expect("conditional role");
        assert!(cond.condition.contains("Read reports only"), "{}", cond.condition);
        assert!(cond.condition.contains("resource.name.startsWith"), "{}", cond.condition);
        // The condition is part of the binding's identity: same member+role with a
        // different condition must be a DIFFERENT edge, not a duplicate.
        assert_ne!(plain.role, cond.role);
    }

    #[test]
    fn a_conditional_grant_without_a_role_is_an_error() {
        let src = concat!(
            "estate e\n",
            "params { customer_organization_id = \"1\" }\n",
            "google_organization_iam_member {\n",
            "  \"user:a@b.c\" = [ { condition { title = \"t\" } } ]\n",
            "}\n",
        );
        let msg = match compile_estate("t.satz", src, &Table, &|p| Err(format!("no load: {}", p))) {
            Err(e) => e.msg,
            Ok(_) => panic!("expected a conditional grant without a role to be rejected"),
        };
        assert!(msg.contains("no role"), "{}", msg);
    }

}

#[cfg(test)]
mod full_type_name_tests {
    //! Satz names Terraform types in full. A key with the provider prefix left
    //! off is not Satz, and — this is the part with teeth — a key that fails to
    //! resolve must be REJECTED, not quietly dropped.
    use super::*;

    struct Google;
    impl TypeResolver for Google {
        // No schema behind this table: no verdict on a body's keys.
        fn body_keys(&self, _tf_type: &str, _path: &[&str]) -> Option<BodyKeys> {
            None
        }
        fn resolve(&self, key: &str) -> Option<ResolvedType> {
            match key {
                "terraform" | "providers" | "variables" | "include" => return None,
                _ => {}
            }
            // Stands in for the schema registry: an explicit allowlist, NOT
            // "anything starting with google_". That shortcut made the stub
            // claim `google_labels` exists, which sent a genuine `labels { … }`
            // attribute block down the resource path — a fake failure the real
            // registry cannot produce.
            const TYPES: &[&str] = &[
                "google_org_policy_policy",
                "google_project_iam_member",
                "google_folder_iam_member",
                "google_cloud_identity_group",
            ];
            if !TYPES.contains(&key) {
                return None;
            }
            let (class, scope) = type_facts(key);
            Some(ResolvedType { tf_type: key.to_string(), class, scope })
        }
    }
    impl crate::algebra::TypeTable for Google {
        fn merge_class(&self, t: &str) -> crate::MergeClass { type_facts(t).0 }
        fn scope(&self, t: &str) -> crate::Scope { type_facts(t).1 }
    }

    fn compile(src: &str) -> Result<FrontEnd, PipelineError> {
        compile_estate("main.satz", src, &Google, &|p| Err(format!("no such use: {}", p)))
    }

    #[test]
    fn a_shorthand_type_name_is_rejected_with_the_full_name() {
        let Err(err) = compile(
            "estate e\n\nparams {\n  a = \"x\"\n}\n\norg_policy_policy {\n  p {\n    name = \"c\"\n  }\n}\n",
        ) else {
            panic!("the shorthand must not transpile")
        };
        assert!(err.msg.contains("google_org_policy_policy"), "{}", err.msg);
        assert!(err.msg.contains("in full"), "{}", err.msg);
    }

    #[test]
    fn the_full_name_compiles() {
        let fe = compile(
            "estate e\n\nparams {\n  a = \"x\"\n}\n\ngoogle_org_policy_policy {\n  p {\n    name = \"c\"\n  }\n}\n",
        )
        .unwrap_or_else(|e| panic!("full name must transpile: {:?}", e));
        let n: usize = fe.fragments.iter().map(|f| f.entities.len()).sum();
        assert_eq!(n, 1, "expected the policy to be written");
    }

    /// The regression that made this dangerous: inside a `project`/`folder` body
    /// a shorthand key was filed away as a nested ATTRIBUTE of the parent and
    /// written nothing at all. Silently — transpile exited 0 and the HCL simply
    /// got smaller. It has to reach the same rejection as at the top level.
    #[test]
    fn a_shorthand_nested_in_a_project_is_rejected_not_absorbed() {
        let Err(err) = compile(
            "estate e\n\nparams {\n  a = \"x\"\n}\n\n\
             google_project {\n  p1 {\n    name = \"p1\"\n    \
             project_iam_member {\n      \"user:a@b.c\" = [\n        \"roles/viewer\",\n      ]\n    }\n  }\n}\n",
        ) else {
            panic!("a shorthand inside a project must not be absorbed as an attribute")
        };
        assert!(err.msg.contains("google_project_iam_member"), "{}", err.msg);
    }

    /// …while a genuine nested attribute block, which no `google_` type shadows,
    /// must still be an attribute.
    #[test]
    fn a_real_nested_attribute_block_still_works() {
        compile(
            "estate e\n\nparams {\n  a = \"x\"\n}\n\n\
             google_project {\n  p1 {\n    name = \"p1\"\n    \
             labels {\n      costcenter = \"cc1\"\n    }\n  }\n}\n",
        )
        .unwrap_or_else(|e| panic!("labels is an attribute block, not a resource type: {:?}", e));
    }
}

#[cfg(test)]
mod review_2026_08_29_tests {
    //! The review found a family of "not understood → dropped" paths in the
    //! front-end. Each is now an error; these pin them.
    use super::*;

    struct Table;
    impl TypeResolver for Table {
        // No schema behind this table: no verdict on a body's keys.
        fn body_keys(&self, _tf_type: &str, _path: &[&str]) -> Option<BodyKeys> {
            None
        }
        fn resolve(&self, key: &str) -> Option<ResolvedType> {
            let entity = |t: &str, scope: Scope| Some(ResolvedType { tf_type: t.into(), class: MergeClass::Entity, scope });
            match key {
                "google_folder" => entity("google_folder", Scope::Node),
                "google_storage_bucket" => entity("google_storage_bucket", Scope::Node),
                "google_cloud_identity_group" => entity("google_cloud_identity_group", Scope::Customer),
                "google_org_policy_policy" => entity("google_org_policy_policy", Scope::Node),
                "google_organization_iam_member" => Some(ResolvedType { tf_type: "google_organization_iam_member".into(), class: MergeClass::Grant, scope: Scope::Org }),
                "google_storage_bucket_iam_member" | "google_service_account_iam_member" | "google_project_iam_member" => {
                    Some(ResolvedType { tf_type: key.into(), class: MergeClass::Grant, scope: Scope::Node })
                }
                _ => None,
            }
        }
    }
    impl TypeTable for Table {
        fn merge_class(&self, t: &str) -> MergeClass {
            if t.ends_with("_iam_member") { MergeClass::Grant } else { MergeClass::Entity }
        }
        fn scope(&self, _t: &str) -> Scope {
            Scope::Node
        }
    }

    fn compile_with(src: &str, files: &[(&str, &str)]) -> Result<FrontEnd, PipelineError> {
        let load = |p: &str| files.iter().find(|(n, _)| *n == p).map(|(_, s)| s.to_string()).ok_or_else(|| format!("no such file {}", p));
        compile_estate("main.satz", src, &Table, &load)
    }
    fn compile(src: &str) -> Result<FrontEnd, PipelineError> {
        compile_with(src, &[])
    }
    trait MustFail {
        fn must_fail(self, why: &str) -> PipelineError;
    }
    impl MustFail for Result<FrontEnd, PipelineError> {
        fn must_fail(self, why: &str) -> PipelineError {
            match self {
                Err(e) => e,
                Ok(_) => panic!("{}", why),
            }
        }
    }
    const HEAD: &str = "estate e\nparams { customer_organization_id = \"1\" }\n";

    #[test]
    fn an_unknown_full_type_name_nested_in_a_folder_is_rejected_not_absorbed() {
        let src = format!("{}google_folder {{ f {{ display_name = \"F\" google_stroage_bucket {{ b {{ name = \"b\" }} }} }} }}\n", HEAD);
        let err = compile(&src).must_fail("a typo'd nested type must not transpile");
        assert!(err.msg.contains("google_stroage_bucket"), "{}", err.msg);
    }

    #[test]
    fn use_as_inside_the_folder_map_keys_the_pack_by_that_type() {
        let src = format!("{}google_folder {{ use \"g.satz\" as google_cloud_identity_group }}\n", HEAD);
        let fe = compile_with(&src, &[("g.satz", "pack g\n\"log-admins\" { display_name = \"LA\" }\n")]).unwrap();
        let folded = fold_fragments(&Table, &fe.fragments);
        let kinds: Vec<&str> = folded.slots.keys().map(|a| a.tf_type.as_str()).collect();
        assert!(kinds.contains(&"google_cloud_identity_group"), "{:?}", kinds);
        assert!(!folded.slots.keys().any(|a| a.tf_type == "google_folder" && a.label == "log-admins"), "the pack must not become folders");
    }

    #[test]
    fn use_as_another_type_inside_a_resource_map_is_an_error() {
        let src = format!("{}google_org_policy_policy {{ use \"g.satz\" as google_cloud_identity_group }}\n", HEAD);
        let err = compile_with(&src, &[("g.satz", "pack g\n")]).must_fail("must not be silently ignored");
        assert!(err.msg.contains("use … as"), "{}", err.msg);
    }

    #[test]
    fn when_on_an_undeclared_param_is_an_error() {
        let src = format!("{}use \"p.satz\" when want_cs\n", HEAD);
        let err = compile_with(&src, &[("p.satz", "pack p\n")]).must_fail("typo must not drop the pack");
        assert!(err.msg.contains("unknown param `want_cs`"), "{}", err.msg);
    }

    #[test]
    fn an_unknown_key_in_a_grant_object_is_an_error() {
        let src = format!("{}google_organization_iam_member {{ \"user:a@b.c\" = [ {{ role = \"roles/viewer\" description = \"why\" }} ] }}\n", HEAD);
        let err = compile(&src).must_fail("the role must not become `description`");
        assert!(err.msg.contains("unknown key `description`"), "{}", err.msg);
    }

    #[test]
    fn the_same_address_twice_in_one_file_with_different_bodies_is_an_error() {
        // inside ONE map block the parser already refuses the repeated label
        let src = format!("{}google_org_policy_policy {{ p {{ name = \"first\" }} p {{ name = \"second\" }} }}\n", HEAD);
        let err = compile(&src).must_fail("second body must not be dropped");
        assert!(err.msg.contains("given twice"), "{}", err.msg);
        // across two blocks of the same map it is the fold's same-address rule
        let src = format!("{}google_org_policy_policy {{ p {{ name = \"first\" }} }}\ngoogle_org_policy_policy {{ p {{ name = \"second\" }} }}\n", HEAD);
        let err = compile(&src).must_fail("second body must not be dropped");
        assert!(err.msg.contains("declared twice"), "{}", err.msg);
        let same = format!("{}google_org_policy_policy {{ p {{ name = \"x\" }} }}\ngoogle_org_policy_policy {{ p {{ name = \"x\" }} }}\n", HEAD);
        compile(&same).expect("an identical repeat is idempotent");
    }


    // --- scope pins: the member-map form for types whose scope is neither the
    // organization nor the folder/project they are written in. -----------------

    fn grant_labels(fe: &FrontEnd, tf_type: &str) -> Vec<String> {
        let folded = fold_fragments(&Table, &fe.fragments);
        let mut v: Vec<String> = folded
            .slots
            .keys()
            .filter(|a| a.tf_type == tf_type)
            .map(|a| a.label.clone())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn every_reference_is_found_wherever_it_is_written() {
        let src = format!(
            "{}google_storage_bucket {{ b {{ name = \"${{{{google_project.p.project_id}}}}-logs\" \
             labels = {{ owner = \"${{{{google_service_account.sa.email}}}}\" }} \
             lifecycle_rule = [ {{ action {{ type = \"${{{{google_folder.f.name}}}}\" }} }} ] }} }}\n\
             google_storage_bucket_iam_member {{ bucket = \"${{{{google_storage_bucket.b.name}}}}\" \
             \"serviceAccount:${{{{google_service_account.sa.email}}}}\" = [\"roles/storage.objectViewer\"] }}\n",
            HEAD
        );
        let fe = compile(&src).expect("references are not resolved at transpile time");
        let folded = fold_fragments(&Table, &fe.fragments);
        let found: Vec<String> = written_references(&folded).into_iter().map(|r| r.traversal).collect();
        // a plain attribute, a map value, an element of a list of objects, a
        // grant's scope pin (which lives in the address label) and its member
        for want in [
            "google_project.p.project_id",
            "google_service_account.sa.email",
            "google_folder.f.name",
            "google_storage_bucket.b.name",
        ] {
            assert!(found.iter().any(|f| f == want), "{} not found in {:?}", want, found);
        }
    }

    #[test]
    fn a_reference_names_the_address_and_the_site_that_wrote_it() {
        let src = format!(
            "{}google_storage_bucket {{ b {{ name = \"x\" project = \"${{{{google_project.p.project_id}}}}\" }} }}\n",
            HEAD
        );
        let fe = compile(&src).unwrap();
        let folded = fold_fragments(&Table, &fe.fragments);
        let refs = written_references(&folded);
        let r = refs.iter().find(|r| r.traversal == "google_project.p.project_id").expect("not found");
        assert_eq!(r.address, "google_project.p");
        assert_eq!(r.site, "google_storage_bucket.b");
        assert_eq!(r.file, "main.satz");
        assert!(r.line > 0);
    }

    #[test]
    fn a_grants_site_names_its_type_not_its_internal_label() {
        let src = format!(
            "{}google_storage_bucket_iam_member {{ bucket = \"${{{{google_storage_bucket.b.name}}}}\" \
             \"group:a@b.c\" = [\"roles/storage.objectViewer\"] }}\n",
            HEAD
        );
        let fe = compile(&src).unwrap();
        let folded = fold_fragments(&Table, &fe.fragments);
        let r = &written_references(&folded)[0];
        assert_eq!(r.site, "google_storage_bucket_iam_member", "the separator and member must not leak into the message");
    }

    #[test]
    fn only_resource_references_are_collected() {
        // `{param}` is Satz interpolation and is resolved before this point; a
        // `${…}` that is not a google_* traversal is not an address
        let src = format!(
            "{}google_storage_bucket {{ b {{ name = \"${{{{each.key}}}}\" location = \"${{{{lower}}}}\" }} }}\n",
            HEAD
        );
        let fe = compile(&src).unwrap();
        let folded = fold_fragments(&Table, &fe.fragments);
        assert!(written_references(&folded).is_empty(), "{:?}", written_references(&folded));
    }

    #[test]
    fn a_scope_attribute_pins_a_grant_map_and_namespaces_its_address() {
        // the same member and role in two scopes: two grants, not one
        let src = format!(
            "{}google_storage_bucket_iam_member {{ bucket = \"audit\" \"group:a@b.c\" = [\"roles/storage.objectViewer\"] }}\n\
             google_storage_bucket_iam_member {{ bucket = \"logs\" \"group:a@b.c\" = [\"roles/storage.objectViewer\"] }}\n",
            HEAD
        );
        let fe = compile(&src).expect("two pinned maps must transpile");
        assert_eq!(
            grant_labels(&fe, "google_storage_bucket_iam_member"),
            vec![
                format!("bucket=audit{}group:a@b.c", GRANT_SCOPE_SEP),
                format!("bucket=logs{}group:a@b.c", GRANT_SCOPE_SEP),
            ]
        );
    }

    #[test]
    fn a_scope_pin_is_read_before_the_members_whatever_the_order() {
        let src = format!(
            "{}google_service_account_iam_member {{ \"group:a@b.c\" = [\"roles/iam.workloadIdentityUser\"] service_account_id = \"projects/p/serviceAccounts/x@y\" }}\n",
            HEAD
        );
        let fe = compile(&src).expect("a pin after the members must still apply");
        assert_eq!(
            grant_labels(&fe, "google_service_account_iam_member"),
            vec![format!("service_account_id=projects/p/serviceAccounts/x@y{}group:a@b.c", GRANT_SCOPE_SEP)]
        );
    }

    #[test]
    fn a_pinned_grant_map_passes_its_scope_to_used_pack_content() {
        let src = format!("{}google_storage_bucket_iam_member {{ bucket = \"audit\" use \"g.satz\" }}\n", HEAD);
        let fe = compile_with(&src, &[("g.satz", "pack g\n\"group:a@b.c\" = [\"roles/storage.objectViewer\"]\n")])
            .expect("pack content must inherit the map's scope");
        assert_eq!(
            grant_labels(&fe, "google_storage_bucket_iam_member"),
            vec![format!("bucket=audit{}group:a@b.c", GRANT_SCOPE_SEP)]
        );
    }

    #[test]
    fn two_scopes_in_one_grant_map_is_an_error_naming_both() {
        let src = format!(
            "{}google_storage_bucket_iam_member {{ bucket = \"audit\" buckett = \"logs\" \"group:a@b.c\" = [\"roles/storage.objectViewer\"] }}\n",
            HEAD
        );
        let err = compile(&src).must_fail("one map cannot carry two scopes");
        assert!(err.msg.contains("pins two scopes"), "{}", err.msg);
        assert!(err.msg.contains("bucket = \"audit\"") && err.msg.contains("buckett"), "{}", err.msg);
    }

    #[test]
    fn a_scope_pin_on_an_organization_grant_is_an_error() {
        let src = format!("{}google_organization_iam_member {{ org_id = \"9\" \"group:a@b.c\" = [\"roles/browser\"] }}\n", HEAD);
        let err = compile(&src).must_fail("the organization scope comes from customer_organization_id");
        assert!(err.msg.contains("customer_organization_id"), "{}", err.msg);
    }

    #[test]
    fn a_scope_pin_inside_the_node_that_already_scopes_it_is_an_error() {
        let src = format!(
            "{}google_folder {{ f {{ display_name = \"F\" google_project_iam_member {{ project = \"p\" \"group:a@b.c\" = [\"roles/viewer\"] }} }} }}\n",
            HEAD
        );
        let err = compile(&src).must_fail("explicit and inherited scope must not compete");
        assert!(err.msg.contains("already scoped by that node"), "{}", err.msg);
    }

    #[test]
    fn the_two_all_principal_members_are_members_not_scopes() {
        let src = format!(
            "{}google_storage_bucket_iam_member {{ bucket = \"public\" allUsers = [\"roles/storage.objectViewer\"] }}\n",
            HEAD
        );
        let fe = compile(&src).expect("allUsers is a member");
        assert_eq!(
            grant_labels(&fe, "google_storage_bucket_iam_member"),
            vec![format!("bucket=public{}allUsers", GRANT_SCOPE_SEP)]
        );
    }

    #[test]
    fn a_scope_attribute_given_a_list_says_so() {
        let src = format!(
            "{}google_storage_bucket_iam_member {{ bucket = [\"audit\"] \"group:a@b.c\" = [\"roles/storage.objectViewer\"] }}\n",
            HEAD
        );
        let err = compile(&src).must_fail("a scope is one string");
        assert!(err.msg.contains("must be a string"), "{}", err.msg);
    }

    #[test]
    fn a_cyclic_use_is_reported_with_its_chain() {
        let src = format!("{}use \"a.satz\"\n", HEAD);
        let err = compile_with(&src, &[("a.satz", "pack a\nuse \"b.satz\"\n"), ("b.satz", "pack b\nuse \"a.satz\"\n")]).must_fail("must not overflow");
        assert!(err.msg.contains("cyclic `use`: main.satz → a.satz → b.satz → a.satz"), "{}", err.msg);
    }

    #[test]
    fn using_a_yaml_pack_names_the_release_that_reads_it() {
        let src = format!("{}use \"old-pack.yaml\"\n", HEAD);
        let err = compile_with(&src, &[("old-pack.yaml", "variables:\n  a: 1\n")]).must_fail("a YAML pack must not be parsed as Satz");
        assert!(err.msg.contains("old-pack.yaml"), "{}", err.msg);
        assert!(err.msg.contains(crate::LAST_YAML_CONVERTING_RELEASE), "{}", err.msg);
    }

    #[test]
    fn a_second_terraform_block_is_an_error() {
        let src = format!("{}terraform {{ backend {{ local {{ path = \"a\" }} }} }}\nterraform {{ backend {{ local {{ path = \"b\" }} }} }}\n", HEAD);
        let err = compile(&src).must_fail("second block must not be dropped");
        assert!(err.msg.contains("declared twice"), "{}", err.msg);
    }

    /// The labels an `each` expanded to, with their bodies, from the fold.
    fn expanded(fe: &FrontEnd, tf_type: &str) -> Vec<(String, serde_yaml::Value)> {
        let folded = fold_fragments(&Table, &fe.fragments);
        folded
            .slots
            .iter()
            .filter(|(a, _)| a.tf_type == tf_type)
            .filter_map(|(a, s)| match s {
                crate::algebra::Slot::Ok(e) => match &e.body {
                    Body::Attrs(v) => Some((a.label.clone(), v.clone())),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    const EACH: &str = r#"estate e
params {
  customer_organization_id = "1"
  prefix = "acme"
  buckets = [
    { name = "logs" region = "europe-west3" versions = true },
    { name = "audit-trail" region = "europe-west4" versions = false },
  ]
}
google_storage_bucket {
  each buckets by name {
    name       = "{prefix}-{each.name}"
    location   = each.region
    versioning { enabled = each.versions }
  }
  hand_written {
    name     = "acme-other"
    location = "EU"
  }
}
"#;

    /// One labelled body per entry, the label the entry's field, `{each.x}` as text and a
    /// bare `each.x` as the value — beside the map's own labels.
    #[test]
    fn each_writes_one_labelled_body_per_entry() {
        let fe = compile(EACH).expect("transpiles");
        let got = expanded(&fe, "google_storage_bucket");
        let labels: Vec<&str> = got.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["audit-trail", "hand_written", "logs"]);
        let logs = &got.iter().find(|(l, _)| l == "logs").unwrap().1;
        assert_eq!(logs["name"], serde_yaml::Value::String("acme-logs".into()));
        assert_eq!(logs["location"], serde_yaml::Value::String("europe-west3".into()));
        assert_eq!(logs["versioning"]["enabled"], serde_yaml::Value::Bool(true));
        let audit = &got.iter().find(|(l, _)| l == "audit-trail").unwrap().1;
        assert_eq!(audit["versioning"]["enabled"], serde_yaml::Value::Bool(false));
        // an empty list writes nothing
        let empty = EACH.replace("  buckets = [\n    { name = \"logs\" region = \"europe-west3\" versions = true },\n    { name = \"audit-trail\" region = \"europe-west4\" versions = false },\n  ]", "  buckets = []");
        assert_eq!(expanded(&compile(&empty).expect("transpiles"), "google_storage_bucket").len(), 1);
    }

    /// An entry a pack contributes is an entry like any other: the list is read with the
    /// contributions merged (ADR 0051).
    #[test]
    fn a_contributed_entry_expands_too() {
        let pack = "pack p version \"1\"\nparams {\n  contributes_buckets = [ { name = \"team\" region = \"europe-west3\" versions = true } ]\n}\n";
        let src = EACH.replace("google_storage_bucket {", "use \"p.satz\"\n\ngoogle_storage_bucket {");
        let fe = compile_with(&src, &[("p.satz", pack)]).expect("transpiles");
        let labels: Vec<String> = expanded(&fe, "google_storage_bucket").into_iter().map(|(l, _)| l).collect();
        assert!(labels.contains(&"team".to_string()), "{:?}", labels);
    }

    /// Folders from a list: `each` stands in `google_folder { … }` as in any map of labels.
    #[test]
    fn each_writes_folders_too() {
        let src = "estate e\nparams {\n  customer_organization_id = \"1\"\n  teams = [ { key = \"payments\" title = \"Payments\" } ]\n}\ngoogle_folder {\n  each teams by key {\n    display_name = \"{each.title}\"\n  }\n}\n";
        let fe = compile(src).expect("transpiles");
        let got = expanded(&fe, "google_folder");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "payments");
        assert_eq!(got[0].1["display_name"], serde_yaml::Value::String("Payments".into()));
    }

    #[test]
    fn what_each_refuses() {
        let refused = |src: &str, needle: &str| {
            let err = compile(src).must_fail(needle);
            assert!(err.msg.contains(needle), "wanted `{}` in: {}", needle, err.msg);
        };
        let with = |params: &str, map: &str| format!("estate e\nparams {{\n  customer_organization_id = \"1\"\n{}\n}}\n{}", params, map);
        let bucket_map = |body: &str| format!("google_storage_bucket {{\n  each xs by name {{\n{}\n  }}\n}}\n", body);
        let ok_body = "    name = \"{each.name}\"";
        refused(&with("", &bucket_map(ok_body)), "unknown param 'xs'");
        refused(&with("  xs = \"a\"", &bucket_map(ok_body)), "`xs` is a string");
        refused(&with("  xs = [ \"a\" ]", &bucket_map(ok_body)), "entry 1 of `xs` is a string");
        refused(&with("  xs = [ { title = \"a\" } ]", &bucket_map(ok_body)), "has no `name`, the field that labels its body");
        refused(&with("  xs = [ { name = 3 } ]", &bucket_map(ok_body)), "a label is a string");
        refused(&with("  xs = [ { name = \"9lives\" } ]", &bucket_map(ok_body)), "is no label");
        refused(&with("  xs = [ { name = \"a\" }, { name = \"a\" } ]", &bucket_map(ok_body)), "entries 1 and 2 of `xs` are both");
        refused(&with("  xs = [ { name = \"a\" } ]", &bucket_map("    name = \"{each.nope}\"")), "the entry has no field `nope`");
        refused(&with("  xs = [ { name = \"a\" tags = [\"x\"] } ]", &bucket_map("    name = \"{each.tags}\"")), "a string holds a scalar");
        refused(&with("  xs = [ { name = \"a\" } ]", &bucket_map("    use \"p.satz\"")), "a `use` inside `each`");
        // where it stands
        refused(&with("  xs = [ { name = \"a\" } ]", "each xs by name {\n  name = \"x\"\n}\n"), "at the top level of a file holds `interface` blocks");
        refused(
            &with("  xs = [ { name = \"a\" } ]", "google_folder {\n  f {\n    display_name = \"F\"\n    each xs by name {\n      display_name = \"x\"\n    }\n  }\n}\n"),
            "the body of a `google_folder`",
        );
        refused(&with("  xs = [ { name = \"a\" } ]", "google_storage_bucket {\n  b {\n    each xs by name {\n      name = \"x\"\n    }\n  }\n}\n"), "inside a resource body");
        // `{each.x}` outside an `each`
        refused(&with("", "google_storage_bucket {\n  b {\n    name = \"{each.name}\"\n  }\n}\n"), "stands inside its body");
        // an expanded label that meets a written one is two bodies for one address
        refused(&with("  xs = [ { name = \"b\" } ]", "google_storage_bucket {\n  each xs by name {\n    name = \"x\"\n  }\n  b {\n    name = \"y\"\n  }\n}\n"), "declared twice in this file");
    }

    /// `each … when <field>` writes the body for the entries that carry the field with a
    /// value, and skips the rest; the plain `each` beside it still writes every entry.
    #[test]
    fn each_when_writes_only_the_entries_that_carry_the_field() {
        let src = "estate e\nparams {\n  customer_organization_id = \"1\"\n  xs = [\n    { name = \"a\" budget = 100 },\n    { name = \"b\" },\n    { name = \"c\" budget = \"\" },\n    { name = \"d\" budget = false },\n  ]\n}\ngoogle_storage_bucket {\n  each xs by name {\n    name = \"{each.name}\"\n  }\n}\ngoogle_cloud_identity_group {\n  each xs by name when budget {\n    display_name = \"{each.budget}\"\n  }\n}\n";
        let fe = compile(src).expect("transpiles");
        assert_eq!(expanded(&fe, "google_storage_bucket").len(), 4);
        let groups = expanded(&fe, "google_cloud_identity_group");
        assert_eq!(groups.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), ["a"]);
        assert_eq!(groups[0].1["display_name"], serde_yaml::Value::String("100".into()));
        // `when not` writes the others, so the two together write every entry once
        let fe = compile(&src.replace("when budget {\n    display_name = \"{each.budget}\"", "when not budget {\n    display_name = \"{each.name}\"")).expect("transpiles");
        let others = expanded(&fe, "google_cloud_identity_group");
        assert_eq!(others.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), ["b", "c", "d"]);
    }

    const DEFAULTED: &str = r#"pack proj version "1.0"
params {
  fallback_email = "ops@example.com"
  team_projects = [ { name = "base" } ]
}
entries team_projects {
  key      = "name"
  fields   = ["name", "apis", "email", "budget"]
  defaults = { apis = ["storage.googleapis.com"] email = fallback_email }
}
google_project {
  each team_projects by name {
    name            = "{each.name}"
    project_id      = "acme-{each.name}"
    project_service = each.apis
    labels          = { contact = "{each.email}" }
  }
}
google_cloud_identity_group {
  each team_projects by name when budget {
    display_name = "{each.name}"
  }
}
"#;

    /// A list's `defaults` fill every entry that leaves a field out — the
    /// estate's own and a contributed one — before anything reads the list, a default may
    /// read a param, and a field an entry carries is kept as written.
    #[test]
    fn request_defaults_fill_the_entries_that_leave_a_field_out() {
        let team = "pack team version \"1.0\"\nparams {\n  contributes_team_projects = [ { name = \"team\" apis = [\"run.googleapis.com\"] budget = 50 } ]\n}\n";
        let src = format!("{}use \"proj.satz\"\nuse \"team.satz\"\n", HEAD);
        let fe = compile_with(&src, &[("proj.satz", DEFAULTED), ("team.satz", team)]).expect("transpiles");
        let got = expanded(&fe, "google_project");
        let base = &got.iter().find(|(l, _)| l == "base").unwrap().1;
        assert_eq!(base["project_service"], serde_yaml::from_str::<serde_yaml::Value>("[storage.googleapis.com]").unwrap());
        assert_eq!(base["labels"]["contact"], serde_yaml::Value::String("ops@example.com".into()));
        let t = &got.iter().find(|(l, _)| l == "team").unwrap().1;
        assert_eq!(t["project_service"], serde_yaml::from_str::<serde_yaml::Value>("[run.googleapis.com]").unwrap());
        // `when` reads the filled list: only the entry that carries a budget gets one
        assert_eq!(expanded(&fe, "google_cloud_identity_group").iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(), ["team"]);
        // the list reports the entries filled in, and its resolved defaults
        assert_eq!(fe.requests[0].defaults.len(), 2);
        assert!(fe.requests[0].entries.iter().all(|e| e.get("email").is_some()));
        // a team's file sending its vendored entry again, as written, is no collision
        let found = check_request_file(team, &fe.requests, &fe.tfvars);
        assert!(found.is_empty(), "{:?}", found);
    }

    /// A default that reads another field of the entry fills each entry from its own value,
    /// and the list's pattern holds the filled value: an entry whose name is too short for
    /// the field it defaults is refused naming the entry, the field, the value and the
    /// pattern.
    #[test]
    fn a_default_read_from_the_entry_fills_it_and_its_pattern_holds() {
        let pack = |list: &str| {
            format!(
                "pack proj version \"1.0\"\nparams {{\n  team_projects = [ {} ]\n}}\nentries team_projects {{\n  key      = \"name\"\n  fields   = [\"name\", \"display_name\"]\n  patterns = {{ display_name = \"[a-z ]{{{{4,30}}}}\" }}\n  defaults = {{ display_name = each.name }}\n}}\ngoogle_project {{\n  each team_projects by name {{\n    name       = \"{{each.display_name}}\"\n    project_id = \"acme-{{each.name}}\"\n  }}\n}}\n",
                list
            )
        };
        let src = format!("{}use \"proj.satz\"\n", HEAD);
        let fe = compile_with(&src, &[("proj.satz", &pack("{ name = \"ledger\" }, { name = \"rag\" display_name = \"rag workload\" }"))]).expect("transpiles");
        let got = expanded(&fe, "google_project");
        let name = |label: &str| got.iter().find(|(l, _)| l == label).unwrap().1["name"].clone();
        assert_eq!(name("ledger"), serde_yaml::Value::String("ledger".into()));
        assert_eq!(name("rag"), serde_yaml::Value::String("rag workload".into()));
        assert_eq!(fe.requests[0].field_defaults, vec![("display_name".to_string(), "name".to_string())]);
        let e = compile_with(&src, &[("proj.satz", &pack("{ name = \"rag\" }"))]).err().expect("refused");
        assert!(e.msg.contains("entry `rag` has `display_name` = \"rag\", which the list's pattern `[a-z ]{4,30}` does not match"), "{}", e.msg);
    }

    /// `each` alone, and `each <name> { … }`, are what they were: a label, a named entry.
    #[test]
    fn each_without_by_is_a_label() {
        let src = format!("{}google_storage_bucket {{\n  each {{\n    name = \"x\"\n  }}\n}}\n", HEAD);
        let fe = compile(&src).expect("transpiles");
        assert_eq!(expanded(&fe, "google_storage_bucket")[0].0, "each");
    }

    const REQUESTED: &str = r#"pack net version "1.0"
params {
  subnets = [ { name = "base" cidr = "10.0.0.0/24" } ]
}
entries subnets {
  key         = "name"
  fields      = ["name", "cidr", "region"]
  description = "A subnet"
}
"#;

    /// The list holds every entry of its list to its shape, a contributed one
    /// included, and reports how many there are.
    #[test]
    fn a_request_point_checks_every_entry_of_its_list() {
        let team = "pack team version \"1.0\"\nparams {\n  contributes_subnets = [ { name = \"team\" cidr = \"10.0.1.0/24\" region = \"europe-west3\" } ]\n}\n";
        let src = format!("{}use \"net.satz\"\nuse \"team.satz\"\n", HEAD);
        let fe = compile_with(&src, &[("net.satz", REQUESTED), ("team.satz", team)]).expect("transpiles");
        assert_eq!(fe.requests.len(), 1);
        assert_eq!((fe.requests[0].param.as_str(), fe.requests[0].entries.len()), ("subnets", 2));
        let bad = team.replace("region = \"europe-west3\"", "zone = \"a\"");
        let err = compile_with(&src, &[("net.satz", REQUESTED), ("team.satz", &bad)]).must_fail("an unknown field");
        assert!(err.msg.contains("entry `team` has `zone`, which is no field of this list"), "{}", err.msg);
        let twice = team.replace("name = \"team\"", "name = \"base\"");
        let err = compile_with(&src, &[("net.satz", REQUESTED), ("team.satz", &twice)]).must_fail("a key twice");
        assert!(err.msg.contains("two entries are `name` = \"base\""), "{}", err.msg);
        let not_a_list = REQUESTED.replace("subnets = [ { name = \"base\" cidr = \"10.0.0.0/24\" } ]", "subnets = \"x\"");
        let err = compile_with(&format!("{}use \"net.satz\"\n", HEAD), &[("net.satz", &not_a_list)]).must_fail("not a list");
        assert!(err.msg.contains("a list is a list param"), "{}", err.msg);
        // a pack switched off declares no list
        let off = format!("{}params {{ want = false }}\nuse \"net.satz\" when want\n", HEAD.replace("params { customer_organization_id = \"1\" }\n", "params { customer_organization_id = \"1\" want = false }\n"));
        let off = off.replace("params { want = false }\n", "");
        assert!(compile_with(&off, &[("net.satz", REQUESTED)]).expect("transpiles").requests.is_empty());
    }

    /// A field a pattern names is refused at transpile, naming the entry and the value, when
    /// the pattern does not match the whole of it — the estate's own entry and a contributed
    /// one alike, and a team's file before it is vendored.
    #[test]
    fn a_request_pattern_refuses_an_entry_it_does_not_match() {
        let patterned = REQUESTED.replace("  description = \"A subnet\"\n", "  patterns    = { cidr = \"[0-9./]+\" }\n  description = \"A subnet\"\n");
        let src = format!("{}use \"net.satz\"\n", HEAD);
        let fe = compile_with(&src, &[("net.satz", &patterned)]).expect("the estate's entry matches");
        assert_eq!(fe.requests[0].patterns, [("cidr".to_string(), "[0-9./]+".to_string())]);
        let bad = patterned.replace("cidr = \"10.0.0.0/24\"", "cidr = \"x10.0.0.0/24\"");
        let err = compile_with(&src, &[("net.satz", &bad)]).must_fail("a value the pattern does not match");
        assert!(err.msg.contains("entry `base` has `cidr` = \"x10.0.0.0/24\", which the list's pattern `[0-9./]+` does not match"), "{}", err.msg);
        // the whole value, not a part of it
        let tail = patterned.replace("cidr = \"10.0.0.0/24\"", "cidr = \"10.0.0.0/24 \"");
        compile_with(&src, &[("net.satz", &tail)]).must_fail("a trailing blank");
        let team = "pack team version \"1.0\"\nparams {\n  contributes_subnets = [ { name = \"team\" cidr = \"ten\" } ]\n}\n";
        let err = compile_with(&format!("{}use \"team.satz\"\n", src), &[("net.satz", &patterned), ("team.satz", team)]).must_fail("a contributed entry");
        assert!(err.msg.contains("entry `team` has `cidr` = \"ten\""), "{}", err.msg);
        let found = check_request_file(team, &fe.requests, &fe.tfvars);
        assert!(found.iter().any(|(_, m)| m.contains("entry `team` has `cidr` = \"ten\"")), "{:?}", found);
    }

    /// A team's file, before it is vendored: contributions to lists alone, each
    /// entry shaped, no key the estate's list holds for another entry.
    #[test]
    fn a_request_file_is_checked_against_the_request_points() {
        let fe = compile_with(&format!("{}use \"net.satz\"\n", HEAD), &[("net.satz", REQUESTED)]).expect("transpiles");
        let check = |src: &str| check_request_file(src, &fe.requests, &fe.tfvars).into_iter().map(|(_, m)| m).collect::<Vec<_>>();
        assert!(check("pack team version \"1.0\"\nparams {\n  contributes_subnets = [ { name = \"team\" cidr = \"10.0.1.0/24\" } ]\n}\n").is_empty());
        let has = |got: Vec<String>, needle: &str| assert!(got.iter().any(|m| m.contains(needle)), "wanted `{}` in {:?}", needle, got);
        has(check("pack team version \"1.0\"\nparams {\n  contributes_firewall = [ { name = \"x\" } ]\n}\n"), "no list for `firewall`");
        has(check("pack team version \"1.0\"\nparams {\n  subnets = [ ]\n}\n"), "is no contribution");
        has(check("pack team version \"1.0\"\nparams {\n  contributes_subnets = [ { name = \"base\" cidr = \"10.9.0.0/24\" } ]\n}\n"), "is taken");
        assert!(check("pack team version \"1.0\"\nparams {\n  contributes_subnets = [ { name = \"base\" cidr = \"10.0.0.0/24\" } ]\n}\n").is_empty(), "the estate's own entry again is no collision");
        has(check("pack team version \"1.0\"\nparams {\n  contributes_subnets = [ { name = \"t\" } ]\n}\ngoogle_storage_bucket {\n  b {\n    name = \"x\"\n  }\n}\n"), "a resource or a `use`");
        has(check("pack t\n"), "requests nothing");
    }

    /// `compile_estate_using` reads the estate with the request file at its top level, so
    /// an entry without a field the pack's `each` body reads is refused as the estate's own
    /// transpile would refuse it once the file is vendored.
    #[test]
    fn a_request_file_is_compiled_with_the_estate() {
        const EXPANDING: &str = "pack net version \"1.0\"\nparams {\n  subnets = [ { name = \"base\" cidr = \"10.0.0.0/24\" } ]\n}\nentries subnets {\n  key         = \"name\"\n  fields      = [\"name\", \"cidr\"]\n  description = \"A subnet\"\n}\ngoogle_storage_bucket {\n  each subnets by name {\n    name     = \"{each.name}-{each.cidr}\"\n    location = \"EU\"\n  }\n}\n";
        let src = format!("{}use \"net.satz\"\n", HEAD);
        let whole = "pack team version \"1.0\"\nparams {\n  contributes_subnets = [ { name = \"team\" cidr = \"10.0.1.0/24\" } ]\n}\n";
        let short = "pack team version \"1.0\"\nparams {\n  contributes_subnets = [ { name = \"team\" } ]\n}\n";
        let with = |req: &str| {
            let files = [("net.satz", EXPANDING), ("req.satz", req)];
            let load = |p: &str| files.iter().find(|(n, _)| *n == p).map(|(_, s)| s.to_string()).ok_or_else(|| format!("no such file {}", p));
            compile_estate_using("main.satz", &src, &["req.satz"], &Table, &load)
        };
        let fe = with(whole).expect("transpiles with the file");
        assert_eq!(fe.requests[0].entries.len(), 2);
        let err = with(short).must_fail("a field the each reads");
        assert!(err.msg.contains("the entry has no field `cidr`"), "{}", err.msg);
    }
}

#[cfg(test)]
mod locals_tests {
    //! `locals { … }` (ADR 0105): a file's local values are read by their bare names in
    //! that file alone, are no variable, and carry a name no other declaration of the
    //! estate carries.
    use super::*;

    struct Table;
    impl TypeResolver for Table {
        fn body_keys(&self, _tf_type: &str, _path: &[&str]) -> Option<BodyKeys> {
            None
        }
        fn resolve(&self, key: &str) -> Option<ResolvedType> {
            match key {
                "google_storage_bucket" => Some(ResolvedType { tf_type: key.into(), class: MergeClass::Entity, scope: Scope::Node }),
                _ => None,
            }
        }
    }

    fn compile_with(src: &str, files: &[(&str, &str)]) -> Result<FrontEnd, PipelineError> {
        let load = |p: &str| files.iter().find(|(n, _)| *n == p).map(|(_, s)| s.to_string()).ok_or_else(|| format!("no such file {}", p));
        compile_estate("main.satz", src, &Table, &load)
    }

    fn refused(src: &str, files: &[(&str, &str)]) -> PipelineError {
        match compile_with(src, files) {
            Ok(_) => panic!("must be refused:\n{}", src),
            Err(e) => e,
        }
    }

    /// The name of every bucket the estate writes, by label.
    fn bucket_names(fe: &FrontEnd) -> BTreeMap<String, String> {
        fe.fragments
            .iter()
            .flat_map(|f| f.entities.values())
            .filter(|e| e.addr.tf_type == "google_storage_bucket")
            .map(|e| {
                let crate::algebra::Body::Attrs(serde_yaml::Value::Mapping(m)) = &e.body else { panic!("a bucket body") };
                (e.addr.label.clone(), m.get("name").and_then(|v| v.as_str()).unwrap_or_default().to_string())
            })
            .collect()
    }

    const PACK: &str = "pack p version \"1.0\"\n\nparams {\n  p_suffix = \"default\"\n}\n\nlocals {\n  p_bucket = \"{shortname}-{p_suffix}\"\n}\n\ngoogle_storage_bucket {\n  p_b {\n    name = p_bucket\n  }\n}\n";

    #[test]
    fn a_local_value_is_read_in_its_own_file_and_is_no_variable() {
        let estate = "estate t\n\nparams {\n  shortname = \"acme\"\n  p_suffix  = \"bound\"\n}\n\nlocals {\n  name = \"{shortname}-{region}\"\n  region = \"eu\"\n}\n\nuse \"p.satz\"\n\ngoogle_storage_bucket {\n  own {\n    name = name\n  }\n}\n\nexport \"bucket\" = name\n";
        let fe = compile_with(estate, &[("p.satz", PACK)]).unwrap();
        let names = bucket_names(&fe);
        assert_eq!(names["own"], "acme-eu", "a local value reads a param and a local value declared after it");
        assert_eq!(names["p_b"], "acme-bound", "a pack's local value reads the param as the estate binds it");
        for local in ["name", "region", "p_bucket"] {
            assert!(!fe.tfvars.contains_key(local), "`{}` is no variable: {:?}", local, fe.tfvars.keys());
            assert!(!fe.env.contains_key(local), "`{}` is no param: {:?}", local, fe.env.keys());
        }
        assert_eq!(fe.exports[0].value, serde_yaml::Value::String("acme-eu".into()), "an export reads its file's local value");
    }

    /// The using file's local values are out of the namespace while a used file is
    /// walked and back after it; a used file's are gone once it is left.
    #[test]
    fn a_local_value_is_seen_by_no_other_file() {
        let reads_estate = "pack r version \"1.0\"\n\ngoogle_storage_bucket {\n  r {\n    name = name\n  }\n}\n";
        let estate = "estate t\n\nlocals {\n  name = \"own\"\n}\n\nuse \"r.satz\"\n";
        let e = refused(estate, &[("r.satz", reads_estate)]);
        assert_eq!(e.file, "r.satz");
        assert!(e.msg.contains("unknown param 'name'"), "{}", e.msg);

        let estate = "estate t\n\nparams {\n  shortname = \"acme\"\n}\n\nuse \"p.satz\"\n\ngoogle_storage_bucket {\n  own {\n    name = p_bucket\n  }\n}\n";
        let e = refused(estate, &[("p.satz", PACK)]);
        assert_eq!(e.file, "main.satz");
        assert!(e.msg.contains("unknown param 'p_bucket'"), "{}", e.msg);

        // after the `use`, the estate reads its own local value again
        let estate = "estate t\n\nparams {\n  shortname = \"acme\"\n}\n\nlocals {\n  name = \"own\"\n}\n\nuse \"p.satz\"\n\ngoogle_storage_bucket {\n  own {\n    name = name\n  }\n}\n";
        let fe = compile_with(estate, &[("p.satz", PACK)]).unwrap();
        assert_eq!(bucket_names(&fe)["own"], "own");
        assert_eq!(bucket_names(&fe)["p_b"], "acme-default");
    }

    #[test]
    fn a_local_value_name_is_one_thing_in_the_whole_estate() {
        // the estate binding a pack's local value
        let estate = "estate t\n\nparams {\n  shortname = \"acme\"\n  p_bucket  = \"mine\"\n}\n\nuse \"p.satz\"\n";
        let e = refused(estate, &[("p.satz", PACK)]);
        assert_eq!((e.file.as_str(), e.line), ("p.satz", 8));
        assert!(e.msg.starts_with("`p_bucket` is a local value of p.satz (line 8); it cannot be bound — main.satz names it in its params (line 5)"), "{}", e.msg);

        // a local value of one pack, a param of another
        let other = "pack o version \"1.0\"\n\nparams {\n  p_bucket = \"x\"\n}\n";
        let estate = "estate t\n\nparams {\n  shortname = \"acme\"\n}\n\nuse \"p.satz\"\nuse \"o.satz\"\n";
        let e = refused(estate, &[("p.satz", PACK), ("o.satz", other)]);
        assert_eq!(e.file, "o.satz");
        assert!(e.msg.starts_with("param `p_bucket` has the name of a local value of p.satz (line 8)"), "{}", e.msg);
        let estate = "estate t\n\nparams {\n  shortname = \"acme\"\n}\n\nuse \"o.satz\"\nuse \"p.satz\"\n";
        let e = refused(estate, &[("p.satz", PACK), ("o.satz", other)]);
        assert_eq!(e.file, "p.satz");
        assert!(e.msg.starts_with("local value `p_bucket` of p.satz (line 8) has the name of the param `p_bucket` of o.satz (line 4)"), "{}", e.msg);

        // two files' local values
        let twin = "pack w version \"1.0\"\n\nlocals {\n  p_bucket = \"x\"\n}\n";
        let estate = "estate t\n\nparams {\n  shortname = \"acme\"\n}\n\nuse \"p.satz\"\nuse \"w.satz\"\n";
        let e = refused(estate, &[("p.satz", PACK), ("w.satz", twin)]);
        assert!(e.msg.starts_with("local value `p_bucket` is declared in p.satz (line 8) and in w.satz (line 4)"), "{}", e.msg);

        // the estate's local value and a pack's param
        let estate = "estate t\n\nparams {\n  shortname = \"acme\"\n}\n\nlocals {\n  p_suffix = \"x\"\n}\n\nuse \"p.satz\"\n";
        let e = refused(estate, &[("p.satz", PACK)]);
        assert!(e.msg.starts_with("param `p_suffix` has the name of a local value of main.satz (line 8)"), "{}", e.msg);

        // a file used twice is no second declaration
        let estate = "estate t\n\nparams {\n  shortname = \"acme\"\n}\n\nuse \"w.satz\"\nuse \"w.satz\"\n";
        compile_with(estate, &[("w.satz", twin)]).unwrap();
    }

    /// Each refusal of what may not read or name a local value, at its line, with its fix.
    #[test]
    fn what_a_local_value_refuses() {
        let cases: &[(&str, &str, usize, &str)] = &[
            ("reads an entry", "estate t\n\nlocals {\n  x = \"{each.name}\"\n}\n", 4, "local value `x` reads `each.name` — a local value is one value for the whole file"),
            ("reads an input", "estate t\n\ninputs {\n  stage = \"dev\"\n}\n\nlocals {\n  x = \"{stage}\"\n}\n", 8, "local value `x` reads the input `stage`"),
            ("reads itself", "estate t\n\nlocals {\n  x = \"{x}\"\n}\n", 4, "local value `x` reads itself"),
            ("a cycle", "estate t\n\nlocals {\n  a = b\n  b = \"{a}\"\n}\n", 4, "local values `a` and `b` read each other"),
            ("a param of the file", "estate t\n\nparams {\n  x = 1\n}\n\nlocals {\n  x = 2\n}\n", 8, "locals: `x` is also a param (line 4)"),
            ("declared twice", "estate t\n\nlocals {\n  x = 1\n  x = 2\n}\n", 5, "locals: `x` is declared twice — line 4 and line 5"),
            ("a param default", "estate t\n\nparams {\n  p = \"{x}\"\n}\n\nlocals {\n  x = 1\n}\n", 4, "param `p` reads the local value `x` — a param's default is read by every file that uses this one"),
            ("a question", "pack q version \"1.0\"\n\nlocals {\n  x = true\n}\n\nquestion x {\n  prompt   = \"?\"\n  reversal = edit\n  blast    = none\n}\n", 7, "question x: `x` is a local value — nobody is asked for it"),
            ("ask_when", "pack q version \"1.0\"\n\nparams {\n  a = false\n}\n\nlocals {\n  x = true\n}\n\nquestion a {\n  prompt   = \"?\"\n  reversal = edit\n  blast    = none\n  ask_when = x\n}\n", 11, "question a: ask_when names the local value `x`"),
            ("a gate", "estate t\n\nlocals {\n  x = true\n}\n\nuse \"p.satz\" when x\n", 7, "use … when x: `x` is a local value — a gate decides which files the estate uses"),
            ("an entries statement", "pack q version \"1.0\"\n\nlocals {\n  xs = []\n}\n\nentries xs {\n  key    = \"name\"\n  fields = [\"name\"]\n}\n", 7, "entries xs: `xs` is a local value"),
            ("a contribution of its file", "pack q version \"1.0\"\n\nparams {\n  contributes_xs = [\"a\"]\n}\n\nlocals {\n  xs = []\n}\n", 4, "contributes_xs: `xs` is a local value of this file"),
            ("named a contribution", "pack q version \"1.0\"\n\nlocals {\n  contributes_xs = [\"a\"]\n}\n", 4, "locals: `contributes_xs` — a contribution is a param of a pack"),
        ];
        for (what, src, line, msg) in cases {
            let e = refused(src, &[]);
            assert_eq!(e.line, *line, "{}: {}", what, e.msg);
            assert!(e.msg.starts_with(msg), "{}: {}", what, e.msg);
        }
    }

    /// The refusals that span files: a local value reading another file's input, and an
    /// `entries` statement or a contribution naming another file's local value.
    #[test]
    fn what_a_local_value_refuses_across_files() {
        let template = "pack tpl version \"1.0\"\n\ninputs {\n  stage = \"dev\"\n}\n";
        let e = refused("estate t\n\nuse \"tpl.satz\"\n\nuse \"l.satz\"\n", &[("tpl.satz", template), ("l.satz", "pack l version \"1.0\"\n\nlocals {\n  x = \"{stage}\"\n}\n")]);
        assert_eq!((e.file.as_str(), e.line), ("l.satz", 4));
        assert!(e.msg.starts_with("local value `x` reads the input `stage`"), "{}", e.msg);

        let holder = "pack h version \"1.0\"\n\nlocals {\n  xs = [\"a\"]\n}\n";
        let lister = "pack e version \"1.0\"\n\nentries xs {\n  key    = \"name\"\n  fields = [\"name\"]\n}\n";
        let e = refused("estate t\n\nuse \"h.satz\"\nuse \"e.satz\"\n", &[("h.satz", holder), ("e.satz", lister)]);
        assert_eq!((e.file.as_str(), e.line), ("e.satz", 3));
        assert!(e.msg.starts_with("entries xs: `xs` is a local value of h.satz (line 4)"), "{}", e.msg);

        let contributor = "pack c version \"1.0\"\n\nparams {\n  contributes_xs = [\"b\"]\n}\n";
        let e = refused("estate t\n\nuse \"h.satz\"\nuse \"c.satz\"\n", &[("h.satz", holder), ("c.satz", contributor)]);
        assert_eq!((e.file.as_str(), e.line), ("c.satz", 4));
        assert!(e.msg.starts_with("contributes_xs: `xs` is a local value of h.satz (line 4)"), "{}", e.msg);
    }

    /// Exports, actions, suppressions and contributions are resolved after the walk, each
    /// against its own file's local values.
    #[test]
    fn what_is_resolved_after_the_walk_reads_its_own_file_s_local_values() {
        let pack = "pack k version \"1.0\"\n\nparams {\n  contributes_members = [\"{k_member}\"]\n}\n\nlocals {\n  k_member = \"user:k@example.com\"\n  k_out    = \"from-k\"\n}\n\nexport \"k\" = k_out\n\naction \"k-step\" {\n  reason = \"no provider resource does it\"\n  run    = \"k.sh\"\n  args   = [\"--value\", \"{k_out}\"]\n}\n";
        let estate = "estate t\n\nparams {\n  members = []\n}\n\nlocals {\n  gone = \"b\"\n}\n\nuse \"k.satz\"\n\ngoogle_storage_bucket {\n  b {\n    name = \"b\"\n  }\n}\n\nsuppress google_storage_bucket \"{gone}\"\n";
        let fe = compile_with(estate, &[("k.satz", pack)]).unwrap();
        assert_eq!(fe.exports[0].value, serde_yaml::Value::String("from-k".into()));
        assert_eq!(fe.actions[0].args, vec!["--value".to_string(), "from-k".to_string()]);
        assert_eq!(fe.suppressions[0].label, "b");
        assert_eq!(fe.tfvars["members"], serde_yaml::Value::Sequence(vec![serde_yaml::Value::String("user:k@example.com".into())]));
    }
}
