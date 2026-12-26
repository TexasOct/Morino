//! Shared plugin and shell contracts exported directly to TypeScript as
//! `morino-plugin-sdk/native`.
//!
//! Keeping these enums and descriptors in `morino-plugin-sdk` ensures Rust
//! and TSX share one authoritative definition without duplicating lists across
//! `apps/morino-client` and `packages/sdk`.

use nsh_core::{element::Registry, prelude::*};

use crate::{
    CloseCheckResult, PluginInvokeResult, RustBackendDescriptor, RustCommandDescriptor,
    RustPanelDescriptor,
};

/// Client action names shared by the Rust core and TSX host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum ActionKind {
    /// Open a panel in a slot or placement.
    #[prop(rename = "OpenPanel")]
    OpenPanel,
    /// Send a custom action payload to a panel instance.
    #[prop(rename = "SendToPanel")]
    SendToPanel,
    /// Focus a panel by id or resource key.
    #[prop(rename = "FocusPanel")]
    FocusPanel,
    /// Focus content inside a panel when unblocked.
    #[prop(rename = "ContentFocus")]
    ContentFocus,
    /// Close a panel with confirmation custody.
    #[prop(rename = "ClosePanel")]
    ClosePanel,
    /// Retire a stale panel without confirmation.
    #[prop(rename = "RetirePanel")]
    RetirePanel,
    /// Retire multiple stale panels without confirmation.
    #[prop(rename = "RetirePanels")]
    RetirePanels,
    /// Split a leaf along an axis.
    #[prop(rename = "SplitLeaf")]
    SplitLeaf,
    /// Toggle leaf maximization inside its stage.
    #[prop(rename = "ToggleMaximizeLeaf")]
    ToggleMaximizeLeaf,
    /// Restore a tucked sibling panel.
    #[prop(rename = "RestoreTucked")]
    RestoreTucked,
    /// Activate a stage by id.
    #[prop(rename = "ActivateStage")]
    ActivateStage,
    /// Focus a leaf inside a stage.
    #[prop(rename = "FocusStageLeaf")]
    FocusStageLeaf,
    /// Combine one leaf into a split with another.
    #[prop(rename = "CombineIntoSplit")]
    CombineIntoSplit,
    /// Detach a leaf into its own standalone stage.
    #[prop(rename = "DetachLeafToStage")]
    DetachLeafToStage,
    /// Detach a leaf into a stage next to a target stage.
    #[prop(rename = "DetachLeafToStageNear")]
    DetachLeafToStageNear,
    /// Reorder a stage in the strip.
    #[prop(rename = "ReorderStages")]
    ReorderStages,
    /// Swap two leaves within a stage.
    #[prop(rename = "SwapStageLeaves")]
    SwapStageLeaves,
    /// Reorder a split leaf relative to a sibling.
    #[prop(rename = "ReorderSplitLeaf")]
    ReorderSplitLeaf,
    /// Close all sibling panels except the target.
    #[prop(rename = "CloseOtherPanels")]
    CloseOtherPanels,
    /// Close all panels inside a leaf.
    #[prop(rename = "CloseLeaf")]
    CloseLeaf,
    /// Focus a leaf by id.
    #[prop(rename = "FocusLeaf")]
    FocusLeaf,
    /// Invoke a registered add-menu entry.
    #[prop(rename = "InvokeAddMenu")]
    InvokeAddMenu,
    /// Resize a split divider.
    #[prop(rename = "ResizeSplit")]
    ResizeSplit,
    /// Reset a split divider to equal ratio.
    #[prop(rename = "ResetSplit")]
    ResetSplit,
    /// Flip a split axis between horizontal and vertical.
    #[prop(rename = "FlipSplitAxis")]
    FlipSplitAxis,
    /// Swap the two children of a split node.
    #[prop(rename = "SwapSplitChildren")]
    SwapSplitChildren,
    /// Equalize all split ratios in the active stage.
    #[prop(rename = "EqualizeSplits")]
    EqualizeSplits,
    /// Begin dragging a tab or panel.
    #[prop(rename = "BeginTabDrag")]
    BeginTabDrag,
    /// Update the active drag pointer coordinate.
    #[prop(rename = "UpdateTabDrag")]
    UpdateTabDrag,
    /// Complete the active drag operation.
    #[prop(rename = "FinishTabDrag")]
    FinishTabDrag,
    /// Cancel the active drag operation.
    #[prop(rename = "CancelTabDrag")]
    CancelTabDrag,
    /// Open or switch the right drawer.
    #[prop(rename = "ShowDrawer")]
    ShowDrawer,
    /// Begin closing the right drawer.
    #[prop(rename = "CloseDrawer")]
    CloseDrawer,
    /// Complete right-drawer closing after animation.
    #[prop(rename = "FinishCloseDrawer")]
    FinishCloseDrawer,
    /// Resize the right drawer width.
    #[prop(rename = "ResizeDrawer")]
    ResizeDrawer,
    /// Toggle maximization of the calling panel's leaf.
    #[prop(rename = "ToggleMaximizeSelf")]
    ToggleMaximizeSelf,
    /// Close the calling panel.
    #[prop(rename = "CloseSelf")]
    CloseSelf,
    /// Switch the active workspace.
    #[prop(rename = "SwitchWorkspace")]
    SwitchWorkspace,
    /// Display a toast notification.
    #[prop(rename = "ShowToast")]
    ShowToast,
    /// Request a confirmation modal dialog.
    #[prop(rename = "RequestModal")]
    RequestModal,
    /// Request reconnecting to the daemon.
    #[prop(rename = "RequestReconnect")]
    RequestReconnect,
    /// Toggle sidebar visibility.
    #[prop(rename = "ToggleSidebar")]
    ToggleSidebar,
    /// Set explicit sidebar visibility.
    #[prop(rename = "SetSidebarOpen")]
    SetSidebarOpen,
    /// Set the sidebar navigator mode.
    #[prop(rename = "SetNavigatorMode")]
    SetNavigatorMode,
    /// Update the sidebar search query.
    #[prop(rename = "SetSidebarSearch")]
    SetSidebarSearch,
    /// Filter sidebar workspaces by host key.
    #[prop(rename = "SetHostFilter")]
    SetHostFilter,
    /// Toggle expansion of a project group.
    #[prop(rename = "ToggleProject")]
    ToggleProject,
    /// Select the active settings category.
    #[prop(rename = "SetSettingsCategory")]
    SetSettingsCategory,
    /// Set light/dark/system appearance mode.
    #[prop(rename = "SetAppearance")]
    SetAppearance,
    /// Select a theme preset id.
    #[prop(rename = "SetThemePreset")]
    SetThemePreset,
    /// Select the UI locale.
    #[prop(rename = "SetLocale")]
    SetLocale,
    /// Configure window material translucency.
    #[prop(rename = "SetMaterial")]
    SetMaterial,
    /// Configure UI and monospace font preferences.
    #[prop(rename = "SetFonts")]
    SetFonts,
    /// Configure light and dark syntax themes.
    #[prop(rename = "SetSyntaxThemes")]
    SetSyntaxThemes,
    /// Toggle the quick appearance popover.
    #[prop(rename = "ToggleQuickAppearance")]
    ToggleQuickAppearance,
    /// Open the add-project modal.
    #[prop(rename = "RequestAddProject")]
    RequestAddProject,
    /// Open the archives modal.
    #[prop(rename = "RequestArchives")]
    RequestArchives,
    /// Open the host-management workbench.
    #[prop(rename = "RequestManageHosts")]
    RequestManageHosts,
    /// Create a workspace in a project.
    #[prop(rename = "CreateWorkspace")]
    CreateWorkspace,
    /// Rename an existing project.
    #[prop(rename = "RenameProject")]
    RenameProject,
    /// Rename an existing workspace.
    #[prop(rename = "RenameWorkspace")]
    RenameWorkspace,
    /// Archive a workspace.
    #[prop(rename = "ArchiveWorkspace")]
    ArchiveWorkspace,
    /// Restore an archived workspace.
    #[prop(rename = "RestoreWorkspace")]
    RestoreWorkspace,
    /// Remove a project registration.
    #[prop(rename = "RemoveProject")]
    RemoveProject,
    /// Request closing the window or quitting the client/service.
    #[prop(rename = "RequestWindowClose")]
    RequestWindowClose,
    /// Confirm an in-flight window close prompt.
    #[prop(rename = "ConfirmWindowClose")]
    ConfirmWindowClose,
    /// Cancel an in-flight window close prompt.
    #[prop(rename = "CancelWindowClose")]
    CancelWindowClose,
    /// Finalize an approved window close or quit operation.
    #[prop(rename = "FinishWindowClose")]
    FinishWindowClose,
}

