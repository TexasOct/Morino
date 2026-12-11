//! One controller-generation pointer custody, independent of native mounts.
use std::sync::{Arc, Mutex};

use octarium_sync::PoisonExt;

use super::operation::OperationId;
use crate::input::Button;

/// Why an observation cannot acquire the retained pointer lane yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerClaimError {
    GenerationChanged,
    PendingOperation,
    OwnedByOtherMount,
}
impl std::fmt::Display for PointerClaimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::GenerationChanged => "Terminal pointer generation changed",
            Self::PendingOperation => "An original terminal pointer operation is still settling",
            Self::OwnedByOtherMount => "Terminal pointer custody is held by another mount",
        })
    }
}
impl std::error::Error for PointerClaimError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemotePointer {
    Released,
    Pressed,
    Unknown,
}
#[derive(Clone, Copy)]
pub enum PointerEffect {
    Press(Button),
    Release(Button),
    Motion,
}
#[derive(Clone, Copy)]
pub struct PointerView {
    pub remote: RemotePointer,
    pub operation: Option<OperationId>,
}
pub(super) struct Custody {
    generation: u64,
    owner: Option<u64>,
    owner_blocked: bool,
    remote: RemotePointer,
    button: Option<Button>,
    operation: Option<OperationId>,
    pending: Option<(OperationId, PointerEffect)>,
}
impl Default for Custody {
    fn default() -> Self {
        Self {
            generation: 0,
            owner: None,
            owner_blocked: true,
            remote: RemotePointer::Unknown,
            button: None,
            operation: None,
            pending: None,
        }
    }
}
impl Custody {
    // Only the actual controller generation creation calls this, never mount.
    pub(super) fn begin(&mut self, generation: u64) {
        self.generation = generation;
        self.owner = None;
        self.owner_blocked = true;
        self.remote = RemotePointer::Released;
        self.button = None;
        self.operation = None;
        self.pending = None;
    }
    pub(super) fn claim(
        &mut self,
        generation: u64,
        mount: u64,
    ) -> Result<PointerView, PointerClaimError> {
        if generation == 0 || generation != self.generation {
            return Err(PointerClaimError::GenerationChanged);
        }
        if self.pending.is_some() {
            return Err(PointerClaimError::PendingOperation);
        }
        if self.owner.is_some_and(|owner| owner != mount) {
            return Err(PointerClaimError::OwnedByOtherMount);
        }
        if self.owner != Some(mount) {
            self.owner_blocked = self.remote != RemotePointer::Released;
        }
        self.owner = Some(mount);
        Ok(self.view())
    }
    pub(super) fn view(&self) -> PointerView {
        PointerView {
            remote: self.remote,
            operation: self.operation,
        }
    }
    pub(super) fn admit(&mut self, id: OperationId, effect: PointerEffect) -> Result<(), String> {
        if id.generation != self.generation
            || self.owner != Some(id.mount)
            || self.pending.is_some()
            || self.owner_blocked
        {
            return Err("Terminal pointer operation belongs to unavailable custody".into());
        }
        if self.remote == RemotePointer::Unknown {
            return Err("Remote pointer state is unknown".into());
        }
        match effect {
            PointerEffect::Press(_) if self.remote != RemotePointer::Released => {
                return Err("Remote pointer already has a captured button".into());
            }
            PointerEffect::Release(button) if self.button != Some(button) => {
                return Err("Remote pointer release does not match the captured button".into());
            }
            _ => {}
        }
        self.pending = Some((id, effect));
        Ok(())
    }
    pub(super) fn rollback(&mut self, id: OperationId) {
        if self.pending.is_some_and(|(pending, _)| pending == id) {
            self.pending = None;
        }
    }
    fn settle(&mut self, id: OperationId, result: &Result<(), String>) {
        let Some((pending, effect)) = self.pending else {
            return;
        };
        if pending != id || self.generation != id.generation {
            return;
        }
        self.pending = None;
        self.operation = Some(id);
        if result.is_err() {
            self.remote = RemotePointer::Unknown;
            return;
        }
        match effect {
            PointerEffect::Press(button) => {
                self.button = Some(button);
                self.remote = RemotePointer::Pressed;
            }
            PointerEffect::Release(button) if self.button == Some(button) => {
                self.button = None;
                self.remote = RemotePointer::Released;
            }
            PointerEffect::Release(_) => {
                self.remote = RemotePointer::Unknown;
            }
            PointerEffect::Motion => {}
        }
    }
}

pub struct PointerLease {
    pub(super) custody: Arc<Mutex<Custody>>,
    pub(super) generation: u64,
    pub(super) mount: u64,
}
impl PointerLease {
    pub fn view(&self) -> PointerView {
        let custody = self.custody.lock_or_recover();
        if custody.generation != self.generation || custody.owner != Some(self.mount) {
            return PointerView {
                remote: RemotePointer::Unknown,
                operation: None,
            };
        }
        custody.view()
    }
}
impl Drop for PointerLease {
    fn drop(&mut self) {
        let mut custody = self.custody.lock_or_recover();
        if custody.generation == self.generation && custody.owner == Some(self.mount) {
            custody.owner = None; // Remote state and pending result are never reset.
        }
    }
}
pub(super) struct Settlement {
    pub(super) custody: Arc<Mutex<Custody>>,
    pub(super) id: OperationId,
}
impl Settlement {
    pub(super) fn finish(self, result: &Result<(), String>) {
        self.custody.lock_or_recover().settle(self.id, result);
    }
}

#[cfg(test)]
mod tests;
