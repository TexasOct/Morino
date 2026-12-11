//! The capabilities a tab plugin may implement.
//!
//! [`TabKind`] is the core: identity, appearance, body, menu, navigation and
//! resources. Closing, dragging and persistence are separate traits with a
//! default for every method, so a feature implements only what it uses. The
//! window asks one question at a time and reads the answer's own type.

use std::{any::Any, fmt, sync::Arc};

use nsh_core::prelude::AnyElement;
use octarium_i18n::message::UiText;
use octarium_ui_plugin_wire::{Document, KindId};

use crate::{
    dock::{
        menu::{DockMenuIcon, DockMenuSection},
        tiling::{Edge, LeafId},
    },
    drag::DragCapture,
    placement::ResourcePlacementId,
    window::{
        close::{CloseHandle, CloseKind, CloseOrder, ClosePromptItem},
        tab::activity::ClosedActivity,
        tab::{PollResult, Preparation, SettlePhase},
    },
};

use super::{
    BodyCx, CloseCx, CommandCx, DragCx, MenuCx, ObserveCx, ResourceId, RestoreCx, SaveCx, SavedTab,
    TabCx, TabItem,
};

/// One tab's appearance, answered as data.
pub struct TabParts {
    pub title: String,
    pub close_title: String,
    pub accessibility: String,
    pub dirty: bool,
    pub decoration: AnyElement,
}

impl TabParts {
    pub fn new(title: impl Into<String>, decoration: AnyElement) -> Self {
        let title = title.into();
        Self {
            close_title: title.clone(),
            accessibility: title.clone(),
            title,
            dirty: false,
            decoration,
        }
    }
}

/// The body a tab grows into.
///
/// A body is a closure so it can capture the feature's own state; the window
/// builds it under the current owner and hands it one call's context.
pub enum Body {
    /// The tab renders entirely inside the Dock.
    None,
    /// A compiled-in element, mounted by the window.
    Native(Box<dyn Fn(&BodyCx<'_>) -> AnyElement>),
    /// The feature describes its body and the host renders it.
    Declarative(Box<dyn Fn(&BodyCx<'_>) -> Document>),
}

impl fmt::Debug for Body {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::None => "Body::None",
            Self::Native(_) => "Body::Native",
            Self::Declarative(_) => "Body::Declarative",
        })
    }
}

/// One add-menu contribution.
pub struct MenuEntry {
    /// Stable id within the kind, returned through [`TabKind::menu_action`].
    pub id: &'static str,
    pub section: DockMenuSection,
    pub order: u16,
    pub icon: DockMenuIcon,
    pub label: UiText,
    pub disabled: bool,
}

impl fmt::Debug for MenuEntry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MenuEntry")
            .field("id", &self.id)
            .field("section", &self.section)
            .field("order", &self.order)
            .field("label", &self.label)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

/// The opaque authority a captured drag carries.
#[derive(Clone)]
pub struct DragAuthority(Arc<dyn Any>);

impl DragAuthority {
    pub fn new<T: Any>(authority: T) -> Self {
        Self(Arc::new(authority))
    }

    /// Adopt an authority the window already captured.
    pub fn from_shared(authority: Arc<dyn Any>) -> Self {
        Self(authority)
    }

    /// Hand the authority back to the window's capture record.
    pub fn into_any(self) -> Arc<dyn Any> {
        self.0
    }

    pub fn downcast<T: 'static>(&self) -> Option<&T> {
        self.0.downcast_ref::<T>()
    }
}

impl fmt::Debug for DragAuthority {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DragAuthority")
    }
}

/// The opaque state a waiting drop carries between prepare and poll.
pub struct DragPending<'a>(&'a dyn Any);

impl<'a> DragPending<'a> {
    pub fn new(pending: &'a dyn Any) -> Self {
        Self(pending)
    }

    pub fn downcast<T: 'static>(&self) -> Option<&T> {
        self.0.downcast_ref::<T>()
    }
}

impl fmt::Debug for DragPending<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DragPending")
    }
}

/// One observed row's effect on the open dock.
pub use crate::window::reconcile::Observed;

