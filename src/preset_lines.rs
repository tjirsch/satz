//! Which packs an estate uses, and whether that agrees with the pack graph.
//!
//! One module answers it for every reader. `satz presets` and `satz_presets` report it,
//! `satz add-preset` and `satz remove-preset` change it, the interview and `merge-presets`
//! write pack lines through it, and the transpile's pack messages are its messages — so
//! what an editor marks, what `transpile --check` prints and what `add-preset` refuses
//! are the same sentences.
//!
//! The inputs are the estate's text and the graph that ships with its presets
//! (`presets/pack-graph.json`, ADR 0031). A gate's value is read from the estate's own
//! `params {}` and, where the estate binds nothing, from the default in the library file
//! that declares it — so the report works on an estate that does not transpile, which is
//! when it is needed most.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rmcp::schemars;
use satz_core::pack_graph::{EdgeKind, Node, PackGraph, Role, Source};
use satz_core::pipeline::PipelineError;
use satz_core::satz::{File, Value};

use crate::findings::{Finding, Kind, Severity};
use crate::template::Place;
use crate::settings::ToolConfig;

type BoxErr = Box<dyn std::error::Error>;

// ---------------------------------------------------------------------------
// The estate's `use` lines
// ---------------------------------------------------------------------------

/// One `use` line of the estate, active or commented out.
#[derive(Debug, Clone)]
pub(crate) struct UseLine {
    /// 0-based
    pub index: usize,
    /// the path as the line writes it
    pub written: String,
    pub commented: bool,
    pub alias: Option<String>,
    /// the name of a named use, `use "…" named <name>` (ADR 0109)
    pub named: Option<String>,
    pub when: Option<String>,
    /// the blocks the line sits in, outermost first: `["google_folder", "infra_folder"]`
    pub blocks: Vec<String>,
    pub indent: String,
    /// a trailing `// …` comment, kept when the line is rewritten
    pub trailing: String,
}

/// The `use` clause of `l` as it reads gated on `gate` — what a message tells the operator
/// to write on a line that lacks its `when`.
fn gated_line(l: &UseLine, gate: &str) -> String {
    match &l.alias {
        Some(a) => format!("use \"{}\" as {} when {}", l.written, a, gate),
        None => format!("use \"{}\" when {}", l.written, gate),
    }
}

/// The estate's text as the pack logic reads it: every `use` line, and the three places
/// a top-level line can be anchored to when no other pack line is there.
#[derive(Debug, Default)]
pub(crate) struct Scan {
    pub uses: Vec<UseLine>,
    /// the `presets/estate-core.satz` line, active or commented
    pub core: Option<usize>,
    /// the closing brace of the top-level `params { … }`
    pub params_end: Option<usize>,
    /// the `estate …` line
    pub header: Option<usize>,
}

/// What `parse_use` reads off one line.
struct Parsed {
    written: String,
    alias: Option<String>,
    named: Option<String>,
    when: Option<String>,
    trailing: String,
}

/// `use "<path>" [as <key>] [named <name>] [when <param>] [// comment]` — `None` for
/// anything else.
fn parse_use(body: &str) -> Option<Parsed> {
    let rest = body.strip_prefix("use")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start().strip_prefix('"')?;
    let end = rest.find('"')?;
    let written = rest[..end].to_string();
    let mut tail = &rest[end + 1..];
    let mut trailing = String::new();
    if let Some(i) = tail.find("//") {
        trailing = tail[i..].trim_end().to_string();
        tail = &tail[..i];
    }
    let words: Vec<&str> = tail.split_whitespace().collect();
    let (mut alias, mut named, mut when) = (None, None, None);
    let mut i = 0;
    while i < words.len() {
        match (words[i], words.get(i + 1)) {
            ("as", Some(k)) => alias = Some(k.to_string()),
            ("named", Some(n)) => named = Some(n.to_string()),
            ("when", Some(p)) => when = Some(p.to_string()),
            _ => return None,
        }
        i += 2;
    }
    Some(Parsed { written, alias, named, when, trailing })
}

/// Every `use` line of `src`, with the blocks it sits in. Brace counting steps over
/// strings and `//` comments; a commented line is read, never counted.
pub(crate) fn scan(src: &str) -> Scan {
    let mut out = Scan::default();
    let mut stack: Vec<String> = Vec::new();
    let mut in_params = false;
    for (index, raw) in src.lines().enumerate() {
        let t = raw.trim_start();
        let indent = raw[..raw.len() - t.len()].to_string();
        if let Some(body) = t.strip_prefix("//") {
            if let Some(Parsed { written, alias, named, when, trailing }) = parse_use(body.trim_start()) {
                if written == CORE && stack.is_empty() {
                    out.core = Some(index);
                }
                out.uses.push(UseLine { index, written, commented: true, alias, named, when, blocks: stack.clone(), indent, trailing });
            }
            continue;
        }
        if stack.is_empty() && out.header.is_none() && t.starts_with("estate ") {
            out.header = Some(index);
        }
        if let Some(Parsed { written, alias, named, when, trailing }) = parse_use(t) {
            if written == CORE && stack.is_empty() {
                out.core = Some(index);
            }
            out.uses.push(UseLine { index, written, commented: false, alias, named, when, blocks: stack.clone(), indent, trailing });
        }
        // the braces of the code on this line
        let mut seg = String::new();
        let mut chars = t.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    while let Some(s) = chars.next() {
                        match s {
                            '\\' => {
                                chars.next();
                            }
                            '"' => break,
                            _ => {}
                        }
                    }
                    seg.push('"');
                }
                '/' if chars.peek() == Some(&'/') => break,
                '{' => {
                    let name = seg.trim().trim_matches('"').to_string();
                    if stack.is_empty() && name == "params" {
                        in_params = true;
                    }
                    stack.push(name);
                    seg.clear();
                }
                '}' => {
                    stack.pop();
                    if stack.is_empty() && in_params {
                        in_params = false;
                        out.params_end = Some(index);
                    }
                    seg.clear();
                }
                _ => seg.push(c),
            }
        }
    }
    out
}

const CORE: &str = "presets/estate-core.satz";

/// The graph node a written path names, and whether it names the node's `.local` fork.
fn node_of<'g>(graph: &'g PackGraph, written: &str) -> Option<(&'g Node, bool)> {
    if let Some(n) = graph.nodes.iter().find(|n| n.path == written) {
        return Some((n, false));
    }
    let base = format!("{}.satz", written.strip_suffix(".local.satz")?);
    graph.nodes.iter().find(|n| n.path == base).map(|n| (n, true))
}

/// Whether a line sits where the graph places its node. A line written by hand is the
/// estate's to place.
fn placed_right(n: &Node, l: &UseLine) -> bool {
    if n.by_hand.is_some() {
        return true;
    }
    match crate::template::place(n) {
        Place::Block(b) => l.blocks == [b],
        Place::Menu => l.blocks.is_empty(),
    }
}

// ---------------------------------------------------------------------------
// The library files the logic reads
// ---------------------------------------------------------------------------

/// The library files the pack logic reads beside the graph: every file that declares a
/// gate (for its default) and every pack that reads another pack's param (for the params
/// it reads it through).
pub(crate) struct Library {
    files: BTreeMap<String, File>,
}

impl Library {
    pub(crate) fn load(graph: &PackGraph, presets_dir: &Path) -> Result<Library, String> {
        let mut needed: BTreeSet<&str> = graph.nodes.iter().filter_map(|n| n.gate_declared_in.as_deref()).collect();
        needed.extend(graph.edges.iter().filter(|e| e.kind == EdgeKind::Data).map(|e| e.from.as_str()));
        let mut files = BTreeMap::new();
        for p in needed {
            let path = presets_dir.join(p.strip_prefix("presets/").unwrap_or(p));
            let text = crate::fsx::read_to_string(&path).map_err(|e| format!("{}: {} — the pack graph names it", path.display(), e))?;
            let file = satz_core::satz::parse(&text).map_err(|e| format!("{}:{}: {}", path.display(), e.line, e.msg))?;
            files.insert(p.to_string(), file);
        }
        // A `.local` fork carries its own notices — an estate that uses the fork is asked
        // what the fork says, which is what the transpile walks. One that does not read is
        // left out: the estate naming it does not transpile either, and the row then says
        // what the pristine pack carries.
        for n in &graph.nodes {
            let rel = n.path.strip_prefix("presets/").unwrap_or(&n.path);
            let fork = crate::presets::fork_sibling(Path::new(rel));
            let path = presets_dir.join(&fork);
            if !path.exists() {
                continue;
            }
            if let Ok(file) = crate::fsx::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| satz_core::satz::parse(&t).map_err(|e| e.msg)) {
                files.insert(format!("presets/{}", crate::fsx::slash(&fork)), file);
            }
        }
        Ok(Library { files })
    }
}

// ---------------------------------------------------------------------------
// The estate against the graph
// ---------------------------------------------------------------------------

/// One requirement of a pack: any one of `any_of` meets it.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct Requirement {
    /// `requires` (the map declares it), `data` (the pack reads a param the other declares)
    /// or `gate` (the other declares the param the pack is gated on)
    pub kind: &'static str,
    pub any_of: Vec<String>,
    /// the params that make a `data` or `gate` requirement
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<String>,
    /// one of `any_of` is on — or, for `data`, the estate binds what the pack would
    /// otherwise read from it
    pub met: bool,
}

pub(crate) struct View<'a> {
    graph: &'a PackGraph,
    lib: &'a Library,
    scan: Scan,
    /// the estate's own `params {}`
    own: BTreeMap<String, Value>,
}

