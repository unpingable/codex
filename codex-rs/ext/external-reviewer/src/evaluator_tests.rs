use pretty_assertions::assert_eq;

use crate::evaluator::EvalDecisionV1;
use crate::evaluator::evaluate;
use crate::evidence::EvidenceItemV1;
use crate::evidence::EvidenceSetV1;
use crate::evidence::EvidenceValueV1;
use crate::evidence::SubjectV1;
use crate::profile::AdmissibilityProfileV1;
use crate::profile::PredicateV1;
use crate::profile::RequirementV1;
use crate::profile::ToolSourceClassV1;
use crate::protocol::EnvironmentStateV1;
use crate::protocol::GenericToolProposalV1;
use crate::protocol::McpToolAnnotationsV1;
use crate::protocol::PatchApprovalRequirementV1;
use crate::protocol::PatchUpdateModeV1;
use crate::protocol::PreparedApplyPatchV1;
use crate::protocol::PreparedMcpCallV1;
use crate::protocol::PreparedPatchChangeV1;
use crate::protocol::ReviewAction;
use crate::protocol::ReviewEnvironmentV1;
use crate::protocol::ReviewStage;
use crate::protocol::ToolCallSourceV1;
use crate::protocol::ToolPayloadV1;

const NOW: i64 = 1_800_000_000;

fn generic_action(tool_name: &str, source: ToolCallSourceV1) -> ReviewAction {
    ReviewAction::GenericToolProposal(GenericToolProposalV1 {
        tool_name: tool_name.to_string(),
        source,
        payload: ToolPayloadV1::Function {
            arguments: "{\"cmd\":\"touch x\"}".to_string(),
        },
        permission_profile: serde_json::json!({"type": "read_only"}),
        environments: vec![ReviewEnvironmentV1 {
            environment_id: "local".to_string(),
            cwd: "/repo".to_string(),
            state: EnvironmentStateV1::Ready,
        }],
    })
}

fn patch_action(changes: Vec<PreparedPatchChangeV1>) -> ReviewAction {
    ReviewAction::PreparedApplyPatch(PreparedApplyPatchV1 {
        tool_name: "apply_patch".to_string(),
        environment_id: "local".to_string(),
        cwd: "/repo".to_string(),
        permission_profile: serde_json::json!({"type": "read_only"}),
        approval_requirement: PatchApprovalRequirementV1::NeedsApproval,
        permissions_preapproved: false,
        update_mode: PatchUpdateModeV1::NormalizeToLf,
        changes,
    })
}

fn mcp_action(server: &str, tool: &str, arguments: serde_json::Value) -> ReviewAction {
    ReviewAction::PreparedMcpCall(PreparedMcpCallV1 {
        tool_name: format!("mcp__{server}__{tool}"),
        approval_mode: codex_config::types::AppToolApproval::Prompt,
        permission_profile: serde_json::json!({"type": "disabled"}),
        server: server.to_string(),
        tool: tool.to_string(),
        server_origin: Some("connector".to_string()),
        environment_id: "local".to_string(),
        connector_id: Some("calendar".to_string()),
        connector_name: Some("Calendar".to_string()),
        connected_account_email: Some("user@example.com".to_string()),
        plugin_id: None,
        annotations: McpToolAnnotationsV1::default(),
        arguments: Some(arguments),
        openai_file_params: None,
    })
}

fn requirement(id: &str, predicate: PredicateV1) -> RequirementV1 {
    RequirementV1 {
        requirement_id: id.to_string(),
        description: format!("description of {id}"),
        predicate,
    }
}

fn profile(stage: ReviewStage, requirements: Vec<RequirementV1>) -> AdmissibilityProfileV1 {
    AdmissibilityProfileV1 {
        profile_id: "test-profile".to_string(),
        revision: "1".to_string(),
        stage,
        requirements,
    }
}

fn evidence_set(items: Vec<EvidenceItemV1>) -> EvidenceSetV1 {
    EvidenceSetV1 {
        schema: crate::evidence::EVIDENCE_SCHEMA_V1.to_string(),
        evidence_set_id: "test-evidence".to_string(),
        items,
    }
}

