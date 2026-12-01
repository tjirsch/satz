//! `satz questions` — what this estate can be asked, and what the answers cost.
//!
//! A pack declares its params and its claims; it also declares what to ask a
//! customer so those params can be filled. This command joins the two: every
//! question the estate's packs contribute, against the value the estate already
//! carries for it.
//!
//! Read-only and offline. The walk is schema-free: an interview happens before anyone has
//! run `update-schema`. The provider schema is read only where a param no file gives a
//! value is read inside a resource — its shape is that attribute's type (ADR 0108).

// schemars comes through rmcp: one version in the tree, no second dependency to pin
use rmcp::schemars;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use satz_core::pipeline::{estate_questions_and_uses, Env, Shape};

use crate::settings::ToolConfig;

/// The answer to a choice that is not `required` which sets none of its options: every
/// option is bound `false`. It is what the choice offers while no option is on.
pub(crate) const NO_BRANCH: &str = "none";

/// One question, joined with the answer the estate currently carries.
#[derive(Debug, Clone, Default, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct QuestionRow {
    /// the param it answers, or the group name for a choice — as the estate binds it: a
    /// question of a named use is asked once per use, `web.vm_zone` (ADR 0109)
    pub subject: String,
    /// The named use the question is asked for, `web`; absent for a flat use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub named: Option<String>,
    /// A named use's question only: the param, or the choice, as its pack names it —
    /// `vm_zone` for the subject `web.vm_zone`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub param: Option<String>,
    /// param | oneof
    pub kind: &'static str,
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// edit | state_surgery | recreate
    pub reversal: &'static str,
    /// none | low | high
    pub blast: &'static str,
    /// answered | unanswered | not-applicable
    ///
    /// ANSWERED means the estate's own `params {}` binds this — to the pack's
    /// default or to anything else. Accepting a default is an answer, and it is
    /// recorded by writing the default in. There is no third state for "a value
    /// is there and nobody looked": that state is what pointed eight alert
    /// policies at a project nothing creates. `not-applicable` is a question
    /// whose `ask_when` param is false; it counts toward nothing.
    pub state: &'static str,
    /// The estate's own value when answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<serde_json::Value>")]
    pub current: Option<serde_yaml::Value>,
    /// The pack's default when unanswered and one exists — what an interview
    /// OFFERS. Absent when no file gives the param a value (every declaration is
    /// `none`), and while the default is built from a param still unanswered.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<serde_json::Value>")]
    pub default: Option<serde_yaml::Value>,
    /// Unanswered AND no usable default: this cannot be settled by accepting
    /// anything; a value has to be typed before the estate may touch an
    /// organization.
    pub blocking: bool,
    /// The shape of the param — `string`, `number`, `bool`, `list` or `map` — and so the
    /// shape an answer must have: a client typing one address where the provider wants a
    /// set would write a string. The shape of the default a file gives the param; for a
    /// param no file gives a value, the shape of where it is read — an attribute's
    /// provider type, an `each`, a `when`, a string it is interpolated into — else of the
    /// question's `recommend`; absent without either, and for a choice, which is answered
    /// by an option's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<&'static str>,
    /// The pack's own description — its header's first paragraph — so an
    /// interview can say what a pack is FOR before asking about its params.
    pub pack_description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommend: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub options: Vec<OptionRow>,
    /// A choice only: exactly one option must be set. A choice that is not required is
    /// also answered by [`NO_BRANCH`] — every option `false`.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub required: bool,
    /// What an empty answer means, where the question says (`empty = "…"`): shown beside
    /// `""` wherever the answer or the default is shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
    /// the file that declared it — a fork asks its own questions
    pub from: String,
    pub pack: String,
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct OptionRow {
    /// the option's param as the estate binds it: `web.<param>` in a named use
    pub param: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub selected: bool,
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct QuestionsReport {
    pub estate: String,
    pub questions: Vec<QuestionRow>,
    pub summary: QuestionsSummary,
}

#[derive(Debug, Clone, Default, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct QuestionsSummary {
    pub total: usize,
    pub answered: usize,
    pub unanswered: usize,
    /// `ask_when` false: not asked, not counted
    pub not_applicable: usize,
    /// unanswered with no default to accept — these need a typed value
    pub blocking: usize,
    /// questions whose answer is expensive to change — recreate, or high blast
    pub one_way_doors: usize,
    /// THE GATE: every applicable question is answered. `bootstrap` and
    /// `transpile --apply` refuse while this is false.
    pub complete: bool,
}

