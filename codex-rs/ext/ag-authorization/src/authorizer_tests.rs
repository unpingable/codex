//! Request-construction and response-mapping tests.

use codex_extension_api::AdmissibilityEvidenceUseV1;
use codex_extension_api::AdmissibilityReceiptV1;
use codex_external_reviewer::EnvironmentStateV1;
use codex_external_reviewer::GenericToolProposalV1;
use codex_external_reviewer::ReviewEnvironmentV1;
use codex_external_reviewer::ReviewStage;
use codex_external_reviewer::ToolCallSourceV1;
use codex_external_reviewer::ToolPayloadV1;
use codex_external_reviewer::computed_admissibility_receipt_digest;
use pretty_assertions::assert_eq;
use uuid::Uuid;

use super::*;
use crate::protocol::AuthorizationOutcomeV1;
use crate::protocol::IndeterminateDetailV1;
use crate::protocol::RefusalDetailV1;

fn sample_occurrence() -> ReviewOccurrence {
    ReviewOccurrence {
        session_id: "session-1".to_string(),
        thread_id: "thread-1".to_string(),
        turn_id: "turn-1".to_string(),
        call_id: "call-1".to_string(),
        stage: ReviewStage::GenericToolProposal,
    }
}

fn sample_action() -> ReviewAction {
    ReviewAction::GenericToolProposal(GenericToolProposalV1 {
        tool_name: "shell".to_string(),
        source: ToolCallSourceV1::Direct,
        payload: ToolPayloadV1::Function {
            arguments: "{}".to_string(),
        },
        permission_profile: serde_json::json!({"type": "disabled"}),
        environments: vec![ReviewEnvironmentV1 {
            environment_id: "local".to_string(),
            cwd: "file:///repo".to_string(),
            state: EnvironmentStateV1::Ready,
        }],
    })
}

fn sample_receipt() -> AdmissibilityReceiptV1 {
    let mut receipt = AdmissibilityReceiptV1 {
        profile_id: "profile-1".to_string(),
        profile_revision: "rev-A".to_string(),
        evaluation_time: 42,
        evidence_used: vec![AdmissibilityEvidenceUseV1 {
            requirement_id: "req-1".to_string(),
            fact_id: "fact-1".to_string(),
            receipt_id: Some(format!("sha256:{}", "d".repeat(64))),
            qualifier_id: Some("qualifier-1".to_string()),
            qualifier_revision: Some("rev-1".to_string()),
        }],
        receipt_digest: String::new(),
    };
    receipt.receipt_digest = computed_admissibility_receipt_digest(&receipt);
    receipt
}

fn rebind_receipt(receipt: &mut AdmissibilityReceiptV1) {
    receipt.receipt_digest = computed_admissibility_receipt_digest(receipt);
}

fn response_for(request: &AuthorizationRequestV1) -> AuthorizationResponseV1 {
    AuthorizationResponseV1 {
        schema: crate::protocol::RESPONSE_SCHEMA_V1.to_string(),
        request_id: request.request_id.clone(),
        occurrence_id: request.occurrence.authorization_occurrence_id.clone(),
        action_digest: request.action.action_digest.clone(),
        admissibility_receipt_digest: request.admissibility.receipt_digest.clone(),
        decision: AuthorizationDecisionV1::Refused,
        evaluated_at_unix_ms: 100,
        authorization: None,
        refusal: Some(RefusalDetailV1 {
            code: "absent_standing".to_string(),
            reason: "no mandate".to_string(),
        }),
        failure: None,
    }
}

