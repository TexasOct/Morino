//! Window-scoped session host projection, lifecycle custody, close admission, and first-send state.

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    rc::Rc,
    time::{Duration, Instant},
};

use nsh_core::{
    element::reactive::{Owner, computed},
    prelude::{Memo, Signal, SignalEquals, batch, cleanup, signal, signal_with},
};
use octarium_api::{ServiceId, SessionKey, WorkspaceKey};

mod actions;
pub mod agent_selection;
mod dock;
pub mod draft;
pub mod first_prompt;
mod first_send;
mod first_workspace;
mod hosts;
pub mod identity;
pub mod kind;
mod placement;
mod reclaim;
pub mod tab;

pub use crate::plugin::window as sessions_window;
pub use actions::{
    CreationStatus, create_session, dispatch_created_sessions, navigate_messages,
    reconcile_selection, request_history,
};
pub use dock::{SessionDock, retained_composers};
pub use first_send::{FollowCreation, ReleasedCreation};
pub use first_workspace::{FirstWorkspaceApi, WorkspaceOpening};
pub use hosts::ComposerHostContext;
use octarium_domain::workspace::SessionTabLabels;
use octarium_ui_message::view::SendFlightHost;
use octarium_ui_window::placement::{Placements, ResourcePlacementId};
use octarium_ui_window::plugin::{ResourceId, TabItem};
use octarium_ui_window::window::close::{CloseHandle, ClosePromptItem};
pub use placement::{
    CommitSessionPlacement, ComposerPlacement, DestinationAvailable, EnsureComposer,
    ReplacementAdmitted, RequestSessionFocus, SelectedSessionLeaf, SessionPublication,
    SessionTransition, SourceAvailable,
};
pub use reclaim::ComposerReclaim;

use crate::{
    composer::{
        port::SessionPort,
        state::{Composer, ComposerModel, ComposerSequencer},
    },
    controller::{
        closing::{CloseIntent, ClosedSession},
        creation::FirstPromptReceipt,
    },
    reading::row::SessionRow,
    runtime::SessionsHandle,
    window::first_prompt::{Handoff, workspace::Creation as WorkspaceCreation},
    window::identity::SessionIdentity,
    window::tab::{CloseSnapshot, close_summary},
};

pub const HOST_SOFT_LIMIT: usize = 8;
pub const FIRST_SEND_DOCK_TIME: Duration = Duration::from_millis(240);

/// Window-scoped Sessions state owned by the Sessions plugin.
///
/// The store and every signal here are created under the window's owner, so
/// the window releases them with the plugin instead of looking them up in a
/// global table.
#[derive(Clone)]
pub struct SessionsWindowState {
    /// The session projection the window renders.
    pub store: Signal<crate::store::SessionsStore>,
    pub port: Rc<RefCell<Option<Rc<dyn SessionPort>>>>,
    pub hosts: Signal<Vec<SessionComposerHost>>,
    pub instances: Signal<Vec<SessionInstance>>,
    // Cleanup must not read signals: NSH may dispose their owner first.
    pub host_custody: Rc<RefCell<Vec<SessionComposerHost>>>,
    /// Last observed display-only labels for the active workspace's layout.
    pub saved_session_tab_labels: Signal<Option<(WorkspaceKey, Rc<SessionTabLabels>)>>,
    /// Composer-to-transcript send feedback. Window-owned so every retained
    /// reading row observes the same signal across commits.
    pub send_flight: SendFlightHost,
    /// One send observer per retained reading, registered by its first commit.
    pub flight_observed: Rc<RefCell<HashSet<SessionKey>>>,
    pub workspace_creation: Signal<Option<WorkspaceCreation>>,
    pub first_send: Signal<Option<FirstSend>>,
    pub sequencer: ComposerSequencer,
}

impl SessionsWindowState {
    /// Build under a plugin install owner.
    pub fn new_in(owner: &Owner, handle: Option<&SessionsHandle>) -> Self {
        owner.run(|| Self::new(handle))
    }

    /// Build from the runtime handle this window drives.
    ///
    /// The window owns the connection, so it hands over the handle; turning its
    /// mailbox into the composer's port is this crate's adapter.
    pub fn new(handle: Option<&SessionsHandle>) -> Self {
        Self::with_port(
            handle.map(|sessions| Rc::new(sessions.mailbox().clone()) as Rc<dyn SessionPort>),
        )
    }

