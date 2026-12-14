//! Session commands share one bounded writer, not one receipt wait. Opaque
//! preparation tokens and workspace mutations remain ordered barriers: never
//! guess the owner of a token or overtake a destructive operation.
use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    task::{Wake, Waker},
    time::Duration,
};

use super::exchange::{CommandReceipt, ExchangeError};
use octarium_api::{
    BackendError, Command, CommandResult, ErrorCode, RequestHandle, SessionKey, WorkspaceKey,
    requests::{AdmittedRequest, Completion, RequestQueue, RequestReceiver, RequestSequence},
};
use octarium_sync::PoisonExt;
use octarium_ui_core::ipc::{
    async_runtime,
    request::{RequestError, Requests},
};
use tokio::sync::Notify;

const WORKER_IDLE: Duration = Duration::from_millis(200);

pub struct QueuedCommand {
    pub command: Command,
    pub permission_grant: Option<u64>,
    pub recovery_grant: Option<u64>,
}

type Key = Option<SessionKey>;
type Request = AdmittedRequest<QueuedCommand, CommandResult>;

fn target(command: &Command) -> Key {
    use Command::*;
    match command {
        OpenSession { session }
        | OpenSessionAt { session, .. }
        | OpenSessionInitialized { session, .. }
        | EnsureSessionRuntime { session }
        | DiscoverSessionCommands { session }
        | Prompt { session, .. }
        | PromptWithImages { session, .. }
        | RenameSession { session, .. }
        | SetSessionTitle { session, .. }
        | Settings { session, .. }
        | PrepareSessionClose { session }
        | PrepareSessionCloseAt { session, .. }
        | PrepareSessionCloseAtBy { session, .. }
        | ArchiveSession { session, .. }
        | RestoreSession { session } => Some(session.clone()),
        MarkRead { through, .. } => Some(through.session.clone()),
        ClaimQueueRecovery { key } | AcknowledgeQueueRecovery { key, .. } => {
            Some(key.lease.session.clone())
        }
        CompactSession { lease, .. }
        | DecidePermission { lease, .. }
        | ClearQueue { lease }
        | ChangeQueueItem { lease, .. }
        | StopWork { lease }
        | InspectSubagentObservation { lease, .. }
        | RefreshSubagentObservation { lease }
        | SteerSubagentObservation { lease, .. }
        | CancelSubagentInspection { lease, .. }
        | ReleaseSession { lease }
        | RespondToExtension { lease, .. } => Some(lease.session.clone()),
        CreateSession { .. }
        | CreateSessionInitialized { .. }
        | CreateSessionWithProjectAgent { .. }
        | CommitSessionClose { .. }
        | CancelSessionClose { .. }
        | SaveFile { .. }
        | RegisterProject { .. }
        | UpdateProject { .. }
        | RenameProject { .. }
        | SetProjectAgent { .. }
        | RemoveProject { .. }
        | RegisterWorkspace { .. }
        | UpdateWorkspace { .. }
        | RenameWorkspace { .. }
        | RemoveWorkspace { .. }
        | PrepareWorkspaceRelease { .. }
        | PrepareWorkspaceReleaseBy { .. }
        | ApproveWorkspaceRelease { .. }
        | CancelWorkspaceRelease { .. }
        | CommitWorkspaceRelease { .. }
        | FlushPersistence => None,
    }
}

#[derive(Default)]
struct Slots {
    total: usize,
    per_key: HashMap<Key, usize>,
}

impl Slots {
    fn release(&mut self, key: &Key) {
        self.total -= 1;
        let count = self.per_key.get_mut(key).expect("admitted key");
        *count -= 1;
        if *count == 0 {
            self.per_key.remove(key);
        }
    }
}

#[derive(Clone)]
pub struct Commands {
    queue: RequestQueue<QueuedCommand, CommandResult>,
    slots: Arc<Mutex<Slots>>,
    capacity: usize,
    notify: Arc<Notify>,
}

impl Commands {
    pub fn start(
        sequence: RequestSequence,
        capacity: NonZeroUsize,
        requests: Arc<Requests>,
        workspace: WorkspaceKey,
        request_failed: fn(RequestError) -> BackendError,
    ) -> Self {
        let (queue, receiver) = RequestQueue::bounded_with_sequence(sequence, capacity);
        let slots = Arc::new(Mutex::new(Slots::default()));
        let counts = slots.clone();
        let notify = Arc::new(Notify::new());
        let task_notify = notify.clone();
        async_runtime::spawn(async move {
            run_async(
                requests,
                workspace,
                receiver,
                counts,
                task_notify,
                request_failed,
            )
            .await;
        });
        Self {
            queue,
            slots,
            capacity: capacity.get(),
            notify,
        }
    }

