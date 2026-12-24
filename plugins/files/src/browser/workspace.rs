//! Bind an observed workspace to the foreground or prewarm browser.
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::settings::file_tree::FileTreePreferences;
use octarium_ui_core::store::ClientStore;

use super::{
    DirectoryLane, Disclosure, FileBrowser, FilesAction, FilesIntent, FilesScope, FilesTreePath,
    FilesView, TreeProjectionItem, TreeProjectionKey,
};

impl FileBrowser {
    pub fn register(
        scope: FilesScope,
        root: &Path,
        directory: DirectoryLane,
        request: Arc<AtomicU64>,
        preferences: FileTreePreferences,
        store: Option<ClientStore>,
        published: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        let disclosure = Disclosure::stored(&scope, store, request.clone());
        Self::subscribe(
            scope,
            root.display().to_string(),
            move || directory.replica(),
            request,
            preferences,
            disclosure,
            published,
        )
    }

    fn subscribe_prewarm(
        workspace: WorkspaceKey,
        root: &Path,
        directory: DirectoryLane,
        preferences: FileTreePreferences,
        published: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        Self::subscribe(
            FilesScope {
                workspace,
                request: 0,
                incarnation: 0,
            },
            root.display().to_string(),
            move || directory.replica(),
            Arc::new(AtomicU64::new(0)),
            preferences,
            Disclosure {
                expanded: Default::default(),
                save: Box::new(|_, _| Ok(())),
            },
            published,
        )
    }
}

#[derive(PartialEq, Eq)]
pub struct TreeCacheKey {
    pub service: ServiceId,
    pub workspace: WorkspaceKey,
    pub root: PathBuf,
}

#[derive(Default)]
struct TreeCache(VecDeque<(TreeCacheKey, Arc<TreeProjectionItem>, usize)>);

fn count_tree_nodes(item: &TreeProjectionItem) -> usize {
    1 + item.children.iter().map(count_tree_nodes).sum::<usize>()
}

impl TreeCache {
    pub fn restore(&self, key: &TreeCacheKey) -> Option<Arc<TreeProjectionItem>> {
        self.0
            .iter()
            .find(|(saved, _, _)| saved == key)
            .map(|(_, tree, _)| tree.clone())
    }

    pub fn withdraw(&mut self, key: TreeCacheKey, view: &mut FilesView) {
        if view
            .scope
            .as_ref()
            .is_some_and(|scope| scope.workspace == key.workspace)
            && view.loading.as_ref() != Some(&FilesTreePath::Root)
            && view.error.is_none()
            && let Some(tree) = view.tree.take()
        {
            self.remember(key, tree);
        }
    }

    pub fn remember_retained(&mut self, key: TreeCacheKey, view: &FilesView) {
        if view
            .scope
            .as_ref()
            .is_some_and(|scope| scope.workspace == key.workspace)
            && view.loading.as_ref() != Some(&FilesTreePath::Root)
            && view.error.is_none()
            && let Some(tree) = view.tree.as_ref()
        {
            self.remember(key, tree.clone());
        }
    }

    fn remember(&mut self, key: TreeCacheKey, tree: TreeProjectionItem) {
        const MAX_WORKSPACES: usize = 16;
        const MAX_TOTAL_NODES: usize = 100_000;
        self.remember_within(key, tree, MAX_WORKSPACES, MAX_TOTAL_NODES);
    }

    fn remember_within(
        &mut self,
        key: TreeCacheKey,
        tree: TreeProjectionItem,
        max_workspaces: usize,
        max_total_nodes: usize,
    ) {
        self.0.retain(|(saved, _, _)| saved != &key);
        let nodes = count_tree_nodes(&tree);
        self.0.push_back((key, Arc::new(tree), nodes));
        let mut total_nodes: usize = self.0.iter().map(|(_, _, n)| *n).sum();
        while (self.0.len() > max_workspaces || total_nodes > max_total_nodes) && self.0.len() > 1 {
            if let Some((_, _, removed)) = self.0.pop_front() {
                total_nodes = total_nodes.saturating_sub(removed);
            }
        }
    }
}

pub struct Prewarm(Option<(TreeCacheKey, FileBrowser)>);

impl Prewarm {
    pub fn register(
        key: TreeCacheKey,
        directory: DirectoryLane,
        preferences: FileTreePreferences,
        wake: impl Fn() + Send + 'static,
    ) -> Option<Self> {
        let browser = FileBrowser::subscribe_prewarm(
            key.workspace.clone(),
            &key.root,
            directory,
            preferences,
            wake,
        )
        .ok()?;
        Some(Self(Some((key, browser))))
    }

