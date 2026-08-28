//! Adapter qualification tests. The `receipt_*.json` fixtures under
//! `tests/fixtures/nq/` are real sealed receipts produced by the
//! authoritative NQ `nq-monitor verify` CLI from the witness packets
//! committed alongside them; they are not hand-written mock-ups.

use pretty_assertions::assert_eq;

use crate::evaluator::EvalDecisionV1;
use crate::evidence::EvidenceItemV1;
use crate::evidence::EvidenceSetV1;
use crate::evidence::EvidenceValueV1;
use crate::evidence::SubjectV1;
use crate::nq_adapter::NQ_RECEIPTS_SCHEMA_V1;
use crate::nq_adapter::NQ_SOURCE_ID;
use crate::nq_adapter::NQ_SUBJECT_TYPE;
use crate::nq_adapter::NqReceiptsFileV1;

/// Unix seconds for the `observed_at` of the fresh fixture witnesses
/// (`2026-08-28T03:00:00Z`).
const FRESH_OBSERVED_AT: i64 = 1_787_886_000;

/// Unix seconds for the stale fixture witness (`2020-01-01T00:00:00Z`).
const STALE_OBSERVED_AT: i64 = 1_577_836_800;

fn fixture_text(name: &str) -> String {
    let resource = format!("tests/fixtures/nq/{name}");
    let path = codex_utils_cargo_bin::find_resource!(resource)
        .unwrap_or_else(|error| panic!("fixture {name}: {error}"));
    std::fs::read_to_string(path).expect("read fixture")
}

fn bundle(receipts: &[&str]) -> String {
    let receipts: Vec<serde_json::Value> = receipts
        .iter()
        .map(|receipt| serde_json::from_str(receipt).expect("receipt fixture parses"))
        .collect();
    serde_json::json!({
        "schema": NQ_RECEIPTS_SCHEMA_V1,
        "receipts": receipts,
    })
    .to_string()
}

fn adapt(bundle_json: &str) -> Result<EvidenceSetV1, crate::evidence::EvidenceError> {
    NqReceiptsFileV1::from_json(bundle_json).and_then(|file| file.into_evidence_set())
}

fn single_item(set: &EvidenceSetV1) -> &EvidenceItemV1 {
    assert_eq!(set.items.len(), 1, "expected exactly one evidence item");
    &set.items[0]
}

#[test]
fn verified_receipt_maps_to_true_fact_with_full_provenance() {
    let receipt = fixture_text("receipt_repo_clean_verified.json");
    let receipt_json: serde_json::Value = serde_json::from_str(&receipt).unwrap();
    let set = adapt(&bundle(&[&receipt])).expect("adapt verified receipt");
    assert_eq!(set.schema, "codex.review.evidence.v1");
    let expected_hash = receipt_json["content_hash"].as_str().unwrap();
    assert!(
        expected_hash.starts_with("sha256:"),
        "fixture must be a sealed receipt"
    );
    assert_eq!(
        single_item(&set),
        &EvidenceItemV1 {
            fact_id: "nq.repo_clean".to_string(),
            subject: Some(SubjectV1 {
                subject_type: NQ_SUBJECT_TYPE.to_string(),
                subject_id: "repo:codex-test".to_string(),
            }),
            value: EvidenceValueV1::Bool(true),
            source_id: NQ_SOURCE_ID.to_string(),
            observed_at: FRESH_OBSERVED_AT,
            receipt_id: Some(expected_hash.to_string()),
            qualifier_id: Some("claim_registry".to_string()),
            qualifier_revision: Some("2".to_string()),
        }
    );
}

#[test]
fn condition_failed_receipt_maps_to_false_fact() {
    let receipt = fixture_text("receipt_repo_clean_not_verified.json");
    let set = adapt(&bundle(&[&receipt])).expect("adapt not_verified receipt");
    let item = single_item(&set);
    assert_eq!(item.fact_id, "nq.repo_clean");
    assert_eq!(item.value, EvidenceValueV1::Bool(false));
    assert!(
        item.receipt_id.is_some(),
        "qualified-false must retain receipt identity"
    );
}