/// Settings categories shared by Rust and TSX.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum SettingsCategoryKind {
    /// Appearance, theme presets, and material settings.
    #[prop(rename = "appearance")]
    Appearance,
    /// UI and code font settings.
    #[prop(rename = "fonts")]
    Fonts,
    /// Syntax highlighting theme settings.
    #[prop(rename = "syntax")]
    Syntax,
    /// Keyboard shortcut reference and customization.
    #[prop(rename = "shortcuts")]
    Shortcuts,
    /// Language and locale settings.
    #[prop(rename = "language")]
    Language,
    /// Application version, updates, and credits.
    #[prop(rename = "about")]
    About,
}

/// Window close kinds shared by Rust and TSX.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum WindowCloseKind {
    /// Close or hide the main window.
    #[prop(rename = "closeWindow")]
    CloseWindow,
    /// Quit the client UI process.
    #[prop(rename = "quitClient")]
    QuitClient,
    /// Quit both client and managed local daemon service.
    #[prop(rename = "quitService")]
    QuitService,
}

/// Preference appearance modes shared by Rust and TSX.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PreferenceAppearance {
    /// Follow operating-system appearance.
    #[prop(rename = "system")]
    System,
    /// Force light appearance.
    #[prop(rename = "light")]
    Light,
    /// Force dark appearance.
    #[prop(rename = "dark")]
    Dark,
}