/// How the schema-free walks find a `use`d file: beside the estate, then in the include
/// dirs — the transpile's order.
pub(crate) fn loader(input: &Path, runtime: &ToolConfig) -> impl Fn(&str) -> Result<String, String> {
    let base = input.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let include_dirs = runtime.include_dirs.clone();
    move |p: &str| -> Result<String, String> {
        let direct = base.join(p);
        if direct.exists() {
            return crate::fsx::read_to_string(&direct).map_err(|e| e.to_string());
        }
        for d in &include_dirs {
            let c = Path::new(d).join(p);
            if c.exists() {
                return crate::fsx::read_to_string(&c).map_err(|e| e.to_string());
            }
        }
        Err(format!("{}: not found", p))
    }
}

/// Read the estate and its packs, and join every question with its current value.
pub(crate) fn questions_report(
    input: &Path,
    runtime: &ToolConfig,
) -> Result<QuestionsReport, Box<dyn std::error::Error>> {
    let src = crate::fsx::read_to_string(input)?;
    let load = loader(input, runtime);
    let file_name = input.display().to_string();
    let (packs, _, env, uses) = estate_questions_and_uses(&file_name, &src, &load)
        .map_err(|e| format!("{}:{}: {}", e.file, e.line, e.msg))?;
    let read_shapes = read_shapes(&uses, runtime)?;

    // The estate's OWN bindings. The fold cannot answer "did a human decide
    // this": a pack default and an estate's decision look the same from there.
    // What the estate file itself writes is the record — a value, not a `none`, which
    // binds nothing.
    let own: BTreeSet<String> = satz_core::satz::parse(&src)
        .map_err(|e| format!("{}:{}: {}", file_name, e.line, e.msg))?
        .params
        .into_iter()
        .filter(|(_, v, _)| *v != satz_core::satz::Value::None)
        .map(|(name, _, _)| name)
        .collect();

    // Each declaring file once per use: its description (the header's first paragraph)
    // and its raw param declarations — the latter to see what a default is
    // BUILT FROM, which decides whether it may be offered. A named use's are named as the
    // estate binds them, as its questions are.
    let mut facts: BTreeMap<(String, Option<String>), PackFacts> = BTreeMap::new();
    for pq in &packs {
        let key = (pq.file.clone(), pq.named.clone());
        if facts.contains_key(&key) {
            continue;
        }
        let text = if pq.file == file_name { Ok(src.clone()) } else { load(&pq.file) };
        let f = pack_facts(text, &pq.file);
        let f = match &pq.named {
            Some(n) => f.named(n, &pq.named_params),
            None => f,
        };
        facts.insert(key, f);
    }

    let mut rows = Vec::new();
    let mut summary = QuestionsSummary::default();
    for pq in &packs {
        for q in &pq.questions {
            let applicable = q.ask_when.as_ref().map(|gate| truthy(env.get(gate))).unwrap_or(true);
            let declared = facts.get(&(pq.file.clone(), pq.named.clone()));
            let (state, current, default, blocking) = if !applicable {
                ("not-applicable", None, None, false)
            } else if q.oneof {
                // A choice is answered when the estate itself binds one of its
                // options; the pack's own `= true` is not a decision — but it is
                // the default an interview may offer, by the option's name.
                if q.options.iter().any(|o| own.contains(&o.param)) {
                    ("answered", None, None, false)
                } else {
                    // a choice that is not required offers "none" while no option is on
                    let picked = q
                        .options
                        .iter()
                        .find(|o| truthy(env.get(&o.param)))
                        .map(|o| serde_yaml::Value::String(o.param.clone()))
                        .or_else(|| (!q.required).then(|| serde_yaml::Value::String(NO_BRANCH.to_string())));
                    let blocking = picked.is_none();
                    ("unanswered", None, picked, blocking)
                }
            } else if own.contains(&q.subject) {
                // whatever the estate binds is its answer — `""` and `[]` are values
                ("answered", env.get(&q.subject).cloned(), None, false)
            } else {
                let usable = match declared {
                    Some(f) => default_usable(&q.subject, &f.params, &own, &env, 0),
                    None => env.contains_key(&q.subject),
                };
                let default = if usable { env.get(&q.subject).cloned() } else { None };
                ("unanswered", None, default, !usable)
            };
            let recommended = || q.recommend.as_ref().and_then(satz_shape);
            let shape = if q.oneof {
                None
            } else if uses.without_value().contains(&q.subject) {
                // no file gives it a value: the shape is where it is read
                read_shapes.get(&q.subject).map(|s| s.as_str()).or_else(recommended)
            } else {
                declared_shape(&q.subject, declared.map(|f| &f.params), &env, 0).or_else(recommended)
            };
            let one_way = q.reversal == satz_core::satz::Reversal::Recreate
                || q.blast == satz_core::satz::Blast::High;
            match state {
                "not-applicable" => summary.not_applicable += 1,
                "answered" => {
                    summary.total += 1;
                    summary.answered += 1;
                }
                _ => {
                    summary.total += 1;
                    summary.unanswered += 1;
                    if blocking {
                        summary.blocking += 1;
                    }
                }
            }
            if one_way && state != "not-applicable" {
                summary.one_way_doors += 1;
            }
            rows.push(QuestionRow {
                subject: q.subject.clone(),
                named: pq.named.clone(),
                param: pq.named.as_ref().map(|n| q.subject.strip_prefix(&format!("{}.", n)).unwrap_or(&q.subject).to_string()),
                kind: if q.oneof { "oneof" } else { "param" },
                prompt: q.prompt.clone(),
                why: q.why.clone(),
                reversal: q.reversal.as_str(),
                blast: q.blast.as_str(),
                state,
                current,
                default,
                blocking,
                shape,
                pack_description: declared.map(|f| f.description.clone()).unwrap_or_default(),
                recommend: q.recommend.as_ref().map(crate::doc_packs::value_text),
                options: q
                    .options
                    .iter()
                    .map(|o| OptionRow {
                        param: o.param.clone(),
                        label: o.label.clone(),
                        why: o.why.clone(),
                        selected: truthy(env.get(&o.param)),
                    })
                    .collect(),
                required: q.required,
                empty: q.empty.clone(),
                from: pq.file.clone(),
                pack: pq.pack.clone(),
            });
        }
    }

    summary.complete = summary.unanswered == 0;
    Ok(QuestionsReport { estate: file_name, questions: rows, summary })
}

