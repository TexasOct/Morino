//! Attach the Git worker mailbox, bridge runtime, and summary projection to the surface plugin.
use std::{cell::OnceCell, rc::Rc};

use morino_ui_core::runtime::{
    scope::{ScopeStamp, SurfaceUpdates},
    worker::{RuntimeEnv, WorkerPlugin},
};
use morino_ui_surface::plugin::{
    DemandLedger, HandedOffWorker, Worker, WorkerCx, WorkerHandle, WorkerRegistry,
    WorkspaceVcsService,
};
use nsh_core::prelude::{Owner, Signal, batch, cleanup, effect, signal};

use super::{GitPlugin, state::GitState};
use crate::plugin::GitHandle;

pub(super) type SharedState = Rc<OnceCell<Rc<GitBinding>>>;
pub(crate) type GitBindingHandle = Rc<GitBinding>;

pub(crate) struct GitBinding {
    pub state: Rc<GitState>,
    pub handle: Option<GitHandle>,
    pub scope: Signal<ScopeStamp>,
}

impl GitBinding {
    pub(crate) fn new(handle: Option<GitHandle>, owner: &Owner) -> Rc<Self> {
        Rc::new(Self {
            state: Rc::new(GitState::new(owner)),
            handle,
            scope: signal(ScopeStamp::default()),
        })
    }

    pub(super) fn poll(&self, scope: &ScopeStamp) {
        batch(|| {
            crate::bridge::sync_engine_tick();
            let Some(handle) = &self.handle else { return };
            let publication = handle.try_take();
            let old_scope = self.scope.get_untracked();
            let changed = !old_scope.matches(scope);
            let same_workspace = old_scope.same_workspace(scope);
            if changed {
                self.scope.set(scope.clone());
            }
            let mut applied_view = false;
            if let Some(scoped) = publication {
                let accept_view = scoped.scope.matches(scope);
                if changed && !accept_view && !same_workspace {
                    self.state.clear_view();
                }
                self.state.apply_frame(scoped.value, accept_view);
                applied_view = accept_view;
            } else if changed && !same_workspace {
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
        assert!(!registry.register("morino.git", worker));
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
        crate::bridge::install_runtime(state.clone(), self.demands.clone());
        cleanup(|| {
            crate::bridge::clear_runtime();
        });
        cx.services.register(state.state.clone());
        cx.services
            .register(Rc::new(WorkspaceVcsService(state.state.clone())));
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
