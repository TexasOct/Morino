//! Event-driven parser tests: no network or UI event loop is involved.
use std::{collections::VecDeque, sync::Condvar};

use alacritty_terminal::grid::Dimensions;
use morino_domain::workspace::WorkspaceTerminalId;

use super::*;
use crate::pty::{PtyRead, PtyStatus};

#[derive(Default)]
struct Shared {
    output: Mutex<VecDeque<PtyRead>>,
    wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    parsed: Mutex<Vec<u64>>,
    blocked: Mutex<bool>,
    release: Condvar,
    writing: AtomicBool,
    written: Mutex<Vec<u8>>,
}
impl Shared {
    fn push(&self, bytes: &[u8], next: u64, status: PtyStatus, gap: bool) {
        self.output.lock().unwrap().push_back(PtyRead {
            bytes: bytes.to_vec(),
            next,
            status,
            gap,
            replay_prelude: Vec::new(),
            program_status: None,
            agent: None,
            focus_owned: true,
            size: None,
        });
        if let Some(wake) = self.wake.lock().unwrap().clone() {
            wake();
        }
    }
    fn unblock(&self) {
        *self.blocked.lock().unwrap() = false;
        self.release.notify_all();
    }
}
// Always release the deliberately blocked writer, including on assertion panic.
struct Release(Arc<Shared>);
impl Drop for Release {
    fn drop(&mut self) {
        self.0.unblock();
    }
}
struct EventPty(Arc<Shared>);
impl Pty for EventPty {
    fn id(&self) -> u64 {
        7
    }
    fn mapped_cursor(&self) -> u64 {
        100
    }
    fn read(&self, _: u64) -> Result<PtyRead, String> {
        panic!("event-driven read must not poll")
    }
    fn try_pull(&self, _: u64) -> Result<Option<PtyRead>, String> {
        Ok(self.0.output.lock().unwrap().pop_front())
    }
    fn set_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        *self.0.wake.lock().unwrap() = Some(wake);
    }
    fn event_driven(&self) -> bool {
        true
    }
    fn parsed(&self, next: u64) -> Result<(), String> {
        self.0.parsed.lock().unwrap().push(next);
        Ok(())
    }
    fn split_control(&self) -> Option<Box<dyn Pty>> {
        Some(Box::new(Self(self.0.clone())))
    }
    fn write(&self, bytes: &[u8]) -> Result<(), String> {
        self.0.writing.store(true, Ordering::Release);
        let mut blocked = self.0.blocked.lock().unwrap();
        while *blocked {
            blocked = self.0.release.wait(blocked).unwrap();
        }
        self.0.written.lock().unwrap().extend_from_slice(bytes);
        Ok(())
    }
    fn resize(&self, _: TerminalSize) -> Result<(), String> {
        Ok(())
    }
    fn close(&self) -> Result<(), String> {
        Ok(())
    }
}
fn until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !condition() {
        assert!(Instant::now() < deadline, "event-driven parser deadline");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn synchronized_credit_and_deadline_survive_a_saturated_control_fifo() {
    let shared = Arc::new(Shared::default());
    let _release = Release(shared.clone());
    *shared.blocked.lock().unwrap() = true;
    let runtime = Runtime::observe(
        Box::new(EventPty(shared.clone())),
        WorkspaceTerminalId::new(),
    )
    .unwrap();
    runtime.write(b"blocked".to_vec()).unwrap();
    until(|| shared.writing.load(Ordering::Acquire));
    for _ in 0..INPUT_QUEUE {
        runtime
            .input
            .queue
            .try_send(Input::Write(b"x".to_vec(), None))
            .unwrap_or_else(|_| panic!("FIFO unexpectedly full"));
    }
    // The query is buffered by BSU. Timeout must parse it and ACK the bytes
    // even though the generated reply cannot yet enter the control FIFO.
    let bytes = b"\x1b[?2026hhello\x1b[6n";
    let next = 100 + bytes.len() as u64;
    shared.push(bytes, next, PtyStatus::Running, false);
    until(|| shared.parsed.lock().unwrap().last() == Some(&next));
    assert!(
        *shared.blocked.lock().unwrap(),
        "credit must not depend on control IO"
    );
    assert!(!runtime.exited());
    shared.push(b"", next, PtyStatus::Exited { code: 0 }, false);
    thread::sleep(Duration::from_millis(30));
    assert!(
        !runtime.exited(),
        "EOF must wait for the pending reply receipt"
    );
    shared.unblock();
    until(|| runtime.exited());
    assert!(
        shared
            .written
            .lock()
            .unwrap()
            .windows(2)
            .any(|w| w == b"\x1b[")
    );
    assert!(runtime.state.error.lock().unwrap().is_none());
    assert!(matches!(
        runtime.close_until(Instant::now() + Duration::from_secs(2)),
        CloseSettlement::Settled(Ok(()))
    ));
}

#[test]
fn snapshot_request_compacts_the_live_replay_journal() {
    let shared = Arc::new(Shared::default());
    let stream = Arc::new(crate::termini::Stream::default());
    let runtime = Runtime::observe_with(
        Box::new(EventPty(shared.clone())),
        WorkspaceTerminalId::new(),
        TerminalSize::default(),
        Arc::new(crate::images::Store::default()),
        Some(stream.clone()),
        None,
    )
    .unwrap();
    let bytes = b"old line one\r\nold line two";
    shared.push(bytes, 100 + bytes.len() as u64, PtyStatus::Running, false);
    until(|| {
        let marker = stream.marker();
        !marker.snapshot && marker.len >= bytes.len()
    });
    stream.request_snapshot();
    runtime.wake_observation();
    until(|| stream.marker().snapshot);
    let read = stream.read(0, 0, false);
    assert!(read.snapshot);
    let text = String::from_utf8_lossy(&read.bytes);
    assert!(text.starts_with("\x1bc"));
    assert!(text.contains("old line one"));
    assert!(text.contains("old line two"));
}

#[test]
fn gap_discards_old_sync_bytes_without_acknowledging_them_as_parsed() {
    let shared = Arc::new(Shared::default());
    let runtime = Runtime::observe(
        Box::new(EventPty(shared.clone())),
        WorkspaceTerminalId::new(),
    )
    .unwrap();
    let bytes = b"\x1b[?2026hbuffered";
    let before_gap = 100 + bytes.len() as u64;
    shared.push(bytes, before_gap, PtyStatus::Running, false);
    until(|| !shared.parsed.lock().unwrap().is_empty());
    assert!(
        shared
            .parsed
            .lock()
            .unwrap()
            .iter()
            .all(|next| *next < before_gap)
    );
    shared.push(b"new", 1003, PtyStatus::Running, true);
    shared.push(b"", 1003, PtyStatus::Exited { code: 9 }, false);
    until(|| runtime.exited());
    let parsed = shared.parsed.lock().unwrap();
    assert!(!parsed.contains(&before_gap));
    assert_eq!(parsed.last(), Some(&1003));
    assert!(parsed.windows(2).all(|w| w[0] <= w[1]));
    assert_eq!(runtime.exit_code(), Some(9));
    drop(parsed);
    assert!(matches!(
        runtime.close_until(Instant::now() + Duration::from_secs(2)),
        CloseSettlement::Settled(Ok(()))
    ));
}

#[test]
fn an_osc_prefix_held_across_pulls_never_credits_more_than_the_parser_took() {
    let shared = Arc::new(Shared::default());
    let runtime = Runtime::observe(
        Box::new(EventPty(shared.clone())),
        WorkspaceTerminalId::new(),
    )
    .unwrap();
    // 1: an OSC that still matches only iTerm2's introducer. Everything after
    //    the escape is held, so no byte may be credited yet.
    let first = b"\x1b]1337;Fi";
    let mut next = 100 + first.len() as u64;
    shared.push(first, next, PtyStatus::Running, false);
    until(|| !shared.parsed.lock().unwrap().is_empty());
    assert!(
        shared
            .parsed
            .lock()
            .unwrap()
            .iter()
            .all(|parsed| *parsed == 100),
        "held bytes must not be credited"
    );
    // 2: a synchronized update starts. The held prefix still belongs to the
    //    sequence, not to the parser.
    let second = b"\x1b[?2026h";
    next += second.len() as u64;
    shared.push(second, next, PtyStatus::Running, false);
    let after_sync = shared.parsed.lock().unwrap().len();
    until(|| shared.parsed.lock().unwrap().len() > after_sync);
    // 3: the sequence is not an image after all, so its bytes reach the parser
    //    inside that synchronized update. Credit must never move backwards.
    let third = b"x=1\x1b\\";
    next += third.len() as u64;
    shared.push(third, next, PtyStatus::Running, false);
    let after_flush = shared.parsed.lock().unwrap().len();
    until(|| shared.parsed.lock().unwrap().len() > after_flush);
    {
        let parsed = shared.parsed.lock().unwrap();
        assert!(
            parsed.windows(2).all(|window| window[0] <= window[1]),
            "reported credit must be monotonic: {parsed:?}"
        );
        assert!(parsed.iter().all(|parsed| *parsed <= next));
    }
    shared.push(b"", next, PtyStatus::Exited { code: 0 }, false);
    until(|| runtime.exited());
    assert!(
        runtime.state.error.lock().unwrap().is_none(),
        "no observation error: {:?}",
        runtime.state.error.lock().unwrap()
    );
}

#[test]
fn try_pull_error_reattaches_at_cursor_resizes_and_never_replays_input() {
    struct ReattachPty {
        shared: Arc<Shared>,
        fail_once: AtomicBool,
        reattached: Arc<Mutex<Vec<u64>>>,
        resizes: Arc<Mutex<Vec<TerminalSize>>>,
    }

    impl Pty for ReattachPty {
        fn id(&self) -> u64 {
            9
        }
        fn mapped_cursor(&self) -> u64 {
            100
        }
        fn read(&self, _: u64) -> Result<PtyRead, String> {
            panic!("event-driven read must not poll")
        }
        fn try_pull(&self, _: u64) -> Result<Option<PtyRead>, String> {
            if self.fail_once.swap(false, Ordering::AcqRel) {
                return Err("binary output stream dropped".into());
            }
            Ok(self.shared.output.lock().unwrap().pop_front())
        }
        fn set_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
            *self.shared.wake.lock().unwrap() = Some(wake);
        }
        fn event_driven(&self) -> bool {
            true
        }
        fn reattach_output(&self, cursor: u64) -> Result<bool, String> {
            self.reattached.lock().unwrap().push(cursor);
            Ok(true)
        }
        fn parsed(&self, next: u64) -> Result<(), String> {
            self.shared.parsed.lock().unwrap().push(next);
            Ok(())
        }
        fn split_control(&self) -> Option<Box<dyn Pty>> {
            Some(Box::new(Self {
                shared: self.shared.clone(),
                fail_once: AtomicBool::new(false),
                reattached: self.reattached.clone(),
                resizes: self.resizes.clone(),
            }))
        }
        fn write(&self, bytes: &[u8]) -> Result<(), String> {
            self.shared.written.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }
        fn resize(&self, size: TerminalSize) -> Result<(), String> {
            self.resizes.lock().unwrap().push(size);
            Ok(())
        }
        fn close(&self) -> Result<(), String> {
            Ok(())
        }
    }

    let shared = Arc::new(Shared::default());
    let reattached = Arc::new(Mutex::new(Vec::new()));
    let resizes = Arc::new(Mutex::new(Vec::new()));
    let pty = ReattachPty {
        shared: shared.clone(),
        fail_once: AtomicBool::new(true),
        reattached: reattached.clone(),
        resizes: resizes.clone(),
    };
    let runtime = Runtime::observe(Box::new(pty), WorkspaceTerminalId::new()).unwrap();
    shared.push(b"ok", 102, PtyStatus::Running, false);
    shared.push(b"", 102, PtyStatus::Exited { code: 0 }, false);
    until(|| runtime.exited());
    assert_eq!(*reattached.lock().unwrap(), vec![100]);
    assert_eq!(resizes.lock().unwrap().len(), 1);
    assert!(shared.written.lock().unwrap().is_empty());
    assert!(runtime.state.error.lock().unwrap().is_none());
}

