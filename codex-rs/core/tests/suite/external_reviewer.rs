#![cfg(not(target_os = "windows"))]

//! End-to-end qualification of the external reviewer transport: Codex review
//! stages delegate to a local reviewer daemon over a Unix socket, typed
//! decisions survive the round trip, and every transport/protocol failure
//! fails closed as ReviewerFailed without touching native approval.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use anyhow::Result;
use codex_config::types::AppToolApproval;
use codex_core::TurnInputRequest;
use codex_core::config::Config;
use codex_extension_api::ApplyPatchPreparedReviewOutcome;
use codex_extension_api::ExtensionRegistry;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::McpPreparedReviewOutcome;
use codex_extension_api::ToolCallOutcome;
use codex_extension_api::ToolDispatchReviewOutcome;
use codex_extension_api::ToolFinishInput;
use codex_extension_api::ToolLifecycleContributor;
use codex_extension_api::ToolLifecycleFuture;
use codex_external_reviewer::DaemonBehavior;
use codex_external_reviewer::DaemonConfig;
use codex_external_reviewer::DaemonRule;
use codex_external_reviewer::ExternalReviewer;
use codex_external_reviewer::ExternalReviewerClient;
use codex_external_reviewer::ExternalReviewerConfig;
use codex_external_reviewer::ReferenceReviewer;
use codex_external_reviewer::ReviewAction;
use codex_external_reviewer::ReviewStage;
use codex_external_reviewer::ToolPayloadV1;
use codex_external_reviewer::serve_for_test;
use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::ModeKind;
use codex_protocol::config_types::Settings;
use codex_protocol::config_types::WebSearchMode;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ReviewDecision;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::user_input::UserInput;
use core_test_support::PathExt;
use core_test_support::apps_test_server::AppsTestServer;
use core_test_support::apps_test_server::SEARCH_CALENDAR_CREATE_TOOL;
use core_test_support::apps_test_server::SEARCH_CALENDAR_NAMESPACE;
use core_test_support::apps_test_server::recorded_apps_tool_call_by_call_id;
use core_test_support::apps_test_server::recorded_apps_tool_calls;
use core_test_support::apps_test_server::search_capable_apps_builder;
use core_test_support::responses;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::local_selections;
use core_test_support::test_codex::test_codex;
use core_test_support::test_codex::turn_permission_fields;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;
use tokio::task::JoinHandle;
use wiremock::MockServer;

const REVIEW_TIMEOUT: Duration = Duration::from_secs(30);
const SHORT_REVIEW_TIMEOUT: Duration = Duration::from_millis(500);
const MCP_APPROVAL_QUESTION_PREFIX: &str = "mcp_tool_call_approval";

/// Records tool finish outcomes so stopped-vs-completed stays observable.
#[derive(Default)]
struct FinishRecorder {
    finishes: Mutex<Vec<ToolCallOutcome>>,
}

impl ToolLifecycleContributor for FinishRecorder {
    fn on_tool_finish<'a>(&'a self, input: ToolFinishInput<'a>) -> ToolLifecycleFuture<'a> {
        Box::pin(async move {
            lock(&self.finishes).push(input.outcome);
        })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct DaemonFixture {
    _dir: TempDir,
    daemon: Arc<ReferenceReviewer>,
    socket_path: PathBuf,
    handle: JoinHandle<()>,
}

async fn start_daemon(
    rules: Vec<DaemonRule>,
    default_behavior: DaemonBehavior,
) -> Result<DaemonFixture> {
    let dir = tempfile::tempdir()?;
    let (daemon, socket_path, handle) = serve_for_test(
        dir.path(),
        DaemonConfig {
            rules,
            default_behavior,
        },
    )
    .await?;
    Ok(DaemonFixture {
        _dir: dir,
        daemon,
        socket_path,
        handle,
    })
}

fn build_extensions(
    socket_path: PathBuf,
    timeout: Duration,
    recorder: Arc<FinishRecorder>,
) -> Arc<ExtensionRegistry<Config>> {
    let external = Arc::new(ExternalReviewer::<Config>::fixed(ExternalReviewerConfig {
        socket_path,
        timeout,
        evidence: None,
        evidence_error: None,
    }));
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    extensions.tool_dispatch_review_contributor(external.clone());
    extensions.apply_patch_prepared_review_contributor(external.clone());
    extensions.mcp_prepared_review_contributor(external);
    extensions.tool_lifecycle_contributor(recorder);
    Arc::new(extensions.build())
}

fn disable_hosted_tools(config: &mut Config) {
    config
        .web_search_mode
        .set(WebSearchMode::Disabled)
        .expect("tests must be able to disable hosted web search");
}

async fn start_command_turn(test: &TestCodex, permission_profile: PermissionProfile) -> Result<()> {
    let (sandbox_policy, permission_profile) =
        turn_permission_fields(permission_profile, test.config.cwd.as_path());
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "run the command".to_string(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                approval_policy: Some(AskForApproval::OnRequest),
                sandbox_policy: Some(sandbox_policy),
                permission_profile,
                ..Default::default()
            }),
        )
        .await?;
    Ok(())
}

