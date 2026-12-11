//! Window adapter for client-owned browser URL custody and workspace link RPCs.

use std::rc::Rc;

use super::*;
use crate::nsh::window::pane::projection::Pane;
use octarium_ui_browser::window::{BrowserApi, BrowserScope};
use octarium_ui_window::{dock::tiling::LeafId, plugin::TabItem};

/// The browser plugin's URL table, asked for on the bus.
///
/// The plugin owns the table; the window keeps no copy of it.
fn browser_urls(state: &ViewState) -> octarium_ui_browser::window::BrowserWindowState {
    state
        .bus
        .ask::<
            octarium_ui_browser::plugin::BrowserUrlTable,
            octarium_ui_browser::window::BrowserWindowState,
        >(&octarium_ui_browser::plugin::BrowserUrlTable)
        .unwrap_or_default()
}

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
            window: browser_urls(self),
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
                move |workspace: &octarium_api::WorkspaceKey, item: &TabItem| {
                    let Some(item) = crate::nsh::window::kinds::pane_item(item) else {
                        return false;
                    };
                    is_selected
                        .selected_workspace
                        .with_untracked(|current| current.as_ref() == Some(workspace))
                        && Pane::new(&is_selected)
                            .selected()
                            .with_untracked(|selected| selected.as_ref() == Some(&item))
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
                                d.selected
                                    .as_ref()
                                    .and_then(octarium_ui_browser::tab::tab_id)
                                    == Some(id.clone())
                            })
                    })
                },
            ),
            open_browser_at: Rc::new(
                move |leaf: LeafId, url: Option<octarium_domain::workspace::BrowserUrl>| {
                    let id = octarium_domain::workspace::BrowserTabId::new();
                    if let Some(url) = url
                        && let Some(workspace) = open.selected_workspace.get_untracked()
                    {
                        browser_urls(&open).urls.update(|urls| {
                            urls.insert((workspace, id.clone()), url);
                        });
                    }
                    // General placement: the browser plugin owns the tab, the
                    // window only places it.
                    open.for_leaf(leaf.0)
                        .restore_pane_item(octarium_ui_browser::tab::BrowserTab::item(id));
                },
            ),
            request_links: Rc::new(
                move |workspace: &octarium_api::WorkspaceKey,
                      action: octarium_api::workspace::BrowserLinksAction| {
                    crate::nsh::plugins::request_links(&links, workspace, action)
                },
            ),
        }
    }
}
