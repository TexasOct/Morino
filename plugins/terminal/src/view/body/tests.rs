use std::{
    cell::RefCell,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::SystemTime,
};

use morino_api::{BackendId, WorkspaceKey};
use morino_domain::workspace::{WorkspaceId, WorkspaceTerminalId};
use nsh_core::{
    ApproxTextEngine, Core,
    element::{
        Root,
        reactive::{Runtime, create_root},
    },
};

use super::{actions::*, *};
use crate::{
    controller::{TerminalController, TerminalScope},
    pty::{Pty, PtyOpen, PtyRead, PtyStatus},
    runtime::TerminalSize,
    view::page::TerminalPageCopy,
};

#[derive(Default)]
struct Opener(AtomicUsize);
impl PtyOpen for Opener {
    fn open_terminal(
        &self,
        _: TerminalSize,
        _: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("test open failed".into())
    }
    fn attach(&self, _: u64) -> Result<Box<dyn Pty>, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("test attach failed".into())
    }
}

fn leaf() -> TerminalLeaf {
    TerminalLeaf::new(
        TerminalController::start().unwrap(),
        TerminalScope::new(
            WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::new(),
            },
            std::env::temp_dir(),
            WorkspaceTerminalId::new(),
        ),
        Arc::new(Opener::default()),
    )
}

fn copy() -> TerminalPageCopy {
    Rc::new(|_| String::new())
}

#[test]
fn idle_worker_has_no_custody_error_and_launch_acquires_input() {
    let base = leaf();
    let gate = Arc::new(CloseGate::default());
    let worker = observation::Worker::start(base.controller.clone()).unwrap();
    let mut observed = None;
    wait_for(|| {
        observed = worker.poll().and_then(|update| update.status);
        observed.is_some()
    });
    let idle = observed.unwrap();
    assert_eq!(idle.state, TerminalState::Idle);
    assert_eq!(idle.generation, 0);
    assert_eq!(idle.input_wait, None);
    assert_eq!(idle.detail, None, "first mount has no previous input owner");
    base.controller
        .launch(900, base.scope.clone(), Arc::new(GatedOpen(gate)))
        .unwrap();
    wait_for(|| {
        worker
            .poll()
            .and_then(|update| update.status)
            .is_some_and(|status| status.state == TerminalState::Running && status.detail.is_none())
    });
    wait_for(|| {
        matches!(
            base.controller
                .try_claim_pointer(base.controller.generation(), u64::MAX),
            Err(crate::controller::PointerClaimError::OwnedByOtherMount)
        )
    });
    let _cleanup = worker.stop_guard();
}

#[test]
fn retained_owner_wait_is_informational_and_clears_after_real_release() {
    use crate::controller::PointerClaimError;
    let (leaf, _gate) = running_leaf();
    let generation = leaf.controller.generation();
    let owner = leaf
        .controller
        .try_claim_pointer(generation, u64::MAX)
        .unwrap();
    let worker = observation::Worker::start(leaf.controller.clone()).unwrap();
    let _cleanup = worker.stop_guard();
    let mut first = None;
    let mut frame = None;
    wait_for(|| {
        if let Some(update) = worker.poll() {
            if let Some(notice) = update.frame {
                frame = super::super::mailbox::resolve(notice);
            }
            first = update.status;
        }
        first.is_some()
    });
    let first = first.unwrap();
    assert_eq!(first.detail, None);
    assert_eq!(
        first.input_wait, None,
        "normal handoff must not flash a warning"
    );
    wait_for(|| {
        let Some(update) = worker.poll() else {
            return false;
        };
        if let Some(notice) = update.frame {
            frame = super::super::mailbox::resolve(notice);
        }
        update.status.is_some_and(|status| {
            assert_eq!(
                status.detail, None,
                "custody waiting is not a terminal failure"
            );
            status.input_wait == Some(PointerClaimError::OwnedByOtherMount)
        })
    });
    assert!(matches!(
        leaf.controller.try_claim_pointer(generation, u64::MAX - 1),
        Err(PointerClaimError::OwnedByOtherMount)
    ));
    use super::super::protocol::{Command, Event, GeometryState};
    wait_for(|| {
        if frame.is_none() {
            frame = worker
                .poll()
                .and_then(|update| update.frame)
                .and_then(super::super::mailbox::resolve);
        }
        frame.is_some()
    });
    let frame = frame.unwrap();
    let resize = Event {
        mount: frame.mount,
        sequence: 1,
        generation,
        stroke_revision: 0,
        command: Command::Resize {
            rows: 24,
            columns: 80,
            width: 10,
            height: 20,
        },
    };
    assert_eq!(
        worker.submit(resize),
        Ok(()),
        "initial geometry is deferred, not a visible error"
    );
    let geometry = worker.poll().unwrap().geometry.unwrap();
    assert_eq!(geometry.state, GeometryState::NotAdmitted);
    assert!(!geometry.retry, "no input may bypass the retained owner");
    drop(owner);
    let mut ready = false;
    let mut cleared = false;
    wait_for(|| {
        if let Some(update) = worker.poll() {
            assert!(update.failure.is_none());
            ready |= update.geometry.is_some_and(|geometry| geometry.retry);
            cleared |= update.status.is_some_and(|status| {
                status.state == TerminalState::Running
                    && status.input_wait.is_none()
                    && status.detail.is_none()
            });
        }
        ready && cleared
    });
}

#[test]
fn custody_status_does_not_replace_a_real_launch_error() {
    let leaf = leaf();
    let worker = observation::Worker::start(leaf.controller.clone()).unwrap();
    let _cleanup = worker.stop_guard();
    leaf.controller
        .launch(900, leaf.scope.clone(), leaf.opener.clone())
        .unwrap();
    wait_for(|| {
        worker
            .poll()
            .and_then(|update| update.status)
            .is_some_and(|status| {
                status.state == TerminalState::Failed
                    && status
                        .detail
                        .as_deref()
                        .is_some_and(|detail| detail.contains("test open failed"))
                    && status.input_wait.is_none()
            })
    });
}

fn status(state: TerminalState, generation: u64, can_start: bool) -> observation::Status {
    observation::Status {
        state,
        title: String::new(),
        agent: None,
        program_status: None,
        detail: None,
        no_process: false,
        input_wait: None,
        exit: None,
        generation,
        can_start,
        focus_owned: true,
    }
}

thread_local! {
    static POLLING_LEAF: RefCell<Option<TerminalLeaf>> = const { RefCell::new(None) };
}

#[component]
fn PollingLeafFixture() -> impl IntoElement {
    let leaf = POLLING_LEAF.take().expect("terminal fixture");
    let _ = observation(&leaf, None);
    view()
}

#[component]
fn RemovePollingLeafFixture() -> impl IntoElement {
    let mounted = signal(true);
    view()
        .child(
            nsh_base::button()
                .on_press(move || mounted.set(false))
                .accessibility_label(Some("remove terminal".into())),
        )
        .child(dynamic(move || {
            if mounted.get() {
                PollingLeafFixture::element(()).into_element()
            } else {
                view().into_element()
            }
        }))
}

#[test]
fn unmount_cancels_terminal_polling_without_closing_the_pty() {
    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let (leaf, gate) = running_leaf();
    let controller = leaf.controller.clone();
    let mut core = Core::new(ApproxTextEngine, nsh_core::Size::new(px(400.0), px(300.0)));
    core.set_components(nsh_base::registry());
    POLLING_LEAF.replace(Some(leaf));
    core.mount_root(&Root::new::<RemovePollingLeafFixture>(|| ()));
    core.run_component_tasks();
    let button = core
        .commit()
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| match item {
            nsh_core::MountItem::ViewProps { id, props }
                if props.accessibility.label.as_deref() == Some("remove terminal") =>
            {
                Some(id)
            }
            _ => None,
        })
        .expect("remove terminal control");
    core.run_component_tasks();
    assert!(
        core.next_task_timer().is_some(),
        "polling must remain scheduled while mounted"
    );

    assert!(core.component_event(
        button,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.commit();
    core.run_component_tasks();
    assert_eq!(core.next_task_timer(), None);
    assert_eq!(gate.calls.load(Ordering::SeqCst), 0);
    assert!(
        controller
            .latest()
            .is_some_and(|v| v.state == TerminalState::Running)
    );
    controller.dispose();
}

#[test]
fn disposing_terminal_owner_does_not_write_disposed_same_owner_pin() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (pin, observed)) = create_root(|| {
        let pin = signal(false);
        let leaf = leaf().with_composing(pin);
        let observed = Observation::new(None, true, None, None, None);
        install_retirement(&leaf, &observed);
        publish_composition(&observed, Some(pin), true);
        (pin, observed)
    });
    let failures = Arc::new(AtomicUsize::new(0));
    let captured = failures.clone();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if info
            .payload()
            .downcast_ref::<String>()
            .is_some_and(|message| {
                message.contains("a signal read or written after its owner was disposed")
            })
        {
            captured.fetch_add(1, Ordering::SeqCst);
        }
        previous(info);
    }));
    owner.dispose();
    assert_eq!(
        failures.load(Ordering::SeqCst),
        0,
        "Runtime catches cleanup panics; disposal must also be hook-clean"
    );
    assert!(!observed.alive.get());
    assert_eq!(pin.try_get(), None);
    publish_composition(&observed, Some(pin), false);
}

