//! Browser as a surface plugin: one retained tiling panel and window links modal.
//!
//! The view keeps its own URL table and rendering; this module owns the
//! contract around it. Backend calls go through the generic
//! [`DaemonBridge`](morino_ui_surface::plugin::DaemonBridge).

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use morino_api::{WorkspaceKey, workspace::BrowserLinksAction};
use morino_domain::workspace::{
    BrowserTabId, BrowserUrl, SyncedTabKey, SyncedTabPayload, SyncedTabRecord,
};
use morino_plugin_sdk::i18n::message::UiText;
use morino_ui_core::ipc::request::WorkspaceRequestLane;
use morino_ui_kit::design::FeedbackLevel;
use morino_ui_surface::{
    frame::{
        MAX_PERSISTED_LABEL_BYTES,
        close::{CloseJob, CloseKind},
    },
    plugin::{
        AddMenuEntry, AddMenuIcon, AddMenuSection, HostBridge, HostCommand, MorinoPlugin,
        MountMode, PanelDescriptor, PanelInstance, PanelProvider, PendingRpc, PlacementHint,
        PluginRegistry, ResourceKey, RpcError, RpcRouter, SurfaceSlot, TabPresentation,
    },
};
use nsh_core::prelude::{
    AnyElement, IntoElement, Memo, Signal, computed, provide_context, signal, use_context,
};
use serde_json::{Value, json};

use crate::{
    engine::policy,
    tab::{self, TabCopy},
    view::{BrowserFeedback, browser::BrowserChrome, links},
    window::{BrowserApi, BrowserScope, BrowserWindowState},
};

const MAX_SAVED_TITLE_BYTES: usize = 160;
const MAX_SAVED_ICON_BYTES: usize = 512;
const MAX_FAVICON_CANDIDATES: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
struct SavedBrowserTab {
    url: BrowserUrl,
    title: Option<String>,
    icon: Option<String>,
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while !input.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    input[..end].to_owned()
}

fn sanitize_title(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_utf8(s, MAX_SAVED_TITLE_BYTES))
}

fn sanitize_saved_icon(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| s.len() <= MAX_SAVED_ICON_BYTES && policy::is_valid_favicon_src(s))
        .map(str::to_owned)
}

fn sanitize_favicon_list(values: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for value in values {
        let Some(src) = value.as_str().map(str::trim) else {
            continue;
        };
        if policy::is_valid_favicon_src(src) && !out.iter().any(|existing| existing == src) {
            out.push(src.to_owned());
            if out.len() >= MAX_FAVICON_CANDIDATES {
                break;
            }
        }
    }
    out
}

fn encode_saved_browser_tab(
    url: &BrowserUrl,
    title: Option<&str>,
    icon: Option<&str>,
) -> Option<String> {
    let url_str = url.as_str();
    if url_str.is_empty() || url_str.eq_ignore_ascii_case("about:blank") {
        return None;
    }
    let clean_title = sanitize_title(title);
    let clean_icon = sanitize_saved_icon(icon);
    let build = |t: Option<&str>, i: Option<&str>| {
        let mut obj = serde_json::Map::new();
        obj.insert("url".to_owned(), json!(url_str));
        if let Some(t) = t {
            obj.insert("title".to_owned(), json!(t));
        }
        if let Some(i) = i {
            obj.insert("icon".to_owned(), json!(i));
        }
        serde_json::to_string(&Value::Object(obj)).ok()
    };
    if let Some(encoded) = build(clean_title.as_deref(), clean_icon.as_deref())
        && encoded.len() <= MAX_PERSISTED_LABEL_BYTES
    {
        return Some(encoded);
    }
    if let Some(encoded) = build(clean_title.as_deref(), None)
        && encoded.len() <= MAX_PERSISTED_LABEL_BYTES
    {
        return Some(encoded);
    }
    build(None, None).filter(|encoded| encoded.len() <= MAX_PERSISTED_LABEL_BYTES)
}

fn decode_saved_browser_tab(raw: &str) -> Option<SavedBrowserTab> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PERSISTED_LABEL_BYTES * 2 {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed)
        && let Some(obj) = value.as_object()
    {
        let raw_url = obj.get("url")?.as_str()?.trim();
        if raw_url.eq_ignore_ascii_case("about:blank") {
            return None;
        }
        let url = BrowserUrl::parse(raw_url)?;
        let title = sanitize_title(obj.get("title").and_then(Value::as_str));
        let icon = obj
            .get("icon")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| policy::is_valid_favicon_src(s))
            .map(str::to_owned);
        return Some(SavedBrowserTab { url, title, icon });
    }
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return None;
    }
    let url = BrowserUrl::parse(trimmed)?;
    Some(SavedBrowserTab {
        url,
        title: None,
        icon: None,
    })
}

/// The panel kind.
pub const BROWSER_KIND: &str = tab::KIND;

