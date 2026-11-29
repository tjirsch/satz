//! The Satz printer: a `serde_yaml` document in, Satz text out.
//!
//! Every import writes through here. The state and live shapes hand it the
//! discovered `Config`, the HCL importer the blocks it translated, the
//! org-policy export the pack it snapshots. Callers build param references,
//! interpolations and rendered param values with `param_ref`,
//! `interpolation`, `interpolated` and `param_value` rather than spelling the
//! printer's internal frames themselves.
//!
//! The printer refuses what it cannot render exactly — a null value, an
//! unknown tag, a non-string key — because a silently wrong estate is worse
//! than an unconverted one.

use std::fmt::Write as _;

#[derive(Debug)]
pub struct MigrateError {
    pub msg: String,
}
impl std::fmt::Display for MigrateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "migrate: {}", self.msg)
    }
}
impl std::error::Error for MigrateError {}
fn err<T>(msg: impl Into<String>) -> Result<T, MigrateError> {
    Err(MigrateError { msg: msg.into() })
}

// The frame a param reference travels in, so a reference survives a round trip
// through `serde_yaml::Value` without being mistaken for a literal string.
const REF_L: &str = "\u{ab}R:";  // «R:name»
const REF_R: &str = "\u{bb}";

fn ident_from_name(name: &str) -> String {
    name.replace(['-', '.'], "_")
}

/// Escape a literal string chunk for a Satz interpolated string.
fn esc(chunk: &str) -> String {
    chunk
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('{', "{{")
        .replace('}', "}}")
}

fn as_ref_name(s: &str) -> Option<&str> {
    s.strip_prefix(REF_L)?.strip_suffix(REF_R)
}

/// A !format (template, args...) sequence into a Satz interpolation body.
fn format_to_interpolation(vals: &[serde_yaml::Value]) -> Result<String, MigrateError> {
    let template = vals
        .first()
        .and_then(|v| v.as_str())
        .ok_or_else(|| MigrateError { msg: "!format without template".into() })?;
    let mut out = String::new();
    let mut args = vals[1..].iter();
    let tb: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < tb.len() {
        if tb[i] == '{' && tb.get(i + 1) == Some(&'{') {
            out.push_str("{{");
            i += 2;
        } else if tb[i] == '}' && tb.get(i + 1) == Some(&'}') {
            out.push_str("}}");
            i += 2;
        } else if tb[i] == '{' && tb.get(i + 1) == Some(&'}') {
            let arg = args
                .next()
                .ok_or_else(|| MigrateError { msg: format!("!format: more {{}} than args in '{}'", template) })?;
            match arg {
                serde_yaml::Value::String(s) => match as_ref_name(s) {
                    Some(name) => {
                        out.push('{');
                        out.push_str(&ident_from_name(name));
                        out.push('}');
                    }
                    None => out.push_str(&esc(s)),
                },
                other => {
                    let s = serde_yaml::to_string(other).unwrap_or_default();
                    out.push_str(&esc(s.trim()));
                }
            }
            i += 2;
        } else {
            let mut chunk = String::new();
            chunk.push(tb[i]);
            out.push_str(&esc(&chunk));
            i += 1;
        }
    }
    if args.next().is_some() {
        return Err(MigrateError { msg: format!("!format: more args than {{}} in '{}'", template) });
    }
    Ok(out)
}

/// A value that prints on one line: a scalar, or a tagged value that renders
/// to a string (`!format`, `!expr`).
fn is_scalar_like(v: &serde_yaml::Value) -> bool {
    matches!(
        v,
        serde_yaml::Value::String(_) | serde_yaml::Value::Number(_) | serde_yaml::Value::Bool(_) | serde_yaml::Value::Tagged(_)
    )
}

/// A scalar Value into a Satz value expression.
fn scalar_value(v: &serde_yaml::Value) -> Result<String, MigrateError> {
    match v {
        serde_yaml::Value::String(s) => match as_ref_name(s) {
            Some(name) => Ok(ident_from_name(name)),
            None => Ok(format!("\"{}\"", esc(s))),
        },
        serde_yaml::Value::Number(n) => Ok(n.to_string()),
        serde_yaml::Value::Bool(b) => Ok(b.to_string()),
        serde_yaml::Value::Null => err("null values are not convertible — convert by hand"),
        other => err(format!("unexpected scalar {:?}", other)),
    }
}

