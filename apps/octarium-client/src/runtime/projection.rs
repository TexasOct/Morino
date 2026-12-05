//! Observation intake, locale reprojection and immutable Snapshot publication.

use crate::runtime::*;

#[cfg(test)]
mod tests;

/// Carry the exact controller-rebuilt keys into the model's publication
/// dirty set; source keys are already there from merge/events.
fn publish_rebuilt(model: &mut Snapshot, rebuilt: Vec<SessionKey>) -> usize {
    let count = rebuilt.len();
    model.sessions_dirty.extend(rebuilt);
    count
}

impl Connection {
    pub(crate) fn install_local_preferences(
        &self,
        local: octarium_ui_settings::preferences::LocalStateHandle,
    ) {
        *self
            .local_preferences
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(local);
    }

    /// Transcript rows are projected strings, so the locale has to reach the
    /// worker that retains them: a change reprojects every live reading.
    pub(crate) fn set_locale(&self, locale: SupportedLocale) {
        if let Ok(mut slot) = self.locale.lock() {
            *slot = locale;
        }
    }
}

/// Lightweight source facts that can change a row or native tab without a
/// revision bump. The full snapshot is compared only through these fields; its
/// transcript is projected by the session history owner after the row exists.
fn session_source_changed(previous: &SessionSnapshot, next: &SessionSnapshot) -> bool {
    previous.revision != next.revision
        || previous.opening != next.opening
        || previous.reading_window != next.reading_window
        || previous.runtime != next.runtime
        || previous.generation != next.generation
        || previous.summary.name_display != next.summary.name_display
        || previous.summary.name != next.summary.name
        || previous.summary.first_message != next.summary.first_message
        || previous.summary.unread_activity != next.summary.unread_activity
        || previous.summary.last_activity != next.summary.last_activity
        || previous.settings.agent != next.settings.agent
        || previous.conversation.work_completion != next.conversation.work_completion
        || previous.read_state != next.read_state
        || previous.permission_timeout != next.permission_timeout
        || previous.queue != next.queue
        || previous.queue_state != next.queue_state
}

/// Rows/native tab facts rebuilt from one immutable session snapshot.
struct MergedSessions {
    sessions: Vec<SessionRow>,
    tabs: HashMap<SessionKey, NativeTab>,
    snapshots: HashMap<SessionKey, Arc<SessionSnapshot>>,
    dirty: Vec<SessionKey>,
    #[cfg(test)]
    rows_built: usize,
    #[cfg(test)]
    tabs_built: usize,
}

/// Merge only source-new or source-changed sessions. Unchanged rows and native
/// tab facts move their existing handles; callers then retire leftovers.
#[allow(clippy::too_many_arguments)]
fn merge_sessions(
    previous_snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    previous_rows: &mut HashMap<SessionKey, SessionRow>,
    previous_tabs: &mut HashMap<SessionKey, NativeTab>,
    sessions: &[Arc<SessionSnapshot>],
    service: &ServiceId,
    reset: bool,
) -> MergedSessions {
    merge_sessions_with(
        previous_snapshots,
        previous_rows,
        previous_tabs,
        sessions,
        service,
        reset,
        true,
    )
}

