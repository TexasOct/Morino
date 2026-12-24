//! Onboarding state for a workspace root without a repository.
//!
//! Drafts live here; the displayed step is derived from observed facts on every
//! render (see `GitView::setup_step`). Nothing records "the user has seen this
//! before", so a refreshed probe always states the current truth.
use octarium_api::git::{GitIdentity, GitPath, GitStatus};
use serde::Serialize;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum SetupStep {
    /// The installed tool is missing or too old; the step explains only.
    Tool,
    Init,
    Identity,
    FirstCommit,
    Worktree,
    Remote,
}

impl SetupStep {
    /// Steps the user may dismiss to keep using the read-only panel.
    pub fn optional(self) -> bool {
        matches!(self, Self::Worktree)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GitSetup {
    /// Initial branch name; the probe's `init.defaultBranch` fills it until the
    /// user edits it.
    pub branch: String,
    pub branch_touched: bool,
    pub identity_name: String,
    pub identity_email: String,
    pub message: String,
    /// Destination of a linked worktree; empty asks the pane for a sibling
    /// default once the user types into it.
    pub worktree_path: String,
    pub worktree_branch: String,
    pub remote_name: String,
    pub remote_url: String,
    /// This panel created the repository, so the follow-up steps are offered
    /// here rather than interpreted as an existing repository's state.
    pub initialized: bool,
    /// The single in-flight setup action. One at a time keeps every step's
    /// result attributable to the request that produced it.
    pub busy: Option<SetupStep>,
    /// Refusal of the current step, shown beside it instead of as a toast.
    pub refusal: Option<String>,
    /// Optional steps are dismissed one at a time: skipping the worktree must
    /// still leave the remote card reachable.
    pub dismissed_worktree: bool,
    pub dismissed_remote: bool,
}

impl GitSetup {
    /// Adopt probe facts without overwriting what the user typed.
    pub fn adopt(&mut self, default_branch: &str, identity: Option<&GitIdentity>) {
        if !self.branch_touched && self.branch.is_empty() {
            self.branch = default_branch.to_owned();
        }
        if let Some(identity) = identity
            && self.identity_name.is_empty()
            && self.identity_email.is_empty()
        {
            self.identity_name = identity.name.clone();
            self.identity_email = identity.email.clone();
        }
    }

    pub fn identity(&self) -> Option<GitIdentity> {
        let name = self.identity_name.trim();
        let email = self.identity_email.trim();
        (!name.is_empty() && !email.is_empty()).then(|| GitIdentity {
            name: name.to_owned(),
            email: email.to_owned(),
        })
    }

    pub fn message(&self) -> String {
        let message = self.message.trim();
        if message.is_empty() {
            "Initial commit".to_owned()
        } else {
            message.to_owned()
        }
    }
}

/// Everything the first commit will record: current changed paths, excluding
/// conflicted entries, which Git would mark resolved instead of adding bytes.
pub fn commit_paths(status: &GitStatus) -> Vec<GitPath> {
    status
        .paths
        .iter()
        .filter(|entry| !entry.conflicted)
        .map(|entry| entry.path.clone())
        .collect()
}
