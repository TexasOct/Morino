//! Poison-tolerant lock access: the one place Morino's lock policy lives.
//!
//! A `std::sync::Mutex` fails to lock only after a thread panicked while holding
//! it. The guard is gone, but the value is still owned by the mutex, and every
//! Morino caller rewrites or revalidates that state on the next mutation
//! (terminal bookkeeping, daemon tables, session queues, host bindings). A panic
//! in an unrelated call must not cascade into a second panic on every later
//! access, so the workspace policy is recover: take the value back and carry on.
//!
//! Panicking on poison (`lock().expect(..)`) is therefore not used in shared
//! state. Use [`PoisonExt::lock_or_recover`] and keep `expect` for errors a
//! caller can actually act on.

use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Lock access that hands the value back after a holder panicked.
pub trait PoisonExt<T> {
    /// Lock, recovering the guard when the previous holder panicked.
    fn lock_or_recover(&self) -> MutexGuard<'_, T>;
}

impl<T> PoisonExt<T> for Mutex<T> {
    fn lock_or_recover(&self) -> MutexGuard<'_, T> {
        match self.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                // The value outlived the panicking holder and is about to be
                // revalidated by the caller. Leaving the flag set would make
                // every later reader see a poisoned lock it can no longer cure.
                self.clear_poison();
                poisoned.into_inner()
            }
        }
    }
}

/// Shared/exclusive lock access with the same recovery policy.
pub trait RwLockExt<T> {
    /// Read, recovering the guard when a writer panicked.
    fn read_or_recover(&self) -> RwLockReadGuard<'_, T>;
    /// Write, recovering the guard when the previous holder panicked.
    fn write_or_recover(&self) -> RwLockWriteGuard<'_, T>;
}

impl<T> RwLockExt<T> for RwLock<T> {
    fn read_or_recover(&self) -> RwLockReadGuard<'_, T> {
        match self.read() {
            Ok(guard) => guard,
            Err(poisoned) => {
                self.clear_poison();
                poisoned.into_inner()
            }
        }
    }

    fn write_or_recover(&self) -> RwLockWriteGuard<'_, T> {
        match self.write() {
            Ok(guard) => guard,
            Err(poisoned) => {
                self.clear_poison();
                poisoned.into_inner()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        panic::{self, AssertUnwindSafe},
        sync::{Arc, Mutex, RwLock},
    };

    use super::{PoisonExt, RwLockExt};

    fn poison(mutex: &Arc<Mutex<u32>>) {
        let held = Arc::clone(mutex);
        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
            let mut guard = held.lock().expect("fresh mutex");
            *guard += 1;
            panic!("holder panicked");
        }));
        assert!(mutex.is_poisoned(), "the panic must have poisoned the lock");
    }

    #[test]
    fn a_poisoned_mutex_still_hands_back_its_value() {
        let mutex = Arc::new(Mutex::new(7));
        poison(&mutex);
        assert_eq!(*mutex.lock_or_recover(), 8);
    }

    #[test]
    fn recovery_clears_the_poison_flag_for_later_callers() {
        let mutex = Arc::new(Mutex::new(1));
        poison(&mutex);
        *mutex.lock_or_recover() = 3;
        drop(mutex.lock_or_recover());
        assert!(!mutex.is_poisoned(), "recovering must unpin the poison");
        assert_eq!(*mutex.lock().expect("recovered mutex"), 3);
    }

    #[test]
    fn a_poisoned_rwlock_recovers_on_both_sides() {
        let lock = Arc::new(RwLock::new(vec![1, 2]));
        let held = Arc::clone(&lock);
        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
            let mut guard = held.write().expect("fresh lock");
            guard.push(3);
            panic!("writer panicked");
        }));
        assert_eq!(*lock.read_or_recover(), vec![1, 2, 3]);
        lock.write_or_recover().push(4);
        assert_eq!(*lock.read_or_recover(), vec![1, 2, 3, 4]);
    }

    #[test]
    fn an_unpoisoned_lock_behaves_like_std() {
        let mutex = Mutex::new(String::from("plain"));
        assert_eq!(mutex.lock_or_recover().as_str(), "plain");
        let lock = RwLock::new(5);
        assert_eq!(*lock.read_or_recover(), 5);
        *lock.write_or_recover() = 6;
        assert_eq!(*lock.read_or_recover(), 6);
    }
}
