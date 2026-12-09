use std::{cell::RefCell, collections::HashMap};

use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, element::Root};
use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::workspace::WorkspaceId;

use super::*;
use crate::{FilesTreeModel, FilesTreePath, WorkspaceNode, browser::FilesView};

mod invalidation;
mod open;
mod resources;
mod toolbar;

/// The App's published model, reduced to what the Files panes read.
#[derive(Clone, PartialEq)]
pub(super) struct Model {
    pub(super) request: u64,
    pub(super) connected: bool,
    pub(super) selected: Option<WorkspaceKey>,
    pub(super) files: FilesView,
    pub(super) active_file: Option<octarium_domain::workspace::WorkspaceFileId>,
    pub(super) composing: bool,
}
impl FilesModel for Model {
    fn request(&self) -> u64 {
        self.request
    }
    fn connected(&self) -> bool {
        self.connected
    }
    fn selected(&self) -> Option<&WorkspaceKey> {
        self.selected.as_ref()
    }
    fn files(&self) -> &FilesView {
        &self.files
    }
    fn active_file(&self) -> Option<&octarium_domain::workspace::WorkspaceFileId> {
        self.active_file.as_ref()
    }
    fn files_composing(&self) -> bool {
        self.composing
    }
}

thread_local! {
    static MODEL: RefCell<Option<Signal<Model>>> = const { RefCell::new(None) };
    static STEP: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    static INTENTS: RefCell<Vec<FilesIntent>> = const { RefCell::new(Vec::new()) };
    static OPENED: RefCell<Vec<(FilesScope, octarium_domain::workspace::WorkspaceFileId)>> = const { RefCell::new(Vec::new()) };
    static CREATED: RefCell<Vec<CreateTarget>> = const { RefCell::new(Vec::new()) };
    static COPY: RefCell<Option<Signal<Rc<RefCell<octarium_i18n::I18n>>>>> = const { RefCell::new(None) };
    static FEEDBACK: RefCell<Vec<UiText>> = const { RefCell::new(Vec::new()) };
    static OPEN_REFUSAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
pub(super) fn model() -> Model {
    let scope = FilesScope {
        workspace: WorkspaceKey {
            backend: BackendId::parse("files-view").unwrap(),
            workspace: WorkspaceId::new(),
        },
        request: 1,
        incarnation: 1,
    };
    let mut model = Model {
        request: 1,
        connected: true,
        selected: Some(scope.workspace.clone()),
        files: FilesView::default(),
        active_file: None,
        composing: false,
    };
    let mut tree = FilesTreeModel::new(scope.workspace.workspace.clone(), "root", []);
    let load = tree.begin_root_load().unwrap();
    tree.apply_loaded(
        &load,
        vec![WorkspaceNode {
            name: "src".into(),
            relative_path: "src".into(),
            is_directory: true,
            is_symlink: false,
            size: None,
            modified: None,
        }],
    )
    .unwrap();
    model.files.scope = Some(scope);
    model.files.tree = tree.projection();
    model
}
#[component]
fn Fixture() -> impl IntoElement {
    let occlusion = octarium_ui_theme::occlusion::Occlusion::install();
    provide_context(super::super::FilesFeedback(Rc::new(|message, _level| {
        FEEDBACK.with(|messages| messages.borrow_mut().push(message));
    })));
    let model = signal(model());
    MODEL.with(|slot| *slot.borrow_mut() = Some(model));
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            octarium_domain::settings::locale::SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    COPY.with(|slot| *slot.borrow_mut() = Some(copy));
    let submit: Submit = Rc::new(|intent| {
        INTENTS.with(|slot| slot.borrow_mut().push(intent));
        Err(UiText::verbatim("scripted queue refusal"))
    });
    let open: Open = Rc::new(|scope, file| {
        OPENED.with(|opened| opened.borrow_mut().push((scope, file)));
        if OPEN_REFUSAL.get() {
            Err(UiText::message(MessageId::ShellEditorUnavailable))
        } else {
            Ok(())
        }
    });
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(contents(
            {
                let model: Prop<Model> = model.into();
                model
            },
            submit,
            open,
            Rc::new(|target, _| {
                CREATED.with(|s| s.borrow_mut().push(target));
                Ok(())
            }),
            copy.read_only(),
        ))
        .child(text(move || {
            format!("native-occluded:{}", occlusion.blocked())
        }))
        .child(
            style::action()
                .label("Fixture step")
                .on_press(|| {
                    STEP.with(|slot| {
                        if let Some(step) = slot.borrow_mut().take() {
                            step();
                        }
                    });
                })
                .child(text("Fixture step")),
        )
}
struct Mounted {
    core: Core<ApproxTextEngine>,
    labels: HashMap<NodeId, String>,
    parents: HashMap<NodeId, NodeId>,
    context_hosts: std::collections::HashSet<NodeId>,
    texts: HashMap<NodeId, String>,
    accessibility: HashMap<NodeId, nsh_core::Accessibility>,
    keys: Vec<nsh_core::keymap::KeyBinding>,
    styles: HashMap<NodeId, nsh_core::ViewStyle>,
    frames: HashMap<NodeId, nsh_core::Bounds<Points>>,
    horizontal_scrolls: Vec<NodeId>,
    vertical_scrolls: Vec<NodeId>,
    scroll_content: HashMap<NodeId, nsh_core::Size<Points>>,
}
impl Mounted {
    fn new() -> Self {
        Self::with_appearance(false)
    }
    fn with_appearance(dark: bool) -> Self {
        Self::with_width(dark, 800.0)
    }
    fn with_width(dark: bool, width: f32) -> Self {
        CREATED.with(|slot| slot.borrow_mut().clear());
        INTENTS.with(|slot| slot.borrow_mut().clear());
        OPENED.with(|slot| slot.borrow_mut().clear());
        FEEDBACK.with(|slot| slot.borrow_mut().clear());
        OPEN_REFUSAL.set(false);
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(width), Points(700.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_environment(nsh_core::element::Environment {
            dark,
            os: nsh_core::element::Os::MacOs,
            idiom: nsh_core::element::Idiom::Desktop,
            window: nsh_core::Size::new(Points(width), Points(700.0)),
            ..Default::default()
        });
        core.set_appearance(if dark {
            nsh_core::platform::Appearance::Dark
        } else {
            nsh_core::platform::Appearance::Light
        });
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut ui = Self {
            core,
            labels: HashMap::new(),
            parents: HashMap::new(),
            context_hosts: std::collections::HashSet::new(),
            texts: HashMap::new(),
            accessibility: HashMap::new(),
            keys: Vec::new(),
            styles: HashMap::new(),
            frames: HashMap::new(),
            horizontal_scrolls: Vec::new(),
            vertical_scrolls: Vec::new(),
            scroll_content: HashMap::new(),
        };
        ui.commit();
        ui
    }
    fn commit(&mut self) {
        // Menu presence commits through the real queued layout/component events.
        // A single mount batch does not establish its on_open witness.
        for _ in 0..24 {
            let mut events = Vec::new();
            self.core.take_events(&mut events);
            for event in events {
                match event {
                    nsh_core::element::JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => self.core.component_layout(host, id, &listener, frame),
                    nsh_core::element::JsEvent::Event(id, kind, payload) => {
                        self.core.component_event(id, kind, &payload);
                    }
                    _ => {}
                }
            }
            self.core.run_component_tasks();
            self.commit_frame();
        }
    }
    fn commit_frame(&mut self) {
        let Some(batch) = self.core.commit() else {
            return;
        };
        for item in batch.items {
            match item {
                MountItem::Insert { parent, child, .. } => {
                    self.parents.insert(child, parent);
                }
                MountItem::Events { id, events } => {
                    if events.contains(EventKind::ContextMenu) {
                        self.context_hosts.insert(id);
                    }
                }
                MountItem::Keymap(table) => self.keys = table.bindings().to_vec(),
                MountItem::Frame { id, frame } => {
                    self.frames.insert(id, frame);
                }
                MountItem::ScrollConfig {
                    id,
                    horizontal: true,
                    ..
                } => {
                    self.horizontal_scrolls.push(id);
                }
                MountItem::ScrollConfig {
                    id,
                    horizontal: false,
                    ..
                } => {
                    self.vertical_scrolls.push(id);
                }
                MountItem::ScrollContent { id, size } => {
                    self.scroll_content.insert(id, size);
                }
                MountItem::ViewStyle { id, style } => {
                    self.styles.insert(id, *style);
                }
                MountItem::ViewProps { id, props } => {
                    self.accessibility.insert(id, props.accessibility.clone());
                    if let Some(label) = props.accessibility.label {
                        self.labels.insert(id, label.to_string());
                    }
                }
                MountItem::AccessibilityLabel { id, label } => {
                    if let Some(label) = label {
                        self.labels.insert(id, label.to_string());
                    } else {
                        self.labels.remove(&id);
                    }
                }
                MountItem::Text { id, text, .. } => {
                    self.texts.insert(id, text.text.clone());
                }
                MountItem::Delete { id } => {
                    self.labels.remove(&id);
                    self.texts.remove(&id);
                    self.accessibility.remove(&id);
                    self.styles.remove(&id);
                }
                _ => {}
            }
        }
    }
    fn target(&self, label: &str) -> NodeId {
        *self
            .labels
            .iter()
            .find(|(_, value)| value.as_str() == label)
            .unwrap_or_else(|| panic!("missing {label:?}; mounted labels: {:?}", self.labels))
            .0
    }
    fn press(&mut self, id: NodeId) {
        assert!(
            self.core
                .component_event(id, EventKind::Press, &EventPayload::None)
        );
        self.commit();
    }
    fn focus(&mut self, id: NodeId) {
        assert!(
            self.core
                .component_event(id, EventKind::Focus, &EventPayload::None)
        );
        self.commit();
    }
    fn key(&mut self, name: &str) {
        let key = nsh_core::keymap::Keystroke::parse_with(name, true).unwrap();
        let binding = self
            .keys
            .iter()
            .rev()
            .find(|binding| binding.keystroke == key)
            .unwrap_or_else(|| panic!("no mounted {name} binding"))
            .id;
        assert!(self.core.component_event(
            nsh_core::ROOT_ID,
            EventKind::KeyCommand,
            &EventPayload::Value(nsh_core::PayloadValue::Number(binding as f64)),
        ));
        self.commit();
    }
    fn update(&mut self, f: impl FnOnce(Signal<Model>) + 'static) {
        STEP.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                MODEL.with(|slot| f(slot.borrow().unwrap()))
            }))
        });
        self.press(self.target("Fixture step"));
    }
    fn has(&self, text: &str) -> bool {
        self.texts.values().any(|value| value.contains(text))
    }
}
#[test]
fn root_refresh_button_stays_borderless_and_keeps_keyboard_feedback_in_both_themes() {
    use nsh_core::{
        platform::InputModality,
        tailwind::state::{FOCUSED, HOVERED, PRESSED},
    };
    for dark in [false, true] {
        let mut ui = Mounted::with_appearance(dark);
        let root = ui.target("Refresh directory root");
        assert_eq!(ui.accessibility[&root].role, AccessibilityRole::Button);
        ui.core.set_input_modality(InputModality::Pointer);
        for states in [0, HOVERED, HOVERED | PRESSED, FOCUSED] {
            ui.core.set_states(root, states);
            ui.commit();
            assert_eq!(ui.styles[&root].background_color, Default::default());
            assert!(!ui.styles[&root].outline.is_visible());
        }
        ui.core.set_input_modality(InputModality::Keyboard);
        ui.commit();
        assert_eq!(ui.styles[&root].background_color, Default::default());
        assert!(!ui.styles[&root].outline.is_visible());
        ui.update(|model| model.update(|model| model.composing = true));
        assert!(ui.accessibility[&root].state.disabled);
        assert_eq!(
            ui.styles[&root].opacity,
            octarium_ui_theme::design::state::DISABLED_OPACITY
        );
        let _ = ui
            .core
            .component_event(root, EventKind::Press, &EventPayload::None);
        INTENTS.with(|intents| assert!(intents.borrow().is_empty()));
    }
}
#[test]
fn refresh_button_is_directly_focusable_and_preserves_exact_root_identity() {
    let mut ui = Mounted::new();
    let root = ui.target("Refresh directory root");
    assert_eq!(ui.accessibility[&root].role, AccessibilityRole::Button);
    assert!(!ui.accessibility[&root].state.disabled);
    ui.focus(root);
    // Native focusable actions activate Return/Space as Press.
    ui.press(root);
    ui.update(|model| {
        model.update(|model| model.files.tree.as_mut().unwrap().children[0].expanded = true)
    });
    assert_eq!(ui.target("Refresh directory root"), root);
    assert!(
        !ui.labels
            .values()
            .any(|label| label == "Refresh directory src")
    );
    ui.press(root);
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 2);
        assert!(
            intents
                .iter()
                .all(|intent| matches!(intent.action, FilesAction::Refresh)
                    && intent.key == crate::TreeProjectionKey::Node(FilesTreePath::Root))
        );
        assert_eq!(intents[0].scope, intents[1].scope);
    });
}
#[test]
fn toolbar_rejects_disconnected_composing_and_stale_entries() {
    let mut ui = Mounted::new();
    let root = ui.target("Refresh directory root");
    ui.update(|model| model.update(|model| model.connected = false));
    assert!(ui.accessibility[&root].state.disabled);
    let _ = ui
        .core
        .component_event(root, EventKind::Press, &EventPayload::None);
    INTENTS.with(|slot| assert!(slot.borrow().is_empty()));
    ui.update(|model| {
        model.update(|model| {
            model.connected = true;
            model.composing = true;
        })
    });
    let _ = ui
        .core
        .component_event(root, EventKind::Press, &EventPayload::None);
    INTENTS.with(|slot| assert!(slot.borrow().is_empty()));
    ui.update(|model| {
        model.update(|model| {
            model.composing = false;
            model.files.tree.as_mut().unwrap().expanded = false;
        })
    });
    // Refresh invalidates a collapsed root lazily, without expanding it.
    assert!(!ui.accessibility[&root].state.disabled);
    ui.press(root);
    INTENTS.with(|slot| assert_eq!(slot.borrow().len(), 1));
    assert!(
        !ui.accessibility[&ui.target("Show hidden files")]
            .state
            .disabled
    );
    INTENTS.with(|slot| slot.borrow_mut().clear());
    ui.update(|model| {
        model.update(|model| {
            model.files.tree.as_mut().unwrap().expanded = true;
            model.files.scope.as_mut().unwrap().incarnation += 1;
        })
    });
    let _ = ui
        .core
        .component_event(root, EventKind::Press, &EventPayload::None);
    INTENTS.with(|slot| {
        assert!(
            slot.borrow().is_empty(),
            "queued stale scope cannot refresh replacement"
        )
    });
}