/// The gate. An estate may be transpiled and revised in as many passes as it
/// takes; it may not touch an organization while a question is open. Names the
/// open ones — the ones that need a typed value first — and both ways to answer.
/// The param that holds the organization's id, which `bootstrap --greenfield` fills.
pub(crate) const ORGANIZATION_ID: &str = "customer_organization_id";

/// What a refused bootstrap adds when the organization's id is among the open questions.
pub(crate) const GREENFIELD_LEAVES_IT_OPEN: &str = "A tenant whose organization does not exist yet leaves `customer_organization_id` open and runs \
    `satz bootstrap <estate> --greenfield`: the first project creates the organization, and the run writes its id into the estate.";

pub(crate) fn require_complete(input: &Path, runtime: &ToolConfig, action: &str) -> Result<(), String> {
    require_complete_but(input, runtime, action, &[])
}

/// [`require_complete`] for an action that answers some questions itself: the ones in
/// `left_open` may stand unanswered, every other must be answered. `bootstrap
/// --greenfield` leaves the organization's id open — the organization does not exist
/// until its first project does, and the run writes the id into the estate once it does.
pub(crate) fn require_complete_but(input: &Path, runtime: &ToolConfig, action: &str, left_open: &[&str]) -> Result<(), String> {
    let r = questions_report(input, runtime).map_err(|e| e.to_string())?;
    if r.summary.complete {
        return Ok(());
    }
    let mut open: Vec<&QuestionRow> =
        r.questions.iter().filter(|q| q.state == "unanswered" && !left_open.contains(&q.subject.as_str())).collect();
    if open.is_empty() {
        return Ok(());
    }
    open.sort_by_key(|q| !q.blocking);
    let names: Vec<String> = open
        .iter()
        .map(|q| if q.blocking { format!("{} (needs a value)", q.subject) } else { q.subject.clone() })
        .collect();
    Err(format!(
        "{} refused: {} question(s) unanswered — {}. Every question must be answered before the \
         estate touches an organization. `satz questions {} --unanswered --format text --out -` \
         lists them with their \
         defaults; write the answer (or the default) into the estate's params.",
        action,
        open.len(),
        names.join(", "),
        input.display()
    ))
}

