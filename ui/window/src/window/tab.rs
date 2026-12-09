//! Dock tab presentation and behavior contract.
//!
//! The host places, selects, drags and closes a tab row. A tab owns how it is
//! labelled and decorated; a kind owns what selecting, restoring, dragging and
//! closing its resources means. Nothing here describes a resource kind, a mark
//! or a theme token.
use std::any::Any;

use nsh_core::prelude::{AnyElement, Memo};
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{SessionTabLabels, WorkspacePanelPayload};
use octarium_ui_plugin_wire::KindId;

use crate::dock::tabs::DockCopy;
use crate::{
    dock::tiling::{Edge, LeafId},
    pane::PaneItem,
    placement::{ResourceIdentity, ResourcePlacementId},
    window::close::{CloseHandle, CloseKind, CloseOrder, ClosePromptItem},
};

pub mod activity;

/// Files a restored layout must leave unopened rather than preload.
pub type UnopenedFiles =
    std::collections::HashSet<(WorkspaceKey, octarium_domain::workspace::WorkspaceFileId)>;

/// The one refusal a saved layout can report for an unknown tab payload.
pub const UNSUPPORTED_TAB: &str =
    "Saved desktop contains unsupported tabs; original layout retained";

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
    /// A window-owned extension registered under `kind`. A kind treats an
    /// unknown extension as absent rather than as an error.
    fn extension(&self, key: &str) -> Option<&dyn Any>;

    /// The kind's own window state, opaque here so no feature type enters
    /// this crate.
    fn state(&self, _kind: &KindId) -> Option<Box<dyn Any>> {
        None
    }
}

/// The commands a kind may call on the window that hosts it.
///
/// One table per capability, built once per window. A callback takes the host it
/// is called with, so the table captures nothing and serves every kind.
#[derive(Clone)]
pub struct TabOps {
    /// The window's store table. A kind reads its own slot through it, so the
    /// window never forwards feature store reads.
    pub stores: std::rc::Rc<crate::slot::StoreSlots>,
    /// The window's event bus, for questions the table has no answer to.
    pub bus: std::rc::Rc<crate::window::EventBus>,
    pub menu: MenuOps,
    pub resource: ResourceOps,
    pub persistence: PersistenceOps,
    pub presentation: PresentationOps,
    pub selection: SelectionOps,
    pub close: CloseOps,
    pub drag: DragOps,
}

/// A kind's drag actions, supplied by the window that hosts it.
#[derive(Clone)]
pub struct DragOps {
    pub prepare: std::rc::Rc<
        dyn Fn(&dyn TabHost, &KindId, &dyn Any, LeafId, Option<Edge>, Option<usize>) -> Preparation,
    >,
    pub poll: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, &dyn Any, &dyn Any) -> PollResult>,
    pub identity: std::rc::Rc<
        dyn Fn(&dyn TabHost, &KindId, &PaneItem, &WorkspaceKey) -> Option<ResourceIdentity>,
    >,
    pub authority: std::rc::Rc<
        dyn Fn(&dyn TabHost, &KindId, &PaneItem, &WorkspaceKey) -> Option<std::sync::Arc<dyn Any>>,
    >,
    pub authority_is_current: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, &dyn Any) -> bool>,
}

/// A kind's close policy, supplied by the window that hosts it.
#[derive(Clone)]
pub struct CloseOps {
    pub requirement: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, &PaneItem) -> CloseKind>,
    pub summary:
        std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, Option<&[PaneItem]>) -> Option<ClosePromptItem>>,
    pub admit: std::rc::Rc<
        dyn Fn(
            &dyn TabHost,
            &KindId,
            u64,
            &WorkspaceKey,
            &ResourceIdentity,
        ) -> Result<Option<CloseHandle>, String>,
    >,
    pub confirms: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, &ResourceIdentity) -> bool>,
    pub unopened: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, &PaneItem) -> bool>,
    pub settle: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, &ResourcePlacementId, SettlePhase)>,
}

