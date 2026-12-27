//! Modern presentation projections without changing the editor actor.
use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use morino_domain::{
    files::{EditableText, FileFingerprint, FileImage, FileOperationError, FileSaveRequest},
    settings::locale::SupportedLocale,
    workspace::{WorkspaceFileId, WorkspaceId},
};
use morino_plugin_sdk::i18n::I18n;
use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, element::Root};
use tokio::runtime::Builder;

use super::*;
use crate::{
    editor::{source::SourceFiles, tests::Drafts},
    style::dimension::FILE_MODE_INSET_Y,
    view::editor::FileHeaderState,
};

thread_local! {
    static EDITOR: RefCell<Option<Editor>> = const { RefCell::new(None) };
}

#[component]
fn PreviewFixture() -> impl IntoElement {
    retained_fixture()
}

#[component]
fn BodyFixture() -> impl IntoElement {
    let editor = EDITOR.with(|slot| slot.borrow().clone().unwrap());
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    )
    .read_only();
    editor_body(
        Rc::new(move || Some(editor.clone())),
        None,
        computed(|| true),
        signal(false),
        copy,
    )
}

fn retained_fixture() -> impl IntoElement {
    let editor = EDITOR.with(|slot| slot.borrow().clone().unwrap());
    let snapshot = signal(editor.view());
    let owner = signal(Some(editor));
    let composing = signal(false);
    let custody = CompositionPin::new(composing);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    )
    .read_only();
    each(
        move || snapshot.get().documents,
        |row| (row.workspace.clone(), row.file.clone(), row.incarnation),
        move |row, _| {
            document_surface(
                row,
                owner,
                snapshot,
                custody.clone(),
                signal_with(None, SignalEquals::Never),
                copy,
                false,
            )
        },
    )
}

fn collect_labels(core: &mut Core<ApproxTextEngine>, labels: &mut HashMap<NodeId, String>) {
    if let Some(batch) = core.commit() {
        for item in batch.items {
            match item {
                MountItem::ViewProps { id, props } => {
                    if let Some(label) = props.accessibility.label {
                        labels.insert(id, label.to_string());
                    }
                }
                MountItem::AccessibilityLabel {
                    id,
                    label: Some(label),
                } => {
                    labels.insert(id, label.to_string());
                }
                MountItem::Delete { id } => {
                    labels.remove(&id);
                }
                _ => {}
            }
        }
    }
}

fn target(labels: &HashMap<NodeId, String>, label: &str) -> NodeId {
    *labels
        .iter()
        .find(|(_, name)| name.as_str() == label)
        .unwrap()
        .0
}

#[derive(Default)]
struct MountedLayout {
    labels: HashMap<NodeId, String>,
    test_ids: HashMap<NodeId, String>,
    text: HashMap<NodeId, String>,
    frames: HashMap<NodeId, nsh_core::Bounds<Points>>,
    parents: HashMap<NodeId, NodeId>,
    disabled: HashMap<NodeId, bool>,
}