/// Close decision choices shared by Rust and TSX.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum CloseChoice {
    /// Save pending changes before closing.
    #[prop(rename = "save")]
    Save,
    /// Discard pending changes and close.
    #[prop(rename = "discard")]
    Discard,
    /// Cancel closing and keep the panel open.
    #[prop(rename = "keepOpen")]
    KeepOpen,
}

/// How a plugin panel mounts inside the surface frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PanelMountMode {
    /// Mounted only while visible.
    #[prop(rename = "inline")]
    Inline,
    /// Kept mounted in the background to preserve state or native views.
    #[prop(rename = "retained")]
    Retained,
}

/// Host surface slot accepting a plugin panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PanelSlot {
    /// Primary tiling stage area.
    #[prop(rename = "tiling")]
    Tiling,
    /// Docked or overlay right drawer.
    #[prop(rename = "rightDrawer")]
    RightDrawer,
    /// Full-window main page overlay (such as Settings).
    #[prop(rename = "mainPage")]
    MainPage,
}

/// Grouping section inside the titlebar `+` menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum AddMenuSection {
    /// Primary panel launchers.
    #[prop(rename = "primary")]
    Primary,
    /// Terminal or shell profile entries.
    #[prop(rename = "profile")]
    Profile,
    /// Coding agent launcher entries.
    #[prop(rename = "agent")]
    Agent,
}

/// Divider treatment between a pane header and body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PaneHeaderDividerMode {
    /// Show a hairline border under the header.
    #[prop(rename = "hairline")]
    Hairline,
    /// Omit the divider line.
    #[prop(rename = "none")]
    None,
}

/// Whether a panel tab may be dragged between panes and stages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PanelDragPolicy {
    /// User may drag and drop the tab freely.
    #[prop(rename = "movable")]
    Movable,
    /// Tab stays pinned in place.
    #[prop(rename = "fixed")]
    Fixed,
}

/// Target edge used when combining one pane into a split with another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum SplitEdge {
    /// Place before target horizontally.
    #[prop(rename = "left")]
    Left,
    /// Place after target horizontally.
    #[prop(rename = "right")]
    Right,
    /// Place before target vertically.
    #[prop(rename = "top")]
    Top,
    /// Place after target vertically.
    #[prop(rename = "bottom")]
    Bottom,
}

/// Lifecycle events delivered to a mounted plugin panel instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum LifecycleEvent {
    /// Panel became visible.
    #[prop(rename = "shown")]
    Shown,
    /// Panel became hidden.
    #[prop(rename = "hidden")]
    Hidden,
    /// Panel gained focus.
    #[prop(rename = "focused")]
    Focused,
    /// Panel lost focus.
    #[prop(rename = "blurred")]
    Blurred,
    /// Active workspace changed.
    #[prop(rename = "workspaceChanged")]
    WorkspaceChanged,
    /// Panel instance is being disposed.
    #[prop(rename = "disposed")]
    Disposed,
}

