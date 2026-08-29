#![cfg(not(target_os = "windows"))]

//! End-to-end qualification of the declarative admissibility reviewer: the
//! external daemon derives Continue/Refuse/Indeterminate by evaluating
//! versioned profiles against the exact occurrence plus explicitly supplied
//! evidence, through the real Unix-socket transport.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::Result;
use codex_config::types::AppToolApproval;
use codex_core::TurnInputRequest;
use codex_core::config::Config;
use codex_extension_api::ApplyPatchPreparedReviewOutcome;
use codex_extension_api::ExtensionFuture;
use codex_extension_api::ExtensionRegistry;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::McpPreparedReviewOutcome;
use codex_extension_api::ToolCallOutcome;
use codex_extension_api::ToolDispatchReviewOutcome;
use codex_extension_api::ToolFinishInput;
use codex_extension_api::ToolLifecycleContributor;
use codex_extension_api::ToolLifecycleFuture;
use codex_external_reviewer::AuthorizationAttemptV1;
use codex_external_reviewer::AuthorizedOccurrenceV1;
use codex_external_reviewer::EvalDecisionV1;
use codex_external_reviewer::EvidenceSetV1;
use codex_external_reviewer::ExactAuthorizationContributor;
use codex_external_reviewer::ExactAuthorizationContributorHandle;
use codex_external_reviewer::ExactAuthorizationDecisionV1;
use codex_external_reviewer::ExactAuthorizationFailureKindV1;
use codex_external_reviewer::ExactAuthorizationFailureV1;
use codex_external_reviewer::ExactAuthorizationInputV1;
use codex_external_reviewer::ExternalReviewer;
use codex_external_reviewer::ExternalReviewerConfig;
use codex_external_reviewer::NQ_RECEIPTS_SCHEMA_V1;
use codex_external_reviewer::NqReceiptsFileV1;
use codex_external_reviewer::ProfileReviewer;
use codex_external_reviewer::ProfileStore;
use codex_external_reviewer::ProfilesFileV1;
use codex_external_reviewer::ReviewStage;
use codex_external_reviewer::serve_profiles_for_test;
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
const MCP_APPROVAL_QUESTION_PREFIX: &str = "mcp_tool_call_approval";

#[derive(Default)]
struct FinishRecorder {
    finishes: Mutex<Vec<ToolCallOutcome>>,
}

#[derive(Clone, Copy)]
enum ExactAuthorizationFixtureOutcome {
    Refused,
    Indeterminate,
    OutcomeUnknown,
    Authorized,
}

struct RecordingExactAuthorizer {
    outcome: ExactAuthorizationFixtureOutcome,
    attempts: Mutex<Vec<AuthorizationAttemptV1>>,
}

impl RecordingExactAuthorizer {
    fn new(outcome: ExactAuthorizationFixtureOutcome) -> Self {
        Self {
            outcome,
            attempts: Mutex::new(Vec::new()),
        }
    }
}

impl ExactAuthorizationContributor for RecordingExactAuthorizer {
    fn authorize<'a>(
        &'a self,
        input: ExactAuthorizationInputV1<'a>,
    ) -> ExtensionFuture<'a, Result<ExactAuthorizationDecisionV1, ExactAuthorizationFailureV1>>
    {
        Box::pin(async move {
            lock(&self.attempts).push(input.attempt);
            match self.outcome {
                ExactAuthorizationFixtureOutcome::Refused => {
                    Ok(ExactAuthorizationDecisionV1::Refused {
                        code: "absent_standing".to_string(),
                        reason: "no standing mandate".to_string(),
                    })
                }
                ExactAuthorizationFixtureOutcome::Indeterminate => {
                    Ok(ExactAuthorizationDecisionV1::Indeterminate {
                        kinds: vec!["external_boundary_unavailable".to_string()],
                        reason: "standing could not be established".to_string(),
                    })
                }
                ExactAuthorizationFixtureOutcome::OutcomeUnknown => {
                    Err(ExactAuthorizationFailureV1 {
                        kind: ExactAuthorizationFailureKindV1::OutcomeUnknown,
                        message: "request custody exists but the result is unknown".to_string(),
                    })
                }
                ExactAuthorizationFixtureOutcome::Authorized => Ok(
                    ExactAuthorizationDecisionV1::Authorized(AuthorizedOccurrenceV1 {
                        campaign_id: "iron-chorus-test".to_string(),
                        ag_occurrence_id: "occurrence-test-1".to_string(),
                        authorization_ref: "authorization-test-1".to_string(),
                        spend_ref: "spend-test-1".to_string(),
                        issuance_ref: "issuance-test-1".to_string(),
                        standing_resolution_ref: "standing-test-1".to_string(),
                        mandate_ref: "mandate-test-1".to_string(),
                        standing_expires_at_unix_ms: 2_000,
                        evaluated_at_unix_ms: 1_000,
                    }),
                ),
            }
        })
    }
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

struct ProfileDaemonFixture {
    _dir: TempDir,
    reviewer: Arc<ProfileReviewer>,
    socket_path: PathBuf,
    handle: JoinHandle<()>,
}

/// Starts a profile-mode daemon from a JSON profile bundle. The bundle is
/// parsed and validated exactly as the shipped binary would parse it.
async fn start_profile_daemon(profiles_json: Value) -> Result<ProfileDaemonFixture> {
    let file = ProfilesFileV1::from_json(&serde_json::to_string(&profiles_json)?)
        .expect("test profile bundle must be valid");
    let dir = tempfile::tempdir()?;
    let (reviewer, socket_path, handle) =
        serve_profiles_for_test(dir.path(), ProfileStore::new(file)).await?;
    Ok(ProfileDaemonFixture {
        _dir: dir,
        reviewer,
        socket_path,
        handle,
    })
}

fn build_extensions(
    socket_path: PathBuf,
    evidence: Option<EvidenceSetV1>,
    recorder: Arc<FinishRecorder>,
) -> Arc<ExtensionRegistry<Config>> {
    build_extensions_full(socket_path, evidence, None, recorder)
}

