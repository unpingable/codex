//! Client/daemon round-trip tests against the in-crate reference authorizer.

use std::os::unix::fs::PermissionsExt as _;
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
use codex_external_reviewer::computed_admissibility_receipt_digest;
use pretty_assertions::assert_eq;
use tempfile::tempdir;

use super::*;
use crate::authorizer::AuthorizationVerdict;
use crate::authorizer::build_request;
use crate::authorizer::map_response;
use crate::protocol::AuthorizationErrorKindV1;
use crate::test_daemon::AuthorizerBehavior;
use crate::test_daemon::AuthorizerConfig;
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

fn sample_request() -> crate::protocol::AuthorizationRequestV1 {
    build_request(&sample_occurrence(), &sample_action(), &sample_receipt()).unwrap()
}

fn client_for(
    socket_path: PathBuf,
    custody_dir: PathBuf,
    timeout: Duration,
) -> AgAuthorizationClient {
    AgAuthorizationClient::new(AgAuthorizerConfig {
        socket_path,
        custody_dir,
        timeout,
    })
}

fn custody_in(parent: &std::path::Path) -> PathBuf {
    let custody = parent.join(format!("custody-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&custody).unwrap();
    std::fs::set_permissions(&custody, std::fs::Permissions::from_mode(0o700)).unwrap();
    custody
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
    let custody_dir = custody_in(dir.path());
    let client = client_for(socket_path, custody_dir, Duration::from_secs(5));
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
    let client = client_for(
        dir.path().join("absent.sock"),
        custody_in(dir.path()),
        Duration::from_secs(1),
    );
    let error = client.authorize(&sample_request()).await.unwrap_err();
    assert!(error.message().contains("unavailable"), "{error}");
}

#[tokio::test]
async fn hang_becomes_timeout_infrastructure_failure() {
    let (_dir, _authorizer, _handle, _client) =
        spawn_daemon(decide(AuthorizerBehavior::Hang)).await;
    let socket_path = _dir.path().join("authorizer.sock");
    let client = client_for(
        socket_path,
        _client.config.custody_dir.clone(),
        Duration::from_millis(100),
    );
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
    let client = client_for(file_path, custody_in(dir.path()), Duration::from_secs(1));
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
    let client = client_for(
        socket_path,
        _client.config.custody_dir.clone(),
        Duration::from_secs(30),
    );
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
async fn a_pending_request_fences_a_fresh_occurrence() {
    let (_dir, authorizer, _handle, client) = spawn_daemon(decide(AuthorizerBehavior::Hang)).await;
    let client = Arc::new(client);
    let pending_client = Arc::clone(&client);
    let pending = tokio::spawn(async move { pending_client.authorize(&sample_request()).await });
    tokio::time::sleep(Duration::from_millis(100)).await;

    let error = client.authorize(&sample_request()).await.unwrap_err();

    assert_eq!(
        error.kind(),
        AuthorizationTransportFailureKindV1::PriorOutcomeUnknown
    );
    assert_eq!(authorizer.received().lock().unwrap().len(), 1);
    pending.abort();
}

#[tokio::test]
async fn read_only_reconciliation_resolves_the_exact_pending_decision() {
    let (_dir, _authorizer, _handle, original_client) =
        spawn_daemon(decide(AuthorizerBehavior::AuthorizedThenHang)).await;
    let client = client_for(
        original_client.config.socket_path.clone(),
        original_client.config.custody_dir.clone(),
        Duration::from_millis(100),
    );
    let request = sample_request();
    let error = client.authorize(&request).await.unwrap_err();
    assert_eq!(
        error.kind(),
        AuthorizationTransportFailureKindV1::OutcomeUnknown
    );

    let reconciled = client.reconcile(&request).await.unwrap();

    let AuthorizationReconciliationV1::Resolved(response) = reconciled else {
        panic!("expected exact resolved response");
    };
    assert!(matches!(
        map_response(&request, &response).unwrap(),
        AuthorizationVerdict::Authorized(_)
    ));
    assert!(
        client
            .config
            .custody_dir
            .join(format!(
                "{}.resolved.request.json",
                request.occurrence.authorization_occurrence_id
            ))
            .is_file()
    );
}

#[tokio::test]
async fn read_only_reconciliation_preserves_outcome_unknown() {
    let (_dir, _authorizer, _handle, original_client) =
        spawn_daemon(decide(AuthorizerBehavior::Hang)).await;
    let client = client_for(
        original_client.config.socket_path.clone(),
        original_client.config.custody_dir.clone(),
        Duration::from_millis(100),
    );
    let request = sample_request();
    let error = client.authorize(&request).await.unwrap_err();
    assert_eq!(
        error.kind(),
        AuthorizationTransportFailureKindV1::OutcomeUnknown
    );

    assert_eq!(
        client.reconcile(&request).await.unwrap(),
        AuthorizationReconciliationV1::OutcomeUnknown
    );
    assert!(
        client
            .config
            .custody_dir
            .join(format!(
                "{}.pending.json",
                request.occurrence.authorization_occurrence_id
            ))
            .is_file()
    );
}

#[tokio::test]
async fn exact_not_found_reconciliation_is_terminal_without_a_fresh_occurrence() {
    let (_dir, authorizer, _handle, client) =
        spawn_daemon(decide(AuthorizerBehavior::Authorized)).await;
    let request = sample_request();
    let request_bytes = serde_json::to_vec(&request).unwrap();
    let _custody = crate::custody::PendingRequestCustody::claim(
        &client.config.custody_dir,
        &request,
        &request_bytes,
    )
    .unwrap();

    assert_eq!(
        client.reconcile(&request).await.unwrap(),
        AuthorizationReconciliationV1::NotFound
    );
    assert!(authorizer.received().lock().unwrap().is_empty());
    let replay = client.authorize(&request).await.unwrap_err();
    assert_eq!(
        replay.kind(),
        AuthorizationTransportFailureKindV1::OccurrenceAlreadyResolved
    );
}
