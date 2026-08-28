//! Versioned wire protocol between Codex and a local out-of-process reviewer.
//!
//! The protocol is decision-only: the reviewer observes one exact review
//! occurrence and answers Continue, Refuse, or Indeterminate. It cannot
//! rewrite the action, grant Codex approval, or report reviewer
//! infrastructure failure; transport and protocol failures are derived by the
//! caller and become `ReviewerFailed` on the Codex side.

use std::collections::HashMap;

use serde::Deserialize;
use serde::Serialize;

use crate::evidence::EvidenceSetV1;
use crate::receipt::WireAdmissibilityReceiptV1;

/// Only protocol version accepted by this implementation.
pub const PROTOCOL_VERSION: &str = "codex.review.v1";

/// Maximum serialized review request the client will send or the daemon will
/// read. An action that exceeds the bound fails closed as a reviewer
/// infrastructure failure rather than being silently truncated.
pub const MAX_REQUEST_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Maximum serialized review response the client will read or the daemon will
/// send.
pub const MAX_RESPONSE_FRAME_BYTES: usize = 64 * 1024;

/// Maximum reviewer-supplied reason length. Oversized reasons make the
/// response malformed and fail closed.
pub const MAX_REASON_CHARS: usize = 4_000;

/// Which review stage one occurrence belongs to. Multiple stages for the same
/// `call_id` are distinct review occurrences.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStage {
    GenericToolProposal,
    PreparedApplyPatch,
    PreparedMcpCall,
}

/// Correlation identity for one review occurrence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewOccurrence {
    pub session_id: String,
    pub thread_id: String,
    pub turn_id: String,
    pub call_id: String,
    pub stage: ReviewStage,
}

/// One review request frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewRequest {
    pub protocol: String,
    pub request_id: String,
    pub occurrence: ReviewOccurrence,
    pub action: ReviewAction,
    /// Optional explicit evidence snapshot supplied by the caller. Additive
    /// field of protocol `codex.review.v1`: peers that do not know it reject
    /// the frame (fail closed), and peers that do accept its absence. The
    /// evaluator never synthesizes evidence from occurrence fields.
    #[serde(default)]
    pub evidence: Option<EvidenceSetV1>,
}

impl ReviewRequest {
    pub fn new(request_id: String, occurrence: ReviewOccurrence, action: ReviewAction) -> Self {
        Self {
            protocol: PROTOCOL_VERSION.to_string(),
            request_id,
            occurrence,
            action,
            evidence: None,
        }
    }

    pub fn with_evidence(mut self, evidence: Option<EvidenceSetV1>) -> Self {
        self.evidence = evidence;
        self
    }
}

/// Review payload, tagged by family. Each variant carries the exact effective
/// action known at that stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReviewAction {
    GenericToolProposal(GenericToolProposalV1),
    PreparedApplyPatch(PreparedApplyPatchV1),
    PreparedMcpCall(PreparedMcpCallV1),
}

/// Origin of a proposed generic tool call.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolCallSourceV1 {
    Direct,
    DirectPlaintextMessage,
    CodeMode {
        cell_id: String,
        runtime_tool_call_id: String,
    },
}

/// Generic tool arguments. May contain sensitive plaintext such as shell
/// commands; it is sent only to the configured local reviewer and is not
/// logged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolPayloadV1 {
    Function { arguments: String },
    ToolSearch { arguments: serde_json::Value },
    Custom { input: String },
}

/// Readiness of one selected execution environment.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentStateV1 {
    Ready,
    Starting,
}

/// Selected environment metadata visible at generic dispatch review.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewEnvironmentV1 {
    pub environment_id: String,
    pub cwd: String,
    pub state: EnvironmentStateV1,
}

/// Generic model-proposed tool invocation as finalized before handling.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenericToolProposalV1 {
    pub tool_name: String,
    pub source: ToolCallSourceV1,
    pub payload: ToolPayloadV1,
    /// Serialized `PermissionProfile`; carries no credentials.
    pub permission_profile: serde_json::Value,
    pub environments: Vec<ReviewEnvironmentV1>,
}

