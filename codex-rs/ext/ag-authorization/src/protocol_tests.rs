//! Wire-protocol strictness tests.

use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

fn sample_digest(character: char) -> Sha256Digest {
    Sha256Digest::parse(&format!("sha256:{}", character.to_string().repeat(64))).unwrap()
}

fn sample_request() -> AuthorizationRequestV1 {
    AuthorizationRequestV1 {
        schema: REQUEST_SCHEMA_V1.to_string(),
        request_id: "3f6b0a54-2b1e-4c9a-9d2f-7c8e5a1b2d3f".to_string(),
        occurrence: AuthorizationOccurrenceV1 {
            authorization_occurrence_id: "7a1c2e3b-4d5f-4a6b-8c9d-0e1f2a3b4c5d".to_string(),
            session_id: "session-1".to_string(),
            thread_id: "thread-1".to_string(),
            turn_id: "turn-1".to_string(),
            call_id: "call-1".to_string(),
            stage: ReviewStage::PreparedMcpCall,
        },
        action: AuthorizationActionV1 {
            work_schema: "codex.prepared-mcp-call/v1".to_string(),
            canonical_json: "{\"type\":\"prepared_mcp_call\"}".to_string(),
            action_digest: sample_digest('a'),
        },
        subject_digest: sample_digest('b'),
        scope_digest: sample_digest('c'),
        admissibility: AdmissibilityBlockV1 {
            profile_id: "profile-1".to_string(),
            profile_revision: "rev-A".to_string(),
            decision: ADMISSIBILITY_DECISION_CONTINUE.to_string(),
            evaluation_time_unix_ms: 42_000,
            evidence_used: vec![AuthorizationEvidenceUseV1 {
                requirement_id: "req-1".to_string(),
                fact_id: "fact-1".to_string(),
                receipt_id: sample_digest('d'),
                qualifier_id: "qualifier-1".to_string(),
                qualifier_revision: "rev-1".to_string(),
            }],
            receipt_digest: sample_digest('e'),
        },
    }
}

#[test]
fn request_round_trip_preserves_all_fields() {
    let request = sample_request();
    let bytes = serde_json::to_vec(&request).unwrap();
    let decoded: AuthorizationRequestV1 = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, request);
}

#[test]
fn request_rejects_unknown_fields() {
    let mut value = serde_json::to_value(sample_request()).unwrap();
    value["unexpected"] = json!(true);
    assert!(serde_json::from_value::<AuthorizationRequestV1>(value).is_err());
}

#[test]
fn request_rejects_malformed_digests() {
    for tamper in ["action", "subject", "scope"] {
        let mut value = serde_json::to_value(sample_request()).unwrap();
        match tamper {
            "action" => value["action"]["action_digest"] = json!("sha256:nothex"),
            "subject" => value["subject_digest"] = json!("md5:abcd"),
            _ => value["scope_digest"] = json!("sha256:ABCD"),
        }
        assert!(
            serde_json::from_value::<AuthorizationRequestV1>(value).is_err(),
            "tampered {tamper} digest must be rejected"
        );
    }
}

#[test]
fn digest_newtype_enforces_canonical_form() {
    let valid = format!("sha256:{}", "0".repeat(64));
    assert_eq!(Sha256Digest::parse(&valid).unwrap().as_str(), valid);
    assert!(Sha256Digest::parse(&format!("sha256:{}", "0".repeat(63))).is_err());
    assert!(Sha256Digest::parse(&format!("sha256:{}", "0".repeat(65))).is_err());
    assert!(Sha256Digest::parse(&format!("sha256:{}", "A".repeat(64))).is_err());
    assert!(Sha256Digest::parse(&"0".repeat(64)).is_err());
    assert!(Sha256Digest::parse("sha256:").is_err());
}

#[test]
fn stage_and_decision_wire_names_are_stable() {
    assert_eq!(
        serde_json::to_value(ReviewStage::PreparedApplyPatch).unwrap(),
        json!("prepared_apply_patch")
    );
    assert_eq!(
        serde_json::to_value(AuthorizationDecisionV1::Authorized).unwrap(),
        json!("authorized")
    );
    assert_eq!(
        serde_json::to_value(AuthorizationErrorKindV1::InvalidRequest).unwrap(),
        json!("invalid_request")
    );
}

