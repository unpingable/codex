//! Reference AG authorizer daemon used for qualification and local testing.
//!
//! The daemon is deliberately stupid: it applies the first matching rule, or
//! a default behavior, to each request and fabricates canned refs for
//! `authorized` verdicts. It also implements deterministic fault modes so
//! Codex-side failure semantics can be qualified. It runs unprivileged and
//! cannot grant Codex approval; its `authorized` verdict only spends the
//! standing authority a real AG daemon would have derived.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use codex_external_reviewer::ReviewStage;
use codex_external_reviewer::read_frame;
use codex_external_reviewer::write_frame;
use serde::Deserialize;
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixListener;
use tokio::net::UnixStream;
use tokio::task::JoinHandle;
use tracing::debug;
use tracing::warn;

use crate::protocol::AuthorizationDecisionV1;
use crate::protocol::AuthorizationErrorKindV1;
use crate::protocol::AuthorizationErrorV1;
use crate::protocol::AuthorizationLookupRequestV1;
use crate::protocol::AuthorizationLookupResponseV1;
use crate::protocol::AuthorizationLookupStatusV1;
use crate::protocol::AuthorizationOutcomeV1;
use crate::protocol::AuthorizationRequestV1;
use crate::protocol::AuthorizationResponseV1;
use crate::protocol::ERROR_SCHEMA_V1;
use crate::protocol::IndeterminateDetailV1;
use crate::protocol::LOOKUP_REQUEST_SCHEMA_V1;
use crate::protocol::LOOKUP_RESPONSE_SCHEMA_V1;
use crate::protocol::MAX_REQUEST_FRAME_BYTES;
use crate::protocol::MAX_RESPONSE_FRAME_BYTES;
use crate::protocol::REQUEST_SCHEMA_V1;
use crate::protocol::RESPONSE_SCHEMA_V1;
use crate::protocol::RefusalDetailV1;
use crate::protocol::SchemaPeek;
use crate::protocol::Sha256Digest;

/// What the daemon does with a matched request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthorizerBehavior {
    Authorized,
    Refused {
        code: String,
        reason: String,
    },
    Indeterminate {
        kinds: Vec<String>,
        reason: String,
    },
    /// Never respond; wait until the client goes away.
    Hang,
    /// Durably record an authorized decision, then withhold the response.
    AuthorizedThenHang,
    /// Close the connection without any response.
    Disconnect,
    /// Send a frame that is not valid protocol JSON.
    Malformed,
    /// Send a valid response carrying a different request id.
    WrongRequestId,
    /// Send a frame whose declared length exceeds the response bound.
    Oversized,
    /// Send a valid response with an unknown schema.
    WrongSchema,
    /// Send a non-decision error frame; the client must map it to
    /// infrastructure failure, never to a decision.
    ErrorFrame {
        kind: AuthorizationErrorKindV1,
        reason: String,
    },
}

/// First-match rule keyed on occurrence stage.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizerRule {
    #[serde(default)]
    pub stage: Option<ReviewStage>,
    pub behavior: AuthorizerBehavior,
}

/// Serializable daemon configuration for tests and qualification.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizerConfig {
    #[serde(default)]
    pub rules: Vec<AuthorizerRule>,
    pub default_behavior: AuthorizerBehavior,
}

/// Deterministic local AG authorizer daemon.
pub struct ReferenceAuthorizer {
    config: AuthorizerConfig,
    received: Arc<Mutex<Vec<AuthorizationRequestV1>>>,
    outcomes: Arc<Mutex<HashMap<String, AuthorizationResponseV1>>>,
}

