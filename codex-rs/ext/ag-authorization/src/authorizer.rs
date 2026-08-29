//! Request construction and response mapping for AG authorization.
//!
//! These are pure functions over the wire types: no sockets, no clocks, no
//! ambient state beyond fresh UUID generation. [`build_request`] binds one
//! exact review occurrence and its admissibility receipt into an
//! authorization request; [`map_response`] validates every echoed identity
//! before producing a typed verdict. Any echo mismatch or structurally
//! inconsistent response is infrastructure failure, never a decision.

use codex_extension_api::AdmissibilityReceiptV1;
use codex_external_reviewer::ReviewAction;
use codex_external_reviewer::ReviewOccurrence;
use codex_external_reviewer::validate_admissibility_receipt;
use uuid::Uuid;

use crate::canonical::action_digest;
use crate::canonical::canonical_json;
use crate::canonical::scope_digest;
use crate::canonical::subject_digest;
use crate::canonical::work_schema_for;
use crate::client::AuthorizationTransportError;
use crate::protocol::ADMISSIBILITY_DECISION_CONTINUE;
use crate::protocol::AdmissibilityBlockV1;
use crate::protocol::AuthorizationActionV1;
use crate::protocol::AuthorizationDecisionV1;
use crate::protocol::AuthorizationEvidenceUseV1;
use crate::protocol::AuthorizationOccurrenceV1;
use crate::protocol::AuthorizationRequestV1;
use crate::protocol::AuthorizationResponseV1;
use crate::protocol::REQUEST_SCHEMA_V1;
use crate::protocol::Sha256Digest;

/// Durable record of one authorized occurrence: every AG ref plus the
/// standing-answer deadline and the daemon's evaluation time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorizedReceiptV1 {
    pub campaign_id: String,
    pub ag_occurrence_id: String,
    pub authorization_ref: String,
    pub spend_ref: String,
    pub issuance_ref: String,
    pub standing_resolution_ref: String,
    pub mandate_ref: String,
    pub standing_expires_at_unix_ms: u64,
    pub evaluated_at_unix_ms: u64,
}

/// The typed authorization outcome for one occurrence. Infrastructure
/// failure is not representable here; it is [`AuthorizationTransportError`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthorizationVerdict {
    Authorized(AuthorizedReceiptV1),
    Refused { code: String, reason: String },
    Indeterminate { kinds: Vec<String>, reason: String },
}

