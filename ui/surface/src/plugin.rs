//! The plugin runtime: identities, descriptors, the host bridge, guards,
//! services, demand accounting and the provider catalog.

mod bridge;
mod command;
mod daemon;
mod demand;
mod descriptor;
mod event;
mod guard;
mod host_agents;
mod members;
mod native;
mod notification;
mod preferences;
mod registry;
mod request;
pub mod request_policy;
mod resource;
mod service;
mod r#trait;
mod worker;
mod workspace;

pub use bridge::{
    AddMenuService, FontTokens, HostBridge, HostDependencies, HostSnapshot, InstanceKey,
    OpenPanelSummary, TabMenuService, fixed_width_policy, width_context,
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
pub use host_agents::HostAgentsCache;
pub use members::{MemberInventorySnapshot, MemberSummariesCache};
pub use native::{NativeBodyCx, NativeHost};
// DEPRECATED(notifications-legacy): fallback re-exports for daemons without `notifications.v1`.
#[allow(deprecated)]
pub use notification::{
    NotificationKind, NotificationLevel, NotificationTarget, SystemNotificationCommand,
    SystemNotificationHandle, SystemNotificationIntent,
};
pub use preferences::ClientPreferencesService;
pub use registry::{PluginRegistry, RegistryError};
pub use request::RequestBus;
pub use request_policy::{
    FailureDisposition, LinkPhase, RequestFailureKind, RequestKind, classify_backend_error,
    classify_error_text, contains_internal_jargon, evaluate_backend_error, evaluate_error_text,
    evaluate_failure, failure_to_ui_text, format_user_error_text, is_link_failure_code,
    is_link_failure_text, is_major_unrecoverable_failure, is_uncertain_outcome_code,
    should_silence_background_error,
};
pub use resource::ResourceKey;
pub use service::ServiceContainer;
pub use r#trait::{
    AddMenuEntry, AddMenuIcon, AddMenuSection, ContentFocus, DragPolicy, LifecycleEvent,
    MorinoPlugin, PaneHeaderDivider, PanelInstance, PanelProvider, SearchEntry, TabInlineEditor,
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
pub(crate) use bridge::{test_snapshot, test_snapshot_with_compact};
