//! Post-native-approval continuation into exact AG authorization.
//!
//! A continued admissibility receipt is retained with its exact owned action.
//! Native approval runs first. Each mechanics attempt then asks the configured
//! contributor for a fresh authorization occurrence. Until canonical Docket
//! custody is available, even `Authorized` stops before execution.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::PoisonError;

use codex_extension_api::ExtensionData;
use codex_external_reviewer::AuthorizationAttemptV1;
use codex_external_reviewer::AuthorizationLifecycleOutcomeV1;
use codex_external_reviewer::AuthorizedOccurrenceV1;
use codex_external_reviewer::ExactAuthorizationContinuationV1;
use codex_external_reviewer::ExactAuthorizationContributorHandle;
use codex_external_reviewer::ExactAuthorizationDecisionV1;
use codex_external_reviewer::ExactAuthorizationFailureKindV1;
use codex_external_reviewer::ExactAuthorizationInputV1;
use codex_external_reviewer::ReviewAction;

use crate::session::session::Session;

#[derive(Default)]
struct ContinuationStore(Mutex<HashMap<String, ExactAuthorizationContinuationV1>>);

/// Replaces the call's generic continuation with the latest exact family action.
pub(crate) fn replace_continuation(
    turn_store: &ExtensionData,
    call_id: &str,
    continuation: Option<ExactAuthorizationContinuationV1>,
) {
    let store = turn_store.get_or_init(ContinuationStore::default);
    let mut continuations = store.0.lock().unwrap_or_else(PoisonError::into_inner);
    match continuation {
        Some(continuation) => {
            continuations.insert(call_id.to_string(), continuation);
        }
        None => {
            continuations.remove(call_id);
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum AuthorizationGateStop {
    Refused { code: String, reason: String },
    Indeterminate { kinds: Vec<String>, reason: String },
    InfrastructureFailure { message: String },
    OutcomeUnknown { message: String },
    PriorOutcomeUnknown { message: String },
    OccurrenceAlreadyResolved { message: String },
    MissingAdmissibility,
    UnsupportedActionFamily { tool_name: String },
    HostedFilePreparationUnmodeled,
    DocketCustodyUnavailable { authorized: AuthorizedOccurrenceV1 },
}

impl AuthorizationGateStop {
    pub(crate) fn outcome(&self) -> AuthorizationLifecycleOutcomeV1 {
        match self {
            Self::Refused { .. } => AuthorizationLifecycleOutcomeV1::Refused,
            Self::Indeterminate { .. } => AuthorizationLifecycleOutcomeV1::Indeterminate,
            Self::InfrastructureFailure { .. } => {
                AuthorizationLifecycleOutcomeV1::InfrastructureFailure
            }
            Self::OutcomeUnknown { .. } => AuthorizationLifecycleOutcomeV1::OutcomeUnknown,
            Self::PriorOutcomeUnknown { .. } => {
                AuthorizationLifecycleOutcomeV1::PriorOutcomeUnknown
            }
            Self::OccurrenceAlreadyResolved { .. } => {
                AuthorizationLifecycleOutcomeV1::OccurrenceAlreadyResolved
            }
            Self::MissingAdmissibility => AuthorizationLifecycleOutcomeV1::MissingAdmissibility,
            Self::UnsupportedActionFamily { .. } => {
                AuthorizationLifecycleOutcomeV1::UnsupportedActionFamily
            }
            Self::HostedFilePreparationUnmodeled => {
                AuthorizationLifecycleOutcomeV1::HostedFilePreparationUnmodeled
            }
            Self::DocketCustodyUnavailable { .. } => {
                AuthorizationLifecycleOutcomeV1::DocketCustodyUnavailable
            }
        }
    }

    pub(crate) fn model_feedback(&self) -> String {
        match self {
            Self::Refused { code, reason } => {
                format!("AG refused exact authorization ({code}): {reason}")
            }
            Self::Indeterminate { kinds, reason } => format!(
                "AG authorization was indeterminate ({}) and execution was stopped: {reason}",
                kinds.join(", ")
            ),
            Self::InfrastructureFailure { message } => {
                format!("AG authorization infrastructure failed closed: {message}")
            }
            Self::OutcomeUnknown { message } => format!(
                "AG authorization result is unknown; reconcile the custodied occurrence before any fresh effect: {message}"
            ),
            Self::PriorOutcomeUnknown { message } => format!(
                "A prior AG authorization result remains unknown and fences this attempt: {message}"
            ),
            Self::OccurrenceAlreadyResolved { message } => {
                format!("The AG authorization occurrence already has terminal custody: {message}")
            }
            Self::MissingAdmissibility => {
                "Exact authorization is configured, but this action has no validated admissibility continuation".to_string()
            }
            Self::UnsupportedActionFamily { tool_name } => format!(
                "Exact authorization is configured, but tool {tool_name} has no post-native-approval mechanics gate; the unsupported action family was stopped before its handler"
            ),
            Self::HostedFilePreparationUnmodeled => {
                "Prepared MCP calls with hosted-file parameters are stopped because exact file bytes/digests and the separate upload effect are not modeled".to_string()
            }
            Self::DocketCustodyUnavailable { authorized } => format!(
                "AG authorized and spent occurrence {}, but canonical Docket custody provenance is unavailable; execution remains stopped after Authorized",
                authorized.ag_occurrence_id
            ),
        }
    }
}

pub(crate) fn configured_contributor(
    session: &Session,
) -> Option<ExactAuthorizationContributorHandle> {
    session
        .services
        .thread_extension_data
        .get::<ExactAuthorizationContributorHandle>()
        .or_else(|| {
            session
                .services
                .session_extension_data
                .get::<ExactAuthorizationContributorHandle>()
        })
        .map(|handle| handle.as_ref().clone())
}

/// Runs after native approval and before any mechanics or hosted-file effect.
pub(crate) async fn authorize_after_native_approval(
    session: &Session,
    turn_store: &ExtensionData,
    call_id: &str,
    attempt: AuthorizationAttemptV1,
) -> Result<(), AuthorizationGateStop> {
    let Some(handle) = configured_contributor(session) else {
        return Ok(());
    };
    let Some(store) = turn_store.get::<ContinuationStore>() else {
        return Err(AuthorizationGateStop::MissingAdmissibility);
    };
    let continuation = store
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(call_id)
        .cloned();
    let Some(continuation) = continuation else {
        return Err(AuthorizationGateStop::MissingAdmissibility);
    };
    if matches!(
        &continuation.action,
        ReviewAction::PreparedMcpCall(call)
            if call.openai_file_params.as_ref().is_some_and(|fields| !fields.is_empty())
    ) {
        return Err(AuthorizationGateStop::HostedFilePreparationUnmodeled);
    }
    let result = handle
        .contributor()
        .authorize(ExactAuthorizationInputV1 {
            continuation: &continuation,
            attempt,
        })
        .await;
    match result {
        Ok(ExactAuthorizationDecisionV1::Authorized(authorized)) => {
            // Stop after the durable AG spend. No shadow Docket protocol is
            // defined here, and Authorized is not execution custody.
            Err(AuthorizationGateStop::DocketCustodyUnavailable { authorized })
        }
        Ok(ExactAuthorizationDecisionV1::Refused { code, reason }) => {
            Err(AuthorizationGateStop::Refused { code, reason })
        }
        Ok(ExactAuthorizationDecisionV1::Indeterminate { kinds, reason }) => {
            Err(AuthorizationGateStop::Indeterminate { kinds, reason })
        }
        Err(failure) => Err(match failure.kind {
            ExactAuthorizationFailureKindV1::Infrastructure => {
                AuthorizationGateStop::InfrastructureFailure {
                    message: failure.message,
                }
            }
            ExactAuthorizationFailureKindV1::OutcomeUnknown => {
                AuthorizationGateStop::OutcomeUnknown {
                    message: failure.message,
                }
            }
            ExactAuthorizationFailureKindV1::PriorOutcomeUnknown => {
                AuthorizationGateStop::PriorOutcomeUnknown {
                    message: failure.message,
                }
            }
            ExactAuthorizationFailureKindV1::OccurrenceAlreadyResolved => {
                AuthorizationGateStop::OccurrenceAlreadyResolved {
                    message: failure.message,
                }
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorization_continuation_outcomes_remain_distinct() {
        let cases = [
            (
                AuthorizationGateStop::Refused {
                    code: "absent_standing".to_string(),
                    reason: "no standing mandate".to_string(),
                },
                AuthorizationLifecycleOutcomeV1::Refused,
            ),
            (
                AuthorizationGateStop::Indeterminate {
                    kinds: vec!["external_boundary_unavailable".to_string()],
                    reason: "boundary unavailable".to_string(),
                },
                AuthorizationLifecycleOutcomeV1::Indeterminate,
            ),
            (
                AuthorizationGateStop::InfrastructureFailure {
                    message: "transport failed".to_string(),
                },
                AuthorizationLifecycleOutcomeV1::InfrastructureFailure,
            ),
            (
                AuthorizationGateStop::OutcomeUnknown {
                    message: "response lost".to_string(),
                },
                AuthorizationLifecycleOutcomeV1::OutcomeUnknown,
            ),
            (
                AuthorizationGateStop::PriorOutcomeUnknown {
                    message: "prior request pending".to_string(),
                },
                AuthorizationLifecycleOutcomeV1::PriorOutcomeUnknown,
            ),
            (
                AuthorizationGateStop::OccurrenceAlreadyResolved {
                    message: "terminal custody exists".to_string(),
                },
                AuthorizationLifecycleOutcomeV1::OccurrenceAlreadyResolved,
            ),
            (
                AuthorizationGateStop::MissingAdmissibility,
                AuthorizationLifecycleOutcomeV1::MissingAdmissibility,
            ),
            (
                AuthorizationGateStop::UnsupportedActionFamily {
                    tool_name: "spawn_agent".to_string(),
                },
                AuthorizationLifecycleOutcomeV1::UnsupportedActionFamily,
            ),
            (
                AuthorizationGateStop::HostedFilePreparationUnmodeled,
                AuthorizationLifecycleOutcomeV1::HostedFilePreparationUnmodeled,
            ),
        ];
        for (stop, expected) in cases {
            assert_eq!(stop.outcome(), expected);
            assert!(!stop.model_feedback().is_empty());
        }
    }

    #[test]
    fn authorized_stops_at_the_canonical_docket_seam() {
        let stop = AuthorizationGateStop::DocketCustodyUnavailable {
            authorized: AuthorizedOccurrenceV1 {
                campaign_id: "campaign".to_string(),
                ag_occurrence_id: "occurrence".to_string(),
                authorization_ref: "authorization".to_string(),
                spend_ref: "spend".to_string(),
                issuance_ref: "issuance".to_string(),
                standing_resolution_ref: "standing".to_string(),
                mandate_ref: "mandate".to_string(),
                standing_expires_at_unix_ms: 2,
                evaluated_at_unix_ms: 1,
            },
        };
        assert_eq!(
            stop.outcome(),
            AuthorizationLifecycleOutcomeV1::DocketCustodyUnavailable
        );
        assert!(stop.model_feedback().contains("stopped after Authorized"));
    }
}
