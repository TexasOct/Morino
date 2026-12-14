use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use super::{
    RETIRED_UI_CRATES,
    scanner::{
        MEMBER_GROUPS, app_root, client_root, has_sequence, is_test_module_file, member_dir,
        member_path, member_source, rust_files, source, tokens, workspace_root,
    },
};

fn service_dependencies_are_ui_neutral(input: &str) -> bool {
    let words = tokens(input);
    if words.iter().any(|word| {
        [
            "gpui",
            "gpui_kit",
            "gpui_component",
            "gpui_base",
            "gpui_pre",
        ]
        .contains(&word.as_str())
    }) || has_sequence(&words, &["ui", ":", ":"])
        || has_sequence(&words, &["mod", "ui"])
    {
        return false;
    }
    // Grouped and aliased imports can refer to UI without an `ui::` path.
    !words.iter().enumerate().any(|(index, word)| {
        word == "use"
            && words[index + 1..]
                .iter()
                .take_while(|word| word.as_str() != ";")
                .any(|word| word == "ui")
    })
}

fn app_owns_wire_adaptation(input: &str) -> bool {
    let words = tokens(input);
    words.iter().any(|word| word == "octarium_wire")
        || ["to_api", "from_api", "bootstrap"]
            .iter()
            .any(|method| has_sequence(&words, &[".", method, "("]))
}

#[test]
fn app_wire_guard_rejects_raw_control_adaptation() {
    for input in [
        "control.registry()?.to_api()",
        "control.bootstrap().service.to_api()",
        "let bootstrap = control.bootstrap();",
        "octarium_wire::catalog::WireWorkspaceDefinition::from(definition)",
    ] {
        assert!(app_owns_wire_adaptation(input), "guard missed {input}");
    }
    for input in [
        "control.registry_snapshot()?",
        "control.daemon_service_id()?",
        "model.registry(&service.backend, &registry)",
        "// control.bootstrap().service.to_api()",
    ] {
        assert!(!app_owns_wire_adaptation(input), "guard refused {input}");
    }
}

#[test]
fn app_coordination_uses_typed_ipc_without_owning_wire_adapters() {
    let root = client_root().join("src");
    let mut paths = rust_files(&root.join("runtime"));
    paths.push(root.join("runtime.rs"));
    paths.push(root.join("preferences.rs"));
    for path in paths.into_iter().filter(|path| !is_test_module_file(path)) {
        assert!(
            !app_owns_wire_adaptation(&source(&path)),
            "{} must use typed IPC contracts, not adapt Wire values",
            path.display()
        );
    }
}

#[test]
fn client_has_no_files_transport_facade() {
    let root = client_root().join("src");
    for path in rust_files(&root)
        .into_iter()
        .filter(|path| !is_test_module_file(path))
    {
        assert!(
            !tokens(&source(&path))
                .iter()
                .any(|word| word == "RemoteFiles"),
            "{} must register the Files feature using the captured workspace capabilities",
            path.display()
        );
    }
}

#[test]
fn production_file_create_wire_adaptation_stays_in_files() {
    let mut paths = rust_files(&client_root().join("src"));
    paths.extend(rust_files(&workspace_root().join("ui/ipc/src")));
    for path in paths.into_iter().filter(|path| !is_test_module_file(path)) {
        for word in tokens(&source(&path)) {
            assert!(
                !matches!(
                    word.as_str(),
                    "OPERATION_FILE_CREATE"
                        | "FEATURE_FILE_CREATE"
                        | "FEATURE_DIRECTORY_CREATE"
                        | "WireFileOperationAuthority"
                        | "WireFileOperationIntent"
                        | "WireFileOperationKey"
                        | "WireFileOperationRecord"
                ) && !word.starts_with("WireFileCreate"),
                "{} must use the registered Files creation exchange ({word})",
                path.display()
            );
        }
    }
}

#[test]
fn files_creation_uses_the_feature_coordinator() {
    let root = workspace_root();
    assert!(
        !root
            .join("apps/octarium-client/src/runtime/files.rs")
            .exists()
    );
    assert!(
        !root
            .join("apps/octarium-client/src/runtime/files/create.rs")
            .exists()
    );
    let plugin = source(&root.join("ui/files/src/plugin.rs"));
    let plugin_runtime = source(&root.join("ui/files/src/plugin/runtime.rs"));
    assert!(plugin.contains("create::coordinator"));
    assert!(plugin_runtime.contains("create::coordinator"));
    let runtime_dir = root.join("apps/octarium-client/src/runtime");
    for path in rust_files(&runtime_dir)
        .into_iter()
        .filter(|path| !is_test_module_file(path))
    {
        let words = tokens(&source(&path));
        for word in [
            "PreparedFileCreate",
            "CapturedFileDirectory",
            "CAPTURE_LIFETIME",
        ] {
            assert!(
                !words.iter().any(|token| token == word),
                "{} must not own Files creation type {word}",
                path.display()
            );
        }
    }
    assert!(
        !root
            .join("apps/octarium-client/src/nsh/window/files.rs")
            .exists()
    );
    assert!(
        !root
            .join("apps/octarium-client/src/nsh/window/files/create.rs")
            .exists()
    );
    let mounted = source(&root.join("ui/files/src/window/create.rs"));
    let registration = source(&root.join("ui/files/src/create/window.rs"));
    assert!(mounted.contains("(self.creation.start)"));
    assert!(mounted.contains("prepare_file_directory"));
    assert!(!mounted.contains("Preparation::from_ticket"));
    assert!(registration.contains("Preparation::from_ticket"));
}

