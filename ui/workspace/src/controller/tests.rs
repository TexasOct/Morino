use std::path::Path;

use octarium_api::{
    BackendId, RequestId, ServiceId, WorkspaceKey,
    snapshots::RegistryVersion,
    workspace::drafts::ClientWindowId,
};
use octarium_domain::workspace::{ProjectId, WorkspaceId};

use super::{
    ProjectScope, Refusal, WorkspaceController,
    layout::{BusinessResult, LayoutEffect, LayoutFence, LayoutIntent, LayoutPlan},
    lifecycle::{RegistryAction, RegistryChange, RegistryEffect, RegistryState},
    order::{Grouping, MoveWithinProject, OrderView},
};

fn workspace(id: &str) -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("backend").unwrap(),
        workspace: WorkspaceId::parse(id).unwrap(),
    }
}

fn window(id: &str) -> ClientWindowId {
    ClientWindowId::parse(id.repeat(48)).unwrap()
}

fn request(sequence: u64) -> RequestId {
    RequestId {
        service: ServiceId {
            backend: workspace("a").backend,
            epoch: 1,
        },
        sequence,
    }
}

fn project(path: &str) -> ProjectScope {
    ProjectScope {
        backend: workspace("a").backend,
        project: ProjectId::from_persisted_path(Path::new(path)).unwrap(),
    }
}

fn registry(revision: u64) -> RegistryVersion {
    RegistryVersion {
        generation: "registry".into(),
        revision,
    }
}

#[test]
fn switch_receipts_are_window_local_and_exact() {
    let mut owner = WorkspaceController::default();
    let w = window("a");
    let other = owner
        .switch(window("b"), workspace("a"), request(1))
        .unwrap()
        .observe;
    let a = owner
        .switch(w.clone(), workspace("a"), request(2))
        .unwrap()
        .observe;
    let b = owner.switch(w.clone(), workspace("b"), request(3)).unwrap();
    assert_eq!(b.previous.as_ref(), Some(&a));
    let c = owner
        .switch(w.clone(), workspace("c"), request(4))
        .unwrap()
        .observe;
    assert!(a.generation < b.observe.generation && b.observe.generation < c.generation);
    assert!(owner.observation_ready(&c, &request(1).service).is_some());
    let replacement = ServiceId {
        epoch: 2,
        ..request(1).service
    };
    assert!(owner.observation_ready(&c, &replacement).is_none());
    assert!(
        owner
            .observation_ready(&b.observe, &request(1).service)
            .is_none()
    );
    assert!(owner.observation_ready(&a, &request(1).service).is_none());
    assert!(
        owner
            .observation_ready(&other, &request(1).service)
            .is_some()
    );
    let mut wrong = c.clone();
    wrong.request.service.epoch += 1;
    assert!(
        owner
            .observation_ready(&wrong, &request(1).service)
            .is_none()
    );
    wrong = c.clone();
    wrong.request.sequence += 1;
    assert!(
        owner
            .observation_ready(&wrong, &request(1).service)
            .is_none()
    );
    assert_eq!(owner.close_window(&w), Some(c.clone()));
    assert!(owner.observation_ready(&c, &request(1).service).is_none());
}

#[test]
fn reorder_revalidates_visible_anchors_and_project_before_commit() {
    let scope = project("/one");
    let other = project("/two");
    let row = |id: &str, project: &ProjectScope| (workspace(id).workspace, project.project.clone());
    let rows = [
        row("a", &scope),
        row("b", &scope),
        row("new", &scope),
        row("c", &other),
    ];
    let mut view = OrderView {
        grouping: Grouping::ByProject,
        project: &scope,
        registry_backend: &scope.backend,
        visible: &rows,
        revision: 7,
    };
    let intent = |anchor| MoveWithinProject {
        project: scope.clone(),
        moved: workspace("b"),
        before: Some(anchor),
        expected_order_revision: 7,
    };
    assert_eq!(
        intent(workspace("c")).validate(&view),
        Err(Refusal::WrongScope)
    );
    let mut foreign = workspace("a");
    foreign.backend = BackendId::parse("another").unwrap();
    assert_eq!(intent(foreign).validate(&view), Err(Refusal::WrongScope));
    let action = intent(workspace("a"));
    assert_eq!(action.validate(&view), Ok(()));
    view.visible = &rows[1..];
    assert_eq!(action.validate(&view), Err(Refusal::Stale));
    view.visible = &rows;
    view.revision += 1;
    assert_eq!(action.validate(&view), Err(Refusal::Stale));
    view.revision -= 1;
    view.grouping = Grouping::ByStatus;
    assert_eq!(intent(workspace("a")).validate(&view), Err(Refusal::Stale));
}

