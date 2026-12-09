//! The Terminal Dock kind, published by its feature crate.
//!
//! The window hands the kind a typed host on demand; this crate owns what a
//! terminal tab selects, restores, saves and closes.
use nsh_core::prelude::IntoElement;

use nsh_core::prelude::Memo;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{SessionTabLabels, WorkspacePanelPayload};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::dock::tabs::DockCopy;
use octarium_ui_window::window::tab::SavedPayload;
use octarium_ui_window::{
    pane::PaneItem,
    placement::ResourceIdentity,
    window::{
        close::{CloseHandle, CloseKind, ClosePromptItem},
        tab::{Tab, TabCloseBehavior, TabHost, TabKind, UnopenedFiles},
    },
};

use crate::view::{KIND_ID, NATIVE_BODY, build_tab};

/// The built-in Terminals kind.
pub struct TerminalKind {
    close: TerminalClose,
}

impl Default for TerminalKind {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalKind {
    pub fn new() -> Self {
        Self {
            close: TerminalClose,
        }
    }
}

impl TabKind for TerminalKind {
    fn id(&self) -> KindId {
        KIND_ID
    }

    fn tab<'a>(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &'a PaneItem,
        status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Tab + 'a>> {
        let facts = (ops.presentation.presentation)(host, &KIND_ID, item, status, copy)?;
        build_tab(item.identity(), Some(facts))
    }

    fn native_body(&self) -> Option<&'static str> {
        NATIVE_BODY
    }

    fn select(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
    ) {
        (ops.selection.select)(host, &KIND_ID, item);
    }

    fn owns_selection(&self) -> bool {
        true
    }

    fn restore_host(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
        workspace: &WorkspaceKey,
    ) {
        (ops.selection.restore_host)(host, &KIND_ID, item, workspace);
    }

    fn after_drop(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
    ) {
        (ops.selection.after_drop)(host, &KIND_ID, item);
    }

    fn blocks_navigation(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
    ) -> bool {
        (ops.selection.blocks_navigation)(host, &KIND_ID)
    }

    fn add_menu(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
    ) -> Vec<octarium_ui_window::dock::menu::DockMenuEntry> {
        use octarium_domain::workspace::TerminalAgentKind;
        use octarium_i18n::message::{MessageId, UiText};
        use octarium_ui_window::dock::menu::{DockMenuEntry, DockMenuIcon, DockMenuSection};
        let blocked = (ops.menu.blocked)(host, &KIND_ID);
        let mut entries = vec![
            DockMenuEntry {
                kind: KIND_ID,
                id: "open-terminal",
                section: DockMenuSection::Primary,
                icon: DockMenuIcon::Named("terminal"),
                label: UiText::message(MessageId::ShellOpenTerminal),
                disabled: blocked,
            },
            DockMenuEntry {
                kind: KIND_ID,
                id: "terminal-profiles",
                section: DockMenuSection::Profile,
                icon: DockMenuIcon::Named("bot"),
                label: UiText::message(MessageId::ShellTerminalProfiles),
                disabled: true,
            },
        ];
        entries.extend(TerminalAgentKind::ALL.iter().map(|kind| DockMenuEntry {
            kind: KIND_ID,
            id: kind.name(),
            section: DockMenuSection::Agent,
            icon: DockMenuIcon::Element(crate::view::agent_icon(*kind).into_element()),
            label: UiText::Verbatim(crate::view::agent_product_name(*kind).to_owned()),
            disabled: blocked,
        }));
        entries
    }

    fn menu_action(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        id: &str,
    ) {
        use octarium_domain::workspace::TerminalAgentKind;
        match id {
            "open-terminal" => (ops.menu.create)(host, &KIND_ID),
            "terminal-profiles" => {}
            id => {
                if let Some(kind) = TerminalAgentKind::ALL.iter().find(|kind| kind.name() == id) {
                    (ops.menu.create_agent)(host, &KIND_ID, *kind);
                }
            }
        }
    }

    fn close(&self) -> Option<&dyn TabCloseBehavior> {
        Some(&self.close)
    }

    fn save(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        _workspace: &WorkspaceKey,
        item: &PaneItem,
        _labels: &mut SessionTabLabels,
    ) -> Option<SavedPayload> {
        (ops.persistence.save)(host, &KIND_ID, item)
    }

    fn accepts(&self, payload: &WorkspacePanelPayload) -> bool {
        matches!(
            payload,
            WorkspacePanelPayload::Terminal(_) | WorkspacePanelPayload::ManagedTerminal { .. }
        )
    }

    fn restore(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        workspace: &WorkspaceKey,
        payload: WorkspacePanelPayload,
        _unopened: &mut UnopenedFiles,
    ) -> Result<PaneItem, String> {
        (ops.persistence.restore)(host, &KIND_ID, workspace, payload)
    }

    fn resource(
        &self,
        _host: &dyn TabHost,
        _ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
    ) -> Option<ResourceIdentity> {
        Some(ResourceIdentity::Terminal {
            binding_request: item.as_terminal()?,
        })
    }

    fn carries_resource(&self) -> bool {
        true
    }

    fn owns_resource(&self, item: &PaneItem, identity: &ResourceIdentity) -> bool {
        matches!(
            identity,
            ResourceIdentity::Terminal { binding_request }
                if item.as_terminal() == Some(*binding_request)
        )
    }
}

