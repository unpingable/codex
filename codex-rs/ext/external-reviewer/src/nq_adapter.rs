//! Adapter from NQ claim-registry receipts (`nq.receipt.v1`) to
//! [`EvidenceSetV1`].
//!
//! The adapter is the semantic boundary between NQ qualification and Codex
//! admissibility: NQ produces immutable qualification receipts; this module
//! converts the bounded Track B (claim registry) receipt slice into generic
//! evidence items. The evaluator never sees NQ-specific concepts, and NQ
//! never emits review decisions.
//!
//! Mapping law (one receipt maps to at most one fact):
//!
//! ```text
//! verified                                   -> fact `nq.<claim>` = true
//! not_verified + reason claim_condition_failed -> fact `nq.<claim>` = false
//! every other status                         -> no item (the proposition is
//!                                               simply not established, so
//!                                               evaluation stays UNKNOWN)
//! ```
//!
//! `invalid_evidence` is a *valid* NQ output (the evaluator rejected the
//! testimony), so it maps to no item like any other not-established result;
//! it is never adapter/transport failure. Genuinely malformed or unsupported
//! receipts (unknown schema, Track A fields this adapter has not qualified,
//! missing seal or evaluator binding) are adapter errors and surface as
//! reviewer failure, never as evidence.
//!
//! Receipt identity (`content_hash`) and qualifier identity (`evaluator` +
//! contract version) are preserved on every emitted item so a later decision
//! record can trace requirement -> fact -> exact NQ receipt. Supersession and
//! currency are the caller's responsibility: the input bundle is the exact,
//! current receipt set; conflicting receipts for the same fact and subject
//! are both emitted and resolve to UNKNOWN under the evaluator's existing
//! conflict rule.

use std::path::Path;

use serde::Deserialize;
use sha2::Digest;
use sha2::Sha256;

use crate::evidence::EVIDENCE_SCHEMA_V1;
use crate::evidence::EvidenceError;
use crate::evidence::EvidenceItemV1;
use crate::evidence::EvidenceSetV1;
use crate::evidence::EvidenceValueV1;
use crate::evidence::SubjectV1;

/// Schema marker for the receipts bundle file consumed by this adapter.
pub const NQ_RECEIPTS_SCHEMA_V1: &str = "codex.review.nq-receipts.v1";

/// The only NQ receipt schema this adapter accepts.
pub const NQ_RECEIPT_SCHEMA_V1: &str = "nq.receipt.v1";

/// Maximum accepted size of an NQ receipts file.
pub const MAX_NQ_RECEIPTS_BYTES: u64 = 1024 * 1024;

/// Maximum number of receipts in one bundle.
pub const MAX_NQ_RECEIPTS: usize = 256;

/// `source_id` stamped on every NQ-derived fact: the system that supplied
/// the bundle. Qualifier identity lives in `qualifier_id` instead.
pub const NQ_SOURCE_ID: &str = "nq";

/// `subject_type` for NQ receipt subjects, which are free-form NQ subject
/// strings (for example `repo:codex-test`) matched exactly.
pub const NQ_SUBJECT_TYPE: &str = "nq.subject";

/// NQ receipt disposition. Spellings are frozen by `nq.receipt.v1`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NqStatusV1 {
    Verified,
    PartiallyVerified,
    NeedsMoreEvidence,
    NotVerified,
    InvalidEvidence,
}

/// NQ disposition reason. Spellings are frozen by `nq.receipt.v1`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NqStatusReasonV1 {
    AllRequirementsVerified,
    PartialComposite,
    MissingRequiredClaim,
    ClaimConditionFailed,
    StaleObservation,
    ContradictoryObservation,
    NonMintable,
    SuggestedWeakerClaimAvailable,
    InvalidWitness,
}

/// Mirror of NQ's `EvaluatorBinding`: which evaluator minted the receipt and
/// the version of its contract.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NqEvaluatorBindingV1 {
    pub evaluator: String,
    pub version: u32,
}

