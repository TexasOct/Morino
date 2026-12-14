use super::{
    UI_CRATES,
    scanner::{
        client_root, code_only, has_sequence, is_test_module_file, masked_source, member_source,
        production_rust_files, rust_files, source, tokens, workspace_root,
    },
};

fn exposes_open_app(words: &[String]) -> bool {
    exposes_public_entry(words, "open_app")
}

fn exposes_public_entry(words: &[String], name: &str) -> bool {
    if has_sequence(words, &["pub", "fn", name]) {
        return true;
    }
    words.windows(2).enumerate().any(|(index, window)| {
        if window[0] != "pub" || window[1] != "use" {
            return false;
        }
        let statement = &words[index + 2..];
        let Some(end) = statement.iter().position(|word| word == ";") else {
            return false;
        };
        statement[..end].iter().enumerate().any(|(index, word)| {
            word == name && [";", ",", "}"].contains(&statement[index + 1].as_str())
        })
    })
}

// Implementation includes are forbidden. The scoped performance fixture and
// the syntax crate's exact build-generated resource table are data exceptions.
// More complex cfg expressions and out-of-line test modules need explicit review.
fn production_include_free(input: &str) -> bool {
    production_include_free_in(input, None)
}

fn production_include_free_in(input: &str, generated_file: Option<&str>) -> bool {
    let words = tokens(input);
    let code = code_only(input);
    let identifier_byte = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let mut include_offsets = code.match_indices("include").filter_map(|(offset, _)| {
        let before = offset.checked_sub(1).map(|i| code.as_bytes()[i]);
        let after = code.as_bytes().get(offset + "include".len()).copied();
        (!before.is_some_and(identifier_byte) && !after.is_some_and(identifier_byte))
            .then_some(offset)
    });
    let mut test_scopes = Vec::new();
    for (index, word) in words.iter().enumerate() {
        if word == "{" {
            let starts_test_module = index >= 9
                && has_sequence(
                    &words[index - 9..index - 2],
                    &["#", "[", "cfg", "(", "test", ")", "]"],
                )
                && words[index - 2] == "mod";
            test_scopes.push(starts_test_module || test_scopes.last().copied().unwrap_or(false));
        } else if word == "}" {
            test_scopes.pop();
        } else if word == "include" {
            let offset = include_offsets.next().expect("include token offset");
            if words.get(index + 1).is_some_and(|next| next == "!") {
                let end = code[offset..].find(';').map(|end| offset + end);
                let allowed = end.is_some_and(|end| {
                    let invocation = &input[offset..end];
                    (test_scopes.last().copied().unwrap_or(false)
                        && is_performance_fixture_include(invocation))
                        || generated_file
                            .is_some_and(|name| is_generated_include(invocation, "OUT_DIR", name))
                });
                if !allowed {
                    return false;
                }
            }
        }
    }
    true
}

fn is_performance_fixture_include(invocation: &str) -> bool {
    is_generated_include(
        invocation,
        "CARGO_MANIFEST_DIR",
        "/tests/fixtures/session_performance_fixture.rs",
    )
}

fn is_generated_include(invocation: &str, environment: &str, filename: &str) -> bool {
    let comments_removed = masked_source(invocation, false);
    let pieces: Vec<_> = comments_removed.split('"').collect();
    let mut words = tokens(invocation);
    words.retain(|word| word != ",");
    pieces.len() == 5
        && pieces[1] == environment
        && pieces[3] == filename
        && words == tokens("include!(concat!(env!()))")
}

fn is_test_or_support_gate(attr: &str) -> bool {
    attr.contains("cfg(test)")
        || attr.contains("feature = \"service-tests\"")
        || attr.contains("feature = \"test-support\"")
        || attr.contains("feature = \"ota-preview\"")
}

// A module's name equals its file name, so production code declares `mod foo;`
// beside `foo.rs`. `#[path]` remaps that identity and is reserved for test
// modules (`#[cfg(test)]`, `service-tests`/`test-support` seams, `tests/`, `*/tests.rs`).
fn path_registrations_without_test_gate(input: &str) -> Vec<String> {
    let code = masked_source(input, false);
    let lines: Vec<&str> = code.lines().collect();
    let mut ungated = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if !trimmed.starts_with("#[path") {
            continue;
        }
        let mut attr_lines = Vec::new();
        let mut i = index;
        let mut in_multiline_attr = false;
        while i > 0 {
            i -= 1;
            let prev = lines[i].trim();
            if prev.is_empty() && !in_multiline_attr {
                continue;
            }
            if prev.starts_with("#[") {
                attr_lines.push(prev);
                in_multiline_attr = false;
            } else if prev.ends_with(")]") || prev.ends_with(']') || in_multiline_attr {
                attr_lines.push(prev);
                in_multiline_attr = true;
            } else {
                break;
            }
        }
        let joined = attr_lines.into_iter().rev().collect::<Vec<_>>().join(" ");
        if !is_test_or_support_gate(&joined) {
            ungated.push(format!("{}: {trimmed}", index + 1));
        }
    }
    ungated
}