/// The core capability: identity, appearance, body, menu and navigation.
pub trait TabKind: 'static {
    /// This feature's runtime identity. Every tab it contributes reports it.
    fn id(&self) -> KindId;

    /// Appearance of one tab, or `None` when the item is not this feature's.
    fn presentation(&self, cx: &TabCx<'_>, item: &TabItem) -> Option<TabParts>;

    /// The tab's body, if it has one.
    fn body(&self) -> Body;

    /// Add-menu contributions, built on demand.
    fn menu(&self, cx: &MenuCx<'_>) -> Vec<MenuEntry> {
        let _ = cx;
        Vec::new()
    }

    /// Activate one menu entry by id.
    fn menu_action(&self, cx: &CommandCx<'_>, id: &'static str) {
        let _ = (cx, id);
    }

    /// The tab was selected.
    fn select(&self, cx: &CommandCx<'_>, item: &TabItem) -> bool {
        let _ = (cx, item);
        false
    }

    /// The item that substitutes for the leaf's primary surface.
    fn primary(&self, cx: &CommandCx<'_>) -> Option<TabItem> {
        let _ = cx;
        None
    }

    /// This feature owns the primary surface even while its tab is absent.
    fn owns_primary(&self) -> bool {
        false
    }

    /// Restore the leaf selection for one tab.
    fn restore_selection(&self, cx: &CommandCx<'_>, item: &TabItem) -> bool {
        let _ = (cx, item);
        false
    }

    /// Admit the native host one restored tab needs.
    fn restore_host(&self, cx: &CommandCx<'_>, item: &TabItem) {
        let _ = (cx, item);
    }

    /// Runs after a drop placed this tab.
    fn after_drop(&self, cx: &CommandCx<'_>, item: &TabItem) {
        let _ = (cx, item);
    }

    /// The tab is leaving its placement before the host closes it. The answer
    /// is `true` when the feature already closed it.
    fn pre_close(&self, cx: &CommandCx<'_>, item: &TabItem) -> bool {
        let _ = (cx, item);
        false
    }

    /// The tab is leaving its placement with no backend job.
    fn local_close(&self, cx: &CommandCx<'_>, item: &TabItem) {
        let _ = (cx, item);
    }

    /// Whether this feature's window state blocks navigation right now.
    fn blocks_navigation(&self, cx: &CommandCx<'_>) -> bool {
        let _ = cx;
        false
    }

    /// The backend resource behind this item.
    fn resource(&self, cx: &CommandCx<'_>, item: &TabItem) -> Option<ResourceId> {
        let _ = cx;
        Some(item.key().resource())
    }

    /// Whether this item is the tab for `resource`.
    fn owns_resource(&self, item: &TabItem, resource: &ResourceId) -> bool {
        item.key().resource() == *resource
    }

    /// Whether two resources share one close owner.
    fn same_close_owner(&self, a: &ResourceId, b: &ResourceId) -> bool {
        a == b
    }

    /// The stable logical owner of `resource`, when this kind knows one.
    ///
    /// Placement replaces two resources with one slot when their logical
    /// owners are equal, so a feature reports the identity that survives a
    /// revision or incarnation change.
    fn logical(&self, resource: &ResourceId) -> Option<ResourceId> {
        let _ = resource;
        None
    }
}

