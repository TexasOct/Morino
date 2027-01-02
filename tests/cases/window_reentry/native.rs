use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use morino_api::{BackendId, WorkspaceKey};
use morino_client::platform::native::NativeView;
use morino_domain::workspace::{WorkspaceId, WorkspaceTerminalId};
use morino_ui_terminal::{
    controller::{PointerClaimError, TerminalController, TerminalScope, TerminalState},
    pty::{Pty, PtyOpen, PtyRead, PtyStatus},
    runtime::TerminalSize,
    view::{self, TerminalLeaf},
};
use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId,
    element::{AnyValue, Children, PropError, PropSpec, Slot, TsTypes},
    geometry::{Points, size},
    prelude::*,
};
use objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSCursor, NSEvent,
    NSEventModifierFlags, NSEventType, NSView, NSWindow, NSWindowDidBecomeKeyNotification,
    NSWindowDidResignKeyNotification, NSWindowStyleMask,
};
use objc2_foundation::{NSNotificationCenter, NSPoint, NSRange, NSRect, NSSize, NSString};
use serde_json::Value;

type Events = Rc<RefCell<Vec<(String, Value)>>>;

#[derive(Default)]
struct Lane {
    hidden: AtomicBool,
    output: Mutex<Vec<u8>>,
    writes: Mutex<Vec<Vec<u8>>>,
    gate: Mutex<(bool, bool)>,
    write_failure: Mutex<Option<String>>,
    opens: AtomicUsize,
    attaches: AtomicUsize,
    closes: AtomicUsize,
    wake: Condvar,
}
impl Lane {
    fn unblock(&self) {
        self.gate.lock().unwrap().0 = false;
        self.wake.notify_all();
    }
}
struct MemoryPty(Arc<Lane>);
impl Pty for MemoryPty {
    fn id(&self) -> u64 {
        42
    }
    fn mapped_cursor(&self) -> u64 {
        0
    }
    fn read(&self, cursor: u64) -> Result<PtyRead, String> {
        let bytes: Vec<_> = self.0.output.lock().unwrap().drain(..).collect();
        Ok(PtyRead {
            next: cursor + bytes.len() as u64,
            bytes,
            gap: false,
            replay_prelude: vec![],
            status: PtyStatus::Running,
            program_status: None,
            agent: None,
            focus_owned: true,
            size: None,
        })
    }
    fn write(&self, bytes: &[u8]) -> Result<(), String> {
        let mut gate = self.0.gate.lock().unwrap();
        if gate.0 {
            gate.1 = true;
            self.0.wake.notify_all();
            let (guard, timeout) = self
                .0
                .wake
                .wait_timeout_while(gate, Duration::from_secs(8), |g| g.0)
                .unwrap();
            gate = guard;
            if timeout.timed_out() && gate.0 {
                return Err("synthetic gate timed out".into());
            }
        }
        drop(gate);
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
        self.0.closes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
struct Open(Arc<Lane>);
impl PtyOpen for Open {
    fn open_terminal(
        &self,
        _: TerminalSize,
        _: &WorkspaceTerminalId,
    ) -> Result<Box<dyn Pty>, String> {
        self.0.opens.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(MemoryPty(self.0.clone())))
    }
    fn attach(&self, _: u64) -> Result<Box<dyn Pty>, String> {
        self.0.attaches.fetch_add(1, Ordering::SeqCst);
        Err("no reattachment allowed".into())
    }
}

// Root props are Rust-only. The sink is fixture-local, never global terminal state.
#[derive(Default)]
struct Probe {
    failure: Option<String>,
    can_resume: bool,
    admission_refusals: usize,
    opened_files: Vec<std::path::PathBuf>,
}
#[derive(Clone)]
struct Props {
    controller: TerminalController,
    lane: Arc<Lane>,
    probe: Arc<Mutex<Probe>>,
}
impl PartialEq for Props {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.lane, &other.lane)
    }
}
impl nsh_core::element::Props for Props {
    fn spec(_: &mut TsTypes) -> Vec<PropSpec> {
        vec![]
    }
    fn initial() -> Self {
        Self {
            controller: TerminalController::start().unwrap(),
            lane: Arc::default(),
            probe: Arc::default(),
        }
    }
    fn set(&mut self, name: &str, _: Option<AnyValue>) -> Result<bool, PropError> {
        Err(PropError(format!("Rust-only fixture prop: {name}")))
    }
    fn set_slot(&mut self, _: &str, _: Option<Slot>) -> bool {
        false
    }
    fn set_children(&mut self, _: Children) -> bool {
        false
    }
}
struct Root;
impl Component for Root {
    type Props = Props;
    type Event = NoEvent;
    fn view(props: Props, _: Scope<NoEvent>) -> impl IntoElement {
        let scope = TerminalScope::new(
            WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::new(),
            },
            std::env::temp_dir(),
            WorkspaceTerminalId::new(),
        );
        let visibility = signal(true);
        let lane = props.lane.clone();
        set_interval(Duration::from_millis(16), move || {
            visibility.set(!lane.hidden.load(Ordering::Acquire))
        });
        let opener = Arc::new(Open(props.lane));
        props
            .controller
            .launch(900, scope.clone(), opener.clone())
            .unwrap();
        let file_probe = props.probe.clone();
        let leaf = TerminalLeaf::new(props.controller, scope, opener)
            .with_visibility(move || visibility.get())
            .with_file_open(Rc::new(move |target| {
                file_probe
                    .lock()
                    .unwrap()
                    .opened_files
                    .push(target.path.clone());
                true
            }));
        let recovery = view::terminal_input_recovery(leaf.clone(), None);
        let probe = props.probe.clone();
        effect(move || {
            let mut probe = props.probe.lock().unwrap();
            probe.failure = recovery.failure.get().map(|failure| failure.message);
            probe.can_resume = recovery.can_resume.get();
        });
        view::terminal_body(
            leaf,
            None,
            Rc::new(move |request| {
                if let view::TerminalPageText::Error(message) = request
                    && message == "Terminal input queue is full. Input was not sent."
                {
                    probe.lock().unwrap().admission_refusals += 1;
                    return message;
                }
                String::new()
            }),
        )
    }
}

