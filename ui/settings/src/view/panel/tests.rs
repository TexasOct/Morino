use std::{
    cell::RefCell,
    collections::HashMap,
    sync::mpsc,
    time::{Duration, Instant},
};

use nsh_base::button;
use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, element::Root};
use octarium_api::{BackendId, snapshots::RegistrySnapshot};
use octarium_client_store::{ClientPreferenceStore, ClientPreferences};
use octarium_domain::settings::appearance::ThemePreset;

use super::*;

mod continuous;
mod geometry;

thread_local! {
    static TOASTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static SAVED: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    static WORKER: RefCell<Option<Result<Preferences, String>>> = const { RefCell::new(None) };
    static PANEL: RefCell<Option<SettingsPanel>> = const { RefCell::new(None) };
    static STEP: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    static SIBLING: RefCell<(usize, usize)> = const { RefCell::new((0, 0)) };
    static SPLIT: RefCell<bool> = const { RefCell::new(false) };
    static CARD_WIDTH: RefCell<f32> = const { RefCell::new(360.0) };
}

#[component]
fn CardGeometry() -> impl IntoElement {
    let panel = SettingsPanel::new(Err("test".into()));
    view()
        .w(px(CARD_WIDTH.with(|w| *w.borrow())))
        .child(panel.option(AppearancePreference::Light, T::AppearanceLight))
        .child(super::super::preset::category(panel))
}

#[test]
fn appearance_card_children_fit_at_wide_and_narrow_widths() {
    for width in [360.0, 120.0] {
        CARD_WIDTH.with(|w| *w.borrow_mut() = width);
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(width), Points(600.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<CardGeometry>(|| ()));
        let mut frames = HashMap::new();
        let mut parents = HashMap::new();
        let mut cards = HashMap::new();
        for item in core.commit().unwrap().items {
            match item {
                MountItem::Frame { id, frame } => {
                    frames.insert(id, frame);
                }
                MountItem::Insert { parent, child, .. } => {
                    parents.insert(child, parent);
                }
                MountItem::ViewProps { id, props } => {
                    if let Some(label) = props.accessibility.label
                        && [
                            "Light", "Teal", "Cyan", "Blue", "Indigo", "Violet", "Rose", "Amber",
                            "Green",
                        ]
                        .contains(&label.as_ref())
                    {
                        cards.insert(id, label);
                    }
                }
                _ => {}
            }
        }
        assert_eq!(cards.len(), 9);
        for card in cards.keys() {
            let frame = frames[card];
            for (child, parent) in &parents {
                if parent == card {
                    let child = frames[child];
                    assert!(
                        child.origin.x.0 + child.size.width.0 <= frame.size.width.0 + 0.1,
                        "width {width}: child {child:?} exceeds card {frame:?}"
                    );
                }
            }
        }
    }
}

#[component]
fn Sibling() -> impl IntoElement {
    SIBLING.with(|counts| counts.borrow_mut().0 += 1);
    cleanup(|| SIBLING.with(|counts| counts.borrow_mut().1 += 1));
    text("Retained workspace sentinel")
}

