//! Shared plugin and shell contracts exported directly to TypeScript as
//! `morino-plugin-sdk/native`.
//!
//! Keeping these enums and descriptors in `morino-plugin-sdk` ensures Rust
//! and TSX share one authoritative definition without duplicating lists across
//! `apps/morino-client` and `plugins/plugin-sdk/tsx`.

use nsh_core::{element::Registry, prelude::*};

use crate::{
    CloseCheckResult, PluginInvokeResult, RustBackendDescriptor, RustCommandDescriptor,
    RustPanelDescriptor,
};

/// `nsh_macros::PropEnum` defaults to `camelCase` and does not inspect
/// `#[serde(rename_all)]`. This macro implements the exact same trait trio for
/// `PascalCase` string-union enums using `stringify!`, while also exposing
/// `ALL` so enum tables are never duplicated.
macro_rules! pascal_prop_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $(
                $(#[$vmeta:meta])*
                $variant:ident,
            )*
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        $vis enum $name {
            $(
                $(#[$vmeta])*
                $variant,
            )*
        }

        impl $name {
            /// Every variant in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];
        }

        impl nsh_core::element::PropEnum for $name {
            fn js_name(&self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($variant),)*
                }
            }
        }

        impl nsh_core::element::JsValue for $name {
            fn ts_type(types: &mut nsh_core::element::TsTypes) -> String {
                if nsh_core::element::DECLARATIONS {
                    types.declare(stringify!($name), |_| {
                        let union = [$(concat!("\"", stringify!($variant), "\"")),*].join(" | ");
                        format!(
                            "export type {} = {};",
                            stringify!($name),
                            union
                        )
                    })
                } else {
                    String::new()
                }
            }

            fn from_js(value: nsh_core::element::JsIn<'_>) -> Result<Self, nsh_core::element::PropError> {
                Ok(match value.as_string().as_deref() {
                    $(Some(stringify!($variant)) => Self::$variant,)*
                    _ => {
                        let expected = format!(
                            "one of {}",
                            [$(concat!("\"", stringify!($variant), "\"")),*].join(" | ")
                        );
                        return Err(value.expected(&expected));
                    }
                })
            }

            fn to_js<'a>(
                &self,
                host: &'a dyn nsh_core::element::JsHost,
            ) -> Result<nsh_core::element::JsOwned<'a>, nsh_core::element::PropError> {
                let name = <Self as nsh_core::element::PropEnum>::js_name(self);
                Ok(nsh_core::element::JsOwned::new(host, host.new_string(name)?))
            }
        }

        impl nsh_core::js::host::HostValue for $name {
            fn decode<I: nsh_core::js::host::HostInput>(
                input: &I,
                _cx: &mut nsh_core::js::host::HostCx,
            ) -> Option<Self> {
                Some(match input.as_string()?.as_str() {
                    $(stringify!($variant) => Self::$variant,)*
                    _ => return None,
                })
            }

            fn ts_type(types: &mut nsh_core::element::TsTypes) -> String {
                <Self as nsh_core::element::JsValue>::ts_type(types)
            }
        }
    };
}

