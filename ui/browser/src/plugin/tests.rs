use std::{cell::RefCell, rc::Rc};

use nsh_core::element::reactive::{Runtime, create_root};
use nsh_core::prelude::*;
use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::{
    settings::locale::SupportedLocale,
    workspace::{BrowserTabId, BrowserUrl, WorkspaceId},
};
use octarium_i18n::I18n;
use octarium_ui_plugin_wire::HostFacts;
use octarium_ui_window::{
    dock::tiling::LeafId,
    plugin::{
        CommandCx, RestoreCx, SaveCx, TabClose, TabCx, TabItem, TabKind, TabPersistence,
        WindowCommands,
    },
    window::EventBus,
};

use crate::{plugin::BrowserServices, tab::TabCopy, window::BrowserWindowState};

use super::{BrowserTabs, plugin};
use crate::tab::BrowserTab;

#[derive(Default)]
struct FakeCommands {
    placed: RefCell<Vec<(String, Option<LeafId>)>>,
}

impl WindowCommands for FakeCommands {
    fn select(&self, _: &TabItem) {}

    fn place(&self, item: TabItem, leaf: Option<LeafId>) {
        self.placed.borrow_mut().push((item.key.key, leaf));
    }

    fn toggle_maximized(&self, _: LeafId) {}

    fn request_close(&self, _: &TabItem) {}

    fn restore_host(&self, _: &TabItem) {}
}

struct FakeHost {
    copy: TabCopy,
    _workspace: Option<WorkspaceKey>,
}

impl FakeHost {
    fn new(workspace: Option<WorkspaceKey>) -> Rc<Self> {
        let copy = in_owner(|| {
            signal_with(
                Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
                SignalEquals::Never,
            )
            .read_only()
        });
        Rc::new(Self {
            copy,
            _workspace: workspace,
        })
    }
}

fn services(host: &FakeHost) -> BrowserServices {
    BrowserServices {
        copy: Some(host.copy),
        request_links: Rc::new(|_, _| None),
        feedback: Rc::new(|_, _| {}),
    }
}

fn workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("00000000-0000-0000-0000-000000000001").unwrap(),
        workspace: WorkspaceId::new(),
    }
}

thread_local! {
    /// One graph per test thread: a signal made by one helper call must be
    /// readable from the next.
    static RUNTIME: Runtime = Runtime::default();
}

fn in_owner<T>(run: impl FnOnce() -> T) -> T {
    RUNTIME.with(|runtime| {
        let guard = runtime.enter();
        let (owner, value) = create_root(run);
        // The state outlives this helper, so keep the owner and the entered
        // guard for the rest of the test process.
        let _ = std::mem::forget(owner);
        std::mem::forget(guard);
        value
    })
}

fn tabs(host: Rc<FakeHost>) -> BrowserTabs {
    in_owner(|| BrowserTabs {
        state: Rc::new(BrowserWindowState::default()),
        services: services(&host),
    })
}

fn cx<'a>(
    bus: &'a Rc<EventBus>,
    commands: &'a Rc<dyn WindowCommands>,
    selected: &'a Option<WorkspaceKey>,
) -> TabCx<'a> {
    TabCx::new(
        HostFacts {
            request: 1,
            service: None,
            selected: selected.as_ref(),
            connected: true,
            observing: true,
            accepted_snapshot: false,
        },
        bus,
        commands,
    )
}

#[test]
fn the_plugin_registers_one_browser_tab() {
    let host = FakeHost::new(None);
    let plugin = plugin(services(&host));
    assert_eq!(plugin.manifest.kinds.len(), 1);
    assert!(plugin.window.is_some());
}

#[test]
fn a_browser_item_presents_and_other_items_do_not() {
    let host = FakeHost::new(None);
    let tabs = tabs(host);
    let bus = Rc::new(EventBus::default());
    let commands: Rc<dyn WindowCommands> = Rc::new(FakeCommands::default());
    let cx = cx(&bus, &commands, &None);
    let item = BrowserTab::item(BrowserTabId::new());
    assert!(TabKind::presentation(&tabs, &cx, &item).is_some());
    let foreign = TabItem::bare(octarium_ui_window::plugin::TabKey::new(
        octarium_ui_plugin_wire::KindId::from_static("git"),
        "x",
    ));
    assert!(TabKind::presentation(&tabs, &cx, &foreign).is_none());
}

