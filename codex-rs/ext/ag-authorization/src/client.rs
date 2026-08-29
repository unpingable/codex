//! Codex-side client for the AG authorization transport.
//!
//! One authorization occurrence uses one short-lived Unix socket connection,
//! so a response is bound to its request by both the connection and an
//! explicit request id. Every transport, protocol, identity, timeout, size,
//! or error-frame outcome maps to [`AuthorizationTransportError`] — daemon
//! infrastructure failure, which callers must fail closed. An
//! `ag.external-authorization-error:v1` frame is never a decision. The
//! client never retries: a retry could not prove the first attempt produced
//! no adjudication.
//!
//! Custody mirrors the external reviewer client: the socket path must be a
//! real socket (not a symlink) owned by this user under a directory owned by
//! this user, and the connected peer must run as this user's effective uid.

use std::os::unix::fs::FileTypeExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use codex_external_reviewer::read_frame;
use codex_external_reviewer::write_frame;
use tokio::net::UnixStream;
use tracing::debug;
use uuid::Uuid;

use crate::custody::PendingRequestCustody;
use crate::protocol::AuthorizationErrorV1;
use crate::protocol::AuthorizationLookupRequestV1;
use crate::protocol::AuthorizationLookupResponseV1;
use crate::protocol::AuthorizationLookupStatusV1;
use crate::protocol::AuthorizationRequestV1;
use crate::protocol::AuthorizationResponseV1;
use crate::protocol::ERROR_SCHEMA_V1;
use crate::protocol::LOOKUP_REQUEST_SCHEMA_V1;
use crate::protocol::LOOKUP_RESPONSE_SCHEMA_V1;
use crate::protocol::MAX_REQUEST_FRAME_BYTES;
use crate::protocol::MAX_RESPONSE_FRAME_BYTES;
use crate::protocol::RESPONSE_SCHEMA_V1;
use crate::protocol::SchemaPeek;
use crate::protocol::Sha256Digest;

/// Default bound on one authorization round trip.
pub const DEFAULT_AUTHORIZATION_TIMEOUT: Duration = Duration::from_secs(30);

/// AG authorizer infrastructure failure; always fails closed for the
/// occurrence and is never a decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthorizationTransportFailureKindV1 {
    /// No complete peer decision is available, but no send is known to have happened.
    Infrastructure,
    /// The request was under durable pre-send custody and its result is unresolved.
    OutcomeUnknown,
    /// A prior unresolved request prevents a fresh occurrence.
    PriorOutcomeUnknown,
    /// The exact occurrence already has a terminal custody record.
    OccurrenceAlreadyResolved,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct AuthorizationTransportError {
    kind: AuthorizationTransportFailureKindV1,
    message: String,
}

impl AuthorizationTransportError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            kind: AuthorizationTransportFailureKindV1::Infrastructure,
            message: message.into(),
        }
    }

    pub(crate) fn outcome_unknown(message: impl Into<String>) -> Self {
        Self {
            kind: AuthorizationTransportFailureKindV1::OutcomeUnknown,
            message: message.into(),
        }
    }

    pub(crate) fn prior_outcome_unknown(message: impl Into<String>) -> Self {
        Self {
            kind: AuthorizationTransportFailureKindV1::PriorOutcomeUnknown,
            message: message.into(),
        }
    }

    pub(crate) fn occurrence_already_resolved(message: impl Into<String>) -> Self {
        Self {
            kind: AuthorizationTransportFailureKindV1::OccurrenceAlreadyResolved,
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn kind(&self) -> AuthorizationTransportFailureKindV1 {
        self.kind
    }
}

/// Resolved configuration for one AG authorizer endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgAuthorizerConfig {
    /// Filesystem path of the AG daemon's Unix socket.
    pub socket_path: PathBuf,
    /// Existing mode-0700 directory for durable client request custody.
    pub custody_dir: PathBuf,
    /// Bound on one authorization round trip, including connection setup.
    pub timeout: Duration,
}

/// Exact result of a read-only reconciliation lookup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthorizationReconciliationV1 {
    /// AG has no request custody for the exact occurrence.
    NotFound,
    /// AG has request custody but no durable decision.
    OutcomeUnknown,
    /// AG returned the exact durable decision.
    Resolved(AuthorizationResponseV1),
}

/// Client that submits authorization occurrences to a local AG daemon.
pub struct AgAuthorizationClient {
    config: AgAuthorizerConfig,
}

impl AgAuthorizationClient {
    pub fn new(config: AgAuthorizerConfig) -> Self {
        Self { config }
    }

