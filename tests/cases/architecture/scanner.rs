use std::{
    fs,
    path::{Path, PathBuf},
};

// Several packages have no directory matching their package name by the
// usual `octarium-` prefix strip, so the members this file scans are mapped
// explicitly. A missing directory is then a broken guard, not a silent pass.
pub(super) fn member_dir(member: &str) -> &str {
    member.strip_prefix("octarium-").unwrap_or(member)
}

#[allow(dead_code)]
pub(super) fn member_source(member: &str, relative: &str) -> PathBuf {
    member_path(member).join("src").join(relative)
}

#[allow(dead_code)]
pub(super) const MEMBER_GROUPS: [&str; 4] = ["apps", "crates", "ui", "agents"];

pub(super) fn workspace_root() -> PathBuf {
    // The same guard is also compiled as the client's direct architecture
    // integration test, so account for both `tests/` and `apps/octarium-client`.
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = if manifest.file_name().is_some_and(|name| name == "tests") {
        manifest.join("..")
    } else {
        manifest.join("../..")
    };
    fs::canonicalize(&root).unwrap_or(root)
}

pub(super) fn app_root(app: &str) -> PathBuf {
    workspace_root().join("apps").join(app)
}

/// The desktop client package, whose `src/` most boundary guards inspect.
pub(super) fn client_root() -> PathBuf {
    app_root("octarium-client")
}

pub(super) fn member_path(member: &str) -> PathBuf {
    let name = member_dir(member);
    let root = workspace_root();
    if let Some(feature) = name.strip_prefix("ui-") {
        root.join("ui").join(feature)
    } else {
        root.join("crates").join(name)
    }
}

pub(super) fn source(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

// Remove comments and quoted text before looking for Rust identifiers. In
// particular, old module names in migration comments must not trigger checks.
pub(super) fn code_only(input: &str) -> String {
    masked_source(input, true)
}

pub(super) fn masked_source(input: &str, mask_strings: bool) -> String {
    let bytes = input.as_bytes();
    let mut output = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let mut mask = true;
        if bytes[i..].starts_with(b"//") {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i..].starts_with(b"/*") {
            i += 2;
            let mut depth = 1;
            while i < bytes.len() && depth > 0 {
                if bytes[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else if bytes[i] == b'"' {
            mask = mask_strings;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
        } else if bytes[i] == b'r' {
            let mut hashes = i + 1;
            while hashes < bytes.len() && bytes[hashes] == b'#' {
                hashes += 1;
            }
            if hashes < bytes.len() && bytes[hashes] == b'"' {
                mask = mask_strings;
                i = hashes + 1;
                while i < bytes.len() {
                    if bytes[i] == b'"'
                        && bytes.get(i + 1..i + 1 + hashes - start - 1)
                            == Some(&bytes[start + 1..hashes])
                    {
                        i += 1 + hashes - start - 1;
                        break;
                    }
                    i += 1;
                }
            } else {
                i += 1;
                continue;
            }
        } else {
            i += 1;
            continue;
        }
        if !mask {
            continue;
        }
        for byte in &mut output[start..i] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    String::from_utf8(output).expect("valid UTF-8 Rust source")
}

pub(super) fn tokens(input: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut word = String::new();
    for ch in code_only(input).chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            word.push(ch);
        } else {
            if !word.is_empty() {
                result.push(std::mem::take(&mut word));
            }
            if !ch.is_whitespace() {
                result.push(ch.to_string());
            }
        }
    }
    if !word.is_empty() {
        result.push(word);
    }
    result
}

pub(super) fn has_sequence(tokens: &[String], expected: &[&str]) -> bool {
    tokens.windows(expected.len()).any(|window| {
        window
            .iter()
            .map(String::as_str)
            .eq(expected.iter().copied())
    })
}

pub(super) fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.extend(rust_files(&path));
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    files
}

pub(super) fn is_test_module_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "tests.rs")
        || path.to_string_lossy().contains("/tests/")
}

// Production sources of every crate and app, excluding test-module files.
#[allow(dead_code)]
pub(super) fn production_rust_files(workspace: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for group in MEMBER_GROUPS {
        let group_dir = workspace.join(group);
        let entries = fs::read_dir(&group_dir)
            .unwrap_or_else(|error| panic!("{}: {error}", group_dir.display()));
        for entry in entries.flatten() {
            files.extend(rust_files(&entry.path().join("src")));
        }
    }
    files.retain(|path| !is_test_module_file(path));
    files.sort();
    files
}

#[test]
fn scanner_preserves_ordinary_identifiers_containing_r() {
    assert_eq!(
        tokens("struct Resource { controller: String } mod components;"),
        [
            "struct",
            "Resource",
            "{",
            "controller",
            ":",
            "String",
            "}",
            "mod",
            "components",
            ";"
        ]
    );
}

#[test]
fn scanner_ignores_comments_and_nested_comments() {
    let input = "mod app; // mod old;\n/* mod hidden;\n/* mod nested; */ end */\nmod shell;";
    let words = tokens(input);
    assert!(has_sequence(&words, &["mod", "app", ";"]));
    assert!(has_sequence(&words, &["mod", "shell", ";"]));
    assert!(
        !words
            .iter()
            .any(|word| ["old", "hidden", "nested"].contains(&word.as_str()))
    );
    assert_newlines_preserved(input, &code_only(input));
}

fn assert_newlines_preserved(input: &str, masked: &str) {
    let positions = |text: &str| {
        text.match_indices('\n')
            .map(|(index, _)| index)
            .collect::<Vec<_>>()
    };
    assert_eq!(masked.len(), input.len());
    assert_eq!(positions(masked), positions(input));
}

#[test]
fn scanner_strips_raw_strings_and_keeps_newlines() {
    for literal in [
        "r\"mod fake;\nstill a string\"",
        "r#\"mod fake;\n\\\" // still a string\"#",
        "r##\"mod fake;\n\\\"# /* still a string */\"##",
    ] {
        let input = format!("let r = {literal};\nmod real;");
        assert_eq!(tokens(&input), ["let", "r", "=", ";", "mod", "real", ";"]);
        assert_newlines_preserved(&input, &code_only(&input));
    }
}
