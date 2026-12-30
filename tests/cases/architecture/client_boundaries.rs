//! Structural module-boundary guards introduced by the `morino-client` reorganization.

use std::{
    fs,
    path::{Path, PathBuf},
};

use super::{
    rust_layout::mask_test_items,
    scanner::{
        client_root, code_only, is_test_module_file, masked_source, rust_files, source, tokens,
    },
};

#[test]
fn tsx_host_actions_cover_rust_host_commands() {
    use std::collections::BTreeSet;

    let root = client_root().join("../..");
    let rust = source(&root.join("ui/surface/src/plugin/command.rs"));
    let sdk = source(&root.join("plugins/plugin-sdk/tsx/actions.ts"));
    let dispatcher = source(&client_root().join("views/host/defaults.ts"));
    let shell = source(&client_root().join("views/host/shellDefaults.ts"));
    let variants = rust
        .split_once("pub enum HostCommand {")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0
        .lines()
        .filter_map(|line| line.strip_prefix("    "))
        .filter(|line| line.starts_with(char::is_uppercase))
        .map(|line| line.split([' ', '(', ',']).next().unwrap())
        .collect::<BTreeSet<_>>();
    let actions = sdk
        .split_once("export type HostAction =")
        .unwrap()
        .1
        .split_once("export type ShellAction =")
        .unwrap()
        .0
        .split("{ type: \"")
        .skip(1)
        .map(|tail| tail.split('"').next().unwrap())
        .collect::<BTreeSet<_>>();
    assert!(!variants.is_empty());
    assert_eq!(variants, actions);
    for name in actions {
        assert!(
            dispatcher.contains(&format!("case \"{name}\":")),
            "missing TSX dispatch for {name}"
        );
    }
    let shell_actions = sdk
        .split_once("export type ShellAction =")
        .unwrap()
        .1
        .split_once("export type AppAction")
        .unwrap()
        .0
        .split("{ type: \"")
        .skip(1)
        .map(|tail| tail.split('"').next().unwrap())
        .collect::<BTreeSet<_>>();
    assert!(!shell_actions.is_empty());
    for name in &shell_actions {
        assert!(
            shell.contains(&format!("case \"{name}\":"))
                && dispatcher.contains(&format!("\"{name}\"")),
            "missing TSX shell dispatch or routing for {name}"
        );
    }
}

fn production_files(relative: &str) -> Vec<PathBuf> {
    let base = client_root().join("src").join(relative);
    let mut files = rust_files(&base);
    let root_rs = client_root().join("src").join(format!("{relative}.rs"));
    if root_rs.is_file() {
        files.push(root_rs);
    }
    files
        .into_iter()
        .filter(|path| !is_test_module_file(path))
        .collect()
}

fn contains_module_reference(code: &str, module_path: &[&str]) -> bool {
    let words = tokens(code);
    let mut expected = Vec::with_capacity(module_path.len() * 3);
    for (index, segment) in module_path.iter().enumerate() {
        if index > 0 {
            expected.push(":");
            expected.push(":");
        }
        expected.push(segment);
    }
    words
        .windows(expected.len())
        .any(|window| window.iter().zip(&expected).all(|(w, e)| w == e))
}

#[test]
fn reorganized_legacy_files_and_facades_are_removed() {
    let src = client_root().join("src");
    for retired in [
        "adapters.rs",
        "composition/adapters.rs",
        "preferences.rs",
        "preferences",
        "ipc/dial/connector.rs",
        "nsh/client_store.rs",
        "nsh/daemon_bridge.rs",
        "nsh/workspace.rs",
        "nsh/workspace",
        "nsh/material.rs",
        "nsh/hosts.rs",
        "nsh/hosts",
        "nsh/projects.rs",
        "nsh/projects",
        "nsh/sidebar.rs",
        "nsh/sidebar",
        "nsh/shell.rs",
        "nsh/shell",
        "composition/surface_sync.rs",
        "persistence/shell.rs",
        "nsh/chromium.rs",
        "nsh/client_core.rs",
        "nsh/surface_core.rs",
        "nsh/tsx_bridge.rs",
        "nsh",
        "nsh.rs",
    ] {
        assert!(
            !src.join(retired).exists(),
            "retired client module path remains: src/{retired}"
        );
    }
    assert!(
        !client_root().join("tsx").exists(),
        "retired language-labeled client directory remains: apps/morino-client/tsx"
    );
}