#[test]
fn same_identity_directory_updates_expanded_semantics_without_remounting() {
    let mut ui = Mounted::new();
    let row = ui.target("Toggle directory src");
    assert_eq!(ui.accessibility[&row].role, AccessibilityRole::Button);
    assert_eq!(ui.accessibility[&row].state.expanded, Some(false));
    ui.update(|model| {
        model.update(|model| {
            let child = &mut model.files.tree.as_mut().unwrap().children[0];
            child.expanded = true;
            child.name = "renamed".into();
        })
    });
    assert_eq!(ui.target("Toggle directory src"), row);
    assert!(ui.has("renamed"));
    assert!(!ui.has("Empty folder"));
    assert!(!ui.labels.values().any(|label| label == "Toggle directory "));
    assert_eq!(ui.accessibility[&row].state.expanded, Some(true));
    ui.press(row);
    INTENTS.with(|slot| {
        assert!(matches!(
            slot.borrow().last().unwrap().action,
            FilesAction::Collapse
        ))
    });
    let refresh = ui.target("Refresh directory root");
    assert!(
        !ui.labels
            .values()
            .any(|label| label == "Refresh directory src")
    );
    ui.update(|model| {
        model.update(|model| {
            model.files.tree.as_mut().unwrap().children[0].expanded = false;
        })
    });
    assert_eq!(ui.target("Toggle directory src"), row);
    assert_eq!(ui.target("Refresh directory root"), refresh);
    assert_eq!(ui.accessibility[&row].state.expanded, Some(false));
    assert!(!ui.accessibility[&refresh].state.disabled);
}

