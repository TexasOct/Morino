//! Public Core responder negotiation; native AppKit hit-testing is a separate gate.
use crate::nsh::window::feature_states;
use std::{
    collections::HashMap,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
};

use nsh_core::{
    ApproxTextEngine, Command, Core, EventKind, EventPayload, MountItem, NodeId, PointerType,
    ROOT_ID, TouchEvent, TouchPhase, TouchPoint, element::Root,
};

use crate::nsh::window::{drag::gesture::*, pane::projection::Pane};

type EngineAction = Box<dyn FnOnce(ViewState)>;

thread_local! {
    static ACTION: RefCell<Option<EngineAction>> = const { RefCell::new(None) };
}

#[component]
fn GestureFixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    let tab_state = state.clone();
    let root = element_ref();
    let topology = state.topology;
    let size = signal((1600.0, 1200.0));
    let projection = computed(move || {
        topology.with(|t| t.display(1600.0, 1200.0, 6.0, dimension::SPLIT_PANE_MIN))
    });
    let gap = computed(|| 6.0);
    let action_state = state.clone();
    let grip_state = state.clone();
    let has_second = state.model;
    let second = state.clone();
    view()
        .w(px(1800.0))
        .h(px(1400.0))
        .relative()
        .child(
            view()
                .absolute()
                .left(px(100.0))
                .top(px(80.0))
                .w(px(1600.0))
                .h(px(1200.0))
                .element_ref(&root)
                .child(tab(
                    state.clone(),
                    computed(|| true),
                    move || {
                        octarium_ui_sessions::window::identity::item(
                            &feature_states()
                                .sessions_store()
                                .map(octarium_ui_sessions::store::rows)
                                .unwrap_or_default()[0]
                                .key
                                .clone(),
                        )
                    },
                    nsh_base::button()
                        .w(px(200.0))
                        .h(px(38.0))
                        .accessibility_label("drag tab"),
                ))
                .child(pane_grip(
                    grip_state,
                    nsh_base::button()
                        .w(px(38.0))
                        .h(px(38.0))
                        .accessibility_label("drag pane"),
                ))
                .child(
                    nsh_base::button()
                        .w(px(38.0))
                        .h(px(38.0))
                        .accessibility_label("sibling close"),
                )
                .child(when(
                    {
                        let stores = feature_states().sessions_store();
                        move || {
                            stores
                                .map(octarium_ui_sessions::store::len)
                                .unwrap_or_default()
                                > 1
                        }
                    },
                    {
                        let stores = feature_states().sessions_store();
                        move || {
                            let item = octarium_ui_sessions::window::identity::item(
                                &stores
                                    .map(octarium_ui_sessions::store::rows)
                                    .unwrap_or_default()[1]
                                    .key
                                    .clone(),
                            );
                            let span = element_ref();
                            second.dock_drag.register_tab(LeafId(0), item, span);
                            view()
                                .absolute()
                                .left(px(240.0))
                                .top(px(0.0))
                                .w(px(160.0))
                                .h(px(dimension::PANE_HEADER))
                                .element_ref(&span)
                        }
                    },
                ))
                .child(crate::nsh::window::drag::gesture::overlay(
                    state,
                    root,
                    projection,
                    gap,
                    size.read_only(),
                )),
        )
        .child(view().label("engine action").on_press(move || {
            ACTION.with(|a| {
                if let Some(action) = a.borrow_mut().take() {
                    action(action_state.clone());
                }
            });
        }))
}

