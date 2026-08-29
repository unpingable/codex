//! Codex-side foundation for AG exact-occurrence authorization.
//!
//! After declarative admissibility answers `Continue` for one exact review
//! occurrence, an AG daemon answers the next question: may this exact
//! occurrence happen under the supplied standing authority? This crate is the
//! Codex side of that exchange:
//!
//! - [`protocol`] mirrors the fixed wire contract
//!   (`ag.external-authorization-request:v1`, `ag.external-authorization:v1`,
//!   `ag.external-authorization-error:v1`) that the peer daemon implements.
//! - [`canonical`] derives the canonical action bytes and the
//!   subject/scope digests that a deployment's standing-mandate store keys
//!   on.
//! - [`client`] transports one request over a custody-checked Unix socket;
//!   every transport, protocol, timeout, size, or error-frame outcome is
//!   [`AuthorizationTransportError`] — infrastructure failure, never a
//!   decision.
//! - [`authorizer`] builds requests from review occurrences and maps wire
//!   responses to typed verdicts, validating every echoed identity.
//! - [`test_daemon`] is a deliberately simple reference authorizer serving
//!   canned verdicts and fault modes for qualification.

mod authorizer;
mod canonical;
mod client;
mod contributor;
mod custody;
mod protocol;
mod test_daemon;

pub use authorizer::AuthorizationVerdict;
pub use authorizer::AuthorizedReceiptV1;
pub use authorizer::build_request;
pub use authorizer::map_response;
pub use canonical::action_digest;
pub use canonical::canonical_json;
pub use canonical::scope_digest;
pub use canonical::subject_digest;
pub use canonical::work_schema_for;
pub use client::AgAuthorizationClient;
pub use client::AgAuthorizerConfig;
pub use client::AuthorizationReconciliationV1;
pub use client::AuthorizationTransportError;
pub use client::AuthorizationTransportFailureKindV1;
pub use client::DEFAULT_AUTHORIZATION_TIMEOUT;
pub use contributor::AgExactAuthorizationContributor;
pub use protocol::ADMISSIBILITY_DECISION_CONTINUE;
pub use protocol::AdmissibilityBlockV1;
pub use protocol::AuthorizationActionV1;
pub use protocol::AuthorizationDecisionV1;
pub use protocol::AuthorizationErrorKindV1;
pub use protocol::AuthorizationErrorV1;
pub use protocol::AuthorizationEvidenceUseV1;
pub use protocol::AuthorizationLookupRequestV1;
pub use protocol::AuthorizationLookupResponseV1;
pub use protocol::AuthorizationLookupStatusV1;
pub use protocol::AuthorizationOccurrenceV1;
pub use protocol::AuthorizationOutcomeV1;
pub use protocol::AuthorizationRequestV1;
pub use protocol::AuthorizationResponseV1;
pub use protocol::DigestParseError;
pub use protocol::ERROR_SCHEMA_V1;
pub use protocol::IndeterminateDetailV1;
pub use protocol::LOOKUP_REQUEST_SCHEMA_V1;
pub use protocol::LOOKUP_RESPONSE_SCHEMA_V1;
pub use protocol::MAX_REASON_CHARS;
pub use protocol::MAX_REQUEST_FRAME_BYTES;
pub use protocol::MAX_RESPONSE_FRAME_BYTES;
pub use protocol::REQUEST_SCHEMA_V1;
pub use protocol::RESPONSE_SCHEMA_V1;
pub use protocol::RefusalDetailV1;
pub use protocol::Sha256Digest;
pub use test_daemon::AuthorizerBehavior;
pub use test_daemon::AuthorizerConfig;
pub use test_daemon::AuthorizerRule;
pub use test_daemon::ReferenceAuthorizer;
pub use test_daemon::serve_for_test;

pub use codex_external_reviewer::ReviewStage;