#[test]
fn composition_is_leaf_local_retained_and_retired_events_cannot_clear_a_new_owner() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (outer, (old_pin, new_pin)) = create_root(|| (signal(false), signal(false)));
    let (old_owner, old) = create_root(|| {
        let leaf = leaf().with_composing(old_pin);
        let observed = Observation::new(None, true, None, None, None);
        install_retirement(&leaf, &observed);
        observed
    });
    publish_composition(&old, Some(old_pin), true);
    assert!(old_pin.get());
    assert!(old.composing.get());
    // Presentation hiding does not touch this retained observation or pin.
    assert!(old_pin.get());
    publish_composition(&old, Some(old_pin), false);
    assert!(!old_pin.get());
    new_pin.set(true);
    publish_composition(&old, Some(old_pin), true);
    old_owner.dispose();
    assert!(!old_pin.get());
    assert!(new_pin.get());
    publish_composition(&old, Some(old_pin), false);
    publish_composition(&old, Some(old_pin), true);
    assert!(!old_pin.get());
    assert!(
        new_pin.get(),
        "old retirement and callbacks cannot clear the replacement leaf"
    );
    outer.dispose();
}
#[test]
fn projections_share_one_observation_in_any_call_order() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let leaf = leaf();
        let starts = Cell::new(0);
        let initial = observation_with(&leaf, None, || {
            starts.set(starts.get() + 1);
            Err("unavailable".into())
        });
        let repeated = observation_with(&leaf, None, || panic!("worker initialized twice"));
        assert_eq!(starts.get(), 1);
        assert!(Rc::ptr_eq(&initial.alive, &repeated.alive));
        let actions = terminal_actions(leaf.clone(), None, copy());
        let tab = terminal_tab_state(leaf.clone(), None, copy());
        let shared = observation(&leaf, None);
        assert!(Rc::ptr_eq(&initial.alive, &shared.alive));
        assert!(Rc::ptr_eq(&initial.requests, &shared.requests));
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| observation(
                &leaf,
                Some(42)
            )))
            .is_err()
        );
        assert_eq!(tab, shared.tab_state);
        assert_eq!(tab.get(), TerminalTabState::Failed);
        assert!(!actions.can_launch.get());
        assert!(!actions.can_attach.get());
        assert!(!actions.can_close.get());
    });
    owner.dispose();
}

#[test]
fn tab_uses_honest_closing_even_after_launching_or_exit() {
    for previous in [
        TerminalState::Launching,
        TerminalState::Running,
        TerminalState::Exited,
    ] {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, observed) = create_root(|| Observation::new(None, true, None, None, None));
        observed.status.set(Some(status(previous, 7, false)));
        assert_ne!(observed.tab_state.get(), TerminalTabState::Closing);
        observed
            .status
            .set(Some(status(TerminalState::Closing, 7, false)));
        assert_eq!(observed.tab_state.get(), TerminalTabState::Closing);
        observed
            .status
            .set(Some(status(TerminalState::CloseFailed, 7, false)));
        assert_eq!(observed.tab_state.get(), TerminalTabState::Failed);
        owner.dispose();
        assert_eq!(
            tab_state(Some(TerminalState::Closing)),
            TerminalTabState::Closing
        );
        assert_eq!(
            tab_state(Some(TerminalState::CloseFailed)),
            TerminalTabState::Failed
        );
    }
    assert_eq!(tab_state(None), TerminalTabState::NotStarted);
    assert_eq!(
        tab_state(Some(TerminalState::Idle)),
        TerminalTabState::NotStarted
    );
    assert_eq!(
        tab_state(Some(TerminalState::Launching)),
        TerminalTabState::Starting
    );
    assert_eq!(
        tab_state(Some(TerminalState::Running)),
        TerminalTabState::Running
    );
    assert_eq!(
        tab_state(Some(TerminalState::Exited)),
        TerminalTabState::Exited
    );
    assert_eq!(
        tab_state(Some(TerminalState::Closed)),
        TerminalTabState::Exited
    );
    assert_eq!(
        tab_state(Some(TerminalState::Failed)),
        TerminalTabState::Failed
    );
}

#[test]
fn close_requests_only_a_confirmation_and_composition_blocks_operations() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (leaf, observed, actions, tab)) = create_root(|| {
        let leaf = leaf();
        let observed = Observation::new(None, true, None, None, None);
        *leaf.observation.borrow_mut() = Some(observed.clone());
        observed
            .status
            .set(Some(status(TerminalState::Running, 7, false)));
        observed.body_mounted.set(true);
        let actions = terminal_actions(leaf.clone(), None, copy());
        let tab = terminal_tab_state(leaf.clone(), None, copy());
        (leaf, observed, actions, tab)
    });
    assert_eq!(tab.get(), TerminalTabState::Running);
    observed.composing.set(true);
    assert!(!actions.can_close.get());
    (actions.close)();
    assert_eq!(observed.confirmation.get(), None);
    observed.composing.set(false);
    assert!(actions.can_close.get());
    (actions.close)();
    assert_eq!(observed.confirmation.get().map(|d| d.generation), Some(7));
    assert!(!actions.can_close.get());
    assert_eq!(
        leaf.controller.generation(),
        0,
        "a UI decision is not a controller command"
    );
    assert!(leaf.controller.receipts().close.is_none());
    observed
        .status
        .set(Some(status(TerminalState::Closing, 7, false)));
    assert_eq!(tab.get(), TerminalTabState::Closing);
    assert!(!actions.can_close.get());
    owner.dispose();
}

#[test]
fn external_confirmation_preserves_composition_generation_and_retirement_guards() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (leaf, observed, actions)) = create_root(|| {
        let leaf = leaf().with_external_confirmation();
        let observed = Observation::new(None, true, None, None, None);
        install_retirement(&leaf, &observed);
        *leaf.observation.borrow_mut() = Some(observed.clone());
        observed
            .status
            .set(Some(status(TerminalState::Running, 7, false)));
        observed.body_mounted.set(true);
        let actions = terminal_actions(leaf.clone(), None, copy());
        (leaf, observed, actions)
    });
    (actions.close)();
    assert!(actions.confirmation_open.get());
    observed.composing.set(true);
    assert!(!actions.can_cancel_close.get());
    (actions.cancel_close)();
    (actions.confirm_close)();
    assert_eq!(observed.confirmation.get().map(|d| d.generation), Some(7));
    observed.composing.set(false);
    (actions.confirm_close)();
    assert_eq!(
        observed.requests.get(),
        0,
        "stale generation cannot submit a close"
    );
    assert!(leaf.controller.receipts().close.is_none());
    (actions.cancel_close)();
    assert!(!actions.confirmation_open.get());
    (actions.close)();
    owner.dispose();
    (actions.confirm_close)();
    (actions.cancel_close)();
    assert!(leaf.controller.receipts().close.is_none());
}