    /// Sends one request and returns the daemon's decision response.
    ///
    /// Cancellation-safe: dropping the returned future closes the
    /// connection, and no response is ever applied to a later occurrence.
    /// An error frame from the daemon is infrastructure failure here, never
    /// a decision.
    pub async fn authorize(
        &self,
        request: &AuthorizationRequestV1,
    ) -> Result<AuthorizationResponseV1, AuthorizationTransportError> {
        let payload = serde_json::to_vec(request).map_err(|error| {
            AuthorizationTransportError::new(format!(
                "failed to serialize authorization request: {error}"
            ))
        })?;
        if payload.len() > MAX_REQUEST_FRAME_BYTES {
            return Err(AuthorizationTransportError::new(format!(
                "authorization request of {} bytes exceeds the {MAX_REQUEST_FRAME_BYTES}-byte protocol bound",
                payload.len()
            )));
        }
        let custody = PendingRequestCustody::claim(&self.config.custody_dir, request, &payload)?;
        debug!(
            request_id = %request.request_id,
            stage = ?request.occurrence.stage,
            call_id = %request.occurrence.call_id,
            payload_bytes = payload.len(),
            "submitting AG authorization request"
        );
        let round_trip = self.round_trip(payload, &request.request_id);
        let response = match tokio::time::timeout(self.config.timeout, round_trip).await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                return Err(AuthorizationTransportError::outcome_unknown(format!(
                    "authorization result is unknown after transport failure: {error}"
                )));
            }
            Err(_) => {
                return Err(AuthorizationTransportError::outcome_unknown(format!(
                    "AG authorizer did not answer within {:?}",
                    self.config.timeout
                )));
            }
        };
        validate_decision_response(request, &response).map_err(|error| {
            AuthorizationTransportError::outcome_unknown(format!(
                "authorization result is unknown after an invalid response: {error}"
            ))
        })?;
        custody.resolve_decision(&response).map_err(|error| {
            AuthorizationTransportError::outcome_unknown(format!(
                "authorization decision was received but custody finalization failed: {error}"
            ))
        })?;
        Ok(response)
    }

    /// Reconciles the one exact pending request through AG's read-only lookup.
    /// No authorization request, engine transition, spend, or execution occurs.
    pub async fn reconcile(
        &self,
        request: &AuthorizationRequestV1,
    ) -> Result<AuthorizationReconciliationV1, AuthorizationTransportError> {
        let custody = PendingRequestCustody::load_exact(&self.config.custody_dir, request)?;
        let request_bytes = serde_json::to_vec(request).map_err(|error| {
            AuthorizationTransportError::new(format!(
                "failed to serialize pending authorization request: {error}"
            ))
        })?;
        let lookup = AuthorizationLookupRequestV1 {
            schema: LOOKUP_REQUEST_SCHEMA_V1.to_string(),
            lookup_request_id: Uuid::new_v4().to_string(),
            authorization_request_id: request.request_id.clone(),
            authorization_occurrence_id: request.occurrence.authorization_occurrence_id.clone(),
            request_digest: Sha256Digest::hash_bytes(&request_bytes),
        };
        let payload = serde_json::to_vec(&lookup).map_err(|error| {
            AuthorizationTransportError::new(format!(
                "failed to serialize authorization lookup: {error}"
            ))
        })?;
        let round_trip = self.lookup_round_trip(payload, &lookup.lookup_request_id);
        let response = match tokio::time::timeout(self.config.timeout, round_trip).await {
            Ok(result) => result?,
            Err(_) => {
                return Err(AuthorizationTransportError::outcome_unknown(format!(
                    "AG lookup did not answer within {:?}",
                    self.config.timeout
                )));
            }
        };
        validate_lookup_response(&lookup, &response)?;
        match response.status {
            AuthorizationLookupStatusV1::NotFound => {
                custody.resolve_not_found(&response)?;
                Ok(AuthorizationReconciliationV1::NotFound)
            }
            AuthorizationLookupStatusV1::OutcomeUnknown => {
                Ok(AuthorizationReconciliationV1::OutcomeUnknown)
            }
            AuthorizationLookupStatusV1::Resolved => {
                let outcome = response.outcome.as_ref().ok_or_else(|| {
                    AuthorizationTransportError::new("resolved lookup lacks its durable outcome")
                })?;
                validate_decision_response(request, outcome)?;
                custody.resolve_decision(outcome)?;
                Ok(AuthorizationReconciliationV1::Resolved(outcome.clone()))
            }
        }
    }

    async fn round_trip(
        &self,
        payload: Vec<u8>,
        request_id: &str,
    ) -> Result<AuthorizationResponseV1, AuthorizationTransportError> {
        let response_frame = self.exchange(payload).await?;
        parse_decision_frame(&response_frame, request_id)
    }

    async fn lookup_round_trip(
        &self,
        payload: Vec<u8>,
        lookup_request_id: &str,
    ) -> Result<AuthorizationLookupResponseV1, AuthorizationTransportError> {
        let response_frame = self.exchange(payload).await?;
        let peek: SchemaPeek = serde_json::from_slice(&response_frame).map_err(|error| {
            AuthorizationTransportError::new(format!("malformed authorizer response: {error}"))
        })?;
        match peek.schema.as_str() {
            LOOKUP_RESPONSE_SCHEMA_V1 => {
                let response: AuthorizationLookupResponseV1 =
                    serde_json::from_slice(&response_frame).map_err(|error| {
                        AuthorizationTransportError::new(format!(
                            "malformed authorizer lookup response: {error}"
                        ))
                    })?;
                if response.lookup_request_id != lookup_request_id {
                    return Err(AuthorizationTransportError::new(
                        "authorizer lookup response did not match the lookup request id",
                    ));
                }
                Ok(response)
            }
            ERROR_SCHEMA_V1 => Err(parse_error_frame(&response_frame)?),
            other => Err(AuthorizationTransportError::new(format!(
                "authorizer lookup responded with unknown schema {other:?}"
            ))),
        }
    }

    async fn exchange(&self, payload: Vec<u8>) -> Result<Vec<u8>, AuthorizationTransportError> {
        let socket_path = &self.config.socket_path;
        validate_socket_path(socket_path)?;
        let mut stream = UnixStream::connect(socket_path).await.map_err(|error| {
            AuthorizationTransportError::new(format!(
                "failed to connect to AG authorizer at {}: {error}",
                socket_path.display()
            ))
        })?;
        validate_peer_identity(&stream)?;
        write_frame(&mut stream, &payload, MAX_REQUEST_FRAME_BYTES)
            .await
            .map_err(|error| {
                AuthorizationTransportError::new(format!(
                    "failed to send authorization request: {error}"
                ))
            })?;
        let response_frame = read_frame(&mut stream, MAX_RESPONSE_FRAME_BYTES)
            .await
            .map_err(|error| {
                AuthorizationTransportError::new(format!(
                    "failed to read authorizer response: {error}"
                ))
            })?
            .ok_or_else(|| {
                AuthorizationTransportError::new(
                    "AG authorizer closed the connection without a response",
                )
            })?;
        Ok(response_frame)
    }
}

