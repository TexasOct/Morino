use std::{
    collections::{HashMap, hash_map::Entry},
    fmt,
    path::Path,
    rc::Rc,
};

use octarium_domain::workspace::{
    IdentityError, ProjectId, RestorePathError, WorkspaceRestoreResolver, WorkspaceTabKey,
};

// Canonicalization belongs to this service boundary; persisted decoding is lexical.
pub trait ProjectIdExt {
    fn from_canonical_root(root: &Path) -> Result<ProjectId, IdentityError>;
}

impl ProjectIdExt for ProjectId {
    /// Resolve a live root to its canonical existing directory.
    fn from_canonical_root(root: &Path) -> Result<Self, IdentityError> {
        let root = root
            .canonicalize()
            .map_err(|_| IdentityError::WorkspaceRootNotCanonical)?;
        if !root.is_dir() {
            return Err(IdentityError::WorkspaceRootNotCanonical);
        }
        Self::from_persisted_path(&root)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DuplicateLogicalTab(pub WorkspaceTabKey);

impl fmt::Display for DuplicateLogicalTab {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "logical tab is already registered: {:?}", self.0)
    }
}

impl std::error::Error for DuplicateLogicalTab {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OpenTabResult<'a, T> {
    Opened(&'a T),
    FocusExisting(&'a T),
}

#[derive(Clone, Debug)]
pub struct OpenTabRegistry<T> {
    resolver: Rc<dyn WorkspaceRestoreResolver>,
    tabs: HashMap<WorkspaceTabKey, T>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OpenTabRegistryError {
    Duplicate(DuplicateLogicalTab),
    InvalidFile(RestorePathError),
}

impl fmt::Display for OpenTabRegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Duplicate(error) => error.fmt(formatter),
            Self::InvalidFile(error) => {
                write!(formatter, "invalid workspace file identity: {error}")
            }
        }
    }
}

impl std::error::Error for OpenTabRegistryError {}

impl<T> OpenTabRegistry<T> {
    /// Builds a registry from an owned handle to a restore resolver.
    ///
    /// The file layer's workspace service is the production resolver; the clone
    /// bound exists only so the registry can hold one for as long as the tabs
    /// live.
    pub fn new<R>(resolver: &R) -> Self
    where
        R: WorkspaceRestoreResolver + Clone + 'static,
    {
        Self {
            resolver: Rc::new(resolver.clone()),
            tabs: HashMap::new(),
        }
    }

    pub fn lookup(&self, key: &WorkspaceTabKey) -> Result<Option<&T>, OpenTabRegistryError> {
        let key = self.resolve_key(key)?;
        Ok(self.tabs.get(&key))
    }

    pub fn lookup_mut(
        &mut self,
        key: &WorkspaceTabKey,
    ) -> Result<Option<&mut T>, OpenTabRegistryError> {
        let key = self.resolve_key(key)?;
        Ok(self.tabs.get_mut(&key))
    }

    pub fn register(
        &mut self,
        key: WorkspaceTabKey,
        handle: T,
    ) -> Result<&T, OpenTabRegistryError> {
        let key = self.resolve_key(&key)?;
        match self.tabs.entry(key) {
            Entry::Occupied(entry) => Err(OpenTabRegistryError::Duplicate(DuplicateLogicalTab(
                entry.key().clone(),
            ))),
            Entry::Vacant(entry) => Ok(entry.insert(handle)),
        }
    }

    pub fn open_or_focus(
        &mut self,
        key: WorkspaceTabKey,
        open: impl FnOnce(&WorkspaceTabKey) -> T,
    ) -> Result<OpenTabResult<'_, T>, OpenTabRegistryError> {
        let key = self.resolve_key(&key)?;
        match self.tabs.entry(key) {
            Entry::Occupied(entry) => Ok(OpenTabResult::FocusExisting(entry.into_mut())),
            Entry::Vacant(entry) => {
                let handle = open(entry.key());
                Ok(OpenTabResult::Opened(entry.insert(handle)))
            }
        }
    }

    pub fn unregister(&mut self, key: &WorkspaceTabKey) -> Result<Option<T>, OpenTabRegistryError> {
        let key = self.resolve_key(key)?;
        Ok(self.tabs.remove(&key))
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    fn resolve_key(&self, key: &WorkspaceTabKey) -> Result<WorkspaceTabKey, OpenTabRegistryError> {
        match key {
            WorkspaceTabKey::SubagentsBrowser
            | WorkspaceTabKey::Session { .. }
            | WorkspaceTabKey::Subagents { .. }
            | WorkspaceTabKey::Agent { .. }
            | WorkspaceTabKey::Git
            | WorkspaceTabKey::Browser { .. }
            | WorkspaceTabKey::Terminal { .. } => Ok(key.clone()),
            WorkspaceTabKey::File { path } => self
                .resolver
                .canonical_file_identity(path)
                .map(WorkspaceTabKey::file)
                .map_err(OpenTabRegistryError::InvalidFile),
        }
    }
}