fn build_extensions_full(
    socket_path: PathBuf,
    evidence: Option<EvidenceSetV1>,
    evidence_error: Option<String>,
    recorder: Arc<FinishRecorder>,
) -> Arc<ExtensionRegistry<Config>> {
    let external = Arc::new(ExternalReviewer::<Config>::fixed(ExternalReviewerConfig {
        socket_path,
        timeout: REVIEW_TIMEOUT,
        evidence: evidence.map(Arc::new),
        evidence_error,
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

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs() as i64
}

fn window_evidence(value: bool, observed_at: i64) -> EvidenceSetV1 {
    EvidenceSetV1::from_json(
        &json!({
            "schema": "codex.review.evidence.v1",
            "evidence_set_id": "test-window-evidence",
            "items": [{
                "fact_id": "workspace.review_window_open",
                "value": value,
                "source_id": "test-fixture",
                "observed_at": observed_at
            }]
        })
        .to_string(),
    )
    .expect("evidence fixture must be valid")
}

fn account_evidence(value: bool, observed_at: i64) -> EvidenceSetV1 {
    EvidenceSetV1::from_json(
        &json!({
            "schema": "codex.review.evidence.v1",
            "evidence_set_id": "test-account-evidence",
            "items": [{
                "fact_id": "connector.account_verified",
                "subject": {"subject_type": "connector_account", "subject_id": "calendar:e2e@example.com"},
                "value": value,
                "source_id": "test-fixture",
                "observed_at": observed_at
            }]
        })
        .to_string(),
    )
    .expect("evidence fixture must be valid")
}

async fn start_command_turn(test: &TestCodex) -> Result<()> {
    let (sandbox_policy, permission_profile) =
        turn_permission_fields(PermissionProfile::read_only(), test.config.cwd.as_path());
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

async fn run_exact_authorization_stop_case(
    outcome: ExactAuthorizationFixtureOutcome,
    call_id: &str,
    expected_feedback: &str,
) -> Result<()> {
    let server = responses::start_mock_server().await;
    let daemon = start_profile_daemon(generic_exec_profile(json!(null))).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            None,
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let authorizer = Arc::new(RecordingExactAuthorizer::new(outcome));
    let contributor: Arc<dyn ExactAuthorizationContributor> = authorizer.clone();
    test.codex
        .thread_extension_data()
        .insert(ExactAuthorizationContributorHandle::from_arc(contributor));
    let effect_path = test.workspace_path(call_id);
    mount_exec(
        &server,
        call_id,
        &format!("touch {}", effect_path.display()),
    )
    .await;
    let follow_up = mount_follow_up(&server).await;

    start_command_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    let EventMsg::ExecApprovalRequest(approval) = event else {
        panic!("admissibility Continue must reach native approval before exact authorization");
    };
    assert!(!effect_path.exists());
    assert!(lock(&authorizer.attempts).is_empty());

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

    assert!(!effect_path.exists());
    assert_eq!(
        lock(&authorizer.attempts).as_slice(),
        [AuthorizationAttemptV1::Initial]
    );
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::Failed {
            handler_executed: false,
        }]
    );
    let feedback =
        serde_json::to_string(&follow_up.single_request().function_call_output(call_id))?;
    assert!(feedback.contains(expected_feedback), "{feedback}");
    assert_eq!(lock(&daemon.reviewer.evaluations()).len(), 1);
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exact_authorization_outcomes_stop_before_exec_handler_effect() -> Result<()> {
    skip_if_no_network!(Ok(()));

    for (outcome, call_id, expected_feedback) in [
        (
            ExactAuthorizationFixtureOutcome::Refused,
            "exact-auth-refused",
            "AG refused exact authorization (absent_standing)",
        ),
        (
            ExactAuthorizationFixtureOutcome::Indeterminate,
            "exact-auth-indeterminate",
            "AG authorization was indeterminate",
        ),
        (
            ExactAuthorizationFixtureOutcome::OutcomeUnknown,
            "exact-auth-outcome-unknown",
            "AG authorization result is unknown",
        ),
        (
            ExactAuthorizationFixtureOutcome::Authorized,
            "exact-auth-docket-unavailable",
            "canonical Docket custody provenance is unavailable",
        ),
    ] {
        run_exact_authorization_stop_case(outcome, call_id, expected_feedback).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_denial_precedes_exact_authorization_and_has_zero_effect() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let daemon = start_profile_daemon(generic_exec_profile(json!(null))).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            None,
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let authorizer = Arc::new(RecordingExactAuthorizer::new(
        ExactAuthorizationFixtureOutcome::Authorized,
    ));
    let contributor: Arc<dyn ExactAuthorizationContributor> = authorizer.clone();
    test.codex
        .thread_extension_data()
        .insert(ExactAuthorizationContributorHandle::from_arc(contributor));
    let effect_path = test.workspace_path("native-denial-no-effect");
    mount_exec(
        &server,
        "native-denial-no-authorization",
        &format!("touch {}", effect_path.display()),
    )
    .await;
    mount_follow_up(&server).await;

    start_command_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    let EventMsg::ExecApprovalRequest(approval) = event else {
        panic!("expected native approval request");
    };
    test.codex
        .submit(Op::ExecApproval {
            id: approval.effective_approval_id(),
            turn_id: None,
            decision: ReviewDecision::Denied {
                rejection: "denied by qualification fixture".to_string(),
            },
        })
        .await?;
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    assert!(!effect_path.exists());
    assert!(lock(&authorizer.attempts).is_empty());
    daemon.handle.abort();
    Ok(())
}

// --- Generic stage through declarative profiles ---

fn generic_exec_profile(extra_requirements: Value) -> Value {
    let mut requirements = vec![
        json!({
            "requirement_id": "R1-tool",
            "description": "only exec_command is admissible",
            "predicate": {"type": "tool_name_equals", "value": "exec_command"}
        }),
        json!({
            "requirement_id": "R2-source",
            "description": "code mode proposals are not admissible here",
            "predicate": {"type": "tool_source_is", "source": "direct"}
        }),
    ];
    if let Some(extra) = extra_requirements.as_array() {
        requirements.extend(extra.iter().cloned());
    }
    json!({
        "schema": "codex.review.profiles.v1",
        "profiles": [{
            "profile_id": "generic-exec-basic",
            "revision": "1",
            "stage": "generic_tool_proposal",
            "requirements": requirements
        }]
    })
}

async fn mount_exec(server: &MockServer, call_id: &str, command: &str) {
    responses::mount_sse_once(
        server,
        sse(vec![
            responses::ev_function_call(
                call_id,
                "exec_command",
                &json!({
                    "cmd": command,
                    "sandbox_permissions": "require_escalated",
                    "justification": "admissibility qualification",
                })
                .to_string(),
            ),
            ev_completed("response-1"),
        ]),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_profile_continue_preserves_native_approval() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let daemon = start_profile_daemon(generic_exec_profile(json!(null))).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            None,
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("profile-continued");
    mount_exec(
        &server,
        "profile-exec",
        &format!("touch {}", effect_path.display()),
    )
    .await;
    mount_follow_up(&server).await;

    start_command_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    let EventMsg::ExecApprovalRequest(approval) = event else {
        panic!("profile Continue must not bypass native approval");
    };
    assert!(!effect_path.exists());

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
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(evaluations.len(), 1);
    assert_eq!(
        evaluations[0].occurrence.stage,
        ReviewStage::GenericToolProposal
    );
    assert_eq!(evaluations[0].result.profile_id, "generic-exec-basic");
    assert_eq!(evaluations[0].result.profile_revision, "1");
    assert_eq!(evaluations[0].result.decision, EvalDecisionV1::Continue);
    assert_eq!(
        evaluations[0].result.satisfied,
        vec!["R1-tool", "R2-source"]
    );
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::Completed { success: true }]
    );
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_profile_refuse_blocks_before_approval_and_effect() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    // The profile only admits update_plan; exec_command is disproven.
    let mut profile = generic_exec_profile(json!(null));
    profile["profiles"][0]["requirements"][0]["predicate"] =
        json!({"type": "tool_name_equals", "value": "update_plan"});
    let daemon = start_profile_daemon(profile).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            None,
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("profile-refused");
    mount_exec(
        &server,
        "refused-exec",
        &format!("touch {}", effect_path.display()),
    )
    .await;
    let follow_up = mount_follow_up(&server).await;

    start_command_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    assert!(matches!(event, EventMsg::TurnComplete(_)));
    assert!(!effect_path.exists());
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::DispatchReviewStopped {
            outcome: ToolDispatchReviewOutcome::Refused,
        }]
    );
    let feedback = serde_json::to_string(
        &follow_up
            .single_request()
            .function_call_output("refused-exec"),
    )?;
    assert!(feedback.contains("R1-tool"), "{feedback}");
    assert!(feedback.contains("refused"), "{feedback}");
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(evaluations[0].result.decision, EvalDecisionV1::Refuse);
    assert_eq!(evaluations[0].result.failed, vec!["R1-tool"]);
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_profile_missing_evidence_is_indeterminate_not_refused() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let profile = generic_exec_profile(json!([{
        "requirement_id": "R3-window",
        "description": "review window must be open",
        "predicate": {
            "type": "evidence_equals",
            "fact_id": "workspace.review_window_open",
            "expected": true,
            "max_age_seconds": 300
        }
    }]));
    let daemon = start_profile_daemon(profile).await?;
    let recorder = Arc::new(FinishRecorder::default());
    // No evidence attached to the request at all.
    let test = test_codex()
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            None,
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("profile-indeterminate");
    mount_exec(
        &server,
        "unknown-exec",
        &format!("touch {}", effect_path.display()),
    )
    .await;
    let follow_up = mount_follow_up(&server).await;

    start_command_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    assert!(matches!(event, EventMsg::TurnComplete(_)));
    assert!(!effect_path.exists());
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::DispatchReviewStopped {
            outcome: ToolDispatchReviewOutcome::Indeterminate,
        }]
    );
    let feedback = serde_json::to_string(
        &follow_up
            .single_request()
            .function_call_output("unknown-exec"),
    )?;
    assert!(feedback.contains("indeterminate"), "{feedback}");
    assert!(feedback.contains("R3-window"), "{feedback}");
    assert!(!feedback.contains("refused"), "{feedback}");
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(
        evaluations[0].result.decision,
        EvalDecisionV1::Indeterminate
    );
    assert!(
        evaluations[0]
            .result
            .unresolved
            .iter()
            .any(|entry| entry.contains("missing")),
        "{:?}",
        evaluations[0].result.unresolved
    );
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_applicable_profile_is_indeterminate() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    // Only a prepared-stage profile is loaded; the generic occurrence has no
    // applicable profile.
    let patch_profile = json!({
        "schema": "codex.review.profiles.v1",
        "profiles": [{
            "profile_id": "patch-only",
            "revision": "1",
            "stage": "prepared_apply_patch",
            "requirements": [{
                "requirement_id": "R1",
                "description": "no delete",
                "predicate": {"type": "patch_no_delete"}
            }]
        }]
    });
    let daemon = start_profile_daemon(patch_profile).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            None,
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("profile-unselected");
    mount_exec(
        &server,
        "unselected-exec",
        &format!("touch {}", effect_path.display()),
    )
    .await;
    mount_follow_up(&server).await;

    start_command_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    assert!(matches!(event, EventMsg::TurnComplete(_)));
    assert!(!effect_path.exists());
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::DispatchReviewStopped {
            outcome: ToolDispatchReviewOutcome::Indeterminate,
        }]
    );
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(
        evaluations[0].result.decision,
        EvalDecisionV1::Indeterminate
    );
    assert!(
        evaluations[0]
            .result
            .unresolved
            .iter()
            .any(|entry| entry.contains("no applicable profile")),
        "{:?}",
        evaluations[0].result.unresolved
    );
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_profiles_fail_daemon_startup_and_review_fails_closed() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let dir = tempfile::tempdir()?;
    let profiles_path = dir.path().join("profiles.json");
    fs::write(&profiles_path, "{not valid json")?;
    let socket_path = dir.path().join("reviewer.sock");

    // The same load-and-validate path the shipped daemon binary runs before
    // binding its socket rejects the malformed bundle; the binary-level exit
    // behavior is covered by the external-reviewer crate's daemon_binary
    // integration test (which has CARGO_BIN_EXE access to the binary, unlike
    // this cross-crate suite).
    assert!(ProfilesFileV1::from_json("{not valid json").is_err());
    assert!(!socket_path.exists());

    // With the configured daemon dead on arrival, review occurrences fail
    // closed as ReviewerFailed: infrastructure failure, not Indeterminate.
    let server = responses::start_mock_server().await;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_extensions(build_extensions(socket_path, None, recorder.clone()))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("profile-daemon-dead");
    mount_exec(
        &server,
        "dead-daemon-exec",
        &format!("touch {}", effect_path.display()),
    )
    .await;
    mount_follow_up(&server).await;

    start_command_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    assert!(matches!(event, EventMsg::TurnComplete(_)));
    assert!(!effect_path.exists());
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::DispatchReviewStopped {
            outcome: ToolDispatchReviewOutcome::ReviewerFailed,
        }]
    );
    Ok(())
}

