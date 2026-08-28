//! Client/daemon round-trip tests against the in-crate reference authorizer.

use std::sync::Arc;
use std::time::Duration;

use codex_extension_api::AdmissibilityEvidenceUseV1;
use codex_extension_api::AdmissibilityReceiptV1;
use codex_external_reviewer::EnvironmentStateV1;
use codex_external_reviewer::GenericToolProposalV1;
use codex_external_reviewer::ReviewEnvironmentV1;
use codex_external_reviewer::ReviewOccurrence;
use codex_external_reviewer::ToolCallSourceV1;
use codex_external_reviewer::ToolPayloadV1;
use pretty_assertions::assert_eq;
use tempfile::tempdir;

use super::*;
use crate::authorizer::AuthorizationVerdict;
use crate::authorizer::build_request;
use crate::authorizer::map_response;
use crate::protocol::AuthorizationErrorKindV1;
use crate::test_daemon::AuthorizerBehavior;
use crate::test_daemon::AuthorizerConfig;
use crate::test_daemon::AuthorizerRule;
use crate::test_daemon::ReferenceAuthorizer;
use crate::test_daemon::serve_for_test;
use codex_external_reviewer::ReviewAction;
use codex_external_reviewer::ReviewStage;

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
    AdmissibilityReceiptV1 {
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
        receipt_digest: format!("sha256:{}", "e".repeat(64)),
    }
}

fn sample_request() -> crate::protocol::AuthorizationRequestV1 {
    build_request(&sample_occurrence(), &sample_action(), &sample_receipt()).unwrap()
}

fn client_for(socket_path: PathBuf, timeout: Duration) -> AgAuthorizationClient {
    AgAuthorizationClient::new(AgAuthorizerConfig {
        socket_path,
        timeout,
    })
}

async fn spawn_daemon(
    config: AuthorizerConfig,
) -> (
    tempfile::TempDir,
    Arc<ReferenceAuthorizer>,
    tokio::task::JoinHandle<()>,
    AgAuthorizationClient,
) {
    let dir = tempdir().unwrap();
    let (authorizer, socket_path, handle) = serve_for_test(dir.path(), config).await.unwrap();
    let client = client_for(socket_path, Duration::from_secs(5));
    (dir, authorizer, handle, client)
}

fn decide(behavior: AuthorizerBehavior) -> AuthorizerConfig {
    AuthorizerConfig {
        rules: Vec::new(),
        default_behavior: behavior,
    }
}

#[tokio::test]
async fn authorized_refused_and_indeterminate_survive_the_wire() {
    let request = sample_request();
    let cases: Vec<(AuthorizerBehavior, AuthorizationVerdict)> = vec![
        (
            AuthorizerBehavior::Refused {
                code: "absent_standing".to_string(),
                reason: "no mandate".to_string(),
            },
            AuthorizationVerdict::Refused {
                code: "absent_standing".to_string(),
                reason: "no mandate".to_string(),
            },
        ),
        (
            AuthorizerBehavior::Indeterminate {
                kinds: vec!["external_boundary_unavailable".to_string()],
                reason: "boundary down".to_string(),
            },
            AuthorizationVerdict::Indeterminate {
                kinds: vec!["external_boundary_unavailable".to_string()],
                reason: "boundary down".to_string(),
            },
        ),
    ];
    for (behavior, expected) in cases {
        let (_dir, _authorizer, _handle, client) = spawn_daemon(decide(behavior)).await;
        let response = client.authorize(&request).await.unwrap();
        assert_eq!(map_response(&request, &response).unwrap(), expected);
    }

    let (_dir, _authorizer, _handle, client) =
        spawn_daemon(decide(AuthorizerBehavior::Authorized)).await;
    let response = client.authorize(&request).await.unwrap();
    let AuthorizationVerdict::Authorized(receipt) = map_response(&request, &response).unwrap()
    else {
        panic!("expected authorized");
    };
    assert!(!receipt.authorization_ref.is_empty());
    assert!(!receipt.spend_ref.is_empty());
    assert!(!receipt.issuance_ref.is_empty());
    assert!(!receipt.standing_resolution_ref.is_empty());
    assert!(!receipt.mandate_ref.is_empty());
    assert!(receipt.standing_expires_at_unix_ms >= receipt.evaluated_at_unix_ms);
}

#[tokio::test]
async fn error_frame_is_infrastructure_failure_never_a_decision() {
    for kind in [
        AuthorizationErrorKindV1::InvalidRequest,
        AuthorizationErrorKindV1::Infrastructure,
    ] {
        let (_dir, _authorizer, _handle, client) =
            spawn_daemon(decide(AuthorizerBehavior::ErrorFrame {
                kind,
                reason: "bad input".to_string(),
            }))
            .await;
        let error = client.authorize(&sample_request()).await.unwrap_err();
        assert!(error.message().contains("bad input"), "{error}");
    }
}

#[tokio::test]
async fn missing_socket_fails_closed() {
    let dir = tempdir().unwrap();
    let client = client_for(dir.path().join("absent.sock"), Duration::from_secs(1));
    let error = client.authorize(&sample_request()).await.unwrap_err();
    assert!(error.message().contains("unavailable"), "{error}");
}

#[tokio::test]
async fn hang_becomes_timeout_infrastructure_failure() {
    let (_dir, _authorizer, _handle, _client) =
        spawn_daemon(decide(AuthorizerBehavior::Hang)).await;
    let socket_path = _dir.path().join("authorizer.sock");
    let client = client_for(socket_path, Duration::from_millis(100));
    let error = client.authorize(&sample_request()).await.unwrap_err();
    assert!(error.message().contains("did not answer"), "{error}");
}