fn now_unix_ms() -> u64 {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

impl ReferenceAuthorizer {
    pub fn new(config: AuthorizerConfig) -> Self {
        Self {
            config,
            received: Arc::new(Mutex::new(Vec::new())),
            outcomes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Every well-formed request the daemon has received, in arrival order.
    pub fn received(&self) -> Arc<Mutex<Vec<AuthorizationRequestV1>>> {
        Arc::clone(&self.received)
    }

    fn behavior_for(&self, request: &AuthorizationRequestV1) -> AuthorizerBehavior {
        for rule in &self.config.rules {
            if rule
                .stage
                .is_none_or(|stage| stage == request.occurrence.stage)
            {
                return rule.behavior.clone();
            }
        }
        self.config.default_behavior.clone()
    }

    /// Binds the socket and serves until the returned handle is aborted,
    /// under the same custody rules as the reference reviewer daemon.
    pub async fn serve(self: Arc<Self>, socket_path: &Path) -> std::io::Result<JoinHandle<()>> {
        if socket_path.exists() || socket_path.symlink_metadata().is_ok() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!(
                    "authorizer socket {} already exists; remove the stale socket first",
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
                        "authorizer socket directory {} is not owned by this user",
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
                                debug!("authorizer connection ended: {error}");
                            }
                        });
                    }
                    Err(error) => {
                        warn!("authorizer accept failed: {error}");
                    }
                }
            }
        }))
    }

    async fn handle_connection(
        &self,
        mut stream: UnixStream,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        // Only same-user clients may submit authorization occurrences.
        let peer_uid = stream.peer_cred()?.uid();
        let euid = unsafe { libc::geteuid() };
        if peer_uid != euid {
            warn!(peer_uid, euid, "rejecting authorizer client with wrong uid");
            return Ok(());
        }
        let Some(frame) = read_frame(&mut stream, MAX_REQUEST_FRAME_BYTES).await? else {
            return Ok(());
        };
        let peek: SchemaPeek = serde_json::from_slice(&frame)?;
        if peek.schema == LOOKUP_REQUEST_SCHEMA_V1 {
            let request: AuthorizationLookupRequestV1 = serde_json::from_slice(&frame)?;
            return self.handle_lookup(&mut stream, request).await;
        }
        let request: AuthorizationRequestV1 = serde_json::from_slice(&frame)?;
        if request.schema != REQUEST_SCHEMA_V1 {
            warn!(schema = %request.schema, "rejecting request with unknown schema");
            return Ok(());
        }
        debug!(
            request_id = %request.request_id,
            stage = ?request.occurrence.stage,
            call_id = %request.occurrence.call_id,
            "received authorization request"
        );
        self.received
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.clone());
        match self.behavior_for(&request) {
            AuthorizerBehavior::Hang => {
                // Wait until the client closes, then exit the task.
                let mut buffer = [0u8; 1];
                let _ = stream.read(&mut buffer).await;
            }
            AuthorizerBehavior::AuthorizedThenHang => {
                let response = verdict_response(&request, AuthorizerBehavior::Authorized);
                self.outcomes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(
                        request.occurrence.authorization_occurrence_id.clone(),
                        response,
                    );
                let mut buffer = [0u8; 1];
                let _ = stream.read(&mut buffer).await;
            }
            AuthorizerBehavior::Disconnect => {}
            AuthorizerBehavior::Malformed => {
                write_frame(
                    &mut stream,
                    b"this is not protocol json",
                    MAX_RESPONSE_FRAME_BYTES,
                )
                .await?;
            }
            AuthorizerBehavior::WrongRequestId => {
                let response = decision_response(&request, "not-the-request-id");
                write_frame(
                    &mut stream,
                    &serde_json::to_vec(&response)?,
                    MAX_RESPONSE_FRAME_BYTES,
                )
                .await?;
            }
            AuthorizerBehavior::Oversized => {
                // Declare a frame larger than the response bound; the client
                // must reject it from the length prefix alone.
                stream
                    .write_all(&((MAX_RESPONSE_FRAME_BYTES as u32 + 1).to_be_bytes()))
                    .await?;
            }
            AuthorizerBehavior::WrongSchema => {
                let mut response = decision_response(&request, &request.request_id);
                response.schema = "ag.external-authorization:v0".to_string();
                write_frame(
                    &mut stream,
                    &serde_json::to_vec(&response)?,
                    MAX_RESPONSE_FRAME_BYTES,
                )
                .await?;
            }
            AuthorizerBehavior::ErrorFrame { kind, reason } => {
                let error = AuthorizationErrorV1 {
                    schema: ERROR_SCHEMA_V1.to_string(),
                    request_id: Some(request.request_id.clone()),
                    kind,
                    reason,
                };
                write_frame(
                    &mut stream,
                    &serde_json::to_vec(&error)?,
                    MAX_RESPONSE_FRAME_BYTES,
                )
                .await?;
            }
            behavior => {
                let response = verdict_response(&request, behavior);
                self.outcomes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(
                        request.occurrence.authorization_occurrence_id.clone(),
                        response.clone(),
                    );
                write_frame(
                    &mut stream,
                    &serde_json::to_vec(&response)?,
                    MAX_RESPONSE_FRAME_BYTES,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn handle_lookup(
        &self,
        stream: &mut UnixStream,
        request: AuthorizationLookupRequestV1,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let received = self
            .received
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|candidate| {
                candidate.occurrence.authorization_occurrence_id
                    == request.authorization_occurrence_id
            })
            .cloned();
        let (status, outcome) = match received {
            None => (AuthorizationLookupStatusV1::NotFound, None),
            Some(original) => {
                let original_bytes = serde_json::to_vec(&original)?;
                let exact = original.request_id == request.authorization_request_id
                    && Sha256Digest::hash_bytes(&original_bytes) == request.request_digest;
                if !exact {
                    let error = AuthorizationErrorV1 {
                        schema: ERROR_SCHEMA_V1.to_string(),
                        request_id: Some(request.lookup_request_id),
                        kind: AuthorizationErrorKindV1::InvalidRequest,
                        reason: "lookup does not match the exact received request".to_string(),
                    };
                    write_frame(
                        stream,
                        &serde_json::to_vec(&error)?,
                        MAX_RESPONSE_FRAME_BYTES,
                    )
                    .await?;
                    return Ok(());
                }
                let outcome = self
                    .outcomes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&request.authorization_occurrence_id)
                    .cloned();
                match outcome {
                    Some(outcome) => (AuthorizationLookupStatusV1::Resolved, Some(outcome)),
                    None => (AuthorizationLookupStatusV1::OutcomeUnknown, None),
                }
            }
        };
        let response = AuthorizationLookupResponseV1 {
            schema: LOOKUP_RESPONSE_SCHEMA_V1.to_string(),
            lookup_request_id: request.lookup_request_id,
            authorization_request_id: request.authorization_request_id,
            authorization_occurrence_id: request.authorization_occurrence_id,
            request_digest: request.request_digest,
            status,
            outcome,
        };
        write_frame(
            stream,
            &serde_json::to_vec(&response)?,
            MAX_RESPONSE_FRAME_BYTES,
        )
        .await?;
        Ok(())
    }
}

