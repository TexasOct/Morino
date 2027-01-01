//! Attach the worker mailbox to the same window state the providers read.
use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
    marker::PhantomData,
    rc::Rc,
};

use morino_api::{BackendId, ServiceId, SessionKey, WorkspaceKey, identity::ResourceKey};
use morino_plugin_sdk::i18n::I18n;
use morino_ui_core::runtime::{
    scope::{ScopeStamp, SurfaceUpdates},
    worker::{RuntimeEnv, WorkerPlugin},
};
use morino_ui_kit::{brand::AgentMark, style::StatusLight};
use morino_ui_surface::{
    frame::activity::Ledger,
    plugin::{
        DemandKey, DemandLedger, HandedOffWorker, MemberInventorySnapshot, MemberSummariesCache,
        PlacementHint, SearchEntry, Worker, WorkerCx, WorkerHandle, WorkerRegistry,
    },
};
// DEPRECATED(notifications-legacy): fallback notification channel for daemons without `notifications.v1`.
#[allow(deprecated)]
use morino_ui_surface::plugin::SystemNotificationHandle;
use nsh_core::prelude::{
    Memo, Signal, SignalEquals, Stored, batch, cleanup, computed, effect, signal, signal_with,
    stored, untracked,
};
use tokio::runtime::Handle;

use super::{
    SessionsPlugin, WorkspaceAgents, WorkspaceInitialSession, draft::Drafts, naming::SessionNaming,
};
use crate::{
    controller::mailbox::SessionMailbox,
    plugin::{SessionsHandle, SessionsWorkspaceOwner},
    reading::row::SessionRow,
    window::{
        SessionsWindowState, identity,
        tab::{SessionActivityTracker, SessionTab},
    },
};
// DEPRECATED(notifications-legacy): client-side notification inference fallback.
#[allow(deprecated)]
use crate::notifications::SessionNotificationProducer;

pub(super) type SharedState = Rc<OnceCell<Rc<SessionBinding>>>;
pub(crate) type SessionBindingHandle = Rc<SessionBinding>;
type SessionLedger = Ledger<SessionKey, (ServiceId, Option<u64>)>;

struct PendingInitialSession {
    workspace: WorkspaceKey,
    select_request: u64,
    first: Option<(u64, crate::controller::creation::FirstSession)>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct CachedSessionSummary {
    pub key: SessionKey,
    pub title: String,
    pub status: StatusLight,
}

pub(crate) struct SessionBinding {
    pub drafts: Drafts,
    pub window: SessionsWindowState,
    pub handle: Option<SessionsHandle>,
    pub scope: Signal<ScopeStamp>,
    latest_scope: RefCell<ScopeStamp>,
    pub agents: Signal<Option<(WorkspaceKey, Vec<&'static AgentMark>)>>,
    pub awaiting_create: Signal<Option<u64>>,
    pub awaiting_placement: Signal<Option<PlacementHint>>,
    pub creating_initial: Signal<Option<(WorkspaceKey, u64)>>,
    pub activity: Stored<Signal<SessionLedger>>,
    pub naming: SessionNaming,
    pub locale: RefCell<Option<nsh_core::prelude::ReadSignal<Rc<RefCell<I18n>>>>>,
    visited_sessions: RefCell<HashMap<WorkspaceKey, Vec<CachedSessionSummary>>>,
    visited_services: RefCell<HashMap<BackendId, ServiceId>>,
    pending_initial: RefCell<Option<PendingInitialSession>>,
    activity_tracker: RefCell<SessionActivityTracker>,
    reading_sessions: RefCell<HashSet<SessionKey>>,
    last_activity_workspace: RefCell<Option<WorkspaceKey>>,
    // DEPRECATED(notifications-legacy): client-side notification inference fallback.
    #[allow(deprecated)]
    notification_producer: RefCell<SessionNotificationProducer>,
    // DEPRECATED(notifications-legacy): fallback handle for daemons without `notifications.v1`.
    #[allow(deprecated)]
    notification_handle: RefCell<Option<SystemNotificationHandle>>,
    member_cache: RefCell<Option<MemberSummariesCache>>,
}

impl SessionBinding {
    pub(crate) fn new(handle: Option<SessionsHandle>) -> Rc<Self> {
        let window = SessionsWindowState::new(handle.as_ref());
        let binding = Rc::new(Self {
            drafts: Drafts::new(),
            window,
            handle,
            scope: signal(ScopeStamp::default()),
            latest_scope: RefCell::new(ScopeStamp::default()),
            agents: signal(None),
            awaiting_create: signal(None),
            awaiting_placement: signal(None),
            creating_initial: signal(None),
            activity: stored(signal_with(Ledger::default(), SignalEquals::Never)),
            naming: SessionNaming::new(),
            locale: RefCell::new(None),
            visited_sessions: RefCell::new(HashMap::new()),
            visited_services: RefCell::new(HashMap::new()),
            pending_initial: RefCell::new(None),
            activity_tracker: RefCell::new(SessionActivityTracker::default()),
            reading_sessions: RefCell::new(HashSet::new()),
            last_activity_workspace: RefCell::new(None),
            // DEPRECATED(notifications-legacy): client-side notification inference fallback.
            #[allow(deprecated)]
            notification_producer: RefCell::new(SessionNotificationProducer::default()),
            notification_handle: RefCell::new(None),
            member_cache: RefCell::new(None),
        });
        let weak = Rc::downgrade(&binding);
        effect(move || {
            if let Some(binding) = weak.upgrade() {
                binding.sync_activity();
            }
        });
        binding
    }