#[test]
fn production_modules_are_declared_by_matching_file_names() {
    let workspace = workspace_root();
    let files = production_rust_files(&workspace);
    assert!(
        files.len() > 100,
        "expected production sources under crates/*/src and apps/*/src, found {}",
        files.len()
    );
    let violations: Vec<String> = files
        .iter()
        .flat_map(|file| {
            path_registrations_without_test_gate(&source(file))
                .into_iter()
                .map(move |line| format!("{}:{line}", file.display()))
        })
        .collect();
    assert!(
        violations.is_empty(),
        "`#[path]` is reserved for test-only modules; move the file to match its module name instead:\n{}",
        violations.join("\n")
    );
}

#[test]
fn extracted_implementation_stays_under_its_owner_module() {
    let workspace = workspace_root();
    for (owner, children) in [
        ("ui/files/src/browser", &["directory_stream"][..]),
        ("ui/files/src/create", &["exchange", "receipts"]),
        ("ui/files/src/editor", &["drag"]),
        ("ui/git/src/ipc", &["exchange"]),
        ("ui/workspace/src/transport", &["exchange"]),
        ("ui/workspace/src/transport/permissions", &["exchange"]),
        ("ui/workspace/src/transport/recovery", &["exchange"]),
        ("ui/sessions/src/window/tab", &["activity", "drag"]),
        ("ui/terminal/src/daemon", &["exchange"]),
        ("ui/terminal/src/view/tab", &["activity"]),
        ("ui/window/src/window/rename", &["form"]),
        ("ui/window/src/window/close", &["confirmation"]),
        ("ui/workspace/src/registry", &["exchange", "rows"]),
        (
            "ui/workspace/src/registry/rename",
            &["naming", "project", "validation", "workspace"],
        ),
        (
            "ui/workspace/src/workspace",
            &["exchange", "members", "subscription"],
        ),
        ("ui/store/src/layout", &["dock"]),
    ] {
        let owner = workspace.join(owner);
        let parent = owner.with_extension("rs");
        let words = tokens(&source(&parent));
        for child in children {
            assert!(
                owner.join(format!("{child}.rs")).is_file(),
                "{} should contain {child}.rs",
                owner.display()
            );
            assert!(
                has_sequence(&words, &["mod", child])
                    && !has_sequence(&words, &["pub", "mod", child]),
                "{} should declare {child} as an internal module",
                parent.display()
            );
        }
    }
}

#[test]
fn path_registration_guard_separates_production_from_test_modules() {
    assert_eq!(
        path_registrations_without_test_gate("#[path = \"owner.rs\"]\nmod stream_owner;"),
        vec!["1: #[path = \"owner.rs\"]".to_string()]
    );
    assert!(
        path_registrations_without_test_gate(
            "#[cfg(test)]\n#[path = \"references/tests.rs\"]\nmod tests;"
        )
        .is_empty()
    );
    assert!(
        path_registrations_without_test_gate("// #[path = \"owner.rs\"]\nmod owner;").is_empty()
    );
    assert_eq!(
        path_registrations_without_test_gate(
            "mod a;\n#[cfg(not(test))]\n#[path = \"b/c.rs\"]\nmod c;"
        )
        .len(),
        1
    );
    assert!(
        production_rust_files(&workspace_root())
            .iter()
            .all(|path| !is_test_module_file(path))
    );
}

#[test]
fn production_include_guard_allows_only_the_scoped_performance_fixture() {
    assert!(!production_include_free("include!(\"implementation.rs\");"));
    assert!(!production_include_free(
        "#[cfg(test)] mod tests {} include!(\"implementation.rs\");"
    ));
    assert!(production_include_free(
        "#[cfg(test)] mod tests { include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/tests/fixtures/session_performance_fixture.rs\")); }"
    ));
    assert!(!production_include_free(
        "#[cfg(test)] mod tests { include!(\"shard.rs\"); }"
    ));
    assert!(!production_include_free(
        "include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/tests/fixtures/session_performance_fixture.rs\"));"
    ));
    assert!(!production_include_free(
        "#[cfg(test)] mod tests { include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/tests/fixtures/session_performance_fixture.rs\", \"extra.rs\")); }"
    ));
    assert!(!production_include_free(
        "#[cfg(test)] mod tests { include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/tests/fixtures/session_performance_fixture.rs\")); } mod app { include!(\"shard.rs\"); }"
    ));
    assert!(production_include_free(
        "// include!(\"implementation.rs\");\nmod app;"
    ));
    assert!(production_include_free(
        "#[cfg (test)] mod tests { include /* fixture */ ! ( concat! ( env! (\"CARGO_MANIFEST_DIR\"),\n\"/tests/fixtures/session_performance_fixture.rs\", ) ); }"
    ));
}