/// Value (possibly tagged) into a Satz value expression, block-aware.
fn value_expr(v: &serde_yaml::Value, indent: usize) -> Result<String, MigrateError> {
    match v {
        serde_yaml::Value::Tagged(t) => {
            let tag = t.tag.to_string();
            match tag.trim_start_matches('!') {
                "format" => {
                    let seq = t.value.as_sequence().ok_or_else(|| MigrateError {
                        msg: "!format must be a sequence".into(),
                    })?;
                    Ok(format!("\"{}\"", format_to_interpolation(seq)?))
                }
                "expr" => {
                    let s = t.value.as_str().ok_or_else(|| MigrateError { msg: "!expr needs a string".into() })?;
                    Ok(format!("\"${{{{{}}}}}\"", s))
                }
                "join" => {
                    let seq = t.value.as_sequence().ok_or_else(|| MigrateError { msg: "!join needs a sequence".into() })?;
                    let mut out = String::from("\"");
                    for item in seq {
                        match item {
                            serde_yaml::Value::String(s) => match as_ref_name(s) {
                                Some(name) => {
                                    out.push('{');
                                    out.push_str(&ident_from_name(name));
                                    out.push('}');
                                }
                                None => out.push_str(&esc(s)),
                            },
                            other => out.push_str(&esc(serde_yaml::to_string(other).unwrap_or_default().trim())),
                        }
                    }
                    out.push('"');
                    Ok(out)
                }
                other => err(format!("unknown tag !{} — convert by hand", other)),
            }
        }
        serde_yaml::Value::Sequence(seq) => {
            let pad = " ".repeat(indent + 2);
            let mut out = String::from("[\n");
            for item in seq {
                match item {
                    serde_yaml::Value::Mapping(m) => {
                        // an object of scalars is one line — the form adopt
                        // writes for a grant edge with its import id, and the
                        // library's `rules = [ { enforce = "TRUE" } ]`; the
                        // formatter keeps an inline construct inline
                        if m.values().all(is_scalar_like) {
                            let mut fields = Vec::new();
                            for (k, v) in m {
                                let key = key_expr(k, KeyAt { top_level: false, block: false })?;
                                fields.push(format!("{} = {}", key, value_expr(v, indent + 2)?));
                            }
                            let _ = writeln!(out, "{}{{ {} }},", pad, fields.join(" "));
                            continue;
                        }
                        let _ = writeln!(out, "{}{{", pad);
                        emit_entries(m, &mut out, indent + 4)?;
                        let _ = writeln!(out, "{}}},", pad);
                    }
                    other => {
                        let _ = writeln!(out, "{}{},", pad, value_expr(other, indent + 2)?);
                    }
                }
            }
            let _ = write!(out, "{}]", " ".repeat(indent));
            Ok(out)
        }
        serde_yaml::Value::Mapping(_) => err("nested mapping where scalar expected (handled by caller)"),
        scalar => scalar_value(scalar),
    }
}

/// Where a key is written, which decides whether a bare word there is read as a key.
#[derive(Clone, Copy)]
struct KeyAt {
    /// at the top level of the file, where every statement keyword opens its statement
    top_level: bool,
    /// the key opens a `{ … }` block rather than carrying a value
    block: bool,
}

/// A key as Satz text: bare where the parser reads the bare word as a key, quoted
/// otherwise — a word that is no identifier, and a word the parser reads as the start of
/// a statement where the key stands (`use = "batch"` inside a body is a `use` statement,
/// `"use" = "batch"` the key). The parser answers that itself
/// (`satz::bare_word_is_a_key`), so a statement it gains is quoted from then on.
fn key_expr(k: &serde_yaml::Value, at: KeyAt) -> Result<String, MigrateError> {
    match k {
        serde_yaml::Value::String(s) => {
            if let Some(name) = as_ref_name(s) {
                return Ok(format!("\"{{{}}}\"", ident_from_name(name)));
            }
            let ident_ok = !s.is_empty()
                && s.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if ident_ok && crate::satz::bare_word_is_a_key(s, at.top_level, at.block) {
                Ok(s.clone())
            } else {
                Ok(format!("\"{}\"", esc(s)))
            }
        }
        serde_yaml::Value::Tagged(t) if t.tag.to_string().trim_start_matches('!') == "format" => {
            let seq = t.value.as_sequence().ok_or_else(|| MigrateError { msg: "!format key".into() })?;
            Ok(format!("\"{}\"", format_to_interpolation(seq)?))
        }
        serde_yaml::Value::Bool(_) | serde_yaml::Value::Number(_) | serde_yaml::Value::Null => err("unsupported key: a key is text, and this one is a number, a bool or empty"),
        serde_yaml::Value::Sequence(_) | serde_yaml::Value::Mapping(_) | serde_yaml::Value::Tagged(_) => err("unsupported key: a key is text, and this one is a list, an object or a tagged value"),
    }
}