#[test]
fn layout_applies_only_after_exact_business_acceptance_and_never_on_retry() {
    let mut owner = WorkspaceController::default();
    let workspace = workspace("a");
    let current = LayoutFence {
        tabs: owner.tab_fence(&workspace).unwrap(),
        workspace,
        revision: 3,
    };
    let intent = || LayoutIntent {
        expected: current.clone(),
        change: "close editor",
    };
    let close = |change| Ok(LayoutPlan::<(), _>::Business(change));
    let LayoutEffect::RunBusiness {
        operation,
        intent: "close editor",
    } = owner.layout(intent(), &current, close).unwrap()
    else {
        panic!()
    };
    assert_eq!(owner.layout(intent(), &current, close), Err(Refusal::Busy));
    assert!(!owner.layout_apply_finished(&operation));
    assert_eq!(
        owner.business_result::<()>(&operation, &current, BusinessResult::Unknown, || panic!()),
        Ok(None)
    );
    assert_eq!(owner.layout(intent(), &current, close), Err(Refusal::Busy));
    assert_eq!(
        owner.business_result::<()>(&operation, &current, BusinessResult::Refused, || panic!()),
        Ok(None)
    );
    let LayoutEffect::RunBusiness {
        operation: next, ..
    } = owner.layout(intent(), &current, close).unwrap()
    else {
        panic!()
    };
    assert_eq!(
        owner.business_result(&operation, &current, BusinessResult::Accepted, || Ok(
            "late"
        )),
        Err(Refusal::Stale)
    );
    let patch = owner
        .business_result(&next, &current, BusinessResult::Accepted, || {
            Ok("adjust selection")
        })
        .unwrap()
        .unwrap();
    assert_eq!(patch.patch, "adjust selection");
    assert_eq!(
        owner.validate_layout_commit(&patch.operation, &current),
        Ok(())
    );
    assert!(owner.layout_apply_finished(&patch.operation));
    assert_eq!(
        owner.business_result(&next, &current, BusinessResult::Accepted, || Ok("retry")),
        Err(Refusal::Stale)
    );
    let mut newer = current.clone();
    newer.revision += 1;
    assert_eq!(owner.layout(intent(), &newer, close), Err(Refusal::Stale));
    assert!(matches!(
        owner.layout(
            LayoutIntent {
                expected: newer.clone(),
                change: "resize"
            },
            &newer,
            |change| Ok(LayoutPlan::<_, ()>::Local(change))
        ),
        Ok(LayoutEffect::Apply(_))
    ));
}

#[test]
fn archive_preserves_edits_then_invalidates_all_local_tabs_and_restore_does_not_reopen() {
    let mut owner = WorkspaceController::default();
    let key = workspace("a");
    let service = request(1).service;
    let version = registry(4);
    let a = owner
        .switch(window("a"), key.clone(), request(1))
        .unwrap()
        .observe;
    let b = owner
        .switch(window("b"), key.clone(), request(2))
        .unwrap()
        .observe;
    let c = owner
        .switch(window("c"), workspace("b"), request(3))
        .unwrap()
        .observe;
    let old = LayoutFence {
        workspace: key.clone(),
        tabs: owner.tab_fence(&key).unwrap(),
        revision: 1,
    };
    let LayoutEffect::Apply(pending) = owner
        .layout(
            LayoutIntent {
                expected: old.clone(),
                change: "tab",
            },
            &old,
            |change| Ok(LayoutPlan::<_, ()>::Local(change)),
        )
        .unwrap()
    else {
        panic!()
    };
    let mut archive = RegistryChange {
        workspace: key.clone(),
        request: request(4),
        expected: version.clone(),
        action: RegistryAction::Archive,
    };
    assert_eq!(
        owner.change_registry(archive.clone(), &service, &registry(3)),
        Err(Refusal::Stale)
    );
    assert_eq!(
        owner.change_registry(archive.clone(), &service, &version),
        Ok(RegistryEffect::PreserveEdits(archive.clone()))
    );
    assert_eq!(
        owner.edits_preserved(&archive, &service, &version, false),
        Ok(None)
    );
    assert!(owner.observation_ready(&a, &request(1).service).is_some());
    archive.request.sequence += 1;
    owner
        .change_registry(archive.clone(), &service, &version)
        .unwrap();
    assert_eq!(
        owner.edits_preserved(&archive, &service, &version, true),
        Ok(Some(RegistryEffect::Submit(archive.clone())))
    );
    assert_eq!(
        owner.edits_preserved(&archive, &service, &version, true),
        Err(Refusal::Stale)
    );
    assert!(owner.observation_ready(&b, &request(1).service).is_some());
    let invalidated = owner
        .reconcile_registry(&key, &service, &service, 5, RegistryState::Archiving)
        .unwrap()
        .unwrap();
    assert_eq!(invalidated.retired, old.tabs);
    assert!(invalidated.deselected.contains(&a) && invalidated.deselected.contains(&b));
    assert_eq!(owner.tab_fence(&key), Err(Refusal::Inactive));
    assert!(owner.observation_ready(&c, &request(1).service).is_some());
    assert_eq!(
        owner.validate_layout_commit(&pending.operation, &old),
        Err(Refusal::Stale)
    );
    assert!(!owner.layout_apply_finished(&pending.operation));
    assert_eq!(
        owner.reconcile_registry(&key, &service, &service, 5, RegistryState::Archiving),
        Ok(None)
    );
    assert_eq!(
        owner.reconcile_registry(&key, &service, &service, 6, RegistryState::Archived),
        Ok(None)
    );
    let restore = RegistryChange {
        workspace: key.clone(),
        request: request(6),
        expected: registry(6),
        action: RegistryAction::Restore,
    };
    assert_eq!(
        owner.change_registry(restore.clone(), &service, &registry(6)),
        Ok(RegistryEffect::Submit(restore))
    );
    assert_eq!(
        owner.reconcile_registry(&key, &service, &service, 7, RegistryState::Active),
        Ok(None)
    );
    assert_eq!(owner.tab_fence(&key), Ok(invalidated.replacement));
    assert!(owner.observation_ready(&a, &request(1).service).is_none());
    assert_eq!(
        owner.layout::<(), (), ()>(
            LayoutIntent {
                expected: old.clone(),
                change: ()
            },
            &old,
            |()| panic!()
        ),
        Err(Refusal::Stale)
    );
    assert_eq!(owner.close_local("preview").0, "preview");
}