// A real worker/runtime, but an in-memory PTY. No daemon, process, or GUI.
#[derive(Default)]
struct CloseGate {
    result: Mutex<Option<Result<(), String>>>,
    wake: Condvar,
    calls: AtomicUsize,
    output: Mutex<Vec<u8>>,
    writes: Mutex<Vec<Vec<u8>>>,
    write_failure: Mutex<Option<String>>,
    writing: AtomicBool,
    write_blocked: Mutex<bool>,
}
impl CloseGate {
    fn release(&self, result: Result<(), String>) {
        *self.result.lock().unwrap() = Some(result);
        self.wake.notify_all();
    }
}
struct GatedPty(Arc<CloseGate>);
impl Pty for GatedPty {
    fn id(&self) -> u64 {
        42
    }
    fn mapped_cursor(&self) -> u64 {
        0
    }
    fn read(&self, cursor: u64) -> Result<PtyRead, String> {
        let bytes: Vec<u8> = self.0.output.lock().unwrap().drain(..).collect();
        let next = cursor + bytes.len() as u64;
        Ok(PtyRead {
            bytes,
            next,
            gap: false,
            replay_prelude: vec![],
            status: PtyStatus::Running,
            program_status: None,
            agent: None,
            focus_owned: true,
            size: None,
        })
    }
    fn split_control(&self) -> Option<Box<dyn Pty>> {
        Some(Box::new(Self(self.0.clone())))
    }
    fn write(&self, bytes: &[u8]) -> Result<(), String> {
        self.0.writing.store(true, Ordering::Release);
        let blocked = self.0.write_blocked.lock().unwrap();
        let (blocked, timeout) = self
            .0
            .wake
            .wait_timeout_while(blocked, Duration::from_secs(5), |blocked| *blocked)
            .unwrap();
        assert!(!timeout.timed_out(), "write test must release its gate");
        drop(blocked);
        if let Some(error) = self.0.write_failure.lock().unwrap().clone() {
            return Err(error);
        }
        self.0.writes.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn resize(&self, _: TerminalSize) -> Result<(), String> {
        Ok(())
    }
    fn close(&self) -> Result<(), String> {
        self.0.calls.fetch_add(1, Ordering::SeqCst);
        let result = self.0.result.lock().unwrap();
        let (result, timeout) = self
            .0
            .wake
            .wait_timeout_while(result, Duration::from_secs(30), |r| r.is_none())
            .unwrap();
        assert!(
            !timeout.timed_out(),
            "close test must release its in-memory gate"
        );
        result.clone().unwrap()
    }
}
struct GatedOpen(Arc<CloseGate>);
impl PtyOpen for GatedOpen {
    fn open_terminal(
        &self,
        _: TerminalSize,
        _: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, String> {
        Ok(Box::new(GatedPty(self.0.clone())))
    }
    fn attach(&self, _: u64) -> Result<Box<dyn Pty>, String> {
        Ok(Box::new(GatedPty(self.0.clone())))
    }
}
fn wait_for(mut predicate: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(18);
    while !predicate() {
        assert!(
            std::time::Instant::now() < deadline,
            "terminal fixture deadline"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn running_leaf() -> (TerminalLeaf, Arc<CloseGate>) {
    let base = leaf();
    let gate = Arc::new(CloseGate::default());
    let leaf = TerminalLeaf::new(
        base.controller,
        base.scope,
        Arc::new(GatedOpen(gate.clone())),
    )
    .with_external_confirmation();
    leaf.controller
        .launch(900, leaf.scope.clone(), leaf.opener.clone())
        .unwrap();
    wait_for(|| {
        leaf.controller
            .latest()
            .is_some_and(|v| v.state == TerminalState::Running)
    });
    (leaf, gate)
}
#[test]
fn alternate_scroll_batches_encoded_arrows_in_one_original_write() {
    use alacritty_terminal::term::TermMode;

    use super::super::protocol::{Command, Event};
    use crate::input::{self, Key, Modifiers};

    let (leaf, gate) = running_leaf();
    *gate.output.lock().unwrap() = b"\x1b[?1049h\x1b[?1007h\x1b[?1h".to_vec();
    let worker = observation::Worker::start(leaf.controller.clone()).unwrap();
    let _cleanup = worker.stop_guard();
    let expected_mode = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL | TermMode::APP_CURSOR;
    let mut frame = None;
    wait_for(|| {
        if let Some(update) = worker.poll() {
            assert!(update.failure.is_none());
            if let Some(notice) = update.frame {
                frame = super::super::mailbox::resolve(notice);
            }
        }
        frame
            .as_ref()
            .is_some_and(|f| TermMode::from_bits_retain(f.mode).contains(expected_mode))
    });
    let frame = frame.unwrap();
    for (sequence, delta, key) in [(1, 20.0, Key::Up), (2, -20.0, Key::Down)] {
        worker
            .submit(Event {
                mount: frame.mount,
                generation: frame.generation,
                sequence,
                stroke_revision: 0,
                command: Command::Wheel {
                    column: 0,
                    row: 0,
                    dx: 0.0,
                    dy: delta,
                    shift: false,
                    alt: false,
                    control: false,
                },
            })
            .unwrap();
        let expected = input::encode_key(
            TermMode::from_bits_retain(frame.mode),
            key,
            Modifiers::new(false, false, false, false),
            None,
        )
        .unwrap()
        .repeat(20);
        wait_for(|| {
            gate.writes
                .lock()
                .unwrap()
                .iter()
                .map(Vec::len)
                .sum::<usize>()
                >= expected.len()
        });
        assert_eq!(*gate.writes.lock().unwrap(), vec![expected]);
        gate.writes.lock().unwrap().clear();
    }
    leaf.controller.dispose();
}

#[test]
fn native_frames_advance_while_original_input_receipt_is_pending() {
    use super::super::protocol::{Command, Event};

    let (leaf, gate) = running_leaf();
    let worker = observation::Worker::start(leaf.controller.clone()).unwrap();
    let _cleanup = worker.stop_guard();
    let mut frame = None;
    wait_for(|| {
        frame = worker
            .poll()
            .and_then(|update| update.frame)
            .and_then(super::super::mailbox::resolve)
            .or(frame.take());
        frame.is_some()
    });
    let frame = frame.unwrap();
    *gate.write_blocked.lock().unwrap() = true;
    // Always unblock on panic as well; an unknown write must never be replayed.
    struct Release(Arc<CloseGate>);
    impl Drop for Release {
        fn drop(&mut self) {
            *self.0.write_blocked.lock().unwrap() = false;
            self.0.wake.notify_all();
        }
    }
    let release = Release(gate.clone());
    let event = |sequence, text: &str| Event {
        mount: frame.mount,
        generation: frame.generation,
        sequence,
        stroke_revision: 0,
        command: Command::Text(text.into()),
    };
    worker.submit(event(1, "blocked-original")).unwrap();
    worker.submit(event(2, "after-original")).unwrap();
    wait_for(|| gate.writing.load(Ordering::Acquire));
    *gate.output.lock().unwrap() = b"fresh-output-during-input".to_vec();
    wait_for(|| {
        leaf.controller
            .latest()
            .is_some_and(|v| v.sequence > frame.sequence)
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut refreshed = false;
    while std::time::Instant::now() < deadline && !refreshed {
        if let Some(update) = worker.poll() {
            assert!(update.failure.is_none());
            refreshed = update
                .frame
                .and_then(super::super::mailbox::resolve)
                .is_some_and(|f| {
                    f.sequence > frame.sequence
                        && f.cells
                            .iter()
                            .map(|c| c.text.as_str())
                            .collect::<String>()
                            .contains("fresh-output")
                });
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        refreshed,
        "native frame publication must not wait for the input receipt"
    );
    assert!(
        gate.writes.lock().unwrap().is_empty(),
        "input is still blocked"
    );
    drop(release);
    wait_for(|| gate.writes.lock().unwrap().len() == 2);
    assert_eq!(
        gate.writes.lock().unwrap().concat(),
        b"blocked-originalafter-original"
    );
    leaf.controller.dispose();
}

#[test]
fn large_input_is_chunked_in_order_and_only_real_write_errors_pause_input() {
    use alacritty_terminal::term::TermMode;

    use super::super::protocol::{Command, Event};

    let (leaf, gate) = running_leaf();
    *gate.output.lock().unwrap() = b"\x1b[?2004h".to_vec();
    let worker = observation::Worker::start(leaf.controller.clone()).unwrap();
    let _cleanup = worker.stop_guard();
    let mut frame = None;
    wait_for(|| {
        if let Some(update) = worker.poll() {
            assert!(update.failure.is_none());
            if let Some(notice) = update.frame {
                frame = super::super::mailbox::resolve(notice);
            }
        }
        frame.as_ref().is_some_and(|frame| {
            TermMode::from_bits_retain(frame.mode).contains(TermMode::BRACKETED_PASTE)
        })
    });
    let frame = frame.unwrap();
    let event = |sequence, command| Event {
        mount: frame.mount,
        sequence,
        generation: frame.generation,
        stroke_revision: 0,
        command,
    };
    let committed = "中😀".repeat(4096);
    let paste = "a".repeat(512 << 10) + "\nend";
    worker
        .submit(event(1, Command::Text(committed.clone())))
        .unwrap();
    worker
        .submit(event(2, Command::Paste(paste.clone())))
        .unwrap();
    worker
        .submit(event(
            3,
            Command::Key {
                key: "中".into(),
                shift: false,
                alt: false,
                control: true,
                platform: false,
                character: None,
            },
        ))
        .unwrap();
    worker
        .submit(event(4, Command::Text("after key".into())))
        .unwrap();
    let expected = format!("{committed}\x1b[200~{paste}\x1b[201~after key");
    wait_for(|| {
        if let Some(update) = worker.poll() {
            assert!(
                update.failure.is_none(),
                "normal input must not pause the terminal"
            );
        }
        gate.writes
            .lock()
            .unwrap()
            .iter()
            .map(Vec::len)
            .sum::<usize>()
            == expected.len()
    });
    let writes = gate.writes.lock().unwrap();
    assert!(writes.iter().all(|chunk| chunk.len() <= 16 << 10));
    assert_eq!(writes.concat(), expected.as_bytes());
    drop(writes);

    *gate.write_failure.lock().unwrap() = Some("test PTY write failed".into());
    worker
        .submit(event(5, Command::Text("will fail".into())))
        .unwrap();
    let mut failure = None;
    wait_for(|| {
        failure = worker.poll().and_then(|update| update.failure);
        failure.is_some()
    });
    assert!(failure.unwrap().1.contains("test PTY write failed"));
    assert!(
        worker
            .submit(event(6, Command::Text("must not be sent".into())))
            .is_err()
    );
    assert_eq!(gate.writes.lock().unwrap().concat(), expected.as_bytes());
    leaf.controller.dispose();
}

#[test]
fn external_input_recovery_requires_exact_live_failure_and_never_replays_input() {
    use super::super::protocol::{Command, Event};

    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (leaf, gate, observed, recovery)) = create_root(|| {
        let (leaf, gate) = running_leaf();
        let leaf = leaf.with_external_input_recovery();
        let worker = observation::Worker::start(leaf.controller.clone()).unwrap();
        let observed = Observation::new(None, true, Some(worker), None, None);
        install_retirement(&leaf, &observed);
        *leaf.observation.borrow_mut() = Some(observed.clone());
        let recovery = terminal_input_recovery(leaf.clone(), None);
        (leaf, gate, observed, recovery)
    });
    let worker = observed.worker.as_ref().unwrap();
    wait_for(|| {
        if let Some(update) = worker.poll() {
            observed.update(update);
        }
        observed.frame.get().is_some()
    });
    let frame = super::super::mailbox::resolve(observed.frame.get().unwrap()).unwrap();
    let event = |sequence, revision, command| Event {
        mount: frame.mount,
        generation: frame.generation,
        sequence,
        stroke_revision: revision,
        command,
    };
    worker
        .submit(event(
            1,
            0,
            Command::Error("test native input failed".into()),
        ))
        .unwrap();
    let acknowledge_reset = |previous_revision| {
        wait_for(|| {
            if let Some(update) = worker.poll() {
                observed.update(update);
            }
            observed.failure_id.get().is_some()
                && observed
                    .stroke
                    .get()
                    .is_some_and(|s| s.worker_ready && s.revision > previous_revision)
        });
        let revision = observed.stroke.get().unwrap().revision;
        assert!(
            !recovery.can_resume.get(),
            "native reset must be acknowledged first"
        );
        worker
            .submit(event(1, revision, Command::StrokeAck { revision }))
            .unwrap();
        wait_for(|| {
            if let Some(update) = worker.poll() {
                observed.update(update);
            }
            recovery.can_resume.get()
        });
        revision
    };
    let revision = acknowledge_reset(0);
    let first = recovery.failure.get().unwrap();
    assert!(first.message.contains("test native input failed"));
    publish_composition(&observed, None, true);
    assert!(!recovery.can_resume.get());
    (recovery.resume)(first.id);
    assert_eq!(recovery.failure.get().unwrap().id, first.id);
    publish_composition(&observed, None, false);
    (recovery.resume)(first.id + 1);
    assert!(
        recovery.failure.get().is_some(),
        "an unseen id cannot recover input"
    );
    (recovery.resume)(first.id);
    assert!(recovery.failure.get().is_none());
    assert!(
        gate.writes.lock().unwrap().is_empty(),
        "Resume never replays failed input"
    );

    worker
        .submit(event(
            2,
            revision,
            Command::Error("second native input failed".into()),
        ))
        .unwrap();
    let revision = acknowledge_reset(revision);
    let second = recovery.failure.get().unwrap();
    assert_ne!(first.id, second.id);
    (recovery.resume)(first.id);
    assert_eq!(
        recovery.failure.get().unwrap().id,
        second.id,
        "a historical toast cannot recover a newer failure"
    );
    (recovery.resume)(second.id);
    assert!(recovery.failure.get().is_none());
    assert!(gate.writes.lock().unwrap().is_empty());
    worker
        .submit(event(3, revision, Command::Text("new input".into())))
        .unwrap();
    wait_for(|| {
        if let Some(update) = worker.poll() {
            observed.update(update);
        }
        assert!(
            observed.failure.get().is_none(),
            "new input failed: {:?}",
            observed.failure.get()
        );
        !gate.writes.lock().unwrap().is_empty()
    });
    assert_eq!(gate.writes.lock().unwrap().concat(), b"new input");
    owner.dispose();
    (recovery.resume)(second.id); // no access to retired signals or worker
    assert!(leaf.controller.receipts().close.is_none());
    leaf.controller.dispose();
}

#[test]
fn hidden_controller_parses_title_but_captures_only_after_show() {
    let (leaf, gate) = running_leaf();
    let controller = &leaf.controller;
    controller.set_display_active(true);
    wait_for(|| controller.latest().is_some_and(|view| view.frame.is_some()));
    controller.set_display_active(false);
    wait_for(|| controller.latest().is_some_and(|view| view.frame.is_none()));
    let before = controller.latest().unwrap();
    *gate.output.lock().unwrap() = b"NEW\x1b]2;parsed-while-hidden\x07".to_vec();
    // OSC title publication is an explicit parser barrier, not a timing guess.
    wait_for(|| {
        controller
            .latest()
            .is_some_and(|view| view.title == "parsed-while-hidden")
    });
    let hidden = controller.latest().unwrap();
    assert!(hidden.frame.is_none());
    assert_eq!(hidden.sequence, before.sequence);
    assert_eq!(hidden.generation, before.generation);
    controller.set_display_active(true);
    wait_for(|| {
        controller
            .latest()
            .is_some_and(|view| view.sequence > hidden.sequence)
    });
    let shown = controller.latest().unwrap();
    assert_eq!(shown.sequence, hidden.sequence + 1);
    assert_eq!(shown.generation, hidden.generation);
    let text: String = shown
        .frame
        .as_ref()
        .unwrap()
        .cells()
        .iter()
        .map(|cell| cell.cell.c)
        .collect();
    assert!(text.starts_with("NEW"), "fresh visible frame: {text:?}");
    controller.dispose();
}

#[test]
fn idle_hide_show_and_fast_toggle_force_fresh_frame_without_input_or_new_bytes() {
    let (leaf, gate) = running_leaf();
    let controller = &leaf.controller;
    wait_for(|| controller.latest().is_some_and(|v| v.frame.is_some()));
    let original = controller.latest().unwrap();
    let weak = Arc::downgrade(original.frame.as_ref().unwrap());
    let old_sequence = original.sequence;
    let generation = original.generation;
    drop(original);
    controller.set_display_active(false);
    wait_for(|| controller.latest().is_some_and(|v| v.frame.is_none()));
    assert!(weak.upgrade().is_none());
    controller.set_display_active(true);
    wait_for(|| {
        controller
            .latest()
            .is_some_and(|v| v.sequence > old_sequence && v.frame.is_some())
    });
    let before = controller.latest().unwrap().sequence;
    // Worker need not see a hidden turn: the explicit show invalidates capture.
    controller.set_display_active(false);
    controller.set_display_active(true);
    wait_for(|| controller.latest().is_some_and(|v| v.sequence > before));
    assert_eq!(controller.generation(), generation);
    assert!(controller.receipts().close.is_none());
    assert!(gate.writes.lock().unwrap().is_empty());
    controller.dispose();
}

#[test]
fn local_clear_keeps_pty_modes_and_output_without_writing_to_the_pty() {
    use alacritty_terminal::term::TermMode;

    use crate::controller::OperationId;

    let (leaf, gate) = running_leaf();
    let controller = &leaf.controller;
    *gate.output.lock().unwrap() =
        b"\x1b[?1h\x1b[?2004h\x1b[?1002hbefore\x1b]2;before-clear\x07\x1b[".to_vec();
    wait_for(|| {
        controller.latest().is_some_and(|v| {
            v.title == "before-clear"
                && v.frame
                    .as_ref()
                    .is_some_and(|f| f.cells().iter().any(|c| c.cell.c == 'b'))
        })
    });
    let id = OperationId {
        mount: 999,
        generation: controller.generation(),
        epoch: 1,
        sequence: 1,
    };
    let receipt = controller.clear(id).unwrap().blocking_recv().unwrap();
    assert_eq!(receipt.id, id);
    assert!(receipt.result.is_ok());
    let modes = TermMode::APP_CURSOR | TermMode::BRACKETED_PASTE | TermMode::MOUSE_DRAG;
    wait_for(|| {
        controller
            .latest()
            .and_then(|v| v.frame.clone())
            .is_some_and(|f| {
                f.mode().contains(modes)
                    && f.display_offset() == 0
                    && f.cells().iter().all(|c| c.cell.c == ' ')
            })
    });

    // Finish a CSI that started before clear. Its parameters must not turn
    // into printable characters, and the application keeps its modes.
    *gate.output.lock().unwrap() = b"31mZ".to_vec();
    wait_for(|| {
        controller
            .latest()
            .and_then(|v| v.frame.clone())
            .is_some_and(|f| {
                f.mode().contains(modes)
                    && f.cells().iter().any(|c| c.cell.c == 'Z')
                    && f.cells().iter().all(|c| c.cell.c == ' ' || c.cell.c == 'Z')
            })
    });
    assert!(gate.writes.lock().unwrap().is_empty());
    assert!(
        controller
            .clear(OperationId {
                generation: id.generation + 1,
                ..id
            })
            .is_err()
    );
    controller.dispose();
}

#[test]
fn hidden_display_release_keeps_scroll_history_selection_and_original_receipt() {
    let (leaf, gate) = running_leaf();
    let controller = &leaf.controller;
    let history: String = (0..30).map(|row| format!("{row}\r\n")).collect();
    *gate.output.lock().unwrap() = format!("{history}\x1b]2;history-ready\x07").into_bytes();
    wait_for(|| {
        controller
            .latest()
            .is_some_and(|v| v.title == "history-ready")
    });
    let generation = controller.generation();
    let id = crate::controller::OperationId {
        mount: 999,
        generation,
        epoch: 1,
        sequence: 1,
    };
    assert!(
        controller
            .scroll(id, 3)
            .unwrap()
            .blocking_recv()
            .unwrap()
            .result
            .is_ok()
    );
    assert!(
        controller
            .select(id, (-3, 0), (-2, 0), false)
            .unwrap()
            .blocking_recv()
            .unwrap()
            .result
            .is_ok()
    );
    wait_for(|| {
        controller.latest().is_some_and(|v| {
            v.frame
                .as_ref()
                .is_some_and(|f| f.display_offset() == 3 && f.selection().is_some())
        })
    });
    let original = controller.latest().unwrap();
    let offset = original.frame.as_ref().unwrap().display_offset();
    let selection = original.frame.as_ref().unwrap().selection().cloned();
    let cells: Vec<_> = original
        .frame
        .as_ref()
        .unwrap()
        .cells()
        .iter()
        .map(|c| (c.point, c.cell.clone()))
        .collect();
    let receipt = controller.receipts();
    drop(original);
    controller.set_display_active(false);
    wait_for(|| controller.latest().is_some_and(|v| v.frame.is_none()));
    controller.set_display_active(true);
    wait_for(|| controller.latest().is_some_and(|v| v.frame.is_some()));
    let shown = controller.latest().unwrap();
    let frame = shown.frame.as_ref().unwrap();
    assert_eq!(frame.display_offset(), offset);
    assert_eq!(frame.selection(), selection.as_ref());
    assert_eq!(
        frame
            .cells()
            .iter()
            .map(|c| (c.point, c.cell.clone()))
            .collect::<Vec<_>>(),
        cells
    );
    assert_eq!(controller.receipts(), receipt);
    assert_eq!(controller.generation(), generation);
    assert!(gate.writes.lock().unwrap().is_empty());
    controller.dispose();
}

#[test]
fn final_frame_without_runtime_is_republished_after_display_hide_show() {
    let (leaf, gate) = running_leaf();
    let worker = observation::Worker::start(leaf.controller.clone()).unwrap();
    let mut first = None;
    wait_for(|| {
        if let Some(update) = worker.poll() {
            first = update.frame.or(first);
        }
        first.is_some()
    });
    let generation = leaf.controller.generation();
    // The close fixture is blocked by default; release its original close.
    gate.release(Err("synthetic close uncertainty".into()));
    leaf.controller.close(777, generation).unwrap();
    wait_for(|| {
        leaf.controller
            .latest()
            .is_some_and(|v| v.state == TerminalState::CloseFailed)
    });
    let final_sequence = leaf.controller.latest().unwrap().sequence;
    worker.set_display_active(false);
    assert!(super::super::mailbox::resolve(first.unwrap()).is_none());
    worker.set_display_active(true);
    let mut fresh = None;
    wait_for(|| {
        if let Some(update) = worker.poll() {
            fresh = update.frame.or(fresh);
        }
        fresh.is_some_and(|notice| super::super::mailbox::resolve(notice).is_some())
            && leaf
                .controller
                .latest()
                .is_some_and(|value| value.sequence > final_sequence)
    });
    assert!(leaf.controller.latest().unwrap().sequence > final_sequence);
    assert_eq!(leaf.controller.generation(), generation);
    assert_eq!(leaf.controller.receipts().close.unwrap().request, 777);
    worker.stop_guard().stop();
    leaf.controller.dispose();
}

#[test]
fn close_while_hidden_retains_a_final_screen_for_idle_reactivation() {
    let (leaf, gate) = running_leaf();
    wait_for(|| leaf.controller.latest().is_some_and(|v| v.frame.is_some()));
    let generation = leaf.controller.generation();
    leaf.controller.set_display_active(false);
    wait_for(|| leaf.controller.latest().is_some_and(|v| v.frame.is_none()));
    gate.release(Ok(()));
    leaf.controller.close(778, generation).unwrap();
    wait_for(|| {
        leaf.controller
            .latest()
            .is_some_and(|v| v.state == TerminalState::Closed && v.frame.is_some())
    });
    let settled = leaf.controller.latest().unwrap();
    leaf.controller.set_display_active(true);
    wait_for(|| {
        leaf.controller
            .latest()
            .is_some_and(|v| v.sequence > settled.sequence && v.frame.is_some())
    });
    let shown = leaf.controller.latest().unwrap();
    assert!(Arc::ptr_eq(
        settled.frame.as_ref().unwrap(),
        shown.frame.as_ref().unwrap()
    ));
    assert_eq!(shown.generation, generation);
    assert_eq!(leaf.controller.receipts().close.unwrap().request, 778);
    assert!(gate.writes.lock().unwrap().is_empty());
    leaf.controller.dispose();
}

fn running_fixture() -> (TerminalLeaf, Arc<CloseGate>, Observation, TerminalActions) {
    let (leaf, gate) = running_leaf();
    let observed = Observation::new(None, true, None, None, None);
    install_retirement(&leaf, &observed);
    *leaf.observation.borrow_mut() = Some(observed.clone());
    observed.status.set(Some(status(
        TerminalState::Running,
        leaf.controller.generation(),
        false,
    )));
    observed.body_mounted.set(true);
    let actions = terminal_actions(leaf.clone(), None, copy());
    (leaf, gate, observed, actions)
}

#[test]
fn admitted_external_close_retains_decision_while_completion_is_withheld() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (leaf, gate, observed, actions)) = create_root(running_fixture);
    assert_ne!(leaf.controller.generation(), 0);
    (actions.close)();
    (actions.confirm_close)();
    // Release before asserting so a RED failure cannot strand the mock worker.
    let retained = actions.confirmation_open.get();
    let cancel_disabled = !actions.can_cancel_close.get();
    let confirm_disabled = !actions.can_confirm_close.get();
    let attempts = observed.requests.get();
    (actions.cancel_close)();
    (actions.confirm_close)();
    gate.release(Ok(()));
    assert!(
        retained,
        "accepted close must retain the external decision until its exact result"
    );
    assert!(cancel_disabled && confirm_disabled);
    assert!(actions.confirmation_open.get());
    assert_eq!(observed.requests.get(), attempts, "no replay");
    owner.dispose();
}

fn deliver_close_update(
    observed: &Observation,
    next: Option<observation::Status>,
    receipt: Option<TerminalReceipt>,
) {
    observed.update(observation::Update {
        stroke: None,
        clipboard: None,
        geometry: None,
        frame: None,
        status: next,
        terminal_receipt: None,
        close_receipt: receipt,
        failure: None,
        can_resume: false,
        admission_ready: true,
    });
}

#[test]
fn recovered_admission_clears_rejection_but_never_acknowledges_io_failure() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    {
        let (owner, observed) = create_root(|| Observation::new(None, true, None, None, None));
        observed.failure.set(Some(
            "Terminal input queue is full. Input was not sent.".into(),
        ));
        deliver_close_update(&observed, None, None);
        assert_eq!(observed.failure.get(), None);
        observed
            .failure
            .set(Some("original write outcome is unknown".into()));
        observed.failure_id.set(Some(7));
        deliver_close_update(&observed, None, None);
        assert_eq!(
            observed.failure.get().as_deref(),
            Some("original write outcome is unknown")
        );
        assert_eq!(observed.failure_id.get(), Some(7));
        owner.dispose();
    }
}

fn deliver_controller_close(
    observed: &Observation,
    controller: &TerminalController,
    receipt: Option<TerminalReceipt>,
) {
    // A nonblocking snapshot can be absent under contention. Retain the sample
    // that satisfied readiness instead of racing another try_lock afterward.
    let mut view = None;
    wait_for(|| {
        view = controller.latest();
        view.is_some()
    });
    let view = view.unwrap();
    let mut next = status(view.state, view.generation, view.can_start);
    next.detail = view.detail.clone();
    deliver_close_update(observed, Some(next), receipt);
}

#[test]
fn real_delayed_close_retains_unknown_until_exact_success_and_never_replays() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (leaf, gate, observed, actions)) = create_root(running_fixture);
    (actions.close)();
    let generation = leaf.controller.generation();
    assert_eq!(actions.close_decision.get().unwrap().generation, generation);
    (actions.confirm_close)();
    let pending = actions.close_decision.get().unwrap();
    assert_eq!(pending.phase, TerminalClosePhase::Pending);
    assert_eq!(pending.request, Some(1));
    wait_for(|| {
        leaf.controller
            .latest()
            .is_some_and(|v| v.state == TerminalState::Closing && v.detail.is_some())
    });
    assert!(leaf.controller.receipts().close.is_none());
    deliver_controller_close(&observed, &leaf.controller, None);
    assert!(matches!(
        actions.close_decision.get().unwrap().phase,
        TerminalClosePhase::Unknown(_)
    ));
    assert!(!actions.can_cancel_close.get());
    assert!(!actions.can_confirm_close.get());
    (actions.cancel_close)();
    (actions.confirm_close)();
    (actions.close)();
    assert_eq!(observed.requests.get(), 1);
    assert_eq!(gate.calls.load(Ordering::SeqCst), 1);

    // Host corruption/stale delivery fences are tested explicitly. These are
    // not fabricated process-completion evidence: the real receipt follows.
    for (kind, request, generation) in [
        (TerminalReceiptKind::Close, 2, generation),
        (TerminalReceiptKind::Close, 1, generation + 1),
        (TerminalReceiptKind::Launch, 1, generation),
    ] {
        deliver_close_update(
            &observed,
            Some(status(TerminalState::Closed, generation, false)),
            Some(TerminalReceipt {
                kind,
                request,
                generation,
                result: Ok(()),
            }),
        );
        assert!(
            actions.confirmation_open.get(),
            "only the exact close may settle"
        );
    }
    gate.release(Ok(()));
    let mut receipt = None;
    wait_for(|| {
        receipt = leaf.controller.receipts().close;
        receipt.is_some()
    });
    let receipt = receipt.unwrap();
    assert_eq!(receipt.request, pending.request.unwrap());
    assert_eq!(receipt.generation, pending.generation);
    assert_eq!(receipt.result, Ok(()));
    deliver_controller_close(&observed, &leaf.controller, Some(receipt));
    assert!(!actions.confirmation_open.get());
    assert_eq!(gate.calls.load(Ordering::SeqCst), 1);
    owner.dispose();
}

#[test]
fn admission_refusal_is_retained_failed_dismiss_only_not_an_orphan_pending() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (leaf, gate, observed, actions)) = create_root(running_fixture);
    (actions.close)();
    leaf.controller.dispose();
    (actions.confirm_close)();
    let decision = actions.close_decision.get().unwrap();
    assert_eq!(decision.request, Some(1));
    assert_eq!(
        decision.phase,
        TerminalClosePhase::Failed("Terminal observation is closed".into())
    );
    assert!(actions.can_cancel_close.get());
    assert!(!actions.can_confirm_close.get());
    (actions.confirm_close)();
    assert_eq!(observed.requests.get(), 1);
    assert_eq!(gate.calls.load(Ordering::SeqCst), 0);
    assert!(leaf.controller.receipts().close.is_none());
    (actions.cancel_close)();
    assert!(!actions.confirmation_open.get());
    (actions.close)();
    assert!(
        !actions.confirmation_open.get(),
        "refusal is not a retry affordance"
    );
    owner.dispose();
}

