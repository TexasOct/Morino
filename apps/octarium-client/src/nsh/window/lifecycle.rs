//! Window initialization, polling and accepted model publication.
use super::*;

#[cfg(test)]
mod tests;

fn active_file(
    model: &Model,
    connection: &Connection,
) -> Option<octarium_domain::workspace::WorkspaceFileId> {
    let workspace = model.selected.as_ref()?;
    let scope = model.files.scope.as_ref()?;
    if &scope.workspace != workspace || scope.request != model.request {
        return None;
    }
    connection
        .feature::<FilesHandle>()?
        .editor(workspace)?
        .active_file(scope)
}

pub(crate) fn install_client_features() -> octarium_ui_runtime::feature::FeatureInstaller {
    Box::new(|env, handles, registry| {
        let (git_handle, git_feature) = octarium_ui_git::runtime::install(env)?;
        handles.insert(git_handle);
        registry.register(git_feature);
        let (terminal_handle, terminal_feature) =
            octarium_ui_terminal::binding::install::<crate::RemoteWorkspace>(env);
        handles.insert(terminal_handle);
        registry.register(terminal_feature);
        octarium_ui_files::runtime::install::<crate::RemoteWorkspace, _>(
            env,
            handles,
            registry,
            crate::preferences::ClientDraftPersistenceHost,
        );
        octarium_ui_sessions::runtime::install::<crate::RemoteWorkspace>(
            env,
            handles,
            registry,
            crate::async_runtime::runtime().clone(),
            crate::logging::logger(),
        );
        Ok(())
    })
}

impl ViewState {
    /// The app hands its one shell copy over before any session host exists.
    pub(crate) fn attach_copy(
        &self,
        copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
    ) {
        self.copy.set(Some(copy));
    }

    /// The shell copy, when the host has already attached it.
    pub(crate) fn shell_copy(
        &self,
    ) -> Option<ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>> {
        self.copy.get()
    }

    /// Renders authored composer text for a native editor request.
    pub(crate) fn render_reading_text(&self) -> Option<ReadingRenderer> {
        self.copy.get().map(|copy| {
            Rc::new(move |text: &octarium_i18n::message::UiText| {
                copy.with(|i18n| i18n.borrow_mut().render(text))
            }) as Rc<dyn Fn(&octarium_i18n::message::UiText) -> String>
        })
    }

    pub(crate) fn navigation_blocked(&self) -> bool {
        self.file_composing.get()
            || self.file_activating.get()
            || self.draft_composing.get()
            || self.terminal_mounts.composing().get()
            || self
                .hosts
                .with(|hosts| hosts.iter().any(|host| host.composer.composing().get()))
    }

    pub(crate) fn composition_blocked(&self) -> Memo<bool> {
        let state = self.clone();
        computed(move || state.navigation_blocked())
    }

    pub(crate) fn new(local_ready: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        #[cfg(target_os = "ios")]
        if crate::nsh::offline_preview() {
            return Self::without_worker(local_ready);
        }
        #[cfg(target_os = "macos")]
        let startup_profile = crate::nsh::STARTUP_PROFILE.get().cloned();
        #[cfg(not(target_os = "macos"))]
        let startup_profile = None;
        Self::with_connection(|| {
            Connection::start(
                crate::nsh::profile(),
                startup_profile,
                local_ready,
                install_client_features(),
            )
        })
    }

