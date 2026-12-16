use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::workspace::{WorkspaceFileId, WorkspaceId};

use super::*;
use crate::{FilesTreePath, browser::FilesView, navigator::projection::TreeProjectionKey};

#[derive(Clone, PartialEq)]
struct Model {
    scope: FilesScope,
    files: FilesView,
}
impl From<&Model> for FilesModel {
    fn from(model: &Model) -> Self {
        Self {
            request: model.scope.request,
            connected: true,
            selected: Some(model.scope.workspace.clone()),
            files: model.files.clone(),
            active_file: None,
            composing: false,
        }
    }
}
fn fixture() -> Model {
    let scope = FilesScope {
        workspace: WorkspaceKey {
            backend: BackendId::parse("modern-files").unwrap(),
            workspace: WorkspaceId::new(),
        },
        request: 3,
        incarnation: 1,
    };
    let leaf = TreeProjectionItem {
        key: TreeProjectionKey::Node(FilesTreePath::Root),
        path: FilesTreePath::Root,
        name: "empty".into(),
        kind: TreeProjectionKind::Directory,
        is_symlink: false,
        expanded: true,
        children: vec![],
    };
    let root = TreeProjectionItem {
        name: "root".into(),
        children: vec![leaf.clone()],
        ..leaf
    };
    Model {
        files: FilesView {
            scope: Some(scope.clone()),
            tree: Some(root),
            ..FilesView::default()
        },
        scope,
    }
}

#[test]
fn flattened_tree_preserves_depth_empty_state_and_scope_fence() {
    let mut model = fixture();
    let rows = projection_rows(&FilesModel::from(&model));
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].2, rows[0].3), (0, false));
    assert_eq!(rows[0].1.name, "empty");
    assert!(rows[0].1.expanded);
    assert!(rows.iter().all(|(_, item, _, _)| item.children.is_empty()));
    model.files.tree.as_mut().unwrap().expanded = false;
    assert_eq!(projection_rows(&FilesModel::from(&model)).len(), 1);
    model.scope.request += 1;
    assert!(projection_rows(&FilesModel::from(&model)).is_empty());
}

#[test]
fn root_basename_is_presentation_only_and_filesystem_root_keeps_a_label() {
    let mut model = fixture();
    let root = model.files.tree.as_mut().unwrap();
    let original_key = root.key.clone();
    for (source, expected) in [
        ("/Users/texas/Workspace/octarium", "octarium"),
        ("/Users/texas/Workspace/octarium/", "octarium"),
        ("/", "/"),
    ] {
        root.name = source.into();
        assert_eq!(row_copy(root).0, UiText::verbatim(expected));
        assert_eq!(root.key, original_key);
        assert_eq!(root.path, FilesTreePath::Root);
    }
}

