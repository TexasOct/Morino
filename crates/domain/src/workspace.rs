//! Workspace identities, registration values, and restoration contracts.
mod browser;
mod desktop_layout;
mod dock;
mod identity;
mod layout;
mod registry;
mod restore;
mod surface;
mod terminal;

pub use browser::{
    BROWSER_SCHEMES, BrowserTabId, BrowserUrl, MAX_SHARED_BROWSER_LINKS,
    MAX_SHARED_BROWSER_LINKS_TOTAL, SharedBrowserLink, is_browser_scheme,
};
pub use desktop_layout::{
    DesktopLayout, FocusTarget, LayoutAxis, LayoutFocus, LayoutNode, SessionTabLabel,
    SessionTabLabels, valid_session_tab_labels,
};
pub use dock::{
    AGENT_PANEL_NAME, BROWSER_PANEL_NAME, DecodedPanelPayload, FILE_PANEL_NAME,
    KnownPanelPayloadWire, MAX_EXPANDED_PATHS, MAX_LAYOUT_DEPTH, MAX_LAYOUT_NODES, MAX_OPEN_TABS,
    MAX_PANEL_PAYLOAD_BYTES, PanelPayloadError, PanelPayloadWire, SESSION_PANEL_NAME,
    SUBAGENTS_BROWSER_PANEL_NAME, SUBAGENTS_PANEL_NAME, TERMINAL_PANEL_NAME,
    UnavailableResourceReason, WorkspacePanelPayload, decode_panel_payload, encode_panel_payload,
};
pub use identity::{
    AgentIdentity, IdentityError, ProjectId, WorkspaceFileId, WorkspaceId, WorkspaceTabKey,
    WorkspaceTerminalId,
};
pub use layout::{
    DOCK_STATE_VERSION, DockSidePlacement, DockSnapshot, PanelSnapshot, PanelSnapshotInfo,
    SideDockSnapshot, encode_open_panel, encode_panel_snapshot, encode_panel_snapshot_raw,
};
pub use registry::{
    ProjectMetadata, WorkspaceDefinition, WorkspaceNameProvenance, WorkspaceNaming,
};
pub use restore::{RestorePathError, RestoredPathStatus, WorkspaceRestoreResolver};
pub use surface::{
    ClientFormFactor, DesktopLayoutSnapshot, DesktopPaneSnapshot, DesktopSplitAxis,
    DesktopStageSnapshot, DesktopTilingNode, DrawerLayoutSnapshot, FormFactorBucket,
    FormFactorWorkspaceLayout, MAX_SURFACE_STATE_BYTES, MAX_SYNCED_TABS_PER_WORKSPACE,
    MobileLayoutSnapshot, SURFACE_STATE_SCHEMA_VERSION, SidebarOrderState, SurfaceStateDocument,
    SyncedTabKey, SyncedTabPayload, SyncedTabRecord, SyncedTerminalStatus, WorkspaceFocusState,
    WorkspaceTabsState,
};
pub use terminal::{
    MAX_OSC_TITLE_BYTES, TerminalAgentKind, TerminalAgentRestore, normalize_osc_title,
    sanitize_osc_title, strip_osc_title_activity_prefix,
};
