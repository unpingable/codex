//! Extension contributor that delegates all three review stages to a local
//! external reviewer daemon.
//!
//! The contributor is decision-only: it transports the exact review
//! occurrence to the daemon and maps the typed verdict back. `Continue` from
//! the daemon permits normal Codex handling to continue; it never grants
//! native approval. Transport and protocol failures become the family error
//! type, which the host surfaces as `ReviewerFailed` and stops fail-closed.

use std::sync::Arc;

use codex_extension_api::ApplyPatchPreparedReviewContributor;
use codex_extension_api::ApplyPatchPreparedReviewDecision;
use codex_extension_api::ApplyPatchPreparedReviewError;
use codex_extension_api::ApplyPatchPreparedReviewFuture;
use codex_extension_api::ApplyPatchPreparedReviewInput;
use codex_extension_api::ApplyPatchPreparedUpdateMode;
use codex_extension_api::ExtensionData;
use codex_extension_api::ExtensionFuture;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::McpPreparedReviewContributor;
use codex_extension_api::McpPreparedReviewDecision;
use codex_extension_api::McpPreparedReviewError;
use codex_extension_api::McpPreparedReviewFuture;
use codex_extension_api::McpPreparedReviewInput;
use codex_extension_api::ThreadLifecycleContributor;
use codex_extension_api::ThreadStartInput;
use codex_extension_api::ToolDispatchReviewContributor;
use codex_extension_api::ToolDispatchReviewDecision;
use codex_extension_api::ToolDispatchReviewError;
use codex_extension_api::ToolDispatchReviewFuture;
use codex_extension_api::ToolDispatchReviewInput;
use codex_extension_api::ToolDispatchReviewSource;
use codex_tools::ToolPayload;

use crate::client::ExternalReviewerClient;
use crate::client::ExternalReviewerConfig;
use crate::client::ReviewTransportError;
use crate::client::ReviewVerdict;
use crate::protocol::EnvironmentStateV1;
use crate::protocol::GenericToolProposalV1;
use crate::protocol::McpToolAnnotationsV1;
use crate::protocol::PatchApprovalRequirementV1;
use crate::protocol::PatchUpdateModeV1;
use crate::protocol::PreparedApplyPatchV1;
use crate::protocol::PreparedMcpCallV1;
use crate::protocol::PreparedPatchChangeV1;
use crate::protocol::ReviewAction;
use crate::protocol::ReviewEnvironmentV1;
use crate::protocol::ReviewOccurrence;
use crate::protocol::ReviewStage;
use crate::protocol::ToolCallSourceV1;
use crate::protocol::ToolPayloadV1;

/// Reviewer config resolved for one thread, seeded at thread start.
struct ResolvedExternalReviewer(Option<ExternalReviewerConfig>);

/// Resolves the external reviewer endpoint from the host config at thread
/// start; `None` disables external review for that thread.
type ConfigResolver<C> = Arc<dyn Fn(&C) -> Option<ExternalReviewerConfig> + Send + Sync>;

enum ConfigSource<C: Sync> {
    /// Resolve the reviewer config from the thread's current host config.
    PerThread(ConfigResolver<C>),
    /// One fixed configuration, independent of host config. Used by tests and
    /// by hosts that resolve config at install time.
    Fixed(ExternalReviewerConfig),
}

/// One reviewer extension implementing every review stage over one transport.
pub struct ExternalReviewer<C: Sync> {
    source: ConfigSource<C>,
}

impl<C: Sync> ExternalReviewer<C> {
    /// Creates a reviewer with a fixed endpoint configuration.
    pub fn fixed(config: ExternalReviewerConfig) -> Self {
        Self {
            source: ConfigSource::Fixed(config),
        }
    }

    fn config_for(&self, thread_store: &ExtensionData) -> Option<ExternalReviewerConfig> {
        match &self.source {
            ConfigSource::Fixed(config) => Some(config.clone()),
            ConfigSource::PerThread(_) => thread_store
                .get::<ResolvedExternalReviewer>()
                .and_then(|resolved| resolved.0.clone()),
        }
    }

    async fn review(
        &self,
        thread_store: &ExtensionData,
        occurrence: ReviewOccurrence,
        action: ReviewAction,
    ) -> Result<ReviewVerdict, ReviewTransportError> {
        let Some(config) = self.config_for(thread_store) else {
            // External review is not enabled for this thread; preserve the
            // behavior of having no reviewer at all.
            return Ok(ReviewVerdict::Continue {
                admissibility: None,
            });
        };
        ExternalReviewerClient::new(config)
            .review(occurrence, action)
            .await
    }
}

