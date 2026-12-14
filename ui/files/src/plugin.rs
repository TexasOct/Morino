//! Files runtime and window plugin installation, handles, and lifecycle callbacks.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
};

use octarium_ui_core::runtime::worker::RuntimeEnv;

use crate::{
    create::coordinator::Coordinator,
    runtime::{DraftPersistenceHost, FilesWorkspaceOwner},
};

mod archive;
mod handle;
pub mod identity;
mod publication;
pub mod runtime;

#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "test-support"))]
pub use self::handle::FileCreateTicket;
pub use self::{
    handle::{FilesHandle, FilesPublications},
    publication::FilesPublication,
    runtime::FilesFeature,
};

/// Build the Files worker and the UI handle that shares its mailbox.
///
/// The caller installs the worker in the runtime and hands the handle to the
/// window half, so both sides speak to the same `FilesFeature`.
pub fn build<O, H>(env: &RuntimeEnv, host: H) -> (FilesHandle<O>, FilesFeature<O, H>)
where
    O: FilesWorkspaceOwner,
    H: DraftPersistenceHost<O>,
{
    let file_creates = Coordinator::default();
    let file_create_ingress = file_creates.ingress();
    #[cfg(any(test, feature = "test-support"))]
    let file_create_probe = file_creates.clone();
    let editors = Arc::new(Mutex::new(HashMap::new()));
    let requests = Arc::new(Mutex::new(HashMap::new()));
    let preferences = Arc::new(Mutex::new(None));
    let publisher = publication::Publisher::new(env.ui_wake.clone());
    let (tx, rx) = mpsc::sync_channel(16);

    let handle = FilesHandle {
        env: env.clone(),
        commands: tx,
        editors: editors.clone(),
        requests: requests.clone(),
        file_create_ingress: file_create_ingress.clone(),
        preferences: preferences.clone(),
        publisher: publisher.clone(),
        #[cfg(any(test, feature = "test-support"))]
        file_create_probe,
        #[cfg(any(test, feature = "test-support"))]
        refresh_attempts: Arc::new(Mutex::new(Vec::new())),
        #[cfg(any(test, feature = "test-support"))]
        submitted_intents: Arc::new(Mutex::new(Vec::new())),
    };
    let feature = FilesFeature::new(
        env.clone(),
        host,
        rx,
        file_creates,
        editors,
        requests,
        preferences,
        publisher,
    );
    (handle, feature)
}
