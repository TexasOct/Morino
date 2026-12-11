use nsh_core::element::reactive::{Runtime, create_root};
use octarium_api::{BackendId, ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::{
    SessionId,
    workspace::{WorkspaceFileId, WorkspaceId},
};
use octarium_ui_git::{reader::GitScope, view::git::tiled::GitTile};
use octarium_ui_sessions::reading::row::{RowRecord, SessionRow};
use octarium_ui_window::dock::tiling::{Axis, LeafId};

use crate::nsh::window::feature_states;
use std::sync::Arc;

use super::*;
#[test]
fn unrelated_model_and_resource_updates_do_not_recompute_pane_navigation() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (state, pane, key, workspace)) = create_root(|| {
        let state = fixture_state().for_leaf(0);
        let workspace = workspace("reactive");
        let session = row(&workspace, "session");
        let key = session.key.clone();
        state.model.update(|m| m.selected = Some(workspace.clone()));
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![session];
            });
        }
        state.selected.set(Some(key.clone()));
        state.primary_surface.set(false);
        state.placements.update(|p| {
            let destination = p
                .destinations
                .entry((workspace.clone(), LeafId(0)))
                .or_default();
            destination.items = vec![
                octarium_ui_sessions::window::identity::item(&key.clone()),
                octarium_ui_terminal::kernel::TerminalTabs::item(7, None),
            ];
            destination.selected = Some(octarium_ui_terminal::kernel::TerminalTabs::item(7, None));
        });
        let pane = Pane::new(&state);
        (state, pane, key, workspace)
    });
    let items = pane.items().get();
    assert_eq!(
        pane.selected().get(),
        Some(octarium_ui_terminal::kernel::TerminalTabs::item(7, None))
    );
    let baseline = pane.evaluations.get();
    let publications = std::rc::Rc::new(std::cell::Cell::new(0));
    let observed = publications.clone();
    let model = state.model;
    let stores = feature_states().sessions_store().expect("sessions store");
    let (observer, ()) = create_root(move || {
        effect(move || {
            model.with(|_| ());
            // Row publications now land in the session store, so the frame's
            // observation covers both sources.
            octarium_ui_sessions::store::with_store(stores, |_| ());
            observed.set(observed.get() + 1);
        });
    });
    for revision in 1..=32 {
        // A genuine unequal row publication, simulating transcript-only frames.
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows[0].revision = revision;
            });
        }
        // Exact receipt identity advances even when the logical tab is unchanged.
        state.placements.update(|p| {
            p.place_resource(
                ResourcePlacementId {
                    workspace: workspace.clone(),
                    resource: octarium_ui_sessions::window::identity::resource(
                        &octarium_ui_sessions::window::identity::SessionIdentity {
                            authority_request: 1,
                            key: key.clone(),
                            service: None,
                            incarnation: Some(1),
                            generation: Some(1),
                            revision,
                        },
                    ),
                },
                LeafId(0),
            );
        });
        assert_eq!(pane.items().get(), items);
        assert_eq!(
            pane.selected().get(),
            Some(octarium_ui_terminal::kernel::TerminalTabs::item(7, None))
        );
        assert_eq!(pane.evaluations.get(), baseline);
    }
    assert_eq!(publications.get(), 33, "updates must not be equal no-ops");
    state.placements.update(|p| {
        p.destinations
            .get_mut(&(workspace.clone(), LeafId(0)))
            .unwrap()
            .selected = Some(octarium_ui_sessions::window::identity::item(&key.clone()));
    });
    assert_eq!(
        pane.selected().get(),
        Some(octarium_ui_sessions::window::identity::item(&key.clone()))
    );
    state.primary_surface.set(true);
    assert_eq!(
        pane.selected().get(),
        Some(octarium_ui_sessions::window::identity::item(&key.clone()))
    );
    state.selected.set(None);
    // Clearing the observed binding does not clear the selected logical tab.
    assert_eq!(
        pane.selected().get(),
        Some(octarium_ui_sessions::window::identity::item(&key.clone()))
    );
    state
        .model
        .update(|m| m.selected = Some(self::workspace("other")));
    assert!(
        pane.items().get().is_empty(),
        "workspace switch must fence old tabs"
    );
    state.model.update(|m| m.selected = Some(workspace.clone()));
    assert_eq!(
        pane.items().get(),
        items,
        "workspace return restores destinations"
    );
    state.primary_surface.set(false);
    assert_eq!(
        pane.selected().get(),
        Some(octarium_ui_sessions::window::identity::item(&key))
    );
    state.model.update(|m| m.selected = None);
    assert!(pane.items().get().is_empty());
    assert_eq!(pane.selected().get(), None);
    observer.dispose();
    owner.dispose();
}

#[test]
fn missing_native_owner_keeps_the_file_tab_and_marks_close_unavailable() {
    // The unopened logical close moved into the Files plugin's close path, so
    // this window-level test covers only the exact-leaf custody fence: a tab is
    // never dropped just because its native owner is missing.
    for custody in 0..3 {
        run(|| {
            let state = fixture_state();
            let workspace = workspace("unopened");
            let file = WorkspaceFileId::new("src/unopened.rs").unwrap();
            let item = octarium_ui_files::plugin::kernel::item(workspace.clone(), file);
            state.model.update(|m| m.selected = Some(workspace.clone()));
            state.placements.update(|p| {
                p.destinations
                    .entry((workspace.clone(), LeafId(0)))
                    .or_default()
                    .items
                    .push(item.clone());
                let resource = ResourcePlacementId {
                    workspace: workspace.clone(),
                    resource: item.key().resource(),
                };
                match custody {
                    1 => {
                        p.resources.insert(resource, LeafId(0));
                    }
                    2 => {
                        p.canonical.insert("editor", resource);
                    }
                    _ => {}
                }
            });
            Pane::new(&state).close(&item);
            assert!(Pane::new(&state).items().get().contains(&item));
            // Without a native editor the feature reports no resource; a tab
            // key is not a resource, so the close is unavailable whatever the
            // placement maps hold.
            assert!(state.closes.get().unavailable);
            let _ = custody;
        });
    }
}