impl<'a> View<'a> {
    pub(crate) fn new(graph: &'a PackGraph, lib: &'a Library, src: &str) -> Result<View<'a>, String> {
        let own = satz_core::satz::parse(src)
            .map_err(|e| format!("line {}: {}", e.line, e.msg))?
            .params
            .into_iter()
            .map(|(n, v, _)| (n, v))
            .collect();
        Ok(View { graph, lib, scan: scan(src), own })
    }

    fn node(&self, path: &str) -> Option<&'a Node> {
        self.graph.nodes.iter().find(|n| n.path == path)
    }

    /// The node's lines: the first active one, the first commented one.
    fn lines_of(&self, path: &str) -> (Option<&UseLine>, Option<&UseLine>) {
        // a named use of a preset is refused by the transpile (`compile_findings`): the
        // graph's line for a node is a flat one
        let named = |l: &&UseLine| l.named.is_none() && node_of(self.graph, &l.written).is_some_and(|(n, _)| n.path == path);
        let active = self.scan.uses.iter().filter(named).find(|l| !l.commented);
        let commented = self.scan.uses.iter().filter(named).find(|l| l.commented);
        (active, commented)
    }

    /// The value a param has in this estate, where it is a boolean: the estate's own
    /// binding, else the default of the library file that declares it — while that file
    /// is used. `None` when neither says.
    pub(crate) fn value(&self, param: &str) -> Option<bool> {
        self.value_at(param, 0)
    }

    fn value_at(&self, param: &str, depth: u8) -> Option<bool> {
        if depth > 32 {
            return None;
        }
        if let Some(v) = self.own.get(param) {
            return self.eval(v, depth);
        }
        let decl = self.graph.nodes.iter().find(|n| n.gate.as_deref() == Some(param))?.gate_declared_in.as_deref()?;
        if !self.deploys_at(decl, depth + 1) {
            return None;
        }
        let (_, v, _) = self.lib.files.get(decl)?.params.iter().find(|(n, _, _)| n == param)?;
        self.eval(v, depth + 1)
    }

    /// The estate's ANSWER to a gate: its own `params {}` binding, resolved. `None` while
    /// the estate binds nothing — the default in the map or in the declaring pack is what
    /// the library proposes, not what this estate decided, and the interview means the
    /// same thing by an answer. A scaffold-only estate answers nothing and every pack line is
    /// commented, which is the normal state and not a message.
    fn answered(&self, param: &str) -> Option<bool> {
        self.eval(self.own.get(param)?, 0)
    }

    fn eval(&self, v: &Value, depth: u8) -> Option<bool> {
        match v {
            Value::Bool(b) => Some(*b),
            Value::Ref(r) => self.value_at(r, depth + 1),
            _ => None,
        }
    }

    /// Whether the pack writes: its line is active, and its `when` — if it has one — holds.
    pub(crate) fn deploys(&self, path: &str) -> bool {
        self.deploys_at(path, 0)
    }

    fn deploys_at(&self, path: &str, depth: u8) -> bool {
        let Some(l) = self.lines_of(path).0 else { return false };
        match &l.when {
            None => true,
            Some(w) => self.value_at(w, depth + 1) == Some(true),
        }
    }

    /// The gate of `n` can be answered: the file declaring it is used.
    fn gate_exists(&self, n: &Node) -> bool {
        n.gate_declared_in.as_deref().is_some_and(|d| self.deploys(d))
    }

    /// What `n` needs, grouped: the map's `requires` are one requirement, each pack that
    /// declares its gate one, and the params it reads one per set of params.
    fn groups(&self, n: &Node) -> Vec<(&'static str, Vec<String>, Vec<String>)> {
        let from = |k: EdgeKind| self.graph.edges.iter().filter(move |e| e.from == n.path && e.kind == k);
        let mut out = Vec::new();
        let req: Vec<String> = from(EdgeKind::Requires).map(|e| e.to.clone()).collect();
        if !req.is_empty() {
            out.push(("requires", req, Vec::new()));
        }
        for e in from(EdgeKind::Gate) {
            out.push(("gate", vec![e.to.clone()], e.params.clone()));
        }
        // a gate the map declares: no pack edge says so, and the map has to be used for
        // `when <gate>` to transpile at all
        if let (Some(d), Some(g)) = (&n.gate_declared_in, &n.gate) {
            if d != &n.path && !from(EdgeKind::Gate).any(|e| &e.to == d) {
                out.push(("gate", vec![d.clone()], vec![g.clone()]));
            }
        }
        let mut data: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
        for e in from(EdgeKind::Data) {
            let mut p = e.params.clone();
            p.sort();
            data.entry(p).or_default().push(e.to.clone());
        }
        for (params, tos) in data {
            out.push(("data", tos, params));
        }
        out
    }

    /// A `data` requirement the estate meets itself: it binds the params the pack reads,
    /// or every param of the pack whose default reads them — the runner grant's
    /// `ci_runner_service_account` bound to a runner that lives in another estate.
    fn data_bound(&self, n: &Node, params: &[String]) -> bool {
        if params.iter().all(|p| self.own.contains_key(p)) {
            return true;
        }
        let readers = self.readers(n, params);
        !readers.is_empty() && readers.iter().all(|r| self.own.contains_key(r))
    }

    /// The params of pack `n` whose default reads `params`, when nothing else in the pack
    /// reads them: binding these in the estate meets the requirement. Empty when the pack
    /// reads `params` in a resource or an action too, where only the params themselves do.
    fn readers(&self, n: &Node, params: &[String]) -> Vec<String> {
        let Some(f) = self.lib.files.get(&n.path) else { return Vec::new() };
        let reads = |r: &crate::doc_packs::Refs| params.iter().any(|p| r.contains_key(p));
        let mut direct = crate::doc_packs::Refs::new();
        f.items.iter().for_each(|e| crate::doc_packs::refs_in_entry(e, &mut direct));
        // a local value is read where the pack writes it, so its reads are direct ones
        for (_, v, line) in &f.locals {
            crate::doc_packs::refs_in_value(v, *line, &mut direct);
        }
        for a in &f.actions {
            a.args.iter().chain(&a.execute_args).for_each(|p| crate::doc_packs::refs_in_str(p, a.line, &mut direct));
        }
        if reads(&direct) {
            return Vec::new();
        }
        f.params
            .iter()
            .filter(|(_, v, line)| {
                let mut r = crate::doc_packs::Refs::new();
                crate::doc_packs::refs_in_value(v, *line, &mut r);
                reads(&r)
            })
            .map(|(name, _, _)| name.clone())
            .collect()
    }

    fn requirements(&self, n: &Node, on: &dyn Fn(&str) -> bool) -> Vec<Requirement> {
        self.groups(n)
            .into_iter()
            .map(|(kind, any_of, params)| {
                // a gate the estate binds itself is answered, whether or not the pack that
                // asks it is used: `when <gate>` transpiles, and the line is on or off by it
                let gate_bound = kind == "gate" && !params.is_empty() && params.iter().all(|p| self.own.contains_key(p));
                let met = any_of.iter().any(|p| on(p)) || (kind == "data" && self.data_bound(n, &params)) || gate_bound;
                Requirement { kind, any_of, params, met }
            })
            .collect()
    }

    /// The sentence for a requirement `n` has and that is off — the same in the transpile's
    /// message, `packs`, and `add-preset`'s refusal.
    fn requirement_text(&self, n: &Node, r: &Requirement) -> String {
        let name = |p: &str| match self.node(p).and_then(|m| m.gate.clone()) {
            Some(g) => format!("`{}` (`{}`)", p, g),
            None => format!("`{}`", p),
        };
        let quoted = |ps: &[String]| ps.iter().map(|p| format!("`{}`", p)).collect::<Vec<_>>().join(", ");
        let reads = if r.kind == "data" {
            let readers = self.readers(n, &r.params);
            if readers.is_empty() {
                format!(" (it reads {})", quoted(&r.params))
            } else {
                format!(" (it reads {} through {}, which the estate may bind instead)", quoted(&r.params), quoted(&readers))
            }
        } else {
            String::new()
        };
        match r.any_of.as_slice() {
            [one] => format!("`{}` needs {}, which is off{}", n.path, name(one), reads),
            many => format!(
                "`{}` needs one of {}, and none is on{}",
                n.path,
                many.iter().map(|p| name(p)).collect::<Vec<_>>().join(", "),
                reads
            ),
        }
    }

    fn state(&self, n: &Node) -> (&'static str, Option<&UseLine>) {
        match self.lines_of(&n.path) {
            (Some(l), _) => {
                let fork = node_of(self.graph, &l.written).is_some_and(|(_, f)| f);
                let s = if n.gate.is_some() && l.when.is_none() {
                    "ungated"
                } else if !placed_right(n, l) {
                    "misplaced"
                } else if fork {
                    "forked"
                } else {
                    "active"
                };
                (s, Some(l))
            }
            (None, Some(l)) => ("commented", Some(l)),
            (None, None) => ("absent", None),
        }
    }

    // ---- messages ------------------------------------------------------------

    /// Two packs that exclude one another, both on: always an error, found before the
    /// fold, which would name the files instead of the decision.
    fn exclusion_findings(&self, label: &str, src: &str) -> Vec<(String, Finding)> {
        let mut clashes: Vec<(&Node, &Node, bool)> = Vec::new();
        let mut seen: BTreeSet<(&str, &str)> = BTreeSet::new();
        for e in self.graph.edges.iter().filter(|e| e.kind == EdgeKind::Excludes) {
            let (Some(a), Some(b)) = (self.node(&e.from), self.node(&e.to)) else { continue };
            if !seen.insert((a.path.as_str(), b.path.as_str())) || !self.deploys(&a.path) || !self.deploys(&b.path) {
                continue;
            }
            // a dry-run twin declares its edge to the enforcing pack
            let dry_run = e.source == Source::Declared;
            clashes.push((a, b, dry_run));
        }
        let mut out = Vec::new();
        for (a, b, dry_run) in clashes {
            let f = if dry_run {
                let (dry_gate, enforcing) = (a.gate.as_deref().unwrap_or_default(), b.gate.as_deref().unwrap_or_default());
                Finding::new(
                    Severity::Error,
                    Kind::DryRunConflict,
                    format!(
                        "`{}` and `{}` are both true — a dry run REPLACES enforcement while it measures.\n\
                         Switch one off: `{}` to size the control against this organization first, `{}` to enforce it now.",
                        enforcing, dry_gate, dry_gate, enforcing
                    ),
                )
                .in_group("controls asked to be measured and enforced at once")
                .maybe_at(label.to_string(), crate::findings::param_line(src, dry_gate))
            } else {
                Finding::new(
                    Severity::Error,
                    Kind::ExcludedPacks,
                    format!("`{}` and `{}` exclude one another and both are on — switch one off with `satz remove-preset`", a.path, b.path),
                )
                .in_group("pairs of packs that exclude one another, both on")
                .maybe_at(label.to_string(), self.lines_of(&a.path).0.map(|l| l.index as u32 + 1))
            };
            out.push((a.path.clone(), f));
        }
        out
    }

    /// The messages about each pack's line and what it needs, at the validation level.
    fn line_findings(&self, label: &str, estate_arg: &str, level: &str) -> Vec<(String, Finding)> {
        let Some(sev) = crate::findings::at_level(level) else { return Vec::new() };
        let at = |l: Option<&UseLine>| l.map(|l| l.index as u32 + 1);
        // (the pack, the sentence, the command that answers it, the line)
        type Row = (String, String, Option<String>, Option<u32>);
        let mut unadopted: Vec<Row> = Vec::new();
        let mut ungated: Vec<Row> = Vec::new();
        let mut needs: Vec<Row> = Vec::new();
        let on = |p: &str| self.deploys(p);
        for n in &self.graph.nodes {
            let (state, line) = self.state(n);
            // a gate the ESTATE answered yes with no line to switch on. The library's own
            // default is not an answer: a fresh skeleton uses the map, whose defaults
            // propose six packs, and every line is commented until after the bootstrap by design.
            if let (Some(g), true) = (&n.gate, n.order.is_some() && n.by_hand.is_none()) {
                if self.answered(g) == Some(true) && matches!(state, "commented" | "absent") {
                    let msg = if state == "commented" {
                        format!("`{}` is true and `{}` is still commented out — the command uncomments it", g, n.path)
                    } else {
                        format!("`{}` is true and this estate has no line for `{}` — the command writes it where the pack graph places it", g, n.path)
                    };
                    unadopted.push((n.path.clone(), msg, Some(format!("satz add-preset <estate> {}", n.path)), at(line)));
                }
            }
            if let ("ungated", Some(l), true) = (state, line, self.gate_exists(n)) {
                let g = n.gate.as_deref().unwrap_or_default();
                ungated.push((
                    n.path.clone(),
                    format!(
                        "`{}` is used without `when {}`, so a no to `{}` does not switch it off — write `{}` on that line and bind `{} = true` in this estate's own `params {{ }}`: the line puts the pack in the estate, and the binding keeps it there",
                        n.path, g, g, gated_line(l, g), g
                    ),
                    None,
                    at(line),
                ));
            }
            if self.deploys(&n.path) {
                for r in self.requirements(n, &on).iter().filter(|r| !r.met) {
                    // one pack meets it: that is the command. Several could: which is the
                    // operator's choice, and the sentence says so
                    let (text, fix) = match r.any_of.as_slice() {
                        [one] => (self.requirement_text(n, r), Some(format!("satz add-preset <estate> {}", one))),
                        _ => (format!("{} — `satz add-preset` one of them first", self.requirement_text(n, r)), None),
                    };
                    needs.push((n.path.clone(), text, fix, at(line)));
                }
            }
        }
        let mut out = Vec::new();
        let mut group = |items: Vec<Row>, kind: Kind, title: &str| {
            for (path, msg, fix, line) in items {
                let f = Finding::new(sev, kind, msg).in_group(title).maybe_at(label.to_string(), line);
                out.push((
                    path,
                    match fix {
                        Some(command) => f.fix_in(&command, estate_arg),
                        None => f,
                    },
                ));
            }
        };
        group(unadopted, Kind::UnadoptedPack, "packs this estate asks for but does not use — the answer is bound and nothing writes it");
        group(ungated, Kind::UngatedPack, "pack lines without their gate — a no does not switch them off");
        group(needs, Kind::PackRequirement, "packs on while a pack they need is off");
        out
    }

    // ---- the report ------------------------------------------------------------

    fn row(&self, n: &Node, findings: &[(String, Finding)]) -> PackRow {
        let on = |p: &str| self.deploys(p);
        let (state, line) = self.state(n);
        let default = match (&n.gate, &n.gate_declared_in) {
            (Some(g), Some(d)) => self
                .lib
                .files
                .get(d)
                .and_then(|f| f.params.iter().find(|(name, _, _)| name == g))
                .map(|(_, v, _)| crate::doc_packs::value_text(v)),
            _ => None,
        };
        let written = line.filter(|l| l.written != n.path).map(|l| l.written.clone());
        let gated_on = line.filter(|l| !l.commented).and_then(|l| l.when.clone()).filter(|w| Some(w) != n.gate.as_ref());
        PackRow {
            path: n.path.clone(),
            role: match n.role {
                Role::Core => "core",
                Role::Map => "map",
                Role::Pack => "pack",
            },
            gate: n.gate.clone(),
            gate_declared_in: n.gate_declared_in.clone(),
            answer: n.gate.as_ref().and_then(|g| self.own.get(g)).map(crate::doc_packs::value_text),
            default,
            value: n.gate.as_deref().and_then(|g| self.value(g)),
            line: state,
            at_line: line.map(|l| l.index + 1),
            written,
            gated_on,
            deploys: self.deploys(&n.path),
            requires: self.requirements(n, &on),
            required_by: self
                .graph
                .nodes
                .iter()
                .filter(|m| self.groups(m).iter().any(|(_, any, _)| any.contains(&n.path)))
                .map(|m| m.path.clone())
                .collect(),
            excludes: self.graph.excluded_by(&n.path).iter().map(|m| m.path.clone()).collect::<BTreeSet<_>>().into_iter().collect(),
            by_hand: n.by_hand.clone(),
            notices: self.notices(n, line),
            contributes: self.contributes(n, line),
            findings: findings.iter().filter(|(p, _)| p == &n.path).map(|(_, f)| f.message.clone()).collect(),
        }
    }

    /// What the file this estate uses for `n` adds to other packs' list params — its
    /// `.local` fork's where the line names one, the pack's own otherwise, as `notices`
    /// reads them.
    fn contributes(&self, n: &Node, line: Option<&UseLine>) -> Vec<Contributed> {
        let path = line.filter(|l| l.written != n.path).map(|l| l.written.as_str()).unwrap_or(&n.path);
        let Some(file) = self.lib.files.get(path).or_else(|| self.lib.files.get(&n.path)) else {
            return Vec::new();
        };
        file.params
            .iter()
            .filter_map(|(name, v, _)| satz_core::satz::contribution_target(name).map(|t| (t, v)))
            .map(|(param, v)| Contributed {
                param: param.to_string(),
                values: match v {
                    satz_core::satz::Value::List(items) => {
                        items.iter().map(|i| crate::doc_packs::value_text(i).trim_matches('"').to_string()).collect()
                    }
                    other => vec![crate::doc_packs::value_text(other)],
                },
            })
            .collect()
    }

    /// The notices of the file this estate uses for `n`: its `.local` fork's where the
    /// line names one and the fork was read, the pack's own otherwise.
    fn notices(&self, n: &Node, line: Option<&UseLine>) -> Vec<crate::notices::NoticeRow> {
        let ack = |param: &str| self.own.get(param).and_then(|v| self.eval(v, 0)) == Some(true);
        let fork = line.filter(|l| l.written != n.path).and_then(|l| self.lib.files.get(&l.written).map(|f| (l.written.clone(), f)));
        match fork {
            Some((path, f)) => f
                .notices
                .iter()
                .map(|x| crate::notices::NoticeRow {
                    param: x.param.clone(),
                    named: None,
                    pack: path.clone(),
                    text: x.text.clone(),
                    run: x.run.clone(),
                    severity: x.severity.to_string(),
                    acknowledged: ack(&x.param),
                })
                .collect(),
            None => n
                .notices
                .iter()
                .map(|x| crate::notices::NoticeRow {
                    param: x.param.clone(),
                    named: None,
                    pack: n.path.clone(),
                    text: x.text.clone(),
                    run: x.run.clone(),
                    severity: x.severity.clone(),
                    acknowledged: ack(&x.param),
                })
                .collect(),
        }
    }

    fn unmanaged(&self) -> Vec<Unmanaged> {
        self.scan
            .uses
            .iter()
            .filter(|l| !l.commented && node_of(self.graph, &l.written).is_none())
            .map(Unmanaged::of)
            .collect()
    }
}

