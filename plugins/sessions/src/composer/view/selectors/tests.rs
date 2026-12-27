use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use morino_api::commands::ModelChoice;
use morino_plugin_sdk::i18n::I18n;
use morino_ui_kit::style::MobileSurface;
use nsh_core::{ApproxTextEngine, Core, MountItem, Points, element::Root};

use super::*;
use crate::style::typography::PICKER_DETAIL;

mod initial_layout;
mod search;

thread_local! {
    static CHOICE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(24) };
}

#[component]
fn GeometryFixture() -> impl IntoElement {
    provide_context(MobileSurface(computed(|| false)));
    view()
        .w(px(crate::style::dimension::COMPOSER_THINKING_POPUP))
        .child(
            picker_row(true)
                .role(Some(AccessibilityRole::MenuItemRadio))
                .checked(Some(true))
                .accessibility_label("thinking row")
                .child(
                    view()
                        .label("content")
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            text("High reasoning")
                                .truncate()
                                .modern_type(typography::PICKER_OPTION),
                        ),
                ),
        )
}
#[component]
fn ModelGeometryFixture() -> impl IntoElement {
    view()
        .w(px(crate::style::dimension::COMPOSER_PICKER_POPUP))
        .child(
            picker_row(true)
                .role(Some(AccessibilityRole::MenuItemRadio))
                .checked(Some(true))
                .accessibility_label("model row")
                .child(
                    view()
                        .label("model content")
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(2.25))
                        .child(
                            text("Long model title that cannot grow the popup beyond its viewport")
                                .truncate()
                                .modern_type(typography::PICKER_OPTION),
                        )
                        .child(
                            text("Long description from the actual advertised choice")
                                .truncate()
                                .modern_type(PICKER_DETAIL),
                        ),
                ),
        )
}
#[test]
fn two_line_model_uses_bounded_content_not_a_stacked_indicator() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(
            Points(crate::style::dimension::COMPOSER_PICKER_POPUP),
            Points(500.0),
        ),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<ModelGeometryFixture>(|| ()));
    let mut frames = HashMap::new();
    let mut labels = HashMap::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::ViewProps { id, props } => {
                if let Some(label) = props.accessibility.label {
                    labels.insert(label.to_string(), id);
                }
            }
            MountItem::Frame { id, frame } => {
                frames.insert(id, frame);
            }
            _ => {}
        }
    }
    let row = frames[&labels["model row"]];
    let content = frames[&labels["model content"]];
    assert!(
        row.size.height.0 <= 51.0,
        "two text lines stay bounded in the approximate engine: {row:?}"
    );
    assert!(content.origin.x.0 + content.size.width.0 <= row.size.width.0 - 33.0);
    assert!(content.origin.y.0 < 12.0);
}

#[test]
fn picker_rows_grow_with_the_window_and_stop_at_the_popup_cap() {
    let inset = 2.0 * (dimension::COMPOSER_POPUP_INSET + dimension::BORDER);
    let cap = crate::style::dimension::COMPOSER_POPUP_MAX_HEIGHT - inset;
    let short = 300.0 * crate::style::dimension::COMPOSER_POPUP_HEIGHT_FRACTION - inset;
    assert!(
        (picker_list_max_height(Some(300.0)) - short).abs() < 0.01,
        "a short window takes its fraction, not the cap: {}",
        picker_list_max_height(Some(300.0))
    );
    assert!(
        (picker_list_max_height(Some(2000.0)) - cap).abs() < 0.01,
        "a tall window stops at the popup cap: {}",
        picker_list_max_height(Some(2000.0))
    );
    assert!(
        picker_list_max_height(Some(2000.0)) > picker_list_max_height(Some(300.0)),
        "the row area grows with the window"
    );
    assert_eq!(picker_list_max_height(Some(10.0)), 0.0);
    // The GPUI Fast host reports its invisible runner window instead of the
    // window the app draws in; a report that cannot bound a popup must not
    // collapse the rows it holds.
    assert_eq!(picker_list_max_height(None), cap);
    assert_eq!(
        viewport::room(1.0, 0.0, dimension::VIEWPORT_BOUNDING_FLOOR),
        None
    );
    assert_eq!(
        viewport::room(900.0, 0.0, dimension::VIEWPORT_BOUNDING_FLOOR),
        Some(900.0)
    );
}

