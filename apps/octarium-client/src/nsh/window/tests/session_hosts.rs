//! Headless native protocol probes: no AppKit, daemon or PTY claim.
use crate::nsh::window::feature_states;

mod custody;
mod publication;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use crate::nsh::window::{ViewState, pane::placement::ResourcePlacementId};
use nsh_core::prelude::*;
use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, Points, Size,
    element::{Root, reactive::create_root},
};
use octarium_api::{BackendId, ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::{SessionId, session::DraftMode, workspace::WorkspaceId};
use octarium_ui_sessions::window::retained_composers;
use octarium_ui_sessions::{
    composer::{
        edits::EditAck,
        port::SessionPort,
        protocol::{EditorEvent, EditorSnapshot, EventKind as EditorKind, Selection},
    },
    controller::*,
    reading::row::{RowRecord, SessionRow},
};
use octarium_ui_window::dock::tiling::LeafId;

use octarium_ui_sessions::window::{HOST_SOFT_LIMIT, HostId, SessionComposerHost as SessionHost};

#[derive(Default)]
pub(crate) struct Mailbox {
    edits: RefCell<Vec<(EditAck, String)>>,
    acks: RefCell<Vec<EditAck>>,
    drains: Cell<usize>,
    bindings: Cell<usize>,
    /// Sendability the synthetic unacknowledged publication overrode, restored
    /// by the next exact-ACK settle so the frame stays representable.
    pending_sendable: Cell<Option<bool>>,
}
impl Mailbox {
    /// The same per-frame submit -> model publication -> exact ACK ordering as
    /// the window poller, with only the worker transport replaced by this port.
    pub(crate) fn settle_editor(&self, state: &ViewState) {
        nsh_core::element::batch(|| {
            state.submit_session_hosts();
            let Some((ack, text)) = self.edits.borrow().last().cloned() else {
                return;
            };
            let next = state.model.get_untracked();
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    let row = store
                        .rows
                        .iter_mut()
                        .find(|row| row.key == ack.key)
                        .unwrap();
                    row.composer.text = text;
                    row.composer.edit_version = ack.version;
                    if let Some(sendable) = self.pending_sendable.take() {
                        store
                            .rows
                            .iter_mut()
                            .find(|row| row.key == ack.key)
                            .unwrap()
                            .composer
                            .sendable = sendable;
                    }
                });
            }
            state.publish_accepted_model(next);
            self.acks.borrow_mut().push(ack);
            state.drain_session_acknowledgements();
        });
    }

    /// Settle the latest queued edit for one host, leaving other hosts' frames
    /// untouched when a fixture has several pending editors.
    pub(crate) fn settle_editor_for(&self, state: &ViewState, key: &SessionKey) {
        nsh_core::element::batch(|| {
            let Some((ack, text)) = self
                .edits
                .borrow()
                .iter()
                .rev()
                .find(|(ack, _)| &ack.key == key)
                .cloned()
            else {
                return;
            };
            let next = state.model.get_untracked();
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    let row = store
                        .rows
                        .iter_mut()
                        .find(|row| row.key == ack.key)
                        .unwrap();
                    row.composer.text = text;
                    row.composer.edit_version = ack.version;
                    if let Some(sendable) = self.pending_sendable.take() {
                        store
                            .rows
                            .iter_mut()
                            .find(|row| row.key == ack.key)
                            .unwrap()
                            .composer
                            .sendable = sendable;
                    }
                });
            }
            state.publish_accepted_model(next);
            self.acks.borrow_mut().push(ack);
        });
    }

    /// Publish the row exactly as the mailbox does after admitting an edit but
    /// before its exact receipt arrives: the draft and its version are visible,
    /// the row is still unready, and no acknowledgment has been retired yet.
    pub(crate) fn publish_pending_editor(&self, state: &ViewState) {
        nsh_core::element::batch(|| {
            state.submit_session_hosts();
            let Some((ack, text)) = self.edits.borrow().last().cloned() else {
                return;
            };
            let next = state.model.get_untracked();
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    let row = store
                        .rows
                        .iter_mut()
                        .find(|row| row.key == ack.key)
                        .unwrap();
                    row.composer.text = text;
                    row.composer.edit_version = ack.version;
                    self.pending_sendable.set(Some(row.composer.sendable));
                    row.composer.sendable = false;
                });
            }
            state.publish_accepted_model(next);
        });
    }
}
impl SessionPort for Mailbox {
    fn edit(
        &self,
        key: SessionKey,
        slot: DraftMode,
        binding: u64,
        restoration: u64,
        text: String,
    ) -> Result<u64, String> {
        let version = self.edits.borrow().len() as u64 + 1;
        self.edits.borrow_mut().push((
            EditAck {
                key,
                slot,
                binding,
                restoration,
                version,
            },
            text,
        ));
        Ok(version)
    }
    fn take_applied_edits(&self) -> Vec<EditAck> {
        self.drains.set(self.drains.get() + 1);
        self.acks.take()
    }
    fn acknowledge_binding(&self, _: u64, _: SessionKey, _: u64, _: u64) -> Result<(), String> {
        self.bindings.set(self.bindings.get() + 1);
        Ok(())
    }
    fn send(&self, _: u64, _: SendIntent) -> Result<(), String> {
        Ok(())
    }
    fn stop_work(&self, _: u64, _: StopIntent) -> Result<(), String> {
        Ok(())
    }
    fn remove_attachment(&self, _: RemoveAttachment) -> Result<(), String> {
        Ok(())
    }
    fn discover_commands(&self, _: u64, _: DiscoveryIntent) -> Result<(), String> {
        Ok(())
    }
    fn decide(&self, _: u64, _: DecisionIntent) -> Result<(), String> {
        Ok(())
    }
    fn new_agent_session(&self, _: u64, _: AgentIntent) -> Result<(), String> {
        Ok(())
    }
    fn session_settings(&self, _: SettingsSubmission) -> Result<(), String> {
        Ok(())
    }
}

