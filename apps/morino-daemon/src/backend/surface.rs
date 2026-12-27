//! Daemon-authoritative multi-client workspace tabs, focus state, and
//! form-factor isolated layout and sidebar ordering service.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Duration,
};

use morino_api::{BackendId, ServiceId, SessionKey, WorkspaceKey, identity::PreparationToken};
use morino_domain::workspace::{
    ClientFormFactor, SurfaceStateDocument, SyncedTabKey, SyncedTabPayload, SyncedTerminalStatus,
    TerminalAgentKind, WorkspaceFileId, WorkspaceFocusState, WorkspaceId, WorkspaceTerminalId,
};
use morino_protocol::{OperationRequest, Outcome};
use morino_store::persistence::{
    BackendState, load_surface_state, save_surface_state_atomic, seed_surface_state,
};
use morino_sync::PoisonExt;
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    ids::WireBackendId,
    surface::{
        WireSurfaceMutateReply, WireSurfaceMutateRequest, WireSurfaceMutation, WireSurfaceSnapshot,
    },
};
use tokio::sync::Notify;

use crate::ipc::outcome;

const PERSIST_DEBOUNCE: Duration = Duration::from_millis(250);

struct SurfaceRuntime {
    doc: SurfaceStateDocument,
    dirty: bool,
    pending_close_tokens: HashMap<(ServiceId, u64, u64), SessionKey>,
    stopping: bool,
}

struct PersistSignal {
    mu: Mutex<bool>,
    cv: Condvar,
}

struct SurfaceInner {
    path: PathBuf,
    backend_id: BackendId,
    state: Mutex<SurfaceRuntime>,
    notify: Arc<Notify>,
    persist: PersistSignal,
}

/// Process-owned authority for all workspace open tabs, titles/states, focus
/// (`active_tab` + MRU), and form-factor isolated layout/sidebar ordering.
#[derive(Clone)]
pub(crate) struct SurfaceService(Arc<SurfaceInner>);

impl SurfaceService {
    pub(crate) fn open(
        path: PathBuf,
        backend_id: BackendId,
        seed_source: Option<&BackendState>,
    ) -> Self {
        let (doc, dirty) = match load_surface_state(&path, backend_id.as_str()) {
            Ok(Some(doc)) => (doc, false),
            Ok(None) | Err(_) => {
                let doc = seed_source.map_or_else(
                    || SurfaceStateDocument::new(backend_id.as_str().to_owned()),
                    seed_surface_state,
                );
                let has_tabs = doc.workspaces.values().any(|ws| !ws.tabs.is_empty());
                (doc, has_tabs)
            }
        };
        let inner = Arc::new(SurfaceInner {
            path,
            backend_id,
            state: Mutex::new(SurfaceRuntime {
                doc,
                dirty,
                pending_close_tokens: HashMap::new(),
                stopping: false,
            }),
            notify: Arc::new(Notify::new()),
            persist: PersistSignal {
                mu: Mutex::new(dirty),
                cv: Condvar::new(),
            },
        });
        let weak = Arc::downgrade(&inner);
        let _ = thread::Builder::new()
            .name("daemon-surface-persist".into())
            .spawn(move || {
                loop {
                    let Some(shared) = weak.upgrade() else { break };
                    let mut signaled = shared.persist.mu.lock_or_recover();
                    while !*signaled {
                        if shared.state.lock_or_recover().stopping {
                            return;
                        }
                        signaled = shared
                            .persist
                            .cv
                            .wait(signaled)
                            .unwrap_or_else(|e| e.into_inner());
                    }
                    *signaled = false;
                    drop(signaled);

                    // Coalesce rapid mutations for PERSIST_DEBOUNCE before atomic write.
                    thread::sleep(PERSIST_DEBOUNCE);
                    let to_write = {
                        let mut runtime = shared.state.lock_or_recover();
                        if runtime.stopping {
                            if runtime.dirty {
                                runtime.dirty = false;
                                Some(runtime.doc.clone())
                            } else {
                                None
                            }
                        } else if runtime.dirty {
                            runtime.dirty = false;
                            Some(runtime.doc.clone())
                        } else {
                            None
                        }
                    };
                    if let Some(doc) = to_write
                        && save_surface_state_atomic(&shared.path, &doc).is_err()
                    {
                        let mut runtime = shared.state.lock_or_recover();
                        runtime.dirty = true;
                    }
                    if shared.state.lock_or_recover().stopping {
                        break;
                    }
                }
            });
        Self(inner)
    }