#[component]
fn MarkedAgentRowFixture() -> impl IntoElement {
    let mark = morino_ui_kit::brand::agent_mark("codex-acp").expect("codex mark");
    view()
        .w(px(picker_popup_width(ComposerPickerKind::Agent)))
        .child(
            // Mirrors the production row: content first, mark last, because the
            // row reverses its children so the check mark keeps the outer edge.
            picker_row(true)
                .role(Some(AccessibilityRole::MenuItemRadio))
                .accessibility_label("agent row")
                .child(
                    view()
                        .label("agent content")
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            text("Codex ACP（实验）")
                                .truncate()
                                .modern_type(typography::PICKER_OPTION),
                        ),
                )
                .child(row_mark(mark)),
        )
}

#[test]
fn an_agent_row_marks_its_product_before_the_text() {
    let width = picker_popup_width(ComposerPickerKind::Agent);
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(width), Points(500.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<MarkedAgentRowFixture>(|| ()));
    let mut frames = HashMap::new();
    let mut labels = HashMap::new();
    let mut drawing = None;
    for item in core.commit().unwrap().items {
        match item {
            MountItem::ViewProps { id, props } => {
                if let Some(label) = props.accessibility.label {
                    labels.insert(label.to_string(), id);
                }
            }
            MountItem::Frame { id, frame } => {
                frames.insert(id, frame);
            }
            MountItem::Canvas { id, .. } => drawing = Some(id),
            _ => {}
        }
    }
    let mark = frames[&drawing.expect("the row draws its agent mark")];
    let content = frames[&labels["agent content"]];
    let row = frames[&labels["agent row"]];
    assert_eq!(mark.size.width.0, dimension::MENU_ICON);
    assert_eq!(mark.size.height.0, dimension::MENU_ICON);
    assert!(
        mark.origin.x.0 < content.origin.x.0,
        "the mark leads the label: {mark:?}, {content:?}"
    );
    assert!(
        mark.origin.x.0 >= 0.0 && content.origin.x.0 + content.size.width.0 <= row.size.width.0
    );
}

#[test]
fn agent_choices_carry_their_brand_mark_and_others_do_not() {
    let agent = SettingChoice::new(
        "session-agent-option-codex-acp",
        "Codex ACP（实验）",
        SettingAction::Settings(SettingsIntent::SwitchDraftAgent {
            incarnation: 1,
            membership_epoch: 1,
            agent: "codex-acp".into(),
        }),
    );
    assert_eq!(
        ComposerPickerOption::setting(&agent, || true, || {})
            .mark
            .map(|mark| mark.key),
        Some("codex")
    );
    let model = SettingChoice::new(
        "model-a",
        "Model A",
        SettingAction::Settings(SettingsIntent::Model(ModelChoice::new("codex", "model-a"))),
    );
    assert_eq!(
        ComposerPickerOption::setting(&model, || true, || {}).mark,
        None
    );
}

#[test]
fn a_picker_keeps_its_width_when_the_host_reports_a_runner_window() {
    let wide = crate::style::dimension::COMPOSER_PICKER_POPUP;
    // The GPUI Fast host reports its invisible 1 × 1 point runner window, and
    // reports nothing at all before that lays out.
    assert_eq!(picker_popup_max_width(ComposerPickerKind::Model, 1.0), wide);
    assert_eq!(picker_popup_max_width(ComposerPickerKind::Model, 0.0), wide);
    // A real window narrow enough to matter still bounds the popup.
    assert_eq!(
        picker_popup_max_width(ComposerPickerKind::Model, 2000.0),
        wide
    );
    assert_eq!(
        picker_popup_max_width(ComposerPickerKind::Model, 300.0),
        300.0 - dimension::COMPOSER_POPUP_VIEWPORT_INSET
    );
}

