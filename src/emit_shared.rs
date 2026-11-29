//! Block builders shared by the walk transpiler and the stage-B emitter
//! (docs/stage-b.md). Parity by construction: both pipelines call THESE
//! functions, so a block's shape is defined exactly once. Extracted verbatim
//! from the walk; the corpus snapshots gate the extraction.


/// Terraform label for an IAM member binding: hash of member + role (+ condition
/// debug rendering when present). `DefaultHasher::new()` has a fixed key, so the
/// label is stable across runs — and across pipelines.
pub(crate) fn iam_member_label(
    member: &str,
    role: &str,
    condition: Option<&serde_yaml::Value>,
    scope: &str,
) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    member.hash(&mut hasher);
    role.hash(&mut hasher);
    if let Some(cv) = condition {
        format!("{:?}", cv).hash(&mut hasher);
    }
    // Only an explicitly pinned scope enters the hash. Grants scoped by the
    // organization or by their structural node pass "" and keep the label they
    // have always had: it is the Terraform resource name, and renaming an IAM
    // binding is a destroy-and-create on every estate.
    if !scope.is_empty() {
        scope.hash(&mut hasher);
    }
    // The label is a Terraform resource name, so every character outside
    // [A-Za-z0-9_] has to go: interpolation syntax from a reference
    // ("${google_project.x.number}"), and the slashes and stars of a
    // principalSet member, which used to reach main.tf verbatim and made the
    // block unparseable. Members written as `<type>:<value>` are unaffected —
    // `@ . : -` mapped to `_` before and still do, so no existing label moves.
    let label_src: String = member
        .replace("${", "")
        .replace('}', "")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    format!("iam_{}_{:x}", label_src, hasher.finish())
}

/// The IAM member resource block. `member_expr` arrives prebuilt (members may
/// carry `${…}` references — the caller routes them through its template
/// helper); `condition_block` likewise when present.
#[allow(clippy::too_many_arguments)]
pub(crate) fn iam_member_block(
    resource_type: &str,
    label: &str,
    role: &str,
    member_expr: hcl::Expression,
    id_attribute: &str,
    parent_expr: hcl::Expression,
    condition_block: Option<hcl::Block>,
    provider_alias: Option<&str>,
) -> hcl::Block {
    let mut rb = hcl::Block::builder("resource")
        .add_label(resource_type)
        .add_label(label)
        .add_attribute(("role", string_to_hcl_expr(role)))
        .add_attribute(("member", member_expr))
        .add_attribute((id_attribute, parent_expr));
    if let Some(cond) = condition_block {
        rb = rb.add_block(cond);
    }
    if let Some(alias) = provider_alias {
        if let Ok(expr) = alias.parse::<hcl::Expression>() {
            rb = rb.add_attribute(("provider", expr));
        }
    }
    rb.build()
}

/// The Cloud Identity group resource block, defaults included: group_key from
/// id/email/domain, `parent = customers/<id>`, the two standard labels,
/// display_name falling back to the YAML key, `initial_group_config = EMPTY`.
pub(crate) fn group_block(
    group_name: &str,
    attrs: &serde_yaml::Mapping,
    customer_id: &str,
    customer_domain: &str,
    provider_alias: Option<&str>,
    lifecycle_block: Option<hcl::Block>,
) -> hcl::Block {
    let resource_name = group_resource_label(group_name);
    let mut builder =
        hcl::Block::builder("resource").add_label("google_cloud_identity_group").add_label(resource_name);

    if let Some(alias) = provider_alias {
        if let Ok(expr) = alias.parse::<hcl::Expression>() {
            builder = builder.add_attribute(("provider", expr));
        }
    }

    let email = group_email(group_name, attrs, customer_domain);
    builder = builder
        .add_block(hcl::Block::builder("group_key").add_attribute(("id", email)).build())
        .add_attribute(("parent", format!("customers/{}", customer_id)));

    let mut labels = hcl::Map::new();
    labels.insert("cloudidentity.googleapis.com/groups.discussion_forum".to_string(), hcl::Value::from(""));
    labels.insert("cloudidentity.googleapis.com/groups.security".to_string(), hcl::Value::from(""));
    builder = builder.add_attribute(("labels", hcl::Value::from(labels)));

    if let Some(dn) =
        attrs.get(serde_yaml::Value::String("display_name".to_string())).and_then(|v| v.as_str())
    {
        builder = builder.add_attribute(("display_name", dn.to_owned()));
    } else {
        builder = builder.add_attribute(("display_name", group_name.to_owned()));
    }
    if let Some(desc) =
        attrs.get(serde_yaml::Value::String("description".to_string())).and_then(|v| v.as_str())
    {
        builder = builder.add_attribute(("description", desc.to_owned()));
    }
    let igc = attrs
        .get(serde_yaml::Value::String("initial_group_config".to_string()))
        .and_then(|v| v.as_str())
        .unwrap_or("EMPTY");
    builder = builder.add_attribute(("initial_group_config", igc.to_owned()));

    if let Some(lc) = lifecycle_block {
        builder = builder.add_block(lc);
    }
    builder.build()
}

/// A group's `lifecycle` block, always ignoring `initial_group_config`: it is a
/// create-only attribute the live group does not report, so without this an
/// ADOPTED group plans as "must be replaced" — destroyed and recreated, with
/// its memberships (live-run F15). Merged with whatever lifecycle the block
/// declares; `ignore_changes = all` is left alone.
pub(crate) fn group_lifecycle(attrs: &serde_yaml::Mapping) -> Result<Option<hcl::Block>, String> {
    let mut lc = match attrs.get(serde_yaml::Value::String("lifecycle".into())) {
        Some(serde_yaml::Value::Mapping(m)) => m.clone(),
        _ => serde_yaml::Mapping::new(),
    };
    let key = serde_yaml::Value::String("ignore_changes".into());
    let igc = serde_yaml::Value::String("initial_group_config".into());
    match lc.get_mut(&key) {
        Some(serde_yaml::Value::Sequence(seq)) => {
            if !seq.contains(&igc) {
                seq.push(igc);
            }
        }
        Some(serde_yaml::Value::String(_)) => {}
        _ => {
            lc.insert(key, serde_yaml::Value::Sequence(vec![igc]));
        }
    }
    lifecycle_block(&serde_yaml::Value::Mapping(lc), &|_| None)
}

