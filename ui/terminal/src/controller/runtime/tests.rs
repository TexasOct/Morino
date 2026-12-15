use super::*;

use alacritty_terminal::vte::ansi::Processor;

mod output;

fn events() -> TerminalEvents {
    TerminalEvents {
        state: Arc::new(State {
            images: Arc::new(crate::images::Store::default()),
            #[cfg(target_os = "macos")]
            termini: None,
            dirty: AtomicBool::new(false),
            sync_pending: AtomicUsize::new(0),
            parser_present: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            exited: AtomicBool::new(false),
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
    use octarium_api::BackendId;
    use octarium_api::ServiceId;
    use octarium_api::WorkspaceKey;
    use octarium_api::terminal_agents::TerminalAgentRunId;
    use octarium_domain::workspace::TerminalAgentKind;
    use octarium_domain::workspace::{WorkspaceId, WorkspaceTerminalId};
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
    for name in [Some("first"), Some("renamed"), None] {
        agent.session_name = name.map(str::to_owned);
        events
            .state
            .observe_agent(Some(agent.clone()), &terminal)
            .unwrap();
        assert_eq!(
            events
                .state
                .agent
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .session_name
                .as_deref(),
            name
        );
        assert!(!events.state.dirty.load(Ordering::Acquire));
    }
    agent.resume_observed = true;
    agent.resume_locator = Some("native-locator".into());
    events
        .state
        .observe_agent(Some(agent.clone()), &terminal)
        .unwrap();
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