#[test]
fn output_gap_preserves_existing_terminal_title() {
    let shared = Arc::new(Shared::default());
    let runtime = Runtime::observe(
        Box::new(EventPty(shared.clone())),
        WorkspaceTerminalId::new(),
    )
    .unwrap();
    let title = b"\x1b]0;keep-my-title\x07";
    let next = 100 + title.len() as u64;
    shared.push(title, next, PtyStatus::Running, false);
    until(|| runtime.title() == "keep-my-title");

    shared.push(b"after-gap", 500, PtyStatus::Running, true);
    until(|| shared.parsed.lock().unwrap().contains(&500));
    assert_eq!(runtime.title(), "keep-my-title");
    assert!(matches!(
        runtime.close_until(Instant::now() + Duration::from_secs(2)),
        CloseSettlement::Settled(Ok(()))
    ));
}

#[test]
fn unfocused_runtime_syncs_title_blocks_resize_and_drops_replies_until_focus_claimed() {
    struct FocusPty {
        shared: Arc<Shared>,
        focused: AtomicBool,
        resizes: Arc<Mutex<Vec<TerminalSize>>>,
        focuses: Arc<Mutex<Vec<Option<TerminalSize>>>>,
        cursor: Arc<std::sync::atomic::AtomicU64>,
    }
    impl FocusPty {
        fn push_state(&self, bytes: &[u8], next: u64, focus_owned: bool) {
            self.shared.output.lock().unwrap().push_back(PtyRead {
                bytes: bytes.to_vec(),
                next,
                status: PtyStatus::Running,
                gap: false,
                replay_prelude: Vec::new(),
                program_status: None,
                agent: None,
                focus_owned,
                size: None,
            });
            if let Some(wake) = self.shared.wake.lock().unwrap().clone() {
                wake();
            }
        }
    }
    impl Pty for FocusPty {
        fn id(&self) -> u64 {
            99
        }
        fn mapped_cursor(&self) -> u64 {
            100
        }
        fn initial_focus_owned(&self) -> bool {
            self.focused.load(Ordering::Acquire)
        }
        fn read(&self, _: u64) -> Result<PtyRead, String> {
            unreachable!("event driven")
        }
        fn try_pull(&self, _: u64) -> Result<Option<PtyRead>, String> {
            Ok(self.shared.output.lock().unwrap().pop_front())
        }
        fn set_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
            *self.shared.wake.lock().unwrap() = Some(wake);
        }
        fn event_driven(&self) -> bool {
            true
        }
        fn parsed(&self, next: u64) -> Result<(), String> {
            self.shared.parsed.lock().unwrap().push(next);
            Ok(())
        }
        fn split_control(&self) -> Option<Box<dyn Pty>> {
            Some(Box::new(Self {
                shared: self.shared.clone(),
                focused: AtomicBool::new(self.focused.load(Ordering::Acquire)),
                resizes: self.resizes.clone(),
                focuses: self.focuses.clone(),
                cursor: self.cursor.clone(),
            }))
        }
        fn write(&self, bytes: &[u8]) -> Result<(), String> {
            self.shared.written.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }
        fn resize(&self, size: TerminalSize) -> Result<(), String> {
            self.resizes.lock().unwrap().push(size);
            Ok(())
        }
        fn focus(&self, size: Option<TerminalSize>) -> Result<(), String> {
            self.focuses.lock().unwrap().push(size);
            self.focused.store(true, Ordering::Release);
            let next = self.cursor.load(Ordering::Acquire);
            self.push_state(&[], next, true);
            Ok(())
        }
        fn close(&self) -> Result<(), String> {
            Ok(())
        }
    }

    let shared = Arc::new(Shared::default());
    let resizes = Arc::new(Mutex::new(Vec::new()));
    let focuses = Arc::new(Mutex::new(Vec::new()));
    let cursor = Arc::new(std::sync::atomic::AtomicU64::new(100));
    let pty = FocusPty {
        shared: shared.clone(),
        focused: AtomicBool::new(false),
        resizes: resizes.clone(),
        focuses: focuses.clone(),
        cursor: cursor.clone(),
    };
    let runtime = Runtime::observe(Box::new(pty), WorkspaceTerminalId::new()).unwrap();
    assert!(!runtime.focus_owned());

    // Push title update and DSR cursor-position query while unfocused.
    let payload = b"\x1b]0;remote-tab\x07\x1b[6n";
    let next = 100 + payload.len() as u64;
    cursor.store(next, Ordering::Release);
    shared.output.lock().unwrap().push_back(PtyRead {
        bytes: payload.to_vec(),
        next,
        status: PtyStatus::Running,
        gap: false,
        replay_prelude: Vec::new(),
        program_status: None,
        agent: None,
        focus_owned: false,
        size: None,
    });
    if let Some(wake) = shared.wake.lock().unwrap().clone() {
        wake();
    }
    until(|| runtime.title() == "remote-tab" && shared.parsed.lock().unwrap().contains(&next));
    assert!(
        shared.written.lock().unwrap().is_empty(),
        "unfocused runtime must drop parser replies"
    );

    // Resize while unfocused must not reach remote PTY.
    let desired = TerminalSize {
        rows: 36,
        columns: 110,
        cell_width: 8,
        cell_height: 16,
    };
    let (completion, mut rx) =
        crate::controller::operation::Completion::channel(crate::controller::OperationId {
            mount: 1,
            generation: 1,
            epoch: 1,
            sequence: 1,
        });
    runtime.resize_applied(desired, completion);
    until(|| rx.try_recv().is_ok());
    assert!(resizes.lock().unwrap().is_empty());

    // Explicit focus claim enables focus_owned and sends target size.
    let (completion, mut rx) =
        crate::controller::operation::Completion::channel(crate::controller::OperationId {
            mount: 1,
            generation: 1,
            epoch: 1,
            sequence: 2,
        });
    runtime.focus_applied(Some(desired), completion);
    until(|| rx.try_recv().is_ok());
    until(|| runtime.focus_owned());
    assert!(runtime.focus_owned());
    assert_eq!(*focuses.lock().unwrap(), vec![Some(desired)]);
    assert_eq!(runtime.size(), desired);

    // Remote focus takeover flips focus_owned back to false.
    let loss_pty = FocusPty {
        shared: shared.clone(),
        focused: AtomicBool::new(false),
        resizes,
        focuses,
        cursor,
    };
    loss_pty.push_state(b"", next, false);
    until(|| !runtime.focus_owned());
    assert!(matches!(
        runtime.close_until(Instant::now() + Duration::from_secs(2)),
        CloseSettlement::Settled(Ok(()))
    ));
}