impl<C: Sync> ThreadLifecycleContributor<C> for ExternalReviewer<C> {
    fn on_thread_start<'a>(&'a self, input: ThreadStartInput<'a, C>) -> ExtensionFuture<'a, ()> {
        Box::pin(async move {
            if let ConfigSource::PerThread(resolve) = &self.source {
                input
                    .thread_store
                    .insert(ResolvedExternalReviewer(resolve(input.config)));
            }
        })
    }
}

impl<C: Sync> ToolDispatchReviewContributor for ExternalReviewer<C> {
    fn review<'a>(
        &'a self,
        input: &'a ToolDispatchReviewInput<'a>,
    ) -> ToolDispatchReviewFuture<'a> {
        Box::pin(async move {
            let occurrence = occurrence(
                input.session_id,
                input.thread_id,
                input.turn_id,
                input.call_id,
                ReviewStage::GenericToolProposal,
            );
            let payload = match input.payload {
                ToolPayload::Function { arguments } => ToolPayloadV1::Function {
                    arguments: arguments.clone(),
                },
                ToolPayload::ToolSearch { arguments } => ToolPayloadV1::ToolSearch {
                    arguments: serde_json::to_value(arguments).unwrap_or(serde_json::Value::Null),
                },
                ToolPayload::Custom { input } => ToolPayloadV1::Custom {
                    input: input.clone(),
                },
            };
            let action = ReviewAction::GenericToolProposal(GenericToolProposalV1 {
                tool_name: input.tool_name.to_string(),
                source: match &input.source {
                    ToolDispatchReviewSource::Direct => ToolCallSourceV1::Direct,
                    ToolDispatchReviewSource::DirectPlaintextMessage => {
                        ToolCallSourceV1::DirectPlaintextMessage
                    }
                    ToolDispatchReviewSource::CodeMode {
                        cell_id,
                        runtime_tool_call_id,
                    } => ToolCallSourceV1::CodeMode {
                        cell_id: cell_id.clone(),
                        runtime_tool_call_id: runtime_tool_call_id.clone(),
                    },
                },
                payload,
                permission_profile: serde_json::to_value(input.permission_profile)
                    .unwrap_or(serde_json::Value::Null),
                environments: input
                    .environments
                    .iter()
                    .map(|environment| ReviewEnvironmentV1 {
                        environment_id: environment.environment_id.to_string(),
                        cwd: environment.cwd.to_string(),
                        state: match environment.state {
                            codex_extension_api::ToolDispatchEnvironmentState::Ready => {
                                EnvironmentStateV1::Ready
                            }
                            codex_extension_api::ToolDispatchEnvironmentState::Starting => {
                                EnvironmentStateV1::Starting
                            }
                        },
                    })
                    .collect(),
            });
            match self.review(input.thread_store, occurrence, action).await {
                Ok(ReviewVerdict::Continue { admissibility }) => {
                    Ok(ToolDispatchReviewDecision::Continue { admissibility })
                }
                Ok(ReviewVerdict::Refuse { reason }) => {
                    Ok(ToolDispatchReviewDecision::Refuse { reason })
                }
                Ok(ReviewVerdict::Indeterminate { reason }) => {
                    Ok(ToolDispatchReviewDecision::Indeterminate { reason })
                }
                Err(error) => Err(ToolDispatchReviewError::new(format!(
                    "external reviewer transport failed: {}",
                    error.message()
                ))),
            }
        })
    }
}