#[test]
fn the_agent_menu_is_a_third_narrower_than_the_model_menu() {
    let wide = crate::style::dimension::COMPOSER_PICKER_POPUP;
    assert!((crate::style::dimension::COMPOSER_AGENT_PICKER_POPUP - wide * 2.0 / 3.0).abs() < 1.0);
    assert_eq!(
        picker_popup_width(ComposerPickerKind::Agent),
        crate::style::dimension::COMPOSER_AGENT_PICKER_POPUP
    );
    assert_eq!(
        picker_popup_width(ComposerPickerKind::Model),
        crate::style::dimension::COMPOSER_PICKER_POPUP
    );
    assert_eq!(
        picker_popup_width(ComposerPickerKind::Thinking),
        crate::style::dimension::COMPOSER_THINKING_POPUP
    );
}

#[component]
fn KeyboardMenuFixture() -> impl IntoElement {
    let count = CHOICE_COUNT.get();
    let chosen = signal(None::<usize>);
    // Mirrors the Agent branch of the production selector: a bounded list whose
    // rows sit in their own scroll region inside Menu's popup.
    view()
        .child(
            picker_menu(|| ComposerPickerKind::Agent)
                .trigger(
                    style::menu_trigger()
                        .label("open keyboard choices")
                        .child(text("Models")),
                )
                .child(picker_list(true).child(
                    scrolling_rows(view().flex_col().w_full().min_w(px(0.0)).children(
                        (0..count).map(|i| {
                            picker_row(false)
                                .accessibility_label(format!("keyboard choice {i}"))
                                .on_select(move || chosen.set(Some(i)))
                                .child(text(format!("Advertised model {i}")))
                        }),
                    )),
                )),
        )
        .child(text(move || format!("chosen:{:?}", chosen.get())))
}

struct MenuHarness {
    core: Core<ApproxTextEngine>,
    labels: HashMap<String, nsh_core::NodeId>,
    scrolls: HashSet<nsh_core::NodeId>,
    texts: HashMap<nsh_core::NodeId, String>,
    inputs: HashSet<nsh_core::NodeId>,
    roles: HashMap<nsh_core::NodeId, AccessibilityRole>,
    styles: HashMap<nsh_core::NodeId, nsh_core::ViewStyle>,
    parents: HashMap<nsh_core::NodeId, nsh_core::NodeId>,
    focused: Option<nsh_core::NodeId>,
    keys: nsh_core::keymap::Keymap,
}

impl MenuHarness {
    fn new(height: f32) -> Self {
        Self::with_inventory(height, 24)
    }