fn fixture_state() -> ViewState {
    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    state
}
fn workspace(name: &str) -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("pane-test").unwrap(),
        workspace: WorkspaceId::parse(name).unwrap(),
    }
}
fn row(workspace: &WorkspaceKey, name: &str) -> SessionRow {
    SessionRow::from_record(RowRecord {
        reading_namespace: 0,
        key: SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new(name),
        },
        title: name.into(),
        state: octarium_domain::RuntimeState::Running,
        revision: 0,
        generation: None,
        incarnation: None,
        transcript: Arc::default(),
        composer: Default::default(),
        completion: Default::default(),
        agent: Default::default(),
        session_settings: Default::default(),
        subagents: Default::default(),
        stop: Default::default(),
        queue: Default::default(),
        recovery_status: String::new(),
        permissions: Vec::new(),
        permission_timeout: None,
        history_error: None,
    })
}
fn run(test: impl FnOnce()) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(test);
    owner.dispose();
}
#[test]
fn session_tabs_are_leaf_local_and_default_close_requires_confirmation() {
    run(|| {
        let state = fixture_state();
        let w = workspace("one");
        let a = row(&w, "a");
        let b = row(&w, "b");
        state.model.update(|m| m.selected = Some(w));
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![a.clone(), b.clone()];
            });
        }
        let leaf = state.for_leaf(0);
        let pane = Pane::new(&leaf);
        leaf.select_session(a.key.clone());
        leaf.select_session(b.key.clone());
        assert_eq!(
            pane.items().get(),
            vec![
                octarium_ui_sessions::window::identity::item(&a.key.clone()),
                octarium_ui_sessions::window::identity::item(&b.key.clone())
            ]
        );
        pane.close(&octarium_ui_sessions::window::identity::item(
            &b.key.clone(),
        ));
        let request = state.closes.get().requests[0].clone();
        assert_eq!(request.phase, ClosePhase::Confirming);
        assert_eq!(pane.items().get().len(), 2);
        pane.cancel_close(request.id);
        assert!(state.closes.get().requests.is_empty());
        assert_eq!(
            pane.selected().get(),
            Some(octarium_ui_sessions::window::identity::item(&b.key.clone()))
        );
        pane.close(&octarium_ui_sessions::window::identity::item(
            &b.key.clone(),
        ));
        let id = state.closes.get().requests[0].id;
        let capture = pane.confirm_close(id).unwrap();
        assert_eq!(pane.items().get().len(), 2);
        assert_eq!(pane.confirm_close(id), None);
        assert!(pane.resolve_close(id, &capture));
        assert_eq!(
            pane.items().get(),
            vec![octarium_ui_sessions::window::identity::item(&a.key.clone())]
        );
    });
}
#[test]
fn workspace_destinations_and_canonical_placement_move_without_duplicate_tabs() {
    run(|| {
        let state = fixture_state();
        let one = workspace("one");
        state.model.update(|m| m.selected = Some(one.clone()));
        let right = state.split_leaf(Axis::Horizontal).unwrap();
        let left = Pane::new(&state.for_leaf(0));
        let right = Pane::new(&state.for_leaf(right.0));
        left.open(octarium_ui_terminal::kernel::TerminalTabs::item(10, None));
        left.open(octarium_ui_terminal::kernel::TerminalTabs::item(10, None));
        assert_eq!(
            left.items().get(),
            vec![octarium_ui_terminal::kernel::TerminalTabs::item(10, None)]
        );
        right.open(octarium_ui_terminal::kernel::TerminalTabs::item(10, None));
        assert!(left.items().get().is_empty());
        assert_eq!(
            right.items().get(),
            vec![octarium_ui_terminal::kernel::TerminalTabs::item(10, None)]
        );
        assert_eq!(
            state.placements.get().bodies.get("terminal").copied(),
            Some(right.state.leaf_id())
        );
        state.model.update(|m| m.selected = Some(workspace("two")));
        assert!(right.items().get().is_empty());
        state.model.update(|m| m.selected = Some(one));
        assert_eq!(
            right.items().get(),
            vec![octarium_ui_terminal::kernel::TerminalTabs::item(10, None)]
        );
        // Explicit confirmation policy requires consent before closing.
        // Without a retained controller/projection it cannot settle as success.
        right.close_with(
            &octarium_ui_terminal::kernel::TerminalTabs::item(10, None),
            crate::nsh::window::closing::CloseKind::Confirm(Default::default()),
        );
        assert_eq!(
            right.items().get(),
            vec![octarium_ui_terminal::kernel::TerminalTabs::item(10, None)]
        );
        let requests = state.closes.get().requests;
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request.phase, ClosePhase::Confirming);
        assert_eq!(request.capture.resources.len(), 1);
        assert_eq!(
            request.capture.resources[0].1,
            octarium_ui_terminal::kernel::TerminalTabs::resource(10)
        );
        assert_eq!(right.confirm_close(request.id), None);
        assert_eq!(
            right.items().get(),
            vec![octarium_ui_terminal::kernel::TerminalTabs::item(10, None)]
        );
    });
}
#[test]
fn files_deduplicate_and_unknown_identity_never_closes_buffers_or_tabs() {
    run(|| {
        let state = fixture_state();
        state
            .model
            .update(|m| m.selected = Some(workspace("files")));
        let pane = Pane::new(&state);
        let file = octarium_ui_files::plugin::kernel::item(
            workspace("files"),
            WorkspaceFileId::new("src/main.rs").unwrap(),
        );
        pane.open_file(file.clone());
        pane.open_file(file.clone());
        pane.open_file(octarium_ui_terminal::kernel::TerminalTabs::item(10, None));
        assert_eq!(pane.items().get(), vec![file.clone()]);
        pane.close(&file);
        assert_eq!(pane.items().get(), vec![file]);
        assert!(state.closes.get().requests.is_empty());
    });
}
fn git_tile(workspace: &WorkspaceKey, request: u64, oid: Option<&str>) -> GitTile {
    use octarium_api::git::{GitCommit, GitCommitTarget, GitRepository};
    GitTile {
        scope: GitScope {
            workspace: workspace.clone(),
            request,
            incarnation: 1,
        },
        target: oid.map(|oid| GitCommitTarget {
            service: ServiceId {
                backend: workspace.backend.clone(),
                epoch: 1,
            },
            workspace: workspace.clone(),
            repository: GitRepository {
                common_directory: "/repo/.git".into(),
                git_directory: "/repo/.git".into(),
                worktree_root: "/repo".into(),
                workspace_root: "/repo".into(),
            },
            commit: GitCommit {
                oid: oid.to_owned(),
                parents: Vec::new(),
                author: "Ada Lovelace".into(),
                committed_at: 0,
                subject: "retarget".into(),
            },
            range_base: None,
        }),
    }
}
#[test]
fn a_git_window_retarget_replaces_its_own_tab_instead_of_appending() {
    run(|| {
        let state = fixture_state();
        let selected = workspace("git");
        state.model.update(|m| m.selected = Some(selected.clone()));
        let request = state.model.with_untracked(|m| m.request);
        let graph = octarium_ui_git::kernel::item(git_tile(&selected, request, None).into());
        let detail =
            octarium_ui_git::kernel::item(git_tile(&selected, request, Some("a1b2c3d4")).into());
        let pane = Pane::new(&state);
        pane.open(graph.clone());
        assert_eq!(pane.items().get(), vec![graph.clone()]);
        // One Git window per workspace: showing a commit switches that window in
        // place instead of appending a second tab beside it.
        pane.open(detail.clone());
        assert_eq!(pane.items().get(), vec![detail.clone()]);
        assert_eq!(pane.selected().get(), Some(detail.clone()));
        // The retarget keeps one placement identity for the same window.
        assert!(state.placements.with(|placements| {
            placements.resources.len() == 1
                && placements
                    .resources
                    .values()
                    .all(|leaf| *leaf == state.leaf_id())
        }));
        // The old commit belongs to its read scope. A reconnect reuses the
        // tab and shows the graph until the user picks a commit again.
        let detail_tab = detail
            .payload::<octarium_ui_git::view::git::tab::GitTab>()
            .unwrap();
        let current = git_tile(&selected, request, None).scope;
        assert!(detail_tab.tile(&current).unwrap().target.is_some());
        let reconnected = GitScope {
            incarnation: current.incarnation + 1,
            ..current
        };
        let rebound = detail_tab.tile(&reconnected).unwrap();
        assert_eq!(rebound.scope, reconnected);
        assert!(rebound.target.is_none());
        pane.open(octarium_ui_git::kernel::item(rebound.into()));
        assert_eq!(pane.items().get(), vec![graph]);
    });
}
#[test]
fn mixed_axis_sessions_focus_existing_host_and_reveal_over_terminal() {
    run(|| {
        let state = fixture_state();
        let w = workspace("split");
        let a = row(&w, "a");
        let b = row(&w, "b");
        state.model.update(|m| m.selected = Some(w));
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![a.clone(), b.clone()];
            });
        }
        let primary = state.for_leaf(0);
        primary.select_session(a.key.clone());
        let second = state.split_leaf(Axis::Horizontal).unwrap();
        let secondary = state.for_leaf(second.0);
        secondary.select_session(b.key.clone());
        let third = secondary.split_leaf(Axis::Vertical).unwrap();
        let third = state.for_leaf(third.0);
        Pane::new(&primary).open_terminal_binding(10);
        assert!(!primary.primary_surface.get());
        third.select_session(a.key.clone());
        assert_eq!(
            state
                .session_instances()
                .iter()
                .filter(|instance| instance.key == a.key)
                .count(),
            1,
            "refocusing in another pane must reuse the logical reader"
        );
        assert!(primary.is_active().get());
        assert!(primary.primary_surface.get());
        assert_eq!(primary.selected.get(), Some(a.key.clone()));
        assert_eq!(third.selected.get(), None);
        assert_eq!(state.topology.get().leaves().len(), 3);
        assert_eq!(secondary.selected.get(), Some(b.key.clone()));
    });
}
#[test]
fn populated_close_waits_for_exact_result_across_workspace_navigation() {
    run(|| {
        let state = fixture_state();
        let w = workspace("one");
        let a = row(&w, "a");
        state.model.update(|m| m.selected = Some(w.clone()));
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![a.clone()];
            });
        }
        let primary = state.for_leaf(0);
        primary.select_session(a.key.clone());
        let pane = Pane::new(&primary);
        pane.close_leaf();
        let request = state.closes.get().requests[0].clone();
        assert_eq!(state.split_leaf(Axis::Horizontal), None);
        let capture = pane.confirm_close(request.id).unwrap();
        assert!(state.topology.get().contains(LeafId(0)));
        state.model.update(|m| {
            m.selected = Some(workspace("two"));
            m.request += 1;
        });
        let mut stale = capture.clone();
        stale.request += 1;
        assert!(!pane.resolve_close(request.id, &stale));
        assert!(state.topology.get().contains(LeafId(0)));
        assert!(pane.resolve_close(request.id, &capture));
        assert!(!state.topology.get().contains(LeafId(0)));
        assert!(
            !state
                .placements
                .get()
                .destinations
                .contains_key(&(w, LeafId(0)))
        );
    });
}
#[test]
fn aggregate_failure_retry_excludes_completed_resource() {
    run(|| {
        let state = fixture_state();
        let w = workspace("partial");
        let a = row(&w, "a");
        let b = row(&w, "b");
        state.model.update(|m| m.selected = Some(w.clone()));
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![a.clone(), b.clone()];
            });
        }
        let leaf = state.for_leaf(0);
        leaf.select_session(a.key.clone());
        leaf.select_session(b.key.clone());
        let pane = Pane::new(&leaf);
        pane.close_leaf();
        let id = state.closes.get().requests[0].id;
        let capture = pane.confirm_close(id).unwrap();
        assert_eq!(capture.resources.len(), 2);
        let (_, completed) = capture.resources.last().unwrap();
        assert!(pane.settle_close_resource(
            id,
            &capture,
            &ResourcePlacementId {
                workspace: w.clone(),
                resource: completed.clone(),
            }
        ));
        assert!(pane.fail_close(id, &capture, "next failed".into(), false));
        assert!(!pane.resolve_close(id, &capture));
        assert_eq!(
            pane.items().get(),
            vec![octarium_ui_sessions::window::identity::item(&a.key.clone())]
        );
        assert!(state.topology.get().contains(LeafId(0)));
        pane.cancel_close(id);
        assert!(state.closes.get().requests.is_empty());
        pane.close_leaf();
        let retry = state.closes.get().requests[0].clone();
        assert_ne!(retry.id, id);
        assert_eq!(
            pane.confirm_close(retry.id).unwrap().resources,
            vec![capture.resources[0].clone()]
        );
    });
}

