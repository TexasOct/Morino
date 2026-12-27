//! Typed tool-state controls and the actual shared session/child renderer.
use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

use morino_domain::ActivityState;
use morino_ui_kit as ui_kit;
use nsh_core::{
    ApproxTextEngine, Core, Keyframes, MountItem, NodeId, Points, ViewStyle, element::Root,
};

use super::*;
use crate::message::{locale, rows::ActivityVisual};

fn tool(state: ActivityState) -> TranscriptRow {
    let mut tool = row(2100, 1, "tool payload");
    tool.presentation = RowPresentation::Inset;
    tool.activity_visual = ActivityVisual::Tool;
    tool.disclosure = true;
    tool.title = "producer tool".into();
    tool.summary = "actual command".into();
    tool.activity_state = Some(state);
    tool.status_is_activity = true;
    tool.status = SessionLocale::new(Default::default()).text(locale::activity_state(state));
    tool.error = state == ActivityState::Failed;
    tool.execution_duration = Some(Duration::from_millis(2300));
    tool
}

#[test]
fn terminal_tool_text_and_outcome_never_parse_localized_labels() {
    use ActivityState::*;
    for (state, icon, role) in [
        (Succeeded, Some("circle-check"), ColorRole::Success),
        (Failed, Some("circle-x"), ColorRole::Danger),
        (Cancelled, Some("ban"), ColorRole::Muted),
        (Interrupted, Some("circle-minus"), ColorRole::Warning),
        (Queued, None, ColorRole::Quiet),
        (Running, None, ColorRole::Quiet),
        (WaitingForInput, None, ColorRole::Quiet),
    ] {
        let mut tool = tool(state);
        tool.title = "completed Running 等待 failed".into();
        let outcome = header::activity::outcome(&tool);
        assert_eq!(outcome.map(|(name, _)| name), icon);
        if icon.is_some() {
            assert_eq!(outcome.unwrap().1, role);
        }
        assert_eq!(
            header::activity::visible_status(&tool).is_empty(),
            matches!(state, Running | Succeeded | Failed)
        );
        assert!(header::accessible_facts(&tool).contains(&tool.status));
        assert!(header::accessible_facts(&tool).ends_with("2.3s"));
    }
    let mut unknown = tool(Succeeded);
    unknown.activity_state = None;
    assert_eq!(header::activity::outcome(&unknown), None);
    unknown.error = true;
    assert_eq!(
        header::activity::outcome(&unknown),
        Some(("circle-x", ColorRole::Danger))
    );
    assert!(!header::activity::visible_status(&unknown).is_empty());
}