async fn start_patch_turn(test: &TestCodex) -> Result<()> {
    let (sandbox_policy, permission_profile) =
        turn_permission_fields(PermissionProfile::read_only(), test.config.cwd.as_path());
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "apply the patch".to_string(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                approval_policy: Some(AskForApproval::OnRequest),
                sandbox_policy: Some(sandbox_policy),
                permission_profile,
                ..Default::default()
            }),
        )
        .await?;
    Ok(())
}

fn add_patch(path: &str, content: &str) -> String {
    format!("*** Begin Patch\n*** Add File: {path}\n+{content}\n*** End Patch\n")
}

async fn mount_command(server: &MockServer, call_id: &str, command: &str) {
    responses::mount_sse_once(
        server,
        sse(vec![
            responses::ev_function_call(
                call_id,
                "exec_command",
                &json!({
                    "cmd": command,
                    "sandbox_permissions": "require_escalated",
                    "justification": "external reviewer qualification",
                })
                .to_string(),
            ),
            ev_completed("response-1"),
        ]),
    )
    .await;
}

async fn mount_follow_up(server: &MockServer) -> core_test_support::responses::ResponseMock {
    responses::mount_sse_once(
        server,
        sse(vec![
            ev_assistant_message("message-1", "done"),
            ev_completed("response-2"),
        ]),
    )
    .await
}

