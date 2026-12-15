//! Unmodified upstream resources. See the workspace’s assets/syntax/README.md for revisions.
use std::io::Cursor;

use syntect::{
    highlighting::{Theme, ThemeSet},
    parsing::{SyntaxDefinition, SyntaxSetBuilder},
};

// build.rs discovers files recursively and embeds their bytes in the binary.
include!(concat!(env!("OUT_DIR"), "/bundled_syntax.rs"));

pub fn definitions() -> Result<Vec<SyntaxDefinition>, String> {
    let mut builder = SyntaxSetBuilder::new();
    builder.add_plain_text_syntax();
    let mut definitions = builder.syntaxes().to_vec();
    for (name, source) in GRAMMARS {
        definitions.push(
            SyntaxDefinition::load_from_str(source, true, Some(name))
                .map_err(|e| format!("{name}: {e}"))?,
        );
    }
    // C, C++ and Objective-C all claim .h. This is a detection tie-break,
    // not an asset allowlist; external definitions still load after built-ins.
    definitions.sort_by_key(|definition| definition.scope.to_string() == "source.c++");
    Ok(definitions)
}

pub const LIGHT_THEME: &str = "builtin:Catppuccin Latte";
pub const DARK_THEME: &str = "builtin:Catppuccin Mocha";

pub fn themes() -> Result<Vec<(&'static str, Theme)>, String> {
    for required in [LIGHT_THEME, DARK_THEME] {
        if !THEMES.iter().any(|(id, _)| *id == required) {
            return Err(format!("missing default highlight theme: {required}"));
        }
    }
    THEMES
        .iter()
        .map(|(id, source)| {
            ThemeSet::load_from_reader(&mut Cursor::new(source))
                .map_err(|e| format!("{id}: {e}"))
                .and_then(|mut theme| {
                    if theme.settings.foreground.is_none() || theme.scopes.is_empty() {
                        return Err(format!(
                            "{id}: theme needs foreground and at least one scope rule"
                        ));
                    }
                    // Upstream OneHalfDark calls itself OneHalfLight. Correct
                    // only its display metadata; keep resource bytes intact.
                    if *id == "builtin:OneHalfDark" {
                        theme.name = Some("One Half Dark".into());
                    } else if *id == "builtin:OneHalfLight" {
                        theme.name = Some("One Half Light".into());
                    }
                    Ok((*id, theme))
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn resource_paths(root: &Path, extension: &str) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(root).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                files.extend(resource_paths(&entry.path(), extension));
            } else if entry.path().extension().is_some_and(|ext| ext == extension) {
                files.push(entry.path());
            }
        }
        files.sort();
        files
    }

    #[test]
    fn generated_manifest_embeds_every_production_resource_and_no_fixtures() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/syntax");
        let grammar_root = root.join("grammars");
        let files = resource_paths(&grammar_root, "sublime-syntax");
        assert_eq!(GRAMMARS.len(), files.len());
        for path in files {
            let name = path
                .strip_prefix(&grammar_root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            let (_, embedded) = GRAMMARS.iter().find(|(entry, _)| *entry == name).unwrap();
            assert_eq!(*embedded, std::fs::read_to_string(&path).unwrap(), "{name}");
        }
        assert!(!GRAMMARS.iter().any(|(name, _)| name.contains("GraphQL")));
        let files = resource_paths(&root.join("themes"), "tmTheme");
        assert_eq!(THEMES.len(), files.len());
        for path in files {
            let id = format!("builtin:{}", path.file_stem().unwrap().to_str().unwrap());
            let (_, embedded) = THEMES.iter().find(|(entry, _)| *entry == id).unwrap();
            assert_eq!(*embedded, std::fs::read_to_string(&path).unwrap(), "{id}");
        }
    }
}
