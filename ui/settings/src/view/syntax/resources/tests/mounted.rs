//! Mounted Settings over the shared parser and preference store.
use std::{collections::HashMap, path::PathBuf, time::SystemTime};

use nsh_core::{
    ApproxTextEngine, AttributedText, Command, Core, EventKind, EventPayload, MountItem, NodeId,
    ROOT_ID, Size, element::Root, time::Clock,
};
use octarium_api::{BackendId, snapshots::RegistrySnapshot};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::I18n;
use octarium_store::persistence::ClientPreferenceStore;
use octarium_ui_window::{Page, Registry, Surface};

use super::*;
use crate::{
    preferences::Preferences,
    view::{SettingsFeedback, SettingsPage},
};

thread_local! {
    static TOASTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static INPUT: RefCell<Option<(SyntaxService, ClientPreferenceStore)>> = const { RefCell::new(None) };
}

#[component]
fn Fixture() -> impl IntoElement {
    TOASTS.with(|slot| slot.borrow_mut().clear());
    provide_context(SettingsFeedback(Rc::new(|message, _level| {
        TOASTS.with(|slot| slot.borrow_mut().push(message));
    })));
    let (service, store) = INPUT.with(|slot| slot.borrow_mut().take().unwrap());
    let preferences = Preferences::start(move || Ok(store)).unwrap();
    let panel = SettingsPanel::new(Ok(preferences));
    panel.attach_syntax_service(
        Ok(service),
        Rc::new(|label| {
            Box::pin(async move {
                let paths = nsh_core::element::pick_paths(
                    nsh_core::file_dialog::OpenDialog::files().button_label(label),
                )
                .await?;
                Ok(paths.and_then(|paths| paths.into_iter().next()))
            })
        }),
    );
    let mut pages = Registry::default();
    let settings = panel.clone();
    pages
        .register(Surface::Window, move || SettingsPage(settings.clone()))
        .unwrap();
    let page = pages
        .mount(Surface::Window, SettingsPage::DESCRIPTOR.id)
        .unwrap();
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(panel.trigger())
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .child(view().w(px(195.0)).flex_none().child(panel.sidebar()))
                .child(page),
        )
}