#[component]
fn Fixture() -> impl IntoElement {
    style::install_surface_mode(
        computed(|| style::SurfaceMode::Vibrancy),
        computed(octarium_domain::settings::material::MaterialIntensity::default),
    );
    TOASTS.with(|slot| slot.borrow_mut().clear());
    provide_context(super::super::SettingsFeedback(std::rc::Rc::new(
        |message, _level| {
            TOASTS.with(|slot| slot.borrow_mut().push(message));
        },
    )));
    let panel = SettingsPanel::new(WORKER.with(|slot| slot.borrow_mut().take().unwrap()));
    PANEL.with(|slot| *slot.borrow_mut() = Some(panel.clone()));
    let destination = if SPLIT.with(|split| *split.borrow()) {
        let title = panel.title();
        view()
            .flex_row()
            .child(panel.sidebar())
            .child(panel.page())
            .child(text(move || format!("{:?}", title.get())))
            .into_element()
    } else {
        view()
            .flex_row()
            .child(panel.sidebar())
            .child(panel.page())
            .into_element()
    };
    view()
        .child(panel.trigger())
        .child(destination)
        .child(sibling())
        .child(
            button()
                .accessibility_label(Some("Fixture step".into()))
                .on_press(|| {
                    STEP.with(|slot| {
                        let step = slot.borrow_mut().take();
                        if let Some(step) = step {
                            step();
                        }
                    });
                })
                .child(text("Fixture step")),
        )
}
struct Ui {
    core: Core<ApproxTextEngine>,
    labels: HashMap<NodeId, String>,
    texts: HashMap<NodeId, String>,
    inputs: HashMap<NodeId, String>,
    styles: HashMap<NodeId, nsh_core::ViewStyle>,
    props: HashMap<NodeId, nsh_core::ViewProps>,
    parents: HashMap<NodeId, NodeId>,
    scroll_commands: Vec<(NodeId, nsh_core::Point<Points>, bool)>,
}
impl Ui {
    fn new(worker: Result<Preferences, String>) -> Self {
        Self::mount(worker, false)
    }
    fn split(worker: Result<Preferences, String>) -> Self {
        Self::mount(worker, true)
    }
    fn mount(worker: Result<Preferences, String>, split: bool) -> Self {
        SPLIT.with(|slot| *slot.borrow_mut() = split);
        WORKER.with(|slot| *slot.borrow_mut() = Some(worker));
        SAVED.with(|slot| slot.borrow_mut().clear());
        SIBLING.with(|counts| *counts.borrow_mut() = (0, 0));
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(1000.0), Points(800.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut ui = Self {
            core,
            labels: HashMap::new(),
            texts: HashMap::new(),
            inputs: HashMap::new(),
            styles: HashMap::new(),
            props: HashMap::new(),
            parents: HashMap::new(),
            scroll_commands: Vec::new(),
        };
        ui.commit();
        ui
    }
    fn commit(&mut self) {
        if let Some(batch) = self.core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        self.props.insert(id, (*props).clone());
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
                        self.texts.insert(id, text.text.clone());
                    }
                    MountItem::InputValue { id, text, .. } => {
                        self.inputs.insert(id, text);
                    }
                    MountItem::ViewStyle { id, style } => {
                        self.styles.insert(id, *style);
                    }
                    MountItem::Insert { parent, child, .. } => {
                        self.parents.insert(child, parent);
                    }
                    MountItem::Command {
                        id,
                        command: nsh_core::Command::ScrollTo { x, y, .. },
                    } => {
                        self.scroll_commands
                            .push((id, nsh_core::Point::new(x, y), false));
                    }
                    MountItem::ScrollBy { id, dx, dy } => {
                        self.scroll_commands
                            .push((id, nsh_core::Point::new(dx, dy), true));
                    }
                    MountItem::Delete { id } => {
                        self.labels.remove(&id);
                        self.texts.remove(&id);
                        self.inputs.remove(&id);
                        self.styles.remove(&id);
                        self.props.remove(&id);
                        self.parents.remove(&id);
                    }
                    _ => {}
                }
            }
        }
    }
    fn settle_slider(&mut self) {
        for _ in 0..8 {
            let mut events = Vec::new();
            self.core.take_events(&mut events);
            for event in events {
                match event {
                    nsh_core::element::JsEvent::Event(id, kind, payload) => {
                        self.core.component_event(id, kind, &payload);
                    }
                    nsh_core::element::JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => {
                        self.core.component_layout(host, id, &listener, frame);
                    }
                    _ => {}
                }
            }
            self.core.run_component_tasks();
            self.commit();
        }
    }
    /// Observe the controlled value while the pointer is still down.
    fn drag_intensity(&mut self, percent: u8, before_release: impl FnOnce(&mut Self)) {
        use nsh_core::{PointerType, TouchEvent, TouchPhase, TouchPoint};
        self.settle_slider();
        let thumb = self.target("Frosted intensity");
        let indicator = self.parents[&thumb];
        let width = self.core.measure(indicator).unwrap().frame.size.width.0;
        assert!(width > 0.0);
        let from = self.engine(|panel| panel.material_preferences().get().intensity.percent());
        let frame = self.core.measure(thumb).unwrap();
        let local = nsh_core::Point::new(Points(8.0), Points(8.0));
        let start = nsh_core::Point::new(frame.page.x + local.x, frame.page.y + local.y);
        let dx = (f32::from(percent) - f32::from(from)) * width / 100.0;
        let touch = |ui: &mut Self, phase, timestamp, delta| {
            ui.core.component_event(
                nsh_core::ROOT_ID,
                EventKind::Touch,
                &EventPayload::Touch(Box::new(TouchEvent {
                    phase,
                    timestamp,
                    activated: None,
                    modifiers: Default::default(),
                    points: vec![TouchPoint {
                        id: 1,
                        target: thumb,
                        path: vec![thumb],
                        page: nsh_core::Point::new(start.x + Points(delta), start.y),
                        location: nsh_core::Point::new(local.x + Points(delta), local.y),
                        changed: true,
                        pointer_type: PointerType::Mouse,
                        pressure: if matches!(phase, TouchPhase::Start | TouchPhase::Move) {
                            0.5
                        } else {
                            0.0
                        },
                        tilt_x: 0.0,
                        tilt_y: 0.0,
                        coalesced: Vec::new(),
                        eraser: false,
                        barrel: false,
                    }],
                })),
            );
            ui.settle_slider();
        };
        touch(self, TouchPhase::Start, 1.0, 0.0);
        touch(self, TouchPhase::Move, 17.0, dx);
        before_release(self);
        touch(self, TouchPhase::End, 33.0, dx);
    }
    fn adjust_intensity(&mut self) {
        let thumb = self.target("Frosted intensity");
        self.core.component_event(
            thumb,
            EventKind::AccessibilityAction,
            &EventPayload::Map(vec![(
                "actionName",
                nsh_core::PayloadValue::Str("increment".into()),
            )]),
        );
        self.commit();
    }
    fn target(&self, name: &str) -> NodeId {
        let mut matches: Vec<NodeId> = self
            .labels
            .iter()
            .filter(|(_, label)| label.as_str() == name)
            .map(|(id, _)| *id)
            .collect();
        matches.sort_unstable();
        let visible: Vec<NodeId> = matches
            .iter()
            .copied()
            .filter(|id| {
                self.core
                    .measure(*id)
                    .is_some_and(|measurement| measurement.frame.size.height > Points(0.0))
            })
            .collect();
        match visible.as_slice() {
            [only] => *only,
            _ => *matches.last().unwrap_or_else(|| panic!("{name}")),
        }
    }
    fn press(&mut self, name: &str) {
        assert!(self.core.component_event(
            self.target(name),
            EventKind::Press,
            &EventPayload::None
        ));
        self.commit();
    }
    fn engine<R: 'static>(&mut self, f: impl FnOnce(SettingsPanel) -> R + 'static) -> R {
        let result = Rc::new(RefCell::new(None));
        let output = result.clone();
        STEP.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                PANEL.with(|panel| {
                    *output.borrow_mut() = Some(f(panel.borrow().as_ref().unwrap().clone()))
                })
            }))
        });
        self.press("Fixture step");
        result.borrow_mut().take().unwrap()
    }
    fn poll_until(&mut self, ready: impl Fn(&Feedback) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let feedback = self.engine(|panel| {
                if let Some(update) = panel.worker.as_ref().and_then(|worker| worker.take()) {
                    if let Update::Saved {
                        category: Category::Appearance,
                        submission,
                        ..
                    } = &update
                    {
                        SAVED.with(|slot| slot.borrow_mut().push(*submission));
                    }
                    panel.apply(update);
                }
                panel.feedback.get()
            });
            if ready(&feedback) {
                return;
            }
            assert!(Instant::now() < deadline, "preference fixture timeout");
            std::thread::yield_now();
        }
    }
    fn has(&self, copy: &str) -> bool {
        self.texts.values().any(|text| text.contains(copy))
    }
}
fn store(path: &std::path::Path) -> ClientPreferenceStore {
    ClientPreferenceStore::remote(
        path,
        BackendId::parse("mounted-appearance").unwrap(),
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
    .unwrap()
}
#[test]
fn mounted_early_system_late_hydration_original_save_and_reopen_preserve_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("client-state-v4.json"));
    store
        .apply(&ClientPreferences::new(
            AppearancePreference::Dark,
            ThemePreset::Amber,
            Some("en-US".into()),
        ))
        .unwrap();
    let before = store.load_document().unwrap();
    let worker_store = store.clone();
    let (release, wait) = mpsc::channel();
    let worker = Preferences::start(move || {
        wait.recv().unwrap();
        Ok(worker_store)
    })
    .unwrap();
    let mut ui = Ui::new(Ok(worker));
    ui.press("Settings");
    ui.press("System");
    assert!(ui.props[&ui.target("System")].accessibility.state.selected);
    assert!(!ui.props[&ui.target("Dark")].accessibility.state.selected);
    assert!(!ui.has("Loading Appearance preferences"));
    release.send(()).unwrap();
    ui.poll_until(|view| view.loaded && !view.appearance.unsaved);
    assert!(!ui.has("Appearance preferences persisted."));
    TOASTS.with(|slot| assert!(slot.borrow().is_empty(), "hydration and success stay quiet"));
    let mut expected = before;
    expected.appearance = AppearancePreference::System;
    assert_eq!(store.load_document().unwrap(), expected);
    ui.press("Return to workspace");
    ui.press("Settings");
    assert!(ui.engine(|panel| panel.open.get()));
    SIBLING.with(|counts| assert_eq!(*counts.borrow(), (1, 0)));
}
#[test]
fn unified_save_retries_original_submission_without_early_success() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client-state-v4.json");
    let store = store(&path);
    let original = std::fs::read(&path).unwrap();
    let worker_store = store.clone();
    let worker = Preferences::start(move || Ok(worker_store)).unwrap();
    let mut ui = Ui::new(Ok(worker));
    ui.poll_until(|view| view.loaded);
    std::fs::write(&path, b"corrupt fixture").unwrap();
    ui.press("Light");
    ui.poll_until(|view| view.appearance.unsaved && view.appearance.error.is_some());
    assert!(!ui.has("Appearance preferences:"));
    TOASTS.with(|slot| {
        assert!(
            slot.borrow()
                .iter()
                .any(|text| text.contains("Appearance preferences:"))
        )
    });
    assert!(ui.has("Retry save"));
    assert!(!ui.has("Save"));
    assert!(ui.engine(|panel| panel.feedback.get().can_save()));
    let submission = SAVED.with(|slot| *slot.borrow().last().unwrap());
    ui.engine(|panel| {
        panel.apply(Update::Saved {
            category: Category::Appearance,
            revision: 0,
            submission: 0,
            result: Ok(()),
        })
    });
    assert!(ui.engine(|panel| panel.feedback.get().appearance.unsaved));
    std::fs::write(&path, original).unwrap();
    ui.press("Retry save");
    ui.poll_until(|view| {
        view.loaded && !view.appearance.unsaved && view.appearance.error.is_none()
    });
    assert!(!ui.engine(|panel| panel.feedback.get().can_save()));
    SAVED.with(|slot| assert_eq!(slot.borrow().as_slice(), &[submission, submission]));
    assert_eq!(
        store.load_document().unwrap().appearance,
        AppearancePreference::Light
    );
}
#[test]
fn unified_save_recovers_unsaved_choices_from_hidden_categories() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client-state-v4.json");
    let store = store(&path);
    let original = std::fs::read(&path).unwrap();
    let worker_store = store.clone();
    let worker = Preferences::start(move || Ok(worker_store)).unwrap();
    let mut ui = Ui::new(Ok(worker));
    ui.poll_until(|view| view.loaded);
    std::fs::write(&path, b"corrupt fixture").unwrap();
    ui.engine(|panel| {
        panel.choose(AppearancePreference::Light);
        panel.choose_preset(ThemePreset::Amber);
        panel.choose_font(FontTarget::Unified, Some("Custom Family".into()));
        panel.choose_locale(LocalePreference::System);
        panel.choose_syntax_theme(false, Some("light-id".into()));
        panel.choose_syntax_theme(true, Some("dark-id".into()));
    });
    ui.poll_until(|view| {
        [
            &view.appearance,
            &view.preset,
            &view.fonts,
            &view.locale,
            &view.syntax_light,
            &view.syntax_dark,
        ]
        .into_iter()
        .all(|category| category.unsaved && category.error.is_some())
    });
    std::fs::write(&path, original).unwrap();
    ui.press("Settings");
    ui.press("Fonts");
    ui.press("Retry save");
    ui.poll_until(|view| !view.can_save() && !view.fonts.flushing);
    ui.poll_until(|view| {
        [
            &view.appearance,
            &view.preset,
            &view.fonts,
            &view.locale,
            &view.syntax_light,
            &view.syntax_dark,
        ]
        .into_iter()
        .all(|category| !category.unsaved && category.error.is_none())
    });
    let persisted = store.load_document().unwrap();
    assert_eq!(persisted.appearance, AppearancePreference::Light);
    assert_eq!(persisted.theme_preset, ThemePreset::Amber);
    assert_eq!(persisted.fonts.unified.as_deref(), Some("Custom Family"));
    assert_eq!(persisted.syntax_themes.light.as_deref(), Some("light-id"));
    assert_eq!(persisted.syntax_themes.dark.as_deref(), Some("dark-id"));
}