pascal_prop_enum! {
    /// Client action names shared by the Rust core and TSX host.
    pub enum ActionKind {
        /// Open a panel in a slot or placement.
        OpenPanel,
        /// Send a custom action payload to a panel instance.
        SendToPanel,
        /// Focus a panel by id or resource key.
        FocusPanel,
        /// Focus content inside a panel when unblocked.
        ContentFocus,
        /// Close a panel with confirmation custody.
        ClosePanel,
        /// Retire a stale panel without confirmation.
        RetirePanel,
        /// Retire multiple stale panels without confirmation.
        RetirePanels,
        /// Split a leaf along an axis.
        SplitLeaf,
        /// Toggle leaf maximization inside its stage.
        ToggleMaximizeLeaf,
        /// Restore a tucked sibling panel.
        RestoreTucked,
        /// Activate a stage by id.
        ActivateStage,
        /// Focus a leaf inside a stage.
        FocusStageLeaf,
        /// Combine one leaf into a split with another.
        CombineIntoSplit,
        /// Detach a leaf into its own standalone stage.
        DetachLeafToStage,
        /// Detach a leaf into a stage next to a target stage.
        DetachLeafToStageNear,
        /// Reorder a stage in the strip.
        ReorderStages,
        /// Swap two leaves within a stage.
        SwapStageLeaves,
        /// Reorder a split leaf relative to a sibling.
        ReorderSplitLeaf,
        /// Close all sibling panels except the target.
        CloseOtherPanels,
        /// Close all panels inside a leaf.
        CloseLeaf,
        /// Focus a leaf by id.
        FocusLeaf,
        /// Invoke a registered add-menu entry.
        InvokeAddMenu,
        /// Resize a split divider.
        ResizeSplit,
        /// Reset a split divider to equal ratio.
        ResetSplit,
        /// Flip a split axis between horizontal and vertical.
        FlipSplitAxis,
        /// Swap the two children of a split node.
        SwapSplitChildren,
        /// Equalize all split ratios in the active stage.
        EqualizeSplits,
        /// Begin dragging a tab or panel.
        BeginTabDrag,
        /// Update the active drag pointer coordinate.
        UpdateTabDrag,
        /// Complete the active drag operation.
        FinishTabDrag,
        /// Cancel the active drag operation.
        CancelTabDrag,
        /// Open or switch the right drawer.
        ShowDrawer,
        /// Begin closing the right drawer.
        CloseDrawer,
        /// Complete right-drawer closing after animation.
        FinishCloseDrawer,
        /// Resize the right drawer width.
        ResizeDrawer,
        /// Toggle maximization of the calling panel's leaf.
        ToggleMaximizeSelf,
        /// Close the calling panel.
        CloseSelf,
        /// Switch the active workspace.
        SwitchWorkspace,
        /// Display a toast notification.
        ShowToast,
        /// Request a confirmation modal dialog.
        RequestModal,
        /// Request reconnecting to the daemon.
        RequestReconnect,
        /// Toggle sidebar visibility.
        ToggleSidebar,
        /// Set explicit sidebar visibility.
        SetSidebarOpen,
        /// Set the sidebar navigator mode.
        SetNavigatorMode,
        /// Update the sidebar search query.
        SetSidebarSearch,
        /// Filter sidebar workspaces by host key.
        SetHostFilter,
        /// Toggle expansion of a project group.
        ToggleProject,
        /// Select the active settings category.
        SetSettingsCategory,
        /// Set light/dark/system appearance mode.
        SetAppearance,
        /// Select a theme preset id.
        SetThemePreset,
        /// Select the UI locale.
        SetLocale,
        /// Configure window material translucency.
        SetMaterial,
        /// Configure UI and monospace font preferences.
        SetFonts,
        /// Configure light and dark syntax themes.
        SetSyntaxThemes,
        /// Toggle the quick appearance popover.
        ToggleQuickAppearance,
        /// Open the add-project modal.
        RequestAddProject,
        /// Open the archives modal.
        RequestArchives,
        /// Open the host-management workbench.
        RequestManageHosts,
        /// Create a workspace in a project.
        CreateWorkspace,
        /// Rename an existing project.
        RenameProject,
        /// Rename an existing workspace.
        RenameWorkspace,
        /// Archive a workspace.
        ArchiveWorkspace,
        /// Restore an archived workspace.
        RestoreWorkspace,
        /// Remove a project registration.
        RemoveProject,
        /// Request closing the window or quitting the client/service.
        RequestWindowClose,
        /// Confirm an in-flight window close prompt.
        ConfirmWindowClose,
        /// Cancel an in-flight window close prompt.
        CancelWindowClose,
        /// Finalize an approved window close or quit operation.
        FinishWindowClose,
    }
}

