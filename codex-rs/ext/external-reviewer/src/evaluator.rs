//! Deterministic three-valued admissibility evaluator.
//!
//! The evaluator is a pure function of (profile, occurrence, evidence,
//! evaluation time). It performs no I/O, no ambient discovery, and no clock
//! sampling; the caller supplies one fixed `evaluation_time` per occurrence.
//!
//! Internal predicate results are three-valued so that "cannot be
//! established" never collapses into "false" or "true":
//!
//! ```text
//! FALSE AND _ = FALSE      TRUE OR _ = TRUE       NOT UNKNOWN = UNKNOWN
//! UNKNOWN AND TRUE = UNKNOWN   UNKNOWN OR FALSE = UNKNOWN
//! ```
//!
//! Final mapping: TRUE → Continue, FALSE → Refuse, UNKNOWN → Indeterminate.
//! Infrastructure and configuration failures never reach this mapping; they
//! surface as ReviewerFailed at the transport/daemon layer.

use serde::Deserialize;
use serde::Serialize;

use crate::evidence::EvidenceItemV1;
use crate::evidence::EvidenceSetV1;
use crate::evidence::EvidenceValueV1;
use crate::evidence::SubjectV1;
use crate::profile::AdmissibilityProfileV1;
use crate::profile::PredicateV1;
use crate::profile::ToolSourceClassV1;
use crate::protocol::MAX_REASON_CHARS;
use crate::protocol::PreparedPatchChangeV1;
use crate::protocol::ReviewAction;
use crate::protocol::ToolCallSourceV1;

/// Three-valued predicate truth.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Truth {
    True,
    False,
    Unknown,
}

impl Truth {
    fn and(self, other: Truth) -> Truth {
        match (self, other) {
            (Truth::False, _) | (_, Truth::False) => Truth::False,
            (Truth::True, Truth::True) => Truth::True,
            _ => Truth::Unknown,
        }
    }

    fn or(self, other: Truth) -> Truth {
        match (self, other) {
            (Truth::True, _) | (_, Truth::True) => Truth::True,
            (Truth::False, Truth::False) => Truth::False,
            _ => Truth::Unknown,
        }
    }

    fn not(self) -> Truth {
        match self {
            Truth::True => Truth::False,
            Truth::False => Truth::True,
            Truth::Unknown => Truth::Unknown,
        }
    }
}

/// The admissibility decision derived from a profile evaluation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvalDecisionV1 {
    Continue,
    Refuse,
    Indeterminate,
}

/// Bounded record of one evidence fact consumed while resolving a
/// requirement: the internal audit trail from requirement to fact to the
/// exact qualification receipt and qualifier that established it. Never sent
/// on the wire or to the model; retained in the daemon's in-memory
/// evaluation record for qualification.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceUseV1 {
    pub requirement_id: String,
    pub fact_id: String,
    /// Exact receipt the fact derives from, when the item carries one.
    pub receipt_id: Option<String>,
    /// Qualifier identity and contract revision, when the item carries them.
    pub qualifier_id: Option<String>,
    pub qualifier_revision: Option<String>,
}

/// Bounded structured record of one evaluation. Requirement lists carry
/// stable requirement ids, not prose, so later receipt/NQ integration can
/// reference them exactly.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluationResultV1 {
    pub profile_id: String,
    pub profile_revision: String,
    pub decision: EvalDecisionV1,
    pub satisfied: Vec<String>,
    pub failed: Vec<String>,
    /// Unresolved requirement ids with a short epistemic detail such as
    /// `missing`, `stale`, or `conflicting` (for example
    /// `R3-review-window: missing`).
    pub unresolved: Vec<String>,
    /// Evidence facts consumed while resolving requirements to TRUE or
    /// FALSE, with receipt/qualifier provenance. Requirements left UNKNOWN
    /// record no use: no fact was established.
    pub evidence_used: Vec<EvidenceUseV1>,
    /// Bounded deterministic human-readable reason for the wire response.
    pub reason: String,
}

