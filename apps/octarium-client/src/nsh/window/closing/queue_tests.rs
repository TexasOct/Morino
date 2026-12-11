use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_window::closing::ClosePrompt;
use octarium_ui_window::dock::tiling::LeafId;

use super::*;
use crate::nsh::window::pane::placement::*;
fn capture() -> CloseCapture {
    CloseCapture {
        leaf: LeafId(0),
        workspace: None,
        request: 9,
        service: None,
        resources: Vec::new(),
        background: Vec::new(),
        whole_leaf: true,
    }
}
#[test]
fn cancel_and_failure_never_resolve_or_replay_pending() {
    let mut q = CloseQueue::default();
    let target = capture();
    let id = q
        .request(target.leaf.0 as u64, target.clone(), Default::default())
        .unwrap();
    q.cancel(id);
    assert!(q.requests.is_empty());
    let id = q
        .request(target.leaf.0 as u64, target.clone(), Default::default())
        .unwrap();
    assert_eq!(q.confirm(id), Some(target.clone()));
    assert_eq!(q.confirm(id), None);
    q.cancel(id);
    assert_eq!(q.requests.len(), 1);
    assert_eq!(
        q.request(target.leaf.0 as u64, target.clone(), Default::default()),
        None
    );
    let mut stale = target.clone();
    stale.request += 1;
    assert!(!q.resolve(id, &stale));
    assert!(!q.fail(id, &stale, "stale".into(), false));
    assert!(q.fail(id, &target, "unknown outcome".into(), true));
    q.cancel(id);
    assert_eq!(q.requests.len(), 1);
    assert_eq!(q.confirm(id), None);
    assert_eq!(
        q.request(target.leaf.0 as u64, target.clone(), Default::default()),
        None
    );
    assert!(q.fail(id, &target, "confirmed failure".into(), false));
    assert!(!q.resolve(id, &target));
    assert_eq!(
        q.requests[0].phase,
        ClosePhase::Failed("confirmed failure".into())
    );
}
#[test]
fn silent_close_only_takes_the_foreground_for_a_decision_or_exception() {
    use octarium_i18n::message::{MessageId, UiText};

    let mut q = CloseQueue::default();
    let first = capture();
    let visible = q
        .request(first.leaf.0 as u64, first, ClosePrompt::default())
        .unwrap();
    let mut target = capture();
    target.leaf = LeafId(1);
    let prompt = ClosePrompt::new(
        UiText::message(MessageId::FileClose),
        UiText::message(MessageId::FileConfirmCloseDetail),
    );
    let silent = q
        .enqueue(target.leaf.0 as u64, target.clone(), prompt.clone(), false)
        .unwrap();
    assert_eq!(q.foreground(&[]).map(|r| r.id), Some(visible));
    assert_eq!(q.confirm(silent), Some(target.clone()));
    assert_eq!(q.foreground(&[]).map(|r| r.id), Some(visible));

    let decision = q.foreground(&[silent]).expect("editor needs a decision");
    assert_eq!(decision.id, silent);
    assert_eq!(decision.prompt, prompt);
    assert_eq!(q.foreground(&[]).map(|r| r.id), Some(visible));

    assert!(q.fail(silent, &target, "lost reply".into(), true));
    assert_eq!(q.foreground(&[]).map(|r| r.id), Some(silent));
    assert!(q.fail(silent, &target, "confirmed failure".into(), false));
    assert_eq!(q.foreground(&[]).map(|r| r.id), Some(silent));
    q.cancel(silent);
    assert_eq!(q.foreground(&[]).map(|r| r.id), Some(visible));
}

#[test]
fn only_exact_pending_capture_can_resolve() {
    let mut q = CloseQueue::default();
    let target = capture();
    let id = q
        .request(target.leaf.0 as u64, target.clone(), Default::default())
        .unwrap();
    assert!(!q.resolve(id, &target));
    q.confirm(id);
    assert!(!q.resolve(id + 1, &target));
    assert!(q.resolve(id, &target));
    assert!(!q.resolve(id, &target));
    assert!(q.requests.is_empty());
}

#[test]
fn file_and_terminal_capture_fences_require_exact_leaf_workspace_and_identity() {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;
    let workspace = WorkspaceKey {
        backend: BackendId::parse("owner").unwrap(),
        workspace: WorkspaceId::parse("a").unwrap(),
    };
    let file = WorkspaceFileId::new("src/main.rs").unwrap();
    for (item, identity, replacement) in [
        (
            octarium_ui_files::plugin::kernel::item(workspace.clone(), file.clone()),
            octarium_ui_files::plugin::kernel::FileResource::new(
                workspace.clone(),
                file.clone(),
                1,
            )
            .id(),
            octarium_ui_files::plugin::kernel::FileResource::new(workspace.clone(), file, 2).id(),
        ),
        (
            octarium_ui_terminal::kernel::TerminalTabs::item(10, None),
            octarium_ui_terminal::kernel::TerminalTabs::resource(1),
            octarium_ui_terminal::kernel::TerminalTabs::resource(2),
        ),
    ] {
        let resource = ResourcePlacementId {
            workspace: workspace.clone(),
            resource: identity.clone(),
        };
        let mut placements = Placements::default();
        placements.place_resource(resource.clone(), LeafId(1));
        let mut target = CloseCapture {
            workspace: Some(workspace.clone()),
            resources: vec![(item.clone(), identity.clone())],
            ..capture()
        };
        // This exact production fence is used at BOTH capture and confirm.
        assert!(
            !placements.owns_capture(&target),
            "old leaf cannot capture new owner's {item:?}"
        );
        target.leaf = LeafId(1);
        assert!(placements.owns_capture(&target));
        target.resources[0].1 = replacement;
        assert!(
            !placements.owns_capture(&target),
            "logical equality grants no exact identity"
        );
        target.resources[0].1 = identity;
        target.workspace.as_mut().unwrap().workspace = WorkspaceId::parse("b").unwrap();
        assert!(!placements.owns_capture(&target));
        target.resources.clear();
        target.background = vec![resource];
        assert!(placements.owns_capture(&target));
        target.leaf = LeafId(0);
        assert!(!placements.owns_capture(&target));
    }
}
