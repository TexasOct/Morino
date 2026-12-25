//! RAII input arbitration: whoever holds a lease blocks the kinds it names.
//!
//! The lease map lives in a `RefCell`; the observable version is a separate
//! NSH signal that is only written after the borrow is released and only
//! while its owner and originating reactive runtime are live. A lease dropped
//! during NSH teardown or outside an entered runtime therefore updates plain
//! state without touching a dead signal or unentered graph.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    fmt::{Debug, Formatter},
    rc::{Rc, Weak},
};

use nsh_core::{
    element::{EngineId, engine_id},
    prelude::{Memo, Signal, Stored, computed, signal, stored, untracked},
};

/// What a lease blocks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum GuardKind {
    ImeComposition,
    ModalConfirm,
    NavigationBlock,
    Custom(&'static str),
}

/// A cheap view of every active guard, for bindings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuardSnapshot {
    pub ime_composition: u32,
    pub modal_confirm: u32,
    pub navigation_block: u32,
    pub custom: BTreeMap<&'static str, u32>,
}

impl GuardSnapshot {
    pub fn count(&self, kind: GuardKind) -> u32 {
        match kind {
            GuardKind::ImeComposition => self.ime_composition,
            GuardKind::ModalConfirm => self.modal_confirm,
            GuardKind::NavigationBlock => self.navigation_block,
            GuardKind::Custom(name) => self.custom.get(name).copied().unwrap_or(0),
        }
    }

    pub fn is_active(&self, kind: GuardKind) -> bool {
        self.count(kind) > 0
    }

    pub fn total(&self) -> u32 {
        self.ime_composition
            + self.modal_confirm
            + self.navigation_block
            + self.custom.values().sum::<u32>()
    }

    fn add(&mut self, kind: GuardKind) {
        match kind {
            GuardKind::ImeComposition => self.ime_composition += 1,
            GuardKind::ModalConfirm => self.modal_confirm += 1,
            GuardKind::NavigationBlock => self.navigation_block += 1,
            GuardKind::Custom(name) => *self.custom.entry(name).or_default() += 1,
        }
    }
}

struct GuardLeases {
    next: u64,
    counter: u64,
    leases: HashMap<u64, GuardKind>,
}

impl GuardLeases {
    fn snapshot(&self) -> GuardSnapshot {
        let mut snapshot = GuardSnapshot::default();
        for kind in self.leases.values() {
            snapshot.add(*kind);
        }
        snapshot
    }

    fn bump(&mut self) -> u64 {
        self.counter = self.counter.wrapping_add(1);
        self.counter
    }
}

struct VersionSignal {
    signal: Signal<u64>,
    _alive: Rc<()>,
}

fn can_notify_reactive(alive: &Weak<()>, engine: Option<EngineId>) -> bool {
    alive.strong_count() > 0 && engine.is_some() && engine_id() == engine
}

/// The frame-wide guard arbiter. Cloning shares the leases.
#[derive(Clone)]
pub struct GuardArbitrator {
    leases: Rc<RefCell<GuardLeases>>,
    version: Stored<VersionSignal>,
    alive: Weak<()>,
    engine: Option<EngineId>,
}

impl GuardArbitrator {
    pub fn new() -> Self {
        let alive = Rc::new(());
        let weak = Rc::downgrade(&alive);
        Self {
            leases: Rc::new(RefCell::new(GuardLeases {
                next: 0,
                counter: 0,
                leases: HashMap::new(),
            })),
            // The version signal is reached through a `Stored` cell: once its
            // owner is disposed or no matching runtime is entered, teardown
            // declines instead of panicking.
            version: stored(VersionSignal {
                signal: signal(0),
                _alive: alive,
            }),
            alive: weak,
            engine: engine_id(),
        }
    }

    /// A reactive snapshot; recomputes only when a lease is added or removed.
    pub fn snapshot(&self) -> Memo<GuardSnapshot> {
        let leases = self.leases.clone();
        let version = self.version;
        computed(move || {
            version.try_with(|version| {
                let _version = version.signal.get();
            });
            leases.borrow().snapshot()
        })
    }

    pub fn is_active(&self, kind: GuardKind) -> bool {
        self.leases.borrow().snapshot().is_active(kind)
    }

    pub fn counts(&self) -> GuardSnapshot {
        self.leases.borrow().snapshot()
    }

    /// Take a lease; it is released when the returned value is dropped.
    pub fn acquire(&self, kind: GuardKind) -> GuardLease {
        let (id, next) = {
            let mut leases = self.leases.borrow_mut();
            leases.next += 1;
            let id = leases.next;
            leases.leases.insert(id, kind);
            (id, leases.bump())
        };
        self.notify(next);
        GuardLease {
            id,
            leases: self.leases.clone(),
            version: self.version,
            alive: self.alive.clone(),
            engine: self.engine,
        }
    }

    fn notify(&self, version: u64) {
        if !can_notify_reactive(&self.alive, self.engine) {
            return;
        }
        // Release the `Stored` borrow before notifying: observers read it.
        if let Some(signal) = self.version.try_with(|version| version.signal) {
            untracked(|| signal.set(version));
        }
    }
}

impl Default for GuardArbitrator {
    fn default() -> Self {
        Self::new()
    }
}

/// One held guard. Nested leases of the same kind stack.
#[must_use = "the guard is released when the lease is dropped"]
pub struct GuardLease {
    id: u64,
    leases: Rc<RefCell<GuardLeases>>,
    version: Stored<VersionSignal>,
    alive: Weak<()>,
    engine: Option<EngineId>,
}

impl GuardLease {
    pub fn release(self) {}
}

impl Drop for GuardLease {
    fn drop(&mut self) {
        let next = {
            let mut leases = self.leases.borrow_mut();
            if leases.leases.remove(&self.id).is_none() {
                return;
            }
            leases.bump()
        };
        if !can_notify_reactive(&self.alive, self.engine) {
            return;
        }
        // The borrow is gone, and a disposed or torn-down signal is never touched.
        if let Some(signal) = self.version.try_with(|version| version.signal) {
            untracked(|| signal.set(next));
        }
    }
}

impl Debug for GuardLease {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GuardLease")
            .field("id", &self.id)
            .finish()
    }
}