/// Evaluates `profile` against one review occurrence.
///
/// `evaluation_time` is Unix seconds, captured once per occurrence by the
/// daemon; freshness is judged against it and nothing else.
pub fn evaluate(
    profile: &AdmissibilityProfileV1,
    action: &ReviewAction,
    evidence: Option<&EvidenceSetV1>,
    evaluation_time: i64,
) -> EvaluationResultV1 {
    let mut satisfied = Vec::new();
    let mut failed = Vec::new();
    let mut unresolved = Vec::new();
    let mut evidence_used = Vec::new();
    let mut combined = Truth::True;
    for requirement in &profile.requirements {
        let eval = eval_predicate(&requirement.predicate, action, evidence, evaluation_time);
        combined = combined.and(eval.truth);
        evidence_used.extend(eval.uses.into_iter().map(|used| EvidenceUseV1 {
            requirement_id: requirement.requirement_id.clone(),
            fact_id: used.fact_id,
            receipt_id: used.receipt_id,
            qualifier_id: used.qualifier_id,
            qualifier_revision: used.qualifier_revision,
        }));
        match eval.truth {
            Truth::True => satisfied.push(requirement.requirement_id.clone()),
            Truth::False => failed.push(requirement.requirement_id.clone()),
            Truth::Unknown => {
                let detail = eval.detail.unwrap_or_else(|| "unresolved".to_string());
                unresolved.push(format!("{}: {detail}", requirement.requirement_id));
            }
        }
    }
    let identity = format!("profile {} rev {}", profile.profile_id, profile.revision);
    let (decision, reason) = match combined {
        Truth::True => (
            EvalDecisionV1::Continue,
            format!(
                "{identity}: all {} requirements established",
                profile.requirements.len()
            ),
        ),
        Truth::False => {
            let first = profile
                .requirements
                .iter()
                .find(|requirement| failed.contains(&requirement.requirement_id))
                .map(|requirement| {
                    format!(
                        "requirement {} false: {}",
                        requirement.requirement_id, requirement.description
                    )
                })
                .unwrap_or_else(|| "requirement false".to_string());
            (EvalDecisionV1::Refuse, format!("{identity}: {first}"))
        }
        Truth::Unknown => {
            let first = unresolved
                .first()
                .cloned()
                .unwrap_or_else(|| "requirement unresolved".to_string());
            (
                EvalDecisionV1::Indeterminate,
                format!("{identity}: requirement {first}"),
            )
        }
    };
    let reason = if reason.chars().count() > MAX_REASON_CHARS {
        reason.chars().take(MAX_REASON_CHARS).collect()
    } else {
        reason
    };
    EvaluationResultV1 {
        profile_id: profile.profile_id.clone(),
        profile_revision: profile.revision.clone(),
        decision,
        satisfied,
        failed,
        unresolved,
        evidence_used,
        reason,
    }
}

/// Evidence fact consumed by an `EvidenceEquals` predicate, before the
/// top-level loop attaches the requirement id.
struct EvidenceRef {
    fact_id: String,
    receipt_id: Option<String>,
    qualifier_id: Option<String>,
    qualifier_revision: Option<String>,
}

/// Internal outcome of evaluating one predicate: three-valued truth, an
/// epistemic detail when the result is UNKNOWN, and the evidence facts
/// consumed while reaching a definite (TRUE/FALSE) result.
struct PredEval {
    truth: Truth,
    detail: Option<String>,
    uses: Vec<EvidenceRef>,
}

impl PredEval {
    fn bare(truth: Truth) -> Self {
        Self {
            truth,
            detail: None,
            uses: Vec::new(),
        }
    }

    fn unknown(detail: String) -> Self {
        Self {
            truth: Truth::Unknown,
            detail: Some(detail),
            uses: Vec::new(),
        }
    }
}