#[test]
fn refused_bootstrap_retains_explicit_choice_without_saving_defaults() {
    let mut ui = Ui::new(Err("backend identity refused".into()));
    ui.press("Dark");
    let view = ui.engine(|panel| panel.feedback.get());
    assert!(!view.loaded && view.appearance.unsaved);
    assert!(!ui.has("backend identity refused"));
    TOASTS.with(|slot| {
        assert!(
            slot.borrow()
                .iter()
                .any(|text| text.contains("backend identity refused"))
        )
    });
    assert!(ui.props[&ui.target("Dark")].accessibility.state.selected);
    assert!(!ui.props[&ui.target("System")].accessibility.state.selected);
    ui.engine(|panel| panel.apply(Update::Loaded(SettingsPreferences::default())));
    assert!(ui.engine(|panel| panel.feedback.get().surface.is_some()));
}

#[test]
fn every_local_projection_is_available_while_daemon_opener_is_still_blocked() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use octarium_domain::settings::{
        fonts::FontPreferences,
        material::{MaterialIntensity, MaterialPreferences},
        syntax::SyntaxThemePreferences,
    };
    let opened = Arc::new(AtomicBool::new(false));
    let opening = opened.clone();
    let local = SettingsPreferences {
        appearance: AppearancePreference::Dark,
        theme_preset: ThemePreset::Amber,
        locale_override: Some("zh-CN".into()),
        shortcuts: Default::default(),
        fonts: FontPreferences {
            unified: Some("Local Family".into()),
            ..Default::default()
        },
        materials: MaterialPreferences {
            enabled: false,
            intensity: MaterialIntensity::new(35).unwrap(),
        },
        syntax: SyntaxThemePreferences {
            light: Some("local-light".into()),
            dark: Some("local-dark".into()),
        },
    };
    let expected = local.clone();
    let worker = Preferences::start_with_local(
        move || Ok(local),
        move || {
            opening.store(true, Ordering::Release);
            Err::<ClientPreferenceStore, _>("daemon offline".into())
        },
    )
    .unwrap();
    let mut ui = Ui::new(Ok(worker));
    ui.poll_until(|feedback| feedback.local_loaded);
    assert!(!opened.load(Ordering::Acquire));
    ui.engine(move |panel| {
        assert!(panel.local_ready().get());
        assert!(!panel.feedback.get().loaded);
        assert_eq!(panel.feedback.get().preferences, expected);
        assert_eq!(panel.theme_preset().get(), ThemePreset::Amber);
        assert_eq!(
            panel.locale_preference().get(),
            Some(LocalePreference::from_persisted(Some("zh-CN")))
        );
        for target in [FontTarget::Ui, FontTarget::File, FontTarget::Terminal] {
            let fallback = if target == FontTarget::Ui {
                "system-ui"
            } else {
                "monospace"
            };
            assert_eq!(
                panel.font_family(target).get(),
                format!("Local Family, {fallback}")
            );
        }
        assert_eq!(panel.material_preferences().get(), expected.materials);
        assert_eq!(panel.syntax_themes().get(), expected.syntax);
        panel.activate_preferences();
    });
    ui.poll_until(|feedback| feedback.surface.is_some());
    assert!(opened.load(Ordering::Acquire));
    assert_eq!(
        ui.engine(|panel| panel.theme_preset().get()),
        ThemePreset::Amber
    );
}

