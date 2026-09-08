use pretty_assertions::assert_eq;

use crate::evidence::EvidenceItemV1;
use crate::evidence::EvidenceSetV1;
use crate::evidence::EvidenceValueV1;
use crate::evidence::MAX_EVIDENCE_ITEMS;

fn valid_evidence_json() -> serde_json::Value {
    serde_json::json!({
        "schema": "codex.review.evidence.v1",
        "evidence_set_id": "static-test-evidence",
        "items": [{
            "fact_id": "workspace.review_window_open",
            "subject": {"subject_type": "workspace", "subject_id": "/repo"},
            "value": true,
            "source_id": "test-fixture",
            "observed_at": 1_800_000_000_i64
        }]
    })
}

#[test]
fn valid_evidence_set_round_trips() {
    let text = serde_json::to_string(&valid_evidence_json()).expect("serialize");
    let set = EvidenceSetV1::from_json(&text).expect("valid evidence");
    assert_eq!(set.evidence_set_id, "static-test-evidence");
    assert_eq!(set.items.len(), 1);
    assert_eq!(set.items[0].value, EvidenceValueV1::Bool(true));
    assert_eq!(
        set.items[0].subject.as_ref().map(|s| s.subject_id.as_str()),
        Some("/repo")
    );
}

#[test]
fn evidence_values_are_typed() {
    let text = serde_json::to_string(&serde_json::json!({
        "schema": "codex.review.evidence.v1",
        "evidence_set_id": "typed",
        "items": [
            {"fact_id": "a", "value": true, "source_id": "s", "observed_at": 1},
            {"fact_id": "b", "value": 42, "source_id": "s", "observed_at": 1},
            {"fact_id": "c", "value": "hello", "source_id": "s", "observed_at": 1}
        ]
    }))
    .expect("serialize");
    let set = EvidenceSetV1::from_json(&text).expect("valid evidence");
    assert_eq!(set.items[0].value, EvidenceValueV1::Bool(true));
    assert_eq!(set.items[1].value, EvidenceValueV1::Integer(42));
    assert_eq!(
        set.items[2].value,
        EvidenceValueV1::String("hello".to_string())
    );
}

#[test]
fn unknown_schema_version_is_rejected() {
    let mut value = valid_evidence_json();
    value["schema"] = serde_json::json!("codex.review.evidence.v0");
    let error = EvidenceSetV1::from_json(&serde_json::to_string(&value).expect("serialize"))
        .expect_err("must reject");
    assert!(
        error.to_string().contains("unknown evidence schema"),
        "{error}"
    );
}

#[test]
fn authority_style_fields_are_rejected() {
    let mut value = valid_evidence_json();
    value["items"][0]["approved"] = serde_json::json!(true);
    EvidenceSetV1::from_json(&serde_json::to_string(&value).expect("serialize"))
        .expect_err("evidence items must not carry authority fields");
}

#[test]
fn invalid_items_are_rejected() {
    // Empty fact id.
    let mut value = valid_evidence_json();
    value["items"][0]["fact_id"] = serde_json::json!("");
    let error = EvidenceSetV1::from_json(&serde_json::to_string(&value).expect("serialize"))
        .expect_err("must reject");
    assert!(
        error.to_string().contains("fact_id must not be empty"),
        "{error}"
    );

    // Empty source id.
    let mut value = valid_evidence_json();
    value["items"][0]["source_id"] = serde_json::json!("");
    let error = EvidenceSetV1::from_json(&serde_json::to_string(&value).expect("serialize"))
        .expect_err("must reject");
    assert!(error.to_string().contains("empty source_id"), "{error}");

    // Empty subject component.
    let mut value = valid_evidence_json();
    value["items"][0]["subject"]["subject_id"] = serde_json::json!("");
    let error = EvidenceSetV1::from_json(&serde_json::to_string(&value).expect("serialize"))
        .expect_err("must reject");
    assert!(error.to_string().contains("empty subject"), "{error}");

    // Too many items.
    let item = EvidenceItemV1 {
        fact_id: "f".to_string(),
        subject: None,
        value: EvidenceValueV1::Bool(true),
        source_id: "s".to_string(),
        observed_at: 1,
        receipt_id: None,
        qualifier_id: None,
        qualifier_revision: None,
    };
    let set = EvidenceSetV1 {
        schema: crate::evidence::EVIDENCE_SCHEMA_V1.to_string(),
        evidence_set_id: "big".to_string(),
        items: vec![item; MAX_EVIDENCE_ITEMS + 1],
    };
    let error = set.validate().expect_err("must reject");
    assert!(error.to_string().contains("maximum"), "{error}");
}

#[test]
fn load_from_file_applies_custody_rules() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("evidence.json");
    std::fs::write(
        &path,
        serde_json::to_string(&valid_evidence_json()).expect("serialize"),
    )
    .expect("write");
    let set = EvidenceSetV1::load_from_file(&path).expect("valid file loads");
    assert_eq!(set.evidence_set_id, "static-test-evidence");

    let link = dir.path().join("linked.json");
    std::os::unix::fs::symlink(&path, &link).expect("symlink");
    let error = EvidenceSetV1::load_from_file(&link).expect_err("must reject");
    assert!(error.to_string().contains("symlink"), "{error}");

    let error = EvidenceSetV1::load_from_file(dir.path()).expect_err("must reject");
    assert!(error.to_string().contains("not a regular file"), "{error}");

    let error =
        EvidenceSetV1::load_from_file(&dir.path().join("absent.json")).expect_err("must reject");
    assert!(error.to_string().contains("cannot stat"), "{error}");
}

#[test]
fn qualifier_fields_must_be_paired_and_non_empty() {
    // A qualifier revision without a qualifier identity is meaningless.
    let mut value = valid_evidence_json();
    value["items"][0]["qualifier_revision"] = serde_json::json!("2");
    let error = EvidenceSetV1::from_json(&serde_json::to_string(&value).expect("serialize"))
        .expect_err("must reject");
    assert!(error.to_string().contains("qualifier"), "{error}");

    // Empty receipt identity is rejected; a real one round-trips.
    let mut value = valid_evidence_json();
    value["items"][0]["receipt_id"] = serde_json::json!("");
    let error = EvidenceSetV1::from_json(&serde_json::to_string(&value).expect("serialize"))
        .expect_err("must reject");
    assert!(error.to_string().contains("receipt_id"), "{error}");

    let mut value = valid_evidence_json();
    value["items"][0]["receipt_id"] = serde_json::json!("sha256:abc");
    value["items"][0]["qualifier_id"] = serde_json::json!("claim_registry");
    value["items"][0]["qualifier_revision"] = serde_json::json!("2");
    let set = EvidenceSetV1::from_json(&serde_json::to_string(&value).expect("serialize"))
        .expect("full provenance is valid");
    assert_eq!(
        set.items[0].receipt_id.as_deref(),
        Some("sha256:abc"),
        "receipt identity must round-trip"
    );
}
