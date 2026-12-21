//! Original queue observers and semantic phases. Transport receipts stay in the host.
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use octarium_agent_protocol::AgentResponse as RpcResponse;
use octarium_api::{
    BackendError, Command, CommandResult, ErrorCode, QueueControlKind, QueueControlReceipt,
    QueuedText,
    commands::{PromptMode, QueueItemAction, QueueItemDisposition, QueueItemReceipt, QueuePayload},
    identity::{QueueItemId, RequestId, RuntimeLease, SessionKey},
    requests::{RequestPhase, RetainedOutcome},
};
use octarium_domain::session::DraftMode;

use crate::backend::LocalBackendWorker;
use crate::backend::queue::completion::CommandCompletion;
use crate::domain::SessionId;
use crate::sessions::runtime::host::AcceptedPrompt;
use crate::sessions::runtime::host::PendingCommand;
use crate::sessions::service::CaptureAttemptError;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_domain::session::presentation::ClosePhase;

pub(in crate::backend) const QUEUE_TIMEOUT: Duration = Duration::from_secs(30);

pub(in crate::backend) struct PendingQueueControl {
    lease: RuntimeLease,
    kind: QueueControlKind,
    pub(in crate::backend) operation: RequestId,
    pub(in crate::backend) deadline: Instant,
    epoch: Option<u64>,
    clear: Option<Result<QueuedText, BackendError>>,
    abort: Option<Result<(), BackendError>>,
    observers: Vec<CommandCompletion>,
    item: Option<ItemMutation>,
    observed: Option<super::reconciliation::RecoveryOwner>,
    abort_started: bool,
}

pub(in crate::backend) struct PendingQueueAdmission {
    command: Command,
    completion: CommandCompletion,
    deadline: Instant,
}

type QueueInventory = Vec<(QueueItemId, AcceptedPrompt)>;

struct ItemMutation {
    item: QueueItemId,
    action: QueueItemAction,
    request: RequestId,
    waiting: VecDeque<AcceptedPrompt>,
    flight: Option<AcceptedPrompt>,
    recovery: Vec<QueuePayload>,
    error: Option<BackendError>,
    stopped_unsent: Vec<(QueueItemId, QueuePayload)>,
    returned_ids: Vec<QueueItemId>,
    originals: QueueInventory,
    replayed_ids: Vec<QueueItemId>,
    resume_flight: bool,
    resume_after: bool,
}

fn payload(p: AcceptedPrompt) -> QueuePayload {
    QueuePayload {
        text: p.text,
        images: p.images,
        mode: if p.slot == DraftMode::Steer {
            PromptMode::Steer
        } else {
            PromptMode::FollowUp
        },
    }
}

fn inventory_matches(
    owned: &[(QueueItemId, AcceptedPrompt)],
    steering: &[String],
    follow: &[String],
) -> bool {
    inventory_matches_payloads(owned.iter().map(|(_, p)| p), steering, follow)
}

fn inventory_matches_payloads<'a>(
    owned: impl Iterator<Item = &'a AcceptedPrompt> + Clone,
    steering: &[String],
    follow: &[String],
) -> bool {
    [(DraftMode::Steer, steering), (DraftMode::FollowUp, follow)]
        .into_iter()
        .all(|(slot, texts)| {
            owned
                .clone()
                .filter(|prompt| prompt.slot == slot)
                .map(|prompt| prompt.text.trim())
                .eq(texts.iter().map(String::as_str))
        })
}