/// The shapes of the params no file gives a value, read from where they are read. The
/// provider schema is loaded only when one of them is read inside a resource, and a missing
/// schema is then the transpile's own refusal: the shape is not guessed.
fn read_shapes(uses: &satz_core::pipeline::ParamUses, runtime: &ToolConfig) -> Result<BTreeMap<String, Shape>, Box<dyn std::error::Error>> {
    let shapes = if uses.needs_types() {
        let registry = crate::schema::ResourceRegistry::load_all(&runtime.schema_dir)?;
        uses.shapes(&crate::EstateResolver { registry: &registry })
    } else {
        uses.shapes(&NoTypes)
    };
    shapes.map_err(|e| format!("{}:{}: {}", e.file, e.line, e.msg).into())
}

/// The resolver of a walk that reads no resource type.
struct NoTypes;
impl satz_core::pipeline::TypeResolver for NoTypes {
    fn resolve(&self, _: &str) -> Option<satz_core::pipeline::ResolvedType> {
        None
    }
    fn body_keys(&self, _: &str, _: &[&str]) -> Option<satz_core::pipeline::BodyKeys> {
        None
    }
}

/// The shape of a value, in the words the report uses.
pub(crate) fn value_shape(v: &serde_yaml::Value) -> Option<&'static str> {
    match v {
        serde_yaml::Value::String(_) => Some("string"),
        serde_yaml::Value::Number(_) => Some("number"),
        serde_yaml::Value::Bool(_) => Some("bool"),
        serde_yaml::Value::Sequence(_) => Some("list"),
        serde_yaml::Value::Mapping(_) => Some("map"),
        _ => None,
    }
}

/// The shape a param's own declaration gives it. A declaration that names another param
/// (`x = y`) has that param's shape; one this file does not declare is read off the
/// folded value, where the declaring file already decided it.
fn declared_shape(
    name: &str,
    params: Option<&BTreeMap<String, satz_core::satz::Value>>,
    env: &Env,
    depth: usize,
) -> Option<&'static str> {
    use satz_core::satz::Value;
    match params.and_then(|p| p.get(name)) {
        Some(Value::Str(_)) => Some("string"),
        Some(Value::Num(_)) => Some("number"),
        Some(Value::Bool(_)) => Some("bool"),
        Some(Value::List(_)) => Some("list"),
        Some(Value::Obj(_)) => Some("map"),
        Some(Value::Ref(other)) if depth < 8 => declared_shape(other, params, env, depth + 1),
        Some(Value::Ref(_)) => None,
        // `none`: the shape of the default another file gives, if one does
        Some(Value::None) | None => env.get(name).and_then(value_shape),
    }
}

/// The shape of a value as written, where it is a literal.
fn satz_shape(v: &satz_core::satz::Value) -> Option<&'static str> {
    use satz_core::satz::Value;
    match v {
        Value::Str(_) => Some("string"),
        Value::Num(_) => Some("number"),
        Value::Bool(_) => Some("bool"),
        Value::List(_) => Some("list"),
        Value::Obj(_) => Some("map"),
        Value::Ref(_) | Value::None => None,
    }
}

/// What one declaring file contributes besides its questions.
#[derive(Default)]
struct PackFacts {
    description: String,
    params: BTreeMap<String, satz_core::satz::Value>,
}

impl PackFacts {
    /// The facts of a file of the named use `name`, which owns `owned`: its params named as
    /// the estate binds them, `web.vm_zone`, and every reference to a param of the use
    /// renamed alike. A param the use does not own is read from the flat namespace.
    fn named(self, name: &str, owned: &BTreeSet<String>) -> PackFacts {
        let bound = |p: &str| satz_core::pipeline::named_bound_name(name, p);
        let is_owned = |p: &str| owned.contains(p);
        let params = self.params.iter().map(|(k, v)| (if is_owned(k) { bound(k) } else { k.clone() }, renamed(v, &is_owned, &bound))).collect();
        PackFacts { description: self.description, params }
    }
}

