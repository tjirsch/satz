//! `satz add-entry`, `satz set-entry` and `satz remove-entry`: one entry of a list a pack
//! declares with `entries` added, changed or removed. The declaration says what an entry is —
//! its key, its fields, a pattern per field, the value a field takes when left out — and that
//! is all this writer knows: it handles a delegation, a delegated project, a subnet or a budget
//! alike, and a pack that declares a new kind of entry needs nothing here (ADR 0093). The
//! entry is written in the estate's own `params {}`, text surgery as every other writer of a
//! param, and the estate is transpiled before the file is kept.

use std::path::Path;

use rmcp::schemars;
use satz_core::pipeline::ResolvedRequest;

use crate::ToolConfig;

/// What `add-entry` did.
#[derive(Debug, serde::Serialize, schemars::JsonSchema, PartialEq)]
pub(crate) struct EntryAdded {
    pub estate: String,
    /// the list param the entry was added to
    pub list: String,
    /// the value of the entry's key field
    pub key: String,
    /// the entry as it stands in the file
    pub entry: String,
    /// how many entries the list holds now, contributions included
    pub entries: usize,
}

/// What `set-entry` did.
#[derive(Debug, serde::Serialize, schemars::JsonSchema, PartialEq)]
pub(crate) struct EntrySet {
    pub estate: String,
    /// the list param the entry is in
    pub list: String,
    /// the value of the entry's key field, after the change
    pub key: String,
    /// the key the entry had, when `--rename` changed it
    pub previous_key: Option<String>,
    /// the fields given a value, in the declaration's order
    pub set: Vec<String>,
    /// the fields removed from the entry, which now take the declaration's default
    pub unset: Vec<String>,
    /// the entry as it stands in the file
    pub entry: String,
    /// how many entries the list holds now, contributions included
    pub entries: usize,
}

/// What `remove-entry` did.
#[derive(Debug, serde::Serialize, schemars::JsonSchema, PartialEq)]
pub(crate) struct EntryRemoved {
    pub estate: String,
    /// the list param the entry was removed from
    pub list: String,
    /// the value of the removed entry's key field
    pub key: String,
    /// the entry as it stood in the file
    pub entry: String,
    /// how many entries the list holds now, contributions included
    pub entries: usize,
}

/// One `field=value` as typed: the declaration decides what kind of value it is — its
/// default, else the value the field holds now (`like`).
fn typed(request: &ResolvedRequest, field: &str, text: &str, now: Option<&serde_yaml::Value>) -> Result<serde_yaml::Value, String> {
    let like = request.defaults.iter().find(|(f, _)| f == field).map(|(_, v)| v).or(now);
    match like {
        Some(serde_yaml::Value::Sequence(_)) => Ok(serde_yaml::Value::Sequence(
            text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|s| serde_yaml::Value::String(s.to_string())).collect(),
        )),
        Some(serde_yaml::Value::Bool(_)) => match text {
            "true" => Ok(serde_yaml::Value::Bool(true)),
            "false" => Ok(serde_yaml::Value::Bool(false)),
            other => Err(format!("`{}` is `true` or `false` — got `{}`", field, other)),
        },
        Some(serde_yaml::Value::Number(_)) => text
            .parse::<i64>()
            .map(|n| serde_yaml::Value::Number(n.into()))
            .map_err(|_| format!("`{}` is a number — got `{}`", field, text)),
        _ => Ok(serde_yaml::Value::String(text.to_string())),
    }
}

/// A generated field's value: the template with each `{each.<field>}` replaced by the entry's
/// value and each `{random<N>}` by N characters of `a`–`z` and `0`–`9` from the operating
/// system's random source.
fn generate(template: &str, fields: &[(String, serde_yaml::Value)]) -> Result<String, String> {
    use satz_core::satz::GeneratedPart;
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = String::new();
    for part in satz_core::satz::generated_parts(template)? {
        match part {
            GeneratedPart::Lit(l) => out.push_str(&l),
            GeneratedPart::Field(f) => match fields.iter().find(|(g, _)| *g == f).map(|(_, v)| v) {
                Some(serde_yaml::Value::String(s)) => out.push_str(s),
                Some(serde_yaml::Value::Number(n)) => out.push_str(&n.to_string()),
                Some(_) => return Err(format!("it reads `{}`, which holds no text", f)),
                None => return Err(format!("it reads `{}` — give `{}=<value>`", f, f)),
            },
            GeneratedPart::Random(n) => {
                // a byte below 252 maps evenly onto the 36 characters; the rest are drawn again
                let mut drawn = 0;
                while drawn < n {
                    let mut byte = [0u8; 1];
                    getrandom::fill(&mut byte).map_err(|e| format!("the operating system's random source: {}", e))?;
                    if byte[0] < 252 {
                        out.push(ALPHABET[usize::from(byte[0]) % ALPHABET.len()] as char);
                        drawn += 1;
                    }
                }
            }
        }
    }
    Ok(out)
}

/// An entry as Satz writes one: `{ name = "payments" delegation = "payments" budgets = true }`, the
/// fields in the order the declaration lists them.
pub(crate) fn render(request: &ResolvedRequest, fields: &[(String, serde_yaml::Value)]) -> String {
    let mut parts = Vec::new();
    for f in &request.fields {
        if let Some((_, v)) = fields.iter().find(|(name, _)| name == f) {
            parts.push(format!("{} = {}", f, crate::interview::literal(v)));
        }
    }
    format!("{{ {} }}", parts.join(" "))
}