    fn sync_activity(&self) {
        let scope = self.scope.get();
        *self.latest_scope.borrow_mut() = scope.clone();
        let Some(activity_sig) = self.activity.try_with(|sig| *sig) else {
            return;
        };
        let mut next = activity_sig.get_untracked();
        {
            let mut last_ws = self.last_activity_workspace.borrow_mut();
            if *last_ws != scope.workspace {
                if let Some(prev) = last_ws.as_ref() {
                    next.release_where(|session| &session.workspace == prev);
                }
                *last_ws = scope.workspace.clone();
            }
        }
        let reading = self.reading_sessions.borrow().clone();
        let mut observed = Vec::new();
        let mut retired = Vec::new();
        self.window.store.with(|store| {
            let mut tracker = self.activity_tracker.borrow_mut();
            tracker.collect(
                scope.service.is_some(),
                scope.request,
                scope.service.as_ref(),
                scope.workspace.as_ref(),
                &store.rows,
                &store.session_tabs,
                |(_, resource)| match resource {
                    ResourceKey::Session(key) => reading.contains(key),
                    _ => false,
                },
                |service, incarnation| (service, incarnation),
                |(_, resource), obs| {
                    if let ResourceKey::Session(key) = resource {
                        observed.push((key, obs));
                    }
                },
                |(_, resource)| {
                    if let ResourceKey::Session(key) = resource {
                        retired.push(key);
                    }
                },
            );
        });
        for (key, obs) in observed {
            let is_reading = reading.contains(&key);
            next.observe(key, obs, is_reading);
        }
        for key in retired {
            next.close(&key);
        }
        if activity_sig.with_untracked(|current| *current != next) {
            untracked(|| activity_sig.set(next));
        }
    }

    fn sync_reading_to_worker(&self) {
        let scope = self.latest_scope.borrow().clone();
        if let Some(handle) = &self.handle {
            handle.set_reading_sessions(
                scope.request,
                scope.service,
                self.reading_sessions.borrow().clone(),
            );
        }
    }

    pub(crate) fn set_reading(&self, key: &SessionKey, reading: bool) {
        {
            let mut set = self.reading_sessions.borrow_mut();
            if reading {
                set.insert(key.clone());
            } else {
                set.remove(key);
            }
        }
        self.sync_reading_to_worker();
        if reading && let Some(activity_sig) = self.activity.try_with(|sig| *sig) {
            let mut next = activity_sig.get_untracked();
            next.read(key);
            if activity_sig.with_untracked(|current| *current != next) {
                untracked(|| activity_sig.set(next));
            }
        }
    }

    pub(super) fn tab_status(&self, key: Option<SessionKey>) -> Memo<StatusLight> {
        let activity = self.activity;
        computed(move || {
            key.as_ref().map_or(StatusLight::Normal, |session| {
                activity
                    .try_with(|sig| sig.with(|ledger| ledger.indicator(session).status))
                    .unwrap_or(StatusLight::Normal)
            })
        })
    }

    pub(super) fn awaiting_permission(row: &SessionRow) -> bool {
        !row.permissions.is_empty()
            || matches!(row.state, morino_domain::RuntimeState::WaitingForInput)
    }

    pub(super) fn set_locale(&self, locale: nsh_core::prelude::ReadSignal<Rc<RefCell<I18n>>>) {
        *self.locale.borrow_mut() = Some(locale);
    }

