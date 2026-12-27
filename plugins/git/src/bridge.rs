//! Typed NSH native module bridge (`morino-ui-git/native`) for the TSX Git UI.
//!
//! All repository reading, caching, generation/authority fencing, graph lane
//! layout, patch parsing, and tree folding stay in Rust. TSX subscribes to the
//! revision counter exposed by [`MorinoGit::subscribe`] and reads/writes through
//! synchronous JSON snapshots and commands.
//!
//! Synchronous `#[module]` calls run on the engine thread outside the reactive
//! runtime (`engine_id() == None`). They only touch plain `RefCell`/`Cell` state
//! and queue demand/subscriber updates to flush inside [`sync_engine_tick`],
//! which runs inside the engine reactive runtime on every poll tick.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    sync::Arc,
};

use morino_api::WorkspaceKey;
use morino_ui_surface::plugin::{DemandHandle, DemandKey, DemandLedger};
use nsh_core::{
    element::{EngineId, create_root, engine_id},
    prelude::*,
};

use crate::surface::GitBindingHandle;

mod commands;
mod projection;
#[cfg(test)]
mod tests;
mod types;

pub(crate) struct BridgeRuntime {
    pub(crate) binding: GitBindingHandle,
    tsx_demand_active: Signal<bool>,
    _tsx_demand_handle: DemandHandle,
    engine: Option<EngineId>,
}

thread_local! {
    static RUNTIME: RefCell<Option<BridgeRuntime>> = const { RefCell::new(None) };
    static TSX_DEMAND_TOKENS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    static TSX_DEMAND_DIRTY: Cell<bool> = const { Cell::new(false) };
    static BRIDGE_STATE_DIRTY: Cell<bool> = const { Cell::new(false) };
    static SUBSCRIBE_WIRED: RefCell<bool> = const { RefCell::new(false) };
    static SUBSCRIBER_OWNER: RefCell<Option<Owner>> = const { RefCell::new(None) };
    static SUBSCRIBER: RefCell<Option<Signal<u64>>> = const { RefCell::new(None) };
}

fn in_matching_engine() -> bool {
    let current = engine_id();
    if current.is_none() {
        return false;
    }
    RUNTIME.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|rt| rt.engine.is_some() && rt.engine == current)
    })
}

pub(crate) fn install_runtime(binding: GitBindingHandle, demands: DemandLedger) {
    let initial_active = TSX_DEMAND_TOKENS.with(|tokens| !tokens.borrow().is_empty());
    let tsx_demand_active = signal(initial_active);
    let tsx_demand_handle = demands.declare(
        DemandKey::new("git_overview", "tsx"),
        computed(move || tsx_demand_active.get()),
    );
    RUNTIME.with(|slot| {
        *slot.borrow_mut() = Some(BridgeRuntime {
            binding: binding.clone(),
            tsx_demand_active,
            _tsx_demand_handle: tsx_demand_handle,
            engine: engine_id(),
        });
    });
    TSX_DEMAND_DIRTY.with(|flag| flag.set(false));
    // Wire reactive forwarding if TSX already called `subscribe()`.
    let rev = SUBSCRIBER.with(|slot| *slot.borrow());
    if let Some(rev) = rev {
        wire_subscriber(rev, binding);
    }
}

pub(crate) fn clear_runtime() {
    let owner = SUBSCRIBER_OWNER.with(|slot| slot.borrow_mut().take());
    if let Some(owner) = owner {
        owner.dispose();
    }
    TSX_DEMAND_TOKENS.with(|tokens| tokens.borrow_mut().clear());
    TSX_DEMAND_DIRTY.with(|flag| flag.set(false));
    BRIDGE_STATE_DIRTY.with(|flag| flag.set(false));
    RUNTIME.with(|slot| *slot.borrow_mut() = None);
    SUBSCRIBE_WIRED.with(|flag| *flag.borrow_mut() = false);
}

