//! The thin composition root.
//!
//! It owns the surface frame, the plugin registry and one generic backend
//! bridge. The catalog below installs feature providers and their connection
//! adapters through the Surface registry and service container.

use crate::{
    composition::{
        daemon_bridge::bridge as daemon_bridge, plugins::install_plugins,
        services::install_connection_services,
    },
    runtime::{Connection, Snapshot},
};
use nsh_core::prelude::{Signal, batch, cleanup, computed, signal, spawn};
use octarium_ui_runtime::{
    scope::ScopeStamp,
    surface_worker::{SurfaceUpdates, start_workers},
};
use octarium_ui_surface::{
    frame::{FrameLayoutDocument, FrameServices, FrameState, WorkspaceFrame},
    plugin::{DaemonBridge, HostBridge, HostSnapshot, PluginRegistry},
};
use std::{
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

/// Generic host assembly for the desktop client.
pub struct AppHost {
    registry: PluginRegistry,
    services: FrameServices,
    post_frame: Option<Box<dyn FnOnce(HostBridge)>>,
}

impl AppHost {
    /// A host with every built-in plugin installed and no backend attached.
    pub fn new(settings: octarium_ui_settings::view::panel::SettingsPanel) -> Self {
        Self::with_services(settings, None, None)
    }

    pub fn with_services(
        settings: octarium_ui_settings::view::panel::SettingsPanel,
        file_tree_preferences: Option<
            Arc<dyn octarium_ui_files::runtime::FileTreePreferencesStore>,
        >,
        syntax: Option<octarium_ui_syntax::service::SyntaxService>,
    ) -> Self {
        use nsh_core::prelude::provide_context;
        use octarium_ui_sessions::composer::view::{ComposerFont, ComposerShortcuts};
        let mut registry = PluginRegistry::new();
        let services = FrameServices::default();
        if let Some(syntax) = syntax {
            services.services.register(Rc::new(syntax));
        }
        octarium_ui_theme::occlusion::Occlusion::install();
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        super::preferences::provide(&settings);
        provide_context(ComposerShortcuts(settings.shortcuts()));
        provide_context(ComposerFont(settings.resolved_ui_font_family()));
        let post_frame = install_plugins(&mut registry, &services, settings, file_tree_preferences);
        Self {
            registry,
            services,
            post_frame: Some(post_frame),
        }
    }

    /// Start the plugin workers on the same connection as the workspace.
    pub fn connect(
        &mut self,
        snapshot: &mut HostSnapshot,
        local_ready: Arc<AtomicBool>,
    ) -> ClientLink {
        let model = signal(Snapshot::connecting(1));
        snapshot.connected = computed(move || model.with(|m| m.connected));
        snapshot.connection_epoch = computed(move || model.with(|m| m.request));
        snapshot.workspace_id = computed(move || {
            model.with(|m| {
                m.selected
                    .as_ref()
                    .and_then(|key| serde_json::to_string(key).ok())
            })
        });
        #[cfg(target_os = "ios")]
        if super::process::offline_preview() {
            return ClientLink {
                model,
                connection: None,
            };
        }
        #[cfg(target_os = "macos")]
        let profile = super::process::startup_profile();
        #[cfg(not(target_os = "macos"))]
        let profile = None;

        let updates = Rc::new(SurfaceUpdates::default());
        let services = self.services.services.clone();
        services.register(updates.clone());
        let registry = std::mem::take(&mut *self.services.workers.borrow_mut());
        let result = Connection::start(
            super::process::profile(),
            profile,
            local_ready,
            Box::new(move |env, _, workers| {
                let (kept, plugins) = start_workers(registry, Rc::new(env.clone()), services, None);
                for plugin in plugins {
                    workers.register(plugin);
                }
                cleanup(move || {
                    for (_, handle) in kept {
                        handle.shutdown();
                    }
                });
                Ok(())
            }),
        );
        let connection = match result {
            Ok(connection) => Rc::new(connection),
            Err(error) => {
                model.update(|m| m.error = Some(error.to_string()));
                return ClientLink {
                    model,
                    connection: None,
                };
            }
        };
        self.services.daemon = daemon_bridge(&connection, model);
        install_connection_services(&self.services, &connection, model);
        let locale = snapshot.locale;
        let localized = connection.clone();
        nsh_core::prelude::effect(move || {
            localized.set_locale(locale.with(|i| i.borrow().locale()))
        });
        let reader = connection.clone();
        let wake = connection.model_wake();
        let poll = Rc::new(move || {
            batch(|| {
                if let Some(next) = reader.take() {
                    model.set(next);
                }
                let scope = model.with_untracked(|m| ScopeStamp {
                    request: m.request,
                    service: m.service.clone().filter(|_| m.connected),
                    workspace: m.selected.clone(),
                });
                updates.poll(&scope);
            });
        });
        let notified = poll.clone();
        let task = spawn(async move {
            loop {
                wake.notified().await;
                notified();
            }
        });
        // A native edit and a contended mailbox need a retry even without a
        // new daemon snapshot. Keep those retries in the same batch as wakes.
        nsh_core::prelude::set_interval(std::time::Duration::from_millis(16), move || poll());
        let stopping = connection.clone();
        cleanup(move || {
            task.cancel();
            stopping.stop();
        });
        ClientLink {
            model,
            connection: Some(connection),
        }
    }

    pub fn on_command(&mut self, wake: impl Fn() + 'static) {
        self.services.command_wake = Some(Rc::new(wake));
    }

    pub fn register_service<T: 'static>(&self, service: Rc<T>) {
        self.services.services.register(service);
    }

    /// Attach the client's one generic backend transport.
    #[allow(dead_code)]
    pub fn with_daemon(mut self, daemon: DaemonBridge) -> Self {
        self.services.daemon = daemon;
        self
    }

    /// Build the frame this host mounts.
    pub fn into_frame(mut self, snapshot: HostSnapshot, viewport: [f32; 4]) -> WorkspaceFrame {
        let state = FrameState::new(self.registry, snapshot, self.services, viewport);
        if let Some(post_frame) = self.post_frame.take() {
            post_frame(state.host_bridge());
        }
        WorkspaceFrame::new(state)
    }

    /// Build a frame and restore only the current surface schema.
    ///
    /// Invalid JSON and older schemas are deliberately ignored so a damaged
    /// or stale layout cannot prevent the workspace from opening.
    pub fn into_frame_with_layout(
        self,
        snapshot: HostSnapshot,
        viewport: [f32; 4],
        saved: Option<&str>,
    ) -> WorkspaceFrame {
        let mut frame = self.into_frame(snapshot, viewport);
        if let Some(saved) = saved
            && let Ok(document) = FrameLayoutDocument::from_json(saved)
        {
            let _ = frame.restore_layout(&document);
        }
        frame
    }

    /// Serialize exactly the V2 document owned by the surface frame.
    pub fn layout_json(frame: &WorkspaceFrame) -> String {
        frame.layout_document().to_json()
    }
}

#[derive(Clone)]
pub(super) struct ClientLink {
    pub model: Signal<Snapshot>,
    pub connection: Option<Rc<Connection>>,
}
