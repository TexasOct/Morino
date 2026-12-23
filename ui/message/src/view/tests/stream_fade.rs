//! Exercise the actual rich document binding and its task lifetime.
use std::time::{Duration, SystemTime};

use nsh_core::{MountItem, NodeId, time::Clock};

use super::*;

const PREFIX: &str = "Existing text.";
const COMPLETE: &str =
    "Existing text. This entire suffix must become visible without another source write.";

#[component]
fn FadeTranscript() -> impl IntoElement {
    let source = signal(vec![prose_row(
        848,
        1,
        PREFIX,
        MessageRole::Assistant,
        None,
    )]);
    let current = computed(move || source.get());
    let reading = Reading::new(current);
    let disclosures = signal(HashMap::new());
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .child(
            nsh_base::button()
                .accessibility_label(Some("append live".into()))
                .on_press(move || {
                    source.set(vec![prose_row(
                        848,
                        1,
                        COMPLETE,
                        MessageRole::Assistant,
                        None,
                    )]);
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("load history".into()))
                .on_press(move || {
                    source.set(vec![
                        prose_row(848, 1, COMPLETE, MessageRole::Assistant, Some(0)),
                        prose_row(
                            848,
                            2,
                            "New committed tail.",
                            MessageRole::Assistant,
                            Some(1),
                        ),
                    ]);
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("clear".into()))
                .on_press(move || {
                    source.set(Vec::new());
                }),
        )
        .child(each(
            move || current.get(),
            |row| row.id,
            move |row, _| {
                reading.message_row(row, disclosures, RowStyle::Session, copy.read_only())
            },
        ))
}

#[derive(Default)]
struct Mounted {
    labels: HashMap<String, NodeId>,
    texts: HashMap<NodeId, (String, Vec<nsh_core::Color>)>,
}

impl Mounted {
    fn collect(&mut self, core: &mut Core<ApproxTextEngine>) {
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if let Some(label) = props.accessibility.label {
                            self.labels.insert(label.to_string(), id);
                        }
                    }
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(
                            id,
                            (
                                text.text.to_string(),
                                text.spans.iter().map(|s| s.style.color).collect(),
                            ),
                        );
                    }
                    MountItem::Remove { id } => {
                        self.texts.remove(&id);
                    }
                    _ => {}
                }
            }
        }
    }

    fn press(&mut self, core: &mut Core<ApproxTextEngine>, label: &str) {
        assert!(core.component_event(
            self.labels[label],
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ));
        self.collect(core);
    }

    fn contains_full(&self, value: &str) -> bool {
        self.texts.values().any(|(text, colors)| {
            text == value && colors.iter().all(|color| color.to_f64().3 == 1.0)
        })
    }
}

fn mount() -> (Core<ApproxTextEngine>, Mounted) {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(900.0), Points(720.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&Root::new::<FadeTranscript>(|| ()));
    let mut mounted = Mounted::default();
    mounted.collect(&mut core);
    assert!(mounted.contains_full(PREFIX));
    (core, mounted)
}

#[test]
fn single_append_keeps_painting_until_opaque() {
    let clock = Clock::manual(SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let initial = clock.now();
    let (mut core, mut mounted) = mount();
    mounted.press(&mut core, "append live");
    assert!(
        !mounted.contains_full(COMPLETE),
        "live text should still animate"
    );

    for frame in 1..=100 {
        clock.advance_to(initial + Duration::from_millis(frame * 16));
        mounted.collect(&mut core);
    }

    assert!(
        mounted.contains_full(COMPLETE),
        "animation stalled: {:?}",
        mounted.texts
    );
    assert_eq!(core.next_task_timer(), None);
}

#[test]
fn committed_refresh_is_complete_on_the_first_paint() {
    let clock = Clock::manual(SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let (mut core, mut mounted) = mount();
    mounted.press(&mut core, "append live");
    mounted.press(&mut core, "load history");

    assert!(
        mounted.contains_full(COMPLETE),
        "same-key handoff must settle"
    );
    assert!(
        mounted.contains_full("New committed tail."),
        "new committed tail must not fade"
    );
    assert_eq!(core.next_task_timer(), None);
}

#[test]
fn unmounting_active_fade_cancels_timer() {
    let clock = Clock::manual(SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let (mut core, mut mounted) = mount();
    mounted.press(&mut core, "append live");
    assert!(core.next_task_timer().is_some());

    mounted.press(&mut core, "clear");
    assert_eq!(core.next_task_timer(), None);
}