/// `v` with every param `is_owned` names renamed by `to`: what a default of a named use is
/// built from, under the names the estate binds.
fn renamed(v: &satz_core::satz::Value, is_owned: &dyn Fn(&str) -> bool, to: &dyn Fn(&str) -> String) -> satz_core::satz::Value {
    use satz_core::satz::{StrPart, Value};
    let name = |n: &String| if is_owned(n) { to(n) } else { n.clone() };
    match v {
        Value::Ref(n) => Value::Ref(name(n)),
        Value::Str(parts) => Value::Str(
            parts
                .iter()
                .map(|p| match p {
                    StrPart::Param(n) => StrPart::Param(name(n)),
                    other => other.clone(),
                })
                .collect(),
        ),
        Value::List(items) => Value::List(items.iter().map(|i| renamed(i, is_owned, to)).collect()),
        other => other.clone(),
    }
}

fn pack_facts(src: Result<String, String>, rel: &str) -> PackFacts {
    let Ok(src) = src else { return PackFacts::default() };
    // The first paragraph: what the pack is FOR. The rest of the header is how to
    // use it, which the interview is in the middle of doing.
    let description = crate::doc_packs::header(&src, Path::new(rel))
        .ok()
        .map(|h| h.purpose.iter().take_while(|l| !l.is_empty()).cloned().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let params = satz_core::satz::parse(&src)
        .map(|f| f.params.into_iter().map(|(n, v, _)| (n, v)).collect())
        .unwrap_or_default();
    PackFacts { description, params }
}

/// The params a declared value is built from: `{a}` interpolations and bare references.
fn refs(v: &satz_core::satz::Value, out: &mut Vec<String>) {
    use satz_core::satz::{StrPart, Value};
    match v {
        Value::Str(parts) => {
            for p in parts {
                if let StrPart::Param(n) = p {
                    out.push(n.clone());
                }
            }
        }
        Value::Ref(n) => out.push(n.clone()),
        Value::List(items) => items.iter().for_each(|i| refs(i, out)),
        _ => {}
    }
}

/// May an interview OFFER the pack's default for `name`? Not when no file gives it a
/// value, and not when it is built from a param nobody has answered and no default can
/// stand in for: `"{customer_shortname}-infra-001"` with the short name still
/// open folds to `-infra-001`, which is a string and not a default.
fn default_usable(
    name: &str,
    params: &BTreeMap<String, satz_core::satz::Value>,
    own: &BTreeSet<String>,
    env: &Env,
    depth: usize,
) -> bool {
    if depth > 8 {
        return false;
    }
    if !env.contains_key(name) {
        return false;
    }
    // declared in another file: the fold has resolved it, and that is the answer
    let Some(decl) = params.get(name) else { return true };
    let mut needed = Vec::new();
    refs(decl, &mut needed);
    needed.iter().all(|r| own.contains(r) || default_usable(r, params, own, env, depth + 1))
}

/// `init` names the file after the customer id; an interview starts before that
/// id is known. Once the estate binds it, this is where the file belongs.
pub(crate) fn rename_to(estate: &Path, r: &QuestionsReport) -> Option<String> {
    let row = r.questions.iter().find(|q| q.subject == "customer_id" && q.state == "answered")?;
    let id = row.current.as_ref()?.as_str()?.trim();
    if id.is_empty() {
        return None;
    }
    let stem = estate.file_stem()?.to_str()?;
    (stem != id).then(|| format!("{}.satz", id))
}

fn truthy(v: Option<&serde_yaml::Value>) -> bool {
    matches!(v, Some(serde_yaml::Value::Bool(true)))
}

/// What a run of questions is grouped under: the pack's name, and for a named use the use's
/// name and the pack's file, `web — packs/vm.satz`, since one pack is asked once per use.
pub(crate) fn group_heading(q: &QuestionRow) -> String {
    match &q.named {
        Some(n) => format!("{} — {}", n, q.from),
        None => q.pack.clone(),
    }
}

/// Render for a terminal. Takes the report and nothing else.
pub(crate) fn render_questions(r: &QuestionsReport) -> String {
    let mut out = format!("\nquestions — {}\n\n", r.estate);
    if r.questions.is_empty() {
        // `--unanswered` filters the rows and keeps the summary: an empty list
        // after the filter means everything is answered, not that nothing asks.
        if r.summary.total + r.summary.not_applicable > 0 {
            out.push_str(&format!(
                "  0 unanswered of {} ({} answered, {} not applicable).\n",
                r.summary.total, r.summary.answered, r.summary.not_applicable
            ));
        } else {
            out.push_str("  none: no pack this estate uses declares a question.\n");
        }
        return out;
    }
    for q in &r.questions {
        let mark = match q.state {
            "answered" => "✓",
            "not-applicable" => "–",
            _ if q.blocking => "!",
            _ => "?",
        };
        // A one-way door is the whole reason this data exists: cheap to answer
        // now, expensive to have answered wrongly.
        let door = if q.reversal == "recreate" || q.blast == "high" { "  ⚠ one-way" } else { "" };
        out.push_str(&format!("  {} {:32} {}{}\n", mark, q.subject, q.prompt, door));
        out.push_str(&format!(
            "      reversal {:14} blast {:6} {}\n",
            q.reversal,
            q.blast,
            match (&q.current, &q.default) {
                (Some(v), _) => format!("answer: {}", q.shown(v)),
                (None, Some(d)) => format!("default offered: {}", q.shown(d)),
                (None, None) if q.state == "unanswered" => "no default — a value is needed".to_string(),
                _ => String::new(),
            }
        ));
        for o in &q.options {
            out.push_str(&format!(
                "        {} {:28} {}\n",
                if o.selected { "•" } else { " " },
                o.param,
                o.label
            ));
        }
        if let Some(w) = &q.why {
            out.push_str(&format!("      {}\n", w));
        }
    }
    let s = &r.summary;
    out.push_str(&format!(
        "\n{} question(s): {} answered, {} unanswered ({} need a value); {} expensive to change later.\n",
        s.total, s.answered, s.unanswered, s.blocking, s.one_way_doors
    ));
    out.push_str(if s.complete {
        "complete — every question is answered; bootstrap and apply are open.\n"
    } else {
        "NOT complete — bootstrap and apply refuse until every question is answered.\n"
    });
    out
}

/// The catalog as a workbook — the format a customer can fill in and send back.
///
/// One row per question, grouped by pack in the order the interview asks them; the `use`
/// column names the named use a row is asked for, and is empty for a flat use. The
/// "your answer" column is the customer's to edit; "needs an answer" says which rows are
/// still waiting. `why` and the cost of a later change travel with each row, because a
/// decision read six months later without its reason is not a decision anybody can defend.
pub(crate) fn xlsx(r: &QuestionsReport) -> Result<Vec<u8>, String> {
    use rust_xlsxwriter::{Format, FormatAlign, Workbook};

    const COLUMNS: [&str; 9] =
        ["pack", "decision", "your answer", "needs an answer", "how it was set", "why it is asked", "changing it later", "param", "use"];

    let mut wb = Workbook::new();
    let header = Format::new().set_bold().set_background_color("#D9D9D9").set_align(FormatAlign::Center);
    let theirs = Format::new().set_background_color("#FFF7E6");
    let wrap = Format::new().set_text_wrap();

    let ws = wb.add_worksheet().set_name("Decisions").map_err(|e| e.to_string())?;
    for (c, name) in COLUMNS.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, *name, &header).map_err(|e| e.to_string())?;
    }
    for (i, q) in r.questions.iter().enumerate() {
        let row = i as u32 + 1;
        let answer = match (&q.current, &q.default) {
            (Some(v), _) => short(v),
            (None, Some(d)) => short(d),
            _ => String::new(),
        };
        let cells = [
            q.pack.clone(),
            q.prompt.clone(),
            answer,
            if q.state == "answered" { "no".into() } else if q.blocking { "yes — and it has no default".into() } else { "yes".into() },
            how_answered(q).to_string(),
            q.why.clone().unwrap_or_default(),
            cost_in_words(q),
            q.subject.clone(),
            q.named.clone().unwrap_or_default(),
        ];
        for (c, cell) in cells.iter().enumerate() {
            let f = match c {
                2 => Some(&theirs),
                1 | 5 | 6 => Some(&wrap),
                _ => None,
            };
            match f {
                Some(f) => ws.write_string_with_format(row, c as u16, cell, f).map_err(|e| e.to_string())?,
                None => ws.write_string(row, c as u16, cell).map_err(|e| e.to_string())?,
            };
        }
    }
    let n = r.questions.len() as u32;
    if n > 0 {
        ws.autofilter(0, 0, n, (COLUMNS.len() - 1) as u16).map_err(|e| e.to_string())?;
    }
    ws.set_freeze_panes(1, 0).map_err(|e| e.to_string())?;
    for (c, w) in [(0u16, 28.0), (1, 52.0), (2, 28.0), (3, 22.0), (4, 24.0), (5, 64.0), (6, 44.0), (7, 30.0), (8, 16.0)] {
        ws.set_column_width(c, w).map_err(|e| e.to_string())?;
    }
    wb.save_to_buffer().map_err(|e| e.to_string())
}