#[test]
fn locale_gateway_is_absent_until_validated_hydration() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("preferences.json"));
    store
        .apply(&ClientPreferences::new(
            AppearancePreference::Dark,
            ThemePreset::Amber,
            Some("en-US".into()),
        ))
        .unwrap();
    let (release, wait) = mpsc::channel();
    let worker = Preferences::start(move || {
        wait.recv().unwrap();
        Ok(store)
    })
    .unwrap();
    let mut ui = Ui::new(Ok(worker));
    assert_eq!(ui.engine(|panel| panel.locale_preference().get()), None);
    ui.engine(|panel| panel.choose_locale(LocalePreference::System));
    assert_eq!(ui.engine(|panel| panel.locale_preference().get()), None);
    release.send(()).unwrap();
    ui.poll_until(|view| view.loaded && !view.locale.unsaved);
    assert_eq!(
        ui.engine(|panel| panel.locale_preference().get()),
        Some(LocalePreference::System)
    );
}

#[test]
fn categories_and_drafts_survive_narrow_list_detail_and_reopen() {
    let mut ui = Ui::new(Err("offline fixture".into()));
    ui.press("Settings");
    ui.press("Fonts");
    let input = ui.target("Unified font");
    assert!(ui.core.component_event(
        input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "Draft Family".into(),
            count: 1
        }
    ));
    ui.commit();
    ui.press("Appearance");
    ui.core
        .set_viewport(nsh_core::Size::new(Points(480.0), Points(700.0)));
    ui.commit();
    // Modern keeps one retained sidebar/page tree; compact navigation is a
    // shell overlay rather than the retired feature-local list/detail pager.
    ui.press("Fonts");
    assert!(ui.engine(|panel| panel.detail.get()));
    assert_eq!(ui.target("Unified font"), input);
    assert_eq!(
        ui.inputs.get(&input).map(String::as_str),
        Some("Draft Family")
    );
    ui.press("Return to workspace");
    ui.press("Settings");
    assert_eq!(ui.target("Unified font"), input);
    assert_eq!(
        ui.inputs.get(&input).map(String::as_str),
        Some("Draft Family")
    );
    SIBLING.with(|counts| assert_eq!(*counts.borrow(), (1, 0)));
}

#[test]
fn font_page_uses_one_primary_selector_and_retains_custom_entry_on_request() {
    let mut ui = Ui::new(Err("offline fixture".into()));
    ui.press("Settings");
    ui.press("Fonts");
    let retained_input = ui.target("Unified font");
    assert!(
        ui.core
            .measure(retained_input)
            .is_none_or(|measurement| measurement.frame.size.height == Points(0.0)),
        "font rows should not expose a permanent custom-family input"
    );
    let picker = ui
        .labels
        .values()
        .find(|s| s.starts_with("Unified font:"))
        .unwrap()
        .clone();
    ui.press(&picker);
    ui.press("System default");
    assert_eq!(
        ui.engine(|panel| panel
            .feedback
            .get()
            .preferences
            .fonts
            .get(FontTarget::Unified)
            .map(str::to_owned)),
        None
    );
    ui.press(&picker);
    ui.press("Enter a family name");
    let input = ui.target("Unified font");
    assert_eq!(
        input, retained_input,
        "custom entry must retain its native input"
    );
    assert!(
        ui.core
            .measure(input)
            .is_some_and(|measurement| measurement.frame.size.height > Points(0.0))
    );
    let selector = ui.target(&picker);
    for (window_width, content_width) in [(1440.0, 1120.0), (560.0, 524.0), (320.0, 284.0)] {
        ui.core.set_environment(nsh_core::element::Environment {
            window: nsh_core::Size::new(Points(window_width), Points(1800.0)),
            ..Default::default()
        });
        ui.core
            .set_viewport(nsh_core::Size::new(Points(content_width), Points(1800.0)));
        ui.commit();
        let field = ui.core.measure(input).unwrap();
        let trigger = ui.core.measure(selector).unwrap();
        assert!(
            (field.page.x.0 - trigger.page.x.0).abs() < 0.1
                && (field.frame.size.width.0 - trigger.frame.size.width.0).abs() < 0.1,
            "custom field must align beneath its selector at {window_width}: {field:?} / {trigger:?}"
        );
        assert!(field.page.y.0 >= trigger.page.y.0 + trigger.frame.size.height.0);
    }
    assert!(ui.core.component_event(
        input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "Custom Family".into(),
            count: 1
        }
    ));
    ui.commit();
    let apply = *ui
        .labels
        .iter()
        .find(|(id, label)| {
            label.as_str() == "Apply change"
                && ui
                    .core
                    .measure(**id)
                    .is_some_and(|measurement| measurement.frame.size.height > Points(0.0))
        })
        .expect("visible custom-family apply action")
        .0;
    assert!(
        ui.core
            .component_event(apply, EventKind::Press, &EventPayload::None)
    );
    ui.commit();
    assert_eq!(
        ui.engine(|panel| panel
            .feedback
            .get()
            .preferences
            .fonts
            .get(FontTarget::Unified)
            .map(str::to_owned)),
        Some("Custom Family".into())
    );
}

