//! Out-of-process review authority transport for Codex.
//!
//! [`reviewer::ExternalReviewer`] implements the generic dispatch review,
//! prepared `apply_patch` review, and prepared MCP review contributor traits
//! by sending each exact review occurrence to a local reviewer daemon over a
//! Unix domain socket. The protocol is decision-only and versioned; every
//! transport or protocol failure fails the occurrence closed as
//! `ReviewerFailed`. The reviewer can never grant native Codex approval,
//! rewrite an action, or claim an infrastructure outcome.
//!
//! [`daemon::ReferenceReviewer`] is a deliberately simple reference daemon
//! used for qualification; real review policy lives in future services that
//! speak the same protocol.

mod client;
mod daemon;
mod framing;
mod protocol;
mod reviewer;

#[cfg(test)]
#[path = "daemon_binary_tests.rs"]
mod daemon_binary_tests;

pub use client::DEFAULT_REVIEW_TIMEOUT;
pub use client::ExternalReviewerClient;
pub use client::ExternalReviewerConfig;
pub use client::ReviewTransportError;
pub use client::ReviewVerdict;
pub use daemon::DaemonBehavior;
pub use daemon::DaemonConfig;
pub use daemon::DaemonRule;
pub use daemon::ReferenceReviewer;
pub use daemon::serve_for_test;
pub use protocol::GenericToolProposalV1;
pub use protocol::MAX_REASON_CHARS;
pub use protocol::MAX_REQUEST_FRAME_BYTES;
pub use protocol::MAX_RESPONSE_FRAME_BYTES;
pub use protocol::PROTOCOL_VERSION;
pub use protocol::PreparedApplyPatchV1;
pub use protocol::PreparedMcpCallV1;
pub use protocol::PreparedPatchChangeV1;
pub use protocol::ReviewAction;
pub use protocol::ReviewDecisionV1;
pub use protocol::ReviewOccurrence;
pub use protocol::ReviewRequest;
pub use protocol::ReviewResponse;
pub use protocol::ReviewStage;
pub use protocol::ToolCallSourceV1;
pub use protocol::ToolPayloadV1;
pub use reviewer::ExternalReviewer;
pub use reviewer::install;
