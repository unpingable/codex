//! Codex-side mirror of the AG external-authorization wire protocol.
//!
//! The protocol is decision-only: the AG daemon observes one exact
//! authorization occurrence — the exact action bytes, the exact
//! subject/scope digests, and the exact admissibility receipt — and answers
//! authorized, refused, or indeterminate. It cannot rewrite the action,
//! grant Codex approval, or report its own infrastructure failure as a
//! decision: the error frame `ag.external-authorization-error:v1` is mapped
//! by the caller to infrastructure failure, never to a refusal or an
//! indeterminate outcome.
//!
//! Digest fields are carried as [`Sha256Digest`], a validated newtype: the
//! exact text `sha256:` followed by 64 lowercase hexadecimal characters.
//! Anything else fails deserialization and therefore fails closed as a
//! malformed frame.
//!
//! The stage vocabulary reuses
//! [`ReviewStage`](codex_external_reviewer::ReviewStage) from the review
//! protocol: the authorization stage of one occurrence is exactly the review
//! stage that produced its admissibility determination.

use std::fmt;
use std::str::FromStr;

use serde::Deserialize;
use serde::Serialize;
use serde::de;

use codex_external_reviewer::ReviewStage;

/// Exact request schema.
pub const REQUEST_SCHEMA_V1: &str = "ag.external-authorization-request:v1";

/// Exact decision-response schema.
pub const RESPONSE_SCHEMA_V1: &str = "ag.external-authorization:v1";

/// Exact non-decision error-response schema.
pub const ERROR_SCHEMA_V1: &str = "ag.external-authorization-error:v1";

/// Exact read-only adjudication lookup request schema.
pub const LOOKUP_REQUEST_SCHEMA_V1: &str = "ag.external-authorization-lookup-request:v1";

/// Exact read-only adjudication lookup response schema.
pub const LOOKUP_RESPONSE_SCHEMA_V1: &str = "ag.external-authorization-lookup:v1";

/// Maximum serialized authorization request the client will send.
pub const MAX_REQUEST_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Maximum serialized authorization response the client will read.
pub const MAX_RESPONSE_FRAME_BYTES: usize = 64 * 1024;

/// Maximum peer-supplied reason length. Oversized reasons make the frame
/// malformed and fail closed.
pub const MAX_REASON_CHARS: usize = 4_000;

/// The only admissibility decision AG will consider; a non-Continue
/// admissibility result never reaches the authorization stage.
pub const ADMISSIBILITY_DECISION_CONTINUE: &str = "continue";

const SHA256_PREFIX: &str = "sha256:";
const SHA256_HEX_LENGTH: usize = 64;
const SHA256_TEXT_LENGTH: usize = SHA256_PREFIX.len() + SHA256_HEX_LENGTH;

/// A validated `sha256:<64 lowercase hex>` digest string.
///
/// Text and serde representations are exactly the canonical form; alternate
/// algorithms, uppercase hex, and bare hexadecimal are rejected.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Sha256Digest(String);

/// Why a string is not a canonical SHA-256 digest.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid sha256 digest: {0}")]
pub struct DigestParseError(String);

impl Sha256Digest {
    /// Hashes `bytes` with SHA-256 into the canonical text form.
    pub fn hash_bytes(bytes: &[u8]) -> Self {
        // The reviewer's helper always produces the canonical form.
        Self(codex_external_reviewer::sha256_digest(bytes))
    }

    /// Parses the exact canonical representation.
    pub fn parse(value: &str) -> Result<Self, DigestParseError> {
        if value.len() != SHA256_TEXT_LENGTH {
            return Err(DigestParseError(format!(
                "expected {SHA256_TEXT_LENGTH} characters, got {}",
                value.len()
            )));
        }
        if !value.starts_with(SHA256_PREFIX) {
            return Err(DigestParseError(format!(
                "expected the {SHA256_PREFIX:?} prefix"
            )));
        }
        if let Some((index, character)) = value[SHA256_PREFIX.len()..]
            .char_indices()
            .find(|(_, character)| !character.is_ascii_digit() && !matches!(character, 'a'..='f'))
        {
            return Err(DigestParseError(format!(
                "non-lowercase-hex character {character:?} at offset {index}"
            )));
        }
        Ok(Self(value.to_string()))
    }

    /// The canonical textual representation.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Sha256Digest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for Sha256Digest {
    type Err = DigestParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl Serialize for Sha256Digest {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Sha256Digest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(de::Error::custom)
    }
}

/// Occurrence identity and stage of the exact action under adjudication.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationOccurrenceV1 {
    /// Fresh unique identity of this authorization occurrence (a UUID); the
    /// daemon adjudicates each value at most once.
    pub authorization_occurrence_id: String,
    pub session_id: String,
    pub thread_id: String,
    pub turn_id: String,
    pub call_id: String,
    /// Exact occurrence stage; must agree with `action.work_schema`.
    pub stage: ReviewStage,
}

/// Digest-bound exact action under adjudication.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationActionV1 {
    /// Exact typed work schema for the action family.
    pub work_schema: String,
    /// Canonical JSON of the exact action. The daemon hashes these bytes
    /// verbatim; it never re-canonicalizes.
    pub canonical_json: String,
    /// SHA-256 of `canonical_json`; recomputed and compared by the daemon.
    pub action_digest: Sha256Digest,
}

/// One admissibility evidence citation. AG treats these as opaque; the wire
/// contract requires complete provenance on every entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationEvidenceUseV1 {
    pub requirement_id: String,
    pub fact_id: String,
    pub receipt_id: Sha256Digest,
    pub qualifier_id: String,
    pub qualifier_revision: String,
}

