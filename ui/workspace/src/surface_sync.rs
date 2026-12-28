//! Workspace-owned, plugin-agnostic multi-client tab synchronization policy
//! and state tracker.
//!
//! Concrete tab kinds and resource encodings stay inside each plugin's
//! `PanelProvider`; this module owns focus alignment, mutation shaping,
//! layout comparison, and echo-suppressed inbound/outbound state transitions.

use std::{
    collections::{BTreeSet, HashMap},
    time::Duration,
};

use morino_api::{BackendId, WorkspaceKey};
use morino_domain::workspace::{
    ClientFormFactor, FormFactorWorkspaceLayout, SyncedTabKey, SyncedTabPayload,
    WorkspaceFocusState, WorkspaceTabsState,
};
use morino_wire::{ids::WireWorkspaceKey, surface::WireSurfaceMutation};

/// Debounce window before sending local layout geometry changes to the daemon.
pub const LAYOUT_SAVE_DEBOUNCE: Duration = Duration::from_millis(300);

/// Result of evaluating whether incoming daemon state should realign local focus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusDecision {
    pub should_align: bool,
    pub target: Option<SyncedTabKey>,
}

/// Conditional focus alignment policy: align to the same form factor's
/// authoritative active tab only on cold start, workspace switch,
/// reconnect/wake, or when the client's currently focused tab was closed by a
/// peer.
pub fn decide_focus_alignment(
    needs_focus_sync: bool,
    local_active: Option<&SyncedTabKey>,
    ws_tabs: &WorkspaceTabsState,
    bucket_focus: Option<&WorkspaceFocusState>,
) -> FocusDecision {
    let was_active_closed = local_active.is_some_and(|key| !ws_tabs.contains(key));
    let should_align = needs_focus_sync || was_active_closed;
    let target = if should_align {
        bucket_focus
            .and_then(|focus| focus.active_tab.clone())
            .filter(|key| ws_tabs.contains(key))
            .or_else(|| {
                if !was_active_closed && local_active.is_some() {
                    local_active.cloned()
                } else {
                    mru_tab_key(ws_tabs)
                }
            })
    } else {
        local_active.cloned()
    };
    FocusDecision {
        should_align,
        target,
    }
}

/// Returns the most recently active tab key in `ws_tabs`, breaking ties deterministically.
pub fn mru_tab_key(ws_tabs: &WorkspaceTabsState) -> Option<SyncedTabKey> {
    ws_tabs
        .tabs
        .iter()
        .max_by(|a, b| {
            a.last_active_seq
                .cmp(&b.last_active_seq)
                .then_with(|| a.opened_seq.cmp(&b.opened_seq))
                .then_with(|| a.key.cmp(&b.key))
        })
        .map(|entry| entry.key.clone())
}

/// Builds the outbound `OpenTab` mutation for client-mutable tab kinds.
///
/// Sessions and terminals are exclusively opened by daemon authority hooks and
/// return `None`. Browser tabs synchronize only the empty layout slot so
/// private browsing state stays local.
pub fn open_tab_mutation(
    workspace: &WorkspaceKey,
    key: &SyncedTabKey,
    focus: bool,
    form_factor: ClientFormFactor,
) -> Option<WireSurfaceMutation> {
    let wire_ws = WireWorkspaceKey::from(workspace);
    match key {
        SyncedTabKey::File { file } => {
            let relative_path = file.as_path().to_string_lossy().into_owned();
            let display_name = file
                .as_path()
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| relative_path.clone());
            Some(WireSurfaceMutation::OpenTab {
                workspace: wire_ws,
                key: key.clone(),
                title: display_name.clone(),
                payload: SyncedTabPayload::File {
                    relative_path,
                    display_name,
                    deleted: false,
                },
                focus,
                form_factor: Some(form_factor),
            })
        }
        SyncedTabKey::Git => Some(WireSurfaceMutation::OpenTab {
            workspace: wire_ws,
            key: SyncedTabKey::Git,
            title: "Git".to_owned(),
            payload: SyncedTabPayload::Git,
            focus,
            form_factor: Some(form_factor),
        }),
        // Synchronize the layout slot only. Private browsing data stays local.
        SyncedTabKey::Browser { .. } => Some(WireSurfaceMutation::OpenTab {
            workspace: wire_ws,
            key: key.clone(),
            title: "Browser".into(),
            payload: SyncedTabPayload::Browser {
                url: String::new(),
                page_title: None,
            },
            focus,
            form_factor: Some(form_factor),
        }),
        // Sessions and terminals are exclusively opened by daemon authority hooks.
        SyncedTabKey::Session { .. } | SyncedTabKey::Terminal { .. } => None,
    }
}