    // DEPRECATED(notifications-legacy): installs fallback handle for daemons without `notifications.v1`.
    #[allow(deprecated)]
    pub(super) fn install_notifications(
        &self,
        member_cache: Option<MemberSummariesCache>,
        notification_handle: Option<SystemNotificationHandle>,
    ) {
        *self.member_cache.borrow_mut() = member_cache;
        *self.notification_handle.borrow_mut() = notification_handle;
    }

    fn session_display_title(&self, key: &SessionKey) -> Option<String> {
        let copy = *self.locale.borrow();
        let live = self.window.store.with_untracked(|store| {
            let row = store.row(key)?;
            let raw = row.title.trim();
            if !raw.is_empty() && raw != key.session.0.as_str() && raw != "Untitled session" {
                return Some(raw.to_owned());
            }
            let tab = SessionTab {
                facts: store.tab_facts(&row.key, None),
                state: Some(row.state.clone()),
                copy,
            };
            let title = tab.title();
            let trimmed = title.trim();
            (!trimmed.is_empty()
                && trimmed != key.session.0.as_str()
                && trimmed != "Untitled session")
                .then(|| trimmed.to_owned())
        });
        if live.is_some() {
            return live;
        }
        self.visited_sessions
            .borrow()
            .get(&key.workspace)
            .and_then(|entries| entries.iter().find(|entry| &entry.key == key))
            .map(|entry| entry.title.trim().to_owned())
            .filter(|title| {
                !title.is_empty() && title != key.session.0.as_str() && title != "Untitled session"
            })
    }

    // DEPRECATED(notifications-legacy): fallback inventory observer for daemons without `notifications.v1`.
    #[allow(deprecated)]
    fn observe_member_inventory(&self, inventory: &MemberInventorySnapshot) {
        let Some(handle) = self.notification_handle.borrow().clone() else {
            return;
        };
        self.notification_producer.borrow_mut().observe_inventory(
            inventory,
            &|key| self.session_display_title(key),
            &handle,
        );
    }

    pub(super) fn record_visited_sessions(&self, scope: &ScopeStamp) {
        let Some(service) = scope.service.as_ref() else {
            return;
        };
        let mut services = self.visited_services.borrow_mut();
        if services.get(&service.backend) != Some(service) {
            services.insert(service.backend.clone(), service.clone());
            self.visited_sessions
                .borrow_mut()
                .retain(|ws, _| ws.backend != service.backend);
        }
        drop(services);
        let Some(workspace) = scope.workspace.as_ref() else {
            return;
        };
        if service.backend != workspace.backend {
            return;
        }
        let copy = *self.locale.borrow();
        let (snapshot_ready, summaries): (bool, Vec<CachedSessionSummary>) =
            self.window.store.with_untracked(|store| {
                if !store.snapshot_ready {
                    return (false, Vec::new());
                }
                let rows = store
                    .rows
                    .iter()
                    .filter(|row| row.key.workspace == *workspace)
                    .map(|row| {
                        let tab = SessionTab {
                            facts: store.tab_facts(&row.key, None),
                            state: Some(row.state.clone()),
                            copy,
                        };
                        let status = self
                            .activity
                            .try_with(|sig| sig.with_untracked(|l| l.indicator(&row.key).status))
                            .unwrap_or(StatusLight::Normal);
                        CachedSessionSummary {
                            key: row.key.clone(),
                            title: tab.title(),
                            status,
                        }
                    })
                    .collect();
                (true, rows)
            });
        if !snapshot_ready {
            return;
        }
        if summaries.is_empty() {
            self.visited_sessions.borrow_mut().remove(workspace);
        } else {
            self.visited_sessions
                .borrow_mut()
                .insert(workspace.clone(), summaries);
        }
    }

    pub(super) fn invalidate_visited_session(&self, key: &SessionKey) {
        let mut visited = self.visited_sessions.borrow_mut();
        if let Some(entries) = visited.get_mut(&key.workspace) {
            entries.retain(|entry| &entry.key != key);
            if entries.is_empty() {
                visited.remove(&key.workspace);
            }
        }
    }