    pub(crate) fn shutdown(&self) {
        let to_write = {
            let mut runtime = self.0.state.lock_or_recover();
            runtime.stopping = true;
            if runtime.dirty {
                runtime.dirty = false;
                Some(runtime.doc.clone())
            } else {
                None
            }
        };
        {
            let mut signaled = self.0.persist.mu.lock_or_recover();
            *signaled = true;
            self.0.persist.cv.notify_all();
        }
        if let Some(doc) = to_write {
            let _ = save_surface_state_atomic(&self.0.path, &doc);
        }
    }

    pub(crate) fn notifier(&self) -> Arc<Notify> {
        self.0.notify.clone()
    }

    pub(crate) fn snapshot(&self, form_factor: ClientFormFactor) -> WireSurfaceSnapshot {
        let runtime = self.0.state.lock_or_recover();
        WireSurfaceSnapshot {
            schema: WIRE_SCHEMA_VERSION,
            backend: WireBackendId::from_api(&self.0.backend_id),
            form_factor,
            revision: runtime.doc.revision,
            workspaces: runtime.doc.workspaces.clone(),
            bucket: runtime.doc.bucket(form_factor).clone(),
        }
    }

    fn commit(&self, runtime: &mut SurfaceRuntime) {
        runtime.doc.revision = runtime.doc.revision.saturating_add(1);
        runtime.dirty = true;
    }

    fn wake_observers_and_writer(&self) {
        self.0.notify.notify_waiters();
        let mut signaled = self.0.persist.mu.lock_or_recover();
        *signaled = true;
        self.0.persist.cv.notify_one();
    }

    fn validate_workspace(&self, workspace: &WorkspaceKey) -> Result<(), WireBackendError> {
        if workspace.backend != self.0.backend_id {
            return Err(WireBackendError::new(
                WireErrorCode::StaleService,
                "surface mutation names a different backend",
            ));
        }
        Ok(())
    }