/// Mirror of NQ's `NotVerifiedEntry`; reason strings are NQ's vocabulary and
/// are not interpreted beyond the `claim_condition_failed` disposition
/// reason carried on `status_reasons`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NqNotVerifiedEntryV1 {
    pub claim: String,
    pub reason: String,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Mirror of NQ's `WitnessRef`. Carried for completeness of the wire shape;
/// the adapter does not interpret witness references.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NqWitnessRefV1 {
    pub witness_type: String,
    #[serde(default)]
    pub digest: Option<String>,
    #[serde(default)]
    pub observed_at: Option<String>,
    #[serde(default)]
    pub custody_basis: Option<String>,
}

/// One `nq.receipt.v1` receipt. Fields are mirrored exactly so that any NQ
/// wire addition fails loudly at parse time instead of being silently
/// dropped. Track A-only surfaces (`target`, `cannot_testify`,
/// `freshness_horizon`, `signals`) are typed opaquely: this adapter has
/// qualified the Track B claim-registry slice only, and rejects receipts
/// that carry them.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NqReceiptV1 {
    pub schema: String,
    pub claim: String,
    pub subject: String,
    #[serde(default)]
    pub target: Option<serde_json::Value>,
    pub status: NqStatusV1,
    #[serde(default)]
    pub status_reasons: Vec<NqStatusReasonV1>,
    #[serde(default)]
    pub verified: Vec<String>,
    #[serde(default)]
    pub not_verified: Vec<NqNotVerifiedEntryV1>,
    #[serde(default)]
    pub suggested_weaker_claims: Vec<String>,
    #[serde(default)]
    pub supported_status: String,
    #[serde(default)]
    pub cannot_testify: Vec<serde_json::Value>,
    #[serde(default)]
    pub witnesses: Vec<NqWitnessRefV1>,
    #[serde(default)]
    pub observed_at_min: Option<String>,
    #[serde(default)]
    pub observed_at_max: Option<String>,
    pub generated_at: String,
    #[serde(default)]
    pub evaluator: Option<NqEvaluatorBindingV1>,
    #[serde(default)]
    pub freshness_horizon: Option<String>,
    #[serde(default)]
    pub signals: Option<serde_json::Value>,
    #[serde(default)]
    pub content_hash: Option<String>,
}

/// Bundle of exact NQ receipts selected as the current evidence input.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NqReceiptsFileV1 {
    pub schema: String,
    pub receipts: Vec<NqReceiptV1>,
}

impl NqReceiptsFileV1 {
    /// Parses and validates a receipts bundle from JSON text.
    pub fn from_json(text: &str) -> Result<Self, EvidenceError> {
        let file: Self = serde_json::from_str(text)
            .map_err(|error| EvidenceError::new(format!("malformed NQ receipts JSON: {error}")))?;
        if file.schema != NQ_RECEIPTS_SCHEMA_V1 {
            return Err(EvidenceError::new(format!(
                "unknown NQ receipts schema {:?}; expected {NQ_RECEIPTS_SCHEMA_V1:?}",
                file.schema
            )));
        }
        if file.receipts.len() > MAX_NQ_RECEIPTS {
            return Err(EvidenceError::new(format!(
                "NQ receipts bundle has {} receipts; maximum is {MAX_NQ_RECEIPTS}",
                file.receipts.len()
            )));
        }
        Ok(file)
    }