    pub(super) fn search_entries(&self, query: &str) -> Vec<SearchEntry> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let copy = *self.locale.borrow();
        let active_ws = self.scope.get_untracked().workspace;
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        self.window.store.with_untracked(|store| {
            for row in &store.rows {
                if active_ws.as_ref() != Some(&row.key.workspace) {
                    continue;
                }
                let tab = SessionTab {
                    facts: store.tab_facts(&row.key, None),
                    state: Some(row.state.clone()),
                    copy,
                };
                let title = tab.title();
                let id_str = row.key.session.0.as_str();
                if title.to_lowercase().contains(&needle) || id_str.to_lowercase().contains(&needle)
                {
                    let status = self
                        .activity
                        .try_with(|sig| sig.with_untracked(|l| l.indicator(&row.key).status))
                        .unwrap_or(StatusLight::Normal);
                    seen.insert(row.key.clone());
                    entries.push(SearchEntry {
                        workspace: row.key.workspace.clone(),
                        resource: identity::resource(&row.key),
                        title,
                        subtitle: None,
                        icon: Some("message-square"),
                        status,
                    });
                }
            }
        });
        for (workspace, cached) in self.visited_sessions.borrow().iter() {
            for item in cached {
                if seen.contains(&item.key) {
                    continue;
                }
                let id_str = item.key.session.0.as_str();
                if item.title.to_lowercase().contains(&needle)
                    || id_str.to_lowercase().contains(&needle)
                {
                    seen.insert(item.key.clone());
                    entries.push(SearchEntry {
                        workspace: workspace.clone(),
                        resource: identity::resource(&item.key),
                        title: item.title.clone(),
                        subtitle: None,
                        icon: Some("message-square"),
                        status: item.status,
                    });
                }
            }
        }
        entries
    }

    pub(super) fn workspace_statuses(&self) -> HashMap<WorkspaceKey, StatusLight> {
        self.activity
            .try_with(|sig| {
                sig.with(|ledger| {
                    ledger
                        .aggregate_by_group(|session| Some(session.workspace.clone()))
                        .into_iter()
                        .filter(|(_, status)| *status != StatusLight::Normal)
                        .collect()
                })
            })
            .unwrap_or_default()
    }

    pub(super) fn queue_initial_session(&self, workspace: WorkspaceKey, select_request: u64) {
        *self.pending_initial.borrow_mut() = Some(PendingInitialSession {
            workspace,
            select_request,
            first: None,
        });
        self.creating_initial.set(None);
    }

    fn poll_initial_session(&self, scope: &ScopeStamp, mailbox: &SessionMailbox) {
        let action = {
            let pending = self.pending_initial.borrow();
            if let Some(entry) = pending.as_ref() {
                if scope.request < entry.select_request {
                    None
                } else if scope.request == entry.select_request
                    && scope.workspace.as_ref() == Some(&entry.workspace)
                {
                    if scope
                        .service
                        .as_ref()
                        .is_some_and(|s| s.backend == entry.workspace.backend)
                    {
                        Some(true)
                    } else {
                        None
                    }
                } else {
                    Some(false)
                }
            } else {
                None
            }
        };
        if let Some(dispatch) = action
            && let Some(entry) = self.pending_initial.borrow_mut().take()
            && dispatch
        {
            if let Some((leaf, first)) = entry.first {
                self.drafts.busy.set(false);
                if let Err(error) = self
                    .drafts
                    .submit_first(scope.clone(), leaf, mailbox, first)
                {
                    self.window.store.update(|s| s.error = Some(error));
                }
            } else {
                match mailbox.try_create(entry.workspace.clone(), None) {
                    Ok(submission) => self
                        .creating_initial
                        .set(Some((entry.workspace, submission))),
                    Err(error) => self.window.store.update(|s| s.error = Some(error)),
                }
            }
        }

        if let Some((ws, submission)) = self.creating_initial.get_untracked() {
            if scope.workspace.as_ref() != Some(&ws) {
                self.creating_initial.set(None);
            } else {
                let done = self.window.store.with_untracked(|s| {
                    if let Some((id, key)) = &s.created
                        && *id == submission
                    {
                        return s.row(key).is_some();
                    }
                    s.rows.iter().any(|r| r.key.workspace == ws) || s.creation_settled >= submission
                });
                if done {
                    self.creating_initial.set(None);
                }
            }
        }
    }

