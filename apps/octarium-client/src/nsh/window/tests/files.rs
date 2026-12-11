use crate::nsh::window::feature_states;
mod drag;

use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicU64, Ordering},
};

use nsh_core::element::reactive::Runtime;
use octarium_api::{BackendId, WorkspaceKey, files::FilesClientPersistence, identity::FileKey};
use octarium_domain::{
    files::{
        DraftAdapterError, EditableText, FileDraft, FileFingerprint, FileOperationError,
        FileSaveRequest, LineEnding,
    },
    workspace::{WorkspaceFileId, WorkspaceId},
};
use octarium_ui_files::{
    browser::FilesScope,
    editor::{Editor, EditorAction, EditorIntent, source::SourceFiles},
};
use octarium_ui_window::dock::tiling::Axis;

use crate::nsh::window::{closing::ClosePhase, pane::projection::Pane, *};
use octarium_ui_window::plugin::TabItem;

#[derive(Default)]
struct Drafts;
impl FilesClientPersistence for Drafts {
    fn load_workspace(
        &self,
        _: &WorkspaceKey,
    ) -> Result<(Vec<FileDraft>, Vec<String>), DraftAdapterError> {
        Ok((vec![], vec![]))
    }
    fn load_file(&self, _: &FileKey) -> Result<Option<FileDraft>, DraftAdapterError> {
        Ok(None)
    }
    fn store_file(&self, _: &FileKey, d: FileDraft) -> Result<u64, DraftAdapterError> {
        Ok(d.revision)
    }
    fn remove_file(&self, _: &FileKey, _: u64) -> Result<(), DraftAdapterError> {
        Ok(())
    }
}
#[derive(Default)]
struct Source {
    gate: (Mutex<bool>, Condvar),
    entered: AtomicU64,
    resolved: AtomicU64,
    stats: AtomicU64,
}
fn file(s: &str) -> WorkspaceFileId {
    WorkspaceFileId::new(s).unwrap()
}
fn item(scope: &FilesScope, name: &str) -> TabItem {
    octarium_ui_files::plugin::kernel::item(scope.workspace.clone(), file(name))
}
fn fingerprint() -> FileFingerprint {
    FileFingerprint {
        size: 4,
        modified_nanos: None,
        identity: None,
        content_digest: [1; 32],
    }
}
impl SourceFiles for Source {
    fn resolve(&self, f: WorkspaceFileId) -> Result<WorkspaceFileId, String> {
        if f == file("delayed") || f == file("alias") {
            self.entered.fetch_add(1, Ordering::SeqCst);
            let (gate, cv) = &self.gate;
            let mut released = gate.lock().unwrap();
            while !*released {
                released = cv.wait(released).unwrap();
            }
        }
        self.resolved.fetch_add(1, Ordering::SeqCst);
        Ok(if f == file("alias") { file("y") } else { f })
    }
    fn load(&self, f: &WorkspaceFileId) -> Result<EditableText, FileOperationError> {
        Ok(EditableText {
            file_id: f.clone(),
            text: "base".into(),
            fingerprint: fingerprint(),
            line_ending: LineEnding::Lf,
            logical_lines: 1,
        })
    }
    fn save(&self, _: FileSaveRequest) -> Result<FileFingerprint, FileOperationError> {
        Ok(fingerprint())
    }
    fn stat(&self, _: &WorkspaceFileId) -> Result<FileFingerprint, FileOperationError> {
        self.stats.fetch_add(1, Ordering::SeqCst);
        Ok(fingerprint())
    }
}
fn wait(mut p: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(4);
    while !p() {
        assert!(std::time::Instant::now() < end, "real editor timed out");
        std::thread::sleep(Duration::from_millis(4));
    }
}
fn run(f: impl FnOnce()) {
    let rt = Runtime::default();
    let _entered = rt.enter();
    f();
}
fn fixture() -> (ViewState, Editor, FilesScope, Arc<Source>) {
    let (_, s) = create_root(|| {
        let state = ViewState::fixture_unavailable().for_leaf(0);
        crate::nsh::window::states::mount_test_window(&state);
        state
    });
    let scope = FilesScope {
        workspace: WorkspaceKey {
            backend: BackendId::parse("real-editor").unwrap(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        },
        request: 1,
        incarnation: 1,
    };
    let source = Arc::new(Source::default());
    let e = Editor::start(
        scope.clone(),
        source.clone(),
        Arc::new(Drafts),
        Arc::new(AtomicU64::new(1)),
    )
    .unwrap();
    s.fixture_editors
        .borrow_mut()
        .insert(scope.workspace.clone(), e.clone());
    s.model
        .update(|m| m.selected = Some(scope.workspace.clone()));
    wait(|| e.view().scope.as_ref() == Some(&scope));
    (s, e, scope, source)
}
fn open(s: &ViewState, e: &Editor, scope: &FilesScope, name: &str) {
    (s.files_open_callback())(scope.clone(), file(name)).unwrap();
    wait(|| {
        s.poll_file_navigation();
        e.view().active == Some(file(name))
            && feature_states()
                .files()
                .window()
                .navigation
                .borrow()
                .is_none()
    });
}
fn release(source: &Source) {
    *source.gate.0.lock().unwrap() = true;
    source.gate.1.notify_all();
}
fn settle(s: &ViewState) {
    wait(|| {
        s.poll_file_navigation();
        feature_states()
            .files()
            .window()
            .navigation
            .borrow()
            .is_none()
    });
}
fn barrier(e: &Editor, scope: &FilesScope, source: &Source) {
    let d = e
        .view()
        .documents
        .iter()
        .find(|d| d.file == file("x"))
        .unwrap()
        .clone();
    let previous = source.stats.load(Ordering::SeqCst);
    e.submit(EditorIntent {
        scope: scope.clone(),
        file: d.file,
        incarnation: d.incarnation,
        action: EditorAction::CheckDisk,
    })
    .unwrap();
    wait(|| source.stats.load(Ordering::SeqCst) > previous);
}
#[test]
fn file_entrypoints_reject_before_real_actor_effects_for_all_close_phases() {
    run(|| {
        for phase in [
            ClosePhase::Confirming,
            ClosePhase::Pending,
            ClosePhase::Unknown("unknown".into()),
            ClosePhase::Failed("failed".into()),
        ] {
            for source_lock in [false, true] {
                let (s, e, scope, source) = fixture();
                open(&s, &e, &scope, "y");
                open(&s, &e, &scope, "x");
                let target = if source_lock {
                    s.for_leaf(s.split_leaf(Axis::Horizontal).unwrap().0)
                } else {
                    s.clone()
                };
                let left = Pane::new(&s);
                left.close(&item(&scope, "x"));
                assert_eq!(s.closes.get().requests.len(), 1);
                s.closes.update(|q| q.requests[0].phase = phase.clone());
                let capture = s.closes.get().requests[0].capture.clone();
                let before = s.placements.get();
                Pane::new(&target).select(item(&scope, "y"));
                barrier(&e, &scope, &source);
                assert_eq!(
                    e.view().active,
                    Some(file("x")),
                    "select must not enqueue under {phase:?}"
                );
                target.activate();
                assert!(
                    (target.files_open_callback())(scope.clone(), file("y")).is_err(),
                    "callback must report source/target rejection"
                );
                barrier(&e, &scope, &source);
                assert_eq!(e.view().active, Some(file("x")));
                assert!(s.placements.get() == before);
                assert_eq!(s.closes.get().requests[0].capture, capture);
            }
        }
    });
}
#[test]
fn delayed_completion_during_close_is_discarded_without_actor_selection_or_replay() {
    run(|| {
        for phase in [
            ClosePhase::Confirming,
            ClosePhase::Pending,
            ClosePhase::Unknown("unknown".into()),
            ClosePhase::Failed("failed".into()),
        ] {
            let (s, e, scope, source) = fixture();
            open(&s, &e, &scope, "x");
            (s.files_open_callback())(scope.clone(), file("delayed")).unwrap();
            wait(|| source.entered.load(Ordering::SeqCst) > 0);
            let pane = Pane::new(&s);
            pane.close(&item(&scope, "x"));
            s.closes.update(|q| q.requests[0].phase = phase.clone());
            let before = s.placements.get();
            let captures = s.closes.get();
            release(&source);
            wait(|| source.resolved.load(Ordering::SeqCst) >= 2);
            settle(&s);
            barrier(&e, &scope, &source);
            assert_eq!(e.view().active, Some(file("x")));
            assert!(s.placements.get() == before);
            assert_eq!(
                s.closes.get().requests[0].capture,
                captures.requests[0].capture
            );
            s.closes.update(|q| q.requests.clear()); // release test-only close fixture, not a successful backend result
            s.poll_file_navigation();
            barrier(&e, &scope, &source);
            assert_eq!(e.view().active, Some(file("x")));
            assert!(s.placements.get() == before);
        }
    });
}
#[test]
fn delayed_completion_after_retirement_or_navigation_does_not_add_a_tab() {
    run(|| {
        for retired in [true, false] {
            let (s, e, scope, source) = fixture();
            open(&s, &e, &scope, "x");
            let other = s.for_leaf(s.split_leaf(Axis::Horizontal).unwrap().0);
            s.activate();
            (s.files_open_callback())(scope.clone(), file("delayed")).unwrap();
            wait(|| source.entered.load(Ordering::SeqCst) > 0);
            if retired {
                s.retire_closed_leaf(s.leaf_id());
            } else {
                other.activate();
            }
            let before = s.placements.get();
            let resolved = source.resolved.load(Ordering::SeqCst);
            release(&source);
            wait(|| source.resolved.load(Ordering::SeqCst) > resolved);
            settle(&s);
            for _ in 0..4 {
                barrier(&e, &scope, &source);
                s.poll_file_navigation();
            }
            assert_eq!(e.view().active, Some(file("x")));
            assert!(s.placements.get() == before);
        }
    });
}
#[test]
fn alias_completion_cannot_capture_or_activate_a_later_locked_owner() {
    run(|| {
        for phase in [
            ClosePhase::Confirming,
            ClosePhase::Pending,
            ClosePhase::Unknown("unknown".into()),
            ClosePhase::Failed("failed".into()),
        ] {
            let (s, e, scope, source) = fixture();
            open(&s, &e, &scope, "y");
            open(&s, &e, &scope, "x");
            let other = s.for_leaf(s.split_leaf(Axis::Horizontal).unwrap().0);
            (s.files_open_callback())(scope.clone(), file("alias")).unwrap();
            wait(|| source.entered.load(Ordering::SeqCst) > 0);
            Pane::new(&s).close(&item(&scope, "x"));
            s.closes.update(|q| q.requests[0].phase = phase.clone());
            let before = s.placements.get();
            let capture = s.closes.get().requests[0].capture.clone();
            assert_eq!(s.topology.get().active(), other.leaf_id());
            release(&source);
            settle(&s);
            barrier(&e, &scope, &source);
            assert_eq!(e.view().active, Some(file("x")));
            assert!(s.placements.get() == before);
            assert_eq!(s.closes.get().requests[0].capture, capture);
        }
    });
}
#[test]
fn moved_file_returns_to_its_pane_after_store_reopen_without_replaying_editor_open() {
    use octarium_ui_store::{ClientStore, FlushOutcome};
    use octarium_ui_window::dock::tiling::Edge;

    use octarium_ui_workspace::controller::{WorkspaceController, content::ContentLayout};
    let directory = tempfile::tempdir().unwrap();
    run(|| {
        let (state, editor, scope, source) = fixture();
        state.model.update(|m| {
            m.request = scope.request;
            m.status = crate::nsh::window::model::Status::Observing;
        });
        open(&state, &editor, &scope, "sibling");
        open(&state, &editor, &scope, "moved");
        let target = item(&scope, "moved");
        let capture = state
            .capture_tab_drag(target.clone())
            .expect("file has an editor owner");
        let leaf = state
            .drop_tab_at(&capture, state.leaf_id(), Edge::Right)
            .expect("move file to a new pane");
        let count = source.resolved.load(Ordering::SeqCst);
        let store =
            ClientStore::open_on(directory.path(), crate::async_runtime::runtime()).unwrap();
        let before = ContentLayout::read(&store, &scope.workspace);
        let mut content = before.clone();
        content
            .commit(
                &mut WorkspaceController::default(),
                &store,
                &state.dock_snapshot(&scope.workspace),
            )
            .unwrap();
        let mut stale = before.clone();
        assert!(
            stale
                .commit(
                    &mut WorkspaceController::default(),
                    &store,
                    &before.desktop().unwrap()
                )
                .is_err()
        );
        let mut other = scope.workspace.clone();
        other.workspace = octarium_domain::workspace::WorkspaceId::new();
        let empty = ContentLayout::read(&store, &other).desktop().unwrap();
        state.restore_dock(&other, &empty).unwrap();
        assert!(matches!(
            store.flush(Duration::from_secs(3)),
            FlushOutcome::Durable { .. }
        ));
        drop(store);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let reopened = loop {
            match ClientStore::open_on(directory.path(), crate::async_runtime::runtime()) {
                Ok(s) => break s,
                Err(e)
                    if e.code == octarium_api::ErrorCode::Busy
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::yield_now()
                }
                Err(e) => panic!("{e}"),
            }
        };
        let restored = ContentLayout::read(&reopened, &scope.workspace)
            .desktop()
            .unwrap();
        state.restore_dock(&scope.workspace, &restored).unwrap();
        assert_eq!(state.topology.get().active(), leaf);
        assert!(
            Pane::new(&state.for_leaf(leaf.0))
                .items()
                .get()
                .contains(&target)
        );
        assert_eq!(source.resolved.load(Ordering::SeqCst), count);
        assert_eq!(
            ContentLayout::read(&reopened, &other).desktop().unwrap(),
            empty
        );
    });
}