/// The folder resource block: display_name, parent, provider, optional labels
/// and lifecycle.
pub(crate) fn folder_block(
    resource_name: &str,
    display_name: hcl::Expression,
    parent_expr: hcl::Expression,
    provider_alias: Option<&str>,
    labels: Option<&serde_yaml::Value>,
    lifecycle_block: Option<hcl::Block>,
    extra_attrs: &[(String, serde_yaml::Value)],
) -> Result<hcl::Block, String> {
    let mut builder = hcl::Block::builder("resource")
        .add_label("google_folder")
        .add_label(resource_name)
        .add_attribute(hcl::Attribute::new("display_name", display_name))
        .add_attribute(hcl::Attribute::new("parent", parent_expr));
    // Every other attribute the folder declares (`deletion_protection`, `tags`,
    // …), rendered like any resource's — the fixed set above was defect #33.
    for (k, v) in extra_attrs {
        if let Some(expr) = render_value(v, &|_| None).map_err(|e| format!("`{}`: {}", k, e))? {
            builder = builder.add_attribute(hcl::Attribute::new(k.as_str(), expr));
        }
    }
    if let Some(alias) = provider_alias {
        if let Ok(expr) = alias.parse::<hcl::Expression>() {
            builder = builder.add_attribute(("provider", expr));
        }
    }
    if let Some(serde_yaml::Value::Mapping(labels_map)) = labels {
        let mut sorted: Vec<(&str, hcl::Expression)> = Vec::new();
        for (k, v) in labels_map {
            let Some(k) = k.as_str() else { continue };
            if let Some(expr) = render_value(v, &|_| None).map_err(|e| format!("`labels.{}`: {}", k, e))? {
                sorted.push((k, expr));
            }
        }
        sorted.sort_by_key(|(k, _)| *k);
        if !sorted.is_empty() {
            let mut object = hcl::Object::new();
            for (k, v) in sorted {
                object.insert(hcl::ObjectKey::from(k.to_string()), v);
            }
            builder = builder.add_attribute(("labels", hcl::Expression::Object(object)));
        }
    }
    if let Some(lc) = lifecycle_block {
        builder = builder.add_block(lc);
    }
    Ok(builder.build())
}

/// Anchor/tag resolver hook: the walk resolves YAML anchors and custom tags,
/// pipeline B's bodies arrive pre-resolved (`|_| None`).
pub(crate) type ValueResolver<'a> = &'a dyn Fn(&serde_yaml::Value) -> Option<serde_yaml::Value>;

/// YAML value → HCL expression; both pipelines call THIS. `Ok(None)` is a null, which
/// writes nothing. A value that has no HCL form is an error, never an attribute left
/// out: the caller names the attribute and the line.
pub(crate) fn render_value(v: &serde_yaml::Value, resolve: ValueResolver) -> Result<Option<hcl::Expression>, String> {
    if let Some(resolved) = resolve(v) {
        return render_value(&resolved, resolve);
    }
    Ok(Some(match v {
        serde_yaml::Value::Null => return Ok(None),
        serde_yaml::Value::Tagged(tagged) if tagged.tag == "!expr" => match &tagged.value {
            serde_yaml::Value::String(s) => {
                s.parse::<hcl::Expression>().map_err(|e| format!("`{}` is not an HCL expression: {}", s, one_line(&e.to_string())))?
            }
            other => return Err(format!("an expression is text, got {}", shown(other))),
        },
        serde_yaml::Value::Tagged(tagged) => return Err(format!("a value tagged `{}` has no HCL form", tagged.tag)),
        serde_yaml::Value::String(s) => string_to_hcl_expr(s),
        serde_yaml::Value::Bool(b) => hcl::Expression::from(*b),
        serde_yaml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                hcl::Expression::from(i)
            } else if let Some(u) = n.as_u64() {
                // above i64::MAX: still an integer, written digit for digit
                hcl::Expression::from(u)
            } else if let Some(f) = n.as_f64().filter(|f| f.is_finite()) {
                hcl::Expression::from(f)
            } else {
                return Err(format!("the number {} has no HCL form", n));
            }
        }
        serde_yaml::Value::Sequence(seq) => {
            let mut exprs: Vec<hcl::Expression> = Vec::with_capacity(seq.len());
            for item in seq {
                if let Some(expr) = render_value(item, resolve)? {
                    exprs.push(expr);
                }
            }
            hcl::Expression::Array(exprs)
        }
        serde_yaml::Value::Mapping(map) => {
            let mut hcl_obj = hcl::Object::new();
            for (mk, mv) in map {
                if let serde_yaml::Value::String(mks) = mk {
                    if let Some(mve) = render_value(mv, resolve).map_err(|e| format!("`{}`: {}", mks, e))? {
                        hcl_obj.insert(hcl::ObjectKey::from(mks.clone()), mve);
                    }
                }
            }
            hcl::Expression::Object(hcl_obj)
        }
    }))
}

/// A value as a message shows it: on one line, the way YAML writes it.
pub(crate) fn shown(v: &serde_yaml::Value) -> String {
    match v {
        serde_yaml::Value::String(s) => format!("\"{}\"", s),
        other => one_line(serde_yaml::to_string(other).unwrap_or_default().trim()),
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A value that must be text — an id, a path, a reference — or `Err` naming what was
/// written instead. `what` is the attribute as the estate writes it.
pub(crate) fn text_of<'a>(what: &str, v: &'a serde_yaml::Value) -> Result<&'a str, String> {
    match v {
        serde_yaml::Value::String(s) => Ok(s),
        serde_yaml::Value::Number(n) => Err(format!("`{}` is text, got the number {}", what, n)),
        serde_yaml::Value::Sequence(_) => Err(format!("`{}` is text, got a list", what)),
        serde_yaml::Value::Mapping(_) => Err(format!("`{}` is text, got a block", what)),
        other => Err(format!("`{}` is text, got {}", what, shown(other))),
    }
}

/// An `"import-id"` as written: the id the resource is imported under, in quotes.
pub(crate) fn import_id_text(v: &serde_yaml::Value) -> Result<&str, String> {
    text_of("\"import-id\"", v).map_err(|e| format!("{} — an import id is written in quotes", e))
}

/// YAML mapping → HCL block, schema-aware nesting with the walk's exact
/// no-schema heuristic. Extracted verbatim from `yaml_to_hcl_block`.
pub(crate) fn render_block(
    name: &str,
    v: &serde_yaml::Value,
    schema: Option<&crate::schema::BlockSchema>,
    resolve: ValueResolver,
) -> Result<Option<hcl::Block>, String> {
    if let serde_yaml::Value::Mapping(map) = v {
        let mut builder = hcl::Block::builder(name);
        for (bk, bv) in map {
            if let serde_yaml::Value::String(bks) = bk {
                let is_nested_block = if let Some(s) = schema {
                    s.block_types.contains_key(bks)
                } else {
                    // Heuristic if no schema
                    matches!(bv, serde_yaml::Value::Mapping(_) | serde_yaml::Value::Sequence(_))
                        && !matches!(bks.as_str(), "labels" | "metadata" | "annotations")
                };

                if is_nested_block {
                    let nested_schema = schema.and_then(|s| s.block_types.get(bks).map(|bts| &bts.block));
                    if let serde_yaml::Value::Sequence(seq) = bv {
                        for item in seq {
                            if let Some(nb) = render_block(bks, item, nested_schema, resolve)? {
                                builder = builder.add_block(nb);
                            }
                        }
                    } else if let Some(nb) = render_block(bks, bv, nested_schema, resolve)? {
                        builder = builder.add_block(nb);
                    }
                } else if let Some(val) = render_value(bv, resolve).map_err(|e| format!("`{}.{}`: {}", name, bks, e))? {
                    builder = builder.add_attribute((bks.as_str(), val));
                }
            }
        }
        Ok(Some(builder.build()))
    } else {
        Ok(None)
    }
}