    /// Build around an already-admitted port, for fixtures and scripted peers.
    pub fn with_port(port: Option<Rc<dyn SessionPort>>) -> Self {
        Self {
            store: signal(crate::store::SessionsStore::default()),
            port: Rc::new(RefCell::new(port)),
            hosts: signal(Vec::new()),
            instances: signal(Vec::new()),
            host_custody: Rc::default(),
            saved_session_tab_labels: signal(None),
            send_flight: SendFlightHost {
                expecting_fresh_user: signal(false),
            },
            flight_observed: Rc::default(),
            workspace_creation: signal_with(None, SignalEquals::Never),
            first_send: signal_with(None, SignalEquals::Never),
            sequencer: ComposerSequencer::default(),
        }
    }

    pub fn port(&self) -> Option<Rc<dyn SessionPort>> {
        self.port.borrow().clone()
    }

    pub fn set_port(&self, port: Option<Rc<dyn SessionPort>>) {
        *self.port.borrow_mut() = port;
    }

    /// Whether an active session composer IME composition blocks window navigation.
    pub fn blocks_navigation(&self) -> bool {
        self.hosts
            .with(|hosts| hosts.iter().any(|host| host.composer.composing().get()))
    }

    /// Retain the latest label map across row-less publications before the checkpoint writes to disk.
    pub fn remember_tab_labels(&self, workspace: &WorkspaceKey, labels: &SessionTabLabels) {
        let unchanged = self.saved_session_tab_labels.with_untracked(|saved| {
            saved
                .as_ref()
                .is_some_and(|(scope, previous)| scope == workspace && previous.as_ref() == labels)
        });
        if !unchanged {
            self.saved_session_tab_labels
                .set(Some((workspace.clone(), Rc::new(labels.clone()))));
        }
    }

    /// The retained saved labels for `workspace`, when the window still holds them.
    pub fn saved_tab_labels(&self, workspace: &WorkspaceKey) -> Option<Rc<SessionTabLabels>> {
        self.saved_session_tab_labels.with_untracked(|saved| {
            saved
                .as_ref()
                .filter(|(scope, _)| scope == workspace)
                .map(|(_, labels)| labels.clone())
        })
    }
}

/// Revision/generation are receipt fences, not native-host identity.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HostId {
    pub key: SessionKey,
    pub incarnation: Option<u64>,
}

#[derive(Clone, PartialEq)]
pub struct HostModel {
    request: u64,
    connected: bool,
    pub selected: Option<WorkspaceKey>,
    service: Option<ServiceId>,
    permission_submission: u64,
    pub error: Option<String>,
    pub sessions: Vec<SessionRow>,
}

impl HostModel {
    #[allow(clippy::too_many_arguments)]
    pub fn project(
        request: u64,
        connected: bool,
        selected: Option<&WorkspaceKey>,
        service: Option<&ServiceId>,
        permission_submission: u64,
        error: Option<&str>,
        sessions: &[SessionRow],
        id: &HostId,
        retired: bool,
    ) -> Self {
        let in_scope = !retired && selected == Some(&id.key.workspace);
        Self {
            request,
            connected,
            selected: selected.cloned(),
            service: service.cloned(),
            permission_submission,
            error: error.map(str::to_owned),
            // Filter while borrowing: unrelated rows, files, Git and registry
            // payloads are never cloned or retained by this host.
            sessions: sessions
                .iter()
                .filter(|row| in_scope && row.key == id.key && row.incarnation == id.incarnation)
                .cloned()
                .collect(),
        }
    }
}

impl ComposerModel for HostModel {
    fn request(&self) -> u64 {
        self.request
    }

    fn connected(&self) -> bool {
        self.connected
    }

    fn workspace(&self) -> Option<&WorkspaceKey> {
        self.selected.as_ref()
    }

    fn service(&self) -> Option<&ServiceId> {
        self.service.as_ref()
    }

    fn sessions(&self) -> &[SessionRow] {
        &self.sessions
    }

    fn permission_submission(&self) -> u64 {
        self.permission_submission
    }

    fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }
}

#[derive(Clone)]
pub struct SessionComposerHost {
    pub id: HostId,
    pub composer: Composer<HostModel>,
    pub model: Signal<HostModel>,
    pub owner: Owner,
    alive: Rc<Cell<bool>>,
    mounted: Rc<Cell<bool>>,
    pub retired: Signal<bool>,
    last_used: Rc<Cell<u64>>,
}

