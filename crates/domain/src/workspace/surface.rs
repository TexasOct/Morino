//! Authoritative multi-client workspace tabs, focus state, and form-factor
//! isolated layout and sidebar ordering snapshots.
//!
//! All 5 tiling tab kinds (`session`, `terminal`, `file`, `git`, `browser`)
//! share one daemon-owned tab set per workspace across all clients. Active tab
//! focus, layout geometry, tab ordering, and sidebar ordering are strictly
//! isolated between [`ClientFormFactor::Desktop`] and
//! [`ClientFormFactor::Mobile`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    session::identity::SessionId,
    workspace::{
        browser::BrowserTabId,
        identity::{ProjectId, WorkspaceFileId, WorkspaceId, WorkspaceTerminalId},
        terminal::TerminalAgentKind,
    },
};

pub const SURFACE_STATE_SCHEMA_VERSION: u32 = 1;
pub const MAX_SURFACE_STATE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_SYNCED_TABS_PER_WORKSPACE: usize = 256;

/// Platform form factor used to isolate layout and ordering sync buckets.
///
/// Always derived from the compile-time target OS (`ios`/`android` -> `Mobile`,
/// desktop OSes -> `Desktop`), never from a transient narrow window width.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientFormFactor {
    Desktop,
    Mobile,
}

/// Canonical cross-client identity for every tiling tab kind.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SyncedTabKey {
    Session { session: SessionId },
    Terminal { terminal: WorkspaceTerminalId },
    File { file: WorkspaceFileId },
    Git,
    Browser { browser: BrowserTabId },
}

/// Live terminal process state reported with a synced terminal tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum SyncedTerminalStatus {
    Running,
    Exited { code: u32 },
    Failed { detail: String },
}

/// Kind-specific synchronized tab metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SyncedTabPayload {
    Session,
    Terminal {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        osc_title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_kind: Option<TerminalAgentKind>,
        status: SyncedTerminalStatus,
    },
    File {
        relative_path: String,
        display_name: String,
        #[serde(default)]
        deleted: bool,
    },
    Git,
    Browser {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page_title: Option<String>,
    },
}

/// One open tab owned by the daemon's authoritative workspace tab set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncedTabRecord {
    pub key: SyncedTabKey,
    pub title: String,
    pub payload: SyncedTabPayload,
    pub opened_seq: u64,
    pub last_active_seq: u64,
}

/// Authoritative workspace focus state.
///
/// Invariant: `active_tab` is either `None` or present in
/// [`WorkspaceTabsState::tabs`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceFocusState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab: Option<SyncedTabKey>,
    pub focus_seq: u64,
}

/// Daemon-authoritative open tabs and focus record for one workspace.
///
/// Tabs are stored as a `Vec` so `serde_json` handles enum keys cleanly.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceTabsState {
    #[serde(default)]
    pub tabs: Vec<SyncedTabRecord>,
    #[serde(default)]
    pub focus: WorkspaceFocusState,
    pub next_seq: u64,
    pub revision: u64,
}

impl WorkspaceTabsState {
    pub fn tab(&self, key: &SyncedTabKey) -> Option<&SyncedTabRecord> {
        self.tabs.iter().find(|entry| &entry.key == key)
    }

    pub fn contains(&self, key: &SyncedTabKey) -> bool {
        self.tab(key).is_some()
    }

