#![cfg(not(target_os = "windows"))]
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use anyhow::Result;
use codex_config::types::AppToolApproval;
use codex_core::TurnInputRequest;
use codex_core::config::Config;
use codex_extension_api::ExtensionRegistry;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::McpPreparedReviewContributor;
use codex_extension_api::McpPreparedReviewDecision;
use codex_extension_api::McpPreparedReviewError;
use codex_extension_api::McpPreparedReviewFuture;
use codex_extension_api::McpPreparedReviewInput;
use codex_extension_api::McpPreparedReviewOutcome;
use codex_extension_api::ToolCallOutcome;
use codex_extension_api::ToolDispatchReviewContributor;
use codex_extension_api::ToolDispatchReviewDecision;
use codex_extension_api::ToolDispatchReviewError;
use codex_extension_api::ToolDispatchReviewFuture;
use codex_extension_api::ToolDispatchReviewInput;
use codex_extension_api::ToolFinishInput;
use codex_extension_api::ToolLifecycleContributor;
use codex_extension_api::ToolLifecycleFuture;
use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::ModeKind;
use codex_protocol::config_types::Settings;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::user_input::UserInput;
use core_test_support::PathExt;
use core_test_support::apps_test_server::AppsTestServer;
use core_test_support::apps_test_server::SEARCH_CALENDAR_CREATE_TOOL;
use core_test_support::apps_test_server::SEARCH_CALENDAR_EXTRACT_TEXT_TOOL;
use core_test_support::apps_test_server::SEARCH_CALENDAR_NAMESPACE;
use core_test_support::apps_test_server::recorded_apps_tool_call_by_call_id;
use core_test_support::apps_test_server::recorded_apps_tool_calls;
use core_test_support::apps_test_server::search_capable_apps_builder;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::local_selections;
use core_test_support::test_codex::turn_permission_fields;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

const MCP_APPROVAL_QUESTION_PREFIX: &str = "mcp_tool_call_approval";

#[derive(Clone, Debug, PartialEq)]
struct PreparedRecord {
    server: String,
    tool: String,
    connector_id: Option<String>,
    approval_mode: AppToolApproval,
    arguments: Option<Value>,
    openai_file_params: Option<Vec<String>>,
}

struct TestReviewer {
    generic: Result<ToolDispatchReviewDecision, ToolDispatchReviewError>,
    prepared: Result<McpPreparedReviewDecision, McpPreparedReviewError>,
    generic_calls: AtomicUsize,
    prepared_records: Mutex<Vec<PreparedRecord>>,
    finishes: Mutex<Vec<ToolCallOutcome>>,
}

impl TestReviewer {
    fn new(
        generic: Result<ToolDispatchReviewDecision, ToolDispatchReviewError>,
        prepared: Result<McpPreparedReviewDecision, McpPreparedReviewError>,
    ) -> Self {
        Self {
            generic,
            prepared,
            generic_calls: AtomicUsize::new(0),
            prepared_records: Mutex::new(Vec::new()),
            finishes: Mutex::new(Vec::new()),
        }
    }

    fn continue_only() -> Self {
        Self::new(
            Ok(ToolDispatchReviewDecision::continue_plain()),
            Ok(McpPreparedReviewDecision::continue_plain()),
        )
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn admissibility_receipt(profile_id: &str) -> codex_extension_api::AdmissibilityReceiptV1 {
    let mut receipt = codex_extension_api::AdmissibilityReceiptV1 {
        profile_id: profile_id.to_string(),
        profile_revision: "1".to_string(),
        evaluation_time: 42,
        evidence_used: Vec::new(),
        receipt_digest: String::new(),
    };
    receipt.receipt_digest =
        codex_external_reviewer::computed_admissibility_receipt_digest(&receipt);
    receipt
}

struct CountingExactAuthorizer {
    calls: Arc<AtomicUsize>,
}

impl codex_external_reviewer::ExactAuthorizationContributor for CountingExactAuthorizer {
    fn authorize<'a>(
        &'a self,
        _input: codex_external_reviewer::ExactAuthorizationInputV1<'a>,
    ) -> codex_extension_api::ExtensionFuture<
        'a,
        Result<
            codex_external_reviewer::ExactAuthorizationDecisionV1,
            codex_external_reviewer::ExactAuthorizationFailureV1,
        >,
    > {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Err(codex_external_reviewer::ExactAuthorizationFailureV1 {
                kind: codex_external_reviewer::ExactAuthorizationFailureKindV1::Infrastructure,
                message: "hosted-file stop must precede AG authorization".to_string(),
            })
        })
    }
}

