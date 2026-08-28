//! Profile-driven reviewer daemon mode.
//!
//! Unlike the fixture [`crate::ReferenceReviewer`], this daemon derives each
//! decision by deterministically evaluating the occurrence against the
//! startup-loaded profile store and the evidence supplied with the request.
//! Profiles are loaded once at startup (restart-required updates), evaluation
//! captures one `evaluation_time` per request, and every occurrence's
//! evaluation is recorded in memory for qualification.

use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use tokio::net::UnixListener;
use tokio::task::JoinHandle;
use tracing::debug;
use tracing::warn;

use crate::evaluator;
use crate::evaluator::EvalDecisionV1;
use crate::evaluator::EvaluationResultV1;
use crate::framing;
use crate::profile::ProfileSelection;
use crate::profile::ProfileStore;
use crate::protocol::MAX_REQUEST_FRAME_BYTES;
use crate::protocol::MAX_RESPONSE_FRAME_BYTES;
use crate::protocol::PROTOCOL_VERSION;
use crate::protocol::ReviewDecisionV1;
use crate::protocol::ReviewOccurrence;
use crate::protocol::ReviewRequest;
use crate::protocol::ReviewResponse;
use crate::receipt::WireAdmissibilityReceiptV1;

/// One recorded evaluation, keyed to the exact review occurrence.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluationRecordV1 {
    pub request_id: String,
    pub occurrence: ReviewOccurrence,
    pub evidence_set_id: Option<String>,
    pub evaluation_time: i64,
    pub result: EvaluationResultV1,
    /// Receipt referencing the exact determination; present when a profile
    /// was selected and evaluated, absent for selection non-results.
    pub admissibility: Option<WireAdmissibilityReceiptV1>,
}

/// Deterministic reviewer daemon: profile store in, typed decision out.
pub struct ProfileReviewer {
    store: ProfileStore,
    evaluations: Arc<Mutex<Vec<EvaluationRecordV1>>>,
}

impl ProfileReviewer {
    pub fn new(store: ProfileStore) -> Self {
        Self {
            store,
            evaluations: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Every evaluation the daemon has performed, in arrival order.
    pub fn evaluations(&self) -> Arc<Mutex<Vec<EvaluationRecordV1>>> {
        Arc::clone(&self.evaluations)
    }

    /// Evaluates one occurrence. Selection non-results are epistemic
    /// (`Indeterminate`), not infrastructure failure: the service worked, it
    /// simply cannot establish admissibility without an applicable profile.
    fn evaluate(&self, request: &ReviewRequest) -> EvaluationRecordV1 {
        let evaluation_time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or_default();
        let evidence = request.evidence.as_ref();
        let (result, evaluated_profile) = match self.store.select(request.occurrence.stage) {
            (ProfileSelection::Selected, Some(profile)) => (
                evaluator::evaluate(profile, &request.action, evidence, evaluation_time),
                true,
            ),
            (ProfileSelection::NoApplicableProfile, _) => (
                selection_result(
                    request,
                    format!(
                        "no applicable profile for stage {:?}",
                        request.occurrence.stage
                    ),
                ),
                false,
            ),
            (ProfileSelection::Ambiguous, _) => (
                selection_result(
                    request,
                    format!(
                        "multiple profiles apply to stage {:?}; refusing to combine implicitly",
                        request.occurrence.stage
                    ),
                ),
                false,
            ),
            (ProfileSelection::Selected, None) => unreachable!("selected implies a profile"),
        };
        // The receipt references the exact determination regardless of its
        // decision; a Continue, Refuse, or Indeterminate all name the same
        // evaluation they were derived from.
        let admissibility = evaluated_profile
            .then(|| WireAdmissibilityReceiptV1::from_evaluation(&result, evaluation_time));
        EvaluationRecordV1 {
            request_id: request.request_id.clone(),
            occurrence: request.occurrence.clone(),
            evidence_set_id: evidence.map(|set| set.evidence_set_id.clone()),
            evaluation_time,
            result,
            admissibility,
        }
    }

    /// Binds the socket and serves until the returned handle is aborted,
    /// under the same custody rules as the reference daemon.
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
                                debug!("profile reviewer connection ended: {error}");
                            }
                        });
                    }
                    Err(error) => {
                        warn!("profile reviewer accept failed: {error}");
                    }
                }
            }
        }))
    }

    async fn handle_connection(
        &self,
        mut stream: tokio::net::UnixStream,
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
        let record = self.evaluate(&request);
        debug!(
            request_id = %record.request_id,
            stage = ?record.occurrence.stage,
            decision = ?record.result.decision,
            "evaluated review occurrence"
        );
        let decision = match record.result.decision {
            EvalDecisionV1::Continue => ReviewDecisionV1::Continue,
            EvalDecisionV1::Refuse => ReviewDecisionV1::Refuse {
                reason: record.result.reason.clone(),
            },
            EvalDecisionV1::Indeterminate => ReviewDecisionV1::Indeterminate {
                reason: record.result.reason.clone(),
            },
        };
        let admissibility = record.admissibility.clone();
        self.evaluations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(record);
        let response = ReviewResponse::new(request.request_id.clone(), decision)
            .with_admissibility(admissibility);
        framing::write_frame(
            &mut stream,
            &serde_json::to_vec(&response)?,
            MAX_RESPONSE_FRAME_BYTES,
        )
        .await?;
        Ok(())
    }
}

/// Selection non-result: the profile store has no unique applicable profile,
/// so admissibility cannot be established. Profiles carry no identity here.
fn selection_result(request: &ReviewRequest, detail: String) -> EvaluationResultV1 {
    EvaluationResultV1 {
        profile_id: String::new(),
        profile_revision: String::new(),
        decision: EvalDecisionV1::Indeterminate,
        satisfied: Vec::new(),
        failed: Vec::new(),
        unresolved: vec![detail.clone()],
        evidence_used: Vec::new(),
        reason: format!("stage {:?}: {detail}", request.occurrence.stage),
    }
}

/// Convenience helper: run a profile reviewer with this store on a fresh
/// socket under `dir` until the returned handle is aborted.
pub async fn serve_profiles_for_test(
    dir: &Path,
    store: ProfileStore,
) -> std::io::Result<(Arc<ProfileReviewer>, PathBuf, JoinHandle<()>)> {
    let reviewer = Arc::new(ProfileReviewer::new(store));
    let socket_path = dir.join("reviewer.sock");
    let handle = reviewer.clone().serve(&socket_path).await?;
    Ok((reviewer, socket_path, handle))
}

#[cfg(test)]
#[path = "profile_daemon_tests.rs"]
mod tests;