fn bool_fact(fact_id: &str, value: bool, observed_at: i64) -> EvidenceItemV1 {
    EvidenceItemV1 {
        fact_id: fact_id.to_string(),
        subject: None,
        value: EvidenceValueV1::Bool(value),
        source_id: "test-source".to_string(),
        observed_at,
        receipt_id: None,
        qualifier_id: None,
        qualifier_revision: None,
    }
}

fn window_requirement(max_age_seconds: Option<u64>) -> RequirementV1 {
    requirement(
        "R-window",
        PredicateV1::EvidenceEquals {
            fact_id: "workspace.review_window_open".to_string(),
            subject: None,
            expected: EvidenceValueV1::Bool(true),
            max_age_seconds,
            qualifier_id: None,
        },
    )
}

#[test]
fn all_true_predicates_continue() {
    let profile = profile(
        ReviewStage::GenericToolProposal,
        vec![
            requirement(
                "R1",
                PredicateV1::ToolNameEquals {
                    value: "exec_command".to_string(),
                },
            ),
            requirement(
                "R2",
                PredicateV1::ToolSourceIs {
                    source: ToolSourceClassV1::Direct,
                },
            ),
            requirement(
                "R3",
                PredicateV1::EnvironmentIdIn {
                    values: vec!["local".to_string()],
                },
            ),
        ],
    );
    let result = evaluate(
        &profile,
        &generic_action("exec_command", ToolCallSourceV1::Direct),
        None,
        NOW,
    );
    assert_eq!(result.decision, EvalDecisionV1::Continue);
    assert_eq!(result.satisfied, vec!["R1", "R2", "R3"]);
    assert!(result.failed.is_empty());
    assert!(result.unresolved.is_empty());
}

#[test]
fn false_predicate_refuses() {
    let profile = profile(
        ReviewStage::GenericToolProposal,
        vec![requirement(
            "R1",
            PredicateV1::ToolNameIn {
                values: vec!["update_plan".to_string()],
            },
        )],
    );
    let result = evaluate(
        &profile,
        &generic_action("exec_command", ToolCallSourceV1::Direct),
        None,
        NOW,
    );
    assert_eq!(result.decision, EvalDecisionV1::Refuse);
    assert_eq!(result.failed, vec!["R1"]);
    assert!(result.reason.contains("R1"));
    assert!(result.reason.contains("description of R1"));
}

#[test]
fn three_valued_logic_holds() {
    let true_pred = PredicateV1::ToolNameEquals {
        value: "exec_command".to_string(),
    };
    let false_pred = PredicateV1::ToolNameEquals {
        value: "other".to_string(),
    };
    let unknown_pred = PredicateV1::EvidenceEquals {
        fact_id: "absent.fact".to_string(),
        subject: None,
        expected: EvidenceValueV1::Bool(true),
        max_age_seconds: None,
        qualifier_id: None,
    };
    let action = generic_action("exec_command", ToolCallSourceV1::Direct);
    let case = |predicate: PredicateV1| {
        evaluate(
            &profile(
                ReviewStage::GenericToolProposal,
                vec![requirement("R", predicate)],
            ),
            &action,
            None,
            NOW,
        )
        .decision
    };
    use EvalDecisionV1::Continue as T;
    use EvalDecisionV1::Indeterminate as U;
    use EvalDecisionV1::Refuse as F;
    // NOT UNKNOWN = UNKNOWN.
    assert_eq!(
        case(PredicateV1::Not {
            predicate: Box::new(unknown_pred.clone())
        }),
        U
    );
    // AND truth table (representative rows).
    assert_eq!(
        case(PredicateV1::All {
            predicates: vec![true_pred.clone(), true_pred.clone()]
        }),
        T
    );
    assert_eq!(
        case(PredicateV1::All {
            predicates: vec![true_pred.clone(), unknown_pred.clone()]
        }),
        U
    );
    assert_eq!(
        case(PredicateV1::All {
            predicates: vec![unknown_pred.clone(), unknown_pred.clone()]
        }),
        U
    );
    // FALSE AND UNKNOWN = FALSE: a disproven requirement refuses even when
    // another requirement cannot be established.
    assert_eq!(
        case(PredicateV1::All {
            predicates: vec![false_pred.clone(), unknown_pred.clone()]
        }),
        F
    );
    // OR truth table (representative rows).
    assert_eq!(
        case(PredicateV1::Any {
            predicates: vec![false_pred.clone(), unknown_pred.clone()]
        }),
        U
    );
    assert_eq!(
        case(PredicateV1::Any {
            predicates: vec![true_pred, unknown_pred]
        }),
        T
    );
    assert_eq!(
        case(PredicateV1::Any {
            predicates: vec![false_pred.clone(), false_pred.clone()]
        }),
        F
    );
    // NOT FALSE = TRUE.
    assert_eq!(
        case(PredicateV1::Not {
            predicate: Box::new(false_pred)
        }),
        T
    );
}

