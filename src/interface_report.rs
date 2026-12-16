//! `satz interfaces`: what the estate publishes, as a report — every export with the
//! interface it stands in, whether a project reads it as a literal, a lookup or a map, what
//! it names and what may be attached to it, and every interface with what it uses. It is
//! read off the same transpile `transpile` runs, so it says what the next transpile writes to
//! `interfaces/outgoing/`. satz-studio reads the json form.

use serde::Serialize;

use crate::interface::{How, Interface};
use satz_core::pipeline::{ResolvedExport, ResolvedInterface, ResolvedRequest};

#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct InterfacesReport {
    pub estate: String,
    /// every export, core ones first, then each interface's in declaration order
    pub exports: Vec<ExportRow>,
    /// every declared interface; `core` is not one — the core exports are the ones with
    /// no `interface`
    pub interfaces: Vec<InterfaceRow>,
    /// every list param an `entries` statement declares: what a team may add to it, and
    /// the shape of an entry
    pub list_params: Vec<RequestRow>,
}

#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct RequestRow {
    /// the list param a contribution adds to, `contributes_<param>`; a named use's list is
    /// named as the estate binds it, `web.event_topics`, and takes no contribution
    pub param: String,
    /// the named use whose list this is (ADR 0109); absent for a list of the flat namespace
    #[serde(skip_serializing_if = "Option::is_none")]
    pub named: Option<String>,
    pub key: String,
    pub fields: Vec<String>,
    /// per field, the regular expression its whole value matches
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub patterns: std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// the entries the list holds now
    pub entries: usize,
    /// those entries, each with its fields — the defaults filled in, contributions included
    pub rows: Vec<serde_json::Value>,
    /// per field, the value an entry without it takes
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub defaults: std::collections::BTreeMap<String, serde_json::Value>,
    /// per field, the field of the same entry whose value an entry without it takes
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub field_defaults: std::collections::BTreeMap<String, String>,
    /// per field, the template `satz add-entry` fills it from when it is not given
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub generated: std::collections::BTreeMap<String, String>,
    pub file: String,
    pub line: usize,
}

#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct ExportRow {
    pub name: String,
    /// the interface it stands in; `None` for a core export, which every interface carries
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
    /// `static` (a literal), `lookup` (a data source a project's plan reads) or `map`
    /// (`all <type>`, keyed by label)
    pub how: &'static str,
    /// what a project's module holds: the literal, or the data source expression
    pub value: String,
    /// `all <type>`: the type
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all: Option<String>,
    /// the estate's resources it names, by address
    pub targets: Vec<String>,
    /// the attachment types a project may create against it
    pub attach: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// where it is declared
    pub file: String,
    pub line: usize,
}

#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct InterfaceRow {
    pub name: String,
    /// in the library every project's folder carries: marked `common`, or declared in a pack
    /// outside an `each` and outside a named use
    pub common: bool,
    /// the interfaces its module also carries, directly or through another
    pub uses: Vec<String>,
    /// its own exports
    pub exports: usize,
    pub file: String,
    pub line: usize,
    /// the named use whose interface this is, `name` being `<use>-<interface>` (ADR 0109);
    /// absent for an interface of the flat namespace
    #[serde(skip_serializing_if = "Option::is_none")]
    pub named: Option<String>,
}