#[test]
fn composition_root_stays_nsh_widget_free() {
    let files = production_files("composition");
    assert!(!files.is_empty(), "src/composition must exist");
    for path in files {
        let code = code_only(&mask_test_items(&source(&path)));
        for forbidden in ["core", "bridge", "platform"] {
            assert!(
                !contains_module_reference(&code, &["crate", forbidden]),
                "{} must not depend back on crate::{forbidden}",
                path.display()
            );
        }
        let words = tokens(&code);
        for widget_token in ["AnyElement", "IntoElement"] {
            assert!(
                !words.iter().any(|word| word == widget_token),
                "{} must not construct NSH widgets ({widget_token})",
                path.display()
            );
        }
    }
}

#[test]
fn ipc_layer_does_not_depend_on_daemon_policy() {
    let files = production_files("ipc");
    assert!(!files.is_empty(), "src/ipc must exist");
    for path in files {
        let code = code_only(&mask_test_items(&source(&path)));
        assert!(
            !contains_module_reference(&code, &["crate", "daemon"]),
            "{} must keep dial/management policy out of src/ipc",
            path.display()
        );
    }
}

#[test]
fn persistence_layer_stays_below_ui_and_ipc() {
    let files = production_files("persistence");
    assert!(!files.is_empty(), "src/persistence must exist");
    for path in files {
        let code = code_only(&mask_test_items(&source(&path)));
        for forbidden in ["core", "bridge", "platform", "ipc", "daemon"] {
            assert!(
                !contains_module_reference(&code, &["crate", forbidden]),
                "{} must not depend up on crate::{forbidden}",
                path.display()
            );
        }
    }
}

#[test]
fn git_workspace_summary_logic_stays_in_ui_git() {
    for panel_rel in [
        "plugins/sessions/src/bridge/projection.rs",
        "plugins/terminal/src/surface.rs",
    ] {
        let panel_src = code_only(&source(&client_root().join("../..").join(panel_rel)));
        assert!(
            panel_src.contains("summary_for"),
            "{panel_rel} must read workspace summaries via WorkspaceVcsProvider::summary_for"
        );
        assert!(
            !panel_src.contains("GitPresence"),
            "{panel_rel} must not inspect raw GitPresence states"
        );
    }
}

#[test]
fn client_lib_tests_never_spawn_daemon_binaries() {
    for path in rust_files(&client_root().join("src")) {
        if path.ends_with("src/ipc/dial/daemon.rs") {
            continue;
        }
        let code = masked_source(&source(&path), false);
        for forbidden in ["MORINO_TEST_DAEMON", "LocalDaemon::start"] {
            assert!(
                !code.contains(forbidden),
                "{} must not reference `{forbidden}`; move real-daemon suites to root tests/",
                path.display()
            );
        }
    }
}

#[test]
fn client_runtime_tests_do_not_own_feature_plugin_internals() {
    let mut files = rust_files(&client_root().join("src/runtime"));
    files.push(client_root().join("src/runtime.rs"));
    for path in files {
        let code = code_only(&source(&path));
        for forbidden in [
            "morino_ui_files::create::coordinator",
            "morino_ui_git::plugin::install",
            "morino_ui_sessions::plugin::build",
            "morino_ui_sessions::controller::lifecycle",
            "morino_ui_sessions::controller::lifecycle::creation",
            "morino_ui_sessions::controller::lifecycle::naming",
        ] {
            assert!(
                !code.contains(forbidden),
                "{} must not depend on `{forbidden}`; keep feature plugin tests in their own ui/* crate",
                path.display()
            );
        }
    }

    for path in rust_files(&client_root().join("src/runtime/tests")) {
        let code = code_only(&source(&path));
        assert!(
            !code.contains("morino_ui_files::plugin::build"),
            "{} must stay workspace-and-daemon-only without building ui/files plugin internals",
            path.display()
        );
    }
}

