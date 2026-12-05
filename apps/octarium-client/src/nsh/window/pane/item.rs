//! Canonical pane resource identity. View rendering and selection stay in the
//! dock; window state owns the exact identity used by placement and persistence.
use octarium_domain::workspace::{BrowserTabId, WorkspaceFileId};
use octarium_ui_git::view::git::tab::GitTab;
#[cfg(test)]
use octarium_ui_git::view::git::tiled::GitTile;
use octarium_ui_surface::window::resource::ResourceKey;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct PaneItem(Payload);

impl std::fmt::Debug for PaneItem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:?}", self.0)
    }
}

/// The kind-owned payload; never exposed outside this module.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Payload {
    Session(octarium_api::SessionKey),
    File(WorkspaceFileId),
    Terminal(u64),
    Git(GitTab),
    Browser(BrowserTabId),
}

impl PaneItem {
    pub(crate) fn session(key: octarium_api::SessionKey) -> Self {
        Self(Payload::Session(key))
    }

    pub(crate) fn file(file: WorkspaceFileId) -> Self {
        Self(Payload::File(file))
    }

    pub(crate) fn terminal(request: u64) -> Self {
        Self(Payload::Terminal(request))
    }

    #[cfg(test)]
    pub(crate) fn git(window: GitTile) -> Self {
        Self::git_tab(window.into())
    }

    #[cfg(test)]
    pub(crate) fn git_graph(workspace: octarium_api::WorkspaceKey) -> Self {
        Self::git_tab(GitTab::Graph(workspace))
    }

    pub(crate) fn git_tab(tab: GitTab) -> Self {
        Self(Payload::Git(tab))
    }

    pub(crate) fn browser(id: BrowserTabId) -> Self {
        Self(Payload::Browser(id))
    }

    pub(crate) fn as_browser(&self) -> Option<&BrowserTabId> {
        match &self.0 {
            Payload::Browser(id) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn is_session(&self) -> bool {
        matches!(self.0, Payload::Session(_))
    }

    /// The registered kind id for this identity.
    pub(crate) fn kind(&self) -> &'static str {
        match self.0 {
            Payload::Session(_) => "session",
            Payload::File(_) => "file",
            Payload::Terminal(_) => "terminal",
            Payload::Git(_) => "git",
            Payload::Browser(_) => "browser",
        }
    }

    /// The session payload, when this is a session item.
    pub(crate) fn as_session(&self) -> Option<&octarium_api::SessionKey> {
        match &self.0 {
            Payload::Session(key) => Some(key),
            _ => None,
        }
    }

    /// The file payload, when this is a file item.
    pub(crate) fn as_file(&self) -> Option<&WorkspaceFileId> {
        match &self.0 {
            Payload::File(file) => Some(file),
            _ => None,
        }
    }

    /// The terminal payload, when this is a terminal item.
    pub(crate) fn as_terminal(&self) -> Option<u64> {
        match self.0 {
            Payload::Terminal(request) => Some(request),
            _ => None,
        }
    }

    /// The Git window payload, when this is a Git tab.
    pub(crate) fn as_git(&self) -> Option<&GitTab> {
        match &self.0 {
            Payload::Git(window) => Some(window),
            _ => None,
        }
    }

    /// The kind-specific identity, opaque to registries.
    pub(crate) fn resource_key(&self) -> ResourceKey {
        match &self.0 {
            Payload::Session(key) => ResourceKey::new(
                "session",
                serde_json::to_string(key).expect("session identity is serializable"),
            ),
            Payload::File(file) => ResourceKey::new("file", file.as_path().to_string_lossy()),
            Payload::Terminal(request) => ResourceKey::new("terminal", request.to_string()),
            Payload::Browser(id) => ResourceKey::new("browser", id.as_str()),
            Payload::Git(tab) => ResourceKey::new(
                "git",
                serde_json::to_string(tab.workspace()).expect("workspace identity is serializable"),
            ),
        }
    }

    /// The kind-specific identity, opaque to registries.
    pub(crate) fn identity(&self) -> &dyn std::any::Any {
        match &self.0 {
            Payload::Session(key) => key,
            Payload::File(file) => file,
            Payload::Terminal(request) => request,
            Payload::Git(tab) => tab,
            Payload::Browser(id) => id,
        }
    }
}

#[cfg(test)]
mod tests {
    use octarium_domain::workspace::WorkspaceFileId;

    use super::*;

    #[test]
    fn resource_keys_are_kind_tagged_and_stable() {
        let first = PaneItem::file(WorkspaceFileId::new("src/a.rs").unwrap());
        let second = PaneItem::file(WorkspaceFileId::new("src/b.rs").unwrap());
        assert_eq!(first.resource_key(), first.resource_key());
        assert_ne!(first.resource_key(), second.resource_key());
        assert_eq!(first.resource_key().kind(), "file");
        assert_eq!(PaneItem::terminal(7).resource_key().kind(), "terminal");
        assert_ne!(
            PaneItem::terminal(7).resource_key().key(),
            PaneItem::terminal(8).resource_key().key()
        );
    }
}
