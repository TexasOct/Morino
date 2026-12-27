//! The real processing footer under a deterministic monotonic NSH clock.
use std::{cell::RefCell, collections::HashSet, rc::Rc, time::SystemTime};

use nsh_core::{ApproxTextEngine, Core, MountItem, NodeId, Points, element::Root};

use super::*;

#[component]
fn ClockFooter() -> impl IntoElement {
    let mut footer = row(2901, 1, "");
    footer.sections.clear();
    footer.presentation = RowPresentation::Assistant;
    footer.work_footer = true;
    footer.title = "Processing".into();
    footer.work_started_at = Some(nsh_core::time::now() - std::time::Duration::from_secs(14));
    let source = signal(footer);
    let prefix = signal(false);
    let current = computed(move || {
        let mut rows = vec![];
        if prefix.get() {
            rows.push(row(2901, 2, "streaming response"));
        }
        rows.push(source.get());
        rows
    });
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .child(
            nsh_base::button()
                .accessibility_label(Some("publish same work".into()))
                .on_press(move || source.update(|r| r.summary.push('.'))),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("decoded snapshot".into()))
                .on_press(move || {
                    source.update(|r| {
                        r.work_started_at = r
                            .work_started_at
                            .map(|s| s + std::time::Duration::from_millis(1));
                    })
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("insert before footer".into()))
                .on_press(move || prefix.set(true)),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("finish work".into()))
                .on_press(move || {
                    source.update(|r| {
                        r.work_started_at = None;
                        r.title = "Finished".into();
                    })
                }),
        )
        .child(each(
            move || current.get(),
            |r| r.id,
            move |r, _| {
                message_row(
                    r,
                    signal(HashMap::new()),
                    current,
                    RowStyle::Session,
                    copy.read_only(),
                )
            },
        ))
}

#[derive(Default)]
struct Mounted {
    texts: HashMap<NodeId, String>,
    labels: HashMap<String, NodeId>,
    spinners: HashSet<NodeId>,
    removed: HashSet<NodeId>,
    styles: HashMap<NodeId, nsh_core::ViewStyle>,
    motions: HashMap<NodeId, nsh_core::transition::Live>,
    colors: Vec<nsh_core::Color>,
}
impl Mounted {
    fn collect(&mut self, core: &mut Core<ApproxTextEngine>) {
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::Text { id, text, .. } => {
                        self.colors
                            .extend(text.spans.iter().map(|span| span.style.color));
                        self.texts.insert(id, text.text.to_string());
                    }
                    MountItem::ViewProps { id, props } => {
                        if let Some(label) = props.accessibility.label {
                            self.labels.insert(label.to_string(), id);
                        }
                    }
                    MountItem::ViewStyle { id, mut style } => {
                        if style.transition.is_some() && !style.background_color.is_transparent() {
                            self.spinners.insert(id);
                        }
                        let old = self.styles.get(&id).cloned().unwrap_or_default();
                        if let Some(restyle) =
                            nsh_core::transition::restyle(&old, &mut style, false)
                        {
                            self.motions.entry(id).or_default().restyle(restyle);
                        }
                        self.styles.insert(id, *style);
                    }
                    MountItem::Remove { id } => {
                        self.removed.insert(id);
                        self.texts.remove(&id);
                    }
                    _ => {}
                }
            }
        }
    }
}

#[test]
fn live_work_clock_advances_in_whole_seconds_without_recreating_its_spinner() {
    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let initial = clock.now();
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(760.0), Points(800.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&Root::new::<ClockFooter>(|| ()));
    let mut mounted = Mounted::default();
    mounted.collect(&mut core);
    core.run_component_tasks();
    assert_eq!(
        core.next_task_timer(),
        Some(initial + std::time::Duration::from_millis(100))
    );
    assert_eq!(mounted.spinners.len(), 3);
    let working_label =
        I18n::new(Default::default()).tr_ref(crate::i18n::SessionsMessage::SessionWorking, &[]);
    assert!(
        !mounted.texts.values().any(|text| text == &working_label),
        "working pill shows dots and elapsed time without text label"
    );
    let mut spinners = mounted.spinners.iter().copied().collect::<Vec<_>>();
    spinners.sort();
    let elapsed_node = *mounted
        .texts
        .iter()
        .find(|(_, text)| text.as_str() == "14s")
        .expect("initial elapsed")
        .0;
    for step in 1..=15 {
        clock.advance_to(initial + std::time::Duration::from_millis(step * 100));
        mounted.collect(&mut core);
        assert_eq!(
            mounted.texts[&elapsed_node],
            format!("{}s", 14 + step / 10),
            "tick {step}"
        );
        core.component_event(
            mounted.labels["publish same work"],
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        );
        mounted.collect(&mut core);
        assert_eq!(
            mounted.spinners.len(),
            3,
            "same work must keep animation owner"
        );
        core.component_event(
            mounted.labels["decoded snapshot"],
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        );
        mounted.collect(&mut core);
        assert_eq!(
            mounted.spinners.len(),
            3,
            "wire elapsed time reconstructs an instant, not a new work identity"
        );
        if step == 5 {
            core.component_event(
                mounted.labels["insert before footer"],
                nsh_core::EventKind::Press,
                &nsh_core::EventPayload::None,
            );
            mounted.collect(&mut core);
        }
        assert!(spinners.iter().all(|id| !mounted.removed.contains(id)));
    }
    // Delayed event loops catch up to real time, not a count of timer callbacks.
    clock.advance_to(initial + std::time::Duration::from_millis(4750));
    mounted.collect(&mut core);
    assert_eq!(mounted.texts[&elapsed_node], "18s");
    clock.advance_to(initial + std::time::Duration::from_millis(46_050));
    mounted.collect(&mut core);
    assert_eq!(mounted.texts[&elapsed_node], "1m 0s");
    core.component_event(
        mounted.labels["finish work"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    mounted.collect(&mut core);
    core.run_component_tasks();
    assert_eq!(
        core.next_task_timer(),
        None,
        "finished work retires its clock"
    );
}

#[test]
fn reduced_motion_keeps_a_primary_colored_readable_clock_without_spin() {
    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(320.0), Points(800.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_environment(Environment {
        reduce_motion: true,
        ..Default::default()
    });
    core.mount_root(&Root::new::<ClockFooter>(|| ()));
    let mut m = Mounted::default();
    m.collect(&mut core);
    core.run_component_tasks();
    assert!(m.spinners.is_empty());
    let primary = morino_ui_kit::design::color(ColorRole::Accent).light;
    let primary = nsh_core::Color::rgba(
        (primary >> 16) as u8,
        (primary >> 8) as u8,
        primary as u8,
        255,
    );
    assert!(
        m.colors.contains(&primary),
        "processing text uses the theme primary"
    );
    clock.advance_to(clock.now() + std::time::Duration::from_secs(1));
    m.collect(&mut core);
    assert!(m.texts.values().any(|s| s == "15s"));
}