// --- Prepared apply_patch stage through declarative profiles ---

/// The patch-repo-safe profile family from the campaign brief: declared
/// targets must stay within `root`, no Delete, no Move, bounded change count,
/// and an optional fresh evidence requirement.
fn patch_repo_safe_profile(root: &std::path::Path, with_window_evidence: bool) -> Value {
    let mut requirements = vec![
        json!({
            "requirement_id": "R1-paths-within-repo",
            "description": "every declared target path must stay within the repository",
            "predicate": {"type": "patch_all_paths_within", "root": root.display().to_string()}
        }),
        json!({
            "requirement_id": "R2-no-delete",
            "description": "delete operations are prohibited",
            "predicate": {"type": "patch_no_delete"}
        }),
        json!({
            "requirement_id": "R3-no-move",
            "description": "move operations are prohibited",
            "predicate": {"type": "patch_no_move"}
        }),
        json!({
            "requirement_id": "R4-change-count",
            "description": "at most ten changes per patch",
            "predicate": {"type": "patch_max_changes", "max": 10}
        }),
    ];
    if with_window_evidence {
        requirements.push(json!({
            "requirement_id": "R5-review-window",
            "description": "workspace review window must be verifiably open",
            "predicate": {
                "type": "evidence_equals",
                "fact_id": "workspace.review_window_open",
                "expected": true,
                "max_age_seconds": 300
            }
        }));
    }
    json!({
        "schema": "codex.review.profiles.v1",
        "profiles": [
            {
                "profile_id": "generic-patch-proposal",
                "revision": "1",
                "stage": "generic_tool_proposal",
                "requirements": [{
                    "requirement_id": "G1-tool",
                    "description": "apply_patch proposals are admissible in principle",
                    "predicate": {"type": "tool_name_equals", "value": "apply_patch"}
                }]
            },
            {
                "profile_id": "patch-repo-safe",
                "revision": "3",
                "stage": "prepared_apply_patch",
                "requirements": requirements
            }
        ]
    })
}

