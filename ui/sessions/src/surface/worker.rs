//! Attach the worker mailbox to the same window state the providers read.
use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
    marker::PhantomData,
    rc::Rc,
};

use nsh_core::prelude::{
    Memo, Signal, SignalEquals, Stored, batch, cleanup, computed, effect, signal, signal_with,
    stored,
};
use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_ui_core::runtime::{
    scope::{ScopeStamp, SurfaceUpdates},
    worker::{RuntimeEnv, WorkerPlugin},
};
use octarium_ui_kit::{brand::AgentMark, style::StatusLight};
use octarium_ui_surface::{
    frame::activity::Ledger,
    plugin::{
        DemandKey, DemandLedger, HandedOffWorker, Worker, WorkerCx, WorkerHandle, WorkerRegistry,
    },
};

use crate::{
    runtime::{SessionsHandle, SessionsWorkspaceOwner},
    window::{SessionsWindowState, tab::SessionActivityTracker},
};

use super::SessionsPlugin;

pub(super) type SharedState = Rc<OnceCell<Rc<SessionBinding>>>;
type SessionLedger = Ledger<SessionKey, (ServiceId, Option<u64>)>;

pub(super) struct SessionBinding {
    pub drafts: super::draft::Drafts,
    pub window: SessionsWindowState,
    pub handle: Option<SessionsHandle>,
    pub scope: Signal<ScopeStamp>,
    pub agents: Signal<Option<(WorkspaceKey, Vec<&'static AgentMark>)>>,
    pub awaiting_create: Signal<Option<u64>>,
    pub awaiting_leaf: Signal<Option<octarium_ui_surface::frame::LeafId>>,
    pub activity: Stored<Signal<SessionLedger>>,
    pub naming: super::naming::SessionNaming,
    activity_tracker: RefCell<SessionActivityTracker>,
    reading_sessions: RefCell<HashSet<SessionKey>>,
    last_activity_workspace: RefCell<Option<WorkspaceKey>>,
}

impl SessionBinding {
    pub(super) fn new(handle: Option<SessionsHandle>) -> Rc<Self> {
        let window = SessionsWindowState::new(handle.as_ref());
        let binding = Rc::new(Self {
            drafts: super::draft::Drafts::new(),
            window,
            handle,
            scope: signal(ScopeStamp::default()),
            agents: signal(None),
            awaiting_create: signal(None),
            awaiting_leaf: signal(None),
            activity: stored(signal_with(Ledger::default(), SignalEquals::Never)),
            naming: super::naming::SessionNaming::new(),
            activity_tracker: RefCell::new(SessionActivityTracker::default()),
            reading_sessions: RefCell::new(HashSet::new()),
            last_activity_workspace: RefCell::new(None),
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
                    octarium_api::identity::ResourceKey::Session(key) => reading.contains(key),
                    _ => false,
                },
                |service, incarnation| (service, incarnation),
                |(_, resource), obs| {
                    if let octarium_api::identity::ResourceKey::Session(key) = resource {
                        observed.push((key, obs));
                    }
                },
                |(_, resource)| {
                    if let octarium_api::identity::ResourceKey::Session(key) = resource {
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
            activity_sig.set(next);
        }
    }

    pub(super) fn set_reading(&self, key: &SessionKey, reading: bool) {
        {
            let mut set = self.reading_sessions.borrow_mut();
            if reading {
                set.insert(key.clone());
            } else {
                set.remove(key);
            }
        }
        if reading && let Some(activity_sig) = self.activity.try_with(|sig| *sig) {
            let mut next = activity_sig.get_untracked();
            next.read(key);
            if activity_sig.with_untracked(|current| *current != next) {
                activity_sig.set(next);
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

    fn poll(&self, scope: &ScopeStamp) {
        let Some(handle) = &self.handle else { return };
        let changed = self.scope.with_untracked(|old| !old.matches(scope));
        let publication = handle
            .take_for_scope(scope)
            .or_else(|| changed.then(|| handle.snapshot_for_scope(scope)).flatten());
        batch(|| {
            self.window.prune_disposed_composers();
            self.window.submit_composers();
            if changed {
                self.drafts.switched();
                self.scope.set(scope.clone());
                self.window.store.set(Default::default());
            }
            if let Some(value) = publication {
                let marks = value.watermarks;
                self.window.store.update(|store| store.apply(value, false));
                self.window
                    .store
                    .with_untracked(|store| self.window.collect_retired_composers(&store.rows));
                self.window.observe_composers(marks);
            }
            let _ = self.drafts.poll_workspace_creation(scope, handle.mailbox());
            self.drafts.poll(scope, self.window.store);
            let next_agents = scope.workspace.as_ref().and_then(|workspace| {
                let rows = crate::store::rows(self.window.store);
                let tabs = crate::store::session_tabs(self.window.store);
                let mut marks: Vec<&'static AgentMark> = Vec::new();
                for row in &rows {
                    if row.key.workspace == *workspace
                        && let Some(mark) = tabs
                            .get(&row.key)
                            .and_then(|tab| tab.settings_agent.as_deref())
                            .and_then(octarium_ui_kit::brand::agent_mark)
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
        });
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
        assert!(!registry.register("octarium.sessions", worker));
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
        let (handle, worker) =
            crate::plugin::build::<O>(env, tokio::runtime::Handle::current(), None);
        let state = SessionBinding::new(Some(handle.clone()));
        cx.services
            .register(Rc::new(super::WorkspaceAgents(state.agents.read_only())));
        assert!(
            self.state.set(state.clone()).is_ok(),
            "start workers before restoring panels"
        );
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
    use super::*;

    #[test]
    fn reading_and_inspection_only_reach_the_attached_workspace() {
        let session = super::super::tests::key();
        let mut other = session.clone();
        other.workspace.workspace =
            octarium_domain::workspace::WorkspaceId::parse("elsewhere").unwrap();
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
        scope.service = Some(octarium_api::ServiceId {
            backend: session.workspace.backend.clone(),
            epoch: 4,
        });
        assert_eq!(
            reading_demand(&scope, &keys),
            (HashSet::from([session.clone()]), Some(session))
        );
    }
}