#[test]
fn production_file_access_wire_exchange_stays_in_files() {
    let mut paths = rust_files(&client_root().join("src"));
    paths.extend(rust_files(&workspace_root().join("ui/ipc/src")));
    for path in paths.into_iter().filter(|path| {
        !is_test_module_file(path) && path.file_name().is_none_or(|name| name != "fixtures.rs")
    }) {
        let words = tokens(&source(&path));
        for word in [
            "OPERATION_FILE_ACCESS",
            "WireFileAccess",
            "WireFileOperation",
            "WireFileReply",
            "WireFileValue",
            "OPERATION_FILES_TREE",
            "WireFilesTreeAction",
            "WireFilesTreeRequest",
        ] {
            assert!(
                !words.iter().any(|token| token == word),
                "{} must use a Files exchange ({word})",
                path.display()
            );
        }
    }
}

#[test]
fn production_pty_control_wire_exchange_stays_in_client_ipc() {
    let app = client_root().join("src");
    for path in rust_files(&app).into_iter().filter(|path| {
        !is_test_module_file(path) && path.file_name().is_none_or(|name| name != "fixtures.rs")
    }) {
        for word in tokens(&source(&path)) {
            assert!(
                !word.starts_with("OPERATION_PTY_"),
                "{} must use typed client IPC for PTY control ({word})",
                path.display()
            );
        }
    }
}

#[test]
fn production_backend_and_receipt_exchanges_stay_in_client_ipc() {
    let app = client_root().join("src");
    for path in rust_files(&app).into_iter().filter(|path| {
        !is_test_module_file(path) && path.file_name().is_none_or(|name| name != "fixtures.rs")
    }) {
        for word in tokens(&source(&path)) {
            assert!(
                !matches!(
                    word.as_str(),
                    "OPERATION_COMMAND"
                        | "OPERATION_QUERY"
                        | "OPERATION_VERIFY_VIEWPORT_SOURCE"
                        | "OPERATION_REQUEST_CANCEL"
                        | "OPERATION_REQUEST_OUTCOME"
                        | "OPERATION_PERMISSION_ACQUIRE"
                        | "OPERATION_PERMISSION_RELEASE"
                        | "OPERATION_PROJECT_VALIDATE"
                        | "OPERATION_PROJECT_SETTINGS"
                        | "OPERATION_PROJECT_SELECT_AGENT"
                        | "OPERATION_REGISTRY_COMMAND"
                        | "OPERATION_REGISTRY_REGISTER_PROJECT"
                        | "OPERATION_REGISTRY_REGISTER_WORKSPACE"
                ),
                "{} must use typed client IPC for {word}",
                path.display()
            );
        }
    }
}

#[test]
fn app_ipc_composes_typed_operations() {
    let ipc = client_root().join("src/ipc");
    let local_listener = ipc.join("dial/local_tls/exchange.rs");
    for path in rust_files(&ipc).into_iter().filter(|path| {
        !is_test_module_file(path) && path.file_name().is_none_or(|name| name != "fixtures.rs")
    }) {
        for word in tokens(&source(&path)) {
            // Listener enrollment and configuration belong to the platform dialer.
            let listener_operation = path == local_listener
                && matches!(
                    word.as_str(),
                    "OPERATION_LOCAL_TLS_ENROLL" | "OPERATION_LOCAL_TLS_SETTINGS"
                );
            assert!(
                !word.starts_with("OPERATION_") || listener_operation,
                "{} should compose feature-owned calls ({word})",
                path.display()
            );
            assert_ne!(
                word, "FileCreateLane",
                "file creation uses the captured Requests lane"
            );
        }
    }
}

#[test]
fn ipc_does_not_own_app_preference_documents_or_native_runtime() {
    let root = client_root().join("src");
    let mut paths = rust_files(&root.join("ipc"));
    paths.push(root.join("ipc.rs"));
    paths.extend(rust_files(&workspace_root().join("ui/ipc/src")));
    for path in paths.into_iter().filter(|path| {
        !is_test_module_file(path) && path.file_name().is_none_or(|name| name != "fixtures.rs")
    }) {
        let words = tokens(&source(&path));
        for forbidden in ["ClientPreferenceStore", "ClientStateV4", "nsh", "nsh_core"] {
            assert!(
                !words.iter().any(|word| word == forbidden),
                "{} must not own App bootstrap or native runtime ({forbidden})",
                path.display()
            );
        }
    }
}

#[test]
fn ui_ipc_depends_only_on_daemon_contracts_and_io() {
    let manifest = workspace_root().join("ui/ipc/Cargo.toml");
    let allowed = [
        "getrandom", // Physical-lane heartbeat nonces.
        "octarium-api",
        "octarium-protocol",
        "octarium-sync",
        "octarium-transport",
        "octarium-wire",
        "serde",
        "serde_json",
        "tokio",
    ];
    for dependency in production_dependencies(&source(&manifest)) {
        assert!(
            allowed.contains(&dependency.as_str()),
            "UI IPC must not depend on {dependency}"
        );
    }
}

#[test]
fn ui_ipc_names_only_connection_and_request_operations() {
    let root = workspace_root().join("ui/ipc/src");
    for path in rust_files(&root)
        .into_iter()
        .filter(|path| !is_test_module_file(path))
    {
        for word in tokens(&source(&path))
            .into_iter()
            .filter(|word| word.starts_with("OPERATION_"))
        {
            assert!(
                matches!(
                    word.as_str(),
                    "OPERATION_BOOTSTRAP"
                        | "OPERATION_REQUEST_CANCEL"
                        | "OPERATION_REQUEST_OUTCOME"
                        | "OPERATION_UNSUBSCRIBE"
                ),
                "{} owns a feature operation ({word})",
                path.display()
            );
        }
    }
}