impl MountedLayout {
    fn collect(&mut self, core: &mut Core<ApproxTextEngine>) {
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        self.disabled.insert(id, props.accessibility.state.disabled);
                        if let Some(test_id) = props.test_id {
                            self.test_ids.insert(id, test_id.to_string());
                        }
                        if let Some(label) = props.accessibility.label {
                            self.labels.insert(id, label.to_string());
                        }
                    }
                    MountItem::AccessibilityLabel {
                        id,
                        label: Some(label),
                    } => {
                        self.labels.insert(id, label.to_string());
                    }
                    MountItem::Text { id, text, .. } => {
                        self.text.insert(id, text.text.clone());
                    }
                    MountItem::Frame { id, frame } => {
                        self.frames.insert(id, frame);
                    }
                    MountItem::Insert { parent, child, .. } => {
                        self.parents.insert(child, parent);
                    }
                    MountItem::Remove { id } => {
                        self.parents.remove(&id);
                    }
                    MountItem::Delete { id } => {
                        self.labels.remove(&id);
                        self.test_ids.remove(&id);
                        self.text.remove(&id);
                        self.frames.remove(&id);
                        self.parents.remove(&id);
                        self.disabled.remove(&id);
                    }
                    _ => {}
                }
            }
        }
    }

    fn rect(&self, id: NodeId) -> (f32, f32, f32, f32) {
        let frame = self.frames[&id];
        let (mut x, mut y) = (frame.origin.x.0, frame.origin.y.0);
        let mut current = id;
        while let Some(parent) = self.parents.get(&current) {
            if let Some(frame) = self.frames.get(parent) {
                x += frame.origin.x.0;
                y += frame.origin.y.0;
            }
            current = *parent;
        }
        (x, y, frame.size.width.0, frame.size.height.0)
    }

    fn metadata(&self) -> (NodeId, &str) {
        let values: Vec<_> = self
            .text
            .iter()
            .filter(|(_, text)| text.contains("UTF-8"))
            .collect();
        assert_eq!(
            values.len(),
            1,
            "metadata must appear once, without a footer"
        );
        (*values[0].0, values[0].1)
    }
}

#[test]
fn modern_header_is_compact_with_left_metadata_and_right_actions() {
    for path in ["notes.md", "canonical.rs"] {
        let (editor, _) = crate::editor::tests::mounted_editor_for(path);
        EDITOR.with(|slot| *slot.borrow_mut() = Some(editor));
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.0), Points(700.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<BodyFixture>(|| ()));
        let mut mounted = MountedLayout::default();
        for width in [900.0, 280.0, 600.0] {
            core.set_viewport(nsh_core::Size::new(Points(width), Points(700.0)));
            mounted.collect(&mut core);
            let (metadata, value) = mounted.metadata();
            assert_eq!(value, "Plain Text · UTF-8 · Editable source");
            let (mx, my, mw, _) = mounted.rect(metadata);
            let save = target(&mounted.labels, "Save file");
            let check = target(&mounted.labels, "Check disk");
            let (sx, sy, sw, sh) = mounted.rect(save);
            let (cx, cy, cw, _) = mounted.rect(check);
            assert!((mx - crate::style::dimension::FILE_MODE_INSET_X).abs() < 0.1);
            assert!(mx + mw <= sx && sx + sw <= cx);
            assert!(my < sy + sh && (sy - cy).abs() < 0.1);
            assert!(mounted.disabled[&save]);
            assert!(!mounted.disabled[&check]);
            let input = target(&mounted.labels, &format!("File contents {path}"));
            // The native input's mount node is inside the expanding source
            // host; the host, not its intrinsic text frame, fills the body.
            let (_, iy, _, ih) = mounted.rect(mounted.parents[&input]);
            let header_height = dimension::CONTROL_HEIGHT + 2.0 * FILE_MODE_INSET_Y;
            assert!((iy - header_height).abs() < 0.1, "header height: {iy}");
            assert!((iy + ih - 700.0).abs() < 0.1, "no footer below source host");
            if path.ends_with(".md") {
                let toggle = target(&mounted.labels, "Preview");
                let (tx, ty, tw, _) = mounted.rect(toggle);
                assert!(cx + cw <= tx);
                assert!((ty - sy).abs() < 0.1);
                assert!((tx + tw + crate::style::dimension::FILE_MODE_INSET_X - width).abs() < 0.1);
                assert!(!mounted.disabled[&toggle]);
            } else {
                assert!((cx + cw + crate::style::dimension::FILE_MODE_INSET_X - width).abs() < 0.1);
            }
        }
        if path.ends_with(".md") {
            for (label, expected) in [
                ("Preview", "Plain Text · UTF-8"),
                ("Source", "Plain Text · UTF-8 · Editable source"),
            ] {
                assert!(core.component_event(
                    target(&mounted.labels, label),
                    EventKind::Press,
                    &EventPayload::None,
                ));
                mounted.collect(&mut core);
                let (metadata, value) = mounted.metadata();
                assert_eq!(value, expected);
                assert!(mounted.rect(metadata).1 < dimension::CONTROL_HEIGHT);
            }
        }
        drop(core);
        EDITOR.with(|slot| slot.borrow_mut().take());
    }
}

