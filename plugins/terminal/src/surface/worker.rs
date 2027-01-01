//! Attach the Terminal worker, binding registry, and launcher to the surface plugin.
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    marker::PhantomData,
    rc::Rc,
    time::{Duration, Instant},
};

use morino_api::{ServiceId, WorkspaceKey};
use morino_domain::workspace::{TerminalAgentKind, WorkspaceTerminalId};
use morino_ui_core::runtime::{
    scope::{ScopeStamp, SurfaceUpdates},
    worker::{RuntimeEnv, WorkerPlugin},
};
use morino_ui_kit::style::StatusLight;
use morino_ui_surface::{
    frame::{activity::Ledger, close::CloseJob},
    plugin::{
        ClientPreferencesService, HandedOffWorker, HostBridge, HostCommand, PlacementHint,
        ResourceKey, SurfaceSlot, Worker, WorkerCx, WorkerHandle, WorkerRegistry,
    },
};
use nsh_core::prelude::{
    Memo, Signal, SignalEquals, Stored, computed, effect, signal, signal_with, stored, untracked,
};
use tokio::runtime::Handle;

use super::{TERMINAL_KIND, TerminalPlugin};
use crate::{
    binding::{BindingOwner, BindingView, SavedTerminal},
    controller::TerminalState,
    plugin::TerminalHandle,
    runtime::TerminalSize,
    view::{ActivityScope, TerminalFont, WindowMounts, activity, estimate_terminal_size},
};

pub(super) type SharedState = Rc<OnceCell<Rc<TerminalBinding>>>;

const BACKEND_ACTIVITY_POLL_INTERVAL: Duration = Duration::from_millis(200);

pub(super) trait TerminalBackend: 'static {
    fn revision(&self) -> u64 {
        0
    }
    fn create(&self, agent: Option<TerminalAgentKind>) -> Result<BindingView, String>;
    fn create_with_size(
        &self,
        agent: Option<TerminalAgentKind>,
        _initial_size: TerminalSize,
    ) -> Result<BindingView, String> {
        self.create(agent)
    }
    fn create_with_options(
        &self,
        agent: Option<TerminalAgentKind>,
        initial_size: TerminalSize,
        _initial_colors: Option<[[u8; 3]; 2]>,
    ) -> Result<BindingView, String> {
        self.create_with_size(agent, initial_size)
    }
    fn launch_if_idle(&self, request: u64) -> Result<(), String>;
    fn saved(&self, request: u64) -> Option<SavedTerminal>;
    fn restore(
        &self,
        binding_request: u64,
        authority_request: u64,
        workspace: &WorkspaceKey,
        observation_service: &ServiceId,
        saved: SavedTerminal,
    ) -> Result<Option<BindingView>, String>;
    fn binding(&self, request: u64) -> Option<BindingView>;
    fn binding_by_terminal(&self, _id: &WorkspaceTerminalId) -> Option<BindingView> {
        None
    }
    fn retire_binding(&self, _request: u64) {}
    fn authoritative_live_terminals(
        &self,
        _workspace: &WorkspaceKey,
        _service: &ServiceId,
    ) -> Option<HashSet<WorkspaceTerminalId>> {
        None
    }
    fn active_bindings(&self) -> Vec<BindingView>;
    fn close_state(&self, request: u64) -> Option<TerminalState>;
    fn unopened(&self, request: u64) -> bool;
    fn admit_close(&self, request: u64, prompt: bool) -> Result<Option<Box<dyn CloseJob>>, String>;
}