#[test]
fn ui_workspace_depends_only_on_workspace_contracts_and_io() {
    let manifest = workspace_root().join("ui/workspace/Cargo.toml");
    let allowed = [
        "octarium-api",
        "octarium-domain",
        "octarium-protocol",
        "octarium-sync",
        "octarium-ui-ipc",
        "octarium-ui-plugin",
        "octarium-ui-runtime",
        "octarium-ui-store",
        "octarium-wire",
        "serde",
        "serde_json",
        "tokio", // Serialize acquisition until the original lease settles.
    ];
    for dependency in production_dependencies(&source(&manifest)) {
        assert!(
            allowed.contains(&dependency.as_str()),
            "UI Workspace must not depend on {dependency}"
        );
    }
}

#[test]
fn ui_plugin_depends_only_on_foundation_contracts_and_io() {
    let manifest = workspace_root().join("ui/plugin/Cargo.toml");
    let allowed = [
        "octarium-api",
        "octarium-domain",
        "octarium-ui-ipc",
        "octarium-ui-plugin-wire",
        "octarium-ui-store",
        "tokio",
    ];
    for dependency in production_dependencies(&source(&manifest)) {
        assert!(
            allowed.contains(&dependency.as_str()),
            "UI Plugin must not depend on {dependency}"
        );
    }
}

#[test]
fn ui_runtime_depends_only_on_foundation_contracts_and_io() {
    let manifest = workspace_root().join("ui/runtime/Cargo.toml");
    let allowed = [
        "octarium-api",
        "octarium-domain",
        "octarium-sync",
        "octarium-ui-plugin",
        "serde",
        "tokio",
    ];
    for dependency in production_dependencies(&source(&manifest)) {
        assert!(
            allowed.contains(&dependency.as_str()),
            "UI Runtime must not depend on {dependency}"
        );
    }
}

#[test]
fn ui_window_depends_only_on_foundation_ui_contracts() {
    let manifest = workspace_root().join("ui/window/Cargo.toml");
    let allowed = [
        "nsh-base",
        "nsh-core",
        "objc2",
        "objc2-app-kit",
        "octarium-api",
        "octarium-domain",
        "octarium-i18n",
        "octarium-sync",
        "octarium-ui-component",
        "octarium-ui-plugin",
        "octarium-ui-plugin-wire",
        "octarium-ui-runtime",
        "octarium-ui-store",
        "octarium-ui-theme",
        "serde_json",
    ];
    for dependency in production_dependencies(&source(&manifest)) {
        assert!(
            allowed.contains(&dependency.as_str()),
            "UI Window must not depend on {dependency}"
        );
    }
}

#[test]
fn client_presentation_store_stays_outside_the_app() {
    let manifest = workspace_root().join("ui/store/Cargo.toml");
    let allowed = [
        "octarium-api",
        "octarium-domain",
        "octarium-store",
        "octarium-sync",
        "octarium-ui-ipc",
        "octarium-wire",
        "serde",
        "serde_json",
        "tokio",
    ];
    for dependency in production_dependencies(&source(&manifest)) {
        assert!(
            allowed.contains(&dependency.as_str()),
            "client presentation store must not depend on {dependency}"
        );
    }
    let app = client_root().join("src");
    assert!(!app.join("persistence/client_store.rs").exists());
    assert!(rust_files(&app.join("persistence/client_store")).is_empty());
}

#[test]
fn business_ipc_and_protocol_drivers_do_not_construct_native_carriers() {
    let app = client_root();
    let ipc = app.join("src/ipc");
    let terminal = app.join("../../ui/terminal/src");
    for path in [
        ipc.join("backend.rs"),
        ipc.join("control.rs"),
        ipc.join("connect.rs"),
        ipc.join("remote.rs"),
        terminal.join("daemon.rs"),
        terminal.join("daemon/adapter.rs"),
        terminal.join("daemon/output.rs"),
        terminal.join("daemon/output/input.rs"),
    ] {
        let words = tokens(&source(&path));
        for forbidden in [
            "UnixTransport",
            "UnixStream",
            "UnixOutputConnector",
            "connect_unix",
            "hello_for_socket",
            "LocalProfile",
            "LocalConnectionFactory",
            "read_token",
            "try_clone",
        ] {
            assert!(
                !words.iter().any(|word| word == forbidden),
                "{} must delegate native carrier setup ({forbidden})",
                path.display()
            );
        }
    }
    let daemon = app_root("octarium-daemon").join("src/ipc");
    for relative in ["control/serve.rs", "pty_lane/pump.rs"] {
        let path = daemon.join(relative);
        let words = tokens(&source(&path));
        for forbidden in ["UnixTransport", "UnixStream", "try_clone", "connect_unix"] {
            assert!(
                !words.iter().any(|word| word == forbidden),
                "{} must accept native I/O handles ({forbidden})",
                path.display()
            );
        }
    }
}

#[test]
fn daemon_pty_driver_does_not_own_connection_admission() {
    let path = app_root("octarium-daemon").join("src/ipc/pty_lane/pump.rs");
    let words = tokens(&source(&path));
    for forbidden in [
        "Bind",
        "credential",
        "OutputGrant",
        "authorize",
        "auth",
        "security",
        "admission",
        "output_admission",
        "redeem",
    ] {
        assert!(
            !words.iter().any(|word| word == forbidden),
            "{} must consume an authorized OutputLease, not own admission ({forbidden})",
            path.display()
        );
    }
}