#[test]
fn patch_path_within_is_lexical_and_total() {
    let inside = patch_action(vec![PreparedPatchChangeV1::Add {
        path: "/repo/src/new.rs".to_string(),
        content: "x\n".to_string(),
    }]);
    let outside = patch_action(vec![PreparedPatchChangeV1::Add {
        path: "/etc/passwd".to_string(),
        content: "x\n".to_string(),
    }]);
    let traversal = patch_action(vec![PreparedPatchChangeV1::Add {
        path: "/repo/../etc/passwd".to_string(),
        content: "x\n".to_string(),
    }]);
    let move_out = patch_action(vec![PreparedPatchChangeV1::Update {
        path: "/repo/a.rs".to_string(),
        move_path: Some("/out/b.rs".to_string()),
        unified_diff: "".to_string(),
        expected_new_content: "x\n".to_string(),
    }]);
    // Declared targets arrive on the wire as file:// URIs (PathUri form).
    let uri_inside = patch_action(vec![PreparedPatchChangeV1::Add {
        path: "file:///repo/src/new.rs".to_string(),
        content: "x\n".to_string(),
    }]);
    let uri_outside = patch_action(vec![PreparedPatchChangeV1::Add {
        path: "file:///etc/passwd".to_string(),
        content: "x\n".to_string(),
    }]);
    // A non-file scheme can never be within a filesystem root.
    let remote_scheme = patch_action(vec![PreparedPatchChangeV1::Add {
        path: "codex-remote://host/repo/src/new.rs".to_string(),
        content: "x\n".to_string(),
    }]);
    let profile = profile(
        ReviewStage::PreparedApplyPatch,
        vec![requirement(
            "R-paths",
            PredicateV1::PatchAllPathsWithin {
                root: "/repo".to_string(),
            },
        )],
    );
    for (action, expected) in [
        (inside, EvalDecisionV1::Continue),
        (outside, EvalDecisionV1::Refuse),
        (traversal, EvalDecisionV1::Refuse),
        (move_out, EvalDecisionV1::Refuse),
        (uri_inside, EvalDecisionV1::Continue),
        (uri_outside, EvalDecisionV1::Refuse),
        (remote_scheme, EvalDecisionV1::Refuse),
    ] {
        assert_eq!(evaluate(&profile, &action, None, NOW).decision, expected);
    }
}

#[test]
fn patch_delete_and_move_and_cardinality_predicates() {
    let profile = profile(
        ReviewStage::PreparedApplyPatch,
        vec![
            requirement("R-no-delete", PredicateV1::PatchNoDelete),
            requirement("R-no-move", PredicateV1::PatchNoMove),
            requirement("R-count", PredicateV1::PatchMaxChanges { max: 2 }),
        ],
    );
    let delete = patch_action(vec![PreparedPatchChangeV1::Delete {
        path: "/repo/old.rs".to_string(),
        expected_content: "x\n".to_string(),
    }]);
    let result = evaluate(&profile, &delete, None, NOW);
    assert_eq!(result.decision, EvalDecisionV1::Refuse);
    assert_eq!(result.failed, vec!["R-no-delete"]);
    assert_eq!(result.satisfied, vec!["R-no-move", "R-count"]);
}