#[test]
fn cached_rows_are_visible_before_live_tree_and_cannot_dispatch() {
    let mut ui = Mounted::new();
    ui.update(|model| {
        model.update(|model| {
            model.files.cached_tree = model.files.tree.take().map(std::sync::Arc::new);
            model.files.loading = Some(FilesTreePath::Root);
        });
    });
    assert!(ui.has("src"));
    ui.press(ui.target("Toggle directory src"));
    INTENTS.with(|slot| assert!(slot.borrow().is_empty()));
    ui.update(|model| {
        model.update(|model| {
            let mut tree = (*model.files.cached_tree.take().unwrap()).clone();
            tree.children[0].name = "fresh".into();
            model.files.tree = Some(tree);
            model.files.loading = None;
        });
    });
    assert!(!ui.has("src"));
    assert!(ui.has("fresh"));
}

#[test]
fn actual_current_contents_updates_rows_errors_loading_and_exact_refresh_intents() {
    let mut ui = Mounted::new();
    assert!(ui.has("src"));
    let expand = ui.target("Toggle directory src");
    ui.press(expand);
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 1);
        assert!(matches!(intents[0].action, FilesAction::Expand));
        assert_eq!(
            intents[0].key,
            crate::TreeProjectionKey::Node(FilesTreePath::entry("src").unwrap())
        );
    });
    assert!(!ui.has("scripted queue refusal"));
    FEEDBACK.with(|messages| {
        assert_eq!(
            &*messages.borrow(),
            &[UiText::verbatim("scripted queue refusal")]
        );
    });
    ui.update(|model| {
        model.update(|model| {
            model.files.error = Some("retained directory error".into());
            model.files.loading = Some(FilesTreePath::Root);
            model.files.tree.as_mut().unwrap().children[0].name = "updated".into();
        })
    });
    assert!(ui.has("updated"));
    assert!(!ui.has("src"));
    assert!(
        !ui.has("Loading folder"),
        "refreshing a populated tree should keep the existing rows visible without a loading notice"
    );
    assert!(!ui.has("scripted queue refusal"));
    assert!(!ui.has("retained directory error"));
    FEEDBACK.with(|messages| {
        assert_eq!(
            messages.borrow().len(),
            1,
            "rendering must not publish errors"
        )
    });
    let refresh = ui.target("Refresh directory root");
    ui.press(refresh);
    INTENTS.with(|slot| {
        assert!(matches!(
            slot.borrow().last().unwrap().action,
            FilesAction::Refresh
        ))
    });
    ui.update(|model| {
        model.update(|model| {
            model.files.scope.as_mut().unwrap().incarnation += 1;
        })
    });
    assert!(!ui.has("retained directory error"));
    assert!(!ui.has("scripted queue refusal"));
    FEEDBACK.with(|messages| assert_eq!(messages.borrow().len(), 2));
    let count = INTENTS.with(|slot| slot.borrow().len());
    let _ = ui
        .core
        .component_event(expand, EventKind::Press, &EventPayload::None);
    INTENTS.with(|slot| {
        assert_eq!(
            slot.borrow().len(),
            count,
            "a queued old-scope row cannot dispatch using the replacement scope"
        )
    });
    let current = ui.target("Refresh directory root");
    ui.press(current);
    INTENTS.with(|slot| {
        assert_eq!(
            slot.borrow().last().unwrap().scope.incarnation,
            2,
            "the replacement scope's actual new callback remains usable"
        )
    });
    ui.update(|model| {
        model.update(|model| {
            model.selected = None;
        })
    });
    assert!(!ui.has("updated/"));
}