/// The list's literal with `entry` added as its last one. A list on one line stays on one
/// line; a list with an entry per line gets a line.
pub(crate) fn appended(list: &str, entry: &str) -> Result<String, String> {
    let close = list.rfind(']').ok_or_else(|| format!("the value `{}` is no list", list.trim()))?;
    if !list.trim_start().starts_with('[') {
        return Err(format!("the value `{}` is no list", list.trim()));
    }
    let (head, tail) = list.split_at(close);
    let body = head.trim_end();
    if body.ends_with('[') {
        return Ok(format!("{}{}{}", body, entry, tail));
    }
    if head.contains('\n') {
        // one entry per line: the new one takes the indentation of the last
        let indent: String = body.lines().last().unwrap_or_default().chars().take_while(|c| c.is_whitespace()).collect();
        let comma = if body.ends_with(',') { "" } else { "," };
        let closing: String = head[body.len()..].to_string();
        return Ok(format!("{}{}\n{}{},{}{}", body, comma, indent, entry, closing, tail));
    }
    let comma = if body.ends_with(',') { "" } else { "," };
    Ok(format!("{}{} {}{}", body, comma, entry, tail))
}

/// Add one entry to `list` in the estate — a list of the flat namespace, or a named use's,
/// `web.event_topics`, bound as the estate binds it (ADR 0109). Refused, with nothing written: a list no pack of
/// the estate declares with `entries`, a field the declaration does not list, a value its
/// pattern does not match, an entry without its key, a key the list already holds, and an
/// estate that does not transpile with the entry in it.
pub(crate) fn add(estate: &Path, tool: &ToolConfig, runtime: &ToolConfig, list: &str, pairs: &[(String, String)]) -> Result<EntryAdded, String> {
    let compiled = compile(estate, tool, runtime)?;
    let request = request_of(&compiled.requests, list)?;
    let mut fields = fields_of(request, list, pairs, |_| None)?;
    let key = match fields.iter().find(|(f, _)| *f == request.key) {
        Some((_, serde_yaml::Value::String(k))) if !k.is_empty() => k.clone(),
        _ => return Err(format!("an entry of `{}` is named by its `{}` — give `{}=<value>`", list, request.key, request.key)),
    };
    if request.entries.iter().any(|e| key_of(e, &request.key).as_deref() == Some(key.as_str())) {
        return Err(format!("`{}` holds an entry `{}` already — `satz set-entry` changes it", list, key));
    }
    for (field, template) in &request.generated {
        if !fields.iter().any(|(f, _)| f == field) {
            let value = generate(template, &fields).map_err(|e| format!("`{}` of `{}`: {}", field, list, e))?;
            fields.push((field.clone(), serde_yaml::Value::String(value)));
        }
    }
    let entry = render(request, &fields);
    // the declaration's own check: the patterns, as a request file's entries are judged
    let value = serde_yaml::Value::Mapping(fields.iter().map(|(f, v)| (serde_yaml::Value::String(f.clone()), v.clone())).collect());
    satz_core::pipeline::check_new_entries(request, vec![value])?;
    let before = crate::fsx::read_to_string(estate).map_err(|e| format!("{}: {}", estate.display(), e))?;
    let current = crate::interview::bound_literal(&before, list)?.unwrap_or_else(|| "[]".to_string());
    let after = crate::interview::bind_literal(&before, list, &appended(&current, &entry)?)?;
    let entries = keep_if_it_transpiles(estate, tool, runtime, list, &before, &after, "the entry")?;
    Ok(EntryAdded { estate: estate.display().to_string(), list: list.to_string(), key, entry, entries })
}

