//! One controller-generation pointer custody, independent of native mounts.
use std::{
    error::Error,
    fmt::{Display, Formatter},
    sync::{Arc, Mutex},
};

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
impl Display for PointerClaimError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::GenerationChanged => "Terminal pointer generation changed",
            Self::PendingOperation => "An original terminal pointer operation is still settling",
            Self::OwnedByOtherMount => "Terminal pointer custody is held by another mount",
        })
    }
}
impl Error for PointerClaimError {}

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
mod tests {
    use super::{super::operation::Completion, *};

    fn id(mount: u64, sequence: u64) -> OperationId {
        OperationId {
            mount,
            generation: 3,
            epoch: 1,
            sequence,
        }
    }
    fn lease(custody: &Arc<Mutex<Custody>>, mount: u64) -> PointerLease {
        PointerLease {
            custody: custody.clone(),
            generation: 3,
            mount,
        }
    }

    #[test]
    fn claim_diagnostics_distinguish_generation_owner_and_pending_operation() {
        let mut custody = Custody::default();
        assert!(matches!(
            custody.claim(0, 1),
            Err(PointerClaimError::GenerationChanged)
        ));
        custody.begin(3);
        custody.claim(3, 1).unwrap();
        assert!(matches!(
            custody.claim(3, 2),
            Err(PointerClaimError::OwnedByOtherMount)
        ));
        custody.admit(id(1, 1), PointerEffect::Motion).unwrap();
        assert!(matches!(
            custody.claim(3, 2),
            Err(PointerClaimError::PendingOperation)
        ));
        custody.settle(id(1, 1), &Ok(()));
        assert!(matches!(
            custody.claim(3, 2),
            Err(PointerClaimError::OwnedByOtherMount)
        ));
    }

    #[test]
    fn released_remount_is_healthy_and_old_generation_lease_cannot_release_new_owner() {
        let custody = Arc::new(Mutex::new(Custody::default()));
        custody.lock().unwrap().begin(3);
        assert_eq!(
            custody.lock().unwrap().claim(3, 1).unwrap().remote,
            RemotePointer::Released
        );
        drop(lease(&custody, 1));
        assert_eq!(
            custody.lock().unwrap().claim(3, 2).unwrap().remote,
            RemotePointer::Released
        );
        let old = lease(&custody, 2);
        custody.lock().unwrap().begin(4);
        custody.lock().unwrap().claim(4, 3).unwrap();
        let current = PointerLease {
            custody: custody.clone(),
            generation: 4,
            mount: 3,
        };
        assert_eq!(old.view().remote, RemotePointer::Unknown);
        drop(old);
        assert_eq!(current.view().remote, RemotePointer::Released);
        let operation = OperationId {
            generation: 4,
            ..id(3, 1)
        };
        custody
            .lock()
            .unwrap()
            .admit(operation, PointerEffect::Motion)
            .unwrap();
    }

    #[test]
    fn pressed_and_unknown_survive_remount_and_single_button_is_enforced() {
        let custody = Arc::new(Mutex::new(Custody::default()));
        custody.lock().unwrap().begin(3);
        custody.lock().unwrap().claim(3, 1).unwrap();
        let owner = lease(&custody, 1);
        custody
            .lock()
            .unwrap()
            .admit(id(1, 1), PointerEffect::Press(Button::Left))
            .unwrap();
        Settlement {
            custody: custody.clone(),
            id: id(1, 1),
        }
        .finish(&Ok(()));
        assert_eq!(owner.view().remote, RemotePointer::Pressed);
        assert!(
            custody
                .lock()
                .unwrap()
                .admit(id(1, 2), PointerEffect::Press(Button::Right))
                .is_err()
        );
        drop(owner);
        assert_eq!(
            custody.lock().unwrap().claim(3, 2).unwrap().remote,
            RemotePointer::Pressed
        );
        assert!(
            custody
                .lock()
                .unwrap()
                .admit(id(2, 2), PointerEffect::Motion)
                .is_err()
        );
        drop(lease(&custody, 2));
        custody.lock().unwrap().begin(3);
        custody.lock().unwrap().claim(3, 3).unwrap();
        custody
            .lock()
            .unwrap()
            .admit(id(3, 3), PointerEffect::Press(Button::Left))
            .unwrap();
        let (completion, mut result) = Completion::channel(id(3, 3));
        drop(completion.with_pointer(Settlement {
            custody: custody.clone(),
            id: id(3, 3),
        }));
        assert!(result.try_recv().unwrap().result.is_err());
        assert_eq!(lease(&custody, 3).view().remote, RemotePointer::Unknown);
        assert_eq!(
            custody.lock().unwrap().claim(3, 4).unwrap().remote,
            RemotePointer::Unknown
        );
        assert!(
            custody
                .lock()
                .unwrap()
                .admit(id(4, 4), PointerEffect::Motion)
                .is_err()
        );
    }
}