async fn wait_for_daemon_requests(daemon: &ReferenceReviewer, count: usize) {
    for _ in 0..100 {
        if lock(&daemon.received()).len() >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("daemon did not receive {count} review requests");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_continue_reaches_daemon_and_preserves_native_approval() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let daemon = start_daemon(Vec::new(), DaemonBehavior::Continue).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let extensions = build_extensions(daemon.socket_path.clone(), REVIEW_TIMEOUT, recorder.clone());
    let test = test_codex()
        .with_extensions(extensions)
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("external-review-continued");
    let command = format!("touch {}", effect_path.display());
    mount_command(&server, "continued-exec", &command).await;
    mount_follow_up(&server).await;

    start_command_turn(&test, PermissionProfile::read_only()).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    let EventMsg::ExecApprovalRequest(approval) = event else {
        panic!("external Continue must not bypass native approval");
    };
    assert!(
        !effect_path.exists(),
        "no effect may occur while approval is pending"
    );

    // The daemon saw exactly the proposed generic action.
    let received = lock(&daemon.daemon.received()).clone();
    assert_eq!(received.len(), 1);
    let request = &received[0];
    assert_eq!(request.occurrence.stage, ReviewStage::GenericToolProposal);
    assert_eq!(request.occurrence.call_id, "continued-exec");
    let ReviewAction::GenericToolProposal(action) = &request.action else {
        panic!("generic review stage must carry a generic proposal: {request:?}");
    };
    assert_eq!(action.tool_name, "exec_command");
    let ToolPayloadV1::Function { arguments } = &action.payload else {
        panic!("exec_command must arrive as a function payload: {action:?}");
    };
    assert!(
        arguments.contains(&command),
        "reviewer must see the exact proposed arguments: {arguments}"
    );

    test.codex
        .submit(Op::ExecApproval {
            id: approval.effective_approval_id(),
            turn_id: None,
            decision: ReviewDecision::Approved,
        })
        .await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    assert!(effect_path.exists());
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::Completed { success: true }]
    );
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_terminal_decisions_block_before_approval_and_effect() -> Result<()> {
    skip_if_no_network!(Ok(()));

    for (behavior, outcome, feedback_fragment) in [
        (
            DaemonBehavior::Refuse {
                reason: "qualified facts forbid this action".to_string(),
            },
            ToolDispatchReviewOutcome::Refused,
            "refused by the configured reviewer",
        ),
        (
            DaemonBehavior::Indeterminate {
                reason: "required evidence is unresolved".to_string(),
            },
            ToolDispatchReviewOutcome::Indeterminate,
            "indeterminate",
        ),
    ] {
        let server = responses::start_mock_server().await;
        let daemon = start_daemon(Vec::new(), behavior).await?;
        let recorder = Arc::new(FinishRecorder::default());
        let extensions =
            build_extensions(daemon.socket_path.clone(), REVIEW_TIMEOUT, recorder.clone());
        let test = test_codex()
            .with_extensions(extensions)
            .with_config(disable_hosted_tools)
            .build_with_auto_env(&server)
            .await?;
        let effect_path = test.workspace_path("external-review-stopped");
        let command = format!("touch {}", effect_path.display());
        mount_command(&server, "stopped-exec", &command).await;
        let follow_up = mount_follow_up(&server).await;

        start_command_turn(&test, PermissionProfile::read_only()).await?;
        let event = wait_for_event(&test.codex, |event| {
            matches!(
                event,
                EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
            )
        })
        .await;
        assert!(
            matches!(event, EventMsg::TurnComplete(_)),
            "a terminal review decision must stop before native approval"
        );
        assert!(!effect_path.exists());
        assert_eq!(
            lock(&recorder.finishes).as_slice(),
            [ToolCallOutcome::DispatchReviewStopped { outcome }]
        );
        let model_feedback = serde_json::to_string(
            &follow_up
                .single_request()
                .function_call_output("stopped-exec"),
        )?;
        assert!(
            model_feedback.contains(feedback_fragment),
            "{model_feedback}"
        );
        // The reviewer reason is transported back to the model.
        assert!(
            model_feedback.contains("qualified facts")
                || model_feedback.contains("required evidence")
        );
        daemon.handle.abort();
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_reviewer_failures_fail_closed() -> Result<()> {
    skip_if_no_network!(Ok(()));

    // Case 1: no daemon listens at the configured path.
    let missing_dir = tempfile::tempdir()?;
    let missing = vec![(missing_dir.path().join("absent.sock"), SHORT_REVIEW_TIMEOUT)];
    // Case 2: daemon hangs; the configured timeout must fire.
    let hung = start_daemon(Vec::new(), DaemonBehavior::Hang).await?;
    // Case 3: daemon answers with a malformed frame.
    let malformed = start_daemon(Vec::new(), DaemonBehavior::Malformed).await?;
    let endpoints: Vec<(PathBuf, Duration)> = missing
        .into_iter()
        .chain([
            (hung.socket_path.clone(), SHORT_REVIEW_TIMEOUT),
            (malformed.socket_path.clone(), REVIEW_TIMEOUT),
        ])
        .collect();

    for (socket_path, timeout) in endpoints {
        let server = responses::start_mock_server().await;
        let recorder = Arc::new(FinishRecorder::default());
        let extensions = build_extensions(socket_path, timeout, recorder.clone());
        let test = test_codex()
            .with_extensions(extensions)
            .with_config(disable_hosted_tools)
            .build_with_auto_env(&server)
            .await?;
        let effect_path = test.workspace_path("external-review-failed");
        let command = format!("touch {}", effect_path.display());
        mount_command(&server, "failed-exec", &command).await;
        let follow_up = mount_follow_up(&server).await;

        start_command_turn(&test, PermissionProfile::read_only()).await?;
        let event = wait_for_event(&test.codex, |event| {
            matches!(
                event,
                EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
            )
        })
        .await;
        assert!(
            matches!(event, EventMsg::TurnComplete(_)),
            "reviewer failure must fail closed before native approval"
        );
        assert!(!effect_path.exists());
        assert_eq!(
            lock(&recorder.finishes).as_slice(),
            [ToolCallOutcome::DispatchReviewStopped {
                outcome: ToolDispatchReviewOutcome::ReviewerFailed,
            }]
        );
        let model_feedback = serde_json::to_string(
            &follow_up
                .single_request()
                .function_call_output("failed-exec"),
        )?;
        assert!(
            model_feedback.contains("reviewer failed"),
            "infrastructure failure must not be reported as policy refusal: {model_feedback}"
        );
        assert!(
            !model_feedback.contains("refused"),
            "infrastructure failure must not be conflated with refusal: {model_feedback}"
        );
    }
    hung.handle.abort();
    malformed.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupt_while_external_review_pending_leaves_no_effect() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let daemon = start_daemon(Vec::new(), DaemonBehavior::Hang).await?;
    let recorder = Arc::new(FinishRecorder::default());
    // Long timeout: only the interrupt may end this review.
    let extensions = build_extensions(daemon.socket_path.clone(), REVIEW_TIMEOUT, recorder.clone());
    let test = test_codex()
        .with_extensions(extensions)
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("external-review-interrupted");
    let command = format!("touch {}", effect_path.display());
    mount_command(&server, "interrupted-exec", &command).await;

    start_command_turn(&test, PermissionProfile::read_only()).await?;
    wait_for_daemon_requests(&daemon.daemon, 1).await;

    test.codex.submit(Op::Interrupt).await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnAborted(_) | EventMsg::TurnComplete(_))
    })
    .await;

    assert!(
        !effect_path.exists(),
        "a late review outcome must never revive execution"
    );
    assert!(
        lock(&recorder.finishes)
            .iter()
            .all(|outcome| !matches!(outcome, ToolCallOutcome::Completed { .. })),
        "interrupted review must not complete the tool call"
    );
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_patch_refuse_overrides_generic_continue_for_same_call() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let daemon = start_daemon(
        vec![DaemonRule {
            stage: Some(ReviewStage::PreparedApplyPatch),
            tool_name_contains: None,
            behavior: DaemonBehavior::Refuse {
                reason: "prepared target is inadmissible".to_string(),
            },
        }],
        DaemonBehavior::Continue,
    )
    .await?;
    let recorder = Arc::new(FinishRecorder::default());
    let extensions = build_extensions(daemon.socket_path.clone(), REVIEW_TIMEOUT, recorder.clone());
    let test = test_codex()
        .with_extensions(extensions)
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.home.path().join("external-prepared-stopped.txt");
    let patch = add_patch(&effect_path.display().to_string(), "blocked");
    responses::mount_sse_once(
        &server,
        sse(vec![
            responses::ev_apply_patch_custom_tool_call("stopped-patch", &patch),
            ev_completed("response-1"),
        ]),
    )
    .await;
    let follow_up = mount_follow_up(&server).await;

    start_patch_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ApplyPatchApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    assert!(
        matches!(event, EventMsg::TurnComplete(_)),
        "prepared Refuse must stop before native patch approval"
    );
    assert!(!effect_path.exists());
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::ApplyPatchPreparedReviewStopped {
            outcome: ApplyPatchPreparedReviewOutcome::Refused,
        }]
    );

    // Same call, two independent review occurrences: generic Continue did not
    // pre-authorize the prepared stage.
    let received = lock(&daemon.daemon.received()).clone();
    assert_eq!(received.len(), 2);
    assert_eq!(
        received[0].occurrence.stage,
        ReviewStage::GenericToolProposal
    );
    assert_eq!(
        received[1].occurrence.stage,
        ReviewStage::PreparedApplyPatch
    );
    assert_eq!(
        received[0].occurrence.call_id, received[1].occurrence.call_id,
        "both stages review the same tool call"
    );
    assert_eq!(received[0].occurrence.call_id, "stopped-patch");
    assert_ne!(
        received[0].request_id, received[1].request_id,
        "each review occurrence gets its own transport correlation id"
    );
    let ReviewAction::PreparedApplyPatch(action) = &received[1].action else {
        panic!("prepared stage must carry the prepared patch");
    };
    assert_eq!(action.changes.len(), 1);
    assert!(
        matches!(&action.changes[0], codex_external_reviewer::PreparedPatchChangeV1::Add { content, .. } if content == "blocked\n"),
        "external reviewer must see the exact prepared add content"
    );
    let output = serde_json::to_string(
        &follow_up
            .single_request()
            .custom_tool_call_output("stopped-patch"),
    )?;
    assert!(
        output.contains("prepared apply_patch action was refused"),
        "{output}"
    );
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_patch_continue_preserves_approval_then_add_lands() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let daemon = start_daemon(Vec::new(), DaemonBehavior::Continue).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let extensions = build_extensions(daemon.socket_path.clone(), REVIEW_TIMEOUT, recorder.clone());
    let test = test_codex()
        .with_extensions(extensions)
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.home.path().join("external-prepared-continued.txt");
    let patch = add_patch(&effect_path.display().to_string(), "approved");
    responses::mount_sse_once(
        &server,
        sse(vec![
            responses::ev_apply_patch_custom_tool_call("continued-patch", &patch),
            ev_completed("response-1"),
        ]),
    )
    .await;
    mount_follow_up(&server).await;

    start_patch_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ApplyPatchApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    let EventMsg::ApplyPatchApprovalRequest(approval) = event else {
        panic!("external prepared Continue must not bypass native patch approval");
    };
    assert!(!effect_path.exists());
    wait_for_daemon_requests(&daemon.daemon, 2).await;

    test.codex
        .submit(Op::PatchApproval {
            id: approval.call_id,
            decision: ReviewDecision::Approved,
        })
        .await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    assert_eq!(fs::read_to_string(&effect_path)?, "approved\n");
    let received = lock(&daemon.daemon.received()).clone();
    assert_eq!(
        received
            .iter()
            .map(|request| request.occurrence.stage)
            .collect::<Vec<_>>(),
        vec![
            ReviewStage::GenericToolProposal,
            ReviewStage::PreparedApplyPatch
        ]
    );
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::Completed { success: true }]
    );
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_patch_indeterminate_and_reviewer_failure_block() -> Result<()> {
    skip_if_no_network!(Ok(()));

    for (behavior, outcome, feedback_fragment) in [
        (
            DaemonBehavior::Indeterminate {
                reason: "prepared state evidence is unresolved".to_string(),
            },
            ApplyPatchPreparedReviewOutcome::Indeterminate,
            "indeterminate",
        ),
        (
            DaemonBehavior::Malformed,
            ApplyPatchPreparedReviewOutcome::ReviewerFailed,
            "reviewer failed",
        ),
    ] {
        let server = responses::start_mock_server().await;
        let daemon = start_daemon(
            vec![DaemonRule {
                stage: Some(ReviewStage::PreparedApplyPatch),
                tool_name_contains: None,
                behavior,
            }],
            DaemonBehavior::Continue,
        )
        .await?;
        let recorder = Arc::new(FinishRecorder::default());
        let extensions =
            build_extensions(daemon.socket_path.clone(), REVIEW_TIMEOUT, recorder.clone());
        let test = test_codex()
            .with_extensions(extensions)
            .with_config(disable_hosted_tools)
            .build_with_auto_env(&server)
            .await?;
        let effect_path = test.home.path().join("external-prepared-terminal.txt");
        let patch = add_patch(&effect_path.display().to_string(), "blocked");
        responses::mount_sse_once(
            &server,
            sse(vec![
                responses::ev_apply_patch_custom_tool_call("terminal-patch", &patch),
                ev_completed("response-1"),
            ]),
        )
        .await;
        let follow_up = mount_follow_up(&server).await;

        start_patch_turn(&test).await?;
        let event = wait_for_event(&test.codex, |event| {
            matches!(
                event,
                EventMsg::ApplyPatchApprovalRequest(_) | EventMsg::TurnComplete(_)
            )
        })
        .await;
        assert!(matches!(event, EventMsg::TurnComplete(_)));
        assert!(!effect_path.exists());
        assert_eq!(
            lock(&recorder.finishes).as_slice(),
            [ToolCallOutcome::ApplyPatchPreparedReviewStopped { outcome }]
        );
        let output = serde_json::to_string(
            &follow_up
                .single_request()
                .custom_tool_call_output("terminal-patch"),
        )?;
        assert!(output.contains(feedback_fragment), "{output}");
        assert!(
            !output.contains("refused") || outcome == ApplyPatchPreparedReviewOutcome::Refused,
            "infrastructure failure must not be reported as refusal: {output}"
        );
        daemon.handle.abort();
    }
    Ok(())
}

