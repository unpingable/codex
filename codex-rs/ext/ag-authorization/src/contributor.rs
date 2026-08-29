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
            // `build_request` generates a fresh request and authorization
            // occurrence for every initial or alternate mechanics history.
            let _attempt = input.attempt;
            let request = build_request(
                &input.continuation.occurrence,
                &input.continuation.action,
                &input.continuation.admissibility,
            )
            .map_err(map_failure)?;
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