fn merge_sessions_with(
    previous_snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
    previous_rows: &mut HashMap<SessionKey, SessionRow>,
    previous_tabs: &mut HashMap<SessionKey, NativeTab>,
    sessions: &[Arc<SessionSnapshot>],
    _service: &ServiceId,
    reset: bool,
    preserve_transcripts: bool,
) -> MergedSessions {
    let mut next_snapshots = HashMap::with_capacity(sessions.len());
    let mut rows = Vec::with_capacity(sessions.len());
    let mut tabs = HashMap::with_capacity(sessions.len());
    let mut dirty = Vec::new();
    #[cfg(test)]
    let mut rows_built = 0;
    #[cfg(test)]
    let mut tabs_built = 0;
    for session in sessions {
        next_snapshots.insert(session.key.clone(), session.clone());
        if !reset
            && let Some(previous) = previous_snapshots.get(&session.key)
            && !session_source_changed(previous, session)
            && previous_rows.contains_key(&session.key)
            && previous_tabs.contains_key(&session.key)
        {
            // Streaming deltas and settings confirmations can advance without
            // a source revision bump. Reproject the retained row in either case.
            if !Arc::ptr_eq(previous, session)
                && (previous.transcript.stream != session.transcript.stream
                    || previous.settings != session.settings)
            {
                dirty.push(session.key.clone());
            }
            rows.push(previous_rows.remove(&session.key).unwrap());
            tabs.insert(
                session.key.clone(),
                previous_tabs.remove(&session.key).unwrap(),
            );
            continue;
        }
        // The history owner projects the live snapshot and saved prefix after
        // merge; the transport snapshot never supplies the rendered transcript.
        // A source-changed row keeps the last rendered transcript visible until
        // that owner replaces it, so a link or observation gap cannot blank it.
        let (transcript, reading_namespace) = if preserve_transcripts {
            previous_rows
                .get(&session.key)
                .map(|row| (row.transcript.clone(), row.reading_namespace))
                .unwrap_or_default()
        } else {
            (Arc::default(), 0)
        };
        rows.push(SessionRow::from_snapshot(
            session,
            transcript,
            reading_namespace,
        ));
        #[cfg(test)]
        {
            rows_built += 1;
        }
        tabs.insert(session.key.clone(), NativeTab::from_snapshot(session));
        #[cfg(test)]
        {
            tabs_built += 1;
        }
        dirty.push(session.key.clone());
    }
    MergedSessions {
        sessions: rows,
        tabs,
        snapshots: next_snapshots,
        dirty,
        #[cfg(test)]
        rows_built,
        #[cfg(test)]
        tabs_built,
    }
}

/// Keys that disappeared from the source since the last observation. They
/// stay in the dirty publication even though no row remains to carry them.
fn removed_session_keys(
    previous_rows: &HashMap<SessionKey, SessionRow>,
    previous_tabs: &HashMap<SessionKey, NativeTab>,
    next_snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
) -> Vec<SessionKey> {
    previous_rows
        .keys()
        .filter(|key| !next_snapshots.contains_key(*key))
        .cloned()
        .chain(
            previous_tabs
                .keys()
                .filter(|key| {
                    !previous_rows.contains_key(*key) && !next_snapshots.contains_key(*key)
                })
                .cloned(),
        )
        .collect()
}

impl Worker {
    /// Rows retain projected strings, so a locale switch replaces them in place:
    /// the rest of the row stays the observed state.
    pub(super) fn reproject_readings(&mut self) -> bool {
        let Some(observation) = &self.observation else {
            return false;
        };
        let _ = observation;
        self.project_history()
    }

    /// Localization is a presentation input, not an observation: a switch
    /// reprojects the retained readings instead of waiting for a new cursor.
    pub(super) fn apply_locale(&mut self) -> bool {
        // A poisoned slot keeps the last applied locale; projection is never
        // worth panicking the worker for.
        let Ok(locale) = self.locale.lock().map(|slot| *slot) else {
            return false;
        };
        if locale == self.locale_applied {
            return false;
        }
        self.locale_applied = locale;
        // Localized labels live in every controller-composed view.
        self.inbox.mark_all_dirty();
        let mut changed = self.inbox.set_history_locale(locale);
        changed |= self.session.set_reading_locale(locale);
        changed |= self.reproject_readings();
        changed
    }