    fn with_inventory(height: f32, count: usize) -> Self {
        CHOICE_COUNT.set(count);
        let viewport = nsh_core::Size::new(Points(390.0), Points(height));
        let mut core = Core::new(ApproxTextEngine, viewport);
        core.set_environment(nsh_core::element::Environment {
            window: viewport,
            os: nsh_core::platform::Os::MacOs,
            idiom: nsh_core::platform::Idiom::Desktop,
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<KeyboardMenuFixture>(|| ()));
        let mut app = Self {
            core,
            labels: HashMap::new(),
            scrolls: Default::default(),
            texts: Default::default(),
            inputs: Default::default(),
            roles: Default::default(),
            styles: Default::default(),
            parents: Default::default(),
            focused: None,
            keys: Default::default(),
        };
        app.settle();
        CHOICE_COUNT.set(24);
        app
    }

    fn settle(&mut self) {
        // Apply the same focus/scroll acknowledgments a platform sends. Core
        // commits resolve Menu's async ElementRef measurements; no manual
        // scroll is used to make an unreachable keyboard choice appear.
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
            let Some(batch) = self.core.commit() else {
                continue;
            };
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        self.labels.retain(|_, node| *node != id);
                        if let Some(label) = props.accessibility.label {
                            self.labels.insert(label.to_string(), id);
                        }
                        self.roles.insert(id, props.accessibility.role);
                    }
                    MountItem::Create {
                        id,
                        kind: nsh_core::ViewKind::Scroll,
                    } => {
                        self.scrolls.insert(id);
                    }
                    MountItem::Create {
                        id,
                        kind: nsh_core::ViewKind::Input,
                    } => {
                        self.inputs.insert(id);
                        // A native input without a ViewStyle delta retains the
                        // platform's default style, rather than a missing node.
                        self.styles.entry(id).or_default();
                    }
                    MountItem::ViewStyle { id, style } => {
                        self.styles.insert(id, *style);
                    }
                    MountItem::Insert { parent, child, .. } => {
                        self.parents.insert(child, parent);
                    }
                    MountItem::Delete { id } => {
                        self.styles.remove(&id);
                        self.parents.remove(&id);
                        self.scrolls.remove(&id);
                        self.texts.remove(&id);
                        self.inputs.remove(&id);
                        self.roles.remove(&id);
                        self.labels.retain(|_, node| *node != id);
                    }
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(id, text.text.to_string());
                    }
                    MountItem::Keymap(keys) => self.keys = (*keys).clone(),
                    MountItem::Command {
                        id,
                        command: nsh_core::Command::Focus,
                    } => {
                        if let Some(previous) = self.focused.replace(id) {
                            self.core.set_states(previous, 0);
                            self.core.component_event(
                                previous,
                                nsh_core::EventKind::Blur,
                                &nsh_core::EventPayload::None,
                            );
                        }
                        self.core.set_states(id, nsh_core::tailwind::state::FOCUSED);
                        self.core.component_event(
                            id,
                            nsh_core::EventKind::Focus,
                            &nsh_core::EventPayload::None,
                        );
                    }
                    MountItem::Command {
                        id,
                        command: nsh_core::Command::ScrollTo { x, y, .. },
                    } => {
                        // The platform reports its applied position, not an
                        // unclamped negative command from Menu's edge margin.
                        let offset = nsh_core::Point::new(px(x.0.max(0.0)), px(y.0.max(0.0)));
                        self.core.set_scroll_offset(id, offset, 0);
                        self.core.component_event(
                            id,
                            nsh_core::EventKind::Scroll,
                            &nsh_core::EventPayload::Scroll(offset),
                        );
                    }
                    _ => {}
                }
            }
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
            .fired();
        if let Some(binding) = binding {
            assert!(self.core.component_event(
                nsh_core::ROOT_ID,
                nsh_core::EventKind::KeyCommand,
                &nsh_core::EventPayload::Value(nsh_core::PayloadValue::Number(binding as f64))
            ));
        } else {
            // The native/headless platform activates a focused pressable on
            // Return when no application binding consumes it. Menu navigation
            // has bindings; item activation deliberately remains a Press.
            assert_eq!(key, "enter", "expected an actual Menu key binding");
            let focused = self.focused.expect("focused pressable item");
            for kind in [
                nsh_core::EventKind::PressDown,
                nsh_core::EventKind::PressUp,
                nsh_core::EventKind::Press,
            ] {
                self.core
                    .component_event(focused, kind, &nsh_core::EventPayload::None);
            }
        }
        self.settle();
    }
}

#[test]
fn a_single_choice_fits_its_natural_menu_viewport_without_overflow() {
    let mut app = MenuHarness::with_inventory(900.0, 1);
    let trigger = app.labels["open keyboard choices"];
    app.core.component_event(
        trigger,
        nsh_core::EventKind::Focus,
        &nsh_core::EventPayload::None,
    );
    app.settle();
    app.key("down");
    assert!(
        !app.scrolls.is_empty(),
        "menu rows live in a scroll viewport"
    );
    let item = app.labels["keyboard choice 0"];
    assert_eq!(app.focused, Some(item));
    let row = app.core.measure(item).expect("single choice layout");
    for viewport in &app.scrolls {
        let bounds = app.core.measure(*viewport).expect("menu viewport layout");
        assert!(bounds.frame.size.width.0 <= crate::style::dimension::COMPOSER_PICKER_POPUP);
        assert!(
            row.page.x.0 >= bounds.page.x.0 - 0.6
                && row.page.x.0 + row.frame.size.width.0
                    <= bounds.page.x.0 + bounds.frame.size.width.0 + 0.6,
            "focused row remains inside the compact menu horizontally: row={row:?}, viewport={bounds:?}"
        );
        assert!(
            bounds.frame.size.height.0 + 0.6 >= row.frame.size.height.0,
            "one choice must not manufacture scroll overflow: row={row:?}, viewport={bounds:?}"
        );
        assert!(
            row.page.y.0 >= bounds.page.y.0 - 0.6
                && row.page.y.0 + row.frame.size.height.0
                    <= bounds.page.y.0 + bounds.frame.size.height.0 + 0.6,
            "the entire focused row fits its natural viewport: row={row:?}, viewport={bounds:?}"
        );
    }
}