/// The transpile's pack messages, in two halves: the exclusions, which stop the transpile
/// before the fold, and the rest. A library file the graph names that does not read is
/// one warning, never a stopped transpile.
pub(crate) fn compile_findings(
    graph: &PackGraph,
    presets_dir: &Path,
    label: &str,
    estate_arg: &str,
    src: &str,
    level: &str,
) -> (Vec<Finding>, Vec<Finding>) {
    let lib = match Library::load(graph, presets_dir) {
        Ok(l) => l,
        Err(e) => {
            return (Vec::new(), vec![Finding::new(Severity::Warning, Kind::UnadoptedPack, format!("{} — no pack line is checked against the pack graph", e))]);
        }
    };
    // The pack graph knows each preset once: a named use of one is a use the graph's
    // requirements and exclusions do not read yet, so it is refused rather than misread.
    if let Ok(file) = satz_core::satz::parse(src) {
        if let Some((n, path, line)) = satz_core::satz::named_uses(&file).into_iter().find(|(_, path, _)| node_of(graph, path).is_some()) {
            let msg = format!("use \"{}\" named {}: a named use of a preset of the library is not supported by the pack graph yet — the graph reads each preset once, and a named use is a pack used under a name, with params of its own. Use the preset without `named`", path, n);
            return (vec![Finding::new(Severity::Error, Kind::PackRequirement, msg).located(label.to_string(), line as u32)], Vec::new());
        }
    }
    let view = match View::new(graph, &lib, src) {
        Ok(v) => v,
        Err(e) => return (Vec::new(), vec![Finding::new(Severity::Warning, Kind::UnadoptedPack, format!("{}: {}", label, e))]),
    };
    // the pack each message is about becomes its subject: the half of its identity a
    // `[[silence]]` row names, and what `satz presets` groups by
    let strip = |v: Vec<(String, Finding)>| v.into_iter().map(|(path, f)| f.about(path)).collect();
    (strip(view.exclusion_findings(label, src)), strip(view.line_findings(label, estate_arg, level)))
}

/// A front-end refusal with what the pack graph has to add: an `unknown param` is most
/// often a pack whose provider is off, and the graph names it.
///
/// The hint rides in the typed error, so one refusal has one shape — `file` and `line`
/// survive for the messages in the editor, `satz_transpile_check` and satz-studio, which are
/// the readers that most need the line for exactly these refusals.
pub(crate) fn hinted(
    e: PipelineError,
    graph: &crate::pack_graph::Shipped,
    label: &str,
    estate_arg: &str,
    src: &str,
    level: &str,
) -> PipelineError {
    // an unanswered question is no param a pack that is off would declare
    if !e.unanswered.is_empty() {
        return e;
    }
    let hints = match graph {
        crate::pack_graph::Shipped::Graph(g, dir) => front_end_hints(g, dir, label, estate_arg, src, level),
        _ => Vec::new(),
    };
    if hints.is_empty() {
        return e;
    }
    PipelineError { msg: format!("{} — the pack graph: {}", e.msg, hints.join("; ")), ..e }
}

/// What the pack graph says about an estate whose front end failed: the requirements
/// that are off, which is usually why a param is unknown. Empty when it has nothing to add.
fn front_end_hints(graph: &PackGraph, presets_dir: &Path, label: &str, estate_arg: &str, src: &str, level: &str) -> Vec<String> {
    let Ok(lib) = Library::load(graph, presets_dir) else { return Vec::new() };
    let Ok(view) = View::new(graph, &lib, src) else { return Vec::new() };
    view.line_findings(label, estate_arg, level)
        .into_iter()
        .chain(view.exclusion_findings(label, src))
        .filter(|(_, f)| matches!(f.kind, Kind::PackRequirement | Kind::ExcludedPacks | Kind::DryRunConflict))
        .map(|(_, f)| match f.fix {
            Some(fix) => format!("{} — `{}`", f.message.replace('\n', " "), fix),
            None => f.message.replace('\n', " "),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// `satz presets`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct PackRow {
    /// as a `use` line names it: `presets/…`
    pub path: String,
    /// `core`, `map` or `pack`
    pub role: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate_declared_in: Option<String>,
    /// the estate's own binding of the gate, as written
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// the gate's default in the file that declares it, as written
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// what the gate is in this estate: the answer, else the default while the declaring
    /// file is used
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<bool>,
    /// `active`, `ungated` (active without `when <gate>`), `commented`, `absent`, `forked`
    /// (active, naming the `.local` fork) or `misplaced` (active outside the block the
    /// graph places it in)
    pub line: &'static str,
    /// the line's number, 1-based
    #[serde(rename = "at", skip_serializing_if = "Option::is_none")]
    pub at_line: Option<usize>,
    /// the path the line names when it is not the pack's own — its fork
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<String>,
    /// the param an active line is gated on when it is not the pack's gate
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gated_on: Option<String>,
    /// the pack writes: its line is active and its `when` holds
    pub deploys: bool,
    pub requires: Vec<Requirement>,
    /// the packs with a requirement this one meets
    pub required_by: Vec<String>,
    pub excludes: Vec<String>,
    /// the line is written by hand, never by satz; why
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_hand: Option<String>,
    /// what the pack asks to be run once it is on; open while it `deploys` and the notice
    /// is not `acknowledged`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<crate::notices::NoticeRow>,
    /// what the pack adds to another pack's list params while it creates resources — the entries
    /// beside the estate's own, so a reader sees which pack put each one there
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contributes: Vec<Contributed>,
    /// the transpile's messages about this pack
    pub findings: Vec<String>,
}

/// One pack's entries in another pack's list param.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct Contributed {
    /// the list param the entries are added to
    pub param: String,
    /// the entries, as the pack wrote them
    pub values: Vec<String>,
}

/// A `use` of a file the pack graph does not know.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct Unmanaged {
    pub path: String,
    #[serde(rename = "at")]
    pub at_line: usize,
    /// the name of a named use, `use "…" named <name>`: one pack line per use (ADR 0109);
    /// absent for a flat use
    #[serde(skip_serializing_if = "Option::is_none")]
    pub named: Option<String>,
}

