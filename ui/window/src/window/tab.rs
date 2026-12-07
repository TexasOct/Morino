//! Dock tab presentation and behavior contract.
//!
//! The host places, selects, drags and closes a tab row. A tab owns how it is
//! labelled and decorated; a kind owns what selecting, restoring, dragging and
//! closing its resources means. Nothing here describes a resource kind, a mark
//! or a theme token.
use std::any::Any;

use nsh_core::prelude::AnyElement;
use octarium_api::WorkspaceKey;

use crate::{
    dock::tiling::{Edge, LeafId},
    pane::PaneItem,
    placement::{ResourceIdentity, ResourcePlacementId},
    window::close::{CloseHandle, CloseKind, CloseOrder, ClosePromptItem},
};

pub mod activity;

/// One tab's presentation, supplied by the crate that owns the resource.
pub trait Tab {
    fn title(&self) -> String;
    /// The label used by close menus and confirmations; may differ from
    /// [`Tab::title`] while a loading or unnamed resource has a fallback.
    fn close_title(&self) -> String;
    fn accessibility(&self) -> String;
    fn dirty(&self) -> bool;
    /// The tab's own leading decoration, drawn on demand: a file icon, a
    /// status light over an agent brand, a terminal glyph.
    fn decoration(&self) -> AnyElement;
}

/// What a kind may ask of the window that hosts it.
///
/// A kind reads only these facts; the window keeps its own state private.
pub trait TabHost {
    /// The workspace this window is showing, when one is selected.
    fn workspace(&self) -> Option<WorkspaceKey>;
    /// Whether the leaf shows its primary reading instead of its last
    /// selected native-body tab.
    fn primary_surface(&self) -> bool;
    /// A window-owned extension registered under `kind`. A kind treats an
    /// unknown extension as absent rather than as an error.
    fn extension(&self, kind: &'static str) -> Option<&dyn Any>;
}

/// How far a drop got before the host commits it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preparation {
    /// Nothing to wait for; the host may commit now.
    Ready,
    /// The kind started asynchronous work and the host must poll it.
    Waiting,
    /// The kind refused this drop.
    Refused,
}

/// Where a waiting drop stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PollResult {
    Waiting,
    Ready,
    /// A newer activation superseded this drop; do not commit it.
    Cancelled,
    Failed(String),
}

/// A kind's drop preparation and the exact resource a drop carries.
pub trait TabDragBehavior {
    /// Runs before the host commits. `capture` is the window's own drag
    /// capture, opaque here so every capture shape stays outside this crate.
    fn prepare(
        &self,
        host: &dyn TabHost,
        capture: &dyn Any,
        target: LeafId,
        edge: Option<Edge>,
        index: Option<usize>,
    ) -> Preparation;

    /// Polls the pending state a previous [`TabDragBehavior::prepare`] left
    /// behind. `pending` is the kind's own token.
    fn poll(&self, host: &dyn TabHost, pending: &dyn Any, capture: &dyn Any) -> PollResult;

    /// The canonical resource this kind's tab moves, or `None` when the tab
    /// cannot be captured. Returning `None` never falls back to the host's own
    /// placement identity: a kind that supplies this behavior owns the answer.
    fn identity(
        &self,
        _host: &dyn TabHost,
        _item: &PaneItem,
        _workspace: &WorkspaceKey,
    ) -> Option<ResourceIdentity> {
        None
    }
}

/// A kind's close policy: what a close asks, how it is admitted and settled.
///
/// A kind whose tab owns no backend resource supplies no behavior at all; the
/// host then closes the tab directly, in process order, without a summary.
pub trait TabCloseBehavior {
    /// What closing one tab means before the user has been asked.
    fn requirement(&self, _host: &dyn TabHost, _item: &PaneItem) -> CloseKind {
        CloseKind::Direct
    }

    /// One structured row for a window or pane close summary, when this kind
    /// has something to report.
    fn summary(&self, _host: &dyn TabHost, _pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
        None
    }

    /// Admits the backend close operation for one exact resource.
    fn admit(
        &self,
        host: &dyn TabHost,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String>;

    /// Re-checks that the captured resource is still the one to close.
    fn confirms(&self, host: &dyn TabHost, identity: &ResourceIdentity) -> bool;

    fn settle_selection(&self, _host: &dyn TabHost, _resource: &ResourcePlacementId) {}

    fn settle_host(&self, _host: &dyn TabHost, _resource: &ResourcePlacementId) {}

    /// Files are asked about before processes are stopped.
    fn order(&self) -> CloseOrder {
        CloseOrder::Process
    }

    /// Whether a settled close must checkpoint the saved layout.
    fn checkpoint(&self) -> bool {
        false
    }
}

/// A registered resource kind that can build its own tab and answer for it.
///
/// Identity and host facts stay opaque to the surface: the kind downcasts both
/// to its own types, so the Dock never matches a resource enum.
pub trait TabKind {
    fn id(&self) -> &'static str;
    /// `identity` is the resource's exact id (e.g. a session key); `host` is
    /// the kind's own published facts. Both are the kind's own types.
    fn tab<'a>(
        &self,
        identity: &'a dyn Any,
        host: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Tab + 'a>>;

    /// Whether the dock stores this tab in the saved layout.
    fn persisted(&self) -> bool {
        true
    }

    /// Whether closing needs a backend job. A local tab owns no resource and
    /// settles immediately.
    fn requires_backend(&self) -> bool {
        true
    }