/// A grant type carrying a SEQUENCE of maps — one scope-pinned member map per
/// bucket, service account, … (`google_storage_bucket_iam_member { bucket = "a"
/// … } google_storage_bucket_iam_member { bucket = "b" … }`): resource-type maps
/// may repeat, and the document holds one key per type, so the repeats travel
/// as a list and print as one block each.
fn repeated_grant_maps<'a>(k: &serde_yaml::Value, v: &'a serde_yaml::Value) -> Option<Vec<&'a serde_yaml::Mapping>> {
    let key = k.as_str()?;
    if !key.ends_with("_iam_member") {
        return None;
    }
    let seq = v.as_sequence()?;
    if seq.is_empty() {
        return None;
    }
    seq.iter().map(|item| item.as_mapping()).collect()
}

/// The body a key opens as a `{ … }` block, or `None` when the value is an
/// attribute. A mapping is a block; every other value is an attribute.
fn as_block(v: &serde_yaml::Value) -> Option<&serde_yaml::Mapping> {
    match v {
        serde_yaml::Value::Mapping(child) => Some(child),
        _ => None,
    }
}

fn emit_entries(m: &serde_yaml::Mapping, out: &mut String, indent: usize) -> Result<(), MigrateError> {
    let pad = " ".repeat(indent);
    for (k, v) in m {
        // a key holding null inside a body or an object is unset, the way HCL
        // writes an argument it leaves out (`tofu plan -generate-config-out`
        // writes `x = null` at any depth): absent, not a value
        if v.is_null() {
            continue;
        }
        let block = as_block(v).is_some() || repeated_grant_maps(k, v).is_some();
        let key = key_expr(k, KeyAt { top_level: false, block })?;
        if let Some(maps) = repeated_grant_maps(k, v) {
            for child in maps {
                let _ = writeln!(out, "{}{} {{", pad, key);
                emit_entries(child, out, indent + 2)?;
                let _ = writeln!(out, "{}}}", pad);
            }
            continue;
        }
        match as_block(v) {
            Some(child) => {
                let _ = writeln!(out, "{}{} {{", pad, key);
                emit_entries(child, out, indent + 2)?;
                let _ = writeln!(out, "{}}}", pad);
            }
            None => {
                let _ = writeln!(out, "{}{} = {}", pad, key, value_expr(v, indent)?);
            }
        }
    }
    Ok(())
}

/// Give a shorthand resource key its provider prefix (`folder` →
/// `google_folder`).
///
/// A discovered document names its containers the way the `Config` shape spells
/// them, without the prefix; Satz names every Terraform type in full, so a
/// verbatim key would not transpile. Operates on the printer's own output, whose
/// formatting is known: a block opener is `<indent><ident> {` on its own line.
/// `is_type` answers from the provider schemas — a key is only rewritten when
/// the prefixed form is a real type and the bare form is not, so `labels { … }`
/// is left alone.
///
/// A word that is Satz's own is never a shorthand, whatever type the provider has
/// under its prefixed name, and the parser says which words those are: one it reads as
/// the start of a statement where the line stands (`satz::bare_word_is_a_key`), and a key
/// it reads itself in a project's body (`pipeline::satz_body_key` — `project_service`,
/// beside which `google_project_service` is a type).
///
/// `folder` and `project` are neither. They are structural in Satz, but structure is no
/// reason for a bare keyword — they are real Terraform types (`google_folder`,
/// `google_project`) and Satz names every type in full, so the short spelling is
/// rewritten like any other.
pub fn normalize_type_keys(satz: &str, is_type: &dyn Fn(&str) -> bool) -> String {
    fn full(ident: &str, top_level: bool, is_type: &dyn Fn(&str) -> bool) -> Option<String> {
        let satz_s_own = !crate::satz::bare_word_is_a_key(ident, top_level, true) || crate::pipeline::satz_body_key("google_project", ident);
        if satz_s_own || is_type(ident) {
            return None;
        }
        let prefixed = format!("google_{}", ident);
        is_type(&prefixed).then_some(prefixed)
    }

    let mut out = String::with_capacity(satz.len());
    for line in satz.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let trailing = &line[body.len()..];
        let indent_len = body.len() - body.trim_start().len();
        let (indent, rest) = body.split_at(indent_len);

        // `<ident> {`
        if let Some(ident) = rest.strip_suffix('{').map(str::trim_end) {
            let is_ident = !ident.is_empty()
                && ident.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if is_ident {
                if let Some(f) = full(ident, indent.is_empty(), is_type) {
                    out.push_str(indent);
                    out.push_str(&f);
                    out.push_str(" {");
                    out.push_str(trailing);
                    continue;
                }
            }
        }
        out.push_str(line);
    }
    out
}