/// Installs the Browser panel. The plugin owns its URL table.
#[derive(Default)]
pub struct BrowserPlugin {
    state: Rc<RefCell<Option<BrowserWindowState>>>,
}

impl BrowserPlugin {
    pub fn new() -> Self {
        crate::i18n::register();
        Self::default()
    }
}

fn shared_state(slot: &Rc<RefCell<Option<BrowserWindowState>>>) -> BrowserWindowState {
    let mut slot = slot.borrow_mut();
    slot.get_or_insert_with(BrowserWindowState::default).clone()
}

fn register_links_rpc(host: HostBridge) {
    let (Some(router), Some(lanes)) = (
        host.service::<RpcRouter>(),
        host.service::<WorkspaceRequestLane>(),
    ) else {
        return;
    };
    router.register_call("browser.links", move |params| {
        let workspace: Option<WorkspaceKey> = params
            .get("workspace")
            .and_then(|value| serde_json::from_value(value.clone()).ok());
        let action: Option<BrowserLinksAction> = params
            .get("action")
            .and_then(|value| serde_json::from_value(value.clone()).ok());
        let (Some(workspace), Some(action)) = (workspace, action) else {
            return PendingRpc::failed(RpcError::new(
                "invalid_params",
                "invalid browser.links parameters",
            ));
        };
        let Some(requests) = lanes.get(&workspace) else {
            return PendingRpc::failed(RpcError::unavailable());
        };
        let result = nsh_core::prelude::signal_with(
            None::<Result<Value, RpcError>>,
            nsh_core::prelude::SignalEquals::Never,
        );
        let cancelled = Rc::new(Cell::new(false));
        let done = cancelled.clone();
        let reply = result;
        let task = nsh_core::prelude::spawn(async move {
            let joined = morino_ui_core::ipc::async_runtime::spawn_with_timeout(
                Duration::from_secs(8),
                async move { crate::ipc::browser_links(&requests, &workspace, action).await },
            )
            .await;
            if done.get() {
                return;
            }
            let mapped = match joined {
                Err(error) => Err(RpcError::new("worker", error.to_string())),
                Ok(Err(elapsed)) => Err(RpcError::new("timeout", elapsed.to_string())),
                Ok(Ok(Err(error))) => Err(RpcError::new("rpc", error.to_string())),
                Ok(Ok(Ok(links))) => serde_json::to_value(links)
                    .map_err(|error| RpcError::new("encode", error.to_string())),
            };
            let _ = reply.try_set(Some(mapped));
        });
        let task_slot = Rc::new(RefCell::new(Some(task)));
        PendingRpc::new(
            morino_ui_surface::plugin::next_rpc_id(),
            result.read_only(),
            Rc::new(move || {
                cancelled.set(true);
                if let Some(task) = task_slot.borrow_mut().take() {
                    task.cancel();
                }
            }),
        )
    });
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
    let close_host = host.clone();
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
        close_tab: Rc::new(move |id| {
            close_host.dispatch(HostCommand::ClosePanel(tab::resource(id)))
        }),
        open_browser_at: Rc::new(move |_leaf, url| {
            let id = BrowserTabId::new();
            if let (Some(url), Some(workspace)) = (url, live_workspace(&ws_open)) {
                open_state.set_url(workspace, id.clone(), url);
            }
            open_host.dispatch(HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                resource: tab::resource(&id),
                placement: PlacementHint::NewStage,
            });
        }),
        request_links: Rc::new(move |workspace: &WorkspaceKey, action| {
            let params = serde_json::json!({ "workspace": workspace, "action": action });
            Some(daemon.call("browser.links", params))
        }),
        link_phase: host.snapshot.link_phase,
        request_reconnect: {
            let host = host.clone();
            Rc::new(move || host.dispatch(HostCommand::RequestReconnect))
        },
    }
}

/// Install the shell-level [`links::Links`] context and mount its modal.
fn links_modal_with_state(state: BrowserWindowState, host: HostBridge) -> AnyElement {
    let links = links::Links::install();
    let feedback_host = host.clone();
    provide_context(BrowserFeedback(Rc::new(move |message, level| {
        feedback_host.dispatch(HostCommand::ShowToast { message, level });
    })));
    let api = browser_api(state, &host);
    links.modal(api, host.snapshot.locale).into_element()
}

