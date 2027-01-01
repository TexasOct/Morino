//! Supervised PTY backend delegating physical process ownership to the L0
//! `process-supervisor` `supervisor.v2` container socket.
use std::{
    panic::AssertUnwindSafe,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, atomic::Ordering},
    thread::Builder,
    time::Duration,
};

use morino_api::terminal_agents::TerminalAgentObservation;
use morino_domain::workspace::TerminalAgentKind;
use morino_protocol::InputResult;
use morino_sync::PoisonExt;
use morino_terminal_agents::{PreparedAgent, ShellIntegration};
use morino_wire::pty::{WireProgramStatus, WirePtyAgent, WirePtySize, WirePtyStatus};
use process_supervisor::container::{
    client::{AttachedEvent, AttachedStream, ContainerClient},
    protocol::{Mode, ProcSummary},
};
use serde::{Deserialize, Serialize};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
    time::MissedTickBehavior,
};

use super::{
    AgentLaunch, Input, LaunchSpec, Outcome, Terminal, Worker, finish, foreground, live_osc,
    prepare_launch, resume_osc,
};

pub(super) const PTY_CHECKPOINT_SCHEMA: u32 = 1;
pub(super) const PTY_CHECKPOINT_KIND: &str = "pty";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct PtyCheckpoint {
    pub schema: u32,
    pub kind: String,
    pub workspace_backend: String,
    pub workspace_id: String,
    pub identity: Option<String>,
    pub launch: Option<WirePtyAgent>,
    pub root: PathBuf,
    pub size: WirePtySize,
    pub output_first: u64,
    pub raw_cursor: u64,
    #[serde(default)]
    pub replay_prelude: Vec<u8>,
    #[serde(default)]
    pub program_status: Vec<WireProgramStatus>,
    #[serde(default)]
    pub shell_dir: Option<PathBuf>,
    #[serde(default)]
    pub shell_token: Option<String>,
    #[serde(default)]
    pub hook_dir: Option<PathBuf>,
    #[serde(default)]
    pub hook_token: Option<String>,
    #[serde(default)]
    pub hook_program_activity: bool,
    #[serde(default)]
    pub osc7577_token: Option<String>,
}

struct DriverContext {
    client: ContainerClient,
    proc_id: String,
    root: PathBuf,
    size: WirePtySize,
    resume: Option<resume_osc::Token>,
    prepared: Option<PreparedAgent>,
    integration: Option<ShellIntegration>,
    foreground_observer: Option<foreground::Observer>,
    shell_dir: Option<PathBuf>,
    shell_token: Option<String>,
    hook_dir: Option<PathBuf>,
    hook_token: Option<String>,
    hook_program_activity: bool,
    raw_cursor: u64,
    child_pid: u32,
}

impl DriverContext {
    fn snapshot_checkpoint(&self, terminal: &Terminal) -> PtyCheckpoint {
        let output = terminal.output.lock_or_recover();
        let (shell_dir, shell_token) = self
            .integration
            .as_ref()
            .map(|i| i.dir_and_token())
            .map_or_else(
                || (self.shell_dir.clone(), self.shell_token.clone()),
                |(d, t)| (Some(d), Some(t)),
            );
        let (hook_dir, hook_token, hook_program_activity) = self
            .prepared
            .as_ref()
            .and_then(|p| p.hook_dir_and_token())
            .map_or_else(
                || {
                    (
                        self.hook_dir.clone(),
                        self.hook_token.clone(),
                        self.hook_program_activity,
                    )
                },
                |(d, t, a)| (Some(d), Some(t), a),
            );
        PtyCheckpoint {
            schema: PTY_CHECKPOINT_SCHEMA,
            kind: PTY_CHECKPOINT_KIND.to_owned(),
            workspace_backend: terminal.workspace.backend.as_str().to_owned(),
            workspace_id: terminal.workspace.workspace.as_str().to_owned(),
            identity: terminal.identity.clone(),
            launch: terminal.launch.clone(),
            root: self.root.clone(),
            size: self.size,
            output_first: output.first,
            raw_cursor: self.raw_cursor,
            replay_prelude: output.replay.prelude(),
            program_status: output.programs.snapshot(),
            shell_dir,
            shell_token,
            hook_dir,
            hook_token,
            hook_program_activity,
            osc7577_token: self.resume.as_ref().map(|t| t.as_str().to_owned()),
        }
    }

