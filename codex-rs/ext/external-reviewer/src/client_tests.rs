use std::sync::Arc;
use std::time::Duration;

use pretty_assertions::assert_eq;
use tempfile::tempdir;

use super::*;
use crate::daemon::DaemonBehavior;
use crate::daemon::DaemonConfig;
use crate::daemon::DaemonRule;
use crate::daemon::serve_for_test;
use crate::protocol::ReviewStage;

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
    ReviewAction::GenericToolProposal(crate::protocol::GenericToolProposalV1 {
        tool_name: "shell".to_string(),
        source: crate::protocol::ToolCallSourceV1::Direct,
        payload: crate::protocol::ToolPayloadV1::Function {
            arguments: "{}".to_string(),
        },
        permission_profile: serde_json::json!({"type": "disabled"}),
        environments: Vec::new(),
    })
}

fn client_for(socket_path: PathBuf, timeout: Duration) -> ExternalReviewerClient {
    ExternalReviewerClient::new(ExternalReviewerConfig {
        socket_path,
        timeout,
        evidence: None,
        evidence_error: None,
    })
}

async fn spawn_daemon(
    config: DaemonConfig,
) -> (
    tempfile::TempDir,
    Arc<crate::daemon::ReferenceReviewer>,
    tokio::task::JoinHandle<()>,
    ExternalReviewerClient,
) {
    let dir = tempdir().unwrap();
    let (reviewer, socket_path, handle) = serve_for_test(dir.path(), config).await.unwrap();
    let client = client_for(socket_path, Duration::from_secs(5));
    (dir, reviewer, handle, client)
}

fn decide(behavior: DaemonBehavior) -> DaemonConfig {
    DaemonConfig {
        rules: Vec::new(),
        default_behavior: behavior,
    }
}

#[tokio::test]
async fn continue_refuse_and_indeterminate_survive_the_wire() {
    for (behavior, expected) in [
        (
            DaemonBehavior::Continue,
            ReviewVerdict::Continue {
                admissibility: None,
            },
        ),
        (
            DaemonBehavior::Refuse {
                reason: "no".to_string(),
            },
            ReviewVerdict::Refuse {
                reason: "no".to_string(),
            },
        ),
        (
            DaemonBehavior::Indeterminate {
                reason: "unclear".to_string(),
            },
            ReviewVerdict::Indeterminate {
                reason: "unclear".to_string(),
            },
        ),
    ] {
        let (_dir, _reviewer, _handle, client) = spawn_daemon(decide(behavior)).await;
        let verdict = client
            .review(sample_occurrence(), sample_action())
            .await
            .unwrap();
        assert_eq!(verdict, expected);
    }
}

#[tokio::test]
async fn missing_socket_fails_closed() {
    let dir = tempdir().unwrap();
    let client = client_for(dir.path().join("absent.sock"), Duration::from_secs(1));
    let error = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap_err();
    assert!(error.message().contains("unavailable"), "{error}");
}

#[tokio::test]
async fn hang_becomes_timeout_reviewer_failure() {
    let (_dir, _reviewer, _handle, _client) = spawn_daemon(decide(DaemonBehavior::Hang)).await;
    let socket_path = _dir.path().join("reviewer.sock");
    let client = client_for(socket_path, Duration::from_millis(100));
    let error = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap_err();
    assert!(error.message().contains("did not answer"), "{error}");
}

#[tokio::test]
async fn disconnect_before_response_fails_closed() {
    let (_dir, _reviewer, _handle, client) = spawn_daemon(decide(DaemonBehavior::Disconnect)).await;
    let error = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap_err();
    assert!(error.message().contains("closed the connection"), "{error}");
}

#[tokio::test]
async fn malformed_response_fails_closed() {
    let (_dir, _reviewer, _handle, client) = spawn_daemon(decide(DaemonBehavior::Malformed)).await;
    let error = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap_err();
    assert!(error.message().contains("malformed"), "{error}");
}

#[tokio::test]
async fn wrong_request_id_fails_closed() {
    let (_dir, _reviewer, _handle, client) =
        spawn_daemon(decide(DaemonBehavior::WrongRequestId)).await;
    let error = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap_err();
    assert!(error.message().contains("request id"), "{error}");
}

#[tokio::test]
async fn oversized_response_fails_closed_from_length_prefix() {
    let (_dir, _reviewer, _handle, client) = spawn_daemon(decide(DaemonBehavior::Oversized)).await;
    let error = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap_err();
    assert!(error.message().contains("exceeds bound"), "{error}");
}

#[tokio::test]
async fn wrong_protocol_version_fails_closed() {
    let (_dir, _reviewer, _handle, client) =
        spawn_daemon(decide(DaemonBehavior::WrongVersion)).await;
    let error = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap_err();
    assert!(error.message().contains("unsupported protocol"), "{error}");
}

#[tokio::test]
async fn inconsistent_receipt_identity_fails_at_response_intake() {
    let (_dir, _reviewer, _handle, client) =
        spawn_daemon(decide(DaemonBehavior::InvalidReceipt)).await;
    let error = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap_err();
    assert!(
        error.message().contains("invalid admissibility receipt"),
        "{error}"
    );
    assert!(
        error
            .message()
            .contains("does not match its exact transcript"),
        "{error}"
    );
}