#[component]
fn ToolChain() -> impl IntoElement {
    let mut group = tool(ActivityState::Running);
    group.activity_visual = ActivityVisual::Group;
    group.group = true;
    group.sections.clear();
    group.title = "tool chain".into();
    group.summary.clear();
    group.status = "1 operation".into();
    group.activity_status = "Running".into();
    group.execution_duration = None;
    group.children = vec![tool(ActivityState::Running)];
    // Keep the group's synthetic header distinct from its canonical child.
    group.id = row(2100, 2, "").id;
    let source = signal(group);
    let visible = signal(true);
    let current = computed(move || vec![source.get()]);
    let disclosures = signal(HashMap::from([(source.get_untracked().id, true)]));
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .w_full()
        .child(
            nsh_base::button()
                .accessibility_label(Some("settle tools".into()))
                .on_press(move || {
                    source.update(|group| {
                        group.activity_state = Some(ActivityState::Succeeded);
                        group.activity_status = "Completed".into();
                        group.children[0].activity_state = Some(ActivityState::Succeeded);
                        group.children[0].status = "Completed".into();
                    });
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("run tools".into()))
                .on_press(move || {
                    source.update(|group| {
                        group.activity_state = Some(ActivityState::Running);
                        group.activity_status = "Running".into();
                        group.children[0].activity_state = Some(ActivityState::Running);
                        group.children[0].status = "Running".into();
                    });
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("queue tools".into()))
                .on_press(move || {
                    source.update(|group| {
                        group.activity_state = Some(ActivityState::Queued);
                        group.activity_status = "Queued".into();
                        group.children[0].activity_state = Some(ActivityState::WaitingForInput);
                        group.children[0].status = "Waiting for input".into();
                    });
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("remove tools".into()))
                .on_press(move || visible.set(false)),
        )
        .child(when(
            move || visible.get(),
            move || {
                message_row(
                    source.read_only(),
                    disclosures,
                    current,
                    RowStyle::Child,
                    copy.read_only(),
                )
            },
        ))
}

#[derive(Clone, PartialEq, Props)]
struct RunningProps {
    thinking: bool,
}

#[component]
fn RunningTool(props: RunningProps, _: Scope<NoEvent>) -> impl IntoElement {
    let mut value = tool(ActivityState::Running);
    if props.thinking {
        value.activity_visual = ActivityVisual::Thinking;
    }
    let source = signal(value);
    let current = computed(move || vec![source.get()]);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    message_row(
        source.read_only(),
        signal(HashMap::new()),
        current,
        RowStyle::Session,
        copy.read_only(),
    )
}

#[derive(Default)]
struct Mounted {
    styles: HashMap<NodeId, ViewStyle>,
    stroke_colors: HashMap<NodeId, nsh_core::Color>,
    frames: HashMap<NodeId, nsh_core::Bounds<Points>>,
    parents: HashMap<NodeId, NodeId>,
    labels: HashMap<String, NodeId>,
    texts: HashMap<NodeId, String>,
    text_colors: HashMap<NodeId, nsh_core::Color>,
    vertical_scrolls: HashSet<NodeId>,
}
impl Mounted {
    fn collect(&mut self, core: &mut Core<ApproxTextEngine>) {
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewStyle { id, style } => {
                        self.styles.insert(id, *style);
                    }
                    MountItem::Frame { id, frame } => {
                        self.frames.insert(id, frame);
                    }
                    MountItem::Insert { parent, child, .. } => {
                        self.parents.insert(child, parent);
                    }
                    MountItem::ViewProps { id, props } => {
                        if let Some(label) = props.accessibility.label {
                            self.labels.insert(label.to_string(), id);
                        }
                    }
                    MountItem::AccessibilityLabel {
                        id,
                        label: Some(label),
                    } => {
                        self.labels.retain(|_, node| *node != id);
                        self.labels.insert(label.to_string(), id);
                    }
                    MountItem::Canvas { id, drawing } => {
                        for op in &drawing.ops {
                            if let nsh_core::canvas::CanvasOp::StrokeStyle(
                                nsh_core::canvas::Paint::Color(color),
                            )
                            | nsh_core::canvas::CanvasOp::FillStyle(
                                nsh_core::canvas::Paint::Color(color),
                            ) = op
                                && *color != nsh_core::Color::TRANSPARENT
                            {
                                self.stroke_colors.insert(id, *color);
                            }
                        }
                    }
                    MountItem::Text { id, text, .. } => {
                        if let Some(span) = text.spans.first() {
                            self.text_colors.insert(id, span.style.color);
                        }
                        self.texts.insert(id, text.text.to_string());
                    }
                    MountItem::ScrollConfig {
                        id,
                        horizontal: false,
                        ..
                    } => {
                        self.vertical_scrolls.insert(id);
                    }
                    MountItem::Delete { id } => {
                        self.styles.remove(&id);
                        self.stroke_colors.remove(&id);
                        self.frames.remove(&id);
                        self.parents.remove(&id);
                        self.texts.remove(&id);
                        self.text_colors.remove(&id);
                        self.labels.retain(|_, node| *node != id);
                    }
                    _ => {}
                }
            }
        }
    }
    fn header(&self, title: &str) -> NodeId {
        *self
            .labels
            .iter()
            .find(|(label, _)| label.contains(title))
            .unwrap()
            .1
    }
    fn within(&self, mut id: NodeId, ancestor: NodeId) -> bool {
        while let Some(&parent) = self.parents.get(&id) {
            if parent == ancestor {
                return true;
            }
            id = parent;
        }
        false
    }
    fn animations(&self, key: Keyframes) -> usize {
        self.styles
            .values()
            .filter(|s| s.animation.as_ref().is_some_and(|a| a.keyframes == key))
            .count()
    }
    fn wave_transitions(&self) -> usize {
        self.styles
            .values()
            .filter(|s| s.transition.is_some() && !s.background_color.is_transparent())
            .count()
    }
    fn is_descendant(&self, mut id: NodeId, ancestor: NodeId) -> bool {
        while let Some(&parent) = self.parents.get(&id) {
            if parent == ancestor {
                return true;
            }
            id = parent;
        }
        false
    }
    fn origin(&self, mut id: NodeId) -> (f32, f32) {
        let mut origin = (0.0, 0.0);
        while let Some(frame) = self.frames.get(&id) {
            origin.0 += frame.origin.x.0;
            origin.1 += frame.origin.y.0;
            let Some(parent) = self.parents.get(&id) else {
                break;
            };
            id = *parent;
        }
        origin
    }
}

