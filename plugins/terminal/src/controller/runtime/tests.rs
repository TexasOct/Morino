use alacritty_terminal::vte::ansi::Processor;

use super::*;
use crate::images::Store;

mod output;

fn events() -> TerminalEvents {
    TerminalEvents {
        state: Arc::new(State {
            images: Arc::new(Store::default()),
            #[cfg(target_os = "macos")]
            termini: None,
            dirty: AtomicBool::new(false),
            sync_pending: AtomicUsize::new(0),
            parser_present: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            focus_owned: AtomicBool::new(true),
            color_scheme_reporting: AtomicBool::new(false),
            last_queried_dark: Mutex::new(None),
            title: Mutex::new(String::new()),
            agent: Mutex::new(None),
            program_status: Mutex::new(None),
            resume_selection: Mutex::new(None),
            error: Mutex::new(None),
            exit_code: Mutex::new(None),
            size: Mutex::new(TerminalSize::default()),
            colors: Mutex::new([
                Rgb {
                    r: 220,
                    g: 220,
                    b: 220,
                },
                Rgb {
                    r: 20,
                    g: 20,
                    b: 20,
                },
            ]),
            close_receipt: Mutex::new(None),
            control_error: Mutex::new(None),
            replies_drained: AtomicBool::new(false),
            clipboard: Mutex::new(None),
            clipboard_serial: AtomicU64::new(0),
        }),
        replies: ReplySink(Arc::new(Mutex::new(Vec::new()))),
    }
}

#[test]
fn metadata_updates_rename_clear_and_replace_without_dirtying_the_emulator() {
    use morino_api::{BackendId, ServiceId, WorkspaceKey, terminal_agents::TerminalAgentRunId};
    use morino_domain::workspace::{TerminalAgentKind, WorkspaceId, WorkspaceTerminalId};
    let events = events();
    let terminal = WorkspaceTerminalId::new();
    let backend = BackendId::parse("local").unwrap();
    let mut agent = TerminalAgentSnapshot::starting(
        TerminalAgentRunId::new(
            ServiceId {
                backend: backend.clone(),
                epoch: 1,
            },
            terminal.clone(),
            1,
        ),
        WorkspaceKey {
            backend,
            workspace: WorkspaceId::new(),
        },
        TerminalAgentKind::ClaudeCode,
    );
    agent.resume_observed = true;
    agent.resume_locator = Some("native-locator".into());
    events
        .state
        .observe_agent(Some(agent.clone()), &terminal)
        .unwrap();
    assert!(!events.state.dirty.load(Ordering::Acquire));
    events.state.observe_agent(None, &terminal).unwrap();
    assert!(events.state.agent.lock().unwrap().is_none());
    assert_eq!(
        *events.state.resume_selection.lock().unwrap(),
        Some(Some("native-locator".into()))
    );
    agent.resume_locator = None;
    events
        .state
        .observe_agent(Some(agent.clone()), &terminal)
        .unwrap();
    assert_eq!(*events.state.resume_selection.lock().unwrap(), Some(None));
    agent.run.generation += 1;
    agent.kind = TerminalAgentKind::Codex;
    events
        .state
        .observe_agent(Some(agent.clone()), &terminal)
        .unwrap();
    assert_eq!(events.state.agent.lock().unwrap().as_deref(), Some(&agent));
    assert!(
        events
            .state
            .observe_agent(Some(agent), &WorkspaceTerminalId::new())
            .is_err()
    );
}

#[test]
fn real_parser_default_color_requests_are_immediate_fifo_and_lock_safe() {
    let events = events();
    let replies = events.replies.clone();
    let term = Mutex::new(Term::new(
        Config::default(),
        &TerminalSize::default(),
        events,
    ));
    let mut processor: Processor = Processor::new();
    // Real OSC callbacks run while the terminal is locked. No handler may relock it.
    processor.advance(
        &mut *term.lock().unwrap(),
        b"\x1b]10;?\x07\x1b]11;?\x07\x1b]4;1;?\x07",
    );
    assert_eq!(replies.0.lock().unwrap().as_slice(), b"\x1b]10;rgb:dcdc/dcdc/dcdc\x07\x1b]11;rgb:1414/1414/1414\x07\x1b]4;1;rgb:cccc/4444/4444\x07");
}