    /// Open a tab or refresh its metadata. Returns `Ok(true)` when state changed.
    pub fn open_tab(
        &mut self,
        key: SyncedTabKey,
        title: String,
        payload: SyncedTabPayload,
        focus: bool,
    ) -> Result<bool, &'static str> {
        if let Some(existing) = self.tabs.iter_mut().find(|entry| entry.key == key) {
            let mut changed = false;
            if existing.title != title {
                existing.title = title;
                changed = true;
            }
            if existing.payload != payload {
                existing.payload = payload;
                changed = true;
            }
            if focus || self.focus.active_tab.is_none() {
                let focus_changed = self.focus.active_tab.as_ref() != Some(&key);
                self.next_seq = self.next_seq.saturating_add(1);
                existing.last_active_seq = self.next_seq;
                self.focus.active_tab = Some(key);
                if focus_changed {
                    self.focus.focus_seq = self.focus.focus_seq.saturating_add(1);
                }
                changed = true;
            }
            if changed {
                self.revision = self.revision.saturating_add(1);
            }
            return Ok(changed);
        }
        if self.tabs.len() >= MAX_SYNCED_TABS_PER_WORKSPACE {
            return Err("workspace open tab limit reached");
        }
        self.next_seq = self.next_seq.saturating_add(1);
        let seq = self.next_seq;
        self.tabs.push(SyncedTabRecord {
            key: key.clone(),
            title,
            payload,
            opened_seq: seq,
            last_active_seq: seq,
        });
        if focus || self.focus.active_tab.is_none() {
            self.focus.active_tab = Some(key);
            self.focus.focus_seq = self.focus.focus_seq.saturating_add(1);
        }
        self.revision = self.revision.saturating_add(1);
        Ok(true)
    }

    /// Close a tab and atomically relocate `focus.active_tab` by MRU when needed.
    pub fn close_tab(&mut self, key: &SyncedTabKey) -> bool {
        let before = self.tabs.len();
        self.tabs.retain(|entry| &entry.key != key);
        if self.tabs.len() == before {
            return false;
        }
        if self.focus.active_tab.as_ref() == Some(key) {
            self.focus.active_tab = self.mru_tab_key();
            self.focus.focus_seq = self.focus.focus_seq.saturating_add(1);
        }
        self.revision = self.revision.saturating_add(1);
        true
    }

    /// Update authoritative focus to `None` or an already-open tab.
    /// Returns `false` if `active_tab` refers to a closed or unknown tab.
    pub fn set_focus(&mut self, active_tab: Option<SyncedTabKey>) -> bool {
        if let Some(target) = &active_tab {
            let Some(record) = self.tabs.iter_mut().find(|entry| &entry.key == target) else {
                return false;
            };
            self.next_seq = self.next_seq.saturating_add(1);
            record.last_active_seq = self.next_seq;
        }
        self.focus.active_tab = active_tab;
        self.focus.focus_seq = self.focus.focus_seq.saturating_add(1);
        self.revision = self.revision.saturating_add(1);
        true
    }

    /// Update title and/or payload for an already-open tab. Never resurrects
    /// closed tabs.
    pub fn update_tab(
        &mut self,
        key: &SyncedTabKey,
        title: Option<String>,
        payload: Option<SyncedTabPayload>,
    ) -> bool {
        let Some(record) = self.tabs.iter_mut().find(|entry| &entry.key == key) else {
            return false;
        };
        let mut changed = false;
        if let Some(next_title) = title
            && record.title != next_title
        {
            record.title = next_title;
            changed = true;
        }
        if let Some(next_payload) = payload
            && record.payload != next_payload
        {
            record.payload = next_payload;
            changed = true;
        }
        if changed {
            self.revision = self.revision.saturating_add(1);
        }
        changed
    }

    /// Repair deduplication, sequence watermarks, and the `active_tab` invariant.
    pub fn enforce_invariants(&mut self) {
        let mut deduped: Vec<SyncedTabRecord> = Vec::with_capacity(self.tabs.len());
        let mut seen = BTreeSet::new();
        for entry in self.tabs.drain(..).rev() {
            if seen.insert(entry.key.clone()) {
                deduped.push(entry);
            }
        }
        deduped.reverse();
        self.tabs = deduped;
        let max_seq = self
            .tabs
            .iter()
            .map(|entry| entry.opened_seq.max(entry.last_active_seq))
            .max()
            .unwrap_or(0);
        self.next_seq = self.next_seq.max(max_seq);
        if let Some(active) = &self.focus.active_tab
            && !self.contains(active)
        {
            self.focus.active_tab = self.mru_tab_key();
            self.focus.focus_seq = self.focus.focus_seq.saturating_add(1);
        }
    }

    pub fn mru_tab_key(&self) -> Option<SyncedTabKey> {
        self.tabs
            .iter()
            .max_by(|a, b| {
                a.last_active_seq
                    .cmp(&b.last_active_seq)
                    .then_with(|| a.opened_seq.cmp(&b.opened_seq))
                    .then_with(|| a.key.cmp(&b.key))
            })
            .map(|entry| entry.key.clone())
    }
}

