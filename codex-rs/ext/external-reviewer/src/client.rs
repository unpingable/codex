//! Codex-side client for the external reviewer transport.
//!
//! One review occurrence uses one short-lived Unix socket connection, so a
//! response is bound to its request by both the connection and an explicit
//! request id. Every transport, protocol, identity, timeout, or size failure
//! maps to [`ReviewTransportError`], which callers surface as `ReviewerFailed`
//! and fail closed. The client never retries: a retry could not prove the
//! first attempt produced no decision.

use std::os::unix::fs::FileTypeExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use codex_extension_api::AdmissibilityReceiptV1;
use tokio::net::UnixStream;
use tracing::debug;
use uuid::Uuid;

use crate::evidence::EvidenceSetV1;

use crate::framing;
use crate::protocol::MAX_REQUEST_FRAME_BYTES;
use crate::protocol::MAX_RESPONSE_FRAME_BYTES;
use crate::protocol::PROTOCOL_VERSION;
use crate::protocol::ReviewAction;
use crate::protocol::ReviewDecisionV1;
use crate::protocol::ReviewOccurrence;
use crate::protocol::ReviewRequest;
use crate::protocol::ReviewResponse;
use crate::receipt::WireAdmissibilityReceiptV1;

/// Default bound on one review round trip.
pub const DEFAULT_REVIEW_TIMEOUT: Duration = Duration::from_secs(30);

/// Decision returned by the external reviewer for one occurrence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReviewVerdict {
    Continue {
        /// Receipt of the exact admissibility determination, when the
        /// reviewer evaluated a profile and attached one. Absence is not an
        /// error at this layer.
        admissibility: Option<AdmissibilityReceiptV1>,
    },
    Refuse {
        reason: String,
    },
    Indeterminate {
        reason: String,
    },
}

/// Reviewer infrastructure failure; always fails closed for the occurrence.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct ReviewTransportError(String);

impl ReviewTransportError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    pub fn message(&self) -> &str {
        &self.0
    }
}

/// Resolved configuration for one external reviewer endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExternalReviewerConfig {
    /// Filesystem path of the reviewer daemon's Unix socket.
    pub socket_path: PathBuf,
    /// Bound on one review round trip, including connection setup.
    pub timeout: Duration,
    /// Immutable evidence snapshot attached to every review request. Loaded
    /// from explicit configuration; never acquired from the environment.
    pub evidence: Option<Arc<EvidenceSetV1>>,
    /// Set when a configured evidence file failed to load. Every occurrence
    /// then fails closed as reviewer infrastructure failure instead of being
    /// evaluated without the configured evidence.
    pub evidence_error: Option<String>,
}

/// Client that submits review occurrences to a local reviewer daemon.
pub struct ExternalReviewerClient {
    config: ExternalReviewerConfig,
}

impl ExternalReviewerClient {
    pub fn new(config: ExternalReviewerConfig) -> Self {
        Self { config }
    }

    /// Sends one occurrence and returns the reviewer's decision.
    ///
    /// Cancellation-safe: dropping the returned future closes the connection,
    /// and no response is ever applied to a later occurrence.
    pub async fn review(
        &self,
        occurrence: ReviewOccurrence,
        action: ReviewAction,
    ) -> Result<ReviewVerdict, ReviewTransportError> {
        if let Some(error) = &self.config.evidence_error {
            return Err(ReviewTransportError::new(format!(
                "configured external reviewer evidence is invalid: {error}"
            )));
        }
        let request = ReviewRequest::new(Uuid::new_v4().to_string(), occurrence, action)
            .with_evidence(self.config.evidence.as_deref().cloned());
        let payload = serde_json::to_vec(&request).map_err(|error| {
            ReviewTransportError::new(format!("failed to serialize review request: {error}"))
        })?;
        if payload.len() > MAX_REQUEST_FRAME_BYTES {
            return Err(ReviewTransportError::new(format!(
                "review request of {} bytes exceeds the {MAX_REQUEST_FRAME_BYTES}-byte protocol bound",
                payload.len()
            )));
        }
        debug!(
            request_id = %request.request_id,
            stage = ?request.occurrence.stage,
            call_id = %request.occurrence.call_id,
            payload_bytes = payload.len(),
            "submitting external review request"
        );
        let request_id = request.request_id.clone();
        let round_trip = self.round_trip(payload, &request_id);
        match tokio::time::timeout(self.config.timeout, round_trip).await {
            Ok(result) => result,
            Err(_) => Err(ReviewTransportError::new(format!(
                "external reviewer did not answer within {:?}",
                self.config.timeout
            ))),
        }
    }

