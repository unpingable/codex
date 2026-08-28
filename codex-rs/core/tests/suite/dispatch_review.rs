use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use anyhow::Context;
use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_core::config::Config;
use codex_extension_api::ExtensionData;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::ToolCallOutcome;
use codex_extension_api::ToolContributor;
use codex_extension_api::ToolDispatchReviewContributor;
use codex_extension_api::ToolDispatchReviewDecision;
use codex_extension_api::ToolDispatchReviewError;
use codex_extension_api::ToolDispatchReviewFuture;
use codex_extension_api::ToolDispatchReviewInput;
use codex_extension_api::ToolDispatchReviewOutcome;
use codex_extension_api::ToolDispatchReviewSource;
use codex_extension_api::ToolFinishInput;
use codex_extension_api::ToolLifecycleContributor;
use codex_extension_api::ToolLifecycleFuture;
use codex_extension_api::ToolStartInput;
use codex_features::Feature;
use codex_protocol::config_types::WebSearchMode;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ReviewDecision;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::user_input::UserInput;
use codex_tools::FreeformTool;
use codex_tools::FreeformToolFormat;
use codex_tools::JsonToolOutput;
use codex_tools::ToolCall;
use codex_tools::ToolExecutor;
use codex_tools::ToolExecutorFuture;
use codex_tools::ToolName;
use codex_tools::ToolOutput;
use codex_tools::ToolPayload;
use codex_tools::ToolSpec;
use core_test_support::hooks::trust_discovered_hooks;
use core_test_support::responses;
use core_test_support::skip_if_no_network;
use core_test_support::skip_if_wine_exec;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::test_codex::turn_permission_fields;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::json;

#[derive(Clone, Debug, PartialEq)]
struct ReviewRecord {
    tool_name: ToolName,
    source: ToolDispatchReviewSource,
    payload: ToolPayload,
}

struct TestReviewer {
    fallback: Result<ToolDispatchReviewDecision, ToolDispatchReviewError>,
    rules: Vec<(
        ToolName,
        Result<ToolDispatchReviewDecision, ToolDispatchReviewError>,
    )>,
    records: Mutex<Vec<ReviewRecord>>,
    starts: AtomicUsize,
    finishes: Mutex<Vec<ToolCallOutcome>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl TestReviewer {
    fn fixed(result: Result<ToolDispatchReviewDecision, ToolDispatchReviewError>) -> Self {
        Self {
            fallback: result,
            rules: Vec::new(),
            records: Mutex::new(Vec::new()),
            starts: AtomicUsize::new(0),
            finishes: Mutex::new(Vec::new()),
        }
    }

    fn with_rules(
        rules: Vec<(
            ToolName,
            Result<ToolDispatchReviewDecision, ToolDispatchReviewError>,
        )>,
    ) -> Self {
        Self {
            fallback: Ok(ToolDispatchReviewDecision::continue_plain()),
            rules,
            records: Mutex::new(Vec::new()),
            starts: AtomicUsize::new(0),
            finishes: Mutex::new(Vec::new()),
        }
    }
}

impl ToolDispatchReviewContributor for TestReviewer {
    fn review<'a>(
        &'a self,
        input: &'a ToolDispatchReviewInput<'a>,
    ) -> ToolDispatchReviewFuture<'a> {
        Box::pin(async move {
            lock(&self.records).push(ReviewRecord {
                tool_name: input.tool_name.clone(),
                source: input.source.clone(),
                payload: input.payload.clone(),
            });
            self.rules
                .iter()
                .find_map(|(tool_name, result)| {
                    (tool_name == input.tool_name).then(|| result.clone())
                })
                .unwrap_or_else(|| self.fallback.clone())
        })
    }
}

impl ToolLifecycleContributor for TestReviewer {
    fn on_tool_start<'a>(&'a self, _input: ToolStartInput<'a>) -> ToolLifecycleFuture<'a> {
        Box::pin(async move {
            self.starts.fetch_add(1, Ordering::Relaxed);
        })
    }

