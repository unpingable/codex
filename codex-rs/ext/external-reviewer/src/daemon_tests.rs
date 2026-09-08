use std::sync::Arc;

use pretty_assertions::assert_eq;
use tempfile::tempdir;

use super::*;

#[tokio::test]
async fn daemon_refuses_to_bind_over_existing_socket() {
    let dir = tempdir().unwrap();
    let reviewer = Arc::new(ReferenceReviewer::new(DaemonConfig {
        rules: Vec::new(),
        default_behavior: DaemonBehavior::Continue,
    }));
    let handle = reviewer
        .clone()
        .serve(&dir.path().join("reviewer.sock"))
        .await
        .unwrap();
    let error = reviewer
        .serve(&dir.path().join("reviewer.sock"))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    handle.abort();
}

#[tokio::test]
async fn daemon_socket_is_user_only() {
    let dir = tempdir().unwrap();
    let (_reviewer, socket_path, handle) = serve_for_test(
        dir.path(),
        DaemonConfig {
            rules: Vec::new(),
            default_behavior: DaemonBehavior::Continue,
        },
    )
    .await
    .unwrap();
    let metadata = std::fs::metadata(&socket_path).unwrap();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    handle.abort();
}

#[tokio::test]
async fn first_matching_rule_wins() {
    let reviewer = ReferenceReviewer::new(DaemonConfig {
        rules: vec![
            DaemonRule {
                stage: Some(ReviewStage::PreparedApplyPatch),
                tool_name_contains: None,
                behavior: DaemonBehavior::Refuse {
                    reason: "patch refused".to_string(),
                },
            },
            DaemonRule {
                stage: None,
                tool_name_contains: None,
                behavior: DaemonBehavior::Indeterminate {
                    reason: "catch all".to_string(),
                },
            },
        ],
        default_behavior: DaemonBehavior::Continue,
    });
    let request = ReviewRequest::new(
        "request-1".to_string(),
        crate::protocol::ReviewOccurrence {
            session_id: "s".to_string(),
            thread_id: "t".to_string(),
            turn_id: "u".to_string(),
            call_id: "c".to_string(),
            stage: ReviewStage::PreparedApplyPatch,
        },
        ReviewAction::PreparedApplyPatch(crate::protocol::PreparedApplyPatchV1 {
            tool_name: "apply_patch".to_string(),
            environment_id: "local".to_string(),
            cwd: "file:///repo".to_string(),
            permission_profile: serde_json::json!({"type": "disabled"}),
            approval_requirement: crate::protocol::PatchApprovalRequirementV1::Skip,
            permissions_preapproved: false,
            update_mode: crate::protocol::PatchUpdateModeV1::NormalizeToLf,
            changes: Vec::new(),
        }),
    );
    assert_eq!(
        reviewer.behavior_for(&request),
        DaemonBehavior::Refuse {
            reason: "patch refused".to_string()
        }
    );
}

#[tokio::test]
async fn daemon_config_round_trip_from_json() {
    let json = serde_json::json!({
        "rules": [
            {
                "stage": "prepared_mcp_call",
                "tool_name_contains": "mcp__",
                "behavior": {"type": "indeterminate", "reason": "needs human"},
            }
        ],
        "default_behavior": {"type": "continue"},
    });
    let config: DaemonConfig = serde_json::from_value(json).unwrap();
    assert_eq!(config.rules.len(), 1);
    assert_eq!(config.default_behavior, DaemonBehavior::Continue);
    let bytes = serde_json::to_vec(&config).unwrap();
    let decoded: DaemonConfig = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded.rules, config.rules);
}
