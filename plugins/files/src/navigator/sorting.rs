//! Deterministic sibling ordering. Unavailable mtimes remain last in either direction.
use std::{cmp::Ordering, path::Path};

use octarium_domain::settings::file_tree::{
    FileTreePreferences, FileTreeSortDirection as SortDirection, FileTreeSortField as SortField,
};

use crate::{FileNode, FileNodeKind};

pub(super) fn compare(a: &FileNode, b: &FileNode, preferences: FileTreePreferences) -> Ordering {
    let directories = (a.kind != FileNodeKind::Directory).cmp(&(b.kind != FileNodeKind::Directory));
    if directories != Ordering::Equal {
        return directories;
    }
    let reverse = |ordering: Ordering| match preferences.direction {
        SortDirection::Ascending => ordering,
        SortDirection::Descending => ordering.reverse(),
    };
    let primary = match preferences.field {
        SortField::Name => reverse(a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        SortField::Type => reverse(category(a).cmp(&category(b))),
        SortField::Modified => match (a.modified, b.modified) {
            (Some(a), Some(b)) => reverse(a.cmp(&b)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
    };
    primary
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.path.cmp(&b.path))
}
fn category(node: &FileNode) -> String {
    // Directories are their own first group; file types are final extensions.
    // Dotfiles without a further extension and extensionless files share "".
    if node.kind == FileNodeKind::Directory {
        return String::new();
    }
    Path::new(&node.name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_lowercase()
}