/// Settings categories shared by Rust and TSX.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum SettingsCategoryKind {
    /// Appearance, theme presets, and material settings.
    Appearance,
    /// UI and code font settings.
    Fonts,
    /// Syntax highlighting theme settings.
    Syntax,
    /// Keyboard shortcut reference and customization.
    Shortcuts,
    /// Language and locale settings.
    Language,
    /// System notification delivery preferences.
    Notifications,
    /// Application version, updates, and credits.
    About,
}

/// Window close kinds shared by Rust and TSX.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum WindowCloseKind {
    /// Close or hide the main window.
    CloseWindow,
    /// Quit the client UI process.
    QuitClient,
    /// Quit both client and managed local daemon service.
    QuitService,
}

/// Preference appearance modes shared by Rust and TSX.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PreferenceAppearance {
    /// Follow operating-system appearance.
    System,
    /// Force light appearance.
    Light,
    /// Force dark appearance.
    Dark,
}

/// Close decision choices shared by Rust and TSX.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum CloseChoice {
    /// Save pending changes before closing.
    Save,
    /// Discard pending changes and close.
    Discard,
    /// Cancel closing and keep the panel open.
    KeepOpen,
}

/// How a plugin panel mounts inside the surface frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PanelMountMode {
    /// Mounted only while visible.
    Inline,
    /// Kept mounted in the background to preserve state or native views.
    Retained,
}

/// Host surface slot accepting a plugin panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PanelSlot {
    /// Primary tiling stage area.
    Tiling,
    /// Docked or overlay right drawer.
    RightDrawer,
    /// Full-window main page overlay (such as Settings).
    MainPage,
}

/// Grouping section inside the titlebar `+` menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum AddMenuSection {
    /// Primary panel launchers.
    Primary,
    /// Saved session preset entries.
    Profile,
    /// Coding agent launcher entries.
    Agent,
}

/// Divider treatment between a pane header and body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PaneHeaderDividerMode {
    /// Show a hairline border under the header.
    Hairline,
    /// Omit the divider line.
    None,
}

/// Whether a panel tab may be dragged between panes and stages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PanelDragPolicy {
    /// User may drag and drop the tab freely.
    Movable,
    /// Tab stays pinned in place.
    Fixed,
}

/// Target edge used when combining one pane into a split with another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum SplitEdge {
    /// Place before target horizontally.
    Left,
    /// Place after target horizontally.
    Right,
    /// Place before target vertically.
    Top,
    /// Place after target vertically.
    Bottom,
}

/// Lifecycle events delivered to a mounted plugin panel instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum LifecycleEvent {
    /// Panel became visible.
    Shown,
    /// Panel became hidden.
    Hidden,
    /// Panel gained focus.
    Focused,
    /// Panel lost focus.
    Blurred,
    /// Active workspace changed.
    WorkspaceChanged,
    /// Panel instance is being disposed.
    Disposed,
}

/// Severity level for toast notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum ToastLevel {
    /// Informational notification.
    Info,
    /// Success confirmation notification.
    Success,
    /// Warning notification.
    Warning,
    /// Error notification.
    Error,
}

/// Activity status displayed on a panel instance tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PanelStatus {
    /// Idle with no active background work.
    Idle,
    /// Actively running work.
    Running,
    /// Completed work awaiting acknowledgment.
    Done,
    /// Encountered an error.
    Error,
}

/// Severity level for plugin diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PluginDiagnosticLevel {
    /// Blocking diagnostic error.
    Error,
    /// Non-blocking diagnostic warning.
    Warning,
}