#[test]
fn shortcut_recording_changes_binding_only_on_save() {
    use nsh_core::{KeyEvent, keymap::Modifiers};
    use octarium_domain::settings::shortcuts::{Platform, Shortcut, ShortcutOverride};

    let mut ui = Ui::new(Err("offline fixture".into()));
    ui.press("Settings");
    ui.press("Keyboard shortcuts");
    let open = |ui: &mut Ui| {
        ui.press("Shortcut options: Send message");
        ui.press("Rebind");
    };
    let platform = Platform::current();
    let send_key = |ui: &mut Ui, key: &str, shift| {
        let target = ui.target("Press the new key combination.");
        let mut event = KeyEvent::default();
        event.key = key.to_owned().into();
        event.modifiers = Modifiers {
            cmd: platform == Platform::MacOs,
            ctrl: platform == Platform::Other,
            shift,
            ..Default::default()
        };
        event.default_prevented = true;
        assert!(
            ui.core
                .component_event(target, EventKind::KeyDown, &EventPayload::Key(event))
        );
        ui.commit();
    };
    let binding = |ui: &mut Ui| {
        ui.engine(|panel| {
            panel
                .shortcuts()
                .get()
                .override_for(Shortcut::ComposerSend)
                .cloned()
        })
    };

    open(&mut ui);
    send_key(&mut ui, "B", true);
    assert!(
        ui.texts
            .values()
            .any(|value| value == "Already assigned to Toggle sidebar.")
    );
    send_key(&mut ui, "J", true);
    assert_eq!(binding(&mut ui), None);
    ui.press("Cancel");
    assert_eq!(binding(&mut ui), None);

    open(&mut ui);
    send_key(&mut ui, "J", true);
    assert_eq!(binding(&mut ui), None);
    ui.press("Save shortcut");
    let expected = if platform == Platform::MacOs {
        "cmd-shift-j"
    } else {
        "ctrl-shift-j"
    };
    assert_eq!(
        binding(&mut ui),
        Some(ShortcutOverride::Bound(expected.into()))
    );
}

#[test]
fn unified_size_updates_the_other_steppers_until_overridden() {
    let mut ui = Ui::new(Err("offline fixture".into()));
    ui.press("Settings");
    ui.press("Fonts");
    let size = |ui: &mut Ui, target| ui.engine(move |panel| panel.resolved_font_size(target).get());
    ui.press("Unified font — increase font size");
    for target in FontTarget::ALL {
        assert_eq!(size(&mut ui, target), Some(15));
    }
    ui.press("File editor — decrease font size");
    assert_eq!(size(&mut ui, FontTarget::File), Some(14));
    ui.press("Unified font — increase font size");
    assert_eq!(size(&mut ui, FontTarget::File), Some(14));
    assert_eq!(size(&mut ui, FontTarget::Ui), Some(16));
    ui.press("File editor — Reset font size");
    assert_eq!(size(&mut ui, FontTarget::File), Some(16));
    ui.press("Unified font — Reset font size");
    assert_eq!(size(&mut ui, FontTarget::File), None);
    assert_eq!(size(&mut ui, FontTarget::Terminal), None);
}

#[test]
fn terminal_font_stepper_validates_input_and_keeps_its_geometry() {
    let mut ui = Ui::new(Err("offline fixture".into()));
    ui.press("Settings");
    ui.press("Fonts");
    let size = || "Terminal font size";
    let minus = "Decrease terminal font size";
    let plus = "Increase terminal font size";
    let input = ui.target(size());
    let effective = |ui: &mut Ui| ui.engine(|panel| panel.terminal_typography().get().0);
    assert_eq!(effective(&mut ui), 13);
    ui.press(plus);
    assert_eq!(effective(&mut ui), 14);
    let edit = |ui: &mut Ui, value: &str, event| {
        let payload = EventPayload::Text {
            text: value.into(),
            count: 1,
        };
        assert!(
            ui.core
                .component_event(input, EventKind::ChangeText, &payload)
        );
        ui.commit();
        let payload = if event == EventKind::Blur {
            EventPayload::None
        } else {
            payload
        };
        assert!(ui.core.component_event(input, event, &payload));
        ui.commit();
    };
    edit(&mut ui, "99", EventKind::SubmitEditing);
    assert_eq!(effective(&mut ui), 32);
    assert!(ui.props[&ui.target(plus)].accessibility.state.disabled);
    edit(&mut ui, "oops", EventKind::Blur);
    assert_eq!(ui.inputs[&input], "32");
    edit(&mut ui, "", EventKind::SubmitEditing);
    assert_eq!(ui.inputs[&input], "32");
    edit(&mut ui, "1", EventKind::Blur);
    assert_eq!(effective(&mut ui), 8);
    assert!(ui.props[&ui.target(minus)].accessibility.state.disabled);
    ui.press(plus);
    ui.press(minus);
    assert_eq!(effective(&mut ui), 8);

    let selector_label = ui
        .labels
        .values()
        .find(|s| s.starts_with("Terminal:"))
        .unwrap()
        .clone();
    let selector = ui.target(&selector_label);
    let stepper = ui.parents[&input];
    for (viewport_width, runner, side_by_side) in [
        (1120.0, (1440.0, 1800.0), true),
        // With the directory beside it, the font row has less than 356 pt.
        (784.0, (820.0, 1800.0), false),
        (284.0, (320.0, 1800.0), false),
        // GPUI Fast reports the invisible runner, not the window laid out by Core.
        (1120.0, (1.0, 1.0), true),
        (284.0, (1.0, 1.0), false),
        (1120.0, (1.0, 1.0), true),
    ] {
        ui.core
            .set_viewport(nsh_core::Size::new(Points(viewport_width), Points(1800.0)));
        ui.core.set_environment(nsh_core::element::Environment {
            window: nsh_core::Size::new(Points(runner.0), Points(runner.1)),
            ..Default::default()
        });
        ui.commit();
        let trigger = ui.core.measure(selector).unwrap();
        let step = ui.core.measure(stepper).unwrap();
        assert_eq!(step.frame.size.width.0, dimension::SETTINGS_FONT_STEPPER);
        let context =
            format!("viewport {viewport_width}, runner {runner:?}: {trigger:?} / {step:?}");
        if side_by_side {
            assert_eq!(trigger.page.y, step.page.y, "{context}");
            assert!(
                trigger.page.x.0 + trigger.frame.size.width.0 <= step.page.x.0,
                "{context}"
            );
            assert_eq!(
                trigger.frame.size.width.0,
                dimension::SETTINGS_FONT_SELECT,
                "{context}"
            );
        } else {
            assert!(
                step.page.y.0 >= trigger.page.y.0 + trigger.frame.size.height.0,
                "{context}"
            );
        }
        assert_eq!(
            trigger.frame.size.height, step.frame.size.height,
            "{context}"
        );
        assert!(
            step.page.x.0 + step.frame.size.width.0 <= viewport_width,
            "{context}"
        );
    }
}

