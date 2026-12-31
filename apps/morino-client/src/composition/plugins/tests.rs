use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use morino_i18n::I18n;
use morino_plugin_sdk::RustPanelDescriptor;
use morino_ui_browser::BROWSER_KIND;
use morino_ui_core::ipc::request::WorkspaceRequestLane;
use morino_ui_files::surface::{FILE_KIND, FILES_DRAWER_KIND};
use morino_ui_git::surface::{GIT_DRAWER_KIND, GIT_KIND};
use morino_ui_sessions::surface::{SESSION_KIND, SUBAGENT_KIND};
use morino_ui_settings::{surface::SettingsPlugin, view::panel::SettingsPanel};
use morino_ui_surface::{
    frame::FrameState,
    plugin::{HostSnapshot, RpcRouter},
};
use morino_ui_terminal::surface::TERMINAL_KIND;
use nsh_core::{ApproxTextEngine, Core, Points, Size, element::Root, prelude::*};

use super::*;

#[test]
fn generated_manifest_table_covers_all_seven_builtin_plugins() {
    let entries = builtin_client_manifests();
    assert_eq!(entries.len(), 7);
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.manifest.kind == ClientPluginKind::Hybrid)
            .count(),
        5
    );
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.manifest.kind == ClientPluginKind::Rust)
            .count(),
        1
    );
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.manifest.kind == ClientPluginKind::Tsx)
            .count(),
        1
    );
    assert_eq!(entries.iter().filter(|e| e.backend.is_some()).count(), 6);
    assert_eq!(
        entries
            .iter()
            .filter(|e| e.surface_install.is_some())
            .count(),
        5
    );
}

#[test]
fn backend_plugins_keep_pure_rust_and_hybrid_entries_distinct() {
    let mut registry = RustPluginRegistry::default();
    install_builtin_backends(&mut registry);
    let backends = registry.backends();
    assert_eq!(backends.len(), 6);

    let rust_demo = backends
        .iter()
        .find(|backend| backend.id == "rust-demo")
        .expect("rust-demo backend");
    assert!(rust_demo.pure_rust);
    assert!(!rust_demo.panels.is_empty());

    for id in ["sessions", "files", "git", "terminal", "browser"] {
        let backend = backends
            .iter()
            .find(|backend| backend.id == id)
            .unwrap_or_else(|| panic!("missing {id} backend"));
        assert!(!backend.pure_rust, "{id} must be a hybrid plugin");
        assert!(
            backend.panels.is_empty() && backend.commands.is_empty(),
            "{id} UI manifest must live in TSX"
        );
    }
}

#[test]
fn backend_manifest_validation_rejects_drift() {
    let rust_demo = builtin_client_manifests()
        .iter()
        .find(|e| e.manifest.id == "rust-demo")
        .expect("rust-demo manifest")
        .manifest;
    let bad_pure_flag = RustBackendDescriptor {
        id: "rust-demo".to_owned(),
        name: "Rust Demo".to_owned(),
        pure_rust: false,
        capabilities: rust_demo
            .capabilities
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        panels: vec![],
        commands: vec![],
    };
    assert!(validate_backend_against_manifest(rust_demo, &bad_pure_flag).is_err());

    let missing_cap = RustBackendDescriptor {
        id: "rust-demo".to_owned(),
        name: "Rust Demo".to_owned(),
        pure_rust: true,
        capabilities: vec![],
        panels: vec![],
        commands: vec![],
    };
    assert!(validate_backend_against_manifest(rust_demo, &missing_cap).is_err());

    let wrong_panel = RustBackendDescriptor {
        id: "rust-demo".to_owned(),
        name: "Rust Demo".to_owned(),
        pure_rust: true,
        capabilities: rust_demo
            .capabilities
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        panels: vec![RustPanelDescriptor {
            kind: "rust-demo".to_owned(),
            title: "Wrong".to_owned(),
            icon: "globe".to_owned(),
            slot: "tiling".to_owned(),
            mount_mode: "inline".to_owned(),
            primary_candidate: false,
            singleton: true,
            requires_backend: true,
            occludes_native: false,
            header_divider: "hairline".to_owned(),
            persisted: true,
        }],
        commands: vec![],
    };
    assert!(validate_backend_against_manifest(rust_demo, &wrong_panel).is_err());
}