#[test]
fn client_src_keeps_test_support_definitions_in_tests_dir() {
    let client = client_root();
    for moved in [
        "src/service_tests.rs",
        "src/ipc/fixtures.rs",
        "src/nsh/harness.rs",
        "src/updates/fixture.rs",
        "src/updates/fixtures",
    ] {
        assert!(
            !client.join(moved).exists(),
            "test-only definition must stay outside src/: {moved}"
        );
    }
}

#[test]
fn client_src_never_implements_feature_workspace_owner_traits() {
    let forbidden = [
        "BindingOwner",
        "FilesWorkspaceOwner",
        "SessionsWorkspaceOwner",
        "FileCreateTarget",
        "PtyLane",
        "PtyOpener",
        "DetailWorkspace",
    ];
    for path in rust_files(&client_root().join("src"))
        .into_iter()
        .filter(|path| !is_test_module_file(path))
    {
        let content = source(&path);
        let prod = content.split("#[cfg(test)]").next().unwrap_or_default();
        let words = tokens(&code_only(prod));
        for symbol in forbidden {
            assert!(
                !words.iter().any(|word| word == symbol),
                "{} must not reference feature workspace-owner symbol `{symbol}`; bind owners in the plugin crates via WorkspaceAccess",
                path.display()
            );
        }
    }
}

#[test]
fn tsx_alias_map_matches_shared_tsconfig_paths() {
    use std::collections::BTreeMap;
    use std::path::{Component, Path, PathBuf};

    fn normalize(path: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    out.pop();
                }
                other => out.push(other.as_os_str()),
            }
        }
        out
    }

    let root = normalize(&client_root().join("../.."));
    let app = normalize(&client_root());
    let nsh: serde_json::Value =
        serde_json::from_str(&source(&app.join("nsh.json"))).expect("valid client nsh.json");
    let base: serde_json::Value = serde_json::from_str(&source(&root.join("tsconfig.base.json")))
        .expect("valid tsconfig.base.json");
    let aliases = nsh["resolve"]["alias"]
        .as_object()
        .expect("nsh.json resolve.alias");
    let paths = base["compilerOptions"]["paths"]
        .as_object()
        .expect("tsconfig.base.json compilerOptions.paths");

    let mut alias_map = BTreeMap::new();
    for (key, value) in aliases {
        let target = value.as_str().expect("alias target is a string");
        alias_map.insert(key.clone(), normalize(&app.join(target)));
    }
    let mut path_map = BTreeMap::new();
    for (key, value) in paths {
        if matches!(key.as_str(), "nsh" | "nsh/*" | "*") {
            continue;
        }
        let target = value[0].as_str().expect("path target is a string");
        path_map.insert(key.clone(), normalize(&root.join(target)));
    }
    assert_eq!(
        alias_map, path_map,
        "nsh.json resolve.alias and tsconfig.base.json paths must stay in sync"
    );
}

#[test]
fn client_has_one_shared_core_runtime_entry() {
    let src = client_root().join("src");
    let mut connection_starts = Vec::new();
    let mut frame_states = Vec::new();
    let mut plugin_registries = Vec::new();
    for path in rust_files(&src) {
        if is_test_module_file(&path) {
            continue;
        }
        let code = code_only(&mask_test_items(&source(&path)));
        let rel = path
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        for _ in code.match_indices("Connection::start(") {
            connection_starts.push(rel.clone());
        }
        for _ in code.match_indices("FrameState::new(") {
            frame_states.push(rel.clone());
        }
        if code.contains("HostDependencies::new(") {
            panic!("{rel} creates a separate HostDependencies; use FrameState host bridges");
        }
        for _ in code.match_indices("PluginRegistry::new(") {
            plugin_registries.push(rel.clone());
        }
    }
    assert_eq!(
        connection_starts,
        vec!["core/client.rs".to_owned()],
        "ClientCore must be the only production connection/runtime initializer"
    );
    assert_eq!(
        frame_states,
        vec!["core/client.rs".to_owned()],
        "ClientCore must own the production FrameState"
    );
    assert_eq!(
        plugin_registries,
        vec!["core/client.rs".to_owned()],
        "ClientCore must own the production PluginRegistry"
    );
}

