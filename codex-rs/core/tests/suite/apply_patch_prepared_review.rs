use std::fs;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_core::config::Config;
use codex_extension_api::ApplyPatchExecutionOutcome;
use codex_extension_api::ApplyPatchPreparedApprovalRequirement;
use codex_extension_api::ApplyPatchPreparedChange;
use codex_extension_api::ApplyPatchPreparedReviewContributor;
use codex_extension_api::ApplyPatchPreparedReviewDecision;
use codex_extension_api::ApplyPatchPreparedReviewError;
use codex_extension_api::ApplyPatchPreparedReviewFuture;
use codex_extension_api::ApplyPatchPreparedReviewInput;
use codex_extension_api::ApplyPatchPreparedReviewOutcome;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::ToolCallOutcome;
use codex_extension_api::ToolDispatchReviewContributor;
use codex_extension_api::ToolDispatchReviewDecision;
use codex_extension_api::ToolDispatchReviewError;
use codex_extension_api::ToolDispatchReviewFuture;
use codex_extension_api::ToolDispatchReviewInput;
use codex_extension_api::ToolDispatchReviewOutcome;
use codex_extension_api::ToolFinishInput;
use codex_extension_api::ToolLifecycleContributor;
use codex_extension_api::ToolLifecycleFuture;
use codex_protocol::config_types::WebSearchMode;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ReviewDecision;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::user_input::UserInput;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use core_test_support::responses;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::test_codex::turn_permission_fields;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;