/// Change one entry of `list` in the estate's own `params {}`: the entry `pairs` names by its
/// key field, the other `pairs` given their new values, each of `unset` removed so the field
/// takes the declaration's default, and its key changed to `rename`. The fields not named
/// keep their text; a comment inside the entry is not kept. Refused, with nothing written: a
/// list no pack of the estate declares with `entries`, a field the declaration does not list,
/// the key field among `unset`, a value its pattern does not match, a key the list does not
/// hold, an entry the estate does not write in its own params, a `rename` to a key the list
/// holds, a call that changes nothing, and an estate that does not transpile with the change.
pub(crate) fn set(
    estate: &Path,
    tool: &ToolConfig,
    runtime: &ToolConfig,
    list: &str,
    pairs: &[(String, String)],
    unset: &[String],
    rename: Option<&str>,
) -> Result<EntrySet, String> {
    let compiled = compile(estate, tool, runtime)?;
    let request = request_of(&compiled.requests, list)?;
    let key = match pairs.iter().find(|(f, _)| *f == request.key) {
        Some((_, k)) if !k.is_empty() => k.clone(),
        _ => return Err(format!("an entry of `{}` is named by its `{}` — give `{}=<value>` for the entry to change", list, request.key, request.key)),
    };
    let now = request.entries.iter().find(|e| key_of(e, &request.key).as_deref() == Some(key.as_str()));
    let changes: Vec<(String, String)> = pairs.iter().filter(|(f, _)| *f != request.key).cloned().collect();
    let fields = fields_of(request, list, &changes, |f| now.and_then(|e| e.get(f)))?;
    for f in unset {
        if !request.fields.contains(f) {
            return Err(unknown_field(request, list, f));
        }
        if *f == request.key {
            return Err(format!("`{}` names the entry and stays — `--rename <new {}>` changes it", f, f));
        }
        if fields.iter().any(|(g, _)| g == f) {
            return Err(format!("`{}` is given a value and unset", f));
        }
        if unset.iter().filter(|g| *g == f).count() > 1 {
            return Err(format!("`{}` is unset twice", f));
        }
    }
    if let Some(new) = rename {
        if new.is_empty() {
            return Err("`--rename` takes the entry's new key".to_string());
        }
        if new == key {
            return Err(format!("the entry is `{}` already — `--rename` takes a new key", key));
        }
        if request.entries.iter().any(|e| key_of(e, &request.key).as_deref() == Some(new)) {
            return Err(format!("`{}` holds an entry `{}` already — one key names one entry", list, new));
        }
    }
    if fields.is_empty() && unset.is_empty() && rename.is_none() {
        return Err(format!("nothing to change — give a field as `<field>=<value>`, `--unset <field>` or `--rename <new {}>`", request.key));
    }
    let before = crate::fsx::read_to_string(estate).map_err(|e| format!("{}: {}", estate.display(), e))?;
    let (literal, written, at) = own_entry(&before, estate, runtime, request, list, &key)?;
    let old = &written[at];
    // the entry as it is written, field by field: a new value, the old text, or nothing
    let mut parts = Vec::new();
    for f in &request.fields {
        let text = if *f == request.key && rename.is_some() {
            Some(crate::interview::literal(&serde_yaml::Value::String(rename.unwrap_or_default().to_string())))
        } else if let Some((_, v)) = fields.iter().find(|(g, _)| g == f) {
            Some(crate::interview::literal(v))
        } else if unset.contains(f) {
            None
        } else {
            old.fields.iter().find(|w| w.name == *f).map(|w| w.text.clone())
        };
        if let Some(text) = text {
            parts.push(format!("{} = {}", f, text));
        }
    }
    let entry = format!("{{ {} }}", parts.join(" "));
    // the declaration's own check, on the entry as it resolves: the fields it writes, changed
    let mut value = serde_yaml::Mapping::new();
    if let Some(serde_yaml::Value::Mapping(resolved)) = now {
        for w in &old.fields {
            if let Some(v) = resolved.get(w.name.as_str()) {
                value.insert(serde_yaml::Value::String(w.name.clone()), v.clone());
            }
        }
    }
    for (f, v) in &fields {
        value.insert(serde_yaml::Value::String(f.clone()), v.clone());
    }
    for f in unset {
        value.remove(f.as_str());
    }
    let new_key = rename.map(str::to_string).unwrap_or_else(|| key.clone());
    value.insert(serde_yaml::Value::String(request.key.clone()), serde_yaml::Value::String(new_key.clone()));
    let mut others = request.clone();
    others.entries.retain(|e| key_of(e, &request.key).as_deref() != Some(key.as_str()));
    satz_core::pipeline::check_new_entries(&others, vec![serde_yaml::Value::Mapping(value)])?;
    let changed = format!("{}{}{}", &literal[..old.from], entry, &literal[old.to..]);
    let after = crate::interview::bind_literal(&before, list, &changed)?;
    let entries = keep_if_it_transpiles(estate, tool, runtime, list, &before, &after, "the change")?;
    Ok(EntrySet {
        estate: estate.display().to_string(),
        list: list.to_string(),
        key: new_key,
        previous_key: rename.map(|_| key),
        set: request.fields.iter().filter(|f| fields.iter().any(|(g, _)| g == *f)).cloned().collect(),
        unset: request.fields.iter().filter(|f| unset.contains(f)).cloned().collect(),
        entry,
        entries,
    })
}

/// Remove the entry `key` from `list` in the estate's own `params {}`. Refused, with nothing
/// written: a list no pack of the estate declares with `entries`, a key the list does not
/// hold, an entry the estate does not write in its own params, and an estate that does not
/// transpile without the entry.
pub(crate) fn remove(estate: &Path, tool: &ToolConfig, runtime: &ToolConfig, list: &str, key: &str) -> Result<EntryRemoved, String> {
    let compiled = compile(estate, tool, runtime)?;
    let request = request_of(&compiled.requests, list)?;
    let before = crate::fsx::read_to_string(estate).map_err(|e| format!("{}: {}", estate.display(), e))?;
    let (literal, written, at) = own_entry(&before, estate, runtime, request, list, key)?;
    let entry = literal[written[at].from..written[at].to].to_string();
    let after = crate::interview::bind_literal(&before, list, &without(&literal, &written, at))?;
    let entries = keep_if_it_transpiles(estate, tool, runtime, list, &before, &after, "the removal")?;
    Ok(EntryRemoved { estate: estate.display().to_string(), list: list.to_string(), key: key.to_string(), entry, entries })
}

/// The estate's transpile, its open questions read as the empty value: an entry is added
/// to an estate that is still being answered.
fn compile(estate: &Path, tool: &ToolConfig, runtime: &ToolConfig) -> Result<crate::PipelineBOut, String> {
    crate::pipeline_b_compile(estate, tool, &crate::leaving_questions_open(runtime), crate::PrerequisiteFindings::Report, crate::FindingsOutput::Silent).map_err(|e| e.to_string())
}

