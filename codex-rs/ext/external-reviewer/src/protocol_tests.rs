use pretty_assertions::assert_eq;

use super::*;

fn sample_request() -> ReviewRequest {
    ReviewRequest::new(
        "request-1".to_string(),
        ReviewOccurrence {
            session_id: "session-1".to_string(),
            thread_id: "thread-1".to_string(),
            turn_id: "turn-1".to_string(),
            call_id: "call-1".to_string(),
            stage: ReviewStage::GenericToolProposal,
        },
        ReviewAction::GenericToolProposal(GenericToolProposalV1 {
            tool_name: "shell".to_string(),
            source: ToolCallSourceV1::Direct,
            payload: ToolPayloadV1::Function {
                arguments: "{\"command\":[\"ls\"]}".to_string(),
            },
            permission_profile: serde_json::json!({"type": "disabled"}),
            environments: vec![ReviewEnvironmentV1 {
                environment_id: "local".to_string(),
                cwd: "file:///repo".to_string(),
                state: EnvironmentStateV1::Ready,
            }],
        }),
    )
}

#[test]
fn request_round_trip_preserves_all_fields() {
    let request = sample_request();
    let bytes = serde_json::to_vec(&request).unwrap();
    let decoded: ReviewRequest = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, request);
}

#[test]
fn request_rejects_unknown_fields() {
    let mut value = serde_json::to_value(sample_request()).unwrap();
    value["unexpected"] = serde_json::json!(true);
    assert!(serde_json::from_value::<ReviewRequest>(value).is_err());
}

#[test]
fn request_rejects_unknown_review_kind() {
    let mut value = serde_json::to_value(sample_request()).unwrap();
    value["action"] = serde_json::json!({"type": "execute_anyway"});
    assert!(serde_json::from_value::<ReviewRequest>(value).is_err());
}

#[test]
fn all_review_stages_round_trip() {
    for stage in [
        ReviewStage::GenericToolProposal,
        ReviewStage::PreparedApplyPatch,
        ReviewStage::PreparedMcpCall,
    ] {
        let bytes = serde_json::to_vec(&stage).unwrap();
        let decoded: ReviewStage = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, stage);
    }
}

#[test]
fn response_has_no_infrastructure_failure_variant() {
    // ReviewerFailed is caller-derived; the peer must not be able to assert
    // it. A response claiming it must not deserialize.
    let value = serde_json::json!({
        "protocol": PROTOCOL_VERSION,
        "request_id": "request-1",
        "decision": {"type": "reviewer_failed"},
    });
    assert!(serde_json::from_value::<ReviewResponse>(value).is_err());
}

#[test]
fn response_round_trip_for_every_decision() {
    for decision in [
        ReviewDecisionV1::Continue,
        ReviewDecisionV1::Refuse {
            reason: "nope".to_string(),
        },
        ReviewDecisionV1::Indeterminate {
            reason: "unclear".to_string(),
        },
    ] {
        let response = ReviewResponse::new("request-1".to_string(), decision);
        let bytes = serde_json::to_vec(&response).unwrap();
        let decoded: ReviewResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, response);
    }
}

#[test]
fn response_without_admissibility_deserializes_as_none() {
    // The field is additive: responses from daemons that predate it must
    // still parse.
    let value = serde_json::json!({
        "protocol": PROTOCOL_VERSION,
        "request_id": "request-1",
        "decision": {"type": "continue"},
    });
    let response: ReviewResponse = serde_json::from_value(value).unwrap();
    assert_eq!(response.admissibility, None);
}

#[test]
fn response_round_trip_with_admissibility_receipt() {
    let receipt = crate::receipt::WireAdmissibilityReceiptV1 {
        profile_id: "profile-1".to_string(),
        profile_revision: "rev-A".to_string(),
        evaluation_time: 42,
        evidence_used: vec![crate::receipt::WireAdmissibilityEvidenceUseV1 {
            requirement_id: "req-1".to_string(),
            fact_id: "fact-1".to_string(),
            receipt_id: Some(format!("sha256:{}", "a".repeat(64))),
            qualifier_id: None,
            qualifier_revision: Some("rev-1".to_string()),
        }],
        receipt_digest: format!("sha256:{}", "b".repeat(64)),
    };
    let response = ReviewResponse::new("request-1".to_string(), ReviewDecisionV1::Continue)
        .with_admissibility(Some(receipt));
    let bytes = serde_json::to_vec(&response).unwrap();
    let decoded: ReviewResponse = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, response);
}

#[test]
fn reason_bound_counts_characters() {
    let within = ReviewDecisionV1::Refuse {
        reason: "x".repeat(MAX_REASON_CHARS),
    };
    assert!(within.reason_within_bounds());
    let beyond = ReviewDecisionV1::Refuse {
        reason: "x".repeat(MAX_REASON_CHARS + 1),
    };
    assert!(!beyond.reason_within_bounds());
    assert!(ReviewDecisionV1::Continue.reason_within_bounds());
}

#[test]
fn prepared_apply_patch_payload_round_trip() {
    let action = ReviewAction::PreparedApplyPatch(PreparedApplyPatchV1 {
        tool_name: "apply_patch".to_string(),
        environment_id: "local".to_string(),
        cwd: "file:///repo".to_string(),
        permission_profile: serde_json::json!({"type": "disabled"}),
        approval_requirement: PatchApprovalRequirementV1::NeedsApproval,
        permissions_preapproved: false,
        update_mode: PatchUpdateModeV1::NormalizeToLf,
        changes: vec![
            PreparedPatchChangeV1::Add {
                path: "file:///repo/new.txt".to_string(),
                content: "hello\n".to_string(),
            },
            PreparedPatchChangeV1::Delete {
                path: "file:///repo/old.txt".to_string(),
                expected_content: "gone\n".to_string(),
            },
            PreparedPatchChangeV1::Update {
                path: "file:///repo/edit.txt".to_string(),
                move_path: Some("file:///repo/renamed.txt".to_string()),
                unified_diff: "@@ -1 +1 @@".to_string(),
                expected_new_content: "changed\n".to_string(),
            },
        ],
    });
    let bytes = serde_json::to_vec(&action).unwrap();
    let decoded: ReviewAction = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, action);
}

#[test]
fn prepared_mcp_call_payload_round_trip() {
    let action = ReviewAction::PreparedMcpCall(PreparedMcpCallV1 {
        tool_name: "mcp__docs__search".to_string(),
        approval_mode: codex_config::types::AppToolApproval::Prompt,
        permission_profile: serde_json::json!({"type": "disabled"}),
        server: "docs".to_string(),
        tool: "search".to_string(),
        server_origin: Some("plugin".to_string()),
        environment_id: "local".to_string(),
        connector_id: Some("connector-1".to_string()),
        connector_name: None,
        connected_account_email: Some("user@example.com".to_string()),
        plugin_id: Some("plugin-1".to_string()),
        annotations: McpToolAnnotationsV1 {
            read_only_hint: Some(true),
            destructive_hint: None,
            open_world_hint: Some(true),
        },
        arguments: Some(serde_json::json!({"query": "rust"})),
        openai_file_params: Some(HashMap::from([(
            "file".to_string(),
            vec!["file_id".to_string()],
        )])),
    });
    let bytes = serde_json::to_vec(&action).unwrap();
    let decoded: ReviewAction = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded, action);
}