    /// The mobile client's style preview: the shell, sidebar, pages and
    /// composer render from local state alone. No endpoint is configured yet,
    /// so this is the "no workspace yet" state, not a connection failure.
    #[cfg(target_os = "ios")]
    fn without_worker(_local_ready: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        let state = Self::with_connection(|| {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no daemon endpoint is configured on this device",
            ))
        });
        state.model.update(|model| {
            model.status = Status::NoWorkspaces;
            model.error = None;
        });
        // `OCTARIUM_IOS_PREVIEW_DRAFT=1` opens a local draft on launch: a style
        // pass can inspect the composer and its keyboard handling without a
        // daemon, and the packaging script screenshots both states.
        if std::env::var_os("OCTARIUM_IOS_PREVIEW_DRAFT").is_some_and(|value| value == "1") {
            state.open_draft(None);
        }
        state
    }

    fn with_connection(start: impl FnOnce() -> std::io::Result<Connection>) -> Self {
        let model = signal(Model::connecting(1));
        let selected_workspace = computed(move || model.with(|model| model.selected.clone()));
        let workspace_selection = signal(WorkspaceSelection::connecting(
            model.with_untracked(|model| model.request),
        ));
        let selected = signal(None::<SessionKey>);
        let primary_surface = signal(true);
        let file_composing = signal(false);
        let agent_selection = signal(agent::Selection::default());
        let selection_revision = signal(0_u64);
        let agent_awaiting = signal(None::<u64>);
        let session_awaiting = signal(None::<u64>);
        let connection = match start() {
            Ok(connection) => Some(Rc::new(connection)),
            Err(error) => {
                model.update(|model| {
                    model.status = Status::WorkerUnavailable;
                    model.error = Some(error.to_string());
                });
                None
            }
        };
        let port = connection.as_ref().and_then(|connection| {
            connection
                .feature::<SessionsHandle>()
                .map(|sessions| Rc::new(sessions.mailbox().clone()) as Rc<dyn SessionPort>)
        });
        let sequencer = ComposerSequencer::default();
        let (leaf_owner, ()) = create_root(|| ());
        // create_root is detached from parent disposal in NSH 0.5.0.
        cleanup(move || leaf_owner.dispose());
        let owner = Owner::current();
        let file_mutation_registration =
            octarium_ui_files::view::files::form::register_mutations(owner);
        let state = Self {
            owner,
            model,
            selected_workspace,
            page: signal(Page::Workspace),
            explicit_workspace_navigation: signal(false),
            draft_project: signal(None),
            draft_visit: signal(0),
            draft_composing: signal(false),
            tab_activity: signal(Default::default()),
            workspace_status: signal(Default::default()),
            tab_foreground: signal(true),
            tab_foreground_revision: signal(0),
            selected,
            primary_surface,
            file_composing,
            file_opened: signal(0),
            file_activating: signal(false),
            file_navigation: Rc::default(),
            file_navigation_registration: octarium_ui_files::editor::register_window_navigation(),
            file_line_jump: signal(None),
            drag_activation: Rc::default(),
            dock_drag: drag::Coordinator::new(),
            terminal_mounts: Default::default(),
            copy: Rc::default(),
            saved_session_tab_labels: signal(None),
            connection,
            #[cfg(test)]
            fixture_editors: Rc::default(),
            port,
            hosts: signal(Vec::new()),
            instances: signal(Vec::new()),
            host_custody: Rc::default(),
            workspace_selection,
            agent_selection,
            selection_revision,
            agent_awaiting,
            session_awaiting,
            leaves: signal_with(Vec::new(), SignalEquals::Never),
            topology: signal(Tiling::default()),
            maximized_leaf: signal(None),
            placements: signal(Placements::default()),
            browser_urls: signal(Default::default()),
            closed_tabs: signal(Vec::new()),
            naming: signal_with(None, SignalEquals::Never),
            naming_fields: rename::Fields::default(),
            file_creation: octarium_ui_files::create::window::register(),
            file_mutation: file_mutation_registration.active(),
            file_mutation_registration,
            closes: signal(CloseQueue::default()),
            close_jobs: Default::default(),
            close_decisions: signal(Vec::new()),
            window_close: Default::default(),
            leaf_focus: signal(std::collections::HashMap::new()),
            content_focus: Default::default(),
            terminal_focus: Default::default(),
            send_flight: octarium_ui_message::view::SendFlightHost {
                expecting_fresh_user: signal(false),
            },
            flight_observed: Rc::default(),
            focused_content: signal(None),
            presentation: Default::default(),
            layout_checkpoint: Default::default(),
            restore_observed_layout: Default::default(),
            layout_preferences_error: signal(None),
            workspace_creation: signal_with(None, SignalEquals::Never),
            first_send: signal_with(None, SignalEquals::Never),
            project_registration: Rc::default(),
            leaf_owner,
            leaf_index: 0,
            routed: true,
            sequencer,
        };
        state.leaves.set(vec![state.leaf()]);
        state.observe_tab_activity();
        if let Some(connection) = &state.connection {
            let model_wake = connection.model_wake();
            let model_poller = state.clone();
            let model_task = spawn(async move {
                loop {
                    model_wake.notified().await;
                    batch(|| model_poller.poll_connection());
                }
            });
            cleanup(move || model_task.cancel());
            let poller = state.clone();
            // One batch per frame: the composer's steps write signals inside
            // other signals' `update` closures (an error into the model while
            // its edit FIFO is taken out). Unbatched, those writes run effects
            // synchronously, and an effect reading the taken-out signal panics.
            set_interval(Duration::from_millis(16), move || {
                batch(|| poller.poll_connection())
            });
            let stopping = connection.clone();
            cleanup(move || stopping.stop());
        }
        let previous_navigation =
            signal((primary_surface.get_untracked(), selected.get_untracked()));
        effect(move || {
            let navigation = (primary_surface.get(), selected.get());
            if previous_navigation.get_untracked() != navigation {
                previous_navigation.set(navigation);
                selection_revision.update(|revision| *revision += 1);
            }
        });
        let releasing = state.clone();
        cleanup(move || releasing.cleanup_session_hosts());
        state
    }

    /// One frame: composer submissions, then the published model, then
    /// created-session navigation, then EditAck retirement. The order is the
    /// composer's FIFO contract; see `Composer::{submit_pending, retire_applied}`.
    pub(in crate::nsh) fn poll_connection(&self) {
        self.poll_drag_activation();
        self.poll_close_jobs();
        self.poll_name();
        self.reconcile_session_hosts();
        let Some(poller) = &self.connection else {
            return;
        };
        let model = self.model;
        self.submit_session_hosts();
        let mut accepted_snapshot = false;
        if let Some(next) = poller.take().filter(|next| {
            if next.selected.is_none()
                && let Some(key) = next.archive.deselected.as_ref()
            {
                self.workspace_selection
                    .update(|selection| selection.accept_archived(next.request, key));
            }
            self.workspace_selection.with_untracked(|selection| {
                selection.publish(SelectionPublication {
                    request: next.request,
                    workspace: next.selected.as_ref(),
                    service: next.service.as_ref(),
                    connected: next.connected,
                })
            })
        }) {
            // Publish the rebased worker bytes before releasing overlays.
            // Old observation models may be discarded, but their local
            // edit success proofs travel independently of observation.
            let mut next = Model::from(next);
            next.active_file = active_file(&next, poller);
            if let Some(sessions) = poller.feature::<SessionsHandle>() {
                let pub_sessions = sessions.take_for_snapshot();
                if pub_sessions.scope.request == 0 || pub_sessions.scope.request == next.request {
                    next.apply_sessions(pub_sessions.value, true);
                }
            }
            if let Some(files) = poller.feature::<FilesHandle>() {
                let _ = files.try_take();
                let pub_files = files.snapshot();
                if pub_files.scope.request == 0 || pub_files.scope.request == next.request {
                    next.files = pub_files.value.view;
                    if next.error.is_none() {
                        next.error = pub_files.value.editor_error;
                    }
                }
            }
            if let Some(git) = poller.feature::<octarium_ui_git::runtime::GitHandle>() {
                let _ = git.try_take();
                let pub_git = git.snapshot();
                next.git = pub_git.view;
                next.workspace_git = pub_git.summaries;
            }
            let observed = next.status == Status::Observing
                && model.with_untracked(|current| current.status == Status::OpeningWorkspace);
            let request = next.request;
            let started = std::time::Instant::now();
            self.publish_accepted_model(next);
            accepted_snapshot = true;
            if observed {
                crate::logging::workspace_selection(
                    request,
                    "observing_model",
                    "ready",
                    started.elapsed(),
                );
            }
        }
        if !accepted_snapshot
            && let Some(sessions) = poller.feature::<SessionsHandle>()
            && let Some(scoped) = sessions.try_take()
        {
            let current_request = model.with_untracked(|m| m.request);
            if scoped.scope.request == 0 || scoped.scope.request == current_request {
                model.update(|m| m.apply_sessions(scoped.value, false));
                self.after_model_published();
            }
        }
        if !accepted_snapshot
            && let Some(files) = poller.feature::<FilesHandle>()
            && let Some(scoped) = files.try_take()
        {
            let current_request = model.with_untracked(|m| m.request);
            if scoped.scope.request == 0 || scoped.scope.request == current_request {
                model.update(|m| {
                    m.sessions_dirty.clear();
                    m.sessions_reset = false;
                    m.files = scoped.value.view;
                    if let Some(error) = scoped.value.editor_error {
                        m.error = Some(error);
                    }
                });
            }
        }
        if !accepted_snapshot
            && let Some(git) = poller.feature::<octarium_ui_git::runtime::GitHandle>()
            && let Some(scoped) = git.try_take()
        {
            let current_request = model.with_untracked(|m| m.request);
            model.update(|m| {
                m.sessions_dirty.clear();
                m.sessions_reset = false;
                if scoped.scope.request == 0 || scoped.scope.request == current_request {
                    m.git = scoped.value.view;
                }
                m.workspace_git = scoped.value.summaries;
            });
        }
        self.poll_file_name();
        self.poll_file_navigation();
        let active_file = model.with_untracked(|model| active_file(model, poller));
        let files_composing = self.file_composing.get_untracked();
        if model.with_untracked(|model| {
            model.active_file != active_file || model.files_composing != files_composing
        }) {
            model.update(|model| {
                model.sessions_dirty.clear();
                model.sessions_reset = false;
                model.active_file = active_file;
                model.files_composing = files_composing;
            });
        }
        // Model rejection must not skip independently retained original outcomes.
        // Neither this channel nor EditAck below is a workspace publication.
        let created = poller
            .feature::<SessionsHandle>()
            .map(|sessions| sessions.mailbox().take_created())
            .unwrap_or_default();
        self.dispatch_created_sessions(created);
        self.poll_project_registration();
        self.poll_workspace_creation();
        self.poll_first_send();
        self.drain_session_acknowledgements();
        // Recheck deferred capacity/composition/close transitions even when
        // this frame carries no new worker publication.
        self.reconcile_session_hosts();
    }

    /// Accepted worker publication, shared with in-memory lifecycle regressions.
    /// The poller performs the workspace/request acceptance check before entry.
    pub(super) fn publish_accepted_model(&self, mut next: Model) {
        // Only the file editor can change Files Tree’s composition state.
        next.files_composing = self.file_composing.get_untracked();
        self.model.set(next);
        self.after_model_published();
    }

    fn after_model_published(&self) {
        if let Some(restore) = self.restore_observed_layout.borrow().as_ref() {
            restore(self);
        }
        // Borrow the accepted publication for follow-up instead of cloning the
        // whole model. Signal reads retain this snapshot across nested writes.
        self.model.with_untracked(|next| {
            self.reconcile_session_hosts();
            self.observe_session_hosts(next.watermarks);
            let open = self.topology.with_untracked(Tiling::leaves);
            for (index, leaf) in self.leaves.get_untracked().iter().enumerate() {
                if leaf
                    .agent_awaiting
                    .get()
                    .is_some_and(|submission| next.watermarks.agent >= submission)
                {
                    leaf.agent_awaiting.set(None);
                }
                if !self.navigation_blocked() {
                    reconcile_selection(next, leaf.selected, leaf.selection_revision);
                }
                if open.contains(&LeafId(index)) {
                    self.for_leaf(index).follow_created_session(next);
                }
            }
        });
    }

    pub(in crate::nsh) fn mark_preview_mounted(
        &self,
        preview: &octarium_ui_sessions::viewport_cache::Preview,
    ) {
        preview
            .mounted
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(connection) = &self.connection {
            connection.wake_worker();
        }
    }

    #[cfg(test)]
    pub(in crate::nsh) fn fixture_unavailable() -> Self {
        Self::with_connection(|| Err(std::io::Error::other("test: no connection")))
    }

    #[cfg(test)]
    pub(in crate::nsh) fn fixture(connection: Connection) -> Self {
        Self::with_connection(|| Ok(connection))
    }
}