    fn poll(&self, scope: &ScopeStamp) {
        crate::bridge::sync_engine_tick();
        let Some(handle) = &self.handle else { return };
        let old_scope = self.scope.get_untracked();
        let changed = !old_scope.matches(scope);
        let same_workspace = old_scope.same_workspace(scope);
        let publication = handle
            .take_for_scope(scope)
            .or_else(|| changed.then(|| handle.snapshot_for_scope(scope)).flatten());
        batch(|| {
            self.window.prune_disposed_composers();
            self.window.submit_composers();
            if changed {
                *self.latest_scope.borrow_mut() = scope.clone();
                self.scope.set(scope.clone());
                if !same_workspace {
                    self.drafts.switched();
                    if self
                        .creating_initial
                        .get_untracked()
                        .is_some_and(|(ws, _)| scope.workspace.as_ref() != Some(&ws))
                    {
                        self.creating_initial.set(None);
                    }
                    if self.awaiting_create.get_untracked().is_some() {
                        self.awaiting_create.set(None);
                    }
                    if self.awaiting_placement.get_untracked().is_some() {
                        self.awaiting_placement.set(None);
                    }
                    self.window.store.set(Default::default());
                } else if scope.service.is_none() {
                    if self.awaiting_create.get_untracked().is_some() {
                        self.awaiting_create.set(None);
                    }
                    if self.awaiting_placement.get_untracked().is_some() {
                        self.awaiting_placement.set(None);
                    }
                    if publication.is_none() {
                        self.window.store.update(|store| {
                            store.snapshot_ready = false;
                            for row in &mut store.rows {
                                row.mark_disconnected();
                            }
                        });
                    }
                }
                self.sync_reading_to_worker();
            }
            if let Some(value) = publication {
                let marks = value.watermarks;
                self.window.store.update(|store| store.apply(value, false));
                self.window
                    .store
                    .with_untracked(|store| self.window.collect_retired_composers(&store.rows));
                self.window.observe_composers(marks);
            }
            self.drafts.poll(scope, self.window.store);
            self.poll_initial_session(scope, handle.mailbox());
            let next_agents = scope.workspace.as_ref().and_then(|workspace| {
                let rows = crate::window::store::rows(self.window.store);
                let tabs = crate::window::store::session_tabs(self.window.store);
                let mut marks: Vec<&'static AgentMark> = Vec::new();
                for row in &rows {
                    if row.key.workspace == *workspace
                        && let Some(mark) = tabs
                            .get(&row.key)
                            .and_then(|tab| tab.settings_agent.as_deref())
                            .and_then(morino_ui_kit::brand::agent_mark)
                        && !marks.contains(&mark)
                    {
                        marks.push(mark);
                    }
                }
                (!marks.is_empty()).then(|| (workspace.clone(), marks))
            });
            if self.agents.with_untracked(|old| *old != next_agents) {
                self.agents.set(next_agents);
            }
            if let Some(port) = self.window.port() {
                // An ack can arrive a frame before its observed edit version.
                self.window.acknowledge_composers(port.take_applied_edits());
            }
            let _ = self.naming.poll();
            self.record_visited_sessions(scope);
        });
        // DEPRECATED(notifications-legacy): fallback active-row crash observer for daemons without `notifications.v1`.
        #[allow(deprecated)]
        if let Some(handle) = self.notification_handle.borrow().clone() {
            let (snapshot_ready, rows) = self
                .window
                .store
                .with_untracked(|store| (store.snapshot_ready, store.rows.clone()));
            let (workspace_title, authoritative_backends) = self
                .member_cache
                .borrow()
                .as_ref()
                .map(|cache| {
                    cache.snapshot().with_untracked(|inv| {
                        (
                            scope
                                .workspace
                                .as_ref()
                                .and_then(|ws| inv.workspace_titles.get(ws).cloned()),
                            inv.authoritative_notification_backends.clone(),
                        )
                    })
                })
                .unwrap_or_default();
            self.notification_producer.borrow_mut().observe_active_rows(
                scope,
                snapshot_ready,
                &rows,
                &authoritative_backends,
                &|key| self.session_display_title(key),
                workspace_title.as_deref(),
                &handle,
            );
        }
        crate::bridge::refresh_cache_from_engine();
    }
}

pub(super) fn shared_state(slot: &SharedState) -> Rc<SessionBinding> {
    slot.get_or_init(|| SessionBinding::new(None)).clone()
}

impl SessionsPlugin {
    pub fn register_worker<O: SessionsWorkspaceOwner>(
        &self,
        registry: &mut WorkerRegistry,
        demands: DemandLedger,
    ) {
        let worker = SessionsWorker::<O> {
            state: self.state.clone(),
            demands,
            owner: PhantomData,
        };
        assert!(!registry.register("morino.sessions", worker));
    }
}

struct SessionsWorker<O> {
    state: SharedState,
    demands: DemandLedger,
    owner: PhantomData<O>,
}

impl<O: SessionsWorkspaceOwner> Worker for SessionsWorker<O> {
    fn start(self: Box<Self>, cx: WorkerCx) -> Box<dyn WorkerHandle> {
        let env = cx
            .environment::<RuntimeEnv>()
            .expect("session worker needs RuntimeEnv");
        let updates = cx
            .services
            .service::<SurfaceUpdates>()
            .expect("surface publication readers");
        let (handle, worker) = crate::plugin::build::<O>(env, Handle::current(), None);
        crate::i18n::register();
        let state = SessionBinding::new(Some(handle.clone()));
        let member_cache = cx.services.service::<MemberSummariesCache>();
        // DEPRECATED(notifications-legacy): fallback notification handle lookup.
        #[allow(deprecated)]
        let notification_handle = cx.services.service::<SystemNotificationHandle>();
        state.install_notifications(
            member_cache.as_deref().cloned(),
            notification_handle.as_deref().cloned(),
        );
        if let Some(member_cache) = member_cache
            && notification_handle.is_some()
        {
            let inventory_signal = member_cache.snapshot();
            let weak_state = Rc::downgrade(&state);
            effect(move || {
                inventory_signal.with(|inventory| {
                    if let Some(binding) = weak_state.upgrade() {
                        binding.observe_member_inventory(inventory);
                    }
                });
            });
        }
        cx.services
            .register(Rc::new(WorkspaceAgents(state.agents.read_only())));
        let weak = Rc::downgrade(&state);
        cx.services
            .register(Rc::new(WorkspaceInitialSession::new(Rc::new(
                move |workspace, select_request| {
                    if let Some(binding) = weak.upgrade() {
                        binding.queue_initial_session(workspace, select_request);
                    }
                },
            ))));
        assert!(
            self.state.set(state.clone()).is_ok(),
            "start workers before restoring panels"
        );
        crate::bridge::install_runtime(state.clone(), self.demands.clone(), cx.services.clone());
        cleanup(|| {
            crate::bridge::clear_runtime();
        });
        let scope = state.scope;
        let reading = state.drafts.reading;
        let demand = self.demands.snapshot();
        effect(move || {
            let scope = scope.get();
            let (mut visible, inspector) = demand.with(|keys| reading_demand(&scope, keys));
            if let Some(key) = reading.get()
                && Some(&key.workspace) == scope.workspace.as_ref()
            {
                visible.insert(key);
            }
            handle.set_reading_demand(scope.request, scope.service, visible, inspector);
        });
        let window = state.window.clone();
        cleanup(move || window.cleanup_composers());
        updates.register(move |scope| state.poll(scope));
        HandedOffWorker::<Box<dyn WorkerPlugin>>::boxed(Box::new(worker))
    }
}

fn reading_demand(
    scope: &ScopeStamp,
    keys: &HashSet<DemandKey>,
) -> (HashSet<SessionKey>, Option<SessionKey>) {
    let mut visible = HashSet::new();
    let mut inspector = None;
    for key in keys {
        if !matches!(key.namespace, "session_reading" | "subagents") {
            continue;
        }
        let Ok(session) = serde_json::from_str::<SessionKey>(&key.target) else {
            continue;
        };
        if scope.workspace.as_ref() != Some(&session.workspace)
            || !scope
                .service
                .as_ref()
                .is_some_and(|s| s.backend == session.workspace.backend)
        {
            continue;
        }
        if key.namespace == "session_reading" {
            visible.insert(session);
        } else {
            inspector = Some(session);
        }
    }
    (visible, inspector)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use morino_api::ServiceId;
    use morino_domain::{RuntimeState, workspace::WorkspaceId};

    use super::*;
    use crate::reading::row::{RowRecord, SessionRow};

    #[test]
    fn clearing_reading_after_reactive_runtime_exit_does_not_touch_the_graph() {
        use std::{
            path::PathBuf,
            sync::{
                Arc,
                atomic::{AtomicBool, AtomicU64},
            },
        };

        use morino_api::{BackendHandle, BackendId, WorkspaceKey};
        use morino_domain::SessionId;
        use tokio::{runtime::Builder, sync::Notify};

        use crate::{
            controller::{
                details::DetailWorkspace, sync::workspace::client::tests::CommandBackend,
            },
            plugin::SessionsWorkspaceOwner,
        };

        struct Owner {
            key: WorkspaceKey,
        }

        impl SessionsWorkspaceOwner for Owner {
            fn key(&self) -> &WorkspaceKey {
                &self.key
            }

            fn backend(&self) -> BackendHandle {
                unreachable!()
            }

            fn detail_workspace(&self) -> DetailWorkspace<'_> {
                unreachable!()
            }

            fn is_invalidated(&self) -> bool {
                false
            }
        }

        let runtime = nsh_core::element::reactive::Runtime::default();
        let entered = runtime.enter();
        let rt = Builder::new_current_thread().enable_time().build().unwrap();
        let _rt_guard = rt.enter();
        let temp = tempfile::tempdir().unwrap();
        let backend = CommandBackend::new(8);
        let key = backend.workspace.clone();
        let env = RuntimeEnv {
            request: Arc::new(AtomicU64::new(1)),
            stop: Arc::new(AtomicBool::new(false)),
            worker_notify: Arc::new(Notify::new()),
            ui_wake: Arc::new(Notify::new()),
            client_directory: PathBuf::from(temp.path()),
        };
        let (handle, _feature) = crate::plugin::build::<Owner>(&env, rt.handle().clone(), None);
        let binding = SessionBinding::new(Some(handle));
        let scope = ScopeStamp {
            request: 1,
            service: Some(ServiceId {
                backend: BackendId::parse("sessions").unwrap(),
                epoch: 1,
            }),
            workspace: Some(key.clone()),
        };
        binding.poll(&scope);
        let session = morino_api::SessionKey {
            workspace: key,
            session: SessionId::new("drop-test"),
        };
        binding.set_reading(&session, true);

        drop(entered);
        binding.set_reading(&session, false);

        let _entered = runtime.enter();
    }