    pub fn cancel(&mut self) {
        self.0 = None;
    }

    pub fn is_settled(&self) -> bool {
        self.0.is_none()
    }

    fn poll(&mut self, cache: &mut TreeCache) {
        let Some((key, browser)) = self.0.take() else {
            return;
        };
        if let Some(view) = browser.take() {
            if view.error.is_some() {
                return;
            }
            if view.loading.is_none()
                && let Some(tree) = view.tree
            {
                cache.remember(key, tree);
                return;
            }
        }
        self.0 = Some((key, browser));
    }
}

pub struct Foreground<'a, D> {
    pub workspace: &'a WorkspaceKey,
    pub root: &'a Path,
    pub directory: D,
    pub supports_directory_create: bool,
}

/// Host inputs for the current observation turn.
pub struct Projection<'a, D, W> {
    pub foreground: Option<Foreground<'a, D>>,
    pub request: &'a Arc<AtomicU64>,
    pub preferences: Option<FileTreePreferences>,
    pub preferences_error: Option<String>,
    pub store: Option<ClientStore>,
    pub wake: W,
}

pub type EditPreferences<'a> = dyn FnMut(&mut FileTreePreferences) + 'a;

#[derive(Default)]
pub struct Runtime {
    browser: Option<FileBrowser>,
    cache: TreeCache,
    incarnation: u64,
    admission_error: Option<(FilesScope, String)>,
}