struct Fixture {
    core: Core<ApproxTextEngine>,
    host: Box<dyn NativeView>,
    grid: Retained<NSView>,
    events: Events,
    history: Vec<(String, Value)>,
    texts: HashMap<NodeId, String>,
    stroke: Option<Value>,
    geometry_confirmed: bool,
    defer_display_show: bool,
    frame_notice: Option<Value>,
    deferred_frame_after: Option<u64>,
    deferred_frame_notice: Option<Value>,
    id: Option<NodeId>,
    controller: TerminalController,
    lane: Arc<Lane>,
    probe: Arc<Mutex<Probe>>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.lane.unblock();
        // Only this fixture's in-memory terminal is disposed; no daemon/session.
        self.controller.dispose();
    }
}
impl Fixture {
    fn new() -> Self {
        let controller = TerminalController::start().unwrap();
        let lane = Arc::new(Lane::default());
        // SGR button-event tracking, representative of a full-screen terminal program.
        lane.output
            .lock()
            .unwrap()
            .extend_from_slice(b"\x1b[?1002h\x1b[?1006h");
        let probe: Arc<Mutex<Probe>> = Arc::default();
        let p = Arc::clone(&probe);
        let c = controller.clone();
        let l = lane.clone();
        // Root factories require Send + Sync; only construct Rc props on their UI thread.
        let mut core = Core::new(ApproxTextEngine, size(Points(640.), Points(400.)));
        core.mount_root(&nsh_core::element::Root::new::<Root>(move || Props {
            controller: c.clone(),
            lane: l.clone(),
            probe: p.clone(),
        }));
        let events: Events = Rc::default();
        let sink = events.clone();
        let host = morino_client::platform::native::terminal::native_host(move |name, value| {
            sink.borrow_mut().push((name.into(), value))
        });
        let grid = host.view();
        grid.setFrameSize(NSSize::new(640., 400.));
        Self {
            core,
            host,
            grid,
            events,
            history: vec![],
            texts: HashMap::new(),
            stroke: None,
            geometry_confirmed: false,
            defer_display_show: false,
            frame_notice: None,
            deferred_frame_after: None,
            deferred_frame_notice: None,
            id: None,
            controller,
            lane,
            probe,
        }
    }
    fn pump(&mut self) {
        self.core.run_component_tasks();
        if let Some(batch) = self.core.commit() {
            for item in batch.items {
                match item {
                    MountItem::Text { id, text, .. } => {
                        self.texts.insert(id, text.text.clone());
                    }
                    MountItem::Delete { id } => {
                        self.texts.remove(&id);
                    }
                    MountItem::Component { id, name } if name.as_ref() == view::COMPONENT => {
                        self.id = Some(id)
                    }
                    MountItem::ComponentProps { id, props } if Some(id) == self.id => {
                        for (name, value) in props {
                            if name.as_ref() == view::FRAME_PROP {
                                self.frame_notice = value.clone();
                                if self.deferred_frame_after.is_some_and(|sequence| {
                                    value.as_ref().is_some_and(|notice| {
                                        notice["sequence"]
                                            .as_u64()
                                            .is_some_and(|next| next > sequence)
                                    })
                                }) {
                                    // Record the real NSH prop, but let the
                                    // scenario control its native delivery.
                                    self.deferred_frame_notice = value;
                                    continue;
                                }
                            }
                            if name.as_ref() == "displayActive"
                                && self.defer_display_show
                                && value.as_ref().is_some_and(|v| v.as_bool() == Some(true))
                            {
                                continue; // Explicit property-order regression below.
                            }
                            if name.as_ref() == "geometry" {
                                self.geometry_confirmed =
                                    value.as_ref().is_some_and(|v| v["state"] == "Confirmed");
                            }
                            if name.as_ref() == "stroke" {
                                self.stroke = value.clone();
                            }
                            self.host.set_prop(&name, value.as_ref());
                            if name.as_ref() == "frame" {
                                self.frame_notice = value;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let pending: Vec<_> = self.events.borrow_mut().drain(..).collect();
        for (name, data) in pending {
            self.history.push((name.clone(), data.clone()));
            assert!(
                self.core.component_event(
                    self.id.expect("mounted grid"),
                    EventKind::NativeEvent,
                    &EventPayload::Native {
                        name: name.into(),
                        data
                    }
                ),
                "real body must handle grid event"
            );
        }
    }
    fn until(&mut self, mut done: impl FnMut(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(12);
        loop {
            self.pump();
            if done(self) {
                return;
            }
            assert!(
                Instant::now() < end,
                "offscreen terminal loop deadline; recent events={:?}, recovery={:?}, stroke={:?}",
                &self.history[self.history.len().saturating_sub(8)..],
                self.probe.lock().unwrap().failure,
                self.stroke
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn ready(&mut self) {
        self.until(|f| {
            f.controller
                .latest()
                .is_some_and(|s| s.state == TerminalState::Running)
                && f.id.is_some()
                && f.geometry_confirmed
        });
        assert!(self.probe.lock().unwrap().failure.is_none());
    }
    fn committed(&self, text: &str) {
        let value = NSString::from_str(text);
        unsafe {
            let _: () = msg_send![&*self.grid, insertText: &*value, replacementRange: NSRange::new(usize::MAX, 0)];
        }
    }
    fn marked(&self, text: &str) {
        let value = NSString::from_str(text);
        unsafe {
            let _: () = msg_send![&*self.grid, setMarkedText: &*value, selectedRange: NSRange::new(0, 0), replacementRange: NSRange::new(usize::MAX, 0)];
        }
    }
    fn assert_incarnation(&self, generation: u64) {
        assert_eq!(self.controller.generation(), generation);
        assert_eq!(self.lane.opens.load(Ordering::SeqCst), 1);
        assert_eq!(self.lane.attaches.load(Ordering::SeqCst), 0);
        assert_eq!(self.lane.closes.load(Ordering::SeqCst), 0);
        let mut source = None;
        let mut sequence = 0;
        for (_, event) in &self.history {
            if event.get("command").is_none() {
                continue;
            }
            let mount = event["mount"].as_u64().unwrap();
            assert_eq!(*source.get_or_insert(mount), mount);
            assert_eq!(event["generation"], generation);
            let next = event["sequence"].as_u64().unwrap();
            assert!(
                next > sequence,
                "native sequence must remain ordered across re-entry"
            );
            sequence = next;
        }
        assert!(source.is_some());
        assert!(
            matches!(
                self.controller.try_claim_pointer(generation, u64::MAX),
                Err(PointerClaimError::OwnedByOtherMount)
            ),
            "native mount retains exact pointer custody"
        );
    }
    fn left_key(&self, flags: NSEventModifierFlags) {
        self.key(123, "\u{f702}", flags, false);
    }
    fn key(&self, code: u16, text: &str, flags: NSEventModifierFlags, through_window: bool) {
        let character = NSString::from_str(text);
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown, NSPoint::new(0., 0.), flags, 1.,
            self.grid.window().map_or(0, |w| w.windowNumber()), None,
            &character, &character, false, code).unwrap();
        if through_window {
            self.grid.window().unwrap().sendEvent(&event);
        } else {
            unsafe {
                let _: () = msg_send![&*self.grid, keyDown: &*event];
            }
        }
    }
    fn mouse(&self, kind: NSEventType, x: f64, y: f64, flags: NSEventModifierFlags) {
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, NSPoint::new(x, y), flags, 1., self.grid.window().map_or(0, |w| w.windowNumber()), None, 1, 1, 1.).unwrap();
        // Dispatch the real Objective-C responder selector, not protocol fabrication.
        unsafe {
            match kind {
                NSEventType::LeftMouseDown => {
                    let _: () = msg_send![&*self.grid, mouseDown: &*event];
                }
                NSEventType::LeftMouseUp => {
                    let _: () = msg_send![&*self.grid, mouseUp: &*event];
                }
                NSEventType::LeftMouseDragged => {
                    let _: () = msg_send![&*self.grid, mouseDragged: &*event];
                }
                NSEventType::MouseMoved => {
                    let _: () = msg_send![&*self.grid, mouseMoved: &*event];
                }
                NSEventType::RightMouseDown => {
                    let _: () = msg_send![&*self.grid, rightMouseDown: &*event];
                }
                NSEventType::RightMouseUp => {
                    let _: () = msg_send![&*self.grid, rightMouseUp: &*event];
                }
                _ => panic!("unsupported fixture mouse event"),
            }
        }
    }
}

// These owned windows never become visible or key. Notifications model the native
// boundary only; they are not evidence of real OS application/window activation.
struct Windows {
    app: Retained<NSApplication>,
    terminal: Retained<NSWindow>,
    other: Retained<NSWindow>,
}
impl Windows {
    fn new(grid: &NSView, mtm: MainThreadMarker) -> Self {
        let app = NSApplication::sharedApplication(mtm);
        let policy_changed = app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        assert_eq!(
            app.activationPolicy(),
            NSApplicationActivationPolicy::Prohibited,
            "owned app must prohibit activation before allocating windows (set returned {policy_changed})"
        );
        assert!(!app.isActive());
        let make = || unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0., 0.), NSSize::new(640., 400.)),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        let terminal = make();
        let other = make();
        terminal.contentView().unwrap().addSubview(grid);
        grid.setFrameSize(NSSize::new(640., 400.));
        assert!(terminal.makeFirstResponder(Some(grid)));
        Self {
            app,
            terminal,
            other,
        }
    }
    fn away_and_back(&self) {
        let center = NSNotificationCenter::defaultCenter();
        unsafe {
            center.postNotificationName_object(
                NSWindowDidResignKeyNotification,
                Some(self.terminal.as_ref()),
            );
            center.postNotificationName_object(
                NSWindowDidBecomeKeyNotification,
                Some(self.other.as_ref()),
            );
            center.postNotificationName_object(
                NSWindowDidResignKeyNotification,
                Some(self.other.as_ref()),
            );
            center.postNotificationName_object(
                NSWindowDidBecomeKeyNotification,
                Some(self.terminal.as_ref()),
            );
        }
        assert!(!self.app.isActive());
        assert!(!self.terminal.isVisible() && !self.other.isVisible());
        assert!(!self.terminal.isKeyWindow() && !self.other.isKeyWindow());
    }
}
impl Drop for Windows {
    fn drop(&mut self) {
        self.terminal.makeFirstResponder(None);
        self.terminal.setContentView(None);
        self.terminal.close();
        self.other.close();
    }
}

fn baseline(mtm: MainThreadMarker) {
    let mut f = Fixture::new();
    let windows = Windows::new(&f.grid, mtm);
    f.ready();
    let generation = f.controller.generation();
    let before = f.history.len();
    windows.away_and_back();
    f.host.command("observeFocus", &Value::Null);
    f.mouse(
        NSEventType::MouseMoved,
        24.,
        24.,
        NSEventModifierFlags::empty(),
    );
    f.pump();
    assert!(
        !f.history[before..]
            .iter()
            .any(|(_, e)| e["command"].get("Mouse").is_some()),
        "manual deactivation/re-entry alone cannot generate mouse bytes"
    );
    assert!(f.probe.lock().unwrap().failure.is_none());
    assert!(f.history.iter().any(|(name, _)| name == "focused"));

    // Event-local modifier flags, not cached key-up state, drive the original press.
    f.mouse(
        NSEventType::LeftMouseDown,
        24.,
        24.,
        NSEventModifierFlags::Control,
    );
    f.until(|f| !f.lane.writes.lock().unwrap().is_empty());
    windows.away_and_back();
    f.mouse(
        NSEventType::LeftMouseUp,
        24.,
        24.,
        NSEventModifierFlags::empty(),
    );
    f.until(|f| f.lane.writes.lock().unwrap().len() == 2);
    let writes = f.lane.writes.lock().unwrap().clone();
    assert!(
        writes[0].starts_with(b"\x1b[<16;"),
        "control press: {writes:?}"
    );
    assert!(
        writes[1].starts_with(b"\x1b[<0;") && writes[1].ends_with(b"m"),
        "release uses its own flags and the original capture: {writes:?}"
    );

    // Selection stays local under Shift; no remote press, command, or replay.
    f.mouse(
        NSEventType::LeftMouseDown,
        24.,
        24.,
        NSEventModifierFlags::Shift,
    );
    f.until(|f| {
        f.controller.latest().is_some_and(|view| {
            view.frame
                .as_ref()
                .is_some_and(|frame| frame.selection().is_some())
        })
    });
    assert!(
        f.history
            .iter()
            .any(|(_, e)| e["command"].get("Select").is_some())
    );
    let selection = f
        .controller
        .latest()
        .unwrap()
        .frame
        .as_ref()
        .unwrap()
        .selection()
        .cloned();
    windows.away_and_back();
    assert_eq!(
        f.controller
            .latest()
            .unwrap()
            .frame
            .as_ref()
            .unwrap()
            .selection(),
        selection.as_ref()
    );
    assert_eq!(f.lane.writes.lock().unwrap().len(), 2);
    f.marked("中");
    windows.away_and_back();
    let has_marked: bool = unsafe { msg_send![&*f.grid, hasMarkedText] };
    assert!(
        has_marked,
        "manual window notifications preserve IME composition"
    );
    assert_eq!(
        f.lane.writes.lock().unwrap().len(),
        2,
        "composition isn't a commit"
    );
    f.committed("中😀");
    f.until(|f| f.lane.writes.lock().unwrap().len() == 3);
    assert_eq!(f.lane.writes.lock().unwrap()[2], "中😀".as_bytes());
    let has_marked: bool = unsafe { msg_send![&*f.grid, hasMarkedText] };
    assert!(!has_marked);

    // Missing key-up across deactivation cannot leave a sticky cached modifier:
    // the second actual keyDown carries no modifiers and must encode plainly.
    f.left_key(NSEventModifierFlags::Control);
    f.until(|f| f.lane.writes.lock().unwrap().len() == 4);
    windows.away_and_back();
    f.left_key(NSEventModifierFlags::empty());
    f.until(|f| f.lane.writes.lock().unwrap().len() == 5);
    assert_eq!(f.lane.writes.lock().unwrap()[3], b"\x1b[1;5D");
    assert_eq!(f.lane.writes.lock().unwrap()[4], b"\x1b[D");
    f.assert_incarnation(generation);
    println!(
        "baseline: hidden-window notifications, original press/release, event-local modifiers without key-up, local selection, IME commit and incarnation OK"
    );
}

fn release_reserve(mtm: MainThreadMarker, fail_io: bool, with_windows: bool) {
    let mut f = Fixture::new();
    let windows = with_windows.then(|| Windows::new(&f.grid, mtm));
    f.ready();
    let generation = f.controller.generation();
    let none = NSEventModifierFlags::empty();
    f.mouse(NSEventType::LeftMouseDown, 24., 24., none);
    f.until(|f| f.lane.writes.lock().unwrap().len() == 1);
    *f.lane.gate.lock().unwrap() = (true, false);
    f.mouse(NSEventType::LeftMouseDragged, 24., 24., none);
    f.until(|f| f.lane.gate.lock().unwrap().1);
    if let Some(windows) = &windows {
        windows.away_and_back();
    }
    // These are actual responder calls. Alternate distinct cells so exact
    // motion deduplication cannot conceal saturation. One original IO is
    // blocked; ordinary input must reject nonblocking while retaining a slot
    // for the real release.
    for motion in 0..96 {
        let x = if motion % 2 == 0 { 24. } else { 48. };
        f.mouse(NSEventType::MouseMoved, x, 24., none);
    }
    f.mouse(NSEventType::LeftMouseUp, 24., 24., none);
    f.pump();
    assert_eq!(
        f.lane.writes.lock().unwrap().len(),
        1,
        "never skip original pending IO"
    );
    if fail_io {
        *f.lane.write_failure.lock().unwrap() = Some("synthetic original pointer IO failed".into());
    }
    f.lane.unblock();
    if fail_io {
        f.until(|f| {
            f.stroke
                .as_ref()
                .is_some_and(|s| s["worker_ready"] == true && s["remote"] == "Unknown")
                && f.history
                    .iter()
                    .any(|(_, e)| e["command"].get("StrokeAck").is_some())
                && f.probe
                    .lock()
                    .unwrap()
                    .failure
                    .as_ref()
                    .is_some_and(|s| s.contains("synthetic original pointer IO failed"))
        });
        assert!(
            !f.probe.lock().unwrap().can_resume,
            "native reset ACK is not remote release proof"
        );
        assert_eq!(f.stroke.as_ref().unwrap()["input_ready"], false);
        assert_eq!(
            f.lane.writes.lock().unwrap().len(),
            1,
            "cancel queued release after unknown IO; no replay"
        );
        f.committed("must not reach PTY");
        for _ in 0..20 {
            f.pump();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(f.lane.writes.lock().unwrap().len(), 1);
        f.assert_incarnation(generation);
        println!(
            "release-reserve-failure: exact original failure, real native reset ACK, Unknown custody and blocked input preserved; no release replay"
        );
    } else {
        f.until(|f| {
            f.lane
                .writes
                .lock()
                .unwrap()
                .iter()
                .any(|w| w.ends_with(b"m"))
                || f.probe
                    .lock()
                    .unwrap()
                    .failure
                    .as_ref()
                    .is_some_and(|s| s.starts_with("Pointer release was not admitted"))
        });
        let writes = f.lane.writes.lock().unwrap().clone();
        assert!(
            writes.iter().any(|w| w.ends_with(b"m")),
            "saturated ordinary input must leave capacity for original release; writes={}, failure={:?}",
            writes.len(),
            f.probe.lock().unwrap().failure
        );
        assert_eq!(
            writes.iter().filter(|w| w.ends_with(b"m")).count(),
            1,
            "one original release only"
        );
        assert_eq!(
            writes.len(),
            66,
            "press, original blocked motion, 63 queued motions and original release; no admitted event dropped or replayed"
        );
        assert!(!f.probe.lock().unwrap().can_resume);
        // The native capture and retained remote button are actually released:
        // ordinary motion no longer reports in button-event mode, a new stroke
        // succeeds, and fresh committed text is not replay of refused input.
        let before = f.history.len();
        f.mouse(NSEventType::MouseMoved, 24., 24., none);
        f.pump();
        assert!(
            !f.history[before..]
                .iter()
                .any(|(_, e)| e["command"].get("Mouse").is_some())
        );
        f.mouse(NSEventType::LeftMouseDown, 24., 24., none);
        f.mouse(NSEventType::LeftMouseUp, 24., 24., none);
        f.committed("after saturation");
        f.until(|f| {
            f.lane
                .writes
                .lock()
                .unwrap()
                .iter()
                .any(|w| w == b"after saturation")
        });
        assert_eq!(
            f.lane
                .writes
                .lock()
                .unwrap()
                .iter()
                .filter(|w| w.ends_with(b"m"))
                .count(),
            2
        );
        assert!(
            f.probe.lock().unwrap().failure.is_none(),
            "ordinary overflow must not become a sticky stroke/remote failure"
        );
        f.assert_incarnation(generation);
        println!(
            "release-reserve: saturated native motion burst -> real original release -> new input; writes={}",
            writes.len()
        );
    }
}

// A bounded classifier for the screenshot's ordinary-admission error. The
// synthetic lane is blocked deliberately; no assumptions about real IPC delay.
// Real native event bursts exercise admission behind a blocked original write.
// Identical queued motion samples coalesce; keys remain ordered and are not lost.
fn queue_pressure(mtm: MainThreadMarker, burst: usize) {
    let mut f = Fixture::new();
    let _windows = Windows::new(&f.grid, mtm);
    f.ready();
    let none = NSEventModifierFlags::empty();
    f.mouse(NSEventType::LeftMouseDown, 24., 24., none);
    f.until(|f| f.lane.writes.lock().unwrap().len() == 1);
    *f.lane.gate.lock().unwrap() = (true, false);
    f.mouse(NSEventType::LeftMouseDragged, 24., 24., none);
    f.until(|f| f.lane.gate.lock().unwrap().1);
    let start = f.history.len();
    for _ in 0..burst {
        // Native delivery is unchanged; the host merges only identical samples
        // still queued behind the blocked original operation.
        f.mouse(NSEventType::MouseMoved, 24., 24., none);
    }
    f.pump();
    let motions = f.history[start..]
        .iter()
        .filter(|(_, e)| e["command"]["Mouse"]["kind"] == "Motion")
        .count();
    assert_eq!(motions, burst);
    f.committed("new key while queue waits");
    f.pump();
    // Allow reactive text to consume the current admission error.
    for _ in 0..4 {
        f.pump();
    }
    let refusals = f.probe.lock().unwrap().admission_refusals;
    assert_eq!(
        refusals, 0,
        "redundant motion must not starve a following key"
    );
    assert!(
        f.probe.lock().unwrap().failure.is_none(),
        "not an IO failure token"
    );
    f.lane.unblock();
    let expected = 4; // down, original blocked drag, merged motion, fresh key
    f.until(|f| f.lane.writes.lock().unwrap().len() >= expected);
    let reached = f
        .lane
        .writes
        .lock()
        .unwrap()
        .iter()
        .any(|w| w == b"new key while queue waits");
    assert!(
        reached,
        "fresh key follows the merged motion without replay"
    );
    f.mouse(NSEventType::LeftMouseUp, 24., 24., none);
    f.until(|f| {
        f.lane
            .writes
            .lock()
            .unwrap()
            .iter()
            .any(|w| w.ends_with(b"m"))
    });
    f.committed("new key after drain");
    f.until(|f| {
        f.lane
            .writes
            .lock()
            .unwrap()
            .iter()
            .any(|w| w == b"new key after drain")
    });
    for _ in 0..4 {
        f.pump();
    }
    let retained_error = f
        .texts
        .values()
        .any(|text| text == "Terminal input queue is full. Input was not sent.");
    assert!(
        !retained_error,
        "recovered admission must clear the old queue-full notice without replay"
    );
    println!(
        "queue-pressure: burst={burst}, same_cell_native_motions={motions}, queue_full_render_evaluations={refusals}, key_during_wait_reached={reached}, key_after_drain_reached=true, old_error_text_after_drain={retained_error}"
    );
}

fn navigation(mtm: MainThreadMarker) {
    let mut f = Fixture::new();
    let windows = Windows::new(&f.grid, mtm);
    f.ready();
    f.host.command("restoreFocus", &Value::Null);
    assert!(
        windows
            .terminal
            .firstResponder()
            .is_some_and(|responder| std::ptr::eq(
                responder.as_ref() as *const objc2_app_kit::NSResponder,
                f.grid.as_ref() as *const NSView as *const objc2_app_kit::NSResponder
            ))
    );
    let none = NSEventModifierFlags::empty();
    let cases: &[(u16, &str, NSEventModifierFlags, &[u8])] = &[
        (48, "\t", none, b"\t"),
        (48, "\t", NSEventModifierFlags::Shift, b"\x1b[Z"),
        (126, "\u{f700}", none, b"\x1b[A"),
        (125, "\u{f701}", none, b"\x1b[B"),
        (124, "\u{f703}", none, b"\x1b[C"),
        (123, "\u{f702}", NSEventModifierFlags::Control, b"\x1b[1;5D"),
        (117, "\u{f728}", NSEventModifierFlags::Shift, b"\x1b[3;2~"),
        (122, "\u{f704}", NSEventModifierFlags::Control, b"\x1b[1;5P"),
    ];
    for (index, &(code, text, flags, expected)) in cases.iter().enumerate() {
        f.key(code, text, flags, true);
        f.until(|f| f.lane.writes.lock().unwrap().len() == index + 1);
        assert_eq!(f.lane.writes.lock().unwrap()[index], expected);
    }
    f.lane.output.lock().unwrap().extend_from_slice(b"\x1b[?1h");
    f.until(|f| {
        f.controller.latest().is_some_and(|v| {
            v.frame.as_ref().is_some_and(|frame| {
                frame
                    .mode()
                    .contains(alacritty_terminal::term::TermMode::APP_CURSOR)
            })
        })
    });
    let sequence = f.controller.latest().unwrap().sequence;
    f.until(|f| {
        f.frame_notice.as_ref().is_some_and(|notice| {
            notice["sequence"]
                .as_u64()
                .is_some_and(|value| value >= sequence)
        })
    });
    f.key(126, "\u{f700}", none, true);
    f.until(|f| f.lane.writes.lock().unwrap().len() == cases.len() + 1);
    assert_eq!(f.lane.writes.lock().unwrap().last().unwrap(), b"\x1bOA");
    f.lane
        .output
        .lock()
        .unwrap()
        .extend_from_slice(b"before-clear");
    f.until(|f| {
        f.controller
            .latest()
            .and_then(|v| v.frame.clone())
            .is_some_and(|frame| frame.cells().iter().any(|cell| cell.cell.c == 'b'))
    });
    let before = f.controller.latest().unwrap().sequence;
    f.until(|f| {
        f.frame_notice.as_ref().is_some_and(|notice| {
            notice["sequence"]
                .as_u64()
                .is_some_and(|sequence| sequence >= before)
        })
    });
    f.key(40, "k", NSEventModifierFlags::Command, true);
    f.until(|f| {
        f.controller
            .latest()
            .and_then(|v| v.frame.clone())
            .is_some_and(|frame| {
                frame
                    .mode()
                    .contains(alacritty_terminal::term::TermMode::APP_CURSOR)
                    && frame.cells().iter().all(|cell| cell.cell.c == ' ')
            })
    });
    assert_eq!(f.lane.writes.lock().unwrap().len(), cases.len() + 1);
    println!(
        "navigation: restoreFocus -> NSWindow.sendEvent -> native responder; Tab/backtab/arrows/modifiers/application cursor and local clear OK"
    );
}

fn file_links(mtm: MainThreadMarker) {
    let mut f = Fixture::new();
    let _windows = Windows::new(&f.grid, mtm);
    f.ready();
    f.lane.output.lock().unwrap().extend_from_slice(
        b"\x1b[H\x1b]8;;file:///outside/my%20file.rs\x1b\\label\x1b]8;;\x1b\\\r\n/tmp/plain.txt",
    );
    f.until(|f| {
        f.controller.latest().is_some_and(|snapshot| {
            snapshot.frame.as_ref().is_some_and(|frame| {
                frame
                    .cells()
                    .first()
                    .and_then(|cell| cell.cell.hyperlink())
                    .is_some()
            }) && f.frame_notice.as_ref().is_some_and(|notice| {
                notice["sequence"]
                    .as_u64()
                    .is_some_and(|seq| seq >= snapshot.sequence)
            })
        })
    });
    // Use window coordinates for two known cells of the flipped native grid.
    let label = f.grid.convertPoint_toView(NSPoint::new(16., 16.), None);
    let plain = f.grid.convertPoint_toView(NSPoint::new(16., 35.), None);
    let click = |f: &Fixture, point: NSPoint, flags, kind| {
        f.mouse(kind, point.x, point.y, flags);
    };
    let none = NSEventModifierFlags::empty();
    let command = NSEventModifierFlags::Command;
    assert!(f.probe.lock().unwrap().opened_files.is_empty());
    NSCursor::arrowCursor().set();
    click(&f, label, none, NSEventType::MouseMoved);
    assert_eq!(
        Retained::as_ptr(&NSCursor::currentCursor()),
        Retained::as_ptr(&NSCursor::pointingHandCursor()),
    );
    click(&f, plain, none, NSEventType::MouseMoved);
    assert_eq!(
        Retained::as_ptr(&NSCursor::currentCursor()),
        Retained::as_ptr(&NSCursor::arrowCursor()),
    );
    let history_start = f.history.len();
    click(&f, label, none, NSEventType::LeftMouseDown);
    assert!(f.probe.lock().unwrap().opened_files.is_empty());
    click(&f, label, none, NSEventType::LeftMouseUp);
    f.pump();
    assert_eq!(
        f.probe.lock().unwrap().opened_files,
        [std::path::PathBuf::from("/outside/my file.rs")],
        "a plain click must route the OSC 8 destination to the app file host; {:?}",
        &f.history[history_start..],
    );
    assert!(!f.history[history_start..].iter().any(|(_, event)| {
        event["command"].get("Mouse").is_some() || event["command"].get("Select").is_some()
    }));

    let drag_start = f.history.len();
    click(&f, label, none, NSEventType::LeftMouseDown);
    click(&f, label, none, NSEventType::RightMouseDown);
    click(&f, label, none, NSEventType::RightMouseUp);
    click(&f, plain, none, NSEventType::LeftMouseDragged);
    click(&f, plain, none, NSEventType::LeftMouseUp);
    f.pump();
    assert_eq!(f.probe.lock().unwrap().opened_files.len(), 1);
    assert!(!f.history[drag_start..].iter().any(|(_, event)| {
        event["command"].get("Mouse").is_some() || event["command"].get("Select").is_some()
    }));

    click(&f, plain, none, NSEventType::LeftMouseDown);
    click(&f, plain, none, NSEventType::LeftMouseUp);
    let shift = NSEventModifierFlags::Shift;
    click(&f, label, shift, NSEventType::LeftMouseDown);
    click(&f, label, shift, NSEventType::LeftMouseUp);
    f.pump();
    assert_eq!(f.probe.lock().unwrap().opened_files.len(), 1);
    assert!(
        f.history[history_start..]
            .iter()
            .any(|(_, event)| event["command"].get("Select").is_some())
    );
    click(&f, plain, command, NSEventType::LeftMouseDown);
    click(&f, plain, command, NSEventType::LeftMouseUp);
    f.pump();
    assert_eq!(
        f.probe.lock().unwrap().opened_files.last().unwrap(),
        std::path::Path::new("/tmp/plain.txt"),
    );
    println!("file-links: native clicks open explicit local targets via the app, not the PTY");
}

// Explicit opt-in counters let this external fixture attest native payload
// release, without adding a product debug accessor or inspecting any text.
fn hidden_memory() {
    use morino_ui_terminal::memory;
    assert!(memory::enabled(), "run with MORINO_TERMINAL_MEMORY=1");
    let mut f = Fixture::new();
    f.ready();
    f.until(|_| {
        memory::snapshot()
            .is_some_and(|s| s.native_frame_references == 1 && s.mailbox_frame_references == 1)
    });
    let generation = f.controller.generation();
    let node = f.id;
    let grid = Retained::as_ptr(&f.grid);
    let before = f.controller.latest().unwrap().sequence;
    f.marked("合成");
    f.pump();
    f.lane.hidden.store(true, Ordering::Release);
    // Composition pins display even when the placement requests hide.
    let end = Instant::now() + Duration::from_millis(80);
    while Instant::now() < end {
        f.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(memory::snapshot().unwrap().native_frame_references, 1);
    f.committed("fixture");
    f.until(|f| !f.lane.writes.lock().unwrap().is_empty());
    f.until(|_| {
        memory::snapshot().is_some_and(|s| {
            s.visible_native_hosts == 0
                && s.native_frame_references == 0
                && s.mailbox_frame_references == 0
        })
    });
    f.until(|f| f.controller.latest().is_some_and(|v| v.frame.is_none()));
    let hidden_sequence = f.controller.latest().unwrap().sequence;
    assert!(hidden_sequence >= before);
    // A delayed native geometry ACK is still consumed while no display exists.
    f.grid.setFrameSize(NSSize::new(620., 380.));
    let geometry_sequence = f
        .history
        .iter()
        .filter(|(_, e)| e["command"].get("Resize").is_some())
        .count();
    f.until(|f| {
        f.geometry_confirmed
            && f.history
                .iter()
                .filter(|(_, e)| e["command"].get("Resize").is_some())
                .count()
                > geometry_sequence
    });
    let writes = f.lane.writes.lock().unwrap().concat();
    f.defer_display_show = true;
    f.lane.hidden.store(false, Ordering::Release);
    f.until(|f| {
        f.frame_notice.as_ref().is_some_and(|v| {
            v["sequence"]
                .as_u64()
                .is_some_and(|seq| seq > hidden_sequence)
        }) && memory::snapshot().is_some_and(|s| s.mailbox_frame_references == 1)
    });
    assert_eq!(memory::snapshot().unwrap().native_frame_references, 0);
    // A fresh notification arrived while native display was inactive. Show
    // must resolve it even if NSH sends no second frame prop and PTY is idle.
    f.defer_display_show = false;
    f.host.set_prop("displayActive", Some(&Value::Bool(true)));
    f.until(|_| {
        memory::snapshot().is_some_and(|s| {
            s.visible_native_hosts == 1
                && s.native_frame_references == 1
                && s.mailbox_frame_references == 1
        })
    });
    assert_eq!(f.id, node);
    assert_eq!(Retained::as_ptr(&f.grid), grid);
    f.assert_incarnation(generation);
    assert_eq!(f.lane.writes.lock().unwrap().concat(), writes);
    assert!(f.probe.lock().unwrap().failure.is_none());
    f.committed("after-show");
    f.until(|f| {
        f.lane
            .writes
            .lock()
            .unwrap()
            .concat()
            .ends_with(b"after-show")
    });
    // Hide during an original blocked write, then settle the same operation.
    *f.lane.gate.lock().unwrap() = (true, false);
    f.committed("pending-original");
    f.until(|f| f.lane.gate.lock().unwrap().1);
    f.lane.hidden.store(true, Ordering::Release);
    f.until(|_| memory::snapshot().is_some_and(|s| s.native_frame_references == 0));
    f.lane.unblock();
    f.until(|f| {
        f.lane
            .writes
            .lock()
            .unwrap()
            .concat()
            .ends_with(b"pending-original")
    });
    f.lane.hidden.store(false, Ordering::Release);
    f.until(|_| memory::snapshot().is_some_and(|s| s.native_frame_references == 1));
    assert_eq!(
        f.lane
            .writes
            .lock()
            .unwrap()
            .iter()
            .filter(|bytes| bytes.as_slice() == b"pending-original")
            .count(),
        1
    );
    f.assert_incarnation(generation);
    println!(
        "hidden-memory: same native host/mount/generation, display references released, IME pin and geometry ACK preserved, idle show recaptured, input ordered"
    );
    f.until(|_| {
        memory::snapshot()
            .is_some_and(|s| s.active_grid_rows > 0 && s.parser_sync_reserved_bytes_estimate > 0)
    });
    println!("terminal-memory {:?}", memory::snapshot().unwrap());

    // After the observer has settled there are no parser/output events to
    // change frame identity. Native show may arrive before worker recapture;
    // the later complete frame must still cross NSH's equal-prop gate.
    f.controller.close(901, generation).unwrap();
    f.until(|f| {
        f.controller.latest().is_some_and(|v| {
            v.state == TerminalState::Closed
                && f.frame_notice
                    .as_ref()
                    .is_some_and(|notice| notice["sequence"].as_u64() == Some(v.sequence))
        })
    });
    let settled_notice = f.frame_notice.clone().unwrap();
    let settled_writes = f.lane.writes.lock().unwrap().concat();
    f.lane.hidden.store(true, Ordering::Release);
    f.until(|_| {
        memory::snapshot()
            .is_some_and(|s| s.native_frame_references == 0 && s.mailbox_frame_references == 0)
    });
    let settled_sequence = f.controller.latest().unwrap().sequence;
    f.defer_display_show = true;
    f.deferred_frame_after = Some(settled_sequence);
    // Deliberately deliver show before enabling the host worker. Resolving the
    // old notice finds an empty mailbox and must not be the only notification.
    f.host.set_prop("displayActive", Some(&Value::Bool(true)));
    assert_eq!(memory::snapshot().unwrap().native_frame_references, 0);
    f.lane.hidden.store(false, Ordering::Release);
    f.until(|f| {
        // Host may refill from the old final capture before the controller
        // publishes a new sequence. References alone do not prove either the
        // controller publication or NSH's equal-notice gate has completed.
        f.controller
            .latest()
            .is_some_and(|v| v.sequence > settled_sequence)
            && f.deferred_frame_notice.as_ref().is_some_and(|notice| {
                notice["sequence"]
                    .as_u64()
                    .is_some_and(|sequence| sequence > settled_sequence)
            })
            && memory::snapshot().is_some_and(|s| s.mailbox_frame_references == 1)
    });
    let fresh_notice = f.deferred_frame_notice.take().unwrap();
    assert_ne!(fresh_notice, settled_notice);
    assert_eq!(fresh_notice["mount"], settled_notice["mount"]);
    assert_eq!(fresh_notice["generation"], generation);
    assert_eq!(f.frame_notice.as_ref(), Some(&fresh_notice));
    // Deliver the old notice against a refilled mailbox first, then the new
    // notice that actually crossed NSH. This orders native delivery without
    // constraining the two workers or relying on a fixed sleep.
    f.host.set_prop(view::FRAME_PROP, Some(&settled_notice));
    f.until(|_| {
        memory::snapshot()
            .is_some_and(|s| s.native_frame_references == 1 && s.mailbox_frame_references == 1)
    });
    f.deferred_frame_after = None;
    f.host.set_prop(view::FRAME_PROP, Some(&fresh_notice));
    f.until(|f| {
        f.controller
            .latest()
            .is_some_and(|v| v.sequence > settled_sequence)
            && f.frame_notice.as_ref() == Some(&fresh_notice)
            && memory::snapshot()
                .is_some_and(|s| s.native_frame_references == 1 && s.mailbox_frame_references == 1)
    });
    assert!(f.controller.latest().unwrap().sequence > settled_sequence);
    assert_eq!(f.id, node);
    assert_eq!(Retained::as_ptr(&f.grid), grid);
    assert_eq!(f.controller.generation(), generation);
    assert_eq!(f.controller.receipts().close.unwrap().request, 901);
    assert_eq!(f.lane.closes.load(Ordering::SeqCst), 1);
    assert_eq!(f.lane.writes.lock().unwrap().concat(), settled_writes);
    assert!(f.probe.lock().unwrap().failure.is_none());
    println!(
        "hidden-memory: settled final frame survives early native show, old-notice refill and fresh NSH prop gate"
    );
}

fn occlusion(mtm: MainThreadMarker) {
    let mut f = Fixture::new();
    f.ready();
    let windows = Windows::new(&f.grid, mtm);
    let generation = f.controller.generation();
    let grid = Retained::as_ptr(&f.grid);
    let point = NSPoint::new(30., 30.);
    assert!(f.grid.hitTest(point).is_some());
    f.marked("合成");
    f.pump();
    f.host.set_prop("focusBlocked", Some(&Value::Bool(true)));
    assert!(
        !f.grid.isHidden(),
        "a focus guard must not hide an uncovered terminal"
    );
    assert!(
        f.grid.hitTest(point).is_some(),
        "regional coverage belongs to the GPUI attachment, not the input view"
    );
    let marked: bool = unsafe { msg_send![&*f.grid, hasMarkedText] };
    assert!(marked, "occlusion must not clear marked text");
    assert!(windows.terminal.makeFirstResponder(None));
    f.host.command("restoreFocus", &Value::Null);
    assert!(
        windows
            .terminal
            .firstResponder()
            .is_none_or(|r| !std::ptr::eq(&*r, (&*f.grid as *const NSView).cast())),
        "late restore must not steal focus from an overlay"
    );
    f.host.set_prop("displayActive", Some(&Value::Bool(true)));
    assert!(
        !f.grid.isHidden(),
        "IME display remains active under a focus guard"
    );
    f.host.set_prop("focusBlocked", Some(&Value::Bool(false)));
    assert!(!f.grid.isHidden());
    assert!(f.grid.hitTest(point).is_some());
    assert_eq!(Retained::as_ptr(&f.grid), grid);
    let marked: bool = unsafe { msg_send![&*f.grid, hasMarkedText] };
    assert!(marked);
    f.host.command("restoreFocus", &Value::Null);
    assert!(
        windows
            .terminal
            .firstResponder()
            .is_some_and(|r| std::ptr::eq(&*r, (&*f.grid as *const NSView).cast()))
    );
    f.committed("after-overlay");
    f.until(|f| f.lane.writes.lock().unwrap().concat() == b"after-overlay");
    f.assert_incarnation(generation);
    drop(windows);
    println!(
        "occlusion: late focus blocked without blanket hiding, same mount/PTY and marked text retained"
    );
}

pub fn run() {
    let mtm = MainThreadMarker::new().expect("harness=false process main thread");
    // The workspace handoff command forwards this libtest argument to every
    // test binary. This harness is already main-thread/serial; it does not run
    // a libtest worker pool. Keep explicit scenario selection separate.
    let mut args = std::env::args()
        .skip(1)
        .filter(|arg| arg != "--test-threads=1");
    let scenario = args.next();
    assert!(
        args.next().is_none(),
        "expected at most one fixture scenario"
    );
    match scenario.as_deref() {
        None => {
            baseline(mtm);
            navigation(mtm);
            file_links(mtm);
            occlusion(mtm);
            release_reserve(mtm, false, true);
            release_reserve(mtm, true, true);
        }
        Some("queue-pressure") => {
            queue_pressure(mtm, 32);
            queue_pressure(mtm, 96);
            queue_pressure(mtm, 256);
        }
        Some("hidden-memory") => hidden_memory(),
        Some("occlusion") => occlusion(mtm),
        Some("baseline") => baseline(mtm),
        Some("navigation") => navigation(mtm),
        Some("file-links") => file_links(mtm),
        Some("release-reserve") => release_reserve(mtm, false, false),
        Some("release-reserve-failure") => release_reserve(mtm, true, false),
        Some(other) => panic!("unknown fixture scenario: {other}"),
    }
}