/// Bare traversal expression (`google_project.x.project_id`) — the walk builds
/// these via `parse_hcl_expr`'s dotted-path branch; same construction here.
pub(crate) fn traversal_expr(path: &str) -> hcl::Expression {
    let parts: Vec<&str> = path.split('.').collect();
    if let Ok(var) = hcl::Variable::new(parts[0]) {
        let mut operators = Vec::new();
        for part in &parts[1..] {
            if let Ok(ident) = hcl::Identifier::new(*part) {
                operators.push(hcl::TraversalOperator::GetAttr(ident));
            }
        }
        hcl::Expression::from(hcl::Traversal { expr: hcl::Expression::Variable(var), operators })
    } else {
        hcl::Expression::from(path.to_string())
    }
}

/// One `google_project_service` block: project reference, service, optional
/// extra attrs (disable_on_destroy, …), provider.
pub(crate) fn project_service_block(
    label: &str,
    project_expr: hcl::Expression,
    service: &str,
    service_attrs: Option<&serde_yaml::Mapping>,
    provider_alias: Option<&str>,
    resolve: ValueResolver,
) -> Result<hcl::Block, String> {
    let mut service_builder = hcl::Block::builder("resource")
        .add_label("google_project_service")
        .add_label(label)
        .add_attribute(hcl::Attribute::new("project", project_expr))
        .add_attribute(("service", service.to_owned()));
    if let Some(alias) = provider_alias {
        if let Ok(expr) = alias.parse::<hcl::Expression>() {
            service_builder = service_builder.add_attribute(("provider", expr));
        }
    }
    if let Some(attrs) = service_attrs {
        for (k, v) in attrs {
            let serde_yaml::Value::String(k_str) = k else { continue };
            if k_str == "service" || k_str == "project" || k_str == "import-id" {
                continue;
            }
            if let Some(hcl_v) = render_value(v, resolve).map_err(|e| format!("service `{}`, `{}`: {}", service, k_str, e))? {
                service_builder = service_builder.add_attribute(hcl::Attribute::new(k_str.clone(), hcl_v));
            }
        }
    }
    Ok(service_builder.build())
}

/// The narrowest-context facts the generic emission inherits from: what the node
/// path says encloses the resource. A folder contributes a REFERENCE only
/// (`google_folder.x.name`); a project contributes both, because its id is a
/// value the estate writes and some attributes take it literally.
#[derive(Default, Clone)]
pub(crate) struct ResCtx {
    pub org_id: Option<String>,
    pub org_ref: Option<String>,
    pub folder_ref: Option<String>,
    pub project_id: Option<String>,
    pub project_ref: Option<String>,
}

/// `parse_hcl_expr` as a free function: interpolations are templates, dotted
/// paths are traversals, everything else a quoted string. Extracted verbatim.
pub(crate) fn parse_expr(s: &str) -> hcl::Expression {
    if s.contains("${") || s.contains("%{") {
        return string_to_hcl_expr(s);
    }
    if s.contains('.') && !s.contains('/') && !s.contains(':') {
        return traversal_expr(s);
    }
    hcl::Expression::from(s.to_string())
}

/// A value that may be a reference: text that is one `${…}` and nothing else is the
/// bare expression inside it (`data.google_active_folder.x.name`,
/// `local.interface.folder`), text with a reference inside a template, anything else a
/// string — a dotted literal (`example.com`) is no traversal here.
pub(crate) fn reference_expr(s: &str) -> hcl::Expression {
    if let Some(inner) = s.strip_prefix("${").and_then(|r| r.strip_suffix('}')) {
        if !inner.contains('}') && !inner.contains("${") {
            return parse_expr(inner.trim());
        }
    }
    string_to_hcl_expr(s)
}

/// Provider *reference* (`google-beta`, `google.google-beta`) as an unquoted
/// identifier/traversal; quoted-string fallback for non-identifier segments.
pub(crate) fn provider_ref_expr(s: &str) -> hcl::Expression {
    let mut parts = s.split('.');
    let first = parts.next().unwrap_or_default();
    let Ok(var) = hcl::Variable::new(first) else {
        return hcl::Expression::from(s.to_string());
    };
    let mut operators = Vec::new();
    for part in parts {
        let Ok(ident) = hcl::Identifier::new(part) else {
            return hcl::Expression::from(s.to_string());
        };
        operators.push(hcl::TraversalOperator::GetAttr(ident));
    }
    if operators.is_empty() {
        hcl::Expression::Variable(var)
    } else {
        hcl::Expression::from(hcl::Traversal { expr: hcl::Expression::Variable(var), operators })
    }
}

/// Argument-order shims so the extracted code keeps its original call shape.
fn render_value_r(resolve: ValueResolver, v: &serde_yaml::Value) -> Result<Option<hcl::Expression>, String> {
    render_value(v, resolve)
}
fn render_block_r(
    resolve: ValueResolver,
    name: &str,
    v: &serde_yaml::Value,
    schema: Option<&crate::schema::BlockSchema>,
) -> Result<Option<hcl::Block>, String> {
    render_block(name, v, schema, resolve)
}

/// Terraform `lifecycle` meta-argument block (bare identifiers for
/// ignore_changes/replace_triggered_by). Extracted verbatim from the walk.
pub(crate) fn lifecycle_block(v: &serde_yaml::Value, resolve: ValueResolver) -> Result<Option<hcl::Block>, String> {
    let serde_yaml::Value::Mapping(lc_map) = v else { return Ok(None); };
    let mut lc_builder = hcl::Block::builder("lifecycle");
    for (lk, lv) in lc_map {
        if let serde_yaml::Value::String(lks) = lk {
            match lks.as_str() {
                "ignore_changes" | "replace_triggered_by" => {
                    match lv {
                        serde_yaml::Value::Sequence(seq) => {
                            let exprs: Vec<hcl::Expression> = seq
                                .iter()
                                .filter_map(|item| item.as_str())
                                .filter_map(|s| s.parse::<hcl::Expression>().ok())
                                .collect();
                            lc_builder = lc_builder.add_attribute((lks.as_str(), hcl::Expression::Array(exprs)));
                        }
                        // Scalar form, e.g. `ignore_changes: all` -> bare keyword.
                        serde_yaml::Value::String(s) => {
                            if let Ok(expr) = s.parse::<hcl::Expression>() {
                                lc_builder = lc_builder.add_attribute((lks.as_str(), expr));
                            }
                        }
                        _ => {}
                    }
                }
                // create_before_destroy, prevent_destroy, etc.
                _ => {
                    if let Some(val) = render_value(lv, resolve).map_err(|e| format!("`lifecycle.{}`: {}", lks, e))? {
                        lc_builder = lc_builder.add_attribute((lks.as_str(), val));
                    }
                }
            }
        }
    }
    Ok(Some(lc_builder.build()))
}