    #[test]
    fn reading_and_inspection_only_reach_the_attached_workspace() {
        let session = super::super::tests::key();
        let mut other = session.clone();
        other.workspace.workspace = WorkspaceId::parse("elsewhere").unwrap();
        let session_json = serde_json::to_string(&session).unwrap();
        let keys = HashSet::from([
            DemandKey::new("session_reading", session_json.clone()),
            DemandKey::new("subagents", session_json),
            DemandKey::new("session_reading", serde_json::to_string(&other).unwrap()),
            DemandKey::new("session_reading", "bad json"),
        ]);
        let mut scope = ScopeStamp {
            request: 1,
            workspace: Some(session.workspace.clone()),
            service: None,
        };
        assert_eq!(reading_demand(&scope, &keys), (HashSet::new(), None));
        scope.service = Some(ServiceId {
            backend: session.workspace.backend.clone(),
            epoch: 4,
        });
        assert_eq!(
            reading_demand(&scope, &keys),
            (HashSet::from([session.clone()]), Some(session))
        );
    }

    #[test]
    fn initial_session_waits_for_observed_scope_dispatches_once_and_clears_on_row() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let binding = SessionBinding::new(None);
        let (mailbox, inbox) = crate::controller::mailbox::channel();
        let session = super::super::tests::key();
        let workspace = session.workspace.clone();
        let service = ServiceId {
            backend: workspace.backend.clone(),
            epoch: 2,
        };
        binding.queue_initial_session(workspace.clone(), 5);

