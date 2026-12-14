//! Attach the worker mailbox to the same window state the providers read.
use std::{cell::OnceCell, collections::HashSet, marker::PhantomData, rc::Rc};

use nsh_core::prelude::{Signal, batch, cleanup, effect, signal};
use octarium_api::{SessionKey, WorkspaceKey};
use octarium_ui_runtime::{
    scope::ScopeStamp,
    surface_worker::{PluginWorker, SurfaceUpdates},
    worker::RuntimeEnv,
};
use octarium_ui_surface::plugin::{
    DemandKey, DemandLedger, Worker, WorkerCx, WorkerHandle, WorkerRegistry,
};
use octarium_ui_theme::brand::AgentMark;

use crate::{
    runtime::{SessionsHandle, SessionsWorkspaceOwner},
    window::SessionsWindowState,
};

use super::SessionsPlugin;

pub(super) type SharedState = Rc<OnceCell<Rc<SessionBinding>>>;

pub(super) struct SessionBinding {
    pub drafts: super::draft::Drafts,
    pub window: SessionsWindowState,
    pub handle: Option<SessionsHandle>,
    pub scope: Signal<ScopeStamp>,
    pub agents: Signal<Option<(WorkspaceKey, Vec<&'static AgentMark>)>>,
    pub awaiting_create: Signal<Option<u64>>,
    pub awaiting_leaf: Signal<Option<octarium_ui_surface::frame::LeafId>>,
}

impl SessionBinding {
    pub(super) fn new(handle: Option<SessionsHandle>) -> Rc<Self> {
        let window = SessionsWindowState::new(handle.as_ref());
        Rc::new(Self {
            drafts: super::draft::Drafts::new(),
            window,
            handle,
            scope: signal(ScopeStamp::default()),
            agents: signal(None),
            awaiting_create: signal(None),
            awaiting_leaf: signal(None),
        })
    }

    fn poll(&self, scope: &ScopeStamp) {
        let Some(handle) = &self.handle else { return };
        let publication = handle.take_for_scope(scope);
        let changed = self.scope.with_untracked(|old| !old.matches(scope));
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
                            .and_then(octarium_ui_theme::brand::agent_mark)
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
        Box::new(PluginWorker::new(Box::new(worker))).start(cx)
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
