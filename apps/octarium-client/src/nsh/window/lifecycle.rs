//! Window initialization, polling and accepted model publication.
use super::*;

mod plugins;
#[cfg(test)]
mod tests;

pub(crate) fn install_client_features() -> crate::runtime::ClientInstaller {
    Box::new(|env, owner, workers| {
        let (git, git_worker) = octarium_ui_git::plugin::install(env)?;
        owner.git = Some(git);
        workers.register(git_worker);

        let (terminal, terminal_worker) =
            octarium_ui_terminal::plugin::build::<crate::RemoteWorkspace>(env);
        owner.terminal = Some(terminal);
        workers.register(Box::new(terminal_worker));

        let (files, files_worker) = octarium_ui_files::plugin::build::<crate::RemoteWorkspace, _>(
            env,
            crate::preferences::ClientDraftPersistenceHost,
        );
        owner.files = Some(files);
        workers.register(Box::new(files_worker));

        let (sessions, sessions_worker) =
            octarium_ui_sessions::plugin::build::<crate::RemoteWorkspace>(
                env,
                crate::async_runtime::runtime().clone(),
                crate::logging::logger(),
            );
        owner.sessions = Some(sessions);
        workers.register(Box::new(sessions_worker));
        Ok(())
    })
}

impl ViewState {
    /// Install the client's plugin list into this window's kernel host.
    ///
    /// Runs once the shell has its settings panel; a refused install is a
    /// startup diagnostic, not a panic, so the window keeps running with the
    /// refused feature absent.
    pub(crate) fn install_plugins(
        &self,
        settings: octarium_ui_settings::view::panel::SettingsPanel,
    ) {
        let git = self.connection.as_ref().and_then(|connection| {
            connection
                .feature::<octarium_ui_git::plugin::GitHandle>()
                .cloned()
        });
        let deps = super::super::plugins::ClientDeps {
            window: self.clone(),
            settings: Some(settings),
            git,
        };
        let list = super::super::plugins::plugins(&deps);
        let mut host = octarium_ui_plugin::compose::PluginHost::new();
        for plugin in list {
            if let Err(error) = host.install(plugin) {
                self.layout_preferences_error.set(Some(error.to_string()));
                return;
            }
        }
        let commands: Rc<dyn octarium_ui_window::plugin::WindowCommands> = Rc::new(self.clone());
        let install = octarium_ui_plugin::compose::WindowInstall {
            owner: &self.owner,
            bus: &self.bus,
            commands: &commands,
        };
        match host.mount(&install) {
            Ok(window) => {
                let _ = self.window.set(window);
                self.install_logical_identity();
            }
            Err(error) => self.layout_preferences_error.set(Some(error.to_string())),
        }
    }

    /// Install the kind-owned logical identity once the window plugins are
    /// mounted. The resolver reaches the host through a weak reference so the
    /// placements do not keep the window alive.
    pub(crate) fn install_logical_identity(&self) {
        let window = Rc::downgrade(&self.window);
        self.placements.update(|placements| {
            let next = std::mem::take(placements).with_logical(move |resource| {
                let window = window.upgrade()?;
                let host = window.get()?;
                host.tab(&resource.kind)?.logical(resource)
            });
            *placements = next;
        });
    }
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
        let bus = Rc::new(octarium_ui_window::window::EventBus::new());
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
            files_activating: signal(false),
            primary_surface,
            drag_activation: Rc::default(),
            dock_drag: drag::Coordinator::new(),
            copy: Rc::default(),
            window: Rc::new(std::cell::OnceCell::new()),
            feedback: Rc::default(),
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
            placements: signal(Placements::default()),
            closed_tabs: signal(Vec::new()),
            naming: signal_with(None, SignalEquals::Never),
            naming_fields: rename::Fields::default(),
            closes: signal(CloseQueue::default()),
            close_jobs: Default::default(),
            close_decisions: signal(Vec::new()),
            window_close: Default::default(),
            leaf_focus: signal(std::collections::HashMap::new()),
            content_focus: Default::default(),
            focused_content: signal(None),
            presentation: Default::default(),
            layout_checkpoint: Default::default(),
            restore_observed_layout: Default::default(),
            bus,
            navigation_overlay: Rc::default(),
            layout_preferences_error: signal(None),
            project_registration: Rc::default(),
            leaf_owner,
            leaf_index: 0,
            routed: true,
        };
        #[cfg(test)]
        super::states::install_test_states_for(&state);
        state.register_feature_events();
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
            // Owner disposal may already have released the signals the frame
            // reads; there is nothing left to clean then.
            if releasing.owner.is_live() {
                releasing.frame_window(false, octarium_ui_window::plugin::FramePhase::Cleanup);
                releasing.sessions_cleanup();
            }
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
        self.frame_window(false, octarium_ui_window::plugin::FramePhase::Pre);
        self.sessions_pre_frame();
        let Some(poller) = &self.connection else {
            return;
        };
        let model = self.model;
        self.frame_window(false, octarium_ui_window::plugin::FramePhase::Snapshot);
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
        let _facts = model.with_untracked(super::model::Facts::of);
        let published = self.frame_window(
            accepted_snapshot,
            octarium_ui_window::plugin::FramePhase::Poll,
        );
        self.sessions_after_frame(published);
    }

    /// Run one frame phase through the installed window plugins.
    fn frame_window(
        &self,
        accepted_snapshot: bool,
        phase: octarium_ui_window::plugin::FramePhase,
    ) -> bool {
        let Some(window) = self.window.get() else {
            return false;
        };
        self.model.with_untracked(|model| {
            let host = octarium_ui_plugin_wire::HostFacts {
                request: model.request,
                service: model.service.as_ref(),
                selected: model.selected.as_ref(),
                connected: model.connected,
                observing: matches!(model.status, Status::Observing),
                accepted_snapshot,
            };
            let commands: Rc<dyn octarium_ui_window::plugin::WindowCommands> =
                Rc::new(self.clone());
            let cx = octarium_ui_window::plugin::FrameCx {
                host,
                bus: &self.bus,
                commands: &commands,
            };
            let published = window.frame(&cx, phase).published();
            // Facts published by handlers run at the phase boundary, never on
            // the handler's own stack.
            self.bus.drain();
            published
        })
    }

    /// Accepted worker publication, shared with in-memory lifecycle regressions.
    /// The poller performs the workspace/request acceptance check before entry.
    pub(super) fn publish_accepted_model(&self, next: Model) {
        self.frame_window(true, octarium_ui_window::plugin::FramePhase::PublishBefore);
        self.model.set(next);
        self.on_model_published();
    }

    pub(super) fn on_model_published(&self) {
        if let Some(restore) = self.restore_observed_layout.borrow().as_ref() {
            restore(self);
        }
        // Plugins read their own state, so the after-publish phase needs no
        // copy of the model.
        self.frame_window(true, octarium_ui_window::plugin::FramePhase::PublishAfter);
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
