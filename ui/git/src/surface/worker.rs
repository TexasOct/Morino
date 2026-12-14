//! Attach the Git worker mailbox and summary projection to the surface plugin.
use std::{cell::OnceCell, rc::Rc};

use nsh_core::prelude::{Owner, Signal, batch, effect, signal};
use octarium_ui_core::runtime::{
    scope::{ScopeStamp, SurfaceUpdates},
    worker::{RuntimeEnv, WorkerPlugin},
};
use octarium_ui_surface::plugin::{
    DemandLedger, HandedOffWorker, Worker, WorkerCx, WorkerHandle, WorkerRegistry,
};

use crate::plugin::GitHandle;

use super::{GitPlugin, state::GitState};

pub(super) type SharedState = Rc<OnceCell<Rc<GitBinding>>>;

pub(super) struct GitBinding {
    pub state: Rc<GitState>,
    pub handle: Option<GitHandle>,
    pub scope: Signal<ScopeStamp>,
}

impl GitBinding {
    pub(super) fn new(handle: Option<GitHandle>, owner: &Owner) -> Rc<Self> {
        Rc::new(Self {
            state: Rc::new(GitState::new(owner)),
            handle,
            scope: signal(ScopeStamp::default()),
        })
    }

    pub(super) fn poll(&self, scope: &ScopeStamp) {
        let Some(handle) = &self.handle else { return };
        let publication = handle.try_take();
        let changed = self.scope.with_untracked(|old| !old.matches(scope));
        batch(|| {
            if changed {
                self.scope.set(scope.clone());
            }
            let mut applied_view = false;
            if let Some(scoped) = publication {
                let accept_view = scoped.scope.matches(scope);
                if changed && !accept_view {
                    self.state.clear_view();
                }
                self.state.apply_frame(scoped.value, accept_view);
                applied_view = accept_view;
            } else if changed {
                self.state.clear_view();
            }
            if changed
                && !applied_view
                && let Some(scoped) = handle.snapshot_for_scope(scope)
            {
                self.state.apply_frame(scoped.value, true);
            }
        });
    }
}

pub(super) fn shared_state(slot: &SharedState) -> Rc<GitBinding> {
    slot.get_or_init(|| GitBinding::new(None, &Owner::current()))
        .clone()
}

impl GitPlugin {
    pub fn register_worker(&self, registry: &mut WorkerRegistry, demands: DemandLedger) {
        let worker = GitWorker {
            state: self.state.clone(),
            demands,
        };
        assert!(!registry.register("octarium.git", worker));
    }
}

struct GitWorker {
    state: SharedState,
    demands: DemandLedger,
}

impl Worker for GitWorker {
    fn start(self: Box<Self>, cx: WorkerCx) -> Box<dyn WorkerHandle> {
        let env = cx
            .environment::<RuntimeEnv>()
            .expect("git worker needs RuntimeEnv");
        let updates = cx
            .services
            .service::<SurfaceUpdates>()
            .expect("surface publication readers");
        let (handle, worker) = crate::plugin::install(env).expect("git worker runtime");
        let state = GitBinding::new(Some(handle.clone()), &Owner::current());
        assert!(
            self.state.set(state.clone()).is_ok(),
            "start workers before restoring panels"
        );
        cx.services.register(state.state.clone());
        cx.services
            .register(Rc::new(octarium_ui_surface::plugin::WorkspaceVcsService(
                state.state.clone(),
            )));
        let scope = state.scope;
        let demand = self.demands.snapshot();
        effect(move || {
            let scope = scope.get();
            let wanted = demand.with(|keys| keys.iter().any(|key| key.namespace == "git_overview"));
            handle.set_demand(scope.request, wanted.then_some(scope.service).flatten());
        });
        updates.register(move |scope| state.poll(scope));
        HandedOffWorker::<Box<dyn WorkerPlugin>>::boxed(worker)
    }
}