impl MorinoPlugin for BrowserPlugin {
    fn id(&self) -> &'static str {
        BROWSER_KIND
    }

    fn register(&self, registry: &mut PluginRegistry) {
        let shared = self.state.clone();
        registry.on_frame_ready(move |host| {
            host.services().register(Rc::new(shared_state(&shared)));
            register_links_rpc(host);
        });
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
        PanelDescriptor::new(BROWSER_KIND, SurfaceSlot::Tiling, MountMode::RetainedLayer)
            .persisted(true)
            .close_order_weight(50)
            .listed_in_sidebar(true)
            .with_icon("browser")
    }

    fn resource_for_synced_tab(
        &self,
        _workspace: &WorkspaceKey,
        key: &SyncedTabKey,
    ) -> Option<ResourceKey> {
        let SyncedTabKey::Browser { browser } = key else {
            return None;
        };
        Some(tab::resource(browser))
    }

    fn synced_tab_for_resource(
        &self,
        _workspace: &WorkspaceKey,
        resource: &ResourceKey,
    ) -> Option<SyncedTabKey> {
        tab::tab_id(resource).map(|browser| SyncedTabKey::Browser { browser })
    }

    fn synced_tab_persisted_label(
        &self,
        _workspace: &WorkspaceKey,
        record: &SyncedTabRecord,
        existing: Option<&str>,
    ) -> Option<String> {
        if let Some(saved) = existing.and_then(decode_saved_browser_tab) {
            return encode_saved_browser_tab(
                &saved.url,
                saved.title.as_deref(),
                saved.icon.as_deref(),
            );
        }
        if let SyncedTabPayload::Browser { url, page_title } = &record.payload
            && let Some(parsed) = BrowserUrl::parse(url.trim())
        {
            return encode_saved_browser_tab(&parsed, page_title.as_deref(), None);
        }
        None
    }

    fn add_menu_entries(&self, host: &HostBridge) -> Vec<AddMenuEntry> {
        vec![AddMenuEntry {
            id: "open-browser".into(),
            section: AddMenuSection::Primary,
            order: 20,
            icon: AddMenuIcon::Named("browser"),
            label: UiText::from_ref(crate::i18n::BrowserMessage::ShellOpenBrowser),
            disabled: live_workspace(host).is_none(),
        }]
    }

    fn invoke_add_menu(&self, id: &str, placement: PlacementHint, host: HostBridge) {
        if id != "open-browser" {
            return;
        }
        host.dispatch(HostCommand::OpenPanel {
            slot: SurfaceSlot::Tiling,
            resource: tab::resource(&BrowserTabId::new()),
            placement,
        });
    }

    fn mount_shell_overlay(&self, host: HostBridge) -> Option<AnyElement> {
        Some(links_modal_with_state(shared_state(&self.state), host))
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        let resource_key = resource.to_string();
        let id = tab::tab_id(&resource).unwrap_or_default();
        let state = shared_state(&self.state);
        let workspace = live_workspace(&host);
        let existing_url = workspace
            .as_ref()
            .and_then(|ws| state.url(ws, &id));
        let existing_title = workspace.as_ref().and_then(|ws| {
            state
                .titles
                .with_untracked(|titles| titles.get(&(ws.clone(), id.clone())).cloned())
        });
        let existing_favicons = workspace
            .as_ref()
            .map(|ws| state.favicons(ws, &id))
            .unwrap_or_default();

        let (initial_url, initial_title, initial_favicons) = if existing_url.is_some()
            || existing_title.is_some()
            || !existing_favicons.is_empty()
        {
            (existing_url, existing_title, existing_favicons)
        } else if let Some(saved) = host.saved_label().and_then(decode_saved_browser_tab) {
            let icons = saved.icon.into_iter().collect::<Vec<_>>();
            if let Some(ws) = &workspace {
                state.set_url(ws.clone(), id.clone(), saved.url.clone());
                if let Some(page_title) = &saved.title {
                    state.set_title(ws.clone(), id.clone(), page_title.clone());
                }
                if !icons.is_empty() {
                    state.set_favicons(ws.clone(), id.clone(), icons.clone());
                }
            }
            (Some(saved.url), saved.title, icons)
        } else {
            (None, None, Vec::new())
        };

        if let Some(url) = &initial_url {
            crate::hybrid::seed_tab_state(&resource_key, url.as_str(), initial_title.as_deref());
        }

        let url_signal = signal(initial_url);
        let page_title_signal = signal(initial_title);
        let favicons_signal = signal(initial_favicons);
        let failed_favicons_signal = signal(Vec::<String>::new());
        let loaded_favicon_signal = signal(None::<String>);

        let feedback_host = host.clone();
        let feedback: Rc<dyn Fn(UiText, FeedbackLevel)> = Rc::new(move |message, level| {
            feedback_host.dispatch(HostCommand::ShowToast { message, level });
        });
        let api = browser_api(state.clone(), &host);

        let copy: TabCopy = host.snapshot.locale;
        let title_state = state.clone();
        let title_workspace = workspace.clone();
        let title_id = id.clone();
        let title_page_sig = page_title_signal;
        let title_url_sig = url_signal;
        let title: Memo<String> = computed(move || {
            if let Some(page_title) = title_page_sig.get()
                && !page_title.trim().is_empty()
            {
                return page_title;
            }
            if let Some(ws) = &title_workspace
                && let Some(page_title) = title_state
                    .titles
                    .with(|titles| titles.get(&(ws.clone(), title_id.clone())).cloned())
                && !page_title.trim().is_empty()
            {
                return page_title;
            }
            if let Some(url) = title_url_sig.get()
                && let Some(fallback) = policy::fallback_title_for_url(url.as_str())
            {
                return fallback;
            }
            if let Some(ws) = &title_workspace
                && let Some(url) = title_state
                    .urls
                    .with(|urls| urls.get(&(ws.clone(), title_id.clone())).cloned())
                && let Some(fallback) = policy::fallback_title_for_url(url.as_str())
            {
                return fallback;
            }
            tab::title(copy)
        });
        let chrome = BrowserChrome::new(api, id.clone(), copy, host.snapshot.focused, feedback);
        Box::new(BrowserInstance {
            resource_key,
            id,
            chrome,
            workspace,
            state,
            url: url_signal,
            page_title: page_title_signal,
            favicons: favicons_signal,
            failed_favicons: failed_favicons_signal,
            loaded_favicon: loaded_favicon_signal,
            title,
            dirty: computed(|| false),
        })
    }
}