/// One live panel instance managed by the host Surface frame.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct PanelInstance {
    /// Unique panel instance identifier.
    pub id: String,
    /// Owning plugin identifier.
    pub plugin_id: String,
    /// Registered panel kind.
    pub kind: String,
    /// Resource key addressed by this panel instance.
    pub resource_key: String,
    /// User-visible panel tab title.
    pub title: String,
    /// Optional icon key override.
    pub icon: Option<String>,
    /// Owning workspace key, if bound.
    pub workspace_key: Option<String>,
    /// Inline or retained mounting policy.
    pub mount_mode: PanelMountMode,
    /// Whether the panel holds unsaved edits.
    pub dirty: bool,
    /// Live activity status indicator.
    pub status: PanelStatus,
    /// True when the panel instance is backed by a Rust provider with native chrome pieces.
    pub native_chrome: Option<bool>,
    /// True while the provider's inline tab editor is active.
    pub inline_editor_active: Option<bool>,
}

/// Minimum preferred dimensions for a plugin panel.
#[derive(Clone, Copy, Debug, PartialEq, JsObject)]
pub struct PanelMinSize {
    /// Minimum width in logical points.
    pub min_width: Option<f64>,
    /// Minimum height in logical points.
    pub min_height: Option<f64>,
}

/// Summary of a registered command.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct CommandInfo {
    /// Command identifier.
    pub id: String,
    /// Display title.
    pub title: String,
    /// Optional keyboard shortcut string.
    pub shortcut: Option<String>,
}

/// Optional Rust backend requirement for Tier 2 and Tier 3 hybrid plugins.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct RustBackendRequirement {
    /// Required Rust backend identifier.
    pub id: String,
    /// Optional capability tokens required from the backend.
    pub required_capabilities: Option<Vec<String>>,
}

/// Structured diagnostic produced when plugin validation finds an issue.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct PluginDiagnostic {
    /// Owning plugin identifier.
    pub plugin_id: String,
    /// Diagnostic severity level.
    pub level: PluginDiagnosticLevel,
    /// Human-readable diagnostic message.
    pub message: String,
}

/// One daemon host row projected for the TSX sidebar and selector.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct HostSummary {
    /// Stable host row key (`:primary`, `:attached`, or profile id).
    pub key: String,
    /// User-facing host display label.
    pub label: String,
    /// Whether this is the primary local daemon.
    pub primary: bool,
    /// Whether this host is currently connected.
    pub connected: bool,
    /// Whether this host is currently dialing or reconnecting.
    pub connecting: bool,
    /// Optional hostname reported by handshake.
    pub hostname: Option<String>,
    /// Optional connection error message.
    pub error: Option<String>,
    /// Normalized per-host connection phase.
    pub phase: String,
    /// Endpoint kind (`local`, `remote`, `pairedTls`).
    pub endpoint_kind: String,
    /// Endpoint display address.
    pub endpoint_address: String,
    /// Whether this host can be edited/removed.
    pub can_manage_host: bool,
    /// Whether this host supports pairing management.
    pub can_manage_pairing: bool,
    /// Whether a reconnect loop is active.
    pub reconnect_active: bool,
    /// Number of paired devices reported for this host.
    pub paired_device_count: u32,
    /// Optional profile id when backed by a saved remote profile.
    pub profile_id: Option<String>,
    /// Stable palette index matching Rust's host dot color ordering.
    pub host_index: u32,
    /// Whether this row is the primary local daemon row.
    pub is_local: bool,
    /// Whether this row is the attached daemon row.
    pub is_attached: bool,
    /// Paired TLS device id identifying the current client device on this host.
    pub current_device_id: Option<String>,
    /// Whether host/project rename and archive mutations can be sent now.
    pub can_edit_host_name: bool,
    /// Whether the connected daemon's member activity feed is currently stale.
    pub activity_stale: Option<bool>,
    /// Latest measured daemon control-lane round-trip time in milliseconds, when connected.
    pub latency_ms: Option<u32>,
    /// Optional client-local host accent color (`preset:<id>` or `#RRGGBB`).
    pub color: Option<String>,
    /// Peer daemon application version reported during handshake or bootstrap.
    pub app_version: Option<String>,
    /// Host installation mode (`bundled_desktop`, `standalone_supervised`, `container`, etc.).
    pub install_mode: Option<String>,
    /// Whether this host supports in-place or desktop-managed upgrade from this client.
    pub can_upgrade: Option<bool>,
    /// Release channel reported by the host (`stable`, `nightly`, etc.).
    pub update_channel: Option<String>,
    /// Pending upstream overlay endpoint id when all implicit channels failed.
    pub upstream_auth_endpoint_id: Option<String>,
    /// Human-readable label for the pending upstream overlay network (e.g. `Tailscale`).
    pub upstream_auth_label: Option<String>,
    /// Enrollment/auth URL for the pending upstream overlay network.
    pub upstream_auth_url: Option<String>,
    /// Verified or live backend id used to match persisted workspace keys while offline.
    pub backend_id: Option<String>,
}