/// Builds the authorization request for one admissibility-Continued
/// occurrence.
///
/// `admissibility` must be the receipt of a `Continue` determination; the
/// wire contract only admits `decision: "continue"`, which is stamped here.
/// A fresh `request_id` and `authorization_occurrence_id` are generated per
/// call and never reused, so each request is a distinct adjudication.
///
/// The AG wire contract requires complete provenance on every evidence
/// citation; a receipt whose evidence use lacks a receipt digest, qualifier
/// id, or qualifier revision cannot be cited and fails closed.
pub fn build_request(
    occurrence: &ReviewOccurrence,
    action: &ReviewAction,
    admissibility: &AdmissibilityReceiptV1,
) -> Result<AuthorizationRequestV1, AuthorizationTransportError> {
    validate_admissibility_receipt(admissibility).map_err(|error| {
        AuthorizationTransportError::new(format!(
            "admissibility receipt identity is inconsistent: {error}"
        ))
    })?;
    let action_value = serde_json::to_value(action).map_err(|error| {
        AuthorizationTransportError::new(format!("failed to serialize review action: {error}"))
    })?;
    let canonical = canonical_json(&action_value);
    let evaluation_time_unix_ms = u64::try_from(admissibility.evaluation_time)
        .ok()
        .and_then(|seconds| seconds.checked_mul(1_000))
        .ok_or_else(|| {
            AuthorizationTransportError::new(format!(
                "admissibility evaluation time {} is not representable on the wire",
                admissibility.evaluation_time
            ))
        })?;
    let evidence_used = admissibility
        .evidence_used
        .iter()
        .map(|used| {
            let receipt_id = used
                .receipt_id
                .as_deref()
                .map(Sha256Digest::parse)
                .transpose()
                .map_err(|error| {
                    AuthorizationTransportError::new(format!(
                        "admissibility evidence use for requirement {:?} has an invalid receipt digest: {error}",
                        used.requirement_id
                    ))
                })?
                .ok_or_else(|| {
                    AuthorizationTransportError::new(format!(
                        "admissibility evidence use for requirement {:?} lacks a receipt digest",
                        used.requirement_id
                    ))
                })?;
            let qualifier_id = used.qualifier_id.clone().ok_or_else(|| {
                AuthorizationTransportError::new(format!(
                    "admissibility evidence use for requirement {:?} lacks a qualifier id",
                    used.requirement_id
                ))
            })?;
            let qualifier_revision = used.qualifier_revision.clone().ok_or_else(|| {
                AuthorizationTransportError::new(format!(
                    "admissibility evidence use for requirement {:?} lacks a qualifier revision",
                    used.requirement_id
                ))
            })?;
            Ok(AuthorizationEvidenceUseV1 {
                requirement_id: used.requirement_id.clone(),
                fact_id: used.fact_id.clone(),
                receipt_id,
                qualifier_id,
                qualifier_revision,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let receipt_digest = Sha256Digest::parse(&admissibility.receipt_digest).map_err(|error| {
        AuthorizationTransportError::new(format!(
            "admissibility receipt digest is invalid: {error}"
        ))
    })?;
    Ok(AuthorizationRequestV1 {
        schema: REQUEST_SCHEMA_V1.to_string(),
        request_id: Uuid::new_v4().to_string(),
        occurrence: AuthorizationOccurrenceV1 {
            authorization_occurrence_id: Uuid::new_v4().to_string(),
            session_id: occurrence.session_id.clone(),
            thread_id: occurrence.thread_id.clone(),
            turn_id: occurrence.turn_id.clone(),
            call_id: occurrence.call_id.clone(),
            stage: occurrence.stage,
        },
        action: AuthorizationActionV1 {
            work_schema: work_schema_for(occurrence.stage).to_string(),
            action_digest: action_digest(&canonical),
            canonical_json: canonical,
        },
        subject_digest: subject_digest(action),
        scope_digest: scope_digest(action),
        admissibility: AdmissibilityBlockV1 {
            profile_id: admissibility.profile_id.clone(),
            profile_revision: admissibility.profile_revision.clone(),
            decision: ADMISSIBILITY_DECISION_CONTINUE.to_string(),
            evaluation_time_unix_ms,
            evidence_used,
            receipt_digest,
        },
    })
}

/// Maps a wire response to a typed verdict for `request`.
///
/// Every echoed identity — request id, occurrence id, action digest, and
/// admissibility receipt digest — must match the request exactly; a
/// mismatch is infrastructure failure, not a decision. The conditional
/// blocks must be consistent with the decision: `authorization` present iff
/// authorized, `refusal` iff refused, `failure` iff indeterminate.
pub fn map_response(
    request: &AuthorizationRequestV1,
    response: &AuthorizationResponseV1,
) -> Result<AuthorizationVerdict, AuthorizationTransportError> {
    if response.request_id != request.request_id {
        return Err(AuthorizationTransportError::new(
            "authorizer response did not match the request id",
        ));
    }
    if response.occurrence_id != request.occurrence.authorization_occurrence_id {
        return Err(AuthorizationTransportError::new(
            "authorizer response did not match the occurrence id",
        ));
    }
    if response.action_digest != request.action.action_digest {
        return Err(AuthorizationTransportError::new(
            "authorizer response did not match the action digest",
        ));
    }
    if response.admissibility_receipt_digest != request.admissibility.receipt_digest {
        return Err(AuthorizationTransportError::new(
            "authorizer response did not match the admissibility receipt digest",
        ));
    }
    match response.decision {
        AuthorizationDecisionV1::Authorized => {
            let Some(outcome) = &response.authorization else {
                return Err(AuthorizationTransportError::new(
                    "authorized response lacks the authorization outcome",
                ));
            };
            if response.refusal.is_some() || response.failure.is_some() {
                return Err(AuthorizationTransportError::new(
                    "authorized response carries refusal or failure detail",
                ));
            }
            Ok(AuthorizationVerdict::Authorized(AuthorizedReceiptV1 {
                campaign_id: outcome.campaign_id.clone(),
                ag_occurrence_id: outcome.ag_occurrence_id.clone(),
                authorization_ref: outcome.authorization_ref.clone(),
                spend_ref: outcome.spend_ref.clone(),
                issuance_ref: outcome.issuance_ref.clone(),
                standing_resolution_ref: outcome.standing_resolution_ref.clone(),
                mandate_ref: outcome.mandate_ref.clone(),
                standing_expires_at_unix_ms: outcome.standing_expires_at_unix_ms,
                evaluated_at_unix_ms: response.evaluated_at_unix_ms,
            }))
        }
        AuthorizationDecisionV1::Refused => {
            let Some(refusal) = &response.refusal else {
                return Err(AuthorizationTransportError::new(
                    "refused response lacks the refusal detail",
                ));
            };
            if response.authorization.is_some() || response.failure.is_some() {
                return Err(AuthorizationTransportError::new(
                    "refused response carries authorization or failure detail",
                ));
            }
            Ok(AuthorizationVerdict::Refused {
                code: refusal.code.clone(),
                reason: refusal.reason.clone(),
            })
        }
        AuthorizationDecisionV1::Indeterminate => {
            let Some(failure) = &response.failure else {
                return Err(AuthorizationTransportError::new(
                    "indeterminate response lacks the failure detail",
                ));
            };
            if response.authorization.is_some() || response.refusal.is_some() {
                return Err(AuthorizationTransportError::new(
                    "indeterminate response carries authorization or refusal detail",
                ));
            }
            Ok(AuthorizationVerdict::Indeterminate {
                kinds: failure.kinds.clone(),
                reason: failure.reason.clone(),
            })
        }
    }
}

#[cfg(test)]
#[path = "authorizer_tests.rs"]
mod tests;