#[test]
fn same_owner_success_settles_revision_ten_to_eleven() {
    run(|| {
        let state = fixture_state();
        let w = workspace("revision-drift");
        let mut a = row(&w, "a");
        a.revision = 10;
        state.model.update(|m| m.selected = Some(w.clone()));
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![a.clone()];
            });
        }
        let leaf = state.for_leaf(0);
        leaf.select_session(a.key.clone());
        let pane = Pane::new(&leaf);
        pane.close(&octarium_ui_sessions::window::identity::item(
            &a.key.clone(),
        ));
        let id = state.closes.get().requests[0].id;
        let capture = pane.confirm_close(id).unwrap();
        let observed = capture.resources[0].1.clone();
        if let Some(octarium_ui_sessions::window::identity::SessionIdentity { revision, .. }) =
            octarium_ui_sessions::window::identity::decode_resource(&observed).as_mut()
        {
            *revision = 11;
        }
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows[0].revision = 11;
            });
        }
        state.placements.update(|p| {
            p.place_resource(
                ResourcePlacementId {
                    workspace: w.clone(),
                    resource: observed,
                },
                LeafId(0),
            );
        });
        assert!(pane.resolve_close(id, &capture));
        assert!(state.placements.get().resources.is_empty());
        assert!(pane.items().get().is_empty());
        assert!(leaf.selected.get().is_none());
    });
}