impl Runtime {
    pub fn begin_observation(
        &mut self,
        workspace: WorkspaceKey,
        request: u64,
    ) -> Result<FilesScope, &'static str> {
        self.incarnation = self
            .incarnation
            .checked_add(1)
            .ok_or("Files observation sequence exhausted")?;
        self.browser = None;
        Ok(FilesScope {
            workspace,
            request,
            incarnation: self.incarnation,
        })
    }

    pub fn withdraw(&mut self, key: Option<TreeCacheKey>, view: &mut FilesView) {
        if let Some(key) = key {
            self.cache.withdraw(key, view);
        }
        self.browser = None;
        self.admission_error = None;
        *view = FilesView::default();
    }

    pub fn detach_retaining_view(&mut self, key: Option<TreeCacheKey>, view: &mut FilesView) {
        if let Some(key) = key {
            self.cache.remember_retained(key, view);
        }
        view.error = None;
        self.browser = None;
        self.admission_error = None;
    }

    pub fn reveal(&self, key: &TreeCacheKey, view: &mut FilesView) {
        view.cached_tree = self.cache.restore(key);
    }

    pub fn revalidate(&self) {
        if let Some(browser) = &self.browser {
            browser.revalidate();
        }
    }

    pub fn clear_cache(&mut self) {
        self.cache.0.clear();
    }

    pub fn poll_prewarm(&mut self, prewarm: &mut Prewarm) {
        prewarm.poll(&mut self.cache);
    }

    pub fn project(
        &mut self,
        view: &mut FilesView,
        inputs: Projection<'_, impl FnOnce() -> DirectoryLane, impl Fn() + Send + 'static>,
    ) -> bool {
        let previous = view.clone();
        let foreground = inputs.foreground;
        let observation = foreground.as_ref().map(|observed| {
            (
                observed.workspace,
                observed.root,
                observed.supports_directory_create,
            )
        });
        if self.browser.is_none()
            // Bootstrap refusal requires explicit reacquisition.
            && view.error.is_none()
            && let Some(scope) = view.scope.clone()
            && inputs.request.load(Ordering::Acquire) == scope.request
            && let Some(observed) = foreground
            && observed.workspace == &scope.workspace
            && let Some(preferences) = inputs.preferences
        {
            match FileBrowser::register(
                scope,
                observed.root,
                (observed.directory)(),
                inputs.request.clone(),
                preferences,
                inputs.store,
                inputs.wake,
            ) {
                Ok(browser) => self.browser = Some(browser),
                Err(error) => view.error = Some(error),
            }
        }
        project_view(
            view,
            &previous,
            self,
            observation,
            inputs.request.load(Ordering::Acquire),
            inputs.preferences_error,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn install_browser_for_test(&mut self, browser: FileBrowser) {
        self.browser = Some(browser);
    }

    /// Route a mounted action on its original observation and use the host's
    /// preference writer for changes that must survive restart.
    pub fn dispatch(
        &mut self,
        view: &mut FilesView,
        intent: FilesIntent,
        request: u64,
        update_preferences: impl FnOnce(&mut EditPreferences<'_>) -> Result<FileTreePreferences, String>,
    ) {
        if view.scope.as_ref() != Some(&intent.scope) || request != intent.scope.request {
            return;
        }
        let scope = intent.scope.clone();
        self.admission_error = None;
        view.error = None;
        let result = (|| {
            let browser = self
                .browser
                .as_ref()
                .ok_or("Files observation unavailable")?;
            match intent.action {
                FilesAction::SetPreferences(change) => {
                    if intent.key != TreeProjectionKey::Node(FilesTreePath::Root)
                        || view.tree.as_ref().is_none_or(|root| root.key != intent.key)
                    {
                        return Err("File-tree preferences require the current root".into());
                    }
                    let preferences =
                        update_preferences(&mut |preferences| change.apply(preferences))?;
                    browser.set_preferences(&scope, preferences)
                }
                _ => browser.submit(intent),
            }
        })();
        if let Err(error) = result {
            view.error = Some(error.clone());
            self.admission_error = Some((scope, error));
        }
    }
}

fn project_view(
    view: &mut FilesView,
    previous: &FilesView,
    runtime: &Runtime,
    observation: Option<(&WorkspaceKey, &Path, bool)>,
    request: u64,
    preferences_error: Option<String>,
) -> bool {
    if let Some(projected) = runtime.browser.as_ref().and_then(FileBrowser::take) {
        *view = projected;
    }
    view.cached_tree = if view.error.is_none()
        && view.scope == previous.scope
        && (view.tree.is_none() || view.loading.as_ref() == Some(&FilesTreePath::Root))
    {
        previous
            .cached_tree
            .clone()
            .or_else(|| previous.tree.as_ref().cloned().map(Arc::new))
    } else {
        None
    };
    view.workspace_root = observation.and_then(|(workspace, root, _)| {
        view.scope
            .as_ref()
            .filter(|scope| scope.request == request && &scope.workspace == workspace)
            .map(|_| PathBuf::from(root))
    });
    view.can_create_directory =
        view.workspace_root.is_some() && observation.is_some_and(|(_, _, supported)| supported);
    view.preferences_error = preferences_error;
    if let Some((scope, error)) = &runtime.admission_error
        && view.scope.as_ref() == Some(scope)
    {
        view.error = Some(error.clone());
    }
    view != previous
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;
    use crate::TreeProjectionKind;

    fn make_tree(child_files: usize) -> TreeProjectionItem {
        let children = (0..child_files)
            .map(|i| {
                let path = FilesTreePath::entry(format!("f-{i}.rs")).unwrap();
                TreeProjectionItem {
                    key: TreeProjectionKey::Node(path.clone()),
                    path,
                    name: format!("f-{i}.rs"),
                    kind: TreeProjectionKind::File,
                    is_symlink: false,
                    expanded: false,
                    children: Vec::new(),
                }
            })
            .collect();
        TreeProjectionItem {
            key: TreeProjectionKey::Node(FilesTreePath::Root),
            path: FilesTreePath::Root,
            name: "root".into(),
            kind: TreeProjectionKind::Directory,
            is_symlink: false,
            expanded: true,
            children,
        }
    }

    fn key_for(name: &str) -> TreeCacheKey {
        let backend = BackendId::parse("files-cache").unwrap();
        TreeCacheKey {
            service: ServiceId {
                backend: backend.clone(),
                epoch: 1,
            },
            workspace: WorkspaceKey {
                backend,
                workspace: WorkspaceId::parse(name).unwrap(),
            },
            root: PathBuf::from(format!("/{name}")),
        }
    }

    #[test]
    fn tree_cache_remember_within_evicts_oldest_entries_beyond_node_budget() {
        let mut cache = TreeCache::default();

        // 5 nodes each (1 root + 4 children) -> total 10 <= budget 10.
        cache.remember_within(key_for("w1"), make_tree(4), 16, 10);
        cache.remember_within(key_for("w2"), make_tree(4), 16, 10);
        assert!(cache.restore(&key_for("w1")).is_some());
        assert!(cache.restore(&key_for("w2")).is_some());

        // Adding W3 (4 nodes) pushes total to 14 -> W1 evicted, W2 + W3 fit (9 <= 10).
        cache.remember_within(key_for("w3"), make_tree(3), 16, 10);
        assert!(cache.restore(&key_for("w1")).is_none());
        assert!(cache.restore(&key_for("w2")).is_some());
        assert!(cache.restore(&key_for("w3")).is_some());

        // Adding oversized W4 (20 nodes > 10) evicts W2 and W3 yet retains W4 alone.
        cache.remember_within(key_for("w4"), make_tree(19), 16, 10);
        assert!(cache.restore(&key_for("w2")).is_none());
        assert!(cache.restore(&key_for("w3")).is_none());
        assert!(cache.restore(&key_for("w4")).is_some());
    }
}
