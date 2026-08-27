//! One-shot Linux publication helper for one semantic operation.
//!
//! The helper retains a no-follow destination-parent directory descriptor, constructs complete
//! content in an unnamed `O_TMPFILE`, and links that exact inode at the retained basename only if
//! the destination is absent. It is qualified against ordinary same-UID peers, destination races,
//! parent-path replacement after retention, readers, helper death, and unsupported filesystems.
//! It is not qualified against root, `CAP_SYS_PTRACE`, kernel or helper compromise, filesystem
//! implementation bugs, or crash/power loss. A hung helper can retain an unnamed inode until it is
//! terminated, but that is resource retention rather than destination mutation.

mod caller;
mod helper;
#[cfg(target_os = "linux")]
mod linux;
mod protocol;
mod test_control;

use std::path::PathBuf;

pub use caller::publication_helper_support;
pub use caller::publish_complete_file_if_absent;

pub const HELPER_BINARY_NAME: &str = "codex-linux-atomic-publication-helper";
pub const MAX_CONTENT_LEN: usize = 8 * 1024 * 1024;
pub const MAX_OPERATION_ID_LEN: usize = 128;
pub const MAX_TARGET_LEN: usize = 4096;

/// Reason message returned by the helper when the destination parent directory
/// cannot be opened. Callers that create missing parent directories before
/// retrying can recognize this value.
pub const TARGET_RESOLUTION_FAILED_REASON: &str = "target resolution failed";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishCompleteFileIfAbsentRequest {
    pub operation_id: String,
    pub target: PathBuf,
    pub content: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FailureReason {
    pub message: String,
    pub errno: Option<i32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PublishCompleteFileIfAbsentResult {
    Applied,
    ExpectedStateMismatch,
    Unsupported { reason: FailureReason },
    NoMutationFailure { reason: FailureReason },
    OutcomeUnknown { reason: FailureReason },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PublicationHelperSupport {
    Supported,
    Unsupported { reason: FailureReason },
}

pub fn run_helper() -> std::io::Result<()> {
    helper::run(std::io::stdin().lock(), std::io::stdout().lock())
}

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod protocol_tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "qualification_tests.rs"]
mod qualification_tests;
