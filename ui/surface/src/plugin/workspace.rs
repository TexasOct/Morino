//! Workspace capabilities exposed across the surface frame.

use std::{collections::HashMap, path::PathBuf, rc::Rc};

/// A request to make a directory available as a project.
///
/// A feature that creates a working tree produces a path; whether that path
/// becomes a registered project, and how the frame navigates to it, belongs to
/// the frame. Defining the capability here keeps that decision out of the
/// feature that happens to know a path.
#[derive(Clone)]
pub struct WorkspaceOpen(pub Rc<dyn Fn(PathBuf) -> Result<(), String>>);

impl WorkspaceOpen {
    pub fn new(open: impl Fn(PathBuf) -> Result<(), String> + 'static) -> Self {
        Self(Rc::new(open))
    }

    /// Ask the frame to make `path` available as a project.
    pub fn request(&self, path: PathBuf) -> Result<(), String> {
        (self.0)(path)
    }
}

/// Neutral per-workspace repository summary projected for shell chrome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceVcsSummary {
    pub branch: Option<String>,
    pub worktree: PathBuf,
    pub linked_worktree: bool,
}

/// Read-only workspace VCS summary provider registered into `FrameServices`.
pub trait WorkspaceVcsProvider: 'static {
    fn summaries(&self) -> HashMap<octarium_api::WorkspaceKey, WorkspaceVcsSummary>;
    fn summary_for(&self, workspace: &octarium_api::WorkspaceKey) -> Option<WorkspaceVcsSummary>;
    fn observed_summary(
        &self,
        connected: bool,
        request: u64,
        registry_request: Option<u64>,
        selected: Option<&octarium_api::WorkspaceKey>,
        registry_service: Option<&octarium_api::ServiceId>,
    ) -> Option<(octarium_api::WorkspaceKey, WorkspaceVcsSummary)>;
}

/// Type-safe wrapper registering [`WorkspaceVcsProvider`] into `FrameServices`.
#[derive(Clone)]
pub struct WorkspaceVcsService(pub Rc<dyn WorkspaceVcsProvider>);
