//! Architecture gate for the surface kernel itself.
//!
//! The plugin and frame halves must stay business-free: no feature kind
//! literals and no feature crate imports in production source. Tests and doc
//! comments are excluded because they name the features on purpose.

use std::fs;
use std::path::{Path, PathBuf};

const FEATURES: &[&str] = &["session", "terminal", "file", "git", "subagents", "browser"];

fn production_sources(directory: &Path, sources: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("read source directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "tests") {
                continue;
            }
            production_sources(&path, sources);
        } else if path.extension().is_some_and(|extension| extension == "rs")
            && path.file_name().is_some_and(|name| name != "tests.rs")
        {
            sources.push(path);
        }
    }
}

/// Comments and the test module line, but string literals stay visible.
fn strip_comments(source: &str) -> String {
    let mut code = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    let mut in_line = false;
    let mut in_block = false;
    let mut in_string = false;
    while let Some(current) = chars.next() {
        if in_line {
            if current == '\n' {
                in_line = false;
                code.push(current);
            }
            continue;
        }
        if in_block {
            if current == '*' && chars.peek() == Some(&'/') {
                chars.next();
                in_block = false;
            }
            continue;
        }
        if in_string {
            code.push(current);
            if current == '\\' {
                if let Some(escaped) = chars.next() {
                    code.push(escaped);
                }
            } else if current == '"' {
                in_string = false;
            }
            continue;
        }
        match current {
            '/' if chars.peek() == Some(&'/') => {
                chars.next();
                in_line = true;
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                in_block = true;
            }
            '"' => {
                in_string = true;
                code.push(current);
            }
            _ => code.push(current),
        }
    }
    code
}

#[test]
fn the_kernel_names_no_feature() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sources = Vec::new();
    production_sources(&src.join("plugin"), &mut sources);
    production_sources(&src.join("frame"), &mut sources);
    sources.push(src.join("plugin.rs"));
    sources.push(src.join("frame.rs"));

    let mut checked = 0;
    for path in sources {
        let source = fs::read_to_string(&path).expect("read source");
        let code = strip_comments(&source);
        for feature in FEATURES {
            let literal = format!("\"{feature}\"");
            assert!(
                !code.contains(&literal),
                "{} names the {feature} feature: {literal}",
                path.display()
            );
            let import = format!("octarium_ui_{feature}");
            assert!(
                !code.contains(&import),
                "{} imports the {feature} feature crate",
                path.display()
            );
        }
        checked += 1;
    }
    assert!(checked >= 2, "the gate must scan the kernel sources");
}

#[test]
fn the_kernel_declares_no_business_port_or_model_trait() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sources = Vec::new();
    production_sources(&src.join("plugin"), &mut sources);
    production_sources(&src.join("frame"), &mut sources);

    for path in sources {
        let code = strip_comments(&fs::read_to_string(&path).expect("read source"));
        let words: Vec<&str> = code.split_whitespace().collect();
        for pair in words.windows(2) {
            if pair[0] != "trait" {
                continue;
            }
            let name = pair[1].trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
            assert!(
                !(name.ends_with("Port")
                    || name.ends_with("SurfacePort")
                    || name.ends_with("Model")),
                "{} declares the business boundary trait {name}",
                path.display()
            );
        }
    }
}

#[test]
fn the_surface_depends_only_on_foundation_crates() {
    let manifest = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
        .expect("read manifest");
    let dependencies = manifest
        .split("[dependencies]")
        .nth(1)
        .expect("a dependencies section")
        .split('[')
        .next()
        .expect("the dependency block");
    for line in dependencies.lines() {
        let Some(name) = line.split('=').next().map(str::trim) else {
            continue;
        };
        let name = name.split('.').next().unwrap_or(name);
        if name.starts_with("octarium-ui-") {
            assert!(
                matches!(name, "octarium-ui-theme" | "octarium-ui-component"),
                "the surface may only depend on foundation crates, found {name}"
            );
        }
    }
}
