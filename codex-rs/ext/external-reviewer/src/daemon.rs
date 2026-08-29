//! Reference reviewer daemon used for qualification and local testing.
//!
//! The daemon is deliberately stupid: it applies the first matching rule, or
//! a default behavior, to each request and otherwise contains no policy. It
//! also implements deterministic fault modes so Codex-side failure semantics
//! can be qualified. It runs unprivileged and decides only whether Codex may
//! continue to its ordinary handling; it cannot grant approval, rewrite
//! actions, or observe credentials.

use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use serde::Deserialize;
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixListener;
use tokio::net::UnixStream;
use tokio::task::JoinHandle;
use tracing::debug;
use tracing::warn;

use crate::framing;
use crate::protocol::MAX_REQUEST_FRAME_BYTES;
use crate::protocol::MAX_RESPONSE_FRAME_BYTES;
use crate::protocol::PROTOCOL_VERSION;
use crate::protocol::ReviewAction;
use crate::protocol::ReviewDecisionV1;
use crate::protocol::ReviewRequest;
use crate::protocol::ReviewResponse;
use crate::protocol::ReviewStage;
use crate::receipt::WireAdmissibilityEvidenceUseV1;
use crate::receipt::WireAdmissibilityReceiptV1;

/// What the daemon does with a matched request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonBehavior {
    Continue,
    Refuse {
        reason: String,
    },
    Indeterminate {
        reason: String,
    },
    /// Never respond; wait until the client goes away.
    Hang,
    /// Close the connection without any response.
    Disconnect,
    /// Send a frame that is not valid protocol JSON.
    Malformed,
    /// Send a valid response carrying a different request id.
    WrongRequestId,
    /// Send a frame whose declared length exceeds the response bound.
    Oversized,
    /// Send a valid response with an unknown protocol version.
    WrongVersion,
    /// Send a Continue response whose receipt digest does not bind its fields.
    InvalidReceipt,
}

impl DaemonBehavior {
    fn decision(self) -> Option<ReviewDecisionV1> {
        match self {
            Self::Continue => Some(ReviewDecisionV1::Continue),
            Self::Refuse { reason } => Some(ReviewDecisionV1::Refuse { reason }),
            Self::Indeterminate { reason } => Some(ReviewDecisionV1::Indeterminate { reason }),
            _ => None,
        }
    }
}

/// First-match rule keyed on review stage and/or tool name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonRule {
    #[serde(default)]
    pub stage: Option<ReviewStage>,
    #[serde(default)]
    pub tool_name_contains: Option<String>,
    pub behavior: DaemonBehavior,
}

/// Serializable daemon configuration for the reference binary and tests.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonConfig {
    #[serde(default)]
    pub rules: Vec<DaemonRule>,
    pub default_behavior: DaemonBehavior,
}

/// Deterministic local reviewer daemon.
pub struct ReferenceReviewer {
    config: DaemonConfig,
    received: Arc<Mutex<Vec<ReviewRequest>>>,
}