#[test]
fn client_plugins_use_unified_manifest_and_generated_catalogs() {
    let client = client_root();
    let registry = source(&client.join("views/plugins/registry.ts"));
    let catalog = source(&client.join("views/plugins/catalog.ts"));
    let rust_gen = client.join("src/composition/plugins/generated.rs");
    let tsx_gen = client.join("views/plugins/catalog.generated.ts");
    assert!(
        registry.contains("export function installClientPlugins"),
        "the single plugin registry must expose the unified installClientPlugins entry"
    );
    assert!(
        catalog.contains("BUILTIN_CLIENT_PLUGINS")
            && (catalog.contains("installClientPlugins(BUILTIN_CLIENT_PLUGINS)")
                || catalog.contains("installClientPlugins(selectBuiltinPlugins())")),
        "the TSX bootstrap must install plugins from the generated manifest table"
    );
    assert!(
        !catalog.contains("rust-demo"),
        "pure-Rust plugins must not be hand-listed in views/plugins/catalog.ts"
    );
    assert!(
        rust_gen.is_file() && tsx_gen.is_file(),
        "generated Rust and TSX plugin catalogs must be checked in"
    );
    assert!(
        !client.join("src/composition/catalog.rs").exists(),
        "Rust plugin composition must live in one runtime module"
    );
}

#[test]
fn sessions_console_uses_shared_core_and_generic_bridge_only() {
    let root = client_root().join("../..");
    let tsx = source(&root.join("plugins/sessions/views/index.tsx"));
    let hybrid = source(&root.join("plugins/sessions/src/hybrid.rs"));
    let core = source(&client_root().join("src/core/client.rs"));
    let mut surface = source(&client_root().join("src/core/surface.rs"));
    for file in rust_files(&client_root().join("src/core/surface")) {
        if !is_test_module_file(&file) {
            surface.push('\n');
            surface.push_str(&source(&file));
        }
    }
    let sdk_services = source(&root.join("plugins/plugin-sdk/tsx/services.ts"));
    let sdk_actions = source(&root.join("plugins/plugin-sdk/tsx/actions.ts"));
    assert!(
        tsx.contains("SessionPane"),
        "sessions panel must mount the TSX SessionPane view"
    );
    assert!(
        tsx.contains("ctx.instance().resourceKey"),
        "sessions panels must project their resource through ctx.instance().resourceKey"
    );
    assert!(
        !tsx.contains("SessionsBackend"),
        "TSX must not call a plugin-specific daemon backend"
    );
    assert!(
        !hybrid.contains("resolve_hybrid_workspace"),
        "sessions Rust backend must not keep a direct daemon query path"
    );
    assert!(core.contains("SurfaceCore") && core.contains("ClientCore"));
    assert!(surface.contains("FrameLayoutDocument") && surface.contains("close_queue"));
    assert!(
        sdk_services.contains("from \"morino-plugin-sdk/native\"")
            && !sdk_services.contains("from \"morino-client/native\""),
        "SDK workspace snapshot definitions must bind from morino-plugin-sdk/native without depending on morino-client/native"
    );
    assert!(sdk_actions.contains("from \"morino-plugin-sdk/native\""));
}