#[test]
fn unavailable_source_mounts_only_a_centered_retry_until_the_read_succeeds() {
    use crate::editor::tests::{editor_with_scripted_loads, wait};

    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _clock = clock.enter();
    let (editor, loads) = editor_with_scripted_loads("notes.md");
    let incarnation = wait(&editor, |view| {
        view.documents.first().is_some_and(|doc| doc.loading)
    })
    .documents[0]
        .incarnation;
    EDITOR.with(|slot| *slot.borrow_mut() = Some(editor.clone()));
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.0), Points(700.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<BodyFixture>(|| ()));
    let mut mounted = MountedLayout::default();
    let refresh = |core: &mut Core<_>, mounted: &mut MountedLayout| {
        core.run_component_tasks();
        clock.advance_to(core.next_task_timer().expect("editor refresh timer"));
        core.run_component_tasks();
        mounted.collect(core);
    };
    let no_file_chrome = |mounted: &MountedLayout| {
        assert!(!mounted.text.values().any(|value| value.contains("UTF-8")));
        assert!(!mounted.labels.values().any(|value| matches!(
            value.as_str(),
            "Save file" | "Check disk" | "Preview" | "Recreate file" | "File contents notes.md"
        )));
    };
    mounted.collect(&mut core);
    no_file_chrome(&mounted);
    assert!(mounted.text.values().any(|value| value == "Loading"));

    for (failure, title) in [
        (FileOperationError::Missing, "Source file not found"),
        (
            FileOperationError::ReadFailed("scripted I/O failure".into()),
            "Could not read the source file",
        ),
    ] {
        loads.send(Err(failure)).unwrap();
        wait(&editor, |view| !view.documents[0].loading);
        refresh(&mut core, &mut mounted);
        no_file_chrome(&mounted);
        let notice = *mounted
            .text
            .iter()
            .find(|(_, value)| *value == title)
            .unwrap()
            .0;
        let retry = target(&mounted.labels, "Retry open");
        let (x, y, w, _) = mounted.rect(notice);
        let (bx, _, bw, _) = mounted.rect(retry);
        let (_, bottom, _, height) = mounted.rect(retry);
        assert!((x + w / 2.0 - 450.0).abs() < 0.1);
        // The retry button's odd content width centers on a half point.
        assert!((bx + bw / 2.0 - 450.0).abs() < 0.6);
        assert!(((y + bottom + height) / 2.0 - 350.0).abs() < 0.1);
        assert!(!mounted.disabled[&retry]);
        assert!(core.component_event(retry, EventKind::Press, &EventPayload::None));
        wait(&editor, |view| view.documents[0].loading);
        refresh(&mut core, &mut mounted);
        no_file_chrome(&mounted);
        assert!(!mounted.labels.values().any(|value| value == "Retry open"));
    }

    loads.send(Ok("# Recovered source")).unwrap();
    let loaded = wait(&editor, |view| view.documents[0].loaded);
    assert_eq!(loaded.documents[0].incarnation, incarnation);
    assert_eq!(loaded.documents[0].text, "# Recovered source");
    refresh(&mut core, &mut mounted);
    assert_eq!(mounted.metadata().1, "Plain Text · UTF-8 · Editable source");
    target(&mounted.labels, "File contents notes.md");
    assert!(!mounted.text.values().any(|value| value == "Loading"));
    drop(core);
    EDITOR.with(|slot| slot.borrow_mut().take());
}

#[test]
fn source_preview_round_trip_keeps_native_input_and_pending_text() {
    preview_round_trip(false);
}

#[test]
fn modern_body_round_trip_keeps_native_input_and_pending_text() {
    preview_round_trip(true);
}