/// One project group projected for the TSX sidebar.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct ProjectSummary {
    /// Stable identifier combining host key and project path.
    pub id: String,
    /// Owning host row key.
    pub host_key: String,
    /// Display title of the project.
    pub title: String,
    /// Whether the project is archived.
    pub archived: bool,
    /// Number of archived workspaces owned by this project.
    pub archived_workspace_count: u32,
}

/// One workspace entry projected for the TSX sidebar.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct WorkspaceSummary {
    /// Serialized `WorkspaceKey` used to select this workspace.
    pub key: String,
    /// Owning host row key.
    pub host_key: String,
    /// Owning project summary id.
    pub project_id: String,
    /// Display title of the workspace.
    pub title: String,
    /// Display title of the parent project.
    pub project_title: String,
    /// Absolute root path of the workspace checkout.
    pub root_path: String,
    /// Aggregated activity state (`idle`, `active`, `attention`, `completed`, `error`).
    pub activity: String,
    /// Optional owning host display label for sidebar metadata rows.
    pub host_label: Option<String>,
    /// Whether this workspace is currently selected.
    pub selected: bool,
    /// Whether an active or waiting turn is observed.
    pub waiting: bool,
    /// Whether a one-shot completed/error verdict is unread.
    pub unread: bool,
    /// Whether a member needs attention.
    pub attention: bool,
    /// Whether the workspace belongs to an archived project.
    pub archived: bool,
    /// Observed git branch, when available.
    pub branch: Option<String>,
    /// Observed worktree path, when available.
    pub worktree: Option<String>,
    /// Whether the workspace checkout is a linked git worktree.
    pub linked_worktree: bool,
    /// Resolved 4-state sidebar status light (`normal`, `running`, `done`, `error`).
    pub status_light: String,
}

/// Reactive workspace subset projected to plugins.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct WorkspaceSnapshot {
    /// Whether the selected daemon link is connected.
    pub connected: bool,
    /// Normalized link phase (`connected`, `syncing`, `connecting`, `reconnecting`, `disconnected`, `unsupported`).
    pub link_phase: String,
    /// Human-readable workspace status code.
    pub status: String,
    /// Optional server hostname reported by the primary daemon handshake.
    pub server_hostname: Option<String>,
    /// Serialized `WorkspaceKey` of the currently selected workspace, if any.
    pub selected_workspace_key: Option<String>,
    /// Optional connection or observation error text.
    pub error: Option<String>,
    /// Registered daemon hosts.
    pub hosts: Vec<HostSummary>,
    /// Active (non-archived) project groups across connected hosts.
    pub projects: Vec<ProjectSummary>,
    /// Active workspaces across connected hosts.
    pub workspaces: Vec<WorkspaceSummary>,
}

