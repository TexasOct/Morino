//! Source-level guardrails for the surface migration.
//!
//! These checks intentionally describe the current destructive boundary. The
//! client composes `ui/surface`; feature crates own their providers, while the
//! old window/plugin composition tree is not part of the client source graph.

use std::path::Path;

#[path = "architecture/business_boundary.rs"]
mod business_boundary;
#[path = "architecture/client_boundaries.rs"]
mod client_boundaries;
#[path = "architecture/rust_layout.rs"]
mod rust_layout;
#[path = "architecture/scanner.rs"]
mod scanner;
#[path = "architecture/workspace_graph.rs"]
mod workspace_graph;

use scanner::{client_root, code_only, member_path, source, workspace_root};

fn production_source(root: &Path) -> String {
    rust_layout::mask_test_items(&source(root))
}

#[test]
fn client_mounts_the_surface_frame_through_app_host() {
    let app = production_source(&client_root().join("src/nsh/app.rs"));
    let host = production_source(&client_root().join("src/nsh/app_host.rs"));
    assert!(app.contains("AppHost"));
    assert!(app.contains("WorkspaceFrame") || host.contains("WorkspaceFrame"));
    assert!(host.contains("PluginRegistry"));
    assert!(host.contains("into_frame_with_layout"));
    assert!(host.contains("FrameLayoutDocument"));
    let client_store = source(&client_root().join("src/persistence/layout.rs"));
    assert!(client_store.contains("FrameLayoutDocument"));
    assert!(client_store.contains("FrameLayoutDocument::from_json"));
    for retired in [
        "ViewState",
        "PaneItem",
        "BUILT_INS",
        "WindowCloseKind",
        "FILES_DRAWER",
        "GIT_DRAWER",
        "octarium_ui_window",
        "octarium_ui_plugin",
    ] {
        assert!(
            !code_only(&app).contains(retired),
            "client root still names {retired}"
        );
        assert!(
            !code_only(&host).contains(retired),
            "AppHost still names {retired}"
        );
    }
}

#[test]
fn client_has_no_legacy_composition_modules() {
    let root = client_root().join("src/nsh");
    for retired in ["plugins.rs", "ui.rs", "window.rs"] {
        assert!(
            !root.join(retired).exists(),
            "retired module remains: {retired}"
        );
    }
    for retired in ["app", "ui", "window"] {
        assert!(
            !root.join(retired).exists(),
            "retired module tree remains: {retired}"
        );
    }
}

#[test]
fn client_depends_on_surface_without_legacy_plugin_edges() {
    let manifest = source(&client_root().join("Cargo.toml"));
    assert!(manifest.contains("octarium-ui-surface"));
    let production = manifest
        .split("[dev-dependencies]")
        .next()
        .unwrap_or_default();
    for retired in [
        "octarium-ui-plugin.workspace",
        "octarium-ui-plugin-wire.workspace",
        "octarium-ui-window.workspace",
    ] {
        assert!(
            !production.contains(retired),
            "client still has legacy edge {retired}"
        );
    }
}

#[test]
fn feature_crates_depend_on_surface_contract() {
    for feature in [
        "files", "git", "sessions", "terminal", "settings", "browser",
    ] {
        let manifest = source(&member_path(&format!("octarium-ui-{feature}")).join("Cargo.toml"));
        assert!(
            manifest.contains("octarium-ui-surface"),
            "ui/{feature} must depend on the surface contract"
        );
        for legacy in [
            "octarium-ui-window",
            "octarium-ui-plugin",
            "octarium-ui-plugin-wire",
        ] {
            assert!(
                !manifest.contains(legacy),
                "ui/{feature} still depends on {legacy}"
            );
        }
    }
}

#[test]
fn surface_kernel_owns_plugin_frame_and_v2_persistence_modules() {
    let surface = workspace_root().join("ui/surface/src");
    for path in [
        "plugin.rs",
        "plugin/bridge.rs",
        "plugin/registry.rs",
        "plugin/trait.rs",
        "plugin/resource.rs",
        "frame.rs",
        "frame/close.rs",
        "frame/state.rs",
        "frame/retained_layer.rs",
        "frame/drawer.rs",
        "frame/persistence.rs",
    ] {
        assert!(
            surface.join(path).is_file(),
            "missing surface module {path}"
        );
    }
    assert!(!surface.join("window.rs").exists());
    assert!(!surface.join("window").exists());
    let persistence = source(&surface.join("frame/persistence.rs"));
    assert!(persistence.contains("SCHEMA_VERSION") || persistence.contains("schema: 2"));
}

#[test]
fn app_host_is_the_only_client_feature_catalog() {
    let root = client_root().join("src");
    let app_host = code_only(&source(&root.join("nsh/app_host.rs")));
    for file in scanner::rust_files(&root) {
        if file.ends_with("app_host.rs") || scanner::is_test_module_file(&file) {
            continue;
        }
        let text = code_only(&rust_layout::mask_test_items(&source(&file)));
        assert!(
            !text.contains("PluginRegistry::new") || file.ends_with("app_host.rs"),
            "{} constructs a second plugin catalog",
            file.display()
        );
    }
    assert!(app_host.contains("install_plugins"));
}

#[test]
fn retired_legacy_ui_crates_are_removed() {
    let ui = workspace_root().join("ui");
    for retired in ["window", "plugin", "plugin-wire"] {
        assert!(
            !ui.join(retired).exists(),
            "retired crate directory remains: ui/{retired}"
        );
    }
}

#[test]
fn ui_core_stays_nsh_and_surface_free() {
    let manifest = source(&workspace_root().join("ui/core/Cargo.toml"));
    let production = manifest
        .split("[dev-dependencies]")
        .next()
        .unwrap_or_default();
    for forbidden in ["nsh-", "octarium-ui-surface", "octarium-ui-kit"] {
        assert!(
            !production.contains(forbidden),
            "ui/core must remain headless and NSH/UI-free, found {forbidden}"
        );
    }
}

#[test]
fn ui_terminal_stays_decoupled_from_ui_text() {
    let manifest = source(&member_path("octarium-ui-terminal").join("Cargo.toml"));
    assert!(
        !manifest.contains("octarium-ui-text"),
        "ui/terminal must consume file_links from octarium-ui-kit without depending on octarium-ui-text"
    );
}