#[test]
fn mounted_group_keeps_leading_pulse_count_and_only_child_has_running_metadata() {
    for (width, dark) in [(320.0, false), (760.0, false), (320.0, true), (760.0, true)] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(width), Points(800.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        let mut env = Environment {
            window: nsh_core::Size::new(Points(width), Points(800.0)),
            dark,
            ..Default::default()
        };
        core.set_environment(env);
        core.set_appearance(if dark {
            nsh_core::platform::Appearance::Dark
        } else {
            nsh_core::platform::Appearance::Light
        });
        core.mount_root(&Root::new::<ToolChain>(|| ()));
        let mut mounted = Mounted::default();
        mounted.collect(&mut core);
        assert_eq!(mounted.wave_transitions(), 3, "only child waves");
        assert_eq!(mounted.animations(Keyframes::Pulse), 2);
        let group_header = mounted.labels["Collapse tool chain · 1 operation · Running"];
        let running_status = SessionLocale::new(Default::default())
            .text(locale::activity_state(ActivityState::Running));
        let child_header = mounted.labels
            [&format!("Expand producer tool · actual command · {running_status} · 2.3s")];
        let assert_running_metadata = |mounted: &Mounted| {
            for header in [group_header, child_header] {
                let visible_statuses = mounted
                    .texts
                    .iter()
                    .filter(|(id, text)| {
                        (text.as_str() == running_status || text.as_str() == "Running")
                            && mounted.is_descendant(**id, header)
                            && mounted.frames[id].size.width.0 > 0.0
                    })
                    .count();
                assert_eq!(
                    visible_statuses, 0,
                    "Running is conveyed by the unified spinner, not text"
                );
            }
            for (&id, style) in &mounted.styles {
                if style.transition.is_some() && !style.background_color.is_transparent() {
                    assert!(mounted.is_descendant(id, child_header), "only child waves");
                    assert!(mounted.frames[&id].size.width.0 > 0.0);
                }
            }
            assert!(mounted.texts.iter().any(|(&id, text)| {
                text == "1 operation"
                    && mounted.is_descendant(id, group_header)
                    && mounted.frames[&id].size.width.0 > 0.0
            }));
        };
        assert_running_metadata(&mounted);
        env.reduce_motion = true;
        core.set_environment(env);
        mounted.collect(&mut core);
        assert_eq!(mounted.wave_transitions(), 0);
        assert_eq!(mounted.animations(Keyframes::Pulse), 0);
        assert_running_metadata(&mounted);
        env.reduce_motion = false;
        core.set_environment(env);
        mounted.collect(&mut core);
        assert_eq!(mounted.wave_transitions(), 3);
        let duration = *mounted
            .texts
            .iter()
            .find(|(_, text)| text.as_str() == "2.3s")
            .unwrap()
            .0;
        let duration_before = mounted.origin(duration);
        core.component_event(
            mounted.labels["settle tools"],
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        );
        mounted.collect(&mut core);
        assert_eq!(mounted.wave_transitions(), 0);
        assert_eq!(mounted.animations(Keyframes::Pulse), 0);
        assert_eq!(
            mounted.origin(duration),
            duration_before,
            "stable elapsed column"
        );
        assert!(
            mounted
                .labels
                .keys()
                .any(|label| label.contains("Completed") && label.contains("2.3s")),
            "labels={:?}",
            mounted.labels.keys().collect::<Vec<_>>()
        );
        assert!(mounted.labels.keys().any(
            |label| label.contains("tool chain · 1 operation") && !label.contains("Completed")
        ));
        // Success is no longer permanent visible status text.
        for (&id, text) in &mounted.texts {
            if text == "Completed" {
                assert_eq!(mounted.frames[&id].size.width.0, 0.0);
            }
        }
        let success_pair = ui_kit::design::color(ColorRole::Success);
        let success = if dark {
            success_pair.dark
        } else {
            success_pair.light
        };
        let success_color = nsh_core::Color::rgba(
            (success >> 16) as u8,
            (success >> 8) as u8,
            success as u8,
            255,
        );
        let terminal = mounted
            .stroke_colors
            .iter()
            .filter(|(_, color)| **color == success_color)
            .map(|(&id, _)| id)
            .collect::<Vec<_>>();
        assert_eq!(
            terminal.len(),
            1,
            "only child carries success outcome; width={width} dark={dark} expected={success_color:?} strokes={:?}",
            mounted.stroke_colors
        );
        let (x, y) = mounted.origin(duration);
        let child_outcome = terminal
            .into_iter()
            .max_by(|&a, &b| mounted.origin(a).1.total_cmp(&mounted.origin(b).1))
            .unwrap();
        assert!(
            mounted.origin(child_outcome).0 >= x + mounted.frames[&duration].size.width.0,
            "duration precedes outcome"
        );
        assert!(
            (mounted.origin(child_outcome).1 - y).abs()
                < crate::message::style::dimension::ACTIVITY_ICON
        );
        core.component_event(
            mounted.labels["queue tools"],
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        );
        mounted.collect(&mut core);
        assert_eq!(mounted.wave_transitions(), 0, "Queued/Waiting never run");
        assert_eq!(mounted.animations(Keyframes::Pulse), 0);
        assert!(
            mounted
                .labels
                .keys()
                .any(|label| label.contains("Waiting for input"))
        );
        core.component_event(
            mounted.labels["run tools"],
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        );
        mounted.collect(&mut core);
        assert_eq!(mounted.wave_transitions(), 3);
        assert_running_metadata(&mounted);
        core.component_event(
            mounted.labels["remove tools"],
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        );
        mounted.collect(&mut core);
        assert_eq!(mounted.wave_transitions(), 0);
        assert_eq!(mounted.animations(Keyframes::Pulse), 0);
    }
}