#[test]
fn service_dependency_guard_checks_paths_and_imports_without_matching_prose() {
    for input in [
        "use gpui_kit::component::dock::DockAreaState;",
        "use gpui_kit as kit;",
        "type State = gpui_component::dock::PanelState;",
        "use gpui_base::dock::PanelInfo;",
        "use gpui_pre::Pixels;",
        "use crate::ui::workspace::snapshot;",
        "use crate::{domain, ui as views};",
        "use super::super::{ui, domain};",
        "fn capture() { crate::ui::capture(); }",
        "mod ui;",
    ] {
        assert!(
            !service_dependencies_are_ui_neutral(input),
            "must reject UI dependency: {input}"
        );
    }
    assert!(service_dependencies_are_ui_neutral(
        "// GPUI bridge lives in gpui_kit and crate::ui.\nuse serde::{Deserialize, Serialize};\nlet label = \"gpui_kit::PanelState\";\nstruct UiStateV3 { dock: DockSnapshot }"
    ));
}

#[test]
fn workspace_and_persistence_contracts_have_no_ui_dependencies() {
    for owner in ["workspaces", "persistence"] {
        let directory = member_source("octarium-store", owner);
        assert!(directory.is_dir(), "{} must exist", directory.display());
        for file in rust_files(&directory) {
            assert!(
                service_dependencies_are_ui_neutral(&source(&file)),
                "{} must use neutral snapshot data; GPUI adapters belong under ui",
                file.display()
            );
        }
    }
}

#[test]
fn retired_flat_ui_package_is_gone() {
    // The legacy `octarium-ui` package was a re-export facade plus three
    // capability owners. Each capability now lives with its real owner, so a
    // reintroduced facade crate, dependency edge or feature gate is a
    // regression rather than a build convenience.
    let workspace = workspace_root();
    for name in ["crates/ui/Cargo.toml", "ui/Cargo.toml"] {
        let legacy = workspace.join(name);
        assert!(
            !legacy.exists(),
            "{} must stay retired; edit the owning crate instead",
            legacy.display()
        );
    }
    let root = fs::read_to_string(workspace.join("Cargo.toml")).unwrap();
    assert!(
        !root.lines().any(declares_flat_ui_package),
        "the root workspace must not declare the retired octarium-ui package"
    );
    let mut manifests: Vec<PathBuf> = Vec::new();
    for group in MEMBER_GROUPS {
        for entry in fs::read_dir(workspace.join(group)).unwrap().flatten() {
            let manifest = entry.path().join("Cargo.toml");
            if manifest.is_file() {
                manifests.push(manifest);
            }
        }
    }
    assert!(!manifests.is_empty(), "workspace members must be readable");
    for manifest in manifests {
        let text = fs::read_to_string(&manifest).unwrap();
        assert!(
            !text.lines().any(declares_flat_ui_package),
            "{} must not depend on the retired octarium-ui package",
            manifest.display()
        );
        assert!(
            !text
                .split(|c: char| c.is_whitespace() || "[]\"',=(){}".contains(c))
                .any(|token| token == "dep:octarium-ui"),
            "{} must not gate a feature on the retired octarium-ui package",
            manifest.display()
        );
    }
}

fn declares_flat_ui_package(line: &str) -> bool {
    line.trim()
        .strip_prefix("octarium-ui")
        .is_some_and(|rest| rest.starts_with(" =") || rest.starts_with(".workspace"))
}

// Inspect declarations and allow continued feature lists. Reject aliases and
// other multiline syntax until the scanner can account for their edges.
// Shared external crates must be declared once in the workspace table. An
// inline version or feature list in a single member silently forks the build
// graph: base64 0.22 once shipped beside 0.23 this way.
#[test]
fn external_dependencies_shared_by_multiple_crates_use_the_workspace_table() {
    let root = workspace_root();
    let mut manifests = Vec::new();
    for group in ["apps", "crates", "ui", "agents"] {
        collect_manifests(&root.join(group), &mut manifests);
    }
    assert!(!manifests.is_empty(), "no member manifests found");

    let mut declared: BTreeMap<String, BTreeSet<PathBuf>> = BTreeMap::new();
    let mut inline = Vec::new();
    for path in manifests {
        let manifest = source(&path);
        let mut section = "";
        for line in manifest.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                section = line.trim_start_matches('[').trim_end_matches(']');
                continue;
            }
            let dependencies = section == "dependencies"
                || section == "dev-dependencies"
                || section == "build-dependencies"
                || section.ends_with(".dependencies")
                || section.ends_with(".dev-dependencies")
                || section.ends_with(".build-dependencies");
            if !dependencies {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().trim_matches('"');
            let name = key.split('.').next().unwrap_or_default();
            if name.is_empty() || name.starts_with("octarium-") {
                continue;
            }
            declared
                .entry(name.to_owned())
                .or_default()
                .insert(path.clone());
            let workspace = key.contains(".workspace") || value.contains("workspace = true");
            if !workspace {
                inline.push((name.to_owned(), path.clone(), line.to_owned()));
            }
        }
    }

    let mut offenders = Vec::new();
    for (name, manifests) in &declared {
        if manifests.len() < 2 {
            continue;
        }
        for (inline_name, path, line) in &inline {
            if inline_name == name {
                offenders.push(format!("{}: {line}", path.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "external crates declared by multiple members must use the workspace table:\n{}",
        offenders.join("\n")
    );
}

fn collect_manifests(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // `target` is build output, and a dotted directory is local tooling
            // scratch: neither is a workspace member, whatever it writes.
            if path
                .file_name()
                .is_some_and(|name| name == "target" || name.to_string_lossy().starts_with('.'))
            {
                continue;
            }
            collect_manifests(&path, out);
        } else if path.file_name().is_some_and(|name| name == "Cargo.toml") {
            out.push(path);
        }
    }
}

fn production_dependencies(manifest: &str) -> BTreeSet<String> {
    let mut section = "";
    let mut dependencies = BTreeSet::new();
    let mut features_open = false;
    for line in manifest.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if features_open {
            if matches!(line, "] }" | "]}") {
                features_open = false;
            } else {
                let feature = line.trim_end_matches(',');
                assert!(
                    feature
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .is_some_and(|name| !name.is_empty() && !name.contains(['"', '='])),
                    "unreviewed multiline dependency declaration: {line}"
                );
            }
            continue;
        }
        if line.starts_with('[') {
            section = line.trim_start_matches('[').trim_end_matches(']');
            assert!(
                !section.contains("dependencies."),
                "dependency subtables need reviewed parsing: {section}"
            );
            continue;
        }
        let production = section == "dependencies"
            || section == "build-dependencies"
            || section.ends_with(".dependencies")
            || section.ends_with(".build-dependencies");
        if !production {
            continue;
        }
        let (key, value) = line.split_once('=').expect("dependency declaration");
        features_open = value.trim_start().starts_with('{') && value.ends_with("features = [");
        assert!(
            !value.contains("package")
                && !value.ends_with(['{', ','])
                && (!value.ends_with('[') || features_open),
            "aliased/multiline dependency needs reviewed parsing: {line}"
        );
        dependencies.insert(
            key.trim()
                .trim_matches('"')
                .split('.')
                .next()
                .unwrap()
                .into(),
        );
    }
    assert!(!features_open, "unclosed dependency feature list");
    dependencies
}