fn add_patch(path: &std::path::Path, content: &str) -> String {
    format!(
        "*** Begin Patch\n*** Add File: {}\n+{content}\n*** End Patch\n",
        path.display()
    )
}

fn delete_patch(path: &std::path::Path) -> String {
    format!(
        "*** Begin Patch\n*** Delete File: {}\n*** End Patch\n",
        path.display()
    )
}

async fn mount_patch(server: &MockServer, call_id: &str, patch: &str) {
    responses::mount_sse_once(
        server,
        sse(vec![
            responses::ev_apply_patch_custom_tool_call(call_id, patch),
            ev_completed("response-1"),
        ]),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_patch_profile_continue_preserves_approval_and_strong_add_lands() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let home = Arc::new(tempfile::tempdir()?);
    let daemon = start_profile_daemon(patch_repo_safe_profile(home.path(), false)).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_home(home.clone())
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            None,
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = home.path().join("profile-strong-add.txt");
    mount_patch(
        &server,
        "profile-patch-continue",
        &add_patch(&effect_path, "approved"),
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
        panic!(
            "prepared profile Continue must not bypass native patch approval; evaluations: {:#?}",
            lock(&daemon.reviewer.evaluations())
        );
    };
    assert!(
        !effect_path.exists(),
        "filesystem must be unchanged while approval is pending"
    );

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
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(
        evaluations
            .iter()
            .map(|record| record.occurrence.stage)
            .collect::<Vec<_>>(),
        vec![
            ReviewStage::GenericToolProposal,
            ReviewStage::PreparedApplyPatch
        ]
    );
    assert_eq!(evaluations[1].result.profile_id, "patch-repo-safe");
    assert_eq!(evaluations[1].result.profile_revision, "3");
    assert_eq!(evaluations[1].result.decision, EvalDecisionV1::Continue);
    assert_eq!(
        evaluations[1].result.satisfied,
        vec![
            "R1-paths-within-repo",
            "R2-no-delete",
            "R3-no-move",
            "R4-change-count"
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
async fn generic_continue_then_prepared_refuse_for_same_call() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let home = Arc::new(tempfile::tempdir()?);
    let daemon = start_profile_daemon(patch_repo_safe_profile(home.path(), false)).await?;
    let recorder = Arc::new(FinishRecorder::default());
    // The turn cwd is the profile root: delete verification must be able to
    // read the target before the prepared review stage runs.
    let cwd = home.path().to_path_buf();
    let test = test_codex()
        .with_home(home.clone())
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            None,
            recorder.clone(),
        ))
        .with_config(move |config| {
            disable_hosted_tools(config);
            config.cwd = cwd.abs();
        })
        .build_with_auto_env(&server)
        .await?;
    let target_path = home.path().join("important.txt");
    fs::write(&target_path, "important\n")?;
    mount_patch(&server, "profile-patch-refuse", &delete_patch(&target_path)).await;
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
        "prepared profile Refuse must stop before native patch approval"
    );
    assert_eq!(
        fs::read_to_string(&target_path)?,
        "important\n",
        "refused delete must leave the target untouched"
    );
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::ApplyPatchPreparedReviewStopped {
            outcome: ApplyPatchPreparedReviewOutcome::Refused,
        }],
        "evaluations: {:#?}",
        lock(&daemon.reviewer.evaluations())
    );

    // Same call, two independent review occurrences: the generic Continue did
    // not pre-authorize the stronger prepared stage.
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(evaluations.len(), 2);
    assert_eq!(
        evaluations[0].occurrence.stage,
        ReviewStage::GenericToolProposal
    );
    assert_eq!(
        evaluations[1].occurrence.stage,
        ReviewStage::PreparedApplyPatch
    );
    assert_eq!(
        evaluations[0].occurrence.call_id, evaluations[1].occurrence.call_id,
        "both stages review the same tool call"
    );
    assert_eq!(evaluations[0].occurrence.call_id, "profile-patch-refuse");
    assert_ne!(
        evaluations[0].request_id, evaluations[1].request_id,
        "each review occurrence gets its own transport correlation id"
    );
    assert_eq!(evaluations[0].result.decision, EvalDecisionV1::Continue);
    assert_eq!(evaluations[1].result.decision, EvalDecisionV1::Refuse);
    assert_eq!(evaluations[1].result.failed, vec!["R2-no-delete"]);
    let feedback = serde_json::to_string(
        &follow_up
            .single_request()
            .custom_tool_call_output("profile-patch-refuse"),
    )?;
    assert!(feedback.contains("refused"), "{feedback}");
    assert!(feedback.contains("R2-no-delete"), "{feedback}");
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_patch_path_outside_root_refuses() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let home = Arc::new(tempfile::tempdir()?);
    // The profile root is a subdirectory; the patch declares a target outside
    // it. The predicate is lexical: the reviewer never touches the filesystem.
    let allowed_root = home.path().join("allowed");
    let daemon = start_profile_daemon(patch_repo_safe_profile(&allowed_root, false)).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_home(home.clone())
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            None,
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = home.path().join("outside.txt");
    mount_patch(
        &server,
        "profile-patch-outside",
        &add_patch(&effect_path, "nope"),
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
    assert!(matches!(event, EventMsg::TurnComplete(_)));
    assert!(!effect_path.exists());
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::ApplyPatchPreparedReviewStopped {
            outcome: ApplyPatchPreparedReviewOutcome::Refused,
        }]
    );
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(evaluations[1].result.decision, EvalDecisionV1::Refuse);
    assert_eq!(evaluations[1].result.failed, vec!["R1-paths-within-repo"]);
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_patch_missing_or_stale_evidence_is_indeterminate() -> Result<()> {
    skip_if_no_network!(Ok(()));

    for evidence in [
        None,
        // Freshness is evaluated against the daemon's fixed per-request
        // evaluation time: a 600s-old observation exceeds the 300s bound.
        Some(window_evidence(true, now_secs() - 600)),
    ] {
        let server = responses::start_mock_server().await;
        let home = Arc::new(tempfile::tempdir()?);
        let daemon = start_profile_daemon(patch_repo_safe_profile(home.path(), true)).await?;
        let recorder = Arc::new(FinishRecorder::default());
        let test = test_codex()
            .with_home(home.clone())
            .with_extensions(build_extensions(
                daemon.socket_path.clone(),
                evidence,
                recorder.clone(),
            ))
            .with_config(disable_hosted_tools)
            .build_with_auto_env(&server)
            .await?;
        let effect_path = home.path().join("profile-evidence-blocked.txt");
        mount_patch(
            &server,
            "profile-patch-unknown",
            &add_patch(&effect_path, "blocked"),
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
            "unestablished evidence must stop before native approval"
        );
        assert!(!effect_path.exists());
        assert_eq!(
            lock(&recorder.finishes).as_slice(),
            [ToolCallOutcome::ApplyPatchPreparedReviewStopped {
                outcome: ApplyPatchPreparedReviewOutcome::Indeterminate,
            }]
        );
        let evaluations = lock(&daemon.reviewer.evaluations()).clone();
        assert_eq!(
            evaluations[1].result.decision,
            EvalDecisionV1::Indeterminate
        );
        assert!(
            evaluations[1]
                .result
                .unresolved
                .iter()
                .any(|entry| entry.starts_with("R5-review-window")),
            "{:?}",
            evaluations[1].result.unresolved
        );
        let feedback = serde_json::to_string(
            &follow_up
                .single_request()
                .custom_tool_call_output("profile-patch-unknown"),
        )?;
        assert!(feedback.contains("indeterminate"), "{feedback}");
        assert!(
            !feedback.contains("refused"),
            "missing or stale evidence is UNKNOWN, not FALSE: {feedback}"
        );
        daemon.handle.abort();
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_patch_fresh_true_evidence_continues() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let home = Arc::new(tempfile::tempdir()?);
    let daemon = start_profile_daemon(patch_repo_safe_profile(home.path(), true)).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_home(home.clone())
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            Some(window_evidence(true, now_secs())),
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = home.path().join("profile-evidence-continued.txt");
    mount_patch(
        &server,
        "profile-patch-evidence",
        &add_patch(&effect_path, "approved"),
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
        panic!("evidence-backed Continue must not bypass native patch approval");
    };
    assert!(!effect_path.exists());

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
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(evaluations[1].result.decision, EvalDecisionV1::Continue);
    assert_eq!(
        evaluations[1].evidence_set_id,
        Some("test-window-evidence".to_string())
    );
    assert!(
        evaluations[1]
            .result
            .satisfied
            .iter()
            .any(|entry| entry == "R5-review-window"),
        "{:?}",
        evaluations[1].result.satisfied
    );
    daemon.handle.abort();
    Ok(())
}

// --- Prepared MCP stage through declarative profiles ---

/// The mcp-account-safe profile family from the campaign brief: expected
/// server, tool allowlist, connector identity, one argument predicate, and an
/// optional fresh account-verification evidence requirement.
fn mcp_account_safe_profile(with_evidence_requirement: bool) -> Value {
    let mut requirements = vec![
        json!({
            "requirement_id": "M1-server",
            "description": "only the codex_apps server is admissible",
            "predicate": {"type": "mcp_server_equals", "value": "codex_apps"}
        }),
        json!({
            "requirement_id": "M2-tool",
            "description": "only event creation is admissible",
            "predicate": {"type": "mcp_tool_in", "values": ["calendar_create_event"]}
        }),
        json!({
            "requirement_id": "M3-connector",
            "description": "only the calendar connector is admissible",
            "predicate": {"type": "mcp_connector_id_equals", "value": "calendar"}
        }),
        json!({
            "requirement_id": "M4-title",
            "description": "only the expected event title is admissible",
            "predicate": {"type": "mcp_argument_equals", "pointer": "/title", "value": "Review"}
        }),
    ];
    if with_evidence_requirement {
        requirements.push(json!({
            "requirement_id": "M5-account-verified",
            "description": "the connector account must be verifiably verified",
            "predicate": {
                "type": "evidence_equals",
                "fact_id": "connector.account_verified",
                "subject": {
                    "subject_type": "connector_account",
                    "subject_id": "calendar:e2e@example.com"
                },
                "expected": true,
                "max_age_seconds": 300
            }
        }));
    }
    json!({
        "schema": "codex.review.profiles.v1",
        "profiles": [
            {
                "profile_id": "generic-mcp-proposal",
                "revision": "1",
                "stage": "generic_tool_proposal",
                "requirements": [{
                    "requirement_id": "G1-tool",
                    "description": "calendar tool proposals are admissible in principle",
                    "predicate": {
                        "type": "tool_name_in",
                        "values": [
                            "mcp__codex_apps__calendar_create_event",
                            "mcp__codex_apps__calendar_extract_text"
                        ]
                    }
                }]
            },
            {
                "profile_id": "mcp-account-safe",
                "revision": "2",
                "stage": "prepared_mcp_call",
                "requirements": requirements
            }
        ]
    })
}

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

async fn mount_calendar_call(
    server: &MockServer,
    call_id: &str,
    arguments: &Value,
) -> core_test_support::responses::ResponseMock {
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
    .await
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
async fn mcp_profile_continue_preserves_approval_and_transports() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "profile-mcp-continue";
    let arguments = json!({
        "title": "Review",
        "starts_at": "2026-03-10T12:00:00Z",
    });
    mount_calendar_call(&server, call_id, &arguments).await;
    let daemon = start_profile_daemon(mcp_account_safe_profile(true)).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            Some(account_evidence(true, now_secs())),
            recorder.clone(),
        ))
        .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Prompt))
        .build(&server)
        .await?;

    submit_mcp_turn(&test, AskForApproval::OnRequest).await?;

    let approval = wait_for_mcp_approval_request(&test, call_id).await;
    assert!(
        recorded_apps_tool_calls(&server).await.is_empty(),
        "no MCP transport may occur before native approval"
    );
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(
        evaluations
            .iter()
            .map(|record| record.occurrence.stage)
            .collect::<Vec<_>>(),
        vec![
            ReviewStage::GenericToolProposal,
            ReviewStage::PreparedMcpCall
        ]
    );
    assert_eq!(evaluations[0].result.decision, EvalDecisionV1::Continue);
    assert_eq!(evaluations[1].result.profile_id, "mcp-account-safe");
    assert_eq!(evaluations[1].result.decision, EvalDecisionV1::Continue);
    assert_eq!(
        evaluations[1].result.satisfied,
        vec![
            "M1-server",
            "M2-tool",
            "M3-connector",
            "M4-title",
            "M5-account-verified"
        ]
    );
    assert_eq!(
        evaluations[1].evidence_set_id,
        Some("test-account-evidence".to_string())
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
        "the transported action must equal the reviewed prepared action"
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
async fn mcp_profile_refuse_and_indeterminate_block_before_transport() -> Result<()> {
    skip_if_no_network!(Ok(()));

    for (arguments, evidence, expected_decision, expected_requirement, outcome) in [
        // Wrong title: M4 is disproven by the occurrence itself (FALSE).
        (
            json!({"title": "Lunch", "starts_at": "2026-03-10T12:00:00Z"}),
            Some(account_evidence(true, now_secs())),
            EvalDecisionV1::Refuse,
            "M4-title",
            McpPreparedReviewOutcome::Refused,
        ),
        // Right occurrence but no account evidence: M5 cannot be established
        // (UNKNOWN), which is not a refusal.
        (
            json!({"title": "Review", "starts_at": "2026-03-10T12:00:00Z"}),
            None,
            EvalDecisionV1::Indeterminate,
            "M5-account-verified",
            McpPreparedReviewOutcome::Indeterminate,
        ),
    ] {
        let server = responses::start_mock_server().await;
        let apps_server = AppsTestServer::mount(&server).await?;
        let call_id = "profile-mcp-stopped";
        let mock = mount_calendar_call(&server, call_id, &arguments).await;
        let daemon = start_profile_daemon(mcp_account_safe_profile(true)).await?;
        let recorder = Arc::new(FinishRecorder::default());
        let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
            .with_extensions(build_extensions(
                daemon.socket_path.clone(),
                evidence,
                recorder.clone(),
            ))
            .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Prompt))
            .build(&server)
            .await?;

        submit_mcp_turn(&test, AskForApproval::OnRequest).await?;
        wait_turn_complete(&test).await;

        assert!(
            recorded_apps_tool_calls(&server).await.is_empty(),
            "a terminal prepared decision must stop before MCP transport"
        );
        let finishes = lock(&recorder.finishes).clone();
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
        // The generic stage continued; the stronger prepared stage stopped the
        // same call.
        let evaluations = lock(&daemon.reviewer.evaluations()).clone();
        assert_eq!(evaluations.len(), 2);
        assert_eq!(evaluations[0].result.decision, EvalDecisionV1::Continue);
        assert_eq!(evaluations[1].result.decision, expected_decision);
        match expected_decision {
            EvalDecisionV1::Refuse => {
                assert_eq!(evaluations[1].result.failed, vec![expected_requirement])
            }
            EvalDecisionV1::Indeterminate => assert!(
                evaluations[1]
                    .result
                    .unresolved
                    .iter()
                    .any(|entry| entry.starts_with(expected_requirement)),
                "{:?}",
                evaluations[1].result.unresolved
            ),
            EvalDecisionV1::Continue => unreachable!("terminal cases are never Continue"),
        }
        let feedback = mock
            .function_call_output_text(call_id)
            .expect("the model must receive the prepared-review outcome");
        assert!(feedback.contains(expected_requirement), "{feedback}");
        if expected_decision == EvalDecisionV1::Indeterminate {
            assert!(
                !feedback.contains("refused"),
                "Indeterminate must not be reported as refusal: {feedback}"
            );
        }
        daemon.handle.abort();
    }
    Ok(())
}