/// Builds the outbound `CloseTab` mutation for client-mutable tab kinds.
pub fn close_tab_mutation(
    workspace: &WorkspaceKey,
    key: &SyncedTabKey,
) -> Option<WireSurfaceMutation> {
    match key {
        SyncedTabKey::File { .. } | SyncedTabKey::Git | SyncedTabKey::Browser { .. } => {
            Some(WireSurfaceMutation::CloseTab {
                workspace: WireWorkspaceKey::from(workspace),
                key: key.clone(),
            })
        }
        // Sessions and terminals are exclusively closed by daemon authority hooks.
        SyncedTabKey::Session { .. } | SyncedTabKey::Terminal { .. } => None,
    }
}

/// Builds the outbound `SetFocus` mutation for one form factor bucket.
pub fn set_focus_mutation(
    workspace: &WorkspaceKey,
    form_factor: ClientFormFactor,
    active_tab: Option<SyncedTabKey>,
) -> WireSurfaceMutation {
    WireSurfaceMutation::SetFocus {
        workspace: WireWorkspaceKey::from(workspace),
        form_factor: Some(form_factor),
        active_tab,
    }
}

/// Builds the outbound `SaveLayout` mutation for one form factor bucket.
pub fn save_layout_mutation(
    workspace: &WorkspaceKey,
    form_factor: ClientFormFactor,
    layout: FormFactorWorkspaceLayout,
) -> WireSurfaceMutation {
    WireSurfaceMutation::SaveLayout {
        workspace: WireWorkspaceKey::from(workspace),
        form_factor,
        layout,
    }
}

/// Normalizes volatile revision and mobile-drawer flags before structural comparison.
pub fn normalize_layout_for_compare(
    layout: &FormFactorWorkspaceLayout,
) -> FormFactorWorkspaceLayout {
    let mut normalized = layout.clone();
    match &mut normalized {
        FormFactorWorkspaceLayout::Desktop(desktop) => desktop.revision = 0,
        FormFactorWorkspaceLayout::Mobile(mobile) => {
            mobile.revision = 0;
            // Ignore open flags from older clients when deciding whether to replay a layout.
            mobile.drawer.visible = false;
        }
    }
    normalized
}

/// Returns the monotonic revision stored inside a form-factor layout snapshot.
pub fn layout_revision(layout: &FormFactorWorkspaceLayout) -> u64 {
    match layout {
        FormFactorWorkspaceLayout::Desktop(desktop) => desktop.revision,
        FormFactorWorkspaceLayout::Mobile(mobile) => mobile.revision,
    }
}

/// Computed outbound sync actions produced after a local frame mutation.
#[derive(Clone, Debug, PartialEq)]
pub struct OutboundSyncPlan {
    pub mutations: Vec<WireSurfaceMutation>,
    pub save_layout: Option<FormFactorWorkspaceLayout>,
}

/// Tracks inbound/outbound synchronization state for the active workspace,
/// suppressing echoes of remote reconciliations.
#[derive(Clone, Debug)]
pub struct WorkspaceSurfaceSyncTracker {
    needs_focus_sync: bool,
    active_workspace: Option<WorkspaceKey>,
    workspace_synced: bool,
    last_revalidate_seq: u64,
    last_backend_connected: bool,
    applied_backend_revision: HashMap<BackendId, u64>,
    applying_remote: bool,
    last_remote_apply_revision: Option<u64>,
    known_tabs: BTreeSet<SyncedTabKey>,
    last_local_focus: Option<SyncedTabKey>,
    last_synced_layout: HashMap<WorkspaceKey, FormFactorWorkspaceLayout>,
    last_applied_layout_rev: HashMap<WorkspaceKey, u64>,
}

impl Default for WorkspaceSurfaceSyncTracker {
    fn default() -> Self {
        Self {
            needs_focus_sync: true,
            active_workspace: None,
            workspace_synced: false,
            last_revalidate_seq: 0,
            last_backend_connected: false,
            applied_backend_revision: HashMap::new(),
            applying_remote: false,
            last_remote_apply_revision: None,
            known_tabs: BTreeSet::new(),
            last_local_focus: None,
            last_synced_layout: HashMap::new(),
            last_applied_layout_rev: HashMap::new(),
        }
    }
}