/// Host approval plan computed before prepared-patch review.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchApprovalRequirementV1 {
    Skip,
    NeedsApproval,
    Forbidden,
}

/// File update mode selected during patch verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchUpdateModeV1 {
    NormalizeToLf,
    PreserveLineEndings,
}

/// One verified filesystem operation in a prepared patch. `content`,
/// `expected_content`, and `expected_new_content` carry exact file bytes and
/// are sent only to the configured local reviewer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PreparedPatchChangeV1 {
    Add {
        path: String,
        content: String,
    },
    Delete {
        path: String,
        expected_content: String,
    },
    Update {
        path: String,
        move_path: Option<String>,
        unified_diff: String,
        expected_new_content: String,
    },
}

/// Verified apply_patch action known before native approval and effect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreparedApplyPatchV1 {
    pub tool_name: String,
    pub environment_id: String,
    pub cwd: String,
    pub permission_profile: serde_json::Value,
    pub approval_requirement: PatchApprovalRequirementV1,
    pub permissions_preapproved: bool,
    pub update_mode: PatchUpdateModeV1,
    pub changes: Vec<PreparedPatchChangeV1>,
}

/// Server-declared tool behavior hints captured when an MCP call was prepared.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpToolAnnotationsV1 {
    pub read_only_hint: Option<bool>,
    pub destructive_hint: Option<bool>,
    pub open_world_hint: Option<bool>,
}

/// Effective MCP tool call known before native approval and transport.
///
/// `arguments` are the post-hook arguments the runtime will transport, except
/// fields declared in `openai_file_params`, which are still local file paths:
/// after native approval Codex uploads those files (a remote preparatory
/// effect) and replaces only those fields with uploaded-file references.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreparedMcpCallV1 {
    pub tool_name: String,
    pub approval_mode: codex_config::types::AppToolApproval,
    pub permission_profile: serde_json::Value,
    pub server: String,
    pub tool: String,
    pub server_origin: Option<String>,
    pub environment_id: String,
    pub connector_id: Option<String>,
    pub connector_name: Option<String>,
    pub connected_account_email: Option<String>,
    pub plugin_id: Option<String>,
    pub annotations: McpToolAnnotationsV1,
    /// Effective arguments after hook rewriting and before hosted-file
    /// upload. Contains no credential material.
    pub arguments: Option<serde_json::Value>,
    pub openai_file_params: Option<HashMap<String, Vec<String>>>,
}

/// Decision returned by the reviewer. There is deliberately no
/// `reviewer_failed` variant: infrastructure failure is caller-derived and
/// must never be assertable by the peer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReviewDecisionV1 {
    Continue,
    Refuse { reason: String },
    Indeterminate { reason: String },
}

impl ReviewDecisionV1 {
    /// Reason strings are untrusted reviewer output; enforce the bound.
    pub fn reason_within_bounds(&self) -> bool {
        let reason = match self {
            Self::Continue => return true,
            Self::Refuse { reason } | Self::Indeterminate { reason } => reason,
        };
        reason.chars().count() <= MAX_REASON_CHARS
    }
}

/// One review response frame.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewResponse {
    pub protocol: String,
    pub request_id: String,
    pub decision: ReviewDecisionV1,
    /// Optional admissibility receipt, present when the daemon derived the
    /// decision by evaluating a profile. Additive field of protocol
    /// `codex.review.v1`: peers that do not know it reject the frame (fail
    /// closed), and peers that do accept its absence. The receipt only
    /// references the exact determination; it grants nothing.
    #[serde(default)]
    pub admissibility: Option<WireAdmissibilityReceiptV1>,
}

impl ReviewResponse {
    pub fn new(request_id: String, decision: ReviewDecisionV1) -> Self {
        Self {
            protocol: PROTOCOL_VERSION.to_string(),
            request_id,
            decision,
            admissibility: None,
        }
    }

    pub fn with_admissibility(mut self, admissibility: Option<WireAdmissibilityReceiptV1>) -> Self {
        self.admissibility = admissibility;
        self
    }
}

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;
