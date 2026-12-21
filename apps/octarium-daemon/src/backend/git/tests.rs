use super::*;

#[test]
fn summaries_operation_returns_branch_and_worktree_for_registered_repo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let init = std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init", "-b", "feature/summary"])
        .status()
        .unwrap();
    assert!(init.success());

    let (_dir, state, workspace) = crate::backend::state::tests::fixture_with_dependencies(
        dir,
        root.clone(),
        crate::agents::fixture_dependencies(),
    );
    let request = octarium_protocol::OperationRequest {
        id: octarium_protocol::RequestId::new(
            state.info().backend_id.clone(),
            state.info().epoch,
            1,
        ),
        name: octarium_protocol::OperationName::new(OPERATION_GIT_SUMMARIES).unwrap(),
        arguments: serde_json::to_value(WireGitSummariesRequest {
            schema: WIRE_SCHEMA_VERSION,
            workspaces: vec![WireWorkspaceKey::from(&workspace)],
        })
        .unwrap(),
    };
    let octarium_protocol::Outcome::Completed { body } = answer(&state, 1, &request) else {
        panic!("expected completed summaries reply");
    };
    let reply: WireGitSummariesReply = serde_json::from_value(body).unwrap();
    assert_eq!(reply.summaries.len(), 1);
    assert_eq!(
        reply.summaries[0].branch.as_deref(),
        Some("feature/summary")
    );
    assert!(!reply.summaries[0].linked_worktree);
    assert_eq!(
        reply.summaries[0].root.to_path_buf(),
        root.canonicalize().unwrap()
    );
    state.shutdown().unwrap();
}
