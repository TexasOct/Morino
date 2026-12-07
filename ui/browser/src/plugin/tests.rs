use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::workspace::{BrowserTabId, BrowserUrl, WorkspaceId};
use octarium_ui_plugin::api::window::WindowFeature;
use octarium_ui_window::window::tab::TabKind;

use crate::{tab, window::BrowserWindowState};

#[test]
fn browser_window_feature_tracks_and_clears_urls() {
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _guard = runtime.enter();
    let dispose = nsh_core::element::reactive::create_root(|| {
        let state = BrowserWindowState::default();
        assert_eq!(state.id(), "browser");
        assert!(!state.blocks_navigation());

        let workspace = WorkspaceKey {
            backend: BackendId::parse("00000000-0000-0000-0000-000000000001").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let tab = BrowserTabId::new();
        let url = BrowserUrl::parse("https://example.com/docs").unwrap();
        state.set_url(workspace.clone(), tab.clone(), url.clone());
        assert_eq!(state.url(&workspace, &tab), Some(url));

        state.remove_url(&workspace, &tab);
        assert_eq!(state.url(&workspace, &tab), None);
    });
    dispose.0.dispose();
}

#[test]
fn browser_tab_kind_does_not_require_backend() {
    let id = BrowserTabId::new();
    assert_eq!(tab::KIND.id(), "browser");
    assert!(!tab::KIND.requires_backend());
    assert_eq!(tab::KIND.merge_key(&id).as_deref(), Some(id.as_str()));
}