#[test]
fn evidence_fresh_true_continues_and_false_refuses() {
    let profile = profile(
        ReviewStage::PreparedApplyPatch,
        vec![window_requirement(Some(60))],
    );
    let action = patch_action(vec![PreparedPatchChangeV1::Add {
        path: "/repo/x".to_string(),
        content: "x\n".to_string(),
    }]);
    let fresh_true = evidence_set(vec![bool_fact(
        "workspace.review_window_open",
        true,
        NOW - 5,
    )]);
    let result = evaluate(&profile, &action, Some(&fresh_true), NOW);
    assert_eq!(result.decision, EvalDecisionV1::Continue);

    let fresh_false = evidence_set(vec![bool_fact(
        "workspace.review_window_open",
        false,
        NOW - 5,
    )]);
    let result = evaluate(&profile, &action, Some(&fresh_false), NOW);
    assert_eq!(result.decision, EvalDecisionV1::Refuse);
    assert_eq!(result.failed, vec!["R-window"]);
}

#[test]
fn no_expiry_permits_old_history_but_never_future_testimony() {
    let profile = profile(
        ReviewStage::PreparedApplyPatch,
        vec![window_requirement(None)],
    );
    let action = patch_action(vec![PreparedPatchChangeV1::Add {
        path: "/repo/x".into(),
        content: "x\n".into(),
    }]);
    let old = evidence_set(vec![bool_fact("workspace.review_window_open", true, 0)]);
    assert_eq!(
        evaluate(&profile, &action, Some(&old), NOW).decision,
        EvalDecisionV1::Continue
    );
    let future = evidence_set(vec![bool_fact(
        "workspace.review_window_open",
        true,
        NOW + 1,
    )]);
    assert_eq!(
        evaluate(&profile, &action, Some(&future), NOW).decision,
        EvalDecisionV1::Indeterminate
    );
}

#[test]
fn missing_stale_conflicting_and_misscoped_evidence_is_indeterminate() {
    let profile = profile(
        ReviewStage::PreparedApplyPatch,
        vec![window_requirement(Some(60))],
    );
    let action = patch_action(vec![PreparedPatchChangeV1::Add {
        path: "/repo/x".to_string(),
        content: "x\n".to_string(),
    }]);

    // No evidence at all.
    let result = evaluate(&profile, &action, None, NOW);
    assert_eq!(result.decision, EvalDecisionV1::Indeterminate);
    assert_eq!(
        result.unresolved,
        vec![
            "R-window: evidence for fact \"workspace.review_window_open\" missing: no evidence supplied"
        ]
    );

    // Empty set.
    let empty = evidence_set(Vec::new());
    let result = evaluate(&profile, &action, Some(&empty), NOW);
    assert_eq!(result.decision, EvalDecisionV1::Indeterminate);
    assert!(result.unresolved[0].contains("missing"));

    // Stale.
    let stale = evidence_set(vec![bool_fact(
        "workspace.review_window_open",
        true,
        NOW - 3600,
    )]);
    let result = evaluate(&profile, &action, Some(&stale), NOW);
    assert_eq!(result.decision, EvalDecisionV1::Indeterminate);
    assert!(result.unresolved[0].contains("stale"));

    // Future-dated evidence is unusable, hence stale-class unknown.
    let future = evidence_set(vec![bool_fact(
        "workspace.review_window_open",
        true,
        NOW + 3600,
    )]);
    let result = evaluate(&profile, &action, Some(&future), NOW);
    assert_eq!(result.decision, EvalDecisionV1::Indeterminate);
    assert!(result.unresolved[0].contains("stale"));

    // Conflicting values.
    let conflicting = evidence_set(vec![
        bool_fact("workspace.review_window_open", true, NOW - 5),
        bool_fact("workspace.review_window_open", false, NOW - 5),
    ]);
    let result = evaluate(&profile, &action, Some(&conflicting), NOW);
    assert_eq!(result.decision, EvalDecisionV1::Indeterminate);
    assert!(result.unresolved[0].contains("conflicting"));

    // Identical duplicates from distinct sources are accepted.
    let duplicated = evidence_set(vec![
        bool_fact("workspace.review_window_open", true, NOW - 5),
        EvidenceItemV1 {
            source_id: "other-source".to_string(),
            ..bool_fact("workspace.review_window_open", true, NOW - 4)
        },
    ]);
    let result = evaluate(&profile, &action, Some(&duplicated), NOW);
    assert_eq!(result.decision, EvalDecisionV1::Continue);

    // Fact scoped to a different subject must not be consumed.
    let other_subject = evidence_set(vec![EvidenceItemV1 {
        subject: Some(SubjectV1 {
            subject_type: "connector_account".to_string(),
            subject_id: "github:someone-else".to_string(),
        }),
        ..bool_fact("workspace.review_window_open", true, NOW - 5)
    }]);
    let result = evaluate(&profile, &action, Some(&other_subject), NOW);
    assert_eq!(result.decision, EvalDecisionV1::Indeterminate);
    assert!(result.unresolved[0].contains("missing"));
}