#[tokio::test]
async fn non_socket_path_fails_closed() {
    let dir = tempdir().unwrap();
    let file_path = dir.path().join("regular-file");
    std::fs::write(&file_path, b"not a socket").unwrap();
    let client = client_for(file_path, Duration::from_secs(1));
    let error = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap_err();
    assert!(error.message().contains("not a socket"), "{error}");
}

#[tokio::test]
async fn daemon_death_between_requests_fails_closed_and_restart_recovers() {
    let dir = tempdir().unwrap();
    let socket_path = dir.path().join("reviewer.sock");
    let reviewer = Arc::new(crate::daemon::ReferenceReviewer::new(decide(
        DaemonBehavior::Continue,
    )));
    let handle = reviewer.clone().serve(&socket_path).await.unwrap();
    let client = client_for(socket_path.clone(), Duration::from_secs(5));

    // Daemon available: review succeeds.
    let verdict = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap();
    assert_eq!(
        verdict,
        ReviewVerdict::Continue {
            admissibility: None
        }
    );

    // Daemon dies: the next configured review fails closed.
    handle.abort();
    let _ = handle.await;
    std::fs::remove_file(&socket_path).unwrap();
    let error = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap_err();
    assert!(error.message().contains("unavailable"), "{error}");

    // Daemon restarts: later new reviews succeed again.
    let restarted = reviewer.serve(&socket_path).await.unwrap();
    let verdict = client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap();
    assert_eq!(
        verdict,
        ReviewVerdict::Continue {
            admissibility: None
        }
    );
    restarted.abort();
}

#[tokio::test]
async fn concurrent_requests_bind_to_their_own_connections() {
    let config = DaemonConfig {
        rules: vec![
            DaemonRule {
                stage: Some(ReviewStage::GenericToolProposal),
                tool_name_contains: None,
                behavior: DaemonBehavior::Refuse {
                    reason: "generic refused".to_string(),
                },
            },
            DaemonRule {
                stage: Some(ReviewStage::PreparedApplyPatch),
                tool_name_contains: None,
                behavior: DaemonBehavior::Indeterminate {
                    reason: "patch unresolved".to_string(),
                },
            },
        ],
        default_behavior: DaemonBehavior::Continue,
    };
    let (_dir, reviewer, _handle, client) = spawn_daemon(config).await;
    let client = Arc::new(client);

    let mut tasks = Vec::new();
    for index in 0..16 {
        let client = Arc::clone(&client);
        tasks.push(tokio::spawn(async move {
            let (stage, tool_name) = if index % 2 == 0 {
                (ReviewStage::GenericToolProposal, "shell")
            } else {
                (ReviewStage::PreparedApplyPatch, "apply_patch")
            };
            let mut occurrence = sample_occurrence();
            occurrence.stage = stage;
            occurrence.call_id = format!("call-{index}");
            let mut action = sample_action();
            if let ReviewAction::GenericToolProposal(action) = &mut action {
                action.tool_name = tool_name.to_string();
            }
            client.review(occurrence, action).await.unwrap()
        }));
    }
    let mut verdicts = Vec::new();
    for task in tasks {
        verdicts.push(task.await.unwrap());
    }
    for (index, verdict) in verdicts.iter().enumerate() {
        let expected = if index % 2 == 0 {
            ReviewVerdict::Refuse {
                reason: "generic refused".to_string(),
            }
        } else {
            ReviewVerdict::Indeterminate {
                reason: "patch unresolved".to_string(),
            }
        };
        assert_eq!(verdict, &expected, "request {index}");
    }
    // Every request was recorded exactly once.
    assert_eq!(reviewer.received().lock().unwrap().len(), 16);
}

#[tokio::test]
async fn dropped_request_future_closes_connection_and_never_applies_late_response() {
    let (_dir, reviewer, _handle, _client) = spawn_daemon(decide(DaemonBehavior::Hang)).await;
    let socket_path = _dir.path().join("reviewer.sock");
    let client = client_for(socket_path, Duration::from_secs(30));
    let task =
        tokio::spawn(async move { client.review(sample_occurrence(), sample_action()).await });
    // Let the request reach the daemon, then cancel by dropping the future.
    tokio::time::sleep(Duration::from_millis(100)).await;
    task.abort();
    let outcome = task.await;
    assert!(outcome.is_err());
    // The daemon observed exactly one request and never produced a verdict
    // for it; nothing can be applied later because the connection is gone.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(reviewer.received().lock().unwrap().len(), 1);
}

#[tokio::test]
async fn same_uid_peer_is_accepted() {
    // The reference daemon enforces same-uid peer credentials; a normal
    // same-user round trip must succeed.
    let (_dir, _reviewer, _handle, client) = spawn_daemon(decide(DaemonBehavior::Continue)).await;
    client
        .review(sample_occurrence(), sample_action())
        .await
        .unwrap();
}