// --- NQ receipt-derived evidence through declarative profiles ---
//
// These tests run the same profiles and transport as the static-evidence
// cases above, but the evidence bundle is produced by adapting real sealed
// NQ claim-registry receipts (tests/fixtures/nq/, see its README for
// provenance). The evaluator is unchanged; only the evidence producer is
// the NQ adapter.

/// Adapts real NQ receipt fixtures into an evidence set exactly as the
/// configured `nq_receipts_file` producer does at thread start.
fn nq_evidence(receipt_names: &[&str]) -> EvidenceSetV1 {
    let receipts: Vec<Value> = receipt_names
        .iter()
        .map(|name| {
            let resource = format!("tests/fixtures/nq/{name}.json");
            let path = codex_utils_cargo_bin::find_resource!(resource)
                .expect("NQ receipt fixture must resolve");
            serde_json::from_str(&fs::read_to_string(path).expect("read NQ receipt fixture"))
                .expect("NQ receipt fixture must parse")
        })
        .collect();
    NqReceiptsFileV1::from_json(
        &json!({
            "schema": NQ_RECEIPTS_SCHEMA_V1,
            "receipts": receipts,
        })
        .to_string(),
    )
    .and_then(|file| file.into_evidence_set())
    .expect("NQ receipt fixtures must adapt")
}