    pub(super) fn events(&mut self) -> Result<bool, Failure> {
        let Some(observation) = &mut self.observation else {
            return Ok(false);
        };
        let polled = observation.sessions.poll();
        for key in polled.dirty_sessions {
            self.inbox.mark_dirty(key);
        }
        let mut changed = polled.needs_frame;
        let state = observation.sessions.workspace_observation();
        if state.released {
            return Err(Failure::new(
                crate::logging::FailureCause::Released,
                "Workspace observation released. Select it again to reacquire.",
            ));
        }
        if state.closed {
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
                    crate::logging::FailureCause::Observation(state.error.map(|error| error.code))
                });
            return Err(Failure::new(
                cause,
                state
                    .error
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "Workspace connection closed. Reconnect explicitly.".into()),
            ));
        }
        // A service identity replacement invalidates every retained row even
        // when the new observation reuses a cursor (or has no snapshot yet).
        let service_reset = self.model.service.as_ref() != Some(&observation.service);
        if service_reset {
            self.model.sessions_reset = true;
            self.model
                .sessions_dirty
                .extend(self.model.sessions.iter().map(|row| row.key.clone()));
            changed = true;
        }
        if state.refreshing {
            return Ok(changed);
        }
        if let Some(error) = state.error {
            let error = error.to_string();
            changed |= self.model.error.as_ref() != Some(&error);
            self.model.error = Some(error);
        }
        let Some(snapshot) = state.snapshot else {
            return Ok(changed);
        };
        if observation.published_cursor.as_ref() == Some(&snapshot.cursor) {
            return Ok(changed);
        }
        // Immutable publication only. Cursor validation, atomic replacement,
        // session adoption and release membership live in SessionController.
        if self
            .daemons
            .update_registry_for(&observation.daemon_service, &snapshot.registry)
            && self.model.registry_service.as_ref() == Some(&observation.daemon_service)
        {
            self.model
                .registry(&observation.daemon_service.backend, &snapshot.registry);
        }
        self.session.discover_recoveries(&snapshot.queue_recoveries);
        let reset = service_reset;
        let previous_snapshots = std::mem::take(&mut self.snapshots);
        let mut previous_rows = std::mem::take(&mut self.model.sessions)
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect::<HashMap<_, _>>();
        let mut previous_tabs = std::mem::take(&mut self.model.session_tabs);
        let merged = merge_sessions(
            &previous_snapshots,
            &mut previous_rows,
            &mut previous_tabs,
            &snapshot.sessions,
            &observation.service,
            reset,
        );
        let next_snapshots = merged.snapshots;
        let mut dirty = merged.dirty;
        // Removed rows/tabs must be republished as dirty so tab activity can
        // retire their ledger entries even without a replacement source row.
        dirty.extend(removed_session_keys(
            &previous_rows,
            &previous_tabs,
            &next_snapshots,
        ));
        self.snapshots = next_snapshots;
        self.model.sessions = merged.sessions;
        self.model.session_tabs = merged.tabs;
        // Rows missing from the new snapshot are removed by not reinserting
        // them; history follows the retained snapshot keys.
        self.model
            .history
            .retain(|key, _| self.snapshots.contains_key(key));
        if reset {
            self.model.sessions_reset = true;
        }
        self.model.sessions_dirty.extend(dirty);
        observation.published_cursor = Some(snapshot.cursor.clone());
        if let Some(hints) = observation.initial_hints.take()
            && let Some(mut observation) = self.observation.take()
        {
            self.reveal_workspace(&mut observation, hints);
            self.observation = Some(observation);
        }
        Ok(true)
    }

    /// A reconnect replaces the observation scope without blanking retained
    /// readings. Fresh rows keep the last rendered transcript until the history
    /// owner publishes the authoritative reading.
    pub(super) fn merge_reconnected_sessions(
        &mut self,
        sessions: &[Arc<SessionSnapshot>],
        service: &ServiceId,
        reset: bool,
    ) {
        let previous_snapshots = std::mem::take(&mut self.snapshots);
        let mut previous_rows = std::mem::take(&mut self.model.sessions)
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect::<HashMap<_, _>>();
        let mut previous_tabs = std::mem::take(&mut self.model.session_tabs);
        let merged = merge_sessions_with(
            &previous_snapshots,
            &mut previous_rows,
            &mut previous_tabs,
            sessions,
            service,
            reset,
            true,
        );
        let mut dirty = merged.dirty;
        dirty.extend(removed_session_keys(
            &previous_rows,
            &previous_tabs,
            &merged.snapshots,
        ));
        self.snapshots = merged.snapshots;
        self.model.sessions = merged.sessions;
        self.model.session_tabs = merged.tabs;
        self.model
            .history
            .retain(|key, _| self.snapshots.contains_key(key));
        self.model.sessions_dirty.extend(dirty);
    }

    pub(super) fn project_files(&mut self) -> bool {
        let previous = self.model.files.clone();
        let local = self
            .local_preferences
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if self.files.is_none()
            // An actor bootstrap failure needs explicit reacquisition, not a
            // watch/thread admission retry on every frame.
            && self.model.files.error.is_none()
            && let Some(scope) = self.model.files.scope.clone()
            && self.request.load(Ordering::Acquire) == scope.request
            && let Some(observation) = &self.observation
            && observation.workspace.key() == &scope.workspace
            && let Some(local) = &local
            && let Some(preferences) = local.file_tree()
        {
            let directory_lane = observation.workspace.files().directory_lane();
            let wake = self.tasks.waker().clone();
            use octarium_client_store::{Patch, Selector};
            let store = self.presentation.get().cloned();
            let workspace = scope.workspace.clone();
            let record = store
                .as_ref()
                .map(|s| s.read(&Selector::layout(workspace.clone())).value)
                .unwrap_or_default();
            let request = self.request.clone();
            let captured = scope.request;
            let disclosure = octarium_ui_files::browser::Disclosure {
                expanded: record.layout.expanded_directories,
                save: Box::new(move |before, after| {
                    if request.load(Ordering::Acquire) != captured {
                        return Err("File observation changed".into());
                    }
                    let store = store
                        .as_ref()
                        .ok_or("Workspace presentation store unavailable")?;
                    let opened = after
                        .iter()
                        .filter(|p| before.binary_search(p).is_err())
                        .cloned()
                        .collect();
                    let closed = before
                        .iter()
                        .filter(|p| after.binary_search(p).is_err())
                        .cloned()
                        .collect();
                    store
                        .submit(Patch::Disclosure {
                            workspace: workspace.clone(),
                            epoch: record.epoch,
                            opened,
                            closed,
                        })
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                }),
            };
            match FileBrowser::subscribe(
                scope,
                observation.workspace.workspace_root().display().to_string(),
                move || directory_lane.replica(),
                self.request.clone(),
                preferences,
                disclosure,
                move || wake.wake_by_ref(),
            ) {
                Ok(browser) => self.files = Some(browser),
                Err(error) => self.model.files.error = Some(error),
            }
        }
        let mut view = self
            .files
            .as_ref()
            .and_then(|files| files.take())
            .unwrap_or_else(|| self.model.files.clone());
        if view.error.is_none()
            && view.scope == previous.scope
            && (view.tree.is_none()
                || view.loading.as_ref() == Some(&octarium_ui_files::FilesTreePath::Root))
        {
            view.cached_tree = previous
                .cached_tree
                .clone()
                .or_else(|| previous.tree.as_ref().cloned().map(Arc::new));
        } else {
            view.cached_tree = None;
        }
        view.workspace_root = self.observation.as_ref().and_then(|observation| {
            view.scope
                .as_ref()
                .filter(|scope| {
                    scope.request == self.request.load(Ordering::Acquire)
                        && observation.workspace.key() == &scope.workspace
                })
                .map(|_| observation.workspace.workspace_root().to_path_buf())
        });
        view.can_create_directory = view.workspace_root.is_some()
            && self
                .observation
                .as_ref()
                .is_some_and(|o| o.workspace.files().supports_directory_create());
        view.preferences_error = local.as_ref().and_then(|local| local.error());
        // Ordinary tree progress cannot acknowledge a refused command. Merge its
        // separately retained diagnostic after taking the latest actor projection.
        if let Some((scope, error)) = &self.files_admission_error
            && view.scope.as_ref() == Some(scope)
        {
            view.error = Some(error.clone());
        }
        let changed = previous != view;
        self.model.files = view;
        changed
    }

    pub(super) fn project_sessions(&mut self) {
        self.model.watermarks = self.inbox.watermarks();
        // A link failure keeps the previous service identity but has no
        // observation owner to project against. Keep the retained rows instead
        // of rebuilding them from a withdrawn reading owner. Initial
        // acquisition (no service yet) still projects normally.
        if self.observation.is_none() && self.model.service.is_some() {
            return;
        }
        let workspaces = &self.model.workspaces;
        let project = |workspace: &WorkspaceKey| {
            workspaces
                .iter()
                .find(|row| &row.key == workspace)
                .map(|row| row.project_id.clone())
        };
        let dirty: HashSet<SessionKey> = self.model.sessions_dirty.iter().cloned().collect();
        let rebuilt = self.inbox.project(
            &self.session,
            &mut self.model.sessions,
            Projection {
                request: self.model.request,
                service: self.model.service.as_ref(),
                owner: self
                    .observation
                    .as_ref()
                    .map(|observation| &observation.sessions),
                snapshots: &self.snapshots,
                project: &project,
                dirty: &dirty,
                all: self.model.sessions_reset,
            },
        );
        self.projected_rows = publish_rebuilt(&mut self.model, rebuilt);
    }
}

