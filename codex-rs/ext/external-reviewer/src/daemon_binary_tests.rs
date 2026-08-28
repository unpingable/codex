//! Spawns the shipped reference daemon binary and qualifies a real review
//! round trip through the artifact operators would deploy.

use std::time::Duration;

use crate::DaemonBehavior;
use crate::DaemonConfig;
use crate::ExternalReviewerClient;
use crate::ExternalReviewerConfig;
use crate::GenericToolProposalV1;
use crate::ReviewAction;
use crate::ReviewOccurrence;
use crate::ReviewStage;
use crate::ReviewVerdict;
use crate::ToolCallSourceV1;
use crate::ToolPayloadV1;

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
    let mut child = std::process::Command::new(binary)
        .arg("--socket")
        .arg(&socket_path)
        .arg("--rules")
        .arg(&rules_path)
        .spawn()
        .expect("spawn daemon binary");

    let client = ExternalReviewerClient::new(ExternalReviewerConfig {
        socket_path: socket_path.clone(),
        timeout: Duration::from_secs(5),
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

    child.kill().expect("kill daemon");
    let _ = child.wait();
}
