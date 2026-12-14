//! Bind an observed workspace to the foreground or prewarm browser.
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

use octarium_api::ServiceId;
use octarium_ui_core::store::ClientStore;

use super::DirectoryLane;
use super::*;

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
struct TreeCache(VecDeque<(TreeCacheKey, Arc<TreeProjectionItem>)>);

impl TreeCache {
    pub fn restore(&self, key: &TreeCacheKey) -> Option<Arc<TreeProjectionItem>> {
        self.0
            .iter()
            .find(|(saved, _)| saved == key)
            .map(|(_, tree)| tree.clone())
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

    fn remember(&mut self, key: TreeCacheKey, tree: TreeProjectionItem) {
        const MAX_WORKSPACES: usize = 16;
        self.0.retain(|(saved, _)| saved != &key);
        self.0.push_back((key, Arc::new(tree)));
        if self.0.len() > MAX_WORKSPACES {
            self.0.pop_front();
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

    pub fn reveal(&self, key: &TreeCacheKey, view: &mut FilesView) {
        view.cached_tree = self.cache.restore(key);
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
