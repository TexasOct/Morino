//! Embedded Catppuccin file and folder art (shared via `ui/kit`); Tabler for link and status rows.
use morino_ui_kit::{file_icons, icons, style::ColorRole};
use nsh_core::element::{ImageSrc, dark};

use crate::navigator::projection::TreeProjectionKind;

const DEFAULT_FILE: usize = file_icons::DEFAULT_FILE_ID;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Artwork {
    Catppuccin(usize),
    Tabler(&'static str),
}

fn file_icon(name: &str) -> Artwork {
    Artwork::Catppuccin(file_icons::file_id(name))
}

fn folder_icon(name: &str, expanded: bool) -> Artwork {
    Artwork::Catppuccin(file_icons::folder_id(name, expanded))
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
            Self::Catppuccin(id) => file_icons::markup_by_id(id, dark_appearance),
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
    file_icons::file_source(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DirectoryFailure;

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
        for (name, closed, open) in [
            (
                "apps",
                original!("latte", "folder_app"),
                original!("mocha", "folder_app_open"),
            ),
            (
                "crates",
                original!("latte", "folder_packages"),
                original!("mocha", "folder_packages_open"),
            ),
            (
                "docs",
                original!("latte", "folder_docs"),
                original!("mocha", "folder_docs_open"),
            ),
            (
                "scripts",
                original!("latte", "folder_scripts"),
                original!("mocha", "folder_scripts_open"),
            ),
            (
                "ui",
                original!("latte", "_folder"),
                original!("mocha", "_folder_open"),
            ),
        ] {
            assert_eq!(
                tree_icon(&Directory, name, false, false).markup(false),
                closed,
                "{name} collapsed"
            );
            assert_eq!(
                tree_icon(&Directory, name, true, false).markup(true),
                open,
                "{name} expanded"
            );
        }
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
                    error: DirectoryFailure::Denied,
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