pub(crate) fn publish_fixture_model(state: &ViewState, next: crate::nsh::window::model::Model) {
    state.publish_accepted_model(next);
}

pub(crate) fn row(key: SessionKey, incarnation: u64) -> SessionRow {
    let composer = ComposerView {
        editable: true,
        binding: incarnation,
        restoration: incarnation,
        ..Default::default()
    };
    SessionRow::from_record(RowRecord {
        reading_namespace: 0,
        key,
        title: "session".into(),
        state: octarium_domain::RuntimeState::Dormant,
        revision: 1,
        generation: Some(1),
        incarnation: Some(incarnation),
        transcript: Default::default(),
        composer,
        completion: Default::default(),
        agent: Default::default(),
        session_settings: Default::default(),
        subagents: Default::default(),
        stop: Default::default(),
        queue: Default::default(),
        recovery_status: String::new(),
        permissions: vec![],
        permission_timeout: None,
        history_error: None,
    })
}

pub(crate) fn fixture_key(name: &str) -> SessionKey {
    SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("host-test").unwrap(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        },
        session: SessionId::new(name),
    }
}

pub(crate) fn add_fixture_row(state: &ViewState, key: &SessionKey) {
    state.model.update(|m| {
        m.connected = true;
        m.selected = Some(key.workspace.clone());
        m.service = Some(ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 1,
        });
    });
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            if !store.rows.iter().any(|r| &r.key == key) {
                store.rows.push(row(key.clone(), 1));
            }
        });
    }
}

pub(crate) fn fixture_session(state: &ViewState, leaf: LeafId) -> SessionHost {
    let key = fixture_key(&format!("session-{}", leaf.0));
    add_fixture_row(state, &key);
    let leaf = state.for_leaf(leaf.0);
    leaf.select_session(key);
    leaf.selected_host().unwrap()
}

pub(super) fn mounted_fixture_session(
    core: &mut Core<ApproxTextEngine>,
    leaf: LeafId,
) -> SessionHost {
    let host = run(core, move || fixture_session(&probe().state, leaf));
    core.commit();
    for _ in 0..4 {
        let adopted = host.clone();
        run(core, move || adopt(&adopted));
        core.commit();
        let host = host.clone();
        let settled = run(core, move || !host.composer.retention_pending());
        if settled {
            break;
        }
    }
    host
}

pub(super) fn mounted_session(
    core: &mut Core<ApproxTextEngine>,
    leaf: LeafId,
    key: SessionKey,
) -> SessionHost {
    let host = run(core, move || {
        add_fixture_row(&probe().state, &key);
        probe().state.for_leaf(leaf.0).select_session(key);
        probe()
            .state
            .for_leaf(leaf.0)
            .selected_host()
            .expect("newly selected session has a native body")
    });
    core.commit();
    for _ in 0..4 {
        let adopted = host.clone();
        run(core, move || adopt(&adopted));
        core.commit();
        let probe_host = host.clone();
        let settled = run(core, move || !probe_host.composer.retention_pending());
        if settled {
            break;
        }
    }
    host
}

fn event(host: &SessionHost, kind: EditorKind, text: &str, marked: bool, selection: Selection) {
    let proposal = host.composer.editor_proposal().unwrap();
    host.composer.editor_event(&EditorEvent {
        kind,
        request_id: Some(proposal.request.request_id),
        source: Some(proposal.source),
        authority_request: Some(proposal.authority_request),
        current: EditorSnapshot {
            text: text.into(),
            selection,
            editable: proposal.request.editable,
        },
        marked,
    });
}
pub(super) fn adopt(host: &SessionHost) {
    let p = host.composer.editor_proposal().unwrap();
    event(
        host,
        EditorKind::Adopted,
        &p.request.text,
        false,
        p.request.selection.unwrap_or_default(),
    );
}

type Transition = Memo<Option<octarium_i18n::message::MessageId>>;