struct TerminalClose;

impl TabCloseBehavior for TerminalClose {
    fn requirement(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &PaneItem,
    ) -> CloseKind {
        (ops.close.requirement)(host, &KIND_ID, item)
    }

    fn summary(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        pane: Option<&[PaneItem]>,
    ) -> Option<ClosePromptItem> {
        (ops.close.summary)(host, &KIND_ID, pane)
    }

    fn admit(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String> {
        (ops.close.admit)(host, &KIND_ID, id, workspace, identity)
    }

    fn confirms(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        identity: &ResourceIdentity,
    ) -> bool {
        (ops.close.confirms)(host, &KIND_ID, identity)
    }

    fn checkpoint(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use octarium_ui_window::window::tab::TabKind;

    use super::*;

    fn kind() -> TerminalKind {
        TerminalKind::new()
    }

    /// No window commands: a terminal's identity needs none.
    fn ops() -> octarium_ui_window::window::tab::TabOps {
        octarium_ui_window::window::tab::TabOps {
            stores: std::rc::Rc::new(Default::default()),
            bus: std::rc::Rc::new(Default::default()),
            menu: octarium_ui_window::window::tab::MenuOps {
                blocked: std::rc::Rc::new(|_, _| false),
                create: std::rc::Rc::new(|_, _| {}),
                create_agent: std::rc::Rc::new(|_, _, _| {}),
            },
            resource: octarium_ui_window::window::tab::ResourceOps {
                resource: std::rc::Rc::new(|_, _, _| None),
            },
            persistence: octarium_ui_window::window::tab::PersistenceOps {
                save: std::rc::Rc::new(|_, _, _| None),
                restore: std::rc::Rc::new(|_, _, _, _| {
                    Err("no window persistence in this test".to_owned())
                }),
            },
            presentation: octarium_ui_window::window::tab::PresentationOps {
                presentation: std::rc::Rc::new(|_, _, _, _, _| None),
            },
            drag: octarium_ui_window::window::tab::DragOps {
                prepare: std::rc::Rc::new(|_, _, _, _, _, _| {
                    octarium_ui_window::window::tab::Preparation::Refused
                }),
                poll: std::rc::Rc::new(|_, _, _, _| {
                    octarium_ui_window::window::tab::PollResult::Ready
                }),
                identity: std::rc::Rc::new(|_, _, _, _| None),
                authority: std::rc::Rc::new(|_, _, _, _| None),
                authority_is_current: std::rc::Rc::new(|_, _, _| true),
            },
            close: octarium_ui_window::window::tab::CloseOps {
                requirement: std::rc::Rc::new(|_, _, _| {
                    octarium_ui_window::window::close::CloseKind::Direct
                }),
                summary: std::rc::Rc::new(|_, _, _| None),
                admit: std::rc::Rc::new(|_, _, _, _, _| Ok(None)),
                confirms: std::rc::Rc::new(|_, _, _| false),
                unopened: std::rc::Rc::new(|_, _, _| false),
                settle: std::rc::Rc::new(|_, _, _, _| {}),
            },
            selection: octarium_ui_window::window::tab::SelectionOps {
                select: std::rc::Rc::new(|_, _, _| {}),
                restore_host: std::rc::Rc::new(|_, _, _, _| {}),
                after_drop: std::rc::Rc::new(|_, _, _| {}),
                blocks_navigation: std::rc::Rc::new(|_, _| false),
            },
        }
    }

    #[test]
    fn a_terminal_tab_is_its_binding_resource() {
        let item = PaneItem::terminal(7);
        assert_eq!(
            kind().resource(&NoHost, &ops(), &item),
            Some(ResourceIdentity::Terminal { binding_request: 7 })
        );
        assert!(kind().owns_resource(&item, &ResourceIdentity::Terminal { binding_request: 7 }));
        assert!(!kind().owns_resource(&item, &ResourceIdentity::Terminal { binding_request: 8 }));
    }

    #[test]
    fn only_terminal_payloads_belong_to_this_kind() {
        let payload =
            WorkspacePanelPayload::Terminal(octarium_domain::workspace::WorkspaceTerminalId::new());
        assert!(kind().accepts(&payload));
        assert!(!kind().accepts(&WorkspacePanelPayload::Git));
        assert_eq!(kind().native_body(), NATIVE_BODY);
    }

    struct NoHost;

    impl TabHost for NoHost {
        fn extension(&self, _: &str) -> Option<&dyn std::any::Any> {
            None
        }
    }
}