#[cfg(test)]
mod session_projection_tests {
    use std::sync::Arc;

    use octarium_api::{
        BackendId, SessionKey,
        snapshots::{OpeningSnapshot, SettingsSnapshot},
    };
    use octarium_domain::{
        ConversationSnapshot, ConversationState, RuntimeState, SessionId, SessionSummary,
        session::provenance::TranscriptSnapshot, workspace::WorkspaceId,
    };
    use octarium_ui_sessions::{
        composer::port::SessionPort,
        controller::{
            SessionHandle,
            mailbox::{Admission, Projection, channel},
        },
    };

    use super::*;

    fn key(name: &str) -> SessionKey {
        SessionKey {
            workspace: octarium_api::WorkspaceKey {
                backend: BackendId::parse("count").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new(name),
        }
    }

    fn snapshot(name: &str) -> Arc<SessionSnapshot> {
        let key = key(name);
        Arc::new(SessionSnapshot {
            reading_window: None,
            read_state: Default::default(),
            summary: SessionSummary {
                id: key.session.clone(),
                session_file: None,
                workspace_root: Default::default(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: RuntimeState::Idle,
                unread_activity: false,
            },
            key,
            opening: None,
            generation: None,
            input_capabilities: None,
            permissions: Vec::new(),
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            extension_request_version: None,
            editor_text: None,
            revision: 1,
            transcript: TranscriptSnapshot::default(),
            conversation: ConversationSnapshot::from(&ConversationState::default()),
            settings: SettingsSnapshot::default(),
            runtime: RuntimeState::Idle,
            queue: Vec::new(),
            queue_state: None,
        })
    }

    fn fifty() -> Vec<Arc<SessionSnapshot>> {
        (0..50).map(|n| snapshot(&format!("session-{n}"))).collect()
    }

    fn service() -> ServiceId {
        ServiceId {
            backend: BackendId::parse("count").unwrap(),
            epoch: 1,
        }
    }

    #[test]
    fn one_changed_session_rebuilds_one_row_and_one_native_tab() {
        let sessions = fifty();
        let empty_snapshots = HashMap::new();
        let mut empty_rows = HashMap::new();
        let mut empty_tabs = HashMap::new();
        let first = merge_sessions(
            &empty_snapshots,
            &mut empty_rows,
            &mut empty_tabs,
            &sessions,
            &service(),
            false,
        );
        assert_eq!(first.rows_built, 50);
        assert_eq!(first.tabs_built, 50);
        let baseline_rows = first.sessions.clone();
        let baseline_tabs = first.tabs.clone();

        let mut changed = (*sessions[7]).clone();
        changed.revision += 1;
        changed.summary.unread_activity = true;
        let mut next_sessions = sessions.clone();
        next_sessions[7] = Arc::new(changed);
        let mut previous_rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        let mut previous_tabs = first.tabs;
        let second = merge_sessions(
            &first.snapshots,
            &mut previous_rows,
            &mut previous_tabs,
            &next_sessions,
            &service(),
            false,
        );
        assert_eq!(second.rows_built, 1);
        assert_eq!(second.tabs_built, 1);
        assert_eq!(second.dirty, vec![key("session-7")]);
        for (index, row) in second.sessions.iter().enumerate() {
            if index == 7 {
                assert!(!row.same_record(&baseline_rows[index]));
            } else {
                assert!(row.same_record(&baseline_rows[index]));
                assert_eq!(row.publication(), baseline_rows[index].publication());
                assert_eq!(
                    second.tabs.get(&row.key).unwrap(),
                    baseline_tabs.get(&row.key).unwrap()
                );
            }
        }
    }

    #[test]
    fn opening_incarnation_change_rebuilds_without_a_revision_bump() {
        let sessions = fifty();
        let mut first = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &sessions,
            &service(),
            false,
        );
        let baseline_rows = first.sessions.clone();
        let mut changed = (*sessions[3]).clone();
        changed.opening = Some(OpeningSnapshot {
            incarnation: 2,
            history_loading: false,
            history_error: None,
            source_revision: 1,
        });
        let mut next_sessions = sessions.clone();
        next_sessions[3] = Arc::new(changed);
        let mut previous_rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        let second = merge_sessions(
            &first.snapshots,
            &mut previous_rows,
            &mut first.tabs,
            &next_sessions,
            &service(),
            false,
        );
        assert_eq!(second.rows_built, 1);
        assert_eq!(second.tabs_built, 1);
        assert_eq!(second.dirty, vec![key("session-3")]);
        for (index, row) in second.sessions.iter().enumerate() {
            if index == 3 {
                assert!(!row.same_record(&baseline_rows[index]));
            } else {
                assert!(row.same_record(&baseline_rows[index]));
            }
        }
    }

    #[test]
    fn activity_only_publication_refreshes_tab_facts_without_a_revision_change() {
        let mut previous = snapshot("activity-only");
        let mut next = (*previous).clone();
        next.summary.last_activity = 42;
        assert!(session_source_changed(&previous, &next));
        assert_eq!(NativeTab::from_snapshot(&next).last_activity, Some(42));
        Arc::make_mut(&mut previous).summary.last_activity = 42;
        assert!(!session_source_changed(&previous, &next));
    }

    #[test]
    fn model_switch_reprojects_the_picker_without_a_transcript_change() {
        use octarium_api::{
            commands::{ModelChoice, SettingsIntent},
            snapshots::{SettingAction, SettingChoice, SettingControl},
        };

        let control = |selected: &str| {
            let choices = ["A", "B"]
                .map(|id| {
                    let action =
                        SettingAction::Settings(SettingsIntent::Model(ModelChoice::new("p", id)));
                    let mut choice = SettingChoice::new(id, id, action);
                    choice.selected = id == selected;
                    choice
                })
                .into();
            SettingControl::new(selected, true, choices)
        };
        let mut source = snapshot("picker");
        Arc::make_mut(&mut source).settings.controls.model = Some(control("A"));
        let other = snapshot("other");
        let mut merged = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &[source.clone(), other.clone()],
            &service(),
            false,
        );
        let mut pending = control("A");
        pending.loading = true;
        // The original click and its receipt may both have been processed before
        // confirmation. Only the settings snapshot can invalidate the picker now.
        for (model, dirty) in [(pending, true), (control("B"), true), (control("B"), false)] {
            Arc::make_mut(&mut source).settings.controls.model = Some(model);
            let mut rows = merged
                .sessions
                .into_iter()
                .map(|row| (row.key.clone(), row))
                .collect();
            merged = merge_sessions(
                &merged.snapshots,
                &mut rows,
                &mut merged.tabs,
                &[source.clone(), other.clone()],
                &service(),
                false,
            );
            let expected: Vec<_> = dirty.then(|| source.key.clone()).into_iter().collect();
            assert_eq!(merged.dirty, expected, "reproject only the changed picker");
            assert_eq!((merged.rows_built, merged.tabs_built), (0, 0));
        }
    }

