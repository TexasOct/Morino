//! Agent extension questions and original response custody.
//!
//! One pending request is projected per session. Consecutive questions arrive
//! as later request versions; each response is bound to the exact lease,
//! incarnation, request id and version and is never replayed automatically.
use std::time::Instant;

use morino_api::{
    BackendHandle, BackendSnapshot, Command, CommandResult, ErrorCode, RequestHandle, RequestId,
    RequestPoll, ServiceId, SessionKey, WorkspaceKey,
    commands::ExtensionAnswer,
    identity::{EventCursor, ExtensionRequestVersion, RuntimeLease},
    snapshots::SessionSnapshot,
};
use morino_domain::session::message::{ExtensionMethod, ExtensionRequest};
use morino_plugin_sdk::i18n::message::{UiText, UiValue};

use crate::controller::SessionController;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ExtensionTarget {
    pub service: ServiceId,
    pub session: SessionKey,
    pub generation: u64,
    pub incarnation: Option<u64>,
    pub request: String,
    pub version: ExtensionRequestVersion,
}

impl ExtensionTarget {
    fn from_snapshot(service: &ServiceId, snapshot: &SessionSnapshot) -> Option<Self> {
        let generation = snapshot.generation.filter(|generation| *generation != 0)?;
        let version = snapshot.extension_request_version?;
        let request = snapshot
            .conversation
            .pending_extension_request
            .as_ref()?
            .id
            .clone();
        if service.epoch == 0
            || service.validate_workspace(&snapshot.key.workspace).is_err()
            || snapshot
                .opening
                .as_ref()
                .is_some_and(|opening| opening.incarnation == 0)
        {
            return None;
        }
        Some(Self {
            service: service.clone(),
            session: snapshot.key.clone(),
            generation,
            incarnation: snapshot.opening.as_ref().map(|opening| opening.incarnation),
            request,
            version,
        })
    }
}

#[derive(Clone, PartialEq)]
pub struct ExtensionView {
    pub target: ExtensionTarget,
    pub request: ExtensionRequest,
    /// Remaining server timeout at projection time; presentation only.
    pub deadline_remaining_ms: Option<u64>,
    pub enabled: bool,
    pub status: UiText,
}

pub struct ExtensionIntent {
    pub submission: u64,
    pub target: ExtensionTarget,
    pub answer: ExtensionAnswer,
}

struct Response {
    target: ExtensionTarget,
    request: RequestId,
    observed_at: EventCursor,
    removed: bool,
    handle: Option<RequestHandle<CommandResult>>,
    terminal: bool,
    blocked: bool,
    status: UiText,
}

#[derive(Default)]
pub(crate) struct ExtensionResponses {
    responses: Vec<Response>,
}

impl ExtensionResponses {
    pub(crate) fn inherit(&mut self, previous: &mut Self) {
        self.responses.append(&mut previous.responses);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.responses.is_empty()
    }

    pub(crate) fn settled(&self) -> bool {
        self.responses
            .iter()
            .all(|response| response.terminal || response.handle.is_none())
    }

    pub(crate) fn tick(&mut self) -> Vec<SessionKey> {
        let mut changed = Vec::new();
        for response in &mut self.responses {
            if response.terminal {
                continue;
            }
            let Some(handle) = &response.handle else {
                continue;
            };
            let result = match handle.try_poll() {
                Ok(RequestPoll::Pending) => continue,
                Err(error) if error.code == ErrorCode::Busy => continue,
                Err(error) => {
                    let status =
                        UiText::from_ref(crate::i18n::SessionsMessage::SessionExtensionUnknown);
                    if response.status != status {
                        response.status = status;
                        response.blocked = true;
                        changed.push(response.target.session.clone());
                    }
                    let _ = error;
                    continue;
                }
                Ok(RequestPoll::Ready(result)) => result,
            };
            let correlated = handle.id() == &response.request
                && response.request.service == response.target.service
                && response.request.sequence != 0;
            response.terminal = true;
            match result {
                Ok(CommandResult::Applied { .. }) if correlated => {
                    response.handle = None;
                    response.status =
                        UiText::from_ref(crate::i18n::SessionsMessage::SessionExtensionAccepted);
                }
                Err(error)
                    if correlated
                        && matches!(
                            error.code,
                            ErrorCode::Rejected
                                | ErrorCode::Denied
                                | ErrorCode::Unsupported
                                | ErrorCode::NotFound
                                | ErrorCode::StaleGeneration
                                | ErrorCode::StaleRevision
                                | ErrorCode::ExpiredExtension
                                | ErrorCode::Backpressure
                                | ErrorCode::InvalidInput
                                | ErrorCode::Busy
                        ) =>
                {
                    response.handle = None;
                    response.blocked = false;
                    response.status = UiText::from_ref(
                        crate::i18n::SessionsMessage::SessionExtensionRefusedReason,
                    )
                    .with_arg(
                        "reason",
                        UiValue::Text(crate::controller::error_copy::user_facing_error_summary(
                            &error,
                        )),
                    );
                }
                _ => {
                    response.handle = None;
                    response.blocked = true;
                    response.status =
                        UiText::from_ref(crate::i18n::SessionsMessage::SessionExtensionUnknown);
                }
            }
            changed.push(response.target.session.clone());
        }
        changed
    }