impl<C: Sync> ApplyPatchPreparedReviewContributor for ExternalReviewer<C> {
    fn review<'a>(
        &'a self,
        input: &'a ApplyPatchPreparedReviewInput<'a>,
    ) -> ApplyPatchPreparedReviewFuture<'a> {
        Box::pin(async move {
            let occurrence = occurrence(
                input.session_id,
                input.thread_id,
                input.turn_id,
                input.call_id,
                ReviewStage::PreparedApplyPatch,
            );
            let action = ReviewAction::PreparedApplyPatch(PreparedApplyPatchV1 {
                tool_name: input.tool_name.to_string(),
                environment_id: input.environment_id.to_string(),
                cwd: input.action.cwd.to_string(),
                permission_profile: serde_json::to_value(input.permission_profile)
                    .unwrap_or(serde_json::Value::Null),
                approval_requirement: match input.approval_requirement {
                    codex_extension_api::ApplyPatchPreparedApprovalRequirement::Skip => {
                        PatchApprovalRequirementV1::Skip
                    }
                    codex_extension_api::ApplyPatchPreparedApprovalRequirement::NeedsApproval => {
                        PatchApprovalRequirementV1::NeedsApproval
                    }
                    codex_extension_api::ApplyPatchPreparedApprovalRequirement::Forbidden => {
                        PatchApprovalRequirementV1::Forbidden
                    }
                },
                permissions_preapproved: input.permissions_preapproved,
                update_mode: match input.action.update_mode {
                    ApplyPatchPreparedUpdateMode::NormalizeToLf => PatchUpdateModeV1::NormalizeToLf,
                    ApplyPatchPreparedUpdateMode::PreserveLineEndings => {
                        PatchUpdateModeV1::PreserveLineEndings
                    }
                },
                changes: input
                    .action
                    .changes
                    .iter()
                    .map(|change| match change {
                        codex_extension_api::ApplyPatchPreparedChange::Add { path, content } => {
                            PreparedPatchChangeV1::Add {
                                path: path.to_string(),
                                content: (*content).to_string(),
                            }
                        }
                        codex_extension_api::ApplyPatchPreparedChange::Delete {
                            path,
                            expected_content,
                        } => PreparedPatchChangeV1::Delete {
                            path: path.to_string(),
                            expected_content: (*expected_content).to_string(),
                        },
                        codex_extension_api::ApplyPatchPreparedChange::Update {
                            path,
                            move_path,
                            unified_diff,
                            expected_new_content,
                        } => PreparedPatchChangeV1::Update {
                            path: path.to_string(),
                            move_path: move_path.map(ToString::to_string),
                            unified_diff: (*unified_diff).to_string(),
                            expected_new_content: (*expected_new_content).to_string(),
                        },
                    })
                    .collect(),
            });
            match self.review(input.thread_store, occurrence, action).await {
                Ok(ReviewVerdict::Continue { admissibility }) => {
                    Ok(ApplyPatchPreparedReviewDecision::Continue { admissibility })
                }
                Ok(ReviewVerdict::Refuse { reason }) => {
                    Ok(ApplyPatchPreparedReviewDecision::Refuse { reason })
                }
                Ok(ReviewVerdict::Indeterminate { reason }) => {
                    Ok(ApplyPatchPreparedReviewDecision::Indeterminate { reason })
                }
                Err(error) => Err(ApplyPatchPreparedReviewError::new(format!(
                    "external reviewer transport failed: {}",
                    error.message()
                ))),
            }
        })
    }
}

impl<C: Sync> McpPreparedReviewContributor for ExternalReviewer<C> {
    fn review<'a>(&'a self, input: &'a McpPreparedReviewInput<'a>) -> McpPreparedReviewFuture<'a> {
        Box::pin(async move {
            let occurrence = occurrence(
                input.session_id,
                input.thread_id,
                input.turn_id,
                input.call_id,
                ReviewStage::PreparedMcpCall,
            );
            let action = ReviewAction::PreparedMcpCall(PreparedMcpCallV1 {
                tool_name: input.tool_name.to_string(),
                approval_mode: input.approval_mode,
                permission_profile: serde_json::to_value(input.permission_profile)
                    .unwrap_or(serde_json::Value::Null),
                server: input.action.server.to_string(),
                tool: input.action.tool.to_string(),
                server_origin: input.action.server_origin.map(ToString::to_string),
                environment_id: input.action.environment_id.to_string(),
                connector_id: input.action.connector_id.map(ToString::to_string),
                connector_name: input.action.connector_name.map(ToString::to_string),
                connected_account_email: input
                    .action
                    .connected_account_email
                    .map(ToString::to_string),
                plugin_id: input.action.plugin_id.map(ToString::to_string),
                annotations: McpToolAnnotationsV1 {
                    read_only_hint: input.action.annotations.read_only_hint,
                    destructive_hint: input.action.annotations.destructive_hint,
                    open_world_hint: input.action.annotations.open_world_hint,
                },
                arguments: input.action.arguments.cloned(),
                openai_file_params: input.action.openai_file_params.cloned(),
            });
            match self.review(input.thread_store, occurrence, action).await {
                Ok(ReviewVerdict::Continue { admissibility }) => {
                    Ok(McpPreparedReviewDecision::Continue { admissibility })
                }
                Ok(ReviewVerdict::Refuse { reason }) => {
                    Ok(McpPreparedReviewDecision::Refuse { reason })
                }
                Ok(ReviewVerdict::Indeterminate { reason }) => {
                    Ok(McpPreparedReviewDecision::Indeterminate { reason })
                }
                Err(error) => Err(McpPreparedReviewError::new(format!(
                    "external reviewer transport failed: {}",
                    error.message()
                ))),
            }
        })
    }
}

