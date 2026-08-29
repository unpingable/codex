//! Typed continuation from declarative admissibility through exact authorization.
//!
//! Authorization is a separate contributor boundary reached only after native
//! approval. `Authorized` records AG's one-use spend; it is not native approval
//! and it does not license execution without canonical Docket custody.

use std::sync::Arc;

use codex_extension_api::AdmissibilityReceiptV1;
use codex_extension_api::ExtensionFuture;

use crate::ReviewAction;
use crate::ReviewOccurrence;

/// Exact admissibility result and action retained across native approval.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactAuthorizationContinuationV1 {
    pub occurrence: ReviewOccurrence,
    pub action: ReviewAction,
    pub admissibility: AdmissibilityReceiptV1,
}

/// Which mechanics history is requesting a fresh authorization occurrence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthorizationAttemptV1 {
    Initial,
    Alternate,
}

/// Input to the post-native-approval authorization boundary.
pub struct ExactAuthorizationInputV1<'a> {
    pub continuation: &'a ExactAuthorizationContinuationV1,
    pub attempt: AuthorizationAttemptV1,
}

/// Durable AG references proving one exact authorization spend and issuance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorizedOccurrenceV1 {
    pub campaign_id: String,
    pub ag_occurrence_id: String,
    pub authorization_ref: String,
    pub spend_ref: String,
    pub issuance_ref: String,
    pub standing_resolution_ref: String,
    pub mandate_ref: String,
    pub standing_expires_at_unix_ms: u64,
    pub evaluated_at_unix_ms: u64,
}

/// AG's typed decision. Native approval is deliberately absent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExactAuthorizationDecisionV1 {
    Authorized(AuthorizedOccurrenceV1),
    Refused { code: String, reason: String },
    Indeterminate { kinds: Vec<String>, reason: String },
}

/// Non-decision failure classification at the authorization boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExactAuthorizationFailureKindV1 {
    Infrastructure,
    OutcomeUnknown,
    PriorOutcomeUnknown,
    OccurrenceAlreadyResolved,
}

/// Authorization transport/custody failure; never an AG decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExactAuthorizationFailureV1 {
    pub kind: ExactAuthorizationFailureKindV1,
    pub message: String,
}

/// Closed lifecycle vocabulary retained for settlement and observation wiring.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthorizationLifecycleOutcomeV1 {
    NativeDenied,
    NativeTimedOut,
    NativeAborted,
    Refused,
    Indeterminate,
    InfrastructureFailure,
    OutcomeUnknown,
    PriorOutcomeUnknown,
    OccurrenceAlreadyResolved,
    MissingAdmissibility,
    UnsupportedActionFamily,
    Authorized,
    HostedFilePreparationUnmodeled,
    DocketCustodyRefused,
    DocketCustodyUnknown,
    DocketCustodyUnavailable,
    ExecutionFailure,
    ExpectedStateMismatch,
    Settled,
    Reconciled,
    Observed,
}

/// One authority implementation for all canonical review-action families.
pub trait ExactAuthorizationContributor: Send + Sync {
    fn authorize<'a>(
        &'a self,
        input: ExactAuthorizationInputV1<'a>,
    ) -> ExtensionFuture<'a, Result<ExactAuthorizationDecisionV1, ExactAuthorizationFailureV1>>;
}

/// Typed extension-data attachment for a configured authorization contributor.
#[derive(Clone)]
pub struct ExactAuthorizationContributorHandle(Arc<dyn ExactAuthorizationContributor>);

impl ExactAuthorizationContributorHandle {
    pub fn new(contributor: impl ExactAuthorizationContributor + 'static) -> Self {
        Self(Arc::new(contributor))
    }

    pub fn from_arc(contributor: Arc<dyn ExactAuthorizationContributor>) -> Self {
        Self(contributor)
    }

    pub fn contributor(&self) -> &dyn ExactAuthorizationContributor {
        self.0.as_ref()
    }
}