fn wire_subscriber(rev: Signal<u64>, binding: GitBindingHandle) {
    let already = SUBSCRIBE_WIRED.with(|flag| {
        let mut flag = flag.borrow_mut();
        if *flag {
            true
        } else {
            *flag = true;
            false
        }
    });
    if already {
        return;
    }
    let state = binding.state.clone();
    let (owner, ()) = create_root(|| {
        effect(move || {
            state.track_all();
            untracked(|| rev.update(|n| *n = n.wrapping_add(1)));
        });
    });
    let old = SUBSCRIBER_OWNER.with(|slot| slot.borrow_mut().replace(owner));
    if let Some(old) = old {
        old.dispose();
    }
}

/// Flushes TSX bridge demand and state changes that arrived outside the reactive runtime.
pub(crate) fn sync_engine_tick() {
    let current = engine_id();
    if current.is_none() {
        return;
    }
    let snapshot = RUNTIME.with(|slot| {
        slot.borrow().as_ref().and_then(|rt| {
            (rt.engine.is_some() && rt.engine == current)
                .then(|| (rt.binding.clone(), rt.tsx_demand_active))
        })
    });
    let Some((binding, tsx_demand_active)) = snapshot else {
        return;
    };
    let should_be_active = TSX_DEMAND_TOKENS.with(|tokens| !tokens.borrow().is_empty());
    let demand_dirty = TSX_DEMAND_DIRTY.with(|flag| flag.replace(false));
    if demand_dirty || tsx_demand_active.get_untracked() != should_be_active {
        untracked(|| tsx_demand_active.set(should_be_active));
    }
    binding.state.sync_reactive();
    if BRIDGE_STATE_DIRTY.with(|flag| flag.replace(false)) {
        bump_subscriber();
    }
}

pub(crate) fn with_runtime<R>(f: impl FnOnce(&BridgeRuntime) -> R) -> Option<R> {
    RUNTIME.with(|slot| slot.borrow().as_ref().map(f))
}

pub(crate) fn parse_workspace_key(raw: Option<&str>) -> Option<WorkspaceKey> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    serde_json::from_str::<WorkspaceKey>(raw).ok()
}

pub(crate) fn bump_subscriber() {
    if !in_matching_engine() {
        BRIDGE_STATE_DIRTY.with(|flag| flag.set(true));
        return;
    }
    let rev = SUBSCRIBER.with(|slot| *slot.borrow());
    if let Some(rev) = rev {
        untracked(|| rev.update(|n| *n = n.wrapping_add(1)));
    }
}

/// Rust-to-TSX bridge for the Git plugin.
#[module]
pub struct MorinoGit;

#[module]
impl MorinoGit {
    /// Returns a reactive revision signal bumped whenever Git state or pane state changes.
    pub fn subscribe(_cx: &mut ModuleCx) -> Signal<u64> {
        let rev = global::<u64>();
        SUBSCRIBER.with(|slot| *slot.borrow_mut() = Some(rev));
        let binding = RUNTIME.with(|slot| slot.borrow().as_ref().map(|rt| rt.binding.clone()));
        if let Some(binding) = binding {
            wire_subscriber(rev, binding);
        }
        rev
    }

    /// Flushes queued Git demand and subscriber updates immediately on the current engine commit.
    pub fn flush(_cx: &mut ModuleCx) {
        sync_engine_tick();
    }

    /// Acquires a live `git_overview` stream demand while a TSX Git surface is mounted.
    pub fn acquire_demand(token: String) -> bool {
        if token.trim().is_empty() {
            return false;
        }
        TSX_DEMAND_TOKENS.with(|tokens| {
            tokens.borrow_mut().insert(token);
        });
        TSX_DEMAND_DIRTY.with(|flag| flag.set(true));
        if in_matching_engine() {
            sync_engine_tick();
        }
        true
    }

    /// Releases a previously acquired `git_overview` demand token.
    pub fn release_demand(token: String) -> bool {
        let removed = TSX_DEMAND_TOKENS.with(|tokens| tokens.borrow_mut().remove(&token));
        if removed {
            TSX_DEMAND_DIRTY.with(|flag| flag.set(true));
            if in_matching_engine() {
                sync_engine_tick();
            }
        }
        removed
    }