#[test]
fn reply_overflow_preserves_fifo_and_reports_error_without_partial_append() {
    let events = events();
    events.send_event(Event::PtyWrite("x".repeat(REPLY_LIMIT - 1)));
    events.send_event(Event::PtyWrite("yz".into()));
    assert_eq!(events.replies.0.lock().unwrap().len(), REPLY_LIMIT - 1);
    assert!(events.replies.0.lock().unwrap().iter().all(|b| *b == b'x'));
    assert_eq!(
        events.state.error.lock().unwrap().as_deref(),
        Some("Terminal reply buffer is full")
    );
    assert!(events.state.dirty.load(Ordering::Acquire));
}

#[test]
fn osc52_store_publishes_bounded_text_with_a_new_serial() {
    use alacritty_terminal::term::ClipboardType;
    let events = events();
    assert!(events.state.clipboard.lock_or_recover().is_none());
    events.send_event(Event::ClipboardStore(
        ClipboardType::Clipboard,
        "first".into(),
    ));
    let (serial, text) = events
        .state
        .clipboard
        .lock_or_recover()
        .clone()
        .expect("stored text");
    assert_eq!((serial, text.as_str()), (1, "first"));
    events.send_event(Event::ClipboardStore(
        ClipboardType::Clipboard,
        "second".into(),
    ));
    let (serial, text) = events
        .state
        .clipboard
        .lock_or_recover()
        .clone()
        .expect("stored text");
    assert_eq!((serial, text.as_str()), (2, "second"));
    // An empty payload is not a clipboard write and must not bump the serial.
    events.send_event(Event::ClipboardStore(
        ClipboardType::Clipboard,
        String::new(),
    ));
    assert_eq!(
        events.state.clipboard.lock_or_recover().as_ref().unwrap().0,
        2
    );
}

#[test]
fn osc52_load_stays_refused_with_an_empty_reply() {
    use alacritty_terminal::term::ClipboardType;
    let events = events();
    // The handler is asked to format a reply for the text it should read. A
    // refusal is exactly an empty text: clipboard content is never handed over.
    let asked = Arc::new(Mutex::new(String::new()));
    let recorded = asked.clone();
    events.send_event(Event::ClipboardLoad(
        ClipboardType::Clipboard,
        Arc::new(move |text: &str| {
            *recorded.lock_or_recover() = text.to_owned();
            "\x1b]52;c;\x07".to_string()
        }),
    ));
    assert!(asked.lock_or_recover().is_empty());
    assert_eq!(
        events.replies.0.lock_or_recover().clone(),
        b"\x1b]52;c;\x07"
    );
}

#[test]
fn an_oversized_clipboard_text_is_truncated_at_a_character_boundary() {
    let text = "字".repeat(MAX_CLIPBOARD);
    let bounded = bounded_clipboard(text);
    assert!(bounded.len() <= MAX_CLIPBOARD);
    assert!(bounded.chars().all(|c| c == '字'));
}

#[test]
fn light_default_color_requests_answer_light_theme_and_light_ansi_palette() {
    let events = events();
    *events.state.colors.lock_or_recover() = [
        Rgb {
            r: 0x1b,
            g: 0x1d,
            b: 0x23,
        },
        Rgb {
            r: 0xf4,
            g: 0xf7,
            b: 0xfb,
        },
    ];
    let replies = events.replies.clone();
    let term = Mutex::new(Term::new(
        Config::default(),
        &TerminalSize::default(),
        events,
    ));
    let mut processor: Processor = Processor::new();
    processor.advance(
        &mut *term.lock().unwrap(),
        b"\x1b]10;?\x07\x1b]11;?\x07\x1b]4;1;?\x07",
    );
    assert_eq!(
        replies.0.lock().unwrap().as_slice(),
        b"\x1b]10;rgb:1b1b/1d1d/2323\x07\x1b]11;rgb:f4f4/f7f7/fbfb\x07\x1b]4;1;rgb:c9c9/3535/3535\x07"
    );
}

