//! Inline interactive TUI driver for `morino-daemon pair`.
//!
//! Renders inside a dynamically sized `ratatui::Viewport::Inline` so shell
//! scrollback stays intact. Exiting clears the live region, restores the
//! terminal, and prints a concise permanent receipt to stdout.
use std::{
    io::{self, Write},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crossterm::{
    cursor::{Hide, Show},
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{self, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, TerminalOptions, Viewport, backend::CrosstermBackend};

use morino_wire::pairing::WirePairingTransportSet;

use super::{
    client::PairClient,
    state::{Effect, InputAction, PairState, RpcEvent},
};

mod clipboard;
mod layout;
#[cfg(test)]
mod tests;
mod theme;
mod view;

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const FRAME_TICK: Duration = Duration::from_millis(80);
const INPUT_POLL: Duration = Duration::from_millis(50);

enum WorkerCmd {
    BeginSession,
    PollStatusNow,
    Decide {
        request_id: String,
        device_name: String,
        approve: bool,
    },
    Revoke {
        device_id: String,
        device_name: String,
    },
    SetTransport(WirePairingTransportSet),
    Shutdown {
        cancel_session: bool,
    },
}

enum UiEvent {
    Input(InputAction),
    Resize(u16, u16),
    Rpc(RpcEvent),
}

struct TerminalGuard {
    active: bool,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        if let Err(error) = execute!(io::stdout(), Hide) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        Ok(Self { active: true })
    }

    fn restore(&mut self) {
        if self.active {
            let _ = execute!(io::stdout(), Show);
            let _ = disable_raw_mode();
            self.active = false;
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(io::stdout(), Show);
        let _ = disable_raw_mode();
        previous(info);
    }));
}

struct ViewportController {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
    height: u16,
}

impl ViewportController {
    fn new(height: u16) -> io::Result<Self> {
        let backend = CrosstermBackend::new(io::stdout());
        let terminal = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Inline(height),
            },
        )?;
        Ok(Self { terminal, height })
    }

    fn ensure_height(&mut self, wanted: u16) -> io::Result<()> {
        if wanted == self.height {
            return Ok(());
        }
        self.terminal.clear()?;
        let backend = CrosstermBackend::new(io::stdout());
        self.terminal = Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Inline(wanted),
            },
        )?;
        self.height = wanted;
        Ok(())
    }

    fn draw(
        &mut self,
        state: &PairState,
        plan: layout::LayoutPlan,
        theme: theme::Theme,
        now: Instant,
    ) -> io::Result<()> {
        self.terminal.draw(|frame| {
            view::render(frame, state, plan, theme, now);
        })?;
        Ok(())
    }

    fn clear(mut self) -> io::Result<()> {
        self.terminal.clear()?;
        let _ = self.terminal.show_cursor();
        Ok(())
    }
}