#[derive(Clone)]
struct Probe {
    state: ViewState,
    mailbox: Rc<Mailbox>,
    size: Signal<(f32, f32)>,
    nodes: Rc<RefCell<HashMap<HostId, ElementRef>>>,
    mounts: Rc<RefCell<HashMap<HostId, usize>>>,
    cleanups: Rc<RefCell<HashMap<HostId, usize>>>,
    transitions: Rc<RefCell<HashMap<HostId, Transition>>>,
}
type Action = Box<dyn FnOnce()>;
thread_local! {
    static PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) };
    static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
    static DRIVER: Cell<Option<NodeId>> = const { Cell::new(None) };
    static ALIVE: Cell<Option<Signal<bool>>> = const { Cell::new(None) };
}
#[component]
fn Driver() -> impl IntoElement {
    let alive = signal(true);
    ALIVE.with(|s| s.set(Some(alive)));
    view()
        .w_full()
        .h_full()
        .child(
            view()
                .w(px(24.))
                .h(px(24.))
                .on_press(|| ACTION.with(|s| s.borrow_mut().take().unwrap())()),
        )
        .child(when(move || alive.get(), || Fixture::element(())))
}
#[component]
fn Fixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    let mailbox = Rc::new(Mailbox::default());
    feature_states().sessions().set_port(Some(mailbox.clone()));
    let size = signal((1600., 1000.));
    let projection = octarium_ui_window::dock::projection::projection(
        state.clone(),
        size,
        computed(|| 8.),
        240.,
    );
    let nodes = Rc::new(RefCell::new(HashMap::new()));
    let mounts = Rc::new(RefCell::new(HashMap::new()));
    let cleanups = Rc::new(RefCell::new(HashMap::new()));
    let transitions = Rc::new(RefCell::new(HashMap::new()));
    PROBE.with(|s| {
        *s.borrow_mut() = Some(Probe {
            state: state.clone(),
            mailbox,
            size,
            nodes: nodes.clone(),
            mounts: mounts.clone(),
            cleanups: cleanups.clone(),
            transitions: transitions.clone(),
        })
    });
    let placement = state.clone();
    view()
        .relative()
        .w_full()
        .h_full()
        .child(retained_composers(
            move || state.session_hosts(),
            true,
            move |host| {
                let presentation_state = placement.clone();
                let presentation_host = host.clone();
                transitions.borrow_mut().insert(
                    host.id.clone(),
                    computed(move || {
                        crate::nsh::ui::conversation::conversation_transition(
                            &presentation_state,
                            Some(&presentation_host),
                        )
                    }),
                );
                *mounts.borrow_mut().entry(host.id.clone()).or_default() += 1;
                let id = host.id.clone();
                let cleanups = cleanups.clone();
                cleanup(move || *cleanups.borrow_mut().entry(id).or_default() += 1);
                let reference = element_ref();
                nodes.borrow_mut().insert(host.id.clone(), reference);
                let proposal = host.composer.clone();
                let events = host.clone();
                let focus_host = host.clone();
                let focus_state = placement.clone();
                reference.on_focus_in(move || focus_state.focus_host(&focus_host));
                let visible_state = placement.clone();
                let id = host.id.clone();
                view()
                    .absolute()
                    .style_when(
                        move || {
                            visible_state.host_leaf(&id).is_none_or(|leaf| {
                                !projection.with(|p| p.leaves.iter().any(|(l, _)| *l == leaf))
                            })
                        },
                        |s| s.hidden(),
                    )
                    .child(
                        native(crate::nsh::native::composer::NAME)
                            .element_ref(&reference)
                            .prop("proposal", move || {
                                serde_json::to_value(proposal.editor_proposal()).unwrap()
                            })
                            .on_native_event(move |e: &NativeEvent| {
                                if events.live() {
                                    events.composer.editor_event(
                                        &serde_json::from_value::<EditorEvent>(e.data.clone())
                                            .unwrap(),
                                    );
                                }
                            }),
                    )
                    .into_element()
            },
        ))
}
fn probe() -> Probe {
    PROBE.with(|s| s.borrow().clone().unwrap())
}
fn run<T: 'static>(core: &mut Core<ApproxTextEngine>, f: impl FnOnce() -> T + 'static) -> T {
    let result = Rc::new(RefCell::new(None));
    let out = result.clone();
    ACTION.with(|s| *s.borrow_mut() = Some(Box::new(move || *out.borrow_mut() = Some(f()))));
    assert!(core.component_event(
        DRIVER.with(Cell::get).unwrap(),
        EventKind::Press,
        &EventPayload::None
    ));
    result.borrow_mut().take().unwrap()
}
fn emit(
    core: &mut Core<ApproxTextEngine>,
    host: &SessionHost,
    kind: EditorKind,
    text: &str,
    marked: bool,
    selection: Selection,
) {
    let host = host.clone();
    let text = text.to_owned();
    let (node, event) = run(core, move || {
        let proposal = host.composer.editor_proposal().unwrap();
        (
            probe().nodes.borrow()[&host.id].node().unwrap(),
            EditorEvent {
                kind,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source),
                authority_request: Some(proposal.authority_request),
                current: EditorSnapshot {
                    text,
                    selection,
                    editable: proposal.request.editable,
                },
                marked,
            },
        )
    });
    assert!(core.component_event(
        node,
        EventKind::NativeEvent,
        &EventPayload::Native {
            name: "editor".into(),
            data: serde_json::to_value(event).unwrap(),
        }
    ));
}
fn core() -> Core<ApproxTextEngine> {
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(1600.), Points(1000.)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Driver>(|| ()));
    let b = core.commit().unwrap();
    DRIVER.with(|s| {
        s.set(b.items.iter().find_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        }))
    });
    core
}
#[test]
fn retained_session_hosts_mount_once_keep_drafts_selection_and_route_current_placement() {
    retained_host_round_trip(true);
}
#[test]
fn marked_text_is_local_to_the_native_composer_that_received_it() {
    let mut core = core();
    let (left, right) = run(&mut core, || {
        let state = probe().state;
        let left = fixture_session(&state, LeafId(0));
        let right = state
            .split_leaf(octarium_ui_window::dock::tiling::Axis::Horizontal)
            .unwrap();
        (left, fixture_session(&state, right))
    });
    core.commit();
    for host in [&left, &right] {
        emit(
            &mut core,
            host,
            EditorKind::Adopted,
            "",
            false,
            Selection::default(),
        );
    }
    core.commit();
    emit(
        &mut core,
        &left,
        EditorKind::Changed,
        "字",
        true,
        Selection { anchor: 1, head: 1 },
    );
    emit(
        &mut core,
        &right,
        EditorKind::Changed,
        "independent",
        false,
        Selection {
            anchor: 11,
            head: 11,
        },
    );
    let l = left.clone();
    let r = right.clone();
    run(&mut core, move || {
        assert!(l.composer.composing().get());
        assert!(!r.composer.composing().get());
        assert_eq!(r.composer.editor_value().get(), "independent");
        assert!(probe().state.navigation_blocked());
    });
    emit(
        &mut core,
        &right,
        EditorKind::Changed,
        "候",
        true,
        Selection { anchor: 1, head: 1 },
    );
    emit(
        &mut core,
        &left,
        EditorKind::Changed,
        "字",
        false,
        Selection { anchor: 1, head: 1 },
    );
    run(&mut core, move || {
        assert!(!left.composer.composing().get());
        assert!(right.composer.composing().get());
        assert!(probe().state.navigation_blocked());
    });
}