    fn on_tool_finish<'a>(&'a self, input: ToolFinishInput<'a>) -> ToolLifecycleFuture<'a> {
        Box::pin(async move {
            lock(&self.finishes).push(input.outcome);
        })
    }
}

fn extensions_with_reviewer(
    reviewer: Arc<TestReviewer>,
) -> Arc<codex_extension_api::ExtensionRegistry<Config>> {
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    extensions.tool_dispatch_review_contributor(reviewer.clone());
    extensions.tool_lifecycle_contributor(reviewer);
    Arc::new(extensions.build())
}

fn disable_hosted_tools(config: &mut Config) {
    config
        .web_search_mode
        .set(WebSearchMode::Disabled)
        .expect("tests must be able to disable hosted web search");
}

async fn start_command_turn(
    test: &TestCodex,
    prompt: &str,
    permission_profile: PermissionProfile,
) -> Result<()> {
    let (sandbox_policy, permission_profile) =
        turn_permission_fields(permission_profile, test.config.cwd.as_path());
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: prompt.to_string(),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continue_still_requires_native_approval_before_effect() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let call_id = "continued-exec";
    let reviewer = Arc::new(TestReviewer::fixed(Ok(
        ToolDispatchReviewDecision::continue_plain(),
    )));
    let test = test_codex()
        .with_extensions(extensions_with_reviewer(reviewer.clone()))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.workspace_path("dispatch-review-continued");
    let command = format!("touch {}", effect_path.display());
    responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_function_call(
                call_id,
                "exec_command",
                &json!({
                    "cmd": command,
                    "sandbox_permissions": "require_escalated",
                    "justification": "qualification test",
                })
                .to_string(),
            ),
            responses::ev_completed("response-1"),
        ]),
    )
    .await;
    responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_assistant_message("message-1", "done"),
            responses::ev_completed("response-2"),
        ]),
    )
    .await;

    start_command_turn(
        &test,
        "run the approved command",
        PermissionProfile::read_only(),
    )
    .await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    let EventMsg::ExecApprovalRequest(approval) = event else {
        panic!("review continuation must not bypass native approval");
    };
    assert!(!effect_path.exists());
    assert_eq!(reviewer.starts.load(Ordering::Relaxed), 1);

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
        lock(&reviewer.finishes).as_slice(),
        [ToolCallOutcome::Completed { success: true }]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_review_outcomes_block_before_approval_and_effect() -> Result<()> {
    skip_if_no_network!(Ok(()));

    for (result, expected_outcome, feedback_fragment) in [
        (
            Ok(ToolDispatchReviewDecision::Refuse {
                reason: "qualified facts forbid this action".to_string(),
            }),
            ToolDispatchReviewOutcome::Refused,
            "was refused by the configured reviewer",
        ),
        (
            Ok(ToolDispatchReviewDecision::Indeterminate {
                reason: "required evidence is unresolved".to_string(),
            }),
            ToolDispatchReviewOutcome::Indeterminate,
            "was indeterminate",
        ),
        (
            Err(ToolDispatchReviewError::new("review transport unavailable")),
            ToolDispatchReviewOutcome::ReviewerFailed,
            "reviewer failed",
        ),
    ] {
        let server = responses::start_mock_server().await;
        let call_id = "stopped-exec";
        let reviewer = Arc::new(TestReviewer::fixed(result));
        let test = test_codex()
            .with_extensions(extensions_with_reviewer(reviewer.clone()))
            .with_config(disable_hosted_tools)
            .build_with_auto_env(&server)
            .await?;
        let effect_path = test.workspace_path("dispatch-review-stopped");
        let command = format!("touch {}", effect_path.display());
        responses::mount_sse_once(
            &server,
            responses::sse(vec![
                responses::ev_function_call(
                    call_id,
                    "exec_command",
                    &json!({
                        "cmd": command,
                        "sandbox_permissions": "require_escalated",
                        "justification": "qualification test",
                    })
                    .to_string(),
                ),
                responses::ev_completed("response-1"),
            ]),
        )
        .await;
        let follow_up = responses::mount_sse_once(
            &server,
            responses::sse(vec![
                responses::ev_assistant_message("message-1", "done"),
                responses::ev_completed("response-2"),
            ]),
        )
        .await;

        start_command_turn(
            &test,
            "run the stopped command",
            PermissionProfile::read_only(),
        )
        .await?;
        let event = wait_for_event(&test.codex, |event| {
            matches!(
                event,
                EventMsg::ExecApprovalRequest(_) | EventMsg::TurnComplete(_)
            )
        })
        .await;
        assert!(matches!(event, EventMsg::TurnComplete(_)));
        assert!(!effect_path.exists());
        assert_eq!(reviewer.starts.load(Ordering::Relaxed), 0);
        assert_eq!(
            lock(&reviewer.finishes).as_slice(),
            [ToolCallOutcome::DispatchReviewStopped {
                outcome: expected_outcome,
            }]
        );
        let model_feedback =
            serde_json::to_string(&follow_up.single_request().function_call_output(call_id))?;
        assert!(
            model_feedback.contains(feedback_fragment),
            "{model_feedback}"
        );
    }

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pre_tool_rewrite_is_visible_to_dispatch_reviewer() -> Result<()> {
    skip_if_no_network!(Ok(()));
    skip_if_wine_exec!(Ok(()), "command hooks require a host-native executor");

    let server = responses::start_mock_server().await;
    let call_id = "rewritten-plan";
    let original = json!({
        "plan": [{ "step": "Original", "status": "in_progress" }]
    });
    let rewritten = json!({
        "plan": [{ "step": "Rewritten", "status": "completed" }]
    });
    responses::mount_sse_sequence(
        &server,
        vec![
            responses::sse(vec![
                responses::ev_function_call(call_id, "update_plan", &original.to_string()),
                responses::ev_completed("response-1"),
            ]),
            responses::sse(vec![
                responses::ev_assistant_message("message-1", "done"),
                responses::ev_completed("response-2"),
            ]),
        ],
    )
    .await;
    let hook_output = json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "allow",
            "updatedInput": rewritten,
        }
    });
    let reviewer = Arc::new(TestReviewer::fixed(Ok(
        ToolDispatchReviewDecision::continue_plain(),
    )));
    let test = test_codex()
        .with_extensions(extensions_with_reviewer(reviewer.clone()))
        .with_pre_build_hook(move |home| {
            write_pre_tool_hook(home, &hook_output).expect("write pre-tool hook fixture");
        })
        .with_config(|config| {
            trust_discovered_hooks(config);
            disable_hosted_tools(config);
        })
        .build_with_auto_env(&server)
        .await?;

    test.submit_text_turn("rewrite the plan").await?;

    let records = lock(&reviewer.records);
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].payload,
        ToolPayload::Function {
            arguments: rewritten.to_string(),
        }
    );
    Ok(())
}