struct BrowserInstance {
    resource_key: String,
    id: BrowserTabId,
    chrome: BrowserChrome,
    workspace: Option<WorkspaceKey>,
    state: BrowserWindowState,
    url: Signal<Option<BrowserUrl>>,
    page_title: Signal<Option<String>>,
    favicons: Signal<Vec<String>>,
    failed_favicons: Signal<Vec<String>>,
    loaded_favicon: Signal<Option<String>>,
    title: Memo<String>,
    dirty: Memo<bool>,
}

impl BrowserInstance {
    fn current_url(&self) -> Option<BrowserUrl> {
        self.url
            .get_untracked()
            .or_else(|| self.workspace.as_ref().and_then(|ws| self.state.url(ws, &self.id)))
    }

    fn current_title(&self) -> Option<String> {
        self.page_title.get_untracked().or_else(|| {
            self.workspace.as_ref().and_then(|ws| {
                self.state
                    .titles
                    .with_untracked(|titles| titles.get(&(ws.clone(), self.id.clone())).cloned())
            })
        })
    }

    fn best_saved_icon(&self) -> Option<String> {
        if let Some(loaded) = self.loaded_favicon.get_untracked() {
            return Some(loaded);
        }
        self.favicons.with_untracked(|items| {
            self.failed_favicons.with_untracked(|bad| {
                items
                    .iter()
                    .find(|item| !bad.iter().any(|failed| failed == *item))
                    .cloned()
            })
        })
    }
}

impl PanelInstance for BrowserInstance {
    fn mount(&self) -> AnyElement {
        // The shell owns the links modal and installs its context; a body
        // mounted outside that shell simply has no links trigger.
        let _ = use_context::<links::Links>();
        self.chrome.mount_body()
    }

    fn header_leading(&self) -> Option<AnyElement> {
        // Rendered by TSX `renderHeaderLeading`.
        None
    }

    fn header_badge(&self) -> Option<AnyElement> {
        // Rendered by TSX `renderHeaderActions`.
        None
    }

    fn handle_action(&self, action: &str, payload: &Value) {
        if action != "syncState" {
            return;
        }
        let Some(obj) = payload.as_object() else {
            return;
        };
        let explicit_title = obj
            .get("title")
            .and_then(Value::as_str)
            .and_then(|raw| sanitize_title(Some(raw)));
        let clear_title = obj
            .get("clearTitle")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let explicit_icons = obj
            .get("icons")
            .and_then(Value::as_array)
            .map(|items| sanitize_favicon_list(items));
        let clear_icons = obj
            .get("clearIcons")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut origin_changed = false;
        if let Some(raw_url) = obj.get("url").and_then(Value::as_str).map(str::trim)
            && !raw_url.is_empty()
            && !raw_url.eq_ignore_ascii_case("about:blank")
            && let Some(parsed) = BrowserUrl::parse(raw_url)
        {
            let prev = self.current_url();
            if let Some(prev_url) = &prev {
                origin_changed =
                    policy::url_origin_key(prev_url.as_str()) != policy::url_origin_key(parsed.as_str());
            }
            if prev.as_ref() != Some(&parsed) {
                self.url.set(Some(parsed.clone()));
                if let Some(ws) = &self.workspace {
                    self.state.set_url(ws.clone(), self.id.clone(), parsed);
                }
            }
        }

        if let Some(title) = explicit_title {
            if self.page_title.get_untracked().as_deref() != Some(title.as_str()) {
                self.page_title.set(Some(title.clone()));
            }
            if let Some(ws) = &self.workspace {
                self.state.set_title(ws.clone(), self.id.clone(), title);
            }
        } else if clear_title || origin_changed {
            self.page_title.set(None);
            if let Some(ws) = &self.workspace {
                self.state.remove_title(ws, &self.id);
            }
        }

        if let Some(next_icons) = explicit_icons {
            let prev_icons = self.favicons.get_untracked();
            if prev_icons != next_icons {
                self.favicons.set(next_icons.clone());
                self.failed_favicons
                    .update(|bad| bad.retain(|item| next_icons.contains(item) && prev_icons.contains(item)));
                if self
                    .loaded_favicon
                    .with_untracked(|cur| cur.as_ref().is_some_and(|icon| !next_icons.contains(icon)))
                {
                    self.loaded_favicon.set(None);
                }
                if let Some(ws) = &self.workspace {
                    self.state
                        .set_favicons(ws.clone(), self.id.clone(), next_icons);
                }
            }
        } else if clear_icons || origin_changed {
            self.favicons.set(Vec::new());
            self.failed_favicons.set(Vec::new());
            self.loaded_favicon.set(None);
            if let Some(ws) = &self.workspace {
                self.state.remove_favicons(ws, &self.id);
            }
        }

        if let Some(url) = self.current_url() {
            let title = self.current_title();
            crate::hybrid::seed_tab_state(&self.resource_key, url.as_str(), title.as_deref());
        }
    }

