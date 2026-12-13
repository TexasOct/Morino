//! Attach the Terminal worker, binding registry, and launcher to the surface plugin.
use std::{cell::OnceCell, marker::PhantomData, rc::Rc};

use nsh_core::prelude::{Signal, signal};
use octarium_domain::workspace::TerminalAgentKind;
use octarium_ui_runtime::{
    scope::ScopeStamp,
    surface_worker::{PluginWorker, SurfaceUpdates},
    worker::RuntimeEnv,
};
use octarium_ui_surface::{
    frame::close::CloseJob,
    plugin::{
        HostCommand, PlacementHint, ResourceKey, SurfaceSlot, Worker, WorkerCx, WorkerHandle,
        WorkerRegistry,
    },
};

use crate::{
    binding::{BindingOwner, BindingView},
    controller::TerminalState,
    plugin::TerminalHandle,
    view::WindowMounts,
};

use super::{TERMINAL_KIND, TerminalPlugin};

pub(super) type SharedState = Rc<OnceCell<Rc<TerminalBinding>>>;

pub(super) trait TerminalBackend: 'static {
    fn create(&self, agent: Option<TerminalAgentKind>) -> Result<BindingView, String>;
    fn launch_if_idle(&self, request: u64) -> Result<(), String>;
    fn binding(&self, request: u64) -> Option<BindingView>;
    fn close_state(&self, request: u64) -> Option<TerminalState>;
    fn unopened(&self, request: u64) -> bool;
    fn admit_close(&self, request: u64) -> Result<Option<Box<dyn CloseJob>>, String>;
}

impl<O: BindingOwner + 'static> TerminalBackend for TerminalHandle<O> {
    fn create(&self, agent: Option<TerminalAgentKind>) -> Result<BindingView, String> {
        let binding = self.admission().create(agent)?;
        let view = BindingView::from(&binding);
        binding.launch()?;
        Ok(view)
    }

    fn launch_if_idle(&self, request: u64) -> Result<(), String> {
        let Some(binding) = self.retained(request) else {
            return Ok(());
        };
        binding.launch_if_idle()
    }

    fn binding(&self, request: u64) -> Option<BindingView> {
        self.retained(request)
            .map(|binding| BindingView::from(&binding))
    }

    fn close_state(&self, request: u64) -> Option<TerminalState> {
        self.retained(request)?
            .controller
            .latest()
            .map(|view| view.state)
    }

    fn unopened(&self, request: u64) -> bool {
        self.retained(request).is_none()
    }

    fn admit_close(&self, request: u64) -> Result<Option<Box<dyn CloseJob>>, String> {
        let Some(binding) = self.retained(request) else {
            return Ok(None);
        };
        binding.close(request)
    }
}

pub(super) struct TerminalBinding {
    pub backend: Option<Rc<dyn TerminalBackend>>,
    pub mounts: WindowMounts,
    pub scope: Signal<ScopeStamp>,
}

impl TerminalBinding {
    pub(super) fn new(backend: Option<Rc<dyn TerminalBackend>>) -> Rc<Self> {
        Rc::new(Self {
            backend,
            mounts: WindowMounts::default(),
            scope: signal(ScopeStamp::default()),
        })
    }

    pub(super) fn open_terminal(
        &self,
        sink: &Rc<dyn Fn(HostCommand)>,
        agent: Option<TerminalAgentKind>,
    ) -> Result<u64, String> {
        let Some(backend) = &self.backend else {
            return Err("Terminal worker unavailable".to_owned());
        };
        let binding = backend.create(agent)?;
        let request = binding.request;
        sink(HostCommand::OpenPanel {
            slot: SurfaceSlot::Tiling,
            resource: ResourceKey::new(TERMINAL_KIND, request.to_string()),
            placement: PlacementHint::ActivePane,
        });
        Ok(request)
    }

    fn poll(&self, scope: &ScopeStamp) {
        if self.scope.with_untracked(|old| !old.matches(scope)) {
            self.scope.set(scope.clone());
        }
    }
}

/// Service-container launcher for creating new shell or agent terminal tabs.
#[derive(Clone)]
pub struct TerminalLauncher {
    binding: Rc<TerminalBinding>,
}

impl TerminalLauncher {
    pub fn open_terminal(
        &self,
        sink: &Rc<dyn Fn(HostCommand)>,
        agent: Option<TerminalAgentKind>,
    ) -> Result<u64, String> {
        self.binding.open_terminal(sink, agent)
    }
}

pub(super) fn shared_state(slot: &SharedState) -> Rc<TerminalBinding> {
    slot.get_or_init(|| TerminalBinding::new(None)).clone()
}

impl TerminalPlugin {
    pub fn register_worker<O: BindingOwner + Send + Sync + 'static>(
        &self,
        registry: &mut WorkerRegistry,
    ) {
        let worker = TerminalWorker::<O> {
            state: self.state.clone(),
            owner: PhantomData,
        };
        assert!(!registry.register("octarium.terminal", worker));
    }
}

struct TerminalWorker<O> {
    state: SharedState,
    owner: PhantomData<O>,
}

impl<O: BindingOwner + Send + Sync + 'static> Worker for TerminalWorker<O> {
    fn start(self: Box<Self>, cx: WorkerCx) -> Box<dyn WorkerHandle> {
        let env = cx
            .environment::<RuntimeEnv>()
            .expect("terminal worker needs RuntimeEnv");
        let updates = cx
            .services
            .service::<SurfaceUpdates>()
            .expect("surface publication readers");
        let (handle, feature) = crate::plugin::build::<O>(env);
        let state = TerminalBinding::new(Some(Rc::new(handle)));
        assert!(
            self.state.set(state.clone()).is_ok(),
            "start workers before restoring panels"
        );
        cx.services.register(Rc::new(TerminalLauncher {
            binding: state.clone(),
        }));
        updates.register(move |scope| state.poll(scope));
        Box::new(PluginWorker::new(Box::new(feature))).start(cx)
    }
}
