//! Declarative admissibility profiles, schema `codex.review.profiles.v1`.
//!
//! A profile is a small immutable document: stable identity
//! (`profile_id` + `revision`), exactly one review stage it applies to, and
//! a list of identified requirements over a bounded predicate AST. Profiles
//! judge admissibility only; the schema has no authority, approval, sandbox,
//! or execution fields. All validation happens at load time so a malformed
//! profile is infrastructure failure, never a review decision.

use std::path::Path;

use serde::Deserialize;
use serde::Serialize;

use crate::evidence::EvidenceValueV1;
use crate::evidence::SubjectV1;
use crate::protocol::ReviewStage;

/// Schema marker for [`ProfilesFileV1`].
pub const PROFILES_SCHEMA_V1: &str = "codex.review.profiles.v1";

/// Maximum accepted size of a profile file.
pub const MAX_PROFILE_BYTES: u64 = 1024 * 1024;

/// Maximum number of requirements in one profile.
pub const MAX_REQUIREMENTS: usize = 256;

/// Maximum nesting depth of the predicate AST.
pub const MAX_PREDICATE_DEPTH: usize = 32;

/// Upper bound accepted for `patch_max_changes`.
pub const MAX_PATCH_CHANGES_BOUND: u32 = 10_000;

/// One requirement: a stable identifier, a human description used in
/// decision reasons, and the predicate that must hold.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequirementV1 {
    pub requirement_id: String,
    pub description: String,
    pub predicate: PredicateV1,
}

/// Bounded deterministic predicate vocabulary. Occurrence predicates are
/// total over the occurrence (TRUE/FALSE); evidence predicates may be
/// UNKNOWN when the required fact is missing, stale, or conflicting.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PredicateV1 {
    All {
        predicates: Vec<PredicateV1>,
    },
    Any {
        predicates: Vec<PredicateV1>,
    },
    Not {
        predicate: Box<PredicateV1>,
    },
    /// Canonical tool name equals (any stage).
    ToolNameEquals {
        value: String,
    },
    /// Canonical tool name is one of (any stage).
    ToolNameIn {
        values: Vec<String>,
    },
    /// Origin class of the tool call: `direct`, `direct_plaintext_message`,
    /// or `code_mode` (generic stage only).
    ToolSourceIs {
        source: ToolSourceClassV1,
    },
    /// Every selected environment id is in the set (generic stage), or the
    /// occurrence's environment id is in the set (prepared stages).
    EnvironmentIdIn {
        values: Vec<String>,
    },
    /// MCP server identity equals (prepared MCP stage only).
    McpServerEquals {
        value: String,
    },
    /// MCP tool name is one of (prepared MCP stage only).
    McpToolIn {
        values: Vec<String>,
    },
    /// Connector identity equals (prepared MCP stage only).
    McpConnectorIdEquals {
        value: String,
    },
    /// Connected account identity equals (prepared MCP stage only).
    McpConnectedAccountEquals {
        value: String,
    },
    /// A field of the effective MCP arguments, addressed by a JSON pointer,
    /// equals the expected value (prepared MCP stage only). A missing field
    /// makes the predicate FALSE: the occurrence itself is fully known.
    McpArgumentEquals {
        pointer: String,
        value: serde_json::Value,
    },
    /// Every declared prepared-patch target path (including move targets) is
    /// lexically within `root` (prepared apply_patch stage only). Declared
    /// targets arrive as `file://` URIs; the scheme is stripped before the
    /// lexical comparison, so `root` is an ordinary absolute filesystem path.
    /// The check judges the declared target identity supplied by Codex; it
    /// never touches the filesystem or resolves symlinks.
    PatchAllPathsWithin {
        root: String,
    },
    /// The prepared patch contains no Delete change (prepared apply_patch).
    PatchNoDelete,
    /// The prepared patch contains no Move (prepared apply_patch).
    PatchNoMove,
    /// The prepared patch has at most `max` changes (prepared apply_patch).
    PatchMaxChanges {
        max: u32,
    },
    /// A required external fact equals `expected`. Resolves to UNKNOWN when
    /// the fact is missing, stale against `max_age_seconds`, or conflicting.
    /// When `qualifier_id` is set, only items established by that qualifier
    /// count, so facts from another producer cannot satisfy the requirement.
    EvidenceEquals {
        fact_id: String,
        #[serde(default)]
        subject: Option<SubjectV1>,
        expected: EvidenceValueV1,
        #[serde(default)]
        max_age_seconds: Option<u64>,
        #[serde(default)]
        qualifier_id: Option<String>,
    },
}

/// Variant class of a tool-call source, for profile predicates.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSourceClassV1 {
    Direct,
    DirectPlaintextMessage,
    CodeMode,
}