impl Unmanaged {
    fn of(l: &UseLine) -> Unmanaged {
        Unmanaged { path: l.written.clone(), at_line: l.index + 1, named: l.named.clone() }
    }
}

/// Which kind of estate it is: an organization's estate, or a workload estate — one that reads
/// interface folders another estate wrote. What a workload estate was delegated is what those
/// folders export; satz does not sort it into kinds (ADR 0100).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum WorksIn {
    /// it uses no interface file: an organization's estate
    Organization,
    /// it uses interface files: a workload estate
    Workload,
}

/// Which kind of estate it is, from whether it uses interface files.
fn works_in(interfaces: &[Unmanaged]) -> WorksIn {
    if interfaces.is_empty() { WorksIn::Organization } else { WorksIn::Workload }
}

/// One interface file the estate uses, and what it says about who delegated: the organization's
/// estate that wrote it and the account and delegated resource it carries. Read from the file's own
/// static values; a value the file does not carry is absent.
#[derive(Debug, Clone, PartialEq, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct DelegatedBy {
    /// the interface file, as the estate's `use` line names it
    pub path: String,
    /// the interface's name
    pub interface: String,
    /// the name of the organization's estate that wrote the file
    pub estate: String,
    /// the organizations that estate manages, `organizations/<id>`
    pub organizations: Vec<String>,
    /// the organization's short name, when the file carries the core value
    #[serde(skip_serializing_if = "Option::is_none")]
    pub customer_shortname: Option<String>,
    /// the account the workload estates run as: a delegation's own interface carries it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estate_account: Option<String>,
    /// the estate account user group: the group whose members may act as that account
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estate_account_user_group: Option<String>,
    /// the delegation's infrastructure project, which the account's calls are billed to
    #[serde(skip_serializing_if = "Option::is_none")]
    pub infrastructure_project: Option<String>,
    /// the names of the values the file exports, as it writes them
    pub exports: Vec<String>,
}