/// The generic resource emission: context inheritance (schema-driven narrowest
/// scope), org-policy name/parent/spec handling, lifecycle, attr-vs-block by
/// schema. A project never arrives here — `emit_project` builds it, with its
/// services and its parent — so this walk holds no rule of its own about one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn single_resource_block(
tf_type: &str,
res_name: &str,
attrs: &serde_yaml::Mapping,
view: Option<&serde_yaml::Mapping>,
resource_schema: Option<&crate::schema::ResourceSchema>,
ctx: &ResCtx,
provider_alias: Option<&str>,
resolve: ValueResolver,
) -> Result<ResourceBlock, Box<dyn std::error::Error>> {
    let label = res_name.replace("-", "_");
    let mut needs_scope: Option<&'static str> = None;
    let mut block_builder = hcl::Block::builder("resource").add_label(tf_type).add_label(&label);

    if let Some(alias) = provider_alias {
        if !attrs.contains_key(serde_yaml::Value::String("provider".to_string())) {
            if let Ok(expr) = (alias).parse::<hcl::Expression>() {
                block_builder = block_builder.add_attribute(hcl::Attribute::new("provider", expr));
            }
        }
    }

    // Inheritance and Context Logic
    let mut final_attrs = attrs.clone();

    let import_id = match final_attrs.remove(serde_yaml::Value::String("import-id".to_string())) {
        Some(v) => Some(import_id_text(&v)?.to_string()),
        None => None,
    };
    // Removal of import-existing logic (as requested by user)
    final_attrs.remove(serde_yaml::Value::String("import-existing".to_string()));

    if tf_type == "google_org_policy_policy" {
        let name_val = attrs.get(serde_yaml::Value::String("name".to_string()))
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!(
                "google_org_policy_policy '{}' is missing a string 'name' attribute (it is mandatory)",
                res_name
            ))?;

        // The parent is a Resource Manager path, and the enclosing node gives one in
        // its own form: the organization reference is `organizations/<id>` and a
        // folder reference is `google_folder.x.name`, which resolves to `folders/<id>`
        // — but a project reference is `google_project.x.project_id`, the bare id, so
        // an organization policy inside a project writes `projects/<id>`.
        // `parent_text` is that path as TEMPLATE text (`${…}` around a reference), which
        // is what the policy's name is built from.
        let (resolved_parent_expr, parent_text): (Option<hcl::Expression>, Option<String>) =
            if let Some(v) = attrs.get(serde_yaml::Value::String("parent".to_string())) {
                let expr = render_value_r(resolve, v).map_err(|e| format!("`parent`: {}", e))?;
                let text = match (&expr, v.as_str()) {
                    (Some(hcl::Expression::String(s)), _) => Some(s.clone()),
                    // Interpolation, not a literal: without the helper hcl-rs
                    // would escape this to "$${...}/policies/...".
                    (Some(hcl::Expression::Traversal(_)), Some(s)) => Some(format!("${{{}}}", s)),
                    _ => None,
                };
                (expr, text)
            } else if let Some(p_ref) = ctx.project_ref.as_ref() {
                let text = format!("projects/${{{}}}", p_ref);
                (Some(string_to_hcl_expr(&text)), Some(text))
            } else if let Some(p_id) = ctx.project_id.as_ref() {
                let text = format!("projects/{}", p_id);
                (Some(hcl::Expression::from(text.clone())), Some(text))
            } else if let Some(node_ref) = ctx.folder_ref.as_ref().or(ctx.org_ref.as_ref()) {
                let expr = parse_expr(node_ref);
                let text = match &expr {
                    hcl::Expression::Traversal(_) => format!("${{{}}}", node_ref),
                    _ => node_ref.clone(),
                };
                (Some(expr), Some(text))
            } else {
                let org_id = ctx.org_id.as_ref().ok_or_else(|| format!(
                    "google_org_policy_policy '{}' has no 'parent' and no enclosing organization, folder or project to inherit one from",
                    res_name
                ))?;
                let text = format!("organizations/{}", org_id);
                (Some(hcl::Expression::from(text.clone())), Some(text))
            };

        // Calculate final name
        let final_name = match parent_text {
            Some(parent) if !name_val.contains('/') => {
                string_to_hcl_expr(&format!("{}/policies/{}", parent, name_val))
            }
            _ => string_to_hcl_expr(name_val),
        };

        block_builder = block_builder.add_attribute(("name", final_name));
        if let Some(p) = &resolved_parent_expr {
            block_builder = block_builder.add_attribute(("parent", p.clone()));
        }
    } else if let Some(schema) = resource_schema {
        // Narrowest Context Inheritance
        let project_params = ["project", "project_id"];
        let folder_params = ["folder", "folder_id"];
        let org_params = ["org_id", "organization"];

        let mut context_set = false;

        // 1. Try Project Context (Narrowest)
        if let Some(p_ref) = &ctx.project_ref {
            for p in project_params {
                if schema.block.attributes.contains_key(p) && !attrs.contains_key(serde_yaml::Value::String(p.to_string())) {
                    block_builder = block_builder.add_attribute(hcl::Attribute::new(p, parse_expr(p_ref)));
                    final_attrs.insert(serde_yaml::Value::String(p.to_string()), serde_yaml::Value::String(p_ref.clone()));
                    context_set = true;
                    break;
                }
            }
        } else if let Some(p_id) = &ctx.project_id {
            for p in project_params {
                if schema.block.attributes.contains_key(p) && !attrs.contains_key(serde_yaml::Value::String(p.to_string())) {
                    block_builder = block_builder.add_attribute(hcl::Attribute::new(p, p_id.clone()));
                    final_attrs.insert(serde_yaml::Value::String(p.to_string()), serde_yaml::Value::String(p_id.clone()));
                    context_set = true;
                    break;
                }
            }
        }

        // 2. Try Folder Context
        if !context_set {
            if let Some(f_ref) = &ctx.folder_ref {
                for f in folder_params {
                    if schema.block.attributes.contains_key(f) && !attrs.contains_key(serde_yaml::Value::String(f.to_string())) {
                        block_builder = block_builder.add_attribute(hcl::Attribute::new(f, parse_expr(f_ref)));
                        final_attrs.insert(serde_yaml::Value::String(f.to_string()), serde_yaml::Value::String(f_ref.clone()));
                        context_set = true;
                        break;
                    }
                }
            }
        }

        // 3. Try Organization Context
        if !context_set {
            if let Some(o_id) = &ctx.org_id {
                for o in org_params {
                    if schema.block.attributes.contains_key(o) && !attrs.contains_key(serde_yaml::Value::String(o.to_string())) {
                        block_builder = block_builder.add_attribute(hcl::Attribute::new(o, o_id.clone()));
                        final_attrs.insert(serde_yaml::Value::String(o.to_string()), serde_yaml::Value::String(o_id.clone()));
                        context_set = true;
                        break;
                    }
                }
            }
        }

        // A project or folder the type takes, neither inherited nor set: handed back
        // for the transpile to report as a message, which its caller renders or keeps.
        if !context_set {
            let needs_project = project_params.iter().any(|p| schema.block.attributes.contains_key(*p) && !attrs.contains_key(serde_yaml::Value::String(p.to_string())));
            let needs_folder = folder_params.iter().any(|f| schema.block.attributes.contains_key(*f) && !attrs.contains_key(serde_yaml::Value::String(f.to_string())));

            if needs_project {
                needs_scope = Some("project");
            } else if needs_folder {
                needs_scope = Some("folder");
            }
        }
    }

    for (k, v) in &final_attrs {
        if let serde_yaml::Value::String(k_str) = k {
            // the value as written: the view's where the entity has a rendering; every
            // decision below reads `attrs` and `final_attrs`, the judged values
            let v = view.and_then(|m| m.get(k)).unwrap_or(v);
            // Skip fields that were handled specially, but only if they were auto-injected
            // If they were explicitly provided in the YAML, we should process them
            let was_explicitly_provided = attrs.contains_key(k);
            let should_skip = if tf_type == "google_org_policy_policy" && (k_str == "name" || k_str == "constraint" || k_str == "parent") {
                true
            } else if ["project", "project_id", "folder", "folder_id", "org_id", "organization", "import-id", "import-existing"].contains(&k_str.as_str()) {
                // Only skip if it was auto-injected, not if explicitly provided
                !was_explicitly_provided
            } else {
                false
            };
            
            if should_skip {
                continue;
            }

            // Special handling for parameterized constraints in google_org_policy_policy
            // Supports both `spec` and `dry_run_spec` blocks with identical structure.
            if tf_type == "google_org_policy_policy" && (k_str == "spec" || k_str == "dry_run_spec") {
                if let serde_yaml::Value::Mapping(spec_map) = v {
                    if let Some(serde_yaml::Value::Sequence(rules_seq)) = spec_map.get(serde_yaml::Value::String("rules".to_string())) {
                        let mut spec_builder = hcl::Block::builder(k_str.as_str());

                        // Copy other spec fields
                        for (sk, sv) in spec_map {
                            if let serde_yaml::Value::String(sks) = sk {
                                if sks != "rules" {
                                    if let Some(val) = render_value_r(resolve, sv).map_err(|e| format!("`{}.{}`: {}", k_str, sks, e))? {
                                        spec_builder = spec_builder.add_attribute((sks.as_str(), val));
                                    }
                                }
                            }
                        }

                        for rule in rules_seq {
                            if let serde_yaml::Value::Mapping(rule_map) = rule {
                                let mut rule_builder = hcl::Block::builder("rules");
                                for (rk, rv) in rule_map {
                                    if let serde_yaml::Value::String(rks) = rk {
                                        if rks == "parameters" {
                                            // Parameters must be a JSON string. If the user provided
                                            // a structured YAML value, JSON-encode it. If it's already
                                            // a string, pass it through unchanged.
                                            match rv {
                                                serde_yaml::Value::Mapping(_) | serde_yaml::Value::Sequence(_) => {
                                                    if let Ok(json_str) = serde_json::to_string(rv) {
                                                        rule_builder = rule_builder.add_attribute((
                                                            "parameters",
                                                            hcl::Value::from(json_str),
                                                        ));
                                                    }
                                                }
                                                _ => {
                                                    if let Some(val) = render_value_r(resolve, rv).map_err(|e| format!("`{}.rules.parameters`: {}", k_str, e))? {
                                                        rule_builder = rule_builder.add_attribute((
                                                            "parameters",
                                                            val,
                                                        ));
                                                    }
                                                }
                                            }
                                        } else if rks == "values" {
                                            // `values` is a nested block whose fields (like
                                            // `allowed_values`, `denied_values`) must be
                                            // attributes, not nested blocks.
                                            if let serde_yaml::Value::Mapping(vmap) = rv {
                                                let mut values_builder = hcl::Block::builder("values");
                                                for (vk, vv) in vmap {
                                                    if let serde_yaml::Value::String(vks) = vk {
                                                        if let Some(val) = render_value_r(resolve, vv).map_err(|e| format!("`{}.rules.values.{}`: {}", k_str, vks, e))? {
                                                            values_builder = values_builder.add_attribute((
                                                                vks.as_str(),
                                                                val,
                                                            ));
                                                        }
                                                    }
                                                }
                                                rule_builder = rule_builder.add_block(values_builder.build());
                                            }
                                        } else if rks == "condition" {
                                            // `condition` remains a nested block with simple attributes.
                                            if let Some(blk) = render_block_r(resolve, rks, rv, None)? {
                                                rule_builder = rule_builder.add_block(blk);
                                            }
                                        } else if let Some(val) = render_value_r(resolve, rv).map_err(|e| format!("`{}.rules.{}`: {}", k_str, rks, e))? {
                                            // Simple attributes like "enforce"
                                            rule_builder = rule_builder.add_attribute((rks.as_str(), val));
                                        } else if let Some(blk) = render_block_r(resolve, rks, rv, None)? {
                                            rule_builder = rule_builder.add_block(blk);
                                        }
                                    }
                                }
                                spec_builder = spec_builder.add_block(rule_builder.build());
                            }
                        }
                        block_builder = block_builder.add_block(spec_builder.build());
                        continue; // Skip standard processing for spec
                    }
                }
            }

            // Special handling for the Terraform `lifecycle` meta-argument block.
            if k_str == "lifecycle" {
                if let Some(lc_block) = lifecycle_block(v, resolve)? {
                    block_builder = block_builder.add_block(lc_block);
                    continue; // Skip standard processing for lifecycle
                }
            }

            let is_block = if let Some(schema) = resource_schema {
                schema.block.block_types.contains_key(k_str)
            } else {
                matches!(v, serde_yaml::Value::Mapping(_) | serde_yaml::Value::Sequence(_)) && !matches!(k_str.as_str(), "labels" | "metadata" | "annotations")
            };

            if is_block {
                let nested_schema = resource_schema.and_then(|s| s.block.block_types.get(k_str).map(|bts| &bts.block));
                if let serde_yaml::Value::Sequence(seq) = v {
                    for item in seq {
                        if let Some(block) = render_block_r(resolve, k_str, item, nested_schema)? {
                            block_builder = block_builder.add_block(block);
                        }
                    }
                } else if let Some(block) = render_block_r(resolve, k_str, v, nested_schema)? {
                    block_builder = block_builder.add_block(block);
                }
            } else if k_str == "provider" {
                // A user-specified provider must render as a reference
                // (provider = google-beta), not a quoted string — the quoted form
                // is the pre-0.12 legacy syntax tofu warns about on every plan.
                if let serde_yaml::Value::String(p) = v {
                    block_builder = block_builder
                        .add_attribute(hcl::Attribute::new("provider", provider_ref_expr(p)));
                } else if let Some(val) = render_value_r(resolve, v).map_err(|e| format!("`provider`: {}", e))? {
                    block_builder = block_builder.add_attribute(hcl::Attribute::new("provider", val));
                }
            } else if let Some(val) = render_value_r(resolve, v).map_err(|e| format!("`{}`: {}", k_str, e))? {
                block_builder = block_builder.add_attribute(hcl::Attribute::new(k_str.as_str(), val));
            }
        }
    }

    Ok(ResourceBlock { block: block_builder.build(), import_id, label, needs_scope })
}

