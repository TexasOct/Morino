//! The plugin contract: a plugin registers providers, a provider makes
//! instances, an instance owns one panel's body and lifetime.

use std::{
    borrow::Cow,
    collections::HashMap,
    rc::Rc,
};

use morino_api::WorkspaceKey;
use morino_domain::workspace::{SyncedTabKey, SyncedTabRecord, WorkspaceTabsState};
use morino_i18n::message::UiText;
use morino_ui_kit::style::StatusLight;
use nsh_core::prelude::{AnyElement, Memo};
use serde_json::Value;

use crate::{
    frame::{
        LeafId,
        close::{CloseJob, CloseKind, ClosePromptItem},
    },
    plugin::{
        PlacementHint, ResourceKey, bridge::HostBridge, descriptor::PanelDescriptor,
        registry::PluginRegistry, service::ServiceContainer,
    },
};

/// Section grouping for a tiling pane's `+` menu.
///
/// Rendering walks sections in declaration order; `Profile` starts a new
/// visual group separated by a hairline divider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AddMenuSection {
    Primary,
    Profile,
    Agent,
}

impl AddMenuSection {
    pub const ALL: [Self; 3] = [Self::Primary, Self::Profile, Self::Agent];

    /// Whether this section opens a new group with a leading separator.
    pub fn starts_group(self) -> bool {
        matches!(self, Self::Profile)
    }
}

/// Leading artwork for one `+` menu entry.
pub enum AddMenuIcon {
    Named(&'static str),
    Element(Box<AnyElement>),
}

/// One extensible contribution to a tiling pane's `+` menu.
pub struct AddMenuEntry {
    pub id: Cow<'static, str>,
    pub section: AddMenuSection,
    pub order: u16,
    pub icon: AddMenuIcon,
    pub label: UiText,
    pub disabled: bool,
}

/// One searchable entry surfaced by a provider to the shell sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchEntry {
    pub workspace: WorkspaceKey,
    pub resource: ResourceKey,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Option<&'static str>,
    pub status: StatusLight,
}

/// Tab-level presentation supplied by an instance.
pub struct TabPresentation {
    pub title: Memo<String>,
    pub close_title: Memo<String>,
    pub accessibility: Memo<String>,
    pub dirty: Memo<bool>,
    pub decoration: Rc<dyn Fn() -> AnyElement>,
}

/// Inline on-tab editor supplied by an instance when a tab is being renamed.
#[derive(Clone)]
pub struct TabInlineEditor {
    pub active: Memo<Option<Rc<()>>>,
    pub mount: Rc<dyn Fn() -> AnyElement>,
}

/// One extensible contribution to a tab's context menu.
pub struct TabMenuEntry {
    pub id: &'static str,
    pub icon: &'static str,
    pub label: UiText,
    pub disabled: Rc<dyn Fn() -> bool>,
    pub on_select: Rc<dyn Fn(nsh_core::prelude::ElementRef)>,
}

/// How an instance may be dragged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DragPolicy {
    /// Move between leaves, keeping the instance identity.
    Movable,
    /// Reorder tabs inside one leaf only.
    ReorderOnly,
    /// Not draggable.
    Fixed,
}

/// A lifecycle fact delivered to an instance after the frame changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LifecycleEvent {
    Shown,
    Hidden,
    Focused,
    Blurred,
    WorkspaceChanged,
    Disposed,
}

/// A content focus target the frame detected inside a pane.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContentFocus {
    pub leaf: LeafId,
    pub resource: ResourceKey,
}

/// Optional hook for a window that keeps its own focus state.
///
/// The frame already activates the pane when focus enters a panel body. A
/// window that needs its own focus-awareness or focus switching can install
/// this hook through [`crate::frame::FrameState::set_window_focus_hook`].
/// Every method has a default, so a window may implement only what it needs
/// — or nothing at all and keep the generic behavior.
pub trait WindowFocusHook {
    /// Called before content focus activates `target` through the frame.
    /// Return `true` to let the frame perform the default activation, or
    /// `false` when the window handled the focus switch itself.
    fn begin_content_focus(&self, _target: &ContentFocus) -> bool {
        true
    }

    /// Called after the frame accepted a content-focus switch to `target`.
    fn content_focused(&self, _target: &ContentFocus) {}
}

