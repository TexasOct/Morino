//! What a start needs, without naming how the agent is started.

use std::path::PathBuf;

use morino_domain::SessionId;

use crate::{NativeSessionRef, RecordedSelection};

/// One request to bring a session up.
///
/// The implementation owns every detail this type does not carry: executable
/// discovery, argv, environment, storage directory, transport framing.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentLaunchRequest {
    /// Product identity. Stays stable across restarts of the same session.
    pub session: SessionId,
    /// Canonical workspace root; the agent's working directory.
    pub workspace: PathBuf,
    /// Captured storage authority; adapters own the layout beneath it.
    pub storage_root: Option<PathBuf>,
    /// Re-open existing agent state. `None` starts fresh.
    pub resume: Option<NativeSessionRef>,
    /// Require a new native process for this existing, exact durable member.
    /// A scoped directory checks this nonzero epoch and absence of a confirmed
    /// native binding atomically. It must never substitute a resume locator or
    /// return an already-running process. None preserves ordinary resume policy.
    pub fresh_membership_epoch: Option<u64>,
    /// Model/thinking to apply to the first turn.
    pub selection: RecordedSelection,
}

impl AgentLaunchRequest {
    pub fn new(session: SessionId, workspace: impl Into<PathBuf>) -> Self {
        Self {
            session,
            workspace: workspace.into(),
            storage_root: None,
            resume: None,
            fresh_membership_epoch: None,
            selection: RecordedSelection::default(),
        }
    }

    pub fn resuming(mut self, native: NativeSessionRef) -> Self {
        self.resume = Some(native);
        self
    }

    pub fn with_selection(mut self, selection: RecordedSelection) -> Self {
        self.selection = selection;
        self
    }

    pub fn is_resume(&self) -> bool {
        self.resume.is_some()
    }
}
