//! `scan-plan` and `generate-migration`: a rename in the estate is a delete and a create
//! in the plan, and a `state mv` in a script instead.
//!
//! `scan-plan` pairs a resource to delete with a resource to create only on what the
//! plan states about both: the same type, and the same value under every identity key
//! of that type the two sides both carry — at least one. One candidate is a pair; none
//! or several is listed as not matched, with the candidates, for a human to decide.
//! Nothing is read out of an address.

use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Deserialize)]
struct PlanJson {
    resource_changes: Vec<ResourceChange>,
}

#[derive(Debug, Deserialize)]
struct ResourceChange {
    address: String,
    #[serde(rename = "type")]
    resource_type: String,
    change: Change,
}

#[derive(Debug, Deserialize)]
struct Change {
    actions: Vec<String>,
    before: Option<Value>,
    after: Option<Value>,
}

/// What `scan-plan` read out of a plan.
#[derive(Debug, PartialEq)]
pub struct Scan {
    /// old address → new address, one line per pair the plan decides
    pub mapping: BTreeMap<String, String>,
    /// resources to delete that no single resource to create answers, each with the reason
    pub unmatched: Vec<Unmatched>,
    pub deletions: usize,
    pub creations: usize,
}

#[derive(Debug, PartialEq)]
pub struct Unmatched {
    pub address: String,
    pub reason: String,
}

impl Scan {
    /// The lines `scan-plan` prints: the count, and every resource it did not pair.
    pub fn report(&self) -> String {
        let mut out = format!(
            "{} state move(s) out of {} resource(s) to delete and {} to create\n",
            self.mapping.len(),
            self.deletions,
            self.creations
        );
        if !self.unmatched.is_empty() {
            out.push_str(&format!(
                "not matched ({}) — each stays a delete and a create; where one is a rename, add its line `<old address>: <new address>` to the mapping:\n",
                self.unmatched.len()
            ));
            for u in &self.unmatched {
                out.push_str(&format!("  {}: {}\n", u.address, u.reason));
            }
        }
        out
    }
}

pub fn scan_plan(plan_path: &Path) -> Result<Scan, Box<dyn std::error::Error>> {
    let content = crate::fsx::read_to_string(plan_path)?;
    scan(&content).map_err(|e| format!("{}: {}", plan_path.display(), e).into())
}

fn scan(plan_json: &str) -> Result<Scan, String> {
    let plan: PlanJson = serde_json::from_str(plan_json)
        .map_err(|e| format!("not the plan JSON `tofu show -json <plan file>` prints ({e})"))?;

    let only = |rc: &ResourceChange, action: &str| rc.change.actions.len() == 1 && rc.change.actions[0] == action;
    let deletions: Vec<&ResourceChange> = plan.resource_changes.iter().filter(|rc| only(rc, "delete")).collect();
    let creations: Vec<&ResourceChange> = plan.resource_changes.iter().filter(|rc| only(rc, "create")).collect();

    // per deletion, the creations that answer it
    let candidates: Vec<Vec<usize>> = deletions
        .iter()
        .map(|del| {
            creations
                .iter()
                .enumerate()
                .filter(|(_, cre)| cre.resource_type == del.resource_type)
                .filter(|(_, cre)| match (&del.change.before, &cre.change.after) {
                    (Some(before), Some(after)) => same_identity(&del.resource_type, before, after),
                    _ => false,
                })
                .map(|(i, _)| i)
                .collect()
        })
        .collect();
    // per creation, the deletions it answers: a creation two deletions claim is no pair
    let claimed_by = |creation: usize| -> Vec<&str> {
        deletions.iter().zip(&candidates).filter(|(_, c)| c.contains(&creation)).map(|(d, _)| d.address.as_str()).collect()
    };

    let mut mapping = BTreeMap::new();
    let mut unmatched = Vec::new();
    for (del, found) in deletions.iter().zip(&candidates) {
        let keys = identity_keys(&del.resource_type).join(", ");
        let reason = match found.as_slice() {
            [] => {
                let same_type: Vec<&str> =
                    creations.iter().filter(|c| c.resource_type == del.resource_type).map(|c| c.address.as_str()).collect();
                if same_type.is_empty() {
                    format!("the plan creates no {}", del.resource_type)
                } else {
                    format!(
                        "no {} to create carries the same values ({}) — to create: {}",
                        del.resource_type,
                        keys,
                        same_type.join(", ")
                    )
                }
            }
            [one] => {
                let claims = claimed_by(*one);
                if claims.len() == 1 {
                    mapping.insert(del.address.clone(), creations[*one].address.clone());
                    continue;
                }
                format!(
                    "{} carries the same values ({}), and so do {} resources to delete: {}",
                    creations[*one].address,
                    keys,
                    claims.len(),
                    claims.join(", ")
                )
            }
            several => format!(
                "{} resources to create carry the same values ({}): {}",
                several.len(),
                keys,
                several.iter().map(|i| creations[*i].address.as_str()).collect::<Vec<_>>().join(", ")
            ),
        };
        unmatched.push(Unmatched { address: del.address.clone(), reason });
    }

    Ok(Scan { mapping, unmatched, deletions: deletions.len(), creations: creations.len() })
}