impl WorkspaceSurfaceSyncTracker {
    /// Clears active-workspace sync state when no workspace is selected.
    pub fn reset_workspace(&mut self) {
        self.active_workspace = None;
        self.workspace_synced = false;
        self.needs_focus_sync = true;
        self.known_tabs.clear();
        self.last_local_focus = None;
    }

    /// Evaluates whether an inbound snapshot should be applied for `workspace`.
    /// Returns `(should_apply, workspace_switched)`.
    pub fn prepare_inbound(
        &mut self,
        workspace: &WorkspaceKey,
        sync_supported: bool,
        backend_connected: bool,
        revalidate_seq: u64,
        snapshot_revision: Option<u64>,
    ) -> (bool, bool) {
        let switched = self.active_workspace.as_ref() != Some(workspace);
        if switched {
            self.active_workspace = Some(workspace.clone());
            self.workspace_synced = false;
            self.needs_focus_sync = true;
            self.known_tabs.clear();
            self.last_local_focus = None;
        }
        if revalidate_seq != self.last_revalidate_seq {
            self.last_revalidate_seq = revalidate_seq;
            self.needs_focus_sync = true;
            self.applied_backend_revision.remove(&workspace.backend);
        }
        if !self.last_backend_connected && backend_connected {
            self.needs_focus_sync = true;
            self.applied_backend_revision.remove(&workspace.backend);
        }
        self.last_backend_connected = backend_connected;
        if !sync_supported {
            return (false, switched);
        }
        let Some(revision) = snapshot_revision else {
            return (false, switched);
        };
        let already_applied = self.workspace_synced
            && self.applied_backend_revision.get(&workspace.backend) == Some(&revision)
            && !self.needs_focus_sync;
        (!already_applied, switched)
    }

    /// Whether the tracker currently requires aligning focus to the authoritative bucket focus.
    pub fn needs_focus_sync(&self) -> bool {
        self.needs_focus_sync
    }

    /// Whether a remote layout snapshot should replace the local frame layout.
    pub fn should_apply_remote_layout(
        &self,
        workspace: &WorkspaceKey,
        form_factor: ClientFormFactor,
        remote_layout: Option<&FormFactorWorkspaceLayout>,
        local_captured: &FormFactorWorkspaceLayout,
    ) -> bool {
        let prev_layout_rev = self
            .last_applied_layout_rev
            .get(workspace)
            .copied()
            .unwrap_or(0);
        remote_layout.is_some_and(|layout| {
            layout.form_factor() == form_factor
                && ((!self.workspace_synced)
                    || (layout_revision(layout) > prev_layout_rev
                        && normalize_layout_for_compare(layout) != *local_captured))
        })
    }

    /// Marks the start of applying an inbound snapshot to suppress outbound echoes.
    pub fn begin_remote_apply(&mut self) {
        self.applying_remote = true;
    }

    /// Records the post-reconciliation frame state so subsequent outbound ticks
    /// diff cleanly against what the daemon already confirmed.
    #[allow(clippy::too_many_arguments)]
    pub fn finish_remote_apply(
        &mut self,
        workspace: WorkspaceKey,
        snapshot_revision: u64,
        applied_frame_revision: u64,
        after_tabs: BTreeSet<SyncedTabKey>,
        after_focus: Option<SyncedTabKey>,
        after_layout: FormFactorWorkspaceLayout,
        remote_layout: Option<&FormFactorWorkspaceLayout>,
        aligned_focus: bool,
    ) {
        self.applying_remote = false;
        self.last_remote_apply_revision = Some(applied_frame_revision);
        self.workspace_synced = true;
        self.applied_backend_revision
            .insert(workspace.backend.clone(), snapshot_revision);
        self.known_tabs = after_tabs;
        self.last_local_focus = after_focus;
        self.last_synced_layout.insert(
            workspace.clone(),
            normalize_layout_for_compare(&after_layout),
        );
        if let Some(layout) = remote_layout {
            self.last_applied_layout_rev
                .insert(workspace, layout_revision(layout));
        }
        if aligned_focus {
            self.needs_focus_sync = false;
        }
    }

