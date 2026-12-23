//! Structural module-boundary guards introduced by the `octarium-client` reorganization.

use std::path::PathBuf;

use super::{
    rust_layout::mask_test_items,
    scanner::{
        client_root, code_only, is_test_module_file, masked_source, rust_files, source, tokens,
    },
};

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
    ] {
        assert!(
            !src.join(retired).exists(),
            "retired client module path remains: src/{retired}"
        );
    }
}

#[test]
fn composition_root_stays_nsh_widget_free() {
    let files = production_files("composition");
    assert!(!files.is_empty(), "src/composition must exist");
    for path in files {
        let code = code_only(&mask_test_items(&source(&path)));
        assert!(
            !contains_module_reference(&code, &["crate", "nsh"]),
            "{} must not depend back on crate::nsh",
            path.display()
        );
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
        for forbidden in ["nsh", "ipc", "daemon"] {
            assert!(
                !contains_module_reference(&code, &["crate", forbidden]),
                "{} must not depend up on crate::{forbidden}",
                path.display()
            );
        }
    }
}

#[test]
fn nsh_shell_hosts_and_projects_form_an_acyclic_dag() {
    for path in production_files("nsh/shell") {
        let code = code_only(&mask_test_items(&source(&path)));
        for forbidden in ["sidebar", "hosts", "projects"] {
            assert!(
                !contains_module_reference(&code, &["crate", "nsh", forbidden])
                    && !contains_module_reference(&code, &["super", forbidden])
                    && !contains_module_reference(&code, &[forbidden, ""]),
                "{} must not reference nsh::{forbidden}; keep shell below feature modals",
                path.display()
            );
        }
    }

    for (owner, forbidden_peers) in [
        ("nsh/hosts", ["projects", "sidebar"]),
        ("nsh/projects", ["hosts", "sidebar"]),
    ] {
        for path in production_files(owner) {
            let code = code_only(&mask_test_items(&source(&path)));
            for forbidden in forbidden_peers {
                assert!(
                    !contains_module_reference(&code, &["crate", "nsh", forbidden])
                        && !contains_module_reference(&code, &["super", forbidden]),
                    "{} must not cross-depend on nsh::{forbidden}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn git_workspace_summary_logic_stays_in_ui_git() {
    let titlebar = code_only(&source(&client_root().join("src/nsh/shell/titlebar.rs")));
    assert!(
        !titlebar.contains("GitPresence"),
        "titlebar.rs must not inspect raw GitPresence states"
    );
    for panel_rel in ["ui/sessions/src/surface.rs", "ui/terminal/src/surface.rs"] {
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
            "octarium_ui_files::create::coordinator",
            "octarium_ui_git::plugin::install",
            "octarium_ui_sessions::plugin::build",
            "octarium_ui_sessions::controller::creation",
            "octarium_ui_sessions::controller::naming",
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
            !code.contains("octarium_ui_files::plugin::build"),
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