    pub(crate) fn answer_mutate(&self, request: &OperationRequest) -> Outcome {
        let payload: WireSurfaceMutateRequest =
            match serde_json::from_value(request.arguments.clone()) {
                Ok(payload) => payload,
                Err(error) => {
                    return outcome::failed(WireBackendError::invalid(format!(
                        "surface mutate request: {error}"
                    )));
                }
            };
        if let Err(error) = morino_wire::check_schema(payload.schema) {
            return outcome::failed(error);
        }
        let mut changed = false;
        let reply_result: Result<(u64, Option<WorkspaceFocusState>), WireBackendError> = (|| {
            let mut runtime = self.0.state.lock_or_recover();
            match payload.mutation {
                WireSurfaceMutation::OpenTab {
                    workspace,
                    key,
                    title,
                    payload,
                    focus,
                    form_factor,
                } => {
                    let workspace = workspace.to_api()?;
                    self.validate_workspace(&workspace)?;
                    if matches!(
                        key,
                        SyncedTabKey::Session { .. } | SyncedTabKey::Terminal { .. }
                    ) {
                        return Err(WireBackendError::invalid(
                            "session and terminal tabs must use their authoritative domain commands",
                        ));
                    }
                    let reply_focus = if let Some(ff) = form_factor {
                        let ws_state = runtime
                            .doc
                            .workspaces
                            .entry(workspace.workspace.clone())
                            .or_default();
                        changed = ws_state
                            .open_tab(key.clone(), title, payload, false)
                            .map_err(WireBackendError::invalid)?;
                        changed |= runtime.doc.ensure_bucket_focus_on_open(
                            ff,
                            &workspace.workspace,
                            key,
                            focus,
                        );
                        runtime
                            .doc
                            .bucket(ff)
                            .workspace_focus
                            .get(&workspace.workspace)
                            .cloned()
                    } else {
                        let ws_state = runtime
                            .doc
                            .workspaces
                            .entry(workspace.workspace)
                            .or_default();
                        changed = ws_state
                            .open_tab(key, title, payload, focus)
                            .map_err(WireBackendError::invalid)?;
                        Some(ws_state.focus.clone())
                    };
                    if changed {
                        self.commit(&mut runtime);
                    }
                    Ok((runtime.doc.revision, reply_focus))
                }
                WireSurfaceMutation::CloseTab { workspace, key } => {
                    let workspace = workspace.to_api()?;
                    self.validate_workspace(&workspace)?;
                    if matches!(
                        key,
                        SyncedTabKey::Session { .. } | SyncedTabKey::Terminal { .. }
                    ) {
                        return Err(WireBackendError::invalid(
                            "session and terminal tabs must use their authoritative domain commands",
                        ));
                    }
                    let focus = if let Some(ws_state) =
                        runtime.doc.workspaces.get_mut(&workspace.workspace)
                    {
                        changed = ws_state.close_tab(&key);
                        let focus = Some(ws_state.focus.clone());
                        if changed {
                            runtime
                                .doc
                                .reconcile_bucket_focus_after_close(&workspace.workspace, &key);
                        }
                        focus
                    } else {
                        None
                    };
                    if changed {
                        self.commit(&mut runtime);
                    }
                    Ok((runtime.doc.revision, focus))
                }
                WireSurfaceMutation::UpdateTab {
                    workspace,
                    key,
                    title,
                    payload,
                } => {
                    let workspace = workspace.to_api()?;
                    self.validate_workspace(&workspace)?;
                    let focus = if let Some(ws_state) =
                        runtime.doc.workspaces.get_mut(&workspace.workspace)
                    {
                        changed = ws_state.update_tab(&key, title, payload);
                        Some(ws_state.focus.clone())
                    } else {
                        None
                    };
                    if changed {
                        self.commit(&mut runtime);
                    }
                    Ok((runtime.doc.revision, focus))
                }
                WireSurfaceMutation::SetFocus {
                    workspace,
                    form_factor,
                    active_tab,
                } => {
                    let workspace = workspace.to_api()?;
                    self.validate_workspace(&workspace)?;
                    let focus = if let Some(ff) = form_factor {
                        if active_tab.is_some()
                            && !runtime.doc.workspaces.contains_key(&workspace.workspace)
                        {
                            return Err(WireBackendError::new(
                                WireErrorCode::NotFound,
                                "cannot focus a tab in an unknown workspace",
                            ));
                        }
                        if active_tab.is_none()
                            && !runtime.doc.workspaces.contains_key(&workspace.workspace)
                        {
                            None
                        } else {
                            changed = runtime
                                .doc
                                .set_bucket_focus(ff, &workspace.workspace, active_tab)
                                .map_err(|msg| {
                                    WireBackendError::new(WireErrorCode::NotFound, msg)
                                })?;
                            runtime
                                .doc
                                .bucket(ff)
                                .workspace_focus
                                .get(&workspace.workspace)
                                .cloned()
                        }
                    } else if let Some(ws_state) =
                        runtime.doc.workspaces.get_mut(&workspace.workspace)
                    {
                        if active_tab.is_some() {
                            if !ws_state.set_focus(active_tab) {
                                return Err(WireBackendError::new(
                                    WireErrorCode::NotFound,
                                    "cannot focus a tab that is not open",
                                ));
                            }
                            changed = true;
                        } else if ws_state.focus.active_tab.is_some() {
                            ws_state.set_focus(None);
                            changed = true;
                        }
                        Some(ws_state.focus.clone())
                    } else if active_tab.is_some() {
                        return Err(WireBackendError::new(
                            WireErrorCode::NotFound,
                            "cannot focus a tab in an unknown workspace",
                        ));
                    } else {
                        None
                    };
                    if changed {
                        self.commit(&mut runtime);
                    }
                    Ok((runtime.doc.revision, focus))
                }
                WireSurfaceMutation::SaveLayout {
                    workspace,
                    form_factor,
                    mut layout,
                } => {
                    let workspace = workspace.to_api()?;
                    self.validate_workspace(&workspace)?;
                    if layout.form_factor() != form_factor {
                        return Err(WireBackendError::invalid(
                            "layout snapshot form factor does not match target bucket",
                        ));
                    }
                    // Strip references to closed tabs so layouts never confer existence.
                    let mut sanitized_doc =
                        SurfaceStateDocument::new(self.0.backend_id.as_str().to_owned());
                    if let Some(ws_state) = runtime.doc.workspaces.get(&workspace.workspace) {
                        sanitized_doc
                            .workspaces
                            .insert(workspace.workspace.clone(), ws_state.clone());
                    }
                    sanitized_doc
                        .bucket_mut(form_factor)
                        .workspace_layouts
                        .insert(workspace.workspace.clone(), layout);
                    sanitized_doc.sanitize();
                    layout = sanitized_doc
                        .bucket_mut(form_factor)
                        .workspace_layouts
                        .remove(&workspace.workspace)
                        .expect("sanitized layout");
                    let bucket = runtime.doc.bucket_mut(form_factor);
                    if bucket.workspace_layouts.get(&workspace.workspace) != Some(&layout) {
                        bucket
                            .workspace_layouts
                            .insert(workspace.workspace.clone(), layout);
                        changed = true;
                        self.commit(&mut runtime);
                    }
                    let focus = runtime
                        .doc
                        .bucket(form_factor)
                        .workspace_focus
                        .get(&workspace.workspace)
                        .cloned();
                    Ok((runtime.doc.revision, focus))
                }
                WireSurfaceMutation::SaveSidebarOrder {
                    form_factor,
                    sidebar,
                } => {
                    let bucket = runtime.doc.bucket_mut(form_factor);
                    if bucket.sidebar != sidebar {
                        bucket.sidebar = sidebar;
                        changed = true;
                        self.commit(&mut runtime);
                    }
                    Ok((runtime.doc.revision, None))
                }
            }
        })(
        );
        if changed {
            self.wake_observers_and_writer();
        }
        match reply_result {
            Ok((revision, focus)) => outcome::completed(&WireSurfaceMutateReply {
                schema: WIRE_SCHEMA_VERSION,
                revision,
                focus,
            }),
            Err(error) => outcome::failed(error),
        }
    }