/// A value that prints as an interpolated Satz string: `template` with one
/// `{}` per name in `params`, each becoming a `{param}` reference — for
/// callers building documents for `convert_value` that must reference a
/// param rather than carry a literal (an exported pack's `parent`).
pub fn interpolated(template: &str, params: &[&str]) -> serde_yaml::Value {
    let mut seq = vec![serde_yaml::Value::String(template.to_string())];
    for p in params {
        seq.push(serde_yaml::Value::String(format!("{}{}{}", REF_L, p, REF_R)));
    }
    serde_yaml::Value::Tagged(Box::new(serde_yaml::value::TaggedValue {
        tag: serde_yaml::value::Tag::new("format"),
        value: serde_yaml::Value::Sequence(seq),
    }))
}

/// The Satz param name for an HCL identifier: `-` and `.` become `_`, the same
/// normalization every other printed reference gets.
pub fn param_name(name: &str) -> String {
    ident_from_name(name)
}

/// A value that prints as a **bare** param reference (`role_id = IAMRoleID`).
/// Bare is not cosmetic: it preserves the param's TYPE, so a list or bool param
/// can be referenced as one, which `"{name}"` could not do. Callers building
/// documents for `convert_value` use this instead of writing the sentinel frame
/// themselves.
pub fn param_ref(name: &str) -> serde_yaml::Value {
    serde_yaml::Value::String(format!("{}{}{}", REF_L, name, REF_R))
}

/// A value that prints as an interpolated Satz string, built from literal
/// chunks and `param_ref`s in order.
///
/// Every part travels as an ARGUMENT and the template is nothing but `{}`
/// placeholders. That is deliberate: `format_to_interpolation` escapes an
/// argument with `esc` (total — it doubles `{` and `}`), while its template
/// path reads `{{`, `}}` and `{}` as syntax. Text whose braces are not under
/// the caller's control is therefore only safe in the argument position.
pub fn interpolation(parts: Vec<serde_yaml::Value>) -> serde_yaml::Value {
    let mut seq = vec![serde_yaml::Value::String("{}".repeat(parts.len()))];
    seq.extend(parts);
    serde_yaml::Value::Tagged(Box::new(serde_yaml::value::TaggedValue {
        tag: serde_yaml::value::Tag::new("format"),
        value: serde_yaml::Value::Sequence(seq),
    }))
}

/// One value rendered as the text a `params` entry takes in `convert_value` —
/// the printer's own renderer, at the indentation a param sits at, so callers
/// never re-implement it.
pub fn param_value(v: &serde_yaml::Value) -> Result<String, MigrateError> {
    value_expr(v, 2)
}

/// Print a document as Satz. `params` are `(name, already-rendered value)`
/// pairs; `header` lines become leading `//` comments (an empty line stays a
/// blank comment line).
pub fn convert_value(
    top: &serde_yaml::Mapping,
    kind_keyword: &str,
    name: &str,
    params: &[(String, String)],
    header: &[String],
) -> Result<String, MigrateError> {
    convert_value_with_locals(top, kind_keyword, name, params, &[], header)
}

