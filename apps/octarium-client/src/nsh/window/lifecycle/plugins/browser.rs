//! Window adapter for client-owned browser URL custody and workspace link RPCs.

use super::*;
use crate::nsh::window::pane::{item::PaneItem, projection::Pane};
use octarium_ui_browser::window::{
    BrowserHost, BrowserScope, BrowserWindowState, LinksReplyFuture,
};

impl BrowserHost for ViewState {
    fn browser_window(&self) -> &BrowserWindowState {
        self.browser_window()
    }

    fn selected_workspace(&self) -> Option<octarium_api::WorkspaceKey> {
        self.selected_workspace.get_untracked()
    }

    fn current_scope(&self) -> Option<BrowserScope> {
        let leaf = ViewState::leaf_id(self);
        self.model.with_untracked(|m| {
            Some(BrowserScope {
                workspace: m.selected.clone()?,
                request: m.request,
                service: m.service.clone()?,
                leaf,
            })
        })
    }

    fn is_scope_valid(&self, scope: &BrowserScope) -> bool {
        self.is_current_workspace(&scope.workspace)
            && self.model.with_untracked(|m| {
                m.connected
                    && m.selected.as_ref() == Some(&scope.workspace)
                    && m.request == scope.request
                    && m.service.as_ref() == Some(&scope.service)
            })
    }

    fn leaf_id(&self) -> LeafId {
        ViewState::leaf_id(self)
    }

    fn is_browser_selected(&self, workspace: &octarium_api::WorkspaceKey, item: &PaneItem) -> bool {
        self.selected_workspace
            .with_untracked(|current| current.as_ref() == Some(workspace))
            && Pane::new(self)
                .selected()
                .with_untracked(|selected| selected.as_ref() == Some(item))
    }

    fn should_save_url(
        &self,
        workspace: &octarium_api::WorkspaceKey,
        leaf: LeafId,
        id: &octarium_domain::workspace::BrowserTabId,
    ) -> bool {
        self.placements.with_untracked(|p| {
            p.destinations
                .get(&(workspace.clone(), leaf))
                .is_some_and(|d| d.selected.as_ref().and_then(PaneItem::as_browser) == Some(id))
        })
    }

    fn open_browser_at(&self, leaf: LeafId, url: Option<octarium_domain::workspace::BrowserUrl>) {
        Pane::new(&self.for_leaf(leaf.0)).open_browser_at(url);
    }

    fn request_links(
        &self,
        workspace: &octarium_api::WorkspaceKey,
        action: octarium_api::workspace::BrowserLinksAction,
    ) -> Option<LinksReplyFuture> {
        let requests = self
            .connection
            .as_ref()
            .and_then(|c| c.workspace_lane(workspace))?
            .requests()
            .clone();
        let workspace = workspace.clone();
        Some(Box::pin(async move {
            let joined = crate::async_runtime::spawn(async move {
                tokio::time::timeout(
                    std::time::Duration::from_secs(8),
                    octarium_ui_browser::ipc::browser_links(&requests, &workspace, action),
                )
                .await
            })
            .await
            .map_err(|error| error.to_string())?;
            let reply = joined.map_err(|elapsed| elapsed.to_string())?;
            reply.map_err(|error| error.to_string())
        }))
    }
}