#[test]
fn build_request_binds_the_exact_occurrence_and_action() {
    let request = build_request(&sample_occurrence(), &sample_action(), &sample_receipt()).unwrap();
    assert_eq!(request.schema, REQUEST_SCHEMA_V1);
    assert!(Uuid::parse_str(&request.request_id).is_ok());
    assert!(Uuid::parse_str(&request.occurrence.authorization_occurrence_id).is_ok());
    assert_eq!(request.occurrence.session_id, "session-1");
    assert_eq!(request.occurrence.stage, ReviewStage::GenericToolProposal);
    assert_eq!(request.action.work_schema, "codex.generic-tool-proposal/v1");
    // The action digest is plain SHA-256 over the canonical bytes, matching
    // what the peer daemon recomputes.
    assert_eq!(
        request.action.action_digest,
        Sha256Digest::hash_bytes(request.action.canonical_json.as_bytes())
    );
    assert_eq!(
        request.subject_digest.as_str(),
        "sha256:6e839a92265dcf1ff943f242e1619878a0a8941dea1495bb4a46d6dbd33de187"
    );
    assert_eq!(request.admissibility.decision, "continue");
    assert_eq!(request.admissibility.evaluation_time_unix_ms, 42_000);
    assert_eq!(request.admissibility.evidence_used.len(), 1);
    assert_eq!(
        request.admissibility.receipt_digest.as_str(),
        "sha256:83575654d4213cd12350a6b4b10a94d7a6f925c7fd540ac3cba15af9417d8c82"
    );
}

#[test]
fn build_request_generates_fresh_ids_per_call() {
    let first = build_request(&sample_occurrence(), &sample_action(), &sample_receipt()).unwrap();
    let second = build_request(&sample_occurrence(), &sample_action(), &sample_receipt()).unwrap();
    assert_ne!(first.request_id, second.request_id);
    assert_ne!(
        first.occurrence.authorization_occurrence_id,
        second.occurrence.authorization_occurrence_id
    );
}

#[test]
fn build_request_fails_closed_on_incomplete_evidence_provenance() {
    let mut receipt = sample_receipt();
    receipt.evidence_used[0].receipt_id = None;
    rebind_receipt(&mut receipt);
    let error = build_request(&sample_occurrence(), &sample_action(), &receipt).unwrap_err();
    assert!(
        error.message().contains("lacks a receipt digest"),
        "{error}"
    );

    let mut receipt = sample_receipt();
    receipt.evidence_used[0].qualifier_id = None;
    rebind_receipt(&mut receipt);
    let error = build_request(&sample_occurrence(), &sample_action(), &receipt).unwrap_err();
    assert!(error.message().contains("lacks a qualifier id"), "{error}");

    let mut receipt = sample_receipt();
    receipt.evidence_used[0].receipt_id = Some("not-a-digest".to_string());
    rebind_receipt(&mut receipt);
    let error = build_request(&sample_occurrence(), &sample_action(), &receipt).unwrap_err();
    assert!(
        error.message().contains("invalid receipt digest"),
        "{error}"
    );
}

#[test]
fn build_request_fails_closed_on_unrepresentable_evaluation_time() {
    let mut receipt = sample_receipt();
    receipt.evaluation_time = -1;
    rebind_receipt(&mut receipt);
    let error = build_request(&sample_occurrence(), &sample_action(), &receipt).unwrap_err();
    assert!(
        error.message().contains("not representable on the wire"),
        "{error}"
    );
}

#[test]
fn build_request_rejects_every_substituted_receipt_field() {
    let receipt = sample_receipt();
    let mut substitutions = Vec::new();

    let mut changed = receipt.clone();
    changed.profile_id.push_str("-other");
    substitutions.push(changed);
    let mut changed = receipt.clone();
    changed.profile_revision.push_str("-other");
    substitutions.push(changed);
    let mut changed = receipt.clone();
    changed.evaluation_time += 1;
    substitutions.push(changed);
    let mut changed = receipt.clone();
    changed.evidence_used[0].requirement_id.push_str("-other");
    substitutions.push(changed);
    let mut changed = receipt.clone();
    changed.evidence_used[0].fact_id.push_str("-other");
    substitutions.push(changed);
    let mut changed = receipt.clone();
    changed.evidence_used[0].receipt_id = Some(format!("sha256:{}", "a".repeat(64)));
    substitutions.push(changed);
    let mut changed = receipt.clone();
    changed.evidence_used[0].qualifier_id = Some("qualifier-other".to_string());
    substitutions.push(changed);
    let mut changed = receipt.clone();
    changed.evidence_used[0].qualifier_revision = Some("rev-other".to_string());
    substitutions.push(changed);

    for changed in substitutions {
        let error = build_request(&sample_occurrence(), &sample_action(), &changed).unwrap_err();
        assert!(
            error.message().contains("identity is inconsistent"),
            "{error}"
        );
    }
}

