//! Bind an observed workspace to the foreground or prewarm browser.
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

use octarium_api::ServiceId;
use octarium_client_store::ClientStore;

use super::*;
use crate::directory_stream::DirectoryLane;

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
pub struct TreeCache(VecDeque<(TreeCacheKey, Arc<TreeProjectionItem>)>);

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

    pub fn poll(&mut self, cache: &mut TreeCache) {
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

/// Native host facts accompanying publication of the current directory view.
pub struct Presentation<'a> {
    pub observation: Option<(&'a WorkspaceKey, &'a Path)>,
    pub request: u64,
    pub supports_directory_create: bool,
    pub preferences_error: Option<String>,
    pub admission_error: Option<&'a (FilesScope, String)>,
}

pub type EditPreferences<'a> = dyn FnMut(&mut FileTreePreferences) + 'a;
pub type UpdatePreferences<'a> =
    dyn FnMut(&mut EditPreferences<'_>) -> Result<FileTreePreferences, String> + 'a;

pub struct TreeAction<'a> {
    pub browser: Option<&'a FileBrowser>,
    pub view: &'a mut FilesView,
    pub admission_error: &'a mut Option<(FilesScope, String)>,
    pub intent: FilesIntent,
    pub request: u64,
    pub update_preferences: &'a mut UpdatePreferences<'a>,
}

pub struct Registration {
    pub on_action: fn(TreeAction<'_>),
    pub project: fn(Option<&FileBrowser>, &FilesView, &FilesView, Presentation<'_>) -> FilesView,
}

pub fn register() -> Registration {
    Registration {
        on_action: dispatch,
        project: |browser, current, previous, host| {
            browser
                .and_then(FileBrowser::take)
                .unwrap_or_else(|| current.clone())
                .publish(previous, host)
        },
    }
}

/// Route a mounted tree action on the original observation. The host supplies
/// access to its preference writer and transports the resulting projection.
fn dispatch(action: TreeAction<'_>) {
    let TreeAction {
        browser,
        view,
        admission_error,
        intent,
        request,
        update_preferences,
    } = action;
    if view.scope.as_ref() != Some(&intent.scope) || request != intent.scope.request {
        return;
    }
    let scope = intent.scope.clone();
    *admission_error = None;
    view.error = None;
    let result = (|| {
        let browser = browser.ok_or("Files observation unavailable")?;
        match intent.action {
            FilesAction::SetPreferences(change) => {
                if intent.key != TreeProjectionKey::Node(FilesTreePath::Root)
                    || view.tree.as_ref().is_none_or(|root| root.key != intent.key)
                {
                    return Err("File-tree preferences require the current root".into());
                }
                let preferences = update_preferences(&mut |preferences| change.apply(preferences))?;
                browser.set_preferences(&scope, preferences)
            }
            _ => browser.submit(intent),
        }
    })();
    if let Err(error) = result {
        view.error = Some(error.clone());
        *admission_error = Some((scope, error));
    }
}

impl FilesView {
    fn publish(mut self, previous: &Self, host: Presentation<'_>) -> Self {
        self.cached_tree = if self.error.is_none()
            && self.scope == previous.scope
            && (self.tree.is_none() || self.loading.as_ref() == Some(&FilesTreePath::Root))
        {
            previous
                .cached_tree
                .clone()
                .or_else(|| previous.tree.as_ref().cloned().map(Arc::new))
        } else {
            None
        };
        self.workspace_root = host.observation.and_then(|(workspace, root)| {
            self.scope
                .as_ref()
                .filter(|scope| scope.request == host.request && &scope.workspace == workspace)
                .map(|_| PathBuf::from(root))
        });
        self.can_create_directory = self.workspace_root.is_some() && host.supports_directory_create;
        self.preferences_error = host.preferences_error;
        if let Some((scope, error)) = host.admission_error
            && self.scope.as_ref() == Some(scope)
        {
            self.error = Some(error.clone());
        }
        self
    }
}
