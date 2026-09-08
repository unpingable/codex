use pretty_assertions::assert_eq;

use crate::profile::ProfileSelection;
use crate::profile::ProfileStore;
use crate::profile::ProfilesFileV1;
use crate::protocol::ReviewStage;

fn valid_profiles_json() -> serde_json::Value {
    serde_json::json!({
        "schema": "codex.review.profiles.v1",
        "profiles": [{
            "profile_id": "generic-basic",
            "revision": "1",
            "stage": "generic_tool_proposal",
            "requirements": [{
                "requirement_id": "R1-tools",
                "description": "only bounded tools allowed",
                "predicate": {"type": "tool_name_in", "values": ["exec_command", "update_plan"]}
            }]
        }]
    })
}

fn parse(value: serde_json::Value) -> Result<ProfilesFileV1, String> {
    ProfilesFileV1::from_json(&serde_json::to_string(&value).expect("serialize"))
        .map_err(|error| error.to_string())
}

#[test]
fn valid_bundle_parses_and_selects_by_stage() {
    let file = parse(valid_profiles_json()).expect("valid bundle");
    let store = ProfileStore::new(file);
    let (selection, profile) = store.select(ReviewStage::GenericToolProposal);
    assert_eq!(selection, ProfileSelection::Selected);
    assert_eq!(
        profile.map(|p| p.profile_id.as_str()),
        Some("generic-basic")
    );
    assert_eq!(
        store.select(ReviewStage::PreparedApplyPatch).0,
        ProfileSelection::NoApplicableProfile
    );
}

#[test]
fn multiple_profiles_for_one_stage_are_ambiguous() {
    let mut value = valid_profiles_json();
    let second = value["profiles"][0].clone();
    value["profiles"].as_array_mut().expect("array").push({
        let mut second = second;
        second["profile_id"] = serde_json::json!("generic-other");
        second
    });
    let file = parse(value).expect("valid bundle");
    let store = ProfileStore::new(file);
    assert_eq!(
        store.select(ReviewStage::GenericToolProposal).0,
        ProfileSelection::Ambiguous
    );
}

#[test]
fn unknown_schema_version_is_rejected() {
    let mut value = valid_profiles_json();
    value["schema"] = serde_json::json!("codex.review.profiles.v0");
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("unknown profiles schema"), "{error}");
}

#[test]
fn malformed_json_is_rejected() {
    let error = ProfilesFileV1::from_json("{not json").expect_err("must reject");
    assert!(error.to_string().contains("malformed profiles JSON"));
}

#[test]
fn unknown_fields_are_rejected() {
    let mut value = valid_profiles_json();
    value["profiles"][0]["skip_approval"] = serde_json::json!(true);
    parse(value).expect_err("unknown authority-style field must be rejected");
}

#[test]
fn duplicate_profile_identity_is_rejected() {
    let mut value = valid_profiles_json();
    let dup = value["profiles"][0].clone();
    value["profiles"].as_array_mut().expect("array").push(dup);
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("duplicate profile"), "{error}");
}

#[test]
fn empty_requirements_are_rejected() {
    let mut value = valid_profiles_json();
    value["profiles"][0]["requirements"] = serde_json::json!([]);
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("no requirements"), "{error}");
}

#[test]
fn duplicate_requirement_ids_are_rejected() {
    let mut value = valid_profiles_json();
    let dup = value["profiles"][0]["requirements"][0].clone();
    value["profiles"][0]["requirements"]
        .as_array_mut()
        .expect("array")
        .push(dup);
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("duplicates requirement id"), "{error}");
}

#[test]
fn stage_incompatible_predicates_are_rejected() {
    // A patch-only predicate under a generic profile must fail at load time,
    // not fabricate a false predicate at review time.
    let mut value = valid_profiles_json();
    value["profiles"][0]["requirements"][0]["predicate"] =
        serde_json::json!({"type": "patch_no_delete"});
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("not applicable to stage"), "{error}");

    // And an MCP predicate under a patch profile.
    let mut value = valid_profiles_json();
    value["profiles"][0]["stage"] = serde_json::json!("prepared_apply_patch");
    value["profiles"][0]["requirements"][0]["predicate"] =
        serde_json::json!({"type": "mcp_tool_in", "values": ["x"]});
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("not applicable to stage"), "{error}");
}