fn occurrence(
    session_id: &str,
    thread_id: &str,
    turn_id: &str,
    call_id: &str,
    stage: ReviewStage,
) -> ReviewOccurrence {
    ReviewOccurrence {
        session_id: session_id.to_string(),
        thread_id: thread_id.to_string(),
        turn_id: turn_id.to_string(),
        call_id: call_id.to_string(),
        stage,
    }
}

/// Builds the exact owned generic action observed by a dispatch reviewer.
pub fn generic_authorization_continuation(
    input: &ToolDispatchReviewInput<'_>,
    admissibility: codex_extension_api::AdmissibilityReceiptV1,
) -> crate::ExactAuthorizationContinuationV1 {
    let payload = match input.payload {
        ToolPayload::Function { arguments } => ToolPayloadV1::Function {
            arguments: arguments.clone(),
        },
        ToolPayload::ToolSearch { arguments } => ToolPayloadV1::ToolSearch {
            arguments: serde_json::to_value(arguments).unwrap_or(serde_json::Value::Null),
        },
        ToolPayload::Custom { input } => ToolPayloadV1::Custom {
            input: input.clone(),
        },
    };
    crate::ExactAuthorizationContinuationV1 {
        occurrence: occurrence(
            input.session_id,
            input.thread_id,
            input.turn_id,
            input.call_id,
            ReviewStage::GenericToolProposal,
        ),
        action: ReviewAction::GenericToolProposal(GenericToolProposalV1 {
            tool_name: input.tool_name.to_string(),
            source: match &input.source {
                ToolDispatchReviewSource::Direct => ToolCallSourceV1::Direct,
                ToolDispatchReviewSource::DirectPlaintextMessage => {
                    ToolCallSourceV1::DirectPlaintextMessage
                }
                ToolDispatchReviewSource::CodeMode {
                    cell_id,
                    runtime_tool_call_id,
                } => ToolCallSourceV1::CodeMode {
                    cell_id: cell_id.clone(),
                    runtime_tool_call_id: runtime_tool_call_id.clone(),
                },
            },
            payload,
            permission_profile: serde_json::to_value(input.permission_profile)
                .unwrap_or(serde_json::Value::Null),
            environments: input
                .environments
                .iter()
                .map(|environment| ReviewEnvironmentV1 {
                    environment_id: environment.environment_id.to_string(),
                    cwd: environment.cwd.to_string(),
                    state: match environment.state {
                        codex_extension_api::ToolDispatchEnvironmentState::Ready => {
                            EnvironmentStateV1::Ready
                        }
                        codex_extension_api::ToolDispatchEnvironmentState::Starting => {
                            EnvironmentStateV1::Starting
                        }
                    },
                })
                .collect(),
        }),
        admissibility,
    }
}