#[component]
fn RowFixture() -> impl IntoElement {
    let source = fixture();
    let scope = source.scope.clone();
    let model: Prop<FilesModel> =
        signal_with(FilesModel::from(&source), SignalEquals::Never).into();
    let copy = signal_with(
        std::rc::Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
            octarium_domain::settings::locale::SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    let rows = (0..=2)
        .map(|depth| {
            let path = FilesTreePath::entry(format!("depth-{depth}")).unwrap();
            let item = TreeProjectionItem {
                key: TreeProjectionKey::Node(path.clone()),
                path,
                name: format!("Depth {depth}"),
                kind: TreeProjectionKind::Directory,
                is_symlink: false,
                expanded: depth != 1,
                children: vec![],
            };
            let row = signal((scope.clone(), item, depth, false));
            tree_row(
                row.read_only(),
                model,
                Rc::new(|_| Ok(())),
                Rc::new(|_, _| Ok(())),
                signal(None::<ResourceTarget>),
                |_| {},
                copy.read_only(),
            )
        })
        .collect::<Vec<_>>();
    view().flex_col().w_full().h_full().children(rows)
}

#[test]
fn mounted_historical_rows_keep_fixed_height_typography_and_real_depth() {
    use nsh_core::{ApproxTextEngine, Core, MountItem, Points, element::Root};
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(600.0), Points(400.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<RowFixture>(|| ()));
    core.set_environment(nsh_core::element::Environment {
        pixel_ratio: 2.0,
        ..Default::default()
    });
    let mut frames = std::collections::HashMap::new();
    let mut labels = std::collections::HashMap::new();
    let mut typography_checked = 0;
    for item in core.commit().unwrap().items {
        match item {
            MountItem::ViewProps { id, props } => {
                if let Some(label) = props.accessibility.label {
                    for depth in 0..=2 {
                        if label.contains(&format!("depth-{depth}"))
                            && props.accessibility.state.expanded.is_some()
                        {
                            labels.insert(depth, id);
                            assert_eq!(props.accessibility.role, AccessibilityRole::Button);
                            assert_eq!(props.accessibility.state.expanded, Some(depth != 1));
                        }
                    }
                }
            }
            MountItem::Frame { id, frame } => {
                frames.insert(id, frame);
            }
            MountItem::Text { text, .. } if text.text.starts_with("Depth ") => {
                assert_eq!(
                    text.spans[0].style.font_size,
                    Points(style::typography::FILE_TREE_LABEL.size)
                );
                typography_checked += 1;
            }
            _ => {}
        }
    }
    assert_eq!(typography_checked, 3);
    for depth in 0..=2 {
        let frame = frames[&labels[&depth]];
        assert_eq!(
            frame.size.height,
            Points(style::dimension::FILE_TREE_ROW_HEIGHT)
        );
        assert_eq!(
            frame.origin.x,
            Points(depth as f32 * style::dimension::FILE_TREE_DEPTH)
        );
    }
}

/// Mount the public surface, not isolated rows: the old outer 22.5pt padding
/// plus inner 14pt was invisible to the RowFixture regression above.
#[component]
fn PanelFixture() -> impl IntoElement {
    let mut value = fixture();
    let root = value.files.tree.as_mut().unwrap();
    root.name = "/Users/texas/Workspace/octarium".into();
    let node = |path: &str, name: &str, expanded| {
        let path = FilesTreePath::entry(path).unwrap();
        TreeProjectionItem {
            key: TreeProjectionKey::Node(path.clone()),
            path,
            name: name.into(),
            kind: TreeProjectionKind::Directory,
            is_symlink: false,
            expanded,
            children: vec![],
        }
    };
    let empty = node("src/view/empty", "empty", true);
    let mut file = node("src/view/lib.rs", "lib.rs", false);
    file.kind = TreeProjectionKind::File;
    let mut view_dir = node("src/view", "view", true);
    view_dir.children = vec![empty, file];
    let mut src = node("src", "src", true);
    src.children = vec![view_dir, node("src/sibling", "sibling", false)];
    root.children = vec![src];
    let model: Prop<FilesModel> = signal_with(FilesModel::from(&value), SignalEquals::Never).into();
    let copy = signal_with(
        Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
            octarium_domain::settings::locale::SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    view().w_full().h_full().child(files_panel(
        model,
        Rc::new(|_| Ok(())),
        Rc::new(|_, _| Ok(())),
        Rc::new(|_, _| Ok(())),
        computed(|| true),
        copy.read_only(),
    ))
}

#[test]
fn whole_panel_has_one_14pt_indent_per_depth_basename_and_continuous_guides() {
    use nsh_core::{ApproxTextEngine, Core, MountItem, Points, element::Root};
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(600.0), Points(400.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<PanelFixture>(|| ()));
    core.set_environment(nsh_core::element::Environment {
        pixel_ratio: 2.0,
        ..Default::default()
    });
    let mut parents = std::collections::HashMap::new();
    let mut frames = std::collections::HashMap::new();
    let mut texts = std::collections::HashMap::new();
    let mut styles = std::collections::HashMap::new();
    let mut refresh_triggers = 0;
    for item in core.commit().unwrap().items {
        match item {
            MountItem::Insert { parent, child, .. } => {
                parents.insert(child, parent);
            }
            MountItem::Frame { id, frame } => {
                frames.insert(id, frame);
            }
            MountItem::ViewStyle { id, style } => {
                styles.insert(id, style);
            }
            MountItem::ViewProps { props, .. } => {
                if props.accessibility.label.as_deref() == Some("Refresh directory octarium") {
                    assert_eq!(
                        props.focusable,
                        Some(false),
                        "refresh action avoids focus highlight stops"
                    );
                    refresh_triggers += 1;
                }
            }
            MountItem::Text { id, text, .. } => {
                assert!(!text.text.contains("/Users/texas/Workspace"));
                if ["octarium", "src", "view", "empty", "lib.rs", "sibling"]
                    .contains(&text.text.as_str())
                {
                    assert_eq!(text.spans[0].style.font_size, Points(13.0));
                    assert_eq!(
                        text.spans[0].style.font_family,
                        Some(nsh_core::FontFamily::new("system-ui"))
                    );
                }
                texts.insert(text.text.clone(), id);
            }
            _ => {}
        }
    }
    assert_eq!(
        refresh_triggers, 1,
        "no always-present per-row action column"
    );
    let position = |mut id| {
        let mut x = 0.0;
        let mut y = 0.0;
        loop {
            if let Some(frame) = frames.get(&id) {
                x += frame.origin.x.0;
                y += frame.origin.y.0;
            }
            let Some(parent) = parents.get(&id) else {
                break;
            };
            id = *parent;
        }
        (x, y)
    };
    assert!(!texts.contains_key("octarium"));
    let root_x = position(texts["src"]).0;
    for (name, depth) in [
        ("src", 0),
        ("view", 1),
        ("empty", 2),
        ("lib.rs", 2),
        ("sibling", 1),
    ] {
        assert_eq!(
            position(texts[name]).0 - root_x,
            depth as f32 * 14.0,
            "{name}: total mounted ancestry, not local row origin"
        );
    }
    let guides = styles
        .iter()
        .filter(|(_, style)| style.borders.widths.right == Points(0.5))
        .map(|(id, _)| (position(*id), frames[id].size))
        .collect::<Vec<_>>();
    assert!(!guides.is_empty(), "real rendered hierarchy guides");
    for (_, size) in &guides {
        assert_eq!(size.width, Points(14.0));
        assert_eq!(size.height, px(style::dimension::FILE_TREE_ROW_HEIGHT));
    }
    assert!(!texts.contains_key("Empty folder"));
    let mut first_guide = guides
        .iter()
        .map(|((x, y), _)| (*x, *y))
        .collect::<Vec<_>>();
    first_guide.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let first_x = first_guide[0].0;
    let ys = first_guide
        .iter()
        .filter(|(x, _)| *x == first_x)
        .map(|(_, y)| *y)
        .collect::<Vec<_>>();
    assert!(
        ys.len() >= 4,
        "guide extends through visible expanded descendants without placeholder"
    );
    for pair in ys.windows(2) {
        assert_eq!(pair[1] - pair[0], style::dimension::FILE_TREE_ROW_HEIGHT);
    }
}

#[test]
fn new_model_fields_remain_optional_for_existing_adapters() {
    let model = FilesModel::from(&fixture());
    assert_eq!(model.active_file(), None::<&WorkspaceFileId>);
    assert!(!model.files_composing());
}

#[test]
fn empty_root_renders_empty_state_and_selected_row_uses_dia_selected_surface() {
    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, Points, element::Root,
    };

    thread_local! {
        static TEST_MODEL: std::cell::RefCell<Option<Signal<FilesModel>>> = const { std::cell::RefCell::new(None) };
        static TEST_STEP: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    }

    #[component]
    fn EmptyAndSelectedFixture() -> impl IntoElement {
        let mut model = fixture();
        model.files.tree.as_mut().unwrap().children.clear();
        let state = signal_with(FilesModel::from(&model), SignalEquals::Never);
        TEST_MODEL.with(|slot| *slot.borrow_mut() = Some(state));
        let prop: Prop<FilesModel> = state.into();
        let copy = signal_with(
            Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
                octarium_domain::settings::locale::SupportedLocale::EnUs,
            ))),
            SignalEquals::Never,
        );
        view()
            .w_full()
            .h_full()
            .child(files_panel(
                prop,
                Rc::new(|_| Ok(())),
                Rc::new(|_, _| Ok(())),
                Rc::new(|_, _| Ok(())),
                computed(|| true),
                copy.read_only(),
            ))
            .child(style::action().label("Test step").on_press(|| {
                TEST_STEP.with(|slot| {
                    if let Some(step) = slot.borrow_mut().take() {
                        step();
                    }
                });
            }))
    }

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(420.0), Points(600.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<EmptyAndSelectedFixture>(|| ()));
    let mut labels = std::collections::HashMap::new();
    let mut texts = std::collections::HashSet::new();
    let mut styles = std::collections::HashMap::new();
    let collect =
        |core: &mut Core<ApproxTextEngine>,
         labels: &mut std::collections::HashMap<String, nsh_core::NodeId>,
         texts: &mut std::collections::HashSet<String>,
         styles: &mut std::collections::HashMap<nsh_core::NodeId, nsh_core::ViewStyle>| {
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            if let Some(label) = props.accessibility.label {
                                labels.insert(label.to_string(), id);
                            }
                        }
                        MountItem::Text { text, .. } => {
                            texts.insert(text.text.clone());
                        }
                        MountItem::ViewStyle { id, style } => {
                            styles.insert(id, *style);
                        }
                        MountItem::Delete { id } => {
                            styles.remove(&id);
                        }
                        _ => {}
                    }
                }
            }
        };
    collect(&mut core, &mut labels, &mut texts, &mut styles);
    assert!(texts.contains("Empty folder"));
    assert!(labels.contains_key("New file"));

    TEST_STEP.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(|| {
            TEST_MODEL.with(|slot| {
                slot.borrow().unwrap().update(|model| {
                    let path = FilesTreePath::entry("src").unwrap();
                    model
                        .files
                        .tree
                        .as_mut()
                        .unwrap()
                        .children
                        .push(TreeProjectionItem {
                            key: TreeProjectionKey::Node(path.clone()),
                            path,
                            name: "src".into(),
                            kind: TreeProjectionKind::Directory,
                            is_symlink: false,
                            expanded: false,
                            children: vec![],
                        });
                });
            });
        }));
    });
    assert!(core.component_event(labels["Test step"], EventKind::Press, &EventPayload::None));
    texts.clear();
    collect(&mut core, &mut labels, &mut texts, &mut styles);
    assert!(!texts.contains("Empty folder"));

    let dir_id = labels["Toggle directory src"];
    assert!(core.component_event(dir_id, EventKind::Press, &EventPayload::None));
    collect(&mut core, &mut labels, &mut texts, &mut styles);
    let selected_pair = octarium_ui_kit::design::color(style::ColorRole::SelectedRow);
    assert_eq!(
        styles[&dir_id].background_color,
        nsh_core::color::rgb(selected_pair.light).into(),
    );
    TEST_MODEL.with(|slot| *slot.borrow_mut() = None);
}