/// The report of a transpiled estate. `interface` is `None` when the estate exports nothing.
pub(crate) fn report(estate: &str, interface: Option<&Interface>, declared: &[ResolvedExport], interfaces: &[ResolvedInterface], requests: &[ResolvedRequest]) -> InterfacesReport {
    let at = |i: &Option<String>, name: &str| declared.iter().find(|d| &d.interface == i && d.name == name).map(|d| (d.file.clone(), d.line)).unwrap_or_default();
    let exports = interface
        .map(|i| {
            i.outputs
                .iter()
                .map(|o| {
                    let (file, line) = at(&o.interface, &o.name);
                    ExportRow {
                        name: o.name.clone(),
                        interface: o.interface.clone(),
                        how: match (&o.all, &o.how) {
                            (Some(_), _) => "map",
                            (None, How::Static(_)) => "static",
                            (None, How::Lookup(_)) => "lookup",
                        },
                        value: o.module_value.clone(),
                        all: o.all.clone(),
                        targets: o.targets.clone(),
                        attach: o.attach.clone(),
                        description: o.description.clone(),
                        file,
                        line,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let interfaces = interfaces
        .iter()
        .map(|d| InterfaceRow {
            name: d.name.clone(),
            common: d.common,
            uses: d.uses.clone(),
            exports: declared.iter().filter(|x| x.interface.as_deref() == Some(d.name.as_str())).count(),
            file: d.file.clone(),
            line: d.line,
            named: d.named.clone(),
        })
        .collect();
    let requests = requests
        .iter()
        .map(|r| RequestRow {
            param: r.param.clone(),
            named: r.named.clone(),
            key: r.key.clone(),
            fields: r.fields.clone(),
            patterns: r.patterns.iter().cloned().collect(),
            description: r.description.clone(),
            entries: r.entries.len(),
            rows: r.entries.iter().filter_map(|e| serde_json::to_value(e).ok()).collect(),
            defaults: r.defaults.iter().filter_map(|(f, v)| serde_json::to_value(v).ok().map(|v| (f.clone(), v))).collect(),
            field_defaults: r.field_defaults.iter().cloned().collect(),
            generated: r.generated.iter().cloned().collect(),
            file: r.file.clone(),
            line: r.line,
        })
        .collect();
    InterfacesReport { estate: estate.to_string(), exports, interfaces, list_params: requests }
}

/// The README section every interface of the estate carries: what a project may ask the
/// estate for, and how. Empty when the estate declares no list a request adds to: a named
/// use's list takes no request, the estate binds it.
pub(crate) fn requests_readme(requests: &[ResolvedRequest]) -> String {
    let requests: Vec<&ResolvedRequest> = requests.iter().filter(|r| r.named.is_none()).collect();
    if requests.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n## What you may request\n\n");
    s.push_str("A change the estate makes for you is an entry in one of its lists. Write the entries in a file of your\n");
    s.push_str("own — `params { contributes_<param> = [ { … } ] }` — check it with `satz check-request <file>` against\n");
    s.push_str("a checkout of the estate, and hand it to the estate's repository as a pull request: the review of that\n");
    s.push_str("pull request is the change's approval, and the estate's apply makes it.\n\n");
    s.push_str("| List | Key | Fields | What an entry is |\n|---|---|---|---|\n");
    for r in requests {
        s.push_str(&format!(
            "| `{}` | `{}` | {} | {} |\n",
            r.param,
            r.key,
            fields_cell(&r.fields, &r.patterns),
            r.description.as_deref().unwrap_or("").replace('|', "\\|")
        ));
    }
    s
}

/// A list's fields as a markdown table cell, each with the pattern its value
/// matches when the list sets one.
pub(crate) fn fields_cell(fields: &[String], patterns: &[(String, String)]) -> String {
    fields
        .iter()
        .map(|f| match patterns.iter().find(|(p, _)| p == f) {
            Some((_, re)) => format!("`{}` matching `{}`", f, re.replace('|', "\\|")),
            None => format!("`{}`", f),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The report for a person: the core exports, then each interface with its own.
pub(crate) fn render_text(r: &InterfacesReport) -> String {
    let row = |e: &ExportRow| {
        let mut s = format!("  {:<28} {:<7} {}", e.name, e.how, e.value);
        if !e.attach.is_empty() {
            s.push_str(&format!("  attach {}", e.attach.join(", ")));
        }
        s.push('\n');
        s
    };
    let mut s = format!("estate {}\n", r.estate);
    for q in &r.list_params {
        let fields = q.fields.iter().map(|f| match q.patterns.get(f) {
            Some(re) => format!("{} ~ {}", f, re),
            None => f.clone(),
        });
        s.push_str(&format!(
            "entries {} (key `{}`, fields {}) — {} entr{}  {}:{}\n",
            q.param,
            q.key,
            fields.collect::<Vec<_>>().join(", "),
            q.entries,
            if q.entries == 1 { "y" } else { "ies" },
            q.file,
            q.line
        ));
    }
    if r.exports.is_empty() {
        s.push_str("\nno export — the estate publishes nothing to a project\n");
        return s;
    }
    s.push_str("\ncore — every interface carries these\n");
    for e in r.exports.iter().filter(|e| e.interface.is_none()) {
        s.push_str(&row(e));
    }
    for i in &r.interfaces {
        let mut head = format!("\ninterface {}", i.name);
        if i.common {
            head.push_str(" (common)");
        }
        if let Some(n) = &i.named {
            head.push_str(&format!(" (named use {})", n));
        }
        if !i.uses.is_empty() {
            head.push_str(&format!(" — uses {}", i.uses.join(", ")));
        }
        s.push_str(&format!("{}  {}:{}\n", head, i.file, i.line));
        for e in r.exports.iter().filter(|e| e.interface.as_deref() == Some(i.name.as_str())) {
            s.push_str(&row(e));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(param: &str, named: Option<&str>) -> ResolvedRequest {
        ResolvedRequest {
            param: param.into(),
            key: "name".into(),
            fields: vec!["name".into()],
            patterns: Vec::new(),
            defaults: Vec::new(),
            field_defaults: Vec::new(),
            generated: Vec::new(),
            description: Some("An archive bucket".into()),
            entries: vec![serde_yaml::Value::Mapping([("name".into(), "old".into())].into_iter().collect())],
            file: "showcase-bucket.satz".into(),
            line: 1,
            named: named.map(str::to_string),
        }
    }

    /// A named use's list is reported by the name the estate binds, with its use; a flat
    /// list carries no `named`. A named use's list takes no request, so no README offers it.
    #[test]
    fn a_named_use_s_list_is_reported_dotted_and_offered_to_no_request() {
        let lists = [list("event_topics", None), list("reports.bucket_archives", Some("reports"))];
        let r = report("showcase", None, &[], &[], &lists);
        let json = serde_json::to_value(&r).unwrap();
        let rows = json["list_params"].as_array().unwrap();
        assert_eq!(rows[1]["param"], "reports.bucket_archives");
        assert_eq!(rows[1]["named"], "reports");
        assert!(rows[0].get("named").is_none(), "{}", rows[0]);
        let readme = requests_readme(&lists);
        assert!(readme.contains("`event_topics`") && !readme.contains("bucket_archives"), "{}", readme);
        assert!(requests_readme(&lists[1..]).is_empty());
    }
}
