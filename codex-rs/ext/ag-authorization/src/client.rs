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

use crate::protocol::AuthorizationErrorV1;
use crate::protocol::AuthorizationRequestV1;
use crate::protocol::AuthorizationResponseV1;
use crate::protocol::ERROR_SCHEMA_V1;
use crate::protocol::MAX_REQUEST_FRAME_BYTES;
use crate::protocol::MAX_RESPONSE_FRAME_BYTES;
use crate::protocol::RESPONSE_SCHEMA_V1;
use crate::protocol::SchemaPeek;

/// Default bound on one authorization round trip.
pub const DEFAULT_AUTHORIZATION_TIMEOUT: Duration = Duration::from_secs(30);

/// AG authorizer infrastructure failure; always fails closed for the
/// occurrence and is never a decision.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct AuthorizationTransportError(String);

impl AuthorizationTransportError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    pub fn message(&self) -> &str {
        &self.0
    }
}

/// Resolved configuration for one AG authorizer endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgAuthorizerConfig {
    /// Filesystem path of the AG daemon's Unix socket.
    pub socket_path: PathBuf,
    /// Bound on one authorization round trip, including connection setup.
    pub timeout: Duration,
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
        debug!(
            request_id = %request.request_id,
            stage = ?request.occurrence.stage,
            call_id = %request.occurrence.call_id,
            payload_bytes = payload.len(),
            "submitting AG authorization request"
        );
        let round_trip = self.round_trip(payload, &request.request_id);
        match tokio::time::timeout(self.config.timeout, round_trip).await {
            Ok(result) => result,
            Err(_) => Err(AuthorizationTransportError::new(format!(
                "AG authorizer did not answer within {:?}",
                self.config.timeout
            ))),
        }
    }

    async fn round_trip(
        &self,
        payload: Vec<u8>,
        request_id: &str,
    ) -> Result<AuthorizationResponseV1, AuthorizationTransportError> {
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
        let peek: SchemaPeek = serde_json::from_slice(&response_frame).map_err(|error| {
            AuthorizationTransportError::new(format!("malformed authorizer response: {error}"))
        })?;
        match peek.schema.as_str() {
            RESPONSE_SCHEMA_V1 => {
                let response: AuthorizationResponseV1 = serde_json::from_slice(&response_frame)
                    .map_err(|error| {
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
            ERROR_SCHEMA_V1 => {
                // A non-decision error frame: infrastructure failure, never
                // a refusal or an indeterminate decision.
                let error: AuthorizationErrorV1 =
                    serde_json::from_slice(&response_frame).map_err(|parse_error| {
                        AuthorizationTransportError::new(format!(
                            "malformed authorizer error response: {parse_error}"
                        ))
                    })?;
                if !error.reason_within_bounds() {
                    return Err(AuthorizationTransportError::new(
                        "authorizer error reason exceeds the protocol bound",
                    ));
                }
                Err(AuthorizationTransportError::new(format!(
                    "AG authorizer reported {:?}: {}",
                    error.kind, error.reason
                )))
            }
            other => Err(AuthorizationTransportError::new(format!(
                "authorizer responded with unknown schema {other:?}"
            ))),
        }
    }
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