#[test]
fn open_browser_places_a_new_tab_in_the_leaf() {
    let host = FakeHost::new(None);
    let tabs = tabs(host);
    let bus = Rc::new(EventBus::default());
    let recorder = Rc::new(FakeCommands::default());
    let commands: Rc<dyn WindowCommands> = recorder.clone();
    let cx = CommandCx {
        tab: cx(&bus, &commands, &None),
        leaf: Some(LeafId(4)),
    };
    TabKind::menu_action(&tabs, &cx, "open-browser");
    TabKind::menu_action(&tabs, &cx, "unknown");
    let placed = recorder.placed.borrow();
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].1, Some(LeafId(4)));
}

#[test]
fn a_browser_close_is_local_and_forgets_the_url() {
    let host = FakeHost::new(Some(workspace()));
    let tabs = tabs(host);
    let workspace = workspace();
    let id = BrowserTabId::new();
    tabs.state.set_url(
        workspace.clone(),
        id.clone(),
        BrowserUrl::parse("https://example.com/docs").unwrap(),
    );
    let bus = Rc::new(EventBus::default());
    let commands: Rc<dyn WindowCommands> = Rc::new(FakeCommands::default());
    let selected = Some(workspace.clone());
    let cx = CommandCx {
        tab: cx(&bus, &commands, &selected),
        leaf: None,
    };
    assert!(!TabClose::requires_backend(&tabs));
    TabKind::local_close(&tabs, &cx, &BrowserTab::item(id.clone()));
    assert_eq!(tabs.state.url(&workspace, &id), None);
}

#[test]
fn a_browser_tab_saves_and_restores_its_url() {
    let host = FakeHost::new(Some(workspace()));
    let tabs = tabs(host);
    let workspace = workspace();
    let id = BrowserTabId::new();
    let url = BrowserUrl::parse("https://example.com/docs").unwrap();
    tabs.state
        .set_url(workspace.clone(), id.clone(), url.clone());
    let bus = Rc::new(EventBus::default());
    let commands: Rc<dyn WindowCommands> = Rc::new(FakeCommands::default());
    let selected = Some(workspace.clone());
    let tab = cx(&bus, &commands, &selected);
    let item = BrowserTab::item(id.clone());

    let saved = TabPersistence::save(&tabs, &SaveCx { tab }, &item).expect("a browser tab saves");
    assert_eq!(saved.kind.as_str(), "browser");
    assert_eq!(saved.schema, 1);
    assert_eq!(saved.payload["id"], id.as_str());
    assert_eq!(saved.payload["url"], url.as_str());

    let fresh = BrowserWindowState::default();
    let restored = BrowserTabs {
        state: Rc::new(fresh.clone()),
        services: services(&FakeHost::new(Some(workspace.clone()))),
    };
    let restored_item = TabPersistence::restore(
        &restored,
        &RestoreCx {
            tab,
            workspace: &workspace,
        },
        saved,
    )
    .expect("a browser payload restores");
    assert_eq!(restored_item.key.key, id.as_str());
    assert_eq!(restored.state.url(&workspace, &id), Some(url));

    let foreign = octarium_ui_window::plugin::SavedTab::new(
        octarium_ui_plugin_wire::KindId::from_static("git"),
        1,
        serde_json::json!({}),
    );
    assert!(
        TabPersistence::restore(
            &restored,
            &RestoreCx {
                tab,
                workspace: &workspace,
            },
            foreign,
        )
        .is_none()
    );
}

#[test]
fn browser_window_state_tracks_and_clears_urls() {
    in_owner(|| {
        let state = BrowserWindowState::default();
        let workspace = workspace();
        let tab = BrowserTabId::new();
        let url = BrowserUrl::parse("https://example.com/docs").unwrap();
        state.set_url(workspace.clone(), tab.clone(), url.clone());
        assert_eq!(state.url(&workspace, &tab), Some(url));
        state.remove_url(&workspace, &tab);
        assert_eq!(state.url(&workspace, &tab), None);
    });
}

#[test]
fn a_browser_tab_is_keyed_by_its_id() {
    let id = BrowserTabId::new();
    let item = BrowserTab::item(id.clone());
    assert_eq!(crate::tab::KIND_ID, "browser");
    assert_eq!(item.key.kind, crate::tab::KIND_ID);
    assert_eq!(item.key.key, id.as_str());
    assert_eq!(crate::tab::tab_id(&item), Some(id));
}