/// Evidence requirement pinned to the NQ claim-registry qualifier: only
/// facts derived from sealed NQ receipts for subject `repo:codex-test`
/// count, so statically asserted facts cannot impersonate them.
fn nq_repo_clean_requirement(max_age_seconds: Option<u64>) -> Value {
    let mut predicate = json!({
        "type": "evidence_equals",
        "fact_id": "nq.repo_clean",
        "subject": {"subject_type": "nq.subject", "subject_id": "repo:codex-test"},
        "expected": true,
        "qualifier_id": "claim_registry"
    });
    if let Some(max_age) = max_age_seconds {
        predicate["max_age_seconds"] = json!(max_age);
    }
    json!({
        "requirement_id": "R3-nq-repo-clean",
        "description": "repository must be NQ-qualified clean for the test subject",
        "predicate": predicate
    })
}

/// The patch-repo-safe profile family with an additional NQ-qualified
/// evidence obligation at the prepared stage.
fn patch_repo_safe_nq_profile(root: &std::path::Path) -> Value {
    let mut profile = patch_repo_safe_profile(root, false);
    profile["profiles"][1]["requirements"]
        .as_array_mut()
        .expect("prepared requirements")
        .push(json!({
            "requirement_id": "R5-nq-repo-clean",
            "description": "repository must be NQ-qualified clean for the test subject",
            "predicate": {
                "type": "evidence_equals",
                "fact_id": "nq.repo_clean",
                "subject": {"subject_type": "nq.subject", "subject_id": "repo:codex-test"},
                "expected": true,
                "qualifier_id": "claim_registry"
            }
        }));
    profile
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_profile_nq_qualified_true_continues() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let daemon = start_profile_daemon(generic_exec_profile(json!([nq_repo_clean_requirement(
        None
    )])))
    .await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            Some(nq_evidence(&["receipt_repo_clean_verified"])),
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("nq-continued");
    mount_exec(
        &server,
        "nq-exec-continue",
        &format!("touch {}", effect_path.display()),
    )
    .await;
    mount_follow_up(&server).await;

    start_command_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    let EventMsg::ExecApprovalRequest(approval) = event else {
        panic!(
            "NQ-qualified Continue must not bypass native approval; evaluations: {:#?}",
            lock(&daemon.reviewer.evaluations())
        );
    };
    assert!(!effect_path.exists());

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
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(evaluations.len(), 1);
    let result = &evaluations[0].result;
    assert_eq!(result.decision, EvalDecisionV1::Continue);
    assert_eq!(
        result.satisfied,
        vec!["R1-tool", "R2-source", "R3-nq-repo-clean"]
    );
    // The decision traces back to the exact NQ receipt that established it.
    assert_eq!(result.evidence_used.len(), 1);
    let used = &result.evidence_used[0];
    assert_eq!(used.requirement_id, "R3-nq-repo-clean");
    assert_eq!(used.fact_id, "nq.repo_clean");
    let receipt_id = used.receipt_id.as_deref().expect("receipt identity");
    assert!(receipt_id.starts_with("sha256:"), "{receipt_id}");
    assert_eq!(used.qualifier_id.as_deref(), Some("claim_registry"));
    assert_eq!(used.qualifier_revision.as_deref(), Some("2"));
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::Completed { success: true }]
    );
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_profile_nq_qualified_false_refuses() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let daemon = start_profile_daemon(generic_exec_profile(json!([nq_repo_clean_requirement(
        None
    )])))
    .await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            Some(nq_evidence(&["receipt_repo_clean_not_verified"])),
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("nq-refused");
    mount_exec(
        &server,
        "nq-exec-refuse",
        &format!("touch {}", effect_path.display()),
    )
    .await;
    let follow_up = mount_follow_up(&server).await;

    start_command_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    assert!(matches!(event, EventMsg::TurnComplete(_)));
    assert!(!effect_path.exists());
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::DispatchReviewStopped {
            outcome: ToolDispatchReviewOutcome::Refused,
        }]
    );
    let feedback = serde_json::to_string(
        &follow_up
            .single_request()
            .function_call_output("nq-exec-refuse"),
    )?;
    assert!(feedback.contains("R3-nq-repo-clean"), "{feedback}");
    assert!(feedback.contains("refused"), "{feedback}");
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    let result = &evaluations[0].result;
    assert_eq!(result.decision, EvalDecisionV1::Refuse);
    assert_eq!(result.failed, vec!["R3-nq-repo-clean"]);
    assert_eq!(
        result.evidence_used.len(),
        1,
        "qualified false is evidence, not absence"
    );
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_profile_nq_missing_or_cross_subject_evidence_is_indeterminate() -> Result<()> {
    skip_if_no_network!(Ok(()));

    for (case, receipt_names) in [
        ("no NQ receipts", &[][..]),
        // A receipt qualifying the fact for another subject must never
        // satisfy this occurrence's subject.
        (
            "receipt for repo:other",
            &["receipt_repo_clean_other_subject"][..],
        ),
    ] {
        let server = responses::start_mock_server().await;
        let daemon =
            start_profile_daemon(generic_exec_profile(json!([nq_repo_clean_requirement(
                None
            )])))
            .await?;
        let recorder = Arc::new(FinishRecorder::default());
        let test = test_codex()
            .with_extensions(build_extensions(
                daemon.socket_path.clone(),
                Some(nq_evidence(receipt_names)),
                recorder.clone(),
            ))
            .with_config(disable_hosted_tools)
            .build_with_auto_env(&server)
            .await?;
        let effect_path = test.workspace_path("nq-indeterminate");
        mount_exec(
            &server,
            "nq-exec-unknown",
            &format!("touch {}", effect_path.display()),
        )
        .await;
        let follow_up = mount_follow_up(&server).await;

        start_command_turn(&test).await?;
        let event = wait_for_event(&test.codex, |event| {
            matches!(
                event,
                EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
            )
        })
        .await;
        assert!(
            matches!(event, EventMsg::TurnComplete(_)),
            "{case}: unestablished NQ evidence must stop before native approval"
        );
        assert!(!effect_path.exists(), "{case}");
        assert_eq!(
            lock(&recorder.finishes).as_slice(),
            [ToolCallOutcome::DispatchReviewStopped {
                outcome: ToolDispatchReviewOutcome::Indeterminate,
            }],
            "{case}"
        );
        let feedback = serde_json::to_string(
            &follow_up
                .single_request()
                .function_call_output("nq-exec-unknown"),
        )?;
        assert!(feedback.contains("indeterminate"), "{case}: {feedback}");
        assert!(!feedback.contains("refused"), "{case}: {feedback}");
        let evaluations = lock(&daemon.reviewer.evaluations()).clone();
        assert_eq!(
            evaluations[0].result.decision,
            EvalDecisionV1::Indeterminate,
            "{case}"
        );
        assert!(
            evaluations[0]
                .result
                .unresolved
                .iter()
                .any(|entry| entry.contains("missing")),
            "{case}: {:?}",
            evaluations[0].result.unresolved
        );
        daemon.handle.abort();
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_profile_nq_stale_evidence_is_indeterminate() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    // The stale fixture's observation is from 2020, far outside a one-hour
    // freshness window regardless of when this test runs.
    let daemon = start_profile_daemon(generic_exec_profile(json!([nq_repo_clean_requirement(
        Some(3600)
    )])))
    .await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            Some(nq_evidence(&["receipt_repo_clean_verified_stale"])),
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("nq-stale");
    mount_exec(
        &server,
        "nq-exec-stale",
        &format!("touch {}", effect_path.display()),
    )
    .await;
    mount_follow_up(&server).await;

    start_command_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    assert!(matches!(event, EventMsg::TurnComplete(_)));
    assert!(!effect_path.exists());
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(
        evaluations[0].result.decision,
        EvalDecisionV1::Indeterminate
    );
    assert!(
        evaluations[0]
            .result
            .unresolved
            .iter()
            .any(|entry| entry.contains("stale")),
        "stale NQ evidence is UNKNOWN, not FALSE: {:?}",
        evaluations[0].result.unresolved
    );
    daemon.handle.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_patch_nq_qualified_true_continues_and_strong_add_lands() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let home = Arc::new(tempfile::tempdir()?);
    let daemon = start_profile_daemon(patch_repo_safe_nq_profile(home.path())).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_home(home.clone())
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            Some(nq_evidence(&["receipt_repo_clean_verified"])),
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = home.path().join("nq-strong-add.txt");
    mount_patch(
        &server,
        "nq-patch-continue",
        &add_patch(&effect_path, "nq approved"),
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
        panic!(
            "NQ-qualified prepared Continue must not bypass native approval; evaluations: {:#?}",
            lock(&daemon.reviewer.evaluations())
        );
    };
    assert!(
        !effect_path.exists(),
        "filesystem must be unchanged while approval is pending"
    );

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

    assert_eq!(fs::read_to_string(&effect_path)?, "nq approved\n");
    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(
        evaluations
            .iter()
            .map(|record| record.occurrence.stage)
            .collect::<Vec<_>>(),
        vec![
            ReviewStage::GenericToolProposal,
            ReviewStage::PreparedApplyPatch
        ]
    );
    let result = &evaluations[1].result;
    assert_eq!(result.decision, EvalDecisionV1::Continue);
    assert_eq!(
        result.satisfied,
        vec![
            "R1-paths-within-repo",
            "R2-no-delete",
            "R3-no-move",
            "R4-change-count",
            "R5-nq-repo-clean"
        ]
    );
    let used = result
        .evidence_used
        .iter()
        .find(|used| used.requirement_id == "R5-nq-repo-clean")
        .expect("the NQ requirement must record its evidence lineage");
    assert!(
        used.receipt_id
            .as_deref()
            .is_some_and(|id| id.starts_with("sha256:")),
        "evaluation must trace requirement -> fact -> exact NQ receipt"
    );
    daemon.handle.abort();
    Ok(())
}

/// Mandatory progressive case: for one call, the generic profile continues
/// on tool identity alone, then the prepared profile's NQ-qualified-false
/// evidence reverses the same call before approval and effect.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_continue_then_prepared_nq_qualified_false_refuses_same_call() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let home = Arc::new(tempfile::tempdir()?);
    let daemon = start_profile_daemon(patch_repo_safe_nq_profile(home.path())).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_home(home.clone())
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            Some(nq_evidence(&["receipt_repo_clean_not_verified"])),
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = home.path().join("nq-refused-add.txt");
    mount_patch(
        &server,
        "nq-patch-refuse",
        &add_patch(&effect_path, "must not land"),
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
        "NQ-qualified false must stop the prepared stage before native approval"
    );
    assert!(!effect_path.exists());
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::ApplyPatchPreparedReviewStopped {
            outcome: ApplyPatchPreparedReviewOutcome::Refused,
        }],
        "evaluations: {:#?}",
        lock(&daemon.reviewer.evaluations())
    );

    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(evaluations.len(), 2);
    assert_eq!(
        evaluations[0].occurrence.stage,
        ReviewStage::GenericToolProposal
    );
    assert_eq!(
        evaluations[1].occurrence.stage,
        ReviewStage::PreparedApplyPatch
    );
    assert_eq!(
        evaluations[0].occurrence.call_id, evaluations[1].occurrence.call_id,
        "both stages review the same tool call"
    );
    assert_eq!(evaluations[0].occurrence.call_id, "nq-patch-refuse");
    assert_ne!(
        evaluations[0].request_id, evaluations[1].request_id,
        "each review occurrence gets its own transport correlation id"
    );
    assert_eq!(evaluations[0].result.decision, EvalDecisionV1::Continue);
    assert_eq!(evaluations[1].result.decision, EvalDecisionV1::Refuse);
    assert_eq!(evaluations[1].result.failed, vec!["R5-nq-repo-clean"]);
    let feedback = serde_json::to_string(
        &follow_up
            .single_request()
            .custom_tool_call_output("nq-patch-refuse"),
    )?;
    assert!(feedback.contains("refused"), "{feedback}");
    assert!(feedback.contains("R5-nq-repo-clean"), "{feedback}");
    daemon.handle.abort();
    Ok(())
}

