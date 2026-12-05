//! Bind an observed workspace to the foreground or prewarm browser.
use std::path::{Path, PathBuf};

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

    pub fn register_prewarm(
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

/// Native host facts accompanying publication of the current directory view.
pub struct Presentation<'a> {
    pub observation: Option<(&'a WorkspaceKey, &'a Path)>,
    pub request: u64,
    pub supports_directory_create: bool,
    pub preferences_error: Option<String>,
    pub admission_error: Option<&'a (FilesScope, String)>,
}

impl FilesView {
    pub fn publish(mut self, previous: &Self, host: Presentation<'_>) -> Self {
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
