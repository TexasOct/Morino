//! Window-scoped URL state and narrow host port for client-owned browser tabs.

use std::{collections::HashMap, rc::Rc};

use morino_api::{ServiceId, WorkspaceKey, workspace::BrowserLinksAction};
use morino_domain::workspace::{BrowserTabId, BrowserUrl};
use morino_ui_surface::{
    frame::LeafId,
    plugin::{LinkPhase, PendingRpc},
};
use nsh_core::prelude::*;

/// The last loaded URL of each browser tab, keyed by workspace and tab id.
pub type BrowserUrls = HashMap<(WorkspaceKey, BrowserTabId), BrowserUrl>;

/// The last observed page title of each browser tab, keyed by workspace and tab id.
pub type BrowserTitles = HashMap<(WorkspaceKey, BrowserTabId), String>;

/// The last observed favicon candidate URLs of each browser tab, keyed by workspace and tab id.
pub type BrowserFavicons = HashMap<(WorkspaceKey, BrowserTabId), Vec<String>>;

/// Window-scoped URL, title, and favicon table for client-owned browser dock tabs.
#[derive(Clone)]
pub struct BrowserWindowState {
    pub urls: Signal<BrowserUrls>,
    pub titles: Signal<BrowserTitles>,
    pub favicons: Signal<BrowserFavicons>,
}

impl Default for BrowserWindowState {
    fn default() -> Self {
        Self {
            urls: signal(BrowserUrls::default()),
            titles: signal(BrowserTitles::default()),
            favicons: signal(BrowserFavicons::default()),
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

    pub fn set_title(&self, workspace: WorkspaceKey, id: BrowserTabId, title: String) {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            self.remove_title(&workspace, &id);
            return;
        }
        let next = trimmed.to_owned();
        let key = (workspace, id);
        if self
            .titles
            .with_untracked(|titles| titles.get(&key) != Some(&next))
        {
            self.titles.update(|titles| {
                titles.insert(key, next);
            });
        }
    }

    pub fn remove_title(&self, workspace: &WorkspaceKey, id: &BrowserTabId) {
        let key = (workspace.clone(), id.clone());
        if self
            .titles
            .with_untracked(|titles| titles.contains_key(&key))
        {
            self.titles.update(|titles| {
                titles.remove(&key);
            });
        }
    }

    pub fn favicons(&self, workspace: &WorkspaceKey, id: &BrowserTabId) -> Vec<String> {
        self.favicons.with_untracked(|favicons| {
            favicons
                .get(&(workspace.clone(), id.clone()))
                .cloned()
                .unwrap_or_default()
        })
    }

    pub fn set_favicons(&self, workspace: WorkspaceKey, id: BrowserTabId, icons: Vec<String>) {
        if icons.is_empty() {
            self.remove_favicons(&workspace, &id);
            return;
        }
        let key = (workspace, id);
        if self
            .favicons
            .with_untracked(|favicons| favicons.get(&key) != Some(&icons))
        {
            self.favicons.update(|favicons| {
                favicons.insert(key, icons);
            });
        }
    }

    pub fn remove_favicons(&self, workspace: &WorkspaceKey, id: &BrowserTabId) {
        let key = (workspace.clone(), id.clone());
        if self
            .favicons
            .with_untracked(|favicons| favicons.contains_key(&key))
        {
            self.favicons.update(|favicons| {
                favicons.remove(&key);
            });
        }
    }
}

/// Bound workspace/service/leaf scope for workspace shared links queries.
#[derive(Clone, PartialEq)]
pub struct BrowserScope {
    pub workspace: WorkspaceKey,
    pub request: u64,
    pub service: Option<ServiceId>,
    pub leaf: LeafId,
}

/// The client's workspace-links query.
pub type RequestLinks = Rc<dyn Fn(&WorkspaceKey, BrowserLinksAction) -> Option<PendingRpc>>;

/// What a browser view reads and asks of the window.
///
/// The window builds this per mount: its own state by value, and one callback per
/// question the view asks. Nothing here names the window type, so a view is a
/// function of data.
#[derive(Clone)]
pub struct BrowserApi {
    pub window: BrowserWindowState,
    pub selected_workspace: Rc<dyn Fn() -> Option<WorkspaceKey>>,
    pub current_scope: Rc<dyn Fn() -> Option<BrowserScope>>,
    pub is_scope_valid: Rc<dyn Fn(&BrowserScope) -> bool>,
    pub leaf_id: LeafId,
    pub is_browser_selected: Rc<dyn Fn() -> bool>,
    pub close_tab: Rc<dyn Fn(&BrowserTabId)>,
    pub open_browser_at: Rc<dyn Fn(LeafId, Option<BrowserUrl>)>,
    pub request_links: RequestLinks,
    pub link_phase: Memo<LinkPhase>,
    pub request_reconnect: Rc<dyn Fn()>,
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

    pub fn is_browser_selected(&self) -> bool {
        (self.is_browser_selected)()
    }

    pub fn open_browser_at(&self, leaf: LeafId, url: Option<BrowserUrl>) {
        (self.open_browser_at)(leaf, url)
    }

    pub fn request_links(
        &self,
        workspace: &WorkspaceKey,
        action: BrowserLinksAction,
    ) -> Option<PendingRpc> {
        (self.request_links)(workspace, action)
    }
}