#[test]
fn tsx_frontend_state_uses_one_root_store_and_shared_rust_contracts() {
    let tsx = client_root().join("views");
    let root_store = source(&tsx.join("state/registry.ts"));
    let app_store = source(&tsx.join("state/index.ts"));
    let frame_store = source(&tsx.join("surface/store.ts"));
    let defaults = source(&tsx.join("host/defaults.ts"));
    assert!(
        root_store.contains("defineFrontendSlice") && root_store.contains("dispatchFrontendAction")
    );
    assert!(app_store.contains("defineFrontendSlice(\"shell\""));
    assert!(app_store.contains("defineFrontendSlice(\"projection\""));
    assert!(frame_store.contains("defineFrontendSlice(\"surface\""));
    assert!(defaults.contains("dispatchFrontendAction"));
    let root = client_root().join("../..");
    let sdk_actions = source(&root.join("plugins/plugin-sdk/tsx/actions.ts"));
    assert!(
        sdk_actions.contains("ActionKind")
            && sdk_actions.contains("from \"morino-plugin-sdk/native\""),
        "SDK action contract must be exported from morino-plugin-sdk/native"
    );
}

#[test]
fn ts_kit_and_sdk_export_directly_from_rust_crates() {
    let root = client_root().join("../..");
    assert!(
        !root.join("packages").exists(),
        "standalone packages/ directory must stay retired; co-locate under ui/kit/tsx and plugins/plugin-sdk/tsx"
    );
    let kit_index = source(&root.join("ui/kit/tsx/index.ts"));
    assert!(
        kit_index.contains("from \"morino-ui-kit/native\""),
        "ui/kit/tsx/index.ts must re-export components from morino-ui-kit/native"
    );
    for component in [
        "ActionSheet",
        "Badge",
        "BrandLogo",
        "Button",
        "Card",
        "Field",
        "FileIcon",
        "FolderIcon",
        "Icon",
        "IconButton",
        "ListRow",
        "Spinner",
        "StatusDot",
    ] {
        assert!(
            kit_index.contains(component),
            "ui/kit/tsx/index.ts must export {component}"
        );
    }
    let kit_tokens = source(&root.join("ui/kit/tsx/tokens.ts"));
    assert!(
        kit_tokens.contains("from \"morino-ui-kit/native\""),
        "ui/kit/tsx/tokens.ts must export directly from morino-ui-kit/native"
    );
    for retired in [
        "ui/kit/tsx/ActionSheet.tsx",
        "ui/kit/tsx/Badge.tsx",
        "ui/kit/tsx/Button.tsx",
        "ui/kit/tsx/Card.tsx",
        "ui/kit/tsx/Field.tsx",
        "ui/kit/tsx/Icon.tsx",
        "ui/kit/tsx/IconButton.tsx",
        "ui/kit/tsx/SectionHeader.tsx",
        "ui/kit/tsx/Spinner.tsx",
        "ui/kit/tsx/Switch.tsx",
        "ui/kit/tsx/material.ts",
        "ui/kit/tsx/responsive.ts",
    ] {
        assert!(
            !root.join(retired).exists(),
            "{retired} must stay retired; use morino-ui-kit/native"
        );
    }
    for rel in [
        "plugins/plugin-sdk/tsx/actions.ts",
        "plugins/plugin-sdk/tsx/services.ts",
        "plugins/plugin-sdk/tsx/plugin.ts",
        "plugins/plugin-sdk/tsx/index.ts",
    ] {
        let text = source(&root.join(rel));
        assert!(
            text.contains("from \"morino-plugin-sdk/native\""),
            "{rel} must export directly from morino-plugin-sdk/native"
        );
    }
    for retired in [
        "plugins/plugin-sdk/tsx/context.ts",
        "plugins/plugin-sdk/tsx/contributions.ts",
        "plugins/plugin-sdk/tsx/lifecycle.ts",
    ] {
        assert!(
            !root.join(retired).exists(),
            "{retired} must stay retired; consolidated into plugin.ts and morino-plugin-sdk/native"
        );
    }
    assert!(
        !client_root().join("src/bridge/icons.rs").exists(),
        "client icon bridge must stay retired; use morino-ui-kit/native"
    );
    assert!(
        !client_root().join("views/ui/Icon.tsx").exists(),
        "client Icon shim must stay retired; use @morino/kit"
    );

    let cargo_toml = source(&root.join("Cargo.toml"));
    let workspace_version = cargo_toml
        .split_once("[workspace.package]")
        .and_then(|(_, rest)| {
            rest.lines()
                .find_map(|line| line.trim().strip_prefix("version"))
        })
        .and_then(|rest| rest.trim().strip_prefix('='))
        .map(|value| value.trim().trim_matches('"'))
        .expect("[workspace.package].version in Cargo.toml");

    for (dir, pkg_name, specifier) in [
        ("ui/kit", "@morino/kit", "morino-ui-kit/native"),
        (
            "plugins/plugin-sdk",
            "@morino/sdk",
            "morino-plugin-sdk/native",
        ),
    ] {
        let pkg_dir = root.join(dir);
        let pkg_json: serde_json::Value =
            serde_json::from_str(&source(&pkg_dir.join("package.json")))
                .unwrap_or_else(|err| panic!("valid {dir}/package.json: {err}"));
        assert_eq!(pkg_json["name"].as_str(), Some(pkg_name));
        assert_ne!(
            pkg_json["private"].as_bool(),
            Some(true),
            "{dir}/package.json must stay publishable (not private: true)"
        );
        assert_eq!(
            pkg_json["version"].as_str(),
            Some(workspace_version),
            "{dir}/package.json version must match [workspace.package].version"
        );
        assert_eq!(
            pkg_json["exports"]["."]["default"].as_str(),
            Some("./tsx/index.ts")
        );
        assert_eq!(
            pkg_json["exports"]["."]["types"].as_str(),
            Some("./types/index.d.ts")
        );
        let files: Vec<&str> = pkg_json["files"]
            .as_array()
            .expect("package.json files array")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        for required in ["tsx", "types", "nsh.json", "README.md"] {
            assert!(
                files.contains(&required),
                "{dir}/package.json files must include {required}"
            );
        }

        let nsh_json: serde_json::Value = serde_json::from_str(&source(&pkg_dir.join("nsh.json")))
            .unwrap_or_else(|err| panic!("valid {dir}/nsh.json: {err}"));
        assert_eq!(nsh_json["name"].as_str(), Some(pkg_name));
        assert_eq!(nsh_json["exports"][pkg_name].as_str(), Some("tsx/index.ts"));

        let types_index = source(&pkg_dir.join("types/index.d.ts"));
        assert!(
            types_index.contains("./native.d.ts") && types_index.contains("../tsx/index"),
            "{dir}/types/index.d.ts must reference ./native.d.ts and re-export ../tsx/index"
        );

        let types_native = source(&pkg_dir.join("types/native.d.ts"));
        assert!(
            types_native.contains(&format!("declare module \"{specifier}\"")),
            "{dir}/types/native.d.ts must declare module \"{specifier}\""
        );
    }
}