#[test]
fn mounted_standalone_running_tool_keeps_ax_status_and_spinner_without_visual_status() {
    for thinking in [false, true] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(320.0), Points(800.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<RunningTool>(move || RunningProps { thinking }));
        let mut mounted = Mounted::default();
        mounted.collect(&mut core);
        let running_status = SessionLocale::new(Default::default())
            .text(locale::activity_state(ActivityState::Running));
        let header = mounted.labels
            [&format!("Expand producer tool · actual command · {running_status} · 2.3s")];
        assert_eq!(mounted.wave_transitions(), 3);
        assert!(!mounted.texts.iter().any(|(&id, text)| {
            text == &running_status
                && mounted.is_descendant(id, header)
                && mounted.frames[&id].size.width.0 > 0.0
        }));
        core.set_environment(Environment {
            reduce_motion: true,
            ..Default::default()
        });
        mounted.collect(&mut core);
        assert_eq!(mounted.wave_transitions(), 0);
        // Reduced motion retains the icon and AX status instead of restoring text.
        assert!(mounted.labels.contains_key(&format!(
            "Expand producer tool · actual command · {running_status} · 2.3s"
        )));
        assert!(
            !mounted
                .texts
                .iter()
                .any(|(&id, text)| text == &running_status
                    && mounted.is_descendant(id, header)
                    && mounted.frames[&id].size.width.0 > 0.0)
        );
    }
}