#[test]
fn not_established_statuses_emit_no_item() {
    // Real NQ receipts for the non-establishing dispositions.
    let needs_more = fixture_text("receipt_repo_clean_needs_more_evidence.json");
    let set = adapt(&bundle(&[&needs_more])).expect("adapt needs_more_evidence receipt");
    assert!(
        set.items.is_empty(),
        "needs_more_evidence must emit no item so evaluation stays UNKNOWN"
    );

    // Other non-establishing dispositions, derived from the real verified
    // receipt by changing only the disposition fields.
    for (status, reasons) in [
        ("partially_verified", "[\"partial_composite\"]"),
        ("invalid_evidence", "[\"invalid_witness\"]"),
        ("not_verified", "[\"contradictory_observation\"]"),
        ("not_verified", "[\"non_mintable\"]"),
        ("not_verified", "[\"stale_observation\"]"),
    ] {
        let mut receipt_json: serde_json::Value =
            serde_json::from_str(&fixture_text("receipt_repo_clean_verified.json")).unwrap();
        receipt_json["status"] = serde_json::json!(status);
        receipt_json["status_reasons"] = serde_json::from_str(reasons).expect("reasons parse");
        let set = adapt(&bundle(&[&receipt_json.to_string()]))
            .unwrap_or_else(|error| panic!("status {status}: {error}"));
        assert!(
            set.items.is_empty(),
            "status {status} must emit no item so evaluation stays UNKNOWN"
        );
    }
}

#[test]
fn conflicting_receipts_emit_both_items() {
    let verified = fixture_text("receipt_repo_clean_verified.json");
    let not_verified = fixture_text("receipt_repo_clean_not_verified.json");
    let set = adapt(&bundle(&[&verified, &not_verified])).expect("adapt conflicting bundle");
    assert_eq!(set.items.len(), 2, "both receipts must survive adaptation");
    let values: Vec<&EvidenceValueV1> = set.items.iter().map(|item| &item.value).collect();
    assert_eq!(
        values,
        vec![&EvidenceValueV1::Bool(false), &EvidenceValueV1::Bool(true)],
        "conflict resolution belongs to the evaluator, not the adapter"
    );
}

#[test]
fn adaptation_is_deterministic_regardless_of_bundle_order() {
    let verified = fixture_text("receipt_repo_clean_verified.json");
    let not_verified = fixture_text("receipt_repo_clean_not_verified.json");
    let needs_more = fixture_text("receipt_repo_clean_needs_more_evidence.json");
    let forward = adapt(&bundle(&[&verified, &not_verified, &needs_more])).expect("forward");
    let reverse = adapt(&bundle(&[&needs_more, &not_verified, &verified])).expect("reverse");
    let replay = adapt(&bundle(&[&verified, &not_verified, &needs_more])).expect("replay");
    assert_eq!(forward, reverse, "bundle order must not change the result");
    assert_eq!(forward, replay, "fresh runs must be identical");
    assert!(
        forward.evidence_set_id.starts_with("nq-receipts:sha256:"),
        "derived set id: {}",
        forward.evidence_set_id
    );
}

#[test]
fn unsealed_receipt_is_rejected() {
    let mut receipt_json: serde_json::Value =
        serde_json::from_str(&fixture_text("receipt_repo_clean_verified.json")).unwrap();
    receipt_json.as_object_mut().unwrap().remove("content_hash");
    let error = adapt(&bundle(&[&receipt_json.to_string()])).expect_err("unsealed receipt");
    assert!(error.to_string().contains("not sealed"), "{error}");
}