    /// Loads a receipts bundle from a trusted local file under the same
    /// custody rules as evidence files: regular file, owned by this user, no
    /// symlink, bounded size.
    pub fn load_from_file(path: &Path) -> Result<Self, EvidenceError> {
        let metadata = std::fs::symlink_metadata(path).map_err(|error| {
            EvidenceError::new(format!(
                "cannot stat NQ receipts file {}: {error}",
                path.display()
            ))
        })?;
        if metadata.file_type().is_symlink() {
            return Err(EvidenceError::new(format!(
                "NQ receipts file {} must not be a symlink",
                path.display()
            )));
        }
        if !metadata.is_file() {
            return Err(EvidenceError::new(format!(
                "NQ receipts file {} is not a regular file",
                path.display()
            )));
        }
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(EvidenceError::new(format!(
                "NQ receipts file {} is not owned by this user",
                path.display()
            )));
        }
        if metadata.len() > MAX_NQ_RECEIPTS_BYTES {
            return Err(EvidenceError::new(format!(
                "NQ receipts file {} exceeds {MAX_NQ_RECEIPTS_BYTES} bytes",
                path.display()
            )));
        }
        let text = std::fs::read_to_string(path).map_err(|error| {
            EvidenceError::new(format!(
                "cannot read NQ receipts file {}: {error}",
                path.display()
            ))
        })?;
        Self::from_json(&text)
    }

    /// Pure conversion to a generic evidence set. Deterministic: the same
    /// bundle always yields the same [`EvidenceSetV1`], including its
    /// derived `evidence_set_id`.
    pub fn into_evidence_set(&self) -> Result<EvidenceSetV1, EvidenceError> {
        adapt_nq_receipts(self)
    }
}