/// What each used interface file says about who delegated, in the order the estate uses them.
fn delegated_by(estate: &Path, runtime: &ToolConfig, interfaces: &[Unmanaged]) -> Vec<DelegatedBy> {
    let load = crate::satz_loader(estate, &runtime.include_dirs);
    interfaces
        .iter()
        .filter_map(|u| {
            let file = load(&u.path).ok().and_then(|t| satz_core::satz::parse(&t).ok()).and_then(|f| f.interface_file)?;
            let text = |name: &str| file.outputs.iter().find(|o| o.name == name).and_then(|o| crate::interface::static_text(&o.value));
            Some(DelegatedBy {
                path: u.path.clone(),
                interface: file.name.clone(),
                estate: file.estate.clone(),
                organizations: file.organizations.clone(),
                customer_shortname: text("customer_shortname"),
                estate_account: text("estate_account"),
                estate_account_user_group: text("estate_account_user_group"),
                infrastructure_project: text("infrastructure_project_id"),
                exports: file.outputs.iter().map(|o| o.name.clone()).collect(),
            })
        })
        .collect()
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct PacksReport {
    pub estate: String,
    /// which kind of estate it is: an organization's estate or a workload estate
    pub works_in: WorksIn,
    /// why the report has no packs: the presets carry no pack graph
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// every node of the graph, in the graph's order
    pub packs: Vec<PackRow>,
    pub unmanaged: Vec<Unmanaged>,
    /// the interface files it reads from an organization's estate — no pack, and no pack
    /// graph's business
    pub interfaces: Vec<Unmanaged>,
    /// per used interface file, who delegated and what it carries: the organization's estate, the
    /// organization, the account, the delegated resource
    pub delegated_by: Vec<DelegatedBy>,
    /// the transpile's pack messages, as `transpile --check` prints them
    pub findings: Vec<Finding>,
}

/// The graph an estate command works from: an error when the presets carry none.
fn graph_for(runtime: &ToolConfig) -> Result<(PackGraph, PathBuf), BoxErr> {
    let dir = PathBuf::from(&runtime.presets_dir);
    match crate::pack_graph::read(&dir)? {
        Some(g) => Ok((g, dir)),
        None => Err(no_graph(&dir).into()),
    }
}

fn no_graph(dir: &Path) -> String {
    format!(
        "{} is not here, so no pack is known to this estate — `satz get-presets` fetches it",
        dir.join(crate::pack_graph::GRAPH_FILE).display()
    )
}

/// `satz presets <estate>`: every pack the graph offers, as this estate has it.
pub(crate) fn report(estate: &Path, runtime: &ToolConfig) -> Result<PacksReport, BoxErr> {
    let src = crate::fsx::read_to_string(estate)?;
    let label = estate.display().to_string();
    let dir = PathBuf::from(&runtime.presets_dir);
    let Some(graph) = crate::pack_graph::read(&dir)? else {
        // every `use` is one the graph does not know, because there is none
        let s = scan(&src);
        let (interfaces, unmanaged) = interface_files(estate, runtime, s.uses.iter().filter(|l| !l.commented).map(Unmanaged::of).collect());
        let works_in = works_in(&interfaces);
        let delegated_by = delegated_by(estate, runtime, &interfaces);
        return Ok(PacksReport { estate: label, works_in, note: Some(no_graph(&dir)), packs: Vec::new(), unmanaged, interfaces, delegated_by, findings: Vec::new() });
    };
    let lib = Library::load(&graph, &dir)?;
    let view = View::new(&graph, &lib, &src).map_err(|e| format!("{}: {}", label, e))?;
    let mut found = view.exclusion_findings(&label, &src);
    found.extend(view.line_findings(&label, &crate::estate_as_typed(estate, runtime), &runtime.validation_level));
    let mut nodes: Vec<&Node> = graph.nodes.iter().collect();
    nodes.sort_by_key(|n| (n.order.map(|o| o + 1).unwrap_or(0), n.path.clone()));
    let (interfaces, unmanaged) = interface_files(estate, runtime, view.unmanaged());
    Ok(PacksReport {
        estate: label,
        works_in: works_in(&interfaces),
        note: None,
        packs: nodes.iter().map(|n| view.row(n, &found)).collect(),
        unmanaged,
        delegated_by: delegated_by(estate, runtime, &interfaces),
        interfaces,
        // as the transpile reports them: the pack is the subject, the file is relative to
        // the estate's directory
        findings: found.into_iter().map(|(path, f)| crate::estate_relative_file(f.about(path), runtime.dir.as_deref())).collect(),
    })
}

/// The lines the graph does not know, split: those that use a generated interface file
/// (`interface "<name>"` as its header), and the rest. A file that does not read stays
/// with the rest — the transpile says why.
fn interface_files(estate: &Path, runtime: &ToolConfig, lines: Vec<Unmanaged>) -> (Vec<Unmanaged>, Vec<Unmanaged>) {
    let load = crate::satz_loader(estate, &runtime.include_dirs);
    lines.into_iter().partition(|u| {
        load(&u.path).ok().and_then(|t| satz_core::satz::parse(&t).ok()).is_some_and(|f| f.interface_file.is_some())
    })
}

pub(crate) fn render_text(r: &PacksReport, width: crate::findings::Width) -> String {
    let mut s = format!("packs — {}\n", r.estate);
    s.push_str(match r.works_in {
        WorksIn::Organization => "  kind: an organization's estate\n",
        WorksIn::Workload => "  kind: a workload estate\n",
    });
    for d in &r.delegated_by {
        let mut said = vec![format!("the estate `{}`", d.estate)];
        if let Some(a) = &d.estate_account {
            said.push(format!("estate account {}", a));
        }
        if !d.exports.is_empty() {
            said.push(format!("exports {}", d.exports.join(", ")));
        }
        s.push_str(&format!("  delegated by {} through `{}`\n", said.join(", "), d.interface));
    }
    if let Some(n) = &r.note {
        s.push_str(&format!("  {}\n", n));
    }
    for p in &r.packs {
        let choice = match (&p.gate, p.value) {
            (Some(g), v) => format!(
                "  {} = {}{}",
                g,
                v.map(|b| b.to_string()).unwrap_or_else(|| "—".into()),
                match (&p.answer, &p.default) {
                    (Some(_), _) => " (answered)".to_string(),
                    (None, Some(d)) => format!(" (default {})", d),
                    (None, None) => String::new(),
                }
            ),
            (None, _) => String::new(),
        };
        s.push_str(&format!(
            "\n{} {:<9} {}{}\n",
            if p.deploys { "✓" } else { "·" },
            p.line,
            p.path,
            p.at_line.map(|a| format!(":{}", a)).unwrap_or_default()
        ));
        if !choice.is_empty() {
            s.push_str(&format!("   {}\n", choice.trim_start()));
        }
        for q in &p.requires {
            s.push_str(&format!("    needs {}{}\n", q.any_of.join(" | "), if q.met { "" } else { "  — OFF" }));
        }
        // the map is needed by every pack it gates; the text says so once, not forty times
        if !p.required_by.is_empty() && p.role == "pack" {
            s.push_str(&format!("    needed by {}\n", p.required_by.join(", ")));
        }
        if let Some(h) = &p.by_hand {
            s.push_str(&format!("    written by hand: {}\n", h));
        }
        for n in &p.notices {
            let state = match (p.deploys, n.acknowledged) {
                (_, true) => "acknowledged",
                (true, false) => "OPEN",
                (false, false) => "when on",
            };
            s.push_str(&format!("    notice {} [{}] — run `{}`, then bind `{} = true`\n", state, n.severity, n.run, n.param));
        }
        for c in &p.contributes {
            s.push_str(&format!(
                "    {} {} — {}\n",
                if p.deploys { "contributes to" } else { "would contribute to" },
                c.param,
                c.values.join(", ")
            ));
        }
    }
    if !r.unmanaged.is_empty() {
        s.push_str("\nunmanaged — used here, unknown to the pack graph:\n");
        for u in &r.unmanaged {
            match &u.named {
                Some(n) => s.push_str(&format!("  {} named {} (line {})\n", u.path, n, u.at_line)),
                None => s.push_str(&format!("  {} (line {})\n", u.path, u.at_line)),
            }
        }
    }
    if !r.interfaces.is_empty() {
        s.push_str("\ninterfaces — the interface files it reads from an organization's estate:\n");
        for u in &r.interfaces {
            s.push_str(&format!("  {} (line {})\n", u.path, u.at_line));
        }
    }
    if !r.findings.is_empty() {
        s.push_str("\nfindings:\n\n");
        s.push_str(&crate::findings::lay_out(&r.findings, crate::findings::Shown::All, width));
    }
    s
}

pub(crate) fn render_markdown(r: &PacksReport) -> String {
    let cell = |t: &str| t.replace('|', "\\|").replace('\n', " ");
    let mut s = format!("# Packs — {}\n\n", cell(&r.estate));
    if let Some(n) = &r.note {
        s.push_str(&format!("{}\n\n", n));
    }
    if !r.packs.is_empty() {
        s.push_str("| Pack | Gate | Answer | Default | Line | Creates | Needs | Needed by |\n|---|---|---|---|---|---|---|---|\n");
        for p in &r.packs {
            let needs: Vec<String> =
                p.requires.iter().map(|q| format!("{}{}", q.any_of.join(" or "), if q.met { "" } else { " (off)" })).collect();
            s.push_str(&format!(
                "| `{}` | {} | {} | {} | {}{} | {} | {} | {} |\n",
                p.path,
                p.gate.as_deref().map(|g| format!("`{}`", g)).unwrap_or_default(),
                cell(p.answer.as_deref().unwrap_or("")),
                cell(p.default.as_deref().unwrap_or("")),
                p.line,
                p.at_line.map(|a| format!(" (line {})", a)).unwrap_or_default(),
                if p.deploys { "yes" } else { "no" },
                cell(&needs.join("; ")),
                cell(&p.required_by.join(", ")),
            ));
        }
    }
    let open: Vec<&crate::notices::NoticeRow> =
        r.packs.iter().filter(|p| p.deploys).flat_map(|p| p.notices.iter().filter(|n| !n.acknowledged)).collect();
    if !open.is_empty() {
        s.push_str("\n## Open notices\n\n");
        for n in open {
            s.push_str(&format!(
                "- `{}` ({}): {} Run `{}`, then bind `{} = true`.\n",
                n.pack,
                n.severity,
                cell(&n.text),
                n.run,
                n.param
            ));
        }
    }
    if !r.unmanaged.is_empty() {
        s.push_str("\n## Unmanaged\n\n");
        for u in &r.unmanaged {
            match &u.named {
                Some(n) => s.push_str(&format!("- `{}` named `{}` (line {})\n", u.path, n, u.at_line)),
                None => s.push_str(&format!("- `{}` (line {})\n", u.path, u.at_line)),
            }
        }
    }
    if !r.interfaces.is_empty() {
        s.push_str("\n## Interfaces\n\n");
        for u in &r.interfaces {
            s.push_str(&format!("- `{}` (line {})\n", u.path, u.at_line));
        }
    }
    if !r.findings.is_empty() {
        s.push_str("\n## Messages\n\n");
        for f in &r.findings {
            match &f.fix {
                Some(fix) => s.push_str(&format!("- {} Fix: `{}`\n", cell(&f.message), fix)),
                None => s.push_str(&format!("- {}\n", cell(&f.message))),
            }
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Writing lines
// ---------------------------------------------------------------------------

fn lines_vec(src: &str) -> Vec<&str> {
    src.split_inclusive('\n').collect()
}

/// `text` (whole lines, each ending in `\n`) inserted before line `at`, 0-based; at the
/// end when `at` is past the last line.
fn insert_before(src: &str, at: usize, text: &str) -> String {
    let lines = lines_vec(src);
    let mut out = String::with_capacity(src.len() + text.len() + 1);
    for l in &lines[..at.min(lines.len())] {
        out.push_str(l);
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(text);
    for l in &lines[at.min(lines.len())..] {
        out.push_str(l);
    }
    out
}

fn replace_line(src: &str, at: usize, line: &str) -> String {
    let mut out = String::with_capacity(src.len() + line.len());
    for (i, l) in lines_vec(src).into_iter().enumerate() {
        if i == at {
            out.push_str(line);
            if l.ends_with('\n') {
                out.push('\n');
            }
        } else {
            out.push_str(l);
        }
    }
    out
}

fn active_line(path: &str, gate: Option<&str>) -> String {
    match gate {
        None => format!("use \"{}\"", path),
        Some(g) => format!("use \"{}\" when {}", path, g),
    }
}

/// Where `n`'s line goes in `src`, by the graph's order: after the line of the pack
/// before it in the same place, else before the one after it, else where the place
/// starts — inside the map of its type, or after the estate-core line (or, in an estate
/// without one, after the top-level `params`).
/// Returns the new text and the line's number, 1-based.
pub(crate) fn place_line(src: &str, graph: &PackGraph, n: &Node, commented: bool) -> (String, usize) {
    let s = scan(src);
    let text = if commented {
        crate::template::pack_line(&n.path, n.gate.as_deref())
    } else {
        active_line(&n.path, n.gate.as_deref())
    };
    let phase = n.phase.as_deref().filter(|p| !p.trim().is_empty());
    let place = crate::template::place(n);
    let order = n.order.unwrap_or(usize::MAX);
    let neighbours: Vec<(usize, &UseLine)> = s
        .uses
        .iter()
        .filter_map(|l| {
            let (m, _) = node_of(graph, &l.written)?;
            let o = m.order.filter(|_| m.by_hand.is_none() && m.path != n.path)?;
            (crate::template::place(m) == place && placed_right(m, l)).then_some((o, l))
        })
        .collect();
    let prev = neighbours.iter().filter(|(o, _)| *o < order).max_by_key(|(o, l)| (*o, l.index));
    let next = neighbours.iter().filter(|(o, _)| *o > order).min_by_key(|(o, l)| (*o, l.index));
    let block = |indent: &str, lead: bool, tail: bool| {
        let mut b = String::new();
        if lead && phase.is_some() {
            b.push('\n');
        }
        if let Some(p) = phase {
            b.push_str(&crate::template::phase_comment(p, indent));
        }
        b.push_str(indent);
        b.push_str(&text);
        b.push('\n');
        if tail && phase.is_some() {
            b.push('\n');
        }
        b
    };
    let out = if let Some((_, p)) = prev {
        insert_before(src, p.index + 1, &block(&p.indent, true, false))
    } else if let Some((_, nx)) = next {
        // above the comment lines that head the next line
        let lines = lines_vec(src);
        let mut at = nx.index;
        while at > 0 {
            let t = lines[at - 1].trim_start();
            if t.starts_with("//") && parse_use(t.trim_start_matches('/').trim_start()).is_none() {
                at -= 1;
            } else {
                break;
            }
        }
        insert_before(src, at, &block(&nx.indent, false, true))
    } else {
        match place {
            Place::Block(b) => crate::template::insert_into_map(src, b, &text, phase.unwrap_or(""))
                .unwrap_or_else(|| crate::template::append_map(src, b, &text, phase.unwrap_or(""))),
            Place::Menu => {
                let at = s.core.or(s.params_end).or(s.header).map(|i| i + 1).unwrap_or(0);
                let mut b = String::from("\n");
                b.push_str(&block("", false, false));
                insert_before(src, at, &b)
            }
        }
    };
    let at = scan(&out)
        .uses
        .iter()
        .find(|l| l.written == n.path && l.commented == commented)
        .map(|l| l.index + 1)
        .unwrap_or(0);
    (out, at)
}

/// What a switch did to one line.
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct LineEdit {
    pub path: String,
    /// 1-based, in the file as written
    #[serde(rename = "at")]
    pub at_line: usize,
    /// `uncommented` or `written`
    pub edit: &'static str,
}

/// Make `n`'s line active: nothing when it is, uncomment it — gated on its own gate —
/// when it is commented out, write it where the graph places it when it is absent.
///
/// A commented line that stands where the pack is not used — inside a folder's or a
/// project's body, where an estate written before that was refused keeps its commented
/// lines — is refused, naming the move: uncommented there, it is a `use` the transpile
/// refuses, and satz does not move an estate's lines for it.
pub(crate) fn line_on(src: &str, graph: &PackGraph, n: &Node) -> Result<(String, Option<LineEdit>), String> {
    let s = scan(src);
    let named = |l: &&UseLine| l.named.is_none() && node_of(graph, &l.written).is_some_and(|(m, _)| m.path == n.path);
    if s.uses.iter().filter(named).any(|l| !l.commented) {
        return Ok((src.to_string(), None));
    }
    if let Some(c) = s.uses.iter().filter(named).find(|l| l.commented) {
        if !placed_right(n, c) {
            let whence = match crate::template::place(n) {
                Place::Menu => "at the top level of the file".to_string(),
                Place::Block(b) => format!("in `{}`", b),
            };
            return Err(format!(
                "`{}`'s line (line {}) is commented inside `{}`, and a pack is used {} — move the \
                 commented line there, then switch the pack on",
                n.path,
                c.index + 1,
                c.blocks.join("."),
                whence
            ));
        }
        let mut line = format!("{}use \"{}\"", c.indent, c.written);
        if let Some(a) = &c.alias {
            line.push_str(&format!(" as {}", a));
        }
        if let Some(w) = n.gate.as_ref().or(c.when.as_ref()) {
            line.push_str(&format!(" when {}", w));
        }
        if !c.trailing.is_empty() {
            line.push_str(&format!("  {}", c.trailing));
        }
        let out = replace_line(src, c.index, &line);
        return Ok((out, Some(LineEdit { path: n.path.clone(), at_line: c.index + 1, edit: "uncommented" })));
    }
    let (out, at) = place_line(src, graph, n, false);
    Ok((out, Some(LineEdit { path: n.path.clone(), at_line: at, edit: "written" })))
}

/// What stops a yes to `gate` in `src`: each requirement of a pack on that gate that is
/// off — the refusal `satz add-preset` gives without `--with-requirements`, so an answer and a
/// switch refuse the same estate. Empty when nothing stops it.
pub(crate) fn unmet_for_gate(graph: &PackGraph, presets_dir: &Path, src: &str, gate: &str) -> Result<Vec<String>, String> {
    let lib = Library::load(graph, presets_dir).map_err(|e| e.to_string())?;
    let view = View::new(graph, &lib, src)?;
    let mut out = Vec::new();
    for n in graph.lines().into_iter().filter(|n| n.gate.as_deref() == Some(gate)) {
        let on = |p: &str| view.deploys(p) || p == n.path;
        for r in view.requirements(n, &on).into_iter().filter(|r| !r.met) {
            out.push(format!("{} — `satz add-preset` it first", view.requirement_text(n, &r)));
        }
    }
    out.dedup();
    Ok(out)
}

/// The lines a gate answered yes switches on: every pack on that gate whose line satz
/// writes. The interview's yes goes through here.
pub(crate) fn gate_on(src: &str, graph: &PackGraph, gate: &str) -> Result<(String, Vec<LineEdit>), String> {
    let mut out = src.to_string();
    let mut edits = Vec::new();
    for n in graph.lines().into_iter().filter(|n| n.gate.as_deref() == Some(gate)) {
        let (next, edit) = line_on(&out, graph, n)?;
        out = next;
        edits.extend(edit);
    }
    Ok((out, edits))
}

// ---------------------------------------------------------------------------
// `satz add-preset` and `satz remove-preset`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct Bound {
    pub param: String,
    pub value: bool,
}

/// What `add-preset` or `remove-preset` changed.
#[derive(Debug, Clone, Default, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct PackChange {
    pub estate: String,
    /// `add` or `remove`
    pub action: &'static str,
    /// the packs switched, requirements and dependents included
    pub switched: Vec<String>,
    pub bound: Vec<Bound>,
    pub lines: Vec<LineEdit>,
    /// what the switch left as it is, and why
    pub left: Vec<String>,
    /// the questions the switch opened: the estate has to answer them now
    pub opened: Vec<String>,
    /// the notices the switch opened: the command each pack names, to run now, and the
    /// param that acknowledges it
    pub notices: Vec<crate::notices::NoticeRow>,
    /// what the packs the switch turned on add to other packs' list params — an external
    /// principal added to the CIS baseline's `allowed_policy_member_subjects`, for one
    pub contributes: Vec<ContributionRow>,
}

/// One pack's entries in another pack's list param, as the transpile merges them.
#[derive(Debug, Clone, PartialEq, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct ContributionRow {
    /// the file that contributes, as the `use` that reached it names it
    pub pack: String,
    /// the list param the entries are added to
    pub param: String,
    /// the entries, resolved
    pub values: Vec<String>,
    /// false when no file this estate uses declares `param`: the entries reach nothing
    pub applied: bool,
}

/// Every contribution of the packs this estate uses, from the transpile's own
/// schema-free walk.
pub(crate) fn contributions(estate: &Path, runtime: &ToolConfig) -> Result<Vec<ContributionRow>, String> {
    let src = crate::fsx::read_to_string(estate).map_err(|e| format!("{}: {}", estate.display(), e))?;
    let load = crate::questions::loader(estate, runtime);
    let records = satz_core::pipeline::estate_contributions(&estate.display().to_string(), &src, &load)
        .map_err(|e| format!("{}:{}: {}", e.file, e.line, e.msg))?;
    Ok(records
        .into_iter()
        .map(|c| ContributionRow { pack: c.file, param: c.param, values: c.values, applied: c.applied })
        .collect())
}

/// The contributions present `after` that were not `before`: what a switch just added.
pub(crate) fn contributed(before: &[ContributionRow], after: &[ContributionRow]) -> Vec<ContributionRow> {
    after.iter().filter(|c| !before.contains(c)).cloned().collect()
}

/// The contributions a switch added, one line each — empty when there are none.
pub(crate) fn render_contributions(rows: &[ContributionRow]) -> String {
    rows.iter()
        .map(|c| {
            format!(
                "  {} {} {}: {}\n",
                c.pack,
                if c.applied { "contributes to" } else { "would contribute to (nothing here declares it)" },
                c.param,
                c.values.join(", ")
            )
        })
        .collect()
}

/// The nodes `arg` names: one pack by path (`presets/…`, the path without `presets/`,
/// or its fork), or every pack on a gate.
fn resolve<'g>(graph: &'g PackGraph, arg: &str) -> Result<Vec<&'g Node>, String> {
    let as_path = if arg.starts_with("presets/") { arg.to_string() } else { format!("presets/{}", arg) };
    if let Some((n, _)) = node_of(graph, arg).or_else(|| node_of(graph, &as_path)) {
        return Ok(vec![n]);
    }
    let on_gate: Vec<&Node> = graph.nodes.iter().filter(|n| n.gate.as_deref() == Some(arg)).collect();
    if on_gate.is_empty() {
        return Err(format!("`{}` is neither a pack the pack graph offers nor a gate — `satz presets <estate>` lists both", arg));
    }
    Ok(on_gate)
}

