//! Toolkit-facing snapshot of the lazy file tree. Status labels stay in UI.
//! Empty folders have no child rows; disclosure is represented by their own state.

use serde::Serialize;

use crate::{
    DirectoryFailure, FileNode, FileNodeKind, FileNodeState, FilesTreeModel, FilesTreePath,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TreeProjectionKind {
    Directory,
    File,
    Sentinel,
    Loading,
    Error { error: DirectoryFailure },
    UnsupportedFilename { count: usize },
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum TreeProjectionKey {
    Node(FilesTreePath),
    Sentinel(FilesTreePath),
    Loading(FilesTreePath),
    Error(FilesTreePath),
    UnsupportedFilename(FilesTreePath),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreeProjectionItem {
    pub key: TreeProjectionKey,
    pub path: FilesTreePath,
    pub name: String,
    pub kind: TreeProjectionKind,
    pub is_symlink: bool,
    pub expanded: bool,
    pub children: Vec<TreeProjectionItem>,
}

impl FilesTreeModel {
    pub fn projection(&self) -> Option<TreeProjectionItem> {
        self.node(&FilesTreePath::Root)
            .map(|_| project_node(self, &FilesTreePath::Root))
    }
}

fn project_node(model: &FilesTreeModel, path: &FilesTreePath) -> TreeProjectionItem {
    let node = model.node(path).expect("indexed projection node");
    let children = if node.kind == FileNodeKind::Directory {
        project_children(model, node)
    } else {
        Vec::new()
    };
    TreeProjectionItem {
        key: TreeProjectionKey::Node(node.path.clone()),
        path: node.path.clone(),
        name: node.name.clone(),
        kind: match node.kind {
            FileNodeKind::Directory => TreeProjectionKind::Directory,
            FileNodeKind::File => TreeProjectionKind::File,
        },
        is_symlink: node.is_symlink,
        expanded: node.expanded,
        children,
    }
}

fn project_children(model: &FilesTreeModel, node: &FileNode) -> Vec<TreeProjectionItem> {
    if !node.expanded {
        return match &node.state {
            FileNodeState::Loaded { children }
                if children.is_empty() && node.unsupported_filename_count == 0 =>
            {
                Vec::new()
            }
            _ => vec![auxiliary_projection(node, TreeProjectionKind::Sentinel)],
        };
    }
    match &node.state {
        FileNodeState::Unloaded => {
            vec![auxiliary_projection(node, TreeProjectionKind::Sentinel)]
        }
        FileNodeState::Loading { .. } => {
            vec![auxiliary_projection(node, TreeProjectionKind::Loading)]
        }
        FileNodeState::Error { error, .. } => vec![auxiliary_projection(
            node,
            TreeProjectionKind::Error {
                error: error.clone(),
            },
        )],
        FileNodeState::Loaded { children } => {
            let preferences = model.preferences();
            let mut ordered: Vec<_> = children
                .iter()
                .filter_map(|path| model.node(path))
                .filter(|child| preferences.show_hidden || !child.name.starts_with('.'))
                .collect();
            ordered.sort_by(|a, b| super::sorting::compare(a, b, preferences));
            let mut items: Vec<_> = ordered
                .into_iter()
                .map(|child| project_node(model, &child.path))
                .collect();
            if node.unsupported_filename_count > 0 {
                items.push(auxiliary_projection(
                    node,
                    TreeProjectionKind::UnsupportedFilename {
                        count: node.unsupported_filename_count,
                    },
                ));
            }
            items
        }
    }
}
fn auxiliary_projection(node: &FileNode, kind: TreeProjectionKind) -> TreeProjectionItem {
    // Only actual filesystem names belong in the tree model. UI status rows
    // resolve their labels when the navigator projects them into TreeItems.
    let name = String::new();
    let key = match &kind {
        TreeProjectionKind::Sentinel => TreeProjectionKey::Sentinel(node.path.clone()),
        TreeProjectionKind::Loading => TreeProjectionKey::Loading(node.path.clone()),
        TreeProjectionKind::Error { .. } => TreeProjectionKey::Error(node.path.clone()),
        TreeProjectionKind::UnsupportedFilename { .. } => {
            TreeProjectionKey::UnsupportedFilename(node.path.clone())
        }
        TreeProjectionKind::Directory | TreeProjectionKind::File => {
            TreeProjectionKey::Node(node.path.clone())
        }
    };
    TreeProjectionItem {
        key,
        path: node.path.clone(),
        name,
        kind,
        is_symlink: false,
        expanded: false,
        children: Vec::new(),
    }
}
