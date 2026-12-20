use std::{num::NonZeroU64, path::Path, time::Duration};

use octarium_api::{BackendId, ErrorCode, WorkspaceKey};
use octarium_domain::{
    settings::appearance::{AppearancePreference, ThemePreset},
    workspace::{ProjectId, WorkspaceFileId, WorkspaceId, WorkspaceTabKey, WorkspaceTerminalId},
};

use super::{document::Document, *};

pub(super) fn runtime() -> &'static tokio::runtime::Handle {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
        })
        .handle()
}

pub(super) const WAIT: Duration = Duration::from_secs(5);

pub(super) fn workspace(backend: &str, id: &str) -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse(backend).unwrap(),
        workspace: WorkspaceId::parse(id).unwrap(),
    }
}

fn id(num: u64) -> NonZeroU64 {
    NonZeroU64::new(num).unwrap()
}
fn file(name: &str) -> WorkspaceFileId {
    WorkspaceFileId::new(Path::new(name)).unwrap()
}

fn project(name: &str) -> ProjectKey {
    ProjectKey {
        backend: BackendId::parse("local").unwrap(),
        project: ProjectId::from_persisted_path(Path::new(name)).unwrap(),
    }
}

pub(super) fn layout_patch(
    key: &WorkspaceKey,
    record: &Versioned<LayoutRecord>,
    width: u16,
) -> Patch {
    let mut layout = record.value.layout.clone();
    layout.regions[2].preferred_extent = width;
    Patch::Layout {
        workspace: key.clone(),
        expected: record.revision,
        epoch: record.value.epoch,
        layout,
    }
}

fn read<T>(doc: &Document, selector: &Selector<T>) -> Versioned<T> {
    (selector.read)(doc, &selector.key)
}

fn full_layout() -> WorkspaceLayout {
    let mut layout = WorkspaceLayout::default();
    let file_tab = Tab {
        id: TabId(id(1)),
        content: TabContent::Workspace {
            target: WorkspaceTabKey::file(file("src/lib.rs")),
        },
    };
    layout.panes = PaneTree::Split {
        id: SplitId(id(1)),
        axis: SplitAxis::Horizontal,
        first_share: 625,
        first: Box::new(PaneTree::Pane {
            id: PaneId(id(1)),
            selected: Some(file_tab.id),
            tabs: vec![file_tab],
        }),
        second: Box::new(PaneTree::Pane {
            id: PaneId(id(2)),
            tabs: Vec::new(),
            selected: None,
        }),
    };
    layout.parked.push(Tab {
        id: TabId(id(2)),
        content: TabContent::Workspace {
            target: WorkspaceTabKey::terminal(WorkspaceTerminalId::parse("term-1").unwrap()),
        },
    });
    layout.regions.swap(0, 1);
    layout.regions[2].visible = false;
    layout.regions[2].edge = DockEdge::Bottom;
    layout.regions[2].preferred_extent = 190;
    layout.inspector_page = InspectorPage::Git;
    layout.expanded_directories = vec![file("src"), file("crates/store")];
    layout
}

