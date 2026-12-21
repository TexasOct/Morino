//! Authoritative queue cards and original ChangeQueueItem observers. No local queue.
use std::{collections::HashMap, sync::Arc};

use octarium_api::{
    BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll, ServiceId,
    SessionKey,
    commands::{QueueItemAction, QueueItemReceipt, QueueRecoveryKey},
    identity::QueueItemId,
    snapshots::SessionSnapshot,
};
use octarium_domain::RuntimeState;
use octarium_i18n::message::{MessageId, UiText, UiValue};

use super::control::{StopTarget, valid_request};
use crate::controller::drafts::composer::Composers;

#[derive(Clone, PartialEq, Eq)]
pub struct QueueCard {
    pub item: QueueItemId,
    pub mode: octarium_api::commands::PromptMode,
    pub text: String,
    pub image_count: usize,
    pub mutable: bool,
    pub resume: bool,
    pub priority: bool,
    pub send_now: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
}
#[derive(Clone, PartialEq)]
pub struct QueueView {
    pub target: Option<StopTarget>,
    pub cards: Vec<QueueCard>,
    pub paused: bool,
    pub pause_reason: Option<octarium_domain::session::queue::QueuePauseReason>,
    pub resumable: bool,
    pub clearable: bool,
    pub busy: bool,
    pub mutating_item: Option<QueueItemId>,
    pub steering: bool,
    pub status: UiText,
}
pub struct QueueIntent {
    pub submission: u64,
    pub target: StopTarget,
    pub item: QueueItemId,
    pub action: QueueItemAction,
}
impl Default for QueueView {
    fn default() -> Self {
        Self {
            target: None,
            cards: Vec::new(),
            paused: false,
            pause_reason: None,
            resumable: false,
            clearable: false,
            busy: false,
            mutating_item: None,
            steering: false,
            status: UiText::verbatim(""),
        }
    }
}
impl QueueView {
    pub fn permits(&self, intent: &QueueIntent) -> bool {
        self.target.as_ref() == Some(&intent.target)
            && self.cards.iter().any(|card| {
                card.item == intent.item
                    && card.mutable
                    && match &intent.action {
                        QueueItemAction::Resume => card.resume,
                        QueueItemAction::Priority => card.priority,
                        QueueItemAction::SendNow => card.send_now,
                        QueueItemAction::MoveUp => card.can_move_up,
                        QueueItemAction::MoveDown => card.can_move_down,
                        QueueItemAction::ReplaceText { text } => {
                            !text.trim().is_empty() || card.image_count > 0
                        }
                        QueueItemAction::Edit | QueueItemAction::Delete => true,
                    }
            })
    }
}
struct Original {
    target: StopTarget,
    item: QueueItemId,
    action: QueueItemAction,
    handle: RequestHandle<CommandResult>,
    terminal: bool,
    blocked: bool,
    receipt: Option<QueueItemReceipt>,
    restored: bool,
    revision: u64,
    submitted_cursor: Option<u64>,
    submitted_queue: Vec<octarium_api::snapshots::QueueItemSnapshot>,
    submitted_queue_state: Option<octarium_domain::session::queue::QueueState>,
    status: UiText,
}
#[derive(Default)]
pub(crate) struct Items {
    originals: Vec<Original>,
    refresh: bool,
}
impl Items {
    pub(crate) fn take_refresh(&mut self) -> bool {
        std::mem::take(&mut self.refresh)
    }
    pub(crate) fn view(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
    ) -> QueueView {
        self.view_at(snapshot, service, None)
    }
    pub(crate) fn view_at(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        cursor_revision: Option<u64>,
    ) -> QueueView {
        let target = service.and_then(|s| StopTarget::from_snapshot(s, snapshot));
        let original = self
            .originals
            .iter()
            .rev()
            .find(|o| target.as_ref().is_some_and(|t| o.target.lease == t.lease));
        // Await a newer authoritative snapshot as well as terminal receipt; never
        // synthesize survivors or optimistically remove a caption.
        let awaiting_snapshot = original.is_some_and(|o| {
            o.revision != 0
                && snapshot.revision <= o.revision
                && !cursor_revision
                    .zip(o.submitted_cursor)
                    .is_some_and(|(now, before)| now > before)
                && snapshot.queue == o.submitted_queue
                && snapshot.queue_state == o.submitted_queue_state
        });
        let blocked = self
            .originals
            .iter()
            .filter(|o| target.as_ref().is_some_and(|t| o.target.lease == t.lease))
            .any(|o| o.blocked || !o.restored)
            || awaiting_snapshot;
        let capabilities = snapshot.input_capabilities.unwrap_or_default();
        let pause_reason = snapshot.queue_state.and_then(|s| s.pause);
        let paused = pause_reason.is_some();
        let can_resume_cap = capabilities.queue_resume
            && !snapshot.settings.pending
            && snapshot.settings.operation.is_none()
            && snapshot.settings.failure.is_none()
            && snapshot.settings.confirmed_lease.as_ref() == target.as_ref().map(|t| &t.lease);
        let cards: Vec<QueueCard> = snapshot
            .queue
            .iter()
            .enumerate()
            .map(|(index, card)| {
                let mutable = target
                    .as_ref()
                    .is_some_and(|t| card.item.lease() == &t.lease)
                    && card.mutable
                    && (capabilities.queue_steering || capabilities.queue_follow_up)
                    && !blocked
                    && !snapshot.transition_prepared
                    && !matches!(
                        snapshot.runtime,
                        RuntimeState::Starting | RuntimeState::Stopping
                    );
                let has_prev = snapshot.queue[..index]
                    .iter()
                    .any(|other| other.mode == card.mode);
                let has_next = snapshot.queue[index + 1..]
                    .iter()
                    .any(|other| other.mode == card.mode);
                QueueCard {
                    item: card.item.clone(),
                    mode: card.mode,
                    text: card.text.clone(),
                    image_count: card.image_count,
                    mutable,
                    priority: mutable
                        && (capabilities.queue_steering || capabilities.queue_follow_up),
                    send_now: mutable && (!paused || can_resume_cap),
                    resume: mutable && index == 0 && paused && can_resume_cap,
                    can_move_up: mutable && has_prev,
                    can_move_down: mutable && has_next,
                }
            })
            .collect();
        let resumable = paused && can_resume_cap && cards.first().is_some_and(|c| c.mutable);
        let clearable = !cards.is_empty()
            && !blocked
            && target.is_some()
            && !snapshot.transition_prepared
            && !matches!(
                snapshot.runtime,
                RuntimeState::Starting | RuntimeState::Stopping
            );
        QueueView {
            target,
            cards,
            paused,
            pause_reason,
            resumable,
            clearable,
            busy: blocked,
            mutating_item: original.filter(|_| blocked).map(|o| o.item.clone()),
            steering: capabilities.queue_steering,
            status: original
                .map(|o| o.status.clone())
                .unwrap_or_else(|| UiText::verbatim("")),
        }
    }
    #[cfg(test)]
    pub(crate) fn submit(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        intent: QueueIntent,
    ) -> Result<(), String> {
        self.submit_at(backend, snapshot, intent, None)
    }
    fn prune(&mut self, evict_other_settled_for: Option<&octarium_api::identity::RuntimeLease>) {
        let lease_key = |lease: &octarium_api::identity::RuntimeLease| {
            (
                lease.service.clone(),
                lease.session.clone(),
                lease.generation,
            )
        };
        let mut latest = HashMap::new();
        for (idx, o) in self.originals.iter().enumerate() {
            latest.insert(lease_key(&o.target.lease), idx);
        }
        let mut idx = 0;
        self.originals.retain(|o| {
            let current_idx = idx;
            idx += 1;
            let unresolved = !o.terminal || !o.restored || o.blocked;
            let is_latest = latest.get(&lease_key(&o.target.lease)) == Some(&current_idx);
            let evict_other_settled =
                evict_other_settled_for.is_some_and(|active| &o.target.lease != active);
            unresolved || (is_latest && !evict_other_settled)
        });
    }
    pub(crate) fn submit_at(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        intent: QueueIntent,
        cursor_revision: Option<u64>,
    ) -> Result<(), String> {
        if intent.item.lease().session != snapshot.key
            || !self
                .view_at(snapshot, Some(&backend.identity()), cursor_revision)
                .permits(&intent)
        {
            return Err(
                "Queue action refused: exact target, capability or inventory changed.".into(),
            );
        }
        self.prune(None);
        if self.originals.len() >= 1024 {
            self.prune(Some(&intent.target.lease));
        }
        if self.originals.len() >= 1024 {
            return Err("Queue action custody is full; original receipts are retained.".into());
        }
        let handle = backend
            .command(Command::ChangeQueueItem {
                lease: intent.target.lease.clone(),
                item: intent.item.clone(),
                action: intent.action.clone(),
            })
            .map_err(|e| e.to_string())?;
        self.originals.push(Original {
            target: intent.target,
            item: intent.item,
            action: intent.action,
            handle,
            terminal: false,
            blocked: true,
            receipt: None,
            restored: false,
            revision: snapshot.revision,
            submitted_cursor: cursor_revision,
            submitted_queue: snapshot.queue.clone(),
            submitted_queue_state: snapshot.queue_state,
            status: UiText::message(MessageId::SessionQueuePending),
        });
        Ok(())
    }
    pub(crate) fn tick(&mut self) -> bool {
        let mut changed = false;
        for o in &mut self.originals {
            if o.terminal {
                continue;
            }
            let result = match o.handle.try_poll() {
                Ok(RequestPoll::Pending) => continue,
                Err(e) if e.code == ErrorCode::Busy => continue,
                Err(e) => {
                    let status = UiText::message(MessageId::SessionQueueUnknown)
                        .with_arg("reason", UiValue::Text(e.to_string()));
                    changed |= status != o.status;
                    o.status = status;
                    continue;
                }
                Ok(RequestPoll::Ready(r)) => r,
            };
            changed = true;
            o.terminal = true;
            self.refresh = true;
            match result {
                Ok(CommandResult::QueueItemChanged(r))
                    if valid_request(o.handle.id(), &o.target.lease.service)
                        && r.request == *o.handle.id()
                        && valid_request(&r.operation, &o.target.lease.service)
                        && r.lease == o.target.lease
                        && r.item == o.item
                        && r.action == o.action =>
                {
                    o.blocked = r.error.as_ref().is_some_and(|e| {
                        super::control::uncertain(e.code) || e.code == ErrorCode::InvalidInput
                    });
                    o.status = match &r.error {
                        Some(e) => UiText::message(if o.blocked {
                            MessageId::SessionQueueUnknown
                        } else {
                            MessageId::SessionQueueRefused
                        })
                        .with_arg("reason", UiValue::Text(e.to_string())),
                        None => UiText::message(MessageId::SessionQueueApplied),
                    };
                    o.restored = r.recovery.is_empty();
                    o.receipt = Some(r);
                }
                Err(e) => {
                    o.blocked = !valid_request(o.handle.id(), &o.target.lease.service)
                        || (super::control::uncertain(e.code) || e.code == ErrorCode::InvalidInput);
                    o.restored = true;
                    o.revision = 0; // Pre-admission refusal changed no queue inventory.
                    o.status = UiText::message(if o.blocked {
                        MessageId::SessionQueueUnknown
                    } else {
                        MessageId::SessionQueueRefused
                    })
                    .with_arg("reason", UiValue::Text(e.to_string()));
                }
                _ => {
                    o.status = UiText::message(MessageId::SessionQueueMalformed);
                }
            }
        }
        self.prune(None);
        changed
    }
    pub(crate) fn restore(
        &mut self,
        composers: &mut Composers,
        snapshots: &HashMap<octarium_api::SessionKey, Arc<SessionSnapshot>>,
        pinned: &dyn Fn(&SessionKey) -> bool,
    ) -> bool {
        let mut changed = false;
        for o in &mut self.originals {
            if o.restored {
                continue;
            }
            let Some(r) = &o.receipt else {
                continue;
            };
            let key = QueueRecoveryKey {
                operation: r.operation.clone(),
                lease: r.lease.clone(),
            };
            if pinned(&key.lease.session) {
                continue;
            }
            let Some(snapshot) = snapshots.get(&key.lease.session) else {
                continue;
            };
            if composers.observe(&key.lease.session).is_err() {
                continue;
            }
            if composers.recovery_ambiguous(&key) {
                o.status = UiText::message(MessageId::SessionQueueLegacyProof);
                continue;
            }
            changed |= if r.action == QueueItemAction::Edit
                && r.error.is_none()
                && r.disposition == octarium_api::commands::QueueItemDisposition::Applied
            {
                composers.import_edited_item(&key, &r.recovery, snapshot)
            } else {
                composers.import_item_receipt(&key, &r.recovery, snapshot)
            };
            if composers.item_receipt_durable(&key) {
                o.restored = true;
                changed = true;
            }
        }
        self.prune(None);
        changed
    }
    pub(crate) fn is_settled(&self) -> bool {
        self.originals.iter().all(|o| o.terminal && o.restored)
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use octarium_api::{
        BackendError,
        commands::{PromptMode, QueueItemDisposition},
        snapshots::{InputCapabilities, QueueItemSnapshot},
    };

    use super::*;
    use crate::controller::{
        drafts::composer::test_snapshot, workspace::client::tests::CommandBackend,
    };

    fn fixture() -> (Arc<CommandBackend>, SessionSnapshot, QueueItemId) {
        let backend = CommandBackend::new(16);
        let mut snapshot = test_snapshot(&backend.session("queue"));
        let lease = StopTarget::from_snapshot(&backend.service, &snapshot)
            .unwrap()
            .lease;
        let item = QueueItemId::new(lease, NonZeroU64::new(1).unwrap());
        snapshot.input_capabilities =
            Some(InputCapabilities::new(true, true, false).with_queue_resume(true));
        snapshot.queue = vec![QueueItemSnapshot {
            item: item.clone(),
            mode: PromptMode::FollowUp,
            text: "  exact 中文\n".into(),
            image_count: 2,
            mutable: true,
        }];
        (backend, snapshot, item)
    }
    fn intent(
        snapshot: &SessionSnapshot,
        service: &ServiceId,
        item: &QueueItemId,
        action: QueueItemAction,
    ) -> QueueIntent {
        QueueIntent {
            submission: 1,
            target: StopTarget::from_snapshot(service, snapshot).unwrap(),
            item: item.clone(),
            action,
        }
    }
    #[test]
    fn authoritative_cards_preserve_equal_occurrences_and_withdraw_all_authority() {
        let (backend, mut snapshot, item) = fixture();
        let mut duplicate = snapshot.queue[0].clone();
        duplicate.item = QueueItemId::new(item.lease().clone(), NonZeroU64::new(2).unwrap());
        snapshot.queue.push(duplicate);
        let mut row =
            crate::reading::row::SessionRow::from_snapshot(&snapshot, Arc::new(vec![]), 0);
        assert_eq!(row.queue.cards.len(), 2);
        assert_ne!(row.queue.cards[0].item, row.queue.cards[1].item);
        assert_eq!(row.queue.cards[1].text, "  exact 中文\n");
        assert_eq!(row.queue.cards[1].image_count, 2);
        assert!(!row.queue.cards[0].mutable);
        row.queue = Items::default().view(&snapshot, Some(&backend.service));
        assert!(row.queue.cards[0].mutable);
        row.withdraw();
        assert!(row.queue.target.is_none());
        assert!(
            row.queue
                .cards
                .iter()
                .all(|c| !c.mutable && !c.resume && !c.priority && !c.send_now)
        );
    }
    #[test]
    fn all_actions_submit_exact_commands_and_wait_for_original_receipt_and_snapshot() {
        for action in [
            QueueItemAction::Edit,
            QueueItemAction::Delete,
            QueueItemAction::Priority,
            QueueItemAction::SendNow,
            QueueItemAction::Resume,
        ] {
            let (backend, mut snapshot, item) = fixture();
            snapshot.queue_state = Some(octarium_domain::session::queue::QueueState::new(Some(
                octarium_domain::session::queue::QueuePauseReason::Stopped,
            )));
            snapshot.settings.confirmed_lease = Some(item.lease().clone());
            let mut items = Items::default();
            items
                .submit(
                    &(backend.clone() as BackendHandle),
                    &snapshot,
                    intent(&snapshot, &backend.service, &item, action.clone()),
                )
                .unwrap();
            let request = backend.try_next().unwrap();
            assert!(
                matches!(&request.payload, Command::ChangeQueueItem { lease, item: actual, action: actual_action } if lease == item.lease() && actual == &item && *actual_action == action)
            );
            assert!(!items.view(&snapshot, Some(&backend.service)).cards[0].mutable);
            items.tick();
            assert!(!items.is_settled());
            request
                .completion
                .complete(Ok(CommandResult::QueueItemChanged(QueueItemReceipt {
                    request: request.completion.id().clone(),
                    operation: request.completion.id().clone(),
                    lease: item.lease().clone(),
                    item: item.clone(),
                    action,
                    disposition: QueueItemDisposition::Applied,
                    recovery: vec![],
                    error: None,
                })))
                .unwrap();
            items.tick();
            assert!(items.is_settled());
            assert!(
                !items.view(&snapshot, Some(&backend.service)).cards[0].mutable,
                "receipt isn't a fresh queue snapshot"
            );
            snapshot.revision += 1;
            assert!(items.view(&snapshot, Some(&backend.service)).cards[0].mutable);
            assert!(
                backend.try_next().is_none(),
                "no local replay or synthetic prompt"
            );
        }
    }
    #[test]
    fn stale_foreign_immutable_capabilities_and_resume_nonhead_refuse_before_admission() {
        let (backend, mut snapshot, item) = fixture();
        let handle = backend.clone() as BackendHandle;
        let mut items = Items::default();
        let mut foreign = item.lease().clone();
        foreign.session = backend.session("other");
        let foreign = QueueItemId::new(foreign, NonZeroU64::new(1).unwrap());
        assert!(
            items
                .submit(
                    &handle,
                    &snapshot,
                    intent(&snapshot, &backend.service, &foreign, QueueItemAction::Edit)
                )
                .is_err()
        );
        snapshot.queue[0].mutable = false;
        assert!(
            items
                .submit(
                    &handle,
                    &snapshot,
                    intent(&snapshot, &backend.service, &item, QueueItemAction::Delete)
                )
                .is_err()
        );
        snapshot.queue[0].mutable = true;
        snapshot.input_capabilities = None;
        assert!(
            items
                .submit(
                    &handle,
                    &snapshot,
                    intent(
                        &snapshot,
                        &backend.service,
                        &item,
                        QueueItemAction::Priority
                    )
                )
                .is_err()
        );
        snapshot.input_capabilities = Some(InputCapabilities::new(false, true, false));
        assert!(
            items
                .submit(
                    &handle,
                    &snapshot,
                    intent(&snapshot, &backend.service, &item, QueueItemAction::Resume)
                )
                .is_err()
        );
        snapshot.input_capabilities =
            Some(InputCapabilities::new(false, true, false).with_queue_resume(true));
        snapshot.queue_state = Some(octarium_domain::session::queue::QueueState::new(Some(
            octarium_domain::session::queue::QueuePauseReason::Stopped,
        )));
        snapshot.settings.confirmed_lease = Some(item.lease().clone());
        let mut second = snapshot.queue[0].clone();
        second.item = QueueItemId::new(item.lease().clone(), NonZeroU64::new(2).unwrap());
        let nonhead = second.item.clone();
        snapshot.queue.push(second);
        assert!(
            items
                .submit(
                    &handle,
                    &snapshot,
                    intent(
                        &snapshot,
                        &backend.service,
                        &nonhead,
                        QueueItemAction::Resume
                    )
                )
                .is_err()
        );
        let mut stale = intent(&snapshot, &backend.service, &item, QueueItemAction::Edit);
        stale.target.incarnation += 1;
        assert!(items.submit(&handle, &snapshot, stale).is_err());
        assert!(backend.try_next().is_none());
    }
    #[test]
    fn send_now_requires_resume_authority_only_while_paused() {
        let (backend, mut snapshot, item) = fixture();
        let service = &backend.service;
        let mut items = Items::default();
        let view = items.view(&snapshot, Some(service));
        assert!(view.cards[0].send_now);
        snapshot.queue_state = Some(octarium_domain::session::queue::QueueState::new(Some(
            octarium_domain::session::queue::QueuePauseReason::Stopped,
        )));
        snapshot.settings.confirmed_lease = Some(item.lease().clone());
        let view = items.view(&snapshot, Some(service));
        assert!(view.cards[0].send_now, "paused with resume authority");
        assert!(view.cards[0].resume);
        snapshot.input_capabilities = Some(InputCapabilities::new(true, true, false));
        let view = items.view(&snapshot, Some(service));
        assert!(!view.cards[0].send_now);
        assert!(!view.cards[0].resume);
        assert!(
            items
                .submit(
                    &(backend.clone() as BackendHandle),
                    &snapshot,
                    intent(&snapshot, service, &item, QueueItemAction::SendNow)
                )
                .is_err()
        );
        assert!(backend.try_next().is_none());
    }
    #[test]
    fn refused_permits_explicit_retry_unknown_and_malformed_never_replay() {
        for code in [
            ErrorCode::Rejected,
            ErrorCode::Denied,
            ErrorCode::UnknownOutcome,
            ErrorCode::DeadlineExceeded,
            ErrorCode::InvalidInput,
        ] {
            let (backend, mut snapshot, item) = fixture();
            let handle = backend.clone() as BackendHandle;
            let mut items = Items::default();
            items
                .submit(
                    &handle,
                    &snapshot,
                    intent(&snapshot, &backend.service, &item, QueueItemAction::Delete),
                )
                .unwrap();
            let request = backend.try_next().unwrap();
            request
                .completion
                .complete(Err(BackendError::new(code, "fixture")))
                .unwrap();
            items.tick();
            snapshot.revision += 1;
            let enabled = items.view(&snapshot, Some(&backend.service)).cards[0].mutable;
            assert_eq!(
                enabled,
                matches!(code, ErrorCode::Rejected | ErrorCode::Denied)
            );
            for _ in 0..3 {
                items.tick();
            }
            assert!(backend.try_next().is_none());
        }
        let (backend, mut snapshot, item) = fixture();
        let mut items = Items::default();
        items
            .submit(
                &(backend.clone() as BackendHandle),
                &snapshot,
                intent(&snapshot, &backend.service, &item, QueueItemAction::Edit),
            )
            .unwrap();
        let request = backend.try_next().unwrap();
        request
            .completion
            .complete(Ok(CommandResult::Applied { revision: 9 }))
            .unwrap();
        items.tick();
        snapshot.revision += 1;
        assert!(!items.view(&snapshot, Some(&backend.service)).cards[0].mutable);
        assert!(!items.is_settled(), "malformed original remains retained");
        assert!(backend.try_next().is_none());
    }

    #[test]
    fn edit_and_stop_receipt_orders_import_only_canonical_item_recovery_once_and_preserve_draft() {
        use octarium_api::DraftScope;
        use octarium_api::{
            QueueControlKind, QueueControlReceipt, QueueControlRecovery, QueuedText,
            commands::QueuePayload,
        };
        use octarium_domain::{
            ConversationDrafts,
            session::{PromptFile, PromptImage},
        };

        use crate::controller::{
            SessionDraftStore,
            queue::control::{StopIntent, Stops},
        };
        for stop_first in [false, true] {
            let (backend, mut snapshot, item) = fixture();
            snapshot.runtime = RuntimeState::Running;
            let handle = backend.clone() as BackendHandle;
            let mut items = Items::default();
            let mut stops = Stops::default();
            let directory = tempfile::tempdir().unwrap();
            let store = SessionDraftStore::new(
                directory.path(),
                DraftScope::new(
                    snapshot.key.workspace.backend.clone(),
                    snapshot.key.workspace.workspace.clone(),
                ),
            );
            let files = vec![
                PromptFile {
                    name: "equal.txt".into(),
                    text: "exact file".into()
                };
                2
            ];
            let saved = store
                .commit(
                    &snapshot.key,
                    0,
                    ConversationDrafts {
                        prompt: "existing".into(),
                        prompt_files: files.clone(),
                        ..Default::default()
                    },
                    vec![],
                )
                .unwrap();
            let mut composers = Composers::without_persistence();
            composers.insert_loaded_test_draft(
                snapshot.key.clone(),
                store.clone().start().unwrap(),
                saved,
            );
            items
                .submit(
                    &handle,
                    &snapshot,
                    intent(&snapshot, &backend.service, &item, QueueItemAction::Edit),
                )
                .unwrap();
            let edit = backend.try_next().unwrap();
            stops
                .submit(
                    &handle,
                    &snapshot,
                    StopIntent {
                        submission: 2,
                        target: StopTarget::from_snapshot(&backend.service, &snapshot).unwrap(),
                    },
                )
                .unwrap();
            let stop = backend.try_next().unwrap();
            let image = PromptImage {
                mime_type: "image/png".into(),
                data: "equal bytes".into(),
                display_name: None,
            };
            let item_receipt = CommandResult::QueueItemChanged(QueueItemReceipt {
                request: edit.completion.id().clone(),
                operation: edit.completion.id().clone(),
                lease: item.lease().clone(),
                item: item.clone(),
                action: QueueItemAction::Edit,
                disposition: QueueItemDisposition::Stopped,
                recovery: vec![QueuePayload {
                    text: "returned".into(),
                    images: vec![image.clone(); 2],
                    mode: PromptMode::FollowUp,
                }],
                error: None,
            });
            let stop_receipt = CommandResult::QueueControlled(QueueControlReceipt {
                kind: QueueControlKind::StopWork,
                recovery: QueueControlRecovery::QueueItem,
                request: stop.completion.id().clone(),
                operation: edit.completion.id().clone(),
                lease: item.lease().clone(),
                clear: Ok(QueuedText {
                    follow_up: vec!["returned".into()],
                    follow_up_images: vec![image; 2],
                    ..Default::default()
                }),
                abort: Some(Ok(())),
            });
            let mut snapshots = HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]);
            if stop_first {
                stop.completion.complete(Ok(stop_receipt.clone())).unwrap();
            } else {
                edit.completion.complete(Ok(item_receipt.clone())).unwrap();
            }
            items.tick();
            stops.tick();
            assert!(
                !items.restore(&mut composers, &snapshots, &|_| true),
                "composition defers import"
            );
            assert!(
                !stops.restore(&mut composers, &snapshots, &|_| false),
                "item-owned Stop never imports"
            );
            if stop_first {
                edit.completion.complete(Ok(item_receipt)).unwrap();
            } else {
                stop.completion.complete(Ok(stop_receipt)).unwrap();
            }
            snapshot.runtime = RuntimeState::Idle;
            snapshot.revision += 1;
            snapshots.insert(snapshot.key.clone(), Arc::new(snapshot.clone()));
            items.tick();
            stops.tick();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                items.restore(&mut composers, &snapshots, &|_| false);
                stops.restore(&mut composers, &snapshots, &|_| false);
                composers.tick();
                if items.is_settled() && stops.is_settled() && composers.is_settled() {
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            for _ in 0..3 {
                items.tick();
                stops.tick();
                items.restore(&mut composers, &snapshots, &|_| false);
            }
            let document = store.load(&snapshot.key).unwrap();
            assert_eq!(document.drafts().prompt, "existing\n\nreturned");
            assert_eq!(document.drafts().prompt_images.len(), 2);
            assert_eq!(document.drafts().prompt_files, files);
            assert_eq!(document.receipt_imported().len(), 1);
            assert!(document.claimed_imported().is_empty());
            assert!(
                backend.try_next().is_none(),
                "no fabricated prompt after recovery"
            );
        }
    }

