//! Original high-level Stop observers. Backend alone owns clear → abort.
use std::{collections::HashMap, sync::Arc};

use octarium_api::{
    BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll, ServiceId,
    SessionKey,
    commands::{QueueControlKind, QueueControlReceipt, QueueRecoveryKey},
    identity::RuntimeLease,
    snapshots::SessionSnapshot,
};
use octarium_domain::RuntimeState;
use octarium_i18n::message::UiText;
use octarium_ui_kit::design::FeedbackLevel;

use crate::controller::drafts::composer::Composers;

#[derive(Clone, PartialEq, Eq)]
pub struct StopTarget {
    pub lease: RuntimeLease,
    pub incarnation: u64,
}
impl StopTarget {
    pub(super) fn from_snapshot(service: &ServiceId, snapshot: &SessionSnapshot) -> Option<Self> {
        let generation = snapshot.generation.filter(|generation| *generation != 0)?;
        let incarnation = snapshot.opening.as_ref()?.incarnation;
        if incarnation == 0 || service.validate_workspace(&snapshot.key.workspace).is_err() {
            return None;
        }
        Some(Self {
            lease: RuntimeLease {
                service: service.clone(),
                session: snapshot.key.clone(),
                generation,
            },
            incarnation,
        })
    }
}
#[derive(Clone, Default, PartialEq)]
pub struct StopView {
    pub target: Option<StopTarget>,
    pub visible: bool,
    pub enabled: bool,
    /// Notifications only; normal Stop progress is not feedback.
    pub feedback: Vec<(UiText, FeedbackLevel)>,
}
pub struct StopIntent {
    pub submission: u64,
    pub target: StopTarget,
}
pub struct ClearIntent {
    pub submission: u64,
    pub target: StopTarget,
}
struct Original {
    target: StopTarget,
    clear_only: bool,
    handle: RequestHandle<CommandResult>,
    terminal: bool,
    blocked: bool,
    feedback: Option<(UiText, FeedbackLevel)>,
    ambiguous_restore: bool,
    // Raw result is diagnostic evidence, never restoration authority.
    receipt: Option<CommandResult>,
    // Set only by the correlated StopWork branch in tick().
    validated_clear: Option<QueueControlReceipt>,
    restored: bool,
}
#[derive(Default)]
pub(crate) struct Stops {
    originals: Vec<Original>,
    observed: Vec<QueueRecoveryKey>,
}
impl Stops {
    pub(crate) fn view(&self, snapshot: &SessionSnapshot, service: Option<&ServiceId>) -> StopView {
        let target = service.and_then(|service| StopTarget::from_snapshot(service, snapshot));
        let original = target.as_ref().and_then(|target| {
            self.originals
                .iter()
                .rev()
                .find(|original| !original.clear_only && original.target.lease == target.lease)
        });
        let clear_feedback: Vec<_> = target
            .as_ref()
            .into_iter()
            .flat_map(|target| {
                self.originals
                    .iter()
                    .filter(|o| o.clear_only && o.target.lease == target.lease)
                    .flat_map(|o| o.feedback.iter().cloned())
            })
            .collect();
        let visible =
            snapshot.runtime.blocks_archive() && snapshot.runtime != RuntimeState::Starting;
        StopView {
            target,
            visible,
            enabled: visible
                && snapshot.runtime != RuntimeState::Stopping
                && !snapshot.transition_prepared
                && service.is_some()
                && original.is_none_or(|original| !original.blocked),
            feedback: original
                .into_iter()
                .flat_map(|original| {
                    original.feedback.iter().cloned().chain(
                        original.ambiguous_restore.then(|| (
                            UiText::verbatim("Legacy import proof has ambiguous ownership. Returned work retained; no additional import."),
                            FeedbackLevel::Warning,
                        )),
                    )
                })
                .chain(clear_feedback)
                .collect(),
        }
        .valid_target()
    }