pub(crate) fn run(
    client: PairClient,
    socket_display: String,
    show_qr: bool,
    no_color: bool,
) -> ExitCode {
    let host_name = client.host_name().to_owned();
    let theme = theme::Theme::new(no_color);
    let mut state = PairState::new(host_name, socket_display, show_qr);

    install_panic_hook();
    let mut guard = match TerminalGuard::enter() {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("error: could not initialize terminal UI: {error}");
            return ExitCode::FAILURE;
        }
    };

    let (ui_tx, ui_rx) = mpsc::channel::<UiEvent>();
    let (worker_tx, worker_rx) = mpsc::channel::<WorkerCmd>();
    let stop = Arc::new(AtomicBool::new(false));
    let text_input_active = Arc::new(AtomicBool::new(false));

    let input_thread = spawn_input_thread(
        ui_tx.clone(),
        Arc::clone(&stop),
        Arc::clone(&text_input_active),
    );
    let worker_thread = spawn_worker_thread(client, worker_rx, ui_tx);

    // Kick off the pairing session immediately.
    let _ = worker_tx.send(WorkerCmd::BeginSession);

    let (mut term_cols, mut term_rows) = terminal::size().unwrap_or((80, 24));
    let initial_plan = layout::compute(&state, term_cols, term_rows);
    let mut viewport = match ViewportController::new(initial_plan.inline_height) {
        Ok(vp) => vp,
        Err(error) => {
            stop.store(true, Ordering::Relaxed);
            let _ = worker_tx.send(WorkerCmd::Shutdown {
                cancel_session: true,
            });
            guard.restore();
            eprintln!("error: could not create inline viewport: {error}");
            return ExitCode::FAILURE;
        }
    };

    let mut run_error: Option<String> = None;
    let in_tmux = clipboard::in_tmux();
    let mut should_exit = false;

    while !should_exit {
        let now = Instant::now();
        let plan = layout::compute(&state, term_cols, term_rows);
        if let Err(error) = viewport
            .ensure_height(plan.inline_height)
            .and_then(|()| viewport.draw(&state, plan, theme, now))
        {
            run_error = Some(format!("terminal render failed: {error}"));
            state.should_cancel_session = true;
            break;
        }

        match ui_rx.recv_timeout(FRAME_TICK) {
            Ok(ev) => {
                let mut pending_events = vec![ev];
                while let Ok(extra) = ui_rx.try_recv() {
                    pending_events.push(extra);
                }
                for event in pending_events {
                    let event_now = Instant::now();
                    let effects = match event {
                        UiEvent::Input(action) => state.apply_input(action, event_now),
                        UiEvent::Resize(cols, rows) => {
                            term_cols = cols;
                            term_rows = rows;
                            Vec::new()
                        }
                        UiEvent::Rpc(rpc) => state.apply_rpc(rpc, event_now),
                    };
                    for effect in effects {
                        match effect {
                            Effect::BeginSession => {
                                let _ = worker_tx.send(WorkerCmd::BeginSession);
                            }
                            Effect::PollStatusNow => {
                                let _ = worker_tx.send(WorkerCmd::PollStatusNow);
                            }
                            Effect::Decide {
                                request_id,
                                device_name,
                                approve,
                            } => {
                                let _ = worker_tx.send(WorkerCmd::Decide {
                                    request_id,
                                    device_name,
                                    approve,
                                });
                            }
                            Effect::Revoke {
                                device_id,
                                device_name,
                            } => {
                                let _ = worker_tx.send(WorkerCmd::Revoke {
                                    device_id,
                                    device_name,
                                });
                            }
                            Effect::SetTransport(req) => {
                                let _ = worker_tx.send(WorkerCmd::SetTransport(req));
                            }
                            Effect::CopyClipboard(link) => {
                                if let Err(error) =
                                    clipboard::write_osc52(&mut io::stdout(), &link, in_tmux)
                                {
                                    state.set_toast(
                                        format!("Clipboard failed: {error}"),
                                        true,
                                        event_now,
                                    );
                                }
                            }
                            Effect::RingBell => {
                                let mut out = io::stdout();
                                let _ = out.write_all(b"\x07");
                                let _ = out.flush();
                            }
                            Effect::Exit => {
                                should_exit = true;
                            }
                        }
                    }
                    text_input_active.store(state.is_text_input_active(), Ordering::Relaxed);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                state.tick_spinner(Instant::now());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                should_exit = true;
            }
        }
    }

    stop.store(true, Ordering::Relaxed);
    let _ = worker_tx.send(WorkerCmd::Shutdown {
        cancel_session: state.should_cancel_session,
    });
    let _ = viewport.clear();
    guard.restore();

    let _ = input_thread.join();
    let _ = worker_thread.join();

    if let Some(error) = run_error {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }

    let mut stdout = io::stdout();
    for line in state.scrollback_receipt() {
        let _ = writeln!(stdout, "{line}");
    }
    let _ = stdout.flush();

    ExitCode::from(state.final_exit_code())
}

fn spawn_input_thread(
    ui_tx: Sender<UiEvent>,
    stop: Arc<AtomicBool>,
    text_input_active: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("morino-pair-input".into())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match event::poll(INPUT_POLL) {
                    Ok(true) => match event::read() {
                        Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => {
                            let typing = text_input_active.load(Ordering::Relaxed);
                            if let Some(action) = map_key(key, typing)
                                && ui_tx.send(UiEvent::Input(action)).is_err()
                            {
                                break;
                            }
                        }
                        Ok(Event::Resize(cols, rows)) => {
                            if ui_tx.send(UiEvent::Resize(cols, rows)).is_err() {
                                break;
                            }
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    },
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        })
        .expect("spawn pair input thread")
}

