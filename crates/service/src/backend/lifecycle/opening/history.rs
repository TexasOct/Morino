//! Opening history phase: retained history reads, refusals and retries.
//!
//! History is read once per eligible incarnation; a superseded or failed read becomes a typed
//! refusal that a retry can replace.

use octarium_agent_protocol::SavedOpening;
use octarium_api::{BackendError, ErrorCode, identity::SessionKey};

use super::{OpeningResult, Outcome, session_error};
use crate::backend::LocalBackendWorker;
use crate::domain::SessionId;
use crate::sessions::SettingsFailureKind;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn opening_history_refused(
        &mut self,
        key: &SessionKey,
        error: BackendError,
    ) {
        let opening = self
            .state
            .sessions
            .opening
            .sessions
            .get_mut(&key.session)
            .expect("opening");
        opening.history_loading = false;
        opening.history_error = Some(session_error(key, error.code, error.detail.clone()));
        let resource = self
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .expect("resource");
        let loading = resource.settings.catalog_loading;
        let operation = resource.settings.operation.clone();
        resource
            .settings
            .fail(SettingsFailureKind::Read, error.detail);
        resource.settings.catalog_loading = loading;
        if loading {
            resource.settings.operation = operation;
        }
        self.flush_catalog_diagnostics(&key.session);
    }

    /// Diagnostics belong to the accepted catalog attempt, independently of a
    /// later Retry clearing its displayed error. Publish after history settles.
    pub(in crate::backend) fn flush_catalog_diagnostics(&mut self, id: &SessionId) {
        let opening = self
            .state
            .sessions
            .opening
            .sessions
            .get_mut(id)
            .expect("opening");
        if opening.history_loading || opening.deferred_catalog_diagnostics.is_empty() {
            return;
        }
        let resource = self.state.sessions.sessions.get_mut(id).expect("resource");
        let current = resource.transcript_revision().sources;
        let current_catalog = opening.source_revision == current;
        for message in std::mem::take(&mut opening.deferred_catalog_diagnostics) {
            resource.apply_session_event(
                octarium_domain::session::event::SessionEvent::Diagnostic {
                    message,
                    origin: crate::domain::DiagnosticOrigin::ModelDiscovery,
                },
            );
        }
        // Account only for our own diagnostic mutation; never rehabilitate a
        // catalog that was already stale because authoritative sources changed.
        if current_catalog {
            opening.source_revision = resource.transcript_revision().sources;
        }
    }

    pub(in crate::backend) fn retry_opening_history(&mut self, key: &SessionKey) {
        if self
            .state
            .services
            .runtime
            .session_catalog(&key.session)
            .is_ok_and(|catalog| catalog.requires_runtime_history(&key.session))
        {
            return;
        }
        let Some(opening) = self.state.sessions.opening.sessions.get(&key.session) else {
            return;
        };
        if opening.history_loading || opening.history_error.is_none() {
            return;
        }
        let resource = &self.state.sessions.sessions[&key.session];
        let Some(native) = self
            .state
            .services
            .runtime
            .session_catalog(&key.session)
            .ok()
            .and_then(|catalog| catalog.confirmed_identity(&key.session))
            .map(|identity| identity.locator)
            .or_else(|| {
                self.state
                    .sessions
                    .opening
                    .native
                    .get(&key.session)
                    .cloned()
            })
            .or_else(|| {
                resource.summary().session_file.as_ref().and_then(|path| {
                    self.state
                        .services
                        .runtime
                        .session_catalog(&key.session)
                        .ok()?
                        .native_ref(&resource.summary().workspace_root, path)
                })
            })
        else {
            return;
        };
        let incarnation = opening.incarnation;
        let catalog = match self.state.services.runtime.session_catalog(&key.session) {
            Ok(catalog) => catalog,
            Err(_) => return,
        };
        let root = resource.summary().workspace_root.clone();
        let revision = resource.transcript_revision().sources;
        // A Retry after a saved source changed may read a fresh window from the
        // same durable binding; anything unprovable falls back to the full read.
        let indexed = match self.admit_cold_open(key, &native) {
            Ok(indexed) => indexed,
            Err(error) => {
                self.opening_history_refused(key, session_error(key, error.code, error.detail));
                return;
            }
        };
        let tx = self.state.sessions.opening.tx.clone();
        let mut producer = match self.state.sessions.opening.producer() {
            Ok(producer) => producer,
            Err(error) => {
                self.opening_history_refused(key, error);
                return;
            }
        };
        let opening = self
            .state
            .sessions
            .opening
            .sessions
            .get_mut(&key.session)
            .expect("opening");
        opening.source_revision = revision;
        opening.history_loading = true;
        opening.history_error = None;
        let key = key.clone();
        self.state
            .services
            .runtime
            .opening_workers()
            .spawn(Box::new(move || {
                let result = super::cold::load_opening(
                    indexed,
                    catalog.as_ref(),
                    &root,
                    &key.session,
                    &native,
                );
                producer.submitted = tx
                    .send(OpeningResult {
                        id: producer.id,
                        outcome: Outcome::History(
                            key,
                            incarnation,
                            revision,
                            Box::new(result),
                            catalog,
                        ),
                    })
                    .is_ok();
                drop(producer);
            }));
    }
}

pub(in crate::backend) fn read_catalog_history(
    catalog: &dyn octarium_agent_protocol::AgentCatalog,
    workspace: &std::path::Path,
    expected: &SessionId,
    native: &octarium_agent_protocol::NativeSessionRef,
) -> Result<SavedOpening, BackendError> {
    let opening = catalog
        .open_saved(workspace, expected, native)
        .map_err(|error| {
            let code = if matches!(
                &error,
                octarium_agent_protocol::AgentCatalogError::SourceMissing { .. }
            ) {
                ErrorCode::SourceMissing
            } else {
                ErrorCode::ReadFailed
            };
            BackendError::new(code, error.to_string())
        })?;
    if &opening.session != expected || &opening.native != native {
        return Err(BackendError::new(
            ErrorCode::ReadFailed,
            "Saved session identity changed during opening",
        ));
    }
    Ok(opening)
}
