//! The Browser Dock kind, published by its feature crate.
use std::any::Any;

use nsh_core::prelude::Memo;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{SessionTabLabels, WorkspacePanelPayload};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::dock::tabs::DockCopy;
use octarium_ui_window::window::tab::SavedPayload;
use octarium_ui_window::{
    pane::PaneItem,
    window::tab::{Tab, TabHost, TabKind, UNSUPPORTED_TAB, UnopenedFiles},
};

use crate::{
    tab,
    window::{BrowserWindowState, restore_browser_tab},
};

/// The Browser kind: a Dock-local tab with no backend close job.
///
/// It reads only window traits, so this crate names no client type.
#[derive(Default)]
pub struct BrowserKind;

impl BrowserKind {
    pub fn new() -> Self {
        Self
    }
}

impl TabKind for BrowserKind {
    fn id(&self) -> KindId {
        tab::KIND_ID
    }

    fn tab<'a>(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        item: &'a PaneItem,
        _status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Tab + 'a>> {
        let facts = (ops.presentation.presentation)(host, &tab::KIND_ID, item, _status, copy)?;
        tab::build_tab(item.identity(), Some(facts))
    }

    fn requires_backend(&self) -> bool {
        tab::REQUIRES_BACKEND
    }

    fn merge_key(&self, identity: &dyn Any) -> Option<String> {
        tab::merge_key(identity)
    }

    fn add_menu(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
    ) -> Vec<octarium_ui_window::dock::menu::DockMenuEntry> {
        use octarium_i18n::message::{MessageId, UiText};
        use octarium_ui_window::dock::menu::{DockMenuEntry, DockMenuIcon, DockMenuSection};
        vec![DockMenuEntry {
            kind: tab::KIND_ID,
            id: "open-browser",
            section: DockMenuSection::Primary,
            icon: DockMenuIcon::Named("globe"),
            label: UiText::message(MessageId::ShellOpenBrowser),
            disabled: (ops.menu.blocked)(host, &tab::KIND_ID),
        }]
    }

    fn menu_action(
        &self,
        host: &dyn TabHost,
        ops: &octarium_ui_window::window::tab::TabOps,
        id: &str,
    ) {
        if id == "open-browser" {
            (ops.menu.create)(host, &tab::KIND_ID);
        }
    }

    /// A closed Browser tab drops the URL saved for it.
    fn local_close(&self, host: &dyn TabHost, item: &PaneItem, workspace: &WorkspaceKey) {
        let Some(id) = item.as_browser() else {
            return;
        };
        let Some(state) = host.state(&tab::KIND_ID) else {
            return;
        };
        if let Some(state) = state.downcast_ref::<BrowserWindowState>() {
            state.remove_url(workspace, id);
        }
    }

    fn save(
        &self,
        host: &dyn TabHost,
        _ops: &octarium_ui_window::window::tab::TabOps,
        workspace: &WorkspaceKey,
        item: &PaneItem,
        _labels: &mut SessionTabLabels,
    ) -> Option<SavedPayload> {
        let state = host.state(&tab::KIND_ID)?;
        let state = state.downcast_ref::<BrowserWindowState>()?;
        state.save_tab(workspace, item).map(SavedPayload::Known)
    }

    fn accepts(&self, payload: &WorkspacePanelPayload) -> bool {
        matches!(payload, WorkspacePanelPayload::Browser { .. })
    }

    fn restore(
        &self,
        _host: &dyn TabHost,
        _ops: &octarium_ui_window::window::tab::TabOps,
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
        BrowserKind::new()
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

    /// No window commands: the restore path this test covers needs none.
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
    fn a_window_without_its_host_still_restores_its_tab() {
        let browser = WorkspacePanelPayload::Browser {
            id: BrowserTabId::new(),
            url: None,
        };
        let item = kind()
            .restore(
                &NoHost,
                &crate::kind::tests::ops(),
                &crate::kind::tests::workspace(),
                browser,
                &mut Default::default(),
            )
            .expect("restored tab");
        assert!(item.as_browser().is_some());
    }

    struct NoHost;

    impl TabHost for NoHost {
        fn extension(&self, _: &str) -> Option<&dyn std::any::Any> {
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