// --- MCP prepared review over external transport ---

fn set_calendar_approval_mode(config: &mut Config, approval_mode: AppToolApproval) {
    let approval_mode = match approval_mode {
        AppToolApproval::Auto => "auto",
        AppToolApproval::Prompt => "prompt",
        AppToolApproval::Writes => "writes",
        AppToolApproval::Approve => "approve",
    };
    let user_config_path = config.codex_home.join("config.toml").abs();
    let user_config = toml::from_str(&format!(
        r#"
[apps.calendar]
default_tools_approval_mode = "{approval_mode}"
"#
    ))
    .expect("apps config should parse");
    config.config_layer_stack = config
        .config_layer_stack
        .with_user_config(&user_config_path, user_config)
        .expect("apps user config should be valid");
}

async fn submit_mcp_turn(test: &TestCodex, approval_policy: AskForApproval) -> Result<()> {
    let session_model = test.session_configured.model.clone();
    let (sandbox_policy, permission_profile) =
        turn_permission_fields(PermissionProfile::Disabled, test.cwd.path());
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "call the calendar tool".to_string(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                environments: Some(local_selections(test.config.cwd.clone())),
                approval_policy: Some(approval_policy),
                sandbox_policy: Some(sandbox_policy),
                permission_profile,
                collaboration_mode: Some(CollaborationMode {
                    mode: ModeKind::Default,
                    settings: Settings {
                        model: session_model,
                        reasoning_effort: None,
                        developer_instructions: None,
                    },
                }),
                ..Default::default()
            }),
        )
        .await?;
    Ok(())
}