impl ReferenceReviewer {
    pub fn new(config: DaemonConfig) -> Self {
        Self {
            config,
            received: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Every well-formed request the daemon has received, in arrival order.
    pub fn received(&self) -> Arc<Mutex<Vec<ReviewRequest>>> {
        Arc::clone(&self.received)
    }

    fn behavior_for(&self, request: &ReviewRequest) -> DaemonBehavior {
        let tool_name = match &request.action {
            ReviewAction::GenericToolProposal(action) => &action.tool_name,
            ReviewAction::PreparedApplyPatch(action) => &action.tool_name,
            ReviewAction::PreparedMcpCall(action) => &action.tool_name,
        };
        for rule in &self.config.rules {
            let stage_matches = rule
                .stage
                .is_none_or(|stage| stage == request.occurrence.stage);
            let tool_matches = rule
                .tool_name_contains
                .as_ref()
                .is_none_or(|needle| tool_name.contains(needle));
            if stage_matches && tool_matches {
                return rule.behavior.clone();
            }
        }
        self.config.default_behavior.clone()
    }

    /// Binds the socket and serves until the returned handle is aborted.
    ///
    /// The socket path must not already exist (stale sockets are removed by
    /// the operator, not silently unlinked), its parent directory must be
    /// owned by this user, and the socket is created user-only.
    pub async fn serve(self: Arc<Self>, socket_path: &Path) -> std::io::Result<JoinHandle<()>> {
        if socket_path.exists() || socket_path.symlink_metadata().is_ok() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!(
                    "reviewer socket {} already exists; remove the stale socket first",
                    socket_path.display()
                ),
            ));
        }
        if let Some(parent) = socket_path.parent() {
            let metadata = std::fs::symlink_metadata(parent)?;
            if metadata.uid() != unsafe { libc::geteuid() } {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "reviewer socket directory {} is not owned by this user",
                        parent.display()
                    ),
                ));
            }
        }
        let listener = UnixListener::bind(socket_path)?;
        std::fs::set_permissions(socket_path, PermissionsExt::from_mode(0o600))?;

        Ok(tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        let daemon = Arc::clone(&self);
                        tokio::spawn(async move {
                            if let Err(error) = daemon.handle_connection(stream).await {
                                debug!("reviewer connection ended: {error}");
                            }
                        });
                    }
                    Err(error) => {
                        warn!("reviewer accept failed: {error}");
                    }
                }
            }
        }))
    }

    async fn handle_connection(
        &self,
        mut stream: UnixStream,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        // Only same-user clients may submit review occurrences.
        let peer_uid = stream.peer_cred()?.uid();
        let euid = unsafe { libc::geteuid() };
        if peer_uid != euid {
            warn!(peer_uid, euid, "rejecting reviewer client with wrong uid");
            return Ok(());
        }
        let Some(frame) = framing::read_frame(&mut stream, MAX_REQUEST_FRAME_BYTES).await? else {
            return Ok(());
        };
        let request: ReviewRequest = serde_json::from_slice(&frame)?;
        if request.protocol != PROTOCOL_VERSION {
            warn!(protocol = %request.protocol, "rejecting request with unknown protocol");
            return Ok(());
        }
        debug!(
            request_id = %request.request_id,
            stage = ?request.occurrence.stage,
            call_id = %request.occurrence.call_id,
            "received review request"
        );
        self.received
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.clone());
        match self.behavior_for(&request) {
            DaemonBehavior::Hang => {
                // Wait until the client closes, then exit the task.
                let mut buffer = [0u8; 1];
                let _ = stream.read(&mut buffer).await;
            }
            DaemonBehavior::Disconnect => {}
            DaemonBehavior::Malformed => {
                framing::write_frame(
                    &mut stream,
                    b"this is not protocol json",
                    MAX_RESPONSE_FRAME_BYTES,
                )
                .await?;
            }
            DaemonBehavior::WrongRequestId => {
                let response = ReviewResponse::new(
                    "not-the-request-id".to_string(),
                    ReviewDecisionV1::Continue,
                );
                framing::write_frame(
                    &mut stream,
                    &serde_json::to_vec(&response)?,
                    MAX_RESPONSE_FRAME_BYTES,
                )
                .await?;
            }
            DaemonBehavior::Oversized => {
                // Declare a frame larger than the response bound; the client
                // must reject it from the length prefix alone.
                stream
                    .write_all(&((MAX_RESPONSE_FRAME_BYTES as u32 + 1).to_be_bytes()))
                    .await?;
            }
            DaemonBehavior::WrongVersion => {
                let mut response =
                    ReviewResponse::new(request.request_id.clone(), ReviewDecisionV1::Continue);
                response.protocol = "codex.review.v0".to_string();
                framing::write_frame(
                    &mut stream,
                    &serde_json::to_vec(&response)?,
                    MAX_RESPONSE_FRAME_BYTES,
                )
                .await?;
            }
            DaemonBehavior::InvalidReceipt => {
                let response =
                    ReviewResponse::new(request.request_id.clone(), ReviewDecisionV1::Continue)
                        .with_admissibility(Some(WireAdmissibilityReceiptV1 {
                            profile_id: "substitution-fixture".to_string(),
                            profile_revision: "1".to_string(),
                            evaluation_time: 42,
                            evidence_used: vec![WireAdmissibilityEvidenceUseV1 {
                                requirement_id: "req-1".to_string(),
                                fact_id: "fact-1".to_string(),
                                receipt_id: None,
                                qualifier_id: None,
                                qualifier_revision: None,
                            }],
                            receipt_digest: format!("sha256:{}", "e".repeat(64)),
                        }));
                framing::write_frame(
                    &mut stream,
                    &serde_json::to_vec(&response)?,
                    MAX_RESPONSE_FRAME_BYTES,
                )
                .await?;
            }
            behavior => {
                if let Some(decision) = behavior.decision() {
                    let response = ReviewResponse::new(request.request_id.clone(), decision);
                    framing::write_frame(
                        &mut stream,
                        &serde_json::to_vec(&response)?,
                        MAX_RESPONSE_FRAME_BYTES,
                    )
                    .await?;
                }
            }
        }
        Ok(())
    }
}

/// Convenience helper: run a daemon with this config on a fresh socket under
/// `dir` until the returned handle is aborted.
pub async fn serve_for_test(
    dir: &Path,
    config: DaemonConfig,
) -> std::io::Result<(Arc<ReferenceReviewer>, PathBuf, JoinHandle<()>)> {
    let reviewer = Arc::new(ReferenceReviewer::new(config));
    let socket_path = dir.join("reviewer.sock");
    let handle = reviewer.clone().serve(&socket_path).await?;
    Ok((reviewer, socket_path, handle))
}

#[cfg(test)]
#[path = "daemon_tests.rs"]
mod tests;
