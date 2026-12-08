//! In-process frame transport. NSH props carry only a bounded notification;
//! immutable frames never cross the JSON/native property seam.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, Weak},
};

use octarium_sync::PoisonExt;
use serde::{Deserialize, Serialize};

use super::protocol::Frame;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notice {
    mount: u64,
    sequence: u64,
    generation: u64,
}

impl Notice {
    pub fn of(frame: &Frame) -> Self {
        Self {
            mount: frame.mount,
            sequence: frame.sequence,
            generation: frame.generation,
        }
    }
    pub fn same_generation(self, other: Self) -> bool {
        self.mount == other.mount && self.generation == other.generation
    }
}

#[derive(Default)]
struct Slot {
    revoked: bool,
    hidden: bool,
    frame: Option<Arc<Frame>>,
}

pub struct Mailbox {
    images: std::sync::OnceLock<Arc<crate::images::Store>>,
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    termini: std::sync::OnceLock<Arc<crate::termini::Stream>>,
    mount: u64,
    slot: Mutex<Slot>,
    memory: Option<Arc<Mutex<crate::memory::DisplayMemory>>>,
}

fn registry() -> &'static Mutex<HashMap<u64, Weak<Mailbox>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<u64, Weak<Mailbox>>>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

impl Mailbox {
    pub fn new(mount: u64) -> Arc<Self> {
        let mailbox = Arc::new(Self {
            images: std::sync::OnceLock::new(),
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            termini: std::sync::OnceLock::new(),
            mount,
            slot: Mutex::default(),
            memory: crate::memory::register_display(false),
        });
        registry()
            .lock_or_recover()
            .insert(mount, Arc::downgrade(&mailbox));
        mailbox
    }