#[test]
fn real_admitted_error_is_unknown_not_a_definitive_failure() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (leaf, gate, observed, actions)) = create_root(running_fixture);
    (actions.close)();
    (actions.confirm_close)();
    gate.release(Err("close transport lost reply".into()));
    let mut receipt = None;
    wait_for(|| {
        receipt = leaf.controller.receipts().close;
        receipt.is_some()
    });
    deliver_controller_close(&observed, &leaf.controller, receipt.clone());
    assert_eq!(
        actions.close_decision.get().unwrap().phase,
        TerminalClosePhase::Unknown("close transport lost reply".into())
    );
    assert!(!actions.can_cancel_close.get());
    assert!(!actions.can_confirm_close.get());
    (actions.cancel_close)();
    (actions.confirm_close)();
    assert!(actions.confirmation_open.get());
    assert_eq!(observed.requests.get(), 1);
    assert_eq!(gate.calls.load(Ordering::SeqCst), 1);
    owner.dispose();
    // Late worker work and retained callbacks are inert before signal access.
    deliver_controller_close(&observed, &leaf.controller, receipt);
    (actions.close)();
    (actions.confirm_close)();
    (actions.cancel_close)();
}

#[test]
fn matching_generation_cancel_and_composition_do_not_admit_close() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (leaf, gate, observed, actions)) = create_root(running_fixture);
    (actions.close)();
    observed.composing.set(true);
    (actions.confirm_close)();
    (actions.cancel_close)();
    assert_eq!(
        actions.close_decision.get().unwrap().phase,
        TerminalClosePhase::Confirming
    );
    assert_eq!(observed.requests.get(), 0);
    observed.composing.set(false);
    (actions.cancel_close)();
    assert!(!actions.confirmation_open.get());
    assert_eq!(observed.requests.get(), 0);
    assert_eq!(gate.calls.load(Ordering::SeqCst), 0);
    assert!(leaf.controller.receipts().close.is_none());
    owner.dispose();
}