#[test]
fn receipt_without_evaluator_binding_is_rejected() {
    let mut receipt_json: serde_json::Value =
        serde_json::from_str(&fixture_text("receipt_repo_clean_verified.json")).unwrap();
    receipt_json.as_object_mut().unwrap().remove("evaluator");
    let error = adapt(&bundle(&[&receipt_json.to_string()])).expect_err("unbound receipt");
    assert!(error.to_string().contains("evaluator binding"), "{error}");
}

#[test]
fn unknown_receipt_schema_is_rejected() {
    let mut receipt_json: serde_json::Value =
        serde_json::from_str(&fixture_text("receipt_repo_clean_verified.json")).unwrap();
    receipt_json["schema"] = serde_json::json!("nq.receipt.v2");
    let error = adapt(&bundle(&[&receipt_json.to_string()])).expect_err("future schema");
    assert!(
        error.to_string().contains("unknown NQ receipt schema"),
        "{error}"
    );
}

#[test]
fn track_a_receipt_shape_is_rejected() {
    // Track A fields this adapter has not qualified must fail loudly, never
    // be dropped silently.
    let mut receipt_json: serde_json::Value =
        serde_json::from_str(&fixture_text("receipt_repo_clean_verified.json")).unwrap();
    receipt_json["freshness_horizon"] = serde_json::json!("2026-08-28T04:00:00Z");
    let error = adapt(&bundle(&[&receipt_json.to_string()])).expect_err("track A shape");
    assert!(error.to_string().contains("Track A"), "{error}");
}

#[test]
fn unknown_bundle_schema_and_malformed_json_are_rejected() {
    let error = NqReceiptsFileV1::from_json("not json").expect_err("malformed");
    assert!(error.to_string().contains("malformed"), "{error}");
    let error =
        NqReceiptsFileV1::from_json("{\"schema\":\"codex.review.nq-receipts.v2\",\"receipts\":[]}")
            .expect_err("unknown bundle schema");
    assert!(
        error.to_string().contains("unknown NQ receipts schema"),
        "{error}"
    );
}

#[test]
fn load_from_file_enforces_custody() {
    let dir = tempfile::tempdir().expect("tempdir");
    let receipts_path = dir.path().join("receipts.json");
    std::fs::write(
        &receipts_path,
        bundle(&[&fixture_text("receipt_repo_clean_verified.json")]),
    )
    .expect("write receipts");
    let set = NqReceiptsFileV1::load_from_file(&receipts_path)
        .and_then(|file| file.into_evidence_set())
        .expect("load and adapt");
    assert_eq!(set.items.len(), 1);

    let link_path = dir.path().join("receipts-link.json");
    std::os::unix::fs::symlink(&receipts_path, &link_path).expect("symlink");
    let error = NqReceiptsFileV1::load_from_file(&link_path).expect_err("symlink");
    assert!(error.to_string().contains("symlink"), "{error}");

    let error = NqReceiptsFileV1::load_from_file(dir.path()).expect_err("directory");
    assert!(error.to_string().contains("not a regular file"), "{error}");
}

#[test]
fn stale_receipt_yields_stale_observed_at() {
    // Freshness itself is judged by the profile/evaluator against
    // `max_age_seconds`; the adapter's job is to carry NQ's observation
    // anchoring (`observed_at_max`) truthfully.
    let receipt = fixture_text("receipt_repo_clean_verified_stale.json");
    let set = adapt(&bundle(&[&receipt])).expect("adapt stale receipt");
    assert_eq!(single_item(&set).observed_at, STALE_OBSERVED_AT);
}

#[test]
fn other_subject_receipt_keeps_its_own_subject() {
    let receipt = fixture_text("receipt_repo_clean_other_subject.json");
    let set = adapt(&bundle(&[&receipt])).expect("adapt other-subject receipt");
    assert_eq!(
        single_item(&set).subject,
        Some(SubjectV1 {
            subject_type: NQ_SUBJECT_TYPE.to_string(),
            subject_id: "repo:other".to_string(),
        })
    );
}

