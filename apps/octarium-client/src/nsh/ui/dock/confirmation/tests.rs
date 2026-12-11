use crate::nsh::window::feature_states;
use std::collections::HashMap;

use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, ViewKind, element::Root,
};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_window::dock::tiling::LeafId;

use crate::nsh::{
    ui::dock::confirmation::*,
    window::closing::{CloseCapture, CloseQueue},
};

thread_local! { static STATE: RefCell<Option<ViewState>> = const { RefCell::new(None) }; }
#[component]
fn Fixture() -> impl IntoElement {
    let state = ViewState::fixture_unavailable();
    assert_eq!(
        state.split_leaf(octarium_ui_window::dock::tiling::Axis::Horizontal),
        Some(LeafId(1))
    );
    let capture = CloseCapture {
        leaf: LeafId(0),
        workspace: None,
        request: 0,
        service: None,
        resources: vec![],
        background: vec![],
        whole_leaf: true,
    };
    state.closes.update(|q| {
        q.request(capture.leaf.0 as u64, capture.clone(), Default::default());
        let mut second = capture;
        second.leaf = LeafId(1);
        q.request(second.leaf.0 as u64, second, Default::default());
    });
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    STATE.with(|s| *s.borrow_mut() = Some(state.clone()));
    let assert_state = state.clone();
    let pending_state = state.clone();
    let confirming_state = state.clone();
    view()
        .relative()
        .w_full()
        .h_full()
        .child(close(state.clone(), copy.read_only()))
        .child(
            nsh_base::button()
                .accessibility_label("Assert retained queue")
                .on_press(move || {
                    assert_eq!(assert_state.closes.with_untracked(|q| q.requests.len()), 2)
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Assert one retained request")
                .on_press(move || {
                    STATE.with(|s| {
                        assert_eq!(
                            s.borrow()
                                .as_ref()
                                .unwrap()
                                .closes
                                .with_untracked(|q| q.requests.len()),
                            1
                        );
                    });
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Pending fixture")
                .on_press(move || {
                    pending_state
                        .closes
                        .update(|q| q.requests.last_mut().unwrap().phase = ClosePhase::Pending);
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Confirming fixture")
                .on_press(move || {
                    confirming_state
                        .closes
                        .update(|q| q.requests.last_mut().unwrap().phase = ClosePhase::Confirming);
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Unknown fixture")
                .on_press(move || {
                    state.closes.update(|q| {
                        let r = q.requests.last_mut().unwrap();
                        r.phase = ClosePhase::Unknown("lost reply".into());
                    })
                }),
        )
}
#[test]
fn mounted_queue_presents_one_native_dialog_and_pending_unknown_cannot_cancel() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(600.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Fixture>(|| ()));
    let mut dialogs = HashMap::<NodeId, bool>::new();
    let mut backdrop = None;
    let mut unknown = None;
    let mut assert_queue = None;
    let mut pending = None;
    let mut confirming = None;
    let mut assert_one = None;
    for item in core.commit().unwrap().items {
        match item {
            MountItem::Create {
                kind: ViewKind::Modal,
                ..
            } => {
                panic!(
                    "close confirmation must mount inline in desktop::window(), not as ViewKind::Modal"
                );
            }
            MountItem::ViewProps { id, props }
                if props.test_id.as_deref() == Some("global-close-dialog") =>
            {
                dialogs.insert(id, true);
            }
            MountItem::ViewProps { id, props }
                if props.test_id.as_deref() == Some("global-close-dialog-backdrop") =>
            {
                backdrop = Some(id);
            }
            MountItem::ViewProps { id, props }
                if props.accessibility.label.as_deref() == Some("Unknown fixture") =>
            {
                unknown = Some(id)
            }
            MountItem::ViewProps { id, props }
                if props.accessibility.label.as_deref() == Some("Assert retained queue") =>
            {
                assert_queue = Some(id)
            }
            MountItem::ViewProps { id, props } => match props.accessibility.label.as_deref() {
                Some("Pending fixture") => pending = Some(id),
                Some("Confirming fixture") => confirming = Some(id),
                Some("Assert one retained request") => assert_one = Some(id),
                _ => {}
            },
            _ => {}
        }
    }
    assert_eq!(
        dialogs.len(),
        1,
        "a queue is not a collection of fullscreen sheets"
    );
    let dialog = *dialogs.keys().next().unwrap();
    let backdrop = backdrop.expect("close dialog backdrop");
    let bounds = core.measure(dialog).expect("close dialog bounds");
    assert_eq!(
        bounds.frame.size,
        nsh_core::Size::new(Points(800.0), Points(600.0))
    );
    assert!(core.component_event(pending.unwrap(), EventKind::Press, &EventPayload::None));
    core.commit().unwrap();
    assert!(core.component_event(backdrop, EventKind::Press, &EventPayload::None));
    core.commit();
    assert!(core.component_event(assert_queue.unwrap(), EventKind::Press, &EventPayload::None));
    core.commit();
    assert!(core.component_event(unknown.unwrap(), EventKind::Press, &EventPayload::None));
    core.commit().unwrap();
    assert!(core.component_event(backdrop, EventKind::Press, &EventPayload::None));
    core.commit();
    assert!(core.component_event(assert_queue.unwrap(), EventKind::Press, &EventPayload::None));
    core.commit();
    assert!(core.component_event(confirming.unwrap(), EventKind::Press, &EventPayload::None));
    core.commit();
    assert!(core.component_event(backdrop, EventKind::Press, &EventPayload::None));
    core.commit();
    // The presenter immediately replaces the cancelled top decision with the
    // remaining one. Assert custody, not a particular native-node reuse policy.
    assert!(core.component_event(assert_one.unwrap(), EventKind::Press, &EventPayload::None));
    core.commit();
}
#[component]
fn SilentCloseFixture() -> impl IntoElement {
    use crate::nsh::window::{
        pane::projection::Pane,
        tests::session_hosts::{add_fixture_row, fixture_key},
    };

    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    let key = fixture_key("idle-session");
    add_fixture_row(&state, &key);
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            store.rows[0].state = octarium_domain::RuntimeState::Idle;
        });
    }
    let leaf = state.for_leaf(0);
    leaf.select_session(key.clone());
    let pane = Pane::new(&leaf);
    let tab = octarium_ui_sessions::window::identity::item(&key);
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    let close_pane = pane.clone();
    let close_tab = tab.clone();
    let stage = signal(0_u8);
    view()
        .relative()
        .w_full()
        .h_full()
        .child(close(state.clone(), copy.read_only()))
        .child(text(move || format!("stage {}", stage.get())))
        .child(
            nsh_base::button()
                .accessibility_label("Close idle tab")
                .on_press(move || {
                    assert!(close_pane.items().get().contains(&close_tab));
                    let prior = state.closes.with_untracked(|q| q.requests.first().cloned());
                    close_pane.close(&close_tab);
                    state.closes.with_untracked(|q| {
                        let [request] = q.requests.as_slice() else {
                            panic!("expected one retained close request");
                        };
                        assert_eq!(request.phase, ClosePhase::Pending);
                        if let Some(prior) = prior {
                            assert_eq!(request, &prior, "another click must not readmit the close");
                        }
                    });
                    assert!(close_pane.items().get().contains(&close_tab));
                    assert!(!state.close_confirmation_open());
                    stage.update(|n| *n += 1);
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Settle idle tab")
                .on_press(move || {
                    let request = leaf.closes.with_untracked(|q| q.requests[0].clone());
                    let mut stale = request.capture.clone();
                    stale.request += 1;
                    assert!(!pane.resolve_close(request.id, &stale));
                    assert!(pane.items().get().contains(&tab));
                    assert!(pane.resolve_close(request.id, &request.capture));
                    assert!(!pane.items().get().contains(&tab));
                    assert!(leaf.closes.with_untracked(|q| q.requests.is_empty()));
                    stage.update(|n| *n += 1);
                }),
        )
}

#[test]
fn mounted_idle_tab_stays_silent_until_exact_receipt_settles() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(600.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SilentCloseFixture>(|| ()));
    let assert_no_dialog = |item: &MountItem| {
        if let MountItem::ViewProps { props, .. } = item {
            assert!(!matches!(
                props.test_id.as_deref(),
                Some("global-close-dialog" | "global-close-dialog-backdrop")
            ));
        }
    };
    let mut buttons = HashMap::new();
    for item in core.commit().unwrap().items {
        assert_no_dialog(&item);
        if let MountItem::ViewProps { id, props } = item
            && let Some(label) = props.accessibility.label
        {
            buttons.insert(label.to_string(), id);
        }
    }
    for (index, action) in ["Close idle tab", "Close idle tab", "Settle idle tab"]
        .into_iter()
        .enumerate()
    {
        assert!(core.component_event(buttons[action], EventKind::Press, &EventPayload::None));
        let stage = format!("stage {}", index + 1);
        let items = core
            .commit()
            .expect("probe should publish its completed stage")
            .items;
        assert!(
            items
                .iter()
                .any(|item| matches!(item, MountItem::Text { text, .. } if text.text == stage))
        );
        for item in &items {
            assert_no_dialog(item);
        }
    }
}

// This exercises the public terminal projection and the production global
// presenter. The PTY is in-memory only; no native surface or daemon is opened.
#[derive(Default)]
struct TerminalGate {
    result: std::sync::Mutex<Option<Result<(), String>>>,
    wake: std::sync::Condvar,
    calls: std::sync::atomic::AtomicUsize,
}
impl TerminalGate {
    fn release(&self) {
        *self.result.lock().unwrap() = Some(Ok(()));
        self.wake.notify_all();
    }
}
struct TerminalPty(std::sync::Arc<TerminalGate>);
impl octarium_ui_terminal::pty::Pty for TerminalPty {
    fn id(&self) -> u64 {
        42
    }
    fn mapped_cursor(&self) -> u64 {
        0
    }
    fn read(&self, cursor: u64) -> Result<octarium_ui_terminal::pty::PtyRead, String> {
        Ok(octarium_ui_terminal::pty::PtyRead {
            bytes: vec![],
            next: cursor,
            gap: false,
            replay_prelude: vec![],
            status: octarium_ui_terminal::pty::PtyStatus::Running,
            program_status: None,
            agent: None,
        })
    }
    fn write(&self, _: &[u8]) -> Result<(), String> {
        Ok(())
    }
    fn resize(&self, _: octarium_ui_terminal::runtime::TerminalSize) -> Result<(), String> {
        Ok(())
    }
    fn close(&self) -> Result<(), String> {
        self.0
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let result = self.0.result.lock().unwrap();
        let (result, timeout) = self
            .0
            .wake
            .wait_timeout_while(result, std::time::Duration::from_secs(40), |r| r.is_none())
            .unwrap();
        assert!(
            !timeout.timed_out(),
            "terminal presenter must release the test PTY"
        );
        result.clone().unwrap()
    }
}
struct TerminalOpen(std::sync::Arc<TerminalGate>);
impl octarium_ui_terminal::pty::PtyOpen for TerminalOpen {
    fn open_terminal(
        &self,
        _: octarium_ui_terminal::runtime::TerminalSize,
        _: &octarium_domain::workspace::WorkspaceTerminalId,
    ) -> Result<Box<dyn octarium_ui_terminal::pty::Pty>, String> {
        Ok(Box::new(TerminalPty(self.0.clone())))
    }
    fn attach(&self, _: u64) -> Result<Box<dyn octarium_ui_terminal::pty::Pty>, String> {
        Ok(Box::new(TerminalPty(self.0.clone())))
    }
}
#[derive(Clone)]
struct TerminalSeed {
    controller: octarium_ui_terminal::controller::TerminalController,
    scope: octarium_ui_terminal::controller::TerminalScope,
    opener: octarium_ui_terminal::pty::PtyOpener,
}
thread_local! {
    static TERMINAL_SEED: RefCell<Option<TerminalSeed>> = const { RefCell::new(None) };
    // Core isolates callback panics; the outer test must observe completed
    // assertions rather than treating event admission as assertion success.
    static TERMINAL_CHECKS: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static TERMINAL_READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TERMINAL_BODY_BUILT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
#[component]
fn TerminalFixture() -> impl IntoElement {
    terminal_fixture_content()
}
#[cfg(all(target_os = "macos", feature = "gpui"))]
#[component]
fn GpuiTerminalFixture() -> impl IntoElement {
    crate::nsh::framework::gpui::presentation::install(Default::default());
    terminal_fixture_content()
}
fn terminal_fixture_content() -> impl IntoElement {
    use octarium_ui_terminal::view::{
        TerminalClosePhase, TerminalLeaf, terminal_actions, terminal_body, terminal_tab_state,
    };
    let seed = TERMINAL_SEED.with(|s| s.borrow().clone().unwrap());
    let workspace = seed.scope.workspace().clone();
    let state = ViewState::fixture_unavailable();
    let leaf =
        TerminalLeaf::new(seed.controller, seed.scope, seed.opener).with_external_confirmation();
    let terminal_copy: octarium_ui_terminal::view::TerminalPageCopy = Rc::new(|_| String::new());
    let actions = terminal_actions(leaf.clone(), None, terminal_copy.clone());
    let ready = actions.can_close;
    effect(move || TERMINAL_READY.with(|value| value.set(ready.get())));
    feature_states()
        .terminal()
        .mounts()
        .projections_for_test()
        .update(|p| {
            p.insert(
                712,
                octarium_ui_terminal::view::TabProjection {
                    request: 712,
                    workspace,
                    actions: actions.clone(),
                    state: terminal_tab_state(leaf.clone(), None, terminal_copy.clone()),
                    agent_kind: None,
                    agent: octarium_ui_terminal::view::terminal_agent(leaf.clone(), None),
                    program_status: None,
                },
            );
        });
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    let open = actions.clone();
    let check = actions.clone();
    let assert_unknown = actions.clone();
    let assert_settled = actions.clone();
    let viewport = element_ref();
    view()
        .element_ref(&viewport)
        .child(octarium_ui_theme::native::clip_scope(
            viewport,
            || 0.0,
            move || {
                let body = terminal_body(leaf.clone(), None, terminal_copy.clone()).into_element();
                TERMINAL_BODY_BUILT.with(|built| built.set(true));
                body
            },
        ))
        .child(close(state, copy.read_only()))
        .child(
            nsh_base::button()
                .accessibility_label("Open terminal decision")
                .on_press(move || {
                    assert!(
                        open.can_close.get(),
                        "must observe real running generation first"
                    );
                    (open.close)();
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Check pending terminal decision")
                .on_press(move || {
                    let before = check.close_decision.get().unwrap();
                    assert_eq!(before.phase, TerminalClosePhase::Pending);
                    assert_eq!(before.request, Some(1));
                    assert!(!check.can_cancel_close.get());
                    assert!(!check.can_confirm_close.get());
                    (check.cancel_close)();
                    (check.confirm_close)();
                    assert_eq!(check.close_decision.get(), Some(before));
                    TERMINAL_CHECKS.with(|checks| checks.set(checks.get() | 1));
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Check unknown terminal decision")
                .on_press(move || {
                    let before = assert_unknown.close_decision.get().unwrap();
                    assert!(matches!(before.phase, TerminalClosePhase::Unknown(_)));
                    assert!(!assert_unknown.can_cancel_close.get());
                    assert!(!assert_unknown.can_confirm_close.get());
                    (assert_unknown.cancel_close)();
                    (assert_unknown.confirm_close)();
                    assert_eq!(assert_unknown.close_decision.get(), Some(before));
                    TERMINAL_CHECKS.with(|checks| checks.set(checks.get() | 2));
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Check settled terminal decision")
                .on_press(move || {
                    assert!(!assert_settled.confirmation_open.get());
                    TERMINAL_CHECKS.with(|checks| checks.set(checks.get() | 4));
                }),
        )
}

#[derive(Clone, PartialEq, Props)]
struct TerminalBackgroundProps {
    initial: Option<f32>,
}

#[component]
fn TerminalBackgroundFixture(props: TerminalBackgroundProps) -> impl IntoElement {
    let initial = props.initial;
    use octarium_ui_terminal::view::{TerminalBackgroundOpacity, TerminalLeaf, terminal_body};
    let seed = TERMINAL_SEED.with(|seed| seed.borrow().clone().unwrap());
    let opacity = signal(initial.unwrap_or(1.0));
    if initial.is_some() {
        provide_context(TerminalBackgroundOpacity(computed(move || opacity.get())));
    }
    view()
        .child(terminal_body(
            TerminalLeaf::new(seed.controller, seed.scope, seed.opener),
            None,
            Rc::new(|_| String::new()),
        ))
        .child(
            nsh_base::button()
                .accessibility_label("Toggle terminal tint")
                .on_press(move || {
                    opacity.update(|value| {
                        *value = if *value == 1.0 { 0.75 } else { 1.0 };
                    })
                }),
        )
}

#[test]
fn retained_terminal_background_opacity_falls_back_and_updates() {
    // The prop belongs to the native AppKit grid; this mount pins that path.
    // nextest runs each test in its own process, so the variable is local.
    // SAFETY: no other thread reads the environment in this test process.
    unsafe { std::env::set_var("OCTARIUM_TERMINAL_GRID", "native") };
    use octarium_ui_terminal::{
        controller::{TerminalController, TerminalScope},
        view::COMPONENT,
    };
    TERMINAL_SEED.with(|seed| {
        *seed.borrow_mut() = Some(TerminalSeed {
            controller: TerminalController::start().unwrap(),
            scope: TerminalScope::new(
                octarium_api::WorkspaceKey {
                    backend: octarium_api::BackendId::parse("local").unwrap(),
                    workspace: octarium_domain::workspace::WorkspaceId::new(),
                },
                std::env::temp_dir(),
                octarium_domain::workspace::WorkspaceTerminalId::new(),
            ),
            opener: std::sync::Arc::new(TerminalOpen(Default::default())),
        });
    });
    let opacity = |items: &[MountItem], grid| {
        items.iter().find_map(|item| match item {
            MountItem::ComponentProps { id, props } if *id == grid => {
                props.iter().find_map(|(name, value)| {
                    (name.as_ref() == "backgroundOpacity")
                        .then(|| value.as_ref().and_then(serde_json::Value::as_f64))
                        .flatten()
                })
            }
            _ => None,
        })
    };
    for initial in [None, Some(0.75)] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(800.0), Points(600.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<TerminalBackgroundFixture>(move || {
            TerminalBackgroundProps { initial }
        }));
        let batch = core.commit().unwrap();
        let grid = batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Component { id, name } if name.as_ref() == COMPONENT => Some(*id),
                _ => None,
            })
            .expect("terminal grid mounted");
        assert_eq!(
            opacity(&batch.items, grid),
            Some(f64::from(initial.unwrap_or(1.0)))
        );
        if initial.is_none() {
            continue;
        }
        let button = batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("Toggle terminal tint") =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .expect("settings change action");
        for expected in [1.0, 0.75] {
            assert!(core.component_event(button, EventKind::Press, &EventPayload::None));
            let batch = core.commit().unwrap();
            assert_eq!(opacity(&batch.items, grid), Some(expected));
            assert!(!batch.items.iter().any(|item| match item {
                MountItem::Component { name, .. } => name.as_ref() == COMPONENT,
                MountItem::Delete { id } => *id == grid,
                _ => false,
            }));
        }
    }
    TERMINAL_SEED.with(|seed| seed.borrow_mut().take());
}

#[test]
fn mounted_terminal_retains_one_global_modal_through_pending_unknown_and_exact_success() {
    terminal_modal_scenario(&Root::new::<TerminalFixture>(|| ()));
}

#[cfg(all(target_os = "macos", feature = "gpui"))]
#[test]
fn gpui_clip_keeps_real_terminal_projections_in_their_retained_owner() {
    terminal_modal_scenario(&Root::new::<GpuiTerminalFixture>(|| ()));
}

fn terminal_modal_scenario(root: &Root) {
    use std::{
        sync::{Arc, atomic::Ordering},
        time::{Duration, Instant},
    };

    use octarium_ui_terminal::controller::{TerminalController, TerminalScope, TerminalState};
    let controller = TerminalController::start().unwrap();
    let gate = Arc::new(TerminalGate::default());
    let scope = TerminalScope::new(
        octarium_api::WorkspaceKey {
            backend: octarium_api::BackendId::parse("local").unwrap(),
            workspace: octarium_domain::workspace::WorkspaceId::new(),
        },
        std::env::temp_dir(),
        octarium_domain::workspace::WorkspaceTerminalId::new(),
    );
    let opener: octarium_ui_terminal::pty::PtyOpener = Arc::new(TerminalOpen(gate.clone()));
    controller
        .launch(900, scope.clone(), opener.clone())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while !controller
        .latest()
        .is_some_and(|v| v.state == TerminalState::Running)
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    TERMINAL_CHECKS.with(|checks| checks.set(0));
    TERMINAL_READY.with(|ready| ready.set(false));
    TERMINAL_BODY_BUILT.with(|built| built.set(false));
    TERMINAL_SEED.with(|s| {
        *s.borrow_mut() = Some(TerminalSeed {
            controller: controller.clone(),
            scope,
            opener,
        })
    });
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(800.0), Points(600.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(root);
    let initial = core.commit().unwrap();
    assert!(
        TERMINAL_BODY_BUILT.with(|built| built.get()),
        "the real terminal body must mount after its actions and tab projections"
    );
    let mut probes = HashMap::new();
    for item in initial.items {
        if let MountItem::ViewProps { id, props } = item
            && let Some(label) = props.accessibility.label
        {
            probes.insert(label.to_string(), id);
        }
    }
    // Drive the actual host timer, not a fabricated status signal. The first
    // executor turn starts the interval; an arbitrary sleep before it does not.
    let deadline = Instant::now() + Duration::from_secs(8);
    while !TERMINAL_READY.with(|ready| ready.get()) {
        assert!(Instant::now() < deadline, "host did not publish Running");
        core.run_component_tasks();
        core.commit();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(core.component_event(
        probes["Open terminal decision"],
        EventKind::Press,
        &EventPayload::None
    ));
    let batch = core.commit().unwrap();
    let mut parents = HashMap::new();
    let mut buttons = std::collections::HashSet::new();
    let mut confirm_text = None;
    let mut dialog = None;
    let mut backdrop = None;
    let mut dialog_count = 0;
    let confirm_label = I18n::new(SupportedLocale::EnUs).tr(MessageId::TerminalCloseAction, &[]);
    for item in batch.items {
        match item {
            MountItem::Create {
                kind: ViewKind::Modal,
                ..
            } => {
                panic!("terminal close confirmation must mount inline, not as ViewKind::Modal");
            }
            MountItem::ViewProps { id, props }
                if props.test_id.as_deref() == Some("global-close-dialog") =>
            {
                dialog_count += 1;
                dialog = Some(id);
            }
            MountItem::ViewProps { id, props }
                if props.test_id.as_deref() == Some("global-close-dialog-backdrop") =>
            {
                backdrop = Some(id);
            }
            MountItem::Insert { parent, child, .. } => {
                parents.insert(child, parent);
            }
            MountItem::ViewProps { id, props }
                if props.accessibility.role == nsh_core::AccessibilityRole::Button =>
            {
                buttons.insert(id);
            }
            MountItem::Text { id, text, .. } if text.text == confirm_label => {
                confirm_text = Some(id);
            }
            _ => {}
        }
    }
    assert_eq!(
        dialog_count, 1,
        "external body must not mount a second local modal"
    );
    let modal = dialog.unwrap();
    let backdrop = backdrop.expect("terminal close backdrop");
    let mut confirm = confirm_text.expect("production confirm label");
    while !buttons.contains(&confirm) {
        confirm = parents[&confirm];
    }
    assert!(core.component_event(confirm, EventKind::Press, &EventPayload::None));
    let pending = core.commit().unwrap();
    assert!(
        !pending
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id } if *id == modal))
    );
    assert!(core.component_event(backdrop, EventKind::Press, &EventPayload::None));
    core.commit();
    assert!(core.component_event(
        probes["Check pending terminal decision"],
        EventKind::Press,
        &EventPayload::None
    ));
    core.commit();
    let deadline = Instant::now() + Duration::from_secs(18);
    while !controller
        .latest()
        .is_some_and(|v| v.state == TerminalState::Closing && v.detail.is_some())
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(35));
    core.run_component_tasks();
    let unknown = core.commit().unwrap();
    assert!(
        !unknown
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id } if *id == modal))
    );
    assert!(!unknown.items.iter().any(|i| matches!(
        i,
        MountItem::ViewProps { id, props }
            if *id != modal && props.test_id.as_deref() == Some("global-close-dialog")
    )));
    assert!(core.component_event(backdrop, EventKind::Press, &EventPayload::None));
    core.commit();
    assert!(core.component_event(
        probes["Check unknown terminal decision"],
        EventKind::Press,
        &EventPayload::None
    ));
    core.commit();
    assert_eq!(gate.calls.load(Ordering::SeqCst), 1);
    assert!(controller.receipts().close.is_none());
    gate.release();
    let deadline = Instant::now() + Duration::from_secs(8);
    while controller.receipts().close.is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    let receipt = controller.receipts().close.unwrap();
    assert_eq!(receipt.request, 1);
    assert_eq!(receipt.generation, controller.generation());
    assert_eq!(receipt.result, Ok(()));
    std::thread::sleep(Duration::from_millis(35));
    core.run_component_tasks();
    let settled = core.commit().unwrap();
    assert!(
        settled
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id } if *id == modal))
    );
    assert!(core.component_event(
        probes["Check settled terminal decision"],
        EventKind::Press,
        &EventPayload::None
    ));
    core.commit();
    assert_eq!(gate.calls.load(Ordering::SeqCst), 1);
    TERMINAL_CHECKS.with(|checks| {
        assert_eq!(
            checks.get(),
            7,
            "all production-state probes completed without callback panics"
        )
    });
    TERMINAL_SEED.with(|s| *s.borrow_mut() = None);
}

#[test]
fn bounded_queue_does_not_evict_an_exact_pending_capture() {
    let mut q = CloseQueue::default();
    for leaf in 0..8 {
        assert!(
            q.request(
                leaf as u64,
                CloseCapture {
                    leaf: LeafId(leaf),
                    workspace: None,
                    request: 1,
                    service: None,
                    resources: vec![],
                    background: vec![],
                    whole_leaf: true
                },
                Default::default(),
            )
            .is_some()
        );
    }
    let capture = q.requests[0].capture.clone();
    let id = q.requests[0].id;
    q.confirm(id);
    assert!(
        q.request(
            9,
            CloseCapture {
                leaf: LeafId(9),
                ..capture.clone()
            },
            Default::default(),
        )
        .is_none()
    );
    assert!(q.unavailable);
    assert_eq!(q.requests.len(), 8);
    assert_eq!(q.requests[0].capture, capture);
    assert_eq!(q.requests[0].phase, ClosePhase::Pending);
}
