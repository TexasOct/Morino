//! Original observers and saved-open requests for process attachment.
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_api::{
    BackendError, Command, CommandResult, ErrorCode,
    events::BackendEvent,
    identity::{RequestId, RuntimeLease, ServiceId, SessionKey},
    requests::RetainedOutcome,
};

use super::super::feedback_error;
use crate::REQUEST_CAPACITY;
use crate::backend::{LocalBackendWorker, queue::completion::CommandCompletion};
use crate::domain::SessionId;
use crate::sessions::service::ExecutionFeedback;

pub(in crate::backend) struct PendingRuntimeIntent {
    key: SessionKey,
    opening: Option<(u64, u64)>,
    owner: crate::sessions::resource::RetainedOwner,
    attempt: Option<u64>,
    starting_published: bool,
    failure_published: bool,
    diagnostic_published: bool,
    observers: Vec<RuntimeIntentObserver>,
}

#[derive(Clone)]
enum RuntimeCompletion {
    Command(CommandCompletion),
    Reserved(std::sync::mpsc::Sender<Result<RuntimeLease, BackendError>>),
    /// An attachment with no client receipt: saved opens that need a live
    /// session and sessions created for agents that discover settings only
    /// after connecting.
    Background(SessionKey),
}

impl RuntimeCompletion {
    fn id(&self) -> Option<&RequestId> {
        match self {
            Self::Command(completion) => Some(completion.id()),
            Self::Reserved(_) | Self::Background(_) => None,
        }
    }

    fn mark_no_effect(&self) {
        if let Self::Command(completion) = self {
            completion.mark_no_effect();
        }
    }
}

struct RuntimeIntentObserver {
    completion: RuntimeCompletion,
    continuation: RuntimeContinuation,
    deadline: Option<std::time::Instant>,
}

enum RuntimeContinuation {
    Connect,
    /// A freshly created session has no native history to adopt; attach it
    /// without waiting for saved-history reads that require this runtime.
    ConnectFresh,
    Reserved,
    Rename {
        name: String,
        expected_service: ServiceId,
        expected_opening_incarnation: u64,
    },
    DiscoverCommands,
}

impl RuntimeContinuation {
    fn requires_reads(&self) -> bool {
        matches!(self, Self::Rename { .. } | Self::Reserved)
    }
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn retire_runtime_intents(&mut self) {
        let slots = std::mem::take(&mut self.state.sessions.runtime_intents);
        for slot in slots.into_values() {
            for observer in slot.observers {
                self.finish_runtime_completion(
                    observer.completion,
                    Err(crate::backend::lifecycle::closed()),
                );
            }
        }
    }
    pub(in crate::backend) fn pending_runtime_intent_outcome(
        &self,
        request: &RequestId,
    ) -> Option<RetainedOutcome> {
        self.state
            .sessions
            .runtime_intents
            .values()
            .any(|slot| {
                slot.observers
                    .iter()
                    .any(|o| o.completion.id() == Some(request))
            })
            .then_some(RetainedOutcome::Pending(
                octarium_api::requests::RequestPhase::Executing,
            ))
    }

    #[cfg(test)]
    pub(in crate::backend) fn expire_rename_observer(&mut self, request: &RequestId) {
        let observer = self
            .state
            .sessions
            .runtime_intents
            .values_mut()
            .flat_map(|slot| &mut slot.observers)
            .find(|observer| {
                observer.completion.id() == Some(request)
                    && matches!(observer.continuation, RuntimeContinuation::Rename { .. })
            })
            .expect("retained rename observer");
        observer.deadline = Some(std::time::Instant::now());
    }

    pub(in crate::backend) fn admit_runtime_intent(
        &mut self,
        key: SessionKey,
        completion: CommandCompletion,
    ) {
        if let crate::backend::lifecycle::admission::AdmissionPolicyDecision::Reject(error) = self
            .classify_operation_admission(
                &key,
                crate::backend::lifecycle::admission::SessionOperationKind::EnsureSessionRuntime,
            )
            && error.code == ErrorCode::Denied
        {
            completion.mark_no_effect();
            self.finish_runtime_completion(RuntimeCompletion::Command(completion), Err(error));
            return;
        }
        self.state
            .services
            .runtime
            .reset_recovery_budget(&key.session);
        self.admit_runtime_continuation(key, completion, RuntimeContinuation::Connect);
    }

