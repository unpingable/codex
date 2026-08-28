//! Spawns the shipped reference daemon binary and qualifies a real review
//! round trip through the artifact operators would deploy. As an integration
//! test, Cargo exports `CARGO_BIN_EXE_codex-external-reviewer-daemon` built
//! from the same sources, so the exercised binary can never be stale.

use std::time::Duration;

use codex_external_reviewer::DaemonBehavior;
use codex_external_reviewer::DaemonConfig;
use codex_external_reviewer::ExternalReviewerClient;
use codex_external_reviewer::ExternalReviewerConfig;
use codex_external_reviewer::GenericToolProposalV1;
use codex_external_reviewer::ReviewAction;
use codex_external_reviewer::ReviewOccurrence;
use codex_external_reviewer::ReviewStage;
use codex_external_reviewer::ReviewVerdict;
use codex_external_reviewer::ToolCallSourceV1;
use codex_external_reviewer::ToolPayloadV1;

/// Kill-on-drop guard so a failing assertion can never leak a daemon
/// process (a leaked child holds the test harness's stdout pipe open).
struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shipped_daemon_binary_serves_review_decisions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket_path = dir.path().join("reviewer.sock");
    let rules_path = dir.path().join("rules.json");
    let rules = serde_json::to_string(&DaemonConfig {
        rules: Vec::new(),
        default_behavior: DaemonBehavior::Refuse {
            reason: "shipped binary says no".to_string(),
        },
    })
    .expect("rules serialize");
    std::fs::write(&rules_path, rules).expect("write rules");

    let binary =
        codex_utils_cargo_bin::cargo_bin("codex-external-reviewer-daemon").expect("daemon binary");
    let child = std::process::Command::new(binary)
        .arg("--socket")
        .arg(&socket_path)
        .arg("--rules")
        .arg(&rules_path)
        .spawn()
        .expect("spawn daemon binary");
    let _guard = ChildGuard(child);

    let client = ExternalReviewerClient::new(ExternalReviewerConfig {
        socket_path: socket_path.clone(),
        timeout: Duration::from_secs(5),
        evidence: None,
        evidence_error: None,
    });
    let occurrence = ReviewOccurrence {
        session_id: "session".to_string(),
        thread_id: "thread".to_string(),
        turn_id: "turn".to_string(),
        call_id: "call".to_string(),
        stage: ReviewStage::GenericToolProposal,
    };
    let action = ReviewAction::GenericToolProposal(GenericToolProposalV1 {
        tool_name: "exec_command".to_string(),
        source: ToolCallSourceV1::Direct,
        payload: ToolPayloadV1::Function {
            arguments: "{\"cmd\":\"true\"}".to_string(),
        },
        permission_profile: serde_json::Value::Null,
        environments: Vec::new(),
    });

    // The daemon binds asynchronously; retry until the socket accepts reviews.
    let mut verdict = None;
    for _ in 0..50 {
        match client.review(occurrence.clone(), action.clone()).await {
            Ok(found) => {
                verdict = Some(found);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    assert_eq!(
        verdict,
        Some(ReviewVerdict::Refuse {
            reason: "shipped binary says no".to_string(),
        }),
        "the shipped daemon binary must serve its configured decision"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shipped_daemon_binary_rejects_malformed_profiles_at_startup() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket_path = dir.path().join("reviewer.sock");
    let profiles_path = dir.path().join("profiles.json");
    std::fs::write(&profiles_path, "{not valid json").expect("write profiles");

    let binary =
        codex_utils_cargo_bin::cargo_bin("codex-external-reviewer-daemon").expect("daemon binary");
    let output = std::process::Command::new(binary)
        .arg("--socket")
        .arg(&socket_path)
        .arg("--profiles")
        .arg(&profiles_path)
        .output()
        .expect("spawn daemon binary");
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("invalid profiles"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !socket_path.exists(),
        "a daemon with malformed profiles must not bind"
    );
}
