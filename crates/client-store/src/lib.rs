//! Client-owned local persistence, storage primitives, preference custody, and file drafts.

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
    ClientRemovalReceipt, DEFAULT_PERSISTENCE_DEBOUNCE, DEFAULT_PERSISTENCE_SHUTDOWN_TIMEOUT,
    PersistenceEvent, PersistenceFinalizeOutcome, WriteFence, WriterEvidence,
};
pub use drafts::{
    DraftStore, GenerationDraftStore, copy_workspace_drafts,
    migrate_workspace_file_drafts_to_session, prepare_client_draft_dir,
    prepare_client_draft_session_dir,
};
pub use finalization::{
    AsyncWorkerHandle, ClientPreferenceFinalization, PersistenceFinalization, WorkerHandle,
    WriterRetirement,
};
pub use paths::{
    ACTIVATION_FILE_NAME, ACTIVATION_VERSION, ActivationError, ActivationV1,
    BACKEND_BINDINGS_DIR_NAME, BACKEND_BINDINGS_FILE_NAME, BACKEND_NAMING_DIR_NAME,
    BACKEND_NAMING_FILE_NAME, BACKEND_REGISTRY_DIR_NAME, BACKEND_REGISTRY_FILE_NAME,
    BACKEND_SHARD_SYNC_DIGEST_FILE_NAME, BACKEND_STATE_FILE_NAME,
    BACKEND_STATE_V6_BACKUP_FILE_NAME, CLIENT_DRAFTS_DIR_NAME, CLIENT_STATE_FILE_NAME,
    GENERATIONS_DIR_NAME, MAX_GENERATION_BYTES, MAX_METADATA_BYTES, MAX_WORKSPACES,
    SplitStorePaths, hex_digest, valid_generation_name, valid_text,
};
pub use preferences::{
    CapturedClientWorkspaceRemoval, ClientNavigation, ClientPreferenceError, ClientPreferenceStore,
    ClientPreferences, ClientRemovalFailure, ClientStateUpdate, ClientWorkspaceRemoval,
    FileLanguagePatch, PairedBackendAccess, write_client_state_atomic,
};
pub use state::{
    CLIENT_STATE_VERSION, ClientBackendState, ClientStateError, ClientStateV4, RegistryProjection,
    RegistryView, valid_workspace_reference,
};

pub static SPLIT_STORE_WRITE_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());

pub fn standalone_runtime() -> Result<&'static tokio::runtime::Handle, octarium_api::BackendError> {
    static RUNTIME: std::sync::OnceLock<Result<tokio::runtime::Runtime, String>> =
        std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .thread_name("octarium-store-tasks")
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map(tokio::runtime::Runtime::handle)
        .map_err(|error| {
            octarium_api::BackendError::new(octarium_api::ErrorCode::WorkerFailed, error.as_str())
        })
}
