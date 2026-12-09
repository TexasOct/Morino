//! Window adapter for client-owned browser URL custody and workspace link RPCs.

use std::rc::Rc;

use super::*;
use crate::nsh::window::pane::{item::PaneItem, projection::Pane};
use octarium_ui_browser::window::{BrowserApi, BrowserScope, LinksReplyFuture};

impl ViewState {
    /// What a browser view reads and asks, built once per mount.
    ///
    /// The view receives its window state by value and one callback per question,
    /// so it never names this window.
    pub(crate) fn browser_api(&self) -> BrowserApi {
        let selected = self.clone();
        let scope = self.clone();
        let valid = self.clone();
        let is_selected = self.clone();
        let save = self.clone();
        let open = self.clone();
        let links = self.clone();
        BrowserApi {
            window: self.browser_window.clone(),
            selected_workspace: Rc::new(move || selected.selected_workspace.get_untracked()),
            current_scope: Rc::new(move || {
                let leaf = ViewState::leaf_id(&scope);
                scope.model.with_untracked(|m| {
                    Some(BrowserScope {
                        workspace: m.selected.clone()?,
                        request: m.request,
                        service: m.service.clone()?,
                        leaf,
                    })
                })
            }),
            is_scope_valid: Rc::new(move |inner: &BrowserScope| {
                valid.is_current_workspace(&inner.workspace)
                    && valid.model.with_untracked(|m| {
                        m.connected
                            && m.selected.as_ref() == Some(&inner.workspace)
                            && m.request == inner.request
                            && m.service.as_ref() == Some(&inner.service)
                    })
            }),
            leaf_id: ViewState::leaf_id(self),
            is_browser_selected: Rc::new(
                move |workspace: &octarium_api::WorkspaceKey, item: &PaneItem| {
                    is_selected
                        .selected_workspace
                        .with_untracked(|current| current.as_ref() == Some(workspace))
                        && Pane::new(&is_selected)
                            .selected()
                            .with_untracked(|selected| selected.as_ref() == Some(item))
                },
            ),
            should_save_url: Rc::new(
                move |workspace: &octarium_api::WorkspaceKey,
                      leaf: LeafId,
                      id: &octarium_domain::workspace::BrowserTabId| {
                    save.placements.with_untracked(|p| {
                        p.destinations
                            .get(&(workspace.clone(), leaf))
                            .is_some_and(|d| {
                                d.selected.as_ref().and_then(PaneItem::as_browser) == Some(id)
                            })
                    })
                },
            ),
            open_browser_at: Rc::new(
                move |leaf: LeafId, url: Option<octarium_domain::workspace::BrowserUrl>| {
                    Pane::new(&open.for_leaf(leaf.0)).open_browser_at(url);
                },
            ),
            request_links: Rc::new(
                move |workspace: &octarium_api::WorkspaceKey,
                      action: octarium_api::workspace::BrowserLinksAction| {
                    request_links(&links, workspace, action)
                },
            ),
        }
    }
}

/// One workspace links RPC, with the window's timeout and error mapping.
fn request_links(
    state: &ViewState,
    workspace: &octarium_api::WorkspaceKey,
    action: octarium_api::workspace::BrowserLinksAction,
) -> Option<LinksReplyFuture> {
    let requests = state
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
