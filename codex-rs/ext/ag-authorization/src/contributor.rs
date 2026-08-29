//! Typed contributor adapter from core authorization continuations to AG.

use codex_external_reviewer::AuthorizedOccurrenceV1;
use codex_external_reviewer::ExactAuthorizationContributor;
use codex_external_reviewer::ExactAuthorizationContributorHandle;
use codex_external_reviewer::ExactAuthorizationDecisionV1;
use codex_external_reviewer::ExactAuthorizationFailureKindV1;
use codex_external_reviewer::ExactAuthorizationFailureV1;
use codex_external_reviewer::ExactAuthorizationInputV1;

use crate::AgAuthorizationClient;
use crate::AgAuthorizerConfig;
use crate::AuthorizationTransportFailureKindV1;
use crate::AuthorizationVerdict;
use crate::build_request;
use crate::map_response;

/// AG-backed exact authorization contributor for all canonical action families.
pub struct AgExactAuthorizationContributor {
    client: AgAuthorizationClient,
}

impl AgExactAuthorizationContributor {
    pub fn new(config: AgAuthorizerConfig) -> Self {
        Self {
            client: AgAuthorizationClient::new(config),
        }
    }

    pub fn into_handle(self) -> ExactAuthorizationContributorHandle {
        ExactAuthorizationContributorHandle::new(self)
    }
}

impl ExactAuthorizationContributor for AgExactAuthorizationContributor {
    fn authorize<'a>(
        &'a self,
        input: ExactAuthorizationInputV1<'a>,
    ) -> codex_extension_api::ExtensionFuture<
        'a,
        Result<ExactAuthorizationDecisionV1, ExactAuthorizationFailureV1>,
    > {
        Box::pin(async move {
            let request = build_fresh_request_for_attempt(input).map_err(map_failure)?;
            let response = self.client.authorize(&request).await.map_err(map_failure)?;
            match map_response(&request, &response).map_err(map_failure)? {
                AuthorizationVerdict::Authorized(receipt) => Ok(
                    ExactAuthorizationDecisionV1::Authorized(AuthorizedOccurrenceV1 {
                        campaign_id: receipt.campaign_id,
                        ag_occurrence_id: receipt.ag_occurrence_id,
                        authorization_ref: receipt.authorization_ref,
                        spend_ref: receipt.spend_ref,
                        issuance_ref: receipt.issuance_ref,
                        standing_resolution_ref: receipt.standing_resolution_ref,
                        mandate_ref: receipt.mandate_ref,
                        standing_expires_at_unix_ms: receipt.standing_expires_at_unix_ms,
                        evaluated_at_unix_ms: receipt.evaluated_at_unix_ms,
                    }),
                ),
                AuthorizationVerdict::Refused { code, reason } => {
                    Ok(ExactAuthorizationDecisionV1::Refused { code, reason })
                }
                AuthorizationVerdict::Indeterminate { kinds, reason } => {
                    Ok(ExactAuthorizationDecisionV1::Indeterminate { kinds, reason })
                }
            }
        })
    }
}

fn build_fresh_request_for_attempt(
    input: ExactAuthorizationInputV1<'_>,
) -> Result<crate::AuthorizationRequestV1, crate::AuthorizationTransportError> {
    // Attempt is intentionally not an identity cache key. Each call constructs
    // a new durable request and authorization occurrence for either the first
    // mechanics history or an alternate transition history.
    match input.attempt {
        codex_external_reviewer::AuthorizationAttemptV1::Initial
        | codex_external_reviewer::AuthorizationAttemptV1::Alternate => build_request(
            &input.continuation.occurrence,
            &input.continuation.action,
            &input.continuation.admissibility,
        ),
    }
}

fn map_failure(error: crate::AuthorizationTransportError) -> ExactAuthorizationFailureV1 {
    ExactAuthorizationFailureV1 {
        kind: match error.kind() {
            AuthorizationTransportFailureKindV1::Infrastructure => {
                ExactAuthorizationFailureKindV1::Infrastructure
            }
            AuthorizationTransportFailureKindV1::OutcomeUnknown => {
                ExactAuthorizationFailureKindV1::OutcomeUnknown
            }
            AuthorizationTransportFailureKindV1::PriorOutcomeUnknown => {
                ExactAuthorizationFailureKindV1::PriorOutcomeUnknown
            }
            AuthorizationTransportFailureKindV1::OccurrenceAlreadyResolved => {
                ExactAuthorizationFailureKindV1::OccurrenceAlreadyResolved
            }
        },
        message: error.message().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use codex_extension_api::AdmissibilityReceiptV1;
    use codex_external_reviewer::AuthorizationAttemptV1;
    use codex_external_reviewer::ExactAuthorizationContinuationV1;
    use codex_external_reviewer::GenericToolProposalV1;
    use codex_external_reviewer::ReviewAction;
    use codex_external_reviewer::ReviewOccurrence;
    use codex_external_reviewer::ReviewStage;
    use codex_external_reviewer::ToolCallSourceV1;
    use codex_external_reviewer::ToolPayloadV1;
    use codex_external_reviewer::computed_admissibility_receipt_digest;

    use super::*;

    fn continuation() -> ExactAuthorizationContinuationV1 {
        let mut admissibility = AdmissibilityReceiptV1 {
            profile_id: "alternate-history-profile".to_string(),
            profile_revision: "1".to_string(),
            evaluation_time: 42,
            evidence_used: Vec::new(),
            receipt_digest: String::new(),
        };
        admissibility.receipt_digest = computed_admissibility_receipt_digest(&admissibility);
        ExactAuthorizationContinuationV1 {
            occurrence: ReviewOccurrence {
                session_id: "session-1".to_string(),
                thread_id: "thread-1".to_string(),
                turn_id: "turn-1".to_string(),
                call_id: "call-1".to_string(),
                stage: ReviewStage::GenericToolProposal,
            },
            action: ReviewAction::GenericToolProposal(GenericToolProposalV1 {
                tool_name: "exec_command".to_string(),
                source: ToolCallSourceV1::Direct,
                payload: ToolPayloadV1::Function {
                    arguments: "{\"cmd\":\"true\"}".to_string(),
                },
                permission_profile: serde_json::json!({"type": "disabled"}),
                environments: Vec::new(),
            }),
            admissibility,
        }
    }

    #[test]
    fn alternate_mechanics_history_constructs_a_distinct_fresh_occurrence() {
        let continuation = continuation();
        let initial = build_fresh_request_for_attempt(ExactAuthorizationInputV1 {
            continuation: &continuation,
            attempt: AuthorizationAttemptV1::Initial,
        })
        .unwrap();
        let alternate = build_fresh_request_for_attempt(ExactAuthorizationInputV1 {
            continuation: &continuation,
            attempt: AuthorizationAttemptV1::Alternate,
        })
        .unwrap();

        assert_ne!(initial.request_id, alternate.request_id);
        assert_ne!(
            initial.occurrence.authorization_occurrence_id,
            alternate.occurrence.authorization_occurrence_id
        );
        assert_eq!(initial.action, alternate.action);
        assert_eq!(initial.admissibility, alternate.admissibility);
    }
}