/// Evaluates one predicate, returning the truth value, an epistemic detail
/// when the result is UNKNOWN, and any evidence facts consumed.
fn eval_predicate(
    predicate: &PredicateV1,
    action: &ReviewAction,
    evidence: Option<&EvidenceSetV1>,
    evaluation_time: i64,
) -> PredEval {
    match predicate {
        PredicateV1::All { predicates } => {
            let mut combined = PredEval::bare(Truth::True);
            for inner in predicates {
                let inner_eval = eval_predicate(inner, action, evidence, evaluation_time);
                combined.truth = combined.truth.and(inner_eval.truth);
                if combined.detail.is_none() {
                    combined.detail = inner_eval.detail;
                }
                combined.uses.extend(inner_eval.uses);
            }
            combined
        }
        PredicateV1::Any { predicates } => {
            let mut combined = PredEval::bare(Truth::False);
            for inner in predicates {
                let inner_eval = eval_predicate(inner, action, evidence, evaluation_time);
                combined.truth = combined.truth.or(inner_eval.truth);
                if combined.detail.is_none() {
                    combined.detail = inner_eval.detail;
                }
                combined.uses.extend(inner_eval.uses);
            }
            combined
        }
        PredicateV1::Not { predicate } => {
            let inner_eval = eval_predicate(predicate, action, evidence, evaluation_time);
            PredEval {
                truth: inner_eval.truth.not(),
                detail: if inner_eval.truth == Truth::Unknown {
                    Some("unknown operand".to_string())
                } else {
                    None
                },
                uses: inner_eval.uses,
            }
        }
        PredicateV1::ToolNameEquals { value } => {
            PredEval::bare(Truth::from_bool(tool_name(action) == value))
        }
        PredicateV1::ToolNameIn { values } => PredEval::bare(Truth::from_bool(
            values.iter().any(|value| tool_name(action) == value),
        )),
        PredicateV1::ToolSourceIs { source } => {
            let actual = match action {
                ReviewAction::GenericToolProposal(proposal) => match &proposal.source {
                    ToolCallSourceV1::Direct => ToolSourceClassV1::Direct,
                    ToolCallSourceV1::DirectPlaintextMessage => {
                        ToolSourceClassV1::DirectPlaintextMessage
                    }
                    ToolCallSourceV1::CodeMode { .. } => ToolSourceClassV1::CodeMode,
                },
                // Stage compatibility is enforced at profile load time.
                _ => return PredEval::unknown("stage mismatch".to_string()),
            };
            PredEval::bare(Truth::from_bool(actual == *source))
        }
        PredicateV1::EnvironmentIdIn { values } => {
            let contained = match action {
                ReviewAction::GenericToolProposal(proposal) => {
                    !proposal.environments.is_empty()
                        && proposal
                            .environments
                            .iter()
                            .all(|environment| values.contains(&environment.environment_id))
                }
                ReviewAction::PreparedApplyPatch(patch) => values.contains(&patch.environment_id),
                ReviewAction::PreparedMcpCall(call) => values.contains(&call.environment_id),
            };
            PredEval::bare(Truth::from_bool(contained))
        }
        PredicateV1::McpServerEquals { value } => PredEval::bare(Truth::from_bool(
            matches!(action, ReviewAction::PreparedMcpCall(call) if call.server == *value),
        )),
        PredicateV1::McpToolIn { values } => PredEval::bare(Truth::from_bool(
            matches!(action, ReviewAction::PreparedMcpCall(call) if values.contains(&call.tool)),
        )),
        PredicateV1::McpConnectorIdEquals { value } => PredEval::bare(Truth::from_bool(
            matches!(action, ReviewAction::PreparedMcpCall(call) if call.connector_id.as_deref() == Some(value.as_str())),
        )),
        PredicateV1::McpConnectedAccountEquals { value } => PredEval::bare(Truth::from_bool(
            matches!(action, ReviewAction::PreparedMcpCall(call) if call.connected_account_email.as_deref() == Some(value.as_str())),
        )),
        PredicateV1::McpArgumentEquals { pointer, value } => {
            let actual = match action {
                ReviewAction::PreparedMcpCall(call) => call
                    .arguments
                    .as_ref()
                    .and_then(|arguments| resolve_json_pointer(arguments, pointer)),
                _ => None,
            };
            PredEval::bare(Truth::from_bool(
                actual.is_some_and(|actual| actual == value),
            ))
        }
        PredicateV1::PatchAllPathsWithin { root } => {
            let within = match action {
                ReviewAction::PreparedApplyPatch(patch) => patch.changes.iter().all(|change| {
                    let mut paths = change.paths();
                    paths.all(|path| path_is_within(path, root))
                }),
                _ => return PredEval::unknown("stage mismatch".to_string()),
            };
            PredEval::bare(Truth::from_bool(within))
        }
        PredicateV1::PatchNoDelete => {
            let clean = match action {
                ReviewAction::PreparedApplyPatch(patch) => !patch
                    .changes
                    .iter()
                    .any(|change| matches!(change, PreparedPatchChangeV1::Delete { .. })),
                _ => return PredEval::unknown("stage mismatch".to_string()),
            };
            PredEval::bare(Truth::from_bool(clean))
        }
        PredicateV1::PatchNoMove => {
            let clean = match action {
                ReviewAction::PreparedApplyPatch(patch) => !patch.changes.iter().any(|change| {
                    matches!(
                        change,
                        PreparedPatchChangeV1::Update {
                            move_path: Some(_),
                            ..
                        }
                    )
                }),
                _ => return PredEval::unknown("stage mismatch".to_string()),
            };
            PredEval::bare(Truth::from_bool(clean))
        }
        PredicateV1::PatchMaxChanges { max } => {
            let within = match action {
                ReviewAction::PreparedApplyPatch(patch) => patch.changes.len() <= *max as usize,
                _ => return PredEval::unknown("stage mismatch".to_string()),
            };
            PredEval::bare(Truth::from_bool(within))
        }
        PredicateV1::EvidenceEquals {
            fact_id,
            subject,
            expected,
            max_age_seconds,
            qualifier_id,
        } => eval_evidence_equals(
            evidence,
            fact_id,
            subject.as_ref(),
            expected,
            *max_age_seconds,
            qualifier_id.as_deref(),
            evaluation_time,
        ),
    }
}

/// Canonical tool name of the occurrence, present at every stage.
fn tool_name(action: &ReviewAction) -> &str {
    match action {
        ReviewAction::GenericToolProposal(proposal) => &proposal.tool_name,
        ReviewAction::PreparedApplyPatch(patch) => &patch.tool_name,
        ReviewAction::PreparedMcpCall(call) => &call.tool_name,
    }
}