#[test]
fn nq_fact_drives_evaluator_decisions_end_to_end() {
    // Adapted NQ evidence flows through the unchanged generic evaluator:
    // qualified true -> Continue, qualified false -> Refuse, absent ->
    // Indeterminate, conflicting -> Indeterminate.
    use crate::evaluator::evaluate;
    use crate::profile::AdmissibilityProfileV1;
    use crate::profile::PredicateV1;
    use crate::profile::RequirementV1;
    use crate::protocol::GenericToolProposalV1;
    use crate::protocol::ReviewAction;
    use crate::protocol::ReviewStage;
    use crate::protocol::ToolCallSourceV1;
    use crate::protocol::ToolPayloadV1;

    let profile = AdmissibilityProfileV1 {
        profile_id: "nq-generic".to_string(),
        revision: "1".to_string(),
        stage: ReviewStage::GenericToolProposal,
        requirements: vec![RequirementV1 {
            requirement_id: "R1-repo-clean".to_string(),
            description: "repository qualified clean by NQ".to_string(),
            predicate: PredicateV1::EvidenceEquals {
                fact_id: "nq.repo_clean".to_string(),
                subject: Some(SubjectV1 {
                    subject_type: NQ_SUBJECT_TYPE.to_string(),
                    subject_id: "repo:codex-test".to_string(),
                }),
                expected: EvidenceValueV1::Bool(true),
                max_age_seconds: None,
                qualifier_id: Some("claim_registry".to_string()),
            },
        }],
    };
    let action = ReviewAction::GenericToolProposal(GenericToolProposalV1 {
        tool_name: "exec_command".to_string(),
        source: ToolCallSourceV1::Direct,
        payload: ToolPayloadV1::Function {
            arguments: "{}".to_string(),
        },
        permission_profile: serde_json::Value::Null,
        environments: Vec::new(),
    });
    let evaluation_time = FRESH_OBSERVED_AT + 60;

    let verified = fixture_text("receipt_repo_clean_verified.json");
    let not_verified = fixture_text("receipt_repo_clean_not_verified.json");
    let other_subject = fixture_text("receipt_repo_clean_other_subject.json");

    let positive = adapt(&bundle(&[&verified])).expect("positive");
    let result = evaluate(&profile, &action, Some(&positive), evaluation_time);
    assert_eq!(result.decision, EvalDecisionV1::Continue);
    assert_eq!(result.satisfied, vec!["R1-repo-clean".to_string()]);
    assert_eq!(result.evidence_used.len(), 1);
    let used = &result.evidence_used[0];
    assert_eq!(used.requirement_id, "R1-repo-clean");
    assert_eq!(used.fact_id, "nq.repo_clean");
    assert!(
        used.receipt_id
            .as_deref()
            .is_some_and(|id| id.starts_with("sha256:")),
        "evaluation must retain the exact NQ receipt identity"
    );
    assert_eq!(used.qualifier_id.as_deref(), Some("claim_registry"));
    assert_eq!(used.qualifier_revision.as_deref(), Some("2"));

    let negative = adapt(&bundle(&[&not_verified])).expect("negative");
    let result = evaluate(&profile, &action, Some(&negative), evaluation_time);
    assert_eq!(
        result.decision,
        EvalDecisionV1::Refuse,
        "NQ-qualified false must be refuse-capable evidence"
    );
    assert_eq!(result.failed, vec!["R1-repo-clean".to_string()]);

    let no_receipt = adapt(&bundle(&[])).expect("empty bundle");
    let result = evaluate(&profile, &action, Some(&no_receipt), evaluation_time);
    assert_eq!(result.decision, EvalDecisionV1::Indeterminate);
    assert_eq!(
        result.unresolved,
        vec!["R1-repo-clean: evidence for fact \"nq.repo_clean\" missing".to_string()]
    );
    assert!(result.evidence_used.is_empty());

    let wrong_subject = adapt(&bundle(&[&other_subject])).expect("wrong subject");
    let result = evaluate(&profile, &action, Some(&wrong_subject), evaluation_time);
    assert_eq!(
        result.decision,
        EvalDecisionV1::Indeterminate,
        "a receipt for subject repo:other must never satisfy repo:codex-test"
    );

    let conflicting = adapt(&bundle(&[&verified, &not_verified])).expect("conflicting");
    let result = evaluate(&profile, &action, Some(&conflicting), evaluation_time);
    assert_eq!(result.decision, EvalDecisionV1::Indeterminate);
    assert!(
        result.unresolved[0].contains("conflicting"),
        "{}",
        result.unresolved[0]
    );

    let stale = adapt(&bundle(&[&fixture_text(
        "receipt_repo_clean_verified_stale.json",
    )]))
    .expect("stale");
    let mut stale_profile = profile;
    let PredicateV1::EvidenceEquals {
        max_age_seconds, ..
    } = &mut stale_profile.requirements[0].predicate
    else {
        panic!("evidence predicate")
    };
    *max_age_seconds = Some(3600);
    let result = evaluate(&stale_profile, &action, Some(&stale), evaluation_time);
    assert_eq!(
        result.decision,
        EvalDecisionV1::Indeterminate,
        "stale evidence must not establish the proposition"
    );
    assert!(
        result.unresolved[0].contains("stale"),
        "{}",
        result.unresolved[0]
    );
}