/// One admissibility profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissibilityProfileV1 {
    pub profile_id: String,
    /// Immutable revision string; a changed profile must use a new revision.
    pub revision: String,
    /// The only review stage this profile applies to.
    pub stage: ReviewStage,
    pub requirements: Vec<RequirementV1>,
}

/// Startup bundle of admissibility profiles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfilesFileV1 {
    pub schema: String,
    pub profiles: Vec<AdmissibilityProfileV1>,
}

/// Profile bundle could not be loaded or failed validation. This is
/// configuration/infrastructure failure, never a review decision.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct ProfileError(String);

impl ProfilesFileV1 {
    /// Parses and validates a profile bundle from JSON text.
    pub fn from_json(text: &str) -> Result<Self, ProfileError> {
        let file: Self = serde_json::from_str(text)
            .map_err(|error| ProfileError(format!("malformed profiles JSON: {error}")))?;
        file.validate()?;
        Ok(file)
    }

    /// Loads profiles from a trusted local file with the same custody rules
    /// as evidence files: regular file, owned by this user, no symlink,
    /// bounded size.
    pub fn load_from_file(path: &Path) -> Result<Self, ProfileError> {
        let metadata = std::fs::symlink_metadata(path).map_err(|error| {
            ProfileError(format!(
                "cannot stat profiles file {}: {error}",
                path.display()
            ))
        })?;
        if metadata.file_type().is_symlink() {
            return Err(ProfileError(format!(
                "profiles file {} must not be a symlink",
                path.display()
            )));
        }
        if !metadata.is_file() {
            return Err(ProfileError(format!(
                "profiles file {} is not a regular file",
                path.display()
            )));
        }
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(ProfileError(format!(
                "profiles file {} is not owned by this user",
                path.display()
            )));
        }
        if metadata.len() > MAX_PROFILE_BYTES {
            return Err(ProfileError(format!(
                "profiles file {} exceeds {MAX_PROFILE_BYTES} bytes",
                path.display()
            )));
        }
        let text = std::fs::read_to_string(path).map_err(|error| {
            ProfileError(format!(
                "cannot read profiles file {}: {error}",
                path.display()
            ))
        })?;
        Self::from_json(&text)
    }

    /// Validates schema, identity uniqueness, requirement ids, and every
    /// predicate, including stage compatibility.
    pub fn validate(&self) -> Result<(), ProfileError> {
        if self.schema != PROFILES_SCHEMA_V1 {
            return Err(ProfileError(format!(
                "unknown profiles schema {:?}; expected {PROFILES_SCHEMA_V1:?}",
                self.schema
            )));
        }
        let mut identities = std::collections::BTreeSet::new();
        for profile in &self.profiles {
            if profile.profile_id.is_empty() || profile.revision.is_empty() {
                return Err(ProfileError(
                    "profile_id and revision must not be empty".to_string(),
                ));
            }
            if !identities.insert((profile.profile_id.clone(), profile.revision.clone())) {
                return Err(ProfileError(format!(
                    "duplicate profile {} revision {}",
                    profile.profile_id, profile.revision
                )));
            }
            if profile.requirements.is_empty() {
                return Err(ProfileError(format!(
                    "profile {} has no requirements",
                    profile.profile_id
                )));
            }
            if profile.requirements.len() > MAX_REQUIREMENTS {
                return Err(ProfileError(format!(
                    "profile {} has {} requirements; maximum is {MAX_REQUIREMENTS}",
                    profile.profile_id,
                    profile.requirements.len()
                )));
            }
            let mut requirement_ids = std::collections::BTreeSet::new();
            for requirement in &profile.requirements {
                if requirement.requirement_id.is_empty() {
                    return Err(ProfileError(format!(
                        "profile {} has a requirement with an empty id",
                        profile.profile_id
                    )));
                }
                if !requirement_ids.insert(requirement.requirement_id.clone()) {
                    return Err(ProfileError(format!(
                        "profile {} duplicates requirement id {}",
                        profile.profile_id, requirement.requirement_id
                    )));
                }
                validate_predicate(&requirement.predicate, profile.stage, 0).map_err(|error| {
                    ProfileError(format!(
                        "profile {} requirement {}: {error}",
                        profile.profile_id, requirement.requirement_id
                    ))
                })?;
            }
        }
        Ok(())
    }
}