/// A kind's selection actions, supplied by the window that hosts it.
#[derive(Clone)]
pub struct SelectionOps {
    pub select: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, &PaneItem)>,
    pub restore_host: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, &PaneItem, &WorkspaceKey)>,
    pub after_drop: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, &PaneItem)>,
    pub blocks_navigation: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId) -> bool>,
}

/// The facts a kind renders, supplied by the window that hosts it.
#[derive(Clone)]
pub struct PresentationOps {
    pub presentation: std::rc::Rc<
        dyn Fn(
            &dyn TabHost,
            &KindId,
            &PaneItem,
            Option<Memo<octarium_ui_theme::style::StatusLight>>,
            Option<DockCopy>,
        ) -> Option<Box<dyn Any>>,
    >,
}

/// Saving and restoring a kind's payload, supplied by the window that hosts it.
#[derive(Clone)]
pub struct PersistenceOps {
    pub save: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, &PaneItem) -> Option<SavedPayload>>,
    pub restore: std::rc::Rc<
        dyn Fn(
            &dyn TabHost,
            &KindId,
            &WorkspaceKey,
            WorkspacePanelPayload,
        ) -> Result<PaneItem, String>,
    >,
}

/// A kind's resource identity, supplied by the window that hosts it.
#[derive(Clone)]
pub struct ResourceOps {
    /// The exact backend resource behind an item, when the window knows one.
    pub resource: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, &PaneItem) -> Option<ResourceIdentity>>,
}

/// A kind's add-menu commands, supplied by the window that hosts it.
///
/// The window keeps the policy: which kinds can be created now, and what creating
/// one means. A kind only names the entries it offers, and activation returns
/// through this table. Each callback receives the host it is called with, so one
/// table serves every kind and is built once per window.
#[derive(Clone)]
pub struct MenuOps {
    pub blocked: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId) -> bool>,
    pub create: std::rc::Rc<dyn Fn(&dyn TabHost, &KindId)>,
    pub create_agent:
        std::rc::Rc<dyn Fn(&dyn TabHost, &KindId, octarium_domain::workspace::TerminalAgentKind)>,
}

/// A kind's close policy as the window asks it.
pub trait TabCloseHost {
    fn requirement(&self, kind: &KindId, item: &PaneItem) -> CloseKind;
    fn summary(&self, kind: &KindId, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem>;
    fn admit(
        &self,
        kind: &KindId,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String>;
    fn confirms(&self, kind: &KindId, identity: &ResourceIdentity) -> bool;
    /// Closing a tab whose resource was never opened.
    fn unopened(&self, _kind: &KindId, _item: &PaneItem) -> bool {
        false
    }
    /// Settling a completed close, per phase.
    fn settle(&self, _kind: &KindId, _resource: &ResourcePlacementId, _phase: SettlePhase) {}
}

/// What a kind writes into a saved layout for one of its tabs.
///
/// A compiled-in kind writes the payload this host models. A plugin outside the
/// process writes its own envelope, which the host stores without reading it.
#[derive(Clone, Debug, PartialEq)]
pub enum SavedPayload {
    Known(WorkspacePanelPayload),
    Raw {
        kind: String,
        payload: serde_json::Value,
    },
}

impl From<WorkspacePanelPayload> for SavedPayload {
    fn from(payload: WorkspacePanelPayload) -> Self {
        Self::Known(payload)
    }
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
        _ops: &TabOps,
        capture: &dyn Any,
        target: LeafId,
        edge: Option<Edge>,
        index: Option<usize>,
    ) -> Preparation;

    /// Polls the pending state a previous [`TabDragBehavior::prepare`] left
    /// behind. `pending` is the kind's own token.
    fn poll(
        &self,
        host: &dyn TabHost,
        _ops: &TabOps,
        pending: &dyn Any,
        capture: &dyn Any,
    ) -> PollResult;

    /// The kind's own payload that authorizes moving this item, if it needs
    /// one. The window keeps it opaque and never inspects it.
    fn authority(
        &self,
        _host: &dyn TabHost,
        _ops: &TabOps,
        _item: &PaneItem,
        _workspace: &WorkspaceKey,
    ) -> Option<std::sync::Arc<dyn Any>> {
        None
    }

    /// Whether a captured payload still matches the kind's live state, so a
    /// drop cannot commit against an editor or document that has moved on.
    fn authority_is_current(&self, _host: &dyn TabHost, _ops: &TabOps, _capture: &dyn Any) -> bool {
        true
    }

    /// The canonical resource this kind's tab moves, or `None` when the tab
    /// cannot be captured. Returning `None` never falls back to the host's own
    /// placement identity: a kind that supplies this behavior owns the answer.
    fn identity(
        &self,
        _host: &dyn TabHost,
        _ops: &TabOps,
        _item: &PaneItem,
        _workspace: &WorkspaceKey,
    ) -> Option<ResourceIdentity> {
        None
    }
}

/// Phase for [`TabCloseBehavior::settle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettlePhase {
    Selection,
    Host,
}