/// The declarative-admissibility determination the authorization request is
/// predicated on.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissibilityBlockV1 {
    pub profile_id: String,
    pub profile_revision: String,
    /// Always exactly `continue`; AG never rescues a non-Continue result.
    pub decision: String,
    pub evaluation_time_unix_ms: u64,
    pub evidence_used: Vec<AuthorizationEvidenceUseV1>,
    /// Digest of the complete admissibility receipt; AG pins it as the
    /// opaque observation-basis identity.
    pub receipt_digest: Sha256Digest,
}

/// The exact external-authorization request frame.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationRequestV1 {
    pub schema: String,
    /// Client request identity (a UUID), echoed on every response.
    pub request_id: String,
    pub occurrence: AuthorizationOccurrenceV1,
    pub action: AuthorizationActionV1,
    /// Exact governed subject digest the standing store keys on.
    pub subject_digest: Sha256Digest,
    /// Exact governed scope digest the standing store keys on.
    pub scope_digest: Sha256Digest,
    pub admissibility: AdmissibilityBlockV1,
}

/// Exact read-only lookup for one previously custodied request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationLookupRequestV1 {
    pub schema: String,
    /// Fresh lookup correlation identity.
    pub lookup_request_id: String,
    /// Original authorization request identity.
    pub authorization_request_id: String,
    /// Exact authorization occurrence identity.
    pub authorization_occurrence_id: String,
    /// SHA-256 of the complete serialized original request.
    pub request_digest: Sha256Digest,
}

/// The closed wire decision vocabulary.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorizationDecisionV1 {
    /// AG durably spent the one-use authorization.
    Authorized,
    /// AG refused; no authority exists for this occurrence.
    Refused,
    /// A genuinely unresolved operational state; no decision exists.
    Indeterminate,
}

/// Authorization refs present only when the decision is `authorized`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationOutcomeV1 {
    pub campaign_id: String,
    pub ag_occurrence_id: String,
    pub authorization_ref: String,
    pub spend_ref: String,
    pub issuance_ref: String,
    pub standing_resolution_ref: String,
    pub mandate_ref: String,
    /// Exclusive standing-answer deadline consumed at spend.
    pub standing_expires_at_unix_ms: u64,
}

/// Refusal detail present only when the decision is `refused`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefusalDetailV1 {
    /// Stable refusal code, for example `absent_standing` or
    /// `occurrence_already_adjudicated`.
    pub code: String,
    pub reason: String,
}

/// Indeterminate detail present only when the decision is `indeterminate`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndeterminateDetailV1 {
    pub kinds: Vec<String>,
    pub reason: String,
}

/// The exact external-authorization decision response frame.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationResponseV1 {
    pub schema: String,
    /// Echoed request identity.
    pub request_id: String,
    /// Echoed `authorization_occurrence_id`.
    pub occurrence_id: String,
    /// Echoed action digest.
    pub action_digest: Sha256Digest,
    /// Echoed admissibility receipt digest.
    pub admissibility_receipt_digest: Sha256Digest,
    pub decision: AuthorizationDecisionV1,
    pub evaluated_at_unix_ms: u64,
    /// Present only for `authorized`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization: Option<AuthorizationOutcomeV1>,
    /// Present only for `refused`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<RefusalDetailV1>,
    /// Present only for `indeterminate`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<IndeterminateDetailV1>,
}

/// Closed read-only lookup status.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorizationLookupStatusV1 {
    /// No daemon-custodied request exists for the exact occurrence.
    NotFound,
    /// Request custody exists but no durable decision is available.
    OutcomeUnknown,
    /// A durable decision exists and is returned exactly.
    Resolved,
}

/// Exact read-only lookup response.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationLookupResponseV1 {
    pub schema: String,
    pub lookup_request_id: String,
    pub authorization_request_id: String,
    pub authorization_occurrence_id: String,
    pub request_digest: Sha256Digest,
    pub status: AuthorizationLookupStatusV1,
    /// Present exactly when `status` is `resolved`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<AuthorizationResponseV1>,
}

impl AuthorizationResponseV1 {
    /// Reason strings are untrusted peer output; enforce the bound.
    pub fn reason_within_bounds(&self) -> bool {
        let reason = match (&self.refusal, &self.failure) {
            (Some(refusal), _) => &refusal.reason,
            (_, Some(failure)) => &failure.reason,
            (None, None) => return true,
        };
        reason.chars().count() <= MAX_REASON_CHARS
    }
}

/// The closed non-decision error kinds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorizationErrorKindV1 {
    /// The request violated the wire contract; no decision was recorded.
    InvalidRequest,
    /// A daemon-internal failure; no decision was recorded.
    Infrastructure,
}

/// A non-decision error response: invalid input or daemon-internal failure.
/// The client maps this to infrastructure failure; it is never a refusal and
/// never an indeterminate decision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationErrorV1 {
    pub schema: String,
    /// Echoed request identity when the request decoded far enough to have
    /// one; otherwise absent.
    pub request_id: Option<String>,
    pub kind: AuthorizationErrorKindV1,
    pub reason: String,
}

impl AuthorizationErrorV1 {
    /// Reason strings are untrusted peer output; enforce the bound.
    pub fn reason_within_bounds(&self) -> bool {
        self.reason.chars().count() <= MAX_REASON_CHARS
    }
}

/// Reads just the schema discriminant of a response frame. Unknown schemas
/// are malformed input, not a decision.
#[derive(Deserialize)]
pub(crate) struct SchemaPeek {
    pub schema: String,
}

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;