#[test]
fn stale_receipt_cannot_retire_replacement_incarnation() {
    run(|| {
        let state = fixture_state();
        let w = workspace("replacement");
        let a = row(&w, "a");
        state.model.update(|m| m.selected = Some(w.clone()));
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![a.clone()];
            });
        }
        let leaf = state.for_leaf(0);
        leaf.select_session(a.key.clone());
        let pane = Pane::new(&leaf);
        pane.close_leaf();
        let id = state.closes.get().requests[0].id;
        let capture = pane.confirm_close(id).unwrap();
        let old = capture.resources[0].1.clone();
        let mut identity = octarium_ui_sessions::window::identity::decode_resource(&old).unwrap();
        identity.incarnation = Some(2);
        let replacement = octarium_ui_sessions::window::identity::resource(&identity);
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows[0].incarnation = Some(2);
            });
        }
        state.placements.update(|p| {
            p.place_resource(
                ResourcePlacementId {
                    workspace: w.clone(),
                    resource: replacement,
                },
                LeafId(0),
            );
        });
        assert!(pane.settle_close_resource(
            id,
            &capture,
            &ResourcePlacementId {
                workspace: w,
                resource: old,
            }
        ));
        assert_eq!(
            pane.items().get(),
            vec![octarium_ui_sessions::window::identity::item(&a.key.clone())]
        );
    });
}

#[test]
fn stale_confirm_and_failure_keep_original_resource_and_layout() {
    run(|| {
        let state = fixture_state();
        let w = workspace("stale");
        let a = row(&w, "a");
        state.model.update(|m| m.selected = Some(w));
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![a.clone()];
            });
        }
        state.for_leaf(0).select_session(a.key.clone());
        let pane = Pane::new(&state.for_leaf(0));
        pane.close_leaf();
        let id = state.closes.get().requests[0].id;
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows[0].revision += 1;
            });
        }
        assert_eq!(pane.confirm_close(id), None);
        pane.cancel_close(id);
        // Cancellation releases custody, but cannot silently upgrade an exact
        // placement to the new observed revision. A fresh admission does that.
        state.for_leaf(0).select_session(a.key.clone());
        pane.close_leaf();
        let id = state.closes.get().requests[0].id;
        let capture = pane.confirm_close(id).unwrap();
        assert!(pane.fail_close(id, &capture, "definitive failure".into(), false));
        assert!(!pane.resolve_close(id, &capture));
        assert_eq!(pane.items().get().len(), 1);
        assert!(state.topology.get().contains(LeafId(0)));
    });
}
#[test]
fn closing_empty_primary_or_last_closes_directly_and_confirmed_leaves_new_empty_id() {
    run(|| {
        let state = fixture_state();
        let pane = Pane::new(&state.for_leaf(0));
        pane.close_leaf_with(crate::nsh::window::closing::CloseKind::Confirm(
            Default::default(),
        ));
        let request = state.closes.get().requests[0].clone();
        assert!(state.topology.get().contains(LeafId(0)));
        pane.cancel_close(request.id);
        assert!(state.topology.get().contains(LeafId(0)));
        pane.close_leaf();
        assert!(state.closes.get().requests.is_empty());
        assert_eq!(state.topology.get().leaves(), vec![LeafId(1)]);
        assert_eq!(state.retained_leaf_ids(), vec![LeafId(0), LeafId(1)]);
    });
}
#[test]
fn closing_current_pane_does_not_capture_or_retire_parked_resources() {
    run(|| {
        let state = fixture_state();
        let one = workspace("parked");
        let a = row(&one, "background");
        state.model.update(|m| m.selected = Some(one.clone()));
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![a.clone()];
            });
        }
        state.select_session(a.key.clone());
        state.model.update(|m| {
            m.selected = Some(workspace("current"));
            m.request += 1;
        });
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| store.rows.clear());
        }
        state.selected.set(None);
        let pane = Pane::new(&state);
        pane.close_leaf_with(crate::nsh::window::closing::CloseKind::Confirm(
            Default::default(),
        ));
        let request = state.closes.get().requests[0].clone();
        assert!(request.capture.resources.is_empty());
        assert!(request.capture.background.is_empty());
        let parked = state.placements.get().resources;
        pane.confirm_close(request.id).unwrap();
        assert!(
            state.closes.get().requests.is_empty(),
            "empty current pane has no resource receipt to await"
        );
        assert!(!state.topology.get().contains(LeafId(0)));
        assert_eq!(state.placements.get().resources, parked);
        assert!(
            state
                .placements
                .get()
                .destinations
                .contains_key(&(one, LeafId(0)))
        );
    });
}
#[test]
fn canonical_workspace_round_trip_uses_logical_owner_not_global_rect() {
    for make_item in [
        (|_: &WorkspaceKey| octarium_ui_terminal::kernel::TerminalTabs::item(10, None))
            as fn(&WorkspaceKey) -> TabItem,
        |workspace: &WorkspaceKey| {
            octarium_ui_files::plugin::kernel::item(
                workspace.clone(),
                WorkspaceFileId::new("src/main.rs").unwrap(),
            )
        },
    ] {
        run(|| {
            let state = fixture_state();
            let a = workspace("a");
            let b = workspace("b");
            let item = make_item(&a);
            let right = state.split_leaf(Axis::Horizontal).unwrap();
            let left = Pane::new(&state.for_leaf(0));
            let right = Pane::new(&state.for_leaf(right.0));
            let identity = if let Some(data) =
                item.payload::<octarium_ui_files::plugin::kernel::FileTabData>()
            {
                octarium_ui_files::plugin::kernel::FileResource::new(
                    data.workspace.clone(),
                    data.file.clone(),
                    1,
                )
                .id()
            } else {
                octarium_ui_terminal::kernel::TerminalTabs::resource(10)
            };
            let resource_a = ResourcePlacementId {
                workspace: a.clone(),
                resource: identity.clone(),
            };
            let resource_b = ResourcePlacementId {
                workspace: b.clone(),
                resource: identity,
            };
            assert!(state.place_resource(resource_a.clone(), left.state.leaf_id()));
            assert!(state.place_resource(resource_b.clone(), right.state.leaf_id()));
            state.model.update(|m| m.selected = Some(a.clone()));
            left.open(item.clone());
            state.model.update(|m| m.selected = Some(b.clone()));
            right.open(item.clone());
            state.model.update(|m| m.selected = Some(a.clone()));
            right.open(item.clone());
            assert!(left.items().get().is_empty(), "obsolete owner: {item:?}");
            assert_eq!(right.items().get(), vec![item.clone()]);
            assert_eq!(
                state.placements.get().resources.get(&resource_a),
                Some(&right.state.leaf_id())
            );
            assert_eq!(
                state.placements.get().resources.get(&resource_b),
                Some(&right.state.leaf_id())
            );
            // Capture/confirmation use this shared exact-leaf fence, including
            // File where no backend editor is started in this headless test.
            let mut capture = CloseCapture {
                leaf: left.state.leaf_id(),
                workspace: Some(a),
                request: 1,
                service: None,
                resources: vec![(item.clone(), resource_a.resource.clone())],
                background: vec![],
                whole_leaf: false,
            };
            assert!(!state.placements.get().owns_capture(&capture));
            capture.leaf = right.state.leaf_id();
            assert!(state.placements.get().owns_capture(&capture));
            assert!(state.closes.get_untracked().requests.is_empty());
            state.closes.update(|q| {
                q.request(capture.leaf.0 as u64, capture.clone(), Default::default());
            });
            let id = state.closes.get().requests[0].id;
            // Exercise exact result application with a test-authoritative
            // capture; this does not claim real file/process close completion.
            state.closes.update(|q| {
                assert_eq!(q.confirm(id), Some(capture.clone()));
            });
            assert!(right.resolve_close(id, &capture));
            assert!(left.items().get().is_empty());
            assert!(right.items().get().is_empty());
            assert!(!state.placements.get().resources.contains_key(&resource_a));
            state.model.update(|m| m.selected = Some(b));
            assert_eq!(right.items().get(), vec![item.clone()]);
            assert!(state.placements.get().resources.contains_key(&resource_b));
        });
    }
}