#[test]
fn unfocused_observer_initializes_and_tracks_remote_daemon_size() {
    let shared = Arc::new(Shared::default());
    let initial = TerminalSize {
        rows: 40,
        columns: 120,
        cell_width: 8,
        cell_height: 18,
    };
    let wider = TerminalSize {
        rows: 45,
        columns: 140,
        cell_width: 8,
        cell_height: 18,
    };
    struct SizedPty {
        shared: Arc<Shared>,
        initial: TerminalSize,
    }
    impl Pty for SizedPty {
        fn id(&self) -> u64 {
            101
        }
        fn mapped_cursor(&self) -> u64 {
            0
        }
        fn initial_focus_owned(&self) -> bool {
            false
        }
        fn initial_size(&self) -> Option<TerminalSize> {
            Some(self.initial)
        }
        fn event_driven(&self) -> bool {
            true
        }
        fn set_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
            *self.shared.wake.lock().unwrap() = Some(wake);
        }
        fn read(&self, _: u64) -> Result<PtyRead, String> {
            unreachable!()
        }
        fn try_pull(&self, _: u64) -> Result<Option<PtyRead>, String> {
            Ok(self.shared.output.lock().unwrap().pop_front())
        }
        fn split_control(&self) -> Option<Box<dyn Pty>> {
            Some(Box::new(Self {
                shared: self.shared.clone(),
                initial: self.initial,
            }))
        }
        fn write(&self, _: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn resize(&self, _: TerminalSize) -> Result<(), String> {
            Ok(())
        }
        fn close(&self) -> Result<(), String> {
            Ok(())
        }
    }

    let stream = Arc::new(crate::termini::Stream::default());
    let runtime = Runtime::observe_with(
        Box::new(SizedPty {
            shared: shared.clone(),
            initial,
        }),
        WorkspaceTerminalId::new(),
        TerminalSize::default(),
        Arc::new(Store::default()),
        Some(stream.clone()),
        None,
    )
    .unwrap();
    assert_eq!(runtime.size(), initial);
    assert_eq!(
        runtime.with_term(|term| (term.screen_lines(), term.columns())),
        (40, 120)
    );

    let long_line = format!("{}Z", "a".repeat(104));
    let bytes = long_line.into_bytes();
    let next = bytes.len() as u64;
    shared.output.lock().unwrap().push_back(PtyRead {
        bytes,
        next,
        gap: false,
        replay_prelude: Vec::new(),
        status: PtyStatus::Running,
        program_status: None,
        agent: None,
        focus_owned: false,
        size: Some(initial),
    });
    if let Some(wake) = shared.wake.lock().unwrap().clone() {
        wake();
    }
    until(|| {
        runtime.with_term(|term| {
            let line = alacritty_terminal::index::Line(0);
            let col = alacritty_terminal::index::Column(104);
            term.grid()[alacritty_terminal::index::Point::new(line, col)].c == 'Z'
        })
    });

    // Remote resize while unfocused resizes emulator and marks stream resized.
    shared.output.lock().unwrap().push_back(PtyRead {
        bytes: Vec::new(),
        next,
        gap: false,
        replay_prelude: Vec::new(),
        status: PtyStatus::Running,
        program_status: None,
        agent: None,
        focus_owned: false,
        size: Some(wider),
    });
    if let Some(wake) = shared.wake.lock().unwrap().clone() {
        wake();
    }
    until(|| runtime.size() == wider);
    assert_eq!(
        runtime.with_term(|term| (term.screen_lines(), term.columns())),
        (45, 140)
    );
    assert!(stream.marker().resized);

    // Once focused, stale smaller metadata must NOT bounce size backwards.
    shared.output.lock().unwrap().push_back(PtyRead {
        bytes: Vec::new(),
        next,
        gap: false,
        replay_prelude: Vec::new(),
        status: PtyStatus::Running,
        program_status: None,
        agent: None,
        focus_owned: true,
        size: Some(initial),
    });
    if let Some(wake) = shared.wake.lock().unwrap().clone() {
        wake();
    }
    until(|| runtime.focus_owned());
    assert_eq!(runtime.size(), wider);
    assert!(matches!(
        runtime.close_until(Instant::now() + Duration::from_secs(2)),
        CloseSettlement::Settled(Ok(()))
    ));
}