/// `convert_value` with a `locals { … }` block after the params: the file's local values,
/// each `(name, Satz value text)`.
pub fn convert_value_with_locals(
    top: &serde_yaml::Mapping,
    kind_keyword: &str,
    name: &str,
    params: &[(String, String)],
    locals: &[(String, String)],
    header: &[String],
) -> Result<String, MigrateError> {
    let mut out = String::new();
    for h in header {
        if h.is_empty() {
            out.push('\n');
        } else {
            let _ = writeln!(out, "// {}", h);
        }
    }
    if !header.is_empty() {
        out.push('\n');
    }
    let _ = writeln!(out, "{} {}\n", kind_keyword, ident_from_name(name));

    if !params.is_empty() {
        out.push_str("params {\n");
        for (name, value) in params {
            let _ = writeln!(out, "  {} = {}", name, value);
        }
        out.push_str("}\n\n");
    }
    if !locals.is_empty() {
        out.push_str("locals {\n");
        for (name, value) in locals {
            let _ = writeln!(out, "  {} = {}", name, value);
        }
        out.push_str("}\n\n");
    }

    for (k, v) in top {
        let block = as_block(v).is_some() || repeated_grant_maps(k, v).is_some();
        let key = key_expr(k, KeyAt { top_level: true, block })?;
        if let Some(maps) = repeated_grant_maps(k, v) {
            for child in maps {
                let _ = writeln!(out, "{} {{", key);
                emit_entries(child, &mut out, 2)?;
                out.push_str("}\n\n");
            }
            continue;
        }
        match as_block(v) {
            Some(child) => {
                let _ = writeln!(out, "{} {{", key);
                emit_entries(child, &mut out, 2)?;
                out.push_str("}\n\n");
            }
            None => {
                // fragment packs: top-level entry with a value (IAM member -> roles list,
                // scalar attrs) — legal Satz since top-level `key = value` landed
                let _ = writeln!(out, "{} = {}\n", key, value_expr(v, 0)?);
            }
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The three helpers callers build their param references with. A bare ref
    /// must stay bare (that is what preserves a list's type), and a literal
    /// chunk must be escaped even when it contains the interpolation syntax —
    /// which is exactly why the chunk travels as an argument, not a template.
    #[test]
    fn param_helpers_render_bare_refs_and_escape_literal_chunks() {
        assert_eq!(param_name("a-b.c"), "a_b_c");

        let mut top = serde_yaml::Mapping::new();
        let mut inner = serde_yaml::Mapping::new();
        inner.insert("bare".into(), param_ref("a-b"));
        inner.insert(
            "mixed".into(),
            interpolation(vec![
                serde_yaml::Value::String("x{y} ${z.w} ".to_string()),
                param_ref("p"),
            ]),
        );
        let mut t = serde_yaml::Mapping::new();
        t.insert("i".into(), serde_yaml::Value::Mapping(inner));
        top.insert("section".into(), serde_yaml::Value::Mapping(t));

        let s = convert_value(&top, "pack", "t", &[], &[]).unwrap();
        // bare: prints as an identifier, not a quoted "{a_b}"
        assert!(s.contains("bare = a_b"), "{s}");
        // the chunk's own braces are doubled, and the param becomes {p}
        assert!(s.contains(r#"mixed = "x{{y}} ${{z.w}} {p}""#), "{s}");

        // a list renders at a param's indentation
        let list = serde_yaml::Value::Sequence(vec!["a".into(), "b".into()]);
        assert_eq!(param_value(&list).unwrap(), "[\n    \"a\",\n    \"b\",\n  ]");
    }

    /// `interpolated` names the template itself, so its `{}` placeholders are
    /// syntax and the params fill them in order — what the org-policy export
    /// writes a pack's `parent` with.
    #[test]
    fn an_interpolated_template_fills_its_placeholders_in_order() {
        let mut inner = serde_yaml::Mapping::new();
        inner.insert("parent".into(), interpolated("organizations/{}", &["customer_organization_id"]));
        let mut t = serde_yaml::Mapping::new();
        t.insert("p".into(), serde_yaml::Value::Mapping(inner));
        let mut top = serde_yaml::Mapping::new();
        top.insert("google_org_policy_policy".into(), serde_yaml::Value::Mapping(t));
        let s = convert_value(&top, "pack", "t", &[], &[]).unwrap();
        assert!(s.contains(r#"parent = "organizations/{customer_organization_id}""#), "{s}");
    }

    /// `tofu plan -generate-config-out` writes `x = null` inside nested objects
    /// and blocks too (an alert policy's `condition_threshold { … filter = null
    /// … }`). A null below the top level is an unset key, left out like the
    /// importer leaves out a top-level one, and the rest of the body prints.
    #[test]
    fn a_null_nested_in_a_body_or_an_object_is_left_out() {
        let mut object = serde_yaml::Mapping::new();
        object.insert("title".into(), "t".into());
        object.insert("filter".into(), serde_yaml::Value::Null);
        let mut nested = serde_yaml::Mapping::new();
        nested.insert("duration".into(), "60s".into());
        nested.insert("trigger".into(), serde_yaml::Value::Null);
        object.insert("condition_threshold".into(), serde_yaml::Value::Mapping(nested));
        let mut body = serde_yaml::Mapping::new();
        body.insert("display_name".into(), "p".into());
        body.insert("conditions".into(), serde_yaml::Value::Sequence(vec![serde_yaml::Value::Mapping(object)]));
        let mut block = serde_yaml::Mapping::new();
        block.insert("p".into(), serde_yaml::Value::Mapping(body));
        let mut top = serde_yaml::Mapping::new();
        top.insert("google_monitoring_alert_policy".into(), serde_yaml::Value::Mapping(block));
        let s = convert_value(&top, "pack", "t", &[], &[]).expect("a nested null is not a refusal");
        assert!(!s.contains("null") && !s.contains("filter") && !s.contains("trigger"), "{s}");
        assert!(s.contains("duration = \"60s\"") && s.contains("title = \"t\""), "{s}");
        crate::satz::parse(&s).unwrap_or_else(|e| panic!("{}\n---\n{}", e, s));
    }

    /// What the printer writes must parse as Satz. Every import shape rides on
    /// this.
    #[test]
    fn printed_output_parses_as_satz() {
        let mut body = serde_yaml::Mapping::new();
        body.insert("display_name".into(), "f".into());
        let mut block = serde_yaml::Mapping::new();
        block.insert("a".into(), serde_yaml::Value::Mapping(body));
        let mut top = serde_yaml::Mapping::new();
        top.insert("google_folder".into(), serde_yaml::Value::Mapping(block));
        let s = convert_value(&top, "pack", "t", &[("v".to_string(), "\"x\"".to_string())], &[]).unwrap();
        let f = crate::satz::parse(&s).unwrap_or_else(|e| panic!("{}\n---\n{}", e, s));
        assert!(f.params.iter().any(|(n, _, _)| n == "v"), "{}", s);
    }

    /// A literal Terraform reference keeps its braces doubled, and a multi-line
    /// string travels as one escaped Satz string.
    #[test]
    fn literal_blocks_and_tf_refs_escape() {
        let mut body = serde_yaml::Mapping::new();
        body.insert("d".into(), "line1\nline2\n".into());
        body.insert("m".into(), "${a.b.c}".into());
        let mut block = serde_yaml::Mapping::new();
        block.insert("i".into(), serde_yaml::Value::Mapping(body));
        let mut top = serde_yaml::Mapping::new();
        top.insert("section".into(), serde_yaml::Value::Mapping(block));
        let s = convert_value(&top, "pack", "t", &[], &[]).unwrap();
        assert!(s.contains("d = \"line1\\nline2\\n\""), "{s}");
        assert!(s.contains("m = \"${{a.b.c}}\""), "{s}");
    }

    /// A null in a list has no Satz spelling — a list cannot leave an element
    /// out the way a body leaves out a key — so the printer refuses rather than
    /// inventing one.
    #[test]
    fn a_null_list_element_is_refused() {
        let mut body = serde_yaml::Mapping::new();
        body.insert("k".into(), serde_yaml::Value::Sequence(vec!["a".into(), serde_yaml::Value::Null]));
        let mut block = serde_yaml::Mapping::new();
        block.insert("i".into(), serde_yaml::Value::Mapping(body));
        let mut top = serde_yaml::Mapping::new();
        top.insert("section".into(), serde_yaml::Value::Mapping(block));
        let e = convert_value(&top, "pack", "t", &[], &[]).unwrap_err();
        assert!(e.msg.contains("null values"), "{}", e.msg);
    }
}

#[cfg(test)]
mod type_key_tests {
    //! A discovered document names its containers without the provider prefix.
    //! Satz names every type in full, so the printer's output is normalized
    //! against the schemas before it is written.
    use super::*;

    fn types(t: &str) -> bool {
        matches!(
            t,
            "google_org_policy_policy"
                | "google_project_iam_member"
                | "google_folder"
                | "google_project"
                | "google_billing_budget"
        )
    }

    #[test]
    fn shorthand_keys_gain_the_provider_prefix() {
        let out = normalize_type_keys("org_policy_policy {\n  p {\n  }\n}\n", &types);
        assert!(out.starts_with("google_org_policy_policy {"), "{}", out);
    }

    #[test]
    fn nested_shorthand_gains_it_too() {
        let src = "project {\n  p1 {\n    project_iam_member {\n    }\n  }\n}\n";
        let out = normalize_type_keys(src, &types);
        assert!(out.contains("    google_project_iam_member {"), "{}", out);
    }

    /// Structure is not a reason to keep a bare keyword: `folder` and `project`
    /// are real Terraform types, so the short spelling is rewritten like any
    /// other. Satz has no keyword resource types at all — the schema is the only
    /// authority on what a type is called.
    #[test]
    fn structural_types_are_rewritten_too() {
        let out = normalize_type_keys("folder {\n  a {\n  }\n}\nproject {\n  b {\n  }\n}\n", &types);
        assert!(out.starts_with("google_folder {"), "{}", out);
        assert!(out.contains("\ngoogle_project {"), "{}", out);
    }

    /// Satz's own block keywords are a different thing entirely, and no
    /// `google_` type shadows them.
    #[test]
    fn satz_block_keywords_are_left_alone() {
        let out = normalize_type_keys("params {\n}\nterraform {\n}\nproviders {\n}\n", &types);
        assert!(out.starts_with("params {"), "{}", out);
        assert!(out.contains("\nterraform {"), "{}", out);
        assert!(out.contains("\nproviders {"), "{}", out);
    }

    /// Which words are Satz's own is the parser's answer, so a provider type under the
    /// prefixed name of one — `google_project_service` is real — changes nothing: every
    /// statement keyword stays where it opens its statement, and `project_service` stays
    /// in a project's body. A statement keyword that is a plain key inside a body
    /// (`action { … }` of a lifecycle rule) is a key like any other.
    #[test]
    fn a_word_the_parser_reads_itself_is_no_shorthand_whatever_the_provider_has() {
        let every_type = |_: &str| true;
        let prefixed_only = |t: &str| t.strip_prefix("google_").is_some_and(|w| crate::satz::STATEMENT_KEYWORDS.contains(&w) || matches!(w, "project_service" | "project" | "x"));
        for kw in crate::satz::STATEMENT_KEYWORDS {
            if crate::satz::bare_word_is_a_key(kw, true, true) {
                continue;
            }
            let src = format!("{} {{\n}}\n", kw);
            assert_eq!(normalize_type_keys(&src, &prefixed_only), src, "`{}` opens a statement at the top level", kw);
        }
        let src = "google_project {\n  p {\n    project_service {\n    }\n  }\n}\n";
        assert_eq!(normalize_type_keys(src, &prefixed_only), src);
        // a statement keyword the parser reads as a key inside a body is rewritten when a type answers to it
        assert!(crate::satz::bare_word_is_a_key("action", false, true));
        let out = normalize_type_keys("google_x {\n  r {\n    action {\n    }\n  }\n}\n", &prefixed_only);
        assert!(out.contains("    google_action {"), "{}", out);
        // and a type that exists under the bare name is never prefixed
        assert_eq!(normalize_type_keys(src, &every_type), src);
    }

    /// A nested attribute block no `google_` type shadows must be left alone.
    #[test]
    fn attribute_blocks_are_left_alone() {
        let out = normalize_type_keys("project_iam_member {\n  labels {\n  }\n}\n", &types);
        assert!(out.contains("  labels {"), "{}", out);
    }
}

/// What the printer writes, the parser reads back as written.
#[cfg(test)]
mod round_trip_tests {
    use super::*;
    use crate::satz::{parse, Entry, Key, StrPart, Value, STATEMENT_KEYWORDS};

    fn is_key(k: &Key, word: &str) -> bool {
        match k {
            Key::Ident(s) => s == word,
            Key::Str(parts) => matches!(parts.as_slice(), [StrPart::Lit(s)] if s == word),
        }
    }

    /// Every statement keyword, and the words that are keywords only by position, as a
    /// key in every place the printer writes one: the top level, a body, an object in a
    /// list — carrying a value and opening a block. Each comes back as that key.
    #[test]
    fn a_keyword_as_a_key_is_printed_so_that_it_parses_back_as_that_key() {
        let words: Vec<&str> = STATEMENT_KEYWORDS.iter().copied().chain(["each", "when", "by", "as", "not", "none", "true", "false", "all", "terraform", "providers"]).collect();
        for word in words {
            let mut labels = serde_yaml::Mapping::new();
            labels.insert(word.into(), "batch".into());
            let mut nested = serde_yaml::Mapping::new();
            nested.insert("x".into(), 1.into());
            let mut body = serde_yaml::Mapping::new();
            body.insert("labels".into(), serde_yaml::Value::Mapping(labels.clone()));
            body.insert(word.into(), "batch".into());
            body.insert("listed".into(), serde_yaml::Value::Sequence(vec![serde_yaml::Value::Mapping(labels)]));
            let mut blocks = serde_yaml::Mapping::new();
            blocks.insert(word.into(), serde_yaml::Value::Mapping(nested.clone()));
            let mut map = serde_yaml::Mapping::new();
            map.insert("b".into(), serde_yaml::Value::Mapping(body));
            map.insert("c".into(), serde_yaml::Value::Mapping(blocks));
            let mut top = serde_yaml::Mapping::new();
            top.insert("google_storage_bucket".into(), serde_yaml::Value::Mapping(map));
            // at the top level a value and a block cannot share a key: one document each
            let mut top_block = top.clone();
            top.insert(word.into(), "batch".into());
            top_block.insert(word.into(), serde_yaml::Value::Mapping(nested));

            for doc in [&top, &top_block] {
                let text = convert_value(doc, "estate", "e", &[], &[]).unwrap();
                let file = parse(&text).unwrap_or_else(|e| panic!("`{}` as a key does not parse back: {}\n{}", word, e, text));
                let [Entry::Map { key, body: map, .. }, at_top] = file.items.as_slice() else { panic!("`{}`: two top-level entries\n{}", word, text) };
                assert!(is_key(key, "google_storage_bucket"));
                assert!(matches!(at_top, Entry::Attr { key, .. } | Entry::Map { key, name: None, .. } if is_key(key, word)), "`{}` at the top level\n{}", word, text);
                let [Entry::Map { body: b, .. }, Entry::Map { body: c, .. }] = map.as_slice() else { panic!("`{}`: two bodies\n{}", word, text) };
                let [Entry::Map { body: labels, .. }, own, Entry::Attr { value: Value::List(listed), .. }] = b.as_slice() else { panic!("`{}`: three entries\n{}", word, text) };
                assert!(matches!(labels.as_slice(), [Entry::Attr { key, .. }] if is_key(key, word)), "`{}` in a nested block\n{}", word, text);
                assert!(matches!(own, Entry::Attr { key, .. } if is_key(key, word)), "`{}` in a body\n{}", word, text);
                assert!(matches!(listed.as_slice(), [Value::Obj(o)] if matches!(o.as_slice(), [Entry::Attr { key, .. }] if is_key(key, word))), "`{}` in an object of a list\n{}", word, text);
                assert!(matches!(c.as_slice(), [Entry::Map { key, name: None, .. }] if is_key(key, word)), "`{}` opening a block\n{}", word, text);
                // nothing became a statement
                assert!(file.hcl_blocks.is_empty() && file.params.is_empty() && file.claims.is_empty(), "`{}`\n{}", word, text);
            }
        }
    }

    /// A word the parser reads as a key stays bare: an import does not quote what needs none.
    #[test]
    fn a_key_is_quoted_only_where_the_bare_word_is_read_as_something_else() {
        let mut body = serde_yaml::Mapping::new();
        for k in ["action", "use", "interface", "name"] {
            body.insert(k.into(), "v".into());
        }
        let mut hcl = serde_yaml::Mapping::new();
        hcl.insert("x".into(), 1.into());
        body.insert("hcl".into(), serde_yaml::Value::Mapping(hcl));
        let mut map = serde_yaml::Mapping::new();
        map.insert("r".into(), serde_yaml::Value::Mapping(body));
        let mut top = serde_yaml::Mapping::new();
        top.insert("google_compute_firewall".into(), serde_yaml::Value::Mapping(map));
        let text = convert_value(&top, "estate", "e", &[], &[]).unwrap();
        for line in ["    action = \"v\"", "    \"use\" = \"v\"", "    interface = \"v\"", "    name = \"v\"", "    \"hcl\" {"] {
            assert!(text.lines().any(|l| l == line), "{}\n{}", line, text);
        }
    }
}
