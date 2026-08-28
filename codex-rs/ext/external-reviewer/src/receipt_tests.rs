//! Receipt construction tests: digest binding and extension-api conversion.

use pretty_assertions::assert_eq;

use super::*;
use crate::evaluator::EvalDecisionV1;
use crate::evaluator::EvidenceUseV1;

fn sample_result() -> EvaluationResultV1 {
    EvaluationResultV1 {
        profile_id: "profile-1".to_string(),
        profile_revision: "rev-A".to_string(),
        decision: EvalDecisionV1::Continue,
        satisfied: vec!["req-1".to_string()],
        failed: Vec::new(),
        unresolved: Vec::new(),
        evidence_used: vec![EvidenceUseV1 {
            requirement_id: "req-1".to_string(),
            fact_id: "fact-1".to_string(),
            receipt_id: Some(format!("sha256:{}", "a".repeat(64))),
            qualifier_id: None,
            qualifier_revision: Some("rev-1".to_string()),
        }],
        reason: "profile profile-1 rev rev-A: all 1 requirements established".to_string(),
    }
}

#[test]
fn receipt_digest_binds_the_exact_evaluation_fields() {
    let receipt = WireAdmissibilityReceiptV1::from_evaluation(&sample_result(), 42);
    // Independently computed: sha256 over the canonical serialization of the
    // receipt fields (see the receipt module docs for the construction).
    let canonical = concat!(
        r#"{"evaluation_time":42,"evidence_used":[{"fact_id":"fact-1","qualifier_id":null,"#,
        r#""qualifier_revision":"rev-1","receipt_id":"sha256:"#,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        r#"","requirement_id":"req-1"}],"profile_id":"profile-1","profile_revision":"rev-A"}"#
    );
    assert_eq!(
        receipt.receipt_digest,
        "sha256:dd2c3d6a4faedba3d0e1319003eb3792fdd96dfbc6b2f449e117701c88b885be"
    );
    assert_eq!(receipt.receipt_digest, sha256_digest(canonical.as_bytes()));
}

#[test]
fn distinct_evaluations_have_distinct_digests() {
    let first = WireAdmissibilityReceiptV1::from_evaluation(&sample_result(), 42);
    let second = WireAdmissibilityReceiptV1::from_evaluation(&sample_result(), 43);
    assert_ne!(first.receipt_digest, second.receipt_digest);
}

#[test]
fn into_receipt_preserves_every_field() {
    let receipt = WireAdmissibilityReceiptV1::from_evaluation(&sample_result(), 42);
    let converted = receipt.clone().into_receipt();
    assert_eq!(converted.profile_id, receipt.profile_id);
    assert_eq!(converted.profile_revision, receipt.profile_revision);
    assert_eq!(converted.evaluation_time, 42);
    assert_eq!(converted.receipt_digest, receipt.receipt_digest);
    assert_eq!(
        converted.evidence_used,
        vec![AdmissibilityEvidenceUseV1 {
            requirement_id: "req-1".to_string(),
            fact_id: "fact-1".to_string(),
            receipt_id: Some(format!("sha256:{}", "a".repeat(64))),
            qualifier_id: None,
            qualifier_revision: Some("rev-1".to_string()),
        }]
    );
}

#[test]
fn receipt_round_trip_preserves_all_fields() {
    let receipt = WireAdmissibilityReceiptV1::from_evaluation(&sample_result(), 42);
    let bytes = serde_json::to_vec(&receipt).unwrap();
    let decoded: WireAdmissibilityReceiptV1 = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, receipt);
}