/// A kind's close policy: what a close asks, how it is admitted and settled.
///
/// A kind whose tab owns no backend resource supplies no behavior at all; the
/// host then closes the tab directly, in process order, without a summary.
pub trait TabCloseBehavior {
    /// What closing one tab means before the user has been asked.
    fn requirement(&self, _host: &dyn TabHost, _ops: &TabOps, _item: &PaneItem) -> CloseKind {
        CloseKind::Direct
    }

    /// One structured row for a window or pane close summary, when this kind
    /// has something to report.
    fn summary(
        &self,
        _host: &dyn TabHost,
        _ops: &TabOps,
        _pane: Option<&[PaneItem]>,
    ) -> Option<ClosePromptItem> {
        None
    }

    /// Admits the backend close operation for one exact resource.
    fn admit(
        &self,
        host: &dyn TabHost,
        _ops: &TabOps,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String>;

    /// Re-checks that the captured resource is still the one to close.
    fn confirms(&self, host: &dyn TabHost, _ops: &TabOps, identity: &ResourceIdentity) -> bool;

    fn settle(
        &self,
        _host: &dyn TabHost,
        _ops: &TabOps,
        _resource: &ResourcePlacementId,
        _phase: SettlePhase,
    ) {
    }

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
    fn id(&self) -> KindId;
    /// The kind resolves its typed host, asks it for the presentation facts it
    /// defines, and returns only the `Tab` capability the Dock needs.
    fn tab<'a>(
        &self,
        host: &dyn TabHost,
        ops: &TabOps,
        item: &'a PaneItem,
        status: Option<Memo<octarium_ui_theme::style::StatusLight>>,
        copy: Option<crate::dock::tabs::DockCopy>,
    ) -> Option<Box<dyn Tab + 'a>>;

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
    fn select(&self, _host: &dyn TabHost, _ops: &TabOps, _item: &PaneItem) {}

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
    fn restore_host(
        &self,
        _host: &dyn TabHost,
        _ops: &TabOps,
        _item: &PaneItem,
        _workspace: &WorkspaceKey,
    ) {
    }

    /// Whether the kind closed the tab itself; `true` stops the host.
    fn pre_close(&self, _host: &dyn TabHost, _ops: &TabOps, _item: &PaneItem) -> bool {
        false
    }

    /// Runs after a drop placed this kind's tab.
    fn after_drop(&self, _host: &dyn TabHost, _ops: &TabOps, _item: &PaneItem) {}

    /// Cleanup after a tab with no backend job leaves its placement.
    fn local_close(&self, _host: &dyn TabHost, _item: &PaneItem, _workspace: &WorkspaceKey) {}

    /// Whether active input in this kind's window state blocks navigation.
    fn blocks_navigation(&self, _host: &dyn TabHost, _ops: &TabOps) -> bool {
        false
    }

    /// The kind's own drop preparation and identity. `Some` selects the
    /// kind-owned identity path: `identity` returning `None` then means "no
    /// capture" and never falls back to the host's placement identity. `None`
    /// keeps the host's own placement identity.
    fn drag(&self) -> Option<&dyn TabDragBehavior> {
        None
    }

    /// This kind's contributions to the Dock add menu, as data. The window
    /// renders them; activation returns to [`TabKind::menu_action`].
    fn add_menu(
        &self,
        _host: &dyn TabHost,
        _ops: &TabOps,
    ) -> Vec<crate::dock::menu::DockMenuEntry> {
        Vec::new()
    }