/// The attributes that say which object a resource of this type is. `group_key.id` is
/// the `id` of a group's first `group_key` block.
fn identity_keys(res_type: &str) -> &'static [&'static str] {
    match res_type {
        "google_project" => &["project_id", "folder_id", "org_id", "name"],
        "google_folder" => &["display_name", "parent"],
        "google_project_service" => &["project", "service"],
        "google_service_account" => &["account_id", "project"],
        "google_storage_bucket" => &["name", "project"],
        "google_storage_bucket_iam_member" => &["bucket", "member", "role"],
        "google_bigquery_dataset" => &["dataset_id", "project"],
        "google_bigquery_data_transfer_config" => &["display_name", "data_source_id", "project"],
        "google_pubsub_subscription" => &["name", "topic", "project"],
        "google_pubsub_topic" => &["name", "project"],
        "google_cloud_identity_group" => &["group_key.id", "display_name", "description"],
        "google_org_policy_policy" => &["name", "parent"],
        t if t.contains("iam_member") || t.contains("iam_binding") => &["member", "role", "project", "folder", "org_id", "members", "bucket"],
        _ => &["name", "id", "project_id", "bucket", "dataset_id"],
    }
}

/// The value under one identity key, as text; `None` where the side does not state it —
/// the key is absent or null, which is how a plan writes a value it learns at apply.
fn identity_value(v: &Value, key: &str) -> Option<String> {
    let found = match key {
        "group_key.id" => v.get("group_key")?.as_array()?.first()?.get("id")?,
        _ => v.get(key)?,
    };
    match found {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// Whether the resource to delete and the resource to create are one object as far as the
/// plan states: every identity key both sides carry holds the same value, and there is at
/// least one such key. Two sides with no key in common are not compared, and do not match.
fn same_identity(res_type: &str, before: &Value, after: &Value) -> bool {
    let mut compared = 0;
    for key in identity_keys(res_type) {
        if let (Some(b), Some(a)) = (identity_value(before, key), identity_value(after, key)) {
            if b != a {
                return false;
            }
            compared += 1;
        }
    }
    compared > 0
}

/// A word for `sh`: in single quotes, a `'` inside written `'\''`. An address holds one
/// in a `for_each` key the estate wrote with it.
fn shell_word(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn generate_migration(mapping_path: &Path, output_path: &Path, tf_tool: &str, hcl_dir: &str) -> Result<(), Box<dyn std::error::Error>> {
    let content = crate::fsx::read_to_string(mapping_path)?;
    let mapping: BTreeMap<String, String> =
        serde_yaml::from_str(&content).map_err(|e| format!("{}: not a mapping of old address to new address ({})", mapping_path.display(), e))?;
    let total = mapping.len();

    // The generated script survives contact with a real GCS backend: it cds
    // into hcl_dir itself instead of assuming the caller is there, paces the
    // writes (the state is ONE object with a per-object mutation rate limit —
    // 136 consecutive moves once produced five 429s), retries a 429 with
    // backoff, and ends with an honest summary instead of a silent scroll.
    let mut script = String::new();
    script.push_str("#!/bin/bash\n\n");
    script.push_str(&format!("TF_TOOL={}\n", shell_word(tf_tool)));
    script.push_str(&format!("HCL_DIR={}\n\n", shell_word(hcl_dir)));
    script.push_str(
        r#"if ! command -v "$TF_TOOL" &> /dev/null; then
    echo "Error: $TF_TOOL could not be found"
    exit 1
fi
cd "$HCL_DIR" || exit 1

"#,
    );
    script.push_str(&format!("total={}\nmoved=0\nfailed=0\n\n", total));
    script.push_str(
        r#"mv_state() {
    local old="$1" new="$2" attempt out
    for attempt in 1 2 3; do
        if out=$("$TF_TOOL" state mv "$old" "$new" 2>&1); then
            printf '%s\n' "$out"
            moved=$((moved+1))
            return 0
        fi
        # A 429 is the backend's rate limit; the state is untouched. Back off, retry.
        if printf '%s' "$out" | grep -q '429'; then
            sleep $((attempt * 2))
            continue
        fi
        break
    done
    printf '%s\n' "$out" >&2
    echo "FAILED: $old -> $new" >&2
    failed=$((failed+1))
    return 1
}

"#,
    );
    for (old, new) in &mapping {
        script.push_str(&format!("mv_state {} {}\nsleep 1\n", shell_word(old), shell_word(new)));
    }
    script.push_str(
        r#"
echo
echo "state moves: $moved moved, $failed failed (of $total)"
if [ "$failed" -gt 0 ]; then
    echo "fix the FAILED moves and re-run (addresses already moved will report 'not found')" >&2
    exit 1
fi
"#,
    );

    crate::fsx::write(output_path, script)?;
    Ok(())
}

#[cfg(test)]
mod migration_script_tests {
    use super::*;

    #[test]
    fn generated_script_paces_retries_and_summarizes() {
        let dir = std::env::temp_dir().join(format!("satz-genmig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mapping = dir.join("mapping.yaml");
        std::fs::write(&mapping, "google_project.old: google_project.new\n").unwrap();
        let out = dir.join("migrate.sh");
        generate_migration(&mapping, &out, "tofu", "/work/hcl").unwrap();
        let script = std::fs::read_to_string(&out).unwrap();
        assert!(script.contains("TF_TOOL='tofu'"), "{script}");
        assert!(script.contains("HCL_DIR='/work/hcl'"), "{script}");
        assert!(script.contains("cd \"$HCL_DIR\""), "{script}");
        assert!(script.contains("mv_state 'google_project.old' 'google_project.new'"), "{script}");
        assert!(script.contains("sleep 1"), "{script}");
        assert!(script.contains("grep -q '429'"), "{script}");
        assert!(script.contains("state moves:"), "{script}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// An address with a `for_each` key holds `"`, and may hold `'`, `$` and a space: the
    /// script hands `sh` each address as one word, read back here by `sh` itself.
    #[cfg(unix)]
    #[test]
    fn an_address_reaches_state_mv_as_the_word_it_is() {
        let dir = std::env::temp_dir().join(format!("satz-genmig-quote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("it's $HOME")).unwrap();
        let old = r#"google_project_iam_member.grants["it's $(touch pwned) `x` \\ \"a\""]"#;
        let new = "google_project_iam_member.grants_new[\"it's\"]";
        let mapping = dir.join("mapping.yaml");
        std::fs::write(&mapping, serde_yaml::to_string(&BTreeMap::from([(old, new)])).unwrap()).unwrap();
        // a stand-in for the tool: it writes each argument it gets on a line of its own
        let tool = dir.join("it's $HOME/tool.sh");
        std::fs::write(&tool, "printf '%s\\n' \"$@\" > args.txt\n").unwrap();
        let out = dir.join("migrate.sh");
        let hcl_dir = dir.join("it's $HOME");
        generate_migration(&mapping, &out, "sh", &hcl_dir.to_string_lossy()).unwrap();
        // `sleep 1` paces a real backend; the test does not wait for it
        let script = std::fs::read_to_string(&out).unwrap().replace("\"$TF_TOOL\" state mv", "\"$TF_TOOL\" ./tool.sh state mv").replace("sleep 1\n", "");
        std::fs::write(&out, script).unwrap();
        let run = std::process::Command::new("bash").arg(&out).output().unwrap();
        assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
        assert_eq!(std::fs::read_to_string(hcl_dir.join("args.txt")).unwrap(), format!("state\nmv\n{old}\n{new}\n"));
        assert!(!hcl_dir.join("pwned").exists() && !dir.join("pwned").exists(), "the address was run as a command");
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod scan_tests {
    use super::*;
    use serde_json::json;

    fn change(address: &str, action: &str, values: Value) -> Value {
        let ty = address.split('.').next().unwrap();
        let (before, after) = if action == "delete" { (values, Value::Null) } else { (Value::Null, values) };
        json!({ "address": address, "type": ty, "change": { "actions": [action], "before": before, "after": after } })
    }

    fn scan_of(changes: Vec<Value>) -> Scan {
        scan(&json!({ "format_version": "1.2", "resource_changes": changes }).to_string()).unwrap()
    }

    fn reason<'a>(s: &'a Scan, address: &str) -> &'a str {
        &s.unmatched.iter().find(|u| u.address == address).unwrap_or_else(|| panic!("{address} is not listed: {s:?}")).reason
    }

    #[test]
    fn one_creation_with_the_same_identity_is_a_pair() {
        let s = scan_of(vec![
            change("google_storage_bucket.old", "delete", json!({ "name": "acme-logs", "project": "acme-infra", "location": "EU" })),
            change("google_storage_bucket.new", "create", json!({ "name": "acme-logs", "project": "acme-infra" })),
            change("google_storage_bucket.other", "create", json!({ "name": "acme-data", "project": "acme-infra" })),
            // a replace is neither a deletion nor a creation
            json!({ "address": "google_storage_bucket.r", "type": "google_storage_bucket",
                    "change": { "actions": ["delete", "create"], "before": { "name": "acme-logs" }, "after": { "name": "acme-logs" } } }),
        ]);
        assert_eq!(s.mapping, BTreeMap::from([("google_storage_bucket.old".to_string(), "google_storage_bucket.new".to_string())]));
        assert!(s.unmatched.is_empty(), "{s:?}");
        assert_eq!((s.deletions, s.creations), (1, 2));
    }

    #[test]
    fn a_key_only_one_side_states_is_not_compared_but_one_key_must_be() {
        // `project` is known at apply on the creation: `name` decides
        let s = scan_of(vec![
            change("google_pubsub_topic.old", "delete", json!({ "name": "events", "project": "acme-infra" })),
            change("google_pubsub_topic.new", "create", json!({ "name": "events", "project": null })),
        ]);
        assert_eq!(s.mapping.len(), 1, "{s:?}");
        // no key on both sides: nothing was compared, so nothing matched
        let s = scan_of(vec![
            change("google_pubsub_topic.old", "delete", json!({ "name": "events" })),
            change("google_pubsub_topic.new", "create", json!({ "labels": {} })),
        ]);
        assert!(s.mapping.is_empty(), "{s:?}");
        let why = reason(&s, "google_pubsub_topic.old");
        assert!(why.contains("google_pubsub_topic.new") && why.contains("name, project"), "{why}");
    }

    #[test]
    fn an_address_decides_nothing() {
        // the same label after `ci-`, a different bucket: once paired by the address
        let s = scan_of(vec![
            change("google_storage_bucket.ci-logs", "delete", json!({ "name": "acme-logs" })),
            change("google_storage_bucket.logs", "create", json!({ "name": "acme-audit" })),
        ]);
        assert!(s.mapping.is_empty(), "{s:?}");
        // and a value is compared whole: `projects/acme-infra` is not `acme-infra`, `Logs` is not `logs`
        let s = scan_of(vec![
            change("google_project_service.a", "delete", json!({ "project": "projects/acme-infra", "service": "run.googleapis.com" })),
            change("google_project_service.b", "create", json!({ "project": "acme-infra", "service": "run.googleapis.com" })),
            change("google_folder.a", "delete", json!({ "display_name": "Logs" })),
            change("google_folder.b", "create", json!({ "display_name": "logs" })),
        ]);
        assert!(s.mapping.is_empty(), "{s:?}");
        assert_eq!(s.unmatched.len(), 2);
    }

    #[test]
    fn several_candidates_are_listed_and_none_is_taken() {
        let grant = json!({ "role": "roles/viewer", "member": "group:gcp-viewers@example.com" });
        let s = scan_of(vec![
            change("google_project_iam_member.old", "delete", grant.clone()),
            change("google_project_iam_member.new_a", "create", grant.clone()),
            change("google_project_iam_member.new_b", "create", grant.clone()),
        ]);
        assert!(s.mapping.is_empty(), "{s:?}");
        let why = reason(&s, "google_project_iam_member.old");
        assert!(why.starts_with("2 resources to create") && why.contains("new_a") && why.contains("new_b"), "{why}");

        // two deletions and one creation: the creation is nobody's
        let s = scan_of(vec![
            change("google_project_iam_member.old_a", "delete", grant.clone()),
            change("google_project_iam_member.old_b", "delete", grant.clone()),
            change("google_project_iam_member.new", "create", grant),
        ]);
        assert!(s.mapping.is_empty(), "{s:?}");
        let why = reason(&s, "google_project_iam_member.old_a");
        assert!(why.contains("google_project_iam_member.new") && why.contains("old_a") && why.contains("old_b"), "{why}");
        assert!(s.report().contains("not matched (2)"), "{}", s.report());
    }

    #[test]
    fn a_group_is_the_id_of_its_group_key() {
        let group = |id: &str| json!({ "display_name": "Viewers", "group_key": [{ "id": id }] });
        let s = scan_of(vec![
            change("google_cloud_identity_group.old", "delete", group("gcp-viewers@example.com")),
            change("google_cloud_identity_group.other", "create", group("gcp-admins@example.com")),
            change("google_cloud_identity_group.new", "create", group("gcp-viewers@example.com")),
        ]);
        assert_eq!(s.mapping.get("google_cloud_identity_group.old").map(String::as_str), Some("google_cloud_identity_group.new"));
    }

    #[test]
    fn a_deletion_with_no_creation_of_its_type_says_so() {
        let s = scan_of(vec![change("google_folder.gone", "delete", json!({ "display_name": "Gone" }))]);
        assert_eq!(reason(&s, "google_folder.gone"), "the plan creates no google_folder");
        assert!(s.report().starts_with("0 state move(s) out of 1 resource(s) to delete and 0 to create"), "{}", s.report());
    }

    #[test]
    fn a_json_file_without_resource_changes_is_no_plan() {
        let e = scan(r#"{ "format_version": "1.0", "values": {} }"#).unwrap_err();
        assert!(e.contains("resource_changes") && e.contains("tofu show -json"), "{e}");
        assert!(scan("not json").is_err());
        // a plan that changes nothing states an empty list
        let s = scan(r#"{ "resource_changes": [] }"#).unwrap();
        assert!(s.mapping.is_empty() && s.unmatched.is_empty());
    }
}