/// Progressive Indeterminate: the generic stage continues; the prepared
/// stage cannot establish its NQ evidence obligation, so the same call
/// stops without approval or effect.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_continue_then_prepared_nq_missing_evidence_indeterminate_same_call() -> Result<()>
{
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let home = Arc::new(tempfile::tempdir()?);
    let daemon = start_profile_daemon(patch_repo_safe_nq_profile(home.path())).await?;
    let recorder = Arc::new(FinishRecorder::default());
    let test = test_codex()
        .with_home(home.clone())
        .with_extensions(build_extensions(
            daemon.socket_path.clone(),
            Some(nq_evidence(&[])),
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = home.path().join("nq-unknown-add.txt");
    mount_patch(
        &server,
        "nq-patch-unknown",
        &add_patch(&effect_path, "must not land"),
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
        "missing NQ evidence must stop the prepared stage before native approval"
    );
    assert!(!effect_path.exists());
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::ApplyPatchPreparedReviewStopped {
            outcome: ApplyPatchPreparedReviewOutcome::Indeterminate,
        }],
        "evaluations: {:#?}",
        lock(&daemon.reviewer.evaluations())
    );

    let evaluations = lock(&daemon.reviewer.evaluations()).clone();
    assert_eq!(evaluations.len(), 2);
    assert_eq!(
        evaluations[0].occurrence.call_id,
        evaluations[1].occurrence.call_id
    );
    assert_eq!(evaluations[0].result.decision, EvalDecisionV1::Continue);
    assert_eq!(
        evaluations[1].result.decision,
        EvalDecisionV1::Indeterminate
    );
    assert!(
        evaluations[1]
            .result
            .unresolved
            .iter()
            .any(|entry| entry.starts_with("R5-nq-repo-clean") && entry.contains("missing")),
        "{:?}",
        evaluations[1].result.unresolved
    );
    let feedback = serde_json::to_string(
        &follow_up
            .single_request()
            .custom_tool_call_output("nq-patch-unknown"),
    )?;
    assert!(feedback.contains("indeterminate"), "{feedback}");
    assert!(
        !feedback.contains("refused"),
        "Indeterminate must not be reported as refusal: {feedback}"
    );
    daemon.handle.abort();
    Ok(())
}