    pub(in crate::backend) fn admit_saved_open_restore(&mut self, key: &SessionKey) {
        let runtime = &self.state.services.runtime;
        if runtime.retirement_started() {
            return;
        }
        let has_native = runtime.native_session_id(&key.session).is_some();
        if has_native && !runtime.agent_catalog().resume_saved_on_open(&key.session) {
            return;
        }
        if !has_native && !self.profile_requires_session_settings(&key.session) {
            return;
        }
        // A session without a native conversation has no history to adopt; a
        // saved native conversation must still finish its history reads first.
        self.admit_background_connect(key, !has_native);
    }

    /// Creating a session for an agent whose settings only exist after a live
    /// session is already an explicit request to use that agent. Attach without
    /// a separate Connect action so the composer never asks for it.
    pub(in crate::backend) fn admit_created_session_connect(&mut self, key: &SessionKey) {
        if self.state.services.runtime.retirement_started()
            || !self.profile_requires_session_settings(&key.session)
        {
            return;
        }
        self.admit_background_connect(key, true);
    }

    fn profile_requires_session_settings(&self, id: &SessionId) -> bool {
        self.state
            .services
            .runtime
            .session_profile(id)
            .is_some_and(|profile| {
                profile.settings_discovery() == octarium_agent_protocol::SettingsDiscovery::Session
            })
    }

    fn admit_background_connect(&mut self, key: &SessionKey, fresh: bool) {
        self.admit_runtime_observer(
            key.clone(),
            RuntimeIntentObserver {
                completion: RuntimeCompletion::Background(key.clone()),
                continuation: if fresh {
                    RuntimeContinuation::ConnectFresh
                } else {
                    RuntimeContinuation::Connect
                },
                deadline: None,
            },
        );
    }

    pub(in crate::backend) fn admit_command_discovery_intent(
        &mut self,
        key: SessionKey,
        completion: CommandCompletion,
    ) {
        self.admit_runtime_continuation(key, completion, RuntimeContinuation::DiscoverCommands);
    }

