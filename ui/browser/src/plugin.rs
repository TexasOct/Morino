//! Browser window plugin: the tab kind, its body, menu and persistence.
//!
//! The plugin owns its URL state and asks the client only what the client
//! asks for through [`BrowserServices`].

use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::{WorkspaceKey, workspace::BrowserLinksAction};
use octarium_domain::workspace::{BrowserTabId, BrowserUrl};
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_plugin::compose::{Plugin, WindowInstall};
use octarium_ui_plugin_wire::{KindId, PluginManifest};
use octarium_ui_theme::design::FeedbackLevel;
use octarium_ui_window::{
    dock::{
        menu::{DockMenuIcon, DockMenuSection},
        tiling::LeafId,
    },
    plugin::{
        Body, BodyCx, CommandCx, MenuCx, MenuEntry, RestoreCx, SaveCx, SavedTab, SelectedTab,
        TabClose, TabCx, TabDrag, TabItem, TabKind, TabParts, TabPersistence, WindowPlugin,
    },
    window::tab::activity::ClosedActivity,
};

use crate::{
    tab::{self, BrowserTab, TabCopy, browser_tab},
    view::{self, BrowserFeedback, links},
    window::{BrowserApi, BrowserScope, LinksReplyFuture},
};

#[cfg(test)]
mod tests;

pub use crate::window::BrowserWindowState;

/// Client services the browser plugin cannot own.
///
/// Everything about placement comes from the window kernel; these are the
/// few things only the shell has: interface copy, the workspace links RPC and
/// a user-visible failure sink.
#[derive(Clone)]
pub struct BrowserServices {
    /// Interface copy, when the shell installed it.
    pub copy: Option<TabCopy>,
    /// Workspace shared-links RPC.
    pub request_links: Rc<dyn Fn(&WorkspaceKey, BrowserLinksAction) -> Option<LinksReplyFuture>>,
    /// User-visible browser failure.
    pub feedback: Rc<dyn Fn(UiText, FeedbackLevel)>,
}

impl BrowserServices {
    pub fn new(
        request_links: impl Fn(&WorkspaceKey, BrowserLinksAction) -> Option<LinksReplyFuture> + 'static,
        feedback: impl Fn(UiText, FeedbackLevel) + 'static,
    ) -> Self {
        Self {
            copy: None,
            request_links: Rc::new(request_links),
            feedback: Rc::new(feedback),
        }
    }

    pub fn with_copy(mut self, copy: TabCopy) -> Self {
        self.copy = Some(copy);
        self
    }
}

/// The browser feature under the window plugin kernel.
struct BrowserTabs {
    state: Rc<BrowserWindowState>,
    services: BrowserServices,
}

/// Ask the browser plugin for its URL table.
///
/// The plugin owns the table. The window and other features read it through
/// the bus instead of keeping a second copy in their own state.
#[derive(Clone, Copy, Debug)]
pub struct BrowserUrlTable;

/// The browser plugin entry point.
///
/// The window factory runs under the window owner, so the URL table it
/// creates is released with the window, and it publishes itself on the bus.
pub fn plugin(services: BrowserServices) -> Plugin {
    Plugin::new(PluginManifest::builtin("octarium.browser", [tab::KIND_ID])).window(Box::new(
        move |install: &WindowInstall<'_>| {
            let state = Rc::new(BrowserWindowState::default());
            let answer = state.clone();
            install
                .bus
                .request::<BrowserUrlTable, BrowserWindowState>(Rc::new(move |_| {
                    (*answer).clone()
                }));
            Ok(WindowPlugin::new().tab(BrowserTabs {
                state,
                services: services.clone(),
            }))
        },
    ))
}

impl TabKind for BrowserTabs {
    fn id(&self) -> KindId {
        tab::KIND_ID
    }

    fn presentation(&self, _cx: &TabCx<'_>, item: &TabItem) -> Option<TabParts> {
        browser_tab(item)?;
        Some(tab::tab_parts(self.services.copy?))
    }

    fn body(&self) -> Body {
        let state = self.state.clone();
        let services = self.services.clone();
        Body::Native(Box::new(move |cx: &BodyCx<'_>| {
            let Some(id) = tab::tab_id(cx.item) else {
                return view().into_element();
            };
            let feedback = services.feedback.clone();
            provide_context(BrowserFeedback(Rc::new(move |message, level| {
                feedback(message, level);
            })));
            // The shell owns the links modal and installs its context; a body
            // mounted outside that shell simply has no links trigger.
            let _ = use_context::<links::Links>();
            let interactive = cx.interactive;
            let interactive = computed(move || interactive);
            view::browser::mount(
                browser_api(state.clone(), services.clone(), cx),
                id,
                cx.copy,
                interactive,
            )
        }))
    }

    fn menu(&self, cx: &MenuCx<'_>) -> Vec<MenuEntry> {
        vec![MenuEntry {
            id: "open-browser",
            section: DockMenuSection::Primary,
            order: 0,
            icon: DockMenuIcon::Named("globe"),
            label: UiText::message(MessageId::ShellOpenBrowser),
            disabled: cx.tab.host.selected.is_none(),
        }]
    }

    fn menu_action(&self, cx: &CommandCx<'_>, id: &'static str) {
        if id != "open-browser" {
            return;
        }
        cx.tab
            .commands
            .place(BrowserTab::item(BrowserTabId::new()), cx.leaf);
    }

    fn local_close(&self, cx: &CommandCx<'_>, item: &TabItem) {
        let Some(id) = tab::tab_id(item) else {
            return;
        };
        let Some(workspace) = cx.tab.host.selected else {
            return;
        };
        self.state.remove_url(workspace, &id);
    }
}