#[test]
fn entry_projection_is_identity_specific_and_pending_is_one_shot() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (observed, attached, launch, attach)) = create_root(|| {
        let launch_leaf = leaf();
        let observed = Observation::new(None, true, None, None, None);
        *launch_leaf.observation.borrow_mut() = Some(observed.clone());
        observed
            .status
            .set(Some(status(TerminalState::Idle, 0, true)));
        let launch = terminal_actions(launch_leaf, None, copy());
        let attach_leaf = leaf();
        let attached = Observation::new(Some(42), true, None, None, None);
        attached
            .status
            .set(Some(status(TerminalState::Idle, 0, true)));
        *attach_leaf.observation.borrow_mut() = Some(attached.clone());
        let attach = terminal_actions(attach_leaf, Some(42), copy());
        (observed, attached, launch, attach)
    });
    assert!(launch.can_launch.get());
    assert!(!launch.can_attach.get());
    assert!(attach.can_attach.get());
    assert!(!attach.can_launch.get());
    observed.composing.set(true);
    attached.composing.set(true);
    (launch.launch)();
    (attach.attach)();
    assert_eq!(observed.requests.get(), 0);
    assert_eq!(attached.requests.get(), 0);
    observed.composing.set(false);
    attached.composing.set(false);
    (launch.attach)();
    (attach.launch)();
    assert_eq!(observed.requests.get(), 0);
    (launch.launch)();
    (launch.launch)();
    assert_eq!(
        observed.requests.get(),
        1,
        "one entry for this observation, never a retry"
    );
    assert!(!launch.can_launch.get());
    assert!(!launch.can_attach.get());
    (attach.attach)();
    (attach.attach)();
    assert_eq!(attached.requests.get(), 1);
    assert!(!attach.can_attach.get());
    owner.dispose();
}

