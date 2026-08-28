//! Digest construction tests, including independently computed values.

use codex_external_reviewer::EnvironmentStateV1;
use codex_external_reviewer::GenericToolProposalV1;
use codex_external_reviewer::McpToolAnnotationsV1;
use codex_external_reviewer::PatchApprovalRequirementV1;
use codex_external_reviewer::PatchUpdateModeV1;
use codex_external_reviewer::PreparedApplyPatchV1;
use codex_external_reviewer::PreparedMcpCallV1;
use codex_external_reviewer::PreparedPatchChangeV1;
use codex_external_reviewer::ReviewEnvironmentV1;
use codex_external_reviewer::ToolCallSourceV1;
use codex_external_reviewer::ToolPayloadV1;
use pretty_assertions::assert_eq;

use super::*;

fn generic_action() -> ReviewAction {
    ReviewAction::GenericToolProposal(GenericToolProposalV1 {
        tool_name: "shell".to_string(),
        source: ToolCallSourceV1::Direct,
        payload: ToolPayloadV1::Function {
            arguments: "{}".to_string(),
        },
        permission_profile: json!({"type": "disabled"}),
        environments: vec![ReviewEnvironmentV1 {
            environment_id: "local".to_string(),
            cwd: "file:///repo".to_string(),
            state: EnvironmentStateV1::Ready,
        }],
    })
}

fn patch_action() -> ReviewAction {
    ReviewAction::PreparedApplyPatch(PreparedApplyPatchV1 {
        tool_name: "apply_patch".to_string(),
        environment_id: "local".to_string(),
        cwd: "file:///repo".to_string(),
        permission_profile: json!({"type": "disabled"}),
        approval_requirement: PatchApprovalRequirementV1::NeedsApproval,
        permissions_preapproved: false,
        update_mode: PatchUpdateModeV1::NormalizeToLf,
        changes: vec![
            PreparedPatchChangeV1::Add {
                path: "file:///repo/new.txt".to_string(),
                content: "hello\n".to_string(),
            },
            PreparedPatchChangeV1::Update {
                path: "file:///repo/edit.txt".to_string(),
                move_path: None,
                unified_diff: "@@ -1 +1 @@".to_string(),
                expected_new_content: "changed\n".to_string(),
            },
        ],
    })
}

fn mcp_action() -> ReviewAction {
    ReviewAction::PreparedMcpCall(PreparedMcpCallV1 {
        tool_name: "mcp__docs__search".to_string(),
        approval_mode: codex_config::types::AppToolApproval::Prompt,
        permission_profile: json!({"type": "disabled"}),
        server: "docs".to_string(),
        tool: "search".to_string(),
        server_origin: None,
        environment_id: "local".to_string(),
        connector_id: None,
        connector_name: None,
        connected_account_email: None,
        plugin_id: None,
        annotations: McpToolAnnotationsV1::default(),
        arguments: Some(json!({"query": "rust"})),
        openai_file_params: None,
    })
}

#[test]
fn work_schemas_match_the_stage_vocabulary() {
    assert_eq!(
        work_schema_for(ReviewStage::GenericToolProposal),
        "codex.generic-tool-proposal/v1"
    );
    assert_eq!(
        work_schema_for(ReviewStage::PreparedApplyPatch),
        "codex.prepared-apply-patch/v1"
    );
    assert_eq!(
        work_schema_for(ReviewStage::PreparedMcpCall),
        "codex.prepared-mcp-call/v1"
    );
}

#[test]
fn generic_subject_digest_matches_independent_computation() {
    // Independently computed: sha256 over the canonical summary documented
    // in the canonical module docs.
    assert_eq!(
        subject_digest(&generic_action()).as_str(),
        "sha256:6e839a92265dcf1ff943f242e1619878a0a8941dea1495bb4a46d6dbd33de187"
    );
}

#[test]
fn apply_patch_subject_and_scope_match_independent_computation() {
    let action = patch_action();
    assert_eq!(
        subject_digest(&action).as_str(),
        "sha256:963ef288ebf8c3edefdecb456180d54b26ce3f5b9048be47e32427e9ecbe17ed"
    );
    assert_eq!(
        scope_digest(&action).as_str(),
        "sha256:8b4de11bbe7e8623200b8d2923c1a47fdc14f1f1fc630796b643baa83cab395d"
    );
}

#[test]
fn apply_patch_subject_ignores_content_but_binds_paths_and_kinds() {
    let mut changed = patch_action();
    let ReviewAction::PreparedApplyPatch(patch) = &mut changed else {
        panic!("expected a prepared apply patch");
    };
    let PreparedPatchChangeV1::Add { content, .. } = &mut patch.changes[0] else {
        panic!("expected an add change");
    };
    *content = "different bytes\n".to_string();
    assert_eq!(subject_digest(&changed), subject_digest(&patch_action()));

    let mut kind_changed = patch_action();
    let ReviewAction::PreparedApplyPatch(patch) = &mut kind_changed else {
        panic!("expected a prepared apply patch");
    };
    patch.changes[0] = PreparedPatchChangeV1::Delete {
        path: "file:///repo/new.txt".to_string(),
        expected_content: String::new(),
    };
    assert_ne!(
        subject_digest(&kind_changed),
        subject_digest(&patch_action())
    );
}