    fn persisted_label(&self) -> Option<String> {
        let url = self.current_url()?;
        let title = self.current_title();
        let icon = self.best_saved_icon();
        encode_saved_browser_tab(&url, title.as_deref(), icon.as_deref())
    }

    fn tab_presentation(&self) -> Option<TabPresentation> {
        let favicons = self.favicons;
        let failed = self.failed_favicons;
        let loaded = self.loaded_favicon;
        Some(TabPresentation {
            title: self.title,
            close_title: self.title,
            accessibility: self.title,
            dirty: self.dirty,
            decoration: Rc::new(move || tab::favicon_or_globe(favicons, failed, loaded)),
        })
    }

    fn close_kind(&self) -> CloseKind {
        CloseKind::Direct
    }

    fn begin_close(&self) -> Result<Option<Box<dyn CloseJob>>, String> {
        self.url.set(None);
        self.page_title.set(None);
        self.favicons.set(Vec::new());
        self.failed_favicons.set(Vec::new());
        self.loaded_favicon.set(None);
        if let Some(workspace) = &self.workspace {
            self.state.remove_url(workspace, &self.id);
            self.state.remove_title(workspace, &self.id);
            self.state.remove_favicons(workspace, &self.id);
        }
        crate::hybrid::clear_tab_state(&self.resource_key);
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::{
        settings::locale::SupportedLocale,
        workspace::{BrowserTabId, WorkspaceId},
    };
    use morino_plugin_sdk::i18n::I18n;
    use morino_ui_core::ipc::request::WorkspaceRequestLane;
    use morino_ui_surface::{
        frame::close::CloseKind,
        plugin::{
            FontTokens, HostBridge, HostDependencies, HostSnapshot, LinkPhase, MountMode,
            PluginRegistry, SurfaceSlot,
        },
    };
    use nsh_core::{
        ApproxTextEngine, Core,
        element::{Root, reactive::Runtime},
        prelude::{
            IntoElement, Points, ReadSignal, SignalEquals, component, computed, signal_with,
        },
    };

    use super::{BROWSER_KIND, BrowserPlugin};
    use crate::{tab, view::links::Links};

    fn snapshot() -> HostSnapshot {
        let locale: ReadSignal<Rc<RefCell<I18n>>> = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::default()))),
            SignalEquals::Never,
        )
        .read_only();
        HostSnapshot {
            compact: computed(|| false),
            single_pane: computed(|| false),
            keyboard_visible: computed(|| false),
            connected: computed(|| true),
            link_phase: computed(|| LinkPhase::Connected),
            visible: computed(|| true),
            focused: computed(|| true),
            window_foreground: computed(|| true),
            maximized: computed(|| false),
            bounds: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
            header_visible: computed(|| true),
            clip_scope: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
            leaf_id: computed(|| Some(4)),
            connection_epoch: computed(|| 0),
            active_resource: computed(|| None),
            placements: computed(Vec::new),
            leaves: computed(Vec::new),
            visible_resources: computed(Vec::new),
            tucked_resources: computed(Vec::new),
            stage_placements: computed(Vec::new),
            workspace_id: computed(|| Some("workspace".to_owned())),
            locale,
            font_tokens: computed(FontTokens::default),
        }
    }

    fn host() -> HostBridge {
        HostBridge::new(snapshot(), HostDependencies::new(Rc::new(|_| {})))
    }

    #[test]
    fn the_browser_plugin_registers_one_retained_panel() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();

        let mut registry = PluginRegistry::new();
        registry.install(&BrowserPlugin::new()).unwrap();
        let descriptor = registry.descriptor(BROWSER_KIND).unwrap();
        assert_eq!(descriptor.slot, SurfaceSlot::Tiling);
        assert_eq!(descriptor.mount_mode, MountMode::RetainedLayer);
        assert!(descriptor.persisted);
        assert_eq!(registry.drawers().len(), 0);

        let host = host();
        let id = BrowserTabId::new();
        let provider = registry.provider(BROWSER_KIND).unwrap();
        let instance = provider.instantiate(tab::resource(&id), host);
        let presentation = instance.tab_presentation().expect("browser tab");
        assert!(!presentation.title.get().is_empty());
        assert!(!presentation.dirty.get());
        assert!(matches!(instance.close_kind(), CloseKind::Direct));
        assert!(instance.begin_close().unwrap().is_none());

        let resource = tab::resource(&id);
        assert_eq!(tab::tab_id(&resource), Some(id));
    }

    #[test]
    fn private_navigation_updates_local_title_and_clears_on_close() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();

        let mut registry = PluginRegistry::new();
        let plugin = BrowserPlugin::new();
        registry.install(&plugin).unwrap();
        let ws = WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::parse("ws-1").unwrap(),
        };
        let ws_raw = serde_json::to_string(&ws).unwrap();
        let mut snap = snapshot();
        snap.workspace_id = computed(move || Some(ws_raw.clone()));
        let host = HostBridge::new(snap, HostDependencies::new(Rc::new(|_| {})));
        let id = BrowserTabId::new();
        let provider = registry.provider(BROWSER_KIND).unwrap();
        let instance = provider.instantiate(tab::resource(&id), host);
        let presentation = instance.tab_presentation().expect("browser tab");
        let default_title = presentation.title.get();

        let state = super::shared_state(&plugin.state);
        instance.handle_action(
            "syncState",
            &serde_json::json!({
                "url": "https://example.com/docs",
                "title": "Example Docs",
                "icons": ["https://example.com/favicon.png"],
            }),
        );
        assert_eq!(presentation.title.get(), "Example Docs");
        assert_eq!(
            state.url(&ws, &id),
            morino_domain::workspace::BrowserUrl::parse("https://example.com/docs")
        );
        assert_eq!(
            state.favicons(&ws, &id),
            vec!["https://example.com/favicon.png".to_owned()]
        );
        let saved = instance
            .persisted_label()
            .expect("browser tab should persist url, title and favicon");
        let decoded = super::decode_saved_browser_tab(&saved).expect("valid saved tab");
        assert_eq!(decoded.url.as_str(), "https://example.com/docs");
        assert_eq!(decoded.title.as_deref(), Some("Example Docs"));
        assert_eq!(
            decoded.icon.as_deref(),
            Some("https://example.com/favicon.png")
        );

        // Cross-origin navigation clears stale title and favicon unless replaced.
        instance.handle_action(
            "syncState",
            &serde_json::json!({
                "url": "https://rust-lang.org/learn",
            }),
        );
        assert_eq!(presentation.title.get(), "rust-lang.org");
        assert!(state.favicons(&ws, &id).is_empty());

        instance.begin_close().unwrap();
        assert_eq!(state.url(&ws, &id), None);
        assert!(state.favicons(&ws, &id).is_empty());
        assert_eq!(presentation.title.get(), default_title);
        assert_eq!(instance.persisted_label(), None);
        assert!(crate::hybrid::BrowserBackend::state(tab::resource(&id).to_string()).is_none());
    }

    #[component]
    fn BrowserHarness() -> impl IntoElement {
        let mut registry = PluginRegistry::new();
        registry.install(&BrowserPlugin::new()).unwrap();
        let provider = registry.provider(BROWSER_KIND).unwrap();
        let id = BrowserTabId::new();
        provider.instantiate(tab::resource(&id), host()).mount()
    }

    #[test]
    fn the_browser_panel_mounts_in_a_core_harness() {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.0), Points(700.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<BrowserHarness>(|| ()));
        core.commit().unwrap();
    }

    #[component]
    fn WebViewBrowserHarness() -> impl IntoElement {
        use nsh_core::prelude::*;
        provide_context(crate::view::TestWebViewAvailable);
        let visible = signal(false);
        let mut host = workspace_host();
        host.snapshot.visible = computed(move || visible.get());
        let mut registry = PluginRegistry::new();
        registry.install(&BrowserPlugin::new()).unwrap();
        let provider = registry.provider(BROWSER_KIND).unwrap();
        view()
            .child(
                view()
                    .test_id("toggle-visible")
                    .on_press(move || visible.update(|v| *v = !*v)),
            )
            .child(
                provider
                    .instantiate(tab::resource(&BrowserTabId::new()), host)
                    .mount(),
            )
    }

    #[component]
    fn BrowserWorkspaceHarness() -> impl IntoElement {
        let mut registry = PluginRegistry::new();
        registry.install(&BrowserPlugin::new()).unwrap();
        let provider = registry.provider(BROWSER_KIND).unwrap();
        let id = BrowserTabId::new();
        provider
            .instantiate(tab::resource(&id), workspace_host())
            .mount()
    }

    fn workspace_host() -> HostBridge {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let ws_json = serde_json::to_string(&workspace).unwrap();
        let mut snap = snapshot();
        snap.workspace_id = computed(move || Some(ws_json.clone()));
        HostBridge::new(snap, HostDependencies::new(Rc::new(|_| {})))
    }

    fn mounted_view_kinds<T: nsh_core::element::Component<Props = ()>>() -> Vec<nsh_core::ViewKind>
    where
        T::Event: 'static,
    {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.0), Points(700.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<T>(|| ()));
        let mut kinds = Vec::new();
        while let Some(batch) = core.commit() {
            for item in batch.items {
                if let nsh_core::MountItem::Create { kind, .. } = item {
                    kinds.push(kind);
                }
            }
        }
        kinds
    }

    #[test]
    fn webview_mounts_once_on_first_display_and_survives_tab_switches() {
        use nsh_core::{MountItem, ViewKind};
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.0), Points(700.0)),
        );
        core.set_components(nsh_base::registry());
        let mut toggle = None;
        core.mount_root(&Root::new::<WebViewBrowserHarness>(|| ()));
        let mut native = None;
        for selected in [false, true, false, true] {
            if let Some(id) = toggle {
                assert!(core.component_event(
                    id,
                    nsh_core::EventKind::Press,
                    &nsh_core::EventPayload::None
                ));
                core.run_component_tasks();
            }
            while let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::Create {
                            kind: ViewKind::Native,
                            id,
                            ..
                        } => {
                            assert!(selected);
                            assert!(native.replace(id).is_none(), "page was recreated");
                        }
                        MountItem::Create {
                            kind: ViewKind::WebView,
                            ..
                        } => panic!("unexpected built-in NSH WebView"),
                        MountItem::ViewProps { id, props }
                            if props.test_id.as_deref() == Some("toggle-visible") =>
                        {
                            toggle = Some(id)
                        }
                        MountItem::Delete { id } => assert_ne!(native, Some(id)),
                        _ => {}
                    }
                }
            }
            if selected {
                assert!(native.is_some());
            }
        }
    }

    #[test]
    fn browser_without_native_webview_never_mounts_builtin_web_view() {
        let kinds = mounted_view_kinds::<BrowserWorkspaceHarness>();
        assert!(
            !kinds.contains(&nsh_core::ViewKind::WebView),
            "kinds: {kinds:?}"
        );
        if !crate::engine::available() {
            assert!(
                !kinds.contains(&nsh_core::ViewKind::Native),
                "kinds: {kinds:?}"
            );
        }
    }

    #[component]
    fn BrowserHeaderDeferredHarness() -> impl IntoElement {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let ws_json = serde_json::to_string(&workspace).unwrap();
        let mut snap = snapshot();
        snap.workspace_id = computed(move || Some(ws_json.clone()));
        let host = HostBridge::new(snap, HostDependencies::new(Rc::new(|_| {})));

        let mut registry = PluginRegistry::new();
        registry.install(&BrowserPlugin::new()).unwrap();
        let provider = registry.provider(BROWSER_KIND).unwrap();
        let id = BrowserTabId::new();
        let instance = provider.instantiate(tab::resource(&id), host);
        assert!(instance.header_leading().is_none());
        assert!(instance.header_badge().is_none());
        nsh_core::prelude::view()
    }

    #[test]
    fn browser_instance_defers_header_chrome_to_tsx() {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.0), Points(700.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<BrowserHeaderDeferredHarness>(|| ()));
        while core.commit().is_some() {}
    }

    #[component]
    fn LinksModalHarness() -> impl IntoElement {
        let mut snap = snapshot();
        let workspace = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let ws_json = serde_json::to_string(&workspace).unwrap();
        let epoch = nsh_core::prelude::signal(4_u64);
        let connected = nsh_core::prelude::signal(true);
        snap.workspace_id = computed(move || Some(ws_json.clone()));
        snap.connection_epoch = computed(move || epoch.get());
        snap.connected = computed(move || connected.get());

        let mut registry = PluginRegistry::new();
        registry.install(&BrowserPlugin::new()).unwrap();
        let provider = registry.provider(BROWSER_KIND).unwrap();
        let deps = HostDependencies::new(Rc::new(|_| {}));
        let host = HostBridge::new(snap, deps);

        let modal = provider
            .mount_shell_overlay(host)
            .expect("browser shell overlay");
        let installed = nsh_core::prelude::use_context::<Links>();
        assert!(installed.is_some());
        modal
    }

    #[test]
    fn links_modal_installs_context_and_tracks_live_scope() {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.0), Points(700.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<LinksModalHarness>(|| ()));
        core.commit().unwrap();
    }

    #[test]
    fn frame_ready_registers_browser_links_rpc_on_router() {
        use morino_ui_surface::{
            frame::{FrameServices, FrameState},
            plugin::RpcRouter,
        };

        #[component]
        fn FrameReadyHarness() -> impl IntoElement {
            let mut registry = PluginRegistry::new();
            registry.install(&BrowserPlugin::new()).unwrap();
            let router = RpcRouter::new();
            let services = FrameServices::default();
            services.services.register(Rc::new(router.clone()));
            services
                .services
                .register(Rc::new(WorkspaceRequestLane::new(|_| None)));
            let frame = FrameState::new(registry, snapshot(), services, [0.0, 0.0, 900.0, 700.0]);
            assert!(router.has_call("browser.links"));
            assert_eq!(frame.mount_shell_overlays().len(), 1);
            nsh_core::prelude::view()
        }

        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.0), Points(700.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<FrameReadyHarness>(|| ()));
        core.commit().unwrap();
    }

    #[test]
    fn browser_restores_saved_url_title_and_icon_and_rejects_unsafe_values() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();

        let workspace = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let ws_json = serde_json::to_string(&workspace).unwrap();
        let mut snap = snapshot();
        snap.workspace_id = computed(move || Some(ws_json.clone()));
        let saved_json = serde_json::json!({
            "url": "https://example.com/docs",
            "title": "Example Docs",
            "icon": "https://example.com/icon.png",
        })
        .to_string();
        let host = HostBridge::new(snap.clone(), HostDependencies::new(Rc::new(|_| {})))
            .with_saved_label(Some(saved_json));

        let mut registry = PluginRegistry::new();
        let plugin = BrowserPlugin::new();
        registry.install(&plugin).unwrap();
        let provider = registry.provider(BROWSER_KIND).unwrap();
        let id = BrowserTabId::new();
        let resource = tab::resource(&id);
        let instance = provider.instantiate(resource.clone(), host);
        let presentation = instance.tab_presentation().expect("browser tab");
        assert_eq!(presentation.title.get(), "Example Docs");
        assert_eq!(
            super::shared_state(&plugin.state)
                .url(&workspace, &id)
                .as_ref()
                .map(|url| url.as_str()),
            Some("https://example.com/docs")
        );
        assert_eq!(
            super::shared_state(&plugin.state).favicons(&workspace, &id),
            vec!["https://example.com/icon.png".to_owned()]
        );
        let seeded = crate::hybrid::BrowserBackend::state(resource.to_string())
            .expect("restored state should seed BrowserBackend");
        assert_eq!(seeded.url, "https://example.com/docs");
        assert_eq!(seeded.title, "Example Docs");
        let saved = instance.persisted_label().expect("persisted label");
        let decoded = super::decode_saved_browser_tab(&saved).unwrap();
        assert_eq!(decoded.url.as_str(), "https://example.com/docs");
        assert_eq!(decoded.title.as_deref(), Some("Example Docs"));
        assert_eq!(decoded.icon.as_deref(), Some("https://example.com/icon.png"));
        instance.begin_close().unwrap();

        // Bare legacy URLs remain restorable, while unsafe URLs are rejected.
        let bare_host = HostBridge::new(snap.clone(), HostDependencies::new(Rc::new(|_| {})))
            .with_saved_label(Some("https://www.morino.app/guide".to_owned()));
        let bare_id = BrowserTabId::new();
        let bare_instance = provider.instantiate(tab::resource(&bare_id), bare_host);
        assert_eq!(
            bare_instance.tab_presentation().unwrap().title.get(),
            "morino.app"
        );
        bare_instance.begin_close().unwrap();

        for unsafe_saved in [
            "javascript:alert(1)",
            "https://user:pass@example.com/",
            r#"{"url":"javascript:alert(1)","title":"Bad"}"#,
        ] {
            let bad_host = HostBridge::new(snap.clone(), HostDependencies::new(Rc::new(|_| {})))
                .with_saved_label(Some(unsafe_saved.to_owned()));
            let bad_id = BrowserTabId::new();
            let bad_instance = provider.instantiate(tab::resource(&bad_id), bad_host);
            assert_eq!(bad_instance.persisted_label(), None);
            assert_eq!(
                super::shared_state(&plugin.state).url(&workspace, &bad_id),
                None
            );
        }

        // Oversized data URLs are omitted from persisted_label without dropping url/title.
        let big_icon = format!("data:image/png;base64,{}", "A".repeat(1024));
        let encoded = super::encode_saved_browser_tab(
            &morino_domain::workspace::BrowserUrl::parse("https://example.com").unwrap(),
            Some("Big Icon"),
            Some(&big_icon),
        )
        .expect("oversized icon should be dropped gracefully");
        let parsed = super::decode_saved_browser_tab(&encoded).unwrap();
        assert_eq!(parsed.url.as_str(), "https://example.com/");
        assert_eq!(parsed.title.as_deref(), Some("Big Icon"));
        assert_eq!(parsed.icon, None);
    }
}