async fn mount_calendar_call(server: &MockServer, call_id: &str, arguments: &Value) {
    mount_sse_sequence(
        server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call_with_namespace(
                    call_id,
                    SEARCH_CALENDAR_NAMESPACE,
                    SEARCH_CALENDAR_CREATE_TOOL,
                    &serde_json::to_string(arguments).expect("arguments should serialize"),
                ),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_assistant_message("msg-1", "done"),
                ev_completed("resp-2"),
            ]),
        ],
    )
    .await;
}

async fn wait_for_mcp_approval_request(
    test: &TestCodex,
    call_id: &str,
) -> codex_protocol::approvals::ElicitationRequestEvent {
    let EventMsg::ElicitationRequest(request) = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::ElicitationRequest(_))
    })
    .await
    else {
        unreachable!("event guard guarantees ElicitationRequest");
    };
    assert_eq!(
        request.id,
        codex_protocol::mcp::RequestId::String(format!("{MCP_APPROVAL_QUESTION_PREFIX}_{call_id}")),
        "approval request should target this MCP tool call"
    );
    request
}

async fn wait_turn_complete(test: &TestCodex) {
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_continue_preserves_approval_and_transports_reviewed_action() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "external-mcp-approval";
    let arguments = json!({
        "title": "Lunch",
        "starts_at": "2026-03-10T12:00:00Z",
    });
    mount_calendar_call(&server, call_id, &arguments).await;
    let daemon = start_daemon(Vec::new(), DaemonBehavior::Continue).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let extensions = build_extensions(daemon.socket_path.clone(), REVIEW_TIMEOUT, recorder.clone());
    let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_extensions(extensions)
        .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Prompt))
        .build(&server)
        .await?;

    submit_mcp_turn(&test, AskForApproval::OnRequest).await?;

    let approval = wait_for_mcp_approval_request(&test, call_id).await;
    assert!(
        recorded_apps_tool_calls(&server).await.is_empty(),
        "no MCP transport may occur before native approval"
    );
    let received = lock(&daemon.daemon.received()).clone();
    assert_eq!(
        received
            .iter()
            .map(|request| request.occurrence.stage)
            .collect::<Vec<_>>(),
        vec![
            ReviewStage::GenericToolProposal,
            ReviewStage::PreparedMcpCall
        ]
    );
    let ReviewAction::PreparedMcpCall(action) = &received[1].action else {
        panic!("prepared stage must carry the prepared MCP call");
    };
    assert_eq!(action.server, "codex_apps");
    assert_eq!(action.tool, "calendar_create_event");
    assert_eq!(
        action.arguments.as_ref(),
        Some(&arguments),
        "external reviewer must see the effective prepared arguments"
    );

    test.codex
        .submit(Op::ResolveElicitation {
            server_name: approval.server_name,
            request_id: approval.id,
            decision: codex_protocol::protocol::ElicitationAction::Accept,
            content: None,
            meta: None,
        })
        .await?;
    wait_turn_complete(&test).await;

    let transported = recorded_apps_tool_call_by_call_id(&server, call_id).await;
    assert_eq!(
        transported.pointer("/params/arguments"),
        Some(&arguments),
        "the transported action must equal the externally reviewed action"
    );
    assert!(
        lock(&recorder.finishes)
            .iter()
            .any(|outcome| matches!(outcome, ToolCallOutcome::Completed { success: true })),
        "approved call should complete successfully"
    );
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_prepared_terminal_outcomes_block_before_approval_and_transport() -> Result<()> {
    skip_if_no_network!(Ok(()));

    for (behavior, outcome) in [
        (
            DaemonBehavior::Indeterminate {
                reason: "calendar evidence is unresolved".to_string(),
            },
            McpPreparedReviewOutcome::Indeterminate,
        ),
        (
            DaemonBehavior::Disconnect,
            McpPreparedReviewOutcome::ReviewerFailed,
        ),
    ] {
        let server = responses::start_mock_server().await;
        let apps_server = AppsTestServer::mount(&server).await?;
        let call_id = "external-mcp-stopped";
        mount_calendar_call(
            &server,
            call_id,
            &json!({"title": "Lunch", "starts_at": "t"}),
        )
        .await;
        let daemon = start_daemon(
            vec![DaemonRule {
                stage: Some(ReviewStage::PreparedMcpCall),
                tool_name_contains: None,
                behavior,
            }],
            DaemonBehavior::Continue,
        )
        .await?;
        let recorder = Arc::new(FinishRecorder::default());
        let extensions =
            build_extensions(daemon.socket_path.clone(), REVIEW_TIMEOUT, recorder.clone());
        let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
            .with_extensions(extensions)
            .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Prompt))
            .build(&server)
            .await?;

        submit_mcp_turn(&test, AskForApproval::OnRequest).await?;
        wait_turn_complete(&test).await;

        assert!(
            recorded_apps_tool_calls(&server).await.is_empty(),
            "a terminal prepared decision must stop before MCP transport"
        );
        let finishes = lock(&recorder.finishes);
        assert!(
            finishes.iter().any(|finish| matches!(
                finish,
                ToolCallOutcome::McpPreparedReviewStopped { outcome: o } if *o == outcome
            )),
            "expected McpPreparedReviewStopped({outcome:?}), got {finishes:?}"
        );
        assert!(
            finishes
                .iter()
                .all(|finish| !matches!(finish, ToolCallOutcome::Completed { .. })),
            "stopped call must not complete"
        );
        daemon.handle.abort();
    }
    Ok(())
}