    /// Projects the full workspace-scoped Git snapshot as JSON.
    pub fn snapshot_json(workspace_key: Option<String>, options_json: Option<String>) -> String {
        let options: types::SnapshotOptions = options_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        let target_ws = parse_workspace_key(workspace_key.as_deref());
        let Some(snapshot) = with_runtime(|rt| {
            projection::project_snapshot(&rt.binding.state, target_ws.as_ref(), &options)
        }) else {
            return serde_json::to_string(&types::GitSnapshotDto::unavailable())
                .unwrap_or_else(|_| "{}".to_owned());
        };
        serde_json::to_string(&snapshot).unwrap_or_else(|_| "{}".to_owned())
    }

    /// Submits a typed Git reader/mutation intent and returns `{ ok, error, requestKind }`.
    pub fn submit_action_json(workspace_key: Option<String>, action_json: String) -> String {
        let outcome = with_runtime(|rt| {
            commands::submit_action(&rt.binding, workspace_key.as_deref(), &action_json)
        })
        .unwrap_or_else(|| types::ActionResultDto {
            ok: false,
            error: Some("Git worker unavailable".to_owned()),
            request_kind: "background".to_owned(),
        });
        serde_json::to_string(&outcome).unwrap_or_else(|_| r#"{"ok":false}"#.to_owned())
    }

    /// Updates per-workspace Git pane state (view, filters, selection, layout preferences).
    pub fn update_pane_json(workspace_key: Option<String>, patch_json: String) -> bool {
        let ok = with_runtime(|rt| {
            commands::update_pane(&rt.binding.state, workspace_key.as_deref(), &patch_json)
        })
        .unwrap_or(false);
        if ok {
            bump_subscriber();
        }
        ok
    }

    /// Admits a commit/graph navigation into the tiled Git pane and remembers the source panel.
    pub fn prepare_open_tile(
        workspace_key: String,
        target_json: Option<String>,
        source_resource: Option<String>,
    ) -> String {
        let outcome = with_runtime(|rt| {
            commands::prepare_open_tile(
                &rt.binding.state,
                &workspace_key,
                target_json.as_deref(),
                source_resource.as_deref(),
            )
        })
        .unwrap_or_else(|| types::OpenTileResultDto {
            ok: false,
            filter_cleared: false,
            resource_key: None,
            error_key: Some("git-unavailable".to_owned()),
        });
        if outcome.ok {
            bump_subscriber();
        }
        serde_json::to_string(&outcome).unwrap_or_else(|_| r#"{"ok":false}"#.to_owned())
    }

    /// Computes sibling default worktree path and branch name from a repository root.
    pub fn seed_worktree_default(root: String, branch: String) -> String {
        let (parent, leaf) = morino_paths::remote::remote_parent_and_name(&root);
        let name = leaf.as_deref().unwrap_or("worktree");
        let trimmed = branch.trim();
        let suffix = if trimmed.is_empty() { "wt" } else { trimmed };
        let path = parent
            .map(|parent| morino_paths::remote::remote_join(&parent, &format!("{name}-{suffix}")))
            .unwrap_or_default();
        let next_branch = if trimmed.is_empty() {
            format!("{name}-wt")
        } else {
            trimmed.to_owned()
        };
        serde_json::json!({ "path": path, "branch": next_branch }).to_string()
    }

    /// Parses a unified diff patch into bounded rows with inline token highlight ranges.
    pub fn parse_patch_json(patch: String, expanded: bool) -> String {
        let dto = projection::project_patch(&patch, expanded);
        serde_json::to_string(&dto).unwrap_or_else(|_| r#"{"rows":[],"limited":false}"#.to_owned())
    }

    /// Returns static capability info for diagnostics and contract tests.
    pub fn capabilities() -> Vec<String> {
        vec![
            "daemon-worker".to_owned(),
            "git-diff-engine".to_owned(),
            "topology-canvas".to_owned(),
        ]
    }
}

pub(crate) fn register(registry: &mut Registry) {
    registry.module::<MorinoGit>();
}

/// Ensures `Arc` stays cleanly referenced where needed by callers.
#[allow(dead_code)]
pub(crate) fn _marker(_: Arc<()>) {}