fn spawn_worker_thread(
    mut client: PairClient,
    cmd_rx: Receiver<WorkerCmd>,
    ui_tx: Sender<UiEvent>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("morino-pair-ipc".into())
        .spawn(move || {
            let mut next_poll = Instant::now() + POLL_INTERVAL;
            loop {
                let wait = next_poll.saturating_duration_since(Instant::now());
                match cmd_rx.recv_timeout(wait) {
                    Ok(WorkerCmd::BeginSession) => {
                        let result = client.begin();
                        next_poll = Instant::now() + POLL_INTERVAL;
                        if ui_tx
                            .send(UiEvent::Rpc(RpcEvent::SessionStarted(result)))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(WorkerCmd::PollStatusNow) => {
                        let result = client.status();
                        next_poll = Instant::now() + POLL_INTERVAL;
                        if ui_tx
                            .send(UiEvent::Rpc(RpcEvent::StatusUpdated(result)))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(WorkerCmd::Decide {
                        request_id,
                        device_name,
                        approve,
                    }) => {
                        let result = client.decide(request_id, approve);
                        if ui_tx
                            .send(UiEvent::Rpc(RpcEvent::Decided {
                                approved: approve,
                                device_name,
                                result,
                            }))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(WorkerCmd::Revoke {
                        device_id,
                        device_name,
                    }) => {
                        let result = client.revoke(device_id.clone());
                        if ui_tx
                            .send(UiEvent::Rpc(RpcEvent::Revoked {
                                device_id,
                                device_name,
                                result,
                            }))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(WorkerCmd::SetTransport(req)) => {
                        let result = client.transport_set(req);
                        next_poll = Instant::now() + POLL_INTERVAL;
                        if ui_tx
                            .send(UiEvent::Rpc(RpcEvent::TransportUpdated(result)))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(WorkerCmd::Shutdown { cancel_session }) => {
                        if cancel_session {
                            let _ = client.cancel();
                        }
                        client.shutdown();
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let result = client.status();
                        next_poll = Instant::now() + POLL_INTERVAL;
                        if ui_tx
                            .send(UiEvent::Rpc(RpcEvent::StatusUpdated(result)))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        client.shutdown();
                        break;
                    }
                }
            }
        })
        .expect("spawn pair IPC thread")
}

fn map_key(key: KeyEvent, text_input_active: bool) -> Option<InputAction> {
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
    {
        return Some(InputAction::Cancel);
    }
    if text_input_active {
        return match key.code {
            KeyCode::Tab | KeyCode::BackTab => Some(InputAction::SwitchTab),
            KeyCode::Up => Some(InputAction::MoveUp),
            KeyCode::Down => Some(InputAction::MoveDown),
            KeyCode::Enter => Some(InputAction::Confirm),
            KeyCode::Esc => Some(InputAction::Escape),
            KeyCode::Backspace => Some(InputAction::Backspace),
            KeyCode::Char(ch)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                Some(InputAction::TypeChar(ch))
            }
            _ => None,
        };
    }
    match key.code {
        KeyCode::Char('q') | KeyCode::Char('Q') => Some(InputAction::Quit),
        KeyCode::Char('c') | KeyCode::Char('C') => Some(InputAction::CopyLink),
        KeyCode::Char('l') | KeyCode::Char('L') => Some(InputAction::ToggleRawLink),
        KeyCode::Char('v') | KeyCode::Char('V') => Some(InputAction::ToggleQr),
        KeyCode::Char('r') | KeyCode::Char('R') => Some(InputAction::Regenerate),
        KeyCode::Char('t') | KeyCode::Char('T') => Some(InputAction::OpenTransport),
        KeyCode::Tab | KeyCode::BackTab => Some(InputAction::SwitchTab),
        KeyCode::Up | KeyCode::Char('k') => Some(InputAction::MoveUp),
        KeyCode::Down | KeyCode::Char('j') => Some(InputAction::MoveDown),
        KeyCode::Left | KeyCode::Char('h') => Some(InputAction::MoveLeft),
        KeyCode::Right => Some(InputAction::MoveRight),
        KeyCode::Enter => Some(InputAction::Confirm),
        KeyCode::Char('y') | KeyCode::Char('Y') => Some(InputAction::ApproveShortcut),
        KeyCode::Char('n') | KeyCode::Char('N') => Some(InputAction::DeclineShortcut),
        KeyCode::Char('x') | KeyCode::Char('X') => Some(InputAction::RevokeShortcut),
        KeyCode::Esc => Some(InputAction::Escape),
        _ => None,
    }
}