/// Severity level for toast notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum ToastLevel {
    /// Informational notification.
    #[prop(rename = "info")]
    Info,
    /// Success confirmation notification.
    #[prop(rename = "success")]
    Success,
    /// Warning notification.
    #[prop(rename = "warning")]
    Warning,
    /// Error notification.
    #[prop(rename = "error")]
    Error,
}

/// Activity status displayed on a panel instance tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum PanelStatus {
    /// Idle with no active background work.
    #[prop(rename = "idle")]
    Idle,
    /// Actively running work.
    #[prop(rename = "running")]
    Running,
    /// Completed work awaiting acknowledgment.
    #[prop(rename = "done")]
    Done,
    /// Encountered an error.
    #[prop(rename = "error")]
    Error,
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
}

/// Shared plugin SDK contract module exported to TypeScript.
#[module]
pub struct PluginSdk;

#[module]
impl PluginSdk {
    /// Returns all supported client action kinds.
    pub fn action_kinds() -> Vec<ActionKind> {
        vec![
            ActionKind::OpenPanel,
            ActionKind::SendToPanel,
            ActionKind::FocusPanel,
            ActionKind::ContentFocus,
            ActionKind::ClosePanel,
            ActionKind::RetirePanel,
            ActionKind::RetirePanels,
            ActionKind::SplitLeaf,
            ActionKind::ToggleMaximizeLeaf,
            ActionKind::RestoreTucked,
            ActionKind::ActivateStage,
            ActionKind::FocusStageLeaf,
            ActionKind::CombineIntoSplit,
            ActionKind::DetachLeafToStage,
            ActionKind::DetachLeafToStageNear,
            ActionKind::ReorderStages,
            ActionKind::SwapStageLeaves,
            ActionKind::ReorderSplitLeaf,
            ActionKind::CloseOtherPanels,
            ActionKind::CloseLeaf,
            ActionKind::FocusLeaf,
            ActionKind::InvokeAddMenu,
            ActionKind::ResizeSplit,
            ActionKind::ResetSplit,
            ActionKind::FlipSplitAxis,
            ActionKind::SwapSplitChildren,
            ActionKind::EqualizeSplits,
            ActionKind::BeginTabDrag,
            ActionKind::UpdateTabDrag,
            ActionKind::FinishTabDrag,
            ActionKind::CancelTabDrag,
            ActionKind::ShowDrawer,
            ActionKind::CloseDrawer,
            ActionKind::FinishCloseDrawer,
            ActionKind::ResizeDrawer,
            ActionKind::ToggleMaximizeSelf,
            ActionKind::CloseSelf,
            ActionKind::SwitchWorkspace,
            ActionKind::ShowToast,
            ActionKind::RequestModal,
            ActionKind::RequestReconnect,
            ActionKind::ToggleSidebar,
            ActionKind::SetSidebarOpen,
            ActionKind::SetNavigatorMode,
            ActionKind::SetSidebarSearch,
            ActionKind::SetHostFilter,
            ActionKind::ToggleProject,
            ActionKind::SetSettingsCategory,
            ActionKind::SetAppearance,
            ActionKind::SetThemePreset,
            ActionKind::SetLocale,
            ActionKind::SetMaterial,
            ActionKind::SetFonts,
            ActionKind::SetSyntaxThemes,
            ActionKind::ToggleQuickAppearance,
            ActionKind::RequestAddProject,
            ActionKind::RequestArchives,
            ActionKind::RequestManageHosts,
            ActionKind::CreateWorkspace,
            ActionKind::RenameProject,
            ActionKind::RenameWorkspace,
            ActionKind::ArchiveWorkspace,
            ActionKind::RestoreWorkspace,
            ActionKind::RemoveProject,
            ActionKind::RequestWindowClose,
            ActionKind::ConfirmWindowClose,
            ActionKind::CancelWindowClose,
            ActionKind::FinishWindowClose,
        ]
    }

    /// Returns all supported settings categories.
    pub fn settings_categories() -> Vec<SettingsCategoryKind> {
        vec![
            SettingsCategoryKind::Appearance,
            SettingsCategoryKind::Fonts,
            SettingsCategoryKind::Syntax,
            SettingsCategoryKind::Shortcuts,
            SettingsCategoryKind::Language,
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
        assert_eq!(PluginSdk::settings_categories().len(), 6);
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