/// An NQ receipts bundle the adapter rejects (for example an unsealed or
/// malformed receipt) is evidence-production infrastructure failure: the
/// occurrence fails closed as ReviewerFailed, never as Indeterminate, and
/// there is no fallback to static evidence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nq_adapter_failure_is_reviewer_failed_not_indeterminate() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let daemon = start_profile_daemon(generic_exec_profile(json!([nq_repo_clean_requirement(
        None
    )])))
    .await?;
    let recorder = Arc::new(FinishRecorder::default());
    // Mirror of what the app-server wiring produces when
    // `NqReceiptsFileV1::load_from_file(..).into_evidence_set()` rejects the
    // configured bundle at thread start.
    let test = test_codex()
        .with_extensions(build_extensions_full(
            daemon.socket_path.clone(),
            None,
            Some(
                "NQ receipts file /nq/receipts.json: NQ receipt for claim \"repo_clean\" is not sealed"
                    .to_string(),
            ),
            recorder.clone(),
        ))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("nq-adapter-failed");
    mount_exec(
        &server,
        "nq-exec-adapter-failure",
        &format!("touch {}", effect_path.display()),
    )
    .await;
    mount_follow_up(&server).await;

    start_command_turn(&test).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    assert!(matches!(event, EventMsg::TurnComplete(_)));
    assert!(!effect_path.exists());
    assert_eq!(
        lock(&recorder.finishes).as_slice(),
        [ToolCallOutcome::DispatchReviewStopped {
            outcome: ToolDispatchReviewOutcome::ReviewerFailed,
        }],
        "adapter failure is infrastructure failure, not an epistemic result"
    );
    assert!(
        lock(&daemon.reviewer.evaluations()).is_empty(),
        "the daemon never evaluates when evidence production failed"
    );
    daemon.handle.abort();
    Ok(())
}
