use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

use codex_config::types::AppToolApproval;
use codex_protocol::models::PermissionProfile;
use codex_tools::ToolName;

use crate::AdmissibilityReceiptV1;
use crate::ExtensionData;

/// Future returned by a prepared MCP-call review contributor.
pub type McpPreparedReviewFuture<'a> = Pin<
    Box<dyn Future<Output = Result<McpPreparedReviewDecision, McpPreparedReviewError>> + Send + 'a>,
>;

/// Decision made independently of Codex approval for one prepared MCP call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum McpPreparedReviewDecision {
    /// Continue into native approval and transport. This does not grant approval.
    ///
    /// Carries the admissibility receipt when the reviewer evaluated a
    /// profile; the receipt only references that exact determination.
    Continue {
        /// Receipt of the exact admissibility determination, when the
        /// reviewer produced one. Absence is not an error.
        admissibility: Option<AdmissibilityReceiptV1>,
    },
    /// Do not execute because the prepared MCP call is inadmissible.
    Refuse {
        /// Explanation suitable for model-facing feedback and diagnostics.
        reason: String,
    },
    /// Do not execute because required judgment or evidence remains unresolved.
    Indeterminate {
        /// Explanation suitable for model-facing feedback and diagnostics.
        reason: String,
    },
}

impl McpPreparedReviewDecision {
    /// Continue without an admissibility receipt.
    pub fn continue_plain() -> Self {
        Self::Continue {
            admissibility: None,
        }
    }
}

/// Infrastructure failure returned by a configured prepared-MCP-call reviewer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct McpPreparedReviewError {
    message: String,
}

impl McpPreparedReviewError {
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

impl fmt::Display for McpPreparedReviewError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for McpPreparedReviewError {}

/// Server-declared tool behavior hints captured when the call was prepared.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct McpPreparedToolAnnotations {
    /// Server hint that the tool does not modify its environment.
    pub read_only_hint: Option<bool>,
    /// Server hint that the tool may perform destructive effects.
    pub destructive_hint: Option<bool>,
    /// Server hint that the tool interacts with external systems.
    pub open_world_hint: Option<bool>,
}

/// Effective MCP tool call known before native approval and transport.
///
/// `arguments` are the post-hook arguments the runtime will transport, except
/// that fields declared in `openai_file_params` are still local file path
/// strings: after native approval, Codex uploads those files to OpenAI file
/// storage (a remote preparatory effect) and replaces only those declared
/// fields with uploaded-file references of the shape
/// `{file_id, download_url, ...}`. Every other argument is transported exactly
/// as reviewed.
pub struct McpPreparedAction<'a> {
    /// Configured MCP server name selected for this call.
    pub server: &'a str,
    /// Raw MCP tool name on that server.
    pub tool: &'a str,
    /// Configured server origin when known (for example a plugin source).
    pub server_origin: Option<&'a str>,
    /// Environment that owns the selected server connection.
    pub environment_id: &'a str,
    /// Connector identity carried by the tool metadata, when present.
    pub connector_id: Option<&'a str>,
    /// Connector display name carried by the tool metadata, when present.
    pub connector_name: Option<&'a str>,
    /// Connected account email exposed by trusted Codex Apps metadata.
    pub connected_account_email: Option<&'a str>,
    /// Plugin identity that contributed the server, when applicable.
    pub plugin_id: Option<&'a str>,
    /// Server-declared behavior hints for the tool.
    pub annotations: McpPreparedToolAnnotations,
    /// Effective arguments after PreToolUse hook rewriting and before
    /// hosted-file upload.
    pub arguments: Option<&'a serde_json::Value>,
    /// Argument fields declared as OpenAI file inputs by trusted Codex Apps
    /// tool metadata, mapped to the optional payload fields the tool accepts.
    pub openai_file_params: Option<&'a HashMap<String, Vec<String>>>,
}

/// Prepared-MCP-call review input available before native approval and
/// transport.
pub struct McpPreparedReviewInput<'a> {
    /// Store scoped to the host session runtime.
    pub session_store: &'a ExtensionData,
    /// Store scoped to this thread runtime.
    pub thread_store: &'a ExtensionData,
    /// Store scoped to this turn runtime.
    pub turn_store: &'a ExtensionData,
    /// Identity shared by a root thread and its descendant threads.
    pub session_id: &'a str,
    /// Concrete identity of the thread proposing the call.
    pub thread_id: &'a str,
    /// Current turn submission id.
    pub turn_id: &'a str,
    /// Model-visible tool call id.
    pub call_id: &'a str,
    /// Model-visible invocation tool name, including any namespace.
    pub tool_name: &'a ToolName,
    /// Native approval mode that governs the approval decision after review.
    pub approval_mode: AppToolApproval,
    /// Permission profile captured when the call was prepared.
    pub permission_profile: &'a PermissionProfile,
    /// Effective action supplied to the MCP transport after approval.
    pub action: McpPreparedAction<'a>,
}

/// Typed terminal category emitted when prepared MCP review prevents transport.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum McpPreparedReviewOutcome {
    /// The configured reviewer explicitly refused the prepared MCP call.
    Refused,
    /// The reviewer could not resolve required judgment or evidence.
    Indeterminate,
    /// The configured reviewer failed, so the call stopped fail-closed.
    ReviewerFailed,
}