#[test]
fn shared_production_paths_cannot_point_back_to_features() {
    // Shared layers and the session owner may not acquire reverse or unreviewed
    // production edges. Dev-only backend fixtures intentionally stay outside.
    let owners: &[(&str, &[&str])] = &[
        (
            "octarium-ui-theme",
            &["nsh-base", "nsh-core", "octarium-domain"],
        ),
        (
            "octarium-ui-component",
            &["nsh-base", "nsh-core", "octarium-ui-theme"],
        ),
        // Ropey shares UTF-8 prefixes across stream drafts; url validates persisted browser URLs.
        (
            "octarium-domain",
            &["flate2", "ropey", "serde", "serde_json", "url"],
        ),
        // `nsh-base` only adapts the editor highlighter; `octarium-sync`
        // supplies neutral lock-poison recovery for accepted registry snapshots.
        (
            "octarium-ui-syntax",
            &["nsh-base", "octarium-sync", "syntect"],
        ),
        // Files owns tree and editor behavior. Creation uses typed client IPC on
        // the acquired lane supplied by the app. Features may manage their own storage.
        (
            "octarium-ui-files",
            &[
                "nsh-base",
                "nsh-core",
                "octarium-api",
                "octarium-domain",
                "octarium-i18n",
                "octarium-protocol",
                "octarium-sync",
                "octarium-ui-component",
                "octarium-ui-ipc",
                "octarium-ui-plugin",
                "octarium-ui-plugin-wire",
                "octarium-ui-runtime",
                "octarium-ui-store",
                "octarium-ui-syntax",
                "octarium-ui-text",
                "octarium-ui-theme",
                "octarium-ui-window",
                "octarium-wire",
                "serde",
                "serde_json",
                "tokio",
            ],
        ),
        // Terminal binds typed requests and output to the lane supplied by the app.
        // Transport and protocol supply the binary carrier and frame types.
        (
            "octarium-ui-terminal",
            &[
                "alacritty_terminal",
                "base64",
                "image",
                "nsh-base",
                "tokio",
                "octarium-api",
                "octarium-domain",
                // Terminal owns its localized tab and body presentation.
                "octarium-i18n",
                "octarium-logging",
                "octarium-protocol",
                // Runtime/readiness/mailbox locks share neutral recovery.
                "octarium-sync",
                "octarium-transport",
                "octarium-ui-component",
                "octarium-ui-ipc",
                "octarium-ui-plugin",
                "octarium-ui-plugin-wire",
                "octarium-ui-store",
                "octarium-ui-text",
                "octarium-ui-theme",
                "octarium-ui-window",
                "octarium-wire",
                "nsh-core",
                "objc2",
                "objc2-app-kit",
                "objc2-foundation",
                "serde",
                "serde_json",
            ],
        ),
        (
            "octarium-ui-browser",
            &[
                "nsh-base",
                "nsh-core",
                "octarium-api",
                "octarium-domain",
                "octarium-i18n",
                "octarium-ui-component",
                "octarium-ui-ipc",
                "octarium-ui-plugin",
                "octarium-ui-plugin-wire",
                "octarium-ui-theme",
                "octarium-ui-window",
                "octarium-wire",
                "serde_json",
            ],
        ),
        (
            "octarium-ui-git",
            &[
                "nsh-base",
                "nsh-core",
                "octarium-api",
                "octarium-domain",
                "octarium-i18n",
                "octarium-sync",
                "octarium-ui-component",
                "octarium-ui-ipc",
                "octarium-ui-plugin",
                "octarium-ui-plugin-wire",
                "octarium-ui-runtime",
                "octarium-ui-theme",
                "octarium-ui-window",
                "octarium-wire",
                "serde_json",
                "tokio",
            ],
        ),
        // Settings owns its own selection, worker, and single-JSON persistence
        // integration, and may call `octarium-store` directly for its data.
        (
            "octarium-ui-settings",
            &[
                "nsh-base",
                "nsh-core",
                "octarium-api",
                "octarium-domain",
                "octarium-i18n",
                "octarium-store",
                "octarium-ui-component",
                "octarium-ui-syntax",
                "octarium-ui-theme",
                "octarium-ui-window",
                "tokio",
            ],
        ),
        (
            "octarium-ui-sessions",
            &[
                // Attachment worker: original image wire/clipboard encoding and
                // PNG encoding of admitted pixels, not a second decoder policy.
                "base64",
                "image",
                // Unix-only O_NOFOLLOW/O_NONBLOCK for race-safe local imports.
                "libc",
                "nsh-core",
                "octarium-api",
                // Sessions drives command and detail exchanges on the acquired lane.
                "octarium-domain",
                // Owner-local bounded history diagnostics; logging never links UI.
                "octarium-logging",
                // Draft/acknowledgment queues share neutral recovery.
                "octarium-sync",
                "octarium-ui-component",
                "octarium-ui-ipc",
                "octarium-ui-message",
                // Workspace window lifecycle contract, shared by feature plugins.
                "octarium-ui-plugin",
                "octarium-ui-plugin-wire",
                "octarium-ui-runtime",
                "octarium-ui-store",
                // Shared bounded image admission, resident leases and preview;
                // ui-text has no reverse Sessions dependency.
                "octarium-ui-text",
                "octarium-wire",
                "serde",
                // Worker-owned UTF-8 attachment framing, also native protocol values.
                "serde_json",
                // Session draft store queue workers.
                "tokio",
                // macOS-only, for the composer host and views.
                "nsh-base",
                "objc2",
                "objc2-app-kit",
                "objc2-foundation",
                "octarium-i18n",
                "octarium-ui-theme",
                "octarium-ui-window",
            ],
        ),
        (
            "octarium-ui-message",
            &[
                "base64",
                "markdown",
                "nsh-base",
                "nsh-core",
                "octarium-api",
                "octarium-domain",
                "octarium-i18n",
                "octarium-ui-component",
                "octarium-ui-text",
                "octarium-ui-theme",
                "serde",
                "serde_json",
            ],
        ),
    ];
    for (owner, allowed) in owners {
        let path = member_path(owner).join("Cargo.toml");
        let manifest = fs::read_to_string(&path).unwrap();
        let declared = production_dependencies(&manifest);
        let allowed: BTreeSet<_> = allowed.iter().map(|name| name.to_string()).collect();
        assert!(
            declared.is_subset(&allowed),
            "{} introduces a reverse or unreviewed production edge: {:?}",
            path.display(),
            declared.difference(&allowed).collect::<Vec<_>>()
        );
    }
}