    /// Computes outbound mutations for a local frame mutation, suppressing
    /// remote-apply echoes and unsynced workspaces.
    #[allow(clippy::too_many_arguments)]
    pub fn plan_outbound(
        &mut self,
        workspace: &WorkspaceKey,
        frame_revision: u64,
        sync_supported: bool,
        form_factor: ClientFormFactor,
        curr_tabs: BTreeSet<SyncedTabKey>,
        curr_focus: Option<SyncedTabKey>,
        captured_layout: FormFactorWorkspaceLayout,
    ) -> Option<OutboundSyncPlan> {
        if !sync_supported
            || self.applying_remote
            || self.last_remote_apply_revision == Some(frame_revision)
            || !self.workspace_synced
            || self.active_workspace.as_ref() != Some(workspace)
        {
            return None;
        }
        let mut mutations = Vec::new();
        for added in curr_tabs.difference(&self.known_tabs) {
            let focus = curr_focus.as_ref() == Some(added);
            if let Some(mutation) = open_tab_mutation(workspace, added, focus, form_factor) {
                mutations.push(mutation);
            }
        }
        for removed in self.known_tabs.difference(&curr_tabs) {
            if let Some(mutation) = close_tab_mutation(workspace, removed) {
                mutations.push(mutation);
            }
        }
        if curr_focus != self.last_local_focus {
            mutations.push(set_focus_mutation(
                workspace,
                form_factor,
                curr_focus.clone(),
            ));
        }
        let normalized = normalize_layout_for_compare(&captured_layout);
        let layout_changed = self.last_synced_layout.get(workspace) != Some(&normalized);
        self.known_tabs = curr_tabs;
        self.last_local_focus = curr_focus;
        let save_layout = if layout_changed {
            self.last_synced_layout
                .insert(workspace.clone(), normalized);
            Some(captured_layout)
        } else {
            None
        };
        Some(OutboundSyncPlan {
            mutations,
            save_layout,
        })
    }
}

#[cfg(test)]
mod tests {
    use morino_domain::{
        SessionId,
        workspace::{
            BrowserTabId, DrawerLayoutSnapshot, MobileLayoutSnapshot, SyncedTabRecord,
            SyncedTerminalStatus, WorkspaceFileId, WorkspaceId, WorkspaceTerminalId,
        },
    };

    use super::*;

