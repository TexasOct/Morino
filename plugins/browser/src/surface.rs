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
use morino_domain::workspace::BrowserTabId;
use morino_i18n::message::{MessageId, UiText};
use morino_ui_core::ipc::request::WorkspaceRequestLane;
use morino_ui_kit::design::FeedbackLevel;
use morino_ui_surface::{
    frame::close::{CloseJob, CloseKind},
    plugin::{
        AddMenuEntry, AddMenuIcon, AddMenuSection, HostBridge, HostCommand, MorinoPlugin,
        MountMode, PanelDescriptor, PanelInstance, PanelProvider, PendingRpc, PlacementHint,
        PluginRegistry, ResourceKey, RpcError, RpcRouter, SurfaceSlot, TabPresentation,
    },
};
use nsh_core::prelude::{AnyElement, IntoElement, Memo, computed, provide_context, use_context};
use serde_json::Value;

use crate::{
    tab::{self, TabCopy},
    view::{BrowserFeedback, browser::BrowserChrome, links},
    window::{BrowserApi, BrowserScope, BrowserWindowState},
};

/// The panel kind.
pub const BROWSER_KIND: &str = tab::KIND;

/// Installs the Browser panel. The plugin owns its URL table.
#[derive(Default)]
pub struct BrowserPlugin {
    state: Rc<RefCell<Option<BrowserWindowState>>>,
}

impl BrowserPlugin {
    pub fn new() -> Self {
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
            .with_icon("globe")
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

    fn invoke_add_menu(&self, id: &'static str, placement: PlacementHint, host: HostBridge) {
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
        let id = tab::tab_id(&resource).unwrap_or_default();
        let state = shared_state(&self.state);
        let workspace = live_workspace(&host);
        let feedback_host = host.clone();
        let feedback: Rc<dyn Fn(UiText, FeedbackLevel)> = Rc::new(move |message, level| {
            feedback_host.dispatch(HostCommand::ShowToast { message, level });
        });
        let api = browser_api(state.clone(), &host);

        let copy: TabCopy = host.snapshot.locale;
        let title_state = state.clone();
        let title_workspace = workspace.clone();
        let title_id = id.clone();
        let title: Memo<String> = computed(move || {
            if let Some(ws) = &title_workspace
                && let Some(page_title) = title_state
                    .titles
                    .with(|titles| titles.get(&(ws.clone(), title_id.clone())).cloned())
                && !page_title.trim().is_empty()
            {
                return page_title;
            }
            tab::title(copy)
        });
        let chrome = BrowserChrome::new(api, id.clone(), copy, host.snapshot.focused, feedback);
        Box::new(BrowserInstance {
            id,
            chrome,
            workspace,
            state,
            title,
            dirty: computed(|| false),
        })
    }
}

struct BrowserInstance {
    id: BrowserTabId,
    chrome: BrowserChrome,
    workspace: Option<WorkspaceKey>,
    state: BrowserWindowState,
    title: Memo<String>,
    dirty: Memo<bool>,
}

impl PanelInstance for BrowserInstance {
    fn mount(&self) -> AnyElement {
        // The shell owns the links modal and installs its context; a body
        // mounted outside that shell simply has no links trigger.
        let _ = use_context::<links::Links>();
        self.chrome.mount_body()
    }

    fn header_leading(&self) -> Option<AnyElement> {
        Some(self.chrome.header_leading())
    }

    fn header_badge(&self) -> Option<AnyElement> {
        Some(self.chrome.header_badge())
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
            self.state.remove_title(workspace, &self.id);
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::HashSet, rc::Rc};

    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::{
        settings::locale::SupportedLocale,
        workspace::{BrowserTabId, WorkspaceId},
    };
    use morino_i18n::I18n;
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
        state.set_url(
            ws.clone(),
            id.clone(),
            morino_domain::workspace::BrowserUrl::parse("https://example.com").unwrap(),
        );
        state.set_title(ws.clone(), id.clone(), "Example Docs".to_owned());
        assert_eq!(instance.persisted_label(), None);
        assert_eq!(presentation.title.get(), "Example Docs");
        assert_eq!(
            state.url(&ws, &id),
            morino_domain::workspace::BrowserUrl::parse("https://example.com")
        );

        instance.begin_close().unwrap();
        assert_eq!(state.url(&ws, &id), None);
        assert_eq!(presentation.title.get(), default_title);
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
    fn BrowserHeaderHarness() -> impl IntoElement {
        use nsh_core::element::ParentElement;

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
        let leading = instance.header_leading().expect("browser header leading");
        let badge = instance.header_badge().expect("browser header badge");
        let body = instance.mount();
        nsh_core::prelude::view()
            .child(leading)
            .child(badge)
            .child(body)
    }

    #[test]
    fn browser_header_hosts_controls_and_omits_body_toolbar_on_desktop() {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(900.0), Points(700.0)),
        );
        let env = nsh_core::element::Environment {
            os: nsh_core::platform::Os::MacOs,
            idiom: nsh_core::platform::Idiom::Desktop,
            ..Default::default()
        };
        core.set_environment(env);
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<BrowserHeaderHarness>(|| ()));
        let mut test_ids = HashSet::new();
        while let Some(batch) = core.commit() {
            for item in batch.items {
                if let nsh_core::MountItem::ViewProps { props, .. } = item
                    && let Some(id) = props.test_id
                {
                    test_ids.insert(id.to_string());
                }
            }
        }
        assert!(
            test_ids.contains("browser-header-leading"),
            "expected browser-header-leading, got test_ids: {test_ids:?}"
        );
        assert!(
            test_ids.contains("browser-header-address"),
            "expected browser-header-address, got test_ids: {test_ids:?}"
        );
        assert!(
            !test_ids.contains("browser-body-toolbar"),
            "body toolbar should be omitted on desktop header mode, got test_ids: {test_ids:?}"
        );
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
    fn private_browser_ignores_legacy_saved_url() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();

        let workspace = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let ws_json = serde_json::to_string(&workspace).unwrap();
        let mut snap = snapshot();
        snap.workspace_id = computed(move || Some(ws_json.clone()));
        let saved_url = "https://example.com/docs";
        let host = HostBridge::new(snap, HostDependencies::new(Rc::new(|_| {})))
            .with_saved_label(Some(saved_url.to_owned()));

        let mut registry = PluginRegistry::new();
        let plugin = BrowserPlugin::new();
        registry.install(&plugin).unwrap();
        let provider = registry.provider(BROWSER_KIND).unwrap();
        let id = BrowserTabId::new();
        let instance = provider.instantiate(tab::resource(&id), host);
        assert_eq!(instance.persisted_label(), None);
        assert_eq!(
            super::shared_state(&plugin.state).url(&workspace, &id),
            None
        );
    }
}
