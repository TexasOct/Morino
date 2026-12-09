//! Files runtime and window plugin installation, handles, and lifecycle callbacks.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
};

use octarium_ui_plugin::{
    api::runtime::{FeatureRuntime, RequestGate, RuntimeEnv},
    host::runtime::{FeatureHandles, FeatureRegistry},
    plugin::Plugin,
};

use crate::{
    create::coordinator::Coordinator,
    runtime::{DraftPersistenceHost, FilesWorkspaceOwner},
};

mod archive;
mod handle;
mod publication;
mod request_gate;
mod runtime;
mod workspace_window;

#[cfg(test)]
mod tests;

#[cfg(feature = "test-support")]
pub use self::handle::FileCreateTicket;
pub use self::{
    handle::{FilesHandle, FilesPublications},
    publication::FilesPublication,
    runtime::FilesFeature,
    workspace_window::FilesPlugin,
};

fn build<O, H>(
    env: &RuntimeEnv,
    host: H,
) -> (
    FilesHandle<O>,
    Box<dyn RequestGate>,
    Box<dyn FeatureRuntime>,
)
where
    O: FilesWorkspaceOwner,
    H: DraftPersistenceHost<O>,
{
    let file_creates = Coordinator::default();
    let file_create_ingress = file_creates.ingress();
    #[cfg(feature = "test-support")]
    let file_create_probe = file_creates.clone();
    let editors = Arc::new(Mutex::new(HashMap::new()));
    let preferences = Arc::new(Mutex::new(None));
    let publisher = publication::Publisher::new(env.ui_wake.clone());
    let (tx, rx) = mpsc::sync_channel(16);

    let handle = FilesHandle {
        env: env.clone(),
        commands: tx,
        editors: editors.clone(),
        file_create_ingress: file_create_ingress.clone(),
        preferences: preferences.clone(),
        publisher: publisher.clone(),
        #[cfg(feature = "test-support")]
        file_create_probe,
        #[cfg(feature = "test-support")]
        refresh_attempts: Arc::new(Mutex::new(Vec::new())),
        #[cfg(feature = "test-support")]
        submitted_intents: Arc::new(Mutex::new(Vec::new())),
    };
    let feature = Box::new(FilesFeature::new(
        env.clone(),
        host,
        rx,
        file_creates,
        editors,
        preferences,
        publisher,
    ));
    (
        handle,
        Box::new(request_gate::FileCreateGate(file_create_ingress)),
        feature,
    )
}

/// Install the Files runtime plugin, request gate, and UI handle into the
/// shared `octarium-ui-runtime` containers.
pub fn install<O, H>(
    env: &RuntimeEnv,
    handles: &mut FeatureHandles,
    registry: &mut FeatureRegistry,
    host: H,
) where
    O: FilesWorkspaceOwner,
    H: DraftPersistenceHost<O>,
{
    let (handle, gate, feature) = build(env, host);
    // The window plugin reads publications through the owner-free view.
    handles.insert(handle.publications());
    handles.insert(handle);
    handles.register_gate(gate);
    registry.register(feature);
}

pub fn plugin<O, H>(env: Option<&RuntimeEnv>, host: H) -> Plugin<FilesHandle<O>>
where
    O: FilesWorkspaceOwner,
    H: DraftPersistenceHost<O>,
{
    let (handle, gate, feature) = match env {
        Some(env) => {
            let (handle, gate, feature) = build(env, host);
            (Some(handle), Some(gate), Some(feature))
        }
        None => (None, None, None),
    };
    let extra_handles = handle
        .as_ref()
        .map(|handle| {
            let publications = handle.publications();
            Box::new(move |handles: &mut FeatureHandles| handles.insert(publications))
                as Box<dyn FnOnce(&mut FeatureHandles)>
        })
        .into_iter()
        .collect();
    Plugin {
        feature,
        gate,
        window: Some(Box::new(FilesPlugin)),
        extra_handles,
        manifest: octarium_ui_plugin_wire::PluginManifest::builtin(
            "octarium.files",
            vec![crate::view::files::KIND_ID],
        ),
        handle,
    }
}