/// How the frame draws the bottom boundary of a tiling pane's header.
///
/// Most plugins keep [`Self::Hairline`] (the frame's standard tapered 1px
/// divider). A plugin that handles its own header-to-body transition inside
/// `mount()` (for example, a scrolling edge fade) returns [`Self::None`], or
/// supplies a custom boundary element via [`Self::Custom`].
#[derive(Default)]
pub enum PaneHeaderDivider {
    /// Default: the frame renders its standard tapered 1px hairline divider.
    #[default]
    Hairline,
    /// Delegated to the panel body: the frame renders no divider.
    None,
    /// Custom boundary element rendered by the frame at the bottom edge of the header.
    Custom(Box<AnyElement>),
}

impl PaneHeaderDivider {
    /// Wrap any element into [`Self::Custom`].
    pub fn custom(element: impl nsh_core::prelude::IntoElement) -> Self {
        Self::Custom(Box::new(element.into_element()))
    }
}

/// One mounted panel body.
///
/// Object safe on purpose: the frame stores `Box<dyn PanelInstance>` and
/// never learns a feature type.
pub trait PanelInstance: 'static {
    /// The body. A retained instance's `mount` is called exactly once.
    fn mount(&self) -> AnyElement;

    /// A main page may replace the workspace directory while it is active.
    fn mount_navigation(&self, _on_select: Rc<dyn Fn()>) -> Option<AnyElement> {
        None
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        None
    }

    /// Opaque, bounded feature label captured for cold restore. Providers
    /// deserialize their own format; `None` leaves nothing to restore.
    fn persisted_label(&self) -> Option<String> {
        None
    }

    /// Contributions this instance adds to its tab's context menu.
    fn tab_menu_entries(&self) -> Vec<TabMenuEntry> {
        Vec::new()
    }

    /// Optional inline on-tab editor (for example, inline rename) rendered
    /// directly inside the tab slot in place of the static title button.
    fn tab_inline_editor(&self) -> Option<TabInlineEditor> {
        None
    }

    /// Optional interactive chrome placed directly after the pane identity in
    /// the pane's card header and before the frame-owned drag area (for
    /// example, a view switcher). The frame draws it verbatim and keeps the
    /// drag zone, native controls and close affordances after it.
    fn header_leading(&self) -> Option<AnyElement> {
        None
    }

    /// Optional compact context badge rendered on the trailing side of the
    /// pane's single-tab card header (for example, VCS branch or path context).
    fn header_badge(&self) -> Option<AnyElement> {
        None
    }

    /// Controls how the bottom boundary of this panel's tiling header is drawn.
    ///
    /// Defaults to [`PaneHeaderDivider::Hairline`] so plugins that do not
    /// customize the boundary keep the frame's standard tapered divider.
    fn header_divider(&self) -> PaneHeaderDivider {
        PaneHeaderDivider::Hairline
    }

    /// Optional live activity status light for this panel's tab.
    fn tab_status(&self) -> Option<Memo<StatusLight>> {
        None
    }

    /// Whether `tab_presentation().decoration` already renders `tab_status()`
    /// itself (for example via a status-tinted glyph). When `true`, the frame
    /// omits the generic leading status dot while still using `tab_status()`
    /// for accessible labels and workspace status rollups.
    fn tab_renders_status(&self) -> bool {
        false
    }

    /// Optional leading artwork for this panel's sidebar row. `None` reuses
    /// `tab_presentation().decoration`. A panel whose tab decoration embeds
    /// a trailing status indicator can supply the plain leading mark here.
    fn tab_sidebar_decoration(&self) -> Option<Rc<dyn Fn() -> AnyElement>> {
        None
    }

    /// Optional always-resident leading status indicator for this panel's
    /// sidebar row. When present it is rendered on the leading edge even in
    /// the normal state; when absent the row uses `tab_status()`.
    fn tab_sidebar_status(&self) -> Option<Rc<dyn Fn() -> AnyElement>> {
        None
    }

    /// Whether a Compact layout may hide the pane header and fill the screen.
    /// The memo is created once by the instance; `None` keeps the header.
    fn hides_compact_header(&self) -> Option<Memo<bool>> {
        None
    }

    fn close_kind(&self) -> CloseKind {
        CloseKind::Direct
    }

    /// Start closing. `Ok(None)` means it closed synchronously; a job keeps
    /// custody in the frame's close queue.
    fn begin_close(&self) -> Result<Option<Box<dyn CloseJob>>, String> {
        Ok(None)
    }

    fn handle_action(&self, _action: &str, _payload: &Value) {}

    fn on_lifecycle(&self, _event: LifecycleEvent) {}
}