fn production_files_with_suffix(root: &Path, suffixes: &[&str]) -> Vec<PathBuf> {
    fn walk(dir: &Path, suffixes: &[&str], files: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, suffixes, files);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| suffixes.iter().any(|suffix| name.ends_with(suffix)))
            {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(root, suffixes, &mut files);
    files
}

#[test]
fn desktop_host_selection_has_no_host_mode() {
    let src = client_root().join("src");
    for path in rust_files(&src) {
        let code = code_only(&source(&path));
        let words = tokens(&code);
        for forbidden in ["HostMode", "active_host_mode", "set_host_mode"] {
            assert!(
                !words.iter().any(|word| word == forbidden),
                "{} reintroduces `{forbidden}`; select the host through `Host`/the framework adapter",
                path.display()
            );
        }
    }
}

#[test]
fn native_registration_does_not_sniff_executables_or_start_hosts() {
    let lib = client_root().join("src/lib.rs");
    let code = code_only(&source(&lib));
    for forbidden in [
        "current_exe",
        "file_stem",
        "macos-host",
        "macos-app",
        "init_for_runner",
        "init_for_tsx_host",
        "std::process::exit",
    ] {
        assert!(
            !code.contains(forbidden),
            "{} must keep `#[native_module]` as registration only (`{forbidden}` found)",
            lib.display()
        );
    }
    assert!(
        code.contains("native_module") && code.contains("bridge::register"),
        "lib.rs native() must register the bridge modules only"
    );
}