#[test]
fn invalid_predicate_operands_are_rejected() {
    // Relative path root.
    let mut value = valid_profiles_json();
    value["profiles"][0]["stage"] = serde_json::json!("prepared_apply_patch");
    value["profiles"][0]["requirements"][0]["predicate"] =
        serde_json::json!({"type": "patch_all_paths_within", "root": "relative/dir"});
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("must be absolute"), "{error}");

    // Unbounded change count.
    let mut value = valid_profiles_json();
    value["profiles"][0]["stage"] = serde_json::json!("prepared_apply_patch");
    value["profiles"][0]["requirements"][0]["predicate"] =
        serde_json::json!({"type": "patch_max_changes", "max": 100_000});
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("exceeds bound"), "{error}");

    // Argument pointer without leading slash.
    let mut value = valid_profiles_json();
    value["profiles"][0]["stage"] = serde_json::json!("prepared_mcp_call");
    value["profiles"][0]["requirements"][0]["predicate"] =
        serde_json::json!({"type": "mcp_argument_equals", "pointer": "owner", "value": "x"});
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("must start with '/'"), "{error}");

    // Empty combinator.
    let mut value = valid_profiles_json();
    value["profiles"][0]["requirements"][0]["predicate"] =
        serde_json::json!({"type": "all", "predicates": []});
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("at least one operand"), "{error}");

    // Empty evidence fact id.
    let mut value = valid_profiles_json();
    value["profiles"][0]["requirements"][0]["predicate"] = serde_json::json!({
        "type": "evidence_equals",
        "fact_id": "",
        "expected": true
    });
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("fact_id must not be empty"), "{error}");
}

#[test]
fn excessively_deep_predicates_are_rejected() {
    let mut predicate = serde_json::json!({"type": "tool_name_equals", "value": "x"});
    for _ in 0..40 {
        predicate = serde_json::json!({"type": "not", "predicate": predicate});
    }
    let mut value = valid_profiles_json();
    value["profiles"][0]["requirements"][0]["predicate"] = predicate;
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("depth"), "{error}");
}

#[test]
fn load_from_file_applies_custody_rules() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("profiles.json");
    std::fs::write(
        &path,
        serde_json::to_string(&valid_profiles_json()).expect("serialize"),
    )
    .expect("write");
    ProfilesFileV1::load_from_file(&path).expect("valid file loads");

    // Symlinks are rejected.
    let link = dir.path().join("linked.json");
    std::os::unix::fs::symlink(&path, &link).expect("symlink");
    let error = ProfilesFileV1::load_from_file(&link).expect_err("must reject");
    assert!(error.to_string().contains("symlink"), "{error}");

    // Directories are rejected.
    let error = ProfilesFileV1::load_from_file(dir.path()).expect_err("must reject");
    assert!(error.to_string().contains("not a regular file"), "{error}");

    // Missing files are rejected.
    let error =
        ProfilesFileV1::load_from_file(&dir.path().join("absent.json")).expect_err("must reject");
    assert!(error.to_string().contains("cannot stat"), "{error}");
}

#[test]
fn evidence_predicate_rejects_empty_qualifier_id() {
    let mut value = valid_profiles_json();
    value["profiles"][0]["requirements"][0]["predicate"] = serde_json::json!({
        "type": "evidence_equals",
        "fact_id": "nq.repo_clean",
        "expected": true,
        "qualifier_id": ""
    });
    let error = parse(value).expect_err("must reject");
    assert!(error.contains("qualifier_id"), "{error}");
}

#[test]
fn evidence_predicate_accepts_qualifier_id() {
    let mut value = valid_profiles_json();
    value["profiles"][0]["requirements"][0]["predicate"] = serde_json::json!({
        "type": "evidence_equals",
        "fact_id": "nq.repo_clean",
        "expected": true,
        "qualifier_id": "claim_registry"
    });
    parse(value).expect("qualifier-pinned evidence predicate is valid");
}
