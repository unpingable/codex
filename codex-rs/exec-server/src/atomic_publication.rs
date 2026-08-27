use codex_file_system::PublishCompleteFileFailure;
use codex_file_system::PublishCompleteFileIfAbsentOutcome;
use codex_file_system::PublishCompleteFileIfAbsentSupport;
use codex_linux_atomic_publication_helper::FailureReason;
use codex_linux_atomic_publication_helper::PublicationHelperSupport;
use codex_linux_atomic_publication_helper::PublishCompleteFileIfAbsentRequest;
use codex_linux_atomic_publication_helper::PublishCompleteFileIfAbsentResult;
use codex_linux_atomic_publication_helper::publication_helper_support;
use codex_linux_atomic_publication_helper::publish_complete_file_if_absent;
use codex_utils_absolute_path::AbsolutePathBuf;
use std::path::PathBuf;
use tracing::debug;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub(crate) struct AtomicPublicationClient {
    helper: AbsolutePathBuf,
}

impl AtomicPublicationClient {
    pub(crate) fn new(helper: AbsolutePathBuf) -> Self {
        Self { helper }
    }

    pub(crate) async fn support(&self) -> PublishCompleteFileIfAbsentSupport {
        let helper = self.helper.clone();
        match tokio::task::spawn_blocking(move || publication_helper_support(helper.as_path()))
            .await
        {
            Ok(PublicationHelperSupport::Supported) => {
                PublishCompleteFileIfAbsentSupport::Supported
            }
            Ok(PublicationHelperSupport::Unsupported { reason }) => {
                debug!(
                    result = "unsupported",
                    errno = reason.errno,
                    reason = reason.message,
                    "atomic publication helper deployment is unavailable"
                );
                PublishCompleteFileIfAbsentSupport::Unsupported
            }
            Err(error) => {
                debug!(%error, "atomic publication helper support probe failed");
                PublishCompleteFileIfAbsentSupport::Unsupported
            }
        }
    }

    pub(crate) async fn publish(
        &self,
        target: PathBuf,
        content: Vec<u8>,
    ) -> PublishCompleteFileIfAbsentOutcome {
        let helper = self.helper.clone();
        let operation_id = Uuid::new_v4().to_string();
        let logged_operation_id = operation_id.clone();
        let logged_target = target.clone();
        let request = PublishCompleteFileIfAbsentRequest {
            operation_id,
            target,
            content,
        };
        let result = tokio::task::spawn_blocking(move || {
            publish_complete_file_if_absent(helper.as_path(), &request)
        })
        .await;
        let outcome = match result {
            Ok(result) => map_result(result),
            Err(error) => PublishCompleteFileIfAbsentOutcome::OutcomeUnknown {
                reason: PublishCompleteFileFailure {
                    message: format!("publication helper task ended without a result: {error}"),
                    errno: None,
                },
            },
        };
        debug!(
            operation_id = logged_operation_id,
            target = %logged_target.display(),
            result = ?outcome,
            "atomic publication helper call completed"
        );
        outcome
    }
}

fn map_result(result: PublishCompleteFileIfAbsentResult) -> PublishCompleteFileIfAbsentOutcome {
    match result {
        PublishCompleteFileIfAbsentResult::Applied => PublishCompleteFileIfAbsentOutcome::Applied,
        PublishCompleteFileIfAbsentResult::ExpectedStateMismatch => {
            PublishCompleteFileIfAbsentOutcome::ExpectedStateMismatch
        }
        PublishCompleteFileIfAbsentResult::Unsupported { .. } => {
            PublishCompleteFileIfAbsentOutcome::Unsupported
        }
        PublishCompleteFileIfAbsentResult::NoMutationFailure { reason } => {
            PublishCompleteFileIfAbsentOutcome::NoMutationFailure {
                reason: map_reason(reason),
            }
        }
        PublishCompleteFileIfAbsentResult::OutcomeUnknown { reason } => {
            PublishCompleteFileIfAbsentOutcome::OutcomeUnknown {
                reason: map_reason(reason),
            }
        }
    }
}

fn map_reason(reason: FailureReason) -> PublishCompleteFileFailure {
    PublishCompleteFileFailure {
        message: reason.message,
        errno: reason.errno,
    }
}