#[test]
fn mcp_digests_bind_server_tool_and_environment() {
    let action = mcp_action();
    let subject = subject_digest(&action);
    let mut other = mcp_action();
    let ReviewAction::PreparedMcpCall(call) = &mut other else {
        panic!("expected a prepared mcp call");
    };
    call.tool = "other-tool".to_string();
    assert_ne!(subject_digest(&other), subject);
    // Raw arguments are bound only through the action digest.
    let ReviewAction::PreparedMcpCall(call) = &mut other else {
        panic!("expected a prepared mcp call");
    };
    call.tool = "search".to_string();
    call.arguments = Some(json!({"query": "completely different"}));
    assert_eq!(subject_digest(&other), subject);
}

#[test]
fn action_digest_is_plain_sha256_of_the_canonical_bytes() {
    let canonical = "{\"type\":\"x\"}";
    assert_eq!(
        action_digest(canonical).as_str(),
        codex_external_reviewer::sha256_digest(canonical.as_bytes())
    );
}

#[test]
fn same_semantic_action_has_the_same_digests_in_every_family() {
    for action in [generic_action(), patch_action(), mcp_action()] {
        let rebuilt = match &action {
            ReviewAction::GenericToolProposal(_) => generic_action(),
            ReviewAction::PreparedApplyPatch(_) => patch_action(),
            ReviewAction::PreparedMcpCall(_) => mcp_action(),
        };
        assert_eq!(subject_digest(&action), subject_digest(&rebuilt));
        assert_eq!(scope_digest(&action), scope_digest(&rebuilt));
        let canonical = canonical_json(&serde_json::to_value(&action).unwrap());
        let rebuilt_canonical = canonical_json(&serde_json::to_value(&rebuilt).unwrap());
        assert_eq!(action_digest(&canonical), action_digest(&rebuilt_canonical));
    }
}

#[test]
fn generic_tool_name_substitution_changes_the_subject_digest() {
    let mut other = generic_action();
    let ReviewAction::GenericToolProposal(proposal) = &mut other else {
        panic!("expected a generic tool proposal");
    };
    proposal.tool_name = "write_stdin".to_string();
    assert_ne!(subject_digest(&other), subject_digest(&generic_action()));
}

#[test]
fn mcp_arguments_key_ordering_does_not_change_action_digest() {
    let first = with_arguments(r#"{"limit":10,"query":"rust"}"#);
    let second = with_arguments(r#"{"query":"rust","limit":10}"#);
    let first_canonical = canonical_json(&serde_json::to_value(&first).unwrap());
    let second_canonical = canonical_json(&serde_json::to_value(&second).unwrap());
    assert_eq!(first_canonical, second_canonical);
    assert_eq!(
        action_digest(&first_canonical),
        action_digest(&second_canonical)
    );
    // But an actual argument substitution must change the digest.
    let third = with_arguments(r#"{"limit":11,"query":"rust"}"#);
    let third_canonical = canonical_json(&serde_json::to_value(&third).unwrap());
    assert_ne!(
        action_digest(&first_canonical),
        action_digest(&third_canonical)
    );
}

fn with_arguments(raw: &str) -> ReviewAction {
    let mut action = mcp_action();
    let ReviewAction::PreparedMcpCall(call) = &mut action else {
        panic!("expected a prepared mcp call");
    };
    call.arguments = Some(serde_json::from_str(raw).unwrap());
    action
}

#[test]
fn permission_profile_key_ordering_does_not_change_action_digest() {
    let mut first = generic_action();
    let ReviewAction::GenericToolProposal(proposal) = &mut first else {
        panic!("expected a generic tool proposal");
    };
    proposal.permission_profile =
        serde_json::from_str(r#"{"type":"disabled","extra":{"b":2,"a":1}}"#).unwrap();
    let mut second = generic_action();
    let ReviewAction::GenericToolProposal(proposal) = &mut second else {
        panic!("expected a generic tool proposal");
    };
    proposal.permission_profile =
        serde_json::from_str(r#"{"extra":{"a":1,"b":2},"type":"disabled"}"#).unwrap();
    let first_canonical = canonical_json(&serde_json::to_value(&first).unwrap());
    let second_canonical = canonical_json(&serde_json::to_value(&second).unwrap());
    assert_eq!(first_canonical, second_canonical);
    assert_eq!(
        action_digest(&first_canonical),
        action_digest(&second_canonical)
    );
}
