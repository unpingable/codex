//! Admissibility determination receipts carried by review decisions.
//!
//! A receipt is a reference to one exact admissibility determination: the
//! profile and revision evaluated, the evaluation time, the evidence facts
//! consumed, and a digest over those exact fields. It grants nothing; it
//! only names the determination a later stage (for example exact-occurrence
//! authorization) is predicated on.

/// One evidence fact consumed while resolving a requirement, with the exact
/// receipt and qualifier that established it when the fact carries them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmissibilityEvidenceUseV1 {
    /// Requirement the fact resolved.
    pub requirement_id: String,
    /// Fact identity consumed.
    pub fact_id: String,
    /// Exact qualification receipt the fact derives from, when carried.
    pub receipt_id: Option<String>,
    /// Qualifier identity and contract revision, when carried.
    pub qualifier_id: Option<String>,
    pub qualifier_revision: Option<String>,
}

/// Reference to one exact admissibility determination.
///
/// This is a durable name for a determination that already happened; it
/// grants nothing by itself. `receipt_digest` is a `sha256:<64 hex>` digest
/// over a canonical serialization of the other fields, so two receipts
/// naming different determinations can never collide.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmissibilityReceiptV1 {
    /// Profile that was evaluated.
    pub profile_id: String,
    /// Exact profile revision evaluated.
    pub profile_revision: String,
    /// Evaluation time in Unix seconds, exactly as the evaluator saw it.
    pub evaluation_time: i64,
    /// Evidence facts consumed while resolving requirements.
    pub evidence_used: Vec<AdmissibilityEvidenceUseV1>,
    /// `sha256:<64 hex>` over the canonical serialization of the fields
    /// above.
    pub receipt_digest: String,
}