struct NestedCustomTool {
    executions: Arc<AtomicUsize>,
}

impl ToolContributor for NestedCustomTool {
    fn tools(
        &self,
        _session_store: &ExtensionData,
        _thread_store: &ExtensionData,
    ) -> Vec<Arc<dyn ToolExecutor<ToolCall>>> {
        vec![Arc::new(Self {
            executions: Arc::clone(&self.executions),
        })]
    }
}

impl ToolExecutor<ToolCall> for NestedCustomTool {
    fn tool_name(&self) -> ToolName {
        ToolName::namespaced("review_test", "freeform")
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Freeform(FreeformTool {
            name: "freeform".to_string(),
            description: "Nested dispatch review test tool.".to_string(),
            defer_loading: None,
            format: FreeformToolFormat {
                r#type: "grammar".to_string(),
                syntax: "lark".to_string(),
                definition: "start: /.+/".to_string(),
            },
        })
    }

    fn handle(&self, _call: ToolCall) -> ToolExecutorFuture<'_> {
        Box::pin(async move {
            self.executions.fetch_add(1, Ordering::Relaxed);
            Ok(Box::new(JsonToolOutput::new(json!({ "executed": true }))) as Box<dyn ToolOutput>)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_mode_nested_custom_call_reaches_dispatch_reviewer() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let nested_name = ToolName::namespaced("review_test", "freeform");
    let write_stdin_name = ToolName::plain("write_stdin").with_default_namespace();
    let stopped = Ok(ToolDispatchReviewDecision::Refuse {
        reason: "nested action blocked".to_string(),
    });
    let reviewer = Arc::new(TestReviewer::with_rules(vec![
        (nested_name.clone(), stopped.clone()),
        (write_stdin_name.clone(), stopped),
    ]));
    let executions = Arc::new(AtomicUsize::new(0));
    let contributor = Arc::new(NestedCustomTool {
        executions: Arc::clone(&executions),
    });
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    extensions.tool_dispatch_review_contributor(reviewer.clone());
    extensions.tool_lifecycle_contributor(reviewer.clone());
    extensions.tool_contributor(contributor);
    let test = test_codex()
        .with_model("test-gpt-5.1-codex")
        .with_extensions(Arc::new(extensions.build()))
        .with_config(|config| {
            config
                .features
                .enable(Feature::CodeMode)
                .expect("code mode should be enabled");
            disable_hosted_tools(config);
        })
        .build_with_auto_env(&server)
        .await?;
    responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_custom_tool_call(
                "code-call",
                "exec",
                r#"await tools.review_test__freeform("nested input");"#,
            ),
            responses::ev_function_call(
                "stdin-call",
                "write_stdin",
                r#"{"session_id":1,"chars":"x"}"#,
            ),
            responses::ev_completed("response-1"),
        ]),
    )
    .await;
    let follow_up = responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_assistant_message("message-1", "done"),
            responses::ev_completed("response-2"),
        ]),
    )
    .await;

    test.submit_turn("run the nested custom tool").await?;

    assert_eq!(executions.load(Ordering::Relaxed), 0);
    let records = lock(&reviewer.records);
    assert!(records.iter().any(|record| {
        record.tool_name == nested_name
            && matches!(record.source, ToolDispatchReviewSource::CodeMode { .. })
            && record.payload
                == (ToolPayload::Custom {
                    input: "nested input".to_string(),
                })
    }));
    assert!(records.iter().any(|record| {
        record.tool_name == write_stdin_name
            && record.source == ToolDispatchReviewSource::Direct
            && matches!(record.payload, ToolPayload::Function { .. })
    }));
    let model_feedback = serde_json::to_string(
        &follow_up
            .single_request()
            .custom_tool_call_output("code-call"),
    )?;
    assert!(
        model_feedback.contains("nested action blocked"),
        "{model_feedback}"
    );
    Ok(())
}

fn write_pre_tool_hook(home: &Path, output: &serde_json::Value) -> Result<()> {
    let script_path = home.join("dispatch_review_hook.py");
    let output_json = serde_json::to_string(output).context("serialize pre-tool hook output")?;
    fs::write(
        &script_path,
        format!("import json\nimport sys\njson.load(sys.stdin)\nprint({output_json:?})\n"),
    )
    .context("write pre-tool hook script")?;
    let hooks = json!({
        "hooks": {
            "PreToolUse": [{
                "matcher": "^update_plan$",
                "hooks": [{
                    "type": "command",
                    "command": format!("python3 {}", script_path.display()),
                }]
            }]
        }
    });
    fs::write(home.join("hooks.json"), hooks.to_string()).context("write hooks.json")?;
    Ok(())
}