    async fn round_trip(
        &self,
        payload: Vec<u8>,
        request_id: &str,
    ) -> Result<ReviewVerdict, ReviewTransportError> {
        let socket_path = &self.config.socket_path;
        validate_socket_path(socket_path)?;
        let mut stream = UnixStream::connect(socket_path).await.map_err(|error| {
            ReviewTransportError::new(format!(
                "failed to connect to external reviewer at {}: {error}",
                socket_path.display()
            ))
        })?;
        validate_peer_identity(&stream)?;
        framing::write_frame(&mut stream, &payload, MAX_REQUEST_FRAME_BYTES)
            .await
            .map_err(|error| {
                ReviewTransportError::new(format!("failed to send review request: {error}"))
            })?;
        let response_frame = framing::read_frame(&mut stream, MAX_RESPONSE_FRAME_BYTES)
            .await
            .map_err(|error| {
                ReviewTransportError::new(format!("failed to read reviewer response: {error}"))
            })?
            .ok_or_else(|| {
                ReviewTransportError::new(
                    "external reviewer closed the connection without a response",
                )
            })?;
        let response: ReviewResponse =
            serde_json::from_slice(&response_frame).map_err(|error| {
                ReviewTransportError::new(format!("malformed reviewer response: {error}"))
            })?;
        if response.protocol != PROTOCOL_VERSION {
            return Err(ReviewTransportError::new(format!(
                "reviewer responded with unsupported protocol {:?}",
                response.protocol
            )));
        }
        if response.request_id != request_id {
            return Err(ReviewTransportError::new(
                "reviewer response did not match the request id",
            ));
        }
        if !response.decision.reason_within_bounds() {
            return Err(ReviewTransportError::new(
                "reviewer decision reason exceeds the protocol bound",
            ));
        }
        Ok(match response.decision {
            ReviewDecisionV1::Continue => ReviewVerdict::Continue {
                admissibility: response
                    .admissibility
                    .map(WireAdmissibilityReceiptV1::try_into_receipt)
                    .transpose()
                    .map_err(|error| {
                        ReviewTransportError::new(format!(
                            "reviewer returned an invalid admissibility receipt: {error}"
                        ))
                    })?,
            },
            ReviewDecisionV1::Refuse { reason } => ReviewVerdict::Refuse { reason },
            ReviewDecisionV1::Indeterminate { reason } => ReviewVerdict::Indeterminate { reason },
        })
    }
}

/// A configured socket path must be a socket (not a symlink) owned by this
/// user, under a parent directory owned by this user. A pathname alone is not
/// authentication; peer credentials are checked separately after connect.
fn validate_socket_path(socket_path: &Path) -> Result<(), ReviewTransportError> {
    let metadata = std::fs::symlink_metadata(socket_path).map_err(|error| {
        ReviewTransportError::new(format!(
            "external reviewer socket {} is unavailable: {error}",
            socket_path.display()
        ))
    })?;
    let euid = unsafe { libc::geteuid() };
    if !metadata.file_type().is_socket() {
        return Err(ReviewTransportError::new(format!(
            "external reviewer path {} is not a socket",
            socket_path.display()
        )));
    }
    if metadata.uid() != euid {
        return Err(ReviewTransportError::new(format!(
            "external reviewer socket {} is owned by uid {}, expected {euid}",
            socket_path.display(),
            metadata.uid()
        )));
    }
    let parent = socket_path.parent().ok_or_else(|| {
        ReviewTransportError::new("external reviewer socket path has no parent directory")
    })?;
    let parent_metadata = std::fs::symlink_metadata(parent).map_err(|error| {
        ReviewTransportError::new(format!(
            "external reviewer socket directory {} is unavailable: {error}",
            parent.display()
        ))
    })?;
    if parent_metadata.uid() != euid {
        return Err(ReviewTransportError::new(format!(
            "external reviewer socket directory {} is owned by uid {}, expected {euid}",
            parent.display(),
            parent_metadata.uid()
        )));
    }
    Ok(())
}

/// The connected peer must run as this user's effective uid; other local
/// users must not be able to substitute a reviewer.
fn validate_peer_identity(stream: &UnixStream) -> Result<(), ReviewTransportError> {
    let credentials = stream.peer_cred().map_err(|error| {
        ReviewTransportError::new(format!(
            "failed to read external reviewer peer credentials: {error}"
        ))
    })?;
    let euid = unsafe { libc::geteuid() };
    if credentials.uid() != euid {
        return Err(ReviewTransportError::new(format!(
            "external reviewer peer runs as uid {}, expected {euid}",
            credentials.uid()
        )));
    }
    Ok(())
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