impl ToolDispatchReviewContributor for TestReviewer {
    fn review<'a>(
        &'a self,
        _input: &'a ToolDispatchReviewInput<'a>,
    ) -> ToolDispatchReviewFuture<'a> {
        Box::pin(async move {
            self.generic_calls.fetch_add(1, Ordering::Relaxed);
            self.generic.clone()
        })
    }
}

impl McpPreparedReviewContributor for TestReviewer {
    fn review<'a>(&'a self, input: &'a McpPreparedReviewInput<'a>) -> McpPreparedReviewFuture<'a> {
        Box::pin(async move {
            let mut openai_file_params = input
                .action
                .openai_file_params
                .map(|params| params.keys().cloned().collect::<Vec<_>>());
            if let Some(params) = openai_file_params.as_mut() {
                params.sort();
            }
            lock(&self.prepared_records).push(PreparedRecord {
                server: input.action.server.to_string(),
                tool: input.action.tool.to_string(),
                connector_id: input.action.connector_id.map(str::to_string),
                approval_mode: input.approval_mode,
                arguments: input.action.arguments.cloned(),
                openai_file_params,
            });
            self.prepared.clone()
        })
    }
}

impl ToolLifecycleContributor for TestReviewer {
    fn on_tool_finish<'a>(&'a self, input: ToolFinishInput<'a>) -> ToolLifecycleFuture<'a> {
        Box::pin(async move {
            lock(&self.finishes).push(input.outcome);
        })
    }
}