/// One resource as `single_resource_block` writes it.
pub(crate) struct ResourceBlock {
    pub block: hcl::Block,
    pub import_id: Option<String>,
    pub label: String,
    /// The scope the type takes that the resource neither sets nor inherits —
    /// `project` or `folder` — for the transpile to report as a message.
    pub needs_scope: Option<&'static str>,
}


/// The membership resources of one group: aggregated per member, sorted roles,
/// preferred_member_key + roles blocks. Extracted verbatim from the walk.
pub(crate) fn membership_blocks(
    group_name: &str,
    attrs: &serde_yaml::Mapping,
    provider_alias: Option<&str>,
) -> Vec<hcl::Block> {
    let resource_name = group_resource_label(group_name);
    let group_ref = format!("google_cloud_identity_group.{}.id", resource_name);
    let mut out = Vec::new();
    for (member_raw, roles_set) in aggregate_group_members(attrs) {
        let email = member_email(&member_raw);
        let membership_label = membership_resource_label(group_name, &member_raw);
        let mut mb = hcl::Block::builder("resource")
            .add_label("google_cloud_identity_group_membership")
            .add_label(&membership_label)
            .add_attribute(hcl::Attribute::new("group", parse_expr(&group_ref)))
            .add_block(
                hcl::Block::builder("preferred_member_key")
                    .add_attribute(("id", email.to_owned()))
                    .build(),
            );
        let mut sorted_roles: Vec<_> = roles_set.into_iter().collect();
        sorted_roles.sort();
        for role in sorted_roles {
            mb = mb.add_block(hcl::Block::builder("roles").add_attribute(("name", role)).build());
        }
        if let Some(alias) = provider_alias {
            if let Ok(expr) = alias.parse::<hcl::Expression>() {
                mb = mb.add_attribute(("provider", expr));
            }
        }
        out.push(mb.build());
    }
    out
}