#[test]
fn explicit_file_link_uses_the_originating_leaf_and_reuses_the_external_tab() {
    run(|| {
        let (origin, editor, scope, source) = fixture();
        origin.model.update(|m| {
            m.request = scope.request;
            m.status = crate::nsh::window::model::Status::Observing;
            m.workspaces.push(crate::runtime::snapshot::WorkspaceRow {
                key: scope.workspace.clone(),
                title: "Workspace".into(),
                project: "Project".into(),
                checkout: None,
                project_id: octarium_domain::workspace::ProjectId::from_persisted_path(
                    std::path::Path::new("/daemon/project"),
                )
                .unwrap(),
                naming: None,
            });
        });
        let other = origin.for_leaf(origin.split_leaf(Axis::Horizontal).unwrap().0);
        other.activate();
        let target =
            octarium_ui_text::markdown::parse_file_link("file:///daemon/other/my%20file.rs")
                .unwrap();
        let external = WorkspaceFileId::from_absolute_path(&target.path).unwrap();
        assert_eq!(origin.topology.get().active(), other.leaf_id());
        assert!(origin.open_file_link(&scope.workspace, &target, None));
        settle(&origin);
        assert_eq!(editor.view().active, Some(external.clone()));
        assert_eq!(origin.topology.get().active(), origin.leaf_id());
        assert_eq!(
            Pane::new(&origin).selected().get(),
            Some(octarium_ui_files::plugin::kernel::item(
                scope.workspace.clone(),
                external.clone()
            ))
        );

        assert!(other.open_file_link(&scope.workspace, &target, None));
        settle(&origin);
        assert_eq!(origin.topology.get().active(), origin.leaf_id());
        assert_eq!(editor.view().documents.len(), 1);
        assert_eq!(source.resolved.load(Ordering::SeqCst), 2);

        let relative = octarium_ui_text::markdown::parse_file_link("src/main.rs#L49").unwrap();
        assert!(other.open_file_link(&scope.workspace, &relative, None));
        assert!(feature_states().files().window().line_jump.get().is_none());
        settle(&origin);
        let file = WorkspaceFileId::from_absolute_path("/daemon/project/src/main.rs").unwrap();
        let view = editor.view();
        assert_eq!(view.active, Some(file.clone()));
        assert_eq!(origin.topology.get().active(), other.leaf_id());
        let jump = feature_states().files().window().line_jump.get().unwrap();
        let document = view.documents.iter().find(|d| d.file == file).unwrap();
        assert_eq!(jump.line, 49);
        assert_eq!(jump.key.file, file);
        assert_eq!(jump.key.incarnation, document.incarnation);
        assert_eq!(jump.scope, scope);
        assert!(jump.editor == editor);

        assert!(origin.open_file_link(&scope.workspace, &target, None));
        assert!(feature_states().files().window().line_jump.get().is_none());
        settle(&origin);
        assert!(feature_states().files().window().line_jump.get().is_none());
    });
}
#[test]
fn canonical_alias_focuses_existing_owner_without_duplicate_or_theft() {
    run(|| {
        let (s, e, scope, source) = fixture();
        open(&s, &e, &scope, "y");
        open(&s, &e, &scope, "x");
        let owner = s.leaf_id();
        let other = s.for_leaf(s.split_leaf(Axis::Horizontal).unwrap().0);
        other.activate();
        (s.files_open_callback())(scope.clone(), file("alias")).unwrap();
        wait(|| source.entered.load(Ordering::SeqCst) > 0);
        release(&source);
        settle(&s);
        assert_eq!(e.view().active, Some(file("y")));
        assert_eq!(e.view().documents.len(), 2);
        assert_eq!(s.topology.get().active(), owner);
        s.placements.with_untracked(|p| {
            assert!(p.resources.iter().all(|(_, leaf)| *leaf == owner));
            assert_eq!(
                p.destinations
                    .values()
                    .flat_map(|d| &d.items)
                    .filter(|i| **i == item(&scope, "y"))
                    .count(),
                1
            );
            assert!(
                !p.destinations
                    .values()
                    .any(|d| d.items.contains(&item(&scope, "alias")))
            );
        });
        Pane::new(&s).close(&item(&scope, "y"));
        assert_eq!(s.closes.get().requests.len(), 1);
    });
}
#[test]
fn superseded_delayed_open_never_replays_over_newer_file_intent() {
    run(|| {
        let (s, e, scope, source) = fixture();
        open(&s, &e, &scope, "x");
        (s.files_open_callback())(scope.clone(), file("delayed")).unwrap();
        wait(|| source.entered.load(Ordering::SeqCst) > 0);
        open(&s, &e, &scope, "y");
        let before = s.placements.get();
        release(&source);
        // The dropped ticket may discard resolution entirely or retain a loaded
        // shared buffer, but it can never regain App navigation ownership.
        for _ in 0..4 {
            s.poll_file_navigation();
            barrier(&e, &scope, &source);
        }
        assert_eq!(e.view().active, Some(file("y")));
        assert!(s.placements.get() == before);
    });
}
#[test]
fn activation_ack_reservation_prevents_close_or_navigation_before_placement() {
    run(|| {
        let (s, e, scope, source) = fixture();
        open(&s, &e, &scope, "y");
        open(&s, &e, &scope, "x");
        Pane::new(&s).select(item(&scope, "y"));
        assert!(feature_states().files().window().activating.get_untracked());
        let before = s.placements.get();
        Pane::new(&s).close(&item(&scope, "x"));
        assert!(s.closes.get().requests.is_empty());
        assert!((s.files_open_callback())(scope.clone(), file("x")).is_err());
        s.retire_closed_leaf(s.leaf_id());
        dbg!(s.topology.get().leaves(), s.leaf_id());
        assert!(s.topology.get().contains(s.leaf_id()));
        assert!(s.placements.get() == before);
        settle(&s);
        barrier(&e, &scope, &source);
        assert_eq!(e.view().active, Some(file("y")));
        assert!(!feature_states().files().window().activating.get_untracked());
        Pane::new(&s).close(&item(&scope, "y"));
        assert_eq!(s.closes.get().requests.len(), 1);
    });
}
#[test]
fn stale_workspace_completion_cannot_select_or_publish_into_new_scope() {
    run(|| {
        let (s, e, scope, source) = fixture();
        open(&s, &e, &scope, "x");
        (s.files_open_callback())(scope.clone(), file("delayed")).unwrap();
        wait(|| source.entered.load(Ordering::SeqCst) > 0);
        let before = s.placements.get();
        s.model.update(|m| m.request += 1);
        let resolved = source.resolved.load(Ordering::SeqCst);
        release(&source);
        wait(|| source.resolved.load(Ordering::SeqCst) > resolved);
        settle(&s);
        barrier(&e, &scope, &source);
        assert_eq!(e.view().active, Some(file("x")));
        assert!(s.placements.get() == before);
    });
}