/// Bundle of empty contract descriptor values ensuring all SDK interfaces are
/// emitted into `morino-plugin-sdk/native.d.ts`.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct PluginContractDescriptors {
    /// Sample backend descriptor schema.
    pub backend: RustBackendDescriptor,
    /// Sample panel descriptor schema.
    pub panel: RustPanelDescriptor,
    /// Sample command descriptor schema.
    pub command: RustCommandDescriptor,
    /// Sample close-check result schema.
    pub close_check: CloseCheckResult,
    /// Sample plugin invoke result schema.
    pub invoke_result: PluginInvokeResult,
    /// Sample live panel instance schema.
    pub panel_instance: PanelInstance,
    /// Sample panel minimum size schema.
    pub panel_min_size: PanelMinSize,
    /// Sample command info schema.
    pub command_info: CommandInfo,
    /// Sample backend requirement schema.
    pub backend_requirement: RustBackendRequirement,
    /// Sample plugin diagnostic schema.
    pub diagnostic: PluginDiagnostic,
    /// Sample workspace snapshot schema.
    pub workspace_snapshot: WorkspaceSnapshot,
}

/// Shared plugin SDK contract module exported to TypeScript.
#[module]
pub struct PluginSdk;

#[module]
impl PluginSdk {
    /// Returns all supported client action kinds.
    pub fn action_kinds() -> Vec<ActionKind> {
        ActionKind::ALL.to_vec()
    }

    /// Returns all supported settings categories.
    pub fn settings_categories() -> Vec<SettingsCategoryKind> {
        vec![
            SettingsCategoryKind::Appearance,
            SettingsCategoryKind::Fonts,
            SettingsCategoryKind::Syntax,
            SettingsCategoryKind::Shortcuts,
            SettingsCategoryKind::Language,
            SettingsCategoryKind::Notifications,
            SettingsCategoryKind::About,
        ]
    }

    /// Returns all supported window close kinds.
    pub fn window_close_kinds() -> Vec<WindowCloseKind> {
        vec![
            WindowCloseKind::CloseWindow,
            WindowCloseKind::QuitClient,
            WindowCloseKind::QuitService,
        ]
    }

    /// Returns all supported appearance modes.
    pub fn preference_appearances() -> Vec<PreferenceAppearance> {
        vec![
            PreferenceAppearance::System,
            PreferenceAppearance::Light,
            PreferenceAppearance::Dark,
        ]
    }

    /// Returns all supported close prompt choices.
    pub fn close_choices() -> Vec<CloseChoice> {
        vec![
            CloseChoice::Save,
            CloseChoice::Discard,
            CloseChoice::KeepOpen,
        ]
    }

    /// Returns all supported panel mount modes.
    pub fn panel_mount_modes() -> Vec<PanelMountMode> {
        vec![PanelMountMode::Inline, PanelMountMode::Retained]
    }

    /// Returns all supported surface slots for panels.
    pub fn panel_slots() -> Vec<PanelSlot> {
        vec![
            PanelSlot::Tiling,
            PanelSlot::RightDrawer,
            PanelSlot::MainPage,
        ]
    }

    /// Returns all supported `+` add-menu sections.
    pub fn add_menu_sections() -> Vec<AddMenuSection> {
        vec![
            AddMenuSection::Primary,
            AddMenuSection::Profile,
            AddMenuSection::Agent,
        ]
    }

    /// Returns all supported pane-header divider modes.
    pub fn pane_header_divider_modes() -> Vec<PaneHeaderDividerMode> {
        vec![PaneHeaderDividerMode::Hairline, PaneHeaderDividerMode::None]
    }

    /// Returns all supported panel drag policies.
    pub fn panel_drag_policies() -> Vec<PanelDragPolicy> {
        vec![PanelDragPolicy::Movable, PanelDragPolicy::Fixed]
    }

    /// Returns all supported split edges.
    pub fn split_edges() -> Vec<SplitEdge> {
        vec![
            SplitEdge::Left,
            SplitEdge::Right,
            SplitEdge::Top,
            SplitEdge::Bottom,
        ]
    }