struct Ui {
    core: Core<ApproxTextEngine>,
    clock: Clock,
    labels: HashMap<NodeId, String>,
    texts: HashMap<NodeId, AttributedText>,
    parents: HashMap<NodeId, NodeId>,
    markers: HashMap<String, NodeId>,
    requests: Vec<u32>,
    keys: nsh_core::keymap::Keymap,
    focused: Option<NodeId>,
    scrolls: HashMap<NodeId, (nsh_core::Point<Points>, u32)>,
}
impl Ui {
    fn new(service: SyntaxService, store: ClientPreferenceStore, clock: Clock) -> Self {
        INPUT.with(|slot| *slot.borrow_mut() = Some((service, store)));
        let size = Size::new(Points(1100.0), Points(900.0));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(nsh_core::element::Environment {
            window: size,
            os: nsh_core::platform::Os::MacOs,
            idiom: nsh_core::platform::Idiom::Desktop,
            file_requests: true,
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut ui = Self {
            core,
            clock,
            labels: HashMap::new(),
            texts: HashMap::new(),
            parents: HashMap::new(),
            markers: HashMap::new(),
            requests: vec![],
            keys: Default::default(),
            focused: None,
            scrolls: HashMap::new(),
        };
        ui.collect();
        ui
    }
    fn collect(&mut self) {
        if let Some(batch) = self.core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if let Some(label) = props.accessibility.label {
                            self.labels.insert(id, label.to_string());
                        }
                        if let Some(marker) = props.test_id {
                            self.markers.insert(marker.to_string(), id);
                        }
                    }
                    MountItem::AccessibilityLabel {
                        id,
                        label: Some(label),
                    } => {
                        self.labels.insert(id, label.to_string());
                    }
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(id, (*text).clone());
                    }
                    MountItem::Insert { parent, child, .. } => {
                        self.parents.insert(child, parent);
                    }
                    MountItem::Delete { id } => {
                        self.labels.remove(&id);
                        self.texts.remove(&id);
                        self.parents.remove(&id);
                        self.markers.retain(|_, value| *value != id);
                        self.scrolls.remove(&id);
                        if self.focused == Some(id) {
                            self.focused = None;
                        }
                    }
                    MountItem::Keymap(keys) => self.keys = (*keys).clone(),
                    MountItem::Command {
                        id,
                        command: Command::Focus,
                    } => self.focus(id),
                    MountItem::Command {
                        id,
                        command: Command::Blur,
                    } => {
                        if self.focused == Some(id) {
                            self.focused = None;
                            self.core.set_states(id, 0);
                            self.core
                                .component_event(id, EventKind::Blur, &EventPayload::None);
                        }
                    }
                    MountItem::ScrollBy { id, dx, dy } => {
                        let before = self.scrolls.get(&id).map_or_else(Default::default, |s| s.0);
                        self.scroll(id, nsh_core::Point::new(before.x + dx, before.y + dy));
                    }
                    MountItem::Command {
                        id,
                        command: Command::ScrollTo { x, y, .. },
                    } => {
                        self.scroll(id, nsh_core::Point::new(x, y));
                    }
                    MountItem::Command {
                        command: Command::FileRequest { id, .. },
                        ..
                    } => self.requests.push(id),
                    _ => {}
                }
            }
        }
    }
    fn focus(&mut self, id: NodeId) {
        if let Some(previous) = self.focused.replace(id) {
            if previous == id {
                return;
            }
            self.core.set_states(previous, 0);
            self.core
                .component_event(previous, EventKind::Blur, &EventPayload::None);
        }
        self.core.set_states(id, nsh_core::tailwind::state::FOCUSED);
        self.core
            .component_event(id, EventKind::Focus, &EventPayload::None);
    }
    fn scroll(&mut self, id: NodeId, requested: nsh_core::Point<Points>) {
        // Retired virtualized hosts ignore stale commands. Live hosts report
        // cumulative acknowledgements for both ScrollTo and anchoring ScrollBy.
        let Some((_, content, viewport, _)) = self.core.scroll_listener(id) else {
            return;
        };
        let offset = nsh_core::Point::new(
            px(requested
                .x
                .0
                .clamp(0.0, (content.width.0 - viewport.width.0).max(0.0))),
            px(requested
                .y
                .0
                .clamp(0.0, (content.height.0 - viewport.height.0).max(0.0))),
        );
        let applied = self.scrolls.get(&id).map_or(1, |state| state.1 + 1);
        self.scrolls.insert(id, (offset, applied));
        self.core.set_scroll_offset(id, offset, applied);
        self.core
            .component_event(id, EventKind::Scroll, &EventPayload::Scroll(offset));
    }
    fn settle(&mut self) {
        for _ in 0..12 {
            let mut events = Vec::new();
            self.core.take_events(&mut events);
            for event in events {
                match event {
                    nsh_core::element::JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => {
                        self.core.component_layout(host, id, &listener, frame);
                    }
                    nsh_core::element::JsEvent::Event(id, kind, payload) => {
                        self.core.component_event(id, kind, &payload);
                    }
                    _ => {}
                }
            }
            self.core.run_component_tasks();
            self.collect();
        }
    }
    fn key(&mut self, key: &str) {
        let binding = self
            .keys
            .find(
                nsh_core::keymap::Keystroke::parse_with(key, true).unwrap(),
                false,
                false,
            )
            .fired()
            .expect("open selector key binding");
        assert!(self.core.component_event(
            ROOT_ID,
            EventKind::KeyCommand,
            &EventPayload::Value(nsh_core::PayloadValue::Number(binding as f64)),
        ));
        self.settle();
    }
    fn tick(&mut self) {
        self.core.run_component_tasks();
        self.clock
            .advance_to(self.clock.now() + Duration::from_millis(50));
        self.core.run_component_tasks();
        self.settle();
    }
    #[track_caller]
    fn until(&mut self, ready: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !ready(self) {
            self.tick();
            assert!(
                Instant::now() < deadline,
                "mounted syntax did not settle: {:?}",
                self.labels
            );
            thread::sleep(Duration::from_millis(2));
        }
    }
    fn press(&mut self, label: &str) {
        let id = self
            .labels
            .iter()
            .find_map(|(id, value)| (value == label).then_some(*id))
            .unwrap_or_else(|| panic!("missing {label}: {:?}", self.labels));
        self.focus(id);
        assert!(
            self.core
                .component_event(id, EventKind::Press, &EventPayload::None)
        );
        self.settle();
    }
    fn preview(&self, dark: bool) -> Option<&AttributedText> {
        let root = self.markers.get(if dark {
            "syntax-preview-dark"
        } else {
            "syntax-preview-light"
        })?;
        self.texts.iter().find_map(|(id, text)| {
            let mut at = *id;
            while let Some(parent) = self.parents.get(&at) {
                if parent == root && text.text == preview::SOURCE && text.spans.len() > 1 {
                    return Some(text);
                }
                at = *parent;
            }
            None
        })
    }
    fn answer(&mut self, paths: Vec<PathBuf>) {
        self.until(|ui| !ui.requests.is_empty());
        let request = self.requests.remove(0);
        assert!(self.core.component_event(
            ROOT_ID,
            EventKind::FileRequest,
            &EventPayload::file_answer(request, paths)
        ));
        self.tick();
    }
}