#[test]
fn stale_service_completion_cannot_select_or_publish_into_new_scope() {
    run(|| {
        let (s, e, scope, source) = fixture();
        open(&s, &e, &scope, "x");
        s.model.update(|m| {
            m.service = Some(octarium_api::ServiceId {
                backend: scope.workspace.backend.clone(),
                epoch: 7,
            });
        });
        (s.files_open_callback())(scope.clone(), file("delayed")).unwrap();
        wait(|| source.entered.load(Ordering::SeqCst) > 0);
        let before = s.placements.get();
        // The origin captured the old service; a new epoch must fence it.
        s.model.update(|m| {
            m.service = m.service.as_ref().map(|service| octarium_api::ServiceId {
                backend: service.backend.clone(),
                epoch: service.epoch + 1,
            });
        });
        let resolved = source.resolved.load(Ordering::SeqCst);
        release(&source);
        wait(|| source.resolved.load(Ordering::SeqCst) > resolved);
        settle(&s);
        barrier(&e, &scope, &source);
        assert_eq!(e.view().active, Some(file("x")));
        assert!(s.placements.get() == before);
    });
}
#[test]
fn real_callback_first_async_open_becomes_capturable_without_reselection() {
    run(|| {
        let (s, e, scope, source) = fixture();
        (s.files_open_callback())(scope.clone(), file("delayed")).unwrap();
        wait(|| source.entered.load(Ordering::SeqCst) > 0);
        release(&source);
        wait(|| {
            s.poll_file_navigation();
            e.view().documents.iter().any(|d| d.editable)
                && feature_states()
                    .files()
                    .window()
                    .navigation
                    .borrow()
                    .is_none()
        });
        Pane::new(&s).close(&item(&scope, "delayed"));
        assert_eq!(
            s.closes.get().requests.len(),
            1,
            "real observed identity must be registered"
        );
    });
}

