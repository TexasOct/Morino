//! Split-generation documents of the activated pair.
//!
//! The backend document owns project/workspace definitions, the client document
//! owns preferences, navigation and neutral dock snapshots. Both are stored in
//! the same published generation and validated against each other.

pub(super) mod backend_state;

pub use octarium_client_store::state::{
    CLIENT_STATE_VERSION, ClientBackendState, ClientStateError, ClientStateV4,
    valid_workspace_reference,
};

pub use self::backend_state::{
    AcceptedWorkspaceUserText, BACKEND_BINDINGS_SHARD_VERSION, BACKEND_NAMING_SHARD_VERSION,
    BACKEND_REGISTRY_SHARD_VERSION, BACKEND_STATE_VERSION, BackendRegistryShardV1,
    BackendStateError, BackendStateShards, BackendStateV2, BackendStateV3, BackendStateV4,
    BackendStateV5, BackendStateV6, BackendStateV7, SessionBinding, SessionBindingsShardV1,
    WorkspaceAutoNameOutcome, WorkspaceNamingShardV1, WorkspaceUserTextCandidate,
    backend_state_from_shards, decode_backend_state, decode_bindings_shard, decode_naming_shard,
    decode_registry_shard, shards_from_backend_state, workspace_user_text_candidate,
};
