//! Modern owner-generated artifacts, replayed by the explicitly pinned NQ-ng.
use super::*;
use crate::AdmissibilityProfileV1;
use crate::EvalDecisionV1;
use crate::GenericToolProposalV1;
use crate::PredicateV1;
use crate::RequirementV1;
use crate::ReviewAction;
use crate::ReviewStage;
use crate::ToolCallSourceV1;
use crate::ToolPayloadV1;
use crate::evaluate;
use pretty_assertions::assert_eq;

fn fixture(name: &str) -> String {
    let resource = format!("tests/fixtures/nq/{name}.json");
    let path = codex_utils_cargo_bin::find_resource!(resource).unwrap();
    std::fs::read_to_string(path).unwrap()
}
fn manifest() -> serde_json::Value {
    serde_json::from_str(&fixture("modern-producer")).unwrap()
}
fn verifier() -> NqVerifier {
    let pin = manifest()["executable_sha256"].as_str().unwrap().to_owned();
    NqVerifier {
        executable: std::env::var_os("NQ_NG_REPLAYER")
            .expect("explicit modern NQ replayer required")
            .into(),
        executable_sha256: pin.clone(),
        producer_sha256: pin,
    }
}
fn bundle(executions: &[String]) -> NqReceiptsFileV1 {
    NqReceiptsFileV1::from_json(
        &serde_json::json!({"schema": NQ_RECEIPTS_SCHEMA_V1, "executions": executions}).to_string(),
    )
    .unwrap()
}
fn adapt(names: &[&str]) -> EvidenceSetV1 {
    bundle(&names.iter().map(|name| fixture(name)).collect::<Vec<_>>())
        .into_evidence_set(&verifier())
        .unwrap()
}

#[test]
fn positive_negative_and_uncertainty_retain_exact_provenance() {
    let set = adapt(&["receipt_repo_clean_verified"]);
    let artifact: serde_json::Value =
        serde_json::from_str(&fixture("receipt_repo_clean_verified")).unwrap();
    assert_eq!(set.items.len(), 1);
    assert_eq!(set.items[0].value, EvidenceValueV1::Bool(true));
    assert_eq!(
        set.items[0].receipt_id.as_deref(),
        artifact["content_digest"].as_str()
    );
    assert_eq!(
        set.items[0].qualifier_revision.as_deref(),
        artifact["evaluator_source"].as_str()
    );
    assert_eq!(
        set.items[0].subject.as_ref().unwrap().subject_id,
        artifact["evidence"]["subject_identity"].as_str().unwrap()
    );
    assert_eq!(
        adapt(&["receipt_repo_clean_not_verified"]).items[0].value,
        EvidenceValueV1::Bool(false)
    );
    assert!(
        adapt(&["receipt_repo_clean_needs_more_evidence"])
            .items
            .is_empty()
    );
}

#[test]
fn conflicting_inputs_survive_and_bundle_order_is_deterministic() {
    let a = adapt(&[
        "receipt_repo_clean_verified",
        "receipt_repo_clean_not_verified",
    ]);
    let b = adapt(&[
        "receipt_repo_clean_not_verified",
        "receipt_repo_clean_verified",
    ]);
    assert_eq!(a, b);
    assert_eq!(a.items.len(), 2);
}

#[test]
fn mutated_semantics_subject_identity_and_unsupported_schema_fail_replay() {
    let original: serde_json::Value =
        serde_json::from_str(&fixture("receipt_repo_clean_verified")).unwrap();
    for field in ["content_digest", "profile", "evaluator_source", "schema"] {
        let mut changed = original.clone();
        changed[field] = serde_json::json!("changed");
        assert!(
            bundle(&[changed.to_string()])
                .into_evidence_set(&verifier())
                .is_err()
        );
    }
    let mut changed = original;
    changed["evidence"]["subject"]["inode"] = serde_json::json!(0);
    assert!(
        bundle(&[changed.to_string()])
            .into_evidence_set(&verifier())
            .is_err()
    );
}

#[test]
fn malformed_unknown_classic_and_unsealed_inputs_fail_closed() {
    for input in [
        "not json",
        r#"{"schema":"codex.review.nq-receipts.v1","receipts":[]}"#,
    ] {
        assert!(NqReceiptsFileV1::from_json(input).is_err());
    }
    assert!(
        bundle(&["{}".into()])
            .into_evidence_set(&verifier())
            .is_err()
    );
    assert!(
        bundle(&[fixture("witness_git_status_clean")])
            .into_evidence_set(&verifier())
            .is_err()
    );
}