fn extensions(reviewer: Arc<TestReviewer>) -> Arc<ExtensionRegistry<Config>> {
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    extensions.tool_dispatch_review_contributor(reviewer.clone());
    extensions.mcp_prepared_review_contributor(reviewer.clone());
    extensions.tool_lifecycle_contributor(reviewer);
    Arc::new(extensions.build())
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

async fn submit_user_turn(test: &TestCodex, approval_policy: AskForApproval) -> Result<()> {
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

fn calendar_call_sse(call_id: &str, arguments: &Value) -> Vec<String> {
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
    ]
}

async fn mount_calendar_call(
    server: &MockServer,
    call_id: &str,
    arguments: &Value,
) -> core_test_support::responses::ResponseMock {
    mount_sse_sequence(server, calendar_call_sse(call_id, arguments)).await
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

async fn approve_mcp_tool_call(
    test: &TestCodex,
    request: codex_protocol::approvals::ElicitationRequestEvent,
) -> Result<()> {
    test.codex
        .submit(Op::ResolveElicitation {
            server_name: request.server_name,
            request_id: request.id,
            decision: codex_protocol::protocol::ElicitationAction::Accept,
            content: None,
            meta: None,
        })
        .await?;
    Ok(())
}

async fn wait_turn_complete(test: &TestCodex) {
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_continue_preserves_native_approval_before_transport() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "mcp-prepared-approval";
    let arguments = json!({
        "title": "Lunch",
        "starts_at": "2026-03-10T12:00:00Z",
    });
    let mock = mount_calendar_call(&server, call_id, &arguments).await;
    let reviewer = Arc::new(TestReviewer::continue_only());
    let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_extensions(extensions(reviewer.clone()))
        .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Prompt))
        .build(&server)
        .await?;

    submit_user_turn(&test, AskForApproval::OnRequest).await?;

    // The prepared reviewer runs before native approval is requested.
    let approval = wait_for_mcp_approval_request(&test, call_id).await;
    assert_eq!(
        lock(&reviewer.prepared_records).as_slice(),
        &[PreparedRecord {
            server: "codex_apps".to_string(),
            tool: "calendar_create_event".to_string(),
            connector_id: Some("calendar".to_string()),
            approval_mode: AppToolApproval::Prompt,
            arguments: Some(arguments.clone()),
            openai_file_params: None,
        }]
    );
    // No transport effect while approval is still pending.
    assert!(
        recorded_apps_tool_calls(&server).await.is_empty(),
        "no MCP transport may occur before native approval"
    );

    approve_mcp_tool_call(&test, approval).await?;
    wait_turn_complete(&test).await;

    // The transported action is exactly the reviewed action.
    let transported = recorded_apps_tool_call_by_call_id(&server, call_id).await;
    assert_eq!(
        transported.pointer("/params/name"),
        Some(&json!("calendar_create_event"))
    );
    assert_eq!(
        transported.pointer("/params/arguments"),
        Some(&arguments),
        "transported arguments must equal the reviewed arguments"
    );
    assert!(
        lock(&reviewer.finishes)
            .iter()
            .all(|outcome| !matches!(outcome, ToolCallOutcome::McpPreparedReviewStopped { .. })),
        "Continue must not stop the call"
    );
    assert!(
        lock(&reviewer.finishes)
            .iter()
            .any(|outcome| matches!(outcome, ToolCallOutcome::Completed { success: true })),
        "approved call should complete successfully"
    );
    assert_eq!(mock.requests().len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_continue_without_approval_transports_reviewed_arguments() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "mcp-prepared-auto";
    let arguments = json!({
        "title": "Review",
        "starts_at": "2026-03-11T09:30:00Z",
        "timezone": "UTC",
    });
    mount_calendar_call(&server, call_id, &arguments).await;
    let reviewer = Arc::new(TestReviewer::continue_only());
    let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_extensions(extensions(reviewer.clone()))
        .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Auto))
        .build(&server)
        .await?;

    submit_user_turn(&test, AskForApproval::Never).await?;
    wait_turn_complete(&test).await;

    assert_eq!(
        lock(&reviewer.prepared_records).as_slice(),
        &[PreparedRecord {
            server: "codex_apps".to_string(),
            tool: "calendar_create_event".to_string(),
            connector_id: Some("calendar".to_string()),
            approval_mode: AppToolApproval::Auto,
            arguments: Some(arguments.clone()),
            openai_file_params: None,
        }]
    );
    let transported = recorded_apps_tool_call_by_call_id(&server, call_id).await;
    assert_eq!(
        transported.pointer("/params/arguments"),
        Some(&arguments),
        "with no hosted-file params the transported arguments equal the reviewed arguments"
    );
    assert_eq!(
        transported.pointer("/params/_meta/callId"),
        Some(&json!(call_id)),
        "client-generated provenance is deterministic from reviewed identity"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_refuse_stops_before_approval_and_transport() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "mcp-prepared-refuse";
    let mock = mount_calendar_call(
        &server,
        call_id,
        &json!({"title": "Lunch", "starts_at": "t"}),
    )
    .await;
    let reviewer = Arc::new(TestReviewer::new(
        Ok(ToolDispatchReviewDecision::continue_plain()),
        Ok(McpPreparedReviewDecision::Refuse {
            reason: "calendar writes are inadmissible today".to_string(),
        }),
    ));
    let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_extensions(extensions(reviewer.clone()))
        .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Prompt))
        .build(&server)
        .await?;

    submit_user_turn(&test, AskForApproval::OnRequest).await?;
    // Reaching TurnComplete without an approval answer proves native approval
    // was never requested.
    wait_turn_complete(&test).await;

    assert_eq!(lock(&reviewer.prepared_records).len(), 1);
    assert!(
        recorded_apps_tool_calls(&server).await.is_empty(),
        "refused prepared call must not reach the MCP transport"
    );
    assert_eq!(
        lock(&reviewer.finishes).as_slice(),
        &[ToolCallOutcome::McpPreparedReviewStopped {
            outcome: McpPreparedReviewOutcome::Refused,
        }]
    );
    let feedback = mock
        .function_call_output_text(call_id)
        .expect("model should receive the refusal feedback");
    assert!(
        feedback.contains("refused by the configured reviewer"),
        "unexpected model feedback: {feedback}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_indeterminate_stops_before_approval_and_transport() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "mcp-prepared-indeterminate";
    mount_calendar_call(
        &server,
        call_id,
        &json!({"title": "Lunch", "starts_at": "t"}),
    )
    .await;
    let reviewer = Arc::new(TestReviewer::new(
        Ok(ToolDispatchReviewDecision::continue_plain()),
        Ok(McpPreparedReviewDecision::Indeterminate {
            reason: "connector policy evidence unavailable".to_string(),
        }),
    ));
    let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_extensions(extensions(reviewer.clone()))
        .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Prompt))
        .build(&server)
        .await?;

    submit_user_turn(&test, AskForApproval::OnRequest).await?;
    wait_turn_complete(&test).await;

    assert_eq!(lock(&reviewer.prepared_records).len(), 1);
    assert!(recorded_apps_tool_calls(&server).await.is_empty());
    assert_eq!(
        lock(&reviewer.finishes).as_slice(),
        &[ToolCallOutcome::McpPreparedReviewStopped {
            outcome: McpPreparedReviewOutcome::Indeterminate,
        }]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_reviewer_failure_stops_fail_closed() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "mcp-prepared-reviewer-failure";
    mount_calendar_call(
        &server,
        call_id,
        &json!({"title": "Lunch", "starts_at": "t"}),
    )
    .await;
    let reviewer = Arc::new(TestReviewer::new(
        Ok(ToolDispatchReviewDecision::continue_plain()),
        Err(McpPreparedReviewError::new("reviewer daemon unavailable")),
    ));
    let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_extensions(extensions(reviewer.clone()))
        .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Prompt))
        .build(&server)
        .await?;

    submit_user_turn(&test, AskForApproval::OnRequest).await?;
    wait_turn_complete(&test).await;

    assert_eq!(lock(&reviewer.prepared_records).len(), 1);
    assert!(recorded_apps_tool_calls(&server).await.is_empty());
    assert_eq!(
        lock(&reviewer.finishes).as_slice(),
        &[ToolCallOutcome::McpPreparedReviewStopped {
            outcome: McpPreparedReviewOutcome::ReviewerFailed,
        }]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dispatch_refuse_precedes_mcp_preparation() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "mcp-dispatch-refuse";
    mount_calendar_call(
        &server,
        call_id,
        &json!({"title": "Lunch", "starts_at": "t"}),
    )
    .await;
    let reviewer = Arc::new(TestReviewer::new(
        Ok(ToolDispatchReviewDecision::Refuse {
            reason: "generic policy stop".to_string(),
        }),
        Ok(McpPreparedReviewDecision::continue_plain()),
    ));
    let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_extensions(extensions(reviewer.clone()))
        .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Prompt))
        .build(&server)
        .await?;

    submit_user_turn(&test, AskForApproval::OnRequest).await?;
    wait_turn_complete(&test).await;

    assert_eq!(reviewer.generic_calls.load(Ordering::Relaxed), 1);
    assert!(
        lock(&reviewer.prepared_records).is_empty(),
        "generic dispatch refusal must stop the call before MCP preparation"
    );
    assert!(recorded_apps_tool_calls(&server).await.is_empty());
    assert_eq!(
        lock(&reviewer.finishes).as_slice(),
        &[ToolCallOutcome::DispatchReviewStopped {
            outcome: codex_extension_api::ToolDispatchReviewOutcome::Refused,
        }]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hosted_file_upload_remains_post_review_and_post_approval() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "mcp-prepared-file";
    let file_contents = b"notes";
    Mock::given(method("POST"))
        .and(path("/files"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "file_id": "file_123",
            "upload_url": format!("{}/upload/file_123", server.uri()),
        })))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/file_123"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/files/file_123/uploaded"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status": "success",
            "download_url": format!("{}/download/file_123", server.uri()),
            "file_name": "notes.txt",
            "mime_type": "text/plain",
            "file_size_bytes": file_contents.len(),
        })))
        .mount(&server)
        .await;

    let arguments = json!({"file": "notes.txt"});
    mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call_with_namespace(
                    call_id,
                    SEARCH_CALENDAR_NAMESPACE,
                    SEARCH_CALENDAR_EXTRACT_TEXT_TOOL,
                    &serde_json::to_string(&arguments)?,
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
    let reviewer = Arc::new(TestReviewer::continue_only());
    let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_extensions(extensions(reviewer.clone()))
        .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Prompt))
        .build(&server)
        .await?;
    tokio::fs::write(test.cwd.path().join("notes.txt"), file_contents).await?;

    submit_user_turn(&test, AskForApproval::OnRequest).await?;

    // The prepared reviewer sees the declared file plan with the local path,
    // before approval and before any upload effect.
    let approval = wait_for_mcp_approval_request(&test, call_id).await;
    assert_eq!(
        lock(&reviewer.prepared_records).as_slice(),
        &[PreparedRecord {
            server: "codex_apps".to_string(),
            tool: "calendar_extract_text".to_string(),
            connector_id: Some("calendar".to_string()),
            approval_mode: AppToolApproval::Prompt,
            arguments: Some(arguments.clone()),
            openai_file_params: Some(vec!["file".to_string()]),
        }]
    );
    let uploads_pending_approval = server
        .received_requests()
        .await
        .expect("requests")
        .iter()
        .filter(|request| request.url.path() == "/files")
        .count();
    assert_eq!(
        uploads_pending_approval, 0,
        "hosted-file upload is a post-approval preparatory effect"
    );
    assert!(recorded_apps_tool_calls(&server).await.is_empty());

    approve_mcp_tool_call(&test, approval).await?;
    wait_turn_complete(&test).await;

    let transported = recorded_apps_tool_call_by_call_id(&server, call_id).await;
    let file_argument = transported
        .pointer("/params/arguments/file")
        .cloned()
        .expect("file argument should be transported");
    assert_eq!(
        file_argument,
        json!({
            "download_url": format!("{}/download/file_123", server.uri()),
            "file_id": "file_123",
        }),
        "only the declared file field becomes an uploaded-file reference"
    );
    let uploaded_bodies = server
        .received_requests()
        .await
        .expect("requests")
        .into_iter()
        .filter(|request| request.url.path() == "/upload/file_123")
        .map(|request| request.body)
        .collect::<Vec<_>>();
    assert_eq!(
        uploaded_bodies,
        vec![file_contents.to_vec()],
        "the uploaded bytes must be exactly the reviewed local file content"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hosted_file_with_exact_authorizer_stops_before_upload_or_transport() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "mcp-prepared-file-auth-stop";
    let arguments = json!({"file": "notes.txt"});
    mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-file-auth-1"),
                ev_function_call_with_namespace(
                    call_id,
                    SEARCH_CALENDAR_NAMESPACE,
                    SEARCH_CALENDAR_EXTRACT_TEXT_TOOL,
                    &serde_json::to_string(&arguments)?,
                ),
                ev_completed("resp-file-auth-1"),
            ]),
            sse(vec![
                ev_assistant_message("msg-file-auth-1", "done"),
                ev_completed("resp-file-auth-2"),
            ]),
        ],
    )
    .await;
    let reviewer = Arc::new(TestReviewer::new(
        Ok(ToolDispatchReviewDecision::Continue {
            admissibility: Some(admissibility_receipt("hosted-file-generic")),
        }),
        Ok(McpPreparedReviewDecision::Continue {
            admissibility: Some(admissibility_receipt("hosted-file-prepared")),
        }),
    ));
    let test = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_extensions(extensions(reviewer.clone()))
        .with_config(|config| set_calendar_approval_mode(config, AppToolApproval::Prompt))
        .build(&server)
        .await?;
    tokio::fs::write(test.cwd.path().join("notes.txt"), b"notes").await?;
    let authorization_calls = Arc::new(AtomicUsize::new(0));
    test.codex.thread_extension_data().insert(
        codex_external_reviewer::ExactAuthorizationContributorHandle::new(
            CountingExactAuthorizer {
                calls: Arc::clone(&authorization_calls),
            },
        ),
    );

    submit_user_turn(&test, AskForApproval::OnRequest).await?;
    let approval = wait_for_mcp_approval_request(&test, call_id).await;
    assert!(recorded_apps_tool_calls(&server).await.is_empty());

    approve_mcp_tool_call(&test, approval).await?;
    wait_turn_complete(&test).await;

    assert_eq!(authorization_calls.load(Ordering::Relaxed), 0);
    assert!(recorded_apps_tool_calls(&server).await.is_empty());
    let upload_requests = server
        .received_requests()
        .await
        .expect("requests")
        .into_iter()
        .filter(|request| {
            matches!(request.url.path(), "/files" | "/upload/file_123")
                || request.url.path().ends_with("/uploaded")
        })
        .count();
    assert_eq!(upload_requests, 0);
    assert_eq!(
        lock(&reviewer.finishes).as_slice(),
        &[ToolCallOutcome::Failed {
            handler_executed: false,
        }]
    );
    Ok(())
}
