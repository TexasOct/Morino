//! Client-local persistence domains and the split-store lifecycle.
mod durable_history;
mod file_operations;
mod split_store;
mod state;
mod surface_state;
mod validation;

pub use durable_history::{
    DEFAULT_SINGLE_ENTRY_MAX_BYTES, DEFAULT_SOFT_PAGE_BYTES, DURABLE_HISTORY_DIR_NAME,
    DURABLE_HISTORY_SCHEMA_VERSION, DurableHistoryMeta, DurableHistoryStore, DurablePageOutcome,
    DurablePageQuery, DurablePageResult, DurableTailWindow, MAX_DURABLE_HISTORY_ENTRIES,
    MAX_DURABLE_HISTORY_FILES, MAX_WHOLE_TURN_EXTRA_ENTRIES,
};
pub use file_operations::{FileOperationJournal, FileOperationLease};
pub use morino_client_store::{
    CLIENT_STATE_VERSION, ClientBackendState, ClientFlushReceipt, ClientNavigation,
    ClientPreferenceCoordinator, ClientPreferenceError, ClientPreferenceFinalization,
    ClientPreferenceFinalizeOutcome, ClientPreferenceStore, ClientPreferences, ClientStateError,
    ClientStateUpdate, ClientStateV4, ClientWorkspaceRemoval, DEFAULT_PERSISTENCE_DEBOUNCE,
    DEFAULT_PERSISTENCE_SHUTDOWN_TIMEOUT, FileLanguagePatch, PersistenceEvent,
    PersistenceFinalization, PersistenceFinalizeOutcome, PrivateBlobStore, SPLIT_STORE_WRITE_LOCK,
    SplitStorePaths, base, dock,
    drafts::{self, FilesClientPersistence, GenerationDraftStore},
    instrumentation,
    paths::{
        ACTIVATION_FILE_NAME, ACTIVATION_VERSION, ActivationError, ActivationV1,
        BACKEND_BINDINGS_DIR_NAME, BACKEND_BINDINGS_FILE_NAME, BACKEND_NAMING_DIR_NAME,
        BACKEND_NAMING_FILE_NAME, BACKEND_REGISTRY_DIR_NAME, BACKEND_REGISTRY_FILE_NAME,
        CLIENT_DRAFTS_DIR_NAME, CLIENT_STATE_FILE_NAME, GENERATIONS_DIR_NAME, hex_digest,
        valid_generation_name,
    },
    valid_workspace_reference, write_client_state_atomic,
};
pub use split_store::migration::{
    MigrationError, PublishedGeneration, initialize_generation, load_activation, read_generation,
    read_generation_backend_state, write_generation_backend_state,
};
pub use state::backend_state::{
    AcceptedWorkspaceUserText, BACKEND_BINDINGS_SHARD_VERSION, BACKEND_NAMING_SHARD_VERSION,
    BACKEND_REGISTRY_SHARD_VERSION, BACKEND_STATE_VERSION, BackendRegistryShardV1, BackendState,
    BackendStateError, BackendStateShards, SessionAutoNameOutcome, SessionBinding,
    SessionBindingsShardV1, SessionComposerSettings, WorkspaceAutoNameOutcome,
    WorkspaceNamingShardV1, WorkspaceUserTextCandidate, backend_state_from_shards,
    decode_backend_state, decode_bindings_shard, decode_naming_shard, decode_registry_shard,
    sanitize_host_agent_title, shards_from_backend_state, workspace_user_text_candidate,
};
pub use surface_state::{
    SURFACE_DIR_NAME, SURFACE_STATE_FILE_NAME, SurfaceStoreError, load_surface_state,
    save_surface_state_atomic, seed_surface_state, surface_state_path,
};
pub use validation::MAX_METADATA_BYTES;

#[cfg(test)]
mod tests;