    pub(crate) fn on_session_opened(&self, key: &SessionKey, title: Option<String>, focus: bool) {
        let changed = {
            let mut runtime = self.0.state.lock_or_recover();
            let ws_state = runtime
                .doc
                .workspaces
                .entry(key.workspace.workspace.clone())
                .or_default();
            let tab_key = SyncedTabKey::Session {
                session: key.session.clone(),
            };
            let title = title.unwrap_or_else(|| {
                ws_state
                    .tab(&tab_key)
                    .map(|record| record.title.clone())
                    .unwrap_or_default()
            });
            let ok = ws_state
                .open_tab(tab_key, title, SyncedTabPayload::Session, focus)
                .unwrap_or(false);
            if ok {
                self.commit(&mut runtime);
            }
            ok
        };
        if changed {
            self.wake_observers_and_writer();
        }
    }

    pub(crate) fn on_session_close_prepared(&self, token: PreparationToken, key: SessionKey) {
        let mut runtime = self.0.state.lock_or_recover();
        runtime
            .pending_close_tokens
            .insert((token.service, token.sequence, token.revision), key);
    }

    pub(crate) fn on_session_close_cancelled(&self, token: &PreparationToken) {
        let mut runtime = self.0.state.lock_or_recover();
        runtime.pending_close_tokens.remove(&(
            token.service.clone(),
            token.sequence,
            token.revision,
        ));
    }

    pub(crate) fn on_session_closed_by_token(&self, token: &PreparationToken) {
        let key = {
            let mut runtime = self.0.state.lock_or_recover();
            runtime.pending_close_tokens.remove(&(
                token.service.clone(),
                token.sequence,
                token.revision,
            ))
        };
        if let Some(key) = key {
            self.on_session_closed(&key);
        }
    }

    pub(crate) fn on_session_closed(&self, key: &SessionKey) {
        let changed = {
            let mut runtime = self.0.state.lock_or_recover();
            let Some(ws_state) = runtime.doc.workspaces.get_mut(&key.workspace.workspace) else {
                return;
            };
            let tab_key = SyncedTabKey::Session {
                session: key.session.clone(),
            };
            let ok = ws_state.close_tab(&tab_key);
            if ok {
                runtime
                    .doc
                    .reconcile_bucket_focus_after_close(&key.workspace.workspace, &tab_key);
                self.commit(&mut runtime);
            }
            ok
        };
        if changed {
            self.wake_observers_and_writer();
        }
    }

    pub(crate) fn on_session_renamed(&self, key: &SessionKey, title: String) {
        let changed = {
            let mut runtime = self.0.state.lock_or_recover();
            let Some(ws_state) = runtime.doc.workspaces.get_mut(&key.workspace.workspace) else {
                return;
            };
            let ok = ws_state.update_tab(
                &SyncedTabKey::Session {
                    session: key.session.clone(),
                },
                Some(title),
                None,
            );
            if ok {
                self.commit(&mut runtime);
            }
            ok
        };
        if changed {
            self.wake_observers_and_writer();
        }
    }

    pub(crate) fn on_terminal_opened(
        &self,
        workspace: &WorkspaceKey,
        id: WorkspaceTerminalId,
        agent_kind: Option<TerminalAgentKind>,
    ) {
        let changed = {
            let mut runtime = self.0.state.lock_or_recover();
            let ws_state = runtime
                .doc
                .workspaces
                .entry(workspace.workspace.clone())
                .or_default();
            let key = SyncedTabKey::Terminal { terminal: id };
            let osc_title = ws_state.tab(&key).and_then(|record| match &record.payload {
                SyncedTabPayload::Terminal { osc_title, .. } => osc_title.clone(),
                _ => None,
            });
            let title = osc_title.clone().unwrap_or_default();
            let payload = SyncedTabPayload::Terminal {
                osc_title,
                agent_kind,
                status: SyncedTerminalStatus::Running,
            };
            let ok = ws_state
                .open_tab(key, title, payload, true)
                .unwrap_or(false);
            if ok {
                self.commit(&mut runtime);
            }
            ok
        };
        if changed {
            self.wake_observers_and_writer();
        }
    }