    #[test]
    fn successive_live_revisions_reproject_without_rebuilding_the_tab() {
        let mut live = snapshot("live");
        Arc::make_mut(&mut live).conversation.phase = octarium_domain::ConversationPhase::Streaming;
        let other = snapshot("other");
        let service = service();
        let mut merged = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &[live.clone(), other.clone()],
            &service,
            false,
        );
        let (_, mut inbox) = channel();
        for (stream, expected) in [
            (1, vec![live.key.clone()]),
            (2, vec![live.key.clone()]),
            (2, vec![]),
        ] {
            Arc::make_mut(&mut live).transcript.stream = stream;
            let mut retained = merged
                .sessions
                .into_iter()
                .map(|row| (row.key.clone(), row))
                .collect();
            merged = merge_sessions(
                &merged.snapshots,
                &mut retained,
                &mut merged.tabs,
                &[live.clone(), other.clone()],
                &service,
                false,
            );
            assert_eq!((merged.rows_built, merged.tabs_built), (0, 0));
            let dirty = merged.dirty.iter().cloned().collect();
            let rebuilt = inbox.project(
                &SessionHandle::default(),
                &mut merged.sessions,
                Projection {
                    request: 1,
                    service: Some(&service),
                    owner: None,
                    snapshots: &merged.snapshots,
                    project: &|_| None,
                    dirty: &dirty,
                    all: false,
                },
            );
            assert_eq!(rebuilt, expected);
        }
    }

    #[test]
    fn read_state_only_publication_dirties_the_session_without_a_revision_change() {
        let previous = snapshot("read-state-only");
        let mut next = (*previous).clone();
        next.read_state.unread = octarium_api::UnreadCount::Count(3);
        assert_eq!(previous.revision, next.revision);
        assert!(session_source_changed(&previous, &next));
        assert!(!session_source_changed(&next, &next));
    }

    #[test]
    fn one_source_change_plus_one_local_ack_reaches_latest_without_rebuilding_other_rows() {
        let sessions = fifty();
        let first = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &sessions,
            &service(),
            false,
        );
        let baseline_rows = first.sessions.clone();
        let mut rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        let mut tabs = first.tabs;
        let mut changed = (*sessions[7]).clone();
        changed.revision += 1;
        changed.conversation.phase = octarium_domain::ConversationPhase::Streaming;
        let mut next_sessions = sessions.clone();
        next_sessions[7] = Arc::new(changed);
        let merged = merge_sessions(
            &first.snapshots,
            &mut rows,
            &mut tabs,
            &next_sessions,
            &service(),
            false,
        );
        assert_eq!(merged.rows_built, 1);
        assert_eq!(merged.tabs_built, 1);
        let mut rows = merged.sessions;
        let service = service();
        let source_dirty: HashSet<_> = merged.dirty.iter().cloned().collect();
        let (mailbox, mut inbox) = channel();
        let rebuild = inbox.project(
            &SessionHandle::default(),
            &mut rows,
            Projection {
                request: 1,
                service: Some(&service),
                owner: None,
                snapshots: &merged.snapshots,
                project: &|_| None,
                dirty: &source_dirty,
                all: false,
            },
        );
        assert_eq!(rebuild, vec![key("session-7")]);
        for (index, row) in rows.iter().enumerate() {
            if index == 7 {
                assert!(!row.same_record(&baseline_rows[index]));
            } else {
                assert!(row.same_record(&baseline_rows[index]));
                assert_eq!(row.publication(), baseline_rows[index].publication());
            }
        }

        let local = key("session-9");
        mailbox
            .acknowledge_binding(1, local.clone(), 1, 1)
            .expect("local binding acknowledgment is queued");
        let mut handle = SessionHandle::default();
        let outcome = inbox.dispatch(
            &mut handle,
            Admission {
                request: 1,
                published: 1,
                backend: None,
                owner: None,
                snapshots: &merged.snapshots,
                project: &|_| None,
            },
        );
        assert!(outcome.changed);
        let local_rebuild = inbox.project(
            &handle,
            &mut rows,
            Projection {
                request: 1,
                service: Some(&service),
                owner: None,
                snapshots: &merged.snapshots,
                project: &|_| None,
                dirty: &HashSet::new(),
                all: false,
            },
        );
        assert_eq!(local_rebuild, vec![local.clone()]);

        let mut model = Snapshot::connecting(1);
        model.sessions = rows;
        model.sessions_dirty = merged.dirty.clone();
        assert_eq!(publish_rebuilt(&mut model, local_rebuild), 1);
        let mut latest = Latest::default();
        let published_dirty = model.sessions_dirty.clone();
        latest.publish(model, published_dirty, false);
        let taken = latest.take().expect("combined model publication");
        assert!(taken.sessions_dirty.contains(&key("session-7")));
        assert!(taken.sessions_dirty.contains(&local));
        assert_eq!(taken.sessions_dirty.len(), 2);
    }

    #[test]
    fn reconnect_merge_keeps_last_transcript_until_the_new_reading_arrives() {
        let sessions = vec![snapshot("session-0")];
        let first = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &sessions,
            &service(),
            false,
        );
        let transcript = Arc::new(Vec::new());
        let retained = SessionRow::from_snapshot(&sessions[0], transcript.clone(), 7);
        let mut previous_rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        previous_rows.insert(key("session-0"), retained);
        let mut previous_tabs = first.tabs;
        let mut changed = (*sessions[0]).clone();
        changed.revision += 1;
        let merged = merge_sessions_with(
            &first.snapshots,
            &mut previous_rows,
            &mut previous_tabs,
            &[Arc::new(changed)],
            &service(),
            true,
            true,
        );
        assert_eq!(merged.sessions.len(), 1);
        assert!(Arc::ptr_eq(&merged.sessions[0].transcript, &transcript));
        assert_eq!(merged.sessions[0].reading_namespace, 7);
    }

    #[test]
    fn removed_session_is_dropped_and_reported_dirty() {
        let sessions = vec![snapshot("session-0"), snapshot("session-1")];
        let first = merge_sessions(
            &HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &sessions,
            &service(),
            false,
        );
        let mut previous_rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        let mut previous_tabs = first.tabs;
        let next = merge_sessions(
            &first.snapshots,
            &mut previous_rows,
            &mut previous_tabs,
            &sessions[..1],
            &service(),
            false,
        );
        assert_eq!(next.sessions.len(), 1);
        assert_eq!(next.tabs.len(), 1);
        let removed = removed_session_keys(&previous_rows, &previous_tabs, &next.snapshots);
        assert_eq!(removed, vec![key("session-1")]);
    }

    #[test]
    fn scope_reset_rebuilds_every_row() {
        let sessions = fifty();
        let empty_snapshots = HashMap::new();
        let mut empty_rows = HashMap::new();
        let mut empty_tabs = HashMap::new();
        let first = merge_sessions(
            &empty_snapshots,
            &mut empty_rows,
            &mut empty_tabs,
            &sessions,
            &service(),
            false,
        );
        let baseline_rows = first.sessions.clone();
        let mut previous_rows: HashMap<_, _> = first
            .sessions
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        let mut previous_tabs = first.tabs;
        let reset = merge_sessions(
            &first.snapshots,
            &mut previous_rows,
            &mut previous_tabs,
            &sessions,
            &service(),
            true,
        );
        assert_eq!(reset.rows_built, 50);
        assert_eq!(reset.tabs_built, 50);
        assert_eq!(reset.dirty.len(), 50);
        for (index, row) in reset.sessions.iter().enumerate() {
            assert!(!row.same_record(&baseline_rows[index]));
        }
    }
}