#[test]
fn retiring_owner_stops_worker_and_releases_action_capabilities_without_process_close() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let opener = Arc::new(Opener::default());
    let (owner, (leaf, observed, worker, actions)) = create_root(|| {
        let original = leaf();
        let leaf = TerminalLeaf::new(original.controller, original.scope, opener.clone());
        let worker = observation::Worker::start(leaf.controller.clone()).unwrap();
        let observed = Observation::new(None, true, Some(worker.clone()), None, None);
        install_retirement(&leaf, &observed);
        *leaf.observation.borrow_mut() = Some(observed.clone());
        let actions = terminal_actions(leaf.clone(), None, copy());
        (leaf, observed, worker, actions)
    });
    assert_eq!(
        Arc::strong_count(&opener),
        3,
        "leaf and live launch capability"
    );
    owner.dispose();
    assert!(!observed.alive.get());
    assert_eq!(
        Arc::strong_count(&opener),
        2,
        "retirement releases action capability"
    );
    assert!(leaf.observation.borrow().as_ref().unwrap().worker.is_none());
    assert_eq!(
        worker.submit(super::super::protocol::Event {
            mount: 0,
            sequence: 1,
            generation: 0,
            stroke_revision: 0,
            command: super::super::protocol::Command::Dispose,
        }),
        Err("Terminal view is closed".into())
    );
    (actions.launch)();
    (actions.attach)();
    (actions.close)();
    assert_eq!(opener.0.load(Ordering::SeqCst), 0);
    assert!(leaf.controller.receipts().close.is_none());
}