    pub(crate) fn on_terminal_closed(&self, workspace: &WorkspaceKey, id: &WorkspaceTerminalId) {
        let changed = {
            let mut runtime = self.0.state.lock_or_recover();
            let Some(ws_state) = runtime.doc.workspaces.get_mut(&workspace.workspace) else {
                return;
            };
            let tab_key = SyncedTabKey::Terminal {
                terminal: id.clone(),
            };
            let ok = ws_state.close_tab(&tab_key);
            if ok {
                runtime
                    .doc
                    .reconcile_bucket_focus_after_close(&workspace.workspace, &tab_key);
                self.commit(&mut runtime);
            }
            ok
        };
        if changed {
            self.wake_observers_and_writer();
        }
    }

    pub(crate) fn on_terminal_exited(
        &self,
        workspace: &WorkspaceKey,
        id: &WorkspaceTerminalId,
        status: SyncedTerminalStatus,
    ) {
        let changed = {
            let mut runtime = self.0.state.lock_or_recover();
            let Some(ws_state) = runtime.doc.workspaces.get_mut(&workspace.workspace) else {
                return;
            };
            let key = SyncedTabKey::Terminal {
                terminal: id.clone(),
            };
            let Some(record) = ws_state.tab(&key) else {
                return;
            };
            let SyncedTabPayload::Terminal {
                osc_title,
                agent_kind,
                ..
            } = &record.payload
            else {
                return;
            };
            let next_payload = SyncedTabPayload::Terminal {
                osc_title: osc_title.clone(),
                agent_kind: *agent_kind,
                status,
            };
            let ok = ws_state.update_tab(&key, None, Some(next_payload));
            if ok {
                self.commit(&mut runtime);
            }
            ok
        };
        if changed {
            self.wake_observers_and_writer();
        }
    }

    pub(crate) fn on_terminal_title(
        &self,
        workspace: &WorkspaceKey,
        id: &WorkspaceTerminalId,
        title: String,
    ) {
        let changed = {
            let mut runtime = self.0.state.lock_or_recover();
            let Some(ws_state) = runtime.doc.workspaces.get_mut(&workspace.workspace) else {
                return;
            };
            let key = SyncedTabKey::Terminal {
                terminal: id.clone(),
            };
            let Some(record) = ws_state.tab(&key) else {
                return;
            };
            let SyncedTabPayload::Terminal {
                agent_kind, status, ..
            } = &record.payload
            else {
                return;
            };
            let next_payload = SyncedTabPayload::Terminal {
                osc_title: (!title.is_empty()).then(|| title.clone()),
                agent_kind: *agent_kind,
                status: status.clone(),
            };
            let ok = ws_state.update_tab(&key, Some(title), Some(next_payload));
            if ok {
                self.commit(&mut runtime);
            }
            ok
        };
        if changed {
            self.wake_observers_and_writer();
        }
    }

    pub(crate) fn on_file_renamed(
        &self,
        workspace: &WorkspaceKey,
        old_id: &WorkspaceFileId,
        new_id: &WorkspaceFileId,
    ) {
        let changed = {
            let mut runtime = self.0.state.lock_or_recover();
            let old_key = SyncedTabKey::File {
                file: old_id.clone(),
            };
            let new_key = SyncedTabKey::File {
                file: new_id.clone(),
            };
            let Some(ws_state) = runtime.doc.workspaces.get_mut(&workspace.workspace) else {
                return;
            };
            let Some(record) = ws_state.tabs.iter_mut().find(|entry| entry.key == old_key) else {
                return;
            };
            let relative_path = new_id.to_string();
            let display_name = new_id
                .as_path()
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| relative_path.clone());
            record.key = new_key.clone();
            record.title = display_name.clone();
            record.payload = SyncedTabPayload::File {
                relative_path,
                display_name,
                deleted: false,
            };
            if ws_state.focus.active_tab.as_ref() == Some(&old_key) {
                ws_state.focus.active_tab = Some(new_key.clone());
                ws_state.focus.focus_seq = ws_state.focus.focus_seq.saturating_add(1);
            }
            ws_state.revision = ws_state.revision.saturating_add(1);
            ws_state.enforce_invariants();
            let doc = &mut runtime.doc;
            doc.replace_bucket_focus_tab_key(&workspace.workspace, &old_key, &new_key);
            for bucket in [&mut doc.desktop, &mut doc.mobile] {
                if let Some(layout) = bucket.workspace_layouts.get_mut(&workspace.workspace) {
                    layout.replace_tab_key(&old_key, &new_key);
                }
            }
            self.commit(&mut runtime);
            true
        };
        if changed {
            self.wake_observers_and_writer();
        }
    }

    pub(crate) fn on_file_deleted(&self, workspace: &WorkspaceKey, id: &WorkspaceFileId) {
        let changed = {
            let mut runtime = self.0.state.lock_or_recover();
            let Some(ws_state) = runtime.doc.workspaces.get_mut(&workspace.workspace) else {
                return;
            };
            let key = SyncedTabKey::File { file: id.clone() };
            let Some(record) = ws_state.tab(&key) else {
                return;
            };
            let SyncedTabPayload::File {
                relative_path,
                display_name,
                ..
            } = &record.payload
            else {
                return;
            };
            let ok = ws_state.update_tab(
                &key,
                None,
                Some(SyncedTabPayload::File {
                    relative_path: relative_path.clone(),
                    display_name: display_name.clone(),
                    deleted: true,
                }),
            );
            if ok {
                self.commit(&mut runtime);
            }
            ok
        };
        if changed {
            self.wake_observers_and_writer();
        }
    }

    pub(crate) fn on_workspace_removed(&self, workspace: &WorkspaceId) {
        let changed = {
            let mut runtime = self.0.state.lock_or_recover();
            let ok = runtime.doc.prune_workspace(workspace);
            if ok {
                self.commit(&mut runtime);
            }
            ok
        };
        if changed {
            self.wake_observers_and_writer();
        }
    }

    pub(crate) fn reconcile<FW, FT>(&self, keep_workspace: FW, keep_tab: FT) -> usize
    where
        FW: FnMut(&WorkspaceId) -> bool,
        FT: FnMut(&WorkspaceId, &morino_domain::workspace::SyncedTabRecord) -> bool,
    {
        let pruned = {
            let mut runtime = self.0.state.lock_or_recover();
            let pruned = runtime.doc.reconcile(keep_workspace, keep_tab);
            if pruned > 0 {
                self.commit(&mut runtime);
            }
            pruned
        };
        if pruned > 0 {
            self.wake_observers_and_writer();
        }
        pruned
    }
}