/// Google-provider injections: the central billing project,
/// `user_project_override`, the impersonated identity, and the region the
/// estate's own `google` provider works in.
pub(crate) struct GoogleProviderDeps {
    pub infra_project: Option<String>,
    /// Precomputed impersonation SA email — Some only in cloud mode.
    pub impersonate: Option<String>,
    /// The `region` of the estate's default `google` provider, which every
    /// per-project alias carries as well. `None` when the estate's provider
    /// block names none, and then no alias names one either.
    pub region: Option<hcl::Expression>,
}

pub(crate) fn configure_google_provider(
    mut builder: hcl::BlockBuilder,
    project: Option<hcl::Expression>,
    has_billing_project: bool,
    has_user_project_override: bool,
    deps: &GoogleProviderDeps,
) -> hcl::BlockBuilder {
    let infra_project = deps.infra_project.as_deref();
    if let Some(project) = project {
        if !has_billing_project {
            let billing = infra_project.map(|p| hcl::Expression::from(p.to_string())).unwrap_or(project);
            builder = builder.add_attribute(("billing_project", billing));
        }
        if !has_user_project_override {
            builder = builder.add_attribute(("user_project_override", true));
        }
    } else if let Some(infra_pid) = infra_project {
        if !has_billing_project {
            builder = builder.add_attribute(("billing_project", infra_pid.to_string()));
        }
        if !has_user_project_override {
            builder = builder.add_attribute(("user_project_override", true));
        }
    }
    if let Some(sa_email) = &deps.impersonate {
        builder = builder.add_attribute(("impersonate_service_account", sa_email.clone()));
    }
    builder
}

/// One root provider block from a config mapping (the walk's provider loop body). `view`
/// is the mapping as written where a value of an organization's estate was spliced into it: the
/// values come from it, the decisions from `map`.
pub(crate) fn provider_block_from_map(
    p_name: &str,
    map: &serde_yaml::Mapping,
    view: Option<&serde_yaml::Mapping>,
    deps: &GoogleProviderDeps,
    resolve: ValueResolver,
) -> Result<hcl::Block, String> {
    let mut builder = hcl::Block::builder("provider").add_label(p_name);
    let mut has_alias = false;
    let mut project: Option<hcl::Expression> = None;
    let mut has_billing_project = false;
    let mut has_user_project_override = false;
    for (k, v) in map {
        if let serde_yaml::Value::String(k_str) = k {
            let written = view.and_then(|m| m.get(k)).unwrap_or(v);
            if k_str == "alias" { has_alias = true; }
            let value = render_value(written, resolve).map_err(|e| format!("provider `{}`, `{}`: {}", p_name, k_str, e))?;
            if k_str == "project" && v.as_str().is_some() { project = value.clone(); }
            if k_str == "billing_project" { has_billing_project = true; }
            if k_str == "user_project_override" { has_user_project_override = true; }
            if let Some(val) = value {
                builder = builder.add_attribute((k_str.as_str(), val));
            }
        }
    }
    if !has_alias {
        builder = builder.add_attribute(("alias", p_name));
    }
    if p_name == "google" || p_name == "google-beta" {
        builder = configure_google_provider(builder, project, has_billing_project, has_user_project_override, deps);
    }
    Ok(builder.build())
}