#[test]
fn injected_font_catalog_is_searchable_without_mutating_saved_overrides() {
    let mut ui = Ui::split(Err("offline fixture".into()));
    ui.press("Settings");
    ui.press("Fonts");
    ui.engine(|panel| {
        panel.choose_font(FontTarget::Unified, Some("Unavailable Custom".into()));
        panel.set_font_catalog(Ok(vec![
            "Zeta Family".into(),
            "Alpha Family".into(),
            "alpha family".into(),
            String::new(),
        ]));
        assert_eq!(
            panel.font_catalog.get().unwrap(),
            vec!["Alpha Family", "Zeta Family"]
        );
    });
    let picker = ui
        .labels
        .values()
        .find(|s| s.starts_with("Unified font:"))
        .unwrap()
        .clone();
    ui.press(&picker);
    assert!(ui.engine(|panel| panel.font_picker_open.get()));
    ui.press("Appearance");
    ui.press("Return to workspace");
    assert_eq!(ui.engine(|panel| panel.page.get()), Page::Fonts);
    assert!(ui.engine(|panel| panel.open.get()));
    let search = ui.target("Search installed fonts");
    let field = ui.core.measure(search).unwrap();
    let popup = ui.core.measure(ui.parents[&search]).unwrap();
    let inset = dimension::SETTINGS_SEARCH_INSET;
    assert!(
        field.frame.size.height.0 >= style::typography::SETTINGS_SEARCH.line_height + inset * 2.0,
        "search field {field:?}, popup {popup:?}"
    );
    assert!(field.frame.origin.x.0 >= space::SM);
    assert!(field.frame.origin.y.0 >= space::SM);
    assert!(popup.frame.size.width.0 >= field.frame.size.width.0 + space::SM * 2.0);
    let sidebar_search = ui.target("Find a settings category");
    let sidebar_style = &ui.styles[&ui.parents[&sidebar_search]];
    let field_style = &ui.styles[&search];
    assert_ne!(
        field_style.background_color, sidebar_style.background_color,
        "the popup search must read as an inset editable field, not menu chrome"
    );
    assert_eq!(field_style.border_radius, sidebar_style.border_radius);
    assert!(field_style.borders.is_visible());
    assert!(ui.core.component_event(
        search,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "missing family".into(),
            count: 1
        }
    ));
    ui.commit();
    assert!(ui.has("No matching settings"));
    assert_eq!(
        ui.engine(|panel| panel
            .feedback
            .get()
            .preferences
            .fonts
            .get(FontTarget::Unified)
            .map(str::to_owned)),
        Some("Unavailable Custom".into())
    );
    assert!(ui.core.component_event(
        search,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: "Alpha".into(),
            count: 2
        }
    ));
    ui.commit();
    assert!(ui.has("Alpha Family"));
    ui.press("Alpha Family");
    assert!(!ui.engine(|panel| panel.font_picker_open.get()));
    assert_eq!(
        ui.engine(|panel| panel
            .feedback
            .get()
            .preferences
            .fonts
            .get(FontTarget::Unified)
            .map(str::to_owned)),
        Some("Alpha Family".into())
    );
    ui.engine(|panel| panel.set_font_catalog(Err("enumeration unavailable".into())));
    assert_eq!(
        ui.engine(|panel| panel
            .feedback
            .get()
            .preferences
            .fonts
            .get(FontTarget::Unified)
            .map(str::to_owned)),
        Some("Alpha Family".into())
    );
}

#[test]
fn native_composition_blocks_navigation_and_done_until_composition_ends() {
    use nsh_core::PayloadValue;
    let mut ui = Ui::new(Err("offline fixture".into()));
    ui.press("Settings");
    ui.press("Fonts");
    let input = ui.target("Unified font");
    assert!(ui.core.component_event(
        input,
        EventKind::CompositionChange,
        &EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(true)),
            ("text", PayloadValue::Str("拼".into())),
        ])
    ));
    ui.commit();
    assert!(ui.engine(|panel| panel.composing.get()));
    // Direct event delivery is stricter than native hit testing: handlers also
    // defend themselves while the native controls are disabled.
    ui.press("Appearance");
    ui.press("Return to workspace");
    assert_eq!(ui.engine(|panel| panel.page.get()), Page::Fonts);
    assert!(ui.engine(|panel| panel.open.get()));
    assert!(ui.core.component_event(
        input,
        EventKind::CompositionChange,
        &EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(false)),
            ("text", PayloadValue::Str(String::new())),
        ])
    ));
    ui.commit();
    ui.press("Appearance");
    assert_eq!(ui.engine(|panel| panel.page.get()), Page::Appearance);
    ui.press("Return to workspace");
    assert!(!ui.engine(|panel| panel.open.get()));
}

#[test]
fn copy_callback_is_reactive_without_remounting_inputs() {
    let mut ui = Ui::split(Err("offline fixture".into()));
    let input = ui.target("Unified font");
    let search = ui.target("Find a settings category");
    let chinese = ui.engine(|panel| {
        let chinese = signal(false);
        panel.set_copy(Rc::new(move |id, args| {
            use octarium_domain::settings::locale::SupportedLocale;
            use octarium_i18n::{I18n, message::UiValue};
            let locale = if chinese.get() {
                SupportedLocale::ZhCn
            } else {
                SupportedLocale::EnUs
            };
            let args = args
                .iter()
                .map(|(key, value)| (*key, UiValue::Text(value.clone())))
                .collect::<Vec<_>>();
            I18n::new(locale).tr(id, &args)
        }));
        chinese
    });
    ui.press("Settings");
    let feedback_count = TOASTS.with(|slot| slot.borrow().len());
    ui.engine(move |_| chinese.set(true));
    TOASTS.with(|slot| {
        assert_eq!(
            slot.borrow().len(),
            feedback_count,
            "locale changes must not replay retained failures"
        )
    });
    assert!(ui.has("设置"));
    assert_eq!(ui.target("统一字体"), input);
    assert_eq!(ui.target("查找设置分类"), search);
}