/// Response skeleton echoing the request's identities, for fault modes that
/// tamper with one field.
fn decision_response(
    request: &AuthorizationRequestV1,
    request_id: &str,
) -> AuthorizationResponseV1 {
    AuthorizationResponseV1 {
        schema: RESPONSE_SCHEMA_V1.to_string(),
        request_id: request_id.to_string(),
        occurrence_id: request.occurrence.authorization_occurrence_id.clone(),
        action_digest: request.action.action_digest.clone(),
        admissibility_receipt_digest: request.admissibility.receipt_digest.clone(),
        decision: AuthorizationDecisionV1::Refused,
        evaluated_at_unix_ms: now_unix_ms(),
        authorization: None,
        refusal: Some(RefusalDetailV1 {
            code: "absent_standing".to_string(),
            reason: "no standing mandate".to_string(),
        }),
        failure: None,
    }
}

/// Builds the canned verdict response for one matched decision behavior.
fn verdict_response(
    request: &AuthorizationRequestV1,
    behavior: AuthorizerBehavior,
) -> AuthorizationResponseV1 {
    let mut response = decision_response(request, &request.request_id);
    let evaluated_at = now_unix_ms();
    response.evaluated_at_unix_ms = evaluated_at;
    match behavior {
        AuthorizerBehavior::Authorized => {
            response.decision = AuthorizationDecisionV1::Authorized;
            response.refusal = None;
            let occurrence = &request.occurrence.authorization_occurrence_id;
            response.authorization = Some(AuthorizationOutcomeV1 {
                campaign_id: format!("reference-campaign:{occurrence}"),
                ag_occurrence_id: format!("reference-occurrence:{occurrence}"),
                authorization_ref: Sha256Digest::hash_bytes(
                    format!("authorization:{occurrence}").as_bytes(),
                )
                .as_str()
                .to_string(),
                spend_ref: Sha256Digest::hash_bytes(format!("spend:{occurrence}").as_bytes())
                    .as_str()
                    .to_string(),
                issuance_ref: Sha256Digest::hash_bytes(format!("issuance:{occurrence}").as_bytes())
                    .as_str()
                    .to_string(),
                standing_resolution_ref: Sha256Digest::hash_bytes(
                    format!("standing:{occurrence}").as_bytes(),
                )
                .as_str()
                .to_string(),
                mandate_ref: Sha256Digest::hash_bytes(
                    format!(
                        "mandate:{}:{}",
                        request.subject_digest, request.scope_digest
                    )
                    .as_bytes(),
                )
                .as_str()
                .to_string(),
                standing_expires_at_unix_ms: evaluated_at.saturating_add(60_000),
            });
        }
        AuthorizerBehavior::Refused { code, reason } => {
            response.decision = AuthorizationDecisionV1::Refused;
            response.refusal = Some(RefusalDetailV1 { code, reason });
        }
        AuthorizerBehavior::Indeterminate { kinds, reason } => {
            response.decision = AuthorizationDecisionV1::Indeterminate;
            response.refusal = None;
            response.failure = Some(IndeterminateDetailV1 { kinds, reason });
        }
        other => unreachable!("verdict_response only handles decisions, got {other:?}"),
    }
    response
}

/// Convenience helper: run a daemon with this config on a fresh socket under
/// `dir` until the returned handle is aborted.
pub async fn serve_for_test(
    dir: &Path,
    config: AuthorizerConfig,
) -> std::io::Result<(Arc<ReferenceAuthorizer>, PathBuf, JoinHandle<()>)> {
    let authorizer = Arc::new(ReferenceAuthorizer::new(config));
    let socket_path = dir.join("authorizer.sock");
    let handle = authorizer.clone().serve(&socket_path).await?;
    Ok((authorizer, socket_path, handle))
}