#[test]
fn desktop_string_command_bus_and_tsx_lifecycle_stay_removed() {
    let src = client_root().join("src");
    assert!(
        !src.join("platform/tsx_lifecycle.rs").exists(),
        "platform/tsx_lifecycle.rs must remain deleted"
    );
    assert!(
        !src.join("nsh/app_host.rs").exists(),
        "nsh/app_host.rs must remain deleted"
    );
    for path in rust_files(&src) {
        let code = code_only(&source(&path));
        let words = tokens(&code);
        for forbidden in [
            "DesktopSnapshot",
            "tsx_lifecycle",
            "MorinoDesktop",
            "inject_action",
            "refresh_tray",
            "action_seq",
        ] {
            assert!(
                !words.iter().any(|word| word == forbidden),
                "{} reintroduces string desktop bridge `{forbidden}`",
                path.display()
            );
        }
    }
    let mut tsx_sources =
        production_files_with_suffix(&client_root().join("views"), &[".ts", ".tsx"]);
    tsx_sources.push(client_root().join("App.tsx"));
    for path in tsx_sources {
        let text = source(&path);
        for forbidden in [
            "DesktopSnapshot",
            "MorinoDesktop",
            "getDesktopSnapshot",
            "refreshDesktopTray",
            "actionSeq",
        ] {
            assert!(
                !text.contains(forbidden),
                "{} reintroduces string desktop bridge `{forbidden}`",
                path.display()
            );
        }
    }
}

#[test]
fn tsx_bridge_does_not_sniff_host_executables() {
    let bridge = client_root().join("src/bridge");
    for path in rust_files(&bridge) {
        if is_test_module_file(&path) {
            continue;
        }
        let code = code_only(&mask_test_items(&source(&path)));
        for forbidden in ["\"macos-host\"", "\"macos-app\""] {
            assert!(
                !code.contains(forbidden),
                "{} must not sniff host executable name {forbidden}",
                path.display()
            );
        }
    }
}

#[test]
fn direct_objc2_calls_stay_in_framework_seams() {
    let src = client_root().join("src");
    for path in rust_files(&src) {
        if is_test_module_file(&path) {
            continue;
        }
        let relative = path
            .strip_prefix(&src)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if relative.starts_with("platform/") {
            continue;
        }
        let code = code_only(&source(&path));
        let words = tokens(&code);
        for forbidden in ["objc2", "objc2_app_kit", "objc2_foundation", "block2"] {
            assert!(
                !words.iter().any(|word| word == forbidden),
                "{} imports `{forbidden}` outside platform/ seams",
                path.display()
            );
        }
    }
}

#[test]
fn test_runner_detection_lives_in_core_process_only() {
    let src = client_root().join("src");
    for path in rust_files(&src) {
        if is_test_module_file(&path) {
            continue;
        }
        let relative = path
            .strip_prefix(&src)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if relative == "core/process.rs" {
            continue;
        }
        let code = code_only(&mask_test_items(&source(&path)));
        for forbidden in ["\"NSH_TEST_MODE\"", "\"nsh-app-\""] {
            assert!(
                !code.contains(forbidden),
                "{} duplicates test-runner detection ({forbidden}); use crate::core::process::is_test_runner()",
                path.display()
            );
        }
    }
}