#[test]
fn map_response_maps_every_decision() {
    let request = build_request(&sample_occurrence(), &sample_action(), &sample_receipt()).unwrap();

    let mut refused = response_for(&request);
    assert_eq!(
        map_response(&request, &refused).unwrap(),
        AuthorizationVerdict::Refused {
            code: "absent_standing".to_string(),
            reason: "no mandate".to_string(),
        }
    );

    refused.decision = AuthorizationDecisionV1::Indeterminate;
    refused.refusal = None;
    refused.failure = Some(IndeterminateDetailV1 {
        kinds: vec!["external_boundary_unavailable".to_string()],
        reason: "boundary down".to_string(),
    });
    assert_eq!(
        map_response(&request, &refused).unwrap(),
        AuthorizationVerdict::Indeterminate {
            kinds: vec!["external_boundary_unavailable".to_string()],
            reason: "boundary down".to_string(),
        }
    );

    let mut authorized = response_for(&request);
    authorized.decision = AuthorizationDecisionV1::Authorized;
    authorized.refusal = None;
    authorized.evaluated_at_unix_ms = 777;
    authorized.authorization = Some(AuthorizationOutcomeV1 {
        campaign_id: "campaign-1".to_string(),
        ag_occurrence_id: "ag-occ-1".to_string(),
        authorization_ref: format!("sha256:{}", "1".repeat(64)),
        spend_ref: format!("sha256:{}", "2".repeat(64)),
        issuance_ref: format!("sha256:{}", "3".repeat(64)),
        standing_resolution_ref: format!("sha256:{}", "4".repeat(64)),
        mandate_ref: format!("sha256:{}", "5".repeat(64)),
        standing_expires_at_unix_ms: 60_000,
    });
    assert_eq!(
        map_response(&request, &authorized).unwrap(),
        AuthorizationVerdict::Authorized(AuthorizedReceiptV1 {
            campaign_id: "campaign-1".to_string(),
            ag_occurrence_id: "ag-occ-1".to_string(),
            authorization_ref: format!("sha256:{}", "1".repeat(64)),
            spend_ref: format!("sha256:{}", "2".repeat(64)),
            issuance_ref: format!("sha256:{}", "3".repeat(64)),
            standing_resolution_ref: format!("sha256:{}", "4".repeat(64)),
            mandate_ref: format!("sha256:{}", "5".repeat(64)),
            standing_expires_at_unix_ms: 60_000,
            evaluated_at_unix_ms: 777,
        })
    );
}

#[test]
fn map_response_rejects_echo_mismatches_as_infrastructure_failure() {
    let request = build_request(&sample_occurrence(), &sample_action(), &sample_receipt()).unwrap();
    for (label, tamper) in [
        ("request id", "request-1"),
        ("occurrence id", "occurrence-1"),
    ] {
        let mut response = response_for(&request);
        match label {
            "request id" => response.request_id = tamper.to_string(),
            _ => response.occurrence_id = tamper.to_string(),
        }
        let error = map_response(&request, &response).unwrap_err();
        assert!(error.message().contains(label), "{error}");
    }
    let mut response = response_for(&request);
    response.action_digest = Sha256Digest::hash_bytes(b"other");
    assert!(map_response(&request, &response).is_err());
    let mut response = response_for(&request);
    response.admissibility_receipt_digest = Sha256Digest::hash_bytes(b"other");
    assert!(map_response(&request, &response).is_err());
}

#[test]
fn map_response_rejects_structurally_inconsistent_responses() {
    let request = build_request(&sample_occurrence(), &sample_action(), &sample_receipt()).unwrap();

    // Authorized without the authorization outcome.
    let mut response = response_for(&request);
    response.decision = AuthorizationDecisionV1::Authorized;
    response.refusal = None;
    assert!(map_response(&request, &response).is_err());

    // Refused without refusal detail.
    let mut response = response_for(&request);
    response.refusal = None;
    assert!(map_response(&request, &response).is_err());

    // Indeterminate carrying refusal detail.
    let mut response = response_for(&request);
    response.decision = AuthorizationDecisionV1::Indeterminate;
    response.failure = Some(IndeterminateDetailV1 {
        kinds: Vec::new(),
        reason: "down".to_string(),
    });
    assert!(map_response(&request, &response).is_err());
}