/// Whether a bound answer was CHOSEN or merely took what the pack offered.
///
/// satz cannot read intent — a customer may pick the default deliberately — so this says
/// what it can prove: the value differs from the pack's default, or it does not. That is
/// the useful half anyway. It is where a customer decided something for themselves.
pub(crate) fn how_answered(q: &QuestionRow) -> &'static str {
    match (q.state, &q.current, &q.default) {
        ("answered", Some(c), Some(d)) if c == d => "same as the pack's default",
        ("answered", Some(_), _) => "chosen for this estate",
        ("answered", None, _) => "answered",
        ("not-applicable", _, _) => "not applicable here",
        _ => "still open",
    }
}

/// What changing this answer later costs, as a sentence rather than two enum names.
pub(crate) fn cost_in_words(q: &QuestionRow) -> String {
    let what = match q.reversal {
        "recreate" => "the resource is destroyed and made again",
        "state_surgery" => "the estate's state has to be edited by hand",
        _ => "an edit to the estate",
    };
    let who = match q.blast {
        "high" => "and the running organization feels it",
        "low" => "with little effect on what is running",
        _ => "and nothing running notices",
    };
    format!("{} {}", what, who)
}

/// The decisions sheet — "these are your decisions, shall we start?" — and the catalog a
/// customer keeps afterwards. Grouped by pack — a named use of a pack by the use — each
/// introduced by its pack's description, each question with the answer the estate carries
/// or the default it would accept, WHY it is asked at all, and what changing it later
/// costs. Markdown, because it is given to the customer.
pub(crate) fn render_decisions(r: &QuestionsReport) -> String {
    let mut out = format!(
        "# Decisions — {}\n\nEvery decision this estate rests on: what was asked, what it is set to, \
         whether that was chosen or taken as offered, and what changing it later costs. The italic \
         line under each is why the question exists at all.\n\n",
        r.estate
    );
    let s = &r.summary;
    if s.complete {
        out.push_str(&format!(
            "**All {} questions are answered.** Nothing below is undecided; this estate may be bootstrapped.\n\n",
            s.total
        ));
    } else {
        out.push_str(&format!(
            "**{} of {} questions are still open, {} of them without a default to accept.** Bootstrap and \
             apply refuse until every one is answered.\n\n",
            s.unanswered, s.total, s.blocking
        ));
    }
    // one section per pack, and one per named use of a pack
    let mut groups: Vec<String> = r.questions.iter().map(group_heading).collect();
    groups.dedup();
    for group in groups {
        let rows: Vec<&QuestionRow> = r.questions.iter().filter(|q| group_heading(q) == group).collect();
        out.push_str(&format!("## {}\n\n", group));
        if let Some(d) = rows.first().map(|q| q.pack_description.as_str()).filter(|d| !d.is_empty()) {
            out.push_str(&format!("{}\n\n", d));
        }
        out.push_str("| | decision | your answer | how | changing it later |\n|---|---|---|---|---|\n");
        for q in rows {
            let mark = match q.state {
                "answered" => "✓",
                "not-applicable" => "–",
                _ if q.blocking => "**!**",
                _ => "?",
            };
            let answer = match (q.state, &q.current, &q.default) {
                ("not-applicable", _, _) => "not applicable".to_string(),
                (_, Some(v), _) => format!("`{}`", q.shown(v)),
                (_, None, Some(d)) if q.kind == "oneof" => {
                    let label = q
                        .options
                        .iter()
                        .find(|o| d.as_str() == Some(o.param.as_str()))
                        .map(|o| o.label.clone())
                        .unwrap_or_else(|| short(d));
                    format!("default: {} — accept, or choose another", label)
                }
                (_, None, Some(d)) => format!("default `{}` — accept, or change", q.shown(d)),
                _ if q.kind == "oneof" => {
                    let opts: Vec<String> = q.options.iter().map(|o| o.label.clone()).collect();
                    format!("**choose:** {}", opts.join(" / "))
                }
                _ => "**needs a value**".to_string(),
            };
            let cost = cost_in_words(q);
            out.push_str(&format!("| {} | {} | {} | {} | {} |\n", mark, q.prompt, answer, how_answered(q), cost));
            if let Some(why) = q.why.as_deref().filter(|w| !w.is_empty()) {
                out.push_str(&format!("| | *{}* | | | |\n", why.replace('|', "\\|")));
            }
        }
        out.push('\n');
    }
    out
}

