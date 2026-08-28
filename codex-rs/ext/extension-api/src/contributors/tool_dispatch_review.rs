use std::fmt;
use std::future::Future;
use std::pin::Pin;

use codex_protocol::models::PermissionProfile;
use codex_tools::ToolName;
use codex_tools::ToolPayload;
use codex_utils_path_uri::PathUri;

use crate::AdmissibilityReceiptV1;
use crate::ExtensionData;

/// Future returned by a tool-dispatch review contributor.
pub type ToolDispatchReviewFuture<'a> = Pin<
    Box<
        dyn Future<Output = Result<ToolDispatchReviewDecision, ToolDispatchReviewError>>
            + Send
            + 'a,
    >,
>;

/// Decision made independently of Codex approval and sandbox policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ToolDispatchReviewDecision {
    /// Continue into normal Codex handling. This does not grant approval.
    ///
    /// Carries the admissibility receipt when the reviewer evaluated a
    /// profile; the receipt only references that exact determination.
    Continue {
        /// Receipt of the exact admissibility determination, when the
        /// reviewer produced one. Absence is not an error.
        admissibility: Option<AdmissibilityReceiptV1>,
    },
    /// Do not execute this invocation because the reviewer found it inadmissible.
    Refuse {
        /// Explanation suitable for model-facing feedback and diagnostics.
        reason: String,
    },
    /// Do not execute this invocation because required judgment or evidence is unresolved.
    Indeterminate {
        /// Explanation suitable for model-facing feedback and diagnostics.
        reason: String,
    },
}

impl ToolDispatchReviewDecision {
    /// Continue without an admissibility receipt.
    pub fn continue_plain() -> Self {
        Self::Continue {
            admissibility: None,
        }
    }
}

/// Infrastructure failure returned by a configured dispatch reviewer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolDispatchReviewError {
    message: String,
}

impl ToolDispatchReviewError {
    /// Creates an infrastructure failure with a diagnostic message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// Returns the diagnostic supplied by the reviewer.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ToolDispatchReviewError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ToolDispatchReviewError {}

/// Readiness of one selected execution environment at dispatch-review time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolDispatchEnvironmentState {
    /// The environment has resolved and is available to downstream handlers.
    Ready,
    /// The environment is selected but has not finished resolving.
    Starting,
}

/// Exact origin of the proposed dispatch occurrence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ToolDispatchReviewSource {
    /// A structured model tool call.
    Direct,
    /// A direct model call whose arguments arrived through a plaintext channel.
    DirectPlaintextMessage,
    /// A nested call issued by a Code Mode runtime cell.
    CodeMode {
        /// Runtime cell that issued the nested request.
        cell_id: String,
        /// Code Mode's per-cell tool invocation identity.
        runtime_tool_call_id: String,
    },
}

/// Selected environment metadata available before tool-family preparation.
pub struct ToolDispatchEnvironment<'a> {
    /// Stable host environment identity.
    pub environment_id: &'a str,
    /// Declared working directory for this environment.
    pub cwd: &'a PathUri,
    /// Whether the selected environment is ready.
    pub state: ToolDispatchEnvironmentState,
}

/// Finalized generic invocation supplied before lifecycle start and handler execution.
pub struct ToolDispatchReviewInput<'a> {
    /// Store scoped to the host session runtime.
    pub session_store: &'a ExtensionData,
    /// Store scoped to this thread runtime.
    pub thread_store: &'a ExtensionData,
    /// Store scoped to this turn runtime.
    pub turn_store: &'a ExtensionData,
    /// Identity shared by a root thread and its descendant threads.
    pub session_id: &'a str,
    /// Concrete identity of the thread proposing the action.
    pub thread_id: &'a str,
    /// Current turn submission id.
    pub turn_id: &'a str,
    /// Model-visible tool call id.
    pub call_id: &'a str,
    /// Canonical tool name as routed by the host.
    pub tool_name: &'a ToolName,
    /// Finalized tool arguments, including any pre-tool-use hook rewrites.
    ///
    /// Payloads can contain sensitive plaintext and must not be logged.
    pub payload: &'a ToolPayload,
    /// Source that issued the tool call.
    pub source: ToolDispatchReviewSource,
    /// Effective permission profile that downstream handling will use.
    pub permission_profile: &'a PermissionProfile,
    /// Selected environment identities and declared working directories.
    pub environments: &'a [ToolDispatchEnvironment<'a>],
}

/// Typed terminal category emitted when dispatch review prevents execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolDispatchReviewOutcome {
    /// The configured reviewer explicitly refused the invocation.
    Refused,
    /// The configured reviewer could not resolve required judgment or evidence.
    Indeterminate,
    /// The configured reviewer failed, so the invocation was stopped fail-closed.
    ReviewerFailed,
}