#[test]
fn keyboard_reveals_every_advertised_choice_inside_the_actual_menu_viewport() {
    for height in [500.0, 900.0] {
        let mut app = MenuHarness::new(height);
        let trigger = app.labels["open keyboard choices"];
        app.core.component_event(
            trigger,
            nsh_core::EventKind::Focus,
            &nsh_core::EventPayload::None,
        );
        app.settle();
        app.key("down");
        assert!(
            !app.scrolls.is_empty(),
            "advertised rows live in a scroll viewport"
        );
        for viewport in &app.scrolls {
            let bounds = app.core.measure(*viewport).unwrap();
            assert!(
                bounds.frame.size.height.0
                    <= crate::style::dimension::COMPOSER_POPUP_MAX_HEIGHT
                        .min(height * crate::style::dimension::COMPOSER_POPUP_HEIGHT_FRACTION)
                        + 1.0,
                "popup height stays bounded: {bounds:?}"
            );
        }
        for choice in 0..24 {
            if choice > 0 {
                app.key("down");
            }
            let item = app.labels[&format!("keyboard choice {choice}")];
            assert_eq!(
                app.focused,
                Some(item),
                "real Menu keyboard focus reaches each choice"
            );
            let focused = app.core.measure(item).expect("focused row layout");
            for viewport in &app.scrolls {
                let bounds = app.core.measure(*viewport).expect("live scroll layout");
                assert!(
                    focused.page.y.0 >= bounds.page.y.0 - 0.6
                        && focused.page.y.0 + focused.frame.size.height.0
                            <= bounds.page.y.0 + bounds.frame.size.height.0 + 0.6,
                    "choice {choice} is focused outside visible scroll {viewport}: row={focused:?}, viewport={bounds:?}"
                );
            }
        }
    }
}

#[test]
fn keyboard_choice_closes_the_menu_and_restores_its_trigger() {
    for height in [500.0, 900.0] {
        let mut app = MenuHarness::new(height);
        let trigger = app.labels["open keyboard choices"];
        app.core.component_event(
            trigger,
            nsh_core::EventKind::Focus,
            &nsh_core::EventPayload::None,
        );
        app.settle();
        app.key("down");
        for _ in 1..24 {
            app.key("down");
        }
        app.key("enter");
        assert!(
            app.texts.values().any(|value| value == "chosen:Some(23)"),
            "the actual advertised choice is dispatched, not a truncated sample"
        );
        assert_eq!(
            app.focused,
            Some(trigger),
            "Menu restores its trigger focus"
        );
    }
}

#[test]
fn thinking_indicator_and_label_share_one_bounded_row() {
    let size = nsh_core::Size::new(
        Points(crate::style::dimension::COMPOSER_THINKING_POPUP),
        Points(500.0),
    );
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_environment(nsh_core::element::Environment {
        window: size,
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<GeometryFixture>(|| ()));
    let mut labels = HashMap::new();
    let mut frames = HashMap::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::ViewProps { id, props } => {
                if let Some(label) = props.accessibility.label {
                    labels.insert(label.to_string(), id);
                }
            }
            MountItem::Frame { id, frame } => {
                frames.insert(id, frame);
            }
            _ => {}
        }
    }
    let row = frames[&labels["thinking row"]];
    let content = frames[&labels["content"]];
    assert!(
        row.size.height.0 <= 33.0,
        "approximate engine row height {:?}",
        row.size.height
    );
    assert!(
        (content.origin.x.0 - 9.75).abs() < 0.6,
        "label starts in content inset: {content:?}"
    );
    assert!(
        content.origin.x.0 + content.size.width.0 <= row.size.width.0 - 33.0,
        "trailing check reserves a horizontal slot, not a second line: {content:?}"
    );
    assert!(
        content.origin.y.0 < 12.0,
        "check must not occupy a separate line: {content:?}"
    );
    assert!(content.origin.x.0 + content.size.width.0 <= row.size.width.0);
}

