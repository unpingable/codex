//! Explicit evidence supplied to the declarative admissibility evaluator.
//!
//! Evidence is *not* authority: an item only records that a source asserted
//! or observed a typed fact at a time. Profiles decide which facts they
//! require; the evaluator decides whether those requirements are established.
//! Evidence items therefore carry no `approved`/`allow` style fields, and the
//! daemon never synthesizes evidence from occurrence fields (occurrence data
//! is judged directly by occurrence predicates instead).

use std::path::Path;

use serde::Deserialize;
use serde::Serialize;

/// Schema marker for [`EvidenceSetV1`].
pub const EVIDENCE_SCHEMA_V1: &str = "codex.review.evidence.v1";

/// Maximum accepted size of an evidence file or evidence payload fragment.
pub const MAX_EVIDENCE_BYTES: u64 = 1024 * 1024;

/// Maximum number of items in one evidence set.
pub const MAX_EVIDENCE_ITEMS: usize = 1_024;

/// Typed fact value. Floats are excluded: equality must stay exact and
/// deterministic.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EvidenceValueV1 {
    Bool(bool),
    Integer(i64),
    String(String),
}

/// Bounded subject binding so a fact about one target cannot be consumed as
/// evidence about another (for example a different connector account).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectV1 {
    pub subject_type: String,
    pub subject_id: String,
}

/// One externally supplied fact with bounded provenance.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceItemV1 {
    /// Dotted fact name, for example `workspace.review_window_open`.
    pub fact_id: String,
    /// Optional subject the fact is scoped to. A profile requirement that
    /// names a subject never consumes unscoped or differently scoped items.
    #[serde(default)]
    pub subject: Option<SubjectV1>,
    pub value: EvidenceValueV1,
    /// Identity of the source that asserted or observed this fact.
    pub source_id: String,
    /// Unix seconds at which the source produced this fact.
    pub observed_at: i64,
    /// Identity of the exact qualification receipt this fact derives from
    /// (for example an NQ `content_hash`). `None` for facts asserted
    /// directly by a source without a receipt artifact. Receipt identity is
    /// provenance, not a verification result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_id: Option<String>,
    /// Identity of the qualifier that established this fact (for example an
    /// NQ evaluator name). Distinct from `source_id`, which names the system
    /// that supplied the evidence bundle. Profile evidence predicates can
    /// require a specific qualifier so one producer's facts cannot
    /// impersonate another's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qualifier_id: Option<String>,
    /// Revision of the qualifier's contract. Required when `qualifier_id`
    /// is present, so a decision can name the exact qualifier version that
    /// established the fact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qualifier_revision: Option<String>,
}

/// Immutable set of evidence items supplied for review occurrences.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceSetV1 {
    pub schema: String,
    pub evidence_set_id: String,
    pub items: Vec<EvidenceItemV1>,
}

/// Evidence bundle could not be loaded or failed validation. This is
/// configuration/infrastructure failure, never an epistemic result.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct EvidenceError(String);

impl EvidenceError {
    pub(crate) fn new(message: String) -> Self {
        Self(message)
    }
}

impl EvidenceSetV1 {
    /// Parses and validates an evidence set from JSON text.
    pub fn from_json(text: &str) -> Result<Self, EvidenceError> {
        let set: Self = serde_json::from_str(text)
            .map_err(|error| EvidenceError(format!("malformed evidence JSON: {error}")))?;
        set.validate()?;
        Ok(set)
    }

    /// Loads an evidence set from a trusted local file.
    ///
    /// Custody rules: the path must be a regular file owned by this user
    /// (not a symlink) and within the size bound. Violations are
    /// infrastructure failure, not missing evidence.
    pub fn load_from_file(path: &Path) -> Result<Self, EvidenceError> {
        let metadata = std::fs::symlink_metadata(path).map_err(|error| {
            EvidenceError(format!(
                "cannot stat evidence file {}: {error}",
                path.display()
            ))
        })?;
        if metadata.file_type().is_symlink() {
            return Err(EvidenceError(format!(
                "evidence file {} must not be a symlink",
                path.display()
            )));
        }
        if !metadata.is_file() {
            return Err(EvidenceError(format!(
                "evidence file {} is not a regular file",
                path.display()
            )));
        }
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(EvidenceError(format!(
                "evidence file {} is not owned by this user",
                path.display()
            )));
        }
        if metadata.len() > MAX_EVIDENCE_BYTES {
            return Err(EvidenceError(format!(
                "evidence file {} exceeds {MAX_EVIDENCE_BYTES} bytes",
                path.display()
            )));
        }
        let text = std::fs::read_to_string(path).map_err(|error| {
            EvidenceError(format!(
                "cannot read evidence file {}: {error}",
                path.display()
            ))
        })?;
        Self::from_json(&text)
    }

    /// Validates schema version and item bounds.
    pub fn validate(&self) -> Result<(), EvidenceError> {
        if self.schema != EVIDENCE_SCHEMA_V1 {
            return Err(EvidenceError(format!(
                "unknown evidence schema {:?}; expected {EVIDENCE_SCHEMA_V1:?}",
                self.schema
            )));
        }
        if self.evidence_set_id.is_empty() {
            return Err(EvidenceError(
                "evidence_set_id must not be empty".to_string(),
            ));
        }
        if self.items.len() > MAX_EVIDENCE_ITEMS {
            return Err(EvidenceError(format!(
                "evidence set has {} items; maximum is {MAX_EVIDENCE_ITEMS}",
                self.items.len()
            )));
        }
        for item in &self.items {
            if item.fact_id.is_empty() {
                return Err(EvidenceError(
                    "evidence fact_id must not be empty".to_string(),
                ));
            }
            if item.source_id.is_empty() {
                return Err(EvidenceError(format!(
                    "evidence item {} has an empty source_id",
                    item.fact_id
                )));
            }
            if let Some(subject) = &item.subject
                && (subject.subject_type.is_empty() || subject.subject_id.is_empty())
            {
                return Err(EvidenceError(format!(
                    "evidence item {} has an empty subject component",
                    item.fact_id
                )));
            }
            if item.receipt_id.as_deref() == Some("") {
                return Err(EvidenceError(format!(
                    "evidence item {} has an empty receipt_id",
                    item.fact_id
                )));
            }
            match (&item.qualifier_id, &item.qualifier_revision) {
                (Some(qualifier_id), Some(qualifier_revision))
                    if !qualifier_id.is_empty() && !qualifier_revision.is_empty() => {}
                (None, None) => {}
                _ => {
                    return Err(EvidenceError(format!(
                        "evidence item {} must carry qualifier_id and qualifier_revision together, both non-empty",
                        item.fact_id
                    )));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "evidence_tests.rs"]
mod tests;