#[tokio::test]
async fn disconnect_before_response_fails_closed() {
    let (_dir, _authorizer, _handle, client) =
        spawn_daemon(decide(AuthorizerBehavior::Disconnect)).await;
    let error = client.authorize(&sample_request()).await.unwrap_err();
    assert!(error.message().contains("closed the connection"), "{error}");
}

#[tokio::test]
async fn malformed_response_fails_closed() {
    let (_dir, _authorizer, _handle, client) =
        spawn_daemon(decide(AuthorizerBehavior::Malformed)).await;
    let error = client.authorize(&sample_request()).await.unwrap_err();
    assert!(error.message().contains("malformed"), "{error}");
}

#[tokio::test]
async fn wrong_request_id_fails_closed() {
    let (_dir, _authorizer, _handle, client) =
        spawn_daemon(decide(AuthorizerBehavior::WrongRequestId)).await;
    let error = client.authorize(&sample_request()).await.unwrap_err();
    assert!(error.message().contains("request id"), "{error}");
}

#[tokio::test]
async fn oversized_response_fails_closed_from_length_prefix() {
    let (_dir, _authorizer, _handle, client) =
        spawn_daemon(decide(AuthorizerBehavior::Oversized)).await;
    let error = client.authorize(&sample_request()).await.unwrap_err();
    assert!(error.message().contains("exceeds bound"), "{error}");
}

#[tokio::test]
async fn wrong_schema_fails_closed() {
    let (_dir, _authorizer, _handle, client) =
        spawn_daemon(decide(AuthorizerBehavior::WrongSchema)).await;
    let error = client.authorize(&sample_request()).await.unwrap_err();
    assert!(error.message().contains("unknown schema"), "{error}");
}

#[tokio::test]
async fn non_socket_path_fails_closed() {
    let dir = tempdir().unwrap();
    let file_path = dir.path().join("regular-file");
    std::fs::write(&file_path, b"not a socket").unwrap();
    let client = client_for(file_path, Duration::from_secs(1));
    let error = client.authorize(&sample_request()).await.unwrap_err();
    assert!(error.message().contains("not a socket"), "{error}");
}

#[tokio::test]
async fn echoed_field_mismatch_is_infrastructure_failure_not_a_decision() {
    // The reference daemon echoes faithfully; corrupt one echoed field on the
    // client side to prove the mapper rejects it. Pure-mapper coverage lives
    // in authorizer tests; here the whole round trip must not produce a
    // decision from a tampered response.
    let (_dir, _authorizer, _handle, client) =
        spawn_daemon(decide(AuthorizerBehavior::Authorized)).await;
    let request = sample_request();
    let mut response = client.authorize(&request).await.unwrap();
    response.occurrence_id = "some-other-occurrence".to_string();
    let error = map_response(&request, &response).unwrap_err();
    assert!(error.message().contains("occurrence id"), "{error}");
}

#[tokio::test]
async fn dropped_request_future_closes_connection_and_never_applies_late_response() {
    let (_dir, authorizer, _handle, _client) = spawn_daemon(decide(AuthorizerBehavior::Hang)).await;
    let socket_path = _dir.path().join("authorizer.sock");
    let client = client_for(socket_path, Duration::from_secs(30));
    let task = tokio::spawn(async move { client.authorize(&sample_request()).await });
    // Let the request reach the daemon, then cancel by dropping the future.
    tokio::time::sleep(Duration::from_millis(100)).await;
    task.abort();
    let outcome = task.await;
    assert!(outcome.is_err());
    // The daemon observed exactly one request and never produced a verdict
    // for it; nothing can be applied later because the connection is gone.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(authorizer.received().lock().unwrap().len(), 1);
}

#[tokio::test]
async fn concurrent_requests_bind_to_their_own_connections() {
    let config = AuthorizerConfig {
        rules: vec![
            AuthorizerRule {
                stage: Some(ReviewStage::GenericToolProposal),
                behavior: AuthorizerBehavior::Refused {
                    code: "absent_standing".to_string(),
                    reason: "generic refused".to_string(),
                },
            },
            AuthorizerRule {
                stage: Some(ReviewStage::PreparedApplyPatch),
                behavior: AuthorizerBehavior::Indeterminate {
                    kinds: vec!["external_boundary_unavailable".to_string()],
                    reason: "patch unresolved".to_string(),
                },
            },
        ],
        default_behavior: AuthorizerBehavior::Authorized,
    };
    let (_dir, authorizer, _handle, client) = spawn_daemon(config).await;
    let client = Arc::new(client);

    let mut tasks = Vec::new();
    for index in 0..16 {
        let client = Arc::clone(&client);
        tasks.push(tokio::spawn(async move {
            let mut occurrence = sample_occurrence();
            if index % 2 == 1 {
                occurrence.stage = ReviewStage::PreparedApplyPatch;
            }
            occurrence.call_id = format!("call-{index}");
            let request = build_request(&occurrence, &sample_action(), &sample_receipt()).unwrap();
            let response = client.authorize(&request).await.unwrap();
            map_response(&request, &response).unwrap()
        }));
    }
    let mut verdicts = Vec::new();
    for task in tasks {
        verdicts.push(task.await.unwrap());
    }
    for (index, verdict) in verdicts.iter().enumerate() {
        if index % 2 == 0 {
            assert_eq!(
                verdict,
                &AuthorizationVerdict::Refused {
                    code: "absent_standing".to_string(),
                    reason: "generic refused".to_string(),
                },
                "request {index}"
            );
        } else {
            assert_eq!(
                verdict,
                &AuthorizationVerdict::Indeterminate {
                    kinds: vec!["external_boundary_unavailable".to_string()],
                    reason: "patch unresolved".to_string(),
                },
                "request {index}"
            );
        }
    }
    // Every request was recorded exactly once.
    assert_eq!(authorizer.received().lock().unwrap().len(), 16);
}