/// The `entries` statement of `list`, or the refusal that names the lists there are.
fn request_of<'r>(requests: &'r [ResolvedRequest], list: &str) -> Result<&'r ResolvedRequest, String> {
    requests.iter().find(|r| r.param == list).ok_or_else(|| {
        let known: Vec<String> = requests.iter().map(|r| format!("`{}`", r.param)).collect();
        format!(
            "`{}` is no list a pack of this estate declares with `entries` — {}",
            list,
            if known.is_empty() { "it declares none: switch on the pack that takes the entry first".to_string() } else { format!("it declares {}", known.join(", ")) }
        )
    })
}

fn unknown_field(request: &ResolvedRequest, list: &str, field: &str) -> String {
    format!(
        "`{}` is no field of an entry of `{}` — its fields are {}",
        field,
        list,
        request.fields.iter().map(|f| format!("`{}`", f)).collect::<Vec<_>>().join(", ")
    )
}

/// The `field=value` pairs typed, each field declared and given once. `now` is the value a
/// field holds in the entry being changed, which types it where the declaration has no default.
fn fields_of<'v>(
    request: &ResolvedRequest,
    list: &str,
    pairs: &[(String, String)],
    now: impl Fn(&str) -> Option<&'v serde_yaml::Value>,
) -> Result<Vec<(String, serde_yaml::Value)>, String> {
    let mut fields: Vec<(String, serde_yaml::Value)> = Vec::new();
    for (field, text) in pairs {
        if !request.fields.contains(field) {
            return Err(unknown_field(request, list, field));
        }
        if fields.iter().any(|(f, _)| f == field) {
            return Err(format!("`{}` is given twice", field));
        }
        fields.push((field.clone(), typed(request, field, text, now(field))?));
    }
    Ok(fields)
}

/// The key of an entry as the declaration compares it: a string, or a number as its text.
fn key_of(entry: &serde_yaml::Value, key: &str) -> Option<String> {
    match entry.get(key)? {
        serde_yaml::Value::String(s) => Some(s.clone()),
        serde_yaml::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Write `after` over `before`, transpile, and keep it only when the estate transpiles: how
/// many entries `list` holds then. On a refusal the file is written back as it was.
fn keep_if_it_transpiles(estate: &Path, tool: &ToolConfig, runtime: &ToolConfig, list: &str, before: &str, after: &str, what: &str) -> Result<usize, String> {
    crate::fsx::write_edited_satz(estate, before, after).map_err(|e| e.to_string())?;
    match compile(estate, tool, runtime) {
        Ok(c) => c
            .requests
            .iter()
            .find(|r| r.param == list)
            .map(|r| r.entries.len())
            .ok_or_else(|| format!("the estate transpiles with {} in {}, and no pack declares `{}` with `entries` any more", what, estate.display(), list)),
        Err(e) => Err(match crate::fsx::write_verbatim(estate, before) {
            Ok(()) => format!("{} leaves an estate satz refuses: {} — nothing is written, {} is as it was", what, e, estate.display()),
            Err(w) => format!("{} leaves an estate satz refuses: {} — and restoring {} failed: {}", what, e, estate.display(), w),
        }),
    }
}

/// One field of an entry as the estate writes it: its name and its value's text.
#[derive(Debug, PartialEq)]
struct WrittenField {
    name: String,
    text: String,
    /// the value as a key compares it, when it is a plain string or a number
    plain: Option<String>,
}

/// One entry of a list as the estate writes it: where it stands in the list's literal, and
/// its fields. A value that is no `{ … }` has none.
#[derive(Debug, PartialEq)]
struct Written {
    from: usize,
    to: usize,
    fields: Vec<WrittenField>,
}

impl Written {
    fn key(&self, key: &str) -> Option<&str> {
        self.fields.iter().find(|f| f.name == key).and_then(|f| f.plain.as_deref())
    }
}

/// The entries of a list literal, read with the language's own lexer.
fn written_entries(list: &str) -> Result<Vec<Written>, String> {
    use satz_core::satz::{lex_spanned, StrPart, Tok};
    let toks = lex_spanned(list, false).map_err(|e| e.to_string())?;
    let off: Vec<usize> = list.char_indices().map(|(i, _)| i).chain(std::iter::once(list.len())).collect();
    let no_list = || format!("the value `{}` is no list written as `[ … ]`", list.trim());
    if toks.first().map(|t| &t.tok) != Some(&Tok::LBrack) {
        return Err(no_list());
    }
    // the token index just past the value that starts at `at`
    let end_of = |at: usize| -> Result<usize, String> {
        if !matches!(toks.get(at).map(|t| &t.tok), Some(Tok::LBrack | Tok::LBrace)) {
            return if at < toks.len() { Ok(at + 1) } else { Err(no_list()) };
        }
        let mut depth = 0i32;
        for (k, t) in toks.iter().enumerate().skip(at) {
            match t.tok {
                Tok::LBrack | Tok::LBrace => depth += 1,
                Tok::RBrack | Tok::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(k + 1);
                    }
                }
                _ => {}
            }
        }
        Err(no_list())
    };
    let mut out = Vec::new();
    let mut i = 1;
    loop {
        match toks.get(i).map(|t| &t.tok) {
            None => return Err(no_list()),
            Some(Tok::RBrack) => return Ok(out),
            Some(Tok::Comma) => {
                i += 1;
                continue;
            }
            _ => {}
        }
        let end = end_of(i)?;
        let mut fields = Vec::new();
        if toks[i].tok == Tok::LBrace {
            let mut j = i + 1;
            while j < end - 1 {
                if toks[j].tok == Tok::Comma {
                    j += 1;
                    continue;
                }
                let (Tok::Ident(name), Some(Tok::Eq)) = (&toks[j].tok, toks.get(j + 1).map(|t| &t.tok)) else {
                    return Err(format!("line {} of the list: an entry is written as `{{ <field> = <value> … }}`", toks[j].line));
                };
                let vend = end_of(j + 2)?;
                let plain = match &toks[j + 2].tok {
                    Tok::Str(parts) if vend == j + 3 => parts.iter().map(|p| if let StrPart::Lit(s) = p { Some(s.as_str()) } else { None }).collect::<Option<String>>(),
                    Tok::Num(n) if vend == j + 3 => Some(n.clone()),
                    _ => None,
                };
                fields.push(WrittenField { name: name.clone(), text: list[off[toks[j + 2].start]..off[toks[vend - 1].end]].to_string(), plain });
                j = vend;
            }
        }
        out.push(Written { from: off[toks[i].start], to: off[toks[end - 1].end], fields });
        i = end;
    }
}

