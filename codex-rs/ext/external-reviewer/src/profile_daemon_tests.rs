//! Profile-daemon receipt tests: the exact admissibility determination must
//! reach the client verdict when a profile was evaluated.

use std::time::Duration;

use pretty_assertions::assert_eq;
use tempfile::tempdir;

use super::*;
use crate::client::ExternalReviewerClient;
use crate::client::ExternalReviewerConfig;
use crate::client::ReviewVerdict;
use crate::profile::ProfilesFileV1;
use crate::protocol::GenericToolProposalV1;
use crate::protocol::ReviewAction;
use crate::protocol::ReviewStage;
use crate::protocol::ToolCallSourceV1;
use crate::protocol::ToolPayloadV1;

fn store_with_generic_profile() -> ProfileStore {
    let value = serde_json::json!({
        "schema": "codex.review.profiles.v1",
        "profiles": [{
            "profile_id": "generic-basic",
            "revision": "1",
            "stage": "generic_tool_proposal",
            "requirements": [{
                "requirement_id": "R1-tools",
                "description": "only bounded tools allowed",
                "predicate": {"type": "tool_name_in", "values": ["shell"]}
            }]
        }]
    });
    let file = ProfilesFileV1::from_json(&serde_json::to_string(&value).expect("serialize"))
        .expect("valid bundle");
    ProfileStore::new(file)
}

fn shell_occurrence(stage: ReviewStage) -> ReviewOccurrence {
    ReviewOccurrence {
        session_id: "session-1".to_string(),
        thread_id: "thread-1".to_string(),
        turn_id: "turn-1".to_string(),
        call_id: "call-1".to_string(),
        stage,
    }
}

fn shell_action() -> ReviewAction {
    ReviewAction::GenericToolProposal(GenericToolProposalV1 {
        tool_name: "shell".to_string(),
        source: ToolCallSourceV1::Direct,
        payload: ToolPayloadV1::Function {
            arguments: "{}".to_string(),
        },
        permission_profile: serde_json::json!({"type": "disabled"}),
        environments: Vec::new(),
    })
}

#[tokio::test]
async fn evaluated_continue_carries_the_admissibility_receipt() {
    let dir = tempdir().unwrap();
    let (reviewer, socket_path, handle) =
        serve_profiles_for_test(dir.path(), store_with_generic_profile())
            .await
            .unwrap();
    let client = ExternalReviewerClient::new(ExternalReviewerConfig {
        socket_path,
        timeout: Duration::from_secs(5),
        evidence: None,
        evidence_error: None,
    });
    let verdict = client
        .review(
            shell_occurrence(ReviewStage::GenericToolProposal),
            shell_action(),
        )
        .await
        .unwrap();
    let ReviewVerdict::Continue { admissibility } = verdict else {
        panic!("expected continue");
    };
    let receipt = admissibility.expect("evaluated continue must carry a receipt");
    assert_eq!(receipt.profile_id, "generic-basic");
    assert_eq!(receipt.profile_revision, "1");
    assert!(receipt.receipt_digest.starts_with("sha256:"));
    assert_eq!(receipt.receipt_digest.len(), "sha256:".len() + 64);
    assert!(receipt.evidence_used.is_empty());
    // The daemon recorded the same receipt on its evaluation record.
    let evaluations = reviewer.evaluations();
    let record = evaluations.lock().unwrap().remove(0);
    assert_eq!(
        record.admissibility.map(|wire| wire.receipt_digest),
        Some(receipt.receipt_digest)
    );
    handle.abort();
}

#[tokio::test]
async fn selection_non_result_carries_no_receipt() {
    let dir = tempdir().unwrap();
    let (_reviewer, socket_path, handle) =
        serve_profiles_for_test(dir.path(), store_with_generic_profile())
            .await
            .unwrap();
    let client = ExternalReviewerClient::new(ExternalReviewerConfig {
        socket_path,
        timeout: Duration::from_secs(5),
        evidence: None,
        evidence_error: None,
    });
    // No profile applies to prepared apply_patch: indeterminate, no receipt.
    let verdict = client
        .review(
            shell_occurrence(ReviewStage::PreparedApplyPatch),
            shell_action(),
        )
        .await
        .unwrap();
    let ReviewVerdict::Indeterminate { reason } = verdict else {
        panic!("expected indeterminate, got {verdict:?}");
    };
    assert!(reason.contains("no applicable profile"), "{reason}");
    handle.abort();
}