#[test]
fn split_navigation_search_and_resize_keep_one_input_and_workspace() {
    let mut ui = Ui::split(Err("offline fixture".into()));
    ui.press("Settings");
    ui.press("Fonts");
    let input = ui.target("Unified font");
    let search = ui.target("Find a settings category");
    for (id, value) in [(input, "Draft Family"), (search, "  coDE  ")] {
        assert!(ui.core.component_event(
            id,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: value.into(),
                count: 1
            }
        ));
        ui.commit();
    }
    // The query filters localized category captions only. It never changes the
    // current page or submits a preference, even if that page is not a match.
    assert_eq!(ui.engine(|panel| panel.title().get()), T::SettingsFonts);
    assert!(!ui.engine(|panel| panel.feedback.get().fonts.unsaved));
    ui.press("Code highlighting");
    assert_eq!(
        ui.engine(|panel| panel.title().get()),
        T::SettingsCodeHighlighting
    );
    ui.core
        .set_viewport(nsh_core::Size::new(Points(500.0), Points(700.0)));
    ui.commit();
    ui.core
        .set_viewport(nsh_core::Size::new(Points(1600.0), Points(900.0)));
    ui.commit();
    ui.press("Return to workspace");
    ui.press("Settings");
    assert_eq!(ui.target("Unified font"), input);
    assert_eq!(
        ui.inputs.get(&input).map(String::as_str),
        Some("Draft Family")
    );
    assert_eq!(ui.target("Find a settings category"), search);
    assert_eq!(ui.inputs.get(&search).map(String::as_str), Some("  coDE  "));
    assert!(ui.has("SettingsCodeHighlighting"));
    SIBLING.with(|counts| assert_eq!(*counts.borrow(), (1, 0)));
}

#[test]
fn settings_search_enter_opens_first_match_only_after_ime_commit() {
    use nsh_core::PayloadValue;
    let mut ui = Ui::split(Err("offline fixture".into()));
    ui.press("Settings");
    let search = ui.target("Find a settings category");
    let text = EventPayload::Text {
        text: "code".into(),
        count: 1,
    };
    let set_composing = |composing| {
        EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(composing)),
            ("text", PayloadValue::Str(String::new())),
        ])
    };
    assert!(
        ui.core
            .component_event(search, EventKind::ChangeText, &text)
    );
    ui.commit();
    assert!(
        ui.core
            .component_event(search, EventKind::CompositionChange, &set_composing(true))
    );
    ui.commit();
    ui.core
        .component_event(search, EventKind::SubmitEditing, &text);
    ui.commit();
    assert_eq!(
        ui.engine(|panel| panel.title().get()),
        T::SettingsAppearance
    );
    assert!(
        ui.core
            .component_event(search, EventKind::CompositionChange, &set_composing(false))
    );
    ui.commit();
    assert!(
        ui.core
            .component_event(search, EventKind::SubmitEditing, &text)
    );
    ui.commit();
    assert_eq!(
        ui.engine(|panel| panel.title().get()),
        T::SettingsCodeHighlighting
    );
}

#[test]
fn material_controls_save_live_choices_and_disabling_retains_strength_and_sibling() {
    use octarium_domain::settings::material::{MaterialIntensity, MaterialPreferences};
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("client-state-v4.json"));
    let original = store.clone();
    let mut ui = Ui::split(Preferences::start(move || Ok(original)));
    ui.poll_until(|feedback| feedback.loaded);
    ui.press("Settings");
    assert!(ui.has("Frosted intensity"));
    ui.drag_intensity(88, |ui| {
        assert_eq!(
            ui.engine(|panel| panel.material_preferences().get().intensity.percent()),
            88,
            "updates before pointer release"
        );
        assert!(ui.has("88%"));
    });
    ui.poll_until(|feedback| !feedback.materials.unsaved);
    assert_eq!(
        store.load_materials().unwrap().intensity,
        MaterialIntensity::new(88).unwrap()
    );
    ui.press("Transparent shell");
    ui.poll_until(|feedback| !feedback.materials.unsaved);
    let expected = MaterialPreferences {
        enabled: false,
        intensity: MaterialIntensity::new(88).unwrap(),
    };
    assert_eq!(store.load_materials().unwrap(), expected);
    ui.drag_intensity(52, |_| {});
    assert_eq!(
        ui.engine(|panel| panel.material_preferences().get()),
        expected,
        "disabled controls cannot change intensity"
    );
    ui.press("Transparent shell");
    ui.poll_until(|feedback| !feedback.materials.unsaved);
    assert_eq!(
        store.load_materials().unwrap(),
        MaterialPreferences {
            enabled: true,
            ..expected
        }
    );
    ui.drag_intensity(37, |ui| {
        assert_eq!(
            ui.engine(|panel| panel.material_preferences().get().intensity.percent()),
            37,
            "continuous percentage, not tiers"
        );
    });
    ui.poll_until(|feedback| !feedback.materials.unsaved);
    assert_eq!(store.load_materials().unwrap().intensity.percent(), 37);
    ui.press("Return to workspace");
    ui.press("Settings");
    assert_eq!(
        ui.engine(|panel| panel.material_preferences().get().intensity.percent()),
        37
    );
    SIBLING.with(|counts| assert_eq!(*counts.borrow(), (1, 0)));
    ui.press("Reset group · Appearance");
    ui.poll_until(|feedback| {
        !feedback.appearance.unsaved && !feedback.preset.unsaved && !feedback.materials.unsaved
    });
    assert_eq!(
        store.load_materials().unwrap(),
        MaterialPreferences::default()
    );
}

#[test]
fn per_page_reset_uses_existing_custody_without_clearing_other_categories() {
    let mut ui = Ui::split(Err("offline fixture".into()));
    ui.engine(|panel| {
        panel.choose(AppearancePreference::Dark);
        panel.choose_preset(ThemePreset::Amber);
        panel.choose_material_enabled(false);
        panel.choose_material_intensity(MaterialIntensity::new(88).unwrap());
        panel.choose_font(FontTarget::Unified, Some("Retained Font".into()));
        panel.choose_locale(LocalePreference::Explicit(
            octarium_domain::settings::locale::SupportedLocale::ZhCn,
        ));
        panel.choose_syntax_theme(false, Some("real-light-id".into()));
        panel.choose_syntax_theme(true, Some("real-dark-id".into()));
    });
    ui.press("Reset group · Appearance");
    let feedback = ui.engine(|panel| panel.feedback.get());
    assert_eq!(
        feedback.preferences.appearance,
        AppearancePreference::default()
    );
    assert_eq!(feedback.preferences.theme_preset, ThemePreset::default());
    assert_eq!(
        feedback.preferences.fonts.get(FontTarget::Unified),
        Some("Retained Font")
    );
    assert_eq!(
        feedback.preferences.locale_override.as_deref(),
        Some("zh-CN")
    );
    assert_eq!(
        feedback.preferences.syntax.light.as_deref(),
        Some("real-light-id")
    );
    assert!(feedback.appearance.unsaved && feedback.preset.unsaved && feedback.materials.unsaved);
    assert_eq!(
        feedback.preferences.materials,
        MaterialPreferences::default()
    );
    ui.press("Code highlighting");
    ui.press("Reset group · Code highlighting");
    let feedback = ui.engine(|panel| panel.feedback.get());
    assert_eq!(
        feedback.preferences.syntax,
        SyntaxThemePreferences::default()
    );
    assert!(feedback.syntax_light.unsaved && feedback.syntax_dark.unsaved);
    assert_eq!(
        feedback.preferences.fonts.get(FontTarget::Unified),
        Some("Retained Font")
    );
    ui.press("Fonts");
    ui.press("Reset group · Fonts");
    assert_eq!(
        ui.engine(|panel| panel.feedback.get().preferences.fonts),
        octarium_domain::settings::fonts::FontPreferences::default()
    );
    ui.press("Language");
    ui.press("Reset group · Language");
    assert_eq!(
        ui.engine(|panel| panel.feedback.get().preferences.locale_override),
        None
    );
}