/// A preset of the library is switched by its one flat line: a line that uses one of
/// `nodes` under a name is refused, naming it. No preset says `multiple`, the word a pack
/// says to be used several times (ADR 0109), so the transpile refuses such a line too.
fn refuse_named_line(s: &Scan, graph: &PackGraph, nodes: &[&Node], command: &str, arg: &str) -> Result<(), String> {
    for n in nodes {
        if let Some(l) = s.uses.iter().find(|l| l.named.is_some() && node_of(graph, &l.written).is_some_and(|(m, _)| m.path == n.path)) {
            return Err(format!(
                "{} {}: line {} uses `{}` named {} — a preset of the library is used once, by one line without `named`: no preset says `multiple`, the word a pack says to be used several times. Write `use \"{}\"` on that line, then switch it",
                command,
                arg,
                l.index + 1,
                l.written,
                l.named.as_deref().unwrap_or_default(),
                l.written
            ));
        }
    }
    Ok(())
}

/// The estate written, transpiled, and restored when the transpile refuses: an edit that
/// leaves the estate broken is never left behind (ADR 0023's rule). A question still open
/// is no break: a pack switched on brings questions the interview asks next.
fn write_proven(estate: &Path, before: &str, after: &str, tool: &ToolConfig, runtime: &ToolConfig) -> Result<(), BoxErr> {
    crate::fsx::write_edited_satz(estate, before, after)?;
    if let Err(e) = crate::pipeline_b_compile(estate, tool, &crate::leaving_questions_open(runtime), crate::PrerequisiteFindings::Quiet, crate::FindingsOutput::Silent) {
        return Err(match crate::fsx::write_verbatim(estate, before) {
            Ok(()) => format!("the edited estate does not transpile — {} restored:\n{}", estate.display(), e).into(),
            Err(w) => format!("the edited estate does not transpile ({}) — and restoring {} failed: {}", e, estate.display(), w).into(),
        });
    }
    Ok(())
}

/// `satz add-preset <estate> <gate|path>`.
pub(crate) fn add(estate: &Path, tool: &ToolConfig, runtime: &ToolConfig, arg: &str, with_requirements: bool) -> Result<PackChange, BoxErr> {
    let (graph, dir) = graph_for(runtime)?;
    let lib = Library::load(&graph, &dir)?;
    let before = crate::fsx::read_to_string(estate)?;
    let view = View::new(&graph, &lib, &before).map_err(|e| format!("{}: {}", estate.display(), e))?;
    let mut targets = resolve(&graph, arg)?;
    refuse_named_line(&view.scan, &graph, &targets, "add-preset", arg)?;
    for n in &targets {
        match n.role {
            Role::Core => return Err(format!("`{}` is the bootstrap pack every estate starts with — it is not switched", n.path).into()),
            Role::Map | Role::Pack => {}
        }
    }
    if targets.len() > 1 {
        targets.retain(|n| n.by_hand.is_none());
    }
    if let [n] = targets.as_slice() {
        if let Some(why) = &n.by_hand {
            return Err(format!("`{}`'s line is written by hand, never by satz: {}", n.path, why).into());
        }
    }

    // the plan: requirements first, then the packs asked for, then what follows them
    let mut plan: Vec<&Node> = Vec::new();
    let mut refusals: Vec<String> = Vec::new();
    fn close<'g>(
        view: &View<'g>,
        n: &'g Node,
        with: bool,
        plan: &mut Vec<&'g Node>,
        refusals: &mut Vec<String>,
        depth: u8,
    ) {
        if plan.iter().any(|p| p.path == n.path) || depth > 16 {
            return;
        }
        let planned: Vec<String> = plan.iter().map(|p| p.path.clone()).collect();
        let on = |p: &str| view.deploys(p) || planned.iter().any(|q| q == p) || p == n.path;
        for r in view.requirements(n, &on).into_iter().filter(|r| !r.met) {
            match (with, r.any_of.as_slice()) {
                (true, [one]) => match view.node(one) {
                    Some(m) => close(view, m, with, plan, refusals, depth + 1),
                    None => refusals.push(view.requirement_text(n, &r)),
                },
                (true, _) => refusals.push(format!("{} — which one is a decision: add-preset it first", view.requirement_text(n, &r))),
                (false, _) => refusals.push(format!("{} — `satz add-preset` it first", view.requirement_text(n, &r))),
            }
        }
        plan.push(n);
    }
    for n in &targets {
        close(&view, n, with_requirements, &mut plan, &mut refusals, 0);
    }
    // the packs whose gate follows one being switched on come with it, unless the estate
    // decided them itself
    let mut left = Vec::new();
    let mut children: Vec<&Node> = Vec::new();
    for n in graph.lines() {
        let Some(f) = &n.follows else { continue };
        if !plan.iter().any(|p| p.gate.as_ref() == Some(f)) || plan.iter().any(|p| p.path == n.path) {
            continue;
        }
        let g = n.gate.as_deref().unwrap_or_default();
        if view.own.contains_key(g) {
            left.push(format!("`{}` stays as `{}` binds it — it follows `{}` only while unbound", n.path, g, f));
        } else {
            children.push(n);
        }
    }
    for c in children {
        close(&view, c, with_requirements, &mut plan, &mut refusals, 0);
    }
    for n in &plan {
        for x in graph.excluded_by(&n.path) {
            if view.deploys(&x.path) && !plan.iter().any(|p| p.path == x.path) {
                refusals.push(format!("`{}` excludes `{}`, which is on — `satz remove-preset` it first", n.path, x.path));
            }
        }
    }
    if !refusals.is_empty() {
        refusals.dedup();
        let hint = if with_requirements { "" } else { "\n  `--with-requirements` switches a requirement on too, where there is one to choose" };
        return Err(format!("add-preset {}: refused, nothing written:\n  {}{}", arg, refusals.join("\n  "), hint).into());
    }

    // the questions as they stand, for the choices and for what opens
    let rows = crate::questions::questions_report(estate, runtime)?;
    let asked: BTreeSet<String> = rows.questions.iter().filter(|q| q.state != "not-applicable").map(|q| q.subject.clone()).collect();
    let open_before = crate::notices::open(estate, runtime)?;
    let contributed_before = contributions(estate, runtime)?;
    let mut change = PackChange { estate: estate.display().to_string(), action: "add", left, ..PackChange::default() };
    let mut src = before.clone();
    let yes = serde_yaml::Value::Bool(true);
    for n in &plan {
        let following = n.follows.as_ref().is_some_and(|f| plan.iter().any(|p| p.gate.as_ref() == Some(f)));
        if let (Some(g), false) = (&n.gate, following) {
            if view.own.get(g) != Some(&Value::Bool(true)) && !change.bound.iter().any(|b| &b.param == g) {
                let oneof = rows.questions.iter().find(|q| q.kind == "oneof" && q.options.iter().any(|o| &o.param == g));
                src = match oneof {
                    Some(row) => crate::interview::answer(&src, row, &serde_yaml::Value::String(g.clone()), None)?,
                    None => crate::interview::bind(&src, g, &yes)?,
                };
                change.bound.push(Bound { param: g.clone(), value: true });
                if let Some(row) = oneof {
                    for o in row.options.iter().filter(|o| &o.param != g) {
                        change.bound.push(Bound { param: o.param.clone(), value: false });
                    }
                }
            }
        }
        let (next, edit) = line_on(&src, &graph, n)?;
        src = next;
        change.lines.extend(edit);
        change.switched.push(n.path.clone());
    }
    if src == before {
        change.left.push("already on — nothing to write".to_string());
        return Ok(change);
    }
    write_proven(estate, &before, &src, tool, runtime)?;
    // the line numbers as written: a later line moves an earlier edit
    let s = scan(&crate::fsx::read_to_string(estate)?);
    for e in &mut change.lines {
        if let Some(l) = s.uses.iter().find(|l| !l.commented && node_of(&graph, &l.written).is_some_and(|(m, _)| m.path == e.path)) {
            e.at_line = l.index + 1;
        }
    }
    let after = crate::questions::questions_report(estate, runtime)?;
    change.opened = after.questions.iter().filter(|q| q.state == "unanswered" && !asked.contains(&q.subject)).map(|q| q.subject.clone()).collect();
    change.notices = crate::notices::opened(&open_before, &crate::notices::open(estate, runtime)?);
    change.contributes = contributed(&contributed_before, &contributions(estate, runtime)?);
    Ok(change)
}

