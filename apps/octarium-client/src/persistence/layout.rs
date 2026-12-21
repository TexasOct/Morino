//! Client-owned persistence for the Surface frame.
//!
//! Stores scoped Schema V2 `FrameLayoutDocument` snapshots per workspace
//! (bounded and atomic) while staying decoupled from `octarium_ui_core::store` and
//! refusing stale or malformed documents.

use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::Read,
    path::{Component, Path},
    sync::{Arc, Mutex},
};

use octarium_api::{BackendError, ErrorCode};
use octarium_client_store::base::Directory;
use octarium_ui_surface::frame::{FrameLayoutDocument, SCHEMA_VERSION};

const NAMESPACE: &str = "surface-frame";
const STEM: &str = "layout";
const MAX_BYTES: usize = 1024 * 1024;
const MAX_WORKSPACES: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutCheckpoint {
    pub active_workspace: Option<String>,
    pub layouts: HashMap<String, FrameLayoutDocument>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SurfaceLayoutsDocument {
    schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_workspace: Option<String>,
    layouts: BTreeMap<String, FrameLayoutDocument>,
}

struct Inner {
    directory: Directory,
    lock: Mutex<File>,
}

#[derive(Clone)]
pub struct SurfaceLayoutStore {
    inner: Arc<Inner>,
}

impl SurfaceLayoutStore {
    pub fn open(data_dir: &Path) -> Result<Self, BackendError> {
        if !data_dir.is_absolute() || data_dir.components().any(|c| c == Component::ParentDir) {
            return Err(BackendError::new(
                ErrorCode::ReadFailed,
                "surface data directory must be absolute and contain no parent traversal",
            ));
        }
        let path = data_dir.join(NAMESPACE);
        let directory = Directory::open(&path)?;
        let lock = directory.lock(STEM, true)?.ok_or_else(|| {
            BackendError::new(ErrorCode::WriteFailed, "surface layout lock is missing")
        })?;
        directory.verify_path(&path)?;
        Ok(Self {
            inner: Arc::new(Inner {
                directory,
                lock: Mutex::new(lock),
            }),
        })
    }

    fn read_raw(&self) -> Result<Option<String>, BackendError> {
        let Some(mut file) = self.inner.directory.read(STEM)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        (&mut file)
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| BackendError::new(ErrorCode::ReadFailed, error.to_string()))?;
        if bytes.len() > MAX_BYTES {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// Invalid JSON and any schema other than the current V2 document are
    /// discarded so startup falls back to the frame's default layout.
    #[cfg(test)]
    pub fn load(&self) -> Result<Option<FrameLayoutDocument>, BackendError> {
        let (active, layouts) = self.load_all()?;
        if let Some(key) = active
            && let Some(doc) = layouts.get(&key)
        {
            return Ok(Some(doc.clone()));
        }
        Ok(layouts.into_values().next())
    }

    /// Loads every stored workspace layout plus the last active workspace key.
    /// Accepts both the multi-workspace envelope and a legacy single V2 layout.
    pub fn load_all(
        &self,
    ) -> Result<(Option<String>, HashMap<String, FrameLayoutDocument>), BackendError> {
        let Some(raw) = self.read_raw()? else {
            return Ok((None, HashMap::new()));
        };
        if let Ok(multi) = serde_json::from_str::<SurfaceLayoutsDocument>(&raw)
            && multi.schema_version == SCHEMA_VERSION
        {
            let valid: HashMap<String, FrameLayoutDocument> = multi
                .layouts
                .into_iter()
                .take(MAX_WORKSPACES)
                .filter(|(_, doc)| {
                    doc.schema_version == SCHEMA_VERSION
                        && FrameLayoutDocument::from_json(&doc.to_json()).is_ok()
                })
                .collect();
            let active = multi.active_workspace.filter(|key| valid.contains_key(key));
            return Ok((active, valid));
        }
        if let Ok(single) = FrameLayoutDocument::from_json(&raw) {
            let active = single.workspace_scope.clone();
            let mut map = HashMap::new();
            if let Some(id) = single.workspace_scope.clone() {
                map.insert(id, single);
            }
            return Ok((active, map));
        }
        Ok((None, HashMap::new()))
    }

    /// One writer serializes checkpoints off the UI thread. A burst of
    /// changes retains only the latest complete layout map.
    pub fn writer(&self) -> tokio::sync::watch::Sender<Option<LayoutCheckpoint>> {
        let (tx, mut rx) = tokio::sync::watch::channel(None::<LayoutCheckpoint>);
        let store = self.clone();
        crate::async_runtime::spawn(async move {
            while rx.changed().await.is_ok() {
                let Some(checkpoint) = rx.borrow_and_update().clone() else {
                    continue;
                };
                let store = store.clone();
                let _ = crate::async_runtime::spawn_blocking(move || {
                    store.save_all(checkpoint.active_workspace.as_deref(), &checkpoint.layouts)
                })
                .await;
            }
        });
        tx
    }

    pub fn save_all(
        &self,
        active_workspace: Option<&str>,
        layouts: &HashMap<String, FrameLayoutDocument>,
    ) -> Result<(), BackendError> {
        let _lock = self
            .inner
            .lock
            .lock()
            .expect("surface layout lock poisoned");
        let mut ordered = BTreeMap::new();
        if let Some(active) = active_workspace
            && let Some(doc) = layouts.get(active)
        {
            ordered.insert(active.to_owned(), doc.clone());
        }
        let mut keys: Vec<&String> = layouts.keys().collect();
        keys.sort();
        for key in keys {
            if ordered.len() >= MAX_WORKSPACES {
                break;
            }
            ordered
                .entry(key.clone())
                .or_insert_with(|| layouts[key].clone());
        }
        let envelope = SurfaceLayoutsDocument {
            schema_version: SCHEMA_VERSION,
            active_workspace: active_workspace
                .filter(|key| ordered.contains_key(*key))
                .map(str::to_owned),
            layouts: ordered,
        };
        let json = serde_json::to_string(&envelope)
            .map_err(|error| BackendError::new(ErrorCode::WriteFailed, error.to_string()))?;
        if json.len() > MAX_BYTES {
            return Err(BackendError::new(
                ErrorCode::WriteFailed,
                "surface layout is too large",
            ));
        }
        self.inner.directory.write(STEM, json.as_bytes())?;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use octarium_ui_surface::frame::{PaneSnapshot, SCHEMA_VERSION, TilingSnapshot};

    fn doc(scope: &str) -> FrameLayoutDocument {
        FrameLayoutDocument {
            schema_version: SCHEMA_VERSION,
            workspace_scope: Some(scope.into()),
            tiling: TilingSnapshot::Leaf { leaf_id: 0 },
            panes: vec![PaneSnapshot {
                leaf_id: 0,
                items: vec![],
                selected: None,
            }],
            active_leaf: Some(0),
            drawer: Default::default(),
            maximized_leaf: None,
            stages: Vec::new(),
            active_stage: None,
        }
    }

    #[test]
    fn persists_only_bounded_v2_layouts_in_the_private_namespace() {
        let temp = tempfile::tempdir().unwrap();
        let store = SurfaceLayoutStore::open(temp.path()).unwrap();
        assert!(store.load().unwrap().is_none());
        let w1 = doc("w1");
        let w2 = doc("w2");
        let mut map = HashMap::new();
        map.insert("w1".into(), w1.clone());
        map.insert("w2".into(), w2.clone());
        store.save_all(Some("w2"), &map).unwrap();
        drop(store);

        let store = SurfaceLayoutStore::open(temp.path()).unwrap();
        assert_eq!(store.load().unwrap(), Some(w2.clone()));
        let (active, restored) = store.load_all().unwrap();
        assert_eq!(active.as_deref(), Some("w2"));
        assert_eq!(restored.get("w1"), Some(&w1));
        assert_eq!(restored.get("w2"), Some(&w2));

        // Backward-compatible single V2 layout read.
        store
            .inner
            .directory
            .write(STEM, w1.to_json().as_bytes())
            .unwrap();
        assert_eq!(store.load().unwrap(), Some(w1.clone()));
        assert_eq!(store.load_all().unwrap().1.get("w1"), Some(&w1));

        let mut stale = w1;
        stale.schema_version -= 1;
        store
            .inner
            .directory
            .write(STEM, stale.to_json().as_bytes())
            .unwrap();
        assert!(store.load().unwrap().is_none());
        store.inner.directory.write(STEM, b"{").unwrap();
        assert!(store.load().unwrap().is_none());
        store
            .inner
            .directory
            .write(STEM, &vec![b' '; MAX_BYTES + 1])
            .unwrap();
        assert!(store.load().unwrap().is_none());
    }

    #[test]
    fn save_all_truncates_non_active_keys_deterministically() {
        let temp = tempfile::tempdir().unwrap();
        let store = SurfaceLayoutStore::open(temp.path()).unwrap();
        let mut map = HashMap::new();
        for i in 0..(MAX_WORKSPACES + 10) {
            let key = format!("w-{i:03}");
            map.insert(key.clone(), doc(&key));
        }
        store.save_all(Some("w-073"), &map).unwrap();
        let (active, restored) = store.load_all().unwrap();
        assert_eq!(active.as_deref(), Some("w-073"));
        assert_eq!(restored.len(), MAX_WORKSPACES);
        assert!(restored.contains_key("w-073"));
        for i in 0..(MAX_WORKSPACES - 1) {
            let key = format!("w-{i:03}");
            assert!(restored.contains_key(&key), "missing sorted key {key}");
        }
        assert!(!restored.contains_key("w-072"));
    }
}