/// Sidebar project and workspace ordering isolated per form factor.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SidebarOrderState {
    #[serde(default)]
    pub project_order: Vec<ProjectId>,
    #[serde(default)]
    pub workspace_order: BTreeMap<ProjectId, Vec<WorkspaceId>>,
    pub revision: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawerLayoutSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_id: Option<String>,
    #[serde(default)]
    pub visible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopSplitAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "node", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesktopTilingNode {
    Leaf {
        leaf_id: u64,
    },
    Split {
        axis: DesktopSplitAxis,
        ratio: f32,
        first: Box<DesktopTilingNode>,
        second: Box<DesktopTilingNode>,
    },
}

impl DesktopTilingNode {
    fn sanitize(&mut self) {
        if let Self::Split {
            ratio,
            first,
            second,
            ..
        } = self
        {
            if !ratio.is_finite() {
                *ratio = 0.5;
            } else {
                *ratio = ratio.clamp(0.05, 0.95);
            }
            first.sanitize();
            second.sanitize();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopPaneSnapshot {
    pub leaf_id: u64,
    #[serde(default)]
    pub items: Vec<SyncedTabKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<SyncedTabKey>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopStageSnapshot {
    pub stage_id: u64,
    pub tiling: DesktopTilingNode,
    #[serde(default)]
    pub panes: Vec<DesktopPaneSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_leaf: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximized_leaf: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopLayoutSnapshot {
    #[serde(default)]
    pub stages: Vec<DesktopStageSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_stage: Option<u64>,
    #[serde(default)]
    pub drawer: DrawerLayoutSnapshot,
    #[serde(default)]
    pub revision: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MobileLayoutSnapshot {
    #[serde(default)]
    pub tab_order: Vec<SyncedTabKey>,
    #[serde(default)]
    pub drawer: DrawerLayoutSnapshot,
    #[serde(default)]
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "form_factor", rename_all = "snake_case", deny_unknown_fields)]
pub enum FormFactorWorkspaceLayout {
    Desktop(DesktopLayoutSnapshot),
    Mobile(MobileLayoutSnapshot),
}

impl FormFactorWorkspaceLayout {
    pub fn form_factor(&self) -> ClientFormFactor {
        match self {
            Self::Desktop(_) => ClientFormFactor::Desktop,
            Self::Mobile(_) => ClientFormFactor::Mobile,
        }
    }

    pub fn replace_tab_key(&mut self, old: &SyncedTabKey, new: &SyncedTabKey) -> bool {
        let mut changed = false;
        match self {
            Self::Desktop(desktop) => {
                for stage in &mut desktop.stages {
                    for pane in &mut stage.panes {
                        for item in &mut pane.items {
                            if item == old {
                                *item = new.clone();
                                changed = true;
                            }
                        }
                        if pane.selected.as_ref() == Some(old) {
                            pane.selected = Some(new.clone());
                            changed = true;
                        }
                    }
                }
            }
            Self::Mobile(mobile) => {
                for item in &mut mobile.tab_order {
                    if item == old {
                        *item = new.clone();
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    fn sanitize(&mut self, live: Option<&BTreeSet<SyncedTabKey>>) {
        let sanitize_drawer = |drawer: &mut DrawerLayoutSnapshot| {
            drawer.width = drawer.width.filter(|w| w.is_finite() && *w > 0.0);
        };
        let keep = |key: &SyncedTabKey| live.is_some_and(|set| set.contains(key));
        match self {
            Self::Desktop(desktop) => {
                sanitize_drawer(&mut desktop.drawer);
                for stage in &mut desktop.stages {
                    stage.tiling.sanitize();
                    for pane in &mut stage.panes {
                        pane.items.retain(keep);
                        pane.selected = pane.selected.take().filter(keep);
                    }
                }
            }
            Self::Mobile(mobile) => {
                sanitize_drawer(&mut mobile.drawer);
                mobile.tab_order.retain(keep);
            }
        }
    }
}

/// Focus, layout, and sidebar ordering bucket owned by one [`ClientFormFactor`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormFactorBucket {
    #[serde(default)]
    pub sidebar: SidebarOrderState,
    #[serde(default)]
    pub workspace_layouts: BTreeMap<WorkspaceId, FormFactorWorkspaceLayout>,
    #[serde(default)]
    pub workspace_focus: BTreeMap<WorkspaceId, WorkspaceFocusState>,
}

/// Persisted daemon document holding authoritative tabs/focus plus isolated
/// desktop and mobile layout/ordering buckets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceStateDocument {
    pub schema_version: u32,
    pub backend_id: String,
    pub revision: u64,
    #[serde(default)]
    pub workspaces: BTreeMap<WorkspaceId, WorkspaceTabsState>,
    #[serde(default)]
    pub desktop: FormFactorBucket,
    #[serde(default)]
    pub mobile: FormFactorBucket,
}

impl SurfaceStateDocument {
    pub fn new(backend_id: String) -> Self {
        Self {
            schema_version: SURFACE_STATE_SCHEMA_VERSION,
            backend_id,
            revision: 0,
            workspaces: BTreeMap::new(),
            desktop: FormFactorBucket::default(),
            mobile: FormFactorBucket::default(),
        }
    }

    pub fn bucket(&self, form_factor: ClientFormFactor) -> &FormFactorBucket {
        match form_factor {
            ClientFormFactor::Desktop => &self.desktop,
            ClientFormFactor::Mobile => &self.mobile,
        }
    }

    pub fn bucket_mut(&mut self, form_factor: ClientFormFactor) -> &mut FormFactorBucket {
        match form_factor {
            ClientFormFactor::Desktop => &mut self.desktop,
            ClientFormFactor::Mobile => &mut self.mobile,
        }
    }

    pub fn set_bucket_focus(
        &mut self,
        form_factor: ClientFormFactor,
        workspace: &WorkspaceId,
        active_tab: Option<SyncedTabKey>,
    ) -> Result<bool, &'static str> {
        if let Some(target) = &active_tab {
            let Some(ws_state) = self.workspaces.get_mut(workspace) else {
                return Err("cannot focus a tab in an unknown workspace");
            };
            let Some(record) = ws_state.tabs.iter_mut().find(|entry| &entry.key == target) else {
                return Err("cannot focus a tab that is not open");
            };
            ws_state.next_seq = ws_state.next_seq.saturating_add(1);
            record.last_active_seq = ws_state.next_seq;
        }
        let entry = self
            .bucket_mut(form_factor)
            .workspace_focus
            .entry(workspace.clone())
            .or_default();
        if entry.active_tab == active_tab {
            return Ok(false);
        }
        entry.active_tab = active_tab;
        entry.focus_seq = entry.focus_seq.saturating_add(1);
        Ok(true)
    }

    pub fn ensure_bucket_focus_on_open(
        &mut self,
        form_factor: ClientFormFactor,
        workspace: &WorkspaceId,
        key: SyncedTabKey,
        focus: bool,
    ) -> bool {
        let entry = self
            .bucket_mut(form_factor)
            .workspace_focus
            .entry(workspace.clone())
            .or_default();
        if (focus || entry.active_tab.is_none()) && entry.active_tab.as_ref() != Some(&key) {
            entry.active_tab = Some(key);
            entry.focus_seq = entry.focus_seq.saturating_add(1);
            return true;
        }
        false
    }

    pub fn reconcile_bucket_focus_after_close(
        &mut self,
        workspace: &WorkspaceId,
        closed: &SyncedTabKey,
    ) -> bool {
        let fallback = self
            .workspaces
            .get(workspace)
            .and_then(|ws| ws.mru_tab_key());
        let mut changed = false;
        for bucket in [&mut self.desktop, &mut self.mobile] {
            if let Some(entry) = bucket.workspace_focus.get_mut(workspace)
                && entry.active_tab.as_ref() == Some(closed)
            {
                entry.active_tab = fallback.clone();
                entry.focus_seq = entry.focus_seq.saturating_add(1);
                changed = true;
            }
        }
        changed
    }

    pub fn replace_bucket_focus_tab_key(
        &mut self,
        workspace: &WorkspaceId,
        old: &SyncedTabKey,
        new: &SyncedTabKey,
    ) -> bool {
        let mut changed = false;
        for bucket in [&mut self.desktop, &mut self.mobile] {
            if let Some(entry) = bucket.workspace_focus.get_mut(workspace)
                && entry.active_tab.as_ref() == Some(old)
            {
                entry.active_tab = Some(new.clone());
                entry.focus_seq = entry.focus_seq.saturating_add(1);
                changed = true;
            }
        }
        changed
    }

    pub fn prune_workspace(&mut self, workspace: &WorkspaceId) -> bool {
        let mut changed = self.workspaces.remove(workspace).is_some();
        for bucket in [&mut self.desktop, &mut self.mobile] {
            changed |= bucket.workspace_layouts.remove(workspace).is_some();
            changed |= bucket.workspace_focus.remove(workspace).is_some();
            for list in bucket.sidebar.workspace_order.values_mut() {
                let before = list.len();
                list.retain(|id| id != workspace);
                if list.len() != before {
                    changed = true;
                }
            }
            bucket
                .sidebar
                .workspace_order
                .retain(|_, list| !list.is_empty());
        }
        if changed {
            self.revision = self.revision.saturating_add(1);
        }
        changed
    }

    /// Prune unauthorized workspaces and tabs using caller-supplied predicates,
    /// then repair derived focus and form-factor layouts so stale entries can
    /// never survive startup or authority reconciliation.
    pub fn reconcile<FW, FT>(&mut self, mut keep_workspace: FW, mut keep_tab: FT) -> usize
    where
        FW: FnMut(&WorkspaceId) -> bool,
        FT: FnMut(&WorkspaceId, &SyncedTabRecord) -> bool,
    {
        let mut pruned = 0usize;
        let stale_workspaces: Vec<WorkspaceId> = self
            .workspaces
            .keys()
            .filter(|ws_id| !keep_workspace(ws_id))
            .cloned()
            .collect();
        for ws_id in stale_workspaces {
            if self.prune_workspace(&ws_id) {
                pruned = pruned.saturating_add(1);
            }
        }

        let remaining_workspaces: Vec<WorkspaceId> = self.workspaces.keys().cloned().collect();
        for ws_id in remaining_workspaces {
            let stale_tabs: Vec<SyncedTabKey> = self
                .workspaces
                .get(&ws_id)
                .map(|ws_state| {
                    ws_state
                        .tabs
                        .iter()
                        .filter(|record| !keep_tab(&ws_id, record))
                        .map(|record| record.key.clone())
                        .collect()
                })
                .unwrap_or_default();
            if stale_tabs.is_empty() {
                continue;
            }
            for key in stale_tabs {
                let closed = self
                    .workspaces
                    .get_mut(&ws_id)
                    .is_some_and(|ws_state| ws_state.close_tab(&key));
                if closed {
                    self.reconcile_bucket_focus_after_close(&ws_id, &key);
                    pruned = pruned.saturating_add(1);
                }
            }
        }

        if pruned > 0 {
            self.sanitize();
        }
        pruned
    }

    pub fn sanitize(&mut self) {
        let mut live_by_ws: BTreeMap<WorkspaceId, BTreeSet<SyncedTabKey>> = BTreeMap::new();
        for (ws_id, state) in &mut self.workspaces {
            state.enforce_invariants();
            let set = state.tabs.iter().map(|record| record.key.clone()).collect();
            live_by_ws.insert(ws_id.clone(), set);
        }
        let mru_by_ws: BTreeMap<WorkspaceId, Option<SyncedTabKey>> = self
            .workspaces
            .iter()
            .map(|(ws_id, state)| (ws_id.clone(), state.mru_tab_key()))
            .collect();
        for (expected_ff, bucket) in [
            (ClientFormFactor::Desktop, &mut self.desktop),
            (ClientFormFactor::Mobile, &mut self.mobile),
        ] {
            bucket
                .workspace_layouts
                .retain(|_, layout| layout.form_factor() == expected_ff);
            for (ws_id, layout) in &mut bucket.workspace_layouts {
                layout.sanitize(live_by_ws.get(ws_id));
            }
            bucket
                .workspace_focus
                .retain(|ws_id, _| live_by_ws.contains_key(ws_id));
            for (ws_id, focus) in &mut bucket.workspace_focus {
                if let Some(active) = &focus.active_tab
                    && !live_by_ws
                        .get(ws_id)
                        .is_some_and(|live| live.contains(active))
                {
                    focus.active_tab = mru_by_ws.get(ws_id).cloned().flatten();
                    focus.focus_seq = focus.focus_seq.saturating_add(1);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_close_focus_and_update_preserve_mru_and_never_resurrect() {
        let mut state = WorkspaceTabsState::default();
        let s1 = SyncedTabKey::Session {
            session: SessionId::new("s1"),
        };
        let t1 = SyncedTabKey::Terminal {
            terminal: WorkspaceTerminalId::new(),
        };
        let git = SyncedTabKey::Git;

        assert!(
            state
                .open_tab(s1.clone(), "One".into(), SyncedTabPayload::Session, true)
                .unwrap()
        );
        assert!(
            state
                .open_tab(
                    t1.clone(),
                    "Term".into(),
                    SyncedTabPayload::Terminal {
                        osc_title: None,
                        agent_kind: None,
                        status: SyncedTerminalStatus::Running,
                    },
                    true,
                )
                .unwrap()
        );
        assert!(
            state
                .open_tab(git.clone(), "Git".into(), SyncedTabPayload::Git, true)
                .unwrap()
        );
        // Visit s1 so MRU order is s1 > git > t1.
        assert!(state.set_focus(Some(s1.clone())));
        assert_eq!(state.focus.active_tab.as_ref(), Some(&s1));

        // Closing active tab s1 promotes MRU git (not positional neighbor t1).
        assert!(state.close_tab(&s1));
        assert_eq!(state.focus.active_tab.as_ref(), Some(&git));
        // Updating or focusing closed tab fails and never resurrects it.
        assert!(!state.update_tab(&s1, Some("Ghost".into()), None));
        assert!(!state.set_focus(Some(s1.clone())));
        assert!(!state.contains(&s1));

        // Closing remaining tabs converges cleanly to None.
        assert!(state.close_tab(&git));
        assert_eq!(state.focus.active_tab.as_ref(), Some(&t1));
        assert!(state.close_tab(&t1));
        assert_eq!(state.focus.active_tab, None);
    }

    #[test]
    fn sanitize_repairs_invariants_and_round_trips_json() {
        let ws = WorkspaceId::new();
        let live_key = SyncedTabKey::Git;
        let dead_key = SyncedTabKey::Session {
            session: SessionId::new("closed"),
        };
        let mut doc = SurfaceStateDocument::new("backend-1".into());
        let mut ws_state = WorkspaceTabsState::default();
        ws_state
            .open_tab(live_key.clone(), "Git".into(), SyncedTabPayload::Git, true)
            .unwrap();
        ws_state.focus.active_tab = Some(dead_key.clone());
        doc.workspaces.insert(ws.clone(), ws_state);
        doc.desktop.workspace_layouts.insert(
            ws.clone(),
            FormFactorWorkspaceLayout::Desktop(DesktopLayoutSnapshot {
                stages: vec![DesktopStageSnapshot {
                    stage_id: 1,
                    tiling: DesktopTilingNode::Split {
                        axis: DesktopSplitAxis::Horizontal,
                        ratio: f32::NAN,
                        first: Box::new(DesktopTilingNode::Leaf { leaf_id: 1 }),
                        second: Box::new(DesktopTilingNode::Leaf { leaf_id: 2 }),
                    },
                    panes: vec![DesktopPaneSnapshot {
                        leaf_id: 1,
                        items: vec![dead_key.clone(), live_key.clone()],
                        selected: Some(dead_key.clone()),
                    }],
                    active_leaf: Some(1),
                    maximized_leaf: None,
                }],
                active_stage: Some(1),
                drawer: DrawerLayoutSnapshot {
                    active_id: None,
                    visible: false,
                    width: Some(-10.0),
                },
                revision: 1,
            }),
        );
        doc.mobile.workspace_layouts.insert(
            ws.clone(),
            FormFactorWorkspaceLayout::Mobile(MobileLayoutSnapshot {
                tab_order: vec![dead_key, live_key.clone()],
                drawer: DrawerLayoutSnapshot::default(),
                revision: 1,
            }),
        );
        doc.sanitize();
        assert_eq!(doc.workspaces[&ws].focus.active_tab, Some(live_key.clone()));
        let json = serde_json::to_string(&doc).unwrap();
        let decoded: SurfaceStateDocument = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, doc);
    }

    #[test]
    fn bucket_focus_is_isolated_between_desktop_and_mobile() {
        let ws = WorkspaceId::new();
        let git = SyncedTabKey::Git;
        let term = SyncedTabKey::Terminal {
            terminal: WorkspaceTerminalId::new(),
        };
        let old_file = SyncedTabKey::File {
            file: WorkspaceFileId::new("old.rs").unwrap(),
        };
        let new_file = SyncedTabKey::File {
            file: WorkspaceFileId::new("new.rs").unwrap(),
        };
        let mut doc = SurfaceStateDocument::new("backend-1".into());
        let ws_state = doc.workspaces.entry(ws.clone()).or_default();
        ws_state
            .open_tab(git.clone(), "Git".into(), SyncedTabPayload::Git, false)
            .unwrap();
        ws_state
            .open_tab(
                term.clone(),
                "Term".into(),
                SyncedTabPayload::Terminal {
                    osc_title: None,
                    agent_kind: None,
                    status: SyncedTerminalStatus::Running,
                },
                false,
            )
            .unwrap();
        ws_state
            .open_tab(
                old_file.clone(),
                "old.rs".into(),
                SyncedTabPayload::File {
                    relative_path: "old.rs".into(),
                    display_name: "old.rs".into(),
                    deleted: false,
                },
                false,
            )
            .unwrap();

        assert!(
            doc.set_bucket_focus(ClientFormFactor::Desktop, &ws, Some(git.clone()))
                .unwrap()
        );
        assert!(
            doc.set_bucket_focus(ClientFormFactor::Mobile, &ws, Some(term.clone()))
                .unwrap()
        );
        assert_eq!(
            doc.desktop.workspace_focus[&ws].active_tab,
            Some(git.clone())
        );
        assert_eq!(
            doc.mobile.workspace_focus[&ws].active_tab,
            Some(term.clone())
        );

        // Renaming desktop's focused file updates desktop only.
        assert!(
            doc.set_bucket_focus(ClientFormFactor::Desktop, &ws, Some(old_file.clone()))
                .unwrap()
        );
        assert!(doc.replace_bucket_focus_tab_key(&ws, &old_file, &new_file));
        assert_eq!(
            doc.desktop.workspace_focus[&ws].active_tab,
            Some(new_file.clone())
        );
        assert_eq!(
            doc.mobile.workspace_focus[&ws].active_tab,
            Some(term.clone())
        );

        // Closing mobile's focused tab relocates mobile without touching desktop.
        doc.workspaces.get_mut(&ws).unwrap().close_tab(&term);
        assert!(doc.reconcile_bucket_focus_after_close(&ws, &term));
        assert_eq!(
            doc.desktop.workspace_focus[&ws].active_tab,
            Some(new_file.clone())
        );
        assert_eq!(
            doc.mobile.workspace_focus[&ws].active_tab,
            Some(old_file.clone())
        );

        // Sanitize repairs stale bucket focus against live tabs.
        doc.sanitize();
        assert_eq!(doc.desktop.workspace_focus[&ws].active_tab, Some(old_file));

        // Prune removes workspace focus from both buckets.
        assert!(doc.prune_workspace(&ws));
        assert!(!doc.desktop.workspace_focus.contains_key(&ws));
        assert!(!doc.mobile.workspace_focus.contains_key(&ws));
    }

    #[test]
    fn reconcile_prunes_stale_workspaces_and_tabs_and_repairs_buckets() {
        let mut doc = SurfaceStateDocument::new("b1".into());
        let ws_keep = WorkspaceId::new();
        let ws_drop = WorkspaceId::new();
        let live_session = SyncedTabKey::Session {
            session: SessionId::new("live-s"),
        };
        let stale_session = SyncedTabKey::Session {
            session: SessionId::new("stale-s"),
        };
        let stale_term = SyncedTabKey::Terminal {
            terminal: WorkspaceTerminalId::new(),
        };
        let git = SyncedTabKey::Git;

        {
            let state = doc.workspaces.entry(ws_keep.clone()).or_default();
            state
                .open_tab(
                    live_session.clone(),
                    "Live".into(),
                    SyncedTabPayload::Session,
                    true,
                )
                .unwrap();
            state
                .open_tab(
                    stale_session.clone(),
                    "StaleS".into(),
                    SyncedTabPayload::Session,
                    true,
                )
                .unwrap();
            state
                .open_tab(
                    stale_term.clone(),
                    "StaleT".into(),
                    SyncedTabPayload::Terminal {
                        osc_title: None,
                        agent_kind: None,
                        status: SyncedTerminalStatus::Running,
                    },
                    true,
                )
                .unwrap();
            state
                .open_tab(git.clone(), "Git".into(), SyncedTabPayload::Git, false)
                .unwrap();
        }
        doc.workspaces
            .entry(ws_drop.clone())
            .or_default()
            .open_tab(git.clone(), "Git".into(), SyncedTabPayload::Git, true)
            .unwrap();
        doc.set_bucket_focus(
            ClientFormFactor::Desktop,
            &ws_keep,
            Some(stale_term.clone()),
        )
        .unwrap();
        doc.set_bucket_focus(
            ClientFormFactor::Mobile,
            &ws_keep,
            Some(stale_session.clone()),
        )
        .unwrap();
        doc.desktop.workspace_layouts.insert(
            ws_keep.clone(),
            FormFactorWorkspaceLayout::Desktop(DesktopLayoutSnapshot {
                stages: vec![DesktopStageSnapshot {
                    stage_id: 1,
                    tiling: DesktopTilingNode::Leaf { leaf_id: 1 },
                    panes: vec![DesktopPaneSnapshot {
                        leaf_id: 1,
                        items: vec![
                            stale_term.clone(),
                            stale_session.clone(),
                            live_session.clone(),
                        ],
                        selected: Some(stale_term.clone()),
                    }],
                    active_leaf: Some(1),
                    maximized_leaf: None,
                }],
                active_stage: Some(1),
                drawer: DrawerLayoutSnapshot::default(),
                revision: 1,
            }),
        );
        doc.mobile.workspace_layouts.insert(
            ws_keep.clone(),
            FormFactorWorkspaceLayout::Mobile(MobileLayoutSnapshot {
                tab_order: vec![stale_term.clone(), live_session.clone()],
                drawer: DrawerLayoutSnapshot::default(),
                revision: 1,
            }),
        );
        doc.set_bucket_focus(ClientFormFactor::Desktop, &ws_drop, Some(git.clone()))
            .unwrap();

        let pruned = doc.reconcile(
            |ws| ws == &ws_keep,
            |_, record| record.key == live_session || record.key == git,
        );
        assert_eq!(pruned, 3);
        assert!(!doc.workspaces.contains_key(&ws_drop));
        assert!(!doc.desktop.workspace_focus.contains_key(&ws_drop));
        let kept_keys: Vec<_> = doc.workspaces[&ws_keep]
            .tabs
            .iter()
            .map(|r| r.key.clone())
            .collect();
        assert_eq!(kept_keys, vec![live_session.clone(), git.clone()]);
        assert_eq!(
            doc.desktop.workspace_focus[&ws_keep].active_tab,
            Some(git.clone())
        );
        assert_eq!(
            doc.mobile.workspace_focus[&ws_keep].active_tab,
            Some(git.clone())
        );
        if let FormFactorWorkspaceLayout::Desktop(layout) = &doc.desktop.workspace_layouts[&ws_keep]
        {
            assert_eq!(layout.stages[0].panes[0].items, vec![live_session.clone()]);
            assert_eq!(layout.stages[0].panes[0].selected, None);
        } else {
            panic!("expected desktop layout");
        }

        // Second pass is a no-op.
        assert_eq!(
            doc.reconcile(
                |ws| ws == &ws_keep,
                |_, record| record.key == live_session || matches!(record.key, SyncedTabKey::Git),
            ),
            0
        );
    }
}