/// Builds the exact owned prepared-patch action observed by its reviewer.
pub fn apply_patch_authorization_continuation(
    input: &ApplyPatchPreparedReviewInput<'_>,
    admissibility: codex_extension_api::AdmissibilityReceiptV1,
) -> crate::ExactAuthorizationContinuationV1 {
    crate::ExactAuthorizationContinuationV1 {
        occurrence: occurrence(
            input.session_id,
            input.thread_id,
            input.turn_id,
            input.call_id,
            ReviewStage::PreparedApplyPatch,
        ),
        action: ReviewAction::PreparedApplyPatch(PreparedApplyPatchV1 {
            tool_name: input.tool_name.to_string(),
            environment_id: input.environment_id.to_string(),
            cwd: input.action.cwd.to_string(),
            permission_profile: serde_json::to_value(input.permission_profile)
                .unwrap_or(serde_json::Value::Null),
            approval_requirement: match input.approval_requirement {
                codex_extension_api::ApplyPatchPreparedApprovalRequirement::Skip => {
                    PatchApprovalRequirementV1::Skip
                }
                codex_extension_api::ApplyPatchPreparedApprovalRequirement::NeedsApproval => {
                    PatchApprovalRequirementV1::NeedsApproval
                }
                codex_extension_api::ApplyPatchPreparedApprovalRequirement::Forbidden => {
                    PatchApprovalRequirementV1::Forbidden
                }
            },
            permissions_preapproved: input.permissions_preapproved,
            update_mode: match input.action.update_mode {
                ApplyPatchPreparedUpdateMode::NormalizeToLf => PatchUpdateModeV1::NormalizeToLf,
                ApplyPatchPreparedUpdateMode::PreserveLineEndings => {
                    PatchUpdateModeV1::PreserveLineEndings
                }
            },
            changes: input
                .action
                .changes
                .iter()
                .map(|change| match change {
                    codex_extension_api::ApplyPatchPreparedChange::Add { path, content } => {
                        PreparedPatchChangeV1::Add {
                            path: path.to_string(),
                            content: (*content).to_string(),
                        }
                    }
                    codex_extension_api::ApplyPatchPreparedChange::Delete {
                        path,
                        expected_content,
                    } => PreparedPatchChangeV1::Delete {
                        path: path.to_string(),
                        expected_content: (*expected_content).to_string(),
                    },
                    codex_extension_api::ApplyPatchPreparedChange::Update {
                        path,
                        move_path,
                        unified_diff,
                        expected_new_content,
                    } => PreparedPatchChangeV1::Update {
                        path: path.to_string(),
                        move_path: move_path.map(ToString::to_string),
                        unified_diff: (*unified_diff).to_string(),
                        expected_new_content: (*expected_new_content).to_string(),
                    },
                })
                .collect(),
        }),
        admissibility,
    }
}

/// Builds the exact owned prepared-MCP action observed by its reviewer.
pub fn mcp_authorization_continuation(
    input: &McpPreparedReviewInput<'_>,
    admissibility: codex_extension_api::AdmissibilityReceiptV1,
) -> crate::ExactAuthorizationContinuationV1 {
    crate::ExactAuthorizationContinuationV1 {
        occurrence: occurrence(
            input.session_id,
            input.thread_id,
            input.turn_id,
            input.call_id,
            ReviewStage::PreparedMcpCall,
        ),
        action: ReviewAction::PreparedMcpCall(PreparedMcpCallV1 {
            tool_name: input.tool_name.to_string(),
            approval_mode: input.approval_mode,
            permission_profile: serde_json::to_value(input.permission_profile)
                .unwrap_or(serde_json::Value::Null),
            server: input.action.server.to_string(),
            tool: input.action.tool.to_string(),
            server_origin: input.action.server_origin.map(ToString::to_string),
            environment_id: input.action.environment_id.to_string(),
            connector_id: input.action.connector_id.map(ToString::to_string),
            connector_name: input.action.connector_name.map(ToString::to_string),
            connected_account_email: input
                .action
                .connected_account_email
                .map(ToString::to_string),
            plugin_id: input.action.plugin_id.map(ToString::to_string),
            annotations: McpToolAnnotationsV1 {
                read_only_hint: input.action.annotations.read_only_hint,
                destructive_hint: input.action.annotations.destructive_hint,
                open_world_hint: input.action.annotations.open_world_hint,
            },
            arguments: input.action.arguments.cloned(),
            openai_file_params: input.action.openai_file_params.cloned(),
        }),
        admissibility,
    }
}

/// Installs the external reviewer into the extension registry.
///
/// `resolve` runs at each thread start; returning `None` disables external
/// review for that thread and preserves the behavior of having no reviewer.
/// When a reviewer is configured, transport failure fails the occurrence
/// closed as `ReviewerFailed`.
pub fn install<C: Sync + 'static>(
    registry: &mut ExtensionRegistryBuilder<C>,
    resolve: impl Fn(&C) -> Option<ExternalReviewerConfig> + Send + Sync + 'static,
) {
    let reviewer = Arc::new(ExternalReviewer {
        source: ConfigSource::PerThread(Arc::new(resolve)),
    });
    registry.thread_lifecycle_contributor(reviewer.clone());
    registry.tool_dispatch_review_contributor(reviewer.clone());
    registry.apply_patch_prepared_review_contributor(reviewer.clone());
    registry.mcp_prepared_review_contributor(reviewer);
}
