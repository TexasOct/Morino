//! Inline interactive TUI driver for `morino-daemon pair`.
//!
//! Renders inside a dynamically sized `ratatui::Viewport::Inline` so shell
//! scrollback stays intact, falling back to an alternate-screen fullscreen
//! viewport if the terminal cannot answer inline cursor-position queries.
//! Crossterm event polling stays strictly on the main thread so it never races
//! with `ESC[6n` cursor-position queries on Unix.
//! Exiting clears the live region, restores the terminal, and prints a concise
//! permanent receipt to stdout.
use std::{
    io::{self, Write},
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crossterm::{
    cursor::{Hide, Show},
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{
        self, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    },
};
use ratatui::{Terminal, TerminalOptions, Viewport, backend::CrosstermBackend};

use morino_wire::pairing::WireTransportDirectSet;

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
const INPUT_POLL: Duration = Duration::from_millis(25);

static ALT_SCREEN_ACTIVE: AtomicBool = AtomicBool::new(false);

enum WorkerCmd {
    BeginSession,
    PollStatusNow,
    RefreshTransports,
    Decide {
        request_id: String,
        device_name: String,
        approve: bool,
    },
    Revoke {
        device_id: String,
        device_name: String,
    },
    SetDirectTransport(WireTransportDirectSet),
    Shutdown {
        cancel_session: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ViewportMode {
    Inline { height: u16 },
    Fullscreen,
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
            if ALT_SCREEN_ACTIVE.swap(false, Ordering::AcqRel) {
                let _ = execute!(io::stdout(), LeaveAlternateScreen);
            }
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
        if ALT_SCREEN_ACTIVE.swap(false, Ordering::AcqRel) {
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
        }
        let _ = execute!(io::stdout(), Show);
        let _ = disable_raw_mode();
        previous(info);
    }));
}

struct ViewportController {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
    mode: ViewportMode,
}

impl ViewportController {
    fn new(height: u16) -> io::Result<Self> {
        let backend = CrosstermBackend::new(io::stdout());
        match Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Inline(height),
            },
        ) {
            Ok(terminal) => Ok(Self {
                terminal,
                mode: ViewportMode::Inline { height },
            }),
            Err(_) => Self::new_fullscreen(),
        }
    }

    fn new_fullscreen() -> io::Result<Self> {
        execute!(io::stdout(), EnterAlternateScreen)?;
        ALT_SCREEN_ACTIVE.store(true, Ordering::Release);
        match Terminal::new(CrosstermBackend::new(io::stdout())) {
            Ok(terminal) => Ok(Self {
                terminal,
                mode: ViewportMode::Fullscreen,
            }),
            Err(error) => {
                if ALT_SCREEN_ACTIVE.swap(false, Ordering::AcqRel) {
                    let _ = execute!(io::stdout(), LeaveAlternateScreen);
                }
                Err(error)
            }
        }
    }

    fn switch_to_fullscreen(&mut self) -> io::Result<()> {
        let _ = self.terminal.clear();
        execute!(io::stdout(), EnterAlternateScreen)?;
        ALT_SCREEN_ACTIVE.store(true, Ordering::Release);
        match Terminal::new(CrosstermBackend::new(io::stdout())) {
            Ok(terminal) => {
                self.terminal = terminal;
                self.mode = ViewportMode::Fullscreen;
                Ok(())
            }
            Err(error) => {
                if ALT_SCREEN_ACTIVE.swap(false, Ordering::AcqRel) {
                    let _ = execute!(io::stdout(), LeaveAlternateScreen);
                }
                Err(error)
            }
        }
    }

    fn ensure_height(&mut self, wanted: u16) -> io::Result<()> {
        let current = match self.mode {
            ViewportMode::Fullscreen => return Ok(()),
            ViewportMode::Inline { height } => height,
        };
        if wanted == current {
            return Ok(());
        }
        self.terminal.clear()?;
        let backend = CrosstermBackend::new(io::stdout());
        match Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Inline(wanted),
            },
        ) {
            Ok(terminal) => {
                self.terminal = terminal;
                self.mode = ViewportMode::Inline { height: wanted };
                Ok(())
            }
            Err(_) => self.switch_to_fullscreen(),
        }
    }

    fn render(
        &mut self,
        state: &PairState,
        plan: layout::LayoutPlan,
        theme: theme::Theme,
        now: Instant,
    ) -> io::Result<()> {
        self.ensure_height(plan.inline_height)?;
        if let Err(error) = self
            .terminal
            .draw(|frame| view::render(frame, state, plan, theme, now))
        {
            if matches!(self.mode, ViewportMode::Inline { .. }) {
                self.switch_to_fullscreen()?;
                self.terminal
                    .draw(|frame| view::render(frame, state, plan, theme, now))?;
            } else {
                return Err(error);
            }
        }
        Ok(())
    }

    fn clear(mut self) -> io::Result<()> {
        let _ = self.terminal.clear();
        let _ = self.terminal.show_cursor();
        if matches!(self.mode, ViewportMode::Fullscreen)
            && ALT_SCREEN_ACTIVE.swap(false, Ordering::AcqRel)
        {
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
        }
        Ok(())
    }
}

