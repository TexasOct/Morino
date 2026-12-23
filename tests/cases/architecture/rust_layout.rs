use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use super::scanner::{masked_source, rust_files, source, workspace_root};

struct Package {
    root: PathBuf,
    name: String,
}

fn workspace_packages() -> Vec<Package> {
    let workspace = workspace_root();
    let mut packages = Vec::new();
    for group in ["apps", "agents", "crates", "ui", "tests"] {
        let group_dir = workspace.join(group);
        let entries = fs::read_dir(&group_dir)
            .unwrap_or_else(|error| panic!("{}: {error}", group_dir.display()));
        for entry in entries {
            let root = entry.expect("package directory").path();
            let manifest = root.join("Cargo.toml");
            if !manifest.is_file() {
                continue;
            }
            let name = package_name(&manifest);
            packages.push(Package { root, name });
        }
    }
    packages.sort_by(|left, right| left.root.cmp(&right.root));
    packages
}

fn package_name(manifest: &Path) -> String {
    let content = source(manifest);
    let mut in_package = false;
    for line in content.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(value) = line.strip_prefix("name") {
            let value = value.trim_start();
            if let Some(value) = value.strip_prefix('=') {
                return value.trim().trim_matches('"').to_owned();
            }
        }
    }
    panic!("{} has no [package] name", manifest.display());
}

fn package_sources(package: &Package) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for candidate in ["src", "tests", "cases"] {
        let directory = package.root.join(candidate);
        if directory.is_dir() {
            paths.push(directory);
        }
    }
    paths
}

fn all_package_rust_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    for package in workspace_packages() {
        for directory in package_sources(&package) {
            files.extend(rust_files(&directory));
        }
    }
    files.sort();
    files
}

fn is_test_path(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    path.components()
        .any(|component| component.as_os_str() == "tests")
        || name == "tests.rs"
        || name.ends_with("_test.rs")
        || name.ends_with("_tests.rs")
}

fn is_scattered_test_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    (name.ends_with("_test.rs") || name.ends_with("_tests.rs"))
        && !path
            .components()
            .any(|component| component.as_os_str() == "tests")
}

fn find_attribute_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut index = start;
    while index < bytes.len() {
        match bytes[index] {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return index;
                }
            }
            _ => {}
        }
        index += 1;
    }
    panic!("unterminated attribute at byte {start}");
}

fn strip_call<'a>(expression: &'a str, name: &str) -> Option<&'a str> {
    let expression = expression.trim();
    let rest = expression.strip_prefix(name)?;
    let rest = rest.trim_start();
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?;
    Some(inner)
}

fn cfg_implies_test(condition: &str) -> bool {
    let condition = masked_source(condition, true);
    let condition = condition.trim();
    if condition == "test" {
        return true;
    }
    if let Some(inner) = strip_call(condition, "all") {
        return split_top_level(inner)
            .iter()
            .any(|part| cfg_implies_test(part));
    }
    if let Some(inner) = strip_call(condition, "any") {
        let parts = split_top_level(inner);
        return !parts.is_empty() && parts.iter().all(|part| cfg_implies_test(part));
    }
    false
}

fn split_top_level(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, ch) in input.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(input[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    let tail = input[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn attribute_implies_test(attribute: &str) -> bool {
    let trimmed = attribute.trim();
    let Some(rest) = trimmed.strip_prefix("#[") else {
        return false;
    };
    let Some(rest) = rest.strip_suffix(']') else {
        return false;
    };
    let Some(condition) = strip_call(rest.trim(), "cfg") else {
        return false;
    };
    cfg_implies_test(condition)
}

fn skip_space(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    index
}

fn skip_visibility(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut index = skip_space(bytes, start);
    if !text[index..].starts_with("pub") {
        return index;
    }
    let after = index + 3;
    if after < bytes.len() && (bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_') {
        return index;
    }
    index = after;
    let before_paren = skip_space(bytes, index);
    if before_paren < bytes.len() && bytes[before_paren] == b'(' {
        let mut depth = 0usize;
        index = before_paren;
        while index < bytes.len() {
            match bytes[index] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        index += 1;
                        break;
                    }
                }
                _ => {}
            }
            index += 1;
        }
    }
    index
}