#[test]
fn retiring_owner_detaches_without_close_and_old_callbacks_cannot_reenter() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (leaf, observed, actions)) = create_root(|| {
        let leaf = leaf();
        let observed = initialize(&leaf, None, Err("unavailable".into()));
        let actions = terminal_actions(leaf.clone(), None, copy());
        (leaf, observed, actions)
    });
    owner.dispose();
    assert!(!observed.alive.get());
    assert!(leaf.observation.borrow().as_ref().unwrap().worker.is_none());
    (actions.launch)();
    (actions.attach)();
    (actions.close)();
    assert_eq!(observed.requests.get(), 0);
    assert!(leaf.controller.receipts().close.is_none());
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| observation(&leaf, None)))
            .is_err()
    );
}

#[test]
fn returning_from_settings_only_restores_the_selected_grid_once() {
    use nsh_core::element::JsEvent;

    use crate::view::PanelFocus;
    thread_local! {
        static SHOW: Cell<bool> = const { Cell::new(true) };
        static ENTERED: Cell<usize> = const { Cell::new(0) };
    }
    #[component]
    fn SplitTerminals() -> impl IntoElement {
        let visible = signal(true);
        let t = set_interval(Duration::from_millis(16), move || visible.set(SHOW.get()));
        cleanup(move || t.cancel());
        let pane = |selected: bool| {
            let (leaf, _gate) = running_leaf();
            let target = PanelFocus::new(move || visible.get() && selected);
            let leaf = leaf
                .with_visibility(move || visible.get())
                .with_focus(target.clone());
            let body = terminal_body(leaf, None, copy());
            let r = element_ref();
            r.on_focus_in(move || {
                assert!(selected && SHOW.get());
                target.entered();
                ENTERED.set(ENTERED.get() + 1);
            });
            view().flex_1().element_ref(&r).child(body)
        };
        view()
            .flex_row()
            .w_full()
            .h_full()
            .child(pane(false))
            .child(pane(true))
    }
    let mut requests = Vec::new();
    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut core = Core::new(ApproxTextEngine, nsh_core::Size::new(px(800.), px(400.)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SplitTerminals>(|| ()));
    // Apply host focus commands one frame later, including the resulting
    // focus events. Any feedback loop would keep producing new commands.
    let mut prev = None;
    let mut pending = vec![];
    for step in 0..125 {
        if step == 15 {
            SHOW.set(false);
            if let Some(old) = prev.take() {
                core.set_states(old, 0);
                core.run_frame(clock.now());
            }
        }
        if step == 25 {
            SHOW.set(true);
        }
        clock.advance_to(clock.now() + Duration::from_millis(16));
        for id in std::mem::take(&mut pending) {
            if let Some(old) = prev.replace(id) {
                core.set_states(old, 0);
            }
            core.set_states(id, nsh_core::tailwind::state::FOCUSED);
        }
        for _ in 0..4 {
            core.run_component_tasks();
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    if let nsh_core::MountItem::Command {
                        id,
                        command: nsh_core::Command::Focus,
                    } = item
                    {
                        requests.push(step);
                        pending.push(id);
                    }
                }
            }
            let mut e = Vec::new();
            core.take_events(&mut e);
            for event in e {
                match event {
                    JsEvent::Event(id, k, p) => {
                        core.component_event(id, k, &p);
                    }
                    JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => {
                        core.component_layout(host, id, &listener, frame);
                    }
                    _ => {}
                }
            }
        }
    }

    assert_eq!(requests.len(), 2, "focus requests at frames {requests:?}");
    assert!(requests[0] < 15 && requests[1] >= 25);
    assert_eq!(ENTERED.get(), 2);
}

#[test]
fn initial_status_seeds_launching_when_admitted_and_running_once_started() {
    let base = leaf();
    assert!(
        observation::Status::initial_for(&base.controller).is_none(),
        "unlaunched idle controller stays None/NotStarted"
    );

    let gate = Arc::new(CloseGate::default());
    base.controller
        .launch_once(910, base.scope.clone(), Arc::new(GatedOpen(gate)))
        .unwrap();
    let initial =
        observation::Status::initial_for(&base.controller).expect("admitted launch seeds status");
    assert!(
        matches!(
            initial.state,
            TerminalState::Launching | TerminalState::Running
        ),
        "admitted launch must not flash Idle/NotStarted, got {:?}",
        initial.state
    );
    assert!(!initial.can_start);

    wait_for(|| {
        base.controller
            .latest()
            .is_some_and(|view| view.state == TerminalState::Running)
    });
    let running = observation::Status::initial_for(&base.controller).expect("running status");
    assert_eq!(running.state, TerminalState::Running);
}

#[test]
fn worker_claims_pointer_custody_before_publishing_first_generation_frame() {
    let (leaf, _gate) = running_leaf();
    let worker = observation::Worker::start(leaf.controller.clone()).unwrap();
    let _cleanup = worker.stop_guard();

    let mut frame = None;
    wait_for(|| {
        if let Some(update) = worker.poll()
            && let Some(notice) = update.frame
        {
            frame = super::super::mailbox::resolve(notice);
        }
        frame.is_some()
    });
    let frame = frame.unwrap();
    let resize = super::super::protocol::Event {
        mount: frame.mount,
        sequence: 1,
        generation: frame.generation,
        stroke_revision: 0,
        command: super::super::protocol::Command::Resize {
            rows: 30,
            columns: 100,
            width: 8,
            height: 18,
        },
    };
    assert!(
        worker.submit_resize(resize),
        "pointer custody must already be ready when first generation frame publishes"
    );
}