#[test]
fn shared_ack_drain_also_settles_in_forward_reply_order() {
    retained_host_round_trip(false);
}
fn retained_host_round_trip(reverse: bool) {
    let mut core = core();
    let (a, b, right) = run(&mut core, || {
        let p = probe();
        let a = fixture_session(&p.state, LeafId(0));
        let right = p
            .state
            .split_leaf(octarium_ui_window::dock::tiling::Axis::Horizontal)
            .unwrap();
        let b = fixture_session(&p.state, right);
        (a, b, right)
    });
    core.commit();
    emit(
        &mut core,
        &a,
        EditorKind::Adopted,
        "",
        false,
        Selection::default(),
    );
    emit(
        &mut core,
        &b,
        EditorKind::Adopted,
        "",
        false,
        Selection::default(),
    );
    emit(
        &mut core,
        &a,
        EditorKind::Changed,
        "alpha",
        false,
        Selection { anchor: 1, head: 3 },
    );
    emit(
        &mut core,
        &b,
        EditorKind::Changed,
        "beta",
        false,
        Selection { anchor: 2, head: 2 },
    );
    let ac = a.clone();
    let bc = b.clone();
    let nodes = run(&mut core, move || {
        let p = probe();
        assert!(ac.composer.retention_pending());
        assert!(bc.composer.retention_pending());
        let resource = p.state.placements.with(|p| {
            p.resources
                .keys()
                .find(|r| {
                    octarium_ui_sessions::window::identity::decode_resource(&r.resource)
                        .is_some_and(|identity| identity.key == ac.id.key)
                })
                .unwrap()
                .clone()
        });
        assert!(p.state.place_resource(resource, right));
        p.state.for_leaf(0).selected.set(None);
        p.state
            .for_leaf(right.0)
            .selected
            .set(Some(ac.id.key.clone()));
        p.state.for_leaf(0).activate();
        p.nodes.borrow()[&ac.id].node().unwrap()
    });
    core.set_states(nodes, nsh_core::tailwind::state::FOCUSED);
    core.commit();
    let ac = a.clone();
    let nodes = run(&mut core, move || {
        let p = probe();
        assert_eq!(
            p.state.topology.get().active(),
            right,
            "native focus resolves current owner"
        );
        event(
            &ac,
            EditorKind::Changed,
            "alpha",
            true,
            Selection { anchor: 1, head: 3 },
        );
        let before = p.state.placements.get();
        let resource = before
            .resources
            .keys()
            .find(|r| {
                octarium_ui_sessions::window::identity::decode_resource(&r.resource)
                    .is_some_and(|identity| identity.key == ac.id.key)
            })
            .unwrap()
            .clone();
        assert!(!p.state.place_resource(resource, LeafId(0)));
        assert!(p.state.placements.get() == before);
        assert_eq!(
            p.state
                .for_leaf(0)
                .split_leaf(octarium_ui_window::dock::tiling::Axis::Vertical),
            None
        );
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows.retain(|r| r.key != ac.id.key);
            });
        }
        event(
            &ac,
            EditorKind::Changed,
            "alpha",
            false,
            Selection { anchor: 1, head: 3 },
        );
        assert_eq!(
            p.state.for_leaf(right.0).selected.get(),
            None,
            "composition end reconciles current owner"
        );
        p.state.submit_session_hosts();
        assert_eq!(p.mailbox.edits.borrow().len(), 2);
        p.nodes
            .borrow()
            .values()
            .map(|r| r.node().unwrap())
            .collect::<Vec<_>>()
    });
    core.commit();
    let ac = a.clone();
    run(&mut core, move || {
        let p = probe();
        p.state.model.update(|m| m.selected = None);
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| store.rows.clear());
        }
        p.size.set((400., 400.));
        let mut wrong = p.mailbox.edits.borrow()[0].0.clone();
        wrong.restoration += 99;
        let mut wrong_version = p.mailbox.edits.borrow()[0].0.clone();
        wrong_version.version += 99;
        p.mailbox.acks.borrow_mut().extend([wrong, wrong_version]);
        p.state.drain_session_acknowledgements();
        assert!(ac.composer.retention_pending());
        let mut acks: Vec<_> = p
            .mailbox
            .edits
            .borrow()
            .iter()
            .map(|(ack, _)| ack.clone())
            .collect();
        if reverse {
            acks.reverse();
        }
        *p.mailbox.acks.borrow_mut() = acks;
        p.state.drain_session_acknowledgements();
        assert_eq!(
            p.mailbox.drains.get(),
            2,
            "one drain per frame for both hosts"
        );
        assert_eq!(p.mounts.borrow().values().sum::<usize>(), 2);
        assert!(
            nodes
                .into_iter()
                .all(|n| p.nodes.borrow().values().any(|r| r.node() == Some(n)))
        );
        assert!(p.cleanups.borrow().is_empty());
    });
    core.commit();
    run(&mut core, || probe().size.set((1700., 1200.)));
    core.commit();
    let ac = a.clone();
    let bc = b.clone();
    run(&mut core, move || {
        assert_eq!(probe().mounts.borrow().values().sum::<usize>(), 2);
        assert!(probe().cleanups.borrow().is_empty());
        assert_eq!(ac.composer.editor_request().text, "alpha");
        assert_eq!(bc.composer.editor_request().text, "beta");
        assert_eq!(
            ac.composer.editor_request().selection,
            Some(Selection { anchor: 1, head: 3 })
        );
        assert_eq!(
            bc.composer.editor_request().selection,
            Some(Selection { anchor: 2, head: 2 })
        );
        adopt(&ac);
        adopt(&bc);
        assert!(!ac.composer.retention_pending());
        assert!(!bc.composer.retention_pending());
    });
    core.commit();
    run(&mut core, || ALIVE.with(|s| s.get().unwrap().set(false)));
    core.commit();
    assert!(!a.live());
    assert!(!b.live());
    run(&mut core, move || {
        assert!(!a.owner.is_live());
        assert!(!b.owner.is_live());
    });
    let p = probe();
    assert_eq!(p.cleanups.borrow().values().sum::<usize>(), 2);
}