    fn test_ws(name: &str) -> WorkspaceKey {
        WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::parse(name).unwrap(),
        }
    }

    fn record(key: SyncedTabKey, opened_seq: u64, last_active_seq: u64) -> SyncedTabRecord {
        let payload = match &key {
            SyncedTabKey::Session { .. } => SyncedTabPayload::Session,
            SyncedTabKey::Terminal { .. } => SyncedTabPayload::Terminal {
                osc_title: None,
                agent_kind: None,
                status: SyncedTerminalStatus::Running,
            },
            SyncedTabKey::File { file } => SyncedTabPayload::File {
                relative_path: file.as_path().to_string_lossy().into_owned(),
                display_name: "f.rs".into(),
                deleted: false,
            },
            SyncedTabKey::Git => SyncedTabPayload::Git,
            SyncedTabKey::Browser { .. } => SyncedTabPayload::Browser {
                url: "https://example.com".into(),
                page_title: Some("Example".into()),
            },
        };
        SyncedTabRecord {
            key,
            title: "t".into(),
            payload,
            opened_seq,
            last_active_seq,
        }
    }

    #[test]
    fn browser_and_daemon_authoritative_mutations_respect_privacy_and_ownership() {
        let ws = test_ws("private");
        let browser = SyncedTabKey::Browser {
            browser: BrowserTabId::new(),
        };
        let Some(WireSurfaceMutation::OpenTab {
            title,
            payload: SyncedTabPayload::Browser { url, page_title },
            ..
        }) = open_tab_mutation(&ws, &browser, true, ClientFormFactor::Desktop)
        else {
            panic!("missing browser layout slot");
        };
        assert_eq!(title, "Browser");
        assert!(url.is_empty());
        assert!(page_title.is_none());

        let session = SyncedTabKey::Session {
            session: SessionId::new("sess-1"),
        };
        let terminal = SyncedTabKey::Terminal {
            terminal: WorkspaceTerminalId::new(),
        };
        assert!(open_tab_mutation(&ws, &session, true, ClientFormFactor::Desktop).is_none());
        assert!(open_tab_mutation(&ws, &terminal, true, ClientFormFactor::Desktop).is_none());
        assert!(close_tab_mutation(&ws, &session).is_none());
        assert!(close_tab_mutation(&ws, &terminal).is_none());
        assert!(close_tab_mutation(&ws, &SyncedTabKey::Git).is_some());
    }

    #[test]
    fn focus_alignment_policy_triggers_only_on_cold_start_switch_reconnect_and_peer_closed_active_tab()
     {
        let a = SyncedTabKey::Session {
            session: SessionId::new("a"),
        };
        let b = SyncedTabKey::Session {
            session: SessionId::new("b"),
        };
        let c = SyncedTabKey::Session {
            session: SessionId::new("c"),
        };
        let ws_tabs = WorkspaceTabsState {
            tabs: vec![record(a.clone(), 1, 10), record(b.clone(), 2, 20)],
            focus: WorkspaceFocusState {
                active_tab: Some(b.clone()),
                focus_seq: 2,
            },
            next_seq: 20,
            revision: 2,
        };
        let bucket_focus = WorkspaceFocusState {
            active_tab: Some(b.clone()),
            focus_seq: 2,
        };
        assert_eq!(
            decide_focus_alignment(true, Some(&a), &ws_tabs, Some(&bucket_focus)),
            FocusDecision {
                should_align: true,
                target: Some(b.clone()),
            }
        );
        assert_eq!(
            decide_focus_alignment(false, Some(&a), &ws_tabs, Some(&bucket_focus)),
            FocusDecision {
                should_align: false,
                target: Some(a.clone()),
            }
        );
        assert_eq!(
            decide_focus_alignment(false, Some(&c), &ws_tabs, Some(&bucket_focus)),
            FocusDecision {
                should_align: true,
                target: Some(b.clone()),
            }
        );
        assert_eq!(
            decide_focus_alignment(true, Some(&a), &ws_tabs, None),
            FocusDecision {
                should_align: true,
                target: Some(a.clone()),
            }
        );
        let empty = WorkspaceTabsState::default();
        assert_eq!(
            decide_focus_alignment(false, Some(&a), &empty, Some(&bucket_focus)),
            FocusDecision {
                should_align: true,
                target: None,
            }
        );
    }

    #[test]
    fn tracker_suppresses_remote_echo_and_emits_outbound_diffs() {
        let ws = test_ws("ws-1");
        let file = SyncedTabKey::File {
            file: WorkspaceFileId::new("src/lib.rs").unwrap(),
        };
        let layout_v1 = FormFactorWorkspaceLayout::Mobile(MobileLayoutSnapshot {
            tab_order: vec![],
            drawer: DrawerLayoutSnapshot {
                visible: true,
                ..Default::default()
            },
            revision: 4,
        });
        let FormFactorWorkspaceLayout::Mobile(norm) = normalize_layout_for_compare(&layout_v1)
        else {
            panic!("expected mobile layout");
        };
        assert!(!norm.drawer.visible);
        assert_eq!(norm.revision, 0);

        let mut tracker = WorkspaceSurfaceSyncTracker::default();
        assert_eq!(
            tracker.prepare_inbound(&ws, true, true, 0, Some(1)),
            (true, true)
        );
        tracker.begin_remote_apply();
        tracker.finish_remote_apply(
            ws.clone(),
            1,
            10,
            BTreeSet::new(),
            None,
            layout_v1.clone(),
            Some(&layout_v1),
            true,
        );
        // Echo of the applied frame revision is suppressed.
        assert!(
            tracker
                .plan_outbound(
                    &ws,
                    10,
                    true,
                    ClientFormFactor::Mobile,
                    BTreeSet::new(),
                    None,
                    layout_v1,
                )
                .is_none()
        );
        // Same snapshot revision without revalidate/reconnect is skipped.
        assert_eq!(
            tracker.prepare_inbound(&ws, true, true, 0, Some(1)),
            (false, false)
        );

        let next_layout = FormFactorWorkspaceLayout::Mobile(MobileLayoutSnapshot {
            tab_order: vec![file.clone()],
            drawer: DrawerLayoutSnapshot::default(),
            revision: 0,
        });
        let plan = tracker
            .plan_outbound(
                &ws,
                11,
                true,
                ClientFormFactor::Mobile,
                BTreeSet::from([file.clone()]),
                Some(file),
                next_layout.clone(),
            )
            .expect("expected outbound plan");
        assert_eq!(plan.mutations.len(), 2);
        assert!(matches!(
            &plan.mutations[0],
            WireSurfaceMutation::OpenTab { .. }
        ));
        assert!(matches!(
            &plan.mutations[1],
            WireSurfaceMutation::SetFocus { .. }
        ));
        assert_eq!(plan.save_layout, Some(next_layout));
    }
}
