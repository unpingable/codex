use codex_extension_api::ToolDispatchEnvironment;
use codex_extension_api::ToolDispatchEnvironmentState;
use codex_extension_api::ToolDispatchReviewDecision;
use codex_extension_api::ToolDispatchReviewInput;
use codex_extension_api::ToolDispatchReviewOutcome;
use codex_extension_api::ToolDispatchReviewSource;
use codex_external_reviewer::ExactAuthorizationContinuationV1;
use codex_external_reviewer::generic_authorization_continuation;
use codex_protocol::models::PermissionProfile;
use codex_utils_string::truncate_middle_with_token_budget;

use crate::tools::context::ToolInvocation;

const MODEL_FEEDBACK_MAX_TOKENS: usize = 1_000;

pub(crate) enum DispatchReviewStop {
    Refused { reason: String },
    Indeterminate { reason: String },
    ReviewerFailed { message: String },
}

impl DispatchReviewStop {
    pub(crate) fn outcome(&self) -> ToolDispatchReviewOutcome {
        match self {
            Self::Refused { .. } => ToolDispatchReviewOutcome::Refused,
            Self::Indeterminate { .. } => ToolDispatchReviewOutcome::Indeterminate,
            Self::ReviewerFailed { .. } => ToolDispatchReviewOutcome::ReviewerFailed,
        }
    }

    pub(crate) fn model_feedback(&self) -> String {
        let feedback = match self {
            Self::Refused { reason } => {
                format!("Tool dispatch was refused by the configured reviewer: {reason}")
            }
            Self::Indeterminate { reason } => format!(
                "Tool dispatch review was indeterminate and the action was not executed: {reason}"
            ),
            Self::ReviewerFailed { message } => format!(
                "The configured tool dispatch reviewer failed and the action was not executed: {message}"
            ),
        };
        truncate_middle_with_token_budget(&feedback, MODEL_FEEDBACK_MAX_TOKENS).0
    }
}

pub(crate) async fn review_tool_dispatch(
    invocation: &ToolInvocation,
    permission_profile: &PermissionProfile,
) -> Result<Option<ExactAuthorizationContinuationV1>, DispatchReviewStop> {
    let extensions = &invocation.session.services.extensions;
    if !extensions.has_tool_dispatch_review_contributors() {
        return Ok(None);
    }
    let session_id = invocation.session.session_id().to_string();
    let thread_id = invocation.session.thread_id().to_string();
    let environments = invocation
        .step_context
        .environments
        .turn_environments()
        .map(|environment| ToolDispatchEnvironment {
            environment_id: &environment.selection.environment_id,
            cwd: environment.cwd(),
            state: ToolDispatchEnvironmentState::Ready,
        })
        .chain(
            invocation
                .step_context
                .environments
                .starting()
                .map(|environment| ToolDispatchEnvironment {
                    environment_id: &environment.selection.environment_id,
                    cwd: &environment.selection.cwd,
                    state: ToolDispatchEnvironmentState::Starting,
                }),
        )
        .collect::<Vec<_>>();
    let input = ToolDispatchReviewInput {
        session_store: &invocation.session.services.session_extension_data,
        thread_store: &invocation.session.services.thread_extension_data,
        turn_store: invocation.turn.extension_data.as_ref(),
        session_id: &session_id,
        thread_id: &thread_id,
        turn_id: invocation.turn.sub_id.as_str(),
        call_id: invocation.call_id.as_str(),
        tool_name: &invocation.tool_name,
        payload: &invocation.payload,
        source: match &invocation.source {
            crate::tools::context::ToolCallSource::Direct => ToolDispatchReviewSource::Direct,
            crate::tools::context::ToolCallSource::DirectPlaintextMessage => {
                ToolDispatchReviewSource::DirectPlaintextMessage
            }
            crate::tools::context::ToolCallSource::CodeMode {
                cell_id,
                runtime_tool_call_id,
            } => ToolDispatchReviewSource::CodeMode {
                cell_id: cell_id.clone(),
                runtime_tool_call_id: runtime_tool_call_id.clone(),
            },
        },
        permission_profile,
        environments: &environments,
    };

    match extensions.review_tool_dispatch(&input).await {
        Ok(ToolDispatchReviewDecision::Continue { admissibility }) => {
            Ok(admissibility.map(|receipt| generic_authorization_continuation(&input, receipt)))
        }
        Ok(ToolDispatchReviewDecision::Refuse { reason }) => {
            Err(DispatchReviewStop::Refused { reason })
        }
        Ok(ToolDispatchReviewDecision::Indeterminate { reason }) => {
            Err(DispatchReviewStop::Indeterminate { reason })
        }
        Err(error) => Err(DispatchReviewStop::ReviewerFailed {
            message: error.message().to_string(),
        }),
    }
}
