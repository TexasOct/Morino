//! Browser as a surface plugin: one inline tiling panel and window links modal.
//!
//! The view keeps its own URL table and rendering; this module owns the
//! contract around it. Backend calls go through the generic
//! [`DaemonBridge`](octarium_ui_surface::plugin::DaemonBridge).

use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::{AnyElement, IntoElement, Memo, computed, provide_context, use_context};
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::BrowserTabId;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_surface::{
    frame::{
        LeafId,
        close::{CloseJob, CloseKind},
    },
    plugin::{
        AddMenuEntry, AddMenuIcon, AddMenuSection, HostBridge, HostCommand, MountMode,
        OctariumPlugin, PanelDescriptor, PanelInstance, PanelProvider, PlacementHint,
        PluginRegistry, ResourceKey, SurfaceSlot, TabPresentation,
    },
};
use octarium_ui_theme::design::FeedbackLevel;

use crate::{
    tab::{self, TabCopy},
    view::{self, BrowserFeedback, links},
    window::{BrowserApi, BrowserScope, BrowserWindowState},
};

/// The panel kind.
pub const BROWSER_KIND: &str = tab::KIND;

/// Shared URL state service registered into `FrameServices` for the shell's links modal.
#[derive(Clone)]
pub struct BrowserStateService(pub BrowserWindowState);

/// Installs the Browser panel. The plugin owns its URL table.
#[derive(Default)]
pub struct BrowserPlugin {
    state: Rc<RefCell<Option<BrowserWindowState>>>,
}

impl BrowserPlugin {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the plugin's shared URL table (must be called under a reactive runtime).
    pub fn state(&self) -> BrowserWindowState {
        shared_state(&self.state)
    }
}

fn shared_state(slot: &Rc<RefCell<Option<BrowserWindowState>>>) -> BrowserWindowState {
    let mut slot = slot.borrow_mut();
    slot.get_or_insert_with(BrowserWindowState::default).clone()
}

fn live_workspace(host: &HostBridge) -> Option<WorkspaceKey> {
    host.snapshot
        .workspace_id
        .get_untracked()
        .and_then(|id| serde_json::from_str::<WorkspaceKey>(&id).ok())
}

fn browser_api(state: BrowserWindowState, host: &HostBridge) -> BrowserApi {
    let ws_selected = host.clone();
    let ws_scope = host.clone();
    let ws_valid = host.clone();
    let ws_open = host.clone();
    let leaf = host.snapshot.leaf_id.get_untracked().unwrap_or(0);
    let visible = host.snapshot.visible;
    let open_host = host.clone();
    let open_state = state.clone();
    let daemon = host.daemon().clone();

    BrowserApi {
        window: state,
        selected_workspace: Rc::new(move || live_workspace(&ws_selected)),
        current_scope: Rc::new(move || {
            if !ws_scope.snapshot.connected.get_untracked() {
                return None;
            }
            let workspace = live_workspace(&ws_scope)?;
            Some(BrowserScope {
                workspace,
                request: ws_scope.snapshot.connection_epoch.get_untracked(),
                service: None,
                leaf: ws_scope.snapshot.leaf_id.get_untracked().unwrap_or(0),
            })
        }),
        is_scope_valid: Rc::new(move |candidate| {
            ws_valid.snapshot.connected.get_untracked()
                && candidate.request == ws_valid.snapshot.connection_epoch.get_untracked()
                && live_workspace(&ws_valid).as_ref() == Some(&candidate.workspace)
                && candidate.service.is_none()
        }),
        leaf_id: leaf,
        is_browser_selected: Rc::new(move || visible.get()),
        should_save_url: Rc::new(move |_id| visible.get()),
        open_browser_at: Rc::new(move |_leaf, url| {
            let id = BrowserTabId::new();
            if let (Some(url), Some(workspace)) = (url, live_workspace(&ws_open)) {
                open_state.set_url(workspace, id.clone(), url);
            }
            open_host.dispatch(HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                resource: tab::resource(&id),
                placement: PlacementHint::ActivePane,
            });
        }),
        request_links: Rc::new(move |workspace: &WorkspaceKey, action| {
            let params = serde_json::json!({ "workspace": workspace, "action": action });
            Some(daemon.call("browser.links", params))
        }),
    }
}