/// `satz remove-preset <estate> <gate|path>`: the gate bound false, the line left as it
/// is — a gated line with a false gate creates nothing.
pub(crate) fn remove(estate: &Path, tool: &ToolConfig, runtime: &ToolConfig, arg: &str, cascade: bool) -> Result<PackChange, BoxErr> {
    let (graph, dir) = graph_for(runtime)?;
    let lib = Library::load(&graph, &dir)?;
    let before = crate::fsx::read_to_string(estate)?;
    let view = View::new(&graph, &lib, &before).map_err(|e| format!("{}: {}", estate.display(), e))?;
    let named = resolve(&graph, arg)?;
    refuse_named_line(&view.scan, &graph, &named, "remove-preset", arg)?;
    let mut off: Vec<&Node> = Vec::new();
    for n in named {
        let Some(g) = &n.gate else {
            return Err(format!("`{}` has no gate, so nothing switches it off", n.path).into());
        };
        // one gate switches every pack on it
        for m in graph.nodes.iter().filter(|m| m.gate.as_ref() == Some(g)) {
            if !off.iter().any(|o| o.path == m.path) {
                off.push(m);
            }
        }
    }
    let followers = |off: &Vec<&Node>| -> Vec<&Node> {
        graph
            .nodes
            .iter()
            .filter(|m| {
                m.follows.as_ref().is_some_and(|f| off.iter().any(|o| o.gate.as_ref() == Some(f)))
                    && !m.gate.as_ref().is_some_and(|g| view.own.contains_key(g))
                    && !off.iter().any(|o| o.path == m.path)
            })
            .collect()
    };
    let mut refusals = Vec::new();
    loop {
        let more = followers(&off);
        off.extend(more);
        let gone: Vec<String> = off.iter().map(|o| o.path.clone()).collect();
        let on = |p: &str| view.deploys(p) && !gone.iter().any(|g| g == p);
        let mut dependents: Vec<&Node> = Vec::new();
        for m in graph.nodes.iter().filter(|m| on(&m.path)) {
            for r in view.requirements(m, &on).into_iter().filter(|r| !r.met) {
                let Some(t) = r.any_of.iter().find(|p| gone.contains(p)) else { continue };
                if cascade {
                    if !dependents.iter().any(|d| d.path == m.path) {
                        dependents.push(m);
                    }
                } else {
                    let tg = view.node(t).and_then(|n| n.gate.clone()).map(|g| format!(" (`{}`)", g)).unwrap_or_default();
                    refusals.push(format!("`{}` needs `{}`{}, which this would switch off — `--cascade` switches `{}` off too", m.path, t, tg, m.path));
                }
            }
        }
        if dependents.is_empty() {
            break;
        }
        for d in dependents {
            if d.gate.is_none() {
                refusals.push(format!("`{}` needs what this switches off and has no gate to switch it off with", d.path));
            } else {
                off.push(d);
            }
        }
        if !refusals.is_empty() {
            break;
        }
    }
    // a false gate stops a pack only through a line gated on it
    for n in &off {
        let (Some(l), Some(g)) = (view.lines_of(&n.path).0, &n.gate) else { continue };
        match &l.when {
            None => refusals.push(format!(
                "`{}` is used without `when {}` at line {}, so binding `{}` false does not switch it off — write `{}` there first",
                n.path, g, l.index + 1, g, gated_line(l, g)
            )),
            Some(w) if w != g && !off.iter().any(|o| o.gate.as_ref() == Some(w)) => refusals.push(format!(
                "`{}` is gated on `{}`, not `{}`, at line {}, so binding `{}` false does not switch it off — write `when {}` there first",
                n.path, w, g, l.index + 1, g, g
            )),
            Some(_) => {}
        }
    }
    if !refusals.is_empty() {
        refusals.dedup();
        return Err(format!("remove-preset {}: refused, nothing written:\n  {}", arg, refusals.join("\n  ")).into());
    }
    let mut change = PackChange { estate: estate.display().to_string(), action: "remove", ..PackChange::default() };
    let mut src = before.clone();
    let no = serde_yaml::Value::Bool(false);
    let gates: Vec<&str> = off.iter().filter_map(|n| n.gate.as_deref()).collect();
    for n in &off {
        change.switched.push(n.path.clone());
        let Some(g) = &n.gate else { continue };
        // a gate that follows one bound false here goes with it, bound or not
        let follows_off = n.follows.as_deref().is_some_and(|f| gates.contains(&f)) && !view.own.contains_key(g);
        if follows_off || change.bound.iter().any(|b| &b.param == g) {
            continue;
        }
        if view.own.get(g) == Some(&Value::Bool(false)) {
            continue;
        }
        src = crate::interview::bind(&src, g, &no)?;
        change.bound.push(Bound { param: g.clone(), value: false });
    }
    if src == before {
        change.left.push("already off — nothing to write".to_string());
        return Ok(change);
    }
    write_proven(estate, &before, &src, tool, runtime)?;
    Ok(change)
}

