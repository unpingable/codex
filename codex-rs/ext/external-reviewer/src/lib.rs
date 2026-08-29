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

mod authorization;
mod canonical;
mod client;
mod daemon;
mod evaluator;
mod evidence;
mod framing;
mod nq_adapter;
mod profile;
mod profile_daemon;
mod protocol;
mod receipt;
mod reviewer;

pub use authorization::AuthorizationAttemptV1;
pub use authorization::AuthorizationLifecycleOutcomeV1;
pub use authorization::AuthorizedOccurrenceV1;
pub use authorization::ExactAuthorizationContinuationV1;
pub use authorization::ExactAuthorizationContributor;
pub use authorization::ExactAuthorizationContributorHandle;
pub use authorization::ExactAuthorizationDecisionV1;
pub use authorization::ExactAuthorizationFailureKindV1;
pub use authorization::ExactAuthorizationFailureV1;
pub use authorization::ExactAuthorizationInputV1;
pub use canonical::canonical_json;
pub use canonical::sha256_digest;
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
pub use evaluator::EvalDecisionV1;
pub use evaluator::EvaluationResultV1;
pub use evaluator::EvidenceUseV1;
pub use evaluator::Truth;
pub use evaluator::evaluate;
pub use evidence::EvidenceError;
pub use evidence::EvidenceItemV1;
pub use evidence::EvidenceSetV1;
pub use evidence::EvidenceValueV1;
pub use evidence::SubjectV1;
pub use framing::FrameError;
pub use framing::read_frame;
pub use framing::write_frame;
pub use nq_adapter::NQ_RECEIPT_SCHEMA_V1;
pub use nq_adapter::NQ_RECEIPTS_SCHEMA_V1;
pub use nq_adapter::NqReceiptsFileV1;
pub use nq_adapter::adapt_nq_receipts;
pub use profile::AdmissibilityProfileV1;
pub use profile::PredicateV1;
pub use profile::ProfileError;
pub use profile::ProfileSelection;
pub use profile::ProfileStore;
pub use profile::ProfilesFileV1;
pub use profile::RequirementV1;
pub use profile::ToolSourceClassV1;
pub use profile_daemon::EvaluationRecordV1;
pub use profile_daemon::ProfileReviewer;
pub use profile_daemon::serve_profiles_for_test;
pub use protocol::EnvironmentStateV1;
pub use protocol::GenericToolProposalV1;
pub use protocol::MAX_REASON_CHARS;
pub use protocol::MAX_REQUEST_FRAME_BYTES;
pub use protocol::MAX_RESPONSE_FRAME_BYTES;
pub use protocol::McpToolAnnotationsV1;
pub use protocol::PROTOCOL_VERSION;
pub use protocol::PatchApprovalRequirementV1;
pub use protocol::PatchUpdateModeV1;
pub use protocol::PreparedApplyPatchV1;
pub use protocol::PreparedMcpCallV1;
pub use protocol::PreparedPatchChangeV1;
pub use protocol::ReviewAction;
pub use protocol::ReviewDecisionV1;
pub use protocol::ReviewEnvironmentV1;
pub use protocol::ReviewOccurrence;
pub use protocol::ReviewRequest;
pub use protocol::ReviewResponse;
pub use protocol::ReviewStage;
pub use protocol::ToolCallSourceV1;
pub use protocol::ToolPayloadV1;
pub use receipt::WireAdmissibilityEvidenceUseV1;
pub use receipt::WireAdmissibilityReceiptV1;
pub use receipt::computed_admissibility_receipt_digest;
pub use receipt::validate_admissibility_receipt;
pub use reviewer::ExternalReviewer;
pub use reviewer::apply_patch_authorization_continuation;
pub use reviewer::generic_authorization_continuation;
pub use reviewer::install;
pub use reviewer::mcp_authorization_continuation;
