use codex_apply_patch::ApplyPatchAction;
use codex_apply_patch::ApplyPatchFileChange;
use codex_apply_patch::ApplyPatchFileUpdateMode;
use codex_extension_api::ApplyPatchPreparedAction;
use codex_extension_api::ApplyPatchPreparedApprovalRequirement;
use codex_extension_api::ApplyPatchPreparedChange;
use codex_extension_api::ApplyPatchPreparedReviewDecision;
use codex_extension_api::ApplyPatchPreparedReviewInput;
use codex_extension_api::ApplyPatchPreparedReviewOutcome;
use codex_extension_api::ApplyPatchPreparedUpdateMode;
use codex_external_reviewer::ExactAuthorizationContinuationV1;
use codex_external_reviewer::apply_patch_authorization_continuation;
use codex_protocol::models::AdditionalPermissionProfile;
use codex_utils_string::truncate_middle_with_token_budget;

use crate::session::turn_context::TurnEnvironment;
use crate::tools::sandboxing::ExecApprovalRequirement;
use crate::tools::sandboxing::ToolCtx;

const MODEL_FEEDBACK_MAX_TOKENS: usize = 1_000;

pub(crate) enum ApplyPatchPreparedReviewStop {
    Refused { reason: String },
    Indeterminate { reason: String },
    ReviewerFailed { message: String },
}

impl ApplyPatchPreparedReviewStop {
    pub(crate) fn outcome(&self) -> ApplyPatchPreparedReviewOutcome {
        match self {
            Self::Refused { .. } => ApplyPatchPreparedReviewOutcome::Refused,
            Self::Indeterminate { .. } => ApplyPatchPreparedReviewOutcome::Indeterminate,
            Self::ReviewerFailed { .. } => ApplyPatchPreparedReviewOutcome::ReviewerFailed,
        }
    }

    pub(crate) fn model_feedback(&self) -> String {
        let feedback = match self {
            Self::Refused { reason } => {
                format!(
                    "The prepared apply_patch action was refused by the configured reviewer: {reason}"
                )
            }
            Self::Indeterminate { reason } => format!(
                "Prepared apply_patch review was indeterminate and the patch was not executed: {reason}"
            ),
            Self::ReviewerFailed { message } => format!(
                "The configured prepared apply_patch reviewer failed and the patch was not executed: {message}"
            ),
        };
        truncate_middle_with_token_budget(&feedback, MODEL_FEEDBACK_MAX_TOKENS).0
    }
}

pub(crate) async fn review_prepared_apply_patch(
    tool_ctx: &ToolCtx,
    environment: &TurnEnvironment,
    action: &ApplyPatchAction,
    approval_requirement: &ExecApprovalRequirement,
    additional_permissions: Option<&AdditionalPermissionProfile>,
    permissions_preapproved: bool,
) -> Result<Option<ExactAuthorizationContinuationV1>, ApplyPatchPreparedReviewStop> {
    let extensions = &tool_ctx.session.services.extensions;
    if !extensions.has_apply_patch_prepared_review_contributors() {
        return Ok(None);
    }

    let mut entries = action.changes().iter().collect::<Vec<_>>();
    entries.sort_by_key(|(path, _)| path.to_string());
    let changes = entries
        .into_iter()
        .map(|(path, change)| match change {
            ApplyPatchFileChange::Add { content } => {
                ApplyPatchPreparedChange::Add { path, content }
            }
            ApplyPatchFileChange::Delete { content } => ApplyPatchPreparedChange::Delete {
                path,
                expected_content: content,
            },
            ApplyPatchFileChange::Update {
                unified_diff,
                move_path,
                new_content,
            } => ApplyPatchPreparedChange::Update {
                path,
                move_path: move_path.as_ref(),
                unified_diff,
                expected_new_content: new_content,
            },
        })
        .collect::<Vec<_>>();
    let session_id = tool_ctx.session.session_id().to_string();
    let thread_id = tool_ctx.session.thread_id().to_string();
    let input = ApplyPatchPreparedReviewInput {
        session_store: &tool_ctx.session.services.session_extension_data,
        thread_store: &tool_ctx.session.services.thread_extension_data,
        turn_store: tool_ctx.step_context.turn.extension_data.as_ref(),
        session_id: &session_id,
        thread_id: &thread_id,
        turn_id: tool_ctx.step_context.turn.sub_id.as_str(),
        call_id: &tool_ctx.call_id,
        tool_name: &tool_ctx.tool_name,
        environment_id: &environment.selection.environment_id,
        permission_profile: environment.permission_profile(),
        additional_permissions,
        permissions_preapproved,
        approval_requirement: match approval_requirement {
            ExecApprovalRequirement::Skip { .. } => ApplyPatchPreparedApprovalRequirement::Skip,
            ExecApprovalRequirement::NeedsApproval { .. } => {
                ApplyPatchPreparedApprovalRequirement::NeedsApproval
            }
            ExecApprovalRequirement::Forbidden { .. } => {
                ApplyPatchPreparedApprovalRequirement::Forbidden
            }
        },
        action: ApplyPatchPreparedAction {
            patch: &action.patch,
            cwd: &action.cwd,
            changes: &changes,
            update_mode: match action.update_file_mode() {
                ApplyPatchFileUpdateMode::NormalizeToLf => {
                    ApplyPatchPreparedUpdateMode::NormalizeToLf
                }
                ApplyPatchFileUpdateMode::PreserveLineEndings => {
                    ApplyPatchPreparedUpdateMode::PreserveLineEndings
                }
            },
        },
    };

    match extensions.review_prepared_apply_patch(&input).await {
        Ok(ApplyPatchPreparedReviewDecision::Continue { admissibility }) => Ok(
            admissibility.map(|receipt| apply_patch_authorization_continuation(&input, receipt))
        ),
        Ok(ApplyPatchPreparedReviewDecision::Refuse { reason }) => {
            Err(ApplyPatchPreparedReviewStop::Refused { reason })
        }
        Ok(ApplyPatchPreparedReviewDecision::Indeterminate { reason }) => {
            Err(ApplyPatchPreparedReviewStop::Indeterminate { reason })
        }
        Err(error) => Err(ApplyPatchPreparedReviewStop::ReviewerFailed {
            message: error.message().to_string(),
        }),
    }
}