/// A summary of a workspace-scoped resource offered by a provider for quick switching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceResourceSummary {
    pub resource: ResourceKey,
    pub title: String,
    pub icon: &'static str,
    pub status: StatusLight,
    pub attention: bool,
}

/// A factory for one kind of panel.
pub trait PanelProvider: 'static {
    fn descriptor(&self) -> PanelDescriptor;

    /// Optional workspace-level controls available even before a tab opens.
    fn mount_launcher(&self, _host: HostBridge) -> Option<AnyElement> {
        None
    }

    /// Optional content for a connected workspace without an open panel.
    fn mount_empty(&self, _host: HostBridge, _leaf: u64) -> Option<AnyElement> {
        None
    }

    /// Optional overlay chrome mounted under the shell's root overlay layer.
    fn mount_shell_overlay(&self, _host: HostBridge) -> Option<AnyElement> {
        None
    }

    /// Optional workspace-scoped list or section mounted inside the shell sidebar.
    fn mount_sidebar_section(&self, _host: HostBridge) -> Option<AnyElement> {
        None
    }

    /// Searchable workspace resources provided by this feature for shell search.
    fn search_entries(&self, _query: &str) -> Vec<SearchEntry> {
        Vec::new()
    }

    /// Display title for a persisted resource from its opaque feature label.
    fn persisted_title(&self, _resource: &ResourceKey, _label: Option<&str>) -> Option<String> {
        None
    }

    /// The initial resource a primary provider offers for an empty pane.
    fn primary_resource(&self) -> Option<ResourceKey> {
        Some(ResourceKey::new(self.descriptor().kind, "primary"))
    }

    /// Resources to hydrate when opening a cold workspace (first item stays focused).
    fn initial_workspace_resources(&self) -> Vec<ResourceKey> {
        self.primary_resource().into_iter().collect()
    }

    /// Workspace resources available for quick switching, ordered by priority.
    fn workspace_resources(&self) -> Vec<WorkspaceResourceSummary> {
        Vec::new()
    }

    /// Contributions this provider adds to a tiling pane's `+` menu.
    fn add_menu_entries(&self, _host: &HostBridge) -> Vec<AddMenuEntry> {
        Vec::new()
    }

    /// Handle activation of one of this provider's `+` menu entries using `placement`.
    fn invoke_add_menu(&self, _id: &str, _placement: PlacementHint, _host: HostBridge) {}

    /// Two resources with the same merge key share one instance.
    fn merge_key(&self, _resource: &ResourceKey) -> Option<String> {
        None
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance>;

    fn drag_policy(&self) -> DragPolicy {
        DragPolicy::Movable
    }

    /// One aggregated line for a multi-target close, sorted by weight.
    fn close_summary(&self, _targets: &[&dyn PanelInstance]) -> Option<ClosePromptItem> {
        None
    }

    /// Aggregated non-normal status lights for background workspaces known to this provider.
    fn workspace_statuses(&self) -> HashMap<WorkspaceKey, StatusLight> {
        HashMap::new()
    }

    /// Whether a persisted resource is still valid for the workspace being
    /// restored. `label` is the opaque feature label captured with it.
    fn accepts_persisted(
        &self,
        _resource: &ResourceKey,
        _workspace_scope: Option<&str>,
        _label: Option<&str>,
    ) -> bool {
        true
    }

    /// Maps a daemon-synced tab identity to this provider's panel resource key.
    fn resource_for_synced_tab(
        &self,
        _workspace: &WorkspaceKey,
        _key: &SyncedTabKey,
    ) -> Option<ResourceKey> {
        None
    }

    /// Maps one of this provider's panel resource keys back to its synced tab identity.
    fn synced_tab_for_resource(
        &self,
        _workspace: &WorkspaceKey,
        _resource: &ResourceKey,
    ) -> Option<SyncedTabKey> {
        None
    }

    /// Computes the opaque persisted label for a synced tab record.
    fn synced_tab_persisted_label(
        &self,
        _workspace: &WorkspaceKey,
        _record: &SyncedTabRecord,
        existing: Option<&str>,
    ) -> Option<String> {
        existing.map(str::to_owned)
    }

    /// Applies daemon-synced workspace tab metadata into this provider's state/services.
    fn apply_synced_workspace_tabs(
        &self,
        _workspace: &WorkspaceKey,
        _tabs: &WorkspaceTabsState,
        _services: &ServiceContainer,
    ) {
    }
}

/// One installed feature: registers every provider it owns.
pub trait MorinoPlugin: 'static {
    fn id(&self) -> &'static str;
    fn register(&self, registry: &mut PluginRegistry);
}