    pub(crate) fn submit(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        intent: StopIntent,
    ) -> Result<(), String> {
        let view = self.view(snapshot, Some(&backend.identity()));
        if !view.enabled || view.target.as_ref() != Some(&intent.target) {
            return Err("Stop was not submitted: the active runtime or connection changed.".into());
        }
        let handle = backend
            .command(Command::StopWork {
                lease: intent.target.lease.clone(),
            })
            .map_err(|error| crate::controller::error_copy::user_facing_error_summary(&error))?;
        let valid = valid_request(handle.id(), &intent.target.lease.service);
        self.originals.push(Original {
            target: intent.target,
            clear_only: false,
            handle,
            terminal: false,
            blocked: true,
            feedback: (!valid).then(|| {
                (
                    UiText::verbatim(
                        "Stop request identity is invalid. Outcome unknown; no replay.",
                    ),
                    FeedbackLevel::Warning,
                )
            }),
            ambiguous_restore: false,
            receipt: None,
            validated_clear: None,
            restored: false,
        });
        Ok(())
    }

    pub(crate) fn submit_clear(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        intent: ClearIntent,
    ) -> Result<(), String> {
        let target = StopTarget::from_snapshot(&backend.identity(), snapshot)
            .ok_or_else(|| "Clear was not submitted: no active runtime target.".to_owned())?;
        if target != intent.target
            || snapshot.transition_prepared
            || matches!(
                snapshot.runtime,
                RuntimeState::Starting | RuntimeState::Stopping
            )
            || snapshot.queue.is_empty()
        {
            return Err("Clear was not submitted: queue or runtime changed.".into());
        }
        let handle = backend
            .command(Command::ClearQueue {
                lease: intent.target.lease.clone(),
            })
            .map_err(|error| crate::controller::error_copy::user_facing_error_summary(&error))?;
        let valid = valid_request(handle.id(), &intent.target.lease.service);
        self.originals.push(Original {
            target: intent.target,
            clear_only: true,
            handle,
            terminal: false,
            blocked: true,
            feedback: (!valid).then(|| {
                (
                    UiText::verbatim(
                        "Clear request identity is invalid. Outcome unknown; no replay.",
                    ),
                    FeedbackLevel::Warning,
                )
            }),
            ambiguous_restore: false,
            receipt: None,
            validated_clear: None,
            restored: true,
        });
        Ok(())
    }