impl QuestionRow {
    /// A value as [`short`] shows it — except an empty answer to a question that says
    /// what "" means, which shows the meaning beside it.
    pub(crate) fn shown(&self, v: &serde_yaml::Value) -> String {
        match (&self.empty, v.as_str()) {
            (Some(meaning), Some("")) => format!("\"\" ({})", meaning),
            _ => short(v),
        }
    }
}

/// A value as a human reads it: a string is itself (YAML would quote `"123456789012"`
/// to keep it a string, which is not a distinction a customer is deciding on).
pub(crate) fn short(v: &serde_yaml::Value) -> String {
    let s = match v {
        serde_yaml::Value::String(s) => s.clone(),
        other => serde_yaml::to_string(other).unwrap_or_default().trim().trim_start_matches("- ").to_string(),
    };
    if s.chars().count() > 60 { format!("{}…", s.chars().take(57).collect::<String>()) } else { s }
}

#[cfg(test)]
mod render_tests {
    use super::*;

    #[test]
    fn the_catalog_workbook_carries_the_reason_and_marks_what_is_open() {
        let mut r = report(QuestionsSummary { total: 2, answered: 1, unanswered: 1, blocking: 1, ..Default::default() });
        r.questions = vec![
            QuestionRow {
                subject: "chosen_one".into(),
                kind: "param",
                prompt: "Which region?".into(),
                why: Some("Regional resources cannot move.".into()),
                reversal: "recreate",
                blast: "high",
                state: "answered",
                current: Some(serde_yaml::Value::String("europe-west4".into())),
                default: Some(serde_yaml::Value::String("europe-west3".into())),
                blocking: false,
                pack: "estate_core".into(),
                pack_description: "the bootstrap".into(),
                ..Default::default()
            },
            QuestionRow {
                subject: "still_open".into(),
                kind: "param",
                prompt: "Which mailbox?".into(),
                why: Some("Nobody reads a wrong address.".into()),
                reversal: "edit",
                blast: "low",
                state: "unanswered",
                current: None,
                default: None,
                blocking: true,
                pack: "alerts".into(),
                pack_description: "alerting".into(),
                ..Default::default()
            },
        ];

        // an answer that differs from the pack's default is where a customer decided something
        assert_eq!(how_answered(&r.questions[0]), "chosen for this estate");
        assert_eq!(how_answered(&r.questions[1]), "still open");
        assert!(cost_in_words(&r.questions[0]).contains("destroyed and made again"));

        let bytes = xlsx(&r).expect("the workbook builds");
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("xlsx is a zip");
        let mut strings = String::new();
        {
            use std::io::Read;
            let mut f = zip.by_name("xl/sharedStrings.xml").expect("shared strings");
            f.read_to_string(&mut strings).unwrap();
        }
        assert!(strings.contains("why it is asked"), "the reason is a column, not a footnote");
        assert!(strings.contains("Regional resources cannot move."), "each row carries its own why");
        assert!(strings.contains("yes — and it has no default"), "a question with no default is marked as needing one");
        assert!(strings.contains("chosen for this estate"));
    }

    fn report(summary: QuestionsSummary) -> QuestionsReport {
        QuestionsReport { estate: "e.satz".into(), questions: Vec::new(), summary }
    }

    #[test]
    fn an_empty_filtered_list_says_all_answered_not_that_nothing_asks() {
        let all_answered = render_questions(&report(QuestionsSummary {
            total: 5,
            answered: 5,
            not_applicable: 1,
            complete: true,
            ..Default::default()
        }));
        assert!(all_answered.contains("0 unanswered of 5 (5 answered, 1 not applicable)"), "{all_answered}");
        let nothing_asks = render_questions(&report(QuestionsSummary::default()));
        assert!(nothing_asks.contains("no pack this estate uses declares a question"), "{nothing_asks}");
    }
}
