use std::collections::HashMap;

use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, Size, ViewStyle,
    element::{JsEvent, Root},
};

use super::*;

#[component]
fn Fixture() -> impl IntoElement {
    view().child(panel_menu(
        "ellipsis",
        || "Options".into(),
        || false,
        || false,
        || true,
        || vec![action("check", "Command").into_element()],
    ))
}

#[derive(Default)]
struct TriggerProbe {
    trigger: Option<NodeId>,
    styles: HashMap<NodeId, ViewStyle>,
    expanded: Option<bool>,
}

impl TriggerProbe {
    fn settle(&mut self, core: &mut Core<ApproxTextEngine>) {
        for _ in 0..16 {
            let mut events = Vec::new();
            core.take_events(&mut events);
            for event in events {
                match event {
                    JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => {
                        core.component_layout(host, id, &listener, frame);
                    }
                    JsEvent::Event(id, kind, payload) => {
                        core.component_event(id, kind, &payload);
                    }
                    _ => {}
                }
            }
            core.run_component_tasks();
            let Some(batch) = core.commit() else { continue };
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props }
                        if props.accessibility.label.as_deref() == Some("Options") =>
                    {
                        self.trigger = Some(id);
                        self.expanded = props.accessibility.state.expanded;
                    }
                    MountItem::ViewStyle { id, style } => {
                        self.styles.insert(id, *style);
                    }
                    _ => {}
                }
            }
        }
    }
}

