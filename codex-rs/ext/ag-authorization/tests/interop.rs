//! Interop smoke test against the real AG external-authorizer daemon.
//!
//! Ignored by default and env-gated: set `CODEX_AG_EXTERNAL_AUTHORIZER_BIN`
//! to the path of the `ag-external-authorizer` binary (from the ag-ng
//! workspace) and run with `--run-ignored`. Proves a real socket round
//! trip: a standing mandate matching the request's subject/scope digests
//! authorizes once, and re-presenting the same occurrence id is refused as
//! `occurrence_already_adjudicated`.

use std::time::Duration;

use codex_ag_authorization::AgAuthorizationClient;
use codex_ag_authorization::AgAuthorizerConfig;
use codex_ag_authorization::AuthorizationVerdict;
use codex_ag_authorization::build_request;
use codex_ag_authorization::map_response;
use codex_extension_api::AdmissibilityEvidenceUseV1;
use codex_extension_api::AdmissibilityReceiptV1;
use codex_external_reviewer::EnvironmentStateV1;
use codex_external_reviewer::GenericToolProposalV1;
use codex_external_reviewer::ReviewAction;
use codex_external_reviewer::ReviewEnvironmentV1;
use codex_external_reviewer::ReviewOccurrence;
use codex_external_reviewer::ReviewStage;
use codex_external_reviewer::ToolCallSourceV1;
use codex_external_reviewer::ToolPayloadV1;
use codex_external_reviewer::computed_admissibility_receipt_digest;

/// Kill-on-drop guard so a failing assertion can never leak a daemon
/// process (a leaked child holds the test harness's stdout pipe open).
struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn now_unix_ms() -> u64 {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires CODEX_AG_EXTERNAL_AUTHORIZER_BIN pointing at the real ag-external-authorizer binary"]
async fn real_daemon_authorizes_then_local_custody_refuses_replay() {
    let Ok(binary) = std::env::var("CODEX_AG_EXTERNAL_AUTHORIZER_BIN") else {
        return;
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let state_dir = dir.path().join("state");
    std::fs::create_dir(&state_dir).expect("state dir");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700))
        .expect("state dir mode");

    // Build the request first so the standing store can key on the exact
    // subject/scope digests it carries.
    let occurrence = ReviewOccurrence {
        session_id: "interop-session".to_string(),
        thread_id: "interop-thread".to_string(),
        turn_id: "interop-turn".to_string(),
        call_id: "interop-call".to_string(),
        stage: ReviewStage::GenericToolProposal,
    };
    let action = ReviewAction::GenericToolProposal(GenericToolProposalV1 {
        tool_name: "shell".to_string(),
        source: ToolCallSourceV1::Direct,
        payload: ToolPayloadV1::Function {
            arguments: "{\"command\":[\"true\"]}".to_string(),
        },
        permission_profile: serde_json::json!({"type": "disabled"}),
        environments: vec![ReviewEnvironmentV1 {
            environment_id: "local".to_string(),
            cwd: "file:///repo".to_string(),
            state: EnvironmentStateV1::Ready,
        }],
    });
    let mut receipt = AdmissibilityReceiptV1 {
        profile_id: "interop-profile".to_string(),
        profile_revision: "rev-1".to_string(),
        evaluation_time: (now_unix_ms() / 1_000) as i64,
        evidence_used: vec![AdmissibilityEvidenceUseV1 {
            requirement_id: "req-1".to_string(),
            fact_id: "fact-1".to_string(),
            receipt_id: Some(format!("sha256:{}", "d".repeat(64))),
            qualifier_id: Some("interop-qualifier".to_string()),
            qualifier_revision: Some("rev-1".to_string()),
        }],
        receipt_digest: String::new(),
    };
    receipt.receipt_digest = computed_admissibility_receipt_digest(&receipt);
    let request = build_request(&occurrence, &action, &receipt).expect("build request");

    // Hand-authored standing store: one active mandate over this exact
    // (subject, scope), valid far past the answer lease.
    let standing_store = dir.path().join("standing.json");
    let store = serde_json::json!({
        "schema": "ag.governed-loop.standing-mandate-store/v1",
        "mandates": [{
            "subject": request.subject_digest.as_str(),
            "scope": request.scope_digest.as_str(),
            "generation": 1,
            "status": "active",
            "valid_until_unix_ms": now_unix_ms() + 3_600_000,
        }],
    });
    std::fs::write(
        &standing_store,
        serde_json::to_string(&store).expect("store json"),
    )
    .expect("write standing store");

    let socket_path = dir.path().join("ag.sock");
    let child = std::process::Command::new(binary)
        .arg("--socket")
        .arg(&socket_path)
        .arg("--state-dir")
        .arg(&state_dir)
        .arg("--standing-store")
        .arg(&standing_store)
        .arg("--observation-resolver-id")
        .arg("codex-interop-observation-resolver")
        .arg("--standing-resolver-id")
        .arg("codex-interop-standing-resolver")
        .arg("--max-standing-ttl-ms")
        .arg("3600000")
        .arg("--max-admissibility-age-ms")
        .arg("3600000")
        .arg("--answer-ttl-ms")
        .arg("60000")
        .spawn()
        .expect("spawn ag-external-authorizer");
    let _guard = ChildGuard(child);

    // Wait for the daemon to bind its socket.
    let mut bound = false;
    for _ in 0..200 {
        if socket_path.symlink_metadata().is_ok() {
            bound = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(bound, "daemon never bound {}", socket_path.display());

    let custody_dir = dir.path().join("codex-custody");
    std::fs::create_dir(&custody_dir).expect("create Codex custody directory");
    std::fs::set_permissions(&custody_dir, std::fs::Permissions::from_mode(0o700))
        .expect("set Codex custody permissions");

    let client = AgAuthorizationClient::new(AgAuthorizerConfig {
        socket_path: socket_path.clone(),
        custody_dir,
        timeout: Duration::from_secs(10),
    });

    // First presentation: the standing mandate authorizes this occurrence.
    let response = client.authorize(&request).await.expect("first round trip");
    let verdict = map_response(&request, &response).expect("first verdict");
    let AuthorizationVerdict::Authorized(authorized) = verdict else {
        panic!("expected authorized, got {verdict:?}");
    };
    assert!(!authorized.campaign_id.is_empty());
    assert!(!authorized.ag_occurrence_id.is_empty());
    assert!(!authorized.authorization_ref.is_empty());
    assert!(!authorized.spend_ref.is_empty());
    assert!(!authorized.issuance_ref.is_empty());
    assert!(!authorized.standing_resolution_ref.is_empty());
    assert!(!authorized.mandate_ref.is_empty());
    assert!(authorized.standing_expires_at_unix_ms >= authorized.evaluated_at_unix_ms);

    // Re-presenting a completed occurrence is stopped by client custody before
    // another send; a consumed occurrence is never replayed.
    let error = client
        .authorize(&request)
        .await
        .expect_err("local replay fence");
    assert!(error.message().contains("already has terminal custody"));
}
