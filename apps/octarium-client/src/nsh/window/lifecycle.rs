//! Window initialization, polling and accepted model publication.
use super::*;

mod plugins;
#[cfg(test)]
mod tests;

pub(super) fn client_plugins(
    env: Option<&octarium_ui_runtime::feature::RuntimeEnv>,
) -> std::io::Result<Vec<octarium_ui_workspace::window::Registration<ViewState>>> {
    use octarium_ui_workspace::window::registration;
    Ok(vec![
        registration(octarium_ui_git::plugin::plugin(env)?),
        registration(octarium_ui_terminal::plugin::plugin::<
            _,
            crate::RemoteWorkspace,
        >(env)),
        registration(octarium_ui_files::plugin::plugin::<
            _,
            crate::RemoteWorkspace,
            _,
        >(
            env, crate::preferences::ClientDraftPersistenceHost
        )),
        registration(octarium_ui_sessions::plugin::plugin::<
            _,
            crate::RemoteWorkspace,
        >(
            env,
            env.is_some()
                .then(|| crate::async_runtime::runtime().clone()),
            env.is_some().then(crate::logging::logger).flatten(),
        )),
    ])
}

pub(crate) fn install_client_features() -> octarium_ui_runtime::feature::FeatureInstaller {
    Box::new(|env, handles, registry| {
        for plugin in client_plugins(Some(env))? {
            plugin.install_runtime(handles, registry);
        }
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

    pub(crate) fn window_feature<H: 'static>(&self) -> Option<&H> {
        self.window_features.get::<H>()
    }

    pub(crate) fn browser_window(&self) -> &BrowserWindow {
        self.window_feature::<BrowserWindow>()
            .expect("browser window feature installed")
    }

    pub(crate) fn files_window(&self) -> &FilesWindow {
        self.window_feature::<FilesWindow>()
            .expect("files window feature installed")
    }

    pub(crate) fn sessions_window(&self) -> &SessionsWindow {
        self.window_feature::<SessionsWindow>()
            .expect("sessions window feature installed")
    }

    pub(crate) fn terminal_window(&self) -> &TerminalWindow {
        self.window_feature::<TerminalWindow>()
            .expect("terminal window feature installed")
    }

    pub(crate) fn navigation_blocked(&self) -> bool {
        self.draft_composing.get() || super::kinds::any_blocks_navigation(self)
    }

    pub(crate) fn composition_blocked(&self) -> Memo<bool> {
        let state = self.clone();
        computed(move || state.navigation_blocked())
    }

    pub(crate) fn new(local_ready: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        #[cfg(target_os = "ios")]
        if crate::nsh::process::offline_preview() {
            return Self::without_worker(local_ready);
        }
        #[cfg(target_os = "macos")]
        let startup_profile = crate::nsh::process::startup_profile();
        #[cfg(not(target_os = "macos"))]
        let startup_profile = None;
        Self::with_connection(|| {
            Connection::start(
                crate::nsh::process::profile(),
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
        let (leaf_owner, ()) = create_root(|| ());
        // create_root is detached from parent disposal in NSH 0.5.0.
        cleanup(move || leaf_owner.dispose());
        let owner = Owner::current();
        let workspace_mount = Rc::new(plugins::install_workspace_window_plugins());
        let mut window_features = octarium_ui_window::feature::WindowFeatureHandles::default();
        let browser_window = BrowserWindow::default();
        window_features.insert(browser_window);
        let files_window = FilesWindow::new(owner);
        window_features.insert(files_window);
        let sessions_window = SessionsWindow::new(
            connection
                .as_ref()
                .and_then(|connection| connection.feature::<SessionsHandle>()),
        );
        window_features.insert(sessions_window);
        let terminal_window = TerminalWindow::default();
        window_features.insert(terminal_window);
        let tab_registry = Rc::new(super::tabs::registry());
        super::tabs::assert_declared(&tab_registry, &workspace_mount);
        let stores = Rc::new(octarium_ui_window::slot::create_stores(
            workspace_mount.store_factories(),
            &owner,
        ));
        let state = Self {
            owner,
            no_features: Default::default(),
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
            drag_activation: Rc::default(),
            dock_drag: drag::Coordinator::new(),
            copy: Rc::default(),
            connection,
            #[cfg(test)]
            fixture_editors: Rc::default(),
            workspace_selection,
            agent_selection,
            selection_revision,
            agent_awaiting,
            session_awaiting,
            leaves: signal_with(Vec::new(), SignalEquals::Never),
            topology: signal(Tiling::default()),
            maximized_leaf: signal(None),
            placements: signal(Placements::default().with_logical(super::tabs::pane::logical_key)),
            closed_tabs: signal(Vec::new()),
            naming: signal_with(None, SignalEquals::Never),
            naming_fields: rename::Fields::default(),
            closes: signal(CloseQueue::default()),
            close_jobs: Default::default(),
            close_decisions: signal(Vec::new()),
            window_close: Default::default(),
            leaf_focus: signal(std::collections::HashMap::new()),
            content_focus: Default::default(),
            tab_registry,
            window_features: Rc::new(window_features),
            workspace_mount,
            stores,
            focused_content: signal(None),
            presentation: Default::default(),
            layout_checkpoint: Default::default(),
            restore_observed_layout: Default::default(),
            layout_preferences_error: signal(None),
            project_registration: Rc::default(),
            leaf_owner,
            leaf_index: 0,
            routed: true,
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
        cleanup(move || {
            releasing
                .workspace_mount
                .cleanup(&releasing, &releasing.frame_services());
            releasing.sessions_cleanup()
        });
        state
    }

    /// One frame: composer submissions, then the published model, then
    /// created-session navigation, then EditAck retirement. The order is the
    /// composer's FIFO contract; see `Composer::{submit_pending, retire_applied}`.
    pub(in crate::nsh) fn poll_connection(&self) {
        self.poll_drag_activation();
        self.poll_close_jobs();
        self.poll_name();
        self.workspace_mount.pre_frame(self, &self.frame_services());
        self.sessions_pre_frame();
        let Some(poller) = &self.connection else {
            return;
        };
        let model = self.model;
        self.workspace_mount
            .before_snapshot(self, &self.frame_services());
        self.sessions_before_snapshot();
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
            let next = Model::from(next);
            let snapshot_facts = super::model::Facts::of(&next);
            self.workspace_mount.apply_snapshot(
                self,
                &self.frame_services(),
                &snapshot_facts.host(false),
            );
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
        self.poll_project_registration();
        if self.connection.is_some() {
            // The file name and navigation exchanges settle before the frame's
            // slots are read, so the polls stay ahead of the plugin pass.
            self.poll_file_name();
            self.poll_file_navigation();
        }
        let facts = model.with_untracked(super::model::Facts::of);
        let facts = facts.host(accepted_snapshot);
        let published = self
            .workspace_mount
            .poll_frame(self, &self.frame_services(), &facts);
        self.sessions_after_frame(published);
        // The Files and Sessions stores each own their publication's diagnostic;
        // the window shows them once and keeps one error slot.
        if let Some(error) = octarium_ui_files::store::take_error(&self.stores) {
            model.update(|model| model.error = Some(error));
        }
        if let Some(error) = octarium_ui_sessions::store::take_error(&self.stores) {
            model.update(|model| model.error = Some(error));
        }
    }

    /// The tables a plugin reads while the window calls it.
    fn frame_services(&self) -> octarium_ui_window::window::FrameServices<'_> {
        octarium_ui_window::window::FrameServices {
            stores: &self.stores,
            features: self.feature_handles(),
            window: &self.window_features,
        }
    }

    /// The feature handle table for this frame, empty while disconnected.
    fn feature_handles(&self) -> &octarium_ui_runtime::feature::FeatureHandles {
        self.connection
            .as_ref()
            .map_or(&self.no_features, |connection| connection.feature_handles())
    }

    /// Accepted worker publication, shared with in-memory lifecycle regressions.
    /// The poller performs the workspace/request acceptance check before entry.
    pub(super) fn publish_accepted_model(&self, next: Model) {
        self.workspace_mount.publish(
            self,
            &self.frame_services(),
            octarium_ui_workspace::window::FramePhase::PublishBefore,
        );
        self.model.set(next);
        self.on_model_published();
    }

    pub(super) fn on_model_published(&self) {
        if let Some(restore) = self.restore_observed_layout.borrow().as_ref() {
            restore(self);
        }
        // Plugins read their own stores, so the after-publish phase needs no
        // copy of the model.
        self.workspace_mount.publish(
            self,
            &self.frame_services(),
            octarium_ui_workspace::window::FramePhase::PublishAfter,
        );
        self.sessions_publish_after();
    }

    pub(in crate::nsh) fn mark_preview_mounted(
        &self,
        preview: &octarium_ui_sessions::reading::viewport_cache::Preview,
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