fn preview_round_trip(modern: bool) {
    let (editor, _) = crate::editor::tests::mounted_editor_for("notes.md");
    EDITOR.with(|slot| *slot.borrow_mut() = Some(editor.clone()));
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.0), Points(700.0)),
    );
    core.set_components(nsh_base::registry());
    if modern {
        core.mount_root(&Root::new::<BodyFixture>(|| ()));
    } else {
        core.mount_root(&Root::new::<PreviewFixture>(|| ()));
    }
    let mut labels = HashMap::new();
    collect_labels(&mut core, &mut labels);
    let input = target(&labels, "File contents notes.md");
    let text = "# 中文 pending heading\n";
    core.input_changed(input, text, 1);
    assert!(core.component_event(
        input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: text.into(),
            count: 1
        }
    ));
    collect_labels(&mut core, &mut labels);
    for mode in ["Preview", "Source", "Preview", "Source"] {
        assert!(core.component_event(target(&labels, mode), EventKind::Press, &EventPayload::None));
        collect_labels(&mut core, &mut labels);
        assert_eq!(target(&labels, "File contents notes.md"), input);
    }
    // The tab carries the close affordance and the editor owns its own
    // composition, so the row's only remaining job is its text and identity.
    crate::editor::tests::wait(&editor, |view| view.documents[0].text == text);
    EDITOR.with(|slot| slot.borrow_mut().take());
}

#[test]
fn ordinary_source_files_do_not_advertise_a_rendered_preview() {
    for modern in [false, true] {
        for path in ["canonical.rs", "notes.txt", "data.json"] {
            let (editor, _) = crate::editor::tests::mounted_editor_for(path);
            EDITOR.with(|slot| *slot.borrow_mut() = Some(editor));
            let mut core = Core::new(
                ApproxTextEngine,
                nsh_core::Size::new(Points(900.0), Points(700.0)),
            );
            core.set_components(nsh_base::registry());
            if modern {
                core.mount_root(&Root::new::<BodyFixture>(|| ()));
            } else {
                core.mount_root(&Root::new::<PreviewFixture>(|| ()));
            }
            let mut labels = HashMap::new();
            collect_labels(&mut core, &mut labels);
            assert!(
                labels
                    .values()
                    .any(|label| label == &format!("File contents {path}"))
            );
            assert!(
                labels
                    .values()
                    .all(|label| label != "Preview" && label != "Source"),
                "{path} must expose normal source editing, not a generic preview switch: {labels:?}"
            );
            drop(core);
            EDITOR.with(|slot| slot.borrow_mut().take());
        }
    }
}

#[test]
fn tab_label_projects_only_the_active_canonical_document() {
    let (editor, _) = crate::editor::tests::mounted_editor();
    let mut snapshot = editor.view();
    assert_eq!(
        body::file_tab_label(&snapshot),
        Some(FileTabLabel {
            name: "canonical.rs".into(),
            directory: String::new(),
            dirty: false,
        })
    );
    snapshot.documents[0].file = WorkspaceFileId::new("src/路径.rs").unwrap();
    snapshot.active = Some(snapshot.documents[0].file.clone());
    snapshot.documents[0].dirty = true;
    assert_eq!(
        body::file_tab_label(&snapshot),
        Some(FileTabLabel {
            name: "路径.rs".into(),
            directory: "src".into(),
            dirty: true,
        })
    );
    snapshot.active = None;
    assert_eq!(body::file_tab_label(&snapshot), None);
}

#[test]
fn preview_mode_follows_file_kind_and_the_accepted_syntax_detection() {
    assert!(preview_for(Path::new("notes.MD"), false) == PreviewKind::Markdown);
    assert!(preview_for(Path::new("docs/readme.markdown"), true) == PreviewKind::Markdown);
    assert!(preview_for(Path::new("src/main.rs"), true) == PreviewKind::Code);
    assert!(preview_for(Path::new("unknown.txt"), false) == PreviewKind::Plain);
}