#[test]
fn response_round_trip_for_every_decision() {
    let base = json!({
        "schema": RESPONSE_SCHEMA_V1,
        "request_id": "request-1",
        "occurrence_id": "occurrence-1",
        "action_digest": format!("sha256:{}", "a".repeat(64)),
        "admissibility_receipt_digest": format!("sha256:{}", "b".repeat(64)),
        "evaluated_at_unix_ms": 42,
    });
    let mut authorized = base.clone();
    authorized["decision"] = json!("authorized");
    authorized["authorization"] = json!({
        "campaign_id": "campaign-1",
        "ag_occurrence_id": "ag-occ-1",
        "authorization_ref": format!("sha256:{}", "1".repeat(64)),
        "spend_ref": format!("sha256:{}", "2".repeat(64)),
        "issuance_ref": format!("sha256:{}", "3".repeat(64)),
        "standing_resolution_ref": format!("sha256:{}", "4".repeat(64)),
        "mandate_ref": format!("sha256:{}", "5".repeat(64)),
        "standing_expires_at_unix_ms": 100,
    });
    let mut refused = base.clone();
    refused["decision"] = json!("refused");
    refused["refusal"] = json!({"code": "absent_standing", "reason": "no mandate"});
    let mut indeterminate = base;
    indeterminate["decision"] = json!("indeterminate");
    indeterminate["failure"] =
        json!({"kinds": ["external_boundary_unavailable"], "reason": "down"});
    for value in [authorized, refused, indeterminate] {
        let response: AuthorizationResponseV1 = serde_json::from_value(value).unwrap();
        let bytes = serde_json::to_vec(&response).unwrap();
        let decoded: AuthorizationResponseV1 = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, response);
        // Absent conditional blocks stay absent on the wire.
        let wire = serde_json::to_value(&decoded).unwrap();
        match decoded.decision {
            AuthorizationDecisionV1::Authorized => {
                assert!(wire.get("refusal").is_none() && wire.get("failure").is_none());
            }
            AuthorizationDecisionV1::Refused => {
                assert!(wire.get("authorization").is_none() && wire.get("failure").is_none());
            }
            AuthorizationDecisionV1::Indeterminate => {
                assert!(wire.get("authorization").is_none() && wire.get("refusal").is_none());
            }
        }
    }
}

#[test]
fn response_rejects_unknown_fields() {
    let mut value = serde_json::to_value(AuthorizationResponseV1 {
        schema: RESPONSE_SCHEMA_V1.to_string(),
        request_id: "request-1".to_string(),
        occurrence_id: "occurrence-1".to_string(),
        action_digest: sample_digest('a'),
        admissibility_receipt_digest: sample_digest('b'),
        decision: AuthorizationDecisionV1::Refused,
        evaluated_at_unix_ms: 42,
        authorization: None,
        refusal: Some(RefusalDetailV1 {
            code: "absent_standing".to_string(),
            reason: "no mandate".to_string(),
        }),
        failure: None,
    })
    .unwrap();
    value["unexpected"] = json!(true);
    assert!(serde_json::from_value::<AuthorizationResponseV1>(value).is_err());
}

#[test]
fn reason_bound_counts_characters() {
    let response = |reason: String| AuthorizationResponseV1 {
        schema: RESPONSE_SCHEMA_V1.to_string(),
        request_id: "request-1".to_string(),
        occurrence_id: "occurrence-1".to_string(),
        action_digest: sample_digest('a'),
        admissibility_receipt_digest: sample_digest('b'),
        decision: AuthorizationDecisionV1::Refused,
        evaluated_at_unix_ms: 42,
        authorization: None,
        refusal: Some(RefusalDetailV1 {
            code: "absent_standing".to_string(),
            reason,
        }),
        failure: None,
    };
    assert!(response("x".repeat(MAX_REASON_CHARS)).reason_within_bounds());
    assert!(!response("x".repeat(MAX_REASON_CHARS + 1)).reason_within_bounds());

    let error = |reason: String| AuthorizationErrorV1 {
        schema: ERROR_SCHEMA_V1.to_string(),
        request_id: None,
        kind: AuthorizationErrorKindV1::Infrastructure,
        reason,
    };
    assert!(error("x".repeat(MAX_REASON_CHARS)).reason_within_bounds());
    assert!(!error("é".repeat(MAX_REASON_CHARS + 1)).reason_within_bounds());
}

#[test]
fn error_frame_round_trip_with_and_without_request_id() {
    for request_id in [None, Some("request-1".to_string())] {
        let error = AuthorizationErrorV1 {
            schema: ERROR_SCHEMA_V1.to_string(),
            request_id,
            kind: AuthorizationErrorKindV1::InvalidRequest,
            reason: "bad frame".to_string(),
        };
        let bytes = serde_json::to_vec(&error).unwrap();
        let decoded: AuthorizationErrorV1 = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, error);
    }
}