    pub fn set_images(&self, images: Arc<crate::images::Store>) {
        let _ = self.images.set(images);
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub fn set_termini(&self, stream: Arc<crate::termini::Stream>) {
        let _ = self.termini.set(stream);
    }

    /// Only the latest complete frame survives. Construction and validation are
    /// done before locking; no renderer or input operation runs under this lock.
    pub fn publish(&self, frame: Frame) -> Option<Notice> {
        debug_assert_eq!(frame.mount, self.mount);
        let notice = Notice::of(&frame);
        let frame = Arc::new(frame);
        let old = {
            let mut slot = self.slot.lock_or_recover();
            if slot.revoked || slot.hidden {
                return None;
            }
            if let Some(memory) = &self.memory {
                frame.measure(&mut memory.lock_or_recover());
            }
            slot.frame.replace(frame)
        };
        drop(old);
        Some(notice)
    }

    pub fn set_display_active(&self, active: bool) {
        let old = {
            let mut slot = self.slot.lock_or_recover();
            slot.hidden = !active;
            if let Some(memory) = &self.memory {
                let mut stats = memory.lock_or_recover();
                stats.active = active;
                if !active {
                    stats.frame = false;
                    stats.vec_capacity_bytes = 0;
                    stats.text_capacity_bytes = 0;
                    stats.sampled_at = None;
                }
            }
            if active { None } else { slot.frame.take() }
        };
        drop(old);
    }

    pub fn revoke(&self) {
        registry().lock_or_recover().remove(&self.mount);
        let old = {
            let mut slot = self.slot.lock_or_recover();
            slot.revoked = true;
            if let Some(memory) = &self.memory {
                *memory.lock_or_recover() = crate::memory::DisplayMemory::default();
            }
            slot.frame.take()
        };
        drop(old);
    }
}

impl Drop for Mailbox {
    fn drop(&mut self) {
        registry().lock_or_recover().remove(&self.mount);
    }
}

impl Mailbox {
    pub fn images(&self) -> Option<Arc<crate::images::Store>> {
        self.images.get().cloned()
    }
}

/// The decoded images of a mounted terminal (empty when it has none).
#[allow(dead_code)]
pub fn images(mount: u64) -> Option<Arc<crate::images::Store>> {
    let mailbox = registry().lock().ok()?.get(&mount)?.upgrade()?;
    (!mailbox.slot.lock().ok()?.revoked)
        .then(|| mailbox.images.get().cloned())
        .flatten()
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn termini(mount: u64) -> Option<Arc<crate::termini::Stream>> {
    let mailbox = registry().lock().ok()?.get(&mount)?.upgrade()?;
    (!mailbox.slot.lock().ok()?.revoked)
        .then(|| mailbox.termini.get().cloned())
        .flatten()
}

/// A notification may have been overtaken by another complete frame. Reading
/// the newer frame is safe; deltas could not use this latest-only protocol.
pub fn resolve(notice: Notice) -> Option<Arc<Frame>> {
    let mailbox = registry().lock().ok()?.get(&notice.mount)?.upgrade()?;
    let slot = mailbox.slot.lock().ok()?;
    let frame = slot.frame.as_ref()?;
    (!slot.revoked && frame.sequence >= notice.sequence && frame.generation >= notice.generation)
        .then(|| frame.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(mount: u64, sequence: u64, generation: u64) -> Frame {
        use super::super::protocol::{Cursor, Shape};
        Frame {
            mount,
            sequence,
            generation,
            rows: 1,
            columns: 1,
            offset: 0,
            mode: 0,
            cells: vec![],
            links: Vec::new(),
            images: Vec::new(),
            cursor: Cursor {
                line: 0,
                column: 0,
                shape: Shape::Hidden,
            },
            selection: None,
            overrides: vec![],
        }
    }

    #[test]
    fn latest_complete_frame_is_shared_and_retired_notifications_are_inert() {
        let mailbox = Mailbox::new(u64::MAX - 1);
        let first = mailbox.publish(frame(mailbox.mount, 1, 1)).unwrap();
        let held = resolve(first).unwrap();
        let latest = mailbox.publish(frame(mailbox.mount, 2, 1)).unwrap();
        let coalesced = resolve(first).unwrap();
        assert_eq!(coalesced.sequence, 2);
        assert!(Arc::ptr_eq(&coalesced, &resolve(latest).unwrap()));
        assert_eq!(held.sequence, 1);
        // A tiny token, independent of grid size; never serialized cells.
        assert!(serde_json::to_string(&latest).unwrap().len() < 100);
        assert!(
            resolve(Notice {
                generation: 2,
                ..latest
            })
            .is_none()
        );
        mailbox.revoke();
        assert!(resolve(first).is_none());
        assert!(mailbox.publish(frame(mailbox.mount, 3, 1)).is_none());
        assert_eq!(coalesced.sequence, 2);
    }

    #[test]
    fn hide_releases_snapshot_and_rejects_in_flight_publish_without_revoking_mount() {
        let mailbox = Mailbox::new(u64::MAX - 2);
        let notice = mailbox.publish(frame(mailbox.mount, 1, 1)).unwrap();
        let weak = Arc::downgrade(&resolve(notice).unwrap());
        mailbox.set_display_active(false);
        assert!(weak.upgrade().is_none());
        assert!(resolve(notice).is_none());
        assert!(mailbox.publish(frame(mailbox.mount, 2, 1)).is_none());
        mailbox.set_display_active(true);
        let fresh = mailbox.publish(frame(mailbox.mount, 3, 1)).unwrap();
        assert_eq!(resolve(fresh).unwrap().sequence, 3);
        assert_eq!(resolve(notice).unwrap().sequence, 3);
    }

    #[test]
    fn revoke_removes_registration_even_while_worker_retains_mailbox() {
        let mailbox = Mailbox::new(u64::MAX);
        assert!(registry().lock().unwrap().contains_key(&u64::MAX));
        mailbox.revoke();
        assert!(!registry().lock().unwrap().contains_key(&u64::MAX));
        assert!(
            resolve(Notice {
                mount: u64::MAX,
                sequence: 1,
                generation: 1
            })
            .is_none()
        );
        assert!(mailbox.slot.lock().unwrap().revoked);
    }
}
