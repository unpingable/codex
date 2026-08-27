use codex_linux_atomic_publication_helper::PublishCompleteFileIfAbsentRequest;
use codex_linux_atomic_publication_helper::PublishCompleteFileIfAbsentResult;
use codex_linux_atomic_publication_helper::publish_complete_file_if_absent;

#[test]
fn unqualified_executable_rejects_before_mutation() {
    let directory = tempfile::tempdir().expect("temporary directory should be created");
    let target = directory.path().join("target");
    let helper = codex_utils_cargo_bin::cargo_bin("codex-linux-atomic-publication-helper")
        .expect("helper binary should be located");
    let result = publish_complete_file_if_absent(
        &helper,
        &PublishCompleteFileIfAbsentRequest {
            operation_id: "unqualified".to_string(),
            target: target.clone(),
            content: b"must not publish".to_vec(),
        },
    );
    assert!(matches!(
        result,
        PublishCompleteFileIfAbsentResult::NoMutationFailure { .. }
    ));
    assert!(!target.exists());
}
