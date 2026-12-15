//! Deferred and retained prompt delivery, including its input and image policy.

use std::sync::TryLockError;

use octarium_agent_protocol::{PromptDelivery, SessionIntent};
use octarium_api::identity::RuntimeLease;
use octarium_domain::session::presentation::ComposerMode;

use super::{
    ExecutionFeedback, MAX_START_RETRIES, PromptFailure, RetiringStart, RuntimeAdapter,
    RuntimeService, StartAttemptFailure,
};
use crate::{
    domain::SessionId,
    runtime::{
        RuntimeStatus,
        host::{AcceptedPrompt, DeferredIntent, PromptReceipt},
    },
};

impl<A: RuntimeAdapter + 'static> RuntimeService<A> {
    /// Deferred prompt intent, if the session holds one.
    pub fn deferred_prompt(&self, id: &SessionId) -> Option<PromptReceipt> {
        let pending = self.sessions.get(id)?.host.pending_prompt.as_ref()?;
        let DeferredIntent::Prompt {
            text,
            images,
            queue,
            mode,
        } = &pending.intent;
        Some(PromptReceipt {
            version: pending.version,
            text: text.clone(),
            images: images.clone(),
            queue: *queue,
            mode: *mode,
            request_id: None,
        })
    }

    /// Defers an unsent prompt until a generation attaches. Identical resubmits
    /// reuse the pending version; a changed submission bumps it.
    pub fn defer_prompt(&mut self, id: &SessionId, text: String, queue: bool, mode: ComposerMode) {
        self.defer_prompt_with_images(id, text, Vec::new(), queue, mode);
    }

    pub fn defer_prompt_with_images(
        &mut self,
        id: &SessionId,
        text: String,
        images: Vec<octarium_domain::session::PromptImage>,
        queue: bool,
        mode: ComposerMode,
    ) {
        self.revoke_reserved_prompt(id);
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.host.defer(DeferredIntent::Prompt {
                text,
                images,
                queue,
                mode,
            });
            owned.prompt_ready = owned.host.pending_prompt.as_ref().map(|p| p.version);
        }
    }

    /// Retain the intent behind Backend's opening/source validation.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_prompt(&mut self, id: &SessionId, text: String, queue: bool, mode: ComposerMode) {
        self.hold_prompt_with_images(id, text, Vec::new(), queue, mode);
    }

    pub fn hold_prompt_with_images(
        &mut self,
        id: &SessionId,
        text: String,
        images: Vec<octarium_domain::session::PromptImage>,
        queue: bool,
        mode: ComposerMode,
    ) {
        let was_pending = self.deferred_prompt(id).is_some();
        self.defer_prompt_with_images(id, text, images, queue, mode);
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.prompt_ready = None;
            if !was_pending && owned.host.start_token.is_none() && owned.generation.is_none() {
                // A different command's contended attempt owns no worker yet.
                // Discard its pre-read selection before first-prompt eligibility.
                owned.startup_selection = None;
                owned.host.start_retry = None;
            }
        }
    }

    /// Authorize only the currently retained version after matching reads settle.
    pub fn authorize_prompt(&mut self, id: &SessionId, version: u64) {
        if let Some(owned) = self.sessions.get_mut(id)
            && owned
                .host
                .pending_prompt
                .as_ref()
                .is_some_and(|p| p.version == version)
        {
            owned.prompt_ready = Some(version);
        }
    }

    pub fn set_prompt_input_policy(
        &mut self,
        id: &SessionId,
        generation: Option<u64>,
        input: Option<octarium_domain::session::prompt::PromptInputPolicy>,
        settings_ready: bool,
    ) {
        if let Some(owned) = self.sessions.get_mut(id) {
            let generation = generation.filter(|generation| Some(*generation) == owned.generation);
            owned.prompt_settings_ready = generation.filter(|_| settings_ready);
            owned.prompt_input = generation.zip(input);
        }
    }

    /// Runtime attachment may progress while Backend projects its ready inputs.
    pub fn pause_prompt_delivery(&mut self, paused: bool) {
        self.prompt_delivery_paused = paused;
    }

    /// Records whether the conversation reducer reports active work. Idle
    /// release is suppressed while it holds.
    pub fn set_active_work(&mut self, id: &SessionId, active: bool) {
        if let Some(owned) = self.sessions.get_mut(id) {
            let was_active = owned.has_active_work;
            owned.has_active_work = active;
            if active {
                owned.host.idle_since = None;
            } else if was_active && owned.generation.is_some() {
                owned.recovery_attempts = 0;
                owned.recovery_exhausted = false;
            }
        }
    }

    /// Delivers the currently-deferred prompt intent through the bounded runtime
    /// seam, if one is pending. On acceptance the intent is cleared and the
    /// matching receipt is recorded; on a transient refusal the intent is kept
    /// for a later retry, and a hard refusal records feedback and clears it so a
    /// failed command is never automatically replayed.
    pub fn flush_deferred_prompt(&mut self, id: &SessionId) {
        if self.release_in_flight(id) {
            return;
        }
        let Some(owned) = self.sessions.get(id) else {
            return;
        };
        if !owned.close_open
            || self.prompt_delivery_paused
            || owned.host.queue_control_deadline.is_some()
            || owned
                .host
                .pending_prompt
                .as_ref()
                .is_some_and(|p| owned.prompt_ready != Some(p.version))
            || self.history_pending(id)
            || owned.host.start_token.is_some()
            || owned.host.quarantined.is_some()
            || self.retiring_starts.contains_key(id)
            || owned.generation.is_none()
            || owned.native_identity.is_none()
        {
            return;
        }
        let Some((text, images, queue, mode)) = self.deferred_prompt_intent(id) else {
            return;
        };
        let input = owned
            .prompt_input
            .filter(|(generation, _)| Some(*generation) == owned.generation)
            .map(|(_, input)| input);
        let session_discovery = self.session_profile(id).is_some_and(|profile| {
            profile.settings_discovery() == octarium_agent_protocol::SettingsDiscovery::Session
        });
        if session_discovery && (input.is_none() || owned.prompt_settings_ready != owned.generation)
        {
            // Startup authorization is not input-discovery authorization. Wait
            // without spending transport retries or touching the original slot.
            return;
        }
        if let Some(input) = input
            && let Err(error) = input.validate(&text, &images)
        {
            let owned = self.sessions.get_mut(id).expect("retained prompt");
            let pending = owned.host.pending_prompt.take().expect("retained prompt");
            owned.prompt_ready = None;
            owned.prompt_failure = Some((pending.version, PromptFailure::Input(error)));
            return;
        }
        let command = SessionIntent::Prompt {
            // Canonical delivery is product policy; adapters need not repeat
            // Pi's trimming to produce a matching normalized user message.
            text: text.trim().to_owned(),
            images: images.clone(),
            delivery: if !queue {
                PromptDelivery::Now
            } else {
                match mode {
                    ComposerMode::Steer => PromptDelivery::Steer,
                    ComposerMode::FollowUp => PromptDelivery::FollowUp,
                }
            },
        };
        let version = self
            .deferred_prompt(id)
            .expect("matching unsent prompt")
            .version;
        let generation = self.sessions[id].generation.expect("attached prompt");
        let supports_recovery = self.supports_exact_recovery(id);
        let service_pending_exit = self.has_pending_exit_for(id, generation);
        let mut trigger_poll = false;
        let result = self
            .validate_intent(id, &command)
            .map_err(|error| PromptFailure::Feedback(error.into()))
            .and_then(|()| match self.runtime.try_lock() {
                Ok(mut runtime) => match runtime.status(id) {
                    RuntimeStatus::Running {
                        generation: current,
                    } if current == generation => runtime
                        .send(id, command)
                        .map(|receipt| receipt.0)
                        .map_err(|error| PromptFailure::Feedback(error.into())),
                    RuntimeStatus::Running { .. } => Err(PromptFailure::StaleGeneration),
                    RuntimeStatus::Stopping {
                        generation: current,
                    } => {
                        if current == generation
                            && supports_recovery
                            && (service_pending_exit || runtime.has_pending_exit(id, generation))
                        {
                            trigger_poll = true;
                            Err(PromptFailure::Feedback(ExecutionFeedback::Busy))
                        } else {
                            Err(PromptFailure::Feedback(ExecutionFeedback::Stopping))
                        }
                    }
                    RuntimeStatus::NotRunning => {
                        if supports_recovery
                            && (service_pending_exit || runtime.has_pending_exit(id, generation))
                        {
                            trigger_poll = true;
                            Err(PromptFailure::Feedback(ExecutionFeedback::Busy))
                        } else {
                            Err(PromptFailure::Feedback(ExecutionFeedback::Disconnected))
                        }
                    }
                },
                Err(TryLockError::WouldBlock) => {
                    Err(PromptFailure::Feedback(ExecutionFeedback::Busy))
                }
                Err(TryLockError::Poisoned(_)) => {
                    Err(PromptFailure::Feedback(ExecutionFeedback::Disconnected))
                }
            });
        if trigger_poll {
            let _ = self.request_poll();
        }
        match result {
            Ok(request_id) => {
                let lease = self.lease(id).expect("accepted attached prompt");
                if let Some(owned) = self.sessions.get_mut(id) {
                    debug_assert!(
                        owned
                            .host
                            .pending_prompt
                            .as_ref()
                            .is_some_and(|pending| pending.version == version)
                    );
                    owned.delivered_prompt_lease = Some(lease);
                    owned
                        .host
                        .accepted(request_id.clone(), "prompt".into(), false);
                    owned.host.retain_prompt(
                        request_id.clone(),
                        text.clone(),
                        images.clone(),
                        queue,
                        mode,
                    );
                    owned.host.pending_prompt = None;
                    owned.prompt_ready = None;
                    owned.host.last_prompt_delivery = Some(PromptReceipt {
                        version,
                        text,
                        images,
                        queue,
                        mode,
                        request_id: Some(request_id),
                    });
                }
            }
            Err(PromptFailure::Feedback(feedback))
                if matches!(
                    feedback,
                    ExecutionFeedback::Busy | ExecutionFeedback::Starting
                ) || (feedback == ExecutionFeedback::Backpressure && !images.is_empty()) =>
            {
                let owned = self.sessions.get_mut(id).expect("open prompt");
                let pending = owned.host.pending_prompt.as_mut().expect("unsent prompt");
                if pending.attempts >= MAX_START_RETRIES {
                    owned.host.pending_prompt = None;
                    owned.host.last_feedback = Some(ExecutionFeedback::StartFailed(
                        "Agent prompt delivery remained busy".into(),
                    ));
                    owned.prompt_failure = Some((
                        version,
                        PromptFailure::Feedback(ExecutionFeedback::StartFailed(
                            "Agent prompt delivery remained busy".into(),
                        )),
                    ));
                } else {
                    pending.attempts += 1;
                }
            }
            Err(error) => {
                if let Some(owned) = self.sessions.get_mut(id) {
                    owned.host.pending_prompt = None;
                    if let PromptFailure::Feedback(feedback) = &error {
                        owned.host.last_feedback = Some(feedback.clone());
                    }
                    owned.prompt_failure = Some((version, error));
                }
            }
        }
    }

    /// The pending deferred prompt's text, queue flag and composer mode.
    fn deferred_prompt_intent(
        &self,
        id: &SessionId,
    ) -> Option<(
        String,
        Vec<octarium_domain::session::PromptImage>,
        bool,
        ComposerMode,
    )> {
        let pending = self.sessions.get(id)?.host.pending_prompt.as_ref()?;
        let DeferredIntent::Prompt {
            text,
            images,
            queue,
            mode,
        } = &pending.intent;
        Some((text.clone(), images.clone(), *queue, *mode))
    }

    pub fn matching_prompt_images(
        &self,
        id: &SessionId,
        message: &octarium_domain::session::message::NormalizedMessage,
    ) -> Option<String> {
        self.sessions.get(id)?.host.matching_prompt_request(message)
    }

    pub fn consume_prompt_images(&mut self, id: &SessionId, request: &str) {
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.host.consume_prompt_request(request);
        }
    }

    pub fn consume_dispatched_prompt(
        &mut self,
        id: &SessionId,
        generation: u64,
        receipt: &octarium_agent_protocol::Receipt,
    ) -> bool {
        // Settlement of an already committed dispatch is not fresh admission.
        // Closing/quarantine may follow commitment, and the queue acknowledgement
        // may still be in flight. The retained queue slot and exact receipt are
        // sufficient; a caption, current status or different occurrence is not.
        let Some(owned) = self
            .sessions
            .get_mut(id)
            .filter(|owned| owned.generation == Some(generation))
        else {
            return false;
        };
        let queued = owned.host.accepted_prompts.iter().any(|prompt| {
            prompt.request_id == receipt.0
                && prompt.slot != octarium_domain::session::DraftMode::Prompt
        });
        if queued {
            owned.host.consume_prompt_request(&receipt.0);
        }
        queued
    }

    pub fn prompt_image_response(
        &mut self,
        id: &SessionId,
        response: &octarium_agent_protocol::AgentResponse,
    ) -> Option<AcceptedPrompt> {
        if let Some(owned) = self.sessions.get_mut(id) {
            let queued = response.queued();
            if let Some(request) = response.id.as_deref() {
                return owned
                    .host
                    .prompt_response(request, response.success, queued);
            }
        }
        None
    }

    pub fn cleared_prompt_payload(
        &mut self,
        id: &SessionId,
        steering: Vec<String>,
        follow_up: Vec<String>,
    ) -> octarium_api::QueuedText {
        self.sessions
            .get_mut(id)
            .map(|o| o.host.cleared_payload(steering, follow_up))
            .unwrap_or_default()
    }

    pub fn take_retained_prompt_images(&mut self, id: &SessionId) -> Vec<AcceptedPrompt> {
        self.sessions
            .get_mut(id)
            .map(|o| std::mem::take(&mut o.host.accepted_prompts))
            .unwrap_or_default()
    }

    /// Transport receipt for the exact delivered version, never native acceptance.
    /// Callers must capture their own payload before dispatch and match the version;
    /// this latest-only view must not be used to recover another request's text.
    pub fn delivered_prompt_receipt(&self, id: &SessionId) -> Option<(u64, RuntimeLease, String)> {
        let receipt = self.sessions.get(id)?.host.last_prompt_delivery.as_ref()?;
        Some((
            receipt.version,
            self.sessions.get(id)?.delivered_prompt_lease.clone()?,
            receipt.request_id.clone()?,
        ))
    }

    pub fn delivered_prompt(&self, id: &SessionId) -> Option<(u64, RuntimeLease)> {
        let receipt = self.sessions.get(id)?.host.last_prompt_delivery.as_ref()?;
        Some((
            receipt.version,
            self.sessions.get(id)?.delivered_prompt_lease.clone()?,
        ))
    }

    pub fn prompt_failure(&self, id: &SessionId) -> Option<(u64, PromptFailure)> {
        self.sessions.get(id)?.prompt_failure.clone()
    }

    /// Retire unsent work synchronously; cancellation cannot re-arm its worker.
    pub fn retire_prompt(&mut self, id: &SessionId) {
        self.revoke_reserved_prompt(id);
        if let Some(owned) = self.sessions.get_mut(id) {
            if let Some(attempt) = &mut owned.start_attempt
                && attempt.terminal.is_none()
            {
                attempt.terminal = Some(Err(StartAttemptFailure::Retired));
            }
            owned.host.pending_prompt = None;
            owned.prompt_ready = None;
            owned.host.start_retry = None;
            owned.startup_selection = None;
            if let Some(token) = owned.host.start_token.take() {
                owned.host.start_deadline = None;
                self.retiring_starts
                    .insert(id.clone(), RetiringStart::Pending(token));
            }
        }
    }
}