#[test]
fn mounted_theme_selection_persists_and_native_import_reload_preserve_preview_source() {
    let directory = tempfile::tempdir().unwrap();
    let store = ClientPreferenceStore::remote(
        directory.path().join("client-state-v4.json"),
        BackendId::parse("syntax-settings").unwrap(),
        None,
        || {
            Ok(RegistrySnapshot {
                version: None,
                archived_projects: Default::default(),
                host_name: None,
                projects: vec![],
                workspaces: vec![],
                workspace_naming: Default::default(),
            })
        },
    )
    .unwrap();
    let service = SyntaxService::start(directory.path().join("syntax-resources")).unwrap();
    let initial_catalog = catalog(&service);
    let theme = initial_catalog
        .themes()
        .iter()
        .find(|theme| theme.id.contains("base16-ocean.dark"))
        .unwrap_or(&initial_catalog.themes()[0])
        .clone();
    let clock = Clock::manual(SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let mut ui = Ui::new(service.clone(), store.clone(), clock.clone());
    ui.tick();
    assert_eq!(service.live_bindings(), 0);
    assert_eq!(service.retained_source(), 0);
    ui.press("Settings");
    ui.press("Code highlighting");
    ui.until(|ui| ui.preview(false).is_some() && ui.preview(true).is_some());
    let dark = ui.preview(true).unwrap().clone();
    let light = ui.preview(false).unwrap().clone();
    assert_ne!(light.spans, dark.spans);
    assert_eq!(light.text, preview::SOURCE);
    ui.press("Light highlight theme");
    ui.key("home");
    let index = initial_catalog
        .themes()
        .iter()
        .position(|item| item.id == theme.id)
        .unwrap();
    for _ in 0..=index {
        ui.key("down");
    }
    assert!(ui.labels.values().any(|label| label == &theme.name));
    ui.key("enter");
    ui.until(|ui| {
        ui.preview(false)
            .is_some_and(|text| text.spans != light.spans)
            && store
                .load_document()
                .unwrap()
                .syntax_themes
                .light
                .as_deref()
                == Some(theme.id.as_str())
    });
    assert_eq!(ui.preview(true).unwrap(), &dark);
    assert!(store.load_document().unwrap().syntax_themes.dark.is_none());
    assert_eq!(service.live_bindings(), 1);

    ui.press("Import resources");
    ui.answer(vec![]);
    ui.press("Appearance");
    ui.press("Code highlighting");
    let imported = directory.path().join("Fixture.tmTheme");
    std::fs::write(&imported, r##"<plist version="1.0"><dict><key>name</key><string>Fixture Theme</string><key>settings</key><array><dict><key>settings</key><dict><key>foreground</key><string>#112233</string></dict></dict><dict><key>scope</key><string>keyword</string><key>settings</key><dict><key>foreground</key><string>#445566</string></dict></dict></array></dict></plist>"##).unwrap();
    ui.press("Import resources");
    ui.answer(vec![imported]);
    ui.until(|_| {
        TOASTS.with(|slot| {
            slot.borrow()
                .iter()
                .any(|text| text.contains("Import resources completed (request"))
        })
    });
    // A receipt and the panel's catalog projection are independent asynchronous
    // publications. Wait for the accepted revision to reach the mounted page
    // before testing its virtualized options, not just the service snapshot.
    let imported_catalog = catalog(&service);
    let count = imported_catalog.themes().len().to_string();
    let grammar = imported_catalog.status().syntax_revision.to_string();
    let revision = imported_catalog.status().theme_revision.to_string();
    let resources = I18n::new(SupportedLocale::EnUs).tr(
        octarium_i18n::message::MessageId::SettingsSyntaxResourcesCount,
        &[
            ("count", octarium_i18n::message::UiValue::Text(count)),
            ("used", octarium_i18n::message::UiValue::Text(grammar)),
            ("window", octarium_i18n::message::UiValue::Text(revision)),
        ],
    );
    ui.until(|ui| ui.texts.values().any(|text| text.text == resources));
    // Reveal the imported option with the same keyboard path as a native host.
    ui.press("Light highlight theme");
    ui.key("home");
    let imported_index = imported_catalog
        .themes()
        .iter()
        .position(|theme| theme.name == "Fixture Theme")
        .unwrap();
    for _ in 0..=imported_index {
        ui.key("down");
    }
    assert!(
        ui.labels.values().any(|label| label == "Fixture Theme"),
        "imported index={imported_index}; mounted={:?}; scrolls={:?}",
        ui.labels,
        ui.scrolls
    );
    ui.key("escape");
    assert_eq!(
        store
            .load_document()
            .unwrap()
            .syntax_themes
            .light
            .as_deref(),
        Some(theme.id.as_str())
    );
    let accepted = catalog(&service);
    assert_eq!(accepted.generation(), initial_catalog.generation());
    assert!(accepted.status().theme_revision > initial_catalog.status().theme_revision);
    std::fs::write(
        directory.path().join("syntax-resources/Fixture.tmTheme"),
        "invalid plist",
    )
    .unwrap();
    ui.press("Reload");
    ui.until(|_| {
        TOASTS.with(|slot| {
            slot.borrow()
                .iter()
                .any(|text| text.contains("Reload completed (request"))
        }) && !catalog(&service).status().diagnostics.is_empty()
    });
    assert!(
        !ui.texts.values().any(
            |text| text.text.contains("Import resources completed (request")
                || text.text.contains("Reload completed (request")
        ),
        "resource receipts must not occupy the settings layout"
    );
    let failed = catalog(&service);
    assert_eq!(
        failed.status().theme_revision,
        accepted.status().theme_revision
    );
    assert_eq!(failed.themes(), accepted.themes());
    assert_eq!(ui.preview(false).unwrap().text, preview::SOURCE);
    assert_eq!(service.live_bindings(), 1);

    ui.press("Appearance");
    ui.tick();
    assert_eq!(
        service.live_bindings(),
        1,
        "scrolling to Appearance retains the continuous document preview"
    );
    assert!(service.retained_source() > 0);
    ui.press("Code highlighting");
    ui.until(|ui| ui.preview(false).is_some());
    assert_eq!(service.live_bindings(), 1);
    ui.press("Return to workspace");
    ui.until(|_| service.live_bindings() == 0 && service.retained_source() == 0);
    ui.press("Settings");
    ui.until(|ui| ui.preview(false).is_some());
    assert_eq!(service.live_bindings(), 1);
    drop(ui);
    let deadline = Instant::now() + Duration::from_secs(5);
    while service.live_bindings() != 0 || service.retained_source() != 0 {
        assert!(
            Instant::now() < deadline,
            "preview source survived root disposal"
        );
        thread::sleep(Duration::from_millis(2));
    }
}