        // Older request keeps the pending entry waiting.
        binding.poll_initial_session(
            &ScopeStamp {
                request: 4,
                workspace: Some(workspace.clone()),
                service: Some(service.clone()),
            },
            &mailbox,
        );
        assert!(inbox.take_creation().is_none());
        assert!(binding.creating_initial.get_untracked().is_none());

        // Matching request without observed service keeps waiting.
        binding.poll_initial_session(
            &ScopeStamp {
                request: 5,
                workspace: Some(workspace.clone()),
                service: None,
            },
            &mailbox,
        );
        assert!(inbox.take_creation().is_none());

        // Observed matching scope dispatches once.
        let observed = ScopeStamp {
            request: 5,
            workspace: Some(workspace.clone()),
            service: Some(service),
        };
        binding.poll_initial_session(&observed, &mailbox);
        let created_cmd = inbox.take_creation().expect("initial session request");
        assert_eq!(created_cmd.workspace, workspace);
        assert!(created_cmd.first.is_none());
        assert_eq!(
            binding.creating_initial.get_untracked(),
            Some((workspace.clone(), created_cmd.submission))
        );

        // Subsequent poll does not duplicate the creation request.
        binding.poll_initial_session(&observed, &mailbox);
        assert!(inbox.take_creation().is_none());

