//! Sessions runtime and window plugin installation, handle, and lifecycle callbacks.

#[cfg(feature = "test-support")]
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, atomic::Ordering, mpsc};

use octarium_logging::Logger;
use octarium_ui_plugin::compose::{Plugin, WorkerInstall};
use octarium_ui_runtime::worker::{RuntimeEnv, WorkerPlugin};

use crate::{
    controller::{DraftFactory, SessionDraftStore, mailbox},
    reading::viewport_cache,
    runtime::SessionsWorkspaceOwner,
};

mod handle;
mod prewarm;
mod publication;
mod runtime;
pub mod workspace_window;

#[cfg(test)]
mod tests;

pub use self::{
    handle::SessionsHandle,
    publication::{SessionsPublication, SessionsSlot},
    runtime::SessionsFeature,
    workspace_window::window,
};

/// Build the Sessions worker and the UI handle that shares its mailbox.
///
/// The caller installs the worker in the runtime and hands the handle to the
/// window half, so both sides speak to the same feature.
/// The workspace owner arrives with the scope attachment, so the feature is
/// built once per runtime and adopts whichever workspace is attached.
pub fn build<O: SessionsWorkspaceOwner>(
    env: &RuntimeEnv,
    runtime: tokio::runtime::Handle,
    logger: Option<Logger>,
) -> (SessionsHandle, SessionsFeature<O>) {
    let (mailbox, mut init) = mailbox::channel_init();
    if let Some(logger) = logger {
        init = init.with_logger(logger);
    }
    let wake_notify = env.worker_notify.clone();
    init = init.with_wake(Arc::new(move || wake_notify.notify_one()));
    let inbox = init.into_inbox();
    let draft_root = env.client_directory.join("session-drafts-v1");
    let draft_runtime = runtime.clone();
    let draft_factory = DraftFactory::new(move |key| {
        SessionDraftStore::new(
            draft_root.clone(),
            octarium_api::DraftScope::new(
                key.workspace.backend.clone(),
                key.workspace.workspace.clone(),
            ),
        )
        .start_on(&draft_runtime)
    });
    let reading_demand = crate::controller::details::DemandSlot::default();
    let publication = Arc::new(SessionsSlot::new(env.ui_wake.clone()));
    let mailbox = Arc::new(mailbox);
    let (cmd_tx, cmd_rx) = mpsc::sync_channel(16);
    #[cfg(feature = "test-support")]
    let test_close_authorities = Arc::new(Mutex::new(Vec::new()));
    #[cfg(feature = "test-support")]
    let test_sessions_seed = Arc::new(Mutex::new(None));
    #[cfg(feature = "test-support")]
    let pending_closes = Arc::new(AtomicUsize::new(0));

    let handle = SessionsHandle {
        mailbox: mailbox.clone(),
        reading_demand: reading_demand.clone(),
        request: env.request.clone(),
        stop: env.stop.clone(),
        worker_notify: env.worker_notify.clone(),
        commands: cmd_tx,
        publication: publication.clone(),
        #[cfg(feature = "test-support")]
        test_close_authorities: test_close_authorities.clone(),
        #[cfg(feature = "test-support")]
        test_sessions_seed: test_sessions_seed.clone(),
        #[cfg(feature = "test-support")]
        pending_closes: pending_closes.clone(),
    };

    viewport_cache::remove_legacy_excerpt_cache(&env.client_directory);
    let viewport_cache = viewport_cache::Cache::memory();
    let bookmarks = viewport_cache::Cache::open_bookmarks(env.client_directory.clone());

    let _ = env.request.load(Ordering::Acquire);
    let feature = SessionsFeature::<O>::new(
        env.clone(),
        mailbox.clone(),
        runtime,
        inbox,
        reading_demand,
        cmd_rx,
        publication,
        viewport_cache,
        bookmarks,
        draft_factory,
        #[cfg(feature = "test-support")]
        test_close_authorities,
        #[cfg(feature = "test-support")]
        test_sessions_seed,
        #[cfg(feature = "test-support")]
        pending_closes,
    );
    (handle, feature)
}

/// Build the Sessions plugin from explicit dependencies.
///
/// `env` and `runtime` are the runtime services, and the handle is shared with
/// the window half. A missing `env` builds the offline window plugin with no
/// worker. The workspace owner arrives with the scope attachment.
pub fn plugin<O: SessionsWorkspaceOwner>(
    env: Option<&RuntimeEnv>,
    runtime: Option<tokio::runtime::Handle>,
    logger: Option<Logger>,
) -> Plugin {
    let (handle, feature) = match env {
        Some(env) => {
            let runtime =
                runtime.expect("tokio runtime handle required when RuntimeEnv is present");
            let (handle, feature) = build::<O>(env, runtime, logger);
            (
                Some(handle),
                Some(Box::new(feature) as Box<dyn WorkerPlugin>),
            )
        }
        None => (None, None),
    };
    let mut plugin = Plugin::new(octarium_ui_plugin_wire::PluginManifest::builtin(
        "octarium.sessions",
        workspace_window::kinds(),
    ))
    .window(workspace_window::window(handle));
    if let Some(feature) = feature {
        // The composition root may mount one window and one worker; the
        // feature is handed over exactly once.
        let feature = Mutex::new(Some(feature));
        plugin = plugin.worker(Box::new(move |_: &WorkerInstall<'_>| {
            feature
                .lock()
                .map_err(|_| {
                    octarium_ui_window::plugin::PluginError::DuplicatePlugin(
                        "octarium.sessions".to_owned(),
                    )
                })?
                .take()
                .ok_or_else(|| {
                    octarium_ui_window::plugin::PluginError::DuplicatePlugin(
                        "octarium.sessions".to_owned(),
                    )
                })
        }));
    }
    plugin
}
