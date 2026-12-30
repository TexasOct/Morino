#![allow(clippy::type_complexity)]
//! Rust-compatible Schema V2 Surface layout persistence exported to TSX.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};

use morino_ui_surface::frame::{FrameLayoutDocument, SCHEMA_VERSION};
use nsh_core::prelude::*;

use crate::persistence::{layout::SurfaceLayoutStore, preferences::client_directory};

fn memory_store() -> &'static Mutex<Option<(Option<String>, String)>> {
    static MEMORY: OnceLock<Mutex<Option<(Option<String>, String)>>> = OnceLock::new();
    MEMORY.get_or_init(|| Mutex::new(None))
}

/// Serialized V2 layout store contents for the TSX frame bridge.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct LayoutStoreSnapshot {
    /// Last active serialized workspace key, when present.
    pub active_workspace: Option<String>,
    /// JSON object mapping workspace keys to `FrameLayoutDocument` values.
    pub layouts_json: String,
}

/// Bridge over the reference `SurfaceLayoutStore` Schema V2 documents.
#[module]
pub struct MorinoLayout;

#[module]
impl MorinoLayout {
    /// Loads the Rust-compatible V2 layout envelope.
    pub fn load_all() -> LayoutStoreSnapshot {
        if crate::core::process::is_test_runner() {
            if let Ok(guard) = memory_store().lock()
                && let Some((active, json)) = guard.as_ref()
            {
                return LayoutStoreSnapshot {
                    active_workspace: active.clone(),
                    layouts_json: json.clone(),
                };
            }
            return LayoutStoreSnapshot::default();
        }
        let loaded = if let Some(core) = crate::core::client::ClientCore::current() {
            Some(core.surface.load_layout_documents())
        } else {
            SurfaceLayoutStore::open(&client_directory())
                .ok()
                .and_then(|store| store.load_all().ok())
        };
        let Some((active_workspace, layouts)) = loaded else {
            return LayoutStoreSnapshot::default();
        };
        let layouts_json = serde_json::to_string(&layouts).unwrap_or_else(|_| "{}".to_owned());
        LayoutStoreSnapshot {
            active_workspace,
            layouts_json,
        }
    }

    /// Saves a JSON map of workspace keys to V2 documents through the Rust store.
    pub fn save_all(active_workspace: Option<String>, layouts_json: String) -> bool {
        let Ok(documents) =
            serde_json::from_str::<BTreeMap<String, FrameLayoutDocument>>(&layouts_json)
        else {
            return false;
        };
        let valid = documents.into_iter().filter(|(_, doc)| {
            doc.schema_version == SCHEMA_VERSION
                && FrameLayoutDocument::from_json(&doc.to_json()).is_ok()
        });
        let layouts: HashMap<String, FrameLayoutDocument> = valid.collect();
        if layouts.len() > 64 {
            return false;
        }
        let active = active_workspace.filter(|key| layouts.contains_key(key));
        if crate::core::process::is_test_runner() {
            let json = serde_json::to_string(&layouts).unwrap_or_else(|_| "{}".to_owned());
            if let Ok(mut guard) = memory_store().lock() {
                *guard = Some((active, json));
                return true;
            }
            return false;
        }
        if let Some(core) = crate::core::client::ClientCore::current() {
            return core.surface.save_layout_documents(active, layouts);
        }
        let Ok(store) = SurfaceLayoutStore::open(&client_directory()) else {
            return false;
        };
        store.save_all(active.as_deref(), &layouts).is_ok()
    }
}
