//! Window-scoped URL state and narrow host port for client-owned browser tabs.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::{ServiceId, WorkspaceKey, workspace::BrowserLinksAction};
use octarium_domain::workspace::{BrowserTabId, BrowserUrl, WorkspacePanelPayload};
use octarium_ui_surface::{
    frame::LeafId,
    plugin::{LinkPhase, PendingRpc},
};

/// The last loaded URL of each browser tab, keyed by workspace and tab id.
pub type BrowserUrls = HashMap<(WorkspaceKey, BrowserTabId), BrowserUrl>;

/// The last observed page title of each browser tab, keyed by workspace and tab id.
pub type BrowserTitles = HashMap<(WorkspaceKey, BrowserTabId), String>;

/// Pending remote-driven URL load requests with a monotonic sequence per tab.
pub type BrowserRemoteLoads = HashMap<(WorkspaceKey, BrowserTabId), (u64, BrowserUrl)>;

/// Callback notified when local browser navigation updates URL or page title.
pub type BrowserNavCallback =
    Rc<dyn Fn(WorkspaceKey, BrowserTabId, Option<BrowserUrl>, Option<String>)>;

/// Window-scoped URL and title table for client-owned browser dock tabs.
#[derive(Clone)]
pub struct BrowserWindowState {
    pub urls: Signal<BrowserUrls>,
    pub titles: Signal<BrowserTitles>,
    pub remote_loads: Signal<BrowserRemoteLoads>,
    remote_seq: Rc<std::cell::Cell<u64>>,
    local_nav_handler: Rc<RefCell<Option<BrowserNavCallback>>>,
}

impl Default for BrowserWindowState {
    fn default() -> Self {
        Self {
            urls: signal(BrowserUrls::default()),
            titles: signal(BrowserTitles::default()),
            remote_loads: signal(BrowserRemoteLoads::default()),
            remote_seq: Rc::new(std::cell::Cell::new(0)),
            local_nav_handler: Rc::new(RefCell::new(None)),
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

    pub fn title(&self, workspace: &WorkspaceKey, id: &BrowserTabId) -> Option<String> {
        self.titles
            .with_untracked(|titles| titles.get(&(workspace.clone(), id.clone())).cloned())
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
        if self
            .remote_loads
            .with_untracked(|loads| loads.contains_key(&key))
        {
            self.remote_loads.update(|loads| {
                loads.remove(&key);
            });
        }
    }

    /// Apply authoritative remote URL and page title updates without echoing back.
    pub fn apply_remote_state(
        &self,
        workspace: WorkspaceKey,
        id: BrowserTabId,
        url: Option<BrowserUrl>,
        page_title: Option<String>,
    ) {
        match page_title {
            Some(title) if !title.trim().is_empty() => {
                self.set_title(workspace.clone(), id.clone(), title);
            }
            _ => self.remove_title(&workspace, &id),
        }
        if let Some(url) = url {
            let key = (workspace, id);
            let changed = self
                .urls
                .with_untracked(|urls| urls.get(&key) != Some(&url));
            if changed {
                let seq = self.remote_seq.get().wrapping_add(1).max(1);
                self.remote_seq.set(seq);
                self.urls.update(|urls| {
                    urls.insert(key.clone(), url.clone());
                });
                self.remote_loads.update(|loads| {
                    loads.insert(key, (seq, url));
                });
            }
        }
    }

    pub fn set_local_nav_handler(&self, handler: Option<BrowserNavCallback>) {
        *self.local_nav_handler.borrow_mut() = handler;
    }

    pub fn notify_local_nav(
        &self,
        workspace: WorkspaceKey,
        id: BrowserTabId,
        url: Option<BrowserUrl>,
        page_title: Option<String>,
    ) {
        let handler = self.local_nav_handler.borrow().clone();
        if let Some(handler) = handler {
            handler(workspace, id, url, page_title);
        }
    }

    /// The saved layout payload for one browser id.
    pub fn save_tab(
        &self,
        workspace: &WorkspaceKey,
        id: &BrowserTabId,
    ) -> Option<WorkspacePanelPayload> {
        let url = self.url(workspace, id);
        Some(WorkspacePanelPayload::Browser {
            id: id.clone(),
            url,
        })
    }
}

/// The browser id for one saved layout payload.
pub fn restore_browser_tab(payload: WorkspacePanelPayload) -> Option<BrowserTabId> {
    let WorkspacePanelPayload::Browser { id, .. } = payload else {
        return None;
    };
    Some(id)
}

/// Ask the window to open a Browser tab in the given leaf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenBrowser {
    pub leaf: LeafId,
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
pub type RequestLinks =
    std::rc::Rc<dyn Fn(&WorkspaceKey, BrowserLinksAction) -> Option<PendingRpc>>;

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
    pub is_browser_selected: std::rc::Rc<dyn Fn() -> bool>,
    pub should_save_url: std::rc::Rc<dyn Fn(&BrowserTabId) -> bool>,
    pub open_browser_at: std::rc::Rc<dyn Fn(LeafId, Option<BrowserUrl>)>,
    pub request_links: RequestLinks,
    pub link_phase: Memo<LinkPhase>,
    pub request_reconnect: std::rc::Rc<dyn Fn()>,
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

    pub fn should_save_url(&self, id: &BrowserTabId) -> bool {
        (self.should_save_url)(id)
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
