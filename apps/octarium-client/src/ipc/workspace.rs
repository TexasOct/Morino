//! Client-side workspace observation ownership, independent of daemon execution.
//!
//! Connection and release work runs off the UI thread. Tokens identify one
//! acquisition incarnation; a reconnect creates a new incarnation and never
//! replays commands whose outcome is unknown. Closing this owner releases
//! observations, not the daemon's sessions or process.
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

use octarium_api::{BackendError, BackendHandle, ErrorCode, ServiceId, WorkspaceKey};
use tokio::sync::oneshot;

use crate::{ClientControl, RemoteError, RemoteWorkspace};

static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
const MAX_WORKSPACES: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceAcquireToken {
    owner: u64,
    sequence: u64,
    workspace: WorkspaceKey,
}
impl WorkspaceAcquireToken {
    pub fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OwnerAdmissionToken {
    owner: u64,
    sequence: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceBinding {
    owner: u64,
    revision: u64,
    workspace: WorkspaceKey,
    service: ServiceId,
}
impl WorkspaceBinding {
    pub fn backend(&self) -> &octarium_api::BackendId {
        &self.workspace.backend
    }
    pub fn workspace(&self) -> Option<&WorkspaceKey> {
        Some(&self.workspace)
    }
    pub fn service(&self) -> Option<&ServiceId> {
        Some(&self.service)
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

pub enum WorkspaceAcquirePoll {
    Pending,
    Ready {
        binding: WorkspaceBinding,
        handle: BackendHandle,
    },
    Failed(BackendError),
}

pub enum OwnerShutdownPoll {
    Pending,
    Complete,
    Failed(BackendError),
}

enum SlotState {
    Connecting(oneshot::Receiver<Result<RemoteWorkspace, RemoteError>>),
    Ready(RemoteWorkspace),
    Failed(BackendError),
    Releasing(oneshot::Receiver<Result<(), RemoteError>>),
    Released,
}
struct Slot {
    token: WorkspaceAcquireToken,
    state: SlotState,
    retirement: Option<Instant>,
}

/// One application's retained daemon observations. This has no access to backend
/// storage, launch profiles, agent runtimes or local workspace execution.
pub struct WorkspaceClient {
    owner: u64,
    sequence: u64,
    backend: octarium_api::BackendId,
    control: ClientControl,
    slots: HashMap<WorkspaceKey, Slot>,
    admission: Option<(OwnerAdmissionToken, Instant)>,
    shutdown: Option<Instant>,
}

impl WorkspaceClient {
    pub fn new(control: ClientControl) -> Result<Self, RemoteError> {
        let backend = control.bootstrap().service.backend.to_api()?;
        Ok(Self {
            owner: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
            sequence: 0,
            backend,
            control,
            slots: HashMap::new(),
            admission: None,
            shutdown: None,
        })
    }
    pub fn backend_id(&self) -> &octarium_api::BackendId {
        &self.backend
    }
    pub fn control(&self) -> &ClientControl {
        &self.control
    }
    pub fn workspace_tokens(&self) -> Vec<WorkspaceAcquireToken> {
        self.slots.values().map(|slot| slot.token.clone()).collect()
    }
    pub fn acquire_workspace(
        &mut self,
        workspace: WorkspaceKey,
    ) -> Result<WorkspaceAcquireToken, BackendError> {
        self.admit(&workspace)?;
        let replace = if let Some(slot) = self.slots.get(&workspace) {
            if slot.retirement.is_some() {
                return Err(BackendError::new(
                    ErrorCode::Closed,
                    "workspace observation is retiring",
                ));
            }
            match &slot.state {
                SlotState::Ready(remote) => remote.invalidation().is_some(),
                SlotState::Failed(error) => matches!(
                    error.code,
                    ErrorCode::Closed | ErrorCode::StaleService | ErrorCode::WorkerFailed
                ),
                _ => false,
            }
        } else {
            false
        };
        if let Some(slot) = self.slots.get(&workspace)
            && !replace
        {
            return Ok(slot.token.clone());
        }
        if !replace && self.slots.len() >= MAX_WORKSPACES {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "client workspace observation capacity reached",
            ));
        }
        if replace
            && let Some(Slot {
                state: SlotState::Ready(remote),
                ..
            }) = self.slots.get(&workspace)
        {
            remote.revoke_pty_observation();
        }
        self.sequence += 1;
        let token = WorkspaceAcquireToken {
            owner: self.owner,
            sequence: self.sequence,
            workspace: workspace.clone(),
        };
        let control = self.control.clone();
        let key = workspace.clone();
        let (done, connecting) = oneshot::channel();
        crate::async_runtime::spawn(async move {
            let result = control
                .open_workspace_key_async(key, None, tokio::time::sleep)
                .await;
            if let Err(Ok(remote)) = done.send(result) {
                let _ = remote.shutdown_async().await;
            }
        });
        let previous = self.slots.insert(
            workspace,
            Slot {
                token: token.clone(),
                state: SlotState::Connecting(connecting),
                retirement: None,
            },
        );
        // Reacquisition replaces observation state only. Drop any previous
        // observation asynchronously so foreground callers never block.
        if let Some(previous) = previous {
            crate::async_runtime::spawn(async move {
                if let SlotState::Ready(remote) = previous.state {
                    let _ = remote.shutdown_async().await;
                }
            });
        }
        Ok(token)
    }
    pub fn poll_workspace(
        &mut self,
        token: &WorkspaceAcquireToken,
    ) -> Result<WorkspaceAcquirePoll, BackendError> {
        self.admit(&token.workspace)?;
        let owner = self.owner;
        let slot = self.slot_mut(token)?;
        if slot.retirement.is_some() {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "workspace observation is retiring",
            ));
        }
        settle(slot);
        Ok(match &slot.state {
            SlotState::Connecting(_) => WorkspaceAcquirePoll::Pending,
            SlotState::Ready(remote) => WorkspaceAcquirePoll::Ready {
                binding: WorkspaceBinding {
                    owner,
                    revision: token.sequence,
                    workspace: token.workspace.clone(),
                    service: remote.backend().identity(),
                },
                handle: remote.backend(),
            },
            SlotState::Failed(error) => WorkspaceAcquirePoll::Failed(error.clone()),
            SlotState::Releasing(_) | SlotState::Released => WorkspaceAcquirePoll::Failed(
                BackendError::new(ErrorCode::Closed, "workspace observation released"),
            ),
        })
    }
    pub fn workspace_handle(
        &self,
        workspace: &WorkspaceKey,
    ) -> Result<BackendHandle, BackendError> {
        self.admit(workspace)?;
        match self.slots.get(workspace) {
            Some(Slot {
                state: SlotState::Ready(remote),
                retirement: None,
                ..
            }) => {
                if remote.invalidation().is_some() {
                    Err(BackendError::new(
                        ErrorCode::StaleService,
                        "workspace observation disconnected; reacquire its exact key to reconnect and resnapshot",
                    ))
                } else {
                    Ok(remote.backend())
                }
            }
            Some(Slot {
                state: SlotState::Connecting(_),
                retirement: None,
                ..
            }) => Err(BackendError::new(
                ErrorCode::Busy,
                "workspace connection is pending",
            )),
            Some(Slot {
                state: SlotState::Failed(error),
                ..
            }) => Err(error.clone()),
            _ => Err(BackendError::new(
                ErrorCode::NotOpen,
                "workspace observation is not open",
            )),
        }
    }
    pub fn hold_shutdown_admission(
        &mut self,
        deadline: Instant,
    ) -> Result<OwnerAdmissionToken, BackendError> {
        if self.shutdown.is_some()
            || self
                .admission
                .as_ref()
                .is_some_and(|(_, until)| *until > Instant::now())
        {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "client admission is already fenced",
            ));
        }
        if deadline <= Instant::now() {
            return Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "client admission deadline elapsed",
            ));
        }
        self.sequence += 1;
        let token = OwnerAdmissionToken {
            owner: self.owner,
            sequence: self.sequence,
        };
        self.admission = Some((token.clone(), deadline));
        Ok(token)
    }
    pub fn cancel_shutdown_admission(&mut self, token: &OwnerAdmissionToken) -> bool {
        if self.shutdown.is_some()
            || self
                .admission
                .as_ref()
                .is_none_or(|(held, _)| held != token)
        {
            return false;
        }
        self.admission = None;
        true
    }
    pub fn begin_workspace_retirement(
        &mut self,
        token: &WorkspaceAcquireToken,
        deadline: Instant,
    ) -> Result<(), BackendError> {
        let slot = self.slot_mut(token)?;
        slot.retirement.get_or_insert(deadline);
        settle(slot);
        release(slot);
        Ok(())
    }
    pub fn poll_workspace_retirement(
        &mut self,
        token: &WorkspaceAcquireToken,
    ) -> Result<OwnerShutdownPoll, BackendError> {
        let slot = self.slot_mut(token)?;
        let deadline = slot.retirement.ok_or_else(|| {
            BackendError::new(ErrorCode::NotFound, "observation retirement has not begun")
        })?;
        settle(slot);
        release(slot);
        let poll = shutdown_poll(slot, deadline);
        if matches!(poll, OwnerShutdownPoll::Complete) {
            self.slots.remove(&token.workspace);
        }
        Ok(poll)
    }
    pub fn begin_shutdown_until(&mut self, deadline: Instant) -> Result<(), BackendError> {
        let deadline = *self.shutdown.get_or_insert(deadline);
        for slot in self.slots.values_mut() {
            slot.retirement.get_or_insert(deadline);
            settle(slot);
            release(slot);
        }
        Ok(())
    }
    pub fn poll_shutdown(&mut self) -> Result<OwnerShutdownPoll, BackendError> {
        let deadline = self.shutdown.ok_or_else(|| {
            BackendError::new(ErrorCode::NotFound, "client shutdown has not begun")
        })?;
        let mut pending = false;
        for slot in self.slots.values_mut() {
            settle(slot);
            release(slot);
            match shutdown_poll(slot, deadline) {
                OwnerShutdownPoll::Failed(error) => return Ok(OwnerShutdownPoll::Failed(error)),
                OwnerShutdownPoll::Pending => pending = true,
                OwnerShutdownPoll::Complete => {}
            }
        }
        Ok(if pending {
            OwnerShutdownPoll::Pending
        } else {
            OwnerShutdownPoll::Complete
        })
    }
    pub fn shutdown_workers_pending(&self) -> bool {
        self.slots.values().any(|slot| {
            matches!(
                slot.state,
                SlotState::Connecting(_) | SlotState::Releasing(_) | SlotState::Ready(_)
            )
        })
    }
    fn admit(&self, workspace: &WorkspaceKey) -> Result<(), BackendError> {
        if workspace.backend != self.backend {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "workspace belongs to another daemon",
            ));
        }
        if self.shutdown.is_some()
            || self
                .admission
                .as_ref()
                .is_some_and(|(_, until)| *until > Instant::now())
        {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "client admission is fenced",
            ));
        }
        Ok(())
    }
    fn slot_mut(&mut self, token: &WorkspaceAcquireToken) -> Result<&mut Slot, BackendError> {
        if token.owner != self.owner {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "workspace token belongs to another client owner",
            ));
        }
        self.slots
            .get_mut(&token.workspace)
            .filter(|slot| &slot.token == token)
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::StaleService,
                    "workspace acquisition was replaced",
                )
            })
    }
}