/// The per-project provider alias block: the default `google` provider scoped
/// to one project the estate declares. Every resource written inside that
/// project node is written with `provider = google.project_<label>`.
///
/// It differs from the default provider in the project only. The project is its
/// own quota project — `user_project_override` sends
/// `X-Goog-User-Project: <this project>`, so Google tests API enablement and
/// quota where the resource itself lives, which is the project the estate's
/// `project_service` entries enable. Billing the alias to the infrastructure
/// project instead demands every API on a second project as well and refuses
/// the create with a 403 naming that project.
///
/// The region is the estate's, from its own `google` provider block; an estate
/// whose provider names none gets an alias that names none, and a regional
/// resource that writes no `region` is refused by the provider rather than
/// created somewhere the estate never said.
pub(crate) fn project_provider_block(
    project_key: &str,
    project: hcl::Expression,
    deps: &GoogleProviderDeps,
) -> hcl::Block {
    let p_alias = format!("project_{}", project_key.replace('-', "_"));
    let mut builder = hcl::Block::builder("provider")
        .add_label("google")
        .add_attribute(("alias", p_alias))
        .add_attribute(hcl::Attribute::new("project", project.clone()))
        .add_attribute(hcl::Attribute::new("billing_project", project))
        .add_attribute(("user_project_override", true));
    if let Some(sa_email) = &deps.impersonate {
        builder = builder.add_attribute(("impersonate_service_account", sa_email.clone()));
    }
    if let Some(region) = &deps.region {
        builder = builder.add_attribute(("region", region.clone()));
    }
    builder.build()
}

// ---------------------------------------------------------------------------
// Cloud Identity group naming + HCL string helpers (moved from the retired walk)
//
// Shared with the adopter, which has to address exactly the resources the
// emitter writes. Keeping the derivation in one place is what stops it from
// computing a group email or a Terraform address the generated HCL code does not use.
// ---------------------------------------------------------------------------

/// Terraform label for a group's YAML key (`-` is not legal in an identifier).
pub(crate) fn group_resource_label(yaml_key: &str) -> String {
    yaml_key.replace('-', "_")
}

/// Full Terraform address of the `google_cloud_identity_group` written for `yaml_key`.
pub(crate) fn group_resource_address(yaml_key: &str) -> String {
    format!("google_cloud_identity_group.{}", group_resource_label(yaml_key))
}

/// The group's `group_key.id`: an explicit `id`, else an explicit `email`, else the YAML
/// key at the customer's primary domain.
pub(crate) fn group_email(
    yaml_key: &str,
    attrs: &serde_yaml::Mapping,
    customer_domain: &str,
) -> String {
    attrs
        .get(serde_yaml::Value::String("id".to_string()))
        .or_else(|| attrs.get(serde_yaml::Value::String("email".to_string())))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("{}@{}", yaml_key, customer_domain))
}

/// The YAML keys that contribute members, and the roles each implies.
pub(crate) const GROUP_ROLE_KEYS: [(&str, &[&str]); 3] = [
    ("member", &["MEMBER"]),
    ("manager", &["MEMBER", "MANAGER"]),
    ("owner", &["MEMBER", "OWNER"]),
];

/// One entry of a group's `member` / `manager` / `owner` list: the raw member
/// string (`user:a@example.com`), or an object `{ id = "user:a@…",
/// "import-id" = "groups/<g>/memberships/<m>" }` when the membership is adopted.
fn group_member_entry(v: &serde_yaml::Value) -> Option<(String, Option<String>)> {
    match v {
        serde_yaml::Value::String(s) => Some((s.clone(), None)),
        serde_yaml::Value::Mapping(m) => {
            let raw = m.get(serde_yaml::Value::String("id".into()))?.as_str()?.to_string();
            let import_id = m
                .get(serde_yaml::Value::String("import-id".into()))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            Some((raw, import_id))
        }
        _ => None,
    }
}

/// Members a group declares, as `raw YAML string -> roles`. Keyed by the raw string
/// (`user:a@example.com`), matching how the written resource label is derived.
pub(crate) fn aggregate_group_members(
    attrs: &serde_yaml::Mapping,
) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
    let mut aggregated: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for (key, roles) in GROUP_ROLE_KEYS {
        let Some(val) = attrs.get(serde_yaml::Value::String(key.to_string())) else {
            continue;
        };
        let members_vals = match val {
            serde_yaml::Value::Sequence(seq) => seq.clone(),
            serde_yaml::Value::String(s) => vec![serde_yaml::Value::String(s.clone())],
            _ => continue,
        };
        for member_val in members_vals {
            if let Some((member_raw, _)) = group_member_entry(&member_val) {
                let entry = aggregated.entry(member_raw).or_default();
                for role in roles {
                    entry.insert((*role).to_string());
                }
            }
        }
    }
    aggregated
}

/// The memberships a group adopts: `raw member string -> import id`, from the
/// object form of a member entry. Both pipelines write one `import` block per
/// entry, addressed by `membership_resource_address`.
pub(crate) fn group_member_import_ids(
    attrs: &serde_yaml::Mapping,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut out = std::collections::BTreeMap::new();
    for (key, _) in GROUP_ROLE_KEYS {
        let Some(serde_yaml::Value::Sequence(seq)) = attrs.get(serde_yaml::Value::String(key.to_string())) else {
            continue;
        };
        for v in seq {
            if let Some(id) = v.as_mapping().and_then(|m| m.get(serde_yaml::Value::String("import-id".into()))) {
                import_id_text(id).map_err(|e| format!("`{}`: {}", key, e))?;
            }
            if let Some((raw, Some(id))) = group_member_entry(v) {
                out.insert(raw, id);
            }
        }
    }
    Ok(out)
}

/// Strip a `user:` / `group:` / `serviceAccount:` prefix to get the bare member email.
pub(crate) fn member_email(member_raw: &str) -> &str {
    match member_raw.find(':') {
        Some(idx) => &member_raw[idx + 1..],
        None => member_raw,
    }
}

/// Terraform label for a membership. Hashed because a member email is not a legal
/// identifier; `DefaultHasher::new()` has a fixed key, so this is stable across runs.
pub(crate) fn membership_resource_label(group_yaml_key: &str, member_raw: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    group_yaml_key.hash(&mut hasher);
    member_raw.hash(&mut hasher);
    format!(
        "membership_{}_{:x}",
        group_resource_label(group_yaml_key),
        hasher.finish()
    )
}

/// Full Terraform address of the membership written for `member_raw` in `group_yaml_key`.
pub(crate) fn membership_resource_address(group_yaml_key: &str, member_raw: &str) -> String {
    format!(
        "google_cloud_identity_group_membership.{}",
        membership_resource_label(group_yaml_key, member_raw)
    )
}

/// One character of literal text as it stands between the quotes of an HCL quoted
/// string: a backslash, a quote, a line feed, a carriage return and a tab are written
/// as their escapes — a quote ends the string and a line break inside the quotes does
/// not parse — and every other character as itself. The one escaping of quoted text:
/// the template path below and `terraform.tfvars` both write through it.
pub(crate) fn push_quoted_char(out: &mut String, c: char) {
    match c {
        '\\' => out.push_str(r"\\"),
        '"' => out.push_str(r#"\""#),
        '\n' => out.push_str(r"\n"),
        '\r' => out.push_str(r"\r"),
        '\t' => out.push_str(r"\t"),
        other => out.push(other),
    }
}

/// Literal text as an HCL quoted string, quotes included. `${` and `%{` are written as
/// they are: the caller decides whether the text is a template.
pub(crate) fn quoted_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        push_quoted_char(&mut out, c);
    }
    out.push('"');
    out
}