    fn admit(
        &mut self,
        backend: &BackendHandle,
        cursor: &EventCursor,
        service: &ServiceId,
        snapshot: &SessionSnapshot,
        intent: ExtensionIntent,
    ) -> Result<(), String> {
        let target = &intent.target;
        let Some(derived) = ExtensionTarget::from_snapshot(service, snapshot) else {
            return Err("Extension request is no longer available.".into());
        };
        let Some(request) = snapshot.conversation.pending_extension_request.as_ref() else {
            return Err("Extension request is no longer available.".into());
        };
        if backend.identity() != *service
            || derived != *target
            || snapshot.transition_prepared
            || request.id != target.request
            || snapshot.extension_request_version != Some(target.version)
            || !answer_matches(request.method, &intent.answer)
        {
            return Err(
                "Extension request or connection changed. Review the latest question before responding."
                    .into(),
            );
        }
        if self
            .responses
            .iter()
            .any(|response| response.target == *target && response.blocked)
        {
            return Err(
                "This extension response already has an original receipt. It will not be resubmitted."
                    .into(),
            );
        }
        if self.responses.len() >= 256 {
            return Err(
                "Original extension receipt capacity reached; no response submitted.".into(),
            );
        }
        let handle = backend
            .command(Command::RespondToExtension {
                lease: RuntimeLease {
                    service: target.service.clone(),
                    session: target.session.clone(),
                    generation: target.generation,
                },
                request: target.request.clone(),
                version: target.version,
                answer: intent.answer,
            })
            .map_err(|error| crate::controller::error_copy::user_facing_error_summary(&error))?;
        let correlated = handle.id().service == target.service && handle.id().sequence != 0;
        self.responses.retain(|response| response.target != *target);
        self.responses.push(Response {
            target: intent.target,
            request: handle.id().clone(),
            observed_at: cursor.clone(),
            removed: false,
            handle: Some(handle),
            terminal: false,
            blocked: true,
            status: if correlated {
                UiText::from_ref(crate::i18n::SessionsMessage::SessionExtensionPending)
            } else {
                UiText::from_ref(crate::i18n::SessionsMessage::SessionExtensionUnknown)
            },
        });
        Ok(())
    }

    pub(crate) fn record_snapshot_removals(
        &mut self,
        service: &ServiceId,
        workspace: &WorkspaceKey,
        snapshot: &BackendSnapshot,
        complete: bool,
    ) {
        for response in &mut self.responses {
            if response.removed
                || response.target.service != *service
                || response.target.session.workspace != *workspace
                || snapshot.cursor.service != *service
                || response.observed_at.service != *service
                || snapshot.cursor.revision < response.observed_at.revision
            {
                continue;
            }
            let current = snapshot
                .sessions
                .iter()
                .find(|session| session.key == response.target.session);
            let gone = match current {
                Some(session) => {
                    session.generation != Some(response.target.generation)
                        || session
                            .conversation
                            .pending_extension_request
                            .as_ref()
                            .map(|request| request.id.as_str())
                            != Some(response.target.request.as_str())
                        || session.extension_request_version != Some(response.target.version)
                }
                None => complete,
            };
            if gone {
                response.removed = true;
            }
        }
    }

    pub(crate) fn record_release(&mut self, cursor: &EventCursor, lease: &RuntimeLease) {
        for response in &mut self.responses {
            if !response.removed
                && response.target.service == cursor.service
                && response.observed_at.service == cursor.service
                && lease.service == cursor.service
                && response.target.session == lease.session
                && response.target.generation == lease.generation
                && cursor.revision >= response.observed_at.revision
            {
                response.removed = true;
            }
        }
    }

    pub(crate) fn reclaim_removed(&mut self) -> Vec<SessionKey> {
        let mut changed = Vec::new();
        self.responses.retain(|response| {
            let reclaimed = response.terminal && response.removed;
            if reclaimed {
                changed.push(response.target.session.clone());
            }
            !reclaimed
        });
        changed
    }
}

fn answer_matches(method: ExtensionMethod, answer: &ExtensionAnswer) -> bool {
    matches!(
        (method, answer),
        (_, ExtensionAnswer::Cancel)
            | (ExtensionMethod::Confirm, ExtensionAnswer::Confirm(_))
            | (
                ExtensionMethod::Select | ExtensionMethod::Input | ExtensionMethod::Editor,
                ExtensionAnswer::Text(_),
            )
    )
}