fn skip_attributes(text: &str, mut index: usize) -> usize {
    let bytes = text.as_bytes();
    loop {
        index = skip_space(bytes, index);
        if !text[index..].starts_with("#[") {
            return index;
        }
        index = find_attribute_end(text, index) + 1;
    }
}

fn starts_with_keyword(text: &str, keyword: &str) -> bool {
    let Some(rest) = text.strip_prefix(keyword) else {
        return false;
    };
    !rest
        .as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}

fn item_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut index = skip_space(bytes, start);
    let mut keyword_index = skip_visibility(text, index);
    for qualifier in ["async", "unsafe", "const", "extern"] {
        if starts_with_keyword(&text[keyword_index..], qualifier) {
            index = skip_space(bytes, keyword_index + qualifier.len());
            keyword_index = index;
        }
    }
    if starts_with_keyword(&text[keyword_index..], "use") {
        let mut cursor = keyword_index + 3;
        while cursor < bytes.len() && bytes[cursor] != b';' {
            cursor += 1;
        }
        return cursor.min(bytes.len() - 1);
    }
    let mut parens = 0usize;
    let mut brackets = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'(' => parens += 1,
            b')' => parens = parens.saturating_sub(1),
            b'[' => brackets += 1,
            b']' => brackets = brackets.saturating_sub(1),
            b';' if parens == 0 && brackets == 0 => return index,
            b'{' if parens == 0 && brackets == 0 => {
                let mut depth = 0usize;
                while index < bytes.len() {
                    match bytes[index] {
                        b'{' => depth += 1,
                        b'}' => {
                            depth -= 1;
                            if depth == 0 {
                                return index;
                            }
                        }
                        _ => {}
                    }
                    index += 1;
                }
                panic!("unterminated item at byte {start}");
            }
            _ => {}
        }
        index += 1;
    }
    bytes.len() - 1
}