    /// Returns all supported panel lifecycle events.
    pub fn lifecycle_events() -> Vec<LifecycleEvent> {
        vec![
            LifecycleEvent::Shown,
            LifecycleEvent::Hidden,
            LifecycleEvent::Focused,
            LifecycleEvent::Blurred,
            LifecycleEvent::WorkspaceChanged,
            LifecycleEvent::Disposed,
        ]
    }

    /// Returns all supported toast severity levels.
    pub fn toast_levels() -> Vec<ToastLevel> {
        vec![
            ToastLevel::Info,
            ToastLevel::Success,
            ToastLevel::Warning,
            ToastLevel::Error,
        ]
    }

    /// Returns all supported panel status indicators.
    pub fn panel_statuses() -> Vec<PanelStatus> {
        vec![
            PanelStatus::Idle,
            PanelStatus::Running,
            PanelStatus::Done,
            PanelStatus::Error,
        ]
    }

    /// Returns a default empty plugin invoke result.
    pub fn empty_invoke_result() -> PluginInvokeResult {
        PluginInvokeResult {
            ok: false,
            data_json: "{}".to_owned(),
            error: None,
        }
    }

    /// Returns a direct (no-confirmation) close-check result.
    pub fn direct_close_check() -> CloseCheckResult {
        CloseCheckResult {
            kind: "direct".to_owned(),
            prompt: None,
        }
    }

    /// Returns empty sample descriptor payloads for contract inspection.
    pub fn empty_backend_descriptor() -> PluginContractDescriptors {
        PluginContractDescriptors {
            backend: RustBackendDescriptor {
                id: String::new(),
                name: String::new(),
                pure_rust: false,
                capabilities: Vec::new(),
                panels: Vec::new(),
                commands: Vec::new(),
            },
            panel: RustPanelDescriptor::default(),
            command: RustCommandDescriptor::default(),
            close_check: Self::direct_close_check(),
            invoke_result: Self::empty_invoke_result(),
            panel_instance: PanelInstance {
                id: String::new(),
                plugin_id: String::new(),
                kind: String::new(),
                resource_key: String::new(),
                title: String::new(),
                icon: None,
                workspace_key: None,
                mount_mode: PanelMountMode::Inline,
                dirty: false,
                status: PanelStatus::Idle,
                native_chrome: None,
                inline_editor_active: None,
            },
            panel_min_size: PanelMinSize {
                min_width: None,
                min_height: None,
            },
            command_info: CommandInfo {
                id: String::new(),
                title: String::new(),
                shortcut: None,
            },
            backend_requirement: RustBackendRequirement {
                id: String::new(),
                required_capabilities: None,
            },
            diagnostic: PluginDiagnostic {
                plugin_id: String::new(),
                level: PluginDiagnosticLevel::Warning,
                message: String::new(),
            },
            workspace_snapshot: WorkspaceSnapshot::default(),
        }
    }
}

pub(crate) fn register(registry: &mut Registry) {
    registry.module::<PluginSdk>();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_exports_complete_contract_lists() {
        assert!(PluginSdk::action_kinds().len() >= 60);
        assert_eq!(PluginSdk::settings_categories().len(), 7);
        assert_eq!(PluginSdk::window_close_kinds().len(), 3);
        assert_eq!(PluginSdk::preference_appearances().len(), 3);
        assert_eq!(PluginSdk::close_choices().len(), 3);
        assert_eq!(PluginSdk::panel_mount_modes().len(), 2);
        assert_eq!(PluginSdk::panel_slots().len(), 3);
        assert_eq!(PluginSdk::add_menu_sections().len(), 3);
        assert_eq!(PluginSdk::pane_header_divider_modes().len(), 2);
        assert_eq!(PluginSdk::panel_drag_policies().len(), 2);
        assert_eq!(PluginSdk::split_edges().len(), 4);
        assert_eq!(PluginSdk::lifecycle_events().len(), 6);
        assert_eq!(PluginSdk::toast_levels().len(), 4);
        assert_eq!(PluginSdk::panel_statuses().len(), 4);
    }
}