#[test]
fn subject_bound_evidence_matches_exact_subject() {
    let profile = profile(
        ReviewStage::PreparedMcpCall,
        vec![requirement(
            "R-account",
            PredicateV1::EvidenceEquals {
                fact_id: "connector.account_verified".to_string(),
                subject: Some(SubjectV1 {
                    subject_type: "connector_account".to_string(),
                    subject_id: "calendar:user@example.com".to_string(),
                }),
                expected: EvidenceValueV1::Bool(true),
                max_age_seconds: Some(300),
                qualifier_id: None,
            },
        )],
    );
    let action = mcp_action("codex_apps", "calendar_create_event", serde_json::json!({}));
    let item = |subject_id: &str| EvidenceItemV1 {
        fact_id: "connector.account_verified".to_string(),
        subject: Some(SubjectV1 {
            subject_type: "connector_account".to_string(),
            subject_id: subject_id.to_string(),
        }),
        value: EvidenceValueV1::Bool(true),
        source_id: "test".to_string(),
        observed_at: NOW - 10,
        receipt_id: None,
        qualifier_id: None,
        qualifier_revision: None,
    };
    let right = evidence_set(vec![item("calendar:user@example.com")]);
    assert_eq!(
        evaluate(&profile, &action, Some(&right), NOW).decision,
        EvalDecisionV1::Continue
    );
    let wrong = evidence_set(vec![item("github:user@example.com")]);
    assert_eq!(
        evaluate(&profile, &action, Some(&wrong), NOW).decision,
        EvalDecisionV1::Indeterminate
    );
}

#[test]
fn mcp_occurrence_predicates_are_total() {
    let profile = profile(
        ReviewStage::PreparedMcpCall,
        vec![
            requirement(
                "R-server",
                PredicateV1::McpServerEquals {
                    value: "codex_apps".to_string(),
                },
            ),
            requirement(
                "R-tool",
                PredicateV1::McpToolIn {
                    values: vec!["calendar_create_event".to_string()],
                },
            ),
            requirement(
                "R-connector",
                PredicateV1::McpConnectorIdEquals {
                    value: "calendar".to_string(),
                },
            ),
            requirement(
                "R-account",
                PredicateV1::McpConnectedAccountEquals {
                    value: "user@example.com".to_string(),
                },
            ),
            requirement(
                "R-owner",
                PredicateV1::McpArgumentEquals {
                    pointer: "/owner".to_string(),
                    value: serde_json::json!("unpingable"),
                },
            ),
        ],
    );
    let good = mcp_action(
        "codex_apps",
        "calendar_create_event",
        serde_json::json!({"owner": "unpingable"}),
    );
    assert_eq!(
        evaluate(&profile, &good, None, NOW).decision,
        EvalDecisionV1::Continue
    );
    // A missing argument field is FALSE, not UNKNOWN: the occurrence is
    // fully known.
    let missing_field = mcp_action(
        "codex_apps",
        "calendar_create_event",
        serde_json::json!({"title": "x"}),
    );
    let result = evaluate(&profile, &missing_field, None, NOW);
    assert_eq!(result.decision, EvalDecisionV1::Refuse);
    assert_eq!(result.failed, vec!["R-owner"]);
    let wrong_server = mcp_action(
        "evil",
        "calendar_create_event",
        serde_json::json!({"owner": "unpingable"}),
    );
    let result = evaluate(&profile, &wrong_server, None, NOW);
    assert_eq!(result.decision, EvalDecisionV1::Refuse);
    assert_eq!(result.failed, vec!["R-server"]);
}