#[cfg(test)]
mod tests {
    use morino_domain::{
        SessionId,
        workspace::{FormFactorWorkspaceLayout, MobileLayoutSnapshot, SidebarOrderState},
    };
    use morino_protocol::{Epoch, OperationName, RequestId};
    use morino_store::persistence::surface_state_path;
    use morino_wire::{ids::WireWorkspaceKey, surface::OPERATION_SURFACE_MUTATE};

    use super::*;

    fn req(mutation: WireSurfaceMutation) -> OperationRequest {
        OperationRequest {
            id: RequestId::new("surface-test", Epoch(1), 1),
            name: OperationName::new(OPERATION_SURFACE_MUTATE).expect("valid operation name"),
            arguments: serde_json::to_value(WireSurfaceMutateRequest {
                schema: WIRE_SCHEMA_VERSION,
                mutation,
            })
            .unwrap(),
        }
    }

    #[test]
    fn mutate_isolates_buckets_rejects_session_terminal_bypass_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = surface_state_path(dir.path());
        let backend_id = BackendId::parse("surface-test").unwrap();
        let workspace = WorkspaceKey {
            backend: backend_id.clone(),
            workspace: WorkspaceId::new(),
        };
        let service = SurfaceService::open(path.clone(), backend_id.clone(), None);

        // Session and Terminal cannot be opened/closed via surface.mutate.v1.
        let bypass = service.answer_mutate(&req(WireSurfaceMutation::OpenTab {
            workspace: WireWorkspaceKey::from(&workspace),
            key: SyncedTabKey::Session {
                session: SessionId::new("s1"),
            },
            title: "Bypass".into(),
            payload: SyncedTabPayload::Session,
            focus: true,
            form_factor: Some(ClientFormFactor::Desktop),
        }));
        assert!(matches!(bypass, Outcome::Failed { .. }));

        // Open Git, File, and Terminal via authoritative paths.
        assert!(matches!(
            service.answer_mutate(&req(WireSurfaceMutation::OpenTab {
                workspace: WireWorkspaceKey::from(&workspace),
                key: SyncedTabKey::Git,
                title: "Git".into(),
                payload: SyncedTabPayload::Git,
                focus: true,
                form_factor: Some(ClientFormFactor::Desktop),
            })),
            Outcome::Completed { .. }
        ));
        let old_file = WorkspaceFileId::new("src/old.rs").unwrap();
        let new_file = WorkspaceFileId::new("src/new.rs").unwrap();
        assert!(matches!(
            service.answer_mutate(&req(WireSurfaceMutation::OpenTab {
                workspace: WireWorkspaceKey::from(&workspace),
                key: SyncedTabKey::File {
                    file: old_file.clone()
                },
                title: "old.rs".into(),
                payload: SyncedTabPayload::File {
                    relative_path: "src/old.rs".into(),
                    display_name: "old.rs".into(),
                    deleted: false,
                },
                focus: false,
                form_factor: Some(ClientFormFactor::Desktop),
            })),
            Outcome::Completed { .. }
        ));
        let term_id = WorkspaceTerminalId::new();
        service.on_terminal_opened(&workspace, term_id.clone(), None);
        service.on_terminal_title(&workspace, &term_id, "vim".into());
        service.on_terminal_title(&workspace, &term_id, String::new());
        let cleared = service
            .0
            .state
            .lock_or_recover()
            .doc
            .workspaces
            .get(&workspace.workspace)
            .and_then(|ws| {
                ws.tab(&SyncedTabKey::Terminal {
                    terminal: term_id.clone(),
                })
            })
            .and_then(|record| match &record.payload {
                SyncedTabPayload::Terminal { osc_title, .. } => Some(osc_title.clone()),
                _ => None,
            });
        assert_eq!(cleared, Some(None));
        service.on_terminal_title(&workspace, &term_id, "vim".into());
        service.on_terminal_exited(
            &workspace,
            &term_id,
            SyncedTerminalStatus::Exited { code: 0 },
        );
        service.on_file_renamed(&workspace, &old_file, &new_file);
        service.on_file_deleted(&workspace, &new_file);