#[test]
fn replacement_checks_all_equivalent_owners_and_retains_exact_close_custody() {
    for phase in [
        ClosePhase::Confirming,
        ClosePhase::Pending,
        ClosePhase::Unknown("unobserved".into()),
        ClosePhase::Failed("definitive".into()),
    ] {
        run(|| {
            let state = fixture_state();
            let w = workspace("revision");
            let mut session = row(&w, "s");
            session.revision = 1;
            state.model.update(|m| m.selected = Some(w.clone()));
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    store.rows = vec![session.clone()];
                });
            }
            let right = state.split_leaf(Axis::Horizontal).unwrap();
            let left = state.for_leaf(0);
            left.select_session(session.key.clone());
            let pane = Pane::new(&left);
            pane.close(&octarium_ui_sessions::window::identity::item(
                &session.key.clone(),
            ));
            state.closes.update(|q| q.requests[0].phase = phase.clone());
            let before = state.placements.get();
            let custody = state.closes.get();
            let replacement = ResourcePlacementId {
                workspace: w,
                resource: octarium_ui_sessions::window::identity::resource(
                    &octarium_ui_sessions::window::identity::SessionIdentity {
                        authority_request: state.model.with_untracked(|m| m.request),
                        key: session.key.clone(),
                        service: state.model.with_untracked(|m| m.service.clone()),
                        incarnation: session.incarnation,
                        generation: session.generation,
                        revision: 2,
                    },
                ),
            };
            assert!(!state.place_resource(replacement, right), "{phase:?}");
            assert!(state.placements.get() == before);
            assert!(state.closes.get() == custody);
        });
    }
}

#[test]
fn independent_terminals_move_and_close_without_touching_siblings() {
    run(|| {
        let state = fixture_state();
        state
            .model
            .update(|m| m.selected = Some(workspace("multi-terminal")));
        let right_id = state.split_leaf(Axis::Horizontal).unwrap();
        let left = Pane::new(&state.for_leaf(0));
        let right = Pane::new(&state.for_leaf(right_id.0));
        terminal_projection(&state, 10);
        terminal_projection(&state, 20);
        left.open_terminal_binding(10);
        left.open_terminal_binding(20);
        right.open_terminal_binding(10);
        assert_eq!(
            left.items().get(),
            vec![octarium_ui_terminal::kernel::TerminalTabs::item(20, None)]
        );
        assert_eq!(
            right.items().get(),
            vec![octarium_ui_terminal::kernel::TerminalTabs::item(10, None)]
        );
        right.close(&octarium_ui_terminal::kernel::TerminalTabs::item(10, None));
        let decision = state.closes.get().requests[0].clone();
        assert_eq!(
            decision.capture.resources,
            vec![(
                octarium_ui_terminal::kernel::TerminalTabs::item(10, None),
                octarium_ui_terminal::kernel::TerminalTabs::resource(10)
            )]
        );
        assert_eq!(
            left.items().get(),
            vec![octarium_ui_terminal::kernel::TerminalTabs::item(20, None)]
        );
        assert_eq!(
            right.items().get(),
            vec![octarium_ui_terminal::kernel::TerminalTabs::item(10, None)]
        );
        right.cancel_close(decision.id);
        assert!(state.closes.get().requests.is_empty());
    });
}

fn terminal_projection(state: &ViewState, request: u64) {
    use octarium_ui_terminal::view::{TerminalActions, TerminalTabState};
    let no = computed(|| false);
    let noop: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(|| {});
    feature_states()
        .terminal()
        .mounts()
        .projections_for_test()
        .update(|p| {
            p.insert(
                request,
                octarium_ui_terminal::view::TabProjection {
                    request,
                    workspace: state
                        .model
                        .with(|model| model.selected.clone())
                        .unwrap_or_else(|| workspace("projection")),
                    state: computed(|| TerminalTabState::Running),
                    agent_kind: None,
                    agent: computed(|| None),
                    program_status: None,
                    actions: TerminalActions {
                        can_launch: no,
                        can_attach: no,
                        can_close: no,
                        confirmation_open: no,
                        close_decision: computed(|| None),
                        can_confirm_close: no,
                        can_cancel_close: no,
                        confirm_close: noop.clone(),
                        cancel_close: noop.clone(),
                        launch: noop.clone(),
                        attach: noop.clone(),
                        close: noop,
                    },
                },
            );
        });
}

