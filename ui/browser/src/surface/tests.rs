use std::{cell::RefCell, rc::Rc};

use nsh_core::{
    ApproxTextEngine, Core,
    element::{Root, reactive::Runtime},
    prelude::{IntoElement, Points, ReadSignal, SignalEquals, component, computed, signal_with},
};
use octarium_domain::{settings::locale::SupportedLocale, workspace::BrowserTabId};
use octarium_i18n::I18n;
use octarium_ui_surface::{
    frame::close::CloseKind,
    plugin::{
        FontTokens, HostBridge, HostDependencies, HostSnapshot, MountMode, PluginRegistry,
        SurfaceSlot,
    },
};

use super::{BROWSER_KIND, BrowserPlugin};
use crate::tab;

fn snapshot() -> HostSnapshot {
    let locale: ReadSignal<Rc<RefCell<I18n>>> = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::default()))),
        SignalEquals::Never,
    )
    .read_only();
    HostSnapshot {
        compact: computed(|| false),
        connected: computed(|| true),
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
        workspace_id: computed(|| Some("workspace".to_owned())),
        locale,
        font_tokens: computed(FontTokens::default),
    }
}

fn host() -> HostBridge {
    HostBridge::new(snapshot(), HostDependencies::new(Rc::new(|_| {})))
}

#[test]
fn the_browser_plugin_registers_one_inline_panel() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();

    let mut registry = PluginRegistry::new();
    registry.install(&BrowserPlugin::new()).unwrap();
    let descriptor = registry.descriptor(BROWSER_KIND).unwrap();
    assert_eq!(descriptor.slot, SurfaceSlot::Tiling);
    assert_eq!(descriptor.mount_mode, MountMode::Inline);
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
fn LinksModalHarness() -> impl IntoElement {
    let mut snap = snapshot();
    let workspace = octarium_api::WorkspaceKey {
        backend: octarium_api::BackendId::parse("backend").unwrap(),
        workspace: octarium_domain::workspace::WorkspaceId::new(),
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
    let installed = nsh_core::prelude::use_context::<crate::view::links::Links>();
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
    use octarium_ui_surface::{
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
        services.services.register(Rc::new(
            octarium_ui_core::ipc::request::WorkspaceRequestLane::new(|_| None),
        ));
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
