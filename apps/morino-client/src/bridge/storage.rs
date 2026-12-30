//! Persistent key/value storage for the TSX shell and plugin UI state.
//!
//! JSON values are stored as JSON strings keyed by plugin/framework key in
//! `<client directory>/shell/tsx-storage.json`. Headless test runners keep the
//! store in process memory so tests never touch the user's real client state.

use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
use nsh_core::prelude::*;

struct Store {
    loaded_path: Option<PathBuf>,
    values: BTreeMap<String, String>,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(Store {
            loaded_path: None,
            values: BTreeMap::new(),
        })
    })
}

fn storage_path() -> PathBuf {
    crate::core::process::client_directory().join("shell/tsx-storage.json")
}

fn ensure_loaded(store: &mut Store) {
    if crate::core::process::is_test_runner() {
        return;
    }
    let path = storage_path();
    if store.loaded_path.as_ref() == Some(&path) {
        return;
    }
    store.loaded_path = Some(path.clone());
    store.values.clear();
    let Ok(raw) = fs::read_to_string(&path) else {
        return;
    };
    if let Ok(values) = serde_json::from_str::<BTreeMap<String, String>>(&raw) {
        store.values = values;
    }
}

fn persist(store: &Store) -> bool {
    if crate::core::process::is_test_runner() {
        return true;
    }
    let path = storage_path();
    let Some(parent) = path.parent() else {
        return false;
    };
    if fs::create_dir_all(parent).is_err() {
        return false;
    }
    let Ok(raw) = serde_json::to_string(&store.values) else {
        return false;
    };
    let tmp = path.with_extension("json.tmp");
    if fs::write(&tmp, raw).is_err() {
        return false;
    }
    fs::rename(&tmp, &path).is_ok()
}

/// Native key/value persistence exported to TSX as `MorinoStorage`.
#[module]
pub struct MorinoStorage;

#[module]
impl MorinoStorage {
    /// Reads one persisted JSON string value by key.
    pub fn get(key: String) -> Option<String> {
        let mut guard = store().lock().ok()?;
        ensure_loaded(&mut guard);
        guard.values.get(&key).cloned()
    }

    /// Persists one JSON string value by key.
    pub fn set(key: String, value: String) -> bool {
        let Ok(mut guard) = store().lock() else {
            return false;
        };
        ensure_loaded(&mut guard);
        let previous = guard.values.insert(key.clone(), value);
        if persist(&guard) {
            return true;
        }
        if let Some(previous) = previous {
            guard.values.insert(key, previous);
        } else {
            guard.values.remove(&key);
        }
        false
    }

    /// Removes one stored key.
    pub fn remove(key: String) -> bool {
        let Ok(mut guard) = store().lock() else {
            return false;
        };
        ensure_loaded(&mut guard);
        let previous = guard.values.remove(&key);
        if persist(&guard) {
            return true;
        }
        if let Some(previous) = previous {
            guard.values.insert(key, previous);
        }
        false
    }
}