        // Save mobile layout; desktop bucket must remain untouched.
        assert!(matches!(
            service.answer_mutate(&req(WireSurfaceMutation::SaveLayout {
                workspace: WireWorkspaceKey::from(&workspace),
                form_factor: ClientFormFactor::Mobile,
                layout: FormFactorWorkspaceLayout::Mobile(MobileLayoutSnapshot {
                    tab_order: vec![SyncedTabKey::Git],
                    drawer: Default::default(),
                    revision: 1,
                }),
            })),
            Outcome::Completed { .. }
        ));
        assert!(matches!(
            service.answer_mutate(&req(WireSurfaceMutation::SaveSidebarOrder {
                form_factor: ClientFormFactor::Mobile,
                sidebar: SidebarOrderState {
                    project_order: Vec::new(),
                    workspace_order: Default::default(),
                    revision: 2,
                },
            })),
            Outcome::Completed { .. }
        ));
        let desktop = service.snapshot(ClientFormFactor::Desktop);
        let mobile = service.snapshot(ClientFormFactor::Mobile);
        assert!(desktop.bucket.workspace_layouts.is_empty());
        assert_eq!(desktop.bucket.sidebar.revision, 0);
        assert_eq!(mobile.bucket.workspace_layouts.len(), 1);
        assert_eq!(mobile.bucket.sidebar.revision, 2);

        let ws_tabs = desktop.workspaces.get(&workspace.workspace).unwrap();
        assert_eq!(
            ws_tabs
                .tab(&SyncedTabKey::Terminal { terminal: term_id })
                .unwrap()
                .title,
            "vim"
        );
        let file_tab = ws_tabs.tab(&SyncedTabKey::File { file: new_file }).unwrap();
        assert!(matches!(
            &file_tab.payload,
            SyncedTabPayload::File { deleted: true, display_name, .. } if display_name == "new.rs"
        ));