struct Mounted {
    core: Core<ApproxTextEngine>,
    labels: HashMap<String, NodeId>,
    parents: HashMap<NodeId, NodeId>,
    timestamp: f64,
}
impl Mounted {
    fn new() -> Self {
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(1800.0), Points(1400.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<GestureFixture>(|| ()));
        let mut this = Self {
            core,
            labels: HashMap::new(),
            parents: HashMap::new(),
            timestamp: 0.0,
        };
        this.settle();
        this.engine(|state| {
            crate::nsh::window::drag::tests::populate(state);
        });
        this.settle();
        this
    }
    fn record(&mut self, batch: Vec<MountItem>) -> Vec<(NodeId, bool)> {
        let mut claims = Vec::new();
        for item in batch {
            match item {
                MountItem::Insert { parent, child, .. } => {
                    self.parents.insert(child, parent);
                }
                MountItem::ViewProps { id, props } => {
                    if let Some(label) = props.accessibility.label {
                        self.labels.insert(label.to_string(), id);
                    }
                }
                MountItem::Command {
                    id,
                    command: Command::SetJsResponder { block },
                } => claims.push((id, block)),
                _ => (),
            }
        }
        claims
    }
    fn commit(&mut self) -> Vec<(NodeId, bool)> {
        let items = self
            .core
            .commit()
            .map_or_else(Vec::new, |batch| batch.items);
        self.record(items)
    }
    fn settle(&mut self) {
        for _ in 0..8 {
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
                    _ => (),
                }
            }
            self.core.run_component_tasks();
            self.commit();
        }
    }
    fn engine(&mut self, action: impl FnOnce(ViewState) + 'static) {
        // Core catches listener panics; propagate assertions to the Rust test.
        let result = Rc::new(RefCell::new(None));
        let output = result.clone();
        ACTION.with(|a| {
            *a.borrow_mut() = Some(Box::new(move |state| {
                *output.borrow_mut() = Some(catch_unwind(AssertUnwindSafe(|| action(state))));
            }));
        });
        let id = self.labels["engine action"];
        assert!(
            self.core
                .component_event(id, EventKind::Press, &EventPayload::None)
        );
        if let Err(panic) = result
            .borrow_mut()
            .take()
            .expect("engine action not invoked")
        {
            resume_unwind(panic);
        }
    }
    fn touch(&mut self, label: &str, phase: TouchPhase, page: (f32, f32)) {
        let target = self.labels[label];
        let wrapper = self.parents[&target];
        self.timestamp += 16.0;
        let event = TouchEvent {
            phase,
            timestamp: self.timestamp,
            activated: None,
            modifiers: Default::default(),
            points: vec![TouchPoint {
                id: 7,
                target,
                path: if phase == TouchPhase::Start {
                    vec![wrapper]
                } else {
                    Vec::new()
                },
                page: Point::new(Points(page.0), Points(page.1)),
                location: Point::new(Points(10.0), Points(10.0)),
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
        };
        // Root touch dispatch deliberately returns false after negotiating the
        // responder, allowing the platform to observe the same touch stream.
        self.core.component_event(
            ROOT_ID,
            EventKind::Touch,
            &EventPayload::Touch(Box::new(event)),
        );
    }
}

#[test]
fn native_move_claim_keeps_latest_page_position_until_async_measurement_and_release() {
    let mut mounted = Mounted::new();
    mounted.touch("drag tab", TouchPhase::Start, (150.0, 95.0));
    mounted.touch("drag tab", TouchPhase::Move, (152.0, 96.0));
    assert!(
        mounted.commit().is_empty(),
        "sub-threshold movement must not claim"
    );
    mounted.touch("drag tab", TouchPhase::Move, (160.0, 100.0));
    // Do not commit: the production root measurement remains pending. Only
    // the release lands at the split edge; the last move was in the centre.
    mounted.touch("drag tab", TouchPhase::Move, (900.0, 680.0));
    mounted.touch("drag tab", TouchPhase::End, (1699.0, 680.0));
    let claims = mounted.commit();
    assert!(claims.iter().any(|(_, block)| *block));
    mounted.settle();
    mounted.engine(|state| {
        assert_eq!(state.topology.get().leaves(), vec![LeafId(0), LeafId(1)]);
        let destination = Pane::new(&state.for_leaf(1)).items().get();
        assert_eq!(destination.len(), 1);
        assert!(
            octarium_ui_sessions::window::identity::key(&destination[0])
                .is_some_and(|key| key.session.to_string() == "a")
        );
        assert!(!state.dock_drag.gesture.active().get());
    });
}

#[test]
fn cancelled_pending_measurement_cannot_later_create_a_pane() {
    let mut mounted = Mounted::new();
    mounted.touch("drag tab", TouchPhase::Start, (150.0, 95.0));
    mounted.touch("drag tab", TouchPhase::Move, (1699.0, 680.0));
    mounted.touch("drag tab", TouchPhase::Cancel, (1699.0, 680.0));
    mounted.settle();
    mounted.engine(|state| {
        assert_eq!(state.topology.get().leaves(), vec![LeafId(0)]);
        assert!(!state.dock_drag.gesture.active().get());
        assert!(state.dock_drag.gesture.preview().get().is_none());
    });
}

#[test]
fn sibling_close_has_no_drag_responder() {
    let mut mounted = Mounted::new();
    mounted.touch("sibling close", TouchPhase::Start, (120.0, 175.0));
    mounted.touch("sibling close", TouchPhase::Move, (1699.0, 680.0));
    assert!(mounted.commit().is_empty());
    mounted.touch("sibling close", TouchPhase::End, (1699.0, 680.0));
    mounted.settle();
    mounted.engine(|state| {
        assert_eq!(state.topology.get().leaves(), vec![LeafId(0)]);
        assert!(!state.dock_drag.gesture.active().get());
    });
}

#[test]
fn composition_cancels_pending_release_even_if_it_ends_before_measurement() {
    let mut mounted = Mounted::new();
    mounted.touch("drag tab", TouchPhase::Start, (150.0, 95.0));
    mounted.touch("drag tab", TouchPhase::Move, (1699.0, 680.0));
    mounted.touch("drag tab", TouchPhase::End, (1699.0, 680.0));
    mounted.engine(|_state| feature_states().files().window().composing.set(true));
    mounted.engine(|_state| feature_states().files().window().composing.set(false));
    mounted.settle();
    mounted.engine(|state| {
        assert_eq!(state.topology.get().leaves(), vec![LeafId(0)]);
        assert!(!state.dock_drag.gesture.active().get());
        assert!(state.dock_drag.gesture.preview().get().is_none());
    });
}

#[test]
fn measured_header_marker_and_commit_use_the_same_drop_slot() {
    let mut mounted = Mounted::new();
    mounted.touch("drag tab", TouchPhase::Start, (150.0, 95.0));
    // B spans page x=340..500. Drop on its right half.
    mounted.touch("drag tab", TouchPhase::Move, (470.0, 95.0));
    mounted.settle();
    mounted.engine(|state| {
        let preview = state
            .dock_drag
            .gesture
            .preview()
            .get()
            .expect("header preview");
        assert_eq!(preview.target, LeafId(0));
        assert_eq!(preview.edge, None);
        assert_eq!(preview.index, Some(2));
        assert_eq!(preview.rect.x, 400.0);
    });
    mounted.touch("drag tab", TouchPhase::End, (470.0, 95.0));
    mounted.settle();
    mounted.engine(|state| {
        assert_eq!(state.topology.get().leaves(), vec![LeafId(0)]);
        let rows = feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::rows)
            .unwrap_or_default();
        let expected =
            [1, 0].map(|i| octarium_ui_sessions::window::identity::item(&rows[i].key.clone()));
        assert_eq!(Pane::new(&state).items().get(), expected);
        assert!(state.dock_drag.gesture.preview().get().is_none());
    });
}