    pub fn submit(
        &self,
        command: QueuedCommand,
    ) -> Result<RequestHandle<CommandResult>, BackendError> {
        let key = target(&command.command);
        let mut slots = self
            .slots
            .try_lock()
            .map_err(|_| BackendError::new(ErrorCode::Busy, "command admission is busy"))?;
        // Count queued AND written requests. A stalled session cannot consume
        // the entire negotiated budget when at least two slots are available.
        if slots.total >= self.capacity
            || slots.per_key.get(&key).copied().unwrap_or(0) >= self.capacity.div_ceil(2)
        {
            return Err(BackendError::new(
                ErrorCode::QueueFull,
                "command lane is full",
            ));
        }
        let handle = self.queue.submit(command)?;
        slots.total += 1;
        *slots.per_key.entry(key).or_default() += 1;
        drop(slots);
        self.notify.notify_one();
        Ok(handle)
    }
}

struct NotifyWaker(Arc<Notify>);

impl Wake for NotifyWaker {
    fn wake(self: Arc<Self>) {
        self.0.notify_one();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.notify_one();
    }
}

async fn run_async(
    requests: Arc<Requests>,
    workspace: WorkspaceKey,
    receiver: RequestReceiver<QueuedCommand, CommandResult>,
    slots: Arc<Mutex<Slots>>,
    notify: Arc<Notify>,
    request_failed: fn(RequestError) -> BackendError,
) {
    let exchange_failed = |error| match error {
        ExchangeError::Encode(error) | ExchangeError::Decode(error) => error,
        ExchangeError::Request(error) => request_failed(error),
    };
    let waker = Waker::from(Arc::new(NotifyWaker(notify.clone())));
    let mut waiting = VecDeque::<(Key, Request)>::new();
    let mut active = HashMap::<Key, (CommandReceipt, Completion<CommandResult>)>::new();
    let mut disconnected = false;
    loop {
        active.retain(|key, (receipt, completion)| {
            receipt.register_waker(&waker);
            let result = match receipt.try_result(&requests) {
                Ok(None) => return true,
                Ok(Some(result)) => Ok(result),
                Err(error) => Err(exchange_failed(error)),
            };
            slots.lock_or_recover().release(key);
            let _ = completion.complete(result);
            false
        });
        // Scan in admission order. An occupied A blocks later A entries, but
        // not B; a workspace barrier must wait for all preceding work.
        let mut i = 0;
        while i < waiting.len() && !active.contains_key(&None) {
            let key = &waiting[i].0;
            if key.is_none() && (i != 0 || !active.is_empty()) {
                break;
            }
            if active.contains_key(key) {
                i += 1;
                continue;
            }
            let (key, req) = waiting.remove(i).unwrap();
            if matches!(req.completion.begin_execution(), Ok(true)) {
                match CommandReceipt::start(
                    &requests,
                    &workspace,
                    req.completion.id().sequence,
                    &req.payload.command,
                    req.payload.permission_grant,
                    req.payload.recovery_grant,
                )
                .map_err(exchange_failed)
                {
                    Ok(receipt) => {
                        receipt.register_waker(&waker);
                        active.insert(key, (receipt, req.completion));
                        continue;
                    }
                    Err(error) => {
                        slots.lock_or_recover().release(&key);
                        let _ = req.completion.complete(Err(error));
                        continue;
                    }
                }
            }
            slots.lock_or_recover().release(&key);
        }
        if !disconnected {
            loop {
                match receiver.try_recv() {
                    Ok(req) => waiting.push_back((target(&req.payload.command), req)),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                }
            }
            if !waiting.is_empty() && !active.contains_key(&None) {
                // Newly received items may target idle sessions; scan them immediately.
                let can_dispatch_any = waiting.iter().enumerate().any(|(idx, (key, _))| {
                    if key.is_none() {
                        idx == 0 && active.is_empty()
                    } else {
                        !active.contains_key(key)
                    }
                });
                if can_dispatch_any {
                    continue;
                }
            }
        }
        if let Some(deadline) = active.values().map(|(receipt, _)| receipt.deadline()).min() {
            tokio::select! {
                _ = notify.notified() => {}
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {}
            }
        } else if disconnected {
            return;
        } else {
            tokio::select! {
                _ = notify.notified() => {}
                _ = tokio::time::sleep(WORKER_IDLE) => {}
            }
        }
    }
}