fn apply_effects(
    effects: Vec<Effect>,
    state: &mut PairState,
    worker_tx: &Sender<WorkerCmd>,
    in_tmux: bool,
    event_now: Instant,
    should_exit: &mut bool,
) {
    for effect in effects {
        match effect {
            Effect::BeginSession => {
                let _ = worker_tx.send(WorkerCmd::BeginSession);
            }
            Effect::PollStatusNow => {
                let _ = worker_tx.send(WorkerCmd::PollStatusNow);
            }
            Effect::RefreshTransports => {
                let _ = worker_tx.send(WorkerCmd::RefreshTransports);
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
            Effect::SetDirectTransport(req) => {
                let _ = worker_tx.send(WorkerCmd::SetDirectTransport(req));
            }
            Effect::CopyClipboard(link) => {
                if let Err(error) = clipboard::write_osc52(&mut io::stdout(), &link, in_tmux) {
                    state.set_toast(format!("Clipboard failed: {error}"), true, event_now);
                }
            }
            Effect::RingBell => {
                let mut out = io::stdout();
                let _ = out.write_all(b"\x07");
                let _ = out.flush();
            }
            Effect::Exit => {
                *should_exit = true;
            }
        }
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

    let (rpc_tx, rpc_rx) = mpsc::channel::<RpcEvent>();
    let (worker_tx, worker_rx) = mpsc::channel::<WorkerCmd>();
    let worker_thread = spawn_worker_thread(client, worker_rx, rpc_tx);

    // Kick off the pairing session immediately.
    let _ = worker_tx.send(WorkerCmd::BeginSession);

    let (mut term_cols, mut term_rows) = terminal::size().unwrap_or((80, 24));
    let initial_plan = layout::compute(&state, term_cols, term_rows);
    let mut viewport = match ViewportController::new(initial_plan.inline_height) {
        Ok(vp) => vp,
        Err(error) => {
            let _ = worker_tx.send(WorkerCmd::Shutdown {
                cancel_session: true,
            });
            guard.restore();
            let _ = worker_thread.join();
            eprintln!("error: could not create viewport: {error}");
            return ExitCode::FAILURE;
        }
    };

    let mut run_error: Option<String> = None;
    let in_tmux = clipboard::in_tmux();
    let mut should_exit = false;
    let mut last_spinner_tick = Instant::now();

    while !should_exit {
        let now = Instant::now();
        let plan = layout::compute(&state, term_cols, term_rows);
        if let Err(error) = viewport.render(&state, plan, theme, now) {
            run_error = Some(format!("terminal render failed: {error}"));
            state.should_cancel_session = true;
            break;
        }

        let mut handled_rpc = false;
        loop {
            match rpc_rx.try_recv() {
                Ok(rpc) => {
                    handled_rpc = true;
                    let event_now = Instant::now();
                    let effects = state.apply_rpc(rpc, event_now);
                    apply_effects(
                        effects,
                        &mut state,
                        &worker_tx,
                        in_tmux,
                        event_now,
                        &mut should_exit,
                    );
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    should_exit = true;
                    break;
                }
            }
        }
        if handled_rpc || should_exit {
            continue;
        }

        match event::poll(INPUT_POLL) {
            Ok(true) => {
                let mut read_error = false;
                loop {
                    match event::read() {
                        Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => {
                            let typing = state.is_text_input_active();
                            if let Some(action) = map_key(key, typing) {
                                let event_now = Instant::now();
                                let effects = state.apply_input(action, event_now);
                                apply_effects(
                                    effects,
                                    &mut state,
                                    &worker_tx,
                                    in_tmux,
                                    event_now,
                                    &mut should_exit,
                                );
                            }
                        }
                        Ok(Event::Resize(cols, rows)) => {
                            term_cols = cols;
                            term_rows = rows;
                        }
                        Ok(_) => {}
                        Err(_) => {
                            read_error = true;
                            break;
                        }
                    }
                    if should_exit || !event::poll(Duration::ZERO).unwrap_or(false) {
                        break;
                    }
                }
                if read_error {
                    break;
                }
            }
            Ok(false) => {
                let tick_now = Instant::now();
                if tick_now.duration_since(last_spinner_tick) >= FRAME_TICK {
                    state.tick_spinner(tick_now);
                    last_spinner_tick = tick_now;
                }
            }
            Err(_) => break,
        }
    }

    let _ = worker_tx.send(WorkerCmd::Shutdown {
        cancel_session: state.should_cancel_session,
    });
    let _ = viewport.clear();
    guard.restore();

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

fn spawn_worker_thread(
    mut client: PairClient,
    cmd_rx: Receiver<WorkerCmd>,
    rpc_tx: Sender<RpcEvent>,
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
                        if rpc_tx.send(RpcEvent::SessionStarted(result)).is_err() {
                            break;
                        }
                    }
                    Ok(WorkerCmd::PollStatusNow) => {
                        let result = client.status();
                        next_poll = Instant::now() + POLL_INTERVAL;
                        if rpc_tx.send(RpcEvent::StatusUpdated(result)).is_err() {
                            break;
                        }
                    }
                    Ok(WorkerCmd::RefreshTransports) => {
                        let result = client.transports_get();
                        if rpc_tx.send(RpcEvent::TransportsLoaded(result)).is_err() {
                            break;
                        }
                    }
                    Ok(WorkerCmd::Decide {
                        request_id,
                        device_name,
                        approve,
                    }) => {
                        let result = client.decide(request_id, approve);
                        if rpc_tx
                            .send(RpcEvent::Decided {
                                approved: approve,
                                device_name,
                                result,
                            })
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
                        if rpc_tx
                            .send(RpcEvent::Revoked {
                                device_id,
                                device_name,
                                result,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(WorkerCmd::SetDirectTransport(req)) => {
                        let result = client.transport_direct_set(req);
                        next_poll = Instant::now() + POLL_INTERVAL;
                        if rpc_tx
                            .send(RpcEvent::DirectTransportUpdated(result))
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
                        if rpc_tx.send(RpcEvent::StatusUpdated(result)).is_err() {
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