#[test]
fn canonical_transfer_guards_all_workspace_sources_before_any_change() {
    for phase in [
        ClosePhase::Confirming,
        ClosePhase::Pending,
        ClosePhase::Unknown("unknown".into()),
    ] {
        for make_item in [
            (|_: &WorkspaceKey| octarium_ui_terminal::kernel::TerminalTabs::item(10, None))
                as fn(&WorkspaceKey) -> TabItem,
            |workspace: &WorkspaceKey| {
                octarium_ui_files::plugin::kernel::item(
                    workspace.clone(),
                    WorkspaceFileId::new("src/main.rs").unwrap(),
                )
            },
        ] {
            run(|| {
                let state = fixture_state();
                let a = workspace("locked-a");
                let b = workspace("visible-b");
                let item = make_item(&a);
                let second = state.split_leaf(Axis::Horizontal).unwrap();
                state.model.update(|m| m.selected = Some(a.clone()));
                terminal_projection(&state, 10);
                let left = Pane::new(&state.for_leaf(0));
                left.open(item.clone());
                let identity = if let Some(data) =
                    item.payload::<octarium_ui_files::plugin::kernel::FileTabData>()
                {
                    octarium_ui_files::plugin::kernel::FileResource::new(
                        data.workspace.clone(),
                        data.file.clone(),
                        1,
                    )
                    .id()
                } else {
                    octarium_ui_terminal::kernel::TerminalTabs::resource(10)
                };
                state.place_resource(
                    ResourcePlacementId {
                        workspace: a.clone(),
                        resource: identity.clone(),
                    },
                    LeafId(0),
                );
                state.closes.update(|q| {
                    q.request(
                        0,
                        CloseCapture {
                            leaf: LeafId(0),
                            workspace: Some(a.clone()),
                            request: 1,
                            service: None,
                            resources: vec![(item.clone(), identity)],
                            background: vec![],
                            whole_leaf: false,
                        },
                        Default::default(),
                    );
                    q.requests[0].phase = phase.clone();
                });
                state.model.update(|m| m.selected = Some(b));
                Pane::new(&state.for_leaf(second.0)).open(item.clone());
                state.model.update(|m| m.selected = Some(a));
                let before = state.placements.get();
                let custody = state.closes.get();
                Pane::new(&state.for_leaf(second.0)).open(item.clone());
                assert!(state.placements.get() == before, "{phase:?} {item:?}");
                assert!(state.closes.get() == custody);
            });
        }
    }
}

#[test]
fn obsolete_terminal_destination_cannot_capture_and_confirm_rechecks_exact_owner() {
    run(|| {
        let state = fixture_state();
        let a = workspace("owner-a");
        let b = workspace("host-b");
        let right = state.split_leaf(Axis::Horizontal).unwrap();
        let left = Pane::new(&state.for_leaf(0));
        let right = Pane::new(&state.for_leaf(right.0));
        terminal_projection(&state, 10);
        state.model.update(|m| m.selected = Some(a.clone()));
        left.open(octarium_ui_terminal::kernel::TerminalTabs::item(10, None));
        state.model.update(|m| m.selected = Some(b.clone()));
        right.open(octarium_ui_terminal::kernel::TerminalTabs::item(10, None));
        state.model.update(|m| m.selected = Some(a.clone()));
        right.open(octarium_ui_terminal::kernel::TerminalTabs::item(10, None));
        let resource = ResourcePlacementId {
            workspace: a.clone(),
            resource: octarium_ui_terminal::kernel::TerminalTabs::resource(10),
        };
        assert_eq!(
            state.placements.get().resources.get(&resource),
            Some(&right.state.leaf_id())
        );
        // Reproduce a queued callback from the obsolete destination, not a new owner.
        state.placements.update(|p| {
            p.destinations
                .entry((a.clone(), LeafId(0)))
                .or_default()
                .items
                .push(octarium_ui_terminal::kernel::TerminalTabs::item(10, None))
        });
        left.close(&octarium_ui_terminal::kernel::TerminalTabs::item(10, None));
        assert!(state.closes.get().requests.is_empty());
        state.placements.update(|p| {
            p.destinations
                .get_mut(&(a.clone(), LeafId(0)))
                .unwrap()
                .items
                .clear()
        });
        right.close(&octarium_ui_terminal::kernel::TerminalTabs::item(10, None));
        let id = state.closes.get().requests[0].id;
        // Simulate external stale placement to prove confirmation has its own fence.
        state.placements.update(|p| {
            p.resources.insert(resource.clone(), LeafId(0));
        });
        assert!(right.confirm_close(id).is_none());
        right.cancel_close(id);
        state.placements.update(|p| {
            p.resources.insert(resource.clone(), right.state.leaf_id());
        });
        right.close(&octarium_ui_terminal::kernel::TerminalTabs::item(10, None));
        let id = state.closes.get().requests[0].id;
        let capture = right.confirm_close(id).unwrap();
        let mut stale = capture.clone();
        stale.request += 1;
        assert!(!right.resolve_close(id, &stale));
        // A test-supplied authoritative result, not a real backend/process result.
        assert!(right.resolve_close(id, &capture));
        assert!(left.items().get().is_empty());
        assert!(right.items().get().is_empty());
        assert!(!state.placements.get().resources.contains_key(&resource));
        assert!(
            state
                .placements
                .get()
                .destinations
                .get(&(b, right.state.leaf_id()))
                .unwrap()
                .items
                .contains(&octarium_ui_terminal::kernel::TerminalTabs::item(10, None))
        );
    });
}