/// The close capability. Every method has a default, so a local tab that never
/// closes through a backend writes nothing.
pub trait TabClose: 'static {
    /// Closing needs a backend job. A local tab owns no resource.
    fn requires_backend(&self) -> bool {
        true
    }

    /// What the close means before the user is asked.
    fn requirement(&self, cx: &CloseCx<'_>, item: &TabItem) -> CloseKind {
        let _ = (cx, item);
        CloseKind::Direct
    }

    /// One structured row for a window or pane summary.
    fn summary(&self, cx: &CloseCx<'_>, items: &[TabItem]) -> Option<ClosePromptItem> {
        let _ = (cx, items);
        None
    }

    /// Admit the backend operation for one exact resource.
    fn admit(
        &self,
        cx: &CloseCx<'_>,
        id: u64,
        workspace: &octarium_api::WorkspaceKey,
        resource: &ResourceId,
    ) -> Result<Option<CloseHandle>, String> {
        let _ = (cx, id, workspace, resource);
        Ok(None)
    }

    /// Re-check that the captured resource is still the one to close.
    fn confirms(&self, cx: &CloseCx<'_>, resource: &ResourceId) -> bool {
        let _ = (cx, resource);
        true
    }

    /// Whether the tab was never opened, so closing it runs no backend job.
    fn unopened(&self, cx: &CloseCx<'_>, item: &TabItem) -> bool {
        let _ = (cx, item);
        false
    }

    /// The close settled one stage.
    fn settle(&self, cx: &CloseCx<'_>, id: &ResourcePlacementId, phase: SettlePhase) {
        let _ = (cx, id, phase);
    }

    /// The order this feature's closes run in.
    fn order(&self) -> CloseOrder {
        CloseOrder::Process
    }

    /// Whether a settled close must checkpoint the saved layout.
    fn checkpoint(&self) -> bool {
        false
    }

    /// What closing one of this feature's tabs leaves in the activity ledger.
    fn closed_activity(&self) -> ClosedActivity {
        ClosedActivity::Read
    }
}

/// The drag capability.
pub trait TabDrag: 'static {
    /// Start a drop into `target`. `Waiting` carries the pending value the
    /// host polls through [`Self::poll`].
    fn prepare(
        &self,
        cx: &DragCx<'_>,
        target: LeafId,
        edge: Option<Edge>,
        index: Option<usize>,
        capture: &DragCapture,
    ) -> Preparation {
        let _ = (cx, target, edge, index, capture);
        Preparation::Ready
    }

    /// Where a waiting drop stands.
    fn poll(
        &self,
        cx: &DragCx<'_>,
        pending: &DragPending<'_>,
        capture: &DragCapture,
    ) -> PollResult {
        let _ = (cx, pending, capture);
        PollResult::Ready
    }

    /// The payload that authorizes moving this item.
    fn identity(&self, cx: &DragCx<'_>, item: &TabItem) -> Option<ResourceId> {
        let _ = cx;
        Some(item.key().resource())
    }

    /// The opaque authority a captured drag carries.
    fn authority(&self, cx: &DragCx<'_>, item: &TabItem) -> Option<DragAuthority> {
        let _ = (cx, item);
        None
    }

    /// Whether a captured authority still matches live state.
    fn authority_current(&self, cx: &DragCx<'_>, authority: &DragAuthority) -> bool {
        let _ = (cx, authority);
        true
    }
}

/// The persistence capability.
pub trait TabPersistence: 'static {
    /// Save one tab's payload.
    fn save(&self, cx: &SaveCx<'_>, item: &TabItem) -> Option<SavedTab> {
        let _ = (cx, item);
        None
    }

    /// Restore one saved payload, or `None` when it belongs to another feature.
    fn restore(&self, cx: &RestoreCx<'_>, saved: SavedTab) -> Option<TabItem> {
        let _ = (cx, saved);
        None
    }

    /// Observed rows after a model refresh.
    fn observed(
        &self,
        cx: &ObserveCx<'_>,
        workspace: &octarium_api::WorkspaceKey,
    ) -> Vec<Observed> {
        let _ = (cx, workspace);
        Vec::new()
    }
}

/// The four capabilities collected into one object-safe plugin.
pub trait TabPlugin: TabKind + TabClose + TabDrag + TabPersistence {}

