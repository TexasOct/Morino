//! Occlusion and focus-custody seam exported as `MorinoOcclusion`.

use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use nsh_core::prelude::*;

static MODAL_ACTIVE: AtomicBool = AtomicBool::new(false);
static REASONS: Mutex<BTreeMap<String, u32>> = Mutex::new(BTreeMap::new());

/// Reports whether a TSX modal overlay currently owns window focus custody.
#[allow(dead_code)]
pub(crate) fn is_modal_active() -> bool {
    MODAL_ACTIVE.load(Ordering::Acquire)
        || REASONS
            .lock()
            .map(|reasons| reasons.values().any(|count| *count > 0))
            .unwrap_or(false)
}

/// Reports whether any TSX modal (`modal:*`) reason lease is currently active.
pub(crate) fn has_modal_reason() -> bool {
    REASONS
        .lock()
        .map(|reasons| {
            reasons
                .iter()
                .any(|(reason, count)| *count > 0 && reason.starts_with("modal:"))
        })
        .unwrap_or(false)
}

/// Overlay occlusion bridge notifying native views (Composer, Terminal, CEF)
/// when a TSX modal or menu takes window focus.
#[module]
pub struct MorinoOcclusion;

#[module]
impl MorinoOcclusion {
    /// Updates whether a TSX modal overlay currently covers native views.
    pub fn set_modal_active(active: bool, _cx: &mut ModuleCx) {
        MODAL_ACTIVE.store(active, Ordering::Release);
        if let Some(core) = crate::core::client::ClientCore::current() {
            core.sync_modal_occlusion();
        }
    }

    /// Pushes pending TSX reason-lease changes into the Rust `Occlusion` owner
    /// on the current engine commit.
    pub fn sync(_cx: &mut ModuleCx) {
        if let Some(core) = crate::core::client::ClientCore::current() {
            core.sync_modal_occlusion();
        }
    }

    /// Acquires one ref-counted overlay reason lease (`modal:*`, `settings`, `sidebar-overlay`, ...).
    ///
    /// Call [`MorinoOcclusion::sync`] to flush into the Rust `Occlusion` owner
    /// on the current engine commit.
    pub fn acquire(reason: String) {
        let Ok(mut map) = REASONS.lock() else {
            return;
        };
        *map.entry(reason).or_insert(0) += 1;
    }

    /// Releases one ref-counted overlay reason lease.
    pub fn release(reason: String) {
        let Ok(mut map) = REASONS.lock() else {
            return;
        };
        if let Some(count) = map.get_mut(&reason) {
            if *count > 1 {
                *count -= 1;
            } else {
                map.remove(&reason);
            }
        }
    }

    /// Drops all reason leases (for frame resets and test teardown).
    pub fn clear_reasons() {
        if let Ok(mut map) = REASONS.lock() {
            map.clear();
        }
    }

    /// Number of active reason leases for a reason (or all reasons when empty).
    pub fn active_count(reason: String) -> u32 {
        let Ok(map) = REASONS.lock() else {
            return 0;
        };
        if reason.is_empty() {
            map.values().copied().sum()
        } else {
            map.get(&reason).copied().unwrap_or(0)
        }
    }
}