/// The literal the estate binds `list` to, its entries, and which of them is `key` — or the
/// refusal that says where the entry comes from when the estate's own params do not write it.
fn own_entry(src: &str, estate: &Path, runtime: &ToolConfig, request: &ResolvedRequest, list: &str, key: &str) -> Result<(String, Vec<Written>, usize), String> {
    if let Some(literal) = crate::interview::bound_literal(src, list)? {
        let written = written_entries(&literal).map_err(|e| format!("`{}` in {}: {}", list, estate.display(), e))?;
        if let Some(at) = written.iter().position(|w| w.key(&request.key) == Some(key)) {
            return Ok((literal, written, at));
        }
    }
    if !request.entries.iter().any(|e| key_of(e, &request.key).as_deref() == Some(key)) {
        let keys: Vec<String> = request.entries.iter().filter_map(|e| key_of(e, &request.key)).map(|k| format!("`{}`", k)).collect();
        return Err(format!(
            "`{}` holds no entry `{}` — {}",
            list,
            key,
            if keys.is_empty() { "it holds none".to_string() } else { format!("its entries are {}", keys.join(", ")) }
        ));
    }
    let load = crate::questions::loader(estate, runtime);
    let contributions = satz_core::pipeline::estate_contributions(&estate.display().to_string(), src, &load).map_err(|e| format!("{}:{}: {}", e.file, e.line, e.msg))?;
    if let Some(c) = contributions.iter().find(|c| c.param == list && c.entries.iter().any(|e| key_of(e, &request.key).as_deref() == Some(key))) {
        return Err(format!(
            "the entry `{}` of `{}` is contributed by {} (line {}, `contributes_{}`) — it is changed or removed in that file, not in the estate's params",
            key, list, c.file, c.line, list
        ));
    }
    Err(format!(
        "the entry `{}` of `{}` is not written in the estate's own params — it comes from the value {} gives `{}`; bind `{}` in the estate's params to change its entries there",
        key, list, request.file, list, list
    ))
}

/// The list's literal without its entry `at`. An entry on a line of its own takes the line
/// with it, its comma and a comment after it included; an entry on a line with others takes
/// the comma after it, the last one the comma before it.
fn without(list: &str, written: &[Written], at: usize) -> String {
    let w = &written[at];
    if written.len() == 1 {
        let open = list.find('[').map_or(0, |o| o + 1);
        let close = list.rfind(']').unwrap_or(list.len());
        return format!("{}{}", &list[..open], &list[close..]);
    }
    if let Some(start) = list[..w.from].rfind('\n').map(|n| n + 1) {
        if list[start..w.from].trim().is_empty() {
            let rest = list[w.to..].trim_start_matches([' ', '\t']);
            let rest = rest.strip_prefix(',').unwrap_or(rest).trim_start_matches([' ', '\t']);
            let rest = if rest.starts_with("//") || rest.starts_with('#') { rest.find('\n').map_or("", |n| &rest[n..]) } else { rest };
            if let Some(after) = rest.strip_prefix('\n') {
                return format!("{}{}", &list[..start], after);
            }
        }
    }
    if at + 1 < written.len() {
        format!("{}{}", &list[..w.from], &list[written[at + 1].from..])
    } else {
        format!("{}{}", &list[..written[at - 1].to], &list[w.to..])
    }
}

/// What `set-entry` prints: what changed, and the entry as it stands.
pub(crate) fn render_set(s: &EntrySet) -> String {
    let mut what = Vec::new();
    if let Some(old) = &s.previous_key {
        what.push(format!("renamed from `{}`", old));
    }
    if !s.set.is_empty() {
        what.push(format!("set {}", s.set.iter().map(|f| format!("`{}`", f)).collect::<Vec<_>>().join(", ")));
    }
    if !s.unset.is_empty() {
        what.push(format!("unset {}", s.unset.iter().map(|f| format!("`{}`", f)).collect::<Vec<_>>().join(", ")));
    }
    format!("changed `{}` of `{}` in {} — {}:\n  {}", s.key, s.list, s.estate, what.join(", "), s.entry)
}