fn parse_error_frame(
    frame: &[u8],
) -> Result<AuthorizationTransportError, AuthorizationTransportError> {
    let error: AuthorizationErrorV1 = serde_json::from_slice(frame).map_err(|parse_error| {
        AuthorizationTransportError::new(format!(
            "malformed authorizer error response: {parse_error}"
        ))
    })?;
    if !error.reason_within_bounds() {
        return Err(AuthorizationTransportError::new(
            "authorizer error reason exceeds the protocol bound",
        ));
    }
    Ok(AuthorizationTransportError::new(format!(
        "AG authorizer reported {:?}: {}",
        error.kind, error.reason
    )))
}

fn parse_decision_frame(
    frame: &[u8],
    request_id: &str,
) -> Result<AuthorizationResponseV1, AuthorizationTransportError> {
    let peek: SchemaPeek = serde_json::from_slice(frame).map_err(|error| {
        AuthorizationTransportError::new(format!("malformed authorizer response: {error}"))
    })?;
    match peek.schema.as_str() {
        RESPONSE_SCHEMA_V1 => {
            let response: AuthorizationResponseV1 =
                serde_json::from_slice(frame).map_err(|error| {
                    AuthorizationTransportError::new(format!(
                        "malformed authorizer response: {error}"
                    ))
                })?;
            if response.request_id != request_id {
                return Err(AuthorizationTransportError::new(
                    "authorizer response did not match the request id",
                ));
            }
            if !response.reason_within_bounds() {
                return Err(AuthorizationTransportError::new(
                    "authorizer response reason exceeds the protocol bound",
                ));
            }
            Ok(response)
        }
        ERROR_SCHEMA_V1 => Err(parse_error_frame(frame)?),
        other => Err(AuthorizationTransportError::new(format!(
            "authorizer responded with unknown schema {other:?}"
        ))),
    }
}

