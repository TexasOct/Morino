//! Business-boundary ratchets for the client and the surface kernel.
//!
//! The target is a plugin-agnostic host: no client-side `*SurfacePort`, no
//! business `*Model` trait implementation outside the one tracked migration
//! site, and no feature view in the future `AppHost`.

use std::path::{Path, PathBuf};

use super::scanner::{client_root, code_only, source};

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