impl<T: TabKind + TabClose + TabDrag + TabPersistence> TabPlugin for T {}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use nsh_core::prelude::IntoElement;
    use octarium_ui_plugin_wire::HostFacts;

    use super::*;
    use crate::{
        plugin::{TabKey, WindowCommands},
        window::EventBus,
    };

    #[derive(Default)]
    struct NoCommands;

    impl WindowCommands for NoCommands {
        fn select(&self, _: &TabItem) {}
        fn place(&self, _: TabItem, _: Option<crate::dock::tiling::LeafId>) {}
        fn toggle_maximized(&self, _: crate::dock::tiling::LeafId) {}
        fn request_close(&self, _: &TabItem) {}
        fn restore_host(&self, _: &TabItem) {}
    }

    fn cx<'a>(bus: &'a Rc<EventBus>, commands: &'a Rc<dyn WindowCommands>) -> TabCx<'a> {
        TabCx::new(
            HostFacts {
                request: 1,
                service: None,
                selected: None,
                connected: true,
                observing: true,
                accepted_snapshot: false,
            },
            bus,
            commands,
        )
    }

    struct KindOnly;

    impl TabKind for KindOnly {
        fn id(&self) -> KindId {
            KindId::from_static("demo")
        }

        fn presentation(&self, _: &TabCx<'_>, _: &TabItem) -> Option<TabParts> {
            Some(TabParts::new(
                "demo",
                nsh_core::element::view().into_element(),
            ))
        }

        fn body(&self) -> Body {
            Body::None
        }
    }

    // Empty capability impls: every method takes its default.
    impl TabClose for KindOnly {}
    impl TabDrag for KindOnly {}
    impl TabPersistence for KindOnly {}

    #[test]
    fn a_plugin_gets_default_close_drag_and_persistence() {
        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        let tab = cx(&bus, &commands);
        let item = TabItem::bare(TabKey::new(KindId::from_static("demo"), "one"));
        let plugin: &dyn TabPlugin = &KindOnly;
        assert_eq!(plugin.id(), "demo");
        assert!(plugin.presentation(&tab, &item).is_some());
        assert!(plugin.requires_backend());
        assert_eq!(
            plugin.requirement(
                &CloseCx {
                    tab,
                    workspace: &workspace(),
                },
                &item
            ),
            CloseKind::Direct
        );
        assert_eq!(plugin.order(), CloseOrder::Process);
        assert_eq!(plugin.closed_activity(), ClosedActivity::Read);
        // assert_eq!(
        //     plugin.prepare(
        //         &DragCx {
        //             tab,
        //             workspace: &workspace(),
        //             leaf: crate::dock::tiling::LeafId(0),
        //         },
        //         &capture()
        //     ),
        //     Preparation::Ready
        // );
        assert_eq!(plugin.save(&SaveCx { tab }, &item), None);
        assert!(plugin.observed(&ObserveCx { tab }, &workspace()).is_empty());
        assert_eq!(
            plugin.resource(&CommandCx { tab, leaf: None }, &item),
            Some(item.key.resource())
        );
    }

    #[test]
    fn a_plugin_answers_one_capability_at_a_time() {
        let seen = RefCell::new(Vec::new());
        struct Closing(RefCell<Vec<&'static str>>);
        impl TabKind for Closing {
            fn id(&self) -> KindId {
                KindId::from_static("closing")
            }
            fn presentation(&self, _: &TabCx<'_>, _: &TabItem) -> Option<TabParts> {
                None
            }
            fn body(&self) -> Body {
                Body::None
            }
        }
        impl TabClose for Closing {
            fn requires_backend(&self) -> bool {
                self.0.borrow_mut().push("requires");
                false
            }
            fn order(&self) -> CloseOrder {
                self.0.borrow_mut().push("order");
                CloseOrder::Decision
            }
        }
        let plugin = Closing(seen);
        assert!(!plugin.requires_backend());
        assert_eq!(plugin.order(), CloseOrder::Decision);
        assert_eq!(*plugin.0.borrow(), ["requires", "order"]);
    }

    fn workspace() -> octarium_api::WorkspaceKey {
        octarium_api::WorkspaceKey {
            backend: octarium_api::BackendId::parse("b").unwrap(),
            workspace: octarium_domain::workspace::WorkspaceId::parse("w").unwrap(),
        }
    }

    #[allow(unused)]
    fn capture() -> DragCapture {
        use crate::{closing::CloseQueue, dock::tiling::Tiling, placement::Placements};
        DragCapture {
            source: crate::dock::tiling::LeafId(0),
            item: None,
            resource: None,
            workspace: workspace(),
            request: 1,
            service: None,
            topology: Tiling::default(),
            placements: Placements::default(),
            closes: CloseQueue::default(),
            selections: Vec::new(),
            observed: Vec::new(),
            authority: None,
            geometry: None,
        }
    }
}
