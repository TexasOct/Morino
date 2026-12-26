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
    let app = production_source(&client_root().join("src/platform/app.rs"));
    let core = production_source(&client_root().join("src/core/client.rs"));
    let mut surface = production_source(&client_root().join("src/core/surface.rs"));
    for file in scanner::rust_files(&client_root().join("src/core/surface")) {
        if !scanner::is_test_module_file(&file) {
            surface.push('\n');
            surface.push_str(&production_source(&file));
        }
    }
    let panel = production_source(&client_root().join("src/bridge/panel.rs"));
    assert!(surface.contains("ClientCore") && surface.contains("WorkspaceFrame"));
    assert!(panel.contains("ClientCore") && core.contains("WorkspaceFrame"));
    assert!(core.contains("PluginRegistry"));
    assert!(core.contains("into_frame_with_layout"));
    assert!(core.contains("FrameLayoutDocument"));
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
        "morino_ui_window",
        "morino_ui_plugin",
    ] {
        assert!(
            !code_only(&app).contains(retired),
            "client root still names {retired}"
        );
        assert!(
            !code_only(&core).contains(retired),
            "ClientCore still names {retired}"
        );
    }
}

#[test]
fn client_has_no_legacy_composition_modules() {
    let src = client_root().join("src");
    for retired in ["nsh", "nsh.rs"] {
        assert!(
            !src.join(retired).exists(),
            "retired module remains: src/{retired}"
        );
    }
}