#[derive(Clone, PartialEq, Props)]
struct TerminalGroupProps {
    variant: u32,
    mixed: bool,
}

#[component]
fn TerminalGroup(props: TerminalGroupProps, _: Scope<NoEvent>) -> impl IntoElement {
    let mixed = props.mixed;
    let state = match props.variant {
        0 => ActivityState::Failed,
        1 => ActivityState::Succeeded,
        2 => ActivityState::Cancelled,
        _ => ActivityState::Interrupted,
    };
    let mut group = tool(state);
    group.id = row(2101, 10, "").id;
    group.activity_visual = ActivityVisual::Group;
    group.group = true;
    group.sections.clear();
    group.title = "terminal chain".into();
    group.summary.clear();
    group.status = "2 operations".into();
    // Deliberately keep stale terminal copy to test the presentation/AX boundary.
    group.activity_status = "terminal diagnostic".into();
    group.execution_duration = None;
    let mut second = tool(if mixed {
        ActivityState::Succeeded
    } else {
        state
    });
    second.id = row(2101, 2, "").id;
    group.children = vec![tool(state), second];
    let source = signal(group);
    let current = computed(move || vec![source.get()]);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    message_row(
        source.read_only(),
        signal(HashMap::new()),
        current,
        RowStyle::Session,
        copy.read_only(),
    )
}

fn role_color(role: ColorRole, dark: bool) -> nsh_core::Color {
    let pair = ui_kit::design::color(role);
    let color = if dark { pair.dark } else { pair.light };
    let alpha = ui_kit::design::opacity(role)[usize::from(dark)];
    nsh_core::Color::rgba(
        (color >> 16) as u8,
        (color >> 8) as u8,
        color as u8,
        (alpha * 255.0).round() as u8,
    )
}

#[test]
fn mounted_collapsed_terminal_groups_are_neutral_and_expansion_preserves_child_outcomes() {
    use ActivityState::*;
    for dark in [false, true] {
        for (state, mixed) in [
            (Failed, false),
            (Succeeded, false),
            (Failed, true),
            (Cancelled, false),
            (Interrupted, false),
        ] {
            let mut core = Core::new(
                ApproxTextEngine,
                nsh_core::Size::new(Points(320.0), Points(800.0)),
            );
            core.set_components(nsh_base::registry());
            core.set_content_culling(false);
            core.set_environment(Environment {
                dark,
                ..Default::default()
            });
            core.set_appearance(if dark {
                nsh_core::platform::Appearance::Dark
            } else {
                nsh_core::platform::Appearance::Light
            });
            core.mount_root(&Root::new::<TerminalGroup>(move || TerminalGroupProps {
                variant: match state {
                    Failed => 0,
                    Succeeded => 1,
                    Cancelled => 2,
                    _ => 3,
                },
                mixed,
            }));
            let mut mounted = Mounted::default();
            mounted.collect(&mut core);
            let label = "Expand terminal chain · 2 operations";
            assert!(!mounted.texts.iter().any(|(id, text)| {
                text == "2 operations" && mounted.frames[id].size.width.0 > 0.0
            }));
            let header = mounted
                .labels
                .iter()
                .find(|(name, _)| name.contains("terminal chain"))
                .unwrap();
            assert!(!header.0.contains("terminal diagnostic"));
            let header_id = *header.1;
            let header_y = mounted.origin(header_id).1;
            for (&id, color) in &mounted.stroke_colors {
                if [ColorRole::Danger, ColorRole::Success, ColorRole::Warning]
                    .iter()
                    .any(|role| *color == role_color(*role, dark))
                {
                    assert!(
                        mounted.frames[&id].size.height.0 == 0.0
                            || mounted.origin(id).1
                                >= header_y + crate::message::style::dimension::TOOL_ROW_MIN,
                        "no group terminal outcome: {label}, {state:?}"
                    );
                }
            }
            assert_eq!(mounted.wave_transitions(), 0);
            core.component_event(
                header_id,
                nsh_core::EventKind::Press,
                &nsh_core::EventPayload::None,
            );
            mounted.collect(&mut core);
            let expected =
                SessionLocale::new(Default::default()).text(locale::activity_state(state));
            assert!(
                mounted
                    .labels
                    .keys()
                    .any(|name| name.contains("producer tool")
                        && name.contains(&expected)
                        && name.contains("2.3s"))
            );
            let child_role = match state {
                Succeeded => ColorRole::Success,
                Failed => ColorRole::Danger,
                Interrupted => ColorRole::Warning,
                _ => ColorRole::Muted,
            };
            assert!(
                mounted
                    .stroke_colors
                    .iter()
                    .any(|(&id, color)| *color == role_color(child_role, dark)
                        && mounted.frames[&id].size.height.0 > 0.0)
            );
        }
    }
}

