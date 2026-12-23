//! Business-boundary ratchets for the client and the surface kernel.
//!
//! The target is a plugin-agnostic host: no client-side `*SurfacePort`, no
//! business `*Model` trait implementation outside the one tracked migration
//! site, and no feature view in the future `AppHost`.

use std::path::{Path, PathBuf};

use super::scanner::{client_root, code_only, masked_source, member_path, source};

fn rust_files(root: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

fn is_test(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.contains("/tests/")
        || path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with("tests.rs"))
}

/// The business model names the client must not implement itself.
const BUSINESS_MODELS: &[&str] = &[
    "FilesModel",
    "GitModel",
    "ComposerModel",
    "SubagentsModel",
    "SessionModel",
];

#[test]
fn the_client_names_no_business_surface_port() {
    let mut files = Vec::new();
    rust_files(&client_root().join("src"), &mut files);
    assert!(!files.is_empty(), "the client source must be scanned");
    for path in files {
        let code = code_only(&source(&path));
        for word in code.split(|c: char| !c.is_alphanumeric() && c != '_') {
            assert!(
                !word.ends_with("SurfacePort"),
                "{} names the business port {word}",
                path.display()
            );
        }
    }
}

#[test]
fn the_app_host_stays_plugin_agnostic() {
    let path = client_root().join("src/nsh/app_host.rs");
    if !path.exists() {
        return;
    }
    let code = code_only(&source(&path));
    for forbidden in [
        "FilesView",
        "GitView",
        "SubagentsView",
        "SessionRow",
        "FilesModel",
        "GitModel",
        "ComposerModel",
        "SurfacePort",
    ] {
        assert!(
            !code.contains(forbidden),
            "AppHost names the plugin-owned {forbidden}"
        );
    }
}

#[test]
fn the_client_model_trait_coupling_is_a_ratchet() {
    let mut files = Vec::new();
    rust_files(&client_root().join("src"), &mut files);
    let mut found = Vec::new();
    for path in files {
        if is_test(&path) {
            continue;
        }
        let code = code_only(&source(&path));
        if BUSINESS_MODELS.iter().any(|name| code.contains(name)) {
            found.push(
                path.strip_prefix(client_root())
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    assert!(found.is_empty(), "plugin models in client code: {found:?}");
}

#[test]
fn app_host_names_no_feature_plugin_crates() {
    let code = code_only(&source(&client_root().join("src/nsh/app_host.rs")));
    for forbidden in [
        "octarium_ui_files",
        "octarium_ui_terminal",
        "octarium_ui_git",
        "octarium_ui_browser",
        "octarium_ui_sessions",
        "post_frame",
    ] {
        assert!(
            !code.contains(forbidden),
            "app_host.rs must remain feature-plugin agnostic, found {forbidden}"
        );
    }
}

#[test]
fn client_nsh_app_does_not_reach_into_terminal_or_files() {
    let raw = source(&client_root().join("src/nsh/app.rs"));
    let production = raw.split("#[cfg(test)]").next().unwrap_or_default();
    let code = code_only(production);
    for forbidden in ["octarium_ui_terminal", "octarium_ui_files"] {
        assert!(
            !code.contains(forbidden),
            "nsh/app.rs must not bypass Surface contracts via {forbidden}"
        );
    }
}

#[test]
fn terminal_plugin_does_not_hardcode_file_panel_kind() {
    let code = masked_source(
        &source(&member_path("octarium-ui-terminal").join("src/surface.rs")),
        false,
    );
    assert!(
        !code.contains("\"file\""),
        "ui/terminal surface plugin must delegate file opening via FileOpenHost rather than hardcoding \"file\""
    );
}

#[test]
fn daemon_bridge_stays_business_agnostic() {
    let raw = source(&client_root().join("src/composition/daemon_bridge.rs"));
    let code = code_only(&raw);
    for forbidden in [
        "octarium_ui_browser",
        "octarium_ui_git",
        "octarium_ui_files",
        "octarium_ui_terminal",
        "octarium_ui_sessions",
        "octarium_ui_settings",
        "\"browser.links\"",
    ] {
        assert!(
            !code.contains(forbidden),
            "composition/daemon_bridge.rs must remain business-agnostic, found {forbidden}"
        );
    }
}

#[test]
fn composition_plugins_only_installs_plugins() {
    let raw = source(&client_root().join("src/composition/plugins.rs"));
    let prod = raw.split("#[cfg(test)]").next().unwrap_or_default();
    let code = code_only(prod);
    for forbidden in [
        "TerminalFontService",
        "FileFontService",
        "BrowserStateService",
        "FontTarget",
    ] {
        assert!(
            !code.contains(forbidden),
            "composition/plugins.rs must only install plugins and workers, found {forbidden}"
        );
    }
}

#[test]
fn shell_and_sidebar_stay_feature_crate_agnostic() {
    let mut files = vec![
        client_root().join("src/nsh/shell.rs"),
        client_root().join("src/nsh/sidebar.rs"),
    ];
    rust_files(&client_root().join("src/nsh/shell"), &mut files);
    rust_files(&client_root().join("src/nsh/sidebar"), &mut files);
    for path in files {
        if is_test(&path) {
            continue;
        }
        let raw = source(&path);
        let prod = raw.split("#[cfg(test)]").next().unwrap_or_default();
        let code = code_only(prod);
        for forbidden in [
            "octarium_ui_git",
            "octarium_ui_browser",
            "octarium_ui_files",
            "octarium_ui_terminal",
        ] {
            assert!(
                !code.contains(forbidden),
                "{} must consume neutral Surface contracts instead of {forbidden}",
                path.display()
            );
        }
    }
    let overlays = source(&client_root().join("src/nsh/shell/overlays.rs"));
    let overlays_prod = overlays.split("#[cfg(test)]").next().unwrap_or_default();
    assert!(
        !code_only(overlays_prod).contains("octarium_ui_settings"),
        "nsh/shell/overlays.rs must query PanelDescriptor::occludes_native via FrameState::main_page_occludes_native"
    );
}

#[test]
fn browser_runtime_and_navigation_stay_in_the_plugin() {
    let root = client_root().join("src");
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    assert!(!files.is_empty());
    for path in files.into_iter().filter(|path| !is_test(path)) {
        let code = code_only(&source(&path));
        for name in ["cef::", "BrowserWindowState", "pending_browser_timers"] {
            assert!(!code.contains(name), "{} uses {name}", path.display());
        }
    }
    let sync = source(&root.join("nsh/shell/surface_sync.rs"));
    let production = code_only(sync.split("#[cfg(test)]").next().unwrap());
    for name in [
        "SyncedTabKey::Browser",
        "SyncedTabPayload::Browser",
        "BrowserTabId",
    ] {
        assert!(!production.contains(name), "shell sync uses {name}");
    }
}