#[test]
fn close_and_incarnation_cleanup_wait_for_exact_ack_and_native_revocation() {
    let mut core = core();
    let old = run(&mut core, || fixture_session(&probe().state, LeafId(0)));
    core.commit();
    let h = old.clone();
    run(&mut core, move || {
        let p = probe();
        adopt(&h);
        event(
            &h,
            EditorKind::Changed,
            "custody",
            false,
            Selection::default(),
        );
        p.state.submit_session_hosts();
        let next = p.state.model.get_untracked();
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![row(h.id.key.clone(), 2)];
            });
        }
        p.state.publish_accepted_model(next);
        assert_eq!(p.state.selected_host().unwrap().id.incarnation, Some(2));
        assert_eq!(feature_states().sessions().hosts.get().len(), 2);
        assert!(h.live());
    });
    core.commit();
    let h = old.clone();
    run(&mut core, move || {
        let p = probe();
        adopt(&h); // actual noneditable revocation adoption
        let mut wrong = p.mailbox.edits.borrow()[0].0.clone();
        wrong.key.session = SessionId::new("wrong");
        p.state.acknowledge_session_hosts(vec![wrong]);
        assert!(h.live());
        let ack = p.mailbox.edits.borrow()[0].0.clone();
        p.state.acknowledge_session_hosts(vec![ack]);
    });
    core.commit();
    let h = old.clone();
    run(&mut core, move || {
        adopt(&h);
        probe().state.collect_session_hosts();
    });
    core.commit();
    assert!(!old.live());
    let h = old.clone();
    run(&mut core, move || {
        assert!(!h.owner.is_live());
        assert!(
            probe().nodes.borrow()[&h.id].node().is_none(),
            "retired keyed native ref is disconnected"
        );
        let p = probe();
        let before = p.state.topology.get();
        p.state.focus_host(&h);
        assert_eq!(p.state.topology.get(), before);
    });
    let new = run(&mut core, || {
        let p = probe();
        let h = p.state.session_hosts()[0].clone();
        adopt(&h);
        p.state.close_session_host(&h.id.key, Some(2));
        h
    });
    core.commit();
    let h = new.clone();
    run(&mut core, move || {
        let p = probe();
        adopt(&h);
        p.state.collect_session_hosts();
        assert!(
            h.live(),
            "stale published row prevents same-incarnation resurrection"
        );
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| store.rows.clear());
        }
    });
    core.commit();
    run(&mut core, || probe().state.collect_session_hosts());
    core.commit();
    assert!(!new.live());
    let p = probe();
    assert_eq!(p.cleanups.borrow().values().sum::<usize>(), 2);
}