#[test]
fn surface_manifest_validation_rejects_missing_provider() {
    let sessions = builtin_client_manifests()
        .iter()
        .find(|e| e.manifest.id == "sessions")
        .expect("sessions manifest")
        .manifest;
    let empty = PluginRegistry::new();
    assert!(validate_surface_against_manifest(sessions, &empty).is_err());
}

thread_local! {
    static VERIFIED: Cell<bool> = const { Cell::new(false) };
}

#[component]
fn PluginProbe() -> impl IntoElement {
    let settings = SettingsPanel::new(Err("offline".into()));
    let mut backends = RustPluginRegistry::default();
    let mut registry = PluginRegistry::new();
    let services = FrameServices::default();
    let router = RpcRouter::new();
    services.services.register(Rc::new(router.clone()));
    services
        .services
        .register(Rc::new(WorkspaceRequestLane::new(|_| None)));

    registry
        .install(&SettingsPlugin::new(settings))
        .expect("core settings plugin");
    let mut install_ctx = ClientPluginInstall {
        backends: &mut backends,
        surface: &mut registry,
        services: &services,
    };
    install_builtin_client_plugins(&mut install_ctx);

    assert_eq!(backends.backends().len(), 6);
    assert_eq!(registry.plugin_count(), 6);
    for kind in [
        TERMINAL_KIND,
        FILE_KIND,
        FILES_DRAWER_KIND,
        GIT_KIND,
        GIT_DRAWER_KIND,
        BROWSER_KIND,
        SESSION_KIND,
        SUBAGENT_KIND,
        morino_ui_settings::surface::SETTINGS_KIND,
    ] {
        assert!(
            registry.provider(kind).is_some(),
            "missing provider for {kind}"
        );
    }
    assert!(
        registry
            .provider(morino_ui_sessions::surface::SUBAGENTS_DRAWER_KIND)
            .is_none(),
        "subagents drawer must not be registered"
    );

    let drawer_ids: Vec<&'static str> =
        registry.drawers().into_iter().map(|spec| spec.id).collect();
    for drawer in [FILES_DRAWER_KIND, GIT_DRAWER_KIND] {
        assert!(
            drawer_ids.contains(&drawer),
            "missing right drawer {drawer} in {drawer_ids:?}"
        );
    }
    assert!(
        !drawer_ids.contains(&morino_ui_sessions::surface::SUBAGENTS_DRAWER_KIND),
        "subagents right drawer must stay unregistered"
    );

    let workers = services.workers.borrow();
    for worker in [
        "morino.sessions",
        "morino.terminal",
        "morino.files",
        "morino.git",
    ] {
        assert!(workers.contains(worker), "missing worker {worker}");
    }
    drop(workers);

    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    )
    .read_only();
    let frame = FrameState::new(
        registry,
        HostSnapshot::new(copy),
        services.clone(),
        [0.0, 0.0, 800.0, 600.0],
    );

    assert!(
        services
            .services
            .contains::<morino_ui_surface::plugin::ClientPreferencesService>()
    );
    assert!(
        services
            .services
            .contains::<morino_ui_kit::file_links::FileOpenHost>()
    );
    assert!(
        services
            .services
            .contains::<morino_ui_text::markdown::ImageSourceHost>()
    );
    assert!(router.has_call("browser.links"));
    // Files + Browser; Sessions rename overlay moved to TSX `renderShellOverlay`.
    assert_eq!(frame.mount_shell_overlays().len(), 2);
    assert!(
        frame
            .registry()
            .descriptor(morino_ui_settings::surface::SETTINGS_KIND)
            .expect("settings descriptor")
            .occludes_native
    );

    VERIFIED.with(|verified| verified.set(true));
    view()
}

#[test]
fn install_builtin_client_plugins_registers_all_support_and_workers() {
    VERIFIED.with(|verified| verified.set(false));
    let size = Size::new(Points(800.0), Points(600.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.mount_root(&Root::new::<PluginProbe>(|| ()));
    let _ = core.commit();
    assert!(
        VERIFIED.with(Cell::get),
        "PluginProbe component did not mount"
    );
}