#[test]
fn search_marked_text_blocks_navigation_close_reset_and_titlebar_toggle() {
    use nsh_core::PayloadValue;
    let mut ui = Ui::split(Err("offline fixture".into()));
    ui.press("Settings");
    let search = ui.target("Find a settings category");
    let composition = |composing| {
        EventPayload::Map(vec![
            ("composing", PayloadValue::Bool(composing)),
            ("text", PayloadValue::Str(String::new())),
        ])
    };
    assert!(
        ui.core
            .component_event(search, EventKind::CompositionChange, &composition(true))
    );
    ui.commit();
    ui.press("Fonts");
    ui.press("Reset group · Appearance");
    ui.press("Dark");
    let locale = ui.target("Choose the language used in the Octarium interface.");
    assert!(ui.props[&locale].accessibility.state.disabled);
    assert!(
        !ui.props[&locale]
            .accessibility
            .state
            .expanded
            .unwrap_or(false)
    );
    ui.press("Transparent shell");
    ui.adjust_intensity();
    ui.press("Return to workspace");
    ui.press("Settings");
    ui.engine(|panel| panel.toggle_dark());
    assert_eq!(
        ui.engine(|panel| panel.title().get()),
        T::SettingsAppearance
    );
    assert!(ui.engine(|panel| panel.open.get()));
    assert!(!ui.engine(|panel| panel.feedback.get().appearance.unsaved));
    assert!(!ui.engine(|panel| panel.feedback.get().locale.unsaved));
    assert_eq!(
        ui.engine(|panel| panel.material_preferences().get()),
        MaterialPreferences::default()
    );
    assert!(!ui.engine(|panel| panel.feedback.get().materials.unsaved));
    assert!(
        ui.core
            .component_event(search, EventKind::CompositionChange, &composition(false))
    );
    ui.commit();
    ui.engine(|panel| panel.toggle_dark());
    assert!(ui.engine(|panel| panel.is_dark().get()));
    assert_eq!(
        ui.engine(|panel| panel.feedback.get().preferences.appearance),
        AppearancePreference::Dark
    );
    ui.engine(|panel| panel.toggle_dark());
    assert!(!ui.engine(|panel| panel.is_dark().get()));
    assert_eq!(
        ui.engine(|panel| panel.feedback.get().preferences.appearance),
        AppearancePreference::Light
    );
    ui.press("Return to workspace");
    assert!(!ui.engine(|panel| panel.open.get()));
}

#[test]
fn syntax_import_cancellation_and_owner_replacement_release_navigation_pin() {
    use super::super::syntax::{SyntaxActions, SyntaxCatalogView, SyntaxOwner};
    let mut ui = Ui::new(Err("offline fixture".into()));
    ui.press("Settings");
    ui.press("Code highlighting");
    ui.engine(|panel| {
        panel.attach_syntax_resources(
            SyntaxCatalogView {
                owner: SyntaxOwner(1),
                themes: vec![],
                syntax_revision: 1,
                theme_revision: 1,
                diagnostics: vec![],
            },
            SyntaxActions {
                reload: Rc::new(|| Err("not started".into())),
                import: Some(Rc::new(|| Box::pin(async { Ok(None) }))),
            },
        )
    });
    ui.press("Import resources");
    ui.core.run_component_tasks();
    ui.commit();
    assert!(!ui.engine(|panel| panel.syntax_picker_open.get()));
    assert!(!ui.has("not confirmed"));
    ui.engine(|panel| {
        let replacement = panel.clone();
        panel.attach_syntax_resources(
            SyntaxCatalogView {
                owner: SyntaxOwner(1),
                themes: vec![],
                syntax_revision: 1,
                theme_revision: 1,
                diagnostics: vec![],
            },
            SyntaxActions {
                reload: Rc::new(|| Err("not started".into())),
                import: Some(Rc::new(move || {
                    let panel = replacement.clone();
                    Box::pin(async move {
                        panel.attach_syntax_resources(
                            SyntaxCatalogView {
                                owner: SyntaxOwner(2),
                                themes: vec![],
                                syntax_revision: 1,
                                theme_revision: 1,
                                diagnostics: vec![],
                            },
                            SyntaxActions {
                                reload: Rc::new(|| Err("not started".into())),
                                import: None,
                            },
                        );
                        Ok(Some(super::super::syntax::SyntaxRequest(1)))
                    })
                })),
            },
        );
    });
    ui.press("Import resources");
    ui.core.run_component_tasks();
    ui.commit();
    assert!(!ui.engine(|panel| panel.syntax_picker_open.get()));
    ui.press("Appearance");
    assert_eq!(ui.engine(|panel| panel.page.get()), Page::Appearance);
    ui.press("Code highlighting");
    ui.engine(|panel| {
        panel.actions.update(|actions| {
            actions.as_mut().unwrap().import = Some(Rc::new(|| Box::pin(std::future::pending())));
        });
    });
    ui.press("Import resources");
    ui.core.run_component_tasks();
    ui.commit();
    assert!(ui.engine(|panel| panel.syntax_picker_open.get()));
    ui.engine(|panel| {
        panel
            .actions
            .update(|actions| actions.as_mut().unwrap().import = None)
    });
    ui.core.run_component_tasks();
    ui.commit();
    assert!(!ui.engine(|panel| panel.syntax_picker_open.get()));
}