fn validate_decision_response(
    request: &AuthorizationRequestV1,
    response: &AuthorizationResponseV1,
) -> Result<(), AuthorizationTransportError> {
    if response.request_id != request.request_id
        || response.occurrence_id != request.occurrence.authorization_occurrence_id
        || response.action_digest != request.action.action_digest
        || response.admissibility_receipt_digest != request.admissibility.receipt_digest
    {
        return Err(AuthorizationTransportError::new(
            "authorizer decision did not match the exact custodied request",
        ));
    }
    let blocks_are_consistent = match response.decision {
        crate::protocol::AuthorizationDecisionV1::Authorized => {
            response.authorization.is_some()
                && response.refusal.is_none()
                && response.failure.is_none()
        }
        crate::protocol::AuthorizationDecisionV1::Refused => {
            response.authorization.is_none()
                && response.refusal.is_some()
                && response.failure.is_none()
        }
        crate::protocol::AuthorizationDecisionV1::Indeterminate => {
            response.authorization.is_none()
                && response.refusal.is_none()
                && response.failure.is_some()
        }
    };
    if !blocks_are_consistent || !response.reason_within_bounds() {
        return Err(AuthorizationTransportError::new(
            "authorizer decision has inconsistent or oversized conditional detail",
        ));
    }
    Ok(())
}

fn validate_lookup_response(
    request: &AuthorizationLookupRequestV1,
    response: &AuthorizationLookupResponseV1,
) -> Result<(), AuthorizationTransportError> {
    if response.lookup_request_id != request.lookup_request_id
        || response.authorization_request_id != request.authorization_request_id
        || response.authorization_occurrence_id != request.authorization_occurrence_id
        || response.request_digest != request.request_digest
    {
        return Err(AuthorizationTransportError::new(
            "authorizer lookup response did not match the exact lookup request",
        ));
    }
    let outcome_is_consistent = match response.status {
        AuthorizationLookupStatusV1::NotFound | AuthorizationLookupStatusV1::OutcomeUnknown => {
            response.outcome.is_none()
        }
        AuthorizationLookupStatusV1::Resolved => response.outcome.is_some(),
    };
    if !outcome_is_consistent {
        return Err(AuthorizationTransportError::new(
            "authorizer lookup response has an inconsistent outcome block",
        ));
    }
    Ok(())
}

/// A configured socket path must be a socket (not a symlink) owned by this
/// user, under a parent directory owned by this user. A pathname alone is
/// not authentication; peer credentials are checked separately after
/// connect.
fn validate_socket_path(socket_path: &Path) -> Result<(), AuthorizationTransportError> {
    let metadata = std::fs::symlink_metadata(socket_path).map_err(|error| {
        AuthorizationTransportError::new(format!(
            "AG authorizer socket {} is unavailable: {error}",
            socket_path.display()
        ))
    })?;
    let euid = unsafe { libc::geteuid() };
    if !metadata.file_type().is_socket() {
        return Err(AuthorizationTransportError::new(format!(
            "AG authorizer path {} is not a socket",
            socket_path.display()
        )));
    }
    if metadata.uid() != euid {
        return Err(AuthorizationTransportError::new(format!(
            "AG authorizer socket {} is owned by uid {}, expected {euid}",
            socket_path.display(),
            metadata.uid()
        )));
    }
    let parent = socket_path.parent().ok_or_else(|| {
        AuthorizationTransportError::new("AG authorizer socket path has no parent directory")
    })?;
    let parent_metadata = std::fs::symlink_metadata(parent).map_err(|error| {
        AuthorizationTransportError::new(format!(
            "AG authorizer socket directory {} is unavailable: {error}",
            parent.display()
        ))
    })?;
    if parent_metadata.uid() != euid {
        return Err(AuthorizationTransportError::new(format!(
            "AG authorizer socket directory {} is owned by uid {}, expected {euid}",
            parent.display(),
            parent_metadata.uid()
        )));
    }
    Ok(())
}

/// The connected peer must run as this user's effective uid; other local
/// users must not be able to substitute an authorizer.
fn validate_peer_identity(stream: &UnixStream) -> Result<(), AuthorizationTransportError> {
    let credentials = stream.peer_cred().map_err(|error| {
        AuthorizationTransportError::new(format!(
            "failed to read AG authorizer peer credentials: {error}"
        ))
    })?;
    let euid = unsafe { libc::geteuid() };
    if credentials.uid() != euid {
        return Err(AuthorizationTransportError::new(format!(
            "AG authorizer peer runs as uid {}, expected {euid}",
            credentials.uid()
        )));
    }
    Ok(())
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