pub(super) fn mask_test_items(input: &str) -> String {
    let masked = masked_source(input, true);
    let mut spans = Vec::new();
    let mut index = 0usize;
    while let Some(relative) = masked[index..].find("#[") {
        let start = index + relative;
        let attribute_end = find_attribute_end(&masked, start);
        if attribute_implies_test(&masked[start..=attribute_end]) {
            let content_start = skip_attributes(&masked, attribute_end + 1);
            let end = item_end(&masked, content_start);
            spans.push((start, end));
            index = end + 1;
        } else {
            index = attribute_end + 1;
        }
    }
    let mut output = input.as_bytes().to_vec();
    for (start, end) in spans {
        for byte in &mut output[start..=end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    String::from_utf8(output).expect("valid UTF-8 source")
}

fn test_module_kind(input: &str, name: &str) -> (bool, bool) {
    let masked = masked_source(input, true);
    let mut declared = false;
    let mut inline = false;
    let mut index = 0usize;
    while let Some(relative) = masked[index..].find("#[") {
        let start = index + relative;
        let attribute_end = find_attribute_end(&masked, start);
        if !attribute_implies_test(&masked[start..=attribute_end]) {
            index = attribute_end + 1;
            continue;
        }
        let content_start = skip_attributes(&masked, attribute_end + 1);
        let mut cursor = skip_visibility(&masked, content_start);
        cursor = skip_space(masked.as_bytes(), cursor);
        if !starts_with_keyword(&masked[cursor..], "mod") {
            index = attribute_end + 1;
            continue;
        }
        cursor = skip_space(masked.as_bytes(), cursor + 3);
        let name_start = cursor;
        while cursor < masked.len()
            && (masked.as_bytes()[cursor].is_ascii_alphanumeric()
                || masked.as_bytes()[cursor] == b'_')
        {
            cursor += 1;
        }
        let module_name = &masked[name_start..cursor];
        cursor = skip_space(masked.as_bytes(), cursor);
        if module_name == name {
            if masked[cursor..].starts_with(';') {
                declared = true;
            } else if masked[cursor..].starts_with('{') {
                inline = true;
            }
        }
        index = item_end(&masked, content_start) + 1;
    }
    (declared, inline)
}

fn package_src_roots() -> Vec<PathBuf> {
    workspace_packages()
        .into_iter()
        .filter_map(|package| {
            let src = package.root.join("src");
            src.is_dir().then_some(src)
        })
        .collect()
}

#[test]
fn workspace_test_modules_follow_the_module_layout() {
    let mut failures = Vec::new();
    for src in package_src_roots() {
        if src.join("tests.rs").exists() {
            failures.push(format!(
                "{} must not keep a crate-level src/tests.rs aggregator",
                src.display()
            ));
        }
        if src.join("tests").exists() {
            failures.push(format!(
                "{} must not keep a crate-level src/tests/ aggregator",
                src.display()
            ));
        }

        for path in rust_files(&src) {
            if path.file_name().is_some_and(|name| name == "mod.rs") {
                failures.push(format!("{} uses a legacy mod.rs file", path.display()));
            }
            if is_scattered_test_file(&path) {
                failures.push(format!(
                    "{} is a scattered test module; move tests into tests.rs or inline mod tests",
                    path.display()
                ));
            }
            if is_test_path(&path) {
                continue;
            }

            let module_dir = path.with_extension("");
            let directory_files = if module_dir.is_dir() {
                rust_files(&module_dir)
            } else {
                Vec::new()
            };
            let composite = directory_files
                .iter()
                .any(|candidate| !is_test_path(candidate));
            let text = source(&path);
            let has_tests = module_dir.join("tests.rs").is_file()
                || !rust_files(&module_dir.join("tests")).is_empty();
            let (declares_tests, inline_tests) = test_module_kind(&text, "tests");

            if composite {
                if inline_tests {
                    failures.push(format!(
                        "{} is a composite module and must keep its tests under {}/tests",
                        path.display(),
                        module_dir.display()
                    ));
                }
                if has_tests {
                    if !module_dir.join("tests.rs").is_file() {
                        failures.push(format!(
                            "{} has composite tests without a {}/tests.rs root",
                            path.display(),
                            module_dir.display()
                        ));
                    }
                    if !declares_tests {
                        failures.push(format!(
                            "{} must declare #[cfg(test)] mod tests; for {}/tests",
                            path.display(),
                            module_dir.display()
                        ));
                    }
                }
            } else {
                if has_tests {
                    failures.push(format!(
                        "{} is a single-file module; inline its tests as mod tests",
                        path.display()
                    ));
                }
                if declares_tests {
                    failures.push(format!(
                        "{} is a single-file module and cannot declare a sidecar mod tests",
                        path.display()
                    ));
                }
            }
        }

        for directory in directories_named_tests(&src) {
            let module_dir = directory.parent().expect("tests directory parent");
            let root = module_dir.with_extension("rs");
            if !root.is_file() {
                failures.push(format!(
                    "{} is an orphan tests directory without a module root",
                    directory.display()
                ));
            }
            if !module_dir.join("tests.rs").is_file() {
                failures.push(format!(
                    "{} needs a sibling tests.rs root",
                    directory.display()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn directories_named_tests(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = fs::read_dir(&directory)
            .unwrap_or_else(|error| panic!("{}: {error}", directory.display()));
        for entry in entries {
            let path = entry.expect("directory entry").path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name == "tests") {
                    found.push(path);
                } else {
                    pending.push(path);
                }
            }
        }
    }
    found.sort();
    found
}

#[test]
fn workspace_import_aliases_are_descriptive_and_keep_crate_names() {
    let mut failures = Vec::new();
    for path in all_package_rust_files() {
        let tokens = super::scanner::tokens(&source(&path));
        for (target, alias) in parse_imports(&tokens).aliases {
            if alias == "_" {
                continue;
            }
            if alias.trim_matches('_').len() < 2 {
                failures.push(format!(
                    "{} uses a short import alias {alias}",
                    path.display()
                ));
            }
            if let [root] = target.as_slice()
                && let Some(expected) = root.strip_prefix("octarium_")
                && alias != expected
            {
                failures.push(format!(
                    "{} aliases {root} as {alias}, expected {expected}",
                    path.display()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn workspace_has_no_glob_reexports() {
    let mut failures = Vec::new();
    for path in all_package_rust_files() {
        let content = masked_source(&source(&path), true);
        let mut index = 0usize;
        while let Some(relative) = content[index..].find("pub") {
            let start = index + relative;
            let after = start + 3;
            if after < content.len()
                && (content.as_bytes()[after].is_ascii_alphanumeric()
                    || content.as_bytes()[after] == b'_')
            {
                index = after;
                continue;
            }
            let mut cursor = skip_visibility(&content, start);
            cursor = skip_space(content.as_bytes(), cursor);
            if !starts_with_keyword(&content[cursor..], "use") {
                index = after;
                continue;
            }
            let Some(semicolon) = content[cursor..].find(';') else {
                index = after;
                continue;
            };
            let statement = &content[cursor..=cursor + semicolon];
            if statement.contains("::*") {
                failures.push(format!("{} re-exports a glob: {statement}", path.display()));
            }
            index = cursor + semicolon + 1;
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn workspace_crate_idents() -> BTreeSet<String> {
    workspace_packages()
        .into_iter()
        .map(|package| package.name.replace('-', "_"))
        .collect()
}

#[derive(Default)]
struct Imports {
    globs: Vec<Vec<String>>,
    aliases: Vec<(Vec<String>, String)>,
}

fn parse_imports(tokens: &[String]) -> Imports {
    let mut imports = Imports::default();
    fn parse_tree(tokens: &[String], index: &mut usize, prefix: &[String], imports: &mut Imports) {
        let mut path = prefix.to_vec();
        loop {
            let Some(token) = tokens.get(*index) else {
                return;
            };
            match token.as_str() {
                ";" | "," => return,
                "}" => return,
                "{" => {
                    *index += 1;
                    while let Some(next) = tokens.get(*index) {
                        if next == "}" {
                            *index += 1;
                            return;
                        }
                        let before = *index;
                        parse_tree(tokens, index, &path, imports);
                        if *index == before {
                            *index += 1;
                        }
                        if tokens.get(*index).is_some_and(|token| token == ",") {
                            *index += 1;
                        }
                    }
                    return;
                }
                "self" if !path.is_empty() => *index += 1,
                "as" => {
                    if let Some(alias) = tokens.get(*index + 1) {
                        imports.aliases.push((path, alias.clone()));
                    }
                    *index += 2;
                    return;
                }
                "*" => {
                    let mut glob = path.clone();
                    glob.push("*".to_owned());
                    imports.globs.push(glob);
                    *index += 1;
                    return;
                }
                "::" | ":" => {
                    *index += 1;
                }
                other => {
                    path.push(other.to_owned());
                    *index += 1;
                }
            }
        }
    }

    let mut index = 0usize;
    while index < tokens.len() {
        if tokens[index] == "use" && tokens.get(index + 1).is_some_and(|token| token != "<") {
            index += 1;
            parse_tree(tokens, &mut index, &[], &mut imports);
        } else {
            index += 1;
        }
    }
    imports
}

#[test]
fn grouped_self_aliases_keep_their_module_path() {
    let imports = parse_imports(&super::scanner::tokens(
        "use octarium_api::{Command, self as api, requests::{self as req, *}};",
    ));
    assert_eq!(imports.aliases[0].0, ["octarium_api"]);
    assert_eq!(imports.aliases[0].1, "api");
    assert_eq!(imports.aliases[1].0, ["octarium_api", "requests"]);
    assert_eq!(imports.globs[0], ["octarium_api", "requests", "*"]);
}

fn is_allowed_workspace_glob(glob: &[String]) -> bool {
    let target = glob.len().saturating_sub(2);
    let previous = glob.get(target).map(String::as_str).unwrap_or("");
    let is_prelude_or_schema = previous == "prelude" || previous == "schema";
    let is_enum_variants = previous
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_uppercase());
    is_prelude_or_schema || is_enum_variants
}

#[test]
fn production_code_avoids_internal_cross_module_globs() {
    let workspace_crates = workspace_crate_idents();
    let mut failures = Vec::new();
    for path in all_package_rust_files() {
        if path
            .components()
            .any(|component| component.as_os_str() == "tests")
        {
            continue;
        }
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if file_name == "tests.rs"
            || file_name.ends_with("_test.rs")
            || file_name.ends_with("_tests.rs")
        {
            continue;
        }
        let production = mask_test_items(&source(&path));
        for glob in parse_imports(&super::scanner::tokens(&production)).globs {
            let root = glob.first().map(String::as_str).unwrap_or("");
            let internal =
                matches!(root, "crate" | "super" | "self") || workspace_crates.contains(root);
            if internal && !is_allowed_workspace_glob(&glob) {
                failures.push(format!(
                    "{} uses an internal cross-module glob: use {}",
                    path.display(),
                    glob.join("")
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
