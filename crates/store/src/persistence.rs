//! Client-local persistence domains and the split-store lifecycle.
mod file_operations;
mod history_cache;
mod metadata;
mod preferences;
mod split_store;
mod state;

pub use octarium_client_store::{
    PrivateBlobStore, SPLIT_STORE_WRITE_LOCK, base,
    drafts::{
        self, DraftStore, FilesClientPersistence, GenerationDraftStore, copy_workspace_drafts,
        migrate_workspace_file_drafts_to_session, prepare_client_draft_dir,
        prepare_client_draft_session_dir,
    },
    instrumentation,
    paths::{
        ACTIVATION_FILE_NAME, ACTIVATION_VERSION, ActivationError, ActivationV1,
        BACKEND_BINDINGS_DIR_NAME, BACKEND_BINDINGS_FILE_NAME, BACKEND_NAMING_DIR_NAME,
        BACKEND_NAMING_FILE_NAME, BACKEND_REGISTRY_DIR_NAME, BACKEND_REGISTRY_FILE_NAME,
        BACKEND_STATE_FILE_NAME, BACKEND_STATE_V6_BACKUP_FILE_NAME, CLIENT_DRAFTS_DIR_NAME,
        CLIENT_STATE_FILE_NAME, GENERATIONS_DIR_NAME, hex_digest, valid_generation_name,
    },
};

pub use file_operations::{FileOperationJournal, FileOperationLease};
pub use history_cache::{
    CachedRuntimeHistory, HISTORY_CACHE_VERSION, HistoryCacheStore, MAX_CACHE_ENTRIES,
    MAX_CACHE_FILE_BYTES, MAX_CACHE_FILES, RUNTIME_HISTORY_CACHE_DIR_NAME,
};
pub use metadata::{
    MAX_METADATA_BYTES, METADATA_VERSION, MetadataLoadError, MetadataValidationError,
    RecoveryDiagnostic, RecoveryKind, SelectedWorkspaceRestore, UiMetadataStore, UiStateV3,
    WorkspaceMetadataLoad, WorkspaceRestoreLoad,
};
#[cfg(any(test, feature = "test-support"))]
pub use preferences::PairedCoordinatorExt;
pub use preferences::{
    CapturedClientWorkspaceRemoval, ClientNavigation, ClientPreferenceError, ClientPreferenceStore,
    ClientPreferences, ClientRemovalFailure, ClientStateUpdate, ClientWorkspaceRemoval,
    FileLanguagePatch, file_language_patch, open_paired_client_store, write_client_state_atomic,
};
pub use split_store::{
    activation::SplitStorePaths,
    coordinator::{
        ClientFlushReceipt, ClientPreferenceCoordinator, ClientPreferenceFinalizeOutcome,
        ClientRemovalReceipt, DEFAULT_PERSISTENCE_DEBOUNCE, DEFAULT_PERSISTENCE_SHUTDOWN_TIMEOUT,
        PersistenceCoordinator, PersistenceEvent, PersistenceFinalizeOutcome,
    },
    finalization::{ClientPreferenceFinalization, PersistenceFinalization},
    migration::{
        BackendShardMigrationOutcome, MigrationError, MigrationOutcome, MigrationRequest,
        PublishedGeneration, client_view_from_published, load_activation, migrate,
        migrate_backend_state_to_shards, paths_for_metadata_store, plan_generation,
        read_generation, read_generation_backend_state, write_backend_state_atomic,
        write_generation_backend_state,
    },
};
pub use state::{
    AcceptedWorkspaceUserText, BACKEND_BINDINGS_SHARD_VERSION, BACKEND_NAMING_SHARD_VERSION,
    BACKEND_REGISTRY_SHARD_VERSION, BACKEND_STATE_VERSION, BackendRegistryShardV1,
    BackendStateError, BackendStateShards, BackendStateV2, BackendStateV3, BackendStateV4,
    BackendStateV5, BackendStateV6, BackendStateV7, CLIENT_STATE_VERSION, ClientBackendState,
    ClientStateError, ClientStateV4, SessionBinding, SessionBindingsShardV1,
    WorkspaceAutoNameOutcome, WorkspaceNamingShardV1, WorkspaceUserTextCandidate,
    backend_state_from_shards, decode_backend_state, decode_bindings_shard, decode_naming_shard,
    decode_registry_shard, shards_from_backend_state, valid_workspace_reference,
    workspace_user_text_candidate,
};

#[cfg(test)]
mod tests;