    /// Act on one of this kind's contributed menu entries.
    fn menu_action(&self, _host: &dyn TabHost, _ops: &TabOps, _id: &str) {}

    /// Whether closing one of this kind's tabs needs a captured resource
    /// identity. A tab whose identity cannot be captured then cannot close.
    fn closes_with_captured_identity(&self) -> bool {
        false
    }

    /// Whether two placements share one close owner. A kind may exclude the
    /// observational fields of its identity that never move close custody; the
    /// default is the exact record identity.
    fn same_close_owner(&self, a: &ResourcePlacementId, b: &ResourcePlacementId) -> bool {
        a.same_identity(b)
    }

    /// The kind's close policy, or `None` when the host closes the tab itself.
    fn close(&self) -> Option<&dyn TabCloseBehavior> {
        None
    }

    /// The exact backend resource behind one of this kind's items. A kind
    /// that renders entirely inside the Dock answers `None` and the host falls
    /// back to its registered merge key.
    fn resource(
        &self,
        _host: &dyn TabHost,
        _ops: &TabOps,
        _item: &PaneItem,
    ) -> Option<crate::placement::ResourceIdentity> {
        None
    }

    /// Whether this kind's tabs move as one backend resource placement rather
    /// than as a logical window.
    fn carries_resource(&self) -> bool {
        false
    }

    /// Whether `item` is the tab for this kind's exact `identity`.
    fn owns_resource(
        &self,
        _item: &PaneItem,
        _identity: &crate::placement::ResourceIdentity,
    ) -> bool {
        false
    }

    /// What closing one of this kind's tabs leaves in the activity ledger.
    fn closed_activity(&self) -> crate::window::tab::activity::ClosedActivity {
        crate::window::tab::activity::ClosedActivity::Read
    }

    /// The observed rows of this kind after a model refresh. The host stages
    /// each answer into the open dock; a kind with no observed rows returns
    /// nothing and leaves the dock alone.
    fn observed(
        &self,
        _host: &dyn TabHost,
        _ops: &TabOps,
        _workspace: &WorkspaceKey,
    ) -> Vec<crate::window::reconcile::Observed> {
        Vec::new()
    }

    /// The saved payload this kind writes for one of its tabs, or `None` when
    /// the item is not this kind's or cannot be saved.
    fn save(
        &self,
        _host: &dyn TabHost,
        _ops: &TabOps,
        _workspace: &WorkspaceKey,
        item: &PaneItem,
        _labels: &mut SessionTabLabels,
    ) -> Option<SavedPayload> {
        // A tab this host did not create carries the envelope its plugin wrote,
        // so saving needs no kind of its own.
        item.as_external().map(|payload| SavedPayload::Raw {
            kind: payload.kind.as_str().to_owned(),
            payload: serde_json::to_value(payload).expect("an envelope is JSON"),
        })
    }

    /// Whether this kind owns one saved payload. Restore walks the registry in
    /// registration order and asks this before [`TabKind::restore`].
    fn accepts(&self, _payload: &WorkspacePanelPayload) -> bool {
        false
    }

    /// Restores one payload this kind accepted.
    fn restore(
        &self,
        _host: &dyn TabHost,
        _ops: &TabOps,
        _workspace: &WorkspaceKey,
        _payload: WorkspacePanelPayload,
        _unopened: &mut UnopenedFiles,
    ) -> Result<PaneItem, String> {
        Err(UNSUPPORTED_TAB.into())
    }
}

#[cfg(test)]
#[allow(dead_code)]
mod tests {
    use std::any::Any;

    use nsh_core::prelude::{AnyElement, IntoElement};