#[test]
fn layout_rejects_stale_snapshots_and_invalid_tree_without_mutation() {
    let mut doc = Document::default();
    let key = workspace("local", "a");
    let selector = Selector::layout(key.clone());
    let layout = full_layout();
    let patch = Patch::Layout {
        workspace: key.clone(),
        epoch: LayoutEpoch(0),
        expected: Revision(0),
        layout: layout.clone(),
    };
    doc.reduce(patch.clone()).unwrap();
    assert_eq!(doc.reduce(patch).unwrap_err().code, ErrorCode::Conflict);
    let original = read(&doc, &selector);
    for invalid in [
        {
            let mut l = layout.clone();
            l.regions[0].id = l.regions[1].id;
            l
        },
        {
            let mut l = layout.clone();
            l.expanded_directories.push(file("src"));
            l
        },
        {
            let mut l = layout.clone();
            if let PaneTree::Split { first_share, .. } = &mut l.panes {
                *first_share = 1000;
            }
            l
        },
        {
            let mut l = layout.clone();
            if let PaneTree::Split { second, .. } = &mut l.panes {
                **second = PaneTree::Pane {
                    id: PaneId(id(1)),
                    tabs: Vec::new(),
                    selected: None,
                };
            }
            l
        },
        {
            let mut l = layout.clone();
            if let PaneTree::Split { first, .. } = &mut l.panes
                && let PaneTree::Pane { selected, .. } = &mut **first
            {
                *selected = Some(TabId(id(99)));
            }
            l
        },
        {
            let mut l = layout.clone();
            l.parked[0].id = TabId(id(1));
            l
        },
    ] {
        assert_eq!(
            doc.reduce(Patch::Layout {
                workspace: key.clone(),
                epoch: LayoutEpoch(0),
                expected: original.revision,
                layout: invalid
            })
            .unwrap_err()
            .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(read(&doc, &selector), original);
        assert_eq!(doc.revision, original.revision);
    }
}

#[test]
fn archive_clearance_keeps_geometry_clears_all_windows_and_fences_late_layouts() {
    let mut doc = Document::default();
    let key = workspace("local", "a");
    let other = workspace("remote", "a");
    let selector = Selector::layout(key.clone());
    let layout = full_layout();
    doc.reduce(Patch::Layout {
        workspace: key.clone(),
        epoch: LayoutEpoch(0),
        expected: Revision(0),
        layout: layout.clone(),
    })
    .unwrap();
    for n in 1..=3 {
        let workspace = if n < 3 { key.clone() } else { other.clone() };
        doc.reduce(Patch::Navigate {
            window: WindowId(id(n)),
            expected: Revision(0),
            workspace: Some(workspace),
        })
        .unwrap();
    }
    let clear = Patch::ClearWorkspaceReferences {
        workspace: key.clone(),
        epoch: LayoutEpoch(0),
    };
    assert_eq!(doc.reduce(clear.clone()).unwrap().len(), 3);
    let row = read(&doc, &selector);
    assert!(row.value.cleared);
    assert_eq!(row.value.layout.regions, layout.regions);
    assert_eq!(
        row.value.layout.expanded_directories,
        layout.expanded_directories
    );
    assert_eq!(row.value.layout.inspector_page, layout.inspector_page);
    assert!(row.value.layout.parked.is_empty());
    let PaneTree::Split {
        id,
        axis,
        first_share,
        first,
        second,
    } = &row.value.layout.panes
    else {
        panic!("split lost");
    };
    assert_eq!(
        (*id, *axis, *first_share),
        (SplitId(NonZeroU64::MIN), SplitAxis::Horizontal, 625)
    );
    for pane in [first, second] {
        assert!(
            matches!(pane.as_ref(), PaneTree::Pane { tabs, selected: None, .. } if tabs.is_empty())
        );
    }
    for n in 1..=2 {
        assert_eq!(
            read(&doc, &Selector::navigation(WindowId(self::id(n)))),
            Versioned {
                revision: row.revision,
                value: Navigation::default()
            }
        );
    }
    assert_eq!(
        read(&doc, &Selector::navigation(WindowId(self::id(3))))
            .value
            .workspace,
        Some(other)
    );
    assert_eq!(
        doc.reduce(clear.clone()).unwrap_err().code,
        ErrorCode::StaleGeneration
    );
    assert!(
        doc.reduce(Patch::ClearWorkspaceReferences {
            workspace: key.clone(),
            epoch: row.value.epoch
        })
        .unwrap()
        .is_empty()
    );
    assert_eq!(
        doc.reduce(layout_patch(&key, &row, 400)).unwrap_err().code,
        ErrorCode::StaleGeneration
    );
    doc.reduce(Patch::EnableWorkspaceLayout {
        workspace: key.clone(),
        epoch: row.value.epoch,
    })
    .unwrap();
    let restored = read(&doc, &selector);
    assert!(!restored.value.cleared);
    assert_eq!(restored.value.layout, row.value.layout);
    assert_eq!(
        doc.reduce(clear).unwrap_err().code,
        ErrorCode::StaleGeneration
    );
    let delayed = Patch::Layout {
        workspace: key,
        epoch: LayoutEpoch(0),
        expected: restored.revision,
        layout,
    };
    assert_eq!(
        doc.reduce(delayed).unwrap_err().code,
        ErrorCode::StaleGeneration
    );
    doc.validate().unwrap();
}

#[test]
fn file_view_state_is_workspace_and_file_scoped_bounded_and_validated() {
    let mut doc = Document::default();
    let a = workspace("local", "a");
    let b = workspace("local", "b");
    let file_a = file("src/lib.rs");
    let file_b = file("notes.md");
    let state = FileViewState {
        mode: FileViewMode::Preview,
        source_scroll: ScrollOffset::new(12.0, 480.0),
        preview_scroll: ScrollOffset::new(0.0, 120.5),
    };
    let patch = Patch::FileView {
        workspace: a.clone(),
        file: file_a.clone(),
        state: state.clone(),
    };
    doc.reduce(patch.clone()).unwrap();
    let selector = Selector::file_views(a.clone());
    let stored = read(&doc, &selector);
    assert_eq!(stored.value.files.get(&file_a), Some(&state));
    assert_eq!(
        read(&doc, &Selector::file_views(b.clone())).value,
        FileViews::default()
    );
    let revision = doc.revision;
    assert!(doc.reduce(patch).unwrap().is_empty());
    assert_eq!(doc.revision, revision);

    doc.reduce(Patch::FileView {
        workspace: a.clone(),
        file: file_b.clone(),
        state: FileViewState {
            mode: FileViewMode::Source,
            source_scroll: ScrollOffset::new(4.0, 90.0),
            preview_scroll: ScrollOffset::default(),
        },
    })
    .unwrap();
    assert_eq!(read(&doc, &selector).value.files.len(), 2);

    for invalid in [
        FileViewState {
            source_scroll: ScrollOffset {
                x: -1.0,
                ..Default::default()
            },
            ..state.clone()
        },
        FileViewState {
            preview_scroll: ScrollOffset {
                y: f32::NAN,
                ..Default::default()
            },
            ..state.clone()
        },
    ] {
        let before = read(&doc, &selector);
        assert_eq!(
            doc.reduce(Patch::FileView {
                workspace: a.clone(),
                file: file_a.clone(),
                state: invalid,
            })
            .unwrap_err()
            .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(read(&doc, &selector), before);
    }

    for index in 0..MAX_FILE_VIEWS {
        doc.reduce(Patch::FileView {
            workspace: a.clone(),
            file: file(&format!("batch/{index:04}.txt")),
            state: FileViewState::default(),
        })
        .unwrap();
    }
    let stored = read(&doc, &selector).value;
    assert_eq!(stored.files.len(), MAX_FILE_VIEWS);
    assert!(stored.files.contains_key(&file_a));
    doc.validate().unwrap();
}

#[test]
fn workspace_disclosure_and_inspector_merge_independently_and_reject_archived_epoch() {
    let mut doc = Document::default();
    let a = workspace("local", "a");
    let b = workspace("local", "b");
    let epoch = LayoutEpoch(0);
    let choice = Patch::Inspector {
        workspace: a.clone(),
        epoch,
        page: InspectorPage::Git,
        visible: Some(false),
    };
    let directories = |opened, closed| Patch::Disclosure {
        workspace: a.clone(),
        epoch,
        opened,
        closed,
    };
    doc.reduce(directories(vec![file("src/nested"), file("src")], vec![]))
        .unwrap();
    doc.reduce(choice.clone()).unwrap();
    doc.reduce(directories(vec![], vec![file("src")])).unwrap();
    let selector = Selector::layout(a.clone());
    let stored = read(&doc, &selector).value.layout;
    assert_eq!(stored.expanded_directories, vec![file("src/nested")]);
    assert_eq!(stored.inspector_page, InspectorPage::Git);
    assert!(
        !stored
            .regions
            .iter()
            .find(|r| r.id == RegionId::Inspector)
            .unwrap()
            .visible
    );
    assert_eq!(
        read(&doc, &Selector::layout(b)).value.layout,
        WorkspaceLayout::default()
    );
    doc.reduce(Patch::Inspector {
        workspace: a.clone(),
        epoch,
        page: InspectorPage::Files,
        visible: None,
    })
    .unwrap();
    assert!(
        !read(&doc, &selector)
            .value
            .layout
            .regions
            .iter()
            .find(|r| r.id == RegionId::Inspector)
            .unwrap()
            .visible
    );
    doc.reduce(Patch::ClearWorkspaceReferences {
        workspace: a.clone(),
        epoch,
    })
    .unwrap();
    assert!(doc.reduce(choice).is_err());
    assert!(doc.reduce(directories(vec![file("src")], vec![])).is_err());
}

#[test]
fn project_order_validates_anchors_and_appends_new_members_without_reordering_survivors() {
    let mut doc = Document::default();
    let p = project("/p");
    let q = project("/q");
    let a = workspace("local", "a");
    let b = workspace("local", "b");
    let c = workspace("local", "c");
    let other_project = workspace("local", "q");
    let foreign = workspace("remote", "b");
    let order = |project: &ProjectKey, expected, intent| Patch::Order {
        project: project.clone(),
        expected,
        intent,
    };
    let reconcile = |members| ProjectOrderIntent::Reconcile { members };
    doc.reduce(order(
        &p,
        Revision(0),
        reconcile(vec![a.clone(), b.clone()]),
    ))
    .unwrap();
    doc.reduce(order(
        &q,
        Revision(0),
        reconcile(vec![other_project.clone()]),
    ))
    .unwrap();
    let selector = Selector::order(p.clone());
    let original = read(&doc, &selector);
    let moved = |before, visible| ProjectOrderIntent::Move {
        moved: b.clone(),
        before: Some(before),
        visible,
    };
    for invalid in [
        moved(foreign.clone(), vec![b.clone(), foreign]),
        moved(other_project.clone(), vec![b.clone(), other_project]),
        moved(a.clone(), vec![b.clone()]),
    ] {
        assert!(doc.reduce(order(&p, original.revision, invalid)).is_err());
        assert_eq!(read(&doc, &selector), original);
    }
    let patch = order(
        &p,
        original.revision,
        moved(a.clone(), vec![a.clone(), b.clone()]),
    );
    doc.reduce(patch.clone()).unwrap();
    assert_eq!(doc.reduce(patch).unwrap_err().code, ErrorCode::Conflict);
    doc.reduce(order(
        &p,
        read(&doc, &selector).revision,
        reconcile(vec![c.clone(), a.clone(), b.clone()]),
    ))
    .unwrap();
    assert_eq!(
        read(&doc, &selector).value.workspaces,
        vec![b.workspace, a.workspace, c.workspace]
    );
    assert_eq!(read(&doc, &Selector::order(q)).revision, Revision(2));
}

#[test]
fn project_list_order_validates_anchors_preserves_survivors_and_persists() {
    let mut doc = Document::default();
    let local = BackendId::parse("local").unwrap();
    let remote = BackendId::parse("remote").unwrap();
    let p_a = project("/a");
    let p_b = project("/b");
    let p_c = project("/c");
    let foreign = ProjectKey {
        backend: remote.clone(),
        project: p_b.project.clone(),
    };
    let patch = |backend: &BackendId, expected, intent| Patch::ProjectOrder {
        backend: backend.clone(),
        expected,
        intent,
    };
    doc.reduce(patch(
        &local,
        Revision(0),
        ProjectListOrderIntent::Reconcile {
            members: vec![p_a.clone(), p_b.clone()],
        },
    ))
    .unwrap();
    doc.reduce(patch(
        &remote,
        Revision(0),
        ProjectListOrderIntent::Reconcile {
            members: vec![foreign.clone()],
        },
    ))
    .unwrap();
    let selector = Selector::project_order(local.clone());
    let original = read(&doc, &selector);
    for invalid in [
        ProjectListOrderIntent::Move {
            moved: p_b.clone(),
            before: Some(foreign.clone()),
            visible: vec![p_b.clone(), foreign],
        },
        ProjectListOrderIntent::Move {
            moved: p_b.clone(),
            before: Some(p_a.clone()),
            visible: vec![p_b.clone()],
        },
    ] {
        assert!(
            doc.reduce(patch(&local, original.revision, invalid))
                .is_err()
        );
        assert_eq!(read(&doc, &selector), original);
    }
    let move_patch = patch(
        &local,
        original.revision,
        ProjectListOrderIntent::Move {
            moved: p_b.clone(),
            before: Some(p_a.clone()),
            visible: vec![p_a.clone(), p_b.clone()],
        },
    );
    doc.reduce(move_patch.clone()).unwrap();
    assert_eq!(
        doc.reduce(move_patch).unwrap_err().code,
        ErrorCode::Conflict
    );
    doc.reduce(patch(
        &local,
        read(&doc, &selector).revision,
        ProjectListOrderIntent::Reconcile {
            members: vec![p_c.clone(), p_a.clone(), p_b.clone()],
        },
    ))
    .unwrap();
    assert_eq!(
        read(&doc, &selector).value.projects,
        vec![
            p_b.project.clone(),
            p_a.project.clone(),
            p_c.project.clone()
        ]
    );
    assert_eq!(
        read(&doc, &Selector::project_order(remote)).revision,
        Revision(2)
    );

    // Existing schema-2 documents written without `projectOrder` or `fileViews` still deserialize cleanly.
    let mut legacy_v2 = serde_json::to_value(&doc).unwrap();
    legacy_v2.as_object_mut().unwrap().remove("projectOrder");
    legacy_v2.as_object_mut().unwrap().remove("fileViews");
    let decoded: Document = serde_json::from_value(legacy_v2).unwrap();
    decoded.validate().unwrap();
    assert!(read(&decoded, &selector).value.projects.is_empty());
}

#[cfg(unix)]
mod disk {
    use std::{fs, os::unix::fs::PermissionsExt, sync::mpsc, thread, time::Instant};

    use super::*;

    fn open_after_close(path: &Path) -> ClientStore {
        let start = Instant::now();
        loop {
            match ClientStore::open_on(path, super::runtime()) {
                Ok(store) => return store,
                Err(error) if error.code == ErrorCode::Busy && start.elapsed() < WAIT => {
                    thread::sleep(Duration::from_millis(1))
                }
                Err(error) => panic!("open after close: {error}"),
            }
        }
    }

    #[test]
    fn fresh_schema_ignores_legacy_and_round_trips_all_presentation_keys() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("client-state-v4.json");
        fs::write(&legacy, b"untouched legacy input").unwrap();
        let store = ClientStore::open_on(dir.path(), super::runtime()).unwrap();
        assert_eq!(
            ClientStore::open_on(dir.path(), super::runtime())
                .err()
                .unwrap()
                .code,
            ErrorCode::Busy
        );
        let key = workspace("local", "a");
        let layouts = Selector::layout(key.clone());
        let nav = Selector::navigation(WindowId(id(8)));
        let projects = Selector::order(project("/p"));
        let project_list = Selector::project_order(BackendId::parse("local").unwrap());
        let (settings, mut watch) = store.watch(Selector::settings());
        assert_eq!(settings, Versioned::default());
        store
            .submit(Patch::Layout {
                workspace: key.clone(),
                expected: Revision(0),
                epoch: LayoutEpoch(0),
                layout: full_layout(),
            })
            .unwrap();
        store
            .submit(Patch::Order {
                project: project("/p"),
                expected: Revision(0),
                intent: ProjectOrderIntent::Reconcile {
                    members: vec![key.clone()],
                },
            })
            .unwrap();
        store
            .submit(Patch::ProjectOrder {
                backend: BackendId::parse("local").unwrap(),
                expected: Revision(0),
                intent: ProjectListOrderIntent::Move {
                    moved: project("/b"),
                    before: Some(project("/a")),
                    visible: vec![project("/a"), project("/b")],
                },
            })
            .unwrap();
        store
            .submit(Patch::Navigate {
                window: WindowId(id(8)),
                expected: Revision(0),
                workspace: Some(key),
            })
            .unwrap();
        assert_eq!(watch.try_changed(), Ok(None));
        store
            .submit(Patch::Settings(SettingsPatch::Appearance(
                AppearancePreference::Dark,
            )))
            .unwrap();
        store
            .submit(Patch::Settings(SettingsPatch::ThemePreset(
                ThemePreset::Rose,
            )))
            .unwrap();
        let settings = watch.recv_timeout(WAIT).unwrap();
        assert_eq!(settings.value.appearance, AppearancePreference::Dark);
        assert_eq!(settings.value.theme_preset, ThemePreset::Rose);
        assert!(matches!(store.flush(WAIT), FlushOutcome::Durable { .. }));
        let wanted = (
            store.read(&layouts),
            store.read(&nav),
            store.read(&projects),
            store.read(&project_list),
        );
        drop(store);
        assert_eq!(
            watch.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        let restored = open_after_close(dir.path());
        assert_eq!(
            (
                restored.read(&layouts),
                restored.read(&nav),
                restored.read(&projects),
                restored.read(&project_list),
            ),
            wanted
        );
        assert_eq!(restored.read(&Selector::settings()), settings);
        assert!(!restored.save_status().is_dirty());
        assert_eq!(fs::read(legacy).unwrap(), b"untouched legacy input");
    }

    #[test]
    fn untouched_legacy_default_settings_load_without_losing_navigation_or_order() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("client-presentation");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let path = root.join("presentation.json");

        let backend = BackendId::parse("local").unwrap();
        let key = workspace("local", "a");
        let p_a = project("/a");
        let p_b = project("/b");
        let mut doc = Document::default();
        doc.reduce(Patch::Navigate {
            window: WindowId(id(1)),
            expected: Revision(0),
            workspace: Some(key.clone()),
        })
        .unwrap();
        doc.reduce(Patch::Order {
            project: p_a.clone(),
            expected: Revision(0),
            intent: ProjectOrderIntent::Reconcile {
                members: vec![key.clone()],
            },
        })
        .unwrap();
        doc.reduce(Patch::ProjectOrder {
            backend: backend.clone(),
            expected: Revision(0),
            intent: ProjectListOrderIntent::Move {
                moved: p_b.clone(),
                before: Some(p_a.clone()),
                visible: vec![p_a.clone(), p_b.clone()],
            },
        })
        .unwrap();
        let mut raw = serde_json::to_value(&doc).unwrap();
        assert_eq!(raw["settings"]["revision"], 0);
        raw["settings"]["value"]["themePreset"] = "teal".into();
        let bytes = serde_json::to_vec(&raw).unwrap();
        fs::write(&path, &bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        let store = ClientStore::open_on(dir.path(), super::runtime()).unwrap();
        assert_eq!(store.read(&Selector::settings()), Versioned::default());
        assert_eq!(
            store
                .read(&Selector::navigation(WindowId(id(1))))
                .value
                .workspace,
            Some(key.clone())
        );
        assert_eq!(
            store.read(&Selector::order(p_a.clone())).value.workspaces,
            vec![key.workspace]
        );
        assert_eq!(
            store.read(&Selector::project_order(backend)).value.projects,
            vec![p_b.project, p_a.project]
        );
    }

    #[test]
    fn file_view_state_round_trips_through_the_private_presentation_document() {
        let dir = tempfile::tempdir().unwrap();
        let store = ClientStore::open_on(dir.path(), super::runtime()).unwrap();
        let key = workspace("local", "a");
        let file = file("notes.md");
        let selector = Selector::file_views(key.clone());
        let state = FileViewState {
            mode: FileViewMode::Preview,
            source_scroll: ScrollOffset::new(12.0, 480.0),
            preview_scroll: ScrollOffset::new(0.0, 120.5),
        };
        store
            .submit(Patch::FileView {
                workspace: key.clone(),
                file: file.clone(),
                state: state.clone(),
            })
            .unwrap();
        assert!(matches!(store.flush(WAIT), FlushOutcome::Durable { .. }));
        let wanted = store.read(&selector);
        assert_eq!(wanted.value.files.get(&file), Some(&state));
        drop(store);
        let restored = open_after_close(dir.path());
        assert_eq!(restored.read(&selector), wanted);
        assert!(!restored.save_status().is_dirty());
    }

    #[test]
    fn write_failure_preserves_last_durable_bytes_until_retry() {
        let dir = tempfile::tempdir().unwrap();
        let store = ClientStore::open_on(dir.path(), super::runtime()).unwrap();
        let first = store
            .submit(Patch::Settings(SettingsPatch::Appearance(
                AppearancePreference::Dark,
            )))
            .unwrap();
        assert!(matches!(first.wait(WAIT), FlushOutcome::Durable { .. }));
        let root = dir.path().join("client-presentation");
        let document = root.join("presentation.json");
        let temporary = root.join(".presentation.tmp");
        let durable_bytes = fs::read(&document).unwrap();
        fs::create_dir(&temporary).unwrap();
        let second = store
            .submit(Patch::Settings(SettingsPatch::Appearance(
                AppearancePreference::Light,
            )))
            .unwrap();
        assert!(matches!(second.wait(WAIT), FlushOutcome::Failed(_)));
        assert_eq!(fs::read(&document).unwrap(), durable_bytes);
        assert_eq!(
            store.read(&Selector::settings()).value.appearance,
            AppearancePreference::Light
        );
        assert!(store.save_status().is_dirty());
        fs::remove_dir(temporary).unwrap();
        assert_eq!(
            store.retry().wait(WAIT),
            FlushOutcome::Durable {
                through: second.accepted_revision()
            }
        );
        drop(store);
        let restored = open_after_close(dir.path());
        assert_eq!(
            restored.read(&Selector::settings()).value.appearance,
            AppearancePreference::Light
        );
    }

    #[test]
    fn corrupt_foreign_or_duplicate_key_documents_fail_closed_without_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("client-presentation");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let path = root.join("presentation.json");
        let mut doc = Document::default();
        doc.reduce(Patch::Navigate {
            window: WindowId(id(8)),
            expected: Revision(0),
            workspace: None,
        })
        .unwrap();
        let mut foreign = serde_json::to_value(&doc).unwrap();
        foreign["schema"] = 1.into();
        let mut duplicate = serde_json::to_value(doc).unwrap();
        let rows = duplicate["navigation"].as_array_mut().unwrap();
        rows.push(rows[0].clone());
        for (bytes, expected) in [
            (b"garbled input".to_vec(), ErrorCode::ReadFailed),
            (
                serde_json::to_vec(&foreign).unwrap(),
                ErrorCode::Unsupported,
            ),
            (
                serde_json::to_vec(&duplicate).unwrap(),
                ErrorCode::ReadFailed,
            ),
        ] {
            fs::write(&path, &bytes).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(
                ClientStore::open_on(dir.path(), super::runtime())
                    .err()
                    .unwrap()
                    .code,
                expected
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
}