    /// The native body this kind grows into, by body id. `None` means the tab
    /// renders entirely inside the dock. Retained bodies use
    /// [`RetainedContent`](crate::dock::retained::RetainedContent) for mounting
    /// and reclamation policy.
    fn native_body(&self) -> Option<&'static str> {
        None
    }

    /// Tabs of one kind with equal merge keys are the same window: opening a
    /// new one retargets the existing tab instead of duplicating it.
    fn merge_key(&self, _identity: &dyn Any) -> Option<String> {
        None
    }

    /// Selects this tab. Only reached when [`TabKind::owns_selection`] is true.
    fn select(&self, _host: &dyn TabHost, _item: &PaneItem) {}

    /// Whether this kind supplies [`TabKind::select`]. An absent hook means the
    /// host plans its own navigation instead of calling one.
    fn owns_selection(&self) -> bool {
        false
    }

    /// The tab this kind substitutes for the leaf's primary surface.
    fn primary(&self, _host: &dyn TabHost, _workspace: Option<&WorkspaceKey>) -> Option<PaneItem> {
        None
    }

    /// Whether this kind owns the primary surface even while [`TabKind::primary`]
    /// returns `None`; the host then keeps this kind's logical selection.
    fn owns_primary(&self) -> bool {
        false
    }

    /// Restores the leaf selection for one tab. `false` means the kind has
    /// nothing to restore and the host keeps its own selection.
    fn restore_selection(&self, _host: &dyn TabHost, _item: &PaneItem) -> bool {
        false
    }

    /// Admits the native host one restored tab needs after a cold start.
    fn restore_host(&self, _host: &dyn TabHost, _item: &PaneItem, _workspace: &WorkspaceKey) {}

    /// Whether the kind closed the tab itself; `true` stops the host.
    fn pre_close(&self, _host: &dyn TabHost, _item: &PaneItem) -> bool {
        false
    }

    /// Runs after a drop placed this kind's tab.
    fn after_drop(&self, _host: &dyn TabHost, _item: &PaneItem) {}

    /// Cleanup after a tab with no backend job leaves its placement.
    fn local_close(&self, _host: &dyn TabHost, _item: &PaneItem, _workspace: &WorkspaceKey) {}

    /// The kind's own drop preparation and identity. `Some` selects the
    /// kind-owned identity path: `identity` returning `None` then means "no
    /// capture" and never falls back to the host's placement identity. `None`
    /// keeps the host's own placement identity.
    fn drag(&self) -> Option<&dyn TabDragBehavior> {
        None
    }

    /// The kind's close policy, or `None` when the host closes the tab itself.
    fn close(&self) -> Option<&dyn TabCloseBehavior> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;

    use nsh_core::prelude::{AnyElement, IntoElement};

    use super::*;

    struct Identity(&'static str);
    struct Host(&'static str);
    struct Extension;
    struct Kind;

    const DEMO_EXTENSION: Extension = Extension;
    struct DemoTab(&'static str);

    impl Tab for DemoTab {
        fn title(&self) -> String {
            self.0.to_owned()
        }
        fn close_title(&self) -> String {
            self.0.to_owned()
        }
        fn accessibility(&self) -> String {
            self.0.to_owned()
        }
        fn dirty(&self) -> bool {
            false
        }
        fn decoration(&self) -> AnyElement {
            nsh_core::element::view().into_element()
        }
    }

    impl TabHost for Host {
        fn workspace(&self) -> Option<WorkspaceKey> {
            None
        }
        fn primary_surface(&self) -> bool {
            self.0 == "primary"
        }
        fn extension(&self, kind: &'static str) -> Option<&dyn Any> {
            (kind == "demo").then_some(&DEMO_EXTENSION as &dyn Any)
        }
    }

    impl TabKind for Kind {
        fn id(&self) -> &'static str {
            "demo"
        }

        fn tab<'a>(
            &self,
            identity: &'a dyn Any,
            host: Option<Box<dyn Any>>,
        ) -> Option<Box<dyn Tab + 'a>> {
            let identity = identity.downcast_ref::<Identity>()?;
            let host = *host?.downcast::<Host>().ok()?;
            assert_eq!(identity.0, "id");
            assert_eq!(host.0, "host");
            Some(Box::new(DemoTab("demo")))
        }
    }

    #[test]
    fn kind_builds_from_its_own_identity_and_host() {
        let identity = Identity("id");
        let tab = Kind
            .tab(&identity, Some(Box::new(Host("host"))))
            .expect("typed input");
        assert_eq!(tab.title(), "demo");
        assert!(Kind.tab(&0_u64, Some(Box::new(Host("host")))).is_none());
    }

    #[test]
    fn a_kind_without_behavior_answers_with_host_defaults() {
        let host = Host("plain");
        let item = PaneItem::terminal(1);
        assert!(!Kind.owns_selection());
        assert!(!Kind.owns_primary());
        assert!(Kind.primary(&host, None).is_none());
        assert!(!Kind.restore_selection(&host, &item));
        assert!(!Kind.pre_close(&host, &item));
        assert!(Kind.drag().is_none());
        assert!(Kind.close().is_none());
        Kind.select(&host, &item);
        Kind.restore_host(
            &host,
            &item,
            &WorkspaceKey {
                backend: octarium_api::BackendId::parse("kind").expect("backend"),
                workspace: octarium_domain::workspace::WorkspaceId::parse("one")
                    .expect("workspace"),
            },
        );
        Kind.after_drop(&host, &item);
    }

    #[test]
    fn host_extensions_are_named_and_absent_by_default() {
        let host = Host("primary");
        assert!(host.primary_surface());
        assert!(host.extension("demo").is_some());
        assert!(host.extension("other").is_none());
    }
}