        // Once the session row lands, creating_initial clears.
        binding.window.store.update(|s| {
            s.created = Some((created_cmd.submission, session.clone()));
            s.rows.push(SessionRow::from_record(RowRecord {
                key: session.clone(),
                title: "New session".into(),
                state: RuntimeState::default(),
                revision: 1,
                generation: None,
                incarnation: None,
                transcript: Arc::new(Vec::new()),
                reading_namespace: 1,
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                pending_local_queue: Vec::new(),
                recovery_status: String::new(),
                permissions: Vec::new(),
                extension: None,
                permission_timeout: None,
                history_error: None,
            }));
        });
        binding.poll_initial_session(&observed, &mailbox);
        assert!(binding.creating_initial.get_untracked().is_none());
    }

    #[test]
    fn initial_session_cancels_when_navigation_moves_past_select_request() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let binding = SessionBinding::new(None);
        let (mailbox, inbox) = crate::controller::mailbox::channel();
        let session = super::super::tests::key();
        let workspace = session.workspace.clone();
        let mut other = workspace.clone();
        other.workspace = WorkspaceId::parse("other-ws").unwrap();
        let service = ServiceId {
            backend: workspace.backend.clone(),
            epoch: 2,
        };
        binding.queue_initial_session(workspace, 5);
        binding.poll_initial_session(
            &ScopeStamp {
                request: 6,
                workspace: Some(other),
                service: Some(service),
            },
            &mailbox,
        );
        assert!(inbox.take_creation().is_none());
        assert!(binding.pending_initial.borrow().is_none());
        assert!(binding.creating_initial.get_untracked().is_none());
    }

    #[test]
    fn poll_retains_cached_rows_across_same_workspace_disconnect_and_clears_on_switch() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let _rt_guard = rt.enter();
        let temp = tempfile::tempdir().unwrap();
        let backend = crate::controller::sync::workspace::client::tests::CommandBackend::new(8);
        let ws_a = backend.workspace.clone();
        let mut ws_b = ws_a.clone();
        ws_b.workspace = WorkspaceId::parse("other-ws").unwrap();
        let session_a = morino_api::SessionKey {
            workspace: ws_a.clone(),
            session: morino_domain::SessionId::new("retained-a"),
        };
        let env = RuntimeEnv {
            request: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1)),
            stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            worker_notify: std::sync::Arc::new(tokio::sync::Notify::new()),
            ui_wake: std::sync::Arc::new(tokio::sync::Notify::new()),
            client_directory: std::path::PathBuf::from(temp.path()),
        };
        struct Owner;
        impl SessionsWorkspaceOwner for Owner {
            fn key(&self) -> &WorkspaceKey {
                unreachable!()
            }
            fn backend(&self) -> morino_api::BackendHandle {
                unreachable!()
            }
            fn detail_workspace(&self) -> crate::controller::details::DetailWorkspace<'_> {
                unreachable!()
            }
            fn is_invalidated(&self) -> bool {
                false
            }
        }
        let (handle, _feature) = crate::plugin::build::<Owner>(&env, rt.handle().clone(), None);
        let binding = SessionBinding::new(Some(handle));
        let svc_1 = ServiceId {
            backend: ws_a.backend.clone(),
            epoch: 1,
        };
        let svc_2 = ServiceId {
            backend: ws_a.backend.clone(),
            epoch: 2,
        };
        let scope_live = ScopeStamp {
            request: 1,
            service: Some(svc_1),
            workspace: Some(ws_a.clone()),
        };
        binding.poll(&scope_live);
        let mut snapshot = crate::controller::test_snapshot(&session_a);
        snapshot.summary.name = Some("Cached Session".into());
        let mut row = SessionRow::from_snapshot(&snapshot, Arc::new(Vec::new()), 1);
        row.composer.editable = true;
        row.composer.sendable = true;
        row.composer.text = "draft".into();
        binding.window.store.update(|store| {
            store.snapshot_ready = true;
            store.rows.push(row);
        });

        // LinkLost (S1 -> None) and retry request bump (req 1 -> 2) keep cached rows offline-safe.
        binding.poll(&ScopeStamp {
            request: 1,
            service: None,
            workspace: Some(ws_a.clone()),
        });
        binding.poll(&ScopeStamp {
            request: 2,
            service: None,
            workspace: Some(ws_a.clone()),
        });
        binding.window.store.with_untracked(|store| {
            assert!(!store.snapshot_ready);
            let cached = store.row(&session_a).expect("cached row retained");
            assert_eq!(cached.title, "Cached Session");
            assert_eq!(cached.composer.text, "draft");
            assert!(!cached.composer.editable);
            assert!(!cached.composer.sendable);
        });

        // Reconnect (None -> S2) on same workspace keeps cached rows until replacement snapshot arrives.
        binding.poll(&ScopeStamp {
            request: 2,
            service: Some(svc_2.clone()),
            workspace: Some(ws_a),
        });
        assert!(
            binding
                .window
                .store
                .with_untracked(|store| store.row(&session_a).is_some())
        );

        // Switching to a different workspace clears ws_a rows immediately.
        binding.poll(&ScopeStamp {
            request: 3,
            service: Some(svc_2),
            workspace: Some(ws_b),
        });
        assert!(
            binding
                .window
                .store
                .with_untracked(|store| store.rows.is_empty())
        );
    }
}