/// Adapts a validated receipts bundle into an [`EvidenceSetV1`].
pub fn adapt_nq_receipts(file: &NqReceiptsFileV1) -> Result<EvidenceSetV1, EvidenceError> {
    let mut receipt_ids = Vec::with_capacity(file.receipts.len());
    let mut items = Vec::new();
    for receipt in &file.receipts {
        receipt_ids.push(validate_receipt_identity(receipt)?);
        if let Some(item) = adapt_receipt(receipt)? {
            items.push(item);
        }
    }
    // Canonical order so the resulting set does not depend on bundle order.
    items.sort_by(|left, right| item_sort_key(left).cmp(&item_sort_key(right)));
    items.dedup();
    receipt_ids.sort();
    let mut hasher = Sha256::new();
    for receipt_id in &receipt_ids {
        hasher.update(receipt_id.as_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    let evidence_set_id = format!(
        "nq-receipts:sha256:{}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let set = EvidenceSetV1 {
        schema: EVIDENCE_SCHEMA_V1.to_string(),
        evidence_set_id,
        items,
    };
    set.validate()?;
    Ok(set)
}

/// Canonical sort key for adapted items: fact, then subject, then receipt.
fn item_sort_key(item: &EvidenceItemV1) -> (&str, &str, &str, &str) {
    (
        item.fact_id.as_str(),
        item.subject
            .as_ref()
            .map(|subject| subject.subject_type.as_str())
            .unwrap_or(""),
        item.subject
            .as_ref()
            .map(|subject| subject.subject_id.as_str())
            .unwrap_or(""),
        item.receipt_id.as_deref().unwrap_or(""),
    )
}

/// Validates the receipt envelope fields every receipt must carry, returning
/// the receipt identity (`content_hash`). An unsealed receipt, or one
/// without an evaluator binding, cannot anchor provenance and is rejected.
fn validate_receipt_identity(receipt: &NqReceiptV1) -> Result<String, EvidenceError> {
    if receipt.schema != NQ_RECEIPT_SCHEMA_V1 {
        return Err(EvidenceError::new(format!(
            "unknown NQ receipt schema {:?}; expected {NQ_RECEIPT_SCHEMA_V1:?}",
            receipt.schema
        )));
    }
    if receipt.target.is_some()
        || receipt.freshness_horizon.is_some()
        || receipt.signals.is_some()
        || !receipt.cannot_testify.is_empty()
    {
        return Err(EvidenceError::new(format!(
            "NQ receipt for claim {:?} carries Track A fields (target, cannot_testify, \
             freshness_horizon, or signals) this adapter has not qualified",
            receipt.claim
        )));
    }
    let content_hash = receipt.content_hash.as_deref().ok_or_else(|| {
        EvidenceError::new(format!(
            "NQ receipt for claim {:?} is not sealed (content_hash missing)",
            receipt.claim
        ))
    })?;
    let Some(hex) = content_hash.strip_prefix("sha256:") else {
        return Err(EvidenceError::new(format!(
            "NQ receipt for claim {:?} has a content_hash without the sha256: prefix",
            receipt.claim
        )));
    };
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(EvidenceError::new(format!(
            "NQ receipt for claim {:?} has a malformed content_hash",
            receipt.claim
        )));
    }
    let evaluator = receipt.evaluator.as_ref().ok_or_else(|| {
        EvidenceError::new(format!(
            "NQ receipt for claim {:?} has no evaluator binding",
            receipt.claim
        ))
    })?;
    if evaluator.evaluator.is_empty() {
        return Err(EvidenceError::new(format!(
            "NQ receipt for claim {:?} has an empty evaluator name",
            receipt.claim
        )));
    }
    if receipt.subject.is_empty() {
        return Err(EvidenceError::new(format!(
            "NQ receipt for claim {:?} has an empty subject",
            receipt.claim
        )));
    }
    Ok(content_hash.to_string())
}

/// Maps one receipt to its evidence item, or `None` when the receipt does
/// not establish the claim either way.
fn adapt_receipt(receipt: &NqReceiptV1) -> Result<Option<EvidenceItemV1>, EvidenceError> {
    let value = match receipt.status {
        NqStatusV1::Verified => EvidenceValueV1::Bool(true),
        NqStatusV1::NotVerified
            if receipt
                .status_reasons
                .contains(&NqStatusReasonV1::ClaimConditionFailed) =>
        {
            EvidenceValueV1::Bool(false)
        }
        // PartiallyVerified, NeedsMoreEvidence, InvalidEvidence, and
        // NotVerified for any other reason are all "not established": they
        // emit no item, so downstream evaluation stays UNKNOWN.
        _ => return Ok(None),
    };
    if !is_valid_claim_name(&receipt.claim) {
        return Err(EvidenceError::new(format!(
            "NQ claim name {:?} is not a lowercase snake_case identifier",
            receipt.claim
        )));
    }
    let observed_at_max = receipt.observed_at_max.as_deref().ok_or_else(|| {
        EvidenceError::new(format!(
            "NQ receipt for claim {:?} establishes a value but has no observed_at_max",
            receipt.claim
        ))
    })?;
    let observed_at = time::OffsetDateTime::parse(
        observed_at_max,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|error| {
        EvidenceError::new(format!(
            "NQ receipt for claim {:?} has an unparseable observed_at_max: {error}",
            receipt.claim
        ))
    })?
    .unix_timestamp();
    let evaluator = receipt
        .evaluator
        .as_ref()
        .expect("validated by validate_receipt_identity");
    let content_hash = receipt
        .content_hash
        .as_deref()
        .expect("validated by validate_receipt_identity");
    Ok(Some(EvidenceItemV1 {
        fact_id: format!("nq.{}", receipt.claim),
        subject: Some(SubjectV1 {
            subject_type: NQ_SUBJECT_TYPE.to_string(),
            subject_id: receipt.subject.clone(),
        }),
        value,
        source_id: NQ_SOURCE_ID.to_string(),
        observed_at,
        receipt_id: Some(content_hash.to_string()),
        qualifier_id: Some(evaluator.evaluator.clone()),
        qualifier_revision: Some(evaluator.version.to_string()),
    }))
}

/// Claim names become evidence fact ids, so they must be stable lowercase
/// snake_case identifiers, never display text.
fn is_valid_claim_name(claim: &str) -> bool {
    !claim.is_empty()
        && claim
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase())
        && claim
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

#[cfg(test)]
#[path = "nq_adapter_tests.rs"]
mod tests;
