use std::fmt;
use std::future::Future;
use std::pin::Pin;

use codex_protocol::models::AdditionalPermissionProfile;
use codex_protocol::models::PermissionProfile;
use codex_tools::ToolName;
use codex_utils_path_uri::PathUri;

use crate::AdmissibilityReceiptV1;
use crate::ExtensionData;

/// Future returned by a prepared `apply_patch` review contributor.
pub type ApplyPatchPreparedReviewFuture<'a> = Pin<
    Box<
        dyn Future<Output = Result<ApplyPatchPreparedReviewDecision, ApplyPatchPreparedReviewError>>
            + Send
            + 'a,
    >,
>;

/// Decision made independently of Codex approval for one prepared patch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ApplyPatchPreparedReviewDecision {
    /// Continue into native approval and execution. This does not grant approval.
    ///
    /// Carries the admissibility receipt when the reviewer evaluated a
    /// profile; the receipt only references that exact determination.
    Continue {
        /// Receipt of the exact admissibility determination, when the
        /// reviewer produced one. Absence is not an error.
        admissibility: Option<AdmissibilityReceiptV1>,
    },
    /// Do not execute because the prepared patch is inadmissible.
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

impl ApplyPatchPreparedReviewDecision {
    /// Continue without an admissibility receipt.
    pub fn continue_plain() -> Self {
        Self::Continue {
            admissibility: None,
        }
    }
}

/// Infrastructure failure returned by a configured prepared-patch reviewer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApplyPatchPreparedReviewError {
    message: String,
}

impl ApplyPatchPreparedReviewError {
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

impl fmt::Display for ApplyPatchPreparedReviewError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ApplyPatchPreparedReviewError {}

/// File update behavior selected while the patch was verified.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApplyPatchPreparedUpdateMode {
    /// Updated files are normalized to LF line endings.
    NormalizeToLf,
    /// Existing line endings are preserved where possible.
    PreserveLineEndings,
}

/// Host approval plan computed before prepared-patch review.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApplyPatchPreparedApprovalRequirement {
    /// Ordinary orchestration currently plans to skip approval.
    ///
    /// Host policy such as strict automatic review may still request approval.
    Skip,
    /// Ordinary orchestration requires native approval.
    NeedsApproval,
    /// Host policy forbids execution before approval can be requested.
    Forbidden,
}

/// One verified filesystem operation in a prepared patch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApplyPatchPreparedChange<'a> {
    /// Add or overwrite a file with the supplied content.
    Add {
        /// Absolute target path resolved against the selected environment cwd.
        path: &'a PathUri,
        /// Content that the runtime will attempt to write.
        content: &'a str,
    },
    /// Delete a file whose content was read during verification.
    Delete {
        /// Absolute target path resolved against the selected environment cwd.
        path: &'a PathUri,
        /// Content observed while verifying the patch, without a CAS guarantee.
        expected_content: &'a str,
    },
    /// Update a file, optionally writing the result to a move destination.
    Update {
        /// Absolute source path resolved against the selected environment cwd.
        path: &'a PathUri,
        /// Resolved move destination, if the patch specifies one.
        move_path: Option<&'a PathUri>,
        /// Unified diff derived while verifying current source content.
        unified_diff: &'a str,
        /// Resulting content derived during verification, without a CAS guarantee.
        expected_new_content: &'a str,
    },
}

/// Verified patch semantics supplied before native approval and filesystem effect.
pub struct ApplyPatchPreparedAction<'a> {
    /// Raw normalized patch that the runtime will reparse for execution.
    pub patch: &'a str,
    /// Effective cwd used to resolve patch paths.
    pub cwd: &'a PathUri,
    /// Deterministically ordered verified operations.
    pub changes: &'a [ApplyPatchPreparedChange<'a>],
    /// File update mode used during verification and execution.
    pub update_mode: ApplyPatchPreparedUpdateMode,
}

/// Prepared-patch review input available after verification and safety planning.
pub struct ApplyPatchPreparedReviewInput<'a> {
    /// Store scoped to the host session runtime.
    pub session_store: &'a ExtensionData,
    /// Store scoped to this thread runtime.
    pub thread_store: &'a ExtensionData,
    /// Store scoped to this turn runtime.
    pub turn_store: &'a ExtensionData,
    /// Identity shared by a root thread and its descendant threads.
    pub session_id: &'a str,
    /// Concrete identity of the thread proposing the patch.
    pub thread_id: &'a str,
    /// Current turn submission id.
    pub turn_id: &'a str,
    /// Model-visible tool call id.
    pub call_id: &'a str,
    /// Routed tool name. Intercepted patch calls retain their shell tool name.
    pub tool_name: &'a ToolName,
    /// Selected execution environment identity.
    pub environment_id: &'a str,
    /// Selected environment permission profile.
    pub permission_profile: &'a PermissionProfile,
    /// Additional permissions computed for the exact affected paths.
    pub additional_permissions: Option<&'a AdditionalPermissionProfile>,
    /// Whether the additional permissions were already granted for this turn.
    pub permissions_preapproved: bool,
    /// Native approval plan computed during patch preparation.
    pub approval_requirement: ApplyPatchPreparedApprovalRequirement,
    /// Parsed and filesystem-verified action supplied to the patch runtime.
    pub action: ApplyPatchPreparedAction<'a>,
}

/// Typed terminal category emitted when prepared-patch review prevents execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApplyPatchPreparedReviewOutcome {
    /// The configured reviewer explicitly refused the prepared patch.
    Refused,
    /// The reviewer could not resolve required judgment or evidence.
    Indeterminate,
    /// The configured reviewer failed, so execution stopped fail-closed.
    ReviewerFailed,
}