#[test]
fn localized_status_prioritizes_in_flight_and_decision_states() {
    let (editor, _) = crate::editor::tests::mounted_editor();
    let mut document = editor.view().documents[0].clone();
    assert_eq!(
        status_key(&document, false),
        crate::i18n::FilesMessage::FileStatusSaved
    );
    assert_eq!(
        status_key(&document, true),
        crate::i18n::FilesMessage::FileStatusDirty
    );
    document.dirty = true;
    document.conflict = true;
    assert_eq!(
        status_key(&document, true),
        crate::i18n::FilesMessage::FileStatusConflict
    );
    document.saving = true;
    assert_eq!(
        status_key(&document, true),
        crate::i18n::FilesMessage::FileStatusSaving
    );
    document.saving = false;
    document.conflict = false;
    document.deleted = true;
    assert_eq!(
        status_key(&document, true),
        crate::i18n::FilesMessage::FileStatusDeleted
    );
    document.deleted = false;
    document.error = Some("scripted source failure".into());
    assert_eq!(
        status_key(&document, false),
        crate::i18n::FilesMessage::FileStatusFailed
    );
    document.error = None;
    document.dirty = false;
    document.editable = false;
    assert_eq!(
        status_key(&document, false),
        crate::i18n::FilesMessage::FileSourceReadOnly
    );
}

#[test]
fn image_document_mounts_image_tab_surface_instead_of_text_editor() {
    use std::sync::{Arc, atomic::AtomicU64};

    use morino_store::files::WorkspaceService;

    struct PngSource {
        dir: PathBuf,
        workspace: WorkspaceId,
        file: WorkspaceFileId,
    }
    impl Drop for PngSource {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    impl SourceFiles for PngSource {
        fn resolve(&self, _file: WorkspaceFileId) -> Result<WorkspaceFileId, String> {
            Ok(self.file.clone())
        }
        fn load(&self, _file: &WorkspaceFileId) -> Result<EditableText, FileOperationError> {
            Err(FileOperationError::Binary)
        }
        fn load_image(&self, _file: &WorkspaceFileId) -> Result<FileImage, FileOperationError> {
            let service =
                WorkspaceService::for_workspace(&self.dir, self.workspace.clone()).unwrap();
            service.load_image(&self.workspace, &self.file)
        }
        fn save(&self, _request: FileSaveRequest) -> Result<FileFingerprint, FileOperationError> {
            Err(FileOperationError::Denied)
        }
        fn stat(&self, _file: &WorkspaceFileId) -> Result<FileFingerprint, FileOperationError> {
            Err(FileOperationError::Denied)
        }
    }

    let scope = crate::editor::tests::scope();
    let dir = std::env::temp_dir().join(format!(
        "morino-ui-files-view-img-{}",
        scope.workspace.workspace
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = WorkspaceFileId::new("diagram.png").unwrap();
    std::fs::write(dir.join(file.as_path()), b"png-fixture-bytes").unwrap();

    let editor = Editor::start(
        scope.clone(),
        Arc::new(PngSource {
            dir,
            workspace: scope.workspace.workspace.clone(),
            file: file.clone(),
        }),
        Arc::new(Drafts::default()),
        Arc::new(AtomicU64::new(1)),
    )
    .unwrap();
    editor.open(scope, file).unwrap();
    let _view = crate::editor::tests::wait(&editor, |view| {
        view.documents
            .first()
            .is_some_and(|row| row.loaded && row.image.is_some())
    });

    EDITOR.with(|slot| *slot.borrow_mut() = Some(editor));
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.0), Points(600.0)),
    );
    let rt = Builder::new_current_thread().enable_all().build().unwrap();
    core.set_task_runtime(rt.handle().clone());
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<BodyFixture>(|| ()));
    let mut layout = MountedLayout::default();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        rt.block_on(async { tokio::task::yield_now().await });
        core.run_component_tasks();
        layout.collect(&mut core);
        if layout
            .labels
            .values()
            .any(|label| label.contains("diagram.png"))
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "image tab did not mount"
        );
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(
        !layout.text.values().any(|text| text.contains("UTF-8")),
        "image tab must not display UTF-8 text editor footer: {:?}",
        layout.text
    );
    assert!(
        layout.text.values().any(|text| text.contains("image/png")),
        "image tab mode bar should display image MIME: {:?}",
        layout.text
    );
    EDITOR.with(|slot| *slot.borrow_mut() = None);
}