/// `field=value` as the command line gives it.
pub(crate) fn pair(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((f, v)) if !f.trim().is_empty() => Ok((f.trim().to_string(), v.to_string())),
        _ => Err(format!("`{}`: a field is given as `<field>=<value>`", text)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> ResolvedRequest {
        ResolvedRequest {
            param: "delegated_projects".into(),
            key: "name".into(),
            fields: vec!["name".into(), "delegation".into(), "apis".into(), "budgets".into()],
            patterns: vec![("name".into(), "[a-z][a-z0-9-]*".into())],
            defaults: vec![
                ("apis".into(), serde_yaml::Value::Sequence(vec![serde_yaml::Value::String("iam.googleapis.com".into())])),
                ("budgets".into(), serde_yaml::Value::Bool(false)),
            ],
            field_defaults: Vec::new(),
            generated: Vec::new(),
            description: None,
            entries: Vec::new(),
            file: "p.satz".into(),
            line: 1,
            named: None,
        }
    }

    /// A generated field reads the entry's fields and draws its random characters anew each time.
    #[test]
    fn a_generated_field_reads_the_entry_and_draws_random_characters() {
        let fields = vec![("name".to_string(), serde_yaml::Value::String("shop".into()))];
        let a = generate("d{random4}-{each.name}", &fields).unwrap();
        let re = regex::Regex::new("^d[a-z0-9]{4}-shop$").unwrap();
        assert!(re.is_match(&a), "{}", a);
        let draws: std::collections::BTreeSet<String> = (0..20).map(|_| generate("{random8}", &fields).unwrap()).collect();
        assert_eq!(draws.len(), 20, "{:?}", draws);
        assert!(generate("d{random4}-{each.size}", &fields).unwrap_err().contains("give `size=<value>`"));
    }

    /// An entry without a generated field is refused at every check, never filled in.
    #[test]
    fn an_entry_without_its_generated_field_is_refused() {
        let mut r = request();
        r.fields.push("id".into());
        r.generated = vec![("id".into(), "d{random4}-{each.name}".into())];
        let entry = |id: Option<&str>| {
            let mut m = serde_yaml::Mapping::new();
            m.insert("name".into(), "shop".into());
            m.insert("delegation".into(), "shop".into());
            if let Some(id) = id {
                m.insert("id".into(), id.into());
            }
            serde_yaml::Value::Mapping(m)
        };
        let e = satz_core::pipeline::check_new_entries(&r, vec![entry(None)]).unwrap_err();
        assert!(e.contains("entry `shop` has no `id`") && e.contains("d{random4}-{each.name}"), "{}", e);
        satz_core::pipeline::check_new_entries(&r, vec![entry(Some("acme-deploy-shop"))]).unwrap();
    }

    /// A value is what the declaration's default says it is: a list, a yes or no, a text.
    #[test]
    fn a_value_takes_the_kind_the_declaration_gives_its_field() {
        let r = request();
        assert_eq!(typed(&r, "budgets", "true", None).unwrap(), serde_yaml::Value::Bool(true));
        assert!(typed(&r, "budgets", "yes", None).unwrap_err().contains("`true` or `false`"));
        assert_eq!(
            typed(&r, "apis", "run.googleapis.com, iam.googleapis.com", None).unwrap(),
            serde_yaml::Value::Sequence(vec![serde_yaml::Value::String("run.googleapis.com".into()), serde_yaml::Value::String("iam.googleapis.com".into())])
        );
        assert_eq!(typed(&r, "name", "true", None).unwrap(), serde_yaml::Value::String("true".into()));
    }

    /// The entry is written in the declaration's order, whatever order it was typed in.
    #[test]
    fn an_entry_is_rendered_in_the_declarations_order() {
        let r = request();
        let fields = vec![
            ("budgets".to_string(), serde_yaml::Value::Bool(true)),
            ("name".to_string(), serde_yaml::Value::String("rag".into())),
            ("delegation".to_string(), serde_yaml::Value::String("rag".into())),
        ];
        assert_eq!(render(&r, &fields), "{ name = \"rag\" delegation = \"rag\" budgets = true }");
    }

    /// An empty list, a list on one line and a list with an entry per line each take the
    /// entry in their own layout.
    #[test]
    fn the_entry_joins_the_list_in_the_lists_own_layout() {
        let e = "{ name = \"b\" }";
        assert_eq!(appended("[]", e).unwrap(), "[{ name = \"b\" }]");
        assert_eq!(appended("[{ name = \"a\" }]", e).unwrap(), "[{ name = \"a\" }, { name = \"b\" }]");
        assert_eq!(appended("[\n    { name = \"a\" },\n  ]", e).unwrap(), "[\n    { name = \"a\" },\n    { name = \"b\" },\n  ]");
        assert_eq!(appended("[\n    { name = \"a\" }\n  ]", e).unwrap(), "[\n    { name = \"a\" },\n    { name = \"b\" },\n  ]");
        assert!(appended("\"text\"", e).is_err());
    }

    #[test]
    fn a_field_is_given_with_an_equals_sign() {
        assert_eq!(pair("name=rag").unwrap(), ("name".to_string(), "rag".to_string()));
        assert_eq!(pair("parent=folders/1=2").unwrap(), ("parent".to_string(), "folders/1=2".to_string()));
        assert!(pair("name").is_err());
    }

    /// The entries of a list as written, each with its fields' text and its key.
    #[test]
    fn a_list_is_read_entry_by_entry() {
        let list = "[\n    { name = \"a\" apis = [\"x\", \"y\"] }, // a\n    { name = \"b{p}\" },\n    { name = 7 }\n  ]";
        let w = written_entries(list).unwrap();
        assert_eq!(w.len(), 3);
        assert_eq!(&list[w[0].from..w[0].to], "{ name = \"a\" apis = [\"x\", \"y\"] }");
        assert_eq!(w[0].key("name"), Some("a"));
        assert_eq!(w[0].fields[1].text, "[\"x\", \"y\"]");
        assert_eq!(w[1].key("name"), None, "an interpolated key is no plain key");
        assert_eq!(w[2].key("name"), Some("7"));
        assert!(written_entries("names").is_err());
        assert!(written_entries("[{ name }]").is_err());
    }

    /// An entry on a line of its own takes its line; one among others on a line takes a comma.
    #[test]
    fn an_entry_leaves_the_list_in_the_lists_own_layout() {
        let cut = |list: &str, at: usize| without(list, &written_entries(list).unwrap(), at);
        let lines = "[\n    { name = \"a\" }, // a\n    { name = \"b\" },\n  ]";
        assert_eq!(cut(lines, 0), "[\n    { name = \"b\" },\n  ]");
        assert_eq!(cut(lines, 1), "[\n    { name = \"a\" }, // a\n  ]");
        let one = "[{ name = \"a\" }, { name = \"b\" }, { name = \"c\" }]";
        assert_eq!(cut(one, 0), "[{ name = \"b\" }, { name = \"c\" }]");
        assert_eq!(cut(one, 1), "[{ name = \"a\" }, { name = \"c\" }]");
        assert_eq!(cut(one, 2), "[{ name = \"a\" }, { name = \"b\" }]");
        assert_eq!(cut("[{ name = \"a\" }]", 0), "[]");
    }

    const TOPICS: &str = "pack topics version \"1.0\"\n\nparams {\n  topics = []\n}\n\nentries topics {\n  key         = \"name\"\n  fields      = [\"name\", \"retention\", \"labels\"]\n  patterns    = { name = \"[a-z][a-z0-9-]*\" retention = \"[0-9]+s\" }\n  defaults    = { retention = \"600s\" labels = [] }\n  description = \"A topic\"\n}\n\ngoogle_pubsub_topic {\n  each topics by name {\n    name                       = \"{each.name}\"\n    message_retention_duration = \"{each.retention}\"\n  }\n}\n";
    const TEAM: &str = "pack team version \"1.0\"\n\nparams {\n  contributes_topics = [{ name = \"team\" }]\n}\n";
    const BUCKET: &str = "pack bucket version \"1.0\" multiple\n\nparams {\n  archives = []\n}\n\nentries archives {\n  key         = \"name\"\n  fields      = [\"name\"]\n  patterns    = { name = \"[a-z][a-z0-9-]*\" }\n  description = \"An archive\"\n}\n\ngoogle_storage_bucket {\n  each archives by name {\n    name     = \"{each.name}\"\n    location = \"EU\"\n  }\n}\n";
    const ESTATE: &str = "estate e\n\nparams {\n  topics = [\n    { name = \"orders\" retention = \"60s\" }, // kept a minute\n    { name = \"audit\" },\n    { name = \"billing\" labels = [\"a\", \"b\"] },\n  ]\n  web.archives = [{ name = \"old\" }, { name = \"older\" }]\n}\n\nterraform {\n  backend {\n    local { path = \"terraform.tfstate\" }\n  }\n}\n\nproviders {\n  google {\n    project = \"p\"\n  }\n}\n\nuse \"topics.satz\"\nuse \"team.satz\"\nuse \"bucket.satz\" named web\n";

    /// An estate with a list of its own, an entry a pack contributes to it, and a named use's
    /// list, read with the smoke fixture's configuration.
    struct Fixture {
        dir: std::path::PathBuf,
        estate: std::path::PathBuf,
        tool: ToolConfig,
        runtime: ToolConfig,
    }

    impl Fixture {
        fn new(tag: &str) -> Fixture {
            let dir = std::env::temp_dir().join(format!("satz-entries-{}-{}", tag, std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            for (name, text) in [("topics.satz", TOPICS), ("team.satz", TEAM), ("bucket.satz", BUCKET), ("e.satz", ESTATE)] {
                std::fs::write(dir.join(name), text).unwrap();
            }
            let config = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("smoke");
            let tool = crate::settings::parse_tool_config(&config.join("config.toml")).unwrap();
            let runtime = crate::settings::resolved_config(&tool, &config);
            Fixture { estate: dir.join("e.satz"), dir, tool, runtime }
        }

        fn text(&self) -> String {
            std::fs::read_to_string(&self.estate).unwrap()
        }

        fn set(&self, list: &str, pairs: &[(&str, &str)], unset: &[&str], rename: Option<&str>) -> Result<EntrySet, String> {
            let pairs: Vec<(String, String)> = pairs.iter().map(|(f, v)| (f.to_string(), v.to_string())).collect();
            let unset: Vec<String> = unset.iter().map(|f| f.to_string()).collect();
            set(&self.estate, &self.tool, &self.runtime, list, &pairs, &unset, rename)
        }

        fn remove(&self, list: &str, key: &str) -> Result<EntryRemoved, String> {
            remove(&self.estate, &self.tool, &self.runtime, list, key)
        }

        /// The call is refused, saying `says`, and the file is as it was.
        fn refused<T: std::fmt::Debug>(&self, got: Result<T, String>, says: &str) {
            let before = ESTATE;
            let e = got.expect_err(says);
            assert!(e.contains(says), "wanted `{}` in: {}", says, e);
            assert_eq!(self.text(), before, "a refusal changed the estate");
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A field takes its new value and the fields not named keep theirs.
    #[test]
    fn set_entry_changes_the_named_fields_and_leaves_the_others() {
        let f = Fixture::new("set");
        let s = f.set("topics", &[("name", "orders"), ("labels", "x, y")], &[], None).unwrap();
        assert_eq!(s.entry, "{ name = \"orders\" retention = \"60s\" labels = [\"x\", \"y\"] }");
        assert_eq!((s.key.as_str(), s.previous_key.as_deref(), s.set.clone()), ("orders", None, vec!["labels".to_string()]));
        assert_eq!(s.entries, 4, "the contributed entry counts");
        let text = f.text();
        assert!(text.contains("{ name = \"orders\" retention = \"60s\" labels = [\"x\", \"y\"] }"), "{}", text);
        assert!(text.contains("{ name = \"billing\" labels = [\"a\", \"b\"] }"), "another entry changed: {}", text);
        // a field the declaration gives no default is typed by what it holds now
        let s = f.set("topics", &[("name", "billing"), ("retention", "30s")], &["labels"], None).unwrap();
        assert_eq!(s.entry, "{ name = \"billing\" retention = \"30s\" }");
        assert_eq!(s.unset, vec!["labels".to_string()]);
    }

    /// `--rename` changes the key; the new key is held to the pattern and to the list.
    #[test]
    fn set_entry_renames_an_entry_to_a_key_the_list_does_not_hold() {
        let f = Fixture::new("rename");
        f.refused(f.set("topics", &[("name", "orders")], &[], Some("audit")), "holds an entry `audit` already");
        f.refused(f.set("topics", &[("name", "orders")], &[], Some("team")), "holds an entry `team` already");
        f.refused(f.set("topics", &[("name", "orders")], &[], Some("Orders")), "does not match");
        let s = f.set("topics", &[("name", "orders")], &[], Some("sales")).unwrap();
        assert_eq!((s.key.as_str(), s.previous_key.as_deref()), ("sales", Some("orders")));
        assert!(f.text().contains("{ name = \"sales\" retention = \"60s\" }"), "{}", f.text());
    }

    #[test]
    fn set_entry_refuses_what_the_declaration_does_not_allow() {
        let f = Fixture::new("refusals");
        f.refused(f.set("queues", &[("name", "orders")], &[], None), "is no list a pack of this estate declares");
        f.refused(f.set("topics", &[("name", "ghost"), ("retention", "1s")], &[], None), "holds no entry `ghost` — its entries are `orders`, `audit`, `billing`, `team`");
        f.refused(f.set("topics", &[("name", "orders"), ("shade", "red")], &[], None), "`shade` is no field of an entry of `topics`");
        f.refused(f.set("topics", &[("name", "orders"), ("retention", "a minute")], &[], None), "the list's pattern `[0-9]+s` does not match");
        f.refused(f.set("topics", &[("name", "orders")], &["name"], None), "`--rename <new name>` changes it");
        f.refused(f.set("topics", &[("name", "orders")], &["shade"], None), "`shade` is no field");
        f.refused(f.set("topics", &[("name", "orders"), ("retention", "1s")], &["retention"], None), "is given a value and unset");
        f.refused(f.set("topics", &[("name", "orders")], &[], None), "nothing to change");
        f.refused(f.set("topics", &[("retention", "1s")], &[], None), "give `name=<value>`");
    }

    /// An entry a pack contributes is changed in that pack, and the refusal names it.
    #[test]
    fn a_contributed_entry_is_refused_naming_its_file() {
        let f = Fixture::new("contributed");
        f.refused(f.set("topics", &[("name", "team"), ("retention", "1s")], &[], None), "contributed by team.satz");
        f.refused(f.remove("topics", "team"), "contributed by team.satz");
    }

    /// A named use's list is changed by the name the estate binds it under.
    #[test]
    fn a_named_uses_list_is_changed_by_its_dotted_name() {
        let f = Fixture::new("named");
        let s = f.set("web.archives", &[("name", "old")], &[], Some("new")).unwrap();
        assert_eq!(s.entry, "{ name = \"new\" }");
        let r = f.remove("web.archives", "older").unwrap();
        assert_eq!((r.entry.as_str(), r.entries), ("{ name = \"older\" }", 1));
        assert!(f.text().contains("web.archives = [{ name = \"new\" }]"), "{}", f.text());
    }

    #[test]
    fn remove_entry_removes_one_entry_and_refuses_an_unknown_key() {
        let f = Fixture::new("remove");
        f.refused(f.remove("topics", "ghost"), "holds no entry `ghost`");
        let r = f.remove("topics", "orders").unwrap();
        assert_eq!((r.key.as_str(), r.entry.as_str(), r.entries), ("orders", "{ name = \"orders\" retention = \"60s\" }", 3));
        let text = f.text();
        assert!(!text.contains("orders") && !text.contains("kept a minute"), "the entry and its line stay: {}", text);
        assert!(text.contains("{ name = \"audit\" }") && text.contains("{ name = \"billing\" labels = [\"a\", \"b\"] }"), "{}", text);
    }
}
