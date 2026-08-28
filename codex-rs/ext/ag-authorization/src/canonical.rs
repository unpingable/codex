//! Canonical action bytes and subject/scope digest derivation.
//!
//! The standing-mandate store of a deployment's AG daemon keys on
//! `(subject_digest, scope_digest)`, so these digests must be reproducible
//! outside Codex. Every digest in this module is:
//!
//! ```text
//! sha256:<64 lowercase hex> over the UTF-8 bytes of canonical_json(summary)
//! ```
//!
//! where `canonical_json` is the shared construction from
//! [`codex_external_reviewer::canonical_json`] (recursively sorted object
//! keys, compact separators, serde_json escaping) and `summary` is a small
//! JSON object carrying a `schema` discriminator. The exact summary shapes:
//!
//! - prepared `apply_patch`:
//!   `{"operations":[{"kind":"add","path":P} | {"kind":"delete","path":P} |
//!   {"kind":"update","move_path":M|null,"path":P}, ...],
//!   "schema":"codex.ag-subject.prepared-apply-patch:v1"}`
//!   Exact target paths and change kinds only — file content is already
//!   bound by the action digest.
//!   Scope: `{"cwd":C,"environment_id":E,"schema":"codex.ag-scope.prepared-apply-patch:v1"}`.
//!
//! - prepared MCP call:
//!   `{"connected_account_email":A|null,"connector_id":I|null,
//!   "schema":"codex.ag-subject.prepared-mcp-call:v1","server":S,"tool":T}`
//!   Scope: `{"environment_id":E,"schema":"codex.ag-scope.prepared-mcp-call:v1"}`.
//!
//! - generic tool proposal:
//!   `{"schema":"codex.ag-subject.generic-tool-proposal:v1","tool_name":N}`
//!   Scope: `{"environments":[{"cwd":C,"environment_id":E}, ...],
//!   "schema":"codex.ag-scope.generic-tool-proposal:v1","source":S}` where
//!   `S` is `direct`, `direct_plaintext_message`, or `code_mode`.
//!
//! Generic authorization is deliberately weaker: raw arguments are bound
//! only through the action digest, so a standing mandate over a generic
//! subject covers every argument shape for that tool name.

use codex_external_reviewer::PreparedPatchChangeV1;
use codex_external_reviewer::ReviewAction;
use codex_external_reviewer::ReviewStage;
use codex_external_reviewer::ToolCallSourceV1;
use serde_json::Value;
use serde_json::json;

use crate::protocol::Sha256Digest;

pub use codex_external_reviewer::canonical_json;

const SUBJECT_SCHEMA_GENERIC: &str = "codex.ag-subject.generic-tool-proposal:v1";
const SUBJECT_SCHEMA_APPLY_PATCH: &str = "codex.ag-subject.prepared-apply-patch:v1";
const SUBJECT_SCHEMA_MCP: &str = "codex.ag-subject.prepared-mcp-call:v1";
const SCOPE_SCHEMA_GENERIC: &str = "codex.ag-scope.generic-tool-proposal:v1";
const SCOPE_SCHEMA_APPLY_PATCH: &str = "codex.ag-scope.prepared-apply-patch:v1";
const SCOPE_SCHEMA_MCP: &str = "codex.ag-scope.prepared-mcp-call:v1";

/// SHA-256 digest of the canonical action bytes, in `sha256:<hex>` form.
/// The peer daemon recomputes this over `canonical_json` verbatim.
pub fn action_digest(canonical: &str) -> Sha256Digest {
    Sha256Digest::hash_bytes(canonical.as_bytes())
}

/// The exact work schema for one occurrence stage. Must agree with the
/// stage on the wire; the peer daemon rejects inconsistent pairs.
pub fn work_schema_for(stage: ReviewStage) -> &'static str {
    match stage {
        ReviewStage::GenericToolProposal => "codex.generic-tool-proposal/v1",
        ReviewStage::PreparedApplyPatch => "codex.prepared-apply-patch/v1",
        ReviewStage::PreparedMcpCall => "codex.prepared-mcp-call/v1",
    }
}

/// The governed-subject digest for one exact action; see the module docs
/// for the byte construction.
pub fn subject_digest(action: &ReviewAction) -> Sha256Digest {
    let summary = match action {
        ReviewAction::GenericToolProposal(proposal) => json!({
            "schema": SUBJECT_SCHEMA_GENERIC,
            "tool_name": proposal.tool_name.as_str(),
        }),
        ReviewAction::PreparedApplyPatch(patch) => {
            let operations: Vec<Value> = patch
                .changes
                .iter()
                .map(|change| match change {
                    PreparedPatchChangeV1::Add { path, .. } => {
                        json!({"kind": "add", "path": path.as_str()})
                    }
                    PreparedPatchChangeV1::Delete { path, .. } => {
                        json!({"kind": "delete", "path": path.as_str()})
                    }
                    PreparedPatchChangeV1::Update {
                        path, move_path, ..
                    } => json!({
                        "kind": "update",
                        "move_path": move_path.as_deref(),
                        "path": path.as_str(),
                    }),
                })
                .collect();
            json!({
                "schema": SUBJECT_SCHEMA_APPLY_PATCH,
                "operations": operations,
            })
        }
        ReviewAction::PreparedMcpCall(call) => json!({
            "schema": SUBJECT_SCHEMA_MCP,
            "server": call.server.as_str(),
            "tool": call.tool.as_str(),
            "connector_id": call.connector_id.as_deref(),
            "connected_account_email": call.connected_account_email.as_deref(),
        }),
    };
    Sha256Digest::hash_bytes(canonical_json(&summary).as_bytes())
}

/// The governed-scope digest for one exact action; see the module docs for
/// the byte construction.
pub fn scope_digest(action: &ReviewAction) -> Sha256Digest {
    let summary = match action {
        ReviewAction::GenericToolProposal(proposal) => {
            let source = match &proposal.source {
                ToolCallSourceV1::Direct => "direct",
                ToolCallSourceV1::DirectPlaintextMessage => "direct_plaintext_message",
                ToolCallSourceV1::CodeMode { .. } => "code_mode",
            };
            let environments: Vec<Value> = proposal
                .environments
                .iter()
                .map(|environment| {
                    json!({
                        "cwd": environment.cwd.as_str(),
                        "environment_id": environment.environment_id.as_str(),
                    })
                })
                .collect();
            json!({
                "schema": SCOPE_SCHEMA_GENERIC,
                "source": source,
                "environments": environments,
            })
        }
        ReviewAction::PreparedApplyPatch(patch) => json!({
            "schema": SCOPE_SCHEMA_APPLY_PATCH,
            "environment_id": patch.environment_id.as_str(),
            "cwd": patch.cwd.as_str(),
        }),
        ReviewAction::PreparedMcpCall(call) => json!({
            "schema": SCOPE_SCHEMA_MCP,
            "environment_id": call.environment_id.as_str(),
        }),
    };
    Sha256Digest::hash_bytes(canonical_json(&summary).as_bytes())
}

#[cfg(test)]
#[path = "canonical_tests.rs"]
mod tests;