#[derive(Clone, PartialEq, Props)]
struct GroupCeilingProps {
    children: usize,
}

#[component]
fn GroupCeiling(props: GroupCeilingProps, _: Scope<NoEvent>) -> impl IntoElement {
    let mut group = tool(ActivityState::Succeeded);
    group.group = true;
    group.activity_visual = ActivityVisual::Group;
    group.sections.clear();
    group.title = "scroll group".into();
    group.summary.clear();
    group.status = format!("{} operations", props.children);
    group.children = (0..props.children)
        .map(|index| {
            let mut child = tool(ActivityState::Succeeded);
            child.id = row(2300, 100 + index as u64, "").id;
            child.title = format!("child {index}");
            child.summary.clear();
            child
        })
        .collect();
    group.id = row(2300, 99, "").id;
    let source = signal(group);
    let current = computed(move || vec![source.get()]);
    let disclosures = signal(HashMap::from([(source.get_untracked().id, true)]));
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view().flex_col().w_full().child(message_row(
        source.read_only(),
        disclosures,
        current,
        RowStyle::Session,
        copy.read_only(),
    ))
}

#[component]
fn TallTool() -> impl IntoElement {
    let mut source = tool(ActivityState::Succeeded);
    source.id = row(2400, 1, "").id;
    source.title = "tall tool".into();
    source.summary.clear();
    source.disclosure = true;
    let mut section = source.sections[0].clone();
    section.text = "long detail line\n".repeat(400).into();
    source.sections = vec![section];
    let source = signal(source);
    let current = computed(move || vec![source.get()]);
    let disclosures = signal(HashMap::from([(source.get_untracked().id, true)]));
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view().flex_col().w_full().child(message_row(
        source.read_only(),
        disclosures,
        current,
        RowStyle::Session,
        copy.read_only(),
    ))
}

#[test]
fn expanded_groups_scroll_at_a_ceiling_but_plain_bodies_flow() {
    for (children, capped) in [(2usize, false), (30, true)] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(320.0), Points(3000.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<GroupCeiling>(move || GroupCeilingProps {
            children,
        }));
        let mut m = Mounted::default();
        m.collect(&mut core);
        let child = m.header("child 0");
        let scroll = *m
            .vertical_scrolls
            .iter()
            .find(|id| m.within(child, **id))
            .expect("group payload scroll");
        let height = m.frames[&scroll].size.height.0;
        if capped {
            assert!(
                (height - crate::message::style::dimension::TOOL_GROUP_MAX).abs() < 1.0,
                "30 children cap the group at {height}"
            );
        } else {
            assert!(
                height > 0.0 && height < crate::message::style::dimension::TOOL_GROUP_MAX,
                "two children keep the group content sized at {height}"
            );
        }
    }

    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(320.0), Points(3000.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&Root::new::<TallTool>(|| ()));
    let mut m = Mounted::default();
    m.collect(&mut core);
    assert!(
        m.vertical_scrolls.is_empty(),
        "a standalone body flows with the page instead of becoming a window"
    );
}

