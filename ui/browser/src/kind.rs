//! The Browser Dock kind, published by its feature crate.
use std::any::Any;
use std::rc::Rc;

use nsh_core::prelude::Memo;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{SessionTabLabels, WorkspacePanelPayload};
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::dock::tabs::DockCopy;
use octarium_ui_window::{
    pane::PaneItem,
    window::tab::{Tab, TabHost, TabKind, UNSUPPORTED_TAB, UnopenedFiles},
};

use crate::{
    tab,
    window::{BrowserWindowState, restore_browser_tab},
};

/// Window facts the Browser kind needs.
pub trait BrowserKindHost {
    fn menu_browser_blocked(&self) -> bool;
    fn open_browser(&self);
    /// This tab's presentation facts, as the feature crate defines them.
    fn presentation(&self, copy: Option<DockCopy>) -> Option<Box<dyn Any>>;
    fn browser_window(&self) -> &BrowserWindowState;
}

type Resolver = Rc<dyn Fn(&dyn TabHost) -> Option<Rc<dyn BrowserKindHost>>>;

/// The Browser kind: a Dock-local tab with no backend close job.
///
/// The window hands it a typed host on demand, so this crate never names the
/// window type and the window never stores a kind that owns it.
pub struct BrowserKind {
    host: Resolver,
}

impl BrowserKind {
    pub fn new(
        resolve: impl Fn(&dyn TabHost) -> Option<Rc<dyn BrowserKindHost>> + 'static,
    ) -> Self {
        Self {
            host: Rc::new(resolve),
        }
    }

    fn host(&self, host: &dyn TabHost) -> Option<Rc<dyn BrowserKindHost>> {
        (self.host)(host)
    }
}

impl TabKind for BrowserKind {
    fn id(&self) -> &'static str {
        tab::KIND_ID
    }

    fn tab<'a>(
        &self,
        host: &dyn TabHost,
        item: &'a PaneItem,
        _status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Tab + 'a>> {
        let facts = self.host(host)?.presentation(copy)?;
        tab::build_tab(item.identity(), Some(facts))
    }

    fn requires_backend(&self) -> bool {
        tab::REQUIRES_BACKEND
    }

    fn merge_key(&self, identity: &dyn Any) -> Option<String> {
        tab::merge_key(identity)
    }

    fn add_menu(&self, host: &dyn TabHost) -> Vec<octarium_ui_window::dock::menu::DockMenuEntry> {
        use octarium_i18n::message::{MessageId, UiText};
        use octarium_ui_window::dock::menu::{DockMenuEntry, DockMenuIcon, DockMenuSection};
        let Some(host) = self.host(host) else {
            return Vec::new();
        };
        vec![DockMenuEntry {
            kind: tab::KIND_ID,
            id: "open-browser",
            section: DockMenuSection::Primary,
            icon: DockMenuIcon::Named("globe"),
            label: UiText::message(MessageId::ShellOpenBrowser),
            disabled: host.menu_browser_blocked(),
        }]
    }

    fn menu_action(&self, host: &dyn TabHost, id: &str) {
        if id == "open-browser"
            && let Some(host) = self.host(host)
        {
            host.open_browser();
        }
    }

    /// A closed Browser tab drops the URL saved for it.
    fn local_close(&self, host: &dyn TabHost, item: &PaneItem, workspace: &WorkspaceKey) {
        let (Some(host), Some(id)) = (self.host(host), item.as_browser()) else {
            return;
        };
        host.browser_window().remove_url(workspace, id);
    }

    fn save(
        &self,
        host: &dyn TabHost,
        workspace: &WorkspaceKey,
        item: &PaneItem,
        _labels: &mut SessionTabLabels,
    ) -> Option<WorkspacePanelPayload> {
        self.host(host)?.browser_window().save_tab(workspace, item)
    }

    fn accepts(&self, payload: &WorkspacePanelPayload) -> bool {
        matches!(payload, WorkspacePanelPayload::Browser { .. })
    }

    fn restore(
        &self,
        _host: &dyn TabHost,
        _workspace: &WorkspaceKey,
        payload: WorkspacePanelPayload,
        _unopened: &mut UnopenedFiles,
    ) -> Result<PaneItem, String> {
        restore_browser_tab(payload).ok_or_else(|| UNSUPPORTED_TAB.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use octarium_domain::workspace::{BrowserTabId, WorkspacePanelPayload};
    use octarium_ui_window::window::tab::TabKind;

    use super::*;

    fn kind() -> BrowserKind {
        BrowserKind::new(|_| None)
    }

    #[test]
    fn only_browser_payloads_belong_to_this_kind() {
        let browser = WorkspacePanelPayload::Browser {
            id: BrowserTabId::new(),
            url: None,
        };
        assert!(kind().accepts(&browser));
        assert!(!kind().accepts(&WorkspacePanelPayload::Git));
        assert!(!kind().requires_backend());
    }

    #[test]
    fn a_window_without_its_host_still_restores_its_tab() {
        let browser = WorkspacePanelPayload::Browser {
            id: BrowserTabId::new(),
            url: None,
        };
        let item = kind()
            .restore(
                &NoHost,
                &crate::kind::tests::workspace(),
                browser,
                &mut Default::default(),
            )
            .expect("restored tab");
        assert!(item.as_browser().is_some());
    }

    struct NoHost;

    impl TabHost for NoHost {
        fn extension(&self, _: &'static str) -> Option<&dyn std::any::Any> {
            None
        }
    }

    pub(super) fn workspace() -> octarium_api::WorkspaceKey {
        octarium_api::WorkspaceKey {
            backend: octarium_api::BackendId::parse("backend").expect("backend"),
            workspace: octarium_domain::workspace::WorkspaceId::parse("project")
                .expect("workspace"),
        }
    }
}