/// Escape a string for use as HCL quoted-template source (`TemplateExpr::QuotedString`),
/// which the hcl crate writes between quotes verbatim. Literal text must arrive escaped
/// (`push_quoted_char`) or the output is invalid HCL (`filter = "metric.type="…""`,
/// a line break inside the quotes). Content
/// inside `${…}`/`%{…}` is expression context where quotes are legal raw, so it is left
/// untouched; `$${`/`%%{` are the literal escape sequences, not interpolation starts.
fn escape_template_literals(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len() + 8);
    let mut depth = 0usize;
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if depth == 0
            && (c == '$' || c == '%')
            && i + 2 < b.len()
            && b[i + 1] == b[i]
            && b[i + 2] == b'{'
        {
            out.push(c);
            out.push(c);
            out.push('{');
            i += 3;
            continue;
        }
        if (c == '$' || c == '%') && i + 1 < b.len() && b[i + 1] == b'{' {
            depth += 1;
            out.push(c);
            out.push('{');
            i += 2;
            continue;
        }
        if c == '}' && depth > 0 {
            depth -= 1;
            out.push('}');
            i += 1;
            continue;
        }
        if depth == 0 {
            push_quoted_char(&mut out, c);
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// A user-supplied string as an HCL expression: a template when it carries
/// `${…}`/`%{…}` interpolation, else a plain string literal — serializing a
/// reference as a literal would escape `${` to `$${` and silently break it.
pub(crate) fn string_to_hcl_expr(s: &str) -> hcl::Expression {
    if s.contains("${") || s.contains("%{") {
        hcl::Expression::TemplateExpr(Box::new(hcl::TemplateExpr::QuotedString(escape_template_literals(s))))
    } else {
        hcl::Expression::from(s.to_string())
    }
}

#[cfg(test)]
mod quoted_text_tests {
    //! What stands between the quotes of an HCL string. A line break written raw ends
    //! the file's HCL: `tofu` refuses the string at the first one.
    use super::*;

    fn written(s: &str) -> String {
        hcl::to_string(&hcl::Body::builder().add_attribute(("a", string_to_hcl_expr(s))).build()).expect("an attribute renders")
    }

    #[test]
    fn a_quoted_string_escapes_the_backslash_the_quote_and_the_line_breaks() {
        assert_eq!(quoted_string("plain"), r#""plain""#);
        assert_eq!(quoted_string("a\"b\\c"), r#""a\"b\\c""#);
        assert_eq!(quoted_string("one\ntwo\r\n\tthree"), r#""one\ntwo\r\n\tthree""#);
        assert_eq!(quoted_string("größe ${x} %{y}"), r#""größe ${x} %{y}""#, "a template marker is the caller's to judge");
    }

    #[test]
    fn a_template_with_a_line_break_is_one_line_of_hcl_that_parses_back() {
        let text = written("x ${local.y} \nline one\nline two\n\ttab \"q\" \\");
        assert_eq!(text, "a = \"x ${local.y} \\nline one\\nline two\\n\\ttab \\\"q\\\" \\\\\"\n");
        assert_eq!(text.lines().count(), 1, "{}", text);
        hcl::parse(&text).unwrap_or_else(|e| panic!("{}\n{}", e, text));
    }

    #[test]
    fn the_text_inside_an_interpolation_and_an_escaped_marker_are_written_as_they_are() {
        // quotes inside `${…}` are expression text; `$${` and `%%{` are the literal markers
        assert_eq!(written("${lookup(m, \"k\")} $${not} %%{not}"), "a = \"${lookup(m, \"k\")} $${not} %%{not}\"\n");
        // without a line break the template path writes what it wrote before
        assert_eq!(written("say \"hi\" to ${var.who}"), "a = \"say \\\"hi\\\" to ${var.who}\"\n");
    }

    #[test]
    fn a_string_without_a_template_marker_and_a_template_escape_a_line_break_alike() {
        assert_eq!(written("one\ntwo"), "a = \"one\\ntwo\"\n");
        assert_eq!(written("one\ntwo ${x}"), "a = \"one\\ntwo ${x}\"\n");
    }

    #[test]
    fn a_value_with_no_hcl_form_is_an_error_and_a_null_writes_nothing() {
        let none = |_: &serde_yaml::Value| None;
        assert_eq!(render_value(&serde_yaml::Value::Null, &none), Ok(None));
        // above i64::MAX: an integer still, digit for digit
        let big: serde_yaml::Value = serde_yaml::from_str("9223372036854775808").expect("a number");
        assert_eq!(render_value(&big, &none).expect("renders").map(|e| e.to_string()), Some("9223372036854775808".to_string()));
        let tagged = |tag: &str, value: serde_yaml::Value| {
            serde_yaml::Value::Tagged(Box::new(serde_yaml::value::TaggedValue { tag: serde_yaml::value::Tag::new(tag), value }))
        };
        let e = render_value(&tagged("expr", serde_yaml::Value::String("a +* b".into())), &none).expect_err("not an expression");
        assert!(e.contains("`a +* b` is not an HCL expression"), "{}", e);
        let e = render_value(&tagged("expr", serde_yaml::Value::Bool(true)), &none).expect_err("an expression is text");
        assert!(e.contains("an expression is text"), "{}", e);
        let e = render_value(&tagged("other", serde_yaml::Value::Bool(true)), &none).expect_err("an unknown tag");
        assert!(e.contains("has no HCL form"), "{}", e);
        // inside a list or a block the refusal survives, with the key it stands under
        let nested: serde_yaml::Value = serde_yaml::from_str("k: [1, !other x]").expect("yaml");
        let e = render_value(&nested, &none).expect_err("nested");
        assert!(e.starts_with("`k`: ") && e.contains("has no HCL form"), "{}", e);
        let scalar: serde_yaml::Value = serde_yaml::from_str("k: !other x").expect("yaml");
        let e = render_block("b", &scalar, None, &none).expect_err("a block");
        assert!(e.contains("`b.k`"), "{}", e);
    }

    #[test]
    fn text_is_text_and_anything_else_is_named() {
        assert_eq!(text_of("parent", &serde_yaml::Value::String("folders/1".into())), Ok("folders/1"));
        let e = import_id_text(&serde_yaml::Value::Number(5.into())).expect_err("a number");
        assert_eq!(e, "`\"import-id\"` is text, got the number 5 — an import id is written in quotes");
        assert_eq!(text_of("parent", &serde_yaml::Value::Bool(true)).expect_err("a bool"), "`parent` is text, got true");
        assert_eq!(text_of("parent", &serde_yaml::Value::Sequence(Vec::new())).expect_err("a list"), "`parent` is text, got a list");
    }
}
