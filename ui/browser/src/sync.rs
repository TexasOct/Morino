//! Browser tab metadata and window-scoped outbound navigation.
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};

use nsh_core::prelude::{Spawned, cleanup, set_timeout};
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{
    BrowserTabId, BrowserUrl, SyncedTabKey, SyncedTabPayload, WorkspaceTabsState,
};
use octarium_ui_surface::plugin::ServiceContainer;
use octarium_wire::{ids::WireWorkspaceKey, surface::WireSurfaceMutation};

use crate::window::BrowserWindowState;

const NAV_DEBOUNCE: Duration = Duration::from_millis(250);

pub fn open_metadata(
    services: &ServiceContainer,
    workspace: &WorkspaceKey,
    browser: &BrowserTabId,
) -> (String, SyncedTabPayload) {
    let (url, page_title) = services
        .service::<BrowserWindowState>()
        .map(|state| snapshot(&state, workspace, browser))
        .unwrap_or_default();
    let title = page_title.clone().unwrap_or_else(|| {
        if url.is_empty() {
            "Browser".to_owned()
        } else {
            url.clone()
        }
    });

    (title, SyncedTabPayload::Browser { url, page_title })
}

pub fn persisted_label(url: &str) -> Option<String> {
    (!url.trim().is_empty()).then(|| url.to_owned())
}

pub fn apply_metadata(
    services: &ServiceContainer,
    workspace: &WorkspaceKey,
    ws_tabs: &WorkspaceTabsState,
) {
    if let Some(browser) = services.service::<BrowserWindowState>() {
        for record in &ws_tabs.tabs {
            if let (
                SyncedTabKey::Browser { browser: id },
                SyncedTabPayload::Browser { url, page_title },
            ) = (&record.key, &record.payload)
            {
                let parsed_url = BrowserUrl::parse(url);
                browser.apply_remote_state(
                    workspace.clone(),
                    id.clone(),
                    parsed_url,
                    page_title.clone(),
                );
            }
        }
    }
}

fn snapshot(
    state: &BrowserWindowState,
    workspace: &WorkspaceKey,
    id: &BrowserTabId,
) -> (String, Option<String>) {
    let url = state
        .url(workspace, id)
        .map(|url| url.as_str().to_owned())
        .unwrap_or_default();
    (url, state.title(workspace, id))
}

// A close or remote navigation can supersede the local event during debounce.
fn pending_update(
    state: &BrowserWindowState,
    workspace: &WorkspaceKey,
    browser: BrowserTabId,
    expected: (String, Option<String>),
) -> Option<WireSurfaceMutation> {
    let (url, page_title) = snapshot(state, workspace, &browser);
    if (url.is_empty() && page_title.is_none()) || url != expected.0 || page_title != expected.1 {
        return None;
    }
    Some(WireSurfaceMutation::UpdateTab {
        workspace: WireWorkspaceKey::from(workspace),
        key: SyncedTabKey::Browser { browser },
        title: page_title.clone(),
        payload: Some(SyncedTabPayload::Browser { url, page_title }),
    })
}

pub fn install(
    services: &ServiceContainer,
    can_send: impl Fn(&WorkspaceKey) -> bool + 'static,
    send: impl Fn(&WorkspaceKey, WireSurfaceMutation) + 'static,
) {
    let Some(state) = services.service::<BrowserWindowState>() else {
        return;
    };
    let timers = Rc::new(RefCell::new(HashMap::<
        (WorkspaceKey, BrowserTabId),
        Spawned<()>,
    >::new()));
    let pending = timers.clone();
    let can_send = Rc::new(can_send);
    let send = Rc::new(send);
    let weak = Rc::downgrade(&state);
    state.set_local_nav_handler(Some(Rc::new(move |ws, id| {
        let key = (ws, id);
        if let Some(timer) = pending.borrow_mut().remove(&key) {
            timer.cancel();
        }
        if !can_send(&key.0) {
            return;
        }
        let Some(current) = weak.upgrade() else {
            return;
        };
        let expected = snapshot(&current, &key.0, &key.1);
        let pending_at_fire = pending.clone();
        let target = key.clone();
        let send = send.clone();
        let can_send = can_send.clone();
        let weak = weak.clone();
        let timer = set_timeout(NAV_DEBOUNCE, move || {
            pending_at_fire.borrow_mut().remove(&target);
            let (workspace, browser) = target;
            let Some(state) = weak.upgrade() else { return };
            if !can_send(&workspace) {
                return;
            }
            if let Some(update) = pending_update(&state, &workspace, browser, expected) {
                send(&workspace, update);
            }
        });
        pending.borrow_mut().insert(key, timer);
    })));
    cleanup(move || {
        state.set_local_nav_handler(None);
        for timer in timers.take().into_values() {
            timer.cancel();
        }
    });
}

#[cfg(test)]
mod tests {
    use nsh_core::element::reactive::Runtime;
    use octarium_api::BackendId;
    use octarium_domain::workspace::{SyncedTabRecord, WorkspaceId};

    use super::*;

    #[test]
    fn remote_metadata_round_trips_without_local_navigation() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let services = ServiceContainer::new();
        let state = Rc::new(BrowserWindowState::default());
        state.set_local_nav_handler(Some(Rc::new(|_, _| panic!("remote echo"))));
        services.register(state);
        let workspace = WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::parse("ws-1").unwrap(),
        };
        let id = BrowserTabId::new();
        assert_eq!(open_metadata(&services, &workspace, &id).0, "Browser");
        let url = "https://example.com/";
        for (title, expected) in [(Some("Docs"), "Docs"), (None, url)] {
            let payload = SyncedTabPayload::Browser {
                url: url.into(),
                page_title: title.map(str::to_owned),
            };
            let tabs = WorkspaceTabsState {
                tabs: vec![SyncedTabRecord {
                    key: SyncedTabKey::Browser {
                        browser: id.clone(),
                    },
                    title: expected.into(),
                    payload: payload.clone(),
                    opened_seq: 1,
                    last_active_seq: 1,
                }],
                ..Default::default()
            };
            apply_metadata(&services, &workspace, &tabs);
            assert_eq!(
                open_metadata(&services, &workspace, &id),
                (expected.to_owned(), payload)
            );
        }
        assert_eq!(persisted_label(" "), None);
        assert_eq!(persisted_label(url).as_deref(), Some(url));
    }

    #[test]
    fn pending_navigation_expires_on_remote_change_or_close() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let state = BrowserWindowState::default();
        let ws = WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let id = BrowserTabId::new();
        state.set_url(
            ws.clone(),
            id.clone(),
            BrowserUrl::parse("https://example.com/").unwrap(),
        );
        let first = snapshot(&state, &ws, &id);
        assert!(pending_update(&state, &ws, id.clone(), first.clone()).is_some());
        state.apply_remote_state(
            ws.clone(),
            id.clone(),
            BrowserUrl::parse("https://example.org/"),
            None,
        );
        assert!(pending_update(&state, &ws, id.clone(), first).is_none());
        let second = snapshot(&state, &ws, &id);
        state.remove_url(&ws, &id);
        assert!(pending_update(&state, &ws, id, second).is_none());
    }
}
