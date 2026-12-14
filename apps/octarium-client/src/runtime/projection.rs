//! Core workspace observation intake and localization dispatch.

use crate::runtime::*;

#[cfg(test)]
mod tests;

impl Connection {
    /// Transcript rows are projected strings, so the locale has to reach feature
    /// workers: a change reprojects every live reading.
    pub(crate) fn set_locale(&self, locale: SupportedLocale) {
        if let Ok(mut slot) = self.locale.lock() {
            *slot = locale;
        }
    }
}

impl Worker {
    /// Localization is a presentation input, not an observation.
    pub(super) fn apply_locale(&mut self) {
        let Ok(locale) = self.locale.lock().map(|slot| *slot) else {
            return;
        };
        if locale == self.locale_applied {
            return;
        }
        self.locale_applied = locale;
        self.with_workspace_runtime(|worker, ws| {
            let scope_healthy = worker.scope_healthy();
            let mut turn = crate::runtime::lifecycle::WorkerTurn {
                stop: &worker.stop,
                request: &worker.request,
                active_request: worker.model.request,
                scope_healthy,
                tasks: &mut worker.tasks,
                ui_wake: &worker.ui_wake,
            };
            ws.workers_mut().event(
                octarium_ui_core::runtime::worker::WorkerEvent::LocaleChanged(locale),
                &mut turn,
            );
        });
    }

    pub(super) fn events(&mut self) -> Result<bool, Failure> {
        let Some(observation) = &mut self.observation else {
            return Ok(false);
        };
        let mut changed = observation.observer.poll(&observation.backend);
        if observation.observer.is_released() {
            return Err(Failure::new(
                crate::logging::FailureCause::Released,
                "Workspace observation released. Select it again to reacquire.",
            ));
        }
        if observation.observer.is_closed() {
            let state_error = observation.observer.error().cloned();
            let cause = observation
                .workspace
                .invalidation()
                .map(|failure| {
                    if failure.reason == crate::InvalidationReason::ObservationFailed {
                        crate::logging::FailureCause::Observation(failure.error_code)
                    } else {
                        crate::logging::FailureCause::Link(failure.reason, failure.error_code)
                    }
                })
                .unwrap_or_else(|| {
                    crate::logging::FailureCause::Observation(
                        state_error.as_ref().map(|error| error.code),
                    )
                });
            return Err(Failure::new(
                cause,
                state_error
                    .map(|error| error.to_string())
                    .unwrap_or_else(|| "Workspace connection closed. Reconnect explicitly.".into()),
            ));
        }
        if self.model.service.as_ref() != Some(&observation.service) {
            changed = true;
        }
        if observation.observer.is_refreshing() {
            return Ok(changed);
        }
        if let Some(error) = observation.observer.error() {
            let error = error.to_string();
            changed |= self.model.error.as_ref() != Some(&error);
            self.model.error = Some(error);
        }
        if let Some(registry) = observation.observer.take_registry().cloned() {
            if self
                .daemons
                .update_registry_for(&observation.daemon_service, &registry)
                && self.model.registry_service.as_ref() == Some(&observation.daemon_service)
            {
                self.model
                    .registry(&observation.daemon_service.backend, &registry);
            }
            changed = true;
        }
        if observation.observer.snapshot().is_some() {
            self.has_observed_content = true;
            if let Some(hints) = observation.initial_hints.take()
                && let Some(mut observation) = self.observation.take()
            {
                self.reveal_workspace(&mut observation, hints);
                self.observation = Some(observation);
                changed = true;
            }
        }
        Ok(changed)
    }
}