        service.shutdown();
        let reloaded = SurfaceService::open(path, backend_id, None);
        assert_eq!(
            reloaded
                .snapshot(ClientFormFactor::Mobile)
                .bucket
                .sidebar
                .revision,
            2
        );
        reloaded.on_workspace_removed(&workspace.workspace);
        assert!(
            reloaded
                .snapshot(ClientFormFactor::Mobile)
                .workspaces
                .is_empty()
        );
        reloaded.shutdown();
    }

    #[test]
    fn set_focus_and_open_tab_isolate_desktop_and_mobile_focus() {
        let dir = tempfile::tempdir().unwrap();
        let path = surface_state_path(dir.path());
        let backend_id = BackendId::parse("focus-iso").unwrap();
        let workspace = WorkspaceKey {
            backend: backend_id.clone(),
            workspace: WorkspaceId::new(),
        };
        let service = SurfaceService::open(path, backend_id, None);
        let file_key = SyncedTabKey::File {
            file: WorkspaceFileId::new("a.rs").unwrap(),
        };

        // Desktop opens Git focused; mobile focus stays unset.
        assert!(matches!(
            service.answer_mutate(&req(WireSurfaceMutation::OpenTab {
                workspace: WireWorkspaceKey::from(&workspace),
                key: SyncedTabKey::Git,
                title: "Git".into(),
                payload: SyncedTabPayload::Git,
                focus: true,
                form_factor: Some(ClientFormFactor::Desktop),
            })),
            Outcome::Completed { .. }
        ));
        assert_eq!(
            service
                .snapshot(ClientFormFactor::Desktop)
                .bucket
                .workspace_focus
                .get(&workspace.workspace)
                .and_then(|f| f.active_tab.as_ref()),
            Some(&SyncedTabKey::Git)
        );
        assert!(
            service
                .snapshot(ClientFormFactor::Mobile)
                .bucket
                .workspace_focus
                .is_empty()
        );

        // Mobile opens a.rs focused; desktop stays on Git.
        assert!(matches!(
            service.answer_mutate(&req(WireSurfaceMutation::OpenTab {
                workspace: WireWorkspaceKey::from(&workspace),
                key: file_key.clone(),
                title: "a.rs".into(),
                payload: SyncedTabPayload::File {
                    relative_path: "a.rs".into(),
                    display_name: "a.rs".into(),
                    deleted: false,
                },
                focus: true,
                form_factor: Some(ClientFormFactor::Mobile),
            })),
            Outcome::Completed { .. }
        ));
        assert_eq!(
            service
                .snapshot(ClientFormFactor::Desktop)
                .bucket
                .workspace_focus[&workspace.workspace]
                .active_tab,
            Some(SyncedTabKey::Git)
        );
        assert_eq!(
            service
                .snapshot(ClientFormFactor::Mobile)
                .bucket
                .workspace_focus[&workspace.workspace]
                .active_tab,
            Some(file_key.clone())
        );

        // Mobile explicitly focuses Git -> desktop unaffected; desktop sets focus -> mobile unaffected.
        assert!(matches!(
            service.answer_mutate(&req(WireSurfaceMutation::SetFocus {
                workspace: WireWorkspaceKey::from(&workspace),
                form_factor: Some(ClientFormFactor::Desktop),
                active_tab: Some(file_key.clone()),
            })),
            Outcome::Completed { .. }
        ));
        assert_eq!(
            service
                .snapshot(ClientFormFactor::Desktop)
                .bucket
                .workspace_focus[&workspace.workspace]
                .active_tab,
            Some(file_key.clone())
        );
        assert_eq!(
            service
                .snapshot(ClientFormFactor::Mobile)
                .bucket
                .workspace_focus[&workspace.workspace]
                .active_tab,
            Some(file_key)
        );
        assert!(matches!(
            service.answer_mutate(&req(WireSurfaceMutation::SetFocus {
                workspace: WireWorkspaceKey::from(&workspace),
                form_factor: Some(ClientFormFactor::Mobile),
                active_tab: Some(SyncedTabKey::Git),
            })),
            Outcome::Completed { .. }
        ));
        assert_eq!(
            service
                .snapshot(ClientFormFactor::Desktop)
                .bucket
                .workspace_focus[&workspace.workspace]
                .active_tab
                .as_ref(),
            Some(&SyncedTabKey::File {
                file: WorkspaceFileId::new("a.rs").unwrap(),
            })
        );
        assert_eq!(
            service
                .snapshot(ClientFormFactor::Mobile)
                .bucket
                .workspace_focus[&workspace.workspace]
                .active_tab,
            Some(SyncedTabKey::Git)
        );

        service.shutdown();
    }

    #[test]
    fn reconcile_prunes_stale_entries_bumps_revision_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = surface_state_path(dir.path());
        let backend_id = BackendId::parse("local-b1").unwrap();
        let ws = WorkspaceKey {
            backend: backend_id.clone(),
            workspace: WorkspaceId::new(),
        };
        let live_term = WorkspaceTerminalId::new();
        let stale_term = WorkspaceTerminalId::new();
        let service = SurfaceService::open(path.clone(), backend_id.clone(), None);
        service.on_terminal_opened(&ws, live_term.clone(), None);
        service.on_terminal_opened(&ws, stale_term.clone(), None);
        let rev_before = service.snapshot(ClientFormFactor::Desktop).revision;

        let pruned = service.reconcile(
            |id| id == &ws.workspace,
            |_, record| match &record.key {
                SyncedTabKey::Terminal { terminal } => terminal == &live_term,
                _ => true,
            },
        );
        assert_eq!(pruned, 1);
        let snap = service.snapshot(ClientFormFactor::Desktop);
        assert!(snap.revision > rev_before);
        let tabs = &snap.workspaces[&ws.workspace].tabs;
        assert_eq!(tabs.len(), 1);
        assert_eq!(
            tabs[0].key,
            SyncedTabKey::Terminal {
                terminal: live_term
            }
        );

        let rev_after = snap.revision;
        assert_eq!(service.reconcile(|id| id == &ws.workspace, |_, _| true), 0);
        assert_eq!(
            service.snapshot(ClientFormFactor::Desktop).revision,
            rev_after
        );
        service.shutdown();

        let reloaded = load_surface_state(&path, backend_id.as_str())
            .unwrap()
            .expect("persisted doc");
        assert_eq!(reloaded.workspaces[&ws.workspace].tabs.len(), 1);
    }
}