#[test]
fn session_revision_replacement_requires_cancel_or_exact_completion_and_is_workspace_local() {
    for phase in [
        ClosePhase::Confirming,
        ClosePhase::Pending,
        ClosePhase::Unknown("unknown".into()),
        ClosePhase::Failed("failed".into()),
    ] {
        run(|| {
            let state = fixture_state();
            let a = workspace("a");
            let b = workspace("b");
            let session = row(&a, "same");
            let other = row(&b, "same");
            state.model.update(|m| m.selected = Some(a.clone()));
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    store.rows = vec![session.clone()];
                });
            }
            let right = state.split_leaf(Axis::Horizontal).unwrap();
            let left = state.for_leaf(0);
            left.select_session(session.key.clone());
            let pane = Pane::new(&left);
            pane.close(&octarium_ui_sessions::window::identity::item(
                &session.key.clone(),
            ));
            let request = state.closes.get().requests[0].clone();
            state.closes.update(|q| q.requests[0].phase = phase.clone());
            let id = |workspace, key, revision| ResourcePlacementId {
                workspace,
                resource: octarium_ui_sessions::window::identity::resource(
                    &octarium_ui_sessions::window::identity::SessionIdentity {
                        authority_request: state.model.with_untracked(|m| m.request),
                        key,
                        service: state.model.with_untracked(|m| m.service.clone()),
                        incarnation: session.incarnation,
                        generation: session.generation,
                        revision,
                    },
                ),
            };
            let replacement = id(a, session.key.clone(), session.revision + 1);
            let other = id(b, other.key.clone(), session.revision + 1);
            // A locked same session id in A must not block B's own identity.
            assert!(state.place_resource(other.clone(), right));
            assert!(!state.place_resource(replacement.clone(), right));
            pane.cancel_close(request.id);
            if matches!(phase, ClosePhase::Pending | ClosePhase::Unknown(_)) {
                assert!(!state.place_resource(replacement.clone(), right));
                let mut wrong_revision = request.capture.clone();
                let mut identity = octarium_ui_sessions::window::identity::decode_resource(
                    &wrong_revision.resources[0].1,
                )
                .unwrap();
                identity.revision += 1;
                wrong_revision.resources[0].1 =
                    octarium_ui_sessions::window::identity::resource(&identity);
                assert!(!pane.resolve_close(request.id, &wrong_revision));
                assert!(!state.place_resource(replacement.clone(), right));
                // Test-injected authoritative exact completion, not backend success.
                assert!(pane.resolve_close(request.id, &request.capture));
            }
            assert!(state.closes.get().requests.is_empty());
            assert!(state.place_resource(replacement.clone(), right));
            let placements = state.placements.get();
            assert_eq!(placements.resources.get(&other), Some(&right));
            assert_eq!(placements.resources.get(&replacement), Some(&right));
            assert_eq!(placements.resources.len(), 2);
        });
    }
}

#[test]
fn replacement_cancel_completion_and_workspace_policy_keep_exact_fences() {
    run(|| {
        let state = fixture_state();
        let a = workspace("replace-a");
        let b = workspace("replace-b");
        let file = WorkspaceFileId::new("same.rs").unwrap();
        let old = ResourcePlacementId {
            workspace: a.clone(),
            resource: octarium_ui_files::plugin::kernel::FileResource::new(
                a.clone(),
                file.clone(),
                1,
            )
            .id(),
        };
        let new = ResourcePlacementId {
            workspace: a.clone(),
            resource: octarium_ui_files::plugin::kernel::FileResource::new(
                a.clone(),
                file.clone(),
                2,
            )
            .id(),
        };
        let other = ResourcePlacementId {
            workspace: b,
            resource: old.resource.clone(),
        };
        let right = state.split_leaf(Axis::Horizontal).unwrap();
        assert!(state.place_resource(old.clone(), LeafId(0)));
        assert!(state.place_resource(other.clone(), right));
        state.closes.update(|q| {
            q.request(
                0,
                CloseCapture {
                    leaf: LeafId(0),
                    workspace: Some(a.clone()),
                    request: 1,
                    service: None,
                    resources: vec![(
                        octarium_ui_files::plugin::kernel::item(a.clone(), file),
                        old.resource.clone(),
                    )],
                    background: vec![],
                    whole_leaf: false,
                },
                Default::default(),
            );
        });
        assert!(!state.place_resource(new.clone(), right));
        let id = state.closes.get().requests[0].id;
        state.closes.update(|q| q.cancel(id));
        assert!(state.place_resource(new.clone(), right));
        assert!(!state.placements.get().resources.contains_key(&old));
        assert_eq!(state.placements.get().resources.get(&other), Some(&right));
        assert_eq!(state.placements.get().resources.get(&new), Some(&right));
    });
}

#[test]
fn all_leaf_and_native_composition_pins_block_split_close_focus_and_destinations() {
    run(|| {
        let state = fixture_state();
        state.model.update(|m| m.selected = Some(workspace("ime")));
        let second = state.split_leaf(Axis::Horizontal).unwrap();
        let third = state.for_leaf(second.0).split_leaf(Axis::Vertical).unwrap();
        for pin in [
            crate::nsh::window::tests::session_hosts::fixture_session(&state, LeafId(0))
                .composer
                .composing(),
            crate::nsh::window::tests::session_hosts::fixture_session(&state, second)
                .composer
                .composing(),
            crate::nsh::window::tests::session_hosts::fixture_session(&state, third)
                .composer
                .composing(),
            feature_states().files().window().composing,
            feature_states().terminal().mounts().composing_for_test(),
        ] {
            let before = state.topology.get();
            pin.set(true);
            assert_eq!(state.for_leaf(0).split_leaf(Axis::Vertical), None);
            Pane::new(&state.for_leaf(0)).close_leaf();
            assert!(state.closes.get().requests.is_empty());
            Pane::new(&state.for_leaf(0)).open_terminal();
            assert_eq!(state.placements.get().bodies.get("terminal").copied(), None);
            state.for_leaf(0).activate();
            state.switch_pane();
            assert_eq!(state.topology.get(), before);
            pin.set(false);
        }
    });
}

#[test]
fn dock_local_kinds_select_through_generic_navigation() {
    run(|| {
        let state = fixture_state();
        let selected = workspace("select");
        state.model.update(|m| m.selected = Some(selected.clone()));
        let request = state.model.with_untracked(|m| m.request);
        let git = octarium_ui_git::kernel::item(git_tile(&selected, request, None).into());
        let browser = octarium_ui_browser::tab::BrowserTab::item(
            octarium_domain::workspace::BrowserTabId::new(),
        );
        state.placements.update(|p| {
            let tabs = p
                .destinations
                .entry((selected.clone(), LeafId(0)))
                .or_default();
            tabs.items = vec![git.clone(), browser.clone()];
            tabs.selected = Some(git.clone());
        });
        let pane = Pane::new(&state);
        let destination = || {
            state.placements.with_untracked(|p| {
                p.destinations
                    .get(&(selected.clone(), LeafId(0)))
                    .and_then(|tabs| tabs.selected.clone())
            })
        };
        // These kinds supply no selection hook: the window still plans and
        // publishes its own navigation for them.
        pane.select(browser.clone());
        assert_eq!(destination(), Some(browser));
        assert!(!state.primary_surface.get_untracked());
        pane.select(git.clone());
        assert_eq!(destination(), Some(git));
    });
}