#[derive(Clone, Debug, Eq, PartialEq)]
enum RecordedChange {
    Add {
        path: PathUri,
        content: String,
    },
    Delete {
        path: PathUri,
        expected_content: String,
    },
    Update {
        path: PathUri,
        move_path: Option<PathUri>,
        expected_new_content: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PreparedRecord {
    approval_requirement: ApplyPatchPreparedApprovalRequirement,
    cwd: PathUri,
    changes: Vec<RecordedChange>,
}

struct TestReviewer {
    generic: Result<ToolDispatchReviewDecision, ToolDispatchReviewError>,
    prepared: Result<ApplyPatchPreparedReviewDecision, ApplyPatchPreparedReviewError>,
    generic_calls: AtomicUsize,
    prepared_records: Mutex<Vec<PreparedRecord>>,
    finishes: Mutex<Vec<ToolCallOutcome>>,
}

impl TestReviewer {
    fn new(
        generic: Result<ToolDispatchReviewDecision, ToolDispatchReviewError>,
        prepared: Result<ApplyPatchPreparedReviewDecision, ApplyPatchPreparedReviewError>,
    ) -> Self {
        Self {
            generic,
            prepared,
            generic_calls: AtomicUsize::new(0),
            prepared_records: Mutex::new(Vec::new()),
            finishes: Mutex::new(Vec::new()),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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

impl ApplyPatchPreparedReviewContributor for TestReviewer {
    fn review<'a>(
        &'a self,
        input: &'a ApplyPatchPreparedReviewInput<'a>,
    ) -> ApplyPatchPreparedReviewFuture<'a> {
        Box::pin(async move {
            let changes = input
                .action
                .changes
                .iter()
                .map(|change| match change {
                    ApplyPatchPreparedChange::Add { path, content } => RecordedChange::Add {
                        path: (*path).clone(),
                        content: (*content).to_string(),
                    },
                    ApplyPatchPreparedChange::Delete {
                        path,
                        expected_content,
                    } => RecordedChange::Delete {
                        path: (*path).clone(),
                        expected_content: (*expected_content).to_string(),
                    },
                    ApplyPatchPreparedChange::Update {
                        path,
                        move_path,
                        expected_new_content,
                        ..
                    } => RecordedChange::Update {
                        path: (*path).clone(),
                        move_path: move_path.cloned(),
                        expected_new_content: (*expected_new_content).to_string(),
                    },
                })
                .collect();
            lock(&self.prepared_records).push(PreparedRecord {
                approval_requirement: input.approval_requirement,
                cwd: input.action.cwd.clone(),
                changes,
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

fn extensions(reviewer: Arc<TestReviewer>) -> Arc<codex_extension_api::ExtensionRegistry<Config>> {
    let mut extensions = ExtensionRegistryBuilder::<Config>::new();
    extensions.tool_dispatch_review_contributor(reviewer.clone());
    extensions.apply_patch_prepared_review_contributor(reviewer.clone());
    extensions.tool_lifecycle_contributor(reviewer);
    Arc::new(extensions.build())
}

fn disable_hosted_tools(config: &mut Config) {
    config
        .web_search_mode
        .set(WebSearchMode::Disabled)
        .expect("tests must be able to disable hosted web search");
}

async fn start_patch_turn(test: &TestCodex, permission_profile: PermissionProfile) -> Result<()> {
    let (sandbox_policy, permission_profile) =
        turn_permission_fields(permission_profile, test.config.cwd.as_path());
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_continue_preserves_native_approval_before_effect() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let reviewer = Arc::new(TestReviewer::new(
        Ok(ToolDispatchReviewDecision::continue_plain()),
        Ok(ApplyPatchPreparedReviewDecision::continue_plain()),
    ));
    let test = test_codex()
        .with_extensions(extensions(reviewer.clone()))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let effect_path = test.home.path().join("prepared-continue.txt");
    let patch = add_patch(&effect_path.display().to_string(), "approved");
    responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_apply_patch_custom_tool_call("continued-patch", &patch),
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

    start_patch_turn(&test, PermissionProfile::read_only()).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ApplyPatchApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    let EventMsg::ApplyPatchApprovalRequest(approval) = event else {
        panic!("prepared Continue must not bypass native patch approval");
    };
    assert!(!effect_path.exists());
    assert_eq!(
        lock(&reviewer.prepared_records)[0].approval_requirement,
        ApplyPatchPreparedApprovalRequirement::NeedsApproval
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

    assert_eq!(fs::read_to_string(effect_path)?, "approved\n");
    assert_eq!(
        lock(&reviewer.finishes).as_slice(),
        [ToolCallOutcome::Completed { success: true }]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_review_does_not_bind_execution_to_the_verified_state() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let reviewer = Arc::new(TestReviewer::new(
        Ok(ToolDispatchReviewDecision::continue_plain()),
        Ok(ApplyPatchPreparedReviewDecision::continue_plain()),
    ));
    let test = test_codex()
        .with_extensions(extensions(reviewer.clone()))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let path = test.home.path().join("review-race.txt");
    fs::write(&path, "before\n")?;
    let patch = format!(
        "*** Begin Patch\n*** Update File: {}\n@@\n-before\n+after\n*** End Patch\n",
        path.display()
    );
    responses::mount_sse_sequence(
        &server,
        vec![
            responses::sse(vec![
                responses::ev_apply_patch_custom_tool_call("race-patch", &patch),
                responses::ev_completed("response-1"),
            ]),
            responses::sse(vec![
                responses::ev_assistant_message("message-1", "done"),
                responses::ev_completed("response-2"),
            ]),
        ],
    )
    .await;

    start_patch_turn(&test, PermissionProfile::read_only()).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::ApplyPatchApprovalRequest(_))
    })
    .await;
    let EventMsg::ApplyPatchApprovalRequest(approval) = event else {
        unreachable!();
    };
    assert_eq!(
        lock(&reviewer.prepared_records)[0].changes,
        [RecordedChange::Update {
            path: PathUri::from_abs_path(&AbsolutePathBuf::from_absolute_path(path.clone())?),
            move_path: None,
            expected_new_content: "after\n".to_string(),
        }]
    );

    fs::write(&path, "prefix\nbefore\n")?;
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

    assert_eq!(fs::read_to_string(path)?, "prefix\nafter\n");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn add_exact_absence_conflict_preserves_external_writer_after_approval() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let reviewer = Arc::new(TestReviewer::new(
        Ok(ToolDispatchReviewDecision::continue_plain()),
        Ok(ApplyPatchPreparedReviewDecision::continue_plain()),
    ));
    let test = test_codex()
        .with_extensions(extensions(reviewer.clone()))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let path = test.home.path().join("add-race.txt");
    let patch = add_patch(&path.display().to_string(), "reviewed");
    responses::mount_sse_once(
        &server,
        responses::sse(vec![
            responses::ev_apply_patch_custom_tool_call("add-race-patch", &patch),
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

    start_patch_turn(&test, PermissionProfile::read_only()).await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::ApplyPatchApprovalRequest(_))
    })
    .await;
    let EventMsg::ApplyPatchApprovalRequest(approval) = event else {
        unreachable!();
    };
    assert!(!path.exists());
    assert_eq!(
        lock(&reviewer.prepared_records)[0].changes,
        [RecordedChange::Add {
            path: PathUri::from_abs_path(&AbsolutePathBuf::from_absolute_path(path.clone())?),
            content: "reviewed\n".to_string(),
        }]
    );

    fs::write(&path, "external\n")?;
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

    assert_eq!(fs::read_to_string(path)?, "external\n");
    assert_eq!(
        lock(&reviewer.finishes).as_slice(),
        [ToolCallOutcome::ApplyPatchExecutionStopped {
            outcome: ApplyPatchExecutionOutcome::ExpectedStateMismatch,
        }]
    );
    let output = serde_json::to_string(
        &follow_up
            .single_request()
            .custom_tool_call_output("add-race-patch"),
    )?;
    assert!(
        output.contains("expected Add target to be absent"),
        "{output}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_prepared_decisions_block_before_approval_and_effect() -> Result<()> {
    skip_if_no_network!(Ok(()));

    for (decision, outcome, feedback) in [
        (
            Ok(ApplyPatchPreparedReviewDecision::Refuse {
                reason: "prepared target is inadmissible".to_string(),
            }),
            ApplyPatchPreparedReviewOutcome::Refused,
            "prepared apply_patch action was refused",
        ),
        (
            Ok(ApplyPatchPreparedReviewDecision::Indeterminate {
                reason: "prepared state evidence is unresolved".to_string(),
            }),
            ApplyPatchPreparedReviewOutcome::Indeterminate,
            "review was indeterminate",
        ),
        (
            Err(ApplyPatchPreparedReviewError::new(
                "prepared reviewer unavailable",
            )),
            ApplyPatchPreparedReviewOutcome::ReviewerFailed,
            "reviewer failed",
        ),
    ] {
        let server = responses::start_mock_server().await;
        let reviewer = Arc::new(TestReviewer::new(
            Ok(ToolDispatchReviewDecision::continue_plain()),
            decision,
        ));
        let test = test_codex()
            .with_extensions(extensions(reviewer.clone()))
            .with_config(disable_hosted_tools)
            .build_with_auto_env(&server)
            .await?;
        let effect_path = test.home.path().join("prepared-stopped.txt");
        let patch = add_patch(&effect_path.display().to_string(), "blocked");
        responses::mount_sse_once(
            &server,
            responses::sse(vec![
                responses::ev_apply_patch_custom_tool_call("stopped-patch", &patch),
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

        start_patch_turn(&test, PermissionProfile::read_only()).await?;
        let event = wait_for_event(&test.codex, |event| {
            matches!(
                event,
                EventMsg::ApplyPatchApprovalRequest(_) | EventMsg::TurnComplete(_)
            )
        })
        .await;
        assert!(matches!(event, EventMsg::TurnComplete(_)));
        assert!(!effect_path.exists());
        assert_eq!(reviewer.generic_calls.load(Ordering::Relaxed), 1);
        assert_eq!(lock(&reviewer.prepared_records).len(), 1);
        assert_eq!(
            lock(&reviewer.finishes).as_slice(),
            [ToolCallOutcome::ApplyPatchPreparedReviewStopped { outcome }]
        );
        let output = serde_json::to_string(
            &follow_up
                .single_request()
                .custom_tool_call_output("stopped-patch"),
        )?;
        assert!(output.contains(feedback), "{output}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_order_and_prepared_operations_are_exact() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let reviewer = Arc::new(TestReviewer::new(
        Ok(ToolDispatchReviewDecision::continue_plain()),
        Ok(ApplyPatchPreparedReviewDecision::continue_plain()),
    ));
    let test = test_codex()
        .with_extensions(extensions(reviewer.clone()))
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let modified = test.workspace_path("modify.txt");
    let deleted = test.workspace_path("delete.txt");
    let added = test.workspace_path("add.txt");
    fs::write(&modified, "before\n")?;
    fs::write(&deleted, "remove me\n")?;
    let patch = "*** Begin Patch\n*** Update File: modify.txt\n@@\n-before\n+after\n*** Add File: add.txt\n+added\n*** Delete File: delete.txt\n*** End Patch\n";
    responses::mount_sse_sequence(
        &server,
        vec![
            responses::sse(vec![
                responses::ev_apply_patch_custom_tool_call("exact-patch", patch),
                responses::ev_completed("response-1"),
            ]),
            responses::sse(vec![
                responses::ev_assistant_message("message-1", "done"),
                responses::ev_completed("response-2"),
            ]),
        ],
    )
    .await;

    start_patch_turn(&test, PermissionProfile::workspace_write()).await?;
    // The Add hunk cannot use strong publication in the sandboxed first
    // attempt, so the orchestrator requests escalation approval before the
    // unsandboxed alternate attempt.
    let event = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::ApplyPatchApprovalRequest(_))
    })
    .await;
    let EventMsg::ApplyPatchApprovalRequest(approval) = event else {
        unreachable!();
    };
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
    let record = lock(&reviewer.prepared_records)[0].clone();
    assert_eq!(record.cwd, PathUri::from_abs_path(&test.config.cwd));
    assert_eq!(record.changes.len(), 3);
    assert!(record.changes.contains(&RecordedChange::Add {
        path: PathUri::from_abs_path(&AbsolutePathBuf::from_absolute_path(added.clone())?),
        content: "added\n".to_string(),
    }));
    assert!(record.changes.contains(&RecordedChange::Delete {
        path: PathUri::from_abs_path(&AbsolutePathBuf::from_absolute_path(deleted.clone())?),
        expected_content: "remove me\n".to_string(),
    }));
    assert!(record.changes.contains(&RecordedChange::Update {
        path: PathUri::from_abs_path(&AbsolutePathBuf::from_absolute_path(modified.clone())?),
        move_path: None,
        expected_new_content: "after\n".to_string(),
    }));
    assert_eq!(fs::read_to_string(modified)?, "after\n");
    assert_eq!(fs::read_to_string(added)?, "added\n");
    assert!(!deleted.exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generic_refusal_and_invalid_patch_never_reach_prepared_review() -> Result<()> {
    skip_if_no_network!(Ok(()));

    for (generic, patch, expected_finish) in [
        (
            ToolDispatchReviewDecision::Refuse {
                reason: "generic proposal refused".to_string(),
            },
            add_patch("generic-blocked.txt", "blocked"),
            ToolCallOutcome::DispatchReviewStopped {
                outcome: ToolDispatchReviewOutcome::Refused,
            },
        ),
        (
            ToolDispatchReviewDecision::continue_plain(),
            "*** Begin Patch\n*** Update File: missing.txt\n@@\n-before\n+after\n*** End Patch\n"
                .to_string(),
            ToolCallOutcome::Failed {
                handler_executed: true,
            },
        ),
    ] {
        let server = responses::start_mock_server().await;
        let reviewer = Arc::new(TestReviewer::new(
            Ok(generic),
            Ok(ApplyPatchPreparedReviewDecision::continue_plain()),
        ));
        let test = test_codex()
            .with_extensions(extensions(reviewer.clone()))
            .with_config(disable_hosted_tools)
            .build_with_auto_env(&server)
            .await?;
        responses::mount_sse_sequence(
            &server,
            vec![
                responses::sse(vec![
                    responses::ev_apply_patch_custom_tool_call("unprepared-patch", &patch),
                    responses::ev_completed("response-1"),
                ]),
                responses::sse(vec![
                    responses::ev_assistant_message("message-1", "done"),
                    responses::ev_completed("response-2"),
                ]),
            ],
        )
        .await;

        start_patch_turn(&test, PermissionProfile::workspace_write()).await?;
        wait_for_event(&test.codex, |event| {
            matches!(event, EventMsg::TurnComplete(_))
        })
        .await;
        assert_eq!(reviewer.generic_calls.load(Ordering::Relaxed), 1);
        assert!(lock(&reviewer.prepared_records).is_empty());
        assert_eq!(lock(&reviewer.finishes).as_slice(), [expected_finish]);
        assert!(!test.workspace_path("generic-blocked.txt").exists());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_prepared_reviewer_preserves_apply_patch_behavior() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let test = test_codex()
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let patch = add_patch("no-reviewer.txt", "unchanged path");
    responses::mount_sse_sequence(
        &server,
        vec![
            responses::sse(vec![
                responses::ev_apply_patch_custom_tool_call("no-reviewer-patch", &patch),
                responses::ev_completed("response-1"),
            ]),
            responses::sse(vec![
                responses::ev_assistant_message("message-1", "done"),
                responses::ev_completed("response-2"),
            ]),
        ],
    )
    .await;

    start_patch_turn(&test, PermissionProfile::workspace_write()).await?;
    // The sandboxed first attempt cannot provide strong complete-file
    // publication, so the orchestrator requests escalation approval before
    // the policy-permitted unsandboxed attempt. The destination must remain
    // absent while that approval is pending.
    let event = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::ApplyPatchApprovalRequest(_))
    })
    .await;
    let EventMsg::ApplyPatchApprovalRequest(approval) = event else {
        unreachable!();
    };
    assert!(!test.workspace_path("no-reviewer.txt").exists());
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
    assert_eq!(
        fs::read_to_string(test.workspace_path("no-reviewer.txt"))?,
        "unchanged path\n"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn capability_unavailable_without_permitted_alternate_fails_without_mutation() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = responses::start_mock_server().await;
    let test = test_codex()
        .with_config(disable_hosted_tools)
        .build_with_auto_env(&server)
        .await?;
    let patch = add_patch("never-escalate.txt", "must not land");
    let mock = responses::mount_sse_sequence(
        &server,
        vec![
            responses::sse(vec![
                responses::ev_apply_patch_custom_tool_call("never-escalate-patch", &patch),
                responses::ev_completed("response-1"),
            ]),
            responses::sse(vec![
                responses::ev_assistant_message("message-1", "done"),
                responses::ev_completed("response-2"),
            ]),
        ],
    )
    .await;

    // Under `Never`, no escalation approval may be requested, so a sandboxed
    // attempt that cannot provide strong complete-file publication must fail
    // explicitly instead of relaxing the sandbox or falling back to the
    // weaker exact-absence creation.
    let (sandbox_policy, permission_profile) = turn_permission_fields(
        PermissionProfile::workspace_write(),
        test.config.cwd.as_path(),
    );
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "apply the patch".to_string(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                approval_policy: Some(AskForApproval::Never),
                sandbox_policy: Some(sandbox_policy),
                permission_profile,
                ..Default::default()
            }),
        )
        .await?;
    let event = wait_for_event(&test.codex, |event| {
        matches!(
            event,
            EventMsg::ApplyPatchApprovalRequest(_) | EventMsg::TurnComplete(_)
        )
    })
    .await;
    assert!(
        matches!(event, EventMsg::TurnComplete(_)),
        "capability-unavailable must not request escalation approval under Never"
    );
    assert!(!test.workspace_path("never-escalate.txt").exists());
    let output = mock.requests()[1].custom_tool_call_output("never-escalate-patch");
    let output_text = output["output"].as_str().unwrap_or_default();
    assert!(
        output_text.contains("atomic complete-file publication"),
        "model-facing failure should name the missing capability, got: {output_text}"
    );
    Ok(())
}
