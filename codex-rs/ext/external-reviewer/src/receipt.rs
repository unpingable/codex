//! Wire form of the admissibility receipt attached to review responses.
//!
//! A receipt references one exact admissibility determination: the profile
//! and revision evaluated, the evaluation time exactly as the evaluator saw
//! it, the evidence facts consumed, and a digest binding those fields. It
//! grants nothing; a later authorization stage uses it as the durable name
//! of the determination it is predicated on.
//!
//! # Receipt digest construction
//!
//! `receipt_digest` is `sha256:<64 lowercase hex>` over the UTF-8 bytes of
//! [`canonical_json`] applied to this object:
//!
//! ```json
//! {
//!   "evaluation_time": 0,
//!   "evidence_used": [
//!     {
//!       "fact_id": "...",
//!       "qualifier_id": null,
//!       "qualifier_revision": null,
//!       "receipt_id": null,
//!       "requirement_id": "..."
//!     }
//!   ],
//!   "profile_id": "...",
//!   "profile_revision": "..."
//! }
//! ```
//!
//! Absent optional provenance is serialized as JSON `null`, never omitted,
//! so the digest domain has a fixed shape. The decision itself is not part
//! of the digest input: the receipt fields plus the response's decision
//! together name the evaluation.

use codex_extension_api::AdmissibilityEvidenceUseV1;
use codex_extension_api::AdmissibilityReceiptV1;
use serde::Deserialize;
use serde::Serialize;
use serde_json::json;

use crate::canonical::canonical_json;
use crate::canonical::sha256_digest;
use crate::evaluator::EvaluationResultV1;

/// Wire form of one evidence fact consumed by an evaluation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireAdmissibilityEvidenceUseV1 {
    pub requirement_id: String,
    pub fact_id: String,
    pub receipt_id: Option<String>,
    pub qualifier_id: Option<String>,
    pub qualifier_revision: Option<String>,
}

/// Wire form of the admissibility receipt. Mirrors
/// [`AdmissibilityReceiptV1`] and adds serde.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireAdmissibilityReceiptV1 {
    pub profile_id: String,
    pub profile_revision: String,
    /// Evaluation time in Unix seconds, exactly as the evaluator saw it.
    pub evaluation_time: i64,
    pub evidence_used: Vec<WireAdmissibilityEvidenceUseV1>,
    /// `sha256:<64 hex>` over the canonical serialization documented in the
    /// module docs.
    pub receipt_digest: String,
}

impl WireAdmissibilityReceiptV1 {
    /// Builds the receipt for one exact evaluation, computing the digest
    /// over the canonical serialization of the receipt fields.
    pub fn from_evaluation(result: &EvaluationResultV1, evaluation_time: i64) -> Self {
        let evidence_used: Vec<WireAdmissibilityEvidenceUseV1> = result
            .evidence_used
            .iter()
            .map(|used| WireAdmissibilityEvidenceUseV1 {
                requirement_id: used.requirement_id.clone(),
                fact_id: used.fact_id.clone(),
                receipt_id: used.receipt_id.clone(),
                qualifier_id: used.qualifier_id.clone(),
                qualifier_revision: used.qualifier_revision.clone(),
            })
            .collect();
        let receipt_digest = compute_digest(
            &result.profile_id,
            &result.profile_revision,
            evaluation_time,
            evidence_used.iter().map(|used| {
                evidence_value(
                    &used.requirement_id,
                    &used.fact_id,
                    used.receipt_id.as_deref(),
                    used.qualifier_id.as_deref(),
                    used.qualifier_revision.as_deref(),
                )
            }),
        );
        Self {
            profile_id: result.profile_id.clone(),
            profile_revision: result.profile_revision.clone(),
            evaluation_time,
            evidence_used,
            receipt_digest,
        }
    }

    /// Recomputes the documented exact transcript digest.
    #[must_use]
    pub fn computed_digest(&self) -> String {
        compute_digest(
            &self.profile_id,
            &self.profile_revision,
            self.evaluation_time,
            self.evidence_used.iter().map(|used| {
                evidence_value(
                    &used.requirement_id,
                    &used.fact_id,
                    used.receipt_id.as_deref(),
                    used.qualifier_id.as_deref(),
                    used.qualifier_revision.as_deref(),
                )
            }),
        )
    }

    /// Validates that receipt_digest names these exact receipt fields.
    pub fn validate_digest(&self) -> Result<(), String> {
        validate_digest(&self.receipt_digest, self.computed_digest())
    }

    /// Validates and converts into the extension-api receipt carried by review
    /// decisions. Untrusted reviewer responses must use this conversion.
    pub fn try_into_receipt(self) -> Result<AdmissibilityReceiptV1, String> {
        self.validate_digest()?;
        Ok(AdmissibilityReceiptV1 {
            profile_id: self.profile_id,
            profile_revision: self.profile_revision,
            evaluation_time: self.evaluation_time,
            evidence_used: self
                .evidence_used
                .into_iter()
                .map(|used| AdmissibilityEvidenceUseV1 {
                    requirement_id: used.requirement_id,
                    fact_id: used.fact_id,
                    receipt_id: used.receipt_id,
                    qualifier_id: used.qualifier_id,
                    qualifier_revision: used.qualifier_revision,
                })
                .collect(),
            receipt_digest: self.receipt_digest,
        })
    }
}

fn evidence_value(
    requirement_id: &str,
    fact_id: &str,
    receipt_id: Option<&str>,
    qualifier_id: Option<&str>,
    qualifier_revision: Option<&str>,
) -> serde_json::Value {
    json!({
        "fact_id": fact_id,
        "qualifier_id": qualifier_id,
        "qualifier_revision": qualifier_revision,
        "receipt_id": receipt_id,
        "requirement_id": requirement_id,
    })
}

fn compute_digest(
    profile_id: &str,
    profile_revision: &str,
    evaluation_time: i64,
    evidence_used: impl Iterator<Item = serde_json::Value>,
) -> String {
    let digest_input = json!({
        "evaluation_time": evaluation_time,
        "evidence_used": evidence_used.collect::<Vec<_>>(),
        "profile_id": profile_id,
        "profile_revision": profile_revision,
    });
    sha256_digest(canonical_json(&digest_input).as_bytes())
}

fn validate_digest(actual: &str, expected: String) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err("admissibility receipt digest does not match its exact transcript".to_string())
    }
}

/// Recomputes the canonical digest for an extension-api receipt using the
/// transcript owned and documented by this module.
#[must_use]
pub fn computed_admissibility_receipt_digest(receipt: &AdmissibilityReceiptV1) -> String {
    compute_digest(
        &receipt.profile_id,
        &receipt.profile_revision,
        receipt.evaluation_time,
        receipt.evidence_used.iter().map(|used| {
            evidence_value(
                &used.requirement_id,
                &used.fact_id,
                used.receipt_id.as_deref(),
                used.qualifier_id.as_deref(),
                used.qualifier_revision.as_deref(),
            )
        }),
    )
}

/// Validates an extension-api receipt against the canonical transcript.
pub fn validate_admissibility_receipt(receipt: &AdmissibilityReceiptV1) -> Result<(), String> {
    validate_digest(
        &receipt.receipt_digest,
        computed_admissibility_receipt_digest(receipt),
    )
}

#[cfg(test)]
#[path = "receipt_tests.rs"]
mod tests;