#[test]
fn publication_during_native_composition_defers_then_poll_recovers_with_old_custody() {
    use octarium_i18n::message::MessageId;
    let mut core = core();
    let (old, right) = run(&mut core, || {
        let p = probe();
        let old = fixture_session(&p.state, LeafId(0));
        let right = p
            .state
            .split_leaf(octarium_ui_window::dock::tiling::Axis::Horizontal)
            .unwrap();
        p.state.for_leaf(0).activate();
        (old, right)
    });
    core.commit();
    emit(
        &mut core,
        &old,
        EditorKind::Adopted,
        "",
        false,
        Selection::default(),
    );
    emit(
        &mut core,
        &old,
        EditorKind::Changed,
        "marked draft",
        true,
        Selection { anchor: 2, head: 5 },
    );
    let h = old.clone();
    run(&mut core, move || {
        let p = probe();
        p.state.submit_session_hosts();
        let before = p.state.placements.get();
        let next = p.state.model.get_untracked();
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows[0] = row(h.id.key.clone(), 7);
            });
        }
        p.state.publish_accepted_model(next);
        assert_eq!(
            p.state.session_transition(),
            Some(MessageId::SessionPreparingComposition)
        );
        assert!(p.state.selected_host().is_none());
        assert_eq!(
            p.state.host_leaf(&h.id),
            Some(LeafId(0)),
            "marked native parent remains visible"
        );
        assert!(p.state.placements.get() == before);
        assert_eq!(p.state.session_hosts().len(), 1);
        assert!(h.composer.composing().get());
        assert!(h.composer.retention_pending());
    });
    core.commit();
    emit(
        &mut core,
        &old,
        EditorKind::Changed,
        "marked draft",
        false,
        Selection { anchor: 2, head: 5 },
    );
    let h = old.clone();
    let replacement = run(&mut core, move || {
        let p = probe();
        assert!(!h.composer.composing().get());
        p.state.submit_session_hosts();
        p.state.poll_connection();
        let new = p
            .state
            .selected_host()
            .expect("poll retries after actual composition end");
        assert_eq!(new.id.incarnation, Some(7));
        assert_eq!(p.state.host_leaf(&new.id), Some(LeafId(0)));
        assert!(p.state.host_leaf(&h.id).is_none());
        assert!(h.live());
        assert!(h.composer.retention_pending());
        assert_eq!(
            p.mailbox.edits.borrow()[0].1,
            "marked draft",
            "old edit custody is not transferred"
        );
        assert_eq!(
            new.composer.editor_request().text,
            "",
            "no native text copy"
        );
        // Old callbacks remain alive for protocol settlement, not business focus.
        p.state.topology.update(|tree| {
            tree.focus(right);
        });
        p.state.focus_host(&h);
        assert_eq!(p.state.topology.with(|tree| tree.active()), right);
        let mut wrong = p.mailbox.edits.borrow()[0].0.clone();
        wrong.version += 1;
        p.state.acknowledge_session_hosts(vec![wrong]);
        assert!(h.composer.retention_pending());
        let exact = p.mailbox.edits.borrow()[0].0.clone();
        p.state.acknowledge_session_hosts(vec![exact]);
        new
    });
    core.commit();
    let h = old.clone();
    run(&mut core, move || {
        adopt(&h); // exact old handoff, not a replacement-host event
        probe().state.poll_connection();
    });
    core.commit();
    run(&mut core, move || {
        assert!(!old.live());
        assert!(probe().nodes.borrow()[&old.id].node().is_none());
        assert_eq!(probe().state.selected_host().unwrap().id, replacement.id);
    });
}