#[test]
fn expanded_tree_scrolls_vertically_instead_of_clipping() {
    let mut ui = Mounted::new();
    ui.update(|model| {
        model.update(|model| {
            let workspace = model
                .files
                .scope
                .as_ref()
                .unwrap()
                .workspace
                .workspace
                .clone();
            let mut tree = FilesTreeModel::new(workspace, "root", []);
            let load = tree.begin_root_load().unwrap();
            tree.apply_loaded(
                &load,
                (0..60)
                    .map(|i| WorkspaceNode {
                        name: format!("file_{i:02}.rs"),
                        relative_path: format!("file_{i:02}.rs").into(),
                        is_directory: false,
                        is_symlink: false,
                        size: None,
                        modified: None,
                    })
                    .collect(),
            )
            .unwrap();
            model.files.tree = tree.projection();
        })
    });
    // The rows overflow the pane, and they live in a vertical viewport whose
    // content is taller than itself: the pane can scroll to the last row.
    let scrollable = ui.vertical_scrolls.iter().any(|id| {
        let viewport = ui.frames.get(id).map(|frame| frame.size.height.0);
        let content = ui.scroll_content.get(id).map(|size| size.height.0);
        matches!((viewport, content), (Some(viewport), Some(content)) if content > viewport)
    });
    assert!(
        scrollable,
        "a tree taller than the pane must scroll vertically: vertical={:?} content={:?}",
        ui.vertical_scrolls, ui.scroll_content
    );
}