#[test]
fn evaluation_is_deterministic_under_replay() {
    let profile = profile(
        ReviewStage::PreparedApplyPatch,
        vec![
            requirement(
                "R-paths",
                PredicateV1::PatchAllPathsWithin {
                    root: "/repo".to_string(),
                },
            ),
            requirement("R-no-delete", PredicateV1::PatchNoDelete),
            window_requirement(Some(60)),
        ],
    );
    let action = patch_action(vec![
        PreparedPatchChangeV1::Add {
            path: "/repo/new.rs".to_string(),
            content: "fn main() {}\n".to_string(),
        },
        PreparedPatchChangeV1::Update {
            path: "/repo/lib.rs".to_string(),
            move_path: None,
            unified_diff: "@@".to_string(),
            expected_new_content: "x\n".to_string(),
        },
    ]);
    let evidence = evidence_set(vec![
        bool_fact("workspace.review_window_open", true, NOW - 10),
        EvidenceItemV1 {
            fact_id: "workspace.branch".to_string(),
            subject: None,
            value: EvidenceValueV1::String("main".to_string()),
            source_id: "git".to_string(),
            observed_at: NOW - 20,
            receipt_id: None,
            qualifier_id: None,
            qualifier_revision: None,
        },
    ]);
    // Serialize and re-parse every input to prove the decision depends only
    // on the exact document contents, not on live object identity.
    let profile: AdmissibilityProfileV1 =
        serde_json::from_str(&serde_json::to_string(&profile).expect("serialize")).expect("parse");
    let action: ReviewAction =
        serde_json::from_str(&serde_json::to_string(&action).expect("serialize")).expect("parse");
    let evidence: EvidenceSetV1 =
        serde_json::from_str(&serde_json::to_string(&evidence).expect("serialize")).expect("parse");

    let first = evaluate(&profile, &action, Some(&evidence), NOW);
    let second = evaluate(&profile, &action, Some(&evidence), NOW);
    assert_eq!(first, second);
    assert_eq!(first.decision, EvalDecisionV1::Continue);
    assert_eq!(first.satisfied, vec!["R-paths", "R-no-delete", "R-window"]);
}

#[test]
fn reasons_are_bounded_and_reference_requirement_ids() {
    let long_description = RequirementV1 {
        requirement_id: "R-long".to_string(),
        description: "x".repeat(10_000),
        predicate: PredicateV1::PatchNoDelete,
    };
    let mut profile = profile(ReviewStage::PreparedApplyPatch, vec![long_description]);
    let action = patch_action(vec![PreparedPatchChangeV1::Delete {
        path: "/repo/x".to_string(),
        expected_content: String::new(),
    }]);
    let result = evaluate(&profile, &action, None, NOW);
    assert_eq!(result.decision, EvalDecisionV1::Refuse);
    assert!(result.reason.chars().count() <= crate::protocol::MAX_REASON_CHARS);
    assert!(result.reason.contains("R-long"));
    profile.revision = "2".to_string();
    let result = evaluate(&profile, &action, None, NOW);
    assert!(result.reason.contains("rev 2"));
}