impl<O: BindingOwner + 'static> TerminalBackend for TerminalHandle<O> {
    fn revision(&self) -> u64 {
        TerminalHandle::revision(self)
    }

    fn create(&self, agent: Option<TerminalAgentKind>) -> Result<BindingView, String> {
        self.create_with_size(agent, TerminalSize::default())
    }

    fn create_with_size(
        &self,
        agent: Option<TerminalAgentKind>,
        initial_size: TerminalSize,
    ) -> Result<BindingView, String> {
        self.create_with_options(agent, initial_size, None)
    }

    fn create_with_options(
        &self,
        agent: Option<TerminalAgentKind>,
        initial_size: TerminalSize,
        initial_colors: Option<[[u8; 3]; 2]>,
    ) -> Result<BindingView, String> {
        let binding = self.admission().create(agent)?;
        if let Some([foreground, background]) = initial_colors {
            binding
                .controller
                .set_default_colors(foreground, background);
        }
        let view = BindingView::from(&binding);
        binding.launch_with_size(initial_size)?;
        Ok(view)
    }

    fn launch_if_idle(&self, request: u64) -> Result<(), String> {
        let Some(binding) = self.retained(request) else {
            return Ok(());
        };
        binding.launch_if_idle()
    }

    fn saved(&self, request: u64) -> Option<SavedTerminal> {
        TerminalHandle::saved(self, request)
    }

    fn restore(
        &self,
        binding_request: u64,
        authority_request: u64,
        workspace: &WorkspaceKey,
        observation_service: &ServiceId,
        saved: SavedTerminal,
    ) -> Result<Option<BindingView>, String> {
        let binding = TerminalHandle::restore(
            self,
            binding_request,
            authority_request,
            workspace,
            observation_service,
            saved,
        )?;
        Ok(Some(BindingView::from(&binding)))
    }

    fn binding(&self, request: u64) -> Option<BindingView> {
        self.retained(request)
            .map(|binding| BindingView::from(&binding))
    }

    fn binding_by_terminal(&self, id: &WorkspaceTerminalId) -> Option<BindingView> {
        TerminalHandle::binding_by_terminal(self, id).map(|binding| BindingView::from(&binding))
    }

    fn retire_binding(&self, request: u64) {
        TerminalHandle::retire_binding(self, request);
    }

    fn authoritative_live_terminals(
        &self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
    ) -> Option<HashSet<WorkspaceTerminalId>> {
        TerminalHandle::authoritative_live_terminals(self, workspace, service)
    }

    fn active_bindings(&self) -> Vec<BindingView> {
        TerminalHandle::active_bindings(self)
            .unwrap_or_default()
            .iter()
            .map(BindingView::from)
            .collect()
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

    fn admit_close(&self, request: u64, prompt: bool) -> Result<Option<Box<dyn CloseJob>>, String> {
        let Some(binding) = self.retained(request) else {
            return Ok(None);
        };
        binding.close(request, prompt)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TerminalActivity {
    pub ledger: Ledger<u64, ActivityScope>,
    pub workspaces: HashMap<u64, WorkspaceKey>,
}

pub(super) struct TerminalBinding {
    pub backend: Option<Rc<dyn TerminalBackend>>,
    pub mounts: WindowMounts,
    pub scope: Signal<ScopeStamp>,
    pub binding_version: Signal<u64>,
    pub activity: Stored<Signal<TerminalActivity>>,
    reading_requests: RefCell<HashSet<u64>>,
    last_backend_activity_poll: Cell<Option<Instant>>,
    last_backend_revision: Cell<u64>,
}

impl TerminalBinding {
    pub(super) fn new(backend: Option<Rc<dyn TerminalBackend>>) -> Rc<Self> {
        let initial_revision = backend.as_ref().map_or(0, |b| b.revision());
        let binding = Rc::new(Self {
            backend,
            mounts: WindowMounts::default(),
            scope: signal(ScopeStamp::default()),
            binding_version: signal(0),
            activity: stored(signal_with(
                TerminalActivity::default(),
                SignalEquals::Never,
            )),
            reading_requests: RefCell::new(HashSet::new()),
            last_backend_activity_poll: Cell::new(None),
            last_backend_revision: Cell::new(initial_revision),
        });
        let weak = Rc::downgrade(&binding);
        effect(move || {
            if let Some(binding) = weak.upgrade() {
                binding.sync_mounted_activity();
            }
        });
        binding
    }

    fn sync_mounted_activity(&self) {
        let updates: Vec<_> = self.mounts.projections().with(|projections| {
            projections
                .iter()
                .map(|(&request, projection)| {
                    let agent = projection.agent.get();
                    let program = projection.program_status.and_then(|status| status.get());
                    let obs = activity(agent.as_deref(), program.as_ref());
                    (request, projection.workspace.clone(), obs)
                })
                .collect()
        });
        if updates.is_empty() {
            return;
        }
        let Some(activity_sig) = self.activity.try_with(|sig| *sig) else {
            return;
        };
        let reading = self.reading_requests.borrow().clone();
        let mut next = activity_sig.get_untracked();
        for (request, workspace, observation) in updates {
            next.workspaces.insert(request, workspace);
            let is_reading = reading.contains(&request);
            match observation {
                Some(obs) => next.ledger.observe(request, obs, is_reading),
                None => next.ledger.release(&request),
            }
        }
        if activity_sig.with_untracked(|current| *current != next) {
            untracked(|| activity_sig.set(next));
        }
    }

    pub(super) fn sync_backend_activity(&self) {
        let Some(backend) = &self.backend else {
            return;
        };
        let Some(activity_sig) = self.activity.try_with(|sig| *sig) else {
            return;
        };
        if self
            .last_backend_activity_poll
            .get()
            .is_some_and(|at| at.elapsed() < BACKEND_ACTIVITY_POLL_INTERVAL)
        {
            return;
        }
        self.last_backend_activity_poll.set(Some(Instant::now()));

        let mounted_requests: HashSet<u64> = self
            .mounts
            .projections()
            .with_untracked(|projections| projections.keys().copied().collect());
        let bindings = backend.active_bindings();
        let live_requests: HashSet<u64> = bindings.iter().map(|b| b.request).collect();
        let reading = self.reading_requests.borrow().clone();
        let mut next = activity_sig.get_untracked();

        for binding in &bindings {
            if mounted_requests.contains(&binding.request) {
                continue;
            }
            let workspace = binding.scope.workspace().clone();
            next.workspaces.insert(binding.request, workspace);
            let obs = binding
                .controller
                .latest()
                .and_then(|view| activity(view.agent.as_deref(), view.program_status.as_ref()));
            let is_reading = reading.contains(&binding.request);
            match obs {
                Some(obs) => next.ledger.observe(binding.request, obs, is_reading),
                None => next.ledger.release(&binding.request),
            }
        }

        let stale: Vec<u64> = next
            .workspaces
            .keys()
            .copied()
            .filter(|req| !mounted_requests.contains(req) && !live_requests.contains(req))
            .collect();
        for req in stale {
            next.ledger.close(&req);
            next.workspaces.remove(&req);
        }

        if activity_sig.with_untracked(|current| *current != next) {
            untracked(|| activity_sig.set(next));
        }
    }

    pub(super) fn set_reading(&self, request: u64, reading: bool) {
        {
            let mut set = self.reading_requests.borrow_mut();
            if reading {
                set.insert(request);
            } else {
                set.remove(&request);
            }
        }
        if reading && let Some(activity_sig) = self.activity.try_with(|sig| *sig) {
            let mut next = activity_sig.get_untracked();
            next.ledger.read(&request);
            if activity_sig.with_untracked(|current| *current != next) {
                untracked(|| activity_sig.set(next));
            }
        }
    }

    pub(super) fn close_activity(&self, request: u64) {
        self.reading_requests.borrow_mut().remove(&request);
        let Some(activity_sig) = self.activity.try_with(|sig| *sig) else {
            return;
        };
        let mut next = activity_sig.get_untracked();
        next.ledger.close(&request);
        next.workspaces.remove(&request);
        if activity_sig.with_untracked(|current| *current != next) {
            untracked(|| activity_sig.set(next));
        }
    }

    pub(super) fn tab_status(&self, request: u64) -> Memo<StatusLight> {
        let activity = self.activity;
        computed(move || {
            activity
                .try_with(|sig| sig.with(|state| state.ledger.indicator(&request).status))
                .unwrap_or(StatusLight::Normal)
        })
    }

    pub(super) fn workspace_statuses(&self) -> HashMap<WorkspaceKey, StatusLight> {
        self.activity
            .try_with(|sig| {
                sig.with(|state| {
                    state
                        .ledger
                        .aggregate_by_group(|req| state.workspaces.get(req).cloned())
                        .into_iter()
                        .filter(|(_, status)| *status != StatusLight::Normal)
                        .collect()
                })
            })
            .unwrap_or_default()
    }

    pub(super) fn open_terminal(
        &self,
        host: &HostBridge,
        agent: Option<TerminalAgentKind>,
        placement: PlacementHint,
    ) -> Result<u64, String> {
        let Some(backend) = &self.backend else {
            return Err("Terminal worker unavailable".to_owned());
        };
        let initial_size = initial_terminal_size(host, placement);
        let theme = crate::view::presentation::Theme::for_current_preset(nsh_core::element::dark());
        let binding = backend.create_with_options(
            agent,
            initial_size,
            Some([theme.foreground, theme.background]),
        )?;
        let request = binding.request;
        let resource_key = binding.scope.terminal().as_str().to_owned();
        self.last_backend_revision.set(backend.revision());
        self.binding_version
            .update(|version| *version = version.wrapping_add(1));
        host.dispatch(HostCommand::OpenPanel {
            slot: SurfaceSlot::Tiling,
            resource: ResourceKey::new(TERMINAL_KIND, resource_key),
            placement,
        });
        Ok(request)
    }

    pub(super) fn poll(&self, scope: &ScopeStamp) {
        let mut changed = false;
        if self.scope.with_untracked(|old| !old.matches(scope)) {
            self.scope.set(scope.clone());
            changed = true;
        }
        if let Some(backend) = &self.backend {
            let revision = backend.revision();
            if self.last_backend_revision.replace(revision) != revision {
                changed = true;
            }
        }
        if changed {
            self.binding_version
                .update(|version| *version = version.wrapping_add(1));
        }
        self.sync_backend_activity();
    }
}

fn initial_terminal_size(host: &HostBridge, placement: PlacementHint) -> TerminalSize {
    let Some(mut bounds) = host.snapshot.bounds.get_untracked() else {
        return TerminalSize::default();
    };
    match placement {
        PlacementHint::SplitRight => bounds[2] *= 0.5,
        PlacementHint::SplitDown => bounds[3] *= 0.5,
        _ => {}
    }
    bounds[3] -= morino_ui_kit::design::dimension::PANE_HEADER;
    let is_compact = host.snapshot.compact.get_untracked();
    let font = if let Some(prefs) = host.service::<ClientPreferencesService>() {
        let (size, line_height) = prefs.mono_typography.get_untracked();
        let size = if is_compact {
            size.saturating_sub(2).max(11)
        } else {
            size
        };
        TerminalFont {
            family: Some(prefs.mono_font_family.get_untracked()),
            size: Some(f64::from(size)),
            line_height_scale: line_height,
        }
    } else {
        let mono = host.snapshot.font_tokens.get_untracked().mono;
        let size = if is_compact {
            (mono.size - 2.0).max(11.0)
        } else {
            mono.size
        };
        TerminalFont {
            family: Some(morino_ui_kit::fonts::DEFAULT_MONO_FONT_STACK.to_owned()),
            size: Some(f64::from(size)),
            ..TerminalFont::default()
        }
    };
    estimate_terminal_size(bounds, &font)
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
        assert!(!registry.register("morino.terminal", worker));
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
        if let Ok(runtime_handle) = Handle::try_current() {
            crate::install_background_runtime(runtime_handle);
        }
        let (handle, feature) = crate::plugin::build::<O>(env);
        let state = TerminalBinding::new(Some(Rc::new(handle)));
        assert!(
            self.state.set(state.clone()).is_ok(),
            "start workers before restoring panels"
        );
        updates.register(move |scope| state.poll(scope));
        HandedOffWorker::<Box<dyn WorkerPlugin>>::boxed(Box::new(feature))
    }
}