#[test]
fn client_depends_on_surface_without_legacy_plugin_edges() {
    let manifest = source(&client_root().join("Cargo.toml"));
    assert!(manifest.contains("morino-ui-surface"));
    let production = manifest
        .split("[dev-dependencies]")
        .next()
        .unwrap_or_default();
    for retired in [
        "morino-ui-plugin.workspace",
        "morino-ui-plugin-wire.workspace",
        "morino-ui-window.workspace",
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
        let manifest = source(&member_path(&format!("morino-ui-{feature}")).join("Cargo.toml"));
        assert!(
            manifest.contains("morino-ui-surface"),
            "ui/{feature} must depend on the surface contract"
        );
        for legacy in [
            "morino-ui-window",
            "morino-ui-plugin",
            "morino-ui-plugin-wire",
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
    let core = code_only(&source(&root.join("core/client.rs")));
    for file in scanner::rust_files(&root) {
        if file.ends_with("core/client.rs") || scanner::is_test_module_file(&file) {
            continue;
        }
        let text = code_only(&rust_layout::mask_test_items(&source(&file)));
        assert!(
            !text.contains("PluginRegistry::new"),
            "{} constructs a second plugin catalog",
            file.display()
        );
    }
    assert!(core.contains("AppHost"));
    assert!(core.contains("install_builtin_client_plugins"));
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
    for forbidden in ["nsh-", "morino-ui-surface", "morino-ui-kit"] {
        assert!(
            !production.contains(forbidden),
            "ui/core must remain headless and NSH/UI-free, found {forbidden}"
        );
    }
}

#[test]
fn ui_terminal_stays_decoupled_from_ui_text() {
    let manifest = source(&member_path("morino-ui-terminal").join("Cargo.toml"));
    assert!(
        !manifest.contains("morino-ui-text"),
        "ui/terminal must consume file_links from morino-ui-kit without depending on morino-ui-text"
    );
}

#[test]
fn transient_ime_guards_never_dim_controls() {
    let mut roots = vec![
        client_root().join("src/core"),
        client_root().join("src/bridge"),
        client_root().join("src/platform"),
    ];
    for crate_name in [
        "kit", "surface", "sessions", "files", "git", "settings", "terminal", "browser",
    ] {
        roots.push(workspace_root().join("ui").join(crate_name).join("src"));
    }

    let mut violations = Vec::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        for file in scanner::rust_files(&root) {
            if scanner::is_test_module_file(&file) {
                continue;
            }
            let masked = code_only(&rust_layout::mask_test_items(&source(&file)));
            let lines: Vec<&str> = masked.lines().collect();

            // 1) Any `.disabled(...)` referencing a transient IME/navigation gate
            //    must pair with an explicit `disabled_style` or `with_availability`
            //    / `with_guarded_availability` override so default DISABLED_OPACITY
            //    never dims buttons during IME composition.
            for (i, line) in lines.iter().enumerate() {
                if !line.contains(".disabled(") {
                    continue;
                }
                let call = collect_paren_call(&lines, i, ".disabled(");
                let is_transient_gate = call.contains(".blocked(")
                    || call.contains("blocked.get(")
                    || call.contains("blocked()")
                    || call.contains("composing.get(")
                    || call.contains("composing()")
                    || call.contains("navigation_blocked")
                    || call.contains("files_composing(");
                if !is_transient_gate {
                    continue;
                }
                // `plugins/browser` uses `blocked` for webview unavailability/modal cover, not IME.
                if file.ends_with("plugins/browser/src/view/browser.rs")
                    && !call.contains("composing")
                    && !call.contains("navigation_blocked")
                {
                    continue;
                }
                let lo = i.saturating_sub(24);
                let hi = (i + 12).min(lines.len());
                let ctx = lines[lo..hi].join("\n");
                // Non-button native inputs / resize handles / selects do not inherit
                // ui/kit's DISABLED_OPACITY button preset.
                let is_non_dimming_primitive = ctx.contains("resize_handle(")
                    || ctx.contains("settings_select(")
                    || ctx.contains("menu_select(")
                    || ctx.contains("SelectEvent")
                    || ctx.contains("text_field(")
                    || ctx.contains("dialog::field(");
                if is_non_dimming_primitive {
                    continue;
                }
                let has_explicit_style = ctx.contains(".disabled_style(")
                    || ctx.contains("with_availability(")
                    || ctx.contains("with_guarded_availability(");
                if !has_explicit_style {
                    violations.push(format!(
                        "{}:{}: `.disabled(...)` gates on transient IME/navigation state without `.disabled_style(...)` or `with_availability(...)`: {}",
                        file.display(),
                        i + 1,
                        call.trim()
                    ));
                }
            }

            // 2) `availability_opacity(...)` must never receive a transient gate
            //    directly (only `!composing.get()` exclusions are permitted).
            for (i, line) in lines.iter().enumerate() {
                if !line.contains("availability_opacity(") {
                    continue;
                }
                let call = collect_paren_call(&lines, i, "availability_opacity(");
                let sanitized = call
                    .replace("!composing.get()", "")
                    .replace("!composing()", "");
                if sanitized.contains("blocked")
                    || sanitized.contains("composing")
                    || sanitized.contains("navigation_blocked")
                    || sanitized.contains("create_disabled")
                    || sanitized.contains("archive_disabled")
                    || sanitized.contains("submit_blocked")
                {
                    violations.push(format!(
                        "{}:{}: `availability_opacity(...)` leaks transient IME/navigation gate into opacity: {}",
                        file.display(),
                        i + 1,
                        call.trim()
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "IME/navigation guards must not dim UI controls:\n{}",
        violations.join("\n")
    );
}

fn collect_paren_call(lines: &[&str], start_line: usize, marker: &str) -> String {
    let mut out = String::new();
    let mut depth: i32 = 0;
    let mut started = false;
    for (offset, line) in lines[start_line..(start_line + 12).min(lines.len())]
        .iter()
        .enumerate()
    {
        let slice = if offset == 0 {
            match line.find(marker) {
                Some(idx) => &line[idx..],
                None => *line,
            }
        } else {
            *line
        };
        for ch in slice.chars() {
            out.push(ch);
            if ch == '(' {
                depth += 1;
                started = true;
            } else if ch == ')' {
                depth -= 1;
                if started && depth <= 0 {
                    return out;
                }
            }
        }
        out.push(' ');
    }
    out
}