#[test]
fn color_scheme_queries_and_mode_2031_emit_live_notifications_on_theme_flip() {
    use std::collections::VecDeque;

    use crate::pty::{PtyRead, PtyStatus};

    #[derive(Default)]
    struct ColorPtyState {
        output: Mutex<VecDeque<PtyRead>>,
        wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
        written: Mutex<Vec<u8>>,
    }
    struct ColorPty(Arc<ColorPtyState>);
    impl Pty for ColorPty {
        fn id(&self) -> u64 {
            42
        }
        fn mapped_cursor(&self) -> u64 {
            0
        }
        fn read(&self, _: u64) -> Result<PtyRead, String> {
            unreachable!("event-driven")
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
        fn parsed(&self, _: u64) -> Result<(), String> {
            Ok(())
        }
        fn split_control(&self) -> Option<Box<dyn Pty>> {
            Some(Box::new(Self(self.0.clone())))
        }
        fn write(&self, bytes: &[u8]) -> Result<(), String> {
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

    let shared = Arc::new(ColorPtyState::default());
    let runtime = Runtime::observe(
        Box::new(ColorPty(shared.clone())),
        WorkspaceTerminalId::new(),
    )
    .unwrap();
    let payload = b"\x1b[?996n\x1b[?2031$p\x1b[?2031h\x1b[?2031$p";
    shared.output.lock().unwrap().push_back(PtyRead {
        bytes: payload.to_vec(),
        next: payload.len() as u64,
        status: PtyStatus::Running,
        gap: false,
        replay_prelude: Vec::new(),
        program_status: None,
        agent: None,
        focus_owned: true,
        size: None,
    });
    if let Some(wake) = shared.wake.lock().unwrap().clone() {
        wake();
    }
    let wait_for = |needle: &[u8]| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !shared
            .written
            .lock()
            .unwrap()
            .windows(needle.len())
            .any(|w| w == needle)
        {
            assert!(
                Instant::now() < deadline,
                "did not observe {needle:?} in {:?}",
                String::from_utf8_lossy(&shared.written.lock().unwrap())
            );
            thread::sleep(Duration::from_millis(2));
        }
    };
    wait_for(b"\x1b[?997;1n\x1b[?2031;2$y\x1b[?2031;1$y");

    runtime.set_default_colors(
        Rgb {
            r: 0x1b,
            g: 0x1d,
            b: 0x23,
        },
        Rgb {
            r: 0xf4,
            g: 0xf7,
            b: 0xfb,
        },
    );
    wait_for(b"\x1b[?997;2n");

    runtime.set_default_colors(
        Rgb {
            r: 0xdc,
            g: 0xdc,
            b: 0xdc,
        },
        Rgb {
            r: 0x14,
            g: 0x14,
            b: 0x14,
        },
    );
    wait_for(b"\x1b[?997;2n\x1b[?997;1n");

    assert!(matches!(
        runtime.close_until(Instant::now() + Duration::from_secs(2)),
        CloseSettlement::Settled(Ok(()))
    ));
}

#[test]
fn replay_prelude_restores_mode_2031_without_replaying_queries() {
    use std::collections::VecDeque;

    use crate::pty::{PtyRead, PtyStatus};

    #[derive(Default)]
    struct PreludePtyState {
        output: Mutex<VecDeque<PtyRead>>,
        wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
        written: Mutex<Vec<u8>>,
    }
    struct PreludePty(Arc<PreludePtyState>);
    impl Pty for PreludePty {
        fn id(&self) -> u64 {
            43
        }
        fn mapped_cursor(&self) -> u64 {
            0
        }
        fn read(&self, _: u64) -> Result<PtyRead, String> {
            unreachable!("event-driven")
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
        fn parsed(&self, _: u64) -> Result<(), String> {
            Ok(())
        }
        fn split_control(&self) -> Option<Box<dyn Pty>> {
            Some(Box::new(Self(self.0.clone())))
        }
        fn write(&self, bytes: &[u8]) -> Result<(), String> {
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

    let shared = Arc::new(PreludePtyState::default());
    let runtime = Runtime::observe(
        Box::new(PreludePty(shared.clone())),
        WorkspaceTerminalId::new(),
    )
    .unwrap();
    shared.output.lock().unwrap().push_back(PtyRead {
        bytes: Vec::new(),
        next: 0,
        status: PtyStatus::Running,
        gap: false,
        replay_prelude: b"\x1b[?2031h\x1b[?996n".to_vec(),
        program_status: None,
        agent: None,
        focus_owned: true,
        size: None,
    });
    if let Some(wake) = shared.wake.lock().unwrap().clone() {
        wake();
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while !runtime.state.color_scheme_reporting.load(Ordering::Acquire) {
        assert!(
            Instant::now() < deadline,
            "mode 2031 not restored from replay prelude"
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        shared.written.lock().unwrap().is_empty(),
        "queries inside replay_prelude must not emit replies"
    );

    runtime.set_default_colors(
        Rgb {
            r: 0x1b,
            g: 0x1d,
            b: 0x23,
        },
        Rgb {
            r: 0xf4,
            g: 0xf7,
            b: 0xfb,
        },
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while shared.written.lock().unwrap().as_slice() != b"\x1b[?997;2n" {
        assert!(
            Instant::now() < deadline,
            "expected unsolicited light report after prelude restore, got {:?}",
            String::from_utf8_lossy(&shared.written.lock().unwrap())
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert!(matches!(
        runtime.close_until(Instant::now() + Duration::from_secs(2)),
        CloseSettlement::Settled(Ok(()))
    ));
}

#[test]
fn kitty_keyboard_query_replies_and_tracks_mode_stack() {
    use std::collections::VecDeque;

    use alacritty_terminal::term::TermMode;

    use crate::pty::{PtyRead, PtyStatus};

    #[derive(Default)]
    struct KittyPtyState {
        output: Mutex<VecDeque<PtyRead>>,
        wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
        written: Mutex<Vec<u8>>,
    }
    struct KittyPty(Arc<KittyPtyState>);
    impl Pty for KittyPty {
        fn id(&self) -> u64 {
            44
        }
        fn mapped_cursor(&self) -> u64 {
            0
        }
        fn read(&self, _: u64) -> Result<PtyRead, String> {
            unreachable!("event-driven")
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
        fn parsed(&self, _: u64) -> Result<(), String> {
            Ok(())
        }
        fn split_control(&self) -> Option<Box<dyn Pty>> {
            Some(Box::new(Self(self.0.clone())))
        }
        fn write(&self, bytes: &[u8]) -> Result<(), String> {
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

    let shared = Arc::new(KittyPtyState::default());
    let runtime = Runtime::observe(
        Box::new(KittyPty(shared.clone())),
        WorkspaceTerminalId::new(),
    )
    .unwrap();
    let payload = b"\x1b[>5u\x1b[?u";
    shared.output.lock().unwrap().push_back(PtyRead {
        bytes: payload.to_vec(),
        next: payload.len() as u64,
        status: PtyStatus::Running,
        gap: false,
        replay_prelude: Vec::new(),
        program_status: None,
        agent: None,
        focus_owned: true,
        size: None,
    });
    if let Some(wake) = shared.wake.lock().unwrap().clone() {
        wake();
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while shared.written.lock().unwrap().as_slice() != b"\x1b[?5u" {
        assert!(
            Instant::now() < deadline,
            "expected kitty keyboard reply \\x1b[?5u, got {:?}",
            String::from_utf8_lossy(&shared.written.lock().unwrap())
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        runtime.with_term(|term| term.mode().contains(TermMode::DISAMBIGUATE_ESC_CODES)),
        "expected DISAMBIGUATE_ESC_CODES mode to be active"
    );
    assert!(matches!(
        runtime.close_until(Instant::now() + Duration::from_secs(2)),
        CloseSettlement::Settled(Ok(()))
    ));
}

#[test]
fn color_scheme_mid_boot_flip_and_focus_regain_sync_theme() {
    use std::collections::VecDeque;

    use crate::pty::{PtyRead, PtyStatus};

    #[derive(Default)]
    struct SyncPtyState {
        output: Mutex<VecDeque<PtyRead>>,
        wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
        written: Mutex<Vec<u8>>,
    }
    struct SyncPty(Arc<SyncPtyState>);
    impl Pty for SyncPty {
        fn id(&self) -> u64 {
            45
        }
        fn mapped_cursor(&self) -> u64 {
            0
        }
        fn read(&self, _: u64) -> Result<PtyRead, String> {
            unreachable!("event-driven")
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
        fn parsed(&self, _: u64) -> Result<(), String> {
            Ok(())
        }
        fn split_control(&self) -> Option<Box<dyn Pty>> {
            Some(Box::new(Self(self.0.clone())))
        }
        fn write(&self, bytes: &[u8]) -> Result<(), String> {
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

    let shared = Arc::new(SyncPtyState::default());
    let runtime = Runtime::observe(
        Box::new(SyncPty(shared.clone())),
        WorkspaceTerminalId::new(),
    )
    .unwrap();
    let push = |bytes: &[u8], next: u64, focus_owned: bool| {
        shared.output.lock().unwrap().push_back(PtyRead {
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
        if let Some(wake) = shared.wake.lock().unwrap().clone() {
            wake();
        }
    };
    let wait_for = |needle: &[u8]| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !shared
            .written
            .lock()
            .unwrap()
            .windows(needle.len())
            .any(|w| w == needle)
        {
            assert!(
                Instant::now() < deadline,
                "did not observe {needle:?} in {:?}",
                String::from_utf8_lossy(&shared.written.lock().unwrap())
            );
            thread::sleep(Duration::from_millis(2));
        }
    };

    // 1. Program queries OSC 11 while dark (default [20, 20, 20]).
    let query = b"\x1b]11;?\x1b\\";
    let mut cursor = query.len() as u64;
    push(query, cursor, true);
    wait_for(b"\x1b]11;rgb:1414/1414/1414\x1b\\");

    // 2. Theme flips to light before Mode 2031 is enabled; enabling Mode 2031 must push light.
    runtime.set_default_colors(
        Rgb {
            r: 0x1b,
            g: 0x1d,
            b: 0x23,
        },
        Rgb {
            r: 0xf4,
            g: 0xf7,
            b: 0xfb,
        },
    );
    let enable = b"\x1b[?2031h";
    cursor += enable.len() as u64;
    push(enable, cursor, true);
    wait_for(b"\x1b[?997;2n");

    // 3. Lose focus, flip back to dark while unfocused (no report yet), then regain focus.
    push(b"", cursor, false);
    let deadline = Instant::now() + Duration::from_secs(3);
    while runtime.focus_owned() {
        assert!(Instant::now() < deadline, "focus_owned did not turn false");
        thread::sleep(Duration::from_millis(2));
    }
    shared.written.lock().unwrap().clear();
    runtime.set_default_colors(
        Rgb {
            r: 0xdc,
            g: 0xdc,
            b: 0xdc,
        },
        Rgb {
            r: 0x14,
            g: 0x14,
            b: 0x14,
        },
    );
    thread::sleep(Duration::from_millis(80));
    assert!(
        shared.written.lock().unwrap().is_empty(),
        "unfocused terminal must not emit color-scheme report"
    );
    push(b"", cursor, true);
    wait_for(b"\x1b[?997;1n");

    assert!(matches!(
        runtime.close_until(Instant::now() + Duration::from_secs(2)),
        CloseSettlement::Settled(Ok(()))
    ));
}
