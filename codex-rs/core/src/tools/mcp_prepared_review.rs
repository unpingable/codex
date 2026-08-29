use codex_config::types::AppToolApproval;
use codex_extension_api::McpPreparedAction;
use codex_extension_api::McpPreparedReviewDecision;
use codex_extension_api::McpPreparedReviewInput;
use codex_extension_api::McpPreparedReviewOutcome;
use codex_extension_api::McpPreparedToolAnnotations;
use codex_external_reviewer::ExactAuthorizationContinuationV1;
use codex_external_reviewer::mcp_authorization_continuation;
use codex_mcp::PreparedMcpCall;
use codex_protocol::protocol::McpInvocation;
use codex_tools::ToolName;
use codex_utils_string::truncate_middle_with_token_budget;

use crate::mcp_tool_call::McpToolApprovalMetadata;
use crate::session::session::Session;
use crate::session::step_context::StepContext;

const MODEL_FEEDBACK_MAX_TOKENS: usize = 1_000;

pub(crate) enum McpPreparedReviewStop {
    Refused { reason: String },
    Indeterminate { reason: String },
    ReviewerFailed { message: String },
    Authorization(crate::tools::authorization_continuation::AuthorizationGateStop),
}

impl McpPreparedReviewStop {
    pub(crate) fn outcome(&self) -> McpPreparedReviewOutcome {
        match self {
            Self::Refused { .. } => McpPreparedReviewOutcome::Refused,
            Self::Indeterminate { .. } => McpPreparedReviewOutcome::Indeterminate,
            Self::ReviewerFailed { .. } => McpPreparedReviewOutcome::ReviewerFailed,
            Self::Authorization(_) => McpPreparedReviewOutcome::ReviewerFailed,
        }
    }

    pub(crate) fn model_feedback(&self) -> String {
        let feedback = match self {
            Self::Refused { reason } => {
                format!(
                    "The prepared MCP tool call was refused by the configured reviewer: {reason}"
                )
            }
            Self::Indeterminate { reason } => format!(
                "Prepared MCP tool call review was indeterminate and the call was not executed: {reason}"
            ),
            Self::ReviewerFailed { message } => format!(
                "The configured prepared MCP tool call reviewer failed and the call was not executed: {message}"
            ),
            Self::Authorization(stop) => stop.model_feedback(),
        };
        truncate_middle_with_token_budget(&feedback, MODEL_FEEDBACK_MAX_TOKENS).0
    }
}

/// Runs configured prepared-MCP-call reviewers over the effective action.
///
/// The boundary sits after MCP preparation (post-hook arguments, selected
/// server/tool, declared hosted-file parameters) and before native approval,
/// hosted-file upload, and transport. With no reviewer configured this is a
/// no-op and existing behavior is preserved.
#[expect(
    clippy::too_many_arguments,
    reason = "the prepared MCP call authority stays together"
)]
pub(crate) async fn review_prepared_mcp_call(
    sess: &Session,
    step_context: &StepContext,
    call_id: &str,
    invocation_tool_name: &ToolName,
    invocation: &McpInvocation,
    prepared_call: &PreparedMcpCall,
    metadata: &McpToolApprovalMetadata,
    approval_mode: AppToolApproval,
) -> Result<Option<ExactAuthorizationContinuationV1>, McpPreparedReviewStop> {
    let extensions = &sess.services.extensions;
    if !extensions.has_mcp_prepared_review_contributors() {
        return Ok(None);
    }

    let annotations = metadata.annotations.as_ref();
    let session_id = sess.session_id().to_string();
    let thread_id = sess.thread_id().to_string();
    let input = McpPreparedReviewInput {
        session_store: &sess.services.session_extension_data,
        thread_store: &sess.services.thread_extension_data,
        turn_store: step_context.turn.extension_data.as_ref(),
        session_id: &session_id,
        thread_id: &thread_id,
        turn_id: step_context.turn.sub_id.as_str(),
        call_id,
        tool_name: invocation_tool_name,
        approval_mode,
        permission_profile: prepared_call.permission_profile(),
        action: McpPreparedAction {
            server: &invocation.server,
            tool: &invocation.tool,
            server_origin: prepared_call.server_origin(),
            environment_id: prepared_call.server_environment_id(),
            connector_id: metadata.connector_id.as_deref(),
            connector_name: metadata.connector_name.as_deref(),
            connected_account_email: metadata.connected_account_email.as_deref(),
            plugin_id: metadata.plugin_id.as_deref(),
            annotations: McpPreparedToolAnnotations {
                read_only_hint: annotations.and_then(|annotations| annotations.read_only_hint),
                destructive_hint: annotations.and_then(|annotations| annotations.destructive_hint),
                open_world_hint: annotations.and_then(|annotations| annotations.open_world_hint),
            },
            arguments: invocation.arguments.as_ref(),
            openai_file_params: metadata.openai_file_input_optional_fields.as_ref(),
        },
    };

    match extensions.review_prepared_mcp_call(&input).await {
        Ok(McpPreparedReviewDecision::Continue { admissibility }) => {
            Ok(admissibility.map(|receipt| mcp_authorization_continuation(&input, receipt)))
        }
        Ok(McpPreparedReviewDecision::Refuse { reason }) => {
            Err(McpPreparedReviewStop::Refused { reason })
        }
        Ok(McpPreparedReviewDecision::Indeterminate { reason }) => {
            Err(McpPreparedReviewStop::Indeterminate { reason })
        }
        Err(error) => Err(McpPreparedReviewStop::ReviewerFailed {
            message: error.message().to_string(),
        }),
    }
}