fn queue_error(key: &SessionKey, code: ErrorCode, detail: impl Into<String>) -> BackendError {
    let mut error = BackendError::new(code, detail);
    error.resource = Some(Box::new(octarium_api::identity::ResourceKey::Session(
        key.clone(),
    )));
    error
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    fn begin_reconciliation_stop(
        &mut self,
        lease: RuntimeLease,
        completion: CommandCompletion,
        deadline: Instant,
    ) -> Result<(), BackendError> {
        let observed = self
            .state
            .queue
            .queue_reconciliation
            .physical_owner(&lease)
            .ok_or_else(|| {
                queue_error(
                    &lease.session,
                    ErrorCode::StaleGeneration,
                    "physical owner has a different lease",
                )
            })?;
        let epoch = self
            .state
            .sessions
            .opening
            .open_epochs
            .get(&lease.session.session)
            .copied();
        self.queue_lifecycle(&lease, epoch)?;
        let operation = completion.id().clone();
        let successor = super::reconciliation::RecoveryOwner {
            operation: operation.clone(),
            lease: lease.clone(),
        };
        self.state
            .queue
            .queue_reconciliation
            .reserve_with_preferred(
                successor.clone(),
                Vec::new(),
                deadline,
                completion.recovery_owner().cloned(),
            )?;
        if let Err(error) =
            self.state
                .services
                .runtime
                .protect_queue_successor(operation.clone(), &lease, deadline)
        {
            self.state
                .queue
                .queue_reconciliation
                .release_without_late_effect(&successor);
            return Err(error);
        }
        self.state.queue.queue_controls.insert(
            lease.session.session.clone(),
            PendingQueueControl {
                lease,
                kind: QueueControlKind::StopWork,
                operation,
                deadline,
                epoch,
                clear: None,
                abort: None,
                observers: vec![completion],
                item: None,
                observed: Some(observed),
                abort_started: false,
            },
        );
        Ok(())
    }

    fn advance_reconciliation_stops(&mut self, now: Instant) {
        let ready: Vec<_> = self
            .state
            .queue
            .queue_controls
            .iter()
            .filter(|(_, slot)| {
                !slot.abort_started
                    && slot.observed.as_ref().is_some_and(|owner| {
                        !self
                            .state
                            .queue
                            .queue_reconciliation
                            .physical_pending(owner)
                    })
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in ready {
            let mut slot = self
                .state
                .queue
                .queue_controls
                .remove(&id)
                .expect("retained fresh Stop");
            if now >= slot.deadline
                || slot.observers.iter().all(|observer| {
                    !matches!(
                        observer.phase(),
                        Ok(RequestPhase::Queued
                            | RequestPhase::Executing
                            | RequestPhase::DownstreamAccepted)
                    )
                })
            {
                self.fail_queue_control(
                    slot,
                    ErrorCode::DeadlineExceeded,
                    "fresh Stop expired before old physical proof",
                );
                continue;
            }
            if let Err(error) = self.queue_lifecycle(&slot.lease, slot.epoch) {
                self.fail_queue_with_error(slot, error);
                continue;
            }
            // Protection was acquired while the old owner still held dispatch.
            // Never release/reacquire between its last proof and this abort.
            match self
                .state
                .services
                .runtime
                .send_initial_abort(&slot.lease, slot.deadline)
            {
                Ok(()) => {
                    slot.abort_started = true;
                    for observer in &slot.observers {
                        let _ = observer.downstream_accepted();
                    }
                    self.state.queue.queue_controls.insert(id, slot);
                }
                Err(error) => {
                    self.state
                        .services
                        .runtime
                        .release_queue_owner(&slot.lease, slot.deadline);
                    self.fail_queue_with_error(slot, error);
                }
            }
        }
    }
    pub(in crate::backend) fn finish_queue_response_drains(&mut self) {
        self.state.services.runtime.retry_queue_custody_releases();
        for (operation, lease) in self.state.services.runtime.completed_queue_drains() {
            if self
                .state
                .queue
                .queue_controls
                .get(&lease.session.session)
                .is_some_and(|slot| slot.operation == operation && slot.lease == lease)
            {
                let slot = self
                    .state
                    .queue
                    .queue_controls
                    .remove(&lease.session.session)
                    .expect("original semantic owner");
                let code = if Instant::now() >= slot.deadline {
                    ErrorCode::DeadlineExceeded
                } else {
                    ErrorCode::Stopping
                };
                self.fail_queue_control(
                    slot,
                    code,
                    "original response producers joined and drained",
                );
            }
            let owner = super::reconciliation::RecoveryOwner {
                operation: operation.clone(),
                lease: lease.clone(),
            };
            self.state
                .queue
                .queue_reconciliation
                .resolve_drained(&owner);
            self.state
                .services
                .runtime
                .finish_queue_drain(&operation, &lease);
        }
    }

    pub(in crate::backend) fn publish_queue_recoveries(&mut self) -> Result<(), BackendError> {
        let records = self.state.queue.queue_reconciliation.snapshots();
        let result = self.inner.hub.publish(|state| {
            state.queue_recoveries = records;
            octarium_api::events::BackendEvent::QueueRecoveriesChanged
        });
        self.record_queue_recovery_publication(result)
    }

    fn record_queue_recovery_publication<T>(
        &mut self,
        result: Result<T, BackendError>,
    ) -> Result<(), BackendError> {
        match result {
            Ok(_) => {
                self.state.queue.queue_recovery_publication_error = None;
                Ok(())
            }
            Err(error) => {
                self.state.queue.queue_recovery_publication_error = Some(error.clone());
                Err(error)
            }
        }
    }

    pub(in crate::backend) fn project_detached_queue_response(
        &mut self,
        id: &SessionId,
        generation: u64,
        response: &RpcResponse,
    ) -> bool {
        let Some((operation, lease, receipt)) = self
            .state
            .services
            .runtime
            .take_detached_queue_response(id, generation, response)
        else {
            return false;
        };
        if self
            .state
            .queue
            .queue_controls
            .get(id)
            .is_some_and(|slot| slot.operation == operation && slot.lease == lease)
        {
            let slot = self
                .state
                .queue
                .queue_controls
                .remove(id)
                .expect("original semantic owner");
            let code = if Instant::now() >= slot.deadline {
                ErrorCode::DeadlineExceeded
            } else {
                ErrorCode::Stopping
            };
            self.fail_queue_control(
                slot,
                code,
                "original queue receipts detached for host retirement",
            );
        }
        let owner = super::reconciliation::RecoveryOwner {
            operation: operation.clone(),
            lease: lease.clone(),
        };
        if self
            .state
            .queue
            .queue_reconciliation
            .reconcile(&owner, &receipt.kind, response)
            .is_ok()
        {
            self.state
                .services
                .runtime
                .finish_detached_queue_response(&operation, &lease, response);
            if let Err(error) = self.publish_queue_recoveries() {
                self.state.queue.queue_recovery_publication_error = Some(error);
            }
            let _ = self.publish_session(id);
        }
        true
    }
    pub(in crate::backend) fn projected_queue(
        &self,
        key: &SessionKey,
    ) -> Vec<octarium_api::snapshots::QueueItemSnapshot> {
        let mut cards = self
            .state
            .services
            .runtime
            .queue_projection(key, !self.queue_items_mutable(key));
        if let Some(item) = self
            .state
            .queue
            .queue_controls
            .get(&key.session)
            .and_then(|s| s.item.as_ref())
        {
            for p in item.flight.iter().chain(item.waiting.iter()) {
                if let Some((id, _)) = item
                    .originals
                    .iter()
                    .find(|(_, original)| original.request_id == p.request_id)
                {
                    cards.push(octarium_api::snapshots::QueueItemSnapshot {
                        item: id.clone(),
                        text: p.text.clone(),
                        image_count: p.images.len(),
                        mode: if p.slot == DraftMode::Steer {
                            PromptMode::Steer
                        } else {
                            PromptMode::FollowUp
                        },
                        mutable: false,
                    });
                }
            }
        }
        if let Some(lease) = self.state.services.runtime.lease(&key.session) {
            cards.extend(
                self.state
                    .queue
                    .queue_reconciliation
                    .flight_projection(&lease),
            );
        }
        cards
    }
    pub(in crate::backend) fn queue_items_mutable(&self, key: &SessionKey) -> bool {
        self.mutable_queue_inventory(key)
            .is_ok_and(|inventory| inventory.is_some())
    }

    fn mutable_queue_inventory(
        &self,
        key: &SessionKey,
    ) -> Result<Option<QueueInventory>, BackendError> {
        let Some(lease) = self.state.services.runtime.lease(&key.session) else {
            return Ok(None);
        };
        let Some(resource) = self.state.sessions.get(&key.session) else {
            return Ok(None);
        };
        let c = resource.conversation();
        let available = !self
            .state
            .queue
            .queue_reconciliation
            .owns_session(&key.session)
            && !self.state.queue.queue_controls.contains_key(&key.session)
            && !self.state.sessions.prompts.contains_key(&key.session)
            && resource.settings.operation.is_none()
            && self.state.services.runtime.queue_item_ready(&key.session);
        if !available {
            return Ok(None);
        }
        self.queue_lifecycle(
            &lease,
            self.state
                .sessions
                .opening
                .open_epochs
                .get(&key.session)
                .copied(),
        )?;
        let owned = self.state.services.runtime.queue_inventory(&lease);
        Ok(inventory_matches(&owned, &c.steering_queue, &c.follow_up_queue).then_some(owned))
    }

    pub(in crate::backend) fn pending_queue_outcome(
        &self,
        request: &RequestId,
    ) -> Option<RetainedOutcome> {
        if self
            .state
            .queue
            .queue_admissions
            .iter()
            .any(|pending| pending.completion.id() == request)
        {
            return Some(RetainedOutcome::Pending(RequestPhase::Executing));
        }
        self.state
            .queue
            .queue_controls
            .values()
            .any(|slot| slot.observers.iter().any(|o| o.id() == request))
            .then_some(RetainedOutcome::Pending(RequestPhase::DownstreamAccepted))
    }

    /// Block competing mutations before their existing admission owners act.
    pub(in crate::backend) fn queue_mutation_guard(
        &self,
        command: &Command,
    ) -> Result<(), BackendError> {
        let compact_key = match command {
            Command::Prompt { session, .. }
            | Command::PromptWithImages { session, .. }
            | Command::Settings { session, .. }
            | Command::RenameSession { session, .. } => Some(session),
            Command::CompactSession { lease, .. } => Some(&lease.session),
            _ => None,
        };
        if compact_key.is_some_and(|key| {
            self.state
                .interaction
                .native_commands
                .contains_key(&key.session)
        }) {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "Compaction is running; wait or use /abort",
            ));
        }
        let key = match command {
            Command::ClearQueue { .. }
            | Command::StopWork { .. }
            | Command::ChangeQueueItem { .. } => return Ok(()),
            Command::OpenSession { session }
            | Command::OpenSessionAt { session, .. }
            | Command::OpenSessionInitialized { session, .. }
            | Command::Prompt { session, .. }
            | Command::PromptWithImages { session, .. }
            | Command::RenameSession { session, .. }
            | Command::Settings { session, .. }
            | Command::PrepareSessionClose { session }
            | Command::PrepareSessionCloseAt { session, .. }
            | Command::PrepareSessionCloseAtBy { session, .. }
            | Command::ArchiveSession { session, .. }
            | Command::RestoreSession { session } => Some(session),
            Command::CompactSession { lease, .. }
            | Command::ReleaseSession { lease }
            | Command::RespondToExtension { lease, .. } => Some(&lease.session),
            Command::PrepareWorkspaceRelease { workspace }
            | Command::PrepareWorkspaceReleaseBy { workspace, .. }
            | Command::RenameWorkspace { workspace, .. }
            | Command::RemoveWorkspace { workspace }
            | Command::CreateSession { workspace }
            | Command::CreateSessionInitialized { workspace, .. }
            | Command::CreateSessionWithProjectAgent { workspace, .. } => self
                .state
                .queue
                .queue_controls
                .values()
                .find(|s| s.lease.session.workspace == *workspace)
                .map(|s| &s.lease.session),
            Command::CommitSessionClose { token } | Command::CancelSessionClose { token } => self
                .state
                .lifecycle
                .session_closes
                .get(&token.sequence)
                .map(|p| &p.session),
            Command::CommitWorkspaceRelease { token }
            | Command::ApproveWorkspaceRelease { token, .. }
            | Command::CancelWorkspaceRelease { token } => self
                .state
                .lifecycle
                .workspace_releases
                .get(&token.sequence)
                .and_then(|p| {
                    self.state
                        .queue
                        .queue_controls
                        .values()
                        .find(|s| s.lease.session.workspace == p.workspace)
                        .map(|s| &s.lease.session)
                }),
            Command::UpdateWorkspace { .. }
            | Command::RemoveProject { .. }
            | Command::UpdateProject { .. } => self
                .state
                .queue
                .queue_controls
                .values()
                .next()
                .map(|s| &s.lease.session),
            _ => None,
        };
        if let Some(key) = key
            && (self
                .state
                .queue
                .queue_reconciliation
                .owns_session(&key.session)
                || self
                    .state
                    .queue
                    .queue_controls
                    .get(&key.session)
                    .is_some_and(|s| s.lease.session == *key))
        {
            return Err(queue_error(
                key,
                ErrorCode::Busy,
                "queue control owns this session",
            ));
        }
        Ok(())
    }

    pub(in crate::backend) fn admit_queue_command(
        &mut self,
        command: &Command,
        completion: CommandCompletion,
    ) -> bool {
        if !matches!(
            command,
            Command::ChangeQueueItem { .. } | Command::ClearQueue { .. } | Command::StopWork { .. }
        ) {
            return false;
        }
        if self.state.queue.queue_admissions.len() >= crate::OUTCOME_CAPACITY {
            completion.mark_no_effect();
            self.finish_queue_observer(
                completion,
                Err(BackendError::new(
                    ErrorCode::Busy,
                    "queue admission capacity reached",
                )),
            );
            return true;
        }
        self.attempt_queue_admission(PendingQueueAdmission {
            command: command.clone(),
            completion,
            deadline: Instant::now() + QUEUE_TIMEOUT,
        });
        true
    }

    fn attempt_queue_admission(&mut self, admission: PendingQueueAdmission) {
        let PendingQueueAdmission {
            command,
            completion,
            deadline,
        } = &admission;
        let result: Result<(), CaptureAttemptError> = if Instant::now() >= *deadline {
            Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "queue admission deadline exceeded",
            )
            .into())
        } else {
            let target_lease = match command {
                Command::ChangeQueueItem { lease, .. }
                | Command::ClearQueue { lease }
                | Command::StopWork { lease } => lease,
                _ => unreachable!("queue admission command"),
            };
            if !self
                .state
                .queue
                .queue_controls
                .contains_key(&target_lease.session.session)
                && !self
                    .state
                    .queue
                    .queue_reconciliation
                    .owns_session(&target_lease.session.session)
            {
                let epoch = self
                    .state
                    .sessions
                    .opening
                    .open_epochs
                    .get(&target_lease.session.session)
                    .copied();
                match self.try_queue_lifecycle(target_lease, epoch) {
                    Err(CaptureAttemptError::Draining { .. }) => {
                        let _ = self.state.services.runtime.request_poll();
                        self.state.queue.queue_admissions.push_back(admission);
                        return;
                    }
                    Err(CaptureAttemptError::MutexWouldBlock) => {
                        self.state.queue.queue_admissions.push_back(admission);
                        return;
                    }
                    Err(CaptureAttemptError::Refused(error)) => {
                        self.finish_queue_observer(admission.completion, Err(error));
                        return;
                    }
                    Ok(()) => {}
                }
            }
            match command {
                Command::ChangeQueueItem {
                    lease,
                    item,
                    action,
                } => self.begin_item_mutation(
                    lease.clone(),
                    item.clone(),
                    action.clone(),
                    completion.clone(),
                    *deadline,
                ),
                Command::ClearQueue { lease } => self.begin_queue_control(
                    lease.clone(),
                    QueueControlKind::ClearQueue,
                    completion.clone(),
                    *deadline,
                ),
                Command::StopWork { lease } => self.begin_queue_control(
                    lease.clone(),
                    QueueControlKind::StopWork,
                    completion.clone(),
                    *deadline,
                ),
                _ => unreachable!("queue admission command"),
            }
        };
        match result {
            Ok(()) => {}
            Err(CaptureAttemptError::MutexWouldBlock) => {
                // Contention preceded transport acceptance: keep original
                // deadline and recheck inventory/lifecycle after unlock.
                self.state.queue.queue_admissions.push_back(admission);
            }
            Err(CaptureAttemptError::Draining { .. }) => {
                let _ = self.state.services.runtime.request_poll();
                self.state.queue.queue_admissions.push_back(admission);
            }
            Err(CaptureAttemptError::Refused(error)) => {
                self.finish_queue_observer(admission.completion, Err(error));
            }
        }
    }

    fn begin_item_mutation(
        &mut self,
        lease: RuntimeLease,
        item: QueueItemId,
        action: QueueItemAction,
        completion: CommandCompletion,
        deadline: Instant,
    ) -> Result<(), CaptureAttemptError> {
        self.validate_lease(&lease)?;
        if item.lease() != &lease {
            return Err(queue_error(
                &lease.session,
                ErrorCode::StaleGeneration,
                "queue item belongs to another lease",
            )
            .into());
        }
        if self
            .state
            .queue
            .queue_controls
            .contains_key(&lease.session.session)
        {
            return Err(
                queue_error(&lease.session, ErrorCode::Busy, "queue mutation pending").into(),
            );
        }
        let Some(owned) = self
            .mutable_queue_inventory(&lease.session)?
            .filter(|owned| owned.iter().any(|(id, _)| id == &item))
        else {
            return Err(queue_error(
                &lease.session,
                ErrorCode::StaleRevision,
                "queue inventory or target changed",
            )
            .into());
        };
        if let Some((_, target)) = owned.iter().find(|(id, _)| id == &item) {
            let mut ordered = Vec::new();
            for mode in [DraftMode::Steer, DraftMode::FollowUp] {
                ordered.extend(owned.iter().filter(|(_, p)| p.slot == mode));
            }
            let pos = ordered
                .iter()
                .position(|(id, _)| id == &item)
                .expect("validated queue item");
            match &action {
                QueueItemAction::ReplaceText { text } => {
                    if text.trim().is_empty() && target.images.is_empty() {
                        return Err(queue_error(
                            &lease.session,
                            ErrorCode::InvalidInput,
                            "edited queue item cannot be empty",
                        )
                        .into());
                    }
                }
                QueueItemAction::MoveUp => {
                    if !ordered[..pos].iter().any(|(_, p)| p.slot == target.slot) {
                        return Err(queue_error(
                            &lease.session,
                            ErrorCode::StaleRevision,
                            "queue item is already first in its lane",
                        )
                        .into());
                    }
                }
                QueueItemAction::MoveDown => {
                    if !ordered[pos + 1..]
                        .iter()
                        .any(|(_, p)| p.slot == target.slot)
                    {
                        return Err(queue_error(
                            &lease.session,
                            ErrorCode::StaleRevision,
                            "queue item is already last in its lane",
                        )
                        .into());
                    }
                }
                _ => {}
            }
        }
        let paused = self.state.sessions.sessions[&lease.session.session]
            .queue_state()
            .is_some_and(|state| state.pause.is_some());
        let resume_capable = self
            .state
            .services
            .runtime
            .session_profile(&lease.session.session)
            .is_some_and(|p| {
                p.capabilities()
                    .supports(octarium_agent_protocol::Capability::QueueResume)
            });
        if action == QueueItemAction::Resume {
            let resource = &self.state.sessions.sessions[&lease.session.session];
            if !resume_capable {
                return Err(queue_error(
                    &lease.session,
                    ErrorCode::Unsupported,
                    "Agent does not support explicit queue resume",
                )
                .into());
            }
            if owned.first().is_none_or(|(id, _)| id != &item)
                || !paused
                || !resource.settings.synchronized
                || resource.settings.failure.is_some()
            {
                return Err(queue_error(
                    &lease.session,
                    ErrorCode::StaleRevision,
                    "paused queue head or confirmed settings changed",
                )
                .into());
            }
        }
        if action == QueueItemAction::SendNow && paused {
            let resource = &self.state.sessions.sessions[&lease.session.session];
            if !resume_capable {
                return Err(queue_error(
                    &lease.session,
                    ErrorCode::Unsupported,
                    "Agent cannot explicitly resume a paused queue for send-now",
                )
                .into());
            }
            if !resource.settings.synchronized || resource.settings.failure.is_some() {
                return Err(queue_error(
                    &lease.session,
                    ErrorCode::StaleRevision,
                    "send-now requires current confirmed settings",
                )
                .into());
            }
        }
        let resume_after =
            action == QueueItemAction::Resume || (action == QueueItemAction::SendNow && paused);
        self.begin_queue_control(
            lease.clone(),
            QueueControlKind::ClearQueue,
            completion.clone(),
            deadline,
        )?;
        self.state
            .queue
            .queue_controls
            .get_mut(&lease.session.session)
            .expect("admitted queue owner")
            .item = Some(ItemMutation {
            item,
            action,
            request: completion.id().clone(),
            waiting: VecDeque::new(),
            flight: None,
            recovery: Vec::new(),
            replayed_ids: Vec::new(),
            resume_flight: false,
            resume_after,
            error: None,
            stopped_unsent: Vec::new(),
            returned_ids: Vec::new(),
            originals: owned,
        });
        let _ = self.publish_session(&lease.session.session);
        Ok(())
    }

    fn begin_queue_control(
        &mut self,
        lease: RuntimeLease,
        kind: QueueControlKind,
        completion: CommandCompletion,
        deadline: Instant,
    ) -> Result<(), CaptureAttemptError> {
        self.validate_lease(&lease)?;
        if self
            .state
            .queue
            .queue_reconciliation
            .owns_session(&lease.session.session)
        {
            if kind == QueueControlKind::StopWork
                && !self
                    .state
                    .queue
                    .queue_controls
                    .contains_key(&lease.session.session)
            {
                return self
                    .begin_reconciliation_stop(lease, completion, deadline)
                    .map_err(Into::into);
            }
            return Err(queue_error(
                &lease.session,
                ErrorCode::Busy,
                "original physical queue operation remains unresolved",
            )
            .into());
        }
        let key = &lease.session;
        if self
            .state
            .queue
            .queue_controls
            .values()
            .map(|s| s.observers.len())
            .sum::<usize>()
            >= crate::OUTCOME_CAPACITY
        {
            return Err(
                queue_error(key, ErrorCode::Busy, "queue observer capacity reached").into(),
            );
        }
        if let Some(slot) = self.state.queue.queue_controls.get_mut(&key.session) {
            if slot.lease == lease
                && kind == QueueControlKind::StopWork
                && let Some(item) = slot.item.as_mut()
            {
                slot.kind = QueueControlKind::StopWork;
                for p in item.waiting.drain(..) {
                    let id = item
                        .originals
                        .iter()
                        .find(|(_, original)| original.request_id == p.request_id)
                        .expect("original waiting occurrence")
                        .0
                        .clone();
                    item.stopped_unsent.push((id, payload(p)));
                }
                if item.returned_ids.len() == item.recovery.len() {
                    item.stopped_unsent.extend(
                        item.returned_ids
                            .iter()
                            .cloned()
                            .zip(item.recovery.drain(..)),
                    );
                }
                let _ = completion.downstream_accepted();
                slot.observers.push(completion);
                return Ok(());
            }
            if slot.lease != lease || slot.kind != kind {
                return Err(queue_error(
                    key,
                    ErrorCode::Busy,
                    "a different queue operation is pending",
                )
                .into());
            }
            if slot.item.is_some() {
                return Err(
                    queue_error(key, ErrorCode::Busy, "item mutation owns the queue").into(),
                );
            }
            let _ = completion.downstream_accepted();
            slot.observers.push(completion);
            return Ok(());
        }
        self.try_queue_lifecycle(
            &lease,
            self.state
                .sessions
                .opening
                .open_epochs
                .get(&key.session)
                .copied(),
        )?;
        let resource = self
            .state
            .sessions
            .sessions
            .get(&key.session)
            .expect("validated open");
        if resource.settings.operation.is_some()
            || self.state.sessions.prompts.contains_key(&key.session)
        {
            return Err(queue_error(
                key,
                ErrorCode::Busy,
                "prompt or settings operation is pending",
            )
            .into());
        }
        let abort_only = kind == QueueControlKind::StopWork
            && !self
                .state
                .services
                .runtime
                .stop_requires_queue_clear(&key.session);
        if abort_only
            && !self
                .state
                .services
                .runtime
                .queue_inventory(&lease)
                .is_empty()
        {
            return Err(queue_error(
                key,
                ErrorCode::Unsupported,
                "cannot skip clear while queued prompts remain owned",
            )
            .into());
        }
        let recovery_owner = super::reconciliation::RecoveryOwner {
            operation: completion.id().clone(),
            lease: lease.clone(),
        };
        let sources = self
            .state
            .services
            .runtime
            .queue_inventory(&lease)
            .into_iter()
            .map(|(id, p)| super::reconciliation::SourceOccurrence {
                id,
                payload: payload(p),
            })
            .collect();
        self.state
            .queue
            .queue_reconciliation
            .reserve_with_preferred(
                recovery_owner.clone(),
                sources,
                deadline,
                completion.recovery_owner().cloned(),
            )?;
        self.state.services.runtime.own_queue_control(
            completion.id().clone(),
            lease.clone(),
            deadline,
        );
        let send = if abort_only {
            self.state
                .services
                .runtime
                .try_send_initial_abort(&lease, deadline)
        } else {
            self.state
                .services
                .runtime
                .try_send_queue_phase(&lease, false, deadline)
        }
        .map_err(|mut attempt| {
            if let CaptureAttemptError::Refused(error) = &mut attempt {
                error.resource = Some(Box::new(octarium_api::identity::ResourceKey::Session(
                    key.clone(),
                )));
            }
            attempt
        });
        if let Err(attempt) = send {
            self.state
                .services
                .runtime
                .finish_queue_control(&lease, deadline);
            self.state
                .services
                .runtime
                .release_queue_owner(&lease, deadline);
            self.state
                .queue
                .queue_reconciliation
                .release_without_late_effect(&recovery_owner);
            return Err(attempt);
        }
        let _ = completion.downstream_accepted();
        self.state.queue.queue_controls.insert(
            key.session.clone(),
            PendingQueueControl {
                epoch: self
                    .state
                    .sessions
                    .opening
                    .open_epochs
                    .get(&key.session)
                    .copied(),
                lease,
                kind,
                operation: completion.id().clone(),
                deadline,
                // Non-queuing agents have no queue payload to recover. This is
                // not a native clear acknowledgement; the abort still must settle.
                clear: abort_only.then(|| Ok(QueuedText::default())),
                abort: None,
                observers: vec![completion],
                item: None,
                observed: None,
                abort_started: abort_only,
            },
        );
        Ok(())
    }

    fn queue_lifecycle(
        &self,
        lease: &RuntimeLease,
        epoch: Option<u64>,
    ) -> Result<(), BackendError> {
        self.try_queue_lifecycle(lease, epoch)
            .map_err(|error| match error {
                CaptureAttemptError::MutexWouldBlock => queue_error(
                    &lease.session,
                    ErrorCode::Busy,
                    "runtime ownership is contended",
                ),
                CaptureAttemptError::Draining { .. } => queue_error(
                    &lease.session,
                    ErrorCode::Stopping,
                    "runtime exit is draining terminal events",
                ),
                CaptureAttemptError::Refused(error) => error,
            })
    }

    fn try_queue_lifecycle(
        &self,
        lease: &RuntimeLease,
        epoch: Option<u64>,
    ) -> Result<(), CaptureAttemptError> {
        self.validate_lease(lease)?;
        let key = &lease.session;
        let resource = self
            .state
            .sessions
            .sessions
            .get(&key.session)
            .ok_or_else(|| queue_error(key, ErrorCode::NotOpen, "session ownership ended"))?;
        if self
            .state
            .sessions
            .opening
            .open_epochs
            .get(&key.session)
            .copied()
            != epoch
        {
            return Err(
                queue_error(key, ErrorCode::StaleRevision, "session opening changed").into(),
            );
        }
        if !matches!(resource.close_phase(), ClosePhase::Open)
            || resource.workspace_switch_prepared()
            || self.opening_workspace_prepared(&key.workspace)
            || self
                .state
                .lifecycle
                .session_closes
                .values()
                .any(|p| p.session == *key)
        {
            return Err(
                queue_error(key, ErrorCode::Busy, "session close or release is prepared").into(),
            );
        }
        self.state
            .services
            .runtime
            .try_validate_queue_lifecycle(lease)
            .map_err(|mut attempt| {
                if let CaptureAttemptError::Refused(error) = &mut attempt {
                    error.resource = Some(Box::new(octarium_api::identity::ResourceKey::Session(
                        key.clone(),
                    )));
                }
                attempt
            })?;
        Ok(())
    }

    /// Called with the one consumed host receipt after session/generation routing.
    pub(in crate::backend) fn project_queue_response(
        &mut self,
        id: &SessionId,
        generation: u64,
        receipt: PendingCommand,
        response: RpcResponse,
    ) {
        let Some(mut slot) = self.state.queue.queue_controls.remove(id) else {
            return;
        };
        if slot.lease.generation != generation || slot.deadline != receipt.deadline {
            self.state.queue.queue_controls.insert(id.clone(), slot);
            return;
        }
        let now = Instant::now();
        if now >= slot.deadline {
            self.state
                .services
                .runtime
                .retain_correlated_queue_response(
                    slot.operation.clone(),
                    slot.lease.clone(),
                    receipt,
                    &response,
                );
            self.fail_queue_control(
                slot,
                ErrorCode::DeadlineExceeded,
                "queue operation deadline exceeded",
            );
            self.project_detached_queue_response(id, generation, &response);
            return;
        }
        let rejection = || {
            queue_error(
                &slot.lease.session,
                ErrorCode::Rejected,
                response
                    .error
                    .clone()
                    .unwrap_or_else(|| "Agent rejected queue control".into()),
            )
        };
        match receipt.kind.as_str() {
            "clear_queue" if slot.clear.is_none() => {
                if response.success
                    && slot.item.is_some()
                    && slot.kind != QueueControlKind::StopWork
                {
                    self.item_clear_response(slot, response);
                    return;
                }
                slot.clear = Some(if response.success {
                    let text = response.cleared();
                    Ok(self.state.services.runtime.cleared_prompt_payload(
                        id,
                        text.steering,
                        text.follow_up,
                    ))
                } else {
                    Err(rejection())
                });
                if slot.kind == QueueControlKind::StopWork {
                    if let Err(error) = self.queue_lifecycle(&slot.lease, slot.epoch) {
                        slot.abort = Some(Err(error));
                        self.finish_queue_control(slot);
                        return;
                    }
                    if let Err(mut error) = self.state.services.runtime.send_queue_phase(
                        &slot.lease,
                        true,
                        slot.deadline,
                    ) {
                        error.resource =
                            Some(Box::new(octarium_api::identity::ResourceKey::Session(
                                slot.lease.session.clone(),
                            )));
                        slot.abort = Some(Err(error));
                        self.finish_queue_control(slot);
                    } else {
                        self.state.queue.queue_controls.insert(id.clone(), slot);
                    }
                } else {
                    self.finish_queue_control(slot);
                }
            }
            "prompt" if slot.item.as_ref().is_some_and(|i| i.flight.is_some()) => {
                let flight = slot
                    .item
                    .as_mut()
                    .expect("item")
                    .flight
                    .take()
                    .expect("flight");
                let queued = response.queued();
                self.state
                    .services
                    .runtime
                    .prompt_image_response(id, &response);
                if response.success && queued {
                    let item = slot.item.as_mut().expect("item");
                    item.replayed_ids.push(
                        item.originals
                            .iter()
                            .find(|(_, original)| original.request_id == flight.request_id)
                            .expect("original queued replay occurrence")
                            .0
                            .clone(),
                    );
                }
                if slot.kind == QueueControlKind::StopWork {
                    if !response.success {
                        let item = slot.item.as_mut().expect("item");
                        let id = item
                            .originals
                            .iter()
                            .find(|(_, original)| original.request_id == flight.request_id)
                            .expect("original flight occurrence")
                            .0
                            .clone();
                        item.stopped_unsent.push((id, payload(flight)));
                    }
                    // The first clear is acknowledged and this replay is now
                    // resolved. Clear the newly rebuilt queue, never an unknown
                    // in-flight operation, before aborting.
                    self.state.queue.queue_reconciliation.set_clear_sources(
                        &super::reconciliation::RecoveryOwner {
                            operation: slot.operation.clone(),
                            lease: slot.lease.clone(),
                        },
                        &slot.item.as_ref().expect("item").replayed_ids,
                    );
                    self.state
                        .services
                        .runtime
                        .finish_queue_control(&slot.lease, slot.deadline);
                    slot.clear = None;
                    match self.state.services.runtime.send_queue_phase(
                        &slot.lease,
                        false,
                        slot.deadline,
                    ) {
                        Ok(()) => {
                            self.state.queue.queue_controls.insert(id.clone(), slot);
                        }
                        Err(error) => self.fail_queue_with_error(slot, error),
                    }
                    return;
                }
                if !response.success {
                    let item = slot.item.as_mut().expect("item");
                    item.returned_ids.push(
                        item.originals
                            .iter()
                            .find(|(_, original)| original.request_id == flight.request_id)
                            .expect("original refused flight")
                            .0
                            .clone(),
                    );
                    item.recovery.push(payload(flight));
                    item.error = Some(rejection());
                    self.finish_queue_control(slot);
                } else {
                    self.advance_item_replay(slot);
                }
            }
            "resume_queue" if slot.item.as_ref().is_some_and(|item| item.resume_flight) => {
                slot.item.as_mut().expect("item").resume_flight = false;
                if slot.kind == QueueControlKind::StopWork {
                    // Stop took over while resume acknowledgement was pending.
                    // The hold never left this owner: clear the rebuilt queue
                    // before Abort, regardless of the resume result.
                    self.state.queue.queue_reconciliation.set_clear_sources(
                        &super::reconciliation::RecoveryOwner {
                            operation: slot.operation.clone(),
                            lease: slot.lease.clone(),
                        },
                        &slot.item.as_ref().expect("item").replayed_ids,
                    );
                    self.state
                        .services
                        .runtime
                        .finish_queue_control(&slot.lease, slot.deadline);
                    slot.clear = None;
                    match self.state.services.runtime.send_queue_phase(
                        &slot.lease,
                        false,
                        slot.deadline,
                    ) {
                        Ok(()) => {
                            self.state.queue.queue_controls.insert(id.clone(), slot);
                        }
                        Err(error) => self.fail_queue_with_error(slot, error),
                    }
                } else {
                    if !response.success {
                        slot.item.as_mut().expect("item").error = Some(rejection());
                    }
                    self.finish_queue_control(slot);
                }
            }
            "abort"
                if (slot.clear.is_some() || slot.observed.is_some())
                    && slot.kind == QueueControlKind::StopWork =>
            {
                if let Err(error) = self.queue_lifecycle(&slot.lease, slot.epoch) {
                    self.fail_queue_with_error(slot, error);
                    return;
                }
                slot.abort = Some(if response.success {
                    Ok(())
                } else {
                    Err(rejection())
                });
                self.finish_queue_control(slot);
            }
            _ => {
                self.state.queue.queue_controls.insert(id.clone(), slot);
            }
        }
    }

    fn item_clear_response(&mut self, mut slot: PendingQueueControl, response: RpcResponse) {
        let decoded = response.cleared();
        let owned = self.state.services.runtime.queue_inventory(&slot.lease);
        let proven = inventory_matches(&owned, &decoded.steering, &decoded.follow_up);
        let cleared = self.state.services.runtime.cleared_prompt_payload(
            &slot.lease.session.session,
            decoded.steering,
            decoded.follow_up,
        );
        slot.clear = Some(Ok(cleared.clone()));
        let item = slot.item.as_mut().expect("item");
        if !proven {
            item.error = Some(queue_error(
                &slot.lease.session,
                ErrorCode::StaleRevision,
                "clear inventory is not complete; replay refused",
            ));
            for (mode, texts, images) in [
                (PromptMode::Steer, cleared.steering, cleared.steering_images),
                (
                    PromptMode::FollowUp,
                    cleared.follow_up,
                    cleared.follow_up_images,
                ),
            ] {
                if !texts.is_empty() || !images.is_empty() {
                    item.recovery.push(QueuePayload {
                        text: texts.join("\n\n"),
                        images,
                        mode,
                    });
                }
            }
            self.finish_queue_control(slot);
            return;
        }
        let mut ordered = Vec::new();
        for mode in [DraftMode::Steer, DraftMode::FollowUp] {
            ordered.extend(owned.iter().filter(|(_, p)| p.slot == mode).cloned());
        }
        if let Some(index) = ordered.iter().position(|(id, _)| id == &item.item) {
            let (_, mut target) = ordered.remove(index);
            match &item.action {
                QueueItemAction::Edit => {
                    item.returned_ids.push(item.item.clone());
                    item.recovery.push(payload(target));
                }
                QueueItemAction::ReplaceText { text } => {
                    target.text = text.trim().to_owned();
                    ordered.insert(index, (item.item.clone(), target));
                }
                QueueItemAction::Delete => {}
                QueueItemAction::MoveUp => {
                    let destination = ordered[..index]
                        .iter()
                        .rposition(|(_, p)| p.slot == target.slot)
                        .unwrap_or(index);
                    ordered.insert(destination, (item.item.clone(), target));
                }
                QueueItemAction::MoveDown => {
                    let destination = ordered[index..]
                        .iter()
                        .position(|(_, p)| p.slot == target.slot)
                        .map_or(index, |offset| index + offset + 1);
                    ordered.insert(destination, (item.item.clone(), target));
                }
                QueueItemAction::Priority => {
                    let steering = self
                        .state
                        .services
                        .runtime
                        .session_profile(&slot.lease.session.session)
                        .is_none_or(|profile| {
                            profile
                                .capabilities()
                                .supports(octarium_agent_protocol::Capability::QueueSteering)
                        });
                    if steering {
                        target.slot = DraftMode::Steer;
                        ordered.insert(0, (item.item.clone(), target));
                    } else {
                        // Follow-up-only agents reprioritize within that lane;
                        // never manufacture steering support during a rebuild.
                        target.slot = DraftMode::FollowUp;
                        let index = ordered
                            .iter()
                            .position(|(_, p)| p.slot == DraftMode::FollowUp)
                            .unwrap_or(ordered.len());
                        ordered.insert(index, (item.item.clone(), target));
                    }
                }
                QueueItemAction::SendNow => {
                    let active = self
                        .state
                        .sessions
                        .sessions
                        .get(&slot.lease.session.session)
                        .is_some_and(|resource| {
                            let state = &resource.summary().runtime_state;
                            state.blocks_archive()
                                && !matches!(state, octarium_domain::RuntimeState::Starting)
                        });
                    let steering = self
                        .state
                        .services
                        .runtime
                        .session_profile(&slot.lease.session.session)
                        .is_some_and(|profile| {
                            profile
                                .capabilities()
                                .supports(octarium_agent_protocol::Capability::QueueSteering)
                        });
                    // Active steering-capable turns receive the item at the
                    // next steering boundary; otherwise it becomes the very
                    // next follow-up turn. Never interrupt the active turn.
                    target.slot = if active && steering {
                        DraftMode::Steer
                    } else {
                        DraftMode::FollowUp
                    };
                    ordered.insert(0, (item.item.clone(), target));
                }
                QueueItemAction::Resume => ordered.insert(index, (item.item.clone(), target)),
            }
        } else {
            item.error = Some(queue_error(
                &slot.lease.session,
                ErrorCode::StaleRevision,
                "target was consumed before clear",
            ));
        }
        item.waiting = ordered.into_iter().map(|(_, p)| p).collect();
        self.advance_item_replay(slot);
    }

    fn advance_item_replay(&mut self, mut slot: PendingQueueControl) {
        let item = slot.item.as_mut().expect("item");
        let Some(next) = item.waiting.pop_front() else {
            if item.resume_after && item.error.is_none() {
                let result = self
                    .queue_lifecycle(&slot.lease, slot.epoch)
                    .and_then(|()| {
                        self.state
                            .services
                            .runtime
                            .resume_queue(&slot.lease, slot.deadline)
                    });
                match result {
                    Ok(()) => {
                        slot.item.as_mut().expect("item").resume_flight = true;
                        self.state
                            .queue
                            .queue_controls
                            .insert(slot.lease.session.session.clone(), slot);
                    }
                    Err(error) => self.fail_queue_with_error(slot, error),
                }
            } else {
                self.finish_queue_control(slot);
            }
            return;
        };
        let item_id = &item
            .originals
            .iter()
            .find(|(_, original)| original.request_id == next.request_id)
            .expect("original replay occurrence")
            .0;
        if let Err(error) = self
            .queue_lifecycle(&slot.lease, slot.epoch)
            .and_then(|()| {
                self.state.services.runtime.replay_queue_payload(
                    &slot.lease,
                    &next,
                    item_id,
                    slot.deadline,
                )
            })
        {
            item.returned_ids.push(
                item.originals
                    .iter()
                    .find(|(_, original)| original.request_id == next.request_id)
                    .expect("original never-sent occurrence")
                    .0
                    .clone(),
            );
            item.recovery.push(payload(next));
            item.error = Some(error);
            self.finish_queue_control(slot);
            return;
        }
        item.flight = Some(next);
        self.state
            .queue
            .queue_controls
            .insert(slot.lease.session.session.clone(), slot);
    }

    pub(in crate::backend) fn advance_queue_controls(&mut self, now: Instant) {
        let admissions = std::mem::take(&mut self.state.queue.queue_admissions);
        for admission in admissions {
            if now >= admission.deadline {
                self.finish_queue_observer(
                    admission.completion,
                    Err(BackendError::new(
                        ErrorCode::DeadlineExceeded,
                        "queue admission deadline exceeded",
                    )),
                );
            } else {
                self.attempt_queue_admission(admission);
            }
        }
        self.advance_reconciliation_stops(now);
        let ids: Vec<_> = self.state.queue.queue_controls.keys().cloned().collect();
        for id in ids {
            let slot = &self.state.queue.queue_controls[&id];
            let error = if now >= slot.deadline {
                Some(queue_error(
                    &slot.lease.session,
                    ErrorCode::DeadlineExceeded,
                    "queue operation deadline exceeded",
                ))
            } else {
                match self.try_queue_lifecycle(&slot.lease, slot.epoch) {
                    // A poll may hold the supervisor while the accepted clear
                    // or replay is still unknown. Preserve its exact owner and
                    // deadline; only actual refusal or expiry may settle it.
                    Ok(()) | Err(CaptureAttemptError::MutexWouldBlock) => None,
                    Err(CaptureAttemptError::Draining { .. }) => {
                        let _ = self.state.services.runtime.request_poll();
                        None
                    }
                    Err(CaptureAttemptError::Refused(error)) => Some(error),
                }
            };
            if let Some(error) = error {
                let slot = self
                    .state
                    .queue
                    .queue_controls
                    .remove(&id)
                    .expect("pending queue ownership");
                self.fail_queue_with_error(slot, error);
            }
        }
    }

    fn fail_queue_control(&mut self, slot: PendingQueueControl, code: ErrorCode, detail: &str) {
        let error = queue_error(&slot.lease.session, code, detail);
        self.fail_queue_with_error(slot, error);
    }

    fn fail_queue_with_error(&mut self, mut slot: PendingQueueControl, error: BackendError) {
        if slot.observed.is_some() && slot.abort_started && slot.abort.is_none() {
            slot.abort = Some(Err(error.clone()));
        }
        if slot.kind == QueueControlKind::StopWork
            && slot
                .item
                .as_ref()
                .is_some_and(|i| i.flight.is_some() || i.resume_flight)
        {
            // Initial clear cannot prove removal of the rebuilt queue.
            slot.clear = Some(Err(error.clone()));
        }
        if let Some(item) = slot.item.as_mut() {
            item.error = Some(error.clone());
        }
        if slot.clear.is_none() {
            slot.clear = Some(Err(error));
        } else if slot.kind == QueueControlKind::StopWork {
            slot.abort = Some(Err(error));
        }
        self.finish_queue_control(slot);
    }

    fn finish_queue_control(&mut self, mut slot: PendingQueueControl) {
        let owner = super::reconciliation::RecoveryOwner {
            operation: slot.operation.clone(),
            lease: slot.lease.clone(),
        };
        debug_assert_eq!(
            self.state
                .queue
                .queue_reconciliation
                .original_deadline(&owner),
            Some(slot.deadline),
            "terminal custody retains the original reservation deadline"
        );
        let detached = self.state.services.runtime.detach_queue_receipts(
            &slot.lease,
            slot.operation.clone(),
            slot.deadline,
        );
        if detached {
            use super::reconciliation::PhysicalPhase;
            let phase = if let Some(item) = slot.item.as_ref() {
                if let Some(flight) = item.flight.as_ref() {
                    let id = item
                        .originals
                        .iter()
                        .find(|(_, p)| p.request_id == flight.request_id)
                        .expect("original flight identity")
                        .0
                        .clone();
                    PhysicalPhase::Flight(id)
                } else if item.resume_flight {
                    PhysicalPhase::Resume
                } else if slot.abort.is_some() {
                    PhysicalPhase::Abort
                } else {
                    PhysicalPhase::Clear
                }
            } else if slot.abort_started || slot.clear.as_ref().is_some_and(Result::is_ok) {
                PhysicalPhase::Abort
            } else {
                PhysicalPhase::Clear
            };
            if let Some(item) = slot.item.as_ref() {
                let mut ids: Vec<_> = item
                    .waiting
                    .iter()
                    .filter_map(|p| {
                        item.originals
                            .iter()
                            .find(|(_, original)| original.request_id == p.request_id)
                            .map(|(id, _)| id.clone())
                    })
                    .collect();
                ids.extend(item.stopped_unsent.iter().map(|(id, _)| id.clone()));
                ids.extend(item.returned_ids.iter().cloned());
                if item.action == QueueItemAction::Edit
                    && slot.clear.as_ref().is_some_and(Result::is_ok)
                {
                    ids.push(item.item.clone());
                }
                self.state
                    .queue
                    .queue_reconciliation
                    .mark_returned(&owner, &ids)
                    .expect("reserved original tail");
            }
            self.state
                .queue
                .queue_reconciliation
                .retain_physical(&owner, phase);
        }
        // A failed clear must not hide a separate failed abort. Publish each
        // phase once, when the original operation becomes terminal.
        if let Some(resource) = self.state.sessions.get_mut(&slot.lease.session.session) {
            for (phase, error) in [
                (
                    "clear Pi queue",
                    slot.clear.as_ref().and_then(|r| r.as_ref().err()),
                ),
                (
                    "abort Pi",
                    slot.abort.as_ref().and_then(|r| r.as_ref().err()),
                ),
            ] {
                if let Some(error) = error {
                    resource.apply_session_event(
                        octarium_domain::session::event::SessionEvent::Diagnostic {
                            message: format!("Could not {phase}: {}", error.detail),
                            origin: crate::domain::DiagnosticOrigin::Unspecified,
                        },
                    );
                }
            }
        }
        if slot.kind == QueueControlKind::StopWork
            && let Some(item) = slot.item.as_mut()
        {
            if let Some(Ok(clear)) = slot.clear.as_mut() {
                for (_, p) in item.stopped_unsent.drain(..) {
                    let (texts, images) = if p.mode == PromptMode::Steer {
                        (&mut clear.steering, &mut clear.steering_images)
                    } else {
                        (&mut clear.follow_up, &mut clear.follow_up_images)
                    };
                    texts.push(p.text);
                    images.extend(p.images);
                }
                for (mode, texts, images) in [
                    (PromptMode::Steer, &clear.steering, &clear.steering_images),
                    (
                        PromptMode::FollowUp,
                        &clear.follow_up,
                        &clear.follow_up_images,
                    ),
                ] {
                    if !texts.is_empty() || !images.is_empty() {
                        item.recovery.push(QueuePayload {
                            mode,
                            text: texts.join("\n\n"),
                            images: images.clone(),
                        });
                    }
                }
            } else {
                item.recovery
                    .extend(item.stopped_unsent.drain(..).map(|(_, p)| p));
            }
        }
        self.state
            .services
            .runtime
            .finish_queue_control(&slot.lease, slot.deadline);
        if !detached {
            self.state
                .services
                .runtime
                .release_queue_owner(&slot.lease, slot.deadline);
            self.state
                .queue
                .queue_reconciliation
                .release_without_late_effect(&owner);
        }
        for observer in slot.observers {
            if let Some(observed) = slot.observed.as_ref() {
                self.finish_queue_observer(
                    observer.clone(),
                    Ok(CommandResult::StopAfterQueueReconciliation {
                        request: observer.id().clone(),
                        operation: slot.operation.clone(),
                        lease: slot.lease.clone(),
                        observed: octarium_api::QueueRecoveryKey {
                            operation: observed.operation.clone(),
                            lease: observed.lease.clone(),
                        },
                        abort: if slot.abort_started {
                            slot.abort.clone()
                        } else {
                            None
                        },
                        error: slot
                            .clear
                            .as_ref()
                            .and_then(|clear| clear.as_ref().err())
                            .cloned(),
                    }),
                );
                continue;
            }
            if let Some(item) = slot.item.as_mut()
                && observer.id() == &item.request
            {
                item.recovery.extend(item.waiting.drain(..).map(payload));
                let stopped = slot.kind == QueueControlKind::StopWork;
                self.finish_queue_observer(
                    observer.clone(),
                    Ok(CommandResult::QueueItemChanged(QueueItemReceipt {
                        request: observer.id().clone(),
                        operation: slot.operation.clone(),
                        lease: slot.lease.clone(),
                        item: item.item.clone(),
                        action: item.action.clone(),
                        disposition: if stopped {
                            QueueItemDisposition::Stopped
                        } else if item.error.is_some()
                            || slot.clear.as_ref().is_some_and(Result::is_err)
                        {
                            QueueItemDisposition::Recovered
                        } else {
                            QueueItemDisposition::Applied
                        },
                        recovery: item.recovery.clone(),
                        error: item
                            .error
                            .clone()
                            .or_else(|| slot.clear.as_ref().and_then(|c| c.as_ref().err().cloned()))
                            .or_else(|| {
                                slot.abort.as_ref().and_then(|a| a.as_ref().err().cloned())
                            }),
                    })),
                );
                continue;
            }
            let receipt = QueueControlReceipt {
                kind: slot.kind,
                recovery: if slot.item.is_some() {
                    octarium_api::QueueControlRecovery::QueueItem
                } else {
                    octarium_api::QueueControlRecovery::ControlClear
                },
                lease: slot.lease.clone(),
                request: observer.id().clone(),
                operation: slot.operation.clone(),
                clear: slot.clear.clone().expect("terminal clear phase"),
                abort: slot.abort.clone(),
            };
            self.finish_queue_observer(observer, Ok(CommandResult::QueueControlled(receipt)));
        }
        let _ = self.publish_session(&slot.lease.session.session);
    }

    fn finish_queue_observer(
        &mut self,
        observer: CommandCompletion,
        result: Result<CommandResult, BackendError>,
    ) {
        let won = matches!(observer.complete(result.clone()), Ok(true));
        self.log_command_result(observer.id(), &result, "queue", false, won);
        self.state.retain(
            observer.id().clone(),
            RetainedOutcome::Command(result.map(Box::new)),
        );
        self.state
            .queue
            .queue_terminal_order
            .push_back(observer.id().clone());
        while self.state.queue.queue_terminal_order.len() > crate::OUTCOME_CAPACITY {
            let expired = self
                .state
                .queue
                .queue_terminal_order
                .pop_front()
                .expect("terminal queue ID");
            self.inner
                .command_completions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&expired);
            self.state.retain(expired, RetainedOutcome::Expired);
        }
    }
}