    pub(in crate::backend) fn validate_rename_capture(
        &self,
        command: &Command,
    ) -> Result<(), BackendError> {
        let Command::RenameSession {
            session,
            expected_service,
            expected_opening_incarnation,
            ..
        } = command
        else {
            return Ok(());
        };
        self.inner
            .identity
            .service
            .validate_service(expected_service)?;
        self.validate_session(session)?;
        if !self.state.sessions.contains(&session.session)
            || !self.state.services.runtime.is_open(&session.session)
        {
            return Err(BackendError::new(ErrorCode::NotOpen, "session is not open"));
        }
        if self
            .state
            .sessions
            .opening
            .snapshot(&session.session)
            .is_none_or(|opening| opening.incarnation != *expected_opening_incarnation)
        {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "opening incarnation changed",
            ));
        }
        Ok(())
    }

    pub(in crate::backend) fn admit_rename(
        &mut self,
        key: SessionKey,
        name: String,
        expected_service: ServiceId,
        expected_opening_incarnation: u64,
        completion: CommandCompletion,
    ) {
        let name = name.trim().to_owned();
        let preflight = (|| {
            self.validate_session(&key)?;
            if !self.state.sessions.contains(&key.session)
                || !self.state.services.runtime.is_open(&key.session)
            {
                return Err(BackendError::new(ErrorCode::NotOpen, "session is not open"));
            }
            if self.state.interaction.renames.contains_key(&key.session) {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "native rename is pending",
                ));
            }
            if name.is_empty() {
                return Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "session name is empty",
                ));
            }
            if self.prompt_prepared(&key) {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "session is prepared for release",
                ));
            }
            match self
                .state
                .services
                .runtime
                .runtime_intent_guard(&key.session)
            {
                Ok(()) | Err(ExecutionFeedback::Starting) => {}
                Err(error) => return Err(feedback_error(&key, error)),
            }
            self.state
                .services
                .runtime
                .validate_intent(
                    &key.session,
                    &octarium_agent_protocol::SessionIntent::RenameSession {
                        name: Some(name.clone()),
                    },
                )
                .map_err(|error| feedback_error(&key, error.into()))?;
            Ok(())
        })();
        if let Err(error) = preflight {
            completion.mark_no_effect();
            self.finish_runtime_intent_observer(completion, Err(error));
            return;
        }
        self.admit_runtime_continuation(
            key,
            completion,
            RuntimeContinuation::Rename {
                name,
                expected_service,
                expected_opening_incarnation,
            },
        );
    }

    fn admit_runtime_continuation(
        &mut self,
        key: SessionKey,
        completion: CommandCompletion,
        continuation: RuntimeContinuation,
    ) {
        let deadline = match continuation {
            RuntimeContinuation::Connect | RuntimeContinuation::ConnectFresh => None,
            RuntimeContinuation::Reserved => {
                unreachable!("private reserved admission owns its deadline")
            }
            RuntimeContinuation::Rename { .. } => {
                Some(std::time::Instant::now() + crate::sessions::service::START_TIMEOUT)
            }
            RuntimeContinuation::DiscoverCommands => Some(
                std::time::Instant::now()
                    + crate::sessions::service::START_TIMEOUT
                    + std::time::Duration::from_secs(10),
            ),
        };
        self.admit_runtime_observer(
            key,
            RuntimeIntentObserver {
                completion: RuntimeCompletion::Command(completion),
                continuation,
                deadline,
            },
        );
    }

    pub(in crate::backend) fn admit_reserved_runtime_intent(
        &mut self,
        key: SessionKey,
        deadline: std::time::Instant,
        completion: std::sync::mpsc::Sender<Result<RuntimeLease, BackendError>>,
    ) {
        self.admit_runtime_observer(
            key,
            RuntimeIntentObserver {
                completion: RuntimeCompletion::Reserved(completion),
                continuation: RuntimeContinuation::Reserved,
                deadline: Some(deadline),
            },
        );
    }

    fn finish_runtime_completion(
        &mut self,
        completion: RuntimeCompletion,
        result: Result<CommandResult, BackendError>,
    ) {
        match completion {
            RuntimeCompletion::Command(completion) => {
                self.finish_runtime_intent_observer(completion, result)
            }
            RuntimeCompletion::Reserved(completion) => {
                let result = result.and_then(|result| match result {
                    CommandResult::RuntimeAttached { lease } => Ok(lease),
                    _ => Err(BackendError::new(
                        ErrorCode::WorkerFailed,
                        "reserved startup returned no exact lease",
                    )),
                });
                let _ = completion.send(result);
            }
            RuntimeCompletion::Background(key) => {
                // Native startup failures already publish Crashed and a diagnostic.
                // Admission refusals (e.g. full capacity) do not change the open receipt.
                if let Err(error) = result
                    && !matches!(
                        error.code,
                        ErrorCode::WorkerFailed | ErrorCode::Closed | ErrorCode::Cancelled
                    )
                    && !self.prompt_prepared(&key)
                {
                    let _ = self.inner.hub.publish(|_| BackendEvent::Diagnostic {
                        resource: octarium_api::identity::ResourceKey::Session(key),
                        error,
                    });
                }
            }
        }
    }

    pub(in crate::backend) fn cancel_reserved_runtime_intent(
        &mut self,
        key: &SessionKey,
        owner: &crate::sessions::resource::RetainedOwner,
        error: &BackendError,
    ) {
        if self
            .state
            .sessions
            .runtime_intents
            .get(&key.session)
            .is_some_and(|slot| slot.key == *key && slot.owner.same_owner(owner))
            && let Some(slot) = self.state.sessions.runtime_intents.remove(&key.session)
        {
            for observer in slot.observers {
                self.finish_runtime_completion(observer.completion, Err(error.clone()));
            }
        }
    }

    fn admit_runtime_observer(&mut self, key: SessionKey, observer: RuntimeIntentObserver) {
        let reserved = matches!(observer.continuation, RuntimeContinuation::Reserved);
        if (!reserved && self.reserved_start_pending(&key.session))
            || (reserved
                && self
                    .state
                    .sessions
                    .runtime_intents
                    .contains_key(&key.session))
        {
            observer.completion.mark_no_effect();
            self.finish_runtime_completion(
                observer.completion,
                Err(BackendError::new(
                    ErrorCode::Busy,
                    "reserved startup cannot share an attachment intent",
                )),
            );
            return;
        }
        let completion = &observer.completion;
        if let Err(error) = self.validate_session(&key) {
            completion.mark_no_effect();
            self.finish_runtime_completion(observer.completion, Err(error));
            return;
        }
        if !self.inner.identity.capabilities.sessions {
            completion.mark_no_effect();
            self.finish_runtime_completion(
                observer.completion,
                Err(BackendError::new(
                    ErrorCode::Unsupported,
                    "sessions capability is unavailable",
                )),
            );
            return;
        }
        self.advance_runtime_intents();
        let Some(resource) = self.state.sessions.get(&key.session) else {
            completion.mark_no_effect();
            self.finish_runtime_completion(
                observer.completion,
                Err(BackendError::new(ErrorCode::NotOpen, "session is not open")),
            );
            return;
        };
        let owner = resource.retained_owner();
        let count: usize = self
            .state
            .sessions
            .runtime_intents
            .values()
            .map(|s| s.observers.len())
            .sum();
        if count >= REQUEST_CAPACITY {
            completion.mark_no_effect();
            self.finish_runtime_completion(
                observer.completion,
                Err(BackendError::new(
                    ErrorCode::QueueFull,
                    "runtime intent observers are full",
                )),
            );
            return;
        }
        self.lock_draft_agent(&key);
        let opening = self.prompt_opening_guard(&key.session);
        self.state
            .sessions
            .runtime_intents
            .entry(key.session.clone())
            .or_insert_with(|| PendingRuntimeIntent {
                key,
                opening,
                owner,
                attempt: None,
                observers: Vec::new(),
                starting_published: false,
                failure_published: false,
                diagnostic_published: false,
            })
            .observers
            .push(observer);
        self.advance_runtime_intents();
    }

    pub(in crate::backend) fn advance_runtime_intents(&mut self) {
        let ids: Vec<_> = self
            .state
            .sessions
            .runtime_intents
            .keys()
            .cloned()
            .collect();
        for id in ids {
            let now = std::time::Instant::now();
            let mut expired = Vec::new();
            self.state
                .sessions
                .runtime_intents
                .get_mut(&id)
                .expect("pending intent")
                .observers
                .retain_mut(|observer| {
                    if observer.deadline.is_some_and(|deadline| now >= deadline) {
                        expired.push((
                            observer.completion.clone(),
                            matches!(observer.continuation, RuntimeContinuation::DiscoverCommands),
                        ));
                        false
                    } else {
                        true
                    }
                });
            for (completion, discovery) in expired {
                self.finish_runtime_completion(
                    completion,
                    Err(BackendError::new(
                        ErrorCode::DeadlineExceeded,
                        if discovery {
                            "command discovery startup deadline exceeded"
                        } else {
                            "runtime continuation startup deadline exceeded"
                        },
                    )),
                );
            }
            if self.state.sessions.runtime_intents[&id]
                .observers
                .is_empty()
            {
                self.state.sessions.runtime_intents.remove(&id);
                continue;
            }
            let key = self.state.sessions.runtime_intents[&id].key.clone();
            // Rename needs the full prompt-read gate. Explicit attachment and
            // command discovery only need startup selection reads when dormant;
            // an attached discovery is independent of failed history/settings.
            let rename_reads = self
                .validate_session(&key)
                .and_then(|()| self.prompt_reads_ready(&key));
            if let Err(error) = &rename_reads {
                let mut failed = Vec::new();
                self.state
                    .sessions
                    .runtime_intents
                    .get_mut(&id)
                    .expect("pending intent")
                    .observers
                    .retain_mut(|observer| {
                        if observer.continuation.requires_reads() {
                            failed.push(observer.completion.clone());
                            false
                        } else {
                            true
                        }
                    });
                for completion in failed {
                    self.finish_runtime_completion(completion, Err(error.clone()));
                }
            }
            let rename_ready = matches!(rename_reads, Ok(true));
            if self.state.sessions.runtime_intents[&id]
                .observers
                .is_empty()
            {
                self.state.sessions.runtime_intents.remove(&id);
                continue;
            }
            let allow_start = rename_ready
                || self.state.sessions.runtime_intents[&id]
                    .observers
                    .iter()
                    .any(|observer| !observer.continuation.requires_reads());
            let result = self.advance_runtime_intent(&id, &key, allow_start);
            if let Some(result) = result {
                let observers = std::mem::take(
                    &mut self
                        .state
                        .sessions
                        .runtime_intents
                        .get_mut(&id)
                        .expect("pending intent")
                        .observers,
                );
                for observer in observers {
                    if !rename_ready && observer.continuation.requires_reads() && result.is_ok() {
                        self.state
                            .sessions
                            .runtime_intents
                            .get_mut(&id)
                            .expect("pending intent")
                            .observers
                            .push(observer);
                        continue;
                    }
                    if matches!(observer.continuation, RuntimeContinuation::DiscoverCommands)
                        && let RuntimeCompletion::Command(completion) = &observer.completion
                        && let Ok(CommandResult::RuntimeAttached { lease }) = &result
                    {
                        self.admit_attached_command_discovery(
                            lease.clone(),
                            observer.deadline.expect("discovery deadline"),
                            completion.clone(),
                        );
                        continue;
                    }
                    if let (
                        RuntimeContinuation::Rename {
                            name,
                            expected_service,
                            expected_opening_incarnation,
                        },
                        Ok(CommandResult::RuntimeAttached { lease }),
                    ) = (&observer.continuation, &result)
                        && let RuntimeCompletion::Command(completion) = &observer.completion
                    {
                        let dispatched = self
                            .queue_mutation_guard(&Command::RenameSession {
                                session: key.clone(),
                                name: name.clone(),
                                expected_service: expected_service.clone(),
                                expected_opening_incarnation: *expected_opening_incarnation,
                            })
                            .and_then(|()| {
                                self.dispatch_rename(
                                    lease.clone(),
                                    name.clone(),
                                    observer.deadline.expect("rename deadline"),
                                    completion.clone(),
                                )
                            });
                        if let Err(error) = dispatched {
                            observer.completion.mark_no_effect();
                            self.finish_runtime_completion(observer.completion, Err(error));
                        }
                        continue;
                    }
                    let result = result.clone();
                    self.finish_runtime_completion(observer.completion, result);
                }
                if self.state.sessions.runtime_intents[&id]
                    .observers
                    .is_empty()
                {
                    self.state.sessions.runtime_intents.remove(&id);
                }
            }
        }
    }

    fn advance_runtime_intent(
        &mut self,
        id: &SessionId,
        key: &SessionKey,
        allow_start: bool,
    ) -> Option<Result<CommandResult, BackendError>> {
        if let Err(error) = self.validate_session(key) {
            return Some(Err(error));
        }
        if !self.state.sessions.contains(id) || !self.state.services.runtime.is_open(id) {
            return Some(Err(BackendError::new(
                ErrorCode::NotOpen,
                "session is not open",
            )));
        }
        if self.prompt_prepared(key) {
            return Some(Err(BackendError::new(
                ErrorCode::Busy,
                "session is prepared for release",
            )));
        }
        let waiting_for_prompt = match self.state.services.runtime.runtime_intent_guard(id) {
            Ok(()) => false,
            Err(ExecutionFeedback::Starting) => true,
            Err(feedback) => return Some(Err(feedback_error(key, feedback))),
        };
        // The catalog fence protects selection capture. Canonical attachment
        // starts a new settings context without replacing this open owner.
        if self.state.sessions.runtime_intents[id].attempt.is_none()
            && self.prompt_opening_guard(id) != self.state.sessions.runtime_intents[id].opening
        {
            return Some(Err(BackendError::new(
                ErrorCode::StaleRevision,
                "opening incarnation changed",
            )));
        }
        if !self.state.sessions.runtime_intents[id]
            .owner
            .same_owner(&self.state.sessions.sessions[id].retained_owner())
        {
            return Some(Err(BackendError::new(
                ErrorCode::StaleRevision,
                "canonical session owner changed",
            )));
        }
        if let Some(expected) = self.state.sessions.runtime_intents[id].attempt {
            if self
                .state
                .services
                .runtime
                .start_attempt(id)
                .is_none_or(|a| a.identity != expected)
            {
                return Some(Err(BackendError::new(
                    ErrorCode::Cancelled,
                    "startup attempt replaced",
                )));
            }
            let attempt = self
                .state
                .services
                .runtime
                .start_attempt(id)
                .expect("validated attempt");
            if attempt.terminal.is_none()
                && attempt.worker_token.is_some()
                && attempt.worker_token != self.state.services.runtime.start_reservation(id)
            {
                return Some(Err(BackendError::new(
                    ErrorCode::Cancelled,
                    "startup reservation retired",
                )));
            }
        }
        if waiting_for_prompt {
            return None;
        }
        let failed_attempt = self.state.sessions.runtime_intents[id].attempt.is_some()
            && self
                .state
                .services
                .runtime
                .start_attempt(id)
                .is_some_and(|a| matches!(a.terminal, Some(Err(_))));
        if !failed_attempt
            && self.state.services.runtime.start_reservation(id).is_some()
            && !self.state.sessions.runtime_intents[id].starting_published
        {
            self.state
                .sessions
                .sessions
                .get_mut(id)
                .expect("retained session")
                .set_runtime_state(crate::domain::RuntimeState::Starting);
            self.invalidate_opening_transition(id);
            match self.publish_session(id) {
                Ok(()) => {
                    self.state
                        .sessions
                        .runtime_intents
                        .get_mut(id)
                        .expect("pending intent")
                        .starting_published = true
                }
                Err(error) if error.code == ErrorCode::Busy => return None,
                Err(error) => return Some(Err(error)),
            }
        }
        if !failed_attempt && let Some(lease) = self.state.services.runtime.lease(id) {
            if self.state.sessions.runtime_intents[id].attempt.is_some()
                && self
                    .state
                    .services
                    .runtime
                    .start_attempt(id)
                    .is_none_or(|a| a.terminal != Some(Ok(lease.generation)))
            {
                if self
                    .state
                    .services
                    .runtime
                    .start_attempt(id)
                    .is_some_and(|a| a.terminal.is_some())
                {
                    return Some(Err(BackendError::new(
                        ErrorCode::StaleGeneration,
                        "attached generation differs from startup receipt",
                    )));
                }
                return None;
            }
            if self.state.sessions.sessions[id].runtime_generation() == Some(lease.generation) {
                return Some(Ok(CommandResult::RuntimeAttached { lease }));
            }
            if self.state.sessions.sessions[id]
                .runtime_generation()
                .is_some()
            {
                return Some(Err(BackendError::new(
                    ErrorCode::StaleGeneration,
                    "canonical runtime generation changed",
                )));
            }
            return None;
        }
        if let Some(expected) = self.state.sessions.runtime_intents[id].attempt {
            let Some(attempt) = self.state.services.runtime.start_attempt(id) else {
                return Some(Err(BackendError::new(
                    ErrorCode::Cancelled,
                    "startup ownership ended",
                )));
            };
            if attempt.identity != expected {
                return Some(Err(BackendError::new(
                    ErrorCode::Cancelled,
                    "startup attempt replaced",
                )));
            }
            if matches!(attempt.terminal, Some(Ok(_))) {
                return Some(Err(BackendError::new(
                    ErrorCode::NotRunning,
                    "attached startup runtime ownership ended",
                )));
            }
            if let Some(Err(failure)) = &attempt.terminal {
                use crate::sessions::service::StartAttemptFailure;
                let message = match failure {
                    StartAttemptFailure::Retired => {
                        return Some(Err(BackendError::new(
                            ErrorCode::Cancelled,
                            "runtime startup intent retired",
                        )));
                    }
                    StartAttemptFailure::Refused(feedback) => {
                        return Some(Err(feedback_error(key, feedback.clone())));
                    }
                    StartAttemptFailure::Failed(message) => message,
                };
                let message = message.clone();
                if !self.state.sessions.runtime_intents[id].failure_published {
                    self.state
                        .sessions
                        .sessions
                        .get_mut(id)
                        .expect("retained session")
                        .set_runtime_state(crate::domain::RuntimeState::Crashed {
                            reason: message.clone(),
                        });
                    match self.publish_session(id) {
                        Ok(()) => {
                            self.state
                                .sessions
                                .runtime_intents
                                .get_mut(id)
                                .expect("pending intent")
                                .failure_published = true
                        }
                        Err(error) if error.code == ErrorCode::Busy => return None,
                        Err(mut error) => {
                            error.detail =
                                format!("{}; native startup failed: {message}", error.detail);
                            return Some(Err(error));
                        }
                    }
                }
                if !self.state.sessions.runtime_intents[id].diagnostic_published {
                    let error = BackendError::new(ErrorCode::WorkerFailed, message.clone());
                    match self.inner.hub.publish(|_| {
                        octarium_api::events::BackendEvent::Diagnostic {
                            resource: octarium_api::identity::ResourceKey::Session(key.clone()),
                            error,
                        }
                    }) {
                        Ok(_) => {
                            self.state
                                .sessions
                                .runtime_intents
                                .get_mut(id)
                                .expect("pending intent")
                                .diagnostic_published = true
                        }
                        Err(error) if error.code == ErrorCode::Busy => return None,
                        Err(mut error) => {
                            error.detail =
                                format!("{}; native startup failed: {message}", error.detail);
                            return Some(Err(error));
                        }
                    }
                }
                return Some(Err(BackendError::new(
                    ErrorCode::WorkerFailed,
                    message.clone(),
                )));
            }
            return None;
        }
        if !allow_start {
            return None;
        }
        let fresh_connect = self.state.sessions.runtime_intents[id]
            .observers
            .iter()
            .all(|observer| matches!(observer.continuation, RuntimeContinuation::ConnectFresh));
        if !fresh_connect {
            match self.runtime_intent_reads_ready(key) {
                Ok(false) => return None,
                Err(error) => return Some(Err(error)),
                Ok(true) => {}
            }
        }
        if self.state.sessions.runtime_intents[id]
            .observers
            .iter()
            .any(|observer| matches!(observer.continuation, RuntimeContinuation::Reserved))
            && let Err(error) = self.validate_reserved_start_selection(key)
        {
            return Some(Err(error));
        }
        if !fresh_connect {
            match self.prepare_cold_runtime(key) {
                Ok(false) => return None,
                Err(error) if error.code == ErrorCode::Busy => return None,
                Err(error) => return Some(Err(error)),
                Ok(true) => {}
            }
        }
        let selection = self.startup_selection(id);
        let prior = self
            .state
            .services
            .runtime
            .start_attempt(id)
            .map(|a| (a.identity, a.terminal.is_none()));
        let result = self.state.services.runtime.ensure_runtime(id, selection);
        if let Some(attempt) = self.state.services.runtime.start_attempt(id)
            && prior.is_none_or(|(identity, unfinished)| identity != attempt.identity || unfinished)
        {
            self.state
                .sessions
                .runtime_intents
                .get_mut(id)
                .expect("pending intent")
                .attempt = Some(attempt.identity);
        }
        match result {
            // An admitted first Prompt owns authorization until its reads settle.
            // Join its startup after authorization instead of terminating this observer.
            Err(ExecutionFeedback::Starting) => None,
            Ok(_) => self.advance_runtime_intent(id, key, allow_start),
            Err(ExecutionFeedback::Busy)
                if self.state.sessions.runtime_intents[id].attempt.is_some() =>
            {
                None
            }
            Err(ExecutionFeedback::StartFailed(_))
                if self.state.sessions.runtime_intents[id].attempt.is_some() =>
            {
                self.advance_runtime_intent(id, key, allow_start)
            }
            Err(ExecutionFeedback::StartFailed(message)) => {
                Some(Err(BackendError::new(ErrorCode::WorkerFailed, message)))
            }
            Err(error) => Some(Err(feedback_error(key, error))),
        }
    }
}