#[test]
fn declaration_guard_includes_target_and_build_edges_but_excludes_dev_fixtures() {
    let declarations = production_dependencies(
        r#"
[dependencies]
octarium-ui.workspace = true
[build-dependencies]
octarium-domain.workspace = true
[target.'cfg(unix)'.dependencies]
octarium-ui-sessions.workspace = true
[target.'cfg(windows)'.build-dependencies]
octarium-ui-files.workspace = true
[dev-dependencies]
octarium-host.workspace = true
[target.'cfg(unix)'.dev-dependencies]
octarium-ui-terminal.workspace = true
"#,
    );
    assert_eq!(
        declarations,
        BTreeSet::from([
            "octarium-ui".into(),
            "octarium-domain".into(),
            "octarium-ui-sessions".into(),
            "octarium-ui-files".into(),
        ])
    );
    for hidden in [
        "[dependencies]\nshared = { package = \"octarium-ui-sessions\", version = \"*\" }",
        "[dependencies.shared]\npackage = \"octarium-ui-sessions\"",
        "[dependencies]\nshared = {\npackage = \"octarium-ui-sessions\"\n}",
    ] {
        assert!(std::panic::catch_unwind(|| production_dependencies(hidden)).is_err());
    }
}

#[test]
fn retired_shallow_ui_crates_stay_gone() {
    // App selection, shell layout and navigation values live with the client;
    // shared NSH recipes live in ui-theme. A revived crate is a second owner.
    let workspace = workspace_root();
    for retired in RETIRED_UI_CRATES {
        for group in ["crates", "crates/ui", "ui"] {
            let dir = workspace.join(group).join(member_dir(retired));
            assert!(!dir.exists(), "{} must stay retired", dir.display());
        }
    }
    let mut manifests = vec![workspace.join("Cargo.toml")];
    for group in MEMBER_GROUPS {
        for entry in fs::read_dir(workspace.join(group)).unwrap().flatten() {
            let manifest = entry.path().join("Cargo.toml");
            if manifest.is_file() {
                manifests.push(manifest);
            }
        }
    }
    for manifest in manifests {
        let text = fs::read_to_string(&manifest).unwrap();
        for retired in RETIRED_UI_CRATES {
            assert!(
                !text
                    .split(|c: char| c.is_whitespace() || "[]\"',=(){}:.".contains(c))
                    .any(|token| token == *retired),
                "{} must not reference retired {retired}",
                manifest.display()
            );
        }
    }
}

fn imports_path_word(input: &str, forbidden: &[&str]) -> bool {
    let words = tokens(input);
    words.iter().enumerate().any(|(index, word)| {
        word == "use"
            && words[index + 1..]
                .iter()
                .take_while(|word| word.as_str() != ";")
                .any(|word| forbidden.contains(&word.as_str()))
    })
}

fn references_app(input: &str) -> bool {
    imports_path_word(input, &["app"]) || has_sequence(&tokens(input), &["nsh", ":", ":", "app"])
}

fn references_crate_module(input: &str, module: &str) -> bool {
    imports_path_word(input, &[module])
        || has_sequence(&tokens(input), &["crate", ":", ":", module])
}

