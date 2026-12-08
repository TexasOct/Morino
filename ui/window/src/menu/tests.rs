use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
};

use nsh_core::{
    Accessibility, ApproxTextEngine, Command, Core, EventKind, EventPayload, MountItem, NodeId,
    PayloadValue, Points, Size, ViewKind, ViewStyle,
    element::{JsEvent, Root},
    keymap::Keymap,
    scroll::{self, ScrollHost, ScrollState},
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
#[allow(unused)] // reached only from the `#[test]` fns below
struct TriggerProbe {
    trigger: Option<NodeId>,
    styles: HashMap<NodeId, ViewStyle>,
    expanded: Option<bool>,
}

#[allow(unused)]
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
#[allow(unused)]
struct OpenMenu {
    frames: HashMap<NodeId, nsh_core::Bounds<Points>>,
    contents: HashMap<NodeId, Size<Points>>,
    scrolls: Vec<NodeId>,
}

impl OpenMenu {
    /// The menu's scroll host, its frame, and the content size in it.
    #[allow(unused)]
    fn menu(&self) -> (nsh_core::Bounds<Points>, Size<Points>) {
        let scroll = *self.scrolls.last().expect("menu scroll host");
        (self.frames[&scroll], self.contents[&scroll])
    }
}

/// Opens the fixture's context menu with `window` as the platform's report of
/// the window the app is drawn in.
#[allow(unused)]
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

/// Minimal host for NSH's shared (GPUI) scroll physics. The test drives frames
/// explicitly; physics, interruption and the applied-count come from NSH.
#[derive(Default)]
struct PhysicsScroll {
    state: RefCell<ScrollState>,
    viewport: Cell<Size<Points>>,
    now: Cell<f64>,
    report: Cell<Option<(Point<Points>, u32)>>,
    events: RefCell<Vec<(EventKind, EventPayload)>>,
}

impl ScrollHost for PhysicsScroll {
    fn scroll<R>(&self, f: impl FnOnce(&ScrollState, Size<Points>) -> R) -> Option<R> {
        Some(f(&self.state.borrow(), self.viewport.get()))
    }

    fn scroll_mut<R>(&self, f: impl FnOnce(&mut ScrollState, Size<Points>) -> R) -> Option<R> {
        Some(f(&mut self.state.borrow_mut(), self.viewport.get()))
    }

    fn now(&self) -> f64 {
        self.now.get()
    }
    fn listens(&self, _: EventKind) -> bool {
        true
    }
    fn event(&self, kind: EventKind, payload: EventPayload) {
        self.events.borrow_mut().push((kind, payload));
    }
    fn report(&self, offset: Point<Points>, applied: u32) {
        self.report.set(Some((offset, applied)));
    }
    fn moved(&self, _: Point<Points>) {}
    fn pulled(&self, _: Points) {}
    fn relayout(&self) {}
    fn redraw(&self) {}
    fn attached(&self) -> bool {
        true
    }
    fn start_ticking(&self) {}
}

pub struct MenuHarness {
    pub core: Core<ApproxTextEngine>,
    pub labels: HashMap<String, NodeId>,
    pub test_ids: HashMap<String, NodeId>,
    pub accessibility: HashMap<NodeId, Accessibility>,
    pub parents: HashMap<NodeId, NodeId>,
    pub paint_order: HashMap<NodeId, Vec<NodeId>>,
    pub styles: HashMap<NodeId, ViewStyle>,
    pub frames: HashMap<NodeId, nsh_core::Bounds<Points>>,
    pub texts: HashMap<NodeId, String>,
    pub images: HashSet<NodeId>,
    pub vertical_scrolls: HashSet<NodeId>,
    pub scroll_offsets: HashMap<NodeId, nsh_core::Point<Points>>,
    pub focused: Option<NodeId>,
    pub inputs: HashMap<NodeId, nsh_core::InputConfig>,
    pub modals: HashMap<NodeId, nsh_core::ModalConfig>,
    pub selections: Vec<(NodeId, u32, u32)>,
    pub input_values: HashMap<NodeId, String>,
    pub context_hosts: HashSet<NodeId>,
    pub components: HashMap<NodeId, String>,
    pub component_props: HashMap<NodeId, HashMap<String, serde_json::Value>>,
    pub updates: Vec<(NodeId, &'static str)>,
    scroll_applied: HashMap<NodeId, u32>,
    physics: Option<(NodeId, PhysicsScroll)>,
    keys: Keymap,
    drawings: HashMap<NodeId, std::sync::Arc<nsh_core::canvas::Drawing>>,
}

impl MenuHarness {
    pub fn new(root: &Root, width: f32, height: f32) -> Self {
        Self::with_motion(root, width, height, false)
    }

    /// For tests of menu behavior that do not advance a display clock.
    pub fn without_motion(root: &Root, width: f32, height: f32) -> Self {
        Self::with_motion(root, width, height, true)
    }

    fn with_motion(root: &Root, width: f32, height: f32, reduce_motion: bool) -> Self {
        let size = Size::new(Points(width), Points(height));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(nsh_core::element::Environment {
            window: size,
            os: nsh_core::platform::Os::MacOs,
            idiom: nsh_core::platform::Idiom::Desktop,
            reduce_motion,
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(root);
        let mut app = Self {
            core,
            labels: Default::default(),
            test_ids: Default::default(),
            accessibility: Default::default(),
            parents: Default::default(),
            paint_order: Default::default(),
            styles: Default::default(),
            frames: Default::default(),
            texts: Default::default(),
            images: Default::default(),
            drawings: Default::default(),
            vertical_scrolls: Default::default(),
            scroll_offsets: Default::default(),
            scroll_applied: Default::default(),
            physics: None,
            focused: None,
            inputs: Default::default(),
            modals: Default::default(),
            selections: Default::default(),
            input_values: Default::default(),
            context_hosts: Default::default(),
            keys: Default::default(),
            components: Default::default(),
            component_props: Default::default(),
            updates: Default::default(),
        };
        app.settle();
        app
    }

    pub fn enable_scroll_physics(&mut self, id: NodeId) {
        let (_, content, viewport, _) = self.core.scroll_listener(id).unwrap();
        let offset = self.scroll_offsets.get(&id).copied().unwrap_or_default();
        let host = PhysicsScroll::default();
        host.viewport.set(viewport);
        {
            let mut state = host.state.borrow_mut();
            state.x = offset.x;
            state.y = offset.y;
            state.content = content;
            state.applied = self.scroll_applied.get(&id).copied().unwrap_or(0);
        }
        self.physics = Some((id, host));
    }

    fn physics_for(&self, id: NodeId) -> Option<&PhysicsScroll> {
        self.physics
            .as_ref()
            .filter(|(node, _)| *node == id)
            .map(|(_, host)| host)
    }

    pub fn begin_trackpad_scroll(&mut self, id: NodeId) {
        scroll::wheel_begin(self.physics_for(id).expect("scroll physics enabled"));
        self.finish_physics_frame();
    }

    pub fn move_trackpad_scroll(&mut self, id: NodeId, dy: f32) {
        scroll::wheel(
            self.physics_for(id).expect("scroll physics enabled"),
            point(px(0.), px(dy)),
        );
        self.advance_scroll_frame(id);
    }

    pub fn end_trackpad_scroll(&mut self, id: NodeId, velocity_y: f32) {
        scroll::wheel_end(
            self.physics_for(id).expect("scroll physics enabled"),
            0.,
            velocity_y,
        );
        self.finish_physics_frame();
    }

    pub fn advance_scroll_frame(&mut self, id: NodeId) {
        let host = self.physics_for(id).expect("scroll physics enabled");
        let now = host.now.get() + 16.;
        host.now.set(now);
        scroll::frame(host, now);
        self.finish_physics_frame();
    }

    fn finish_physics_frame(&mut self) {
        if let Some(id) = self.receive_physics() {
            self.dispatch_scroll(id);
        }
        self.settle();
    }

    fn dispatch_scroll(&mut self, id: NodeId) {
        let offset = self.scroll_offsets.get(&id).copied().unwrap_or_default();
        let payload = self
            .core
            .scroll_listener(id)
            .map(|(_, content, viewport, _)| {
                EventPayload::Map(vec![
                    ("offset", PayloadValue::Point(offset)),
                    ("contentSize", PayloadValue::Size(content)),
                    ("size", PayloadValue::Size(viewport)),
                ])
            })
            .unwrap_or(EventPayload::Scroll(offset));
        self.core.component_event(id, EventKind::Scroll, &payload);
    }

    fn receive_physics(&mut self) -> Option<NodeId> {
        let (id, host) = self.physics.as_mut()?;
        let id = *id;
        for (kind, payload) in host.events.get_mut().drain(..) {
            self.core.component_event(id, kind, &payload);
        }
        let (offset, applied) = host.report.take()?;
        self.scroll_offsets.insert(id, offset);
        self.scroll_applied.insert(id, applied);
        self.core.set_scroll_offset(id, offset, applied);
        Some(id)
    }

    fn detach(&mut self, id: NodeId) {
        if let Some(parent) = self.parents.remove(&id)
            && let Some(siblings) = self.paint_order.get_mut(&parent)
        {
            siblings.retain(|sibling| *sibling != id);
        }
    }

    pub fn settle(&mut self) {
        self.settle_frames(|_| {});
    }

    pub fn settle_frames(&mut self, mut frame: impl FnMut(&Self)) {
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
            let Some(batch) = self.core.commit() else {
                continue;
            };
            let mut scroll_clamp = Vec::new();
            let mut scroll_dirty = Vec::new();
            for item in batch.items {
                if let Some(id) = item.view() {
                    let kind = match &item {
                        MountItem::ViewProps { .. } => "props",
                        MountItem::ViewStyle { .. } => "style",
                        MountItem::Frame { .. } => "frame",
                        MountItem::Text { .. } => "text",
                        MountItem::Canvas { .. } => "canvas",
                        MountItem::AccessibilityLabel { .. } => "label",
                        MountItem::Create { .. } => "create",
                        MountItem::Delete { .. } => "delete",
                        _ => "other",
                    };
                    self.updates.push((id, kind));
                }
                match item {
                    MountItem::Component { id, name } => {
                        self.components.insert(id, name.to_string());
                    }
                    MountItem::ComponentProps { id, props } => {
                        let current = self.component_props.entry(id).or_default();
                        for (name, value) in props {
                            if let Some(value) = value {
                                current.insert(name.to_string(), value);
                            } else {
                                current.remove(name.as_ref());
                            }
                        }
                    }
                    MountItem::Events { id, events } => {
                        if events.contains(EventKind::ContextMenu) {
                            self.context_hosts.insert(id);
                        } else {
                            self.context_hosts.remove(&id);
                        }
                    }
                    MountItem::ViewProps { id, props } => {
                        self.labels.retain(|_, node| *node != id);
                        self.test_ids.retain(|_, node| *node != id);
                        if let Some(label) = &props.accessibility.label {
                            self.labels.insert(label.to_string(), id);
                        }
                        if let Some(test_id) = &props.test_id {
                            self.test_ids.insert(test_id.to_string(), id);
                        }
                        self.accessibility.insert(id, props.accessibility);
                    }
                    MountItem::AccessibilityLabel { id, label } => {
                        self.labels.retain(|_, node| *node != id);
                        if let Some(label) = &label {
                            self.labels.insert(label.to_string(), id);
                        }
                        if let Some(accessibility) = self.accessibility.get_mut(&id) {
                            accessibility.label = label;
                        }
                    }
                    MountItem::Input { id, config } => {
                        let first = !self.inputs.contains_key(&id);
                        let focus = config.auto_focus;
                        self.inputs.insert(id, *config);
                        if first && focus {
                            self.focus(id);
                        }
                    }
                    MountItem::InputValue { id, text, .. } => {
                        self.input_values.insert(id, text);
                    }
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(id, text.text.clone());
                    }
                    MountItem::ModalConfig { id, config } => {
                        self.modals.insert(id, config);
                    }
                    MountItem::Command {
                        id,
                        command: Command::SetSelection { start, end },
                    } => {
                        self.selections.push((id, start, end));
                    }
                    MountItem::Create {
                        id,
                        kind: ViewKind::Image | ViewKind::Canvas,
                    } => {
                        self.images.insert(id);
                    }
                    MountItem::Canvas { id, drawing } => {
                        self.drawings.insert(id, drawing);
                    }
                    MountItem::ScrollConfig {
                        id,
                        horizontal: false,
                        ..
                    } => {
                        self.vertical_scrolls.insert(id);
                    }
                    MountItem::Insert {
                        parent,
                        child,
                        before,
                    } => {
                        self.detach(child);
                        self.parents.insert(child, parent);
                        let siblings = self.paint_order.entry(parent).or_default();
                        let index = before
                            .and_then(|id| siblings.iter().position(|sibling| *sibling == id))
                            .unwrap_or(siblings.len());
                        siblings.insert(index, child);
                    }
                    MountItem::Remove { id } => self.detach(id),
                    MountItem::Delete { id } => {
                        self.detach(id);
                        self.paint_order.remove(&id);
                        self.labels.retain(|_, node| *node != id);
                        self.test_ids.retain(|_, node| *node != id);
                        self.accessibility.remove(&id);
                        self.styles.remove(&id);
                        self.frames.remove(&id);
                        self.texts.remove(&id);
                        self.images.remove(&id);
                        self.drawings.remove(&id);
                        self.vertical_scrolls.remove(&id);
                        self.scroll_offsets.remove(&id);
                        self.scroll_applied.remove(&id);
                        self.inputs.remove(&id);
                        self.modals.remove(&id);
                        self.input_values.remove(&id);
                        self.context_hosts.remove(&id);
                    }
                    MountItem::ViewStyle { id, style } => {
                        self.styles.insert(id, *style);
                    }
                    MountItem::Frame { id, frame } => {
                        self.frames.insert(id, frame);
                    }
                    MountItem::Keymap(keys) => self.keys = (*keys).clone(),
                    MountItem::Command {
                        id,
                        command: Command::Focus,
                    } => self.focus(id),
                    MountItem::ScrollContent { id, size } => {
                        if let Some(host) = self.physics_for(id) {
                            if let Some((_, _, viewport, _)) = self.core.scroll_listener(id) {
                                host.viewport.set(viewport);
                            }
                            scroll::content(host, size);
                            continue;
                        }
                        // Match `nsh_core::scroll::content`: update content
                        // bounds without emitting a separate `Scroll` event;
                        // clamping runs once the rest of the batch (including
                        // any anchoring `ScrollBy`) has applied.
                        if !scroll_clamp.contains(&id) {
                            scroll_clamp.push(id);
                        }
                    }
                    MountItem::ScrollBy { id, dx, dy } => {
                        if let Some(host) = self.physics_for(id) {
                            scroll::scroll_by(host, Point::new(dx, dy));
                            continue;
                        }
                        // Match `nsh_core::scroll::scroll_by`: relative delta
                        // without clamping, incrementing the applied counter.
                        let current = self.scroll_offsets.get(&id).copied().unwrap_or_default();
                        let offset =
                            nsh_core::Point::new(px(current.x.0 + dx.0), px(current.y.0 + dy.0));
                        let applied = self.scroll_applied.entry(id).or_default();
                        *applied = applied.wrapping_add(1);
                        let applied = *applied;
                        self.scroll_offsets.insert(id, offset);
                        self.core.set_scroll_offset(id, offset, applied);
                        if !scroll_dirty.contains(&id) {
                            scroll_dirty.push(id);
                        }
                    }
                    MountItem::Command {
                        id,
                        command: command @ Command::ScrollTo { x, y, .. },
                    } => {
                        if let Some(host) = self.physics_for(id) {
                            scroll::command(host, &command);
                            continue;
                        }
                        // Match macOS command admission: Core accepts platform
                        // offsets as-is, but the platform clamps them to range.
                        let Some((_, content, viewport, _)) = self.core.scroll_listener(id) else {
                            // The scroll target may have unmounted in this commit.
                            continue;
                        };
                        let offset = nsh_core::Point::new(
                            px(x.0.clamp(0.0, (content.width.0 - viewport.width.0).max(0.0))),
                            px(y.0.clamp(0.0, (content.height.0 - viewport.height.0).max(0.0))),
                        );
                        let applied = self.scroll_applied.entry(id).or_default();
                        *applied = applied.wrapping_add(1);
                        let applied = *applied;
                        self.scroll_offsets.insert(id, offset);
                        self.core.set_scroll_offset(id, offset, applied);
                        if !scroll_dirty.contains(&id) {
                            scroll_dirty.push(id);
                        }
                    }
                    MountItem::Command {
                        command: Command::Desktop(command),
                        ..
                    } => {
                        assert!(
                            !matches!(
                                *command,
                                nsh_core::desktop::DesktopCommand::PopupMenu { .. }
                            ),
                            "panel commands must never open an OS menu"
                        );
                    }
                    _ => {}
                }
            }
            // Post-batch clamp (matching `nsh_core::scroll::content`) and
            // coalesced `Scroll` event delivery (matching `nsh_engine`).
            for id in scroll_clamp {
                if let Some((_, content, viewport, _)) = self.core.scroll_listener(id) {
                    let current = self.scroll_offsets.get(&id).copied().unwrap_or_default();
                    let offset = nsh_core::Point::new(
                        px(current
                            .x
                            .0
                            .clamp(0.0, (content.width.0 - viewport.width.0).max(0.0))),
                        px(current
                            .y
                            .0
                            .clamp(0.0, (content.height.0 - viewport.height.0).max(0.0))),
                    );
                    if offset != current {
                        let applied = self.scroll_applied.get(&id).copied().unwrap_or(0);
                        self.scroll_offsets.insert(id, offset);
                        self.core.set_scroll_offset(id, offset, applied);
                        if !scroll_dirty.contains(&id) {
                            scroll_dirty.push(id);
                        }
                    }
                }
            }
            if let Some(id) = self.receive_physics() {
                scroll_dirty.push(id);
            }
            for id in scroll_dirty {
                self.dispatch_scroll(id);
            }
            frame(self);
        }
    }

    pub fn focus(&mut self, id: NodeId) {
        if let Some(previous) = self.focused.replace(id) {
            self.core.set_states(previous, 0);
            self.core
                .component_event(previous, EventKind::Blur, &EventPayload::None);
        }
        self.core.set_states(id, nsh_core::tailwind::state::FOCUSED);
        self.core
            .component_event(id, EventKind::Focus, &EventPayload::None);
    }

    pub fn has_test_id(&self, id: &str) -> bool {
        self.test_ids.contains_key(id)
    }

    pub fn press(&mut self, label: &str) {
        self.press_in_frames(label, |_| {});
    }

    pub fn press_in_frames(&mut self, label: &str, frame: impl FnMut(&Self)) {
        // Desktop pointer presses focus their control before dispatch.
        self.focus(self.labels[label]);
        assert!(self.core.component_event(
            self.labels[label],
            EventKind::Press,
            &EventPayload::None
        ));
        self.settle_frames(frame);
    }

    pub fn key(&mut self, key: &str) {
        self.key_in(nsh_core::ROOT_ID, key);
    }

    pub fn key_in(&mut self, window: NodeId, key: &str) {
        let editing = self.focused.is_some_and(|id| self.inputs.contains_key(&id));
        let binding = self
            .keys
            .find_in(
                window,
                nsh_core::keymap::Keystroke::parse_with(key, true).unwrap(),
                editing,
                false,
            )
            .fired();
        if let Some(binding) = binding {
            assert!(self.core.component_event(
                nsh_core::ROOT_ID,
                EventKind::KeyCommand,
                &EventPayload::Value(PayloadValue::Number(binding as f64))
            ));
        } else {
            assert_eq!(key, "enter", "expected a menu key binding");
            let item = self.focused.expect("focused menu item");
            self.core
                .component_event(item, EventKind::Press, &EventPayload::None);
        }
        self.settle();
    }

    pub fn menu_items(&self) -> HashSet<String> {
        self.labels
            .iter()
            .filter(|(_, id)| {
                matches!(
                    self.accessibility[id].role,
                    AccessibilityRole::Menuitem
                        | AccessibilityRole::MenuItemRadio
                        | AccessibilityRole::MenuItemCheckbox
                )
            })
            .map(|(label, _)| label.clone())
            .collect()
    }

    pub fn has_menu(&self) -> bool {
        self.accessibility
            .values()
            .any(|a| a.role == AccessibilityRole::Menu)
    }

    pub fn assert_menu_fully_expanded(&self) {
        // NSH keeps one semantic scroll host for menu keyboard navigation.
        // A full-size viewport has no scroll range or scrollbar to interact with.
        assert_eq!(self.vertical_scrolls.len(), 1);
        let scroll = *self.vertical_scrolls.iter().next().unwrap();
        let (_, content, viewport, _) = self.core.scroll_listener(scroll).unwrap();
        assert!(
            content.height.0 <= viewport.height.0,
            "fixed commands must not scroll vertically: {content:?}, {viewport:?}"
        );
        assert!(
            content.width.0 <= viewport.width.0,
            "fixed commands must not scroll horizontally: {content:?}, {viewport:?}"
        );
        let viewport = self.core.measure(scroll).unwrap();
        for label in self.menu_items() {
            let row = self.core.measure(self.labels[&label]).unwrap();
            assert!(
                row.page.y.0 >= viewport.page.y.0 - 0.5
                    && row.page.y.0 + row.frame.size.height.0
                        <= viewport.page.y.0 + viewport.frame.size.height.0 + 0.5,
                "{label} must be fully visible without scrolling: {row:?}, {viewport:?}"
            );
        }
    }

    pub fn icon_fills(&self, ancestor: NodeId) -> Vec<nsh_core::Color> {
        use nsh_core::canvas::{CanvasOp, Paint};

        let mut fills = Vec::new();
        for (id, drawing) in &self.drawings {
            let mut current = *id;
            while let Some(parent) = self.parents.get(&current) {
                if *parent == ancestor {
                    fills.extend(drawing.ops.iter().filter_map(|op| match op {
                        CanvasOp::FillStyle(Paint::Color(color)) => Some(*color),
                        _ => None,
                    }));
                    break;
                }
                current = *parent;
            }
        }
        fills.sort_by_key(|color| color.0);
        fills
    }

    pub fn image_count(&self, ancestor: NodeId) -> usize {
        self.images
            .iter()
            .filter(|image| {
                let mut current = **image;
                while let Some(parent) = self.parents.get(&current) {
                    if *parent == ancestor {
                        return true;
                    }
                    current = *parent;
                }
                false
            })
            .count()
    }
}

#[component]
fn MenuFixture() -> impl IntoElement {
    let blocked = signal(false);
    let chosen = signal(None::<u64>);
    let target = signal(1_u64);
    view()
        .flex_col()
        .child(panel_menu(
            "ellipsis",
            || "Actions".into(),
            move || blocked.get(),
            || false,
            || false,
            move || {
                let captured = target.get();
                vec![
                    action("close", "Unavailable").disabled(true).into_element(),
                    action("terminal", "Launch")
                        .on_select(move || chosen.set(Some(captured)))
                        .into_element(),
                ]
            },
        ))
        .child(
            nsh_base::button()
                .accessibility_label("Block")
                .on_press(move || blocked.set(true)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Change target")
                .on_press(move || target.update(|target| *target += 1)),
        )
        .child(
            text(move || format!("chosen:{:?}", chosen.get()))
                .label(move || format!("chosen:{:?}", chosen.get())),
        )
}

#[test]
fn keyboard_skips_disabled_actions_and_restores_the_trigger_after_selection() {
    let mut app = MenuHarness::without_motion(&Root::new::<MenuFixture>(|| ()), 620.0, 400.0);
    let trigger = app.labels["Actions"];
    app.focus(trigger);
    app.settle();
    app.key("down");
    assert!(app.has_menu());
    assert_eq!(app.focused, Some(app.labels["Launch"]));
    app.assert_menu_fully_expanded();
    app.key("enter");
    assert!(!app.has_menu());
    assert_eq!(app.image_count(trigger), 1);
    assert!(app.labels.contains_key("chosen:Some(1)"));
    assert_eq!(app.focused, Some(trigger));
    assert_eq!(app.accessibility[&trigger].state.expanded, Some(false));
}

#[test]
fn commands_capture_the_original_target_until_the_next_opening() {
    let mut app = MenuHarness::new(&Root::new::<MenuFixture>(|| ()), 620.0, 400.0);
    app.press("Actions");
    let original = app.labels["Launch"];
    app.press("Change target");
    assert_eq!(
        app.labels["Launch"], original,
        "open rows must not remount on target changes"
    );
    app.press("Launch");
    assert!(app.labels.contains_key("chosen:Some(1)"));
    app.press("Actions");
    app.press("Launch");
    assert!(app.labels.contains_key("chosen:Some(2)"));
}

#[test]
fn escape_and_new_composition_close_the_menu_and_block_reopening() {
    let mut app = MenuHarness::without_motion(&Root::new::<MenuFixture>(|| ()), 620.0, 400.0);
    app.press("Actions");
    assert!(app.has_menu());
    app.key("escape");
    assert!(!app.has_menu());
    app.press("Actions");
    assert!(app.has_menu());
    app.press("Block");
    assert!(!app.has_menu());
    app.press("Actions");
    assert!(!app.has_menu());
}
