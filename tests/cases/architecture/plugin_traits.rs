//! Feature-crate ownership: a feature publishes its window kind and its store,
//! and the client composes them without either naming the other's types.

use super::scanner::{
    client_root, is_test_module_file, member_path, member_source, rust_files, source, tokens,
};

/// The crates that own a workspace resource and publish a window kind for it.
const FEATURE_CRATES: &[&str] = &[
    "octarium-ui-browser",
    "octarium-ui-files",
    "octarium-ui-git",
    "octarium-ui-sessions",
    "octarium-ui-terminal",
];

/// Store types a feature owns. The client holds them through `StoreSlots` and
/// never names them, so a store cannot leak back into the window model.
const FEATURE_STORES: &[&str] = &["GitStore", "FilesStore", "SessionsStore"];

fn production_sources(member: &str) -> Vec<String> {
    rust_files(&member_source(member, ""))
        .into_iter()
        .filter(|path| !is_test_module_file(path))
        .map(|path| source(&path))
        .collect()
}

#[test]
fn feature_crates_define_no_kind_host_traits() {
    // A per-feature `*KindHost` restated the window actions a tab needs, so every
    // kind carried its own resolver. A kind now asks the window for one
    // capability host per concern.
    for member in FEATURE_CRATES {
        for source in production_sources(member) {
            let words = tokens(&source);
            for pair in words.windows(2) {
                assert!(
                    !(pair[0] == "trait" && pair[1].ends_with("KindHost")),
                    "{member} defines the behaviour trait {}; use the window capability hosts",
                    pair[1]
                );
            }
        }
    }
}

#[test]
fn feature_crates_do_not_depend_on_each_other() {
    for member in FEATURE_CRATES {
        let manifest = source(&member_path(member).join("Cargo.toml"));
        for other in FEATURE_CRATES {
            if other == member {
                continue;
            }
            let depends = manifest.lines().any(|line| {
                line.trim_start()
                    .strip_prefix(other)
                    .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric()))
            });
            assert!(
                !depends,
                "{member} must not depend on {other}; share the contract through a foundation crate"
            );
        }
    }
}

#[test]
fn client_names_no_feature_store_type() {
    for path in rust_files(&client_root().join("src")) {
        if is_test_module_file(&path) {
            continue;
        }
        let words = tokens(&source(&path));
        for store in FEATURE_STORES {
            assert!(
                !words.iter().any(|word| word == store),
                "{} names {store}; the window holds feature stores through StoreSlots",
                path.display()
            );
        }
    }
}