fn worker_panic() -> BackendError {
    BackendError::new(
        ErrorCode::WorkerFailed,
        "workspace connection worker panicked",
    )
}
fn settle(slot: &mut Slot) {
    slot.state = match std::mem::replace(&mut slot.state, SlotState::Released) {
        SlotState::Connecting(mut receiver) => match receiver.try_recv() {
            Ok(Ok(remote)) => SlotState::Ready(remote),
            Ok(Err(error)) => SlotState::Failed(super::backend::remote_failed(error)),
            Err(oneshot::error::TryRecvError::Empty) => SlotState::Connecting(receiver),
            Err(oneshot::error::TryRecvError::Closed) => SlotState::Failed(worker_panic()),
        },
        SlotState::Releasing(mut receiver) => match receiver.try_recv() {
            Ok(Ok(())) => SlotState::Released,
            Ok(Err(error)) => SlotState::Failed(super::backend::remote_failed(error)),
            Err(oneshot::error::TryRecvError::Empty) => SlotState::Releasing(receiver),
            Err(oneshot::error::TryRecvError::Closed) => SlotState::Failed(worker_panic()),
        },
        other => other,
    };
}
fn release(slot: &mut Slot) {
    if slot.retirement.is_none() || !matches!(slot.state, SlotState::Ready(_)) {
        return;
    }
    if let SlotState::Ready(remote) = std::mem::replace(&mut slot.state, SlotState::Released) {
        remote.revoke_pty_observation();
        // The async task owns the original observation until release finishes. No
        // cancel, session release, daemon shutdown or mutation replay occurs.
        let (done, receiver) = oneshot::channel();
        crate::async_runtime::spawn(async move {
            let _ = done.send(remote.shutdown_async().await);
        });
        slot.state = SlotState::Releasing(receiver);
    }
}
fn shutdown_poll(slot: &Slot, deadline: Instant) -> OwnerShutdownPoll {
    match &slot.state {
        SlotState::Released => OwnerShutdownPoll::Complete,
        SlotState::Failed(error) => OwnerShutdownPoll::Failed(error.clone()),
        _ if Instant::now() >= deadline => OwnerShutdownPoll::Failed(BackendError::new(
            ErrorCode::DeadlineExceeded,
            "client observation release deadline elapsed",
        )),
        _ => OwnerShutdownPoll::Pending,
    }
}

impl Drop for WorkspaceClient {
    fn drop(&mut self) {
        // A forgotten owner must not block a foreground destructor on socket
        // IO. The bounded slots are transferred to a cleanup worker, not lost.
        for slot in self.slots.values() {
            if let SlotState::Ready(remote) = &slot.state {
                remote.revoke_pty_observation();
            }
        }
        let slots = std::mem::take(&mut self.slots);
        if !slots.is_empty() {
            crate::async_runtime::spawn(async move {
                for (_, slot) in slots {
                    if let SlotState::Ready(remote) = slot.state {
                        let _ = remote.shutdown_async().await;
                    }
                }
            });
        }
    }
}
