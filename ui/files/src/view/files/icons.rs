//! Embedded Catppuccin file and folder art; Tabler for link and status rows.
use nsh_core::element::{ImageSrc, dark};
use octarium_ui_kit::{icons, style::ColorRole};

use crate::navigator::projection::TreeProjectionKind;

#[derive(Clone, Copy)]
struct Flavors {
    latte: &'static str,
    mocha: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/catppuccin.rs"));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Artwork {
    Catppuccin(usize),
    Tabler(&'static str),
}

fn lookup<T: Copy>(entries: &[(&str, T)], key: &str) -> Option<T> {
    entries
        .binary_search_by_key(&key, |&(name, _)| name)
        .ok()
        .map(|index| entries[index].1)
}

/// Full name first (Cargo.toml, .gitignore), then suffixes longest first
/// (d.ts before ts), then the leading stem (Dockerfile.prod).
fn file_icon(name: &str) -> Artwork {
    let matched = std::iter::once(name)
        .chain(name.match_indices('.').map(|(dot, _)| &name[dot + 1..]))
        .find_map(|key| lookup(FILES, key))
        .or_else(|| {
            name.split_once('.')
                .and_then(|(stem, _)| lookup(FILES, stem))
        });
    Artwork::Catppuccin(matched.unwrap_or(DEFAULT_FILE))
}

fn folder_icon(name: &str, expanded: bool) -> Artwork {
    let (closed, open) = lookup(FOLDERS, name).unwrap_or(DEFAULT_FOLDER);
    Artwork::Catppuccin(if expanded { open } else { closed })
}

fn tree_icon(kind: &TreeProjectionKind, name: &str, expanded: bool, symlink: bool) -> Artwork {
    match kind {
        TreeProjectionKind::Loading => Artwork::Tabler("loader"),
        TreeProjectionKind::Error { .. } => Artwork::Tabler("alert-circle"),
        TreeProjectionKind::UnsupportedFilename { .. } => Artwork::Tabler("triangle-alert"),
        TreeProjectionKind::File | TreeProjectionKind::Directory if symlink => {
            Artwork::Tabler("link")
        }
        TreeProjectionKind::Directory => folder_icon(name, expanded),
        TreeProjectionKind::File => file_icon(name),
        TreeProjectionKind::Sentinel => Artwork::Catppuccin(DEFAULT_FILE),
    }
}

pub(super) fn color_role(kind: &TreeProjectionKind) -> ColorRole {
    match kind {
        TreeProjectionKind::Error { .. } => ColorRole::Danger,
        TreeProjectionKind::UnsupportedFilename { .. } => ColorRole::Warning,
        _ => ColorRole::Muted,
    }
}

impl Artwork {
    fn markup(self, dark_appearance: bool) -> &'static str {
        match self {
            Self::Catppuccin(id) => {
                let Flavors { latte, mocha } = DRAWINGS[id];
                if dark_appearance { mocha } else { latte }
            }
            Self::Tabler(key) => icons::markup(key).expect("Files status icon must be registered"),
        }
    }

    fn image(self) -> ImageSrc {
        ImageSrc::svg_markup(self.markup(dark()))
    }
}

pub(crate) fn source(
    kind: &TreeProjectionKind,
    name: &str,
    expanded: bool,
    symlink: bool,
) -> ImageSrc {
    tree_icon(kind, name, expanded, symlink).image()
}

/// The dock tab and tree use the same drawing for a regular file.
pub fn file_source(name: &str) -> ImageSrc {
    file_icon(name).image()
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! original {
        ($flavor:literal, $svg:literal) => {
            include_str!(concat!(
                "../../../../../assets/icons/catppuccin/icons/",
                $flavor,
                "/",
                $svg,
                ".svg"
            ))
        };
    }

    #[test]
    fn full_pack_resolves_new_project_formats_and_special_names() {
        use TreeProjectionKind::File;
        for (name, expected) in [
            ("main.go", original!("latte", "go")),
            ("Widget.swift", original!("latte", "swift")),
            ("App.svelte", original!("latte", "svelte")),
            ("photo.heic", original!("latte", "image")),
            ("Cargo.toml", original!("latte", "cargo")),
            ("README.md", original!("latte", "readme")),
            (".gitignore", original!("latte", "git")),
            ("types.d.ts", original!("latte", "typescript-def")),
            ("main.ts", original!("latte", "typescript")),
            ("Dockerfile.prod", original!("latte", "docker")),
            (".data.json", original!("latte", "json")),
            ("artifact.myunknownformat", original!("latte", "_file")),
            ("UNRECOGNIZED", original!("latte", "_file")),
        ] {
            let icon = file_icon(name);
            assert_eq!(tree_icon(&File, name, false, false), icon, "{name}");
            assert_eq!(icon.markup(false), expected, "{name}");
        }
        assert_eq!(file_icon("main.go").markup(true), original!("mocha", "go"));
    }

    #[test]
    fn directory_variants_use_both_flavors_and_keep_generic_fallback() {
        use TreeProjectionKind::{Directory, Sentinel};
        assert_eq!(
            tree_icon(&Directory, ".github", false, false).markup(false),
            original!("latte", "folder_github")
        );
        assert_eq!(
            tree_icon(&Directory, ".github", true, false).markup(true),
            original!("mocha", "folder_github_open")
        );
        assert_eq!(
            tree_icon(&Directory, "_unknown_", false, false).markup(true),
            original!("mocha", "_folder")
        );
        assert_eq!(
            tree_icon(&Directory, "_unknown_", true, false).markup(false),
            original!("latte", "_folder_open")
        );
        assert_eq!(
            tree_icon(&Sentinel, "main.go", false, false),
            Artwork::Catppuccin(DEFAULT_FILE)
        );
    }

    #[test]
    fn link_and_status_icons_still_take_precedence() {
        use TreeProjectionKind::*;
        for (kind, key, role) in [
            (Directory, "link", ColorRole::Muted),
            (File, "link", ColorRole::Muted),
            (Loading, "loader", ColorRole::Muted),
            (
                Error {
                    error: crate::WorkspaceError::Denied,
                },
                "alert-circle",
                ColorRole::Danger,
            ),
            (
                UnsupportedFilename { count: 2 },
                "triangle-alert",
                ColorRole::Warning,
            ),
        ] {
            let icon = tree_icon(&kind, "lib.rs", true, true);
            assert_eq!(icon, Artwork::Tabler(key));
            assert_eq!(color_role(&kind), role);
            assert!(icon.markup(false).contains("currentColor"));
        }
    }
}
