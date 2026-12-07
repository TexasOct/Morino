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

/// Narrow host port through which browser views reach window selection, layout, and workspace RPCs.
pub trait BrowserHost: Clone + 'static {
    fn browser_window(&self) -> &BrowserWindowState;
    fn selected_workspace(&self) -> Option<WorkspaceKey>;
    fn current_scope(&self) -> Option<BrowserScope>;
    fn is_scope_valid(&self, scope: &BrowserScope) -> bool;
    fn leaf_id(&self) -> LeafId;
    fn is_browser_selected(&self, workspace: &WorkspaceKey, item: &PaneItem) -> bool;
    fn should_save_url(&self, workspace: &WorkspaceKey, leaf: LeafId, id: &BrowserTabId) -> bool;
    fn open_browser_at(&self, leaf: LeafId, url: Option<BrowserUrl>);
    fn request_links(
        &self,
        workspace: &WorkspaceKey,
        action: BrowserLinksAction,
    ) -> Option<LinksReplyFuture>;
}
