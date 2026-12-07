//! Sessions runtime and window plugin installation, handle, and lifecycle callbacks.

use std::sync::{Arc, atomic::Ordering, mpsc};
#[cfg(feature = "test-support")]
use std::sync::{Mutex, atomic::AtomicUsize};

use octarium_logging::Logger;
use octarium_ui_plugin::{
    api::{
        runtime::{FeatureRuntime, RequestGate, RuntimeEnv},
        workspace_window::WorkspaceWindowPlugin,
    },
    host::runtime::{FeatureHandles, FeatureRegistry},
    plugin::Plugin,
};

use crate::{
    controller::{DraftFactory, SessionDraftStore, mailbox},
    runtime::SessionsWorkspaceOwner,
    viewport_cache,
};

mod handle;
mod publication;
mod request_gate;
mod runtime;
mod tab;
mod workspace_window;

#[cfg(test)]
mod tests;

pub use self::{
    handle::SessionsHandle,
    publication::{SessionsPublication, SessionsSlot},
    runtime::SessionsFeature,
    tab::{
        SessionRowFacts, SessionTabHost, drag_identity as session_drag_identity,
        primary as session_primary, restore_host as session_restore_host,
        restore_selection as session_restore_selection, select as session_select,
    },
    workspace_window::{SessionsPlugin, SessionsWindowHost},
};

fn build<O: SessionsWorkspaceOwner>(
    env: &RuntimeEnv,
    runtime: tokio::runtime::Handle,
    logger: Option<Logger>,
) -> (
    SessionsHandle,
    Box<dyn RequestGate>,
    Box<dyn FeatureRuntime>,
) {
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
    let feature = Box::new(SessionsFeature::<O>::new(
        env.clone(),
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
    ));
    (
        handle,
        Box::new(request_gate::SessionsStopGate(mailbox)),
        feature,
    )
}

/// Install the Sessions runtime plugin, its non-blocking UI handle, and its shutdown gate.
pub fn install<O: SessionsWorkspaceOwner>(
    env: &RuntimeEnv,
    handles: &mut FeatureHandles,
    registry: &mut FeatureRegistry,
    runtime: tokio::runtime::Handle,
    logger: Option<Logger>,
) {
    let (handle, gate, feature) = build::<O>(env, runtime, logger);
    handles.insert(handle);
    handles.register_gate(gate);
    registry.register(feature);
}

pub fn plugin<C, S, O: SessionsWorkspaceOwner>(
    env: Option<&RuntimeEnv>,
    runtime: Option<tokio::runtime::Handle>,
    logger: Option<Logger>,
) -> Plugin<C, S, SessionsHandle>
where
    SessionsPlugin: WorkspaceWindowPlugin<C, S>,
{
    let (handle, gate, feature) = match env {
        Some(env) => {
            let runtime =
                runtime.expect("tokio runtime handle required when RuntimeEnv is present");
            let (handle, gate, feature) = build::<O>(env, runtime, logger);
            (Some(handle), Some(gate), Some(feature))
        }
        None => (None, None, None),
    };
    Plugin {
        feature,
        gate,
        window: Some(Box::new(SessionsPlugin)),
        kinds: &[crate::tab::KIND_ID],
        handle,
    }
}
