//! Foundation controller. Effects are interpreted by the composition root, not
//! executed here. Store patches are CAS operations, never disk-write requests.

use std::collections::HashMap;

use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::workspace::ProjectId;

pub(crate) mod content;
pub(crate) mod creation;
pub(crate) mod layout;
pub(crate) mod lifecycle;
pub(crate) mod navigation;
pub(crate) mod order;

#[cfg(test)]
mod tests;

/// Project IDs only have meaning within their backend.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ProjectScope {
    pub backend: BackendId,
    pub project: ProjectId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    WrongScope,
    Stale,
    Busy,
    Inactive,
    Exhausted,
}

/// One per client runtime. No layout or registry snapshots are retained here.
#[derive(Default)]
pub(crate) struct WorkspaceController {
    serial: u64,
    navigation: HashMap<octarium_api::workspace::drafts::ClientWindowId, navigation::Selection>,
    lifecycle: HashMap<WorkspaceKey, lifecycle::WorkspaceLifetime>,
    layout_pending: HashMap<WorkspaceKey, layout::Pending>,
}

impl WorkspaceController {
    fn next_serial(&mut self) -> Result<u64, Refusal> {
        self.serial = self.serial.checked_add(1).ok_or(Refusal::Exhausted)?;
        Ok(self.serial)
    }
}