#[test]
fn unfocused_running_terminal_shows_centered_focus_button_without_rendering_grid() {
    use std::collections::VecDeque;

    struct UnfocusedPty {
        output: Arc<Mutex<VecDeque<PtyRead>>>,
        wake: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
        focused: Arc<AtomicBool>,
        focus_calls: Arc<AtomicUsize>,
    }
    impl Pty for UnfocusedPty {
        fn id(&self) -> u64 {
            77
        }
        fn mapped_cursor(&self) -> u64 {
            0
        }
        fn initial_focus_owned(&self) -> bool {
            self.focused.load(Ordering::Acquire)
        }
        fn read(&self, _: u64) -> Result<PtyRead, String> {
            unreachable!("event driven")
        }
        fn try_pull(&self, _: u64) -> Result<Option<PtyRead>, String> {
            Ok(self.output.lock().unwrap().pop_front())
        }
        fn set_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
            *self.wake.lock().unwrap() = Some(wake);
        }
        fn event_driven(&self) -> bool {
            true
        }
        fn split_control(&self) -> Option<Box<dyn Pty>> {
            Some(Box::new(Self {
                output: self.output.clone(),
                wake: self.wake.clone(),
                focused: self.focused.clone(),
                focus_calls: self.focus_calls.clone(),
            }))
        }
        fn write(&self, _: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn resize(&self, _: TerminalSize) -> Result<(), String> {
            Ok(())
        }
        fn focus(&self, _: Option<TerminalSize>) -> Result<(), String> {
            self.focus_calls.fetch_add(1, Ordering::AcqRel);
            self.focused.store(true, Ordering::Release);
            self.output.lock().unwrap().push_back(PtyRead {
                bytes: b"hello".to_vec(),
                next: 5,
                gap: false,
                replay_prelude: Vec::new(),
                status: PtyStatus::Running,
                program_status: None,
                agent: None,
                focus_owned: true,
                size: None,
            });
            if let Some(wake) = self.wake.lock().unwrap().clone() {
                wake();
            }
            Ok(())
        }
        fn close(&self) -> Result<(), String> {
            Ok(())
        }
    }
    struct UnfocusedOpen(
        Arc<Mutex<VecDeque<PtyRead>>>,
        Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
        Arc<AtomicBool>,
        Arc<AtomicUsize>,
    );
    impl PtyOpen for UnfocusedOpen {
        fn open_terminal(
            &self,
            _: TerminalSize,
            _: &WorkspaceTerminalId,
        ) -> Result<Box<dyn Pty>, String> {
            Ok(Box::new(UnfocusedPty {
                output: self.0.clone(),
                wake: self.1.clone(),
                focused: self.2.clone(),
                focus_calls: self.3.clone(),
            }))
        }
        fn attach(&self, _: u64) -> Result<Box<dyn Pty>, String> {
            self.open_terminal(TerminalSize::default(), &WorkspaceTerminalId::new())
        }
    }

    let output = Arc::new(Mutex::new(VecDeque::new()));
    let wake = Arc::new(Mutex::new(None));
    let focused = Arc::new(AtomicBool::new(false));
    let focus_calls = Arc::new(AtomicUsize::new(0));
    let base = leaf();
    base.controller
        .launch_once(
            1001,
            base.scope.clone(),
            Arc::new(UnfocusedOpen(
                output.clone(),
                wake.clone(),
                focused.clone(),
                focus_calls.clone(),
            )),
        )
        .unwrap();
    wait_for(|| {
        base.controller
            .latest()
            .is_some_and(|view| view.state == TerminalState::Running && !view.focus_owned)
    });

    thread_local! {
        static UNFOCUSED_LEAF: RefCell<Option<TerminalLeaf>> = const { RefCell::new(None) };
    }
    #[component]
    fn UnfocusedFixture() -> impl IntoElement {
        let leaf = UNFOCUSED_LEAF
            .with(|slot| slot.borrow_mut().take())
            .unwrap();
        terminal_body(leaf, None, copy())
    }
    UNFOCUSED_LEAF.with(|slot| *slot.borrow_mut() = Some(base.clone()));
    let size = Size::new(Points(800.0), Points(600.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<UnfocusedFixture>(|| ()));
    let batch = core.commit().expect("initial mount batch");
    let find_confirm = |batch: &nsh_core::MountBatch| {
        batch.items.iter().find_map(|item| match item {
            nsh_core::MountItem::ViewProps { id, props }
                if props.test_id.as_deref() == Some("terminal-focus-confirm") =>
            {
                Some(*id)
            }
            _ => None,
        })
    };
    let btn = find_confirm(&batch)
        .expect("unfocused running terminal must show centered focus confirm button");
    assert!(
        base.controller.latest().unwrap().frame.is_none(),
        "unfocused terminal must not capture display frames"
    );

    // 1. Tab title stays synced via daemon output metadata while unfocused with zero frame capture.
    let title_seq = b"\x1b]2;remote-tab-title\x07";
    output.lock().unwrap().push_back(PtyRead {
        bytes: title_seq.to_vec(),
        next: title_seq.len() as u64,
        gap: false,
        replay_prelude: Vec::new(),
        status: PtyStatus::Running,
        program_status: None,
        agent: None,
        focus_owned: false,
        size: None,
    });
    if let Some(wake) = wake.lock().unwrap().clone() {
        wake();
    }
    wait_for(|| {
        base.controller
            .latest()
            .is_some_and(|view| view.title == "remote-tab-title")
    });
    assert!(
        base.controller.latest().unwrap().frame.is_none(),
        "unfocused terminal must remain frame-free after background title update"
    );

    // 2. Pressing the confirm button sends explicit focus and switches to rendering.
    core.component_event(
        btn,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    let _ = core.commit();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        core.run_component_tasks();
        let _ = core.commit();
        if focus_calls.load(Ordering::Acquire) == 1
            && base
                .controller
                .latest()
                .is_some_and(|view| view.focus_owned && view.frame.is_some())
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "confirming focus did not switch terminal to rendering"
        );
        std::thread::sleep(Duration::from_millis(16));
    }

    // 3. Another client claiming focus demotes this client back to standby and re-shows button.
    focused.store(false, Ordering::Release);
    output.lock().unwrap().push_back(PtyRead {
        bytes: Vec::new(),
        next: title_seq.len() as u64 + 5,
        gap: false,
        replay_prelude: Vec::new(),
        status: PtyStatus::Running,
        program_status: None,
        agent: None,
        focus_owned: false,
        size: None,
    });
    if let Some(wake) = wake.lock().unwrap().clone() {
        wake();
    }
    let mut remounted_btn = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        core.run_component_tasks();
        if let Some(batch) = core.commit()
            && find_confirm(&batch).is_some()
        {
            remounted_btn = true;
        }
        if remounted_btn
            && base
                .controller
                .latest()
                .is_some_and(|view| !view.focus_owned && view.frame.is_none())
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "losing focus did not demote terminal back to unfocused confirm overlay"
        );
        std::thread::sleep(Duration::from_millis(16));
    }
}

#[test]
fn failed_terminal_with_frame_keeps_grid_visible_unless_no_process() {
    use nsh_core::MountItem;

    use crate::view::page::TerminalPageText;

    // Obtain a real frame Notice from a short-lived running leaf, then stop its worker.
    let (sample_leaf, _gate) = running_leaf();
    let sample_worker = observation::Worker::start(sample_leaf.controller.clone()).unwrap();
    let mut sample_notice = None;
    wait_for(|| {
        if let Some(update) = sample_worker.poll()
            && let Some(notice) = update.frame
        {
            sample_notice = Some(notice);
        }
        sample_notice.is_some()
    });
    let sample_notice = sample_notice.expect("captured frame notice");
    drop(sample_worker);
    sample_leaf.controller.dispose();

    let copy_labels: TerminalPageCopy = Rc::new(|msg| match msg {
        TerminalPageText::Failed => "FAILED_TITLE".into(),
        TerminalPageText::RestoreUnavailable => "RESTORE_MISSING".into(),
        TerminalPageText::Error(detail) => detail,
        _ => String::new(),
    });

    thread_local! {
        static STATE_SLOT: RefCell<Option<(
            TerminalLeaf,
            TerminalPageCopy,
            super::super::mailbox::Notice,
        )>> = const { RefCell::new(None) };
    }

    #[component]
    fn FailedGridFixture() -> impl IntoElement {
        let (leaf, copy, sample_notice) = STATE_SLOT.with(|s| s.borrow_mut().take()).unwrap();
        let mut initial_failed = status(TerminalState::Failed, 1, false);
        initial_failed.detail = Some("link lost".into());
        let status_sig = signal(Some(initial_failed));
        let frame_sig = signal(Some(sample_notice));
        let observed = Observation::new(None, true, None, None, None);
        effect(move || {
            observed.status.set(status_sig.get());
            observed.frame.set(frame_sig.get());
        });
        *leaf.observation.borrow_mut() = Some(observed);
        view()
            .child(
                nsh_base::button()
                    .test_id("set-no-process")
                    .on_press(move || {
                        let mut missing = status(TerminalState::Failed, 1, false);
                        missing.no_process = true;
                        status_sig.set(Some(missing));
                    }),
            )
            .child(
                nsh_base::button()
                    .test_id("set-no-frame")
                    .on_press(move || {
                        let mut failed_empty = status(TerminalState::Failed, 1, false);
                        failed_empty.detail = Some("link lost".into());
                        status_sig.set(Some(failed_empty));
                        frame_sig.set(None);
                    }),
            )
            .child(terminal_body(leaf, None, copy))
    }

    let collect_batch =
        |core: &mut Core<ApproxTextEngine>| -> (Vec<String>, Vec<(String, nsh_core::NodeId)>) {
            let mut texts = Vec::new();
            let mut ids = Vec::new();
            while let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::Text { text, .. } => texts.push(text.text.clone()),
                        MountItem::ViewProps { id, props } => {
                            if let Some(tid) = props.test_id {
                                ids.push((tid.to_string(), id));
                            }
                        }
                        _ => {}
                    }
                }
            }
            (texts, ids)
        };

    STATE_SLOT.with(|s| *s.borrow_mut() = Some((leaf(), copy_labels, sample_notice)));
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(800.0), Points(600.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<FailedGridFixture>(|| ()));
    core.run_component_tasks();
    let (texts, ids) = collect_batch(&mut core);
    let find_btn = |name: &str| {
        ids.iter()
            .find_map(|(tid, id)| (tid == name).then_some(*id))
            .unwrap_or_else(|| panic!("missing button {name}"))
    };
    let no_process_btn = find_btn("set-no-process");
    let no_frame_btn = find_btn("set-no-frame");

    assert!(
        !texts
            .iter()
            .any(|t| t == "FAILED_TITLE" || t == "RESTORE_MISSING"),
        "Failed with captured frame and live process must keep grid visible, got {texts:?}"
    );

    // Setting no_process = true switches to the RestoreUnavailable notice.
    assert!(core.component_event(
        no_process_btn,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    let (texts, _) = collect_batch(&mut core);
    assert!(
        texts.iter().any(|t| t == "RESTORE_MISSING"),
        "Failed with no_process must show RestoreUnavailable notice, got {texts:?}"
    );

    // Dropping the captured frame with no_process = false shows Failed notice.
    assert!(core.component_event(
        no_frame_btn,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    core.run_component_tasks();
    let (texts, _) = collect_batch(&mut core);
    assert!(
        texts.iter().any(|t| t == "FAILED_TITLE"),
        "Failed with no captured frame must show Failed notice, got {texts:?}"
    );
}