/// Validates one predicate: AST depth, operand bounds, and compatibility
/// with the profile's stage.
fn validate_predicate(
    predicate: &PredicateV1,
    stage: ReviewStage,
    depth: usize,
) -> Result<(), String> {
    if depth > MAX_PREDICATE_DEPTH {
        return Err(format!(
            "predicate nesting exceeds depth {MAX_PREDICATE_DEPTH}"
        ));
    }
    let stage_ok = |allowed: &[ReviewStage]| -> Result<(), String> {
        if allowed.contains(&stage) {
            Ok(())
        } else {
            Err(format!("predicate is not applicable to stage {stage:?}"))
        }
    };
    const GENERIC: &[ReviewStage] = &[ReviewStage::GenericToolProposal];
    const PATCH: &[ReviewStage] = &[ReviewStage::PreparedApplyPatch];
    const MCP: &[ReviewStage] = &[ReviewStage::PreparedMcpCall];
    const ALL: &[ReviewStage] = &[
        ReviewStage::GenericToolProposal,
        ReviewStage::PreparedApplyPatch,
        ReviewStage::PreparedMcpCall,
    ];
    match predicate {
        PredicateV1::All { predicates } | PredicateV1::Any { predicates } => {
            if predicates.is_empty() {
                return Err("combinator requires at least one operand".to_string());
            }
            for inner in predicates {
                validate_predicate(inner, stage, depth + 1)?;
            }
            Ok(())
        }
        PredicateV1::Not { predicate } => validate_predicate(predicate, stage, depth + 1),
        PredicateV1::ToolNameEquals { .. } | PredicateV1::ToolNameIn { .. } => stage_ok(ALL),
        PredicateV1::ToolSourceIs { .. } => stage_ok(GENERIC),
        PredicateV1::EnvironmentIdIn { .. } => stage_ok(ALL),
        PredicateV1::McpServerEquals { .. }
        | PredicateV1::McpToolIn { .. }
        | PredicateV1::McpConnectorIdEquals { .. }
        | PredicateV1::McpConnectedAccountEquals { .. } => stage_ok(MCP),
        PredicateV1::McpArgumentEquals { pointer, .. } => stage_ok(MCP).and_then(|()| {
            if pointer.starts_with('/') {
                Ok(())
            } else {
                Err(format!("argument pointer {pointer:?} must start with '/'"))
            }
        }),
        PredicateV1::PatchAllPathsWithin { root } => stage_ok(PATCH).and_then(|()| {
            if std::path::Path::new(root).is_absolute() {
                Ok(())
            } else {
                Err(format!("path root {root:?} must be absolute"))
            }
        }),
        PredicateV1::PatchNoDelete | PredicateV1::PatchNoMove => stage_ok(PATCH),
        PredicateV1::PatchMaxChanges { max } => stage_ok(PATCH).and_then(|()| {
            if *max <= MAX_PATCH_CHANGES_BOUND {
                Ok(())
            } else {
                Err(format!(
                    "max changes {max} exceeds bound {MAX_PATCH_CHANGES_BOUND}"
                ))
            }
        }),
        PredicateV1::EvidenceEquals {
            fact_id,
            qualifier_id,
            ..
        } => {
            if fact_id.is_empty() {
                Err("evidence fact_id must not be empty".to_string())
            } else if qualifier_id.as_deref() == Some("") {
                Err("evidence qualifier_id must not be empty".to_string())
            } else {
                stage_ok(ALL)
            }
        }
    }
}

/// Immutable profile store loaded once at daemon startup. Profiles are never
/// reloaded during operation; updates require a restart, so a review can
/// never observe a profile changing mid-evaluation.
pub struct ProfileStore {
    profiles: Vec<AdmissibilityProfileV1>,
}

/// Outcome of selecting the profile for one occurrence's stage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProfileSelection {
    /// Exactly one profile applies to this stage.
    Selected,
    /// No profile applies; admissibility cannot be established.
    NoApplicableProfile,
    /// More than one profile applies; V1 refuses to combine them implicitly.
    Ambiguous,
}

impl ProfileStore {
    pub fn new(file: ProfilesFileV1) -> Self {
        Self {
            profiles: file.profiles,
        }
    }

    /// Selects the unique profile for `stage` with strict single-match
    /// semantics (zero or multiple matches are epistemic non-results).
    pub fn select(
        &self,
        stage: ReviewStage,
    ) -> (ProfileSelection, Option<&AdmissibilityProfileV1>) {
        let mut matching = self
            .profiles
            .iter()
            .filter(|profile| profile.stage == stage);
        match (matching.next(), matching.next()) {
            (None, _) => (ProfileSelection::NoApplicableProfile, None),
            (Some(profile), None) => (ProfileSelection::Selected, Some(profile)),
            (Some(_), Some(_)) => (ProfileSelection::Ambiguous, None),
        }
    }
}

#[cfg(test)]
#[path = "profile_tests.rs"]
mod tests;