#[component]
fn CollapsibleGroupFixture() -> impl IntoElement {
    let mut group = tool(ActivityState::Succeeded);
    group.group = true;
    group.activity_visual = ActivityVisual::Group;
    group.sections.clear();
    group.title = "reveal group".into();
    group.summary.clear();
    group.status = "2 operations".into();
    group.children = (0..2)
        .map(|index| {
            let mut child = tool(ActivityState::Succeeded);
            child.id = row(2500, 10 + index as u64, "").id;
            child.title = format!("reveal child {index}");
            child.summary.clear();
            child
        })
        .collect();
    group.id = row(2500, 1, "").id;
    let source = signal(group);
    let current = computed(move || vec![source.get()]);
    let disclosures = signal(HashMap::new());
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view().flex_col().w_full().child(message_row(
        source.read_only(),
        disclosures,
        current,
        RowStyle::Session,
        copy.read_only(),
    ))
}

#[test]
fn group_disclosure_animates_via_clipped_height_reveal_without_corner_shrink() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(360.0), Points(3000.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&Root::new::<CollapsibleGroupFixture>(|| ()));
    let mut m = Mounted::default();
    m.collect(&mut core);
    let header = *m
        .labels
        .iter()
        .find(|(label, _)| label.contains("reveal group"))
        .expect("group disclosure header")
        .1;

    // Expand: scoped Spring(180) update without create/delete, and scroll grows cleanly.
    assert!(core.component_event(
        header,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    let expand_batch = core.commit().expect("expand commit");
    assert!(
        expand_batch.items.iter().any(|item| matches!(
            item,
            MountItem::LayoutAnimation(anim)
                if anim.create.is_none()
                    && anim.delete.is_none()
                    && anim.update.is_some_and(|u| matches!(u.curve, nsh_core::LayoutCurve::Spring(_)))
        )),
        "expanding group uses scoped reveal motion: {:?}",
        expand_batch.items
    );
    for item in &expand_batch.items {
        match item {
            MountItem::ViewProps { id, props } => {
                if let Some(label) = &props.accessibility.label {
                    m.labels.insert(label.to_string(), *id);
                }
            }
            MountItem::ScrollConfig {
                id,
                horizontal: false,
                ..
            } => {
                m.vertical_scrolls.insert(*id);
            }
            MountItem::Insert { parent, child, .. } => {
                m.parents.insert(*child, *parent);
            }
            MountItem::Frame { id, frame } => {
                m.frames.insert(*id, *frame);
            }
            MountItem::ViewStyle { id, style } => {
                m.styles.insert(*id, (**style).clone());
            }
            _ => {}
        }
    }
    let child = m.header("reveal child 0");
    let scroll = *m
        .vertical_scrolls
        .iter()
        .find(|id| m.within(child, **id))
        .expect("group payload scroll");
    let reveal_region = m.parents[&scroll];
    let open_scroll_frame = m.frames[&scroll];
    let open_region_frame = m.frames[&reveal_region];
    assert!(open_scroll_frame.size.width.0 > 200.0);
    assert!(open_scroll_frame.size.height.0 > 20.0);
    assert!(open_region_frame.size.height.0 >= open_scroll_frame.size.height.0);

    // Collapse: reveal_region clips vertically to height 0 while keeping full width
    // and keeping scroll at its natural frame (never shrinking toward (0,0)).
    assert!(core.component_event(
        header,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    let collapse_batch = core.commit().expect("collapse commit");
    assert!(
        collapse_batch.items.iter().any(|item| matches!(
            item,
            MountItem::LayoutAnimation(anim)
                if anim.create.is_none()
                    && anim.delete.is_none()
                    && anim.update.is_some_and(|u| matches!(u.curve, nsh_core::LayoutCurve::Spring(_)))
        )),
        "collapsing group uses scoped reveal motion"
    );
    let mut collapsed_region_frame = open_region_frame;
    let mut collapsed_scroll_frame = None;
    for item in &collapse_batch.items {
        match item {
            MountItem::Frame { id, frame } if *id == reveal_region => {
                collapsed_region_frame = *frame;
            }
            MountItem::Frame { id, frame } if *id == scroll => {
                collapsed_scroll_frame = Some(*frame);
            }
            MountItem::ViewStyle { id, style } => {
                m.styles.insert(*id, (**style).clone());
            }
            _ => {}
        }
    }
    assert!(
        m.styles[&reveal_region].overflow_hidden,
        "closing reveal clips overflow"
    );
    assert_eq!(
        collapsed_region_frame.size.width.0, open_region_frame.size.width.0,
        "collapsing keeps full width instead of shrinking toward a corner"
    );
    assert_eq!(collapsed_region_frame.size.height.0, 0.0);
    if let Some(scroll_frame) = collapsed_scroll_frame {
        assert_eq!(scroll_frame.size, open_scroll_frame.size);
    }
}

#[component]
fn FailedCommandGroup() -> impl IntoElement {
    use crate::message::{
        groups::ActivityGroups,
        presentation::{DisplayBody, DisplayKey, DisplayRow, InformationKind, InformationModel},
        rows,
    };

    let failed_command = DisplayRow {
        sent_at: None,
        key: DisplayKey(1),
        sources: Vec::new(),
        body: DisplayBody::Information(InformationModel {
            kind: InformationKind::Terminal,
            label: Some("bash".into()),
            summary: Default::default(),
            sections: Vec::new(),
            expandable: false,
            error: true,
            state: Some(ActivityState::Failed),
            timing: None,
            execution_duration: Some(Duration::from_millis(42)),
        }),
    };
    let mut groups = ActivityGroups::default();
    groups.rebuild(&[failed_command], |_| false);
    let projected = rows::project(2105, &groups, &SessionLocale::new(Default::default()), None);
    assert!(projected[0].command_group);
    let source = signal(projected.into_iter().next().unwrap());
    let current = computed(move || vec![source.get()]);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    message_row(
        source.read_only(),
        signal(HashMap::new()),
        current,
        RowStyle::Session,
        copy.read_only(),
    )
}

#[test]
fn failed_command_stays_inside_group_without_header_error_badge() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(320.0), Points(800.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&Root::new::<FailedCommandGroup>(|| ()));
    let mut mounted = Mounted::default();
    mounted.collect(&mut core);

    let header_id = *mounted
        .labels
        .iter()
        .find(|(label, _)| label.contains("Ran 1 command"))
        .expect("group header")
        .1;
    let danger = role_color(ColorRole::Danger, false);

    // Collapsed header stays neutral: no danger icon/color and no "1" error badge.
    assert!(
        !mounted
            .stroke_colors
            .iter()
            .any(|(&id, color)| mounted.within(id, header_id)
                && *color == danger
                && mounted.frames[&id].size.height.0 > 0.0),
        "collapsed group header must not render a danger indicator"
    );
    assert!(
        !mounted
            .texts
            .iter()
            .any(|(id, text)| mounted.within(*id, header_id)
                && text == "1"
                && mounted.frames[id].size.width.0 > 0.0),
        "collapsed group header must not render an error count badge"
    );

    // Expand: header remains neutral while the failed command child keeps its danger indicator.
    assert!(core.component_event(
        header_id,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    mounted.collect(&mut core);
    assert!(
        !mounted
            .stroke_colors
            .iter()
            .any(|(&id, color)| mounted.within(id, header_id)
                && *color == danger
                && mounted.frames[&id].size.height.0 > 0.0),
        "expanded group header must not render a danger indicator"
    );
    assert!(
        !mounted
            .texts
            .iter()
            .any(|(id, text)| mounted.within(*id, header_id)
                && text == "1"
                && mounted.frames[id].size.width.0 > 0.0),
        "expanded group header must not render an error count badge"
    );
    assert!(
        mounted
            .stroke_colors
            .iter()
            .any(|(&id, color)| !mounted.within(id, header_id)
                && *color == danger
                && mounted.frames[&id].size.height.0 > 0.0),
        "failed command child keeps its danger indicator when expanded"
    );
}