#[test]
fn completed_preparation_close_cancel_never_replays_or_becomes_fallback_selection() {
    run(|| {
        let (s, e, scope, source) = fixture();
        open(&s, &e, &scope, "x");
        (s.files_open_callback())(scope.clone(), file("delayed")).unwrap();
        wait(|| source.entered.load(Ordering::SeqCst) > 0);
        release(&source);
        // Let the actual Actor publish B, but do not poll the App's navigation
        // receipt: closing A must discard this still-pending admission intent.
        wait(|| {
            e.view()
                .documents
                .iter()
                .any(|d| d.file == file("delayed") && d.editable)
        });
        assert!(
            feature_states()
                .files()
                .window()
                .navigation
                .borrow()
                .is_some()
        );
        assert_eq!(e.view().active, Some(file("x")));
        let before = s.placements.get();
        let pane = Pane::new(&s);
        let confirm = crate::nsh::window::closing::CloseKind::Confirm(Default::default());
        pane.close_with(&item(&scope, "x"), confirm.clone());
        assert!(
            feature_states()
                .files()
                .window()
                .navigation
                .borrow()
                .is_none()
        );
        let id = s.closes.get().requests[0].id;
        pane.cancel_close(id);
        settle(&s);
        barrier(&e, &scope, &source);
        assert!(s.closes.get().requests.is_empty());
        assert!(s.placements.get() == before);
        assert_eq!(
            e.view().active,
            Some(file("x")),
            "cancel changes no resource"
        );

        // A later confirmed close retires A through its exact retained receipt.
        // The connection-free App fixture supplies only this backend seam.
        pane.close_with(&item(&scope, "x"), confirm);
        let id = s.closes.get().requests[0].id;
        let capture = pane.confirm_close(id).unwrap();
        let active = e
            .view()
            .documents
            .into_iter()
            .find(|d| d.file == file("x"))
            .unwrap();
        let close = e
            .close_retained(active.file.clone(), active.incarnation)
            .unwrap();
        wait(|| {
            close.status() == octarium_ui_files::editor::CloseStatus::Closed
                && !e.view().documents.iter().any(|d| d.file == active.file)
        });
        assert!(pane.resolve_close(id, &capture));
        settle(&s);
        assert_eq!(
            e.view().active,
            None,
            "canceled prepared intent must not select via close fallback"
        );
        assert!(
            e.view()
                .documents
                .iter()
                .any(|d| d.file == file("delayed") && d.editable)
        );
        assert!(!pane.items().get().contains(&item(&scope, "delayed")));
        assert!(s.closes.get().requests.is_empty());
    });
}

#[test]
fn resolve_image_file_id_handles_relative_parent_and_absolute_daemon_paths() {
    use octarium_ui_files::view::files::resolve_image_file_id;

    let root = std::path::Path::new("/daemon/workspace");
    assert_eq!(
        resolve_image_file_id(std::path::Path::new("assets/demo.png"), Some(root))
            .unwrap()
            .as_path(),
        std::path::Path::new("assets/demo.png")
    );
    assert_eq!(
        resolve_image_file_id(std::path::Path::new("./assets/demo.png"), Some(root))
            .unwrap()
            .as_path(),
        std::path::Path::new("assets/demo.png")
    );
    assert_eq!(
        resolve_image_file_id(std::path::Path::new("../shared/demo.png"), Some(root))
            .unwrap()
            .as_path(),
        std::path::Path::new("/daemon/shared/demo.png")
    );
    assert_eq!(
        resolve_image_file_id(std::path::Path::new("/tmp/plot.png"), Some(root))
            .unwrap()
            .as_path(),
        std::path::Path::new("/tmp/plot.png")
    );
    assert!(resolve_image_file_id(std::path::Path::new("../shared/demo.png"), None).is_err());
}