#[test]
fn tsx_views_preserve_unidirectional_layering() {
    let views = client_root().join("views");
    for path in production_files_with_suffix(&views.join("state"), &[".ts", ".tsx"]) {
        let text = source(&path);
        for forbidden in [
            "@/shell/",
            "@/surface/views/",
            "@/surface/guards/",
            "@/surface/drag/",
            "@/surface/close/",
        ] {
            assert!(
                !text.contains(forbidden),
                "{} must not depend upward on `{forbidden}`",
                path.display()
            );
        }
    }
    for path in production_files_with_suffix(&views.join("surface"), &[".ts", ".tsx"]) {
        let text = source(&path);
        assert!(
            !text.contains("@/shell/"),
            "{} must not depend upward on `@/shell/`",
            path.display()
        );
    }
    assert!(
        !views.join("shell/dialogs.ts").exists(),
        "views/shell/dialogs.ts compatibility barrel must stay retired; import from @/state/dialogs"
    );
}

#[test]
fn bridge_keeps_no_core_shadow_thread_locals() {
    let bridge = client_root().join("src/bridge");
    for path in rust_files(&bridge) {
        if is_test_module_file(&path) {
            continue;
        }
        let code = code_only(&mask_test_items(&source(&path)));
        let words = tokens(&code);
        for forbidden in [
            "ACTIVE_CONNECTION",
            "LATEST_SNAPSHOT",
            "WORKSPACE_LOOP_STARTED",
            "LAST_WORKSPACE_STATUSES",
            "LAST_VCS_SUMMARIES",
            "PREFERENCES_STATE_STARTED",
            "SETTINGS_NAV_STARTED",
            "ATTACHED_SETTINGS",
            "LAST_PUBLISHED_REV",
            "CLOSE_POLL_ACTIVE",
        ] {
            assert!(
                !words.iter().any(|word| word == forbidden),
                "{} reintroduces core shadow thread_local `{forbidden}`; keep state on ClientCore::bridge",
                path.display()
            );
        }
    }
}

#[test]
fn ui_plugins_use_views_directory_convention() {
    let plugins_dir = client_root().join("../../plugins");
    let mut checked = 0usize;
    for entry in fs::read_dir(&plugins_dir).expect("read plugins directory") {
        let dir = entry.expect("plugin dir entry").path();
        if !dir.is_dir() {
            continue;
        }
        let manifest_path = dir.join("plugin.toml");
        if !manifest_path.is_file() {
            continue;
        }
        let manifest = source(&manifest_path);
        let Some((_, after_tsx)) = manifest.split_once("\n[tsx]\n") else {
            continue;
        };
        let tsx_section = after_tsx
            .split_once("\n[")
            .map_or(after_tsx, |(section, _)| section);
        let field = |name: &str| {
            tsx_section.lines().find_map(|line| {
                let (key, val) = line.split_once('=')?;
                (key.trim() == name).then(|| val.trim().trim_matches('"'))
            })
        };
        checked += 1;
        let alias = field("alias")
            .unwrap_or_else(|| panic!("{} missing [tsx].alias", manifest_path.display()));
        let entry_path = field("entry")
            .unwrap_or_else(|| panic!("{} missing [tsx].entry", manifest_path.display()));
        assert_eq!(
            entry_path,
            "views/index.tsx",
            "{} must use views/index.tsx",
            manifest_path.display()
        );
        assert!(
            dir.join("views/index.tsx").is_file(),
            "{} is missing views/index.tsx",
            dir.display()
        );
        assert!(
            !dir.join("tsx").exists(),
            "{} must not retain legacy tsx/ directory",
            dir.display()
        );
        let nsh_json: serde_json::Value = serde_json::from_str(&source(&dir.join("nsh.json")))
            .unwrap_or_else(|err| panic!("parse {}/nsh.json: {err}", dir.display()));
        assert_eq!(
            nsh_json["exports"][alias].as_str(),
            Some("views/index.tsx"),
            "{}/nsh.json must export {alias} as views/index.tsx",
            dir.display()
        );
    }
    assert!(
        checked >= 6,
        "expected at least 6 UI plugins, checked {checked}"
    );
}
