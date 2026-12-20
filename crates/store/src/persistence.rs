//! Client-local persistence domains and the split-store lifecycle.
mod durable_history;
mod file_operations;
mod metadata;
mod preferences;
mod split_store;
mod state;

pub use octarium_client_store::{
    CLIENT_STATE_VERSION, CapturedClientWorkspaceRemoval, ClientBackendState, ClientFlushReceipt,
    ClientNavigation, ClientPreferenceCoordinator, ClientPreferenceError,
    ClientPreferenceFinalization, ClientPreferenceFinalizeOutcome, ClientPreferenceStore,
    ClientPreferences, ClientRemovalFailure, ClientRemovalReceipt, ClientStateError,
    ClientStateUpdate, ClientStateV4, ClientWorkspaceRemoval, DEFAULT_PERSISTENCE_DEBOUNCE,
    DEFAULT_PERSISTENCE_SHUTDOWN_TIMEOUT, FileLanguagePatch, PersistenceEvent,
    PersistenceFinalization, PersistenceFinalizeOutcome, PrivateBlobStore, SPLIT_STORE_WRITE_LOCK,
    SplitStorePaths, base,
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
    valid_workspace_reference, write_client_state_atomic,
};

pub use durable_history::{
    DEFAULT_SINGLE_ENTRY_MAX_BYTES, DEFAULT_SOFT_PAGE_BYTES, DURABLE_HISTORY_DIR_NAME,
    DURABLE_HISTORY_SCHEMA_VERSION, DurableHistoryMeta, DurableHistoryStore, DurablePageOutcome,
    DurablePageQuery, DurablePageResult, DurableTailWindow, MAX_DURABLE_HISTORY_ENTRIES,
    MAX_DURABLE_HISTORY_FILES, MAX_WHOLE_TURN_EXTRA_ENTRIES,
};
pub use file_operations::{FileOperationJournal, FileOperationLease};
pub use metadata::{
    schema::{METADATA_VERSION, UiStateV3},
    store::{
        MAX_METADATA_BYTES, RecoveryDiagnostic, RecoveryKind, SelectedWorkspaceRestore,
        UiMetadataStore, WorkspaceMetadataLoad, WorkspaceRestoreLoad,
    },
    validation::{MetadataLoadError, MetadataValidationError},
};
#[cfg(any(test, feature = "test-support"))]
pub use preferences::PairedCoordinatorExt;
pub use preferences::{file_language_patch, open_paired_client_store};
pub use split_store::{
    coordinator::PersistenceCoordinator,
    migration::{
        BackendShardMigrationOutcome, MigrationError, MigrationOutcome, MigrationRequest,
        PublishedGeneration, client_view_from_published, load_activation, migrate,
        migrate_backend_state_to_shards, paths_for_metadata_store, plan_generation,
        read_generation, read_generation_backend_state, write_backend_state_atomic,
        write_generation_backend_state,
    },
};
pub use state::backend_state::{
    AcceptedWorkspaceUserText, BACKEND_BINDINGS_SHARD_VERSION, BACKEND_NAMING_SHARD_VERSION,
    BACKEND_REGISTRY_SHARD_VERSION, BACKEND_STATE_VERSION, BackendRegistryShardV1,
    BackendStateError, BackendStateShards, BackendStateV2, BackendStateV3, BackendStateV4,
    BackendStateV5, BackendStateV6, BackendStateV7, SessionBinding, SessionBindingsShardV1,
    SessionComposerSettings, WorkspaceAutoNameOutcome, WorkspaceNamingShardV1,
    WorkspaceUserTextCandidate, backend_state_from_shards, decode_backend_state,
    decode_bindings_shard, decode_naming_shard, decode_registry_shard, shards_from_backend_state,
    workspace_user_text_candidate,
};

#[cfg(test)]
mod tests;