/// Install the shell-level [`links::Links`] context and mount its modal.
///
/// Must be called under the shell's reactive `Owner` before mounting pane
/// bodies so every `BrowserInstance` discovers `Links` via `use_context`.
pub fn links_modal(host: HostBridge) -> AnyElement {
    let links = links::Links::install();
    let feedback_host = host.clone();
    provide_context(BrowserFeedback(Rc::new(move |message, level| {
        feedback_host.dispatch(HostCommand::ShowToast { message, level });
    })));
    let state = host
        .service::<BrowserStateService>()
        .map(|service| service.0.clone())
        .unwrap_or_default();
    let api = browser_api(state, &host);
    links.modal(api, host.snapshot.locale).into_element()
}

impl OctariumPlugin for BrowserPlugin {
    fn id(&self) -> &'static str {
        BROWSER_KIND
    }

    fn register(&self, registry: &mut PluginRegistry) {
        registry
            .register_provider(Rc::new(BrowserProvider {
                state: self.state.clone(),
            }))
            .expect("the browser kind is registered once");
    }
}

struct BrowserProvider {
    state: Rc<RefCell<Option<BrowserWindowState>>>,
}

impl PanelProvider for BrowserProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(BROWSER_KIND, SurfaceSlot::Tiling, MountMode::Inline).persisted(true)
    }

    fn add_menu_entries(&self, host: &HostBridge) -> Vec<AddMenuEntry> {
        vec![AddMenuEntry {
            id: "open-browser",
            section: AddMenuSection::Primary,
            order: 20,
            icon: AddMenuIcon::Named("globe"),
            label: UiText::message(MessageId::ShellOpenBrowser),
            disabled: live_workspace(host).is_none(),
        }]
    }

    fn invoke_add_menu(&self, id: &'static str, leaf: LeafId, host: HostBridge) {
        if id != "open-browser" {
            return;
        }
        host.dispatch(HostCommand::FocusLeaf(leaf));
        host.dispatch(HostCommand::OpenPanel {
            slot: SurfaceSlot::Tiling,
            resource: tab::resource(&BrowserTabId::new()),
            placement: PlacementHint::ActivePane,
        });
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let id = tab::tab_id(&resource).unwrap_or_default();
        let state = host
            .service::<BrowserStateService>()
            .map(|service| service.0.clone())
            .unwrap_or_else(|| shared_state(&self.state));
        let workspace = live_workspace(&host);
        let feedback_host = host.clone();
        let feedback: Rc<dyn Fn(UiText, FeedbackLevel)> = Rc::new(move |message, level| {
            feedback_host.dispatch(HostCommand::ShowToast { message, level });
        });
        let api = browser_api(state.clone(), &host);

        let copy: TabCopy = host.snapshot.locale;
        let title: Memo<String> = computed(move || tab::title(copy));
        Box::new(BrowserInstance {
            id,
            api,
            copy,
            interactive: host.snapshot.focused,
            feedback,
            workspace,
            state,
            title,
            dirty: computed(|| false),
        })
    }
}

struct BrowserInstance {
    id: BrowserTabId,
    api: BrowserApi,
    copy: TabCopy,
    interactive: Memo<bool>,
    feedback: Rc<dyn Fn(UiText, FeedbackLevel)>,
    workspace: Option<WorkspaceKey>,
    state: BrowserWindowState,
    title: Memo<String>,
    dirty: Memo<bool>,
}

impl PanelInstance for BrowserInstance {
    fn mount(&self) -> AnyElement {
        let feedback = self.feedback.clone();
        provide_context(BrowserFeedback(Rc::new(move |message, level| {
            feedback(message, level);
        })));
        // The shell owns the links modal and installs its context; a body
        // mounted outside that shell simply has no links trigger.
        let _ = use_context::<links::Links>();
        view::browser::mount(
            self.api.clone(),
            self.id.clone(),
            self.copy,
            self.interactive,
        )
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        Some(TabPresentation {
            title: self.title,
            close_title: self.title,
            accessibility: self.title,
            dirty: self.dirty,
            decoration: Rc::new(tab::globe),
        })
    }

    fn close_kind(&self) -> CloseKind {
        CloseKind::Direct
    }

    fn begin_close(&self) -> Result<Option<Box<dyn CloseJob>>, String> {
        if let Some(workspace) = &self.workspace {
            self.state.remove_url(workspace, &self.id);
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