    pub(crate) fn tick(&mut self) -> bool {
        let mut changed = false;
        for original in &mut self.originals {
            if original.terminal {
                continue;
            }
            let result = match original.handle.try_poll() {
                Ok(RequestPoll::Pending) => continue,
                Err(error) if error.code == ErrorCode::Busy => continue,
                Err(error) => {
                    let reason = crate::controller::error_copy::user_facing_error_summary(&error);
                    let feedback = Some((
                        UiText::verbatim(format!(
                            "Cannot read the original Stop receipt: {reason}. No replay."
                        )),
                        FeedbackLevel::Warning,
                    ));
                    changed |= original.feedback != feedback;
                    original.feedback = feedback;
                    continue;
                }
                Ok(RequestPoll::Ready(result)) => result,
            };
            changed = true;
            original.terminal = true;
            let service = &original.target.lease.service;
            let correlated = valid_request(original.handle.id(), service);
            match result {
                Ok(CommandResult::QueueControlled(receipt))
                    if correlated
                        && receipt.request == *original.handle.id()
                        && receipt.kind == QueueControlKind::ClearQueue
                        && original.clear_only
                        && receipt.lease == original.target.lease
                        && valid_request(&receipt.operation, service) =>
                {
                    original.blocked = receipt
                        .clear
                        .as_ref()
                        .err()
                        .is_some_and(|error| uncertain(error.code));
                    original.feedback = phase_feedback(receipt.clear.as_ref().err(), None);
                    original.restored = true;
                    original.receipt = Some(CommandResult::QueueControlled(receipt));
                }
                Ok(CommandResult::QueueControlled(receipt))
                    if correlated
                        && receipt.request == *original.handle.id()
                        && receipt.kind == QueueControlKind::StopWork
                        && !original.clear_only
                        && receipt.lease == original.target.lease
                        && valid_request(&receipt.operation, service) =>
                {
                    original.blocked = receipt
                        .clear
                        .as_ref()
                        .err()
                        .is_some_and(|error| uncertain(error.code))
                        || receipt
                            .abort
                            .as_ref()
                            .and_then(|abort| abort.as_ref().err())
                            .is_some_and(|error| uncertain(error.code));
                    original.feedback =
                        phase_feedback(receipt.clear.as_ref().err(), receipt.abort.as_ref());
                    if receipt.recovery == octarium_api::QueueControlRecovery::QueueItem {
                        original.restored = true;
                    }
                    original.validated_clear = Some(receipt.clone());
                    original.receipt = Some(CommandResult::QueueControlled(receipt));
                }
                Ok(CommandResult::StopAfterQueueReconciliation {
                    request,
                    operation,
                    lease,
                    observed,
                    abort,
                    error,
                }) if correlated
                    && request == *original.handle.id()
                    && lease == original.target.lease
                    && observed.lease == lease
                    && valid_request(&operation, service)
                    && valid_request(&observed.operation, service) =>
                {
                    original.blocked = error.as_ref().is_some_and(|error| uncertain(error.code))
                        || abort
                            .as_ref()
                            .and_then(|abort| abort.as_ref().err())
                            .is_some_and(|error| uncertain(error.code));
                    original.feedback = phase_feedback(error.as_ref(), abort.as_ref());
                    if !self.observed.contains(&observed) {
                        self.observed.push(observed.clone());
                    }
                    original.receipt = Some(CommandResult::StopAfterQueueReconciliation {
                        request,
                        operation,
                        lease,
                        observed,
                        abort,
                        error,
                    });
                }
                Ok(other) => {
                    original.receipt = Some(other);
                    original.blocked = true;
                    original.feedback = Some((
                        UiText::verbatim(
                            "Malformed Stop receipt. Outcome unknown; no replay or draft import.",
                        ),
                        FeedbackLevel::Warning,
                    ));
                }
                Err(error) => {
                    original.blocked = !correlated || uncertain(error.code);
                    original.feedback = Some((
                        crate::controller::error_copy::user_facing_error_ui_text(&error),
                        if original.blocked {
                            FeedbackLevel::Warning
                        } else {
                            FeedbackLevel::Error
                        },
                    ));
                }
            }
        }
        changed
    }
    /// Successful clear remains restorable even when abort failed. Retain the
    /// exact compound result across hydration, composition and navigation.
    pub(crate) fn restore(
        &mut self,
        composers: &mut Composers,
        snapshots: &HashMap<octarium_api::SessionKey, Arc<SessionSnapshot>>,
        pinned: &dyn Fn(&SessionKey) -> bool,
    ) -> bool {
        let mut changed = false;
        for original in &mut self.originals {
            if original.restored {
                continue;
            }
            let Some(receipt) = &original.validated_clear else {
                continue;
            };
            if receipt.recovery != octarium_api::QueueControlRecovery::ControlClear {
                continue;
            }
            let Ok(clear) = &receipt.clear else {
                original.restored = true;
                continue;
            };
            let key = QueueRecoveryKey {
                operation: receipt.operation.clone(),
                lease: receipt.lease.clone(),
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
            let ambiguous = composers.recovery_ambiguous(&key);
            changed |= original.ambiguous_restore != ambiguous;
            original.ambiguous_restore = ambiguous;
            if ambiguous {
                continue;
            }
            let payloads = cleared_payloads(clear);
            changed |= composers.import_control_receipt(&key, &payloads, snapshot);
            if composers.item_receipt_durable(&key) {
                original.restored = true;
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn observed(&self) -> &[QueueRecoveryKey] {
        &self.observed
    }
    pub(crate) fn is_settled(&self) -> bool {
        self.originals.iter().all(|original| original.terminal && (original.restored || !matches!(&original.validated_clear, Some(receipt) if receipt.clear.is_ok() && receipt.recovery == octarium_api::QueueControlRecovery::ControlClear)))
    }
}
impl StopView {
    fn valid_target(mut self) -> Self {
        self.enabled &= self.target.is_some();
        self
    }
}
pub(super) fn valid_request(request: &octarium_api::RequestId, service: &ServiceId) -> bool {
    request.service == *service && request.sequence != 0
}
fn phase_feedback(
    clear: Option<&octarium_api::BackendError>,
    abort: Option<&Result<(), octarium_api::BackendError>>,
) -> Option<(UiText, FeedbackLevel)> {
    let abort = abort.and_then(|result| result.as_ref().err());
    let mut failures = Vec::new();
    for (phase, error) in [("Clear", clear), ("Abort", abort)] {
        if let Some(error) = error {
            let reason =
                crate::controller::error_copy::sanitize_error_detail(error.code, &error.detail);
            failures.push(format!("{phase} failed: {reason}."));
        }
    }
    if failures.is_empty() {
        return None;
    }
    let level = if clear
        .into_iter()
        .chain(abort)
        .any(|error| uncertain(error.code))
    {
        failures.push("Outcome unknown; no replay.".into());
        FeedbackLevel::Warning
    } else {
        FeedbackLevel::Error
    };
    Some((UiText::verbatim(failures.join(" ")), level))
}

fn cleared_payloads(clear: &octarium_api::QueuedText) -> Vec<octarium_api::commands::QueuePayload> {
    [
        (
            octarium_api::commands::PromptMode::Steer,
            &clear.steering,
            &clear.steering_images,
        ),
        (
            octarium_api::commands::PromptMode::FollowUp,
            &clear.follow_up,
            &clear.follow_up_images,
        ),
    ]
    .into_iter()
    .filter(|(_, texts, images)| !texts.is_empty() || !images.is_empty())
    .map(
        |(mode, texts, images)| octarium_api::commands::QueuePayload {
            mode,
            text: texts.join("\n\n"),
            images: images.clone(),
        },
    )
    .collect()
}

pub(super) fn uncertain(code: ErrorCode) -> bool {
    // Terminal Busy is conclusive refusal, not polling contention or accepted
    // unknown work. It permits another explicit action, never automatic replay.
    matches!(
        code,
        ErrorCode::UnknownOutcome
            | ErrorCode::DeadlineExceeded
            | ErrorCode::Closed
            | ErrorCode::WorkerFailed
            | ErrorCode::SynchronizationFailed
            | ErrorCode::ReadFailed
    )
}

#[cfg(test)]
mod tests {
    use octarium_api::{
        BackendId, RequestId, WorkspaceKey,
        commands::{QueueControlReceipt, QueuedText},
        requests::RequestQueue,
    };

    use super::*;
    fn original(
        recovery: octarium_api::QueueControlRecovery,
        clear: Result<QueuedText, octarium_api::BackendError>,
        abort: Option<Result<(), octarium_api::BackendError>>,
    ) -> (Stops, RuntimeLease) {
        original_result(recovery, clear, abort, |receipt| {
            Ok(CommandResult::QueueControlled(receipt))
        })
    }
    fn original_result(
        recovery: octarium_api::QueueControlRecovery,
        clear: Result<QueuedText, octarium_api::BackendError>,
        abort: Option<Result<(), octarium_api::BackendError>>,
        outcome: impl FnOnce(QueueControlReceipt) -> Result<CommandResult, octarium_api::BackendError>,
    ) -> (Stops, RuntimeLease) {
        let service = ServiceId {
            backend: BackendId::parse("stop-test").unwrap(),
            epoch: 4,
        };
        let lease = RuntimeLease {
            service: service.clone(),
            session: octarium_api::SessionKey {
                workspace: WorkspaceKey {
                    backend: service.backend.clone(),
                    workspace: octarium_domain::workspace::WorkspaceId::new(),
                },
                session: octarium_domain::SessionId::new("test"),
            },
            generation: 7,
        };
        let (queue, receiver) = RequestQueue::<(), CommandResult>::bounded(
            service.clone(),
            std::num::NonZeroUsize::new(2).unwrap(),
        );
        let (handle, completion) = queue.admit(()).unwrap();
        let accepted = receiver.try_recv().unwrap();
        assert!(accepted.completion.begin_execution().unwrap());
        let receipt = QueueControlReceipt {
            kind: QueueControlKind::StopWork,
            recovery,
            lease: lease.clone(),
            request: handle.id().clone(),
            operation: RequestId {
                service,
                sequence: 999,
            },
            clear,
            abort,
        };
        completion.complete(outcome(receipt)).unwrap();
        drop(receiver);
        let stops = Stops {
            originals: vec![Original {
                target: StopTarget {
                    lease: lease.clone(),
                    incarnation: 2,
                },
                clear_only: false,
                handle,
                terminal: false,
                blocked: true,
                feedback: None,
                ambiguous_restore: false,
                receipt: None,
                validated_clear: None,
                restored: false,
            }],
            observed: Vec::new(),
        };
        (stops, lease)
    }
    fn empty() -> QueuedText {
        QueuedText {
            steering: Vec::new(),
            follow_up: Vec::new(),
            steering_images: Vec::new(),
            follow_up_images: Vec::new(),
        }
    }
    #[test]
    fn different_observer_and_operation_is_valid_control_clear_even_abort_rejection() {
        let (mut stops, _) = original(
            octarium_api::QueueControlRecovery::ControlClear,
            Ok(empty()),
            Some(Err(octarium_api::BackendError::new(
                ErrorCode::Rejected,
                "abort refused",
            ))),
        );
        assert!(stops.tick());
        assert!(stops.originals[0].receipt.is_some());
        assert!(!stops.originals[0].blocked);
        assert!(!stops.originals[0].restored);
        let (message, level) = stops.originals[0].feedback.as_ref().unwrap();
        assert!(matches!(message, UiText::Verbatim(text) if text.contains("abort refused")));
        assert_eq!(*level, FeedbackLevel::Error);
    }
    #[test]
    fn unknown_phase_blocks_but_explicit_refusal_can_accept_a_new_explicit_action() {
        for (code, blocked) in [
            (ErrorCode::Rejected, false),
            (ErrorCode::Busy, false),
            (ErrorCode::DeadlineExceeded, true),
            (ErrorCode::UnknownOutcome, true),
        ] {
            let (mut stops, _) = original(
                octarium_api::QueueControlRecovery::ControlClear,
                Err(octarium_api::BackendError::new(code, "clear")),
                None,
            );
            stops.tick();
            assert_eq!(stops.originals[0].blocked, blocked);
            let (message, level) = stops.originals[0].feedback.as_ref().unwrap();
            assert!(matches!(message, UiText::Verbatim(text) if text.contains("Clear failed")));
            assert_eq!(
                *level,
                if blocked {
                    FeedbackLevel::Warning
                } else {
                    FeedbackLevel::Error
                }
            );
        }
    }
    #[test]
    fn queue_item_metadata_preserves_canonical_owner_not_second_stop_import() {
        let (mut stops, _) = original(
            octarium_api::QueueControlRecovery::QueueItem,
            Ok(empty()),
            Some(Ok(())),
        );
        stops.tick();
        assert!(stops.originals[0].restored);
        assert!(stops.originals[0].feedback.is_none());
    }
    #[test]
    fn stop_restoration_preserves_draft_without_publishing_success_feedback() {
        use std::time::{Duration, Instant};

        use octarium_api::DraftScope;

        use crate::controller::SessionDraftStore;

        for (has_payload, abort_fails) in [(false, false), (true, false), (true, true)] {
            let (mut stops, lease) = original(
                octarium_api::QueueControlRecovery::ControlClear,
                Ok(QueuedText {
                    follow_up: has_payload.then(|| "returned".into()).into_iter().collect(),
                    ..empty()
                }),
                Some(if abort_fails {
                    Err(octarium_api::BackendError::new(
                        ErrorCode::Rejected,
                        "abort refused",
                    ))
                } else {
                    Ok(())
                }),
            );
            let snapshot = Arc::new(crate::controller::drafts::composer::test_snapshot(
                &lease.session,
            ));
            let snapshots = HashMap::from([(lease.session.clone(), snapshot)]);
            let directory = tempfile::tempdir().unwrap();
            let store = SessionDraftStore::new(
                directory.path(),
                DraftScope::new(
                    lease.service.backend.clone(),
                    lease.session.workspace.workspace.clone(),
                ),
            );
            let mut composers = Composers::without_persistence();
            composers.insert_loaded_test_draft(
                lease.session.clone(),
                store.clone().start().unwrap(),
                Default::default(),
            );

            assert!(stops.tick());
            let before_save = stops.originals[0].feedback.clone();
            assert_eq!(before_save.is_some(), abort_fails);
            stops.restore(&mut composers, &snapshots, &|_| false);
            assert!(!stops.originals[0].restored);
            assert_eq!(stops.originals[0].feedback, before_save);

            let deadline = Instant::now() + Duration::from_secs(3);
            while !stops.originals[0].restored {
                assert!(Instant::now() < deadline, "Stop draft save did not settle");
                composers.tick();
                stops.restore(&mut composers, &snapshots, &|_| false);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(stops.originals[0].feedback, before_save);
            assert!(!stops.restore(&mut composers, &snapshots, &|_| false));
            assert_eq!(stops.originals[0].feedback, before_save);
            assert_eq!(
                store.load(&lease.session).unwrap().drafts().prompt,
                if has_payload { "returned" } else { "" }
            );
        }
    }
    #[test]
    fn clear_payload_conversion_keeps_order_empty_occurrences_and_unicode() {
        let clear = QueuedText {
            steering: vec!["same".into(), "".into(), "same".into()],
            follow_up: vec!["  中文  ".into()],
            ..empty()
        };
        let payloads = cleared_payloads(&clear);
        assert_eq!(payloads.len(), 2);
        assert_eq!(payloads[0].text, "same\n\n\n\nsame");
        assert_eq!(payloads[1].text, "  中文  ");
    }
    struct CountingDraftPort(std::sync::atomic::AtomicUsize);
    impl octarium_api::SessionDraftPersistence for CountingDraftPort {
        fn load(
            &self,
            _: octarium_api::SessionKey,
        ) -> Result<RequestHandle<octarium_api::SessionDraft>, octarium_api::BackendError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(octarium_api::BackendError::new(
                ErrorCode::ReadFailed,
                "unexpected load",
            ))
        }
        fn commit(
            &self,
            _: octarium_api::SessionKey,
            _: u64,
            _: octarium_domain::ConversationDrafts,
            _: Vec<QueueRecoveryKey>,
        ) -> Result<RequestHandle<octarium_api::SessionDraft>, octarium_api::BackendError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(octarium_api::BackendError::new(
                ErrorCode::WriteFailed,
                "unexpected commit",
            ))
        }
    }
    #[test]
    fn malformed_compound_receipts_never_authorize_restore_proof_or_commit() {
        for invalid in 0..6 {
            let (mut stops, lease) = original_result(
                octarium_api::QueueControlRecovery::ControlClear,
                Ok(QueuedText {
                    steering: vec!["must not import".into()],
                    ..empty()
                }),
                Some(Ok(())),
                |mut receipt| {
                    match invalid {
                        0 => receipt.request.sequence += 1,
                        1 => receipt.kind = QueueControlKind::ClearQueue,
                        2 => {
                            receipt.lease.session.session =
                                octarium_domain::SessionId::new("foreign")
                        }
                        3 => receipt.operation.service.epoch += 1,
                        4 => receipt.operation.sequence = 0,
                        _ => receipt.lease.generation += 1,
                    }
                    Ok(CommandResult::QueueControlled(receipt))
                },
            );
            let observer = stops.originals[0].handle.id().clone();
            assert!(stops.tick());
            assert!(stops.originals[0].blocked);
            assert!(stops.originals[0].validated_clear.is_none());
            assert!(matches!(
                &stops.originals[0].feedback,
                Some((UiText::Verbatim(message), FeedbackLevel::Warning)) if message.contains("Malformed Stop receipt")
            ));
            let Some(CommandResult::QueueControlled(raw)) = &stops.originals[0].receipt else {
                panic!("raw diagnostic evidence lost");
            };
            let untrusted_key = QueueRecoveryKey {
                operation: raw.operation.clone(),
                lease: raw.lease.clone(),
            };
            let mut snapshots = HashMap::new();
            let mut composers = Composers::without_persistence();
            let port = Arc::new(CountingDraftPort(std::sync::atomic::AtomicUsize::new(0)));
            for key in [lease.session.clone(), raw.lease.session.clone()] {
                let snapshot = Arc::new(crate::controller::drafts::composer::test_snapshot(&key));
                composers.insert_loaded_test_draft(
                    key.clone(),
                    port.clone(),
                    octarium_api::SessionDraft::new(
                        0,
                        octarium_domain::ConversationDrafts {
                            prompt: "owned draft".into(),
                            ..Default::default()
                        },
                        Vec::new(),
                    ),
                );
                snapshots.insert(key, snapshot);
            }
            assert!(!stops.restore(&mut composers, &snapshots, &|_| false));
            composers.tick();
            for snapshot in snapshots.values() {
                assert_eq!(
                    composers.view(snapshot, Some(&lease.service)).text,
                    "owned draft"
                );
            }
            assert!(!composers.recovery_durable(&untrusted_key));
            assert!(composers.is_settled()); // no staged payload/proof transaction
            assert_eq!(port.0.load(std::sync::atomic::Ordering::SeqCst), 0);
            assert_eq!(stops.originals[0].handle.id(), &observer);
            assert!(matches!(
                stops.originals[0].handle.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::QueueControlled(_)))
            ));
        }
    }

    struct CommandBackend {
        service: ServiceId,
        queue: RequestQueue<Command, CommandResult>,
    }
    impl octarium_api::Backend for CommandBackend {
        fn identity(&self) -> ServiceId {
            self.service.clone()
        }
        fn capabilities(&self) -> octarium_api::Capabilities {
            unreachable!("not used by Stop")
        }
        fn command(
            &self,
            command: Command,
        ) -> Result<RequestHandle<CommandResult>, octarium_api::BackendError> {
            self.queue.submit(command)
        }
        fn query(
            &self,
            _: octarium_api::Query,
        ) -> Result<RequestHandle<octarium_api::QueryResult>, octarium_api::BackendError> {
            unreachable!("not used by Stop")
        }
        fn snapshot_subscribe(
            &self,
            _: Vec<octarium_api::identity::ResourceKey>,
            _: Option<octarium_api::Wake>,
        ) -> Result<octarium_api::SnapshotSubscription, octarium_api::BackendError> {
            unreachable!("not used by Stop")
        }
        fn cancel(
            &self,
            _: &RequestId,
        ) -> Result<octarium_api::Cancellation, octarium_api::BackendError> {
            unreachable!("Stop never cancels observers")
        }
    }
    #[test]
    fn conclusive_terminal_busy_allows_new_explicit_stop_without_automatic_submission() {
        for compound in [false, true] {
            let (mut stops, lease) = original_result(
                octarium_api::QueueControlRecovery::ControlClear,
                Ok(empty()),
                Some(Err(octarium_api::BackendError::new(
                    ErrorCode::Busy,
                    "abort not sent",
                ))),
                |receipt| {
                    if compound {
                        Ok(CommandResult::QueueControlled(receipt))
                    } else {
                        Err(octarium_api::BackendError::new(
                            ErrorCode::Busy,
                            "admission refused",
                        ))
                    }
                },
            );
            let observer = stops.originals[0].handle.id().clone();
            let mut snapshot = crate::controller::drafts::composer::test_snapshot(&lease.session);
            snapshot.runtime = RuntimeState::Running;
            snapshot.generation = Some(lease.generation);
            snapshot.opening.as_mut().unwrap().incarnation = 2;
            let (queue, requests) = RequestQueue::bounded(
                lease.service.clone(),
                std::num::NonZeroUsize::new(4).unwrap(),
            );
            let backend: BackendHandle = Arc::new(CommandBackend {
                service: lease.service.clone(),
                queue,
            });
            assert!(stops.tick());
            assert!(!stops.originals[0].blocked);
            assert_eq!(stops.originals[0].handle.id(), &observer);
            assert!(stops.view(&snapshot, Some(&lease.service)).enabled);
            assert!(!stops.tick());
            assert!(requests.try_recv().is_err()); // tick never resubmits terminal Busy
            stops
                .submit(
                    &backend,
                    &snapshot,
                    StopIntent {
                        submission: 2,
                        target: StopTarget {
                            lease: lease.clone(),
                            incarnation: 2,
                        },
                    },
                )
                .unwrap();
            let request = requests.try_recv().unwrap();
            assert!(
                matches!(request.payload, Command::StopWork { lease: actual } if actual == lease)
            );
            let pending = stops.originals[1].handle.id().clone();
            let view = stops.view(&snapshot, Some(&lease.service));
            assert!(!view.enabled);
            assert!(view.feedback.is_empty());
            assert!(!stops.tick()); // pending rereads the same observer
            assert_eq!(stops.originals[1].handle.id(), &pending);
            assert_eq!(stops.originals[0].handle.id(), &observer);
            assert!(requests.try_recv().is_err());
        }
    }
}