#[test]
fn file_header_save_button_silently_flashes_saved_and_request_save_respects_guards() {
    thread_local! {
        static DISPATCHED: RefCell<Vec<EditorAction>> = const { RefCell::new(Vec::new()) };
    }
    DISPATCHED.with(|slot| slot.borrow_mut().clear());
    #[component]
    fn HeaderFixture() -> impl IntoElement {
        let composing = signal(false);
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        )
        .read_only();
        let header = FileHeaderState::new(composing, copy);
        *header.on_action.borrow_mut() = Some(Rc::new(move |action| {
            DISPATCHED.with(|slot| slot.borrow_mut().push(action));
        }));
        header.editable.set(true);
        header.current.set(true);
        header.has_document.set(true);
        let req_header = header.clone();
        let dirty_header = header.clone();
        let saved_header = header.clone();
        let edit_header = header.clone();
        view()
            .flex_col()
            .child(header.view())
            .child(
                nsh_base::button()
                    .accessibility_label("Test request save")
                    .on_press(move || req_header.request_save()),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Test toggle composing")
                    .on_press(move || composing.update(|value| *value = !*value)),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Test mark dirty")
                    .on_press(move || dirty_header.dirty.set(true)),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Test complete save")
                    .on_press(move || {
                        saved_header.dirty.set(false);
                        saved_header.save_completions.update(|count| *count += 1);
                    }),
            )
            .child(
                nsh_base::button()
                    .accessibility_label("Test edit again")
                    .on_press(move || edit_header.dirty.set(true)),
            )
    }
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(600.0), Points(120.0)),
    );
    let rt = Builder::new_current_thread().enable_all().build().unwrap();
    core.set_task_runtime(rt.handle().clone());
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<HeaderFixture>(|| ()));
    let mut layout = MountedLayout::default();
    let press = |core: &mut Core<ApproxTextEngine>, layout: &mut MountedLayout, label: &str| {
        assert!(core.component_event(
            target(&layout.labels, label),
            EventKind::Press,
            &EventPayload::None,
        ));
        for _ in 0..2 {
            rt.block_on(async { tokio::task::yield_now().await });
            core.run_component_tasks();
            layout.collect(core);
        }
    };
    layout.collect(&mut core);

    // Clean document ignores request_save.
    press(&mut core, &mut layout, "Test request save");
    assert!(DISPATCHED.with(|slot| slot.borrow().is_empty()));

    // Dirty document accepts request_save when not composing/saving.
    press(&mut core, &mut layout, "Test mark dirty");
    press(&mut core, &mut layout, "Test toggle composing");
    press(&mut core, &mut layout, "Test request save");
    assert!(DISPATCHED.with(|slot| slot.borrow().is_empty()));
    press(&mut core, &mut layout, "Test toggle composing");
    press(&mut core, &mut layout, "Test request save");
    assert_eq!(
        DISPATCHED.with(|slot| slot.borrow().clone()),
        vec![EditorAction::Save]
    );

    // Confirmed save switches the button label to "Saved".
    press(&mut core, &mut layout, "Test complete save");
    let save_id = *layout
        .test_ids
        .iter()
        .find(|(_, test_id)| test_id.as_str() == "file-save-button")
        .map(|(id, _)| id)
        .expect("file save button test id");
    assert_eq!(layout.labels[&save_id], "Saved");
    assert_eq!(layout.disabled.get(&save_id).copied(), Some(true));

    // New edit clears the saved flash back to "Save file".
    press(&mut core, &mut layout, "Test edit again");
    assert_eq!(layout.labels[&save_id], "Save file");
}