#[component]
fn PillPickerFixture() -> impl IntoElement {
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view().child(composer_pill_picker(
        || ComposerPickerKind::Agent,
        copy.read_only(),
        PickerSearch::new(),
        || false,
        || "Agent pill".into(),
        || "codex".into(),
        Vec::new,
        || true,
        || {
            view()
                .label("leading agent mark")
                .w(px(14.0))
                .h(px(14.0))
                .into_element()
        },
    ))
}

#[test]
fn pill_picker_owns_leading_icon_and_full_pill_hover_target() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(320.0), Points(200.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<PillPickerFixture>(|| ()));
    let mut labels = HashMap::new();
    let mut parents = HashMap::new();
    let mut styles = HashMap::new();
    for item in core.commit().unwrap().items {
        match item {
            MountItem::ViewProps { id, props } => {
                if let Some(label) = props.accessibility.label {
                    labels.insert(label.to_string(), id);
                }
            }
            MountItem::Insert { parent, child, .. } => {
                parents.insert(child, parent);
            }
            MountItem::ViewStyle { id, style } => {
                styles.insert(id, *style);
            }
            _ => {}
        }
    }
    let trigger = labels["Agent pill"];
    let leading = labels["leading agent mark"];
    assert_eq!(
        parents[&leading], trigger,
        "leading icon lives directly inside the menu trigger so hover covers the whole pill"
    );
    let rest = &styles[&trigger];
    assert!(
        rest.border_radius.0 >= 999.0,
        "pill trigger has rounded-full corner radius: {:?}",
        rest.border_radius
    );
    assert_ne!(rest.background_color, nsh_core::Color::TRANSPARENT);
    core.set_states(trigger, nsh_core::tailwind::state::HOVERED);
    let hover_batch = core.commit().expect("hover update");
    let hovered_style = hover_batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ViewStyle { id, style } if *id == trigger => Some(style),
            _ => None,
        })
        .expect("hover updates trigger style");
    assert_ne!(hovered_style.background_color, rest.background_color);
}

#[test]
fn bottom_composer_picker_opens_above_its_trigger() {
    #[component]
    fn BottomPickerFixture() -> impl IntoElement {
        view()
            .flex_col()
            .w(px(390.0))
            .h(px(480.0))
            .child(view().flex_1())
            .child(
                picker_menu(|| ComposerPickerKind::Agent)
                    .trigger(
                        style::menu_trigger()
                            .label("bottom picker trigger")
                            .child(text("Agent")),
                    )
                    .child(
                        picker_list(false).child(scrolling_rows(
                            view().flex_col().w_full().min_w(px(0.0)).child(
                                picker_row(false)
                                    .accessibility_label("above choice")
                                    .on_select(|| {})
                                    .child(text("Codex")),
                            ),
                        )),
                    ),
            )
    }

    let viewport = nsh_core::Size::new(Points(390.0), Points(480.0));
    let mut core = Core::new(ApproxTextEngine, viewport);
    core.set_environment(nsh_core::element::Environment {
        window: viewport,
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<BottomPickerFixture>(|| ()));
    let mut labels = HashMap::new();
    let drain = |core: &mut Core<ApproxTextEngine>,
                 labels: &mut HashMap<String, nsh_core::NodeId>| {
        for _ in 0..16 {
            let mut events = Vec::new();
            core.take_events(&mut events);
            for event in events {
                match event {
                    nsh_core::element::JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => core.component_layout(host, id, &listener, frame),
                    nsh_core::element::JsEvent::Event(id, kind, payload) => {
                        core.component_event(id, kind, &payload);
                    }
                    _ => {}
                }
            }
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    if let MountItem::ViewProps { id, props } = item
                        && let Some(label) = props.accessibility.label
                    {
                        labels.insert(label.to_string(), id);
                    }
                }
            }
        }
    };
    drain(&mut core, &mut labels);
    let trigger_id = labels["bottom picker trigger"];
    let trigger_rect = core.measure(trigger_id).unwrap();
    assert!(core.component_event(
        trigger_id,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    drain(&mut core, &mut labels);
    let choice_rect = core.measure(labels["above choice"]).unwrap();
    assert!(
        choice_rect.page.y.0 + choice_rect.frame.size.height.0 <= trigger_rect.page.y.0,
        "bottom composer picker must open above trigger: choice={choice_rect:?}, trigger={trigger_rect:?}"
    );
}