#[test]
fn client_owner_layers_import_one_way() {
    let root = client_root().join("src");
    let mut window = rust_files(&root.join("nsh/window"));
    window.push(root.join("nsh/window.rs"));
    let mut ui = rust_files(&root.join("nsh/ui"));
    ui.push(root.join("nsh/ui.rs"));
    let mut runtime = rust_files(&root.join("runtime"));
    runtime.push(root.join("runtime.rs"));
    let mut app = rust_files(&root.join("nsh/app"));
    app.push(root.join("nsh/app.rs"));
    for path in ui
        .iter()
        .chain(&window)
        .chain(&runtime)
        .filter(|path| !is_test_module_file(path))
    {
        assert!(
            !references_app(&source(path)),
            "{} must not point back to the composition root",
            path.display()
        );
    }
    for path in window.iter().filter(|path| !is_test_module_file(path)) {
        assert!(
            !imports_path_word(&source(path), &["ui"]),
            "{} is window state and must not import the ui layer; move the value to window",
            path.display()
        );
    }
    for path in ui
        .iter()
        .chain(&app)
        .filter(|path| !is_test_module_file(path))
    {
        let text = source(path);
        assert!(
            !references_crate_module(&text, "runtime"),
            "{} is ui and must reach worker state through window, not runtime",
            path.display()
        );
        assert!(
            !imports_path_word(&text, &["octarium_store", "octarium_wire"]),
            "{} is ui and must receive layout/transport values through window, not persistence or wire",
            path.display()
        );
    }
    for path in runtime.iter().filter(|path| !is_test_module_file(path)) {
        assert!(
            !references_crate_module(&source(path), "nsh"),
            "{} is runtime and must not depend on the NSH desktop implementation",
            path.display()
        );
    }
}

#[test]
fn layer_guard_detects_grouped_and_inline_imports() {
    assert!(references_app("use crate::nsh::{app::App, window};"));
    assert!(references_app("crate::nsh::app::app();"));
    assert!(!references_app("// use crate::nsh::app;\nlet app = 1;"));
    assert!(imports_path_word(
        "use crate::nsh::{window::ViewState, ui::dock::pane::Pane};",
        &["ui"]
    ));
    assert!(references_crate_module(
        "fn f() { use crate::runtime::session::history::Navigation; }",
        "runtime"
    ));
    assert!(references_crate_module(
        "use crate::{runtime::Connection, ipc};",
        "runtime"
    ));
    assert!(references_crate_module(
        "crate::runtime::Connection::new()",
        "runtime"
    ));
    assert!(references_crate_module(
        "use crate::{nsh::window, ipc};",
        "nsh"
    ));
    assert!(references_crate_module("crate::nsh::window::open()", "nsh"));
    assert!(!references_crate_module(
        "use octarium_ui_files::view;",
        "nsh"
    ));
    assert!(!imports_path_word(
        "use crate::nsh::window::ViewState; use octarium_ui_files::view;",
        &["ui"]
    ));
    assert!(!references_crate_module(
        "// use crate::runtime::Connection;",
        "runtime"
    ));
}

#[test]
fn runtime_does_not_import_migrated_features() {
    // Every vertical feature crate migrated onto `octarium-ui-runtime::FeatureRuntime`
    // is permanently banned from `apps/octarium-client/src/runtime/`.
    let root = client_root().join("src");
    assert!(
        !root.join("runtime/session.rs").exists(),
        "runtime/session.rs must stay retired inside octarium-ui-sessions"
    );
    let mut runtime = rust_files(&root.join("runtime"));
    runtime.push(root.join("runtime.rs"));
    let migrated = [
        "octarium_ui_browser",
        "octarium_ui_git",
        "octarium_ui_terminal",
        "octarium_ui_files",
        "octarium_ui_sessions",
        "octarium_ui_settings",
        "octarium_ui_subagents",
    ];
    for path in runtime
        .into_iter()
        .filter(|path| !is_test_module_file(path))
    {
        for word in tokens(&source(&path)) {
            assert!(
                !migrated.contains(&word.as_str()),
                "{} must not import migrated feature crate {word}; dispatch via octarium-ui-runtime",
                path.display()
            );
        }
    }

    let mut ipc = rust_files(&root.join("ipc"));
    ipc.push(root.join("ipc.rs"));
    assert!(
        !root.join("ipc/remote/session_detail.rs").exists(),
        "ipc/remote/session_detail.rs must stay retired outside client ipc"
    );
    for path in ipc.into_iter().filter(|path| !is_test_module_file(path)) {
        let content = source(&path);
        let prod = content.split("#[cfg(test)]").next().unwrap_or_default();
        for word in tokens(prod) {
            assert!(
                !migrated.contains(&word.as_str()),
                "{} must not import migrated feature crate {word}; bind feature owners in the plugin crates via WorkspaceAccess",
                path.display()
            );
        }
    }
}