#[test]
fn expanded_trigger_has_its_own_fill_and_restores_selected_fill_on_close() {
    for dark in [false, true] {
        let size = Size::new(px(600.0), px(400.0));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(nsh_core::element::Environment {
            dark,
            window: size,
            ..Default::default()
        });
        core.set_appearance(if dark {
            nsh_core::platform::Appearance::Dark
        } else {
            nsh_core::platform::Appearance::Light
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut probe = TriggerProbe::default();
        probe.settle(&mut core);
        let trigger = probe.trigger.unwrap();
        let color = |role| {
            let pair = octarium_ui_theme::design::color(role);
            nsh_core::color::rgb(if dark { pair.dark } else { pair.light }).to_packed()
        };
        for (expanded, role) in [
            (false, ColorRole::Raised),
            (true, ColorRole::Inset),
            (false, ColorRole::Raised),
        ] {
            if probe.expanded != Some(expanded) {
                assert!(core.component_event(trigger, EventKind::Press, &EventPayload::None));
                probe.settle(&mut core);
            }
            assert_eq!(probe.expanded, Some(expanded));
            assert_eq!(probe.styles[&trigger].background_color, color(role));
        }
    }
}

#[component]
fn ContextMenuFixture() -> impl IntoElement {
    let content_height = signal(None::<f32>);
    octarium_ui_theme::occlusion::context_menu(|_| {})
        .popup_style(move |s| {
            fit_menu_popup_style(s, content_height, dimension::MENU_MIN_WIDTH, 360.0)
        })
        .trigger(
            nsh_base::button()
                .accessibility_label("Context trigger")
                .child(text("Open")),
        )
        .child(
            fit_menu_body(content_height)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .child(text("Branch").w(px(58.0)).flex_none())
                        .child(
                            text("fix/id2-decode-and-modules-very-wide-branch")
                                .flex_grow(1.0)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .truncate(),
                        ),
                )
                .child(separator())
                .child(action("pencil", "Rename..."))
                .child(action("inbox", "Archive workspace")),
        )
}

/// What the fixture's context menu mounted: every frame, its scroll content
/// sizes, and its scroll hosts.
struct OpenMenu {
    frames: HashMap<NodeId, nsh_core::Bounds<Points>>,
    contents: HashMap<NodeId, Size<Points>>,
    scrolls: Vec<NodeId>,
}

impl OpenMenu {
    /// The menu's scroll host, its frame, and the content size in it.
    fn menu(&self) -> (nsh_core::Bounds<Points>, Size<Points>) {
        let scroll = *self.scrolls.last().expect("menu scroll host");
        (self.frames[&scroll], self.contents[&scroll])
    }
}

/// Opens the fixture's context menu with `window` as the platform's report of
/// the window the app is drawn in.
fn open_context_menu(window: Size<Points>) -> OpenMenu {
    let size = Size::new(px(800.0), px(600.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_environment(nsh_core::element::Environment {
        window,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<ContextMenuFixture>(|| ()));

    let mut trigger = None;
    let mut frames = HashMap::<NodeId, nsh_core::Bounds<Points>>::new();
    let mut scroll_contents = HashMap::<NodeId, Size<Points>>::new();
    let mut scroll_nodes = Vec::new();
    let mut collect = |batch: nsh_core::MountBatch, trigger_out: &mut Option<NodeId>| {
        for item in batch.items {
            match item {
                MountItem::Create {
                    id,
                    kind: nsh_core::ViewKind::Scroll,
                } => scroll_nodes.push(id),
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("Context trigger") =>
                {
                    *trigger_out = Some(id);
                }
                MountItem::Frame { id, frame } => {
                    frames.insert(id, frame);
                }
                MountItem::ScrollContent { id, size } => {
                    scroll_contents.insert(id, size);
                }
                _ => {}
            }
        }
    };
    if let Some(batch) = core.commit() {
        collect(batch, &mut trigger);
    }
    let trigger = trigger.expect("trigger");
    let event = nsh_core::ContextMenuEvent::new(
        nsh_core::Point::new(px(4.0), px(5.0)),
        nsh_core::Point::new(px(40.0), px(40.0)),
        Default::default(),
        Some(nsh_core::PointerType::Mouse),
    );
    core.component_event(
        trigger,
        EventKind::ContextMenu,
        &EventPayload::ContextMenu(event),
    );
    for _ in 0..16 {
        let mut events = Vec::new();
        core.take_events(&mut events);
        for event in events {
            match event {
                JsEvent::LayoutListener {
                    host,
                    id,
                    listener,
                    frame,
                } => {
                    core.component_layout(host, id, &listener, frame);
                }
                JsEvent::Event(id, kind, payload) => {
                    core.component_event(id, kind, &payload);
                }
                _ => {}
            }
        }
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            collect(batch, &mut None);
        }
    }
    OpenMenu {
        frames,
        contents: scroll_contents,
        scrolls: scroll_nodes,
    }
}

#[test]
fn fit_context_menu_expands_to_content_without_vertical_scroll_overflow() {
    let (frame, content) = open_context_menu(Size::new(px(800.0), px(600.0))).menu();
    assert!(
        frame.size.width.0 > dimension::MENU_MIN_WIDTH,
        "menu should expand past min width to fit branch metadata: {frame:?}"
    );
    assert!(
        frame.size.width.0 <= 360.0,
        "menu should respect max width cap: {frame:?}"
    );
    assert!(
        content.height.0 <= frame.size.height.0 + 0.01,
        "menu scroll content must fit inside viewport without scrolling: content={content:?}, frame={frame:?}"
    );
}

/// The GPUI Fast host draws the app in a window root of its own and reports its
/// invisible 1 × 1 point runner window as the viewport instead. The menu must
/// keep its designed width there, not shrink to the card's own padding.
#[test]
fn fit_context_menu_keeps_its_width_when_the_host_reports_a_runner_window() {
    let (frame, content) = open_context_menu(Size::new(px(1.0), px(1.0))).menu();
    let narrowest =
        dimension::MENU_MIN_WIDTH - 2.0 * (dimension::COMPOSER_POPUP_INSET + dimension::BORDER);
    assert!(
        frame.size.width.0 >= narrowest - 0.5,
        "a viewport that cannot bound a menu must not squeeze it: {frame:?}"
    );
    assert!(
        frame.size.width.0 <= 360.0,
        "menu should respect max width cap: {frame:?}"
    );
    assert!(
        content.width.0 <= frame.size.width.0 + 0.01,
        "menu content must fit across the viewport: content={content:?}, frame={frame:?}"
    );
}
