//! Structural module-boundary guards introduced by the `octarium-client` reorganization.

use std::path::PathBuf;

use super::scanner::{client_root, code_only, is_test_module_file, rust_files, source, tokens};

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
        let code = code_only(&source(&path));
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
        let code = code_only(&source(&path));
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
        let code = code_only(&source(&path));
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
        let code = code_only(&source(&path));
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
            let code = code_only(&source(&path));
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
        titlebar.contains("summary_for"),
        "titlebar.rs must read workspace summaries via GitState::summary_for"
    );
    assert!(
        !titlebar.contains("GitPresence"),
        "titlebar.rs must not inspect raw GitPresence states"
    );
}