#[test]
fn unavailable_or_wrong_replayer_never_falls_back() {
    let input = bundle(&[fixture("receipt_repo_clean_verified")]);
    let mut wrong = verifier();
    wrong.executable = "/nonexistent/nq".into();
    assert!(input.into_evidence_set(&wrong).is_err());
    wrong = verifier();
    wrong.executable_sha256 = "sha256:wrong".into();
    assert!(input.into_evidence_set(&wrong).is_err());
    wrong = verifier();
    wrong.producer_sha256 = format!("sha256:{}", "0".repeat(64));
    assert!(input.into_evidence_set(&wrong).is_err());
}

#[test]
fn bounded_file_custody_rejects_symlink_directory_and_malformed_bundle() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("bundle");
    std::fs::write(&path, serde_json::json!({"schema": NQ_RECEIPTS_SCHEMA_V1, "executions": [fixture("receipt_repo_clean_verified")]}).to_string()).unwrap();
    assert_eq!(
        NqReceiptsFileV1::load_from_file(&path)
            .unwrap()
            .into_evidence_set(&verifier())
            .unwrap()
            .items
            .len(),
        1
    );
    let link = directory.path().join("link");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    assert!(NqReceiptsFileV1::load_from_file(&link).is_err());
    assert!(NqReceiptsFileV1::load_from_file(directory.path()).is_err());
}

#[test]
fn evaluator_preserves_continue_refuse_unknown_conflict_stale_and_wrong_subject() {
    let subject = SubjectV1 {
        subject_type: NQ_SUBJECT_TYPE.into(),
        subject_id: manifest()["subject_identity"].as_str().unwrap().into(),
    };
    let mut profile = AdmissibilityProfileV1 {
        profile_id: "repository".into(),
        revision: "1".into(),
        stage: ReviewStage::GenericToolProposal,
        requirements: vec![RequirementV1 {
            requirement_id: "clean".into(),
            description: "clean within exact declared scope".into(),
            predicate: PredicateV1::EvidenceEquals {
                fact_id: "nq.repository_clean_in_scope".into(),
                subject: Some(subject),
                expected: EvidenceValueV1::Bool(true),
                max_age_seconds: None,
                qualifier_id: Some("nq.repository_state.git_status.v1".into()),
            },
        }],
    };
    let action = ReviewAction::GenericToolProposal(GenericToolProposalV1 {
        tool_name: "exec_command".into(),
        source: ToolCallSourceV1::Direct,
        payload: ToolPayloadV1::Function {
            arguments: "{}".into(),
        },
        permission_profile: serde_json::Value::Null,
        environments: vec![],
    });
    let positive = adapt(&["receipt_repo_clean_verified"]);
    let when = positive.items[0].observed_at + 60;
    for (names, expected) in [
        (
            vec!["receipt_repo_clean_verified"],
            EvalDecisionV1::Continue,
        ),
        (
            vec!["receipt_repo_clean_not_verified"],
            EvalDecisionV1::Refuse,
        ),
        (
            vec!["receipt_repo_clean_needs_more_evidence"],
            EvalDecisionV1::Indeterminate,
        ),
        (
            vec!["receipt_repo_clean_other_subject"],
            EvalDecisionV1::Indeterminate,
        ),
        (
            vec![
                "receipt_repo_clean_verified",
                "receipt_repo_clean_not_verified",
            ],
            EvalDecisionV1::Indeterminate,
        ),
        (vec![], EvalDecisionV1::Indeterminate),
    ] {
        assert_eq!(
            evaluate(&profile, &action, Some(&adapt(&names)), when).decision,
            expected
        );
    }
    let mut unqualified = positive.clone();
    unqualified.items[0].qualifier_id = None;
    assert_eq!(
        evaluate(&profile, &action, Some(&unqualified), when).decision,
        EvalDecisionV1::Indeterminate
    );
    let PredicateV1::EvidenceEquals {
        max_age_seconds, ..
    } = &mut profile.requirements[0].predicate
    else {
        panic!("evidence predicate")
    };
    *max_age_seconds = Some(1);
    assert_eq!(
        evaluate(&profile, &action, Some(&positive), when).decision,
        EvalDecisionV1::Indeterminate
    );
}