#[test]
fn conversation_preparing_copy_is_scoped_to_current_owner_and_logical_session() {
    use octarium_i18n::message::MessageId;

    use crate::nsh::{ui::conversation::conversation_transition, window::pane::projection::Pane};
    for a_in_right in [false, true] {
        let mut core = core();
        let (a, b, owner, parked) = run(&mut core, move || {
            let p = probe();
            let left = fixture_session(&p.state, LeafId(0));
            let right = p
                .state
                .split_leaf(octarium_ui_window::dock::tiling::Axis::Horizontal)
                .unwrap();
            let right_host = fixture_session(&p.state, right);
            let (a, b, owner) = if a_in_right {
                (right_host, left, right)
            } else {
                (left, right_host, LeafId(0))
            };
            let mut other = a.id.key.clone();
            other.session = SessionId::new("parked-at-same-owner");
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    store.rows.push(row(other.clone(), 1));
                });
            }
            let leaf = p.state.for_leaf(owner.0);
            leaf.select_session(other);
            let parked = leaf.selected_host().unwrap();
            leaf.select_session(a.id.key.clone());
            (a, b, owner, parked)
        });
        core.commit();
        let ac = a.clone();
        let bc = b.clone();
        let (a_node, b_node, revisions) = run(&mut core, move || {
            let p = probe();
            let revisions = [
                p.state.for_leaf(0).selection_revision.get(),
                p.state.for_leaf(1).selection_revision.get(),
            ];
            let nodes = (
                p.nodes.borrow()[&ac.id].node(),
                p.nodes.borrow()[&bc.id].node(),
            );
            let leaf = p.state.for_leaf(owner.0);
            Pane::new(&leaf).close_with(
                &octarium_ui_sessions::window::identity::item(&ac.id.key.clone()),
                crate::nsh::window::closing::CloseKind::Confirm(Default::default()),
            );
            let next = p.state.model.get_untracked();
            if let Some(signal) = feature_states().sessions_store() {
                signal.update(|store| {
                    *store
                        .rows
                        .iter_mut()
                        .find(|row| row.key == ac.id.key)
                        .unwrap() = row(ac.id.key.clone(), 7);
                });
            }
            p.state.publish_accepted_model(next);
            assert_eq!(
                conversation_transition(&leaf, None),
                Some(MessageId::SessionPreparingClose),
                "hostless fallback stays leaf-local"
            );
            (nodes.0, nodes.1, revisions)
        });
        core.commit();
        let ac = a.clone();
        let bc = b.clone();
        run(&mut core, move || {
            let p = probe();
            assert_eq!(
                p.transitions.borrow()[&bc.id].get(),
                None,
                "healthy retained conversation must not inherit another leaf's preparing copy"
            );
            assert_eq!(
                p.transitions.borrow()[&parked.id].get(),
                None,
                "same owner but different logical conversation cannot inherit preparing copy"
            );
            assert_eq!(
                p.transitions.borrow()[&ac.id].get(),
                None,
                "non-composing stale host is hidden, not another presentation owner"
            );
            let id = p.state.closes.with(|q| q.requests[0].id);
            Pane::new(&p.state.for_leaf(owner.0)).cancel_close(id);
            p.state.poll_connection();
            assert_eq!(
                p.state.for_leaf(owner.0).selected.get(),
                Some(ac.id.key.clone())
            );
        });
        core.commit();
        run(&mut core, move || {
            let p = probe();
            let new = p.state.for_leaf(owner.0).selected_host().unwrap();
            assert_eq!(new.id.incarnation, Some(7));
            assert_eq!(p.transitions.borrow()[&new.id].get(), None);
            assert_eq!(p.transitions.borrow()[&b.id].get(), None);
            assert_eq!(p.nodes.borrow()[&a.id].node(), a_node);
            assert_eq!(p.nodes.borrow()[&b.id].node(), b_node);
            assert_eq!(p.mounts.borrow()[&a.id], 1);
            assert_eq!(p.mounts.borrow()[&b.id], 1);
            assert_eq!(p.mounts.borrow()[&new.id], 1);
            assert_eq!(
                [
                    p.state.for_leaf(0).selection_revision.get(),
                    p.state.for_leaf(1).selection_revision.get()
                ],
                revisions
            );
        });
    }
}