impl Truth {
    fn from_bool(value: bool) -> Truth {
        if value { Truth::True } else { Truth::False }
    }
}

/// Resolves one evidence requirement against the supplied evidence set.
///
/// Cardinality rule: the required fact must resolve to exactly one currently
/// applicable value. Zero matching items, all-stale items, future-dated
/// items, or conflicting values are all UNKNOWN with distinct details;
/// identical duplicates from multiple sources are accepted. When
/// `qualifier_id` is set, items established by any other qualifier (or none)
/// do not count as matching.
fn eval_evidence_equals(
    evidence: Option<&EvidenceSetV1>,
    fact_id: &str,
    subject: Option<&SubjectV1>,
    expected: &EvidenceValueV1,
    max_age_seconds: Option<u64>,
    qualifier_id: Option<&str>,
    evaluation_time: i64,
) -> PredEval {
    let Some(evidence) = evidence else {
        return PredEval::unknown(format!(
            "evidence for fact {fact_id:?} missing: no evidence supplied"
        ));
    };
    let matching: Vec<&EvidenceItemV1> = evidence
        .items
        .iter()
        .filter(|item| item.fact_id == fact_id && item.subject.as_ref() == subject)
        .filter(|item| {
            qualifier_id.is_none_or(|qualifier| item.qualifier_id.as_deref() == Some(qualifier))
        })
        .collect();
    if matching.is_empty() {
        return PredEval::unknown(format!("evidence for fact {fact_id:?} missing"));
    }
    let fresh: Vec<&EvidenceItemV1> = matching
        .iter()
        .copied()
        .filter(|item| {
            if evaluation_time < item.observed_at {
                return false;
            }
            let Some(max_age) = max_age_seconds else {
                return true;
            };
            let age = evaluation_time.saturating_sub(item.observed_at);
            age >= 0 && age <= max_age as i64
        })
        .collect();
    if fresh.is_empty() {
        return PredEval::unknown(format!("evidence for fact {fact_id:?} stale"));
    }
    let first = &fresh[0].value;
    if fresh.iter().any(|item| &item.value != first) {
        return PredEval::unknown(format!("evidence for fact {fact_id:?} conflicting"));
    }
    let item = fresh[0];
    PredEval {
        truth: Truth::from_bool(first == expected),
        detail: None,
        uses: vec![EvidenceRef {
            fact_id: item.fact_id.clone(),
            receipt_id: item.receipt_id.clone(),
            qualifier_id: item.qualifier_id.clone(),
            qualifier_revision: item.qualifier_revision.clone(),
        }],
    }
}

/// Minimal JSON-pointer resolution (`/a/b/0`) over effective MCP arguments.
fn resolve_json_pointer<'a>(
    value: &'a serde_json::Value,
    pointer: &str,
) -> Option<&'a serde_json::Value> {
    let mut current = value;
    for segment in pointer.strip_prefix('/')?.split('/') {
        let segment = segment.replace("~1", "/").replace("~0", "~");
        current = match current {
            serde_json::Value::Object(map) => map.get(&segment)?,
            serde_json::Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

/// Lexical containment check: `path` equals `root` or lies strictly beneath
/// it after resolving `.`/`..` components without touching the filesystem.
/// Declared targets arrive as `file://` URIs (the `PathUri` wire form); the
/// scheme is stripped before comparison so profile authors write ordinary
/// absolute paths. Any other scheme cannot be within a filesystem root.
fn path_is_within(path: &str, root: &str) -> bool {
    let path = path.strip_prefix("file://").unwrap_or(path);
    fn normalize(path: &str) -> Option<Vec<String>> {
        let mut components = Vec::new();
        for component in path.split('/') {
            match component {
                "" | "." => {}
                ".." => {
                    components.pop()?;
                }
                other => components.push(other.to_string()),
            }
        }
        Some(components)
    }
    let (Some(path), Some(root)) = (normalize(path), normalize(root)) else {
        return false;
    };
    path.len() >= root.len() && path[..root.len()] == root[..]
}

impl PreparedPatchChangeV1 {
    /// All declared target paths of this change, including move destinations.
    fn paths(&self) -> impl Iterator<Item = &String> {
        let (first, second) = match self {
            PreparedPatchChangeV1::Add { path, .. } => (path, None),
            PreparedPatchChangeV1::Delete { path, .. } => (path, None),
            PreparedPatchChangeV1::Update {
                path, move_path, ..
            } => (path, move_path.as_ref()),
        };
        [first].into_iter().chain(second)
    }
}

#[cfg(test)]
#[path = "evaluator_tests.rs"]
mod tests;