#[test]
fn workspace_mounts_runtime_feature_registry() {
    let root = workspace_root();
    assert!(
        !root
            .join("apps/octarium-client/src/ipc/archive.rs")
            .exists(),
        "apps/octarium-client/src/ipc/archive.rs must stay retired inside octarium-ui-workspace"
    );
    let client_runtime = source(&root.join("apps/octarium-client/src/runtime.rs"));
    let client_prod = client_runtime
        .split("#[cfg(test)]")
        .next()
        .unwrap_or_default();
    assert!(
        !tokens(client_prod)
            .iter()
            .any(|word| word == "FeatureRegistry"),
        "apps/octarium-client/src/runtime.rs must mount FeatureRegistry inside WorkspaceRuntime rather than owning it directly"
    );

    let daemon_dir = root.join("apps/octarium-client/src/daemon");
    let mut daemon_files = rust_files(&daemon_dir);
    daemon_files.push(root.join("apps/octarium-client/src/daemon.rs"));
    for path in daemon_files
        .into_iter()
        .filter(|path| !is_test_module_file(path))
    {
        let words = tokens(&source(&path));
        for forbidden in [
            "nsh",
            "nsh_core",
            "runtime",
            "ClientPreferenceStore",
            "octarium_ui_browser",
            "octarium_ui_files",
            "octarium_ui_git",
            "octarium_ui_sessions",
            "octarium_ui_terminal",
            "octarium_ui_settings",
            "octarium_ui_subagents",
        ] {
            assert!(
                !words.iter().any(|word| word == forbidden),
                "{} must keep host, runtime, and feature plugins out of daemon access ({forbidden})",
                path.display()
            );
        }
    }

    let ws_runtime = source(&root.join("ui/workspace/src/runtime.rs"));
    let ws_prod = ws_runtime.split("#[cfg(test)]").next().unwrap_or_default();
    assert!(
        tokens(ws_prod).iter().any(|word| word == "FeatureRegistry"),
        "ui/workspace/src/runtime.rs must own FeatureRegistry"
    );
}

#[test]
fn window_lifecycle_mounts_plugins_through_workspace() {
    let root = workspace_root();
    let window_src = source(&root.join("apps/octarium-client/src/nsh/window.rs"));
    let view_state_body = window_src
        .split("pub(crate) struct ViewState {")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .expect("ViewState struct body present");
    let window_tokens = tokens(view_state_body);
    for retired in [
        "terminal_mounts",
        "terminal_focus",
        "file_composing",
        "file_navigation",
        "file_creation",
        "file_mutation",
        "host_custody",
        "send_flight",
        "workspace_creation",
        "first_send",
    ] {
        assert!(
            !window_tokens.iter().any(|word| word == retired),
            "ViewState in nsh/window.rs must not own migrated peer feature field {retired}"
        );
    }

    let lifecycle_src = source(&root.join("apps/octarium-client/src/nsh/window/lifecycle.rs"));
    let lifecycle_prod = lifecycle_src
        .split("#[cfg(test)]")
        .next()
        .unwrap_or_default();
    let lifecycle_tokens = tokens(lifecycle_prod);
    for direct in [
        "poll_file_name",
        "poll_file_navigation",
        "dispatch_created_sessions",
        "poll_workspace_creation",
        "poll_first_send",
        "drain_session_acknowledgements",
        "reconcile_session_hosts",
        "cleanup_session_hosts",
    ] {
        assert!(
            !lifecycle_tokens.iter().any(|word| word == direct),
            "nsh/window/lifecycle.rs must not directly schedule {direct}; mount via WorkspaceWindowMount"
        );
    }
}

/// AppKit is the client's platform adaptation, not a feature-crate concern.
///
/// The composition root owns the retained `NSView`s, their input and IME
/// handling, the pasteboard and focus. Feature crates contribute the
/// platform-neutral protocol those views speak, so a feature crate naming an
/// `objc2` binding again would leak a platform type back into its surface and
/// split native input custody across two owners.
#[test]
fn platform_bindings_stay_in_the_client_root() {
    let workspace = workspace_root();
    let root = workspace.join("apps").join("octarium-client");

    let mut manifests = vec![workspace.join("Cargo.toml")];
    for group in MEMBER_GROUPS {
        for entry in fs::read_dir(workspace.join(group)).unwrap().flatten() {
            let path = entry.path();
            if path.starts_with(&root) {
                continue;
            }
            let manifest = path.join("Cargo.toml");
            if manifest.is_file() {
                manifests.push(manifest);
            }
        }
    }
    for manifest in manifests {
        let text = fs::read_to_string(&manifest).unwrap();
        assert!(
            !tokens(&text)
                .iter()
                .any(|word| word == "objc2" || word.starts_with("objc2-")),
            "{} must not depend on AppKit bindings; the client root owns native views",
            manifest.display()
        );
    }

    for group in MEMBER_GROUPS {
        for entry in fs::read_dir(workspace.join(group)).unwrap().flatten() {
            let dir = entry.path();
            if dir.starts_with(&root) || !dir.join("src").is_dir() {
                continue;
            }
            for path in rust_files(&dir.join("src")) {
                assert!(
                    !tokens(&source(&path))
                        .iter()
                        .any(|word| word.starts_with("objc2")),
                    "{} names AppKit bindings; keep platform views in the client",
                    path.display()
                );
            }
        }
    }
}

/// The wire crate is the boundary an external plugin is compiled against: a
/// foundation dependency set and plain data only.
#[test]
fn ui_plugin_wire_stays_plain_data_on_foundation_contracts() {
    let root = workspace_root();
    let manifest = root.join("ui/plugin-wire/Cargo.toml");
    let allowed = ["octarium-api", "octarium-domain", "serde", "serde_json"];
    for dependency in production_dependencies(&source(&manifest)) {
        assert!(
            allowed.contains(&dependency.as_str()),
            "UI Plugin Wire must not depend on {dependency}"
        );
    }
    let forbidden = [
        "Rc<",
        "Arc<",
        "AnyElement",
        "Signal<",
        "Memo<",
        "Owner",
        "PanePayload",
    ];
    for path in rust_files(&root.join("ui/plugin-wire/src")) {
        let text = fs::read_to_string(&path).unwrap();
        let code: String = text
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .flat_map(|line| line.split("//").next())
            .collect();
        for word in forbidden {
            assert!(
                !code.contains(word),
                "{} must not name {word}: the wire crosses into another process",
                path.display()
            );
        }
    }
}