#[cfg(test)]
mod tests {
    //! Original UI inventory assertions now exercise the canonical matcher.
    use octarium_domain::session::{DraftMode, PromptImage};

    use crate::sessions::AcceptedPrompt;

    // Adapt the original payload-return fixture to the production predicate. No
    // second inventory validation algorithm lives in the test adapter.
    fn returned_payloads(
        ledger: &[AcceptedPrompt],
        steering: &[String],
        follow: &[String],
    ) -> Option<Vec<AcceptedPrompt>> {
        let queued = ledger.iter().filter(|p| p.queued);
        super::inventory_matches_payloads(queued, steering, follow).then(|| {
            [DraftMode::Steer, DraftMode::FollowUp]
                .into_iter()
                .flat_map(|slot| ledger.iter().filter(move |p| p.queued && p.slot == slot))
                .cloned()
                .collect()
        })
    }

    #[test]
    fn duplicate_captions_keep_request_and_image_identity() {
        let a = AcceptedPrompt {
            request_id: "a".into(),
            text: " same \n".into(),
            images: vec![PromptImage {
                mime_type: "image/png".into(),
                data: "YWJj".into(),
                display_name: None,
            }],
            slot: DraftMode::FollowUp,
            queued: true,
        };
        let b = AcceptedPrompt {
            request_id: "b".into(),
            images: vec![],
            ..a.clone()
        };
        let ps = returned_payloads(
            &[a.clone(), b.clone()],
            &[],
            &["same".into(), "same".into()],
        )
        .unwrap();
        assert_eq!(ps, vec![a, b.clone()]);
        let ps = returned_payloads(std::slice::from_ref(&b), &[], &["same".into()]).unwrap();
        assert_eq!(ps, vec![b]);
        assert!(!ps.iter().any(|p| p.request_id == "a"));
    }

    #[test]
    fn foreign_or_incomplete_return_cannot_authorize_item_mutation() {
        assert!(returned_payloads(&[], &["foreign".into()], &[]).is_none());
        let p = AcceptedPrompt {
            request_id: "a".into(),
            text: "exact".into(),
            images: vec![],
            slot: DraftMode::Steer,
            queued: true,
        };
        assert!(returned_payloads(std::slice::from_ref(&p), &[], &[]).is_none());
        assert!(returned_payloads(&[p], &["different".into()], &[]).is_none());
    }
}