#[test]
fn conversation_preparing_copy_follows_moved_host_and_real_composition() {
    use octarium_i18n::message::MessageId;

    use crate::nsh::ui::conversation::conversation_transition;
    let mut core = core();
    let (a, b, right) = run(&mut core, || {
        let p = probe();
        let a = fixture_session(&p.state, LeafId(0));
        let right = p
            .state
            .split_leaf(octarium_ui_window::dock::tiling::Axis::Horizontal)
            .unwrap();
        let b = fixture_session(&p.state, right);
        (a, b, right)
    });
    core.commit();
    emit(
        &mut core,
        &a,
        EditorKind::Adopted,
        "",
        false,
        Selection::default(),
    );
    emit(
        &mut core,
        &b,
        EditorKind::Adopted,
        "",
        false,
        Selection::default(),
    );
    let ac = a.clone();
    let bc = b.clone();
    let nodes = run(&mut core, move || {
        let p = probe();
        let a_resource = p.state.placements.with(|p| {
            p.resources
                .keys()
                .find(|r| {
                    octarium_ui_sessions::window::identity::decode_resource(&r.resource)
                        .is_some_and(|identity| identity.key == ac.id.key)
                })
                .unwrap()
                .clone()
        });
        let b_resource = p.state.placements.with(|p| {
            p.resources
                .keys()
                .find(|r| {
                    octarium_ui_sessions::window::identity::decode_resource(&r.resource)
                        .is_some_and(|identity| identity.key == bc.id.key)
                })
                .unwrap()
                .clone()
        });
        assert!(p.state.place_resource(a_resource, right));
        assert!(p.state.place_resource(b_resource, LeafId(0)));
        p.state
            .for_leaf(right.0)
            .selected
            .set(Some(ac.id.key.clone()));
        p.state.for_leaf(0).selected.set(Some(bc.id.key.clone()));
        (
            p.nodes.borrow()[&ac.id].node(),
            p.nodes.borrow()[&bc.id].node(),
        )
    });
    core.commit();
    emit(
        &mut core,
        &a,
        EditorKind::Changed,
        "marked in moved A",
        true,
        Selection { anchor: 1, head: 4 },
    );
    let ac = a.clone();
    let revisions = run(&mut core, move || {
        let p = probe();
        assert_eq!(p.state.host_leaf(&ac.id), Some(right));
        let revisions = [
            p.state.for_leaf(0).selection_revision.get(),
            p.state.for_leaf(right.0).selection_revision.get(),
        ];
        let next = p.state.model.get_untracked();
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                *store
                    .rows
                    .iter_mut()
                    .find(|row| row.key == ac.id.key)
                    .unwrap() = row(ac.id.key.clone(), 7);
            });
        }
        p.state.publish_accepted_model(next);
        revisions
    });
    core.commit();
    let ac = a.clone();
    let bc = b.clone();
    run(&mut core, move || {
        let p = probe();
        assert_eq!(
            p.transitions.borrow()[&ac.id].get(),
            Some(MessageId::SessionPreparingComposition),
            "retained memo follows current non-default owner, not initial leaf"
        );
        assert_eq!(p.transitions.borrow()[&bc.id].get(), None);
        assert_eq!(conversation_transition(&p.state.for_leaf(0), None), None);
        assert_eq!(
            conversation_transition(&p.state.for_leaf(right.0), None),
            Some(MessageId::SessionPreparingComposition)
        );
        assert_eq!(
            p.state.host_leaf(&ac.id),
            Some(right),
            "old genuine composition stays visible in place"
        );
        assert_eq!(p.nodes.borrow()[&ac.id].node(), nodes.0);
        assert_eq!(p.nodes.borrow()[&bc.id].node(), nodes.1);
    });
    emit(
        &mut core,
        &a,
        EditorKind::Changed,
        "marked in moved A",
        false,
        Selection { anchor: 1, head: 4 },
    );
    let ac = a.clone();
    run(&mut core, move || {
        let p = probe();
        p.state.poll_connection();
        assert_eq!(p.state.for_leaf(right.0).selected.get(), Some(ac.id.key));
    });
    core.commit();
    run(&mut core, move || {
        let p = probe();
        let new = p.state.for_leaf(right.0).selected_host().unwrap();
        assert_eq!(new.id.incarnation, Some(7));
        assert_eq!(p.transitions.borrow()[&new.id].get(), None);
        assert_eq!(p.transitions.borrow()[&a.id].get(), None);
        assert_eq!(p.transitions.borrow()[&b.id].get(), None);
        assert_eq!(p.nodes.borrow()[&a.id].node(), nodes.0);
        assert_eq!(p.nodes.borrow()[&b.id].node(), nodes.1);
        assert_eq!(p.mounts.borrow()[&a.id], 1);
        assert_eq!(p.mounts.borrow()[&b.id], 1);
        assert_eq!(p.mounts.borrow()[&new.id], 1);
        assert_eq!(
            [
                p.state.for_leaf(0).selection_revision.get(),
                p.state.for_leaf(right.0).selection_revision.get()
            ],
            revisions
        );
    });
}

#[test]
fn retained_projection_tracks_publication_retirement_and_error_bridge() {
    use octarium_ui_sessions::composer::state::ComposerModel;

    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(ViewState::fixture_unavailable);
    let host = fixture_session(&state, LeafId(0));
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            store.watermarks.permission = 31;
            store.rows[0].revision = 12;
            store.rows[0].composer.text = "new draft".into();
        });
    }
    state.model.update(|model| {
        model.request = 53;
        model.service.as_mut().unwrap().epoch = 9;
    });
    host.model.with(|projection| {
        assert_eq!(projection.request(), 53);
        assert_eq!(projection.permission_submission(), 31);
        assert_eq!(projection.service().unwrap().epoch, 9);
        assert_eq!(projection.sessions.len(), 1);
        assert_eq!(projection.sessions[0].revision, 12);
        assert_eq!(projection.sessions[0].composer.text, "new draft");
    });
    host.model
        .update(|model| model.set_error("local refusal".into()));
    assert_eq!(
        state.model.with(|model| model.error.clone()).as_deref(),
        Some("local refusal")
    );

    // Empty publications must not unsubscribe the retirement dependency.
    let saved = feature_states()
        .sessions_store()
        .map(octarium_ui_sessions::store::rows)
        .unwrap_or_default()[0]
        .clone();
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| store.rows.clear());
    }
    assert!(host.model.with(|projection| projection.sessions.is_empty()));
    host.retired.set(true);
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| store.rows.push(saved));
    }
    assert!(host.model.with(|projection| projection.sessions.is_empty()));
    assert!(host.composer.current().get().is_none());
    owner.dispose();
}