impl PartialEq for SessionComposerHost {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl SessionComposerHost {
    pub fn new(
        id: HostId,
        composer: Composer<HostModel>,
        model: Signal<HostModel>,
        owner: Owner,
        alive: Rc<Cell<bool>>,
        retired: Signal<bool>,
        last_used: Rc<Cell<u64>>,
    ) -> Self {
        Self {
            id,
            composer,
            model,
            owner,
            alive,
            mounted: Rc::new(Cell::new(false)),
            retired,
            last_used,
        }
    }

    pub fn live(&self) -> bool {
        self.alive.get() && self.owner.is_live()
    }

    pub fn is_mounted(&self) -> bool {
        self.mounted.get()
    }

    pub fn last_used(&self) -> u64 {
        self.last_used.get()
    }

    pub fn touch(&self, recency: u64) {
        self.last_used.set(recency);
    }

    pub fn deactivate(&self) {
        self.alive.set(false);
    }

    /// The keyed row is the native parent's lifetime boundary. Dispose reactive
    /// custody only after that row's callbacks have been disconnected.
    pub fn mount(&self) {
        assert!(!self.mounted.replace(true), "session host mounted twice");
        let host = self.clone();
        cleanup(move || {
            host.mounted.set(false);
            host.dispose();
        });
    }

    pub fn dispose(&self) {
        self.alive.set(false);
        self.owner.dispose();
    }
}

/// Logical tab ownership independent of native composer mount lifetime.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionInstance {
    pub key: SessionKey,
}

impl SessionInstance {
    pub fn hosts(&self, hosts: Signal<Vec<SessionComposerHost>>) -> Memo<Vec<SessionComposerHost>> {
        let key = self.key.clone();
        computed(move || {
            hosts.with(|all| {
                all.iter()
                    .filter(|host| host.id.key == key)
                    .cloned()
                    .collect()
            })
        })
    }

    pub fn collect(
        instances: Signal<Vec<SessionInstance>>,
        hosts: Signal<Vec<SessionComposerHost>>,
        placements: Signal<Placements>,
    ) {
        let keep = |instance: &SessionInstance| {
            hosts.with_untracked(|all| all.iter().any(|h| h.id.key == instance.key))
                || placements.with_untracked(|p| {
                    p.destinations.iter().any(|((w, _), tabs)| {
                        w == &instance.key.workspace
                            && tabs.items.contains(&identity::item(&instance.key))
                    })
                })
        };
        if instances.with_untracked(|all| all.iter().any(|i| !keep(i))) {
            batch(|| instances.update(|all| all.retain(keep)));
        }
    }
}

#[derive(Clone)]
pub struct FirstSend {
    pub prompt: Handoff,
    pub dock_started_at: Option<Instant>,
    pub dock_progress: f32,
}

impl FirstSend {
    pub fn new(receipt: FirstPromptReceipt, animate_dock: bool, now: Instant) -> Self {
        Self {
            prompt: Handoff::new(receipt),
            dock_started_at: animate_dock.then_some(now),
            dock_progress: if animate_dock { 0.0 } else { 1.0 },
        }
    }

    pub fn dock_progress_for(dock_started_at: Option<Instant>, now: Instant) -> (f32, bool) {
        let progress = dock_started_at.map_or(1.0, |at| {
            let linear = now.saturating_duration_since(at).as_secs_f32()
                / FIRST_SEND_DOCK_TIME.as_secs_f32();
            1.0 - (1.0 - linear.clamp(0.0, 1.0)).powi(3)
        });
        (progress, progress == 1.0)
    }
}

pub fn closed_session(resource: &ResourceId) -> Option<ClosedSession> {
    let SessionIdentity {
        key,
        incarnation,
        generation,
        authority_request,
        service,
        ..
    } = identity::decode_resource(resource)?;
    Some(ClosedSession {
        key,
        incarnation,
        generation,
        request: authority_request,
        service,
    })
}

pub fn confirms_session_close(
    resource: &ResourceId,
    request: u64,
    service: Option<&ServiceId>,
    sessions: &[SessionRow],
) -> bool {
    let Some(identity) = identity::decode_resource(resource) else {
        return false;
    };
    closed_session(resource)
        .is_some_and(|session| session.confirms(identity.revision, request, service, sessions))
}

pub fn should_retire_session_host(
    resource: &ResourcePlacementId,
    placements: &Placements,
) -> Option<ClosedSession> {
    let session = closed_session(&resource.resource)?;
    let retire = session.retires_host(placements.resources.keys().filter_map(|known| {
        if known.workspace != resource.workspace {
            return None;
        }
        let identity = identity::decode_resource(&known.resource)?;
        Some((
            identity.key,
            identity.incarnation,
            placement::same_close_owner(known, resource),
        ))
    }));
    retire.then_some(session)
}

