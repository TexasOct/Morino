//! The Terminal Dock kind, published by its feature crate.
//!
//! The window hands the kind a typed host on demand; this crate owns what a
//! terminal tab selects, restores, saves and closes.
use std::any::Any;
use std::rc::Rc;

use nsh_core::prelude::IntoElement;

use nsh_core::prelude::Memo;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{SessionTabLabels, WorkspacePanelPayload};
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::dock::tabs::DockCopy;
use octarium_ui_window::{
    pane::PaneItem,
    placement::ResourceIdentity,
    window::{
        close::{CloseHandle, CloseKind, ClosePromptItem},
        tab::{Tab, TabCloseBehavior, TabHost, TabKind, UNSUPPORTED_TAB, UnopenedFiles},
    },
};

use crate::view::{KIND_ID, NATIVE_BODY, build_tab};

/// Window facts and actions the Terminal tab kind needs.
pub trait TerminalKindHost {
    fn menu_terminal_blocked(&self) -> bool;
    fn open_terminal(&self);
    fn open_agent(&self, kind: octarium_api::terminal_agents::TerminalAgentKind);
    /// This tab's presentation facts, as the feature crate defines them.
    fn presentation(
        &self,
        item: &PaneItem,
        status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Any>>;
    fn select_terminal_tab(&self, item: &PaneItem);
    fn restore_terminal_host(&self, item: &PaneItem, workspace: &WorkspaceKey);
    fn after_terminal_drop(&self, item: &PaneItem);
    fn blocks_navigation(&self) -> bool;
    fn save_terminal_tab(&self, item: &PaneItem) -> Option<WorkspacePanelPayload>;
    fn restore_terminal_tab(
        &self,
        workspace: &WorkspaceKey,
        payload: WorkspacePanelPayload,
    ) -> Result<PaneItem, String>;
    fn terminal_close_requirement(&self, item: &PaneItem) -> CloseKind;
    fn terminal_close_summary(&self, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem>;
    fn admit_terminal_close(
        &self,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String>;
    fn confirms_terminal_close(&self, identity: &ResourceIdentity) -> bool;
}

type Resolver = Rc<dyn Fn(&dyn TabHost) -> Option<Rc<dyn TerminalKindHost>>>;

/// The built-in Terminals kind.
pub struct TerminalKind {
    host: Resolver,
    close: TerminalClose,
}

impl TerminalKind {
    pub fn new(
        resolve: impl Fn(&dyn TabHost) -> Option<Rc<dyn TerminalKindHost>> + 'static,
    ) -> Self {
        let host: Resolver = Rc::new(resolve);
        Self {
            host: host.clone(),
            close: TerminalClose(host),
        }
    }

    fn host(&self, host: &dyn TabHost) -> Option<Rc<dyn TerminalKindHost>> {
        (self.host)(host)
    }
}

impl TabKind for TerminalKind {
    fn id(&self) -> &'static str {
        KIND_ID
    }

    fn tab<'a>(
        &self,
        host: &dyn TabHost,
        item: &'a PaneItem,
        status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Tab + 'a>> {
        let facts = self.host(host)?.presentation(item, status, copy)?;
        build_tab(item.identity(), Some(facts))
    }

    fn native_body(&self) -> Option<&'static str> {
        NATIVE_BODY
    }

    fn select(&self, host: &dyn TabHost, item: &PaneItem) {
        if let Some(host) = self.host(host) {
            host.select_terminal_tab(item);
        }
    }

    fn owns_selection(&self) -> bool {
        true
    }

    fn restore_host(&self, host: &dyn TabHost, item: &PaneItem, workspace: &WorkspaceKey) {
        if let Some(host) = self.host(host) {
            host.restore_terminal_host(item, workspace);
        }
    }

    fn after_drop(&self, host: &dyn TabHost, item: &PaneItem) {
        if let Some(host) = self.host(host) {
            host.after_terminal_drop(item);
        }
    }

    fn blocks_navigation(&self, host: &dyn TabHost) -> bool {
        self.host(host).is_some_and(|host| host.blocks_navigation())
    }

    fn add_menu(&self, host: &dyn TabHost) -> Vec<octarium_ui_window::dock::menu::DockMenuEntry> {
        use octarium_api::terminal_agents::TerminalAgentKind;
        use octarium_i18n::message::{MessageId, UiText};
        use octarium_ui_window::dock::menu::{DockMenuEntry, DockMenuIcon, DockMenuSection};
        let Some(host) = self.host(host) else {
            return Vec::new();
        };
        let blocked = host.menu_terminal_blocked();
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

    fn menu_action(&self, host: &dyn TabHost, id: &str) {
        use octarium_api::terminal_agents::TerminalAgentKind;
        let Some(host) = self.host(host) else {
            return;
        };
        match id {
            "open-terminal" => host.open_terminal(),
            "terminal-profiles" => {}
            id => {
                if let Some(kind) = TerminalAgentKind::ALL.iter().find(|kind| kind.name() == id) {
                    host.open_agent(*kind);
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
        _workspace: &WorkspaceKey,
        item: &PaneItem,
        _labels: &mut SessionTabLabels,
    ) -> Option<WorkspacePanelPayload> {
        self.host(host)?.save_terminal_tab(item)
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
        workspace: &WorkspaceKey,
        payload: WorkspacePanelPayload,
        _unopened: &mut UnopenedFiles,
    ) -> Result<PaneItem, String> {
        self.host(host)
            .ok_or_else(|| UNSUPPORTED_TAB.to_owned())?
            .restore_terminal_tab(workspace, payload)
    }

    fn resource(&self, _host: &dyn TabHost, item: &PaneItem) -> Option<ResourceIdentity> {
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

struct TerminalClose(Resolver);

impl TerminalClose {
    fn host(&self, host: &dyn TabHost) -> Option<Rc<dyn TerminalKindHost>> {
        (self.0)(host)
    }
}

impl TabCloseBehavior for TerminalClose {
    fn requirement(&self, host: &dyn TabHost, item: &PaneItem) -> CloseKind {
        self.host(host).map_or(CloseKind::Direct, |host| {
            host.terminal_close_requirement(item)
        })
    }

    fn summary(&self, host: &dyn TabHost, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
        self.host(host)?.terminal_close_summary(pane)
    }

    fn admit(
        &self,
        host: &dyn TabHost,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String> {
        self.host(host)
            .ok_or_else(|| "Unsupported close kind".to_owned())?
            .admit_terminal_close(id, workspace, identity)
    }

    fn confirms(&self, host: &dyn TabHost, identity: &ResourceIdentity) -> bool {
        self.host(host)
            .is_some_and(|host| host.confirms_terminal_close(identity))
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
        TerminalKind::new(|_| None)
    }

    #[test]
    fn a_terminal_tab_is_its_binding_resource() {
        let item = PaneItem::terminal(7);
        assert_eq!(
            kind().resource(&NoHost, &item),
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
        fn extension(&self, _: &'static str) -> Option<&dyn std::any::Any> {
            None
        }
    }
}