#[test]
fn generated_syntax_table_exception_does_not_admit_implementation_shards() {
    let manifest = "include!(concat!(env!(\"OUT_DIR\"), \"/bundled_syntax.rs\"));";
    assert!(!production_include_free(manifest));
    assert!(production_include_free_in(
        manifest,
        Some("/bundled_syntax.rs")
    ));
    for input in [
        "include!(\"implementation.rs\");",
        "include!(concat!(env!(\"OUT_DIR\"), \"/implementation.rs\"));",
        "include!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/bundled_syntax.rs\"));",
        "include!(concat!(env!(\"OUT_DIR\"), \"/bundled_syntax.rs\", \"/extra.rs\"));",
    ] {
        assert!(
            !production_include_free_in(input, Some("/bundled_syntax.rs")),
            "{input}"
        );
    }
    assert!(!production_include_free_in(
        &format!("{manifest}\ninclude!(\"implementation.rs\");"),
        Some("/bundled_syntax.rs")
    ));
}

#[test]
fn public_open_app_guard_requires_a_public_entry() {
    assert!(exposes_open_app(&tokens("pub fn open_app() {}")));
    assert!(exposes_open_app(&tokens("pub use launch::open_app;")));
    assert!(exposes_open_app(&tokens(
        "pub use launch::start as open_app;"
    )));
    assert!(exposes_open_app(&tokens(
        "pub /* entry point */ use launch::{open_app, Other};"
    )));
    assert!(exposes_open_app(&tokens(
        "pub use launch::{start as open_app, Other};"
    )));
    assert!(!exposes_open_app(&tokens("fn open_app() {}")));
    assert!(!exposes_open_app(&tokens("pub(crate) fn open_app() {}")));
    assert!(!exposes_open_app(&tokens(
        "pub use launch::open_app as start;"
    )));
    assert!(!exposes_open_app(&tokens("// pub fn open_app() {}")));
    assert!(!exposes_open_app(&tokens("pub use open_app::Other;")));
    assert!(!exposes_open_app(&tokens("pub use launch::open_app")));
    assert!(!exposes_open_app(&tokens(
        "pub(crate) use launch::open_app;"
    )));
}

#[test]
fn ui_uses_modules_without_implementation_includes() {
    let syntax_resources = member_source("octarium-ui-syntax", "bundled.rs");
    let file_icons = member_source("octarium-ui-files", "view/files/icons.rs");
    for file in UI_CRATES
        .iter()
        .flat_map(|owner| rust_files(&member_source(owner, "")))
    {
        assert!(
            production_include_free_in(
                &source(&file),
                if file == syntax_resources {
                    Some("/bundled_syntax.rs")
                } else if file == file_icons {
                    Some("/catppuccin.rs")
                } else {
                    None
                }
            ),
            "{} must use Rust modules, not include! implementation shards",
            file.display()
        );
    }
}

// The app root and every feature view stay host-neutral. Only `nsh::framework`
// may name a desktop host or one of its platform crates, so a feature arm
// cannot reappear in shared code unnoticed.
#[test]
fn app_and_feature_views_stay_host_neutral() {
    const HOSTS: [&str; 7] = [
        "appkit",
        "gpui",
        "gpui_platform",
        "nsh_platform_macos",
        "nsh_platform_gpui",
        "nsh_platform_ios",
        "objc2_app_kit",
    ];
    let root = client_root().join("src/nsh");
    let framework = root.join("framework");
    let framework_root = root.join("framework.rs");
    // The shell material policy maps a host to its window backdrop; matching
    // one host variant needs the feature that defines that variant.
    let material = root.join("ui/shell/material.rs");
    let mut violations = Vec::new();
    for path in rust_files(&root)
        .into_iter()
        .filter(|path| !path.starts_with(&framework) && path != &framework_root)
        .filter(|path| !is_test_module_file(path))
        .filter(|path| path != &material)
    {
        let words = tokens(&source(&path));
        for host in HOSTS {
            if words.iter().any(|word| word == host) {
                violations.push(format!("{}: {host}", path.display()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "host implementations belong behind nsh::framework:\n{}",
        violations.join("\n")
    );
}