#[test]
fn qualifier_filter_excludes_unqualified_facts() {
    // A statically asserted fact without a qualifier binding must not
    // satisfy a requirement pinned to the NQ claim-registry qualifier.
    use crate::evaluator::evaluate;
    use crate::profile::AdmissibilityProfileV1;
    use crate::profile::PredicateV1;
    use crate::profile::RequirementV1;
    use crate::protocol::GenericToolProposalV1;
    use crate::protocol::ReviewAction;
    use crate::protocol::ReviewStage;
    use crate::protocol::ToolCallSourceV1;
    use crate::protocol::ToolPayloadV1;

    let subject = SubjectV1 {
        subject_type: NQ_SUBJECT_TYPE.to_string(),
        subject_id: "repo:codex-test".to_string(),
    };
    let static_item = EvidenceItemV1 {
        fact_id: "nq.repo_clean".to_string(),
        subject: Some(subject.clone()),
        value: EvidenceValueV1::Bool(true),
        source_id: "static-file".to_string(),
        observed_at: FRESH_OBSERVED_AT,
        receipt_id: None,
        qualifier_id: None,
        qualifier_revision: None,
    };
    let set = EvidenceSetV1 {
        schema: "codex.review.evidence.v1".to_string(),
        evidence_set_id: "static".to_string(),
        items: vec![static_item],
    };
    let profile = AdmissibilityProfileV1 {
        profile_id: "pinned".to_string(),
        revision: "1".to_string(),
        stage: ReviewStage::GenericToolProposal,
        requirements: vec![RequirementV1 {
            requirement_id: "R1".to_string(),
            description: "must be NQ-qualified".to_string(),
            predicate: PredicateV1::EvidenceEquals {
                fact_id: "nq.repo_clean".to_string(),
                subject: Some(subject),
                expected: EvidenceValueV1::Bool(true),
                max_age_seconds: None,
                qualifier_id: Some("claim_registry".to_string()),
            },
        }],
    };
    let action = ReviewAction::GenericToolProposal(GenericToolProposalV1 {
        tool_name: "exec_command".to_string(),
        source: ToolCallSourceV1::Direct,
        payload: ToolPayloadV1::Function {
            arguments: "{}".to_string(),
        },
        permission_profile: serde_json::Value::Null,
        environments: Vec::new(),
    });
    let result = evaluate(&profile, &action, Some(&set), FRESH_OBSERVED_AT + 60);
    assert_eq!(
        result.decision,
        EvalDecisionV1::Indeterminate,
        "an unqualified static fact must not impersonate an NQ-qualified one"
    );
}
