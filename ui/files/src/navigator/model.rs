use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

use octarium_domain::workspace::{IdentityError, WorkspaceFileId, WorkspaceId};

use crate::ports::{WorkspaceError, WorkspaceNode};

static NEXT_TREE_TOKEN: AtomicU64 = AtomicU64::new(1);

fn next_tree_token() -> u64 {
    NEXT_TREE_TOKEN
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |token| {
            token.checked_add(1)
        })
        .expect("tree request token exhausted")
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize)]
pub enum FilesTreePath {
    Root,
    Entry(WorkspaceFileId),
}

impl FilesTreePath {
    pub fn entry(path: impl AsRef<Path>) -> Result<Self, IdentityError> {
        WorkspaceFileId::new(path).map(Self::Entry)
    }

    pub fn as_relative_path(&self) -> &Path {
        match self {
            Self::Root => Path::new(""),
            Self::Entry(path) => path.as_path(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileNodeKind {
    Directory,
    File,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileNodeState {
    Unloaded,
    Loading {
        generation: u64,
    },
    Loaded {
        children: Vec<FilesTreePath>,
    },
    Error {
        generation: u64,
        error: WorkspaceError,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileNode {
    pub path: FilesTreePath,
    pub name: String,
    pub kind: FileNodeKind,
    pub is_symlink: bool,
    pub size: Option<u64>,
    pub modified: Option<u64>,
    pub expanded: bool,
    pub request_generation: u64,
    pub unsupported_filename_count: usize,
    pub state: FileNodeState,
}

impl FileNode {
    fn root(name: String) -> Self {
        Self {
            path: FilesTreePath::Root,
            name,
            kind: FileNodeKind::Directory,
            is_symlink: false,
            size: None,
            modified: None,
            expanded: true,
            request_generation: 0,
            unsupported_filename_count: 0,
            state: FileNodeState::Unloaded,
        }
    }

    fn from_workspace_node(node: WorkspaceNode, expanded: bool) -> Result<Self, IdentityError> {
        let path = FilesTreePath::entry(&node.relative_path)?;
        Ok(Self {
            path,
            name: node.name,
            kind: if node.is_directory {
                FileNodeKind::Directory
            } else {
                FileNodeKind::File
            },
            is_symlink: node.is_symlink,
            size: node.size,
            modified: node.modified,
            expanded,
            request_generation: 0,
            unsupported_filename_count: 0,
            state: if node.is_directory {
                FileNodeState::Unloaded
            } else {
                FileNodeState::Loaded {
                    children: Vec::new(),
                }
            },
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreeLoadRequest {
    pub workspace_id: WorkspaceId,
    pub workspace_generation: u64,
    pub path: FilesTreePath,
    pub generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TreeModelError {
    WorkspaceClosed,
    UnknownPath(FilesTreePath),
    NotDirectory(FilesTreePath),
    InvalidChildPath,
}

impl std::fmt::Display for TreeModelError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for TreeModelError {}

#[derive(Clone, Debug)]
pub struct FilesTreeModel {
    workspace_id: WorkspaceId,
    workspace_generation: u64,
    active: bool,
    nodes: BTreeMap<FilesTreePath, FileNode>,
    expanded_paths: BTreeSet<WorkspaceFileId>,
    pending: BTreeSet<FilesTreePath>,
    projection_revision: u64,
    preferences: octarium_domain::settings::file_tree::FileTreePreferences,
}

impl FilesTreeModel {
    pub fn new(
        workspace_id: WorkspaceId,
        root_name: impl Into<String>,
        restored_expanded_paths: impl IntoIterator<Item = WorkspaceFileId>,
    ) -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert(FilesTreePath::Root, FileNode::root(root_name.into()));
        Self {
            workspace_id,
            workspace_generation: next_tree_token(),
            active: true,
            nodes,
            expanded_paths: restored_expanded_paths.into_iter().collect(),
            pending: BTreeSet::new(),
            projection_revision: 1,
            preferences: Default::default(),
        }
    }

    pub fn preferences(&self) -> octarium_domain::settings::file_tree::FileTreePreferences {
        self.preferences
    }

    /// Presentation only: retain cached children, disclosure, requests and watches.
    pub fn set_preferences(
        &mut self,
        preferences: octarium_domain::settings::file_tree::FileTreePreferences,
    ) {
        if self.preferences != preferences {
            self.preferences = preferences;
            self.projection_revision += 1;
        }
    }

    pub fn workspace_id(&self) -> &WorkspaceId {
        &self.workspace_id
    }

    pub fn node(&self, path: &FilesTreePath) -> Option<&FileNode> {
        self.nodes.get(path)
    }

    pub fn expanded_paths(&self) -> Vec<WorkspaceFileId> {
        self.expanded_paths.iter().cloned().collect()
    }

    /// Monotonic revision of the tree's *projection* (visible rows, order,
    /// decoration inputs). A renderer re-projects only when this changes.
    pub fn projection_revision(&self) -> u64 {
        self.projection_revision
    }

    /// Includes root and only directories whose complete ancestor chain is
    /// expanded/current. No filesystem enumeration is involved.
    pub fn watch_directories(&self) -> Vec<std::path::PathBuf> {
        self.nodes
            .iter()
            .filter(|(path, node)| {
                node.kind == FileNodeKind::Directory
                    && node.expanded
                    && (**path == FilesTreePath::Root || self.ancestors_current(path))
            })
            .map(|(path, _)| path.as_relative_path().to_path_buf())
            .collect()
    }

    /// Stable interest identity until this branch is refreshed, collapsed or replaced.
    pub(crate) fn replica_interest(&self) -> Vec<(std::path::PathBuf, u64)> {
        self.nodes
            .iter()
            .filter(|(path, node)| {
                node.expanded
                    && node.kind == FileNodeKind::Directory
                    && node.request_generation != 0
                    && self.ancestors_current(path)
            })
            .map(|(path, node)| {
                (
                    path.as_relative_path().to_path_buf(),
                    node.request_generation,
                )
            })
            .collect()
    }

    pub(crate) fn adopt_directory(&mut self, update: crate::DirectoryUpdate) {
        let path = if update.path.as_os_str().is_empty() {
            FilesTreePath::Root
        } else if let Ok(path) = FilesTreePath::entry(&update.path) {
            path
        } else {
            return;
        };
        if !self.active
            || !self.ancestors_current(&path)
            || !self.nodes.get(&path).is_some_and(|node| {
                node.expanded
                    && node.kind == FileNodeKind::Directory
                    && node.request_generation == update.token
            })
        {
            return;
        }
        self.pending.insert(path.clone());
        let load = TreeLoadRequest {
            workspace_id: self.workspace_id.clone(),
            workspace_generation: self.workspace_generation,
            path,
            generation: update.token,
        };
        match update.entries {
            Ok(nodes) => {
                if let Err(error) = self.apply_loaded(&load, nodes) {
                    self.apply_error(&load, WorkspaceError::Unreadable(error.to_string()));
                }
            }
            Err(error) => {
                self.apply_error(&load, error);
            }
        }
    }

    /// Renew the root snapshot without discarding the displayed replica. Other
    /// branches keep their live subscriptions and are reconciled by the root update.
    pub(crate) fn refresh_replica_root(&mut self) -> Result<(), TreeModelError> {
        self.ensure_active()?;
        if self
            .nodes
            .get(&FilesTreePath::Root)
            .is_some_and(|node| node.expanded)
        {
            self.start_load(&FilesTreePath::Root)?;
        }
        Ok(())
    }

    pub(crate) fn replica_loading(&self) -> Option<FilesTreePath> {
        self.pending.iter().next().cloned()
    }

    pub fn begin_root_load(&mut self) -> Result<TreeLoadRequest, TreeModelError> {
        self.ensure_active()?;
        self.workspace_generation = next_tree_token();
        self.pending.clear();
        self.nodes.retain(|path, _| *path == FilesTreePath::Root);
        self.projection_revision += 1;
        self.start_load(&FilesTreePath::Root)
    }

    /// Invalidate the root and expanded descendants without changing disclosure.
    /// A collapsed root becomes lazy again; refresh never expands it just to read.
    pub fn refresh_root(&mut self) -> Result<Vec<TreeLoadRequest>, TreeModelError> {
        self.ensure_active()?;
        if self
            .nodes
            .get(&FilesTreePath::Root)
            .is_some_and(|node| node.expanded)
        {
            self.begin_root_load().map(|load| vec![load])
        } else {
            self.suspend();
            Ok(self.invalidate(&[], true))
        }
    }

    /// Refreshes one loaded directory while retaining its expansion state.
    /// Any in-flight request for the same directory is invalidated by the new
    /// generation; nested children are refreshed as their expanded parents load.
    pub fn refresh(&mut self, path: &FilesTreePath) -> Result<TreeLoadRequest, TreeModelError> {
        self.ensure_active()?;
        let node = self
            .nodes
            .get(path)
            .ok_or_else(|| TreeModelError::UnknownPath(path.clone()))?;
        if node.kind != FileNodeKind::Directory {
            return Err(TreeModelError::NotDirectory(path.clone()));
        }
        if !node.expanded {
            return Err(TreeModelError::NotDirectory(path.clone()));
        }
        self.start_load(path)
    }

    /// Fence paused jobs without discarding usable rows or disclosure state.
    pub fn suspend(&mut self) {
        self.workspace_generation = next_tree_token();
        self.pending.clear();
        for node in self.nodes.values_mut() {
            if matches!(node.state, FileNodeState::Loading { .. }) {
                node.state = FileNodeState::Unloaded;
                self.projection_revision += 1;
            }
        }
    }

    /// Only expanded/cached affected directories are read; collapsed branches
    /// become lazy again. No recursive UI scan of the filesystem is performed.
    pub fn invalidate(
        &mut self,
        directories: &[std::path::PathBuf],
        all: bool,
    ) -> Vec<TreeLoadRequest> {
        if !self.active {
            return Vec::new();
        }
        // Native paths name the canonical target, whereas a contained symlink
        // can expose the same directory under another tree path.
        let aliases: Vec<_> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.is_symlink && node.kind == FileNodeKind::Directory)
            .map(|(path, _)| path)
            .collect();
        let paths: Vec<_> = self
            .nodes
            .iter()
            .filter(|(path, node)| {
                let affected = all
                    || directories.iter().any(|dir| path.as_relative_path() == dir)
                    || aliases
                        .iter()
                        .any(|alias| *alias == *path || is_descendant(alias, path));
                node.kind == FileNodeKind::Directory && affected
            })
            .map(|(path, _)| path.clone())
            .collect();
        let mut requests = Vec::new();
        for path in paths {
            let Some(node) = self.nodes.get(&path) else {
                continue;
            };
            if node.expanded && self.ancestors_current(&path) {
                if let Ok(request) = self.start_load(&path) {
                    requests.push(request);
                }
            } else {
                self.pending.remove(&path);
                if let Some(node) = self.nodes.get_mut(&path) {
                    if node.state != FileNodeState::Unloaded {
                        self.projection_revision += 1;
                    }
                    node.state = FileNodeState::Unloaded;
                }
            }
        }
        requests
    }

    pub fn expand(&mut self, path: &FilesTreePath) -> Result<Vec<TreeLoadRequest>, TreeModelError> {
        self.ensure_active()?;
        let node = self
            .nodes
            .get_mut(path)
            .ok_or_else(|| TreeModelError::UnknownPath(path.clone()))?;
        if node.kind != FileNodeKind::Directory {
            return Err(TreeModelError::NotDirectory(path.clone()));
        }
        if !node.expanded {
            self.projection_revision += 1;
            // Collapsed directories are not watched on per-directory platforms.
            // Always revalidate on expansion, retaining usable rows during I/O.
            if matches!(node.state, FileNodeState::Loaded { .. }) {
                node.expanded = true;
                if let FilesTreePath::Entry(file) = path {
                    self.expanded_paths.insert(file.clone());
                }
                let directories = self
                    .nodes
                    .keys()
                    .filter(|candidate| *candidate == path || is_descendant(path, candidate))
                    .map(|path| path.as_relative_path().to_path_buf())
                    .collect::<Vec<_>>();
                return Ok(self.invalidate(&directories, false));
            }
        }
        node.expanded = true;
        if let FilesTreePath::Entry(path) = path {
            self.expanded_paths.insert(path.clone());
        }
        let mut requests = Vec::new();
        self.schedule_expanded_loads(path, &mut requests)?;
        Ok(requests)
    }

    pub fn collapse(&mut self, path: &FilesTreePath) -> Result<(), TreeModelError> {
        self.ensure_active()?;
        let node = self
            .nodes
            .get_mut(path)
            .ok_or_else(|| TreeModelError::UnknownPath(path.clone()))?;
        if node.kind != FileNodeKind::Directory {
            return Err(TreeModelError::NotDirectory(path.clone()));
        }
        if node.expanded {
            self.projection_revision += 1;
        }
        node.expanded = false;
        if let FilesTreePath::Entry(path) = path {
            self.expanded_paths.remove(path);
        }
        let descendants: Vec<_> = self
            .nodes
            .keys()
            .filter(|candidate| is_descendant(path, candidate))
            .cloned()
            .collect();
        let pending = self.pending.remove(path);
        for descendant in descendants {
            let pending = self.pending.remove(&descendant);
            let child = self.nodes.get_mut(&descendant).expect("indexed descendant");
            if pending || matches!(child.state, FileNodeState::Loading { .. }) {
                child.request_generation = next_tree_token();
                if matches!(child.state, FileNodeState::Loading { .. }) {
                    child.state = FileNodeState::Unloaded;
                }
            }
        }
        let node = self.nodes.get_mut(path).expect("indexed directory");
        if pending || matches!(node.state, FileNodeState::Loading { .. }) {
            node.request_generation = next_tree_token();
            if matches!(node.state, FileNodeState::Loading { .. }) {
                node.state = FileNodeState::Unloaded;
            }
        }
        Ok(())
    }

    pub fn apply_loaded(
        &mut self,
        request: &TreeLoadRequest,
        children: Vec<WorkspaceNode>,
    ) -> Result<Vec<TreeLoadRequest>, TreeModelError> {
        if !self.request_is_current(request) {
            return Ok(Vec::new());
        }
        let mut child_nodes = Vec::with_capacity(children.len());
        let mut unsupported_filename_count = 0;
        for child in children {
            if !is_direct_child(&request.path, &child.relative_path) {
                return Err(TreeModelError::InvalidChildPath);
            }
            if child.relative_path.to_str().is_none() {
                unsupported_filename_count += 1;
                continue;
            }
            let file_id = WorkspaceFileId::new(&child.relative_path)
                .map_err(|_| TreeModelError::InvalidChildPath)?;
            let expanded = self.expanded_paths.contains(&file_id);
            child_nodes.push(
                FileNode::from_workspace_node(child, expanded)
                    .map_err(|_| TreeModelError::InvalidChildPath)?,
            );
        }

        // Modified time affects ordering only when explicitly selected. Compare only
        // this directory's listing instead of rebuilding the full projection.
        let unchanged = self.nodes.get(&request.path).is_some_and(|node| {
            matches!(&node.state, FileNodeState::Loaded { children }
                if children.iter().eq(child_nodes.iter().map(|node| &node.path)))
                && node.unsupported_filename_count == unsupported_filename_count
        }) && child_nodes.iter().all(|child| {
            self.nodes.get(&child.path).is_some_and(|old| {
                old.name == child.name
                    && old.kind == child.kind
                    && old.is_symlink == child.is_symlink
                    && old.expanded == child.expanded
                    && (self.preferences.field
                        != octarium_domain::settings::file_tree::FileTreeSortField::Modified
                        || old.modified == child.modified)
            })
        });
        if !unchanged {
            self.projection_revision += 1;
        }
        let new_paths: BTreeSet<_> = child_nodes.iter().map(|node| node.path.clone()).collect();
        let old_children: Vec<_> = self
            .nodes
            .keys()
            .filter(|path| direct_child_path(&request.path, path))
            .cloned()
            .collect();
        for old_child in old_children {
            if !new_paths.contains(&old_child) {
                self.remove_subtree(&old_child);
            }
        }
        let child_paths: Vec<_> = child_nodes.iter().map(|node| node.path.clone()).collect();
        for mut child in child_nodes {
            if let Some(existing) = self.nodes.get(&child.path)
                && existing.kind == child.kind
                && existing.is_symlink == child.is_symlink
            {
                child.state = existing.state.clone();
                child.request_generation = existing.request_generation;
                child.unsupported_filename_count = existing.unsupported_filename_count;
            } else {
                self.remove_subtree(&child.path);
            }
            self.nodes.insert(child.path.clone(), child);
        }
        self.pending.remove(&request.path);
        let node = self
            .nodes
            .get_mut(&request.path)
            .ok_or_else(|| TreeModelError::UnknownPath(request.path.clone()))?;
        node.state = FileNodeState::Loaded {
            children: child_paths.clone(),
        };
        node.unsupported_filename_count = unsupported_filename_count;

        let mut follow_up = Vec::new();
        for child_path in child_paths {
            let should_load = self.nodes.get(&child_path).is_some_and(|child| {
                child.kind == FileNodeKind::Directory
                    && child.expanded
                    && matches!(child.state, FileNodeState::Unloaded)
            });
            if should_load {
                follow_up.push(self.start_load(&child_path)?);
            }
        }
        Ok(follow_up)
    }

    pub fn apply_error(&mut self, request: &TreeLoadRequest, error: WorkspaceError) -> bool {
        if !self.request_is_current(request) {
            return false;
        }
        self.pending.remove(&request.path);
        let Some(node) = self.nodes.get_mut(&request.path) else {
            return false;
        };
        if !matches!(&node.state, FileNodeState::Error { error: previous, .. } if previous == &error)
        {
            self.projection_revision += 1;
        }
        node.state = FileNodeState::Error {
            generation: request.generation,
            error,
        };
        true
    }

    pub fn teardown(&mut self) {
        self.workspace_generation = next_tree_token();
        self.active = false;
        self.nodes.clear();
        self.pending.clear();
        self.expanded_paths.clear();
        self.projection_revision += 1;
    }

    fn ensure_active(&self) -> Result<(), TreeModelError> {
        if self.active {
            Ok(())
        } else {
            Err(TreeModelError::WorkspaceClosed)
        }
    }

    fn start_load(&mut self, path: &FilesTreePath) -> Result<TreeLoadRequest, TreeModelError> {
        self.ensure_active()?;
        let node = self
            .nodes
            .get_mut(path)
            .ok_or_else(|| TreeModelError::UnknownPath(path.clone()))?;
        if node.kind != FileNodeKind::Directory {
            return Err(TreeModelError::NotDirectory(path.clone()));
        }
        node.request_generation = next_tree_token();
        let generation = node.request_generation;
        // A watch refresh keeps usable rows and selection while I/O runs.
        if !matches!(node.state, FileNodeState::Loaded { .. }) {
            if !matches!(node.state, FileNodeState::Loading { .. }) {
                self.projection_revision += 1;
            }
            node.state = FileNodeState::Loading { generation };
        }
        self.pending.insert(path.clone());
        Ok(TreeLoadRequest {
            workspace_id: self.workspace_id.clone(),
            workspace_generation: self.workspace_generation,
            path: path.clone(),
            generation,
        })
    }

    fn schedule_expanded_loads(
        &mut self,
        path: &FilesTreePath,
        requests: &mut Vec<TreeLoadRequest>,
    ) -> Result<(), TreeModelError> {
        let Some(node) = self.nodes.get(path) else {
            return Err(TreeModelError::UnknownPath(path.clone()));
        };
        if !node.expanded || node.kind != FileNodeKind::Directory {
            return Ok(());
        }
        match &node.state {
            FileNodeState::Unloaded | FileNodeState::Error { .. } => {
                requests.push(self.start_load(path)?);
            }
            FileNodeState::Loading { .. } => {}
            FileNodeState::Loaded { children } => {
                for child in children.clone() {
                    self.schedule_expanded_loads(&child, requests)?;
                }
            }
        }
        Ok(())
    }

    /// Memory-only admission fence for consumers before dispatching a queued
    /// read. Adoption repeats this exact check; renderers must not reconstruct
    /// workspace, pending, generation or expanded-ancestor policy themselves.
    pub fn request_is_current(&self, request: &TreeLoadRequest) -> bool {
        self.active
            && request.workspace_id == self.workspace_id
            && request.workspace_generation == self.workspace_generation
            && self.pending.contains(&request.path)
            && self
                .nodes
                .get(&request.path)
                .is_some_and(|node| node.expanded && node.request_generation == request.generation)
            && self.ancestors_current(&request.path)
    }

    fn ancestors_current(&self, path: &FilesTreePath) -> bool {
        let mut current = path.clone();
        while let FilesTreePath::Entry(file) = current {
            let parent = file.as_path().parent().unwrap_or(Path::new(""));
            current = if parent.as_os_str().is_empty() {
                FilesTreePath::Root
            } else {
                match FilesTreePath::entry(parent) {
                    Ok(parent) => parent,
                    Err(_) => return false,
                }
            };
            if !self.nodes.get(&current).is_some_and(|node| node.expanded &&
                matches!(&node.state, FileNodeState::Loaded { children } if children.contains(path) || children.iter().any(|child| is_descendant(child, path)))) {
                return false;
            }
        }
        true
    }

    fn remove_subtree(&mut self, path: &FilesTreePath) {
        self.pending
            .retain(|candidate| candidate != path && !is_descendant(path, candidate));
        self.nodes
            .retain(|candidate, _| candidate != path && !is_descendant(path, candidate));
    }
}

fn is_direct_child(parent: &FilesTreePath, child: &Path) -> bool {
    match parent {
        FilesTreePath::Root => child
            .parent()
            .is_some_and(|path| path.as_os_str().is_empty()),
        FilesTreePath::Entry(parent) => child.parent() == Some(parent.as_path()),
    }
}

fn direct_child_path(parent: &FilesTreePath, child: &FilesTreePath) -> bool {
    matches!(child, FilesTreePath::Entry(file) if is_direct_child(parent, file.as_path()))
}

fn is_descendant(parent: &FilesTreePath, child: &FilesTreePath) -> bool {
    match (parent, child) {
        (FilesTreePath::Root, FilesTreePath::Entry(_)) => true,
        (FilesTreePath::Entry(parent), FilesTreePath::Entry(child)) => {
            child.as_path() != parent.as_path() && child.as_path().starts_with(parent.as_path())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
