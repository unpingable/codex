use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use codex_tools::ToolCallSource;
use codex_tools::ToolName;
use codex_tools::ToolPayload;

use crate::ApplyPatchPreparedReviewOutcome;
use crate::ConversationHistorySnapshot;
use crate::ExtensionData;
use crate::McpPreparedReviewOutcome;
use crate::ToolDispatchReviewOutcome;

/// Typed execution-time stop for strong `apply_patch` Add operations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApplyPatchExecutionOutcome {
    /// The Add target was occupied at the backend's atomic publication boundary.
    ExpectedStateMismatch,
    /// The selected filesystem cannot enforce complete-file atomic publication.
    Unsupported,
    /// The backend knows the Add target publication did not occur.
    NoMutationFailure,
    /// Publication may have occurred, but the backend could not establish the outcome.
    OutcomeUnknown,
}

/// Future returned by one tool-lifecycle callback.
pub type ToolLifecycleFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// Extension-facing outcome for a finished tool call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolCallOutcome {
    /// The tool returned a normal output.
    Completed {
        /// The tool output's own success marker for telemetry/logging.
        success: bool,
    },
    /// The tool was blocked by host policy before the handler ran.
    Blocked,
    /// Independent dispatch review stopped the invocation before the handler ran.
    DispatchReviewStopped {
        /// Semantic outcome from the dispatch-review boundary.
        outcome: ToolDispatchReviewOutcome,
    },
    /// Prepared `apply_patch` review stopped the action before approval or effect.
    ApplyPatchPreparedReviewStopped {
        /// Semantic outcome from the prepared-patch review boundary.
        outcome: ApplyPatchPreparedReviewOutcome,
    },
    /// A reviewed and authorized Add stopped at its exact-absence effect boundary.
    ApplyPatchExecutionStopped {
        /// Semantic execution outcome, separate from review and approval.
        outcome: ApplyPatchExecutionOutcome,
    },
    /// Prepared MCP review stopped the call before approval or transport.
    McpPreparedReviewStopped {
        /// Semantic outcome from the prepared-MCP review boundary.
        outcome: McpPreparedReviewOutcome,
    },
    /// The tool did not produce a normal output.
    Failed {
        /// Whether the host reached the tool handler before the failure.
        handler_executed: bool,
    },
    /// The host cancelled the tool before normal completion. Cancellation can
    /// win before the dispatch path accepts the call, so contributors should not
    /// assume a matching start callback exists.
    Aborted,
}

/// Input supplied when the host starts executing one tool call.
pub struct ToolStartInput<'a> {
    /// Store scoped to the host session runtime.
    pub session_store: &'a ExtensionData,
    /// Store scoped to this thread runtime.
    pub thread_store: &'a ExtensionData,
    /// Store scoped to this turn runtime.
    pub turn_store: &'a ExtensionData,
    /// Current turn submission id.
    pub turn_id: &'a str,
    /// Model-visible tool call id.
    pub call_id: &'a str,
    /// Tool name as routed by the host.
    pub tool_name: &'a ToolName,
    /// Finalized tool arguments, including any pre-tool-use hook rewrites.
    ///
    /// Payloads can contain sensitive plaintext and must not be logged.
    pub payload: &'a ToolPayload,
    /// Shared read-only snapshot taken after pre-tool hooks have completed.
    pub conversation_history: Arc<dyn ConversationHistorySnapshot>,
    /// Source that issued the tool call.
    pub source: ToolCallSource,
}

/// Input supplied when the host finishes executing one tool call.
pub struct ToolFinishInput<'a> {
    /// Store scoped to the host session runtime.
    pub session_store: &'a ExtensionData,
    /// Store scoped to this thread runtime.
    pub thread_store: &'a ExtensionData,
    /// Store scoped to this turn runtime.
    pub turn_store: &'a ExtensionData,
    /// Current turn submission id.
    pub turn_id: &'a str,
    /// Model-visible tool call id.
    pub call_id: &'a str,
    /// Tool name as routed by the host.
    pub tool_name: &'a ToolName,
    /// Source that issued the tool call.
    pub source: ToolCallSource,
    /// Host-observed result of the tool call.
    pub outcome: ToolCallOutcome,
}