impl TabClose for BrowserTabs {
    fn requires_backend(&self) -> bool {
        false
    }

    fn closed_activity(&self) -> ClosedActivity {
        ClosedActivity::Read
    }
}

impl TabDrag for BrowserTabs {}

impl TabPersistence for BrowserTabs {
    fn save(&self, cx: &SaveCx<'_>, item: &TabItem) -> Option<SavedTab> {
        let id = tab::tab_id(item)?;
        let workspace = cx.tab.host.selected?;
        let url = self.state.url(workspace, &id);
        Some(SavedTab::new(
            tab::KIND_ID,
            1,
            serde_json::json!({ "id": id, "url": url }),
        ))
    }

    fn restore(&self, cx: &RestoreCx<'_>, saved: SavedTab) -> Option<TabItem> {
        if saved.kind != tab::KIND_ID || saved.schema != 1 {
            return None;
        }
        let id: BrowserTabId = serde_json::from_value(saved.payload.get("id")?.clone()).ok()?;
        if let Some(url) = saved
            .payload
            .get("url")
            .filter(|value| !value.is_null())
            .cloned()
        {
            if let Ok(url) = serde_json::from_value::<BrowserUrl>(url) {
                self.state.set_url(cx.workspace.clone(), id.clone(), url);
            }
        }
        Some(BrowserTab::item(id))
    }
}

fn browser_api(
    state: Rc<BrowserWindowState>,
    services: BrowserServices,
    cx: &BodyCx<'_>,
) -> BrowserApi {
    let leaf = cx.leaf.unwrap_or(LeafId(0));
    let workspace = cx.tab.host.selected.cloned();
    let request = cx.tab.host.request;
    let service = cx.tab.host.service.cloned();

    let selected_workspace = workspace.clone();
    let scope_workspace = workspace.clone();
    let scope_service = service.clone();
    let valid_workspace = workspace.clone();
    let valid_service = service;

    let selected = workspace.clone();
    let selected_bus = cx.tab.bus();
    let save_bus = cx.tab.bus();

    let open_state = state.clone();
    let open_workspace = workspace;
    let open = cx.tab.commands();
    let links = services.request_links;

    BrowserApi {
        window: (*state).clone(),
        selected_workspace: Rc::new(move || selected_workspace.clone()),
        current_scope: Rc::new(move || {
            Some(BrowserScope {
                workspace: scope_workspace.clone()?,
                request,
                service: scope_service.clone()?,
                leaf,
            })
        }),
        is_scope_valid: Rc::new(move |candidate: &BrowserScope| {
            candidate.leaf == leaf
                && candidate.request == request
                && Some(&candidate.workspace) == valid_workspace.as_ref()
                && Some(&candidate.service) == valid_service.as_ref()
        }),
        leaf_id: leaf,
        is_browser_selected: Rc::new(move |workspace: &WorkspaceKey, item: &TabItem| {
            is_selected(&selected_bus, selected.as_ref(), leaf, workspace, item)
        }),
        should_save_url: Rc::new(
            move |workspace: &WorkspaceKey, leaf: LeafId, id: &BrowserTabId| {
                let item = BrowserTab::item(id.clone());
                is_selected(&save_bus, Some(workspace), leaf, workspace, &item)
            },
        ),
        open_browser_at: Rc::new(move |leaf: LeafId, url: Option<BrowserUrl>| {
            let id = BrowserTabId::new();
            if let (Some(url), Some(workspace)) = (url, open_workspace.clone()) {
                open_state.set_url(workspace, id.clone(), url);
            }
            open.place(BrowserTab::item(id), Some(leaf));
        }),
        request_links: Rc::new(move |workspace, action| links(workspace, action)),
    }
}

/// Whether `item` is the selected tab of `leaf` in `workspace`.
fn is_selected(
    bus: &octarium_ui_window::window::EventBus,
    selected_workspace: Option<&WorkspaceKey>,
    leaf: LeafId,
    workspace: &WorkspaceKey,
    item: &TabItem,
) -> bool {
    selected_workspace == Some(workspace)
        && bus
            .ask::<SelectedTab, Option<TabItem>>(&SelectedTab {
                workspace: workspace.clone(),
                leaf,
            })
            .flatten()
            .as_ref()
            == Some(item)
}