    use super::*;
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
        fn extension(&self, key: &str) -> Option<&dyn Any> {
            (key == "demo").then_some(&DEMO_EXTENSION as &dyn Any)
        }
    }

    /// No window commands: these unit tests cover a kind built from its host.
    fn test_ops() -> TabOps {
        TabOps {
            stores: std::rc::Rc::new(Default::default()),
            bus: std::rc::Rc::new(Default::default()),
            menu: MenuOps {
                blocked: std::rc::Rc::new(|_, _| false),
                create: std::rc::Rc::new(|_, _| {}),
                create_agent: std::rc::Rc::new(|_, _, _| {}),
            },
            resource: ResourceOps {
                resource: std::rc::Rc::new(|_, _, _| None),
            },
            persistence: PersistenceOps {
                save: std::rc::Rc::new(|_, _, _| None),
                restore: std::rc::Rc::new(|_, _, _, _| Err("no persistence".to_owned())),
            },
            presentation: PresentationOps {
                presentation: std::rc::Rc::new(|_, _, _, _, _| None),
            },
            drag: DragOps {
                prepare: std::rc::Rc::new(|_, _, _, _, _, _| Preparation::Refused),
                poll: std::rc::Rc::new(|_, _, _, _| {
                    PollResult::Failed("no drag in this test".into())
                }),
                identity: std::rc::Rc::new(|_, _, _, _| None),
                authority: std::rc::Rc::new(|_, _, _, _| None),
                authority_is_current: std::rc::Rc::new(|_, _, _| true),
            },
            close: CloseOps {
                requirement: std::rc::Rc::new(|_, _, _| CloseKind::Direct),
                summary: std::rc::Rc::new(|_, _, _| None),
                admit: std::rc::Rc::new(|_, _, _, _, _| Ok(None)),
                confirms: std::rc::Rc::new(|_, _, _| false),
                unopened: std::rc::Rc::new(|_, _, _| false),
                settle: std::rc::Rc::new(|_, _, _, _| {}),
            },
            selection: SelectionOps {
                select: std::rc::Rc::new(|_, _, _| {}),
                restore_host: std::rc::Rc::new(|_, _, _, _| {}),
                after_drop: std::rc::Rc::new(|_, _, _| {}),
                blocks_navigation: std::rc::Rc::new(|_, _| false),
            },
        }
    }

    impl TabKind for Kind {
        fn id(&self) -> KindId {
            KindId::from_static("demo")
        }

        fn tab<'a>(
            &self,
            host: &dyn TabHost,
            _ops: &TabOps,
            _item: &'a PaneItem,
            _status: Option<Memo<octarium_ui_theme::style::StatusLight>>,
            _copy: Option<crate::dock::tabs::DockCopy>,
        ) -> Option<Box<dyn Tab + 'a>> {
            let host = host.extension("demo")?.downcast_ref::<Extension>()?;
            let _ = host;
            Some(Box::new(DemoTab("demo")))
        }
    }

    #[test]
    fn kind_builds_from_its_own_host() {
        let host = Host("host");
        let item = PaneItem::terminal(1);
        let tab = Kind
            .tab(&host, &test_ops(), &item, None, None)
            .expect("typed host");
        assert_eq!(tab.title(), "demo");
    }

    #[test]
    fn a_kind_without_behavior_answers_with_host_defaults() {
        let host = Host("plain");
        let item = PaneItem::terminal(1);
        assert!(!Kind.owns_selection());
        assert!(!Kind.owns_primary());
        assert!(Kind.primary(&host, None).is_none());
        assert!(!Kind.restore_selection(&host, &item));
        assert!(!Kind.pre_close(&host, &test_ops(), &item));
        assert!(!Kind.blocks_navigation(&host, &test_ops()));
        assert!(Kind.drag().is_none());
        assert!(Kind.close().is_none());
        Kind.select(&host, &test_ops(), &item);
        Kind.restore_host(
            &host,
            &test_ops(),
            &item,
            &WorkspaceKey {
                backend: octarium_api::BackendId::parse("kind").expect("backend"),
                workspace: octarium_domain::workspace::WorkspaceId::parse("one")
                    .expect("workspace"),
            },
        );
        Kind.after_drop(&host, &test_ops(), &item);
    }

    #[test]
    fn host_extensions_are_named_and_absent_by_default() {
        let host = Host("primary");
        assert!(host.extension("demo").is_some());
        assert!(host.extension("other").is_none());
    }
}