    #[test]
    fn legacy_receipt_proof_retains_original_payload_and_reports_block_without_import_or_replay() {
        use octarium_api::DraftScope;
        use octarium_api::{QueueRecoveryKey, SessionDraft, commands::QueuePayload};
        use octarium_domain::ConversationDrafts;

        use crate::controller::SessionDraftStore;

        let (backend, mut snapshot, item) = fixture();
        let mut items = Items::default();
        items
            .submit(
                &(backend.clone() as BackendHandle),
                &snapshot,
                intent(&snapshot, &backend.service, &item, QueueItemAction::Edit),
            )
            .unwrap();
        let request = backend.try_next().unwrap();
        let key = QueueRecoveryKey {
            operation: request.completion.id().clone(),
            lease: item.lease().clone(),
        };
        let directory = tempfile::tempdir().unwrap();
        let store = SessionDraftStore::new(
            directory.path(),
            DraftScope::new(
                snapshot.key.workspace.backend.clone(),
                snapshot.key.workspace.workspace.clone(),
            ),
        );
        let document = SessionDraft::new(
            0,
            ConversationDrafts {
                prompt: "original caption".into(),
                ..Default::default()
            },
            vec![key.clone()],
        );
        let saved = store.commit_document(&snapshot.key, document).unwrap();
        let mut composers = Composers::without_persistence();
        composers.insert_loaded_test_draft(
            snapshot.key.clone(),
            store.clone().start().unwrap(),
            saved.clone(),
        );
        let payloads = vec![QueuePayload {
            text: "retained returned content".into(),
            images: vec![],
            mode: PromptMode::FollowUp,
        }];
        request
            .completion
            .complete(Ok(CommandResult::QueueItemChanged(QueueItemReceipt {
                request: request.completion.id().clone(),
                operation: key.operation.clone(),
                lease: item.lease().clone(),
                item: item.clone(),
                action: QueueItemAction::Edit,
                disposition: QueueItemDisposition::Applied,
                recovery: payloads.clone(),
                error: None,
            })))
            .unwrap();
        items.tick();
        snapshot.revision += 1;
        let snapshots = HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]);
        for _ in 0..4 {
            assert!(!items.restore(&mut composers, &snapshots, &|_| false));
            composers.tick();
            items.tick();
        }
        let view = items.view(&snapshot, Some(&backend.service));
        assert!(!view.paused);
        assert_eq!(
            view.status,
            UiText::message(MessageId::SessionQueueLegacyProof)
        );
        assert!(!view.cards[0].mutable);
        assert!(!items.is_settled());
        assert_eq!(
            items.originals[0].receipt.as_ref().unwrap().recovery,
            payloads
        );
        assert_eq!(
            store.load(&snapshot.key).unwrap(),
            saved,
            "no import/commit of ambiguous bytes"
        );
        assert!(!composers.item_receipt_durable(&key));
        assert!(!composers.recovery_durable(&key));
        assert!(backend.try_next().is_none(), "no replay, send or ACK");
    }

    #[test]
    fn malformed_item_receipt_identity_never_imports_even_valid_looking_payloads() {
        for mismatch in 0..6 {
            let (backend, snapshot, item) = fixture();
            let mut items = Items::default();
            items
                .submit(
                    &(backend.clone() as BackendHandle),
                    &snapshot,
                    intent(&snapshot, &backend.service, &item, QueueItemAction::Edit),
                )
                .unwrap();
            let request = backend.try_next().unwrap();
            let mut receipt = QueueItemReceipt {
                request: request.completion.id().clone(),
                operation: request.completion.id().clone(),
                lease: item.lease().clone(),
                item: item.clone(),
                action: QueueItemAction::Edit,
                disposition: QueueItemDisposition::Applied,
                recovery: vec![octarium_api::commands::QueuePayload {
                    text: "do not import".into(),
                    images: vec![],
                    mode: PromptMode::FollowUp,
                }],
                error: None,
            };
            match mismatch {
                0 => receipt.request.sequence += 1,
                1 => receipt.operation.sequence = 0,
                2 => receipt.operation.service.epoch += 1,
                3 => receipt.lease.generation += 1,
                4 => {
                    receipt.item =
                        QueueItemId::new(item.lease().clone(), NonZeroU64::new(99).unwrap())
                }
                _ => receipt.action = QueueItemAction::Delete,
            }
            request
                .completion
                .complete(Ok(CommandResult::QueueItemChanged(receipt)))
                .unwrap();
            items.tick();
            let mut composers = Composers::without_persistence();
            assert!(!items.restore(
                &mut composers,
                &HashMap::from([(snapshot.key.clone(), Arc::new(snapshot.clone()))]),
                &|_| false
            ));
            assert!(items.originals[0].receipt.is_none());
            assert!(!items.view(&snapshot, Some(&backend.service)).cards[0].mutable);
            assert!(backend.try_next().is_none());
        }
    }

    #[test]
    fn queue_action_unlocks_on_queue_change_or_cursor_advance_without_transcript_revision() {
        let (backend, mut snapshot, item) = fixture();
        let mut items = Items::default();
        items
            .submit_at(
                &(backend.clone() as BackendHandle),
                &snapshot,
                intent(
                    &snapshot,
                    &backend.service,
                    &item,
                    QueueItemAction::Priority,
                ),
                Some(10),
            )
            .unwrap();
        let request = backend.try_next().unwrap();
        request
            .completion
            .complete(Ok(CommandResult::QueueItemChanged(QueueItemReceipt {
                request: request.completion.id().clone(),
                operation: request.completion.id().clone(),
                lease: item.lease().clone(),
                item: item.clone(),
                action: QueueItemAction::Priority,
                disposition: QueueItemDisposition::Applied,
                recovery: vec![],
                error: None,
            })))
            .unwrap();
        items.tick();
        // Same snapshot revision, same cursor, same queue -> still awaiting snapshot.
        assert!(
            !items
                .view_at(&snapshot, Some(&backend.service), Some(10))
                .cards[0]
                .mutable
        );
        // Advancing cursor_revision unlocks even without a transcript revision bump.
        assert!(
            items
                .view_at(&snapshot, Some(&backend.service), Some(11))
                .cards[0]
                .mutable
        );
        // Changing queue payload also unlocks even at the old cursor and transcript revision.
        snapshot.queue[0].text = "updated".into();
        assert!(
            items
                .view_at(&snapshot, Some(&backend.service), Some(10))
                .cards[0]
                .mutable
        );
    }

    #[test]
    fn prunes_superseded_settled_originals_while_retaining_blocked_unrestored_and_pending() {
        let (backend, mut snapshot, item) = fixture();
        let mut items = Items::default();
        let submit_and_settle =
            |items: &mut Items,
             snapshot: &mut SessionSnapshot,
             action: QueueItemAction,
             error: Option<BackendError>,
             recovery: Vec<octarium_api::commands::QueuePayload>| {
                items
                    .submit_at(
                        &(backend.clone() as BackendHandle),
                        snapshot,
                        intent(snapshot, &backend.service, &item, action.clone()),
                        None,
                    )
                    .unwrap();
                let request = backend.try_next().unwrap();
                request
                    .completion
                    .complete(Ok(CommandResult::QueueItemChanged(QueueItemReceipt {
                        request: request.completion.id().clone(),
                        operation: request.completion.id().clone(),
                        lease: item.lease().clone(),
                        item: item.clone(),
                        action,
                        disposition: if error.is_some() {
                            QueueItemDisposition::Stopped
                        } else {
                            QueueItemDisposition::Applied
                        },
                        recovery,
                        error,
                    })))
                    .unwrap();
                items.tick();
                snapshot.revision += 1;
            };

        submit_and_settle(
            &mut items,
            &mut snapshot,
            QueueItemAction::Priority,
            None,
            vec![],
        );
        submit_and_settle(
            &mut items,
            &mut snapshot,
            QueueItemAction::Priority,
            None,
            vec![],
        );
        assert_eq!(items.originals.len(), 1);

        // Blocked (uncertain) entry must never be pruned.
        items.originals[0].blocked = true;
        items.prune(Some(item.lease()));
        assert_eq!(items.originals.len(), 1);

        // Unrestored entry must never be pruned.
        items.originals[0].blocked = false;
        items.originals[0].restored = false;
        items.prune(None);
        assert_eq!(items.originals.len(), 1);

        // Pending (non-terminal) entry must never be pruned.
        items.originals[0].restored = true;
        items.originals[0].terminal = false;
        items.prune(None);
        assert_eq!(items.originals.len(), 1);
    }
}