impl SessionController {
    pub fn respond_extension(&mut self, intent: ExtensionIntent) -> Result<(), String> {
        let client = &self.client;
        if client.closed || client.resync || client.subscription.is_none() {
            return Err("No connected extension response path is available.".into());
        }
        let canonical = self
            .workspace_state
            .snapshot
            .as_ref()
            .ok_or("Extension observation is unavailable")?;
        let snapshot = canonical
            .sessions
            .iter()
            .find(|snapshot| snapshot.key == intent.target.session)
            .ok_or("Extension session is no longer observed")?;
        self.extension_responses.admit(
            &client.backend,
            &canonical.cursor,
            &client.service,
            snapshot,
            intent,
        )
    }

    pub fn extension_view(&self, key: &SessionKey) -> Option<ExtensionView> {
        let client = &self.client;
        let snapshot = self
            .workspace_state
            .snapshot
            .as_ref()?
            .sessions
            .iter()
            .find(|snapshot| &snapshot.key == key)?;
        let request = snapshot.conversation.pending_extension_request.clone()?;
        let target = ExtensionTarget::from_snapshot(&client.service, snapshot)?;
        let ready = !client.closed && !client.resync && client.subscription.is_some();
        let response = self
            .extension_responses
            .responses
            .iter()
            .rev()
            .find(|response| response.target == target);
        let status = if snapshot.transition_prepared {
            UiText::from_ref(crate::i18n::SessionsMessage::SessionExtensionTransitionPending)
        } else if let Some(response) = response {
            response.status.clone()
        } else if ready {
            UiText::verbatim("")
        } else {
            UiText::from_ref(crate::i18n::SessionsMessage::SessionExtensionDisconnected)
        };
        let deadline_remaining_ms =
            snapshot
                .conversation
                .pending_extension_deadline
                .map(|deadline| {
                    deadline
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .try_into()
                        .unwrap_or(u64::MAX)
                });
        Some(ExtensionView {
            target,
            request,
            deadline_remaining_ms,
            enabled: ready
                && !snapshot.transition_prepared
                && response.is_none_or(|response| !response.blocked),
            status,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use morino_api::{BackendError, snapshots::OpeningSnapshot};
    use serde_json::Value;

    use super::*;
    use crate::controller::{
        input::drafts::composer::test_snapshot, sync::workspace::client::tests::CommandBackend,
    };

    fn fixture() -> (
        std::sync::Arc<CommandBackend>,
        SessionSnapshot,
        ExtensionTarget,
    ) {
        let backend = CommandBackend::new(8);
        let mut snapshot = test_snapshot(&backend.session("extension"));
        snapshot.generation = Some(1);
        snapshot.opening = Some(OpeningSnapshot {
            incarnation: 1,
            history_loading: false,
            history_error: None,
            source_revision: 0,
        });
        snapshot.extension_request_version =
            Some(ExtensionRequestVersion::new(NonZeroU64::new(3).unwrap()));
        snapshot.conversation.pending_extension_request = Some(ExtensionRequest {
            id: "question-1".into(),
            method: ExtensionMethod::Select,
            title: Some("Pick a range".into()),
            message: Some("Which range?".into()),
            options: vec!["small".into(), "large".into()],
            placeholder: None,
            prefill: None,
            timeout_ms: Some(30_000),
            raw: Value::Null,
        });
        let target = ExtensionTarget::from_snapshot(&backend.service, &snapshot).unwrap();
        (backend, snapshot, target)
    }

    #[test]
    fn original_response_custody_blocks_duplicate_and_retires_on_refusal() {
        let (backend, snapshot, target) = fixture();
        let cursor = EventCursor {
            service: backend.service.clone(),
            revision: 1,
        };
        let mut responses = ExtensionResponses::default();
        let intent = |submission, answer| ExtensionIntent {
            submission,
            target: target.clone(),
            answer,
        };
        responses
            .admit(
                &(backend.clone() as BackendHandle),
                &cursor,
                &backend.service,
                &snapshot,
                intent(1, ExtensionAnswer::Text("small".into())),
            )
            .unwrap();
        let request = backend.try_next().unwrap();
        assert!(matches!(
            request.payload,
            Command::RespondToExtension { ref request, version, .. }
                if request == "question-1" && version == target.version
        ));
        assert!(
            responses
                .admit(
                    &(backend.clone() as BackendHandle),
                    &cursor,
                    &backend.service,
                    &snapshot,
                    intent(2, ExtensionAnswer::Text("large".into())),
                )
                .is_err(),
            "a pending original blocks duplicate submission"
        );
        request
            .completion
            .complete(Err(BackendError::new(ErrorCode::Rejected, "expired")))
            .unwrap();
        assert_eq!(responses.tick(), vec![target.session.clone()]);
        assert!(!responses.responses[0].blocked);
        // Refused requests may be submitted again only by explicit user action.
        responses
            .admit(
                &(backend.clone() as BackendHandle),
                &cursor,
                &backend.service,
                &snapshot,
                intent(3, ExtensionAnswer::Text("large".into())),
            )
            .unwrap();
    }

    #[test]
    fn stale_version_or_wrong_answer_kind_refuses_before_command() {
        let (backend, snapshot, target) = fixture();
        let cursor = EventCursor {
            service: backend.service.clone(),
            revision: 1,
        };
        let mut responses = ExtensionResponses::default();
        let stale = ExtensionIntent {
            submission: 1,
            target: ExtensionTarget {
                version: ExtensionRequestVersion::new(NonZeroU64::new(2).unwrap()),
                ..target.clone()
            },
            answer: ExtensionAnswer::Text("small".into()),
        };
        assert!(
            responses
                .admit(
                    &(backend.clone() as BackendHandle),
                    &cursor,
                    &backend.service,
                    &snapshot,
                    stale
                )
                .is_err()
        );
        let wrong = ExtensionIntent {
            submission: 2,
            target,
            answer: ExtensionAnswer::Confirm(true),
        };
        assert!(
            responses
                .admit(
                    &(backend.clone() as BackendHandle),
                    &cursor,
                    &backend.service,
                    &snapshot,
                    wrong
                )
                .is_err()
        );
        assert!(backend.try_next().is_none());
    }

    #[test]
    fn terminal_responses_reclaim_on_snapshot_removal_or_release_only_after_settlement() {
        let (backend, snapshot, target) = fixture();
        let cursor = EventCursor {
            service: backend.service.clone(),
            revision: 5,
        };
        let mut responses = ExtensionResponses::default();
        responses
            .admit(
                &(backend.clone() as BackendHandle),
                &cursor,
                &backend.service,
                &snapshot,
                ExtensionIntent {
                    submission: 1,
                    target: target.clone(),
                    answer: ExtensionAnswer::Text("small".into()),
                },
            )
            .unwrap();
        let request = backend.try_next().unwrap();

        let mut cleared = snapshot.clone();
        cleared.conversation.pending_extension_request = None;
        let stale_backend = BackendSnapshot {
            cursor: EventCursor {
                service: backend.service.clone(),
                revision: 4,
            },
            registry: Default::default(),
            sessions: vec![std::sync::Arc::new(cleared.clone())],
            terminal_agents: Vec::new(),
            queue_recoveries: Vec::new(),
        };
        responses.record_snapshot_removals(
            &backend.service,
            &target.session.workspace,
            &stale_backend,
            true,
        );
        assert!(!responses.responses[0].removed);

        let removed_backend = BackendSnapshot {
            cursor: EventCursor {
                service: backend.service.clone(),
                revision: 6,
            },
            ..stale_backend
        };
        responses.record_snapshot_removals(
            &backend.service,
            &target.session.workspace,
            &removed_backend,
            true,
        );
        assert!(responses.responses[0].removed);
        assert!(responses.reclaim_removed().is_empty());
        assert!(!responses.is_empty());

        request
            .completion
            .complete(Ok(CommandResult::Applied { revision: 1 }))
            .unwrap();
        assert_eq!(responses.tick(), vec![target.session.clone()]);
        assert_eq!(responses.reclaim_removed(), vec![target.session.clone()]);
        assert!(responses.is_empty());

        // SessionReleased also marks removal and reclaims after settlement.
        responses
            .admit(
                &(backend.clone() as BackendHandle),
                &EventCursor {
                    service: backend.service.clone(),
                    revision: 7,
                },
                &backend.service,
                &snapshot,
                ExtensionIntent {
                    submission: 2,
                    target: target.clone(),
                    answer: ExtensionAnswer::Cancel,
                },
            )
            .unwrap();
        let request = backend.try_next().unwrap();
        let lease = RuntimeLease {
            service: backend.service.clone(),
            session: target.session.clone(),
            generation: target.generation,
        };
        responses.record_release(
            &EventCursor {
                service: backend.service.clone(),
                revision: 6,
            },
            &lease,
        );
        assert!(!responses.responses[0].removed);
        responses.record_release(
            &EventCursor {
                service: backend.service.clone(),
                revision: 8,
            },
            &lease,
        );
        assert!(responses.responses[0].removed);
        request
            .completion
            .complete(Ok(CommandResult::Applied { revision: 2 }))
            .unwrap();
        responses.tick();
        assert_eq!(responses.reclaim_removed(), vec![target.session]);
        assert!(responses.is_empty());
    }
}