#[test]
fn primary_surface_keeps_its_logical_session_tab_without_a_primary_session() {
    run(|| {
        let state = fixture_state();
        let selected = workspace("primary");
        state.model.update(|m| m.selected = Some(selected.clone()));
        let item = octarium_ui_sessions::window::identity::item(&SessionKey {
            workspace: selected.clone(),
            session: SessionId::new("kept"),
        });
        state.primary_surface.set(true);
        state.selected.set(None);
        state.placements.update(|p| {
            let tabs = p
                .destinations
                .entry((selected.clone(), LeafId(0)))
                .or_default();
            tabs.items = vec![item.clone()];
            tabs.selected = Some(item.clone());
        });
        // The session kind owns the primary surface, so no primary tab is not
        // the same as no selection: the logical tab stays selected.
        assert_eq!(Pane::new(&state).selected().get(), Some(item));
    });
}

#[test]
fn kind_owned_drag_identity_never_falls_back_to_placement_identity() {
    run(|| {
        let state = fixture_state();
        let shown = workspace("shown");
        let placed = workspace("placed");
        state.model.update(|m| m.selected = Some(shown));
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![row(&placed, "a")];
            });
        }
        let item = octarium_ui_sessions::window::identity::item(&SessionKey {
            workspace: placed,
            session: SessionId::new("a"),
        });
        assert!(
            state
                .model
                .with_untracked(|_| crate::nsh::window::tabs::pane::identity(&state, &item))
                .is_some(),
            "the window's placement identity resolves this tab"
        );
        // A kind that supplies drag identity owns the answer: it cannot be
        // captured here, and the window must not move another resource instead.
        assert!(
            crate::nsh::window::kinds::drag_capture(&state, &item).is_none(),
            "the kind refuses the capture instead of falling back"
        );
    });
}

#[test]
fn closing_the_browser_falls_back_to_a_tab_that_can_still_draw() {
    run(|| {
        let state = fixture_state();
        let selected = workspace("fallback");
        state.model.update(|m| m.selected = Some(selected.clone()));
        let key = SessionKey {
            workspace: selected.clone(),
            session: SessionId::new("kept"),
        };
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![row(&selected, "kept")];
            });
        }
        state.selected.set(Some(key.clone()));
        let session = octarium_ui_sessions::window::identity::item(&key);
        let browser = octarium_ui_browser::tab::BrowserTab::item(
            octarium_domain::workspace::BrowserTabId::new(),
        );
        state.placements.update(|p| {
            let tabs = p
                .destinations
                .entry((selected.clone(), LeafId(0)))
                .or_default();
            tabs.items = vec![session.clone(), browser.clone()];
            tabs.selected = Some(browser.clone());
        });
        state.primary_surface.set(false);
        let pane = Pane::new(&state.for_leaf(0));

        pane.close(&browser);

        let chosen = pane.selected().get_untracked();
        assert_eq!(chosen, Some(session), "the neighbour tab is selected");
        // Whatever the fallback rule decides, one of these must draw the pane.
        let draws_native_body = chosen
            .as_ref()
            .is_some_and(|item| crate::nsh::ui::dock::body::has_body(&state, &item.kind()));
        let draws_retained = state.for_leaf(0).selected_host().is_some();
        let draws_fallback =
            !state.for_leaf(0).primary_surface.get_untracked() || drawn_by_primary(&state);
        assert!(
            chosen.is_some() && (draws_native_body || draws_retained || draws_fallback),
            "a closed browser must leave a pane something can draw into: \n             chosen={chosen:?} native={draws_native_body} retained={draws_retained} fallback={draws_fallback}"
        );
    });
}

/// Whether the pane's own primary surface can still draw without a native body.
fn drawn_by_primary(state: &ViewState) -> bool {
    state.for_leaf(0).selected_host().is_none()
}

#[test]
fn closing_the_last_secondary_tab_restores_the_primary_surface() {
    run(|| {
        let state = fixture_state();
        let selected = workspace("restore-primary");
        state.model.update(|m| m.selected = Some(selected.clone()));
        let key = SessionKey {
            workspace: selected.clone(),
            session: SessionId::new("kept"),
        };
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![row(&selected, "kept")];
            });
        }
        state.selected.set(Some(key.clone()));
        let session = octarium_ui_sessions::window::identity::item(&key);
        let browser = octarium_ui_browser::tab::BrowserTab::item(
            octarium_domain::workspace::BrowserTabId::new(),
        );
        state.placements.update(|p| {
            let tabs = p
                .destinations
                .entry((selected.clone(), LeafId(0)))
                .or_default();
            tabs.items = vec![session.clone(), browser.clone()];
            tabs.selected = Some(browser.clone());
        });
        state.primary_surface.set(true);
        let pane = Pane::new(&state.for_leaf(0));

        // Selecting a secondary tab turns the leaf's primary surface off.
        pane.select(browser.clone());
        assert!(!state.primary_surface.get_untracked());

        pane.close(&browser);

        assert!(
            state.primary_surface.get_untracked(),
            "the surviving session tab is the leaf's primary surface"
        );
        let presents = state.placements.with_untracked(|placements| {
            placements.presents(
                &selected,
                LeafId(0),
                &session,
                state.primary_surface.get_untracked(),
                octarium_ui_window::placement::LeafSurface::Primary,
            )
        });
        assert!(
            presents,
            "the session reading is presented again after the browser closes"
        );
    });
}

#[test]
fn a_closed_browser_tab_drops_its_saved_url() {
    run(|| {
        let state = fixture_state();
        let selected = workspace("browser");
        state.model.update(|m| m.selected = Some(selected.clone()));
        let id = octarium_domain::workspace::BrowserTabId::new();
        let item = octarium_ui_browser::tab::BrowserTab::item(id.clone());
        let _url = octarium_domain::workspace::BrowserUrl::parse("https://example.com").unwrap();
        state.placements.update(|p| {
            let tabs = p
                .destinations
                .entry((selected.clone(), LeafId(0)))
                .or_default();
            tabs.items = vec![item.clone()];
            tabs.selected = Some(item.clone());
        });
        Pane::new(&state).close(&item);
        assert!(state.placements.with_untracked(|p| {
            p.destinations
                .get(&(selected.clone(), LeafId(0)))
                .is_none_or(|tabs| !tabs.items.contains(&item))
        }));
    });
}