    fn retain_runtime_dirs(&mut self) {
        if let Some(integration) = &mut self.integration {
            let (dir, token) = integration.retain_dir();
            self.shell_dir = Some(dir);
            self.shell_token = Some(token);
        }
        if let Some(prepared) = &mut self.prepared
            && let Some((dir, token, activity)) = prepared.retain_hook_dir()
        {
            self.hook_dir = Some(dir);
            self.hook_token = Some(token);
            self.hook_program_activity = activity;
        }
    }

    fn cleanup_runtime_dirs(&self) {
        if let Some(dir) = &self.shell_dir {
            ShellIntegration::cleanup_dir(dir);
        }
        if let Some(dir) = &self.hook_dir {
            PreparedAgent::cleanup_hook_dir(dir);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_worker(
    owned: Arc<Terminal>,
    client: ContainerClient,
    proc_id: String,
    root: PathBuf,
    size: WirePtySize,
    receive: mpsc::Receiver<Input>,
    close_rx: watch::Receiver<bool>,
    agent: AgentLaunch,
) -> Worker {
    spawn_supervised_task(owned, move |task_owned| async move {
        spawn_and_drive(
            task_owned, client, proc_id, root, size, receive, close_rx, agent,
        )
        .await
    })
}

pub(super) fn adopt_worker(
    owned: Arc<Terminal>,
    client: ContainerClient,
    summary: ProcSummary,
    checkpoint: PtyCheckpoint,
    receive: mpsc::Receiver<Input>,
    close_rx: watch::Receiver<bool>,
    ready_tx: oneshot::Sender<()>,
) -> Worker {
    spawn_supervised_task(owned, move |task_owned| async move {
        adopt_and_drive(
            task_owned, client, summary, checkpoint, receive, close_rx, ready_tx,
        )
        .await
    })
}

fn spawn_supervised_task<F, Fut>(owned: Arc<Terminal>, entry: F) -> Worker
where
    F: FnOnce(Arc<Terminal>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = anyhow::Result<u32>> + Send + 'static,
{
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let task_done = Arc::clone(&done);
    let task_owned = Arc::clone(&owned);
    let runner = async move {
        struct Publish {
            owned: Arc<Terminal>,
            outcome: Option<Outcome>,
            done: Arc<(Mutex<bool>, Condvar)>,
        }
        impl Drop for Publish {
            fn drop(&mut self) {
                finish(
                    &self.owned,
                    self.outcome.take().unwrap_or(Outcome::Panicked),
                );
                *self.done.0.lock_or_recover() = true;
                self.done.1.notify_all();
            }
        }
        let mut publish = Publish {
            owned: Arc::clone(&task_owned),
            outcome: None,
            done: task_done,
        };
        let outcome = entry(task_owned).await;
        publish.outcome = Some(Outcome::Result(outcome));
    };

    if let Ok(handle) = Handle::try_current() {
        let handle = handle.spawn(runner);
        return Worker::Task { handle, done };
    }
    let handle = Builder::new()
        .name("daemon-pty-sup".into())
        .spawn(move || {
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                super::fallback_runtime().block_on(runner);
            }));
        })
        .expect("spawn supervised PTY fallback thread");
    Worker::Thread(handle)
}

#[allow(clippy::too_many_arguments)]
async fn spawn_and_drive(
    terminal: Arc<Terminal>,
    client: ContainerClient,
    proc_id: String,
    root: PathBuf,
    size: WirePtySize,
    receive: mpsc::Receiver<Input>,
    close_rx: watch::Receiver<bool>,
    agent: AgentLaunch,
) -> anyhow::Result<u32> {
    let setup_terminal = Arc::clone(&terminal);
    let setup_root = root.clone();
    let spec = tokio::task::spawn_blocking(move || {
        prepare_launch(&setup_terminal, setup_root, size, agent)
    })
    .await
    .map_err(|error| anyhow::anyhow!("PTY setup did not complete: {error}"))??;
    let Some(spec) = spec else {
        return Ok(0);
    };
    let LaunchSpec {
        program,
        args,
        extra_env,
        root,
        size,
        prepared,
        integration,
        observer: foreground_observer,
    } = spec;

    if terminal.closing.load(Ordering::Acquire) {
        return Ok(0);
    }

    let resume = if terminal.resume_record.is_some() {
        resume_osc::Token::generate()
    } else {
        None
    };
    let mut argv = Vec::with_capacity(1 + args.len());
    argv.push(
        program
            .into_string()
            .map_err(|_| anyhow::anyhow!("PTY program path is not valid UTF-8"))?,
    );
    for arg in args {
        argv.push(
            arg.into_string()
                .map_err(|_| anyhow::anyhow!("PTY argument is not valid UTF-8"))?,
        );
    }
    let mut env = Vec::with_capacity(extra_env.len() + 3);
    env.push(("COLORTERM".to_owned(), "truecolor".to_owned()));
    env.push(("TERM_PROGRAM".to_owned(), "ghostty".to_owned()));
    for (k, v) in extra_env {
        if let (Ok(key), Ok(val)) = (k.into_string(), v.into_string()) {
            env.push((key, val));
        }
    }
    if let Some(token) = &resume {
        env.push(("OSC7577_TOKEN".to_owned(), token.as_str().to_owned()));
    }

    let (shell_dir, shell_token) = integration
        .as_ref()
        .map(|i| i.dir_and_token())
        .map_or((None, None), |(d, t)| (Some(d), Some(t)));
    let (hook_dir, hook_token, hook_program_activity) = prepared
        .as_ref()
        .and_then(|p| p.hook_dir_and_token())
        .map_or((None, None, false), |(d, t, a)| (Some(d), Some(t), a));

    let mut ctx = DriverContext {
        client: client.clone(),
        proc_id: proc_id.clone(),
        root: root.clone(),
        size,
        resume,
        prepared,
        integration,
        foreground_observer,
        shell_dir,
        shell_token,
        hook_dir,
        hook_token,
        hook_program_activity,
        raw_cursor: 0,
        child_pid: 0,
    };
    let meta = serde_json::to_vec(&ctx.snapshot_checkpoint(&terminal))?;
    let summary = client
        .proc_spawn(
            &proc_id,
            PTY_CHECKPOINT_KIND,
            Mode::Pty {
                rows: size.rows,
                cols: size.columns,
                pixel_width: size.pixel_width,
                pixel_height: size.pixel_height,
            },
            argv,
            root.to_string_lossy().into_owned(),
            env,
            &meta,
        )
        .await
        .map_err(|error| anyhow::anyhow!("supervisor proc_spawn failed: {error}"))?;
    ctx.child_pid = summary.pid;

    let (_, stream) = client
        .proc_attach(&proc_id, 0)
        .await
        .map_err(|error| anyhow::anyhow!("supervisor proc_attach failed: {error}"))?;

    terminal.output.lock_or_recover().status = WirePtyStatus::Running;
    terminal.output_changed();
    if let Some(reporter) = terminal.agent.lock_or_recover().as_ref() {
        reporter.observe(TerminalAgentObservation::Started);
        if ctx.prepared.as_ref().is_some_and(|p| !p.supported()) {
            reporter.observe(TerminalAgentObservation::Unsupported);
        }
    }

    drive_stream(terminal, ctx, stream, receive, close_rx, None, None).await
}

async fn adopt_and_drive(
    terminal: Arc<Terminal>,
    client: ContainerClient,
    summary: ProcSummary,
    checkpoint: PtyCheckpoint,
    receive: mpsc::Receiver<Input>,
    close_rx: watch::Receiver<bool>,
    ready_tx: oneshot::Sender<()>,
) -> anyhow::Result<u32> {
    let from_cursor = summary.first_cursor;
    let target_cursor = summary.next_cursor;
    {
        let mut output = terminal.output.lock_or_recover();
        output.status = WirePtyStatus::Running;
        output.first = if from_cursor == 0 {
            0
        } else {
            checkpoint.output_first.max(from_cursor)
        };
        if from_cursor > 0 {
            output.replay.seed_prelude(&checkpoint.replay_prelude);
        }
        output.programs.restore(checkpoint.program_status.clone());
    }
    terminal.output_changed();

    let integration = match (&checkpoint.shell_dir, &checkpoint.shell_token) {
        (Some(dir), Some(token)) => ShellIntegration::reattach(dir.clone(), token.clone()).ok(),
        _ => None,
    };
    let prepared = match (
        &checkpoint.hook_dir,
        &checkpoint.hook_token,
        &checkpoint.launch,
    ) {
        (Some(dir), Some(token), Some(launch)) => PreparedAgent::reattach_receiver(
            launch.kind.into(),
            dir.clone(),
            token.clone(),
            checkpoint.hook_program_activity,
        )
        .ok(),
        _ => None,
    };
    let resume = checkpoint
        .osc7577_token
        .clone()
        .and_then(resume_osc::Token::from_raw);

    let (_, stream) = match client.proc_attach(&summary.id, from_cursor).await {
        Ok(attached) => attached,
        Err(error) => {
            let _ = ready_tx.send(());
            return Err(anyhow::anyhow!(
                "supervisor adopt proc_attach failed: {error}"
            ));
        }
    };

    let ctx = DriverContext {
        client,
        proc_id: summary.id,
        root: checkpoint.root,
        size: checkpoint.size,
        resume,
        prepared,
        integration,
        foreground_observer: None,
        shell_dir: checkpoint.shell_dir,
        shell_token: checkpoint.shell_token,
        hook_dir: checkpoint.hook_dir,
        hook_token: checkpoint.hook_token,
        hook_program_activity: checkpoint.hook_program_activity,
        raw_cursor: from_cursor,
        child_pid: summary.pid,
    };

    let (ready_tx, drain_target) = if target_cursor <= from_cursor {
        let _ = ready_tx.send(());
        (None, None)
    } else {
        (Some(ready_tx), Some(target_cursor))
    };

    drive_stream(
        terminal,
        ctx,
        stream,
        receive,
        close_rx,
        ready_tx,
        drain_target,
    )
    .await
}

async fn drive_stream(
    terminal: Arc<Terminal>,
    mut ctx: DriverContext,
    mut stream: AttachedStream,
    mut receive: mpsc::Receiver<Input>,
    mut close_rx: watch::Receiver<bool>,
    mut ready_tx: Option<oneshot::Sender<()>>,
    drain_target: Option<u64>,
) -> anyhow::Result<u32> {
    let request_kind = terminal
        .launch
        .as_ref()
        .map_or(TerminalAgentKind::Pi, |launch| launch.kind.into());
    let mut observer_failed = false;
    let mut live_osc = live_osc::LiveOsc::default();
    let mut published = Vec::new();
    let mut previous_resume_time = 0;
    let mut resume_update: Option<resume_osc::Update> = None;
    let mut tried_locator = None;
    let mut persisted_locator = None;
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        if !observer_failed && let Some(prepared) = &mut ctx.prepared {
            match std::panic::catch_unwind(AssertUnwindSafe(|| prepared.drain())) {
                Ok(events) => {
                    let reporter = terminal.agent.lock_or_recover().clone();
                    if let Some(reporter) = reporter {
                        for event in events {
                            if matches!(event, TerminalAgentObservation::StartFailed) {
                                terminal.close();
                            }
                            reporter.observe(event);
                        }
                    }
                }
                Err(_) => {
                    observer_failed = true;
                    terminal.close();
                    if let Some(reporter) = terminal.agent.lock_or_recover().as_ref() {
                        reporter.observe(TerminalAgentObservation::StartFailed);
                    }
                }
            }
        }
        if !terminal.closing.load(Ordering::Acquire)
            && !terminal.handoff.load(Ordering::Acquire)
            && let Some(record) = terminal.resume_record.as_ref()
            && (resume_update.is_some() || persisted_locator.is_some())
        {
            let locator = terminal
                .agent
                .lock_or_recover()
                .as_ref()
                .and_then(|reporter| reporter.snapshot().resume_locator.clone());
            if resume_update
                .as_ref()
                .is_some_and(|update| update.expired())
            {
                resume_update = None;
            }
            if let Some(update) = resume_update.take() {
                let needs_locator =
                    update.selection.is_some() && request_kind == TerminalAgentKind::Pi;
                if needs_locator && (locator.is_none() || locator == tried_locator) {
                    resume_update = Some(update);
                } else {
                    tried_locator = locator.clone();
                    let record = record.clone();
                    let root = ctx.root.clone();
                    let (saved, update, locator) = tokio::task::spawn_blocking(move || {
                        let saved =
                            record.apply(&update, locator.as_deref(), request_kind, &root)?;
                        anyhow::Ok((saved, update, locator))
                    })
                    .await??;
                    persisted_locator = if saved { locator } else { None };
                    if !saved && needs_locator {
                        resume_update = Some(update);
                    }
                }
            }
            let selection_changed = persisted_locator.as_ref().is_some_and(|saved| {
                terminal
                    .agent
                    .lock_or_recover()
                    .as_ref()
                    .is_some_and(|reporter| {
                        reporter.snapshot().resume_locator.as_ref() != Some(saved)
                    })
            });
            if selection_changed {
                let record = record.clone();
                tokio::task::spawn_blocking(move || record.clear()).await??;
                persisted_locator = None;
            }
        }
        if !terminal.closing.load(Ordering::Acquire)
            && !terminal.handoff.load(Ordering::Acquire)
            && let Some(observer) = &mut ctx.foreground_observer
        {
            observer.poll(&terminal, ctx.child_pid, None, ctx.integration.as_ref());
        }

        if terminal.handoff.load(Ordering::Acquire) {
            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(());
            }
            ctx.retain_runtime_dirs();
            let meta = serde_json::to_vec(&ctx.snapshot_checkpoint(&terminal))?;
            let _ = ctx
                .client
                .proc_checkpoint(&ctx.proc_id, ctx.raw_cursor, &meta)
                .await;
            let _ = stream.detach().await;
            return Ok(0);
        }
        if terminal.closing.load(Ordering::Acquire) {
            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(());
            }
            let _ = stream.detach().await;
            let code = ctx
                .client
                .proc_close(&ctx.proc_id, 500)
                .await
                .ok()
                .flatten()
                .unwrap_or(0);
            ctx.cleanup_runtime_dirs();
            return Ok(u32::try_from(code).unwrap_or(0));
        }

        if !terminal.closing.load(Ordering::Acquire)
            && !terminal.handoff.load(Ordering::Acquire)
            && let Some(size) = terminal.take_pending_resize()
        {
            ctx.size = size;
            let _ = stream
                .resize(size.rows, size.columns, size.pixel_width, size.pixel_height)
                .await;
        }
        tokio::select! {
            _ = close_rx.changed() => {
                // Loop top handles handoff vs explicit close.
            }
            () = terminal.resize_notify.notified(), if !terminal.closing.load(Ordering::Acquire) && !terminal.handoff.load(Ordering::Acquire) => {}
            input = receive.recv() => {
                match input {
                    Some(Input::Write(write)) => {
                        let (bytes, completion) = write.take_bytes_and_finish();
                        match stream.write(&bytes).await {
                            Ok(()) => {
                                if let Some(done) = completion {
                                    done.finish(InputResult::Written);
                                }
                            }
                            Err(_) => {
                                drop(completion);
                            }
                        }
                    }
                    None => {
                        terminal.close();
                    }
                }
            }
            event = stream.recv() => {
                match event {
                    Ok(Some(AttachedEvent::Stdout { next, gap, data, .. })) => {
                        ctx.raw_cursor = next;
                        let mut status_replies = Vec::new();
                        published.clear();
                        let mut title_update = None;
                        {
                            let mut output = terminal.output.lock_or_recover();
                            if gap {
                                // Underlying supervisor ring evicted bytes; advance output.first
                                // to match the gap edge so client reads observe `gap == true`.
                                let evicted = output.bytes.len() as u64;
                                output.bytes.clear();
                                output.first = output.first.saturating_add(evicted).max(ctx.raw_cursor);
                            }
                            live_osc.feed(&data, &mut published, |osc_event| match osc_event {
                                live_osc::Event::StatusQuery => {
                                    status_replies.push(live_osc::STATUS_REPLY.to_vec());
                                }
                                live_osc::Event::StatusReport(body) => {
                                    output.programs.update(body);
                                }
                                live_osc::Event::ShellPrompt => {
                                    output.programs.foreground_ended();
                                }
                                live_osc::Event::Reset => {
                                    output.programs.reset();
                                }
                                live_osc::Event::WindowTitle(body) => {
                                    let decoded = String::from_utf8_lossy(body);
                                    let sanitized =
                                        morino_domain::workspace::sanitize_osc_title(&decoded);
                                    if sanitized.is_empty() {
                                        if output.last_title.take().is_some() {
                                            title_update = Some(String::new());
                                        }
                                    } else {
                                        let stripped = morino_domain::workspace::strip_osc_title_activity_prefix(
                                            &sanitized,
                                        );
                                        if !stripped.is_empty()
                                            && output.last_title.as_deref() != Some(stripped)
                                        {
                                            output.last_title = Some(stripped.to_owned());
                                            title_update = Some(stripped.to_owned());
                                        }
                                    }
                                }
                                live_osc::Event::ResumeReport(body) => {
                                    if !terminal.closing.load(Ordering::Acquire)
                                        && !terminal.handoff.load(Ordering::Acquire)
                                        && let Some(update) = ctx.resume.as_ref().and_then(|token| {
                                            token.verify(
                                                body,
                                                ctx.child_pid,
                                                resume_osc::unix_seconds(),
                                                previous_resume_time,
                                            )
                                        })
                                    {
                                        previous_resume_time = update.time;
                                        tried_locator = None;
                                        resume_update = Some(update);
                                    }
                                }
                            });
                            output.append(&published);
                        }
                        if let Some(title) = title_update
                            && let Some(surface) = &terminal.surface
                            && let Some(raw_id) = &terminal.identity
                            && let Ok(term_id) =
                                morino_domain::workspace::WorkspaceTerminalId::parse(raw_id)
                        {
                            surface.on_terminal_title(&terminal.workspace, &term_id, title);
                        }
                        for reply in status_replies {
                            let _ = stream.write(&reply).await;
                        }
                        terminal.output_changed();
                        if let Some(target) = drain_target
                            && ctx.raw_cursor >= target
                            && let Some(tx) = ready_tx.take()
                        {
                            let _ = tx.send(());
                        }
                    }
                    Ok(Some(AttachedEvent::Stderr(_))) => {}
                    Ok(Some(AttachedEvent::Exited(code))) => {
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(());
                        }
                        published.clear();
                        live_osc.flush_prefix(&mut published);
                        if !published.is_empty() {
                            terminal.output.lock_or_recover().append(&published);
                            terminal.output_changed();
                        }
                        let _ = stream.detach().await;
                        let _ = ctx.client.proc_close(&ctx.proc_id, 100).await;
                        ctx.cleanup_runtime_dirs();
                        return Ok(code.and_then(|c| u32::try_from(c).ok()).unwrap_or(0));
                    }
                    Ok(None) => {
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(());
                        }
                        if terminal.handoff.load(Ordering::Acquire) {
                            ctx.retain_runtime_dirs();
                            return Ok(0);
                        }
                        ctx.cleanup_runtime_dirs();
                        return Err(anyhow::anyhow!("supervisor container stream closed unexpectedly"));
                    }
                    Err(error) => {
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(());
                        }
                        if terminal.handoff.load(Ordering::Acquire) {
                            ctx.retain_runtime_dirs();
                            return Ok(0);
                        }
                        ctx.cleanup_runtime_dirs();
                        return Err(anyhow::anyhow!("supervisor container stream error: {error}"));
                    }
                }
            }
            _ = tick.tick() => {
                if let Some(tx) = ready_tx.take() {
                    let _ = tx.send(());
                }
            }
        }
    }
}

pub(super) fn format_proc_id(epoch: u128, local_id: u64) -> String {
    format!("pty-{epoch}-{local_id}")
}

pub(super) fn parse_checkpoint(summary: &ProcSummary) -> Option<PtyCheckpoint> {
    if summary.mode_kind != "pty" {
        return None;
    }
    let bytes = {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        STANDARD.decode(summary.meta_b64.as_bytes()).ok()?
    };
    let cp: PtyCheckpoint = serde_json::from_slice(&bytes).ok()?;
    if cp.schema != PTY_CHECKPOINT_SCHEMA || cp.kind != PTY_CHECKPOINT_KIND {
        return None;
    }
    Some(cp)
}
