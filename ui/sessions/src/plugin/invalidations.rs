//! Session rows invalidated across publications the window has not taken yet.
use std::collections::HashSet;

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};

#[derive(PartialEq, Eq)]
pub struct Scope {
    pub request: u64,
    pub service: Option<ServiceId>,
    pub workspace: Option<WorkspaceKey>,
}

#[derive(Default)]
pub struct Invalidations {
    scope: Option<Scope>,
    dirty: HashSet<SessionKey>,
    reset: bool,
}

impl Invalidations {
    pub fn record(
        &mut self,
        scope: Scope,
        dirty: impl IntoIterator<Item = SessionKey>,
        reset: bool,
    ) {
        let reset = reset
            || self
                .scope
                .as_ref()
                .is_some_and(|previous| previous != &scope);
        if reset {
            self.dirty.clear();
        }
        self.dirty.extend(dirty);
        self.reset |= reset;
        self.scope = Some(scope);
    }

    /// Consume pending changes while retaining the last published scope.
    pub fn drain(&mut self) -> (Vec<SessionKey>, bool) {
        (
            self.dirty.drain().collect(),
            std::mem::take(&mut self.reset),
        )
    }
}

#[cfg(test)]
mod tests;