/// Observational only: records local IPC round-trip latency for representative
/// review requests. Not a benchmark; guards against pathological regressions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_review_round_trip_latency_is_bounded() -> Result<()> {
    let daemon = start_daemon(Vec::new(), DaemonBehavior::Continue).await?;
    let client = ExternalReviewerClient::new(ExternalReviewerConfig {
        socket_path: daemon.socket_path.clone(),
        timeout: REVIEW_TIMEOUT,
        evidence: None,
        evidence_error: None,
    });
    let occurrence = |stage| codex_external_reviewer::ReviewOccurrence {
        session_id: "session".to_string(),
        thread_id: "thread".to_string(),
        turn_id: "turn".to_string(),
        call_id: "call".to_string(),
        stage,
    };
    let action =
        ReviewAction::GenericToolProposal(codex_external_reviewer::GenericToolProposalV1 {
            tool_name: "exec_command".to_string(),
            source: codex_external_reviewer::ToolCallSourceV1::Direct,
            payload: ToolPayloadV1::Function {
                arguments: json!({"cmd": "true"}).to_string(),
            },
            permission_profile: json!(null),
            environments: Vec::new(),
        });

    let iterations = 50;
    let started = Instant::now();
    for _ in 0..iterations {
        client
            .review(occurrence(ReviewStage::GenericToolProposal), action.clone())
            .await?;
    }
    let mean = started.elapsed() / iterations;
    eprintln!("external review round trip mean over {iterations} iterations: {mean:?}");
    assert!(
        mean < Duration::from_millis(250),
        "local IPC review round trip should be far below human turn latency: {mean:?}"
    );
    daemon.handle.abort();
    Ok(())
}
