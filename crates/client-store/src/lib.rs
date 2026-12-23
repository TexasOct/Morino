//! Client-owned local persistence, storage primitives, preference custody, and file drafts.

use std::sync::{OnceLock, RwLock};

use octarium_api::{BackendError, ErrorCode};
use tokio::runtime::{Builder, Handle, Runtime};
pub mod base;
pub mod coordinator;
pub mod dock;
pub mod drafts;
pub mod finalization;
pub mod instrumentation;
pub mod paths;
pub mod preferences;
pub mod state;

pub use base::PrivateBlobStore;
#[cfg(feature = "test-support")]
pub use coordinator::ClientPreferenceCommand;
pub use coordinator::{
    ClientFlushReceipt, ClientPreferenceCoordinator, ClientPreferenceFinalizeOutcome,
    DEFAULT_PERSISTENCE_DEBOUNCE, DEFAULT_PERSISTENCE_SHUTDOWN_TIMEOUT, PersistenceEvent,
    PersistenceFinalizeOutcome, WriteFence, WriterEvidence,
};
pub use drafts::GenerationDraftStore;
pub use finalization::{
    AsyncWorkerHandle, ClientPreferenceFinalization, PersistenceFinalization, WorkerHandle,
    WriterRetirement,
};
pub use paths::{
    ACTIVATION_FILE_NAME, ACTIVATION_VERSION, ActivationError, ActivationV1,
    BACKEND_BINDINGS_DIR_NAME, BACKEND_BINDINGS_FILE_NAME, BACKEND_NAMING_DIR_NAME,
    BACKEND_NAMING_FILE_NAME, BACKEND_REGISTRY_DIR_NAME, BACKEND_REGISTRY_FILE_NAME,
    CLIENT_DRAFTS_DIR_NAME, CLIENT_STATE_FILE_NAME, GENERATIONS_DIR_NAME, MAX_GENERATION_BYTES,
    MAX_METADATA_BYTES, MAX_WORKSPACES, SplitStorePaths, hex_digest, valid_generation_name,
    valid_text,
};
pub use preferences::{
    ClientNavigation, ClientPreferenceError, ClientPreferenceStore, ClientPreferences,
    ClientStateUpdate, ClientWorkspaceRemoval, FileLanguagePatch, write_client_state_atomic,
};
pub use state::{
    CLIENT_STATE_VERSION, ClientBackendState, ClientStateError, ClientStateV4, RegistryProjection,
    RegistryView, valid_workspace_reference,
};

pub static SPLIT_STORE_WRITE_LOCK: RwLock<()> = RwLock::new(());

pub fn standalone_runtime() -> Result<&'static Handle, BackendError> {
    static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .thread_name("octarium-store-tasks")
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map(Runtime::handle)
        .map_err(|error| BackendError::new(ErrorCode::WorkerFailed, error.as_str()))
}