pub fn admit_session_close(
    sessions: &SessionsHandle,
    workspace: &WorkspaceKey,
    resource: &ResourceId,
) -> Result<Option<CloseHandle>, String> {
    let Some(closed) = closed_session(resource) else {
        return Err("Session close identity mismatch".into());
    };
    let (intent, handle) = CloseIntent::capture(
        workspace.clone(),
        closed.key.clone(),
        closed.incarnation,
        closed.generation,
        closed.request,
        closed.service.clone(),
    )?;
    sessions.close_session(intent)?;
    Ok(Some(handle))
}

pub fn session_close_summary(
    items: Option<&[TabItem]>,
    sessions: &[SessionRow],
) -> Option<ClosePromptItem> {
    let states = match items {
        Some(items) => items
            .iter()
            .filter_map(identity::key)
            .filter_map(|key| sessions.iter().find(|row| &row.key == key))
            .map(|row| row.state.clone())
            .collect(),
        None => sessions.iter().map(|row| row.state.clone()).collect(),
    };
    close_summary(&CloseSnapshot { states })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use octarium_api::BackendId;
    use octarium_domain::{RuntimeState, SessionId, workspace::WorkspaceId};

    use super::*;
    use crate::{
        controller::{AgentView, CompletionView, ComposerView, QueueView, SettingsView, StopView},
        reading::row::RowRecord,
    };

    fn key(name: &str) -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("host-model").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new(name),
        }
    }

    fn row_with_incarnation(key: SessionKey, incarnation: Option<u64>) -> SessionRow {
        let title = key.session.0.clone();
        SessionRow::from_record(RowRecord {
            key,
            title,
            state: RuntimeState::Idle,
            revision: 1,
            generation: Some(1),
            incarnation,
            transcript: Arc::default(),
            reading_namespace: 0,
            composer: ComposerView::default(),
            completion: CompletionView::default(),
            agent: AgentView::default(),
            session_settings: Arc::new(SettingsView::default()),
            subagents: Default::default(),
            stop: StopView::default(),
            queue: QueueView::default(),
            recovery_status: String::new(),
            permissions: Vec::new(),
            permission_timeout: None,
            history_error: None,
        })
    }

    #[test]
    fn projection_keeps_only_exact_host_and_composer_authority() {
        let key = key("kept");
        let id = HostId {
            key: key.clone(),
            incarnation: Some(1),
        };
        let service = ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 7,
        };
        let mut kept = row_with_incarnation(key.clone(), Some(1));
        kept.composer.text = "kept draft".into();
        let mut sessions = vec![kept, row_with_incarnation(key.clone(), Some(2))];
        for index in 0..64 {
            let mut unrelated = key.clone();
            unrelated.session = SessionId::new(format!("other-{index}"));
            sessions.push(row_with_incarnation(unrelated, Some(1)));
        }
        let projected = HostModel::project(
            41,
            true,
            Some(&key.workspace),
            Some(&service),
            29,
            Some("published refusal"),
            &sessions,
            &id,
            false,
        );
        assert_eq!(projected.sessions.len(), 1);
        assert_eq!(projected.sessions[0].key, key);
        assert_eq!(projected.sessions[0].incarnation, Some(1));
        assert_eq!(projected.sessions[0].composer.text, "kept draft");
        assert_eq!(projected.request(), 41);
        assert!(projected.connected());
        assert_eq!(projected.workspace(), Some(&key.workspace));
        assert_eq!(projected.service(), Some(&service));
        assert_eq!(projected.permission_submission(), 29);
        assert_eq!(projected.error(), Some("published refusal"));

        sessions[0].composer.text = "later draft".into();
        assert_eq!(projected.sessions[0].composer.text, "kept draft");
        assert!(
            HostModel::project(
                41,
                true,
                Some(&key.workspace),
                Some(&service),
                29,
                None,
                &sessions,
                &id,
                true,
            )
            .sessions
            .is_empty()
        );
        assert!(
            HostModel::project(
                41,
                true,
                None,
                Some(&service),
                29,
                None,
                &sessions,
                &id,
                false,
            )
            .sessions
            .is_empty()
        );
        sessions[0].incarnation = Some(3);
        assert!(
            HostModel::project(
                41,
                true,
                Some(&key.workspace),
                Some(&service),
                29,
                None,
                &sessions,
                &id,
                false,
            )
            .sessions
            .is_empty()
        );
    }
}
