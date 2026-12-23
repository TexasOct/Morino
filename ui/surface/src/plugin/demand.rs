//! Demand accounting: what plugins need from the connection right now.
//!
//! Each declaration is a key and a reactive `active` memo. The ledger merges
//! declarations of the same key by reference count and exposes one reactive
//! set for the client's connection layer. Dropping every handle of a key
//! removes it.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fmt::{Debug, Formatter},
    rc::{Rc, Weak},
};

use nsh_core::{
    element::{EngineId, engine_id},
    prelude::{Memo, Signal, Stored, computed, signal, stored},
};

/// One subscription a plugin wants while it is active.
#[derive(Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct DemandKey {
    pub namespace: &'static str,
    pub target: String,
}

impl DemandKey {
    pub fn new(namespace: &'static str, target: impl Into<String>) -> Self {
        Self {
            namespace,
            target: target.into(),
        }
    }
}

struct Entry {
    declarations: Vec<(u64, Memo<bool>)>,
}

struct LedgerInner {
    next: u64,
    counter: u64,
    entries: HashMap<DemandKey, Entry>,
}

struct VersionSignal {
    signal: Signal<u64>,
    _alive: Rc<()>,
}

fn can_notify_reactive(alive: &Weak<()>, engine: Option<EngineId>) -> bool {
    alive.strong_count() > 0 && engine.is_some() && engine_id() == engine
}

/// Shared demand ledger. The frame hands one to every instance.
#[derive(Clone)]
pub struct DemandLedger {
    inner: Rc<RefCell<LedgerInner>>,
    version: Stored<VersionSignal>,
    alive: Weak<()>,
    engine: Option<EngineId>,
}

impl DemandLedger {
    pub fn new() -> Self {
        let alive = Rc::new(());
        let weak = Rc::downgrade(&alive);
        Self {
            inner: Rc::new(RefCell::new(LedgerInner {
                next: 0,
                counter: 0,
                entries: HashMap::new(),
            })),
            // Reached through `Stored`: after its owner is disposed the
            // ledger declines to notify instead of touching a dead signal.
            version: stored(VersionSignal {
                signal: signal(0),
                _alive: alive,
            }),
            alive: weak,
            engine: engine_id(),
        }
    }

    /// Declare that `active` needs `key` for as long as the handle lives.
    pub fn declare(&self, key: DemandKey, active: Memo<bool>) -> DemandHandle {
        let (id, version) = {
            let mut inner = self.inner.borrow_mut();
            inner.next += 1;
            let id = inner.next;
            inner
                .entries
                .entry(key.clone())
                .or_insert_with(|| Entry {
                    declarations: Vec::new(),
                })
                .declarations
                .push((id, active));
            inner.counter = inner.counter.wrapping_add(1);
            (id, inner.counter)
        };
        self.notify(version);
        DemandHandle {
            id,
            key,
            inner: self.inner.clone(),
            version: self.version,
            alive: self.alive.clone(),
            engine: self.engine,
        }
    }

    /// The merged, reactive set of demanded keys.
    pub fn snapshot(&self) -> Memo<HashSet<DemandKey>> {
        let inner = self.inner.clone();
        let version = self.version;
        computed(move || {
            version.try_with(|version| {
                let _version = version.signal.get();
            });
            let entries: Vec<(DemandKey, Vec<Memo<bool>>)> = {
                let inner = inner.borrow();
                inner
                    .entries
                    .iter()
                    .map(|(key, entry)| {
                        (
                            key.clone(),
                            entry
                                .declarations
                                .iter()
                                .map(|(_, active)| *active)
                                .collect(),
                        )
                    })
                    .collect()
            };
            entries
                .into_iter()
                .filter(|(_, declarations)| declarations.iter().any(|active| active.get()))
                .map(|(key, _)| key)
                .collect()
        })
    }

    pub fn references(&self, key: &DemandKey) -> usize {
        self.inner
            .borrow()
            .entries
            .get(key)
            .map(|entry| entry.declarations.len())
            .unwrap_or(0)
    }

    pub fn len(&self) -> usize {
        self.inner.borrow().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.borrow().entries.is_empty()
    }

    fn notify(&self, version: u64) {
        if !can_notify_reactive(&self.alive, self.engine) {
            return;
        }
        // Release the `Stored` borrow before notifying: observers read it.
        if let Some(signal) = self.version.try_with(|version| version.signal) {
            signal.set(version);
        }
    }
}

impl Default for DemandLedger {
    fn default() -> Self {
        Self::new()
    }
}

/// One declaration; the demand disappears when every handle is dropped.
#[must_use = "the demand is declared for as long as the handle lives"]
pub struct DemandHandle {
    id: u64,
    key: DemandKey,
    inner: Rc<RefCell<LedgerInner>>,
    version: Stored<VersionSignal>,
    alive: Weak<()>,
    engine: Option<EngineId>,
}

impl DemandHandle {
    pub fn key(&self) -> &DemandKey {
        &self.key
    }
}

impl Drop for DemandHandle {
    fn drop(&mut self) {
        let version = {
            let mut inner = self.inner.borrow_mut();
            let Some(entry) = inner.entries.get_mut(&self.key) else {
                return;
            };
            entry.declarations.retain(|(id, _)| *id != self.id);
            if entry.declarations.is_empty() {
                inner.entries.remove(&self.key);
            }
            inner.counter = inner.counter.wrapping_add(1);
            inner.counter
        };
        if !can_notify_reactive(&self.alive, self.engine) {
            return;
        }
        if let Some(signal) = self.version.try_with(|version| version.signal) {
            signal.set(version);
        }
    }
}

impl Debug for DemandHandle {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DemandHandle")
            .field("key", &self.key)
            .finish()
    }
}
