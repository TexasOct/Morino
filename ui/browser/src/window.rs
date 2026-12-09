//! Window-scoped URL state and narrow host port for client-owned browser tabs.

use std::{future::Future, pin::Pin};

use nsh_core::prelude::*;
use octarium_api::{ServiceId, WorkspaceKey, workspace::BrowserLinksAction};
use octarium_domain::workspace::{
    BrowserTabId, BrowserUrl, SharedBrowserLink, WorkspacePanelPayload,
};
use octarium_ui_window::dock::tiling::LeafId;
use octarium_ui_window::{pane::PaneItem, placement::BrowserUrls};

/// Window-scoped URL table for client-owned browser dock tabs.
#[derive(Clone)]
pub struct BrowserWindowState {
    pub urls: Signal<BrowserUrls>,
}

impl Default for BrowserWindowState {
    fn default() -> Self {
        Self {
            urls: signal(BrowserUrls::default()),
        }
    }
}

impl BrowserWindowState {
    pub fn url(&self, workspace: &WorkspaceKey, id: &BrowserTabId) -> Option<BrowserUrl> {
        self.urls
            .with_untracked(|urls| urls.get(&(workspace.clone(), id.clone())).cloned())
    }

    pub fn set_url(&self, workspace: WorkspaceKey, id: BrowserTabId, url: BrowserUrl) {
        self.urls.update(|urls| {
            urls.insert((workspace, id), url);
        });
    }

    pub fn remove_url(&self, workspace: &WorkspaceKey, id: &BrowserTabId) {
        self.urls.update(|urls| {
            urls.remove(&(workspace.clone(), id.clone()));
        });
    }

    pub fn save_tab(
        &self,
        workspace: &WorkspaceKey,
        item: &PaneItem,
    ) -> Option<WorkspacePanelPayload> {
        let id = item.as_browser()?;
        let url = self.url(workspace, id);
        Some(WorkspacePanelPayload::Browser {
            id: id.clone(),
            url,
        })
    }
}

pub fn restore_browser_tab(payload: WorkspacePanelPayload) -> Option<PaneItem> {
    let WorkspacePanelPayload::Browser { id, .. } = payload else {
        return None;
    };
    Some(PaneItem::browser(id))
}

/// Bound workspace/service/leaf scope for workspace shared links queries.
#[derive(Clone, PartialEq)]
pub struct BrowserScope {
    pub workspace: WorkspaceKey,
    pub request: u64,
    pub service: ServiceId,
    pub leaf: LeafId,
}

/// Asynchronous workspace links RPC outcome.
pub type LinksReplyFuture = Pin<Box<dyn Future<Output = Result<Vec<SharedBrowserLink>, String>>>>;

/// What a browser view reads and asks of the window.
///
/// The window builds this per mount: its own state by value, and one callback per
/// question the view asks. Nothing here names the window type, so a view is a
/// function of data.
#[derive(Clone)]
pub struct BrowserApi {
    pub window: BrowserWindowState,
    pub selected_workspace: std::rc::Rc<dyn Fn() -> Option<WorkspaceKey>>,
    pub current_scope: std::rc::Rc<dyn Fn() -> Option<BrowserScope>>,
    pub is_scope_valid: std::rc::Rc<dyn Fn(&BrowserScope) -> bool>,
    pub leaf_id: LeafId,
    pub is_browser_selected: std::rc::Rc<dyn Fn(&WorkspaceKey, &PaneItem) -> bool>,
    pub should_save_url: std::rc::Rc<dyn Fn(&WorkspaceKey, LeafId, &BrowserTabId) -> bool>,
    pub open_browser_at: std::rc::Rc<dyn Fn(LeafId, Option<BrowserUrl>)>,
    pub request_links:
        std::rc::Rc<dyn Fn(&WorkspaceKey, BrowserLinksAction) -> Option<LinksReplyFuture>>,
}

impl BrowserApi {
    pub fn browser_window(&self) -> &BrowserWindowState {
        &self.window
    }

    pub fn selected_workspace(&self) -> Option<WorkspaceKey> {
        (self.selected_workspace)()
    }

    pub fn current_scope(&self) -> Option<BrowserScope> {
        (self.current_scope)()
    }

    pub fn is_scope_valid(&self, scope: &BrowserScope) -> bool {
        (self.is_scope_valid)(scope)
    }

    pub fn leaf_id(&self) -> LeafId {
        self.leaf_id
    }

    pub fn is_browser_selected(&self, workspace: &WorkspaceKey, item: &PaneItem) -> bool {
        (self.is_browser_selected)(workspace, item)
    }

    pub fn should_save_url(
        &self,
        workspace: &WorkspaceKey,
        leaf: LeafId,
        id: &BrowserTabId,
    ) -> bool {
        (self.should_save_url)(workspace, leaf, id)
    }

    pub fn open_browser_at(&self, leaf: LeafId, url: Option<BrowserUrl>) {
        (self.open_browser_at)(leaf, url)
    }

    pub fn request_links(
        &self,
        workspace: &WorkspaceKey,
        action: BrowserLinksAction,
    ) -> Option<LinksReplyFuture> {
        (self.request_links)(workspace, action)
    }
}