pub(crate) fn render_change(c: &PackChange) -> String {
    let mut s = format!("{}-pack — {}\n", c.action, c.estate);
    for b in &c.bound {
        s.push_str(&format!("  bound {} = {}\n", b.param, b.value));
    }
    for l in &c.lines {
        s.push_str(&format!("  {} line {}: {}\n", l.edit, l.at_line, l.path));
    }
    for l in &c.left {
        s.push_str(&format!("  {}\n", l));
    }
    if !c.opened.is_empty() {
        s.push_str(&format!(
            "  {} question(s) opened: {}\n  next: satz interview {}\n",
            c.opened.len(),
            c.opened.join(", "),
            c.estate
        ));
    }
    s.push_str(&crate::notices::render(&c.notices));
    s.push_str(&render_contributions(&c.contributes));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> PackGraph {
        crate::template::tests::shipped()
    }

    fn lib(g: &PackGraph) -> Library {
        Library::load(g, &Path::new(env!("CARGO_MANIFEST_DIR")).join("presets")).expect("the shipped library loads")
    }

    fn messages(src: &str) -> Vec<String> {
        let g = graph();
        let (a, b) = compile_findings(&g, &Path::new(env!("CARGO_MANIFEST_DIR")).join("presets"), "e.satz", "e.satz", src, "warn");
        a.into_iter().chain(b).map(|f| f.message).collect()
    }

    const HEAD: &str = "estate e\n\nparams {\n  x = 1\n}\n\nuse \"presets/estate-core.satz\"\nuse \"presets/estate-map.satz\"\n";

    #[test]
    fn the_scanner_reads_lines_blocks_and_anchors() {
        let src = "estate e\n\nparams {\n  a = \"{b}\"\n}\n\n// use \"presets/estate-core.satz\"\ngoogle_folder {\n  infra_folder {\n    display_name = \"x { y\"\n    use \"presets/p.satz\" when g  // note\n  }\n}\n";
        let s = scan(src);
        assert_eq!((s.header, s.params_end, s.core), (Some(0), Some(4), Some(6)));
        let l = s.uses.iter().find(|l| l.written == "presets/p.satz").unwrap();
        assert_eq!(l.blocks, vec!["google_folder".to_string(), "infra_folder".to_string()]);
        assert_eq!((l.when.as_deref(), l.trailing.as_str(), l.commented), (Some("g"), "// note", false));
    }

    /// A named use is a pack line of its own (ADR 0109): the scanner reads its name beside
    /// the path, the report lists one row per use with it, and a graph line is never one.
    #[test]
    fn a_named_use_is_a_line_per_use_with_its_name() {
        let src = format!("{}use \"packs/vm.satz\" named web\nuse \"packs/vm.satz\" named db when want_db  // db\nuse \"packs/vm.satz\"\n", HEAD.replace("x = 1", "want_db = true"));
        let s = scan(&src);
        let vm: Vec<(Option<&str>, Option<&str>, &str)> =
            s.uses.iter().filter(|l| l.written == "packs/vm.satz").map(|l| (l.named.as_deref(), l.when.as_deref(), l.trailing.as_str())).collect();
        assert_eq!(vm, [(Some("web"), None, ""), (Some("db"), Some("want_db"), "// db"), (None, None, "")]);
        let g = graph();
        let lib = lib(&g);
        let view = View::new(&g, &lib, &src).unwrap();
        let rows: Vec<(String, Option<String>)> = view.unmanaged().into_iter().map(|u| (u.path, u.named)).collect();
        assert_eq!(
            rows,
            [("packs/vm.satz".to_string(), Some("web".to_string())), ("packs/vm.satz".to_string(), Some("db".to_string())), ("packs/vm.satz".to_string(), None)]
        );
        let json = serde_json::to_value(view.unmanaged()).unwrap();
        assert_eq!(json[0]["named"], "web");
        assert!(json[2].get("named").is_none(), "a flat line carries no `named`: {}", json[2]);
    }

    /// `add-preset` and `remove-preset` switch a preset by its one flat line: a line that
    /// uses the preset under a name is refused, saying why; every other named use leaves
    /// them be.
    #[test]
    fn a_switch_refuses_a_named_line_of_a_preset() {
        let g = graph();
        let src = format!("{}use \"presets/organization-budget.satz\" named team when use_budget\nuse \"packs/vm.satz\" named web\n", HEAD);
        let s = scan(&src);
        let n = resolve(&g, "presets/organization-budget.satz").unwrap();
        let e = refuse_named_line(&s, &g, &n, "add-preset", "presets/organization-budget.satz").unwrap_err();
        assert!(e.contains("uses `presets/organization-budget.satz` named team"), "{e}");
        assert!(e.contains("no preset says `multiple`"), "{e}");
        let other = resolve(&g, "presets/estate-map.satz").unwrap();
        assert!(refuse_named_line(&s, &g, &other, "add-preset", "presets/estate-map.satz").is_ok(), "a named use of another pack is no line of this preset");
    }

    /// `use interface` names an interface, not a pack: the scanner reads no line from it,
    /// the transpile reports no unmanaged pack for it, and switching a gate on leaves it be.
    #[test]
    fn a_use_interface_line_is_no_pack_line() {
        let block = "\ninterface \"team-a\" {\n  use interface \"network\" when use_budget\n  use interface [\"dns\", \"logs\"]\n}\n";
        let src = format!("{}{}", HEAD.replace("x = 1", "use_budget = false"), block);
        assert!(scan(&src).uses.iter().all(|l| !l.written.contains("network") && !l.written.contains("dns")), "{:?}", scan(&src).uses);
        assert!(parse_use("use interface \"network\"").is_none());
        assert!(messages(&src).iter().all(|m| !m.contains("network") && !m.contains("interface")), "{:?}", messages(&src));
        let on = src.replace("use_budget = false", "use_budget = true");
        let (out, _) = gate_on(&on, &graph(), "use_budget").unwrap();
        assert!(out.contains(block), "{}", out);
        assert!(out.contains("use \"presets/organization-budget.satz\" when use_budget"), "{}", out);
    }

    #[test]
    fn a_gate_reads_the_estate_then_the_default_of_a_used_declaring_file() {
        let g = graph();
        let l = lib(&g);
        let with_map = format!("{}use \"presets/integrations/microsoft-sentinel.satz\" when use_sentinel\n", HEAD.replace("x = 1", "use_sentinel = true"));
        let v = View::new(&g, &l, &with_map).unwrap();
        assert_eq!(v.value("use_sentinel"), Some(true));
        // follows: the log fragment's gate defaults to use_sentinel by reference
        assert_eq!(v.value("use_sentinel_auditlogs"), Some(true));
        let no_map = "estate e\n\nparams {\n  x = 1\n}\n";
        assert_eq!(View::new(&g, &l, no_map).unwrap().value("use_sentinel"), None, "the map is not used, so its default says nothing");
    }

    #[test]
    fn a_pack_answered_for_but_commented_out_or_absent_is_found() {
        let src = format!("{}// use \"presets/organization-budget.satz\" when use_budget\n", HEAD.replace("x = 1", "use_budget = true"));
        let m = messages(&src);
        assert!(m.iter().any(|m| m.contains("use_budget") && m.contains("still commented out")), "{m:?}");
        let src = HEAD.replace("x = 1", "use_budget = true");
        assert!(messages(&src).iter().any(|m| m.contains("has no line for `presets/organization-budget.satz`")));
        // the fork is the pack
        let src = format!("{}use \"presets/organization-budget.local.satz\" when use_budget\n", HEAD.replace("x = 1", "use_budget = true"));
        assert!(messages(&src).iter().all(|m| !m.contains("organization-budget")), "{:?}", messages(&src));
    }

    /// A scaffold-only estate uses the map and answers nothing: the map's own defaults propose
    /// six packs and every line is commented, which is the state `satz init` writes. The
    /// transpile says nothing about it — at `validation_level = "error"` too — and starts
    /// once this estate binds the answer itself.
    #[test]
    fn a_library_default_is_not_the_estate_s_answer() {
        let skeleton = format!("{}// use \"presets/cis/CIS-GCP-Foundation-4.0.satz\" when use_cis_baseline\n", HEAD);
        let m = messages(&skeleton);
        assert!(m.iter().all(|m| !m.contains("still commented out")), "{m:?}");
        assert_eq!(
            View::new(&graph(), &lib(&graph()), &skeleton).unwrap().value("use_cis_baseline"),
            Some(true),
            "the map's default is still what the pack reads; only the message changes"
        );
        let answered = skeleton.replace("x = 1", "use_cis_baseline = true");
        assert!(
            messages(&answered).iter().any(|m| m.contains("use_cis_baseline") && m.contains("still commented out")),
            "{:?}",
            messages(&answered)
        );
    }

    /// The pack graph's hint rides in the typed error, so the LSP, `satz_transpile_check`
    /// and satz-studio keep the line of exactly the refusals the graph explains.
    #[test]
    fn a_hinted_front_end_refusal_keeps_its_file_and_line() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("presets");
        let shipped = crate::pack_graph::Shipped::Graph(graph(), dir);
        let head = HEAD.replace("x = 1", "use_billing_permissions = true\n  security_model_s1 = false\n  security_model_s2 = false");
        let src = format!("{}use \"presets/billing-account-permissions.satz\" when use_billing_permissions\n", head);
        let err = || PipelineError { file: "e.satz".to_string(), line: 42, msg: "unknown param `iac_admins_group`".to_string(), unanswered: Vec::new() };
        let h = hinted(err(), &shipped, "e.satz", "e.satz", &src, "warn");
        assert_eq!((h.file.as_str(), h.line), ("e.satz", 42));
        assert!(h.msg.starts_with("unknown param `iac_admins_group` — the pack graph: "), "{}", h.msg);
        assert!(h.msg.contains("security-group-models"), "{}", h.msg);
        // nothing to add: the refusal travels untouched
        let quiet = hinted(err(), &shipped, "e.satz", "e.satz", HEAD, "warn");
        assert_eq!(quiet.msg, "unknown param `iac_admins_group`");
    }

    #[test]
    fn a_model_answered_for_with_no_line_is_found() {
        let head = HEAD.replace("x = 1", "security_model_s1 = true\n  security_model_s2 = false");
        let with_line = format!("{}use \"presets/security-group-models/s1-security-groups.satz\" when security_model_s1\n", head);
        assert!(messages(&with_line).iter().all(|m| !m.contains("s1-security-groups")), "{:?}", messages(&with_line));
        let without = messages(&head);
        assert!(without.iter().any(|m| m.contains("s1-security-groups.satz")), "{without:?}");
    }

    #[test]
    fn an_ungated_line_is_found_only_where_its_gate_exists() {
        let src = format!("{}use \"presets/organization-budget.satz\"\n", HEAD.replace("x = 1", "use_budget = false"));
        assert!(messages(&src).iter().any(|m| m.contains("without `when use_budget`")), "{:?}", messages(&src));
        // the message states the edit: no command writes the `when`
        let edit = "write `use \"presets/organization-budget.satz\" when use_budget` on that line and bind `use_budget = true`";
        assert!(messages(&src).iter().any(|m| m.contains(edit) && !m.contains("merge-presets")), "{:?}", messages(&src));
        let no_map = "estate e\n\nparams {\n  x = 1\n}\n\nuse \"presets/organization-budget.satz\"\n";
        assert!(messages(no_map).iter().all(|m| !m.contains("without `when")), "without the map a no is not possible");
    }

    #[test]
    fn a_requirement_that_is_off_is_found_and_the_estate_can_meet_a_data_one_itself() {
        let billing = format!(
            "{}use \"presets/billing-account-permissions.satz\" when use_billing_permissions\n",
            HEAD.replace("x = 1", "use_billing_permissions = true")
        );
        let m = messages(&billing);
        assert!(m.iter().any(|m| m.contains("billing-account-permissions.satz` needs one of") && m.contains("none is on")), "{m:?}");
        // the runner grant, with the runner in another estate
        let g = graph();
        let l = lib(&g);
        let grant = "presets/ci/verification-runner-grant.satz";
        let src = format!(
            "{}use \"{}\" when use_verification_runner_grant\n",
            HEAD.replace("x = 1", "use_verification_runner_grant = true\n  ci_runner_service_account = \"r@example.com\""),
            grant
        );
        let v = View::new(&g, &l, &src).unwrap();
        let n = v.node(grant).unwrap();
        assert!(v.requirements(n, &|p| v.deploys(p)).iter().all(|r| r.met), "a bound reader meets the data requirement");
        let src = format!("{}use \"{}\" when use_verification_runner_grant\n", HEAD.replace("x = 1", "use_verification_runner_grant = true"), grant);
        let v = View::new(&g, &l, &src).unwrap();
        assert!(v.requirements(v.node(grant).unwrap(), &|p| v.deploys(p)).iter().any(|r| !r.met && r.kind == "data"));
    }

    #[test]
    fn a_dry_run_and_its_enforcing_pack_both_on_is_the_dry_run_error() {
        let src = format!(
            "{}use \"presets/cis/CIS-GCP-Foundation-4.0.satz\" when use_cis_baseline\nuse \"presets/cis/cloud-sql.satz\" when cis_cloud_sql_hardening\nuse \"presets/cis/cloud-sql-dry-run.satz\" when cis_cloud_sql_hardening_dry_run\n",
            HEAD.replace("x = 1", "use_cis_baseline = true\n  cis_cloud_sql_hardening = true\n  cis_cloud_sql_hardening_dry_run = true")
        );
        let g = graph();
        let (stop, _) = compile_findings(&g, &Path::new(env!("CARGO_MANIFEST_DIR")).join("presets"), "e.satz", "e.satz", &src, "warn");
        assert_eq!(stop.len(), 1, "{stop:?}");
        assert_eq!(stop[0].kind, Kind::DryRunConflict);
        assert!(stop[0].message.contains("REPLACES enforcement"), "{}", stop[0].message);
    }

    #[test]
    fn a_line_goes_where_the_graph_orders_it() {
        let g = graph();
        let node = |p: &str| g.nodes.iter().find(|n| n.path == p).unwrap();
        // an imported estate: no estate-core line, a folder of its own, no pack line at all
        let src = "estate e\n\nparams {\n  x = 1\n}\n\ngoogle_folder {\n  infra_folder {\n    display_name = \"Infra\"\n  }\n}\n";
        let (with_map, at) = place_line(src, &g, node("presets/estate-map.satz"), false);
        let map_at = with_map.lines().position(|l| l.contains("estate-map.satz")).unwrap();
        let folder_at = with_map.lines().position(|l| l.starts_with("google_folder")).unwrap();
        assert!(map_at < folder_at, "the map goes above the estate's own blocks:\n{with_map}");
        assert_eq!(at, map_at + 1);
        // the alerts after the logsink, whichever is written first, and both at the top level
        let (a, _) = place_line(&with_map, &g, node("presets/monitoring/organization-cis-log-alerts-central.satz"), false);
        let (b, _) = place_line(&a, &g, node("presets/monitoring/organization-audit-logsink.satz"), false);
        let sink = b.lines().position(|l| l.contains("organization-audit-logsink")).unwrap();
        let alerts = b.lines().position(|l| l.contains("organization-cis-log-alerts-central")).unwrap();
        assert!(sink < alerts, "{b}");
        let s = scan(&b);
        assert!(s.uses.iter().all(|l| l.blocks.is_empty()), "every line satz writes stands at the top level:\n{b}");
        // a bare list's line goes inside the map of its type, written whole where the
        // estate has none
        let (c, _) = place_line(&b, &g, node("presets/essential-contacts-organization.satz"), true);
        assert!(c.contains("google_essential_contacts_contact {\n  // use \"presets/essential-contacts-organization.satz\""), "{c}");
        assert_eq!(scan(&c).uses.iter().filter(|l| l.blocks == ["google_essential_contacts_contact"]).count(), 1, "{c}");
        // an estate with no block at all takes every line just the same
        let bare = "estate e\n\nparams {\n  x = 1\n}\n";
        let (d, _) = place_line(bare, &g, node("presets/monitoring/organization-audit-logsink.satz"), false);
        assert!(scan(&d).uses.iter().any(|l| l.written.contains("organization-audit-logsink") && l.blocks.is_empty()), "{d}");
    }

    #[test]
    fn a_yes_uncomments_its_line_by_path_and_gates_it_on_its_own_gate() {
        let g = graph();
        let src = "  // use \"presets/ci/verification-runner-grant.satz\" when use_verification_runner  // hosted\n";
        let (out, edits) = gate_on(src, &g, "use_verification_runner_grant").unwrap();
        assert_eq!(out, "  use \"presets/ci/verification-runner-grant.satz\" when use_verification_runner_grant  // hosted\n");
        assert_eq!(edits.len(), 1);
        // the runner's own yes does not touch the grant's line
        let (same, none) = gate_on(src, &g, "use_verification_runner").unwrap();
        assert!(none.iter().all(|e| e.path != "presets/ci/verification-runner-grant.satz"));
        assert!(same.contains("// use \"presets/ci/verification-runner-grant.satz\""));
    }

    /// An estate written before a pack's `use` was refused inside a folder keeps its commented
    /// line there; uncommented where it stands it is a `use` the transpile refuses. The yes is
    /// refused and names the move — satz does not move the estate's line.
    #[test]
    fn a_commented_line_inside_a_folder_is_refused_naming_the_move() {
        let g = graph();
        let src = "google_folder {\n  infra {\n    // use \"presets/ci/verification-runner-grant.satz\" when use_verification_runner_grant\n  }\n}\n";
        let e = gate_on(src, &g, "use_verification_runner_grant").unwrap_err();
        assert!(e.contains("line 3") && e.contains("commented inside `google_folder.infra`"), "{e}");
        assert!(e.contains("at the top level of the file"), "{e}");
    }
}
