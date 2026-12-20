//! The plugin runtime: identities, descriptors, the host bridge, guards,
//! services, demand accounting and the provider catalog.

mod bridge;
mod command;
mod daemon;
mod demand;
mod descriptor;
mod event;
mod guard;
mod native;
mod preferences;
mod registry;
mod request;
mod resource;
mod service;
mod r#trait;
mod worker;
mod workspace;

pub use bridge::{
    AddMenuService, FontTokens, HostBridge, HostDependencies, HostSnapshot, InstanceKey,
    OpenPanelSummary, fixed_width_policy, width_context,
};
pub use command::{HostCommand, ModalRequest, PlacementHint};
pub use daemon::{
    BinaryStream, DaemonBridge, DaemonTransport, LinkFacts, PendingRpc, RpcCallHandler, RpcError,
    RpcEvent, RpcRouter, RpcSubscription, next_rpc_id,
};
pub use demand::{DemandHandle, DemandKey, DemandLedger};
pub use descriptor::{
    DrawerSpec, DrawerWidthContext, DrawerWidthRange, MountMode, PaneSizeConstraints,
    PanelDescriptor, SurfaceSlot, WidthPolicy,
};
pub use event::{DomainEvent, EventBus, EventSubscription};
pub use guard::{GuardArbitrator, GuardKind, GuardLease, GuardSnapshot};
pub use native::{NativeBodyCx, NativeHost};
pub use preferences::ClientPreferencesService;
pub use registry::{PluginRegistry, RegistryError};
pub use request::RequestBus;
pub use resource::ResourceKey;
pub use service::ServiceContainer;
pub use r#trait::{
    AddMenuEntry, AddMenuIcon, AddMenuSection, ContentFocus, DragPolicy, LifecycleEvent,
    OctariumPlugin, PaneHeaderDivider, PanelInstance, PanelProvider, SearchEntry, TabInlineEditor,
    TabMenuEntry, TabPresentation, WindowFocusHook, WorkspaceResourceSummary,
};
pub use worker::{
    HandedOffWorker, StartedWorkers, Worker, WorkerCx, WorkerHandle, WorkerRegistry, start_workers,
    take_handed_off,
};
pub use workspace::{
    WorkspaceOpen, WorkspaceVcsProvider, WorkspaceVcsService, WorkspaceVcsSummary,
};

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use bridge::{
    test_snapshot, test_snapshot_with_breakpoints, test_snapshot_with_compact,
};
