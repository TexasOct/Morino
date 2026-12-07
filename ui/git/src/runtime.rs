//! Foreground runtime policy over the workspace and publication bound by the host.
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, atomic::Ordering},
    task::Waker,
    time::Instant,
};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_sync::PoisonExt;
use octarium_ui_ipc::request::Requests;
use octarium_ui_runtime::{
    feature::{FeatureRuntime, PollContext, RuntimeEnv},
    scope::{
        DetachReason, PrewarmTarget, PublicationSlot, ScopeAttachment, ScopeStamp, Scoped,
        WorkspaceCatalog,
    },
    tasks::TaskKey,
};
use tokio::sync::mpsc::{self, error::TryRecvError};

use crate::{
    ipc::RemoteGit,
    local_summary::{CompletedSweep, Scan, Sweep, WorkspaceLocation},
    overview::{
        Observation, ObservationTurn, OverviewCache, OverviewKey, Prewarm, WorkspaceRegistration,
        register_workspace,
    },
    port::GitService,
    reader::{
        GitAction, GitIntent, GitReader, GitScope, GitView, OverviewDemand, WorkspaceGitSummary,
    },
    view::git::Submit,
};

#[derive(Clone, Default, PartialEq)]
pub struct GitPublication {
    pub view: GitView,
    pub summaries: HashMap<WorkspaceKey, WorkspaceGitSummary>,
}

#[derive(Clone)]
pub struct GitHandle {
    env: RuntimeEnv,
    demand: OverviewDemand,
    intents: mpsc::Sender<GitIntent>,
    slot: Arc<PublicationSlot<GitPublication>>,
    latest: Arc<Mutex<GitPublication>>,
}

impl GitHandle {
    pub fn set_demand(&self, request: u64, service: Option<ServiceId>) {
        let live = self.env.current_request();
        if self.demand.update(live, request, service) {
            self.env.wake_worker();
        }
    }

    pub fn submit(&self, intent: GitIntent) -> Result<(), String> {
        if self.env.current_request() != Some(intent.scope.request) {
            return Err("Git connection changed".into());
        }
        self.intents
            .try_send(intent)
            .map_err(|_| "Git command mailbox busy or unavailable".to_owned())?;
        self.env.wake_worker();
        Ok(())
    }

    pub fn submit_callback(&self) -> Submit {
        let handle = self.clone();
        Rc::new(move |intent| handle.submit(intent))
    }

    pub fn try_take(&self) -> Option<Scoped<GitPublication>> {
        self.slot.try_take()
    }

    pub fn snapshot(&self) -> GitPublication {
        self.latest.lock_or_recover().clone()
    }
}

pub fn install(env: &RuntimeEnv) -> std::io::Result<(GitHandle, Box<dyn FeatureRuntime>)> {
    let runtime = Runtime::start()?;
    let demand = runtime.demand();
    let (tx, intents) = mpsc::channel(16);
    let slot = Arc::new(PublicationSlot::new(env.ui_wake.clone()));
    let latest = Arc::new(Mutex::new(GitPublication::default()));
    let handle = GitHandle {
        env: env.clone(),
        demand,
        intents: tx,
        slot: slot.clone(),
        latest: latest.clone(),
    };
    let feature = Box::new(GitFeature {
        runtime,
        intents,
        foreground: None,
        prewarms: HashMap::new(),
        catalog: WorkspaceCatalog::default(),
        pending_sweeps: Arc::default(),
        published_view: GitView::default(),
        summaries: HashMap::new(),
        slot,
        latest,
    });
    Ok((handle, feature))
}

struct ForegroundBinding {
    request: u64,
    service: ServiceId,
    workspace: WorkspaceKey,
    root: PathBuf,
    requests: Arc<Requests>,
    observation: Observation,
}

struct GitFeature {
    runtime: Runtime,
    intents: mpsc::Receiver<GitIntent>,
    foreground: Option<ForegroundBinding>,
    prewarms: HashMap<(WorkspaceKey, ServiceId), Prewarm>,
    catalog: WorkspaceCatalog,
    pending_sweeps: Arc<Mutex<VecDeque<CompletedSweep>>>,
    published_view: GitView,
    summaries: HashMap<WorkspaceKey, WorkspaceGitSummary>,
    slot: Arc<PublicationSlot<GitPublication>>,
    latest: Arc<Mutex<GitPublication>>,
}

impl GitFeature {
    fn current_scope(&self, active_request: u64) -> ScopeStamp {
        match &self.foreground {
            Some(fg) => ScopeStamp {
                request: fg.request,
                service: Some(fg.service.clone()),
                workspace: Some(fg.workspace.clone()),
            },
            None => ScopeStamp {
                request: active_request,
                service: None,
                workspace: None,
            },
        }
    }

    fn publish(&mut self, active_request: u64) -> bool {
        self.runtime.publish(&mut self.published_view);
        let next = GitPublication {
            view: self.published_view.clone(),
            summaries: self.summaries.clone(),
        };
        let mut latest = self.latest.lock_or_recover();
        if *latest == next {
            return false;
        }
        *latest = next.clone();
        drop(latest);
        self.slot.publish(self.current_scope(active_request), next);
        true
    }

    fn withdraw_foreground(&mut self, active_request: u64) {
        let foreground = self.foreground.as_mut().map(|fg| Foreground {
            service: &fg.service,
            observation: &mut fg.observation,
        });
        self.runtime
            .register(&|| active_request, foreground, &mut self.published_view)
            .withdraw();
        self.foreground = None;
        self.published_view = GitView::default();
    }

    fn maybe_refresh_summaries(&mut self, ctx: &mut PollContext<'_>) {
        let workspaces = self.catalog.workspaces.iter().map(|row| WorkspaceLocation {
            key: &row.key,
            root: &row.root,
            local: row.local,
        });
        let pending = self.pending_sweeps.clone();
        self.runtime
            .refresh_summaries(self.catalog.connected, workspaces, ctx.now, |scan| {
                ctx.tasks.cancel_owner("git:summary");
                if let Some(scan) = scan {
                    ctx.tasks.spawn(TaskKey::new("git:summary", 0), async move {
                        if let Some(sweep) = scan.run().await {
                            pending.lock_or_recover().push_back(sweep);
                        }
                    });
                }
            });
    }
}

impl FeatureRuntime for GitFeature {
    fn id(&self) -> &'static str {
        "git"
    }

    fn on_scope_attached(
        &mut self,
        scope: &ScopeAttachment<'_>,
        _ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        if self.foreground.is_some() {
            self.withdraw_foreground(scope.request);
        }
        let service = RemoteGit::new(
            scope.requests.clone(),
            scope.workspace.clone(),
            scope.map_request_error,
        )
        .service();
        self.runtime.attach(
            GitScope {
                workspace: scope.workspace.clone(),
                request: scope.request,
                incarnation: scope.incarnation,
            },
            scope.service.clone(),
            service,
            scope.root.to_path_buf(),
            &mut self.published_view,
        );
        self.foreground = Some(ForegroundBinding {
            request: scope.request,
            service: scope.service.clone(),
            workspace: scope.workspace.clone(),
            root: scope.root.to_path_buf(),
            requests: scope.requests.clone(),
            observation: Observation::default(),
        });
        self.publish(scope.request);
        Ok(())
    }

    fn on_scope_revealed(&mut self, scope: &ScopeAttachment<'_>, _ctx: &mut PollContext<'_>) {
        self.runtime.reveal(&OverviewKey {
            service: scope.service.clone(),
            workspace: scope.workspace.clone(),
            root: scope.root.to_path_buf(),
        });
        self.publish(scope.request);
    }

    fn on_scope_detached(
        &mut self,
        _reason: DetachReason,
        ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        self.withdraw_foreground(ctx.active_request);
        self.publish(ctx.active_request);
        Ok(())
    }

    fn on_prewarm_start(&mut self, target: &PrewarmTarget<'_>, _ctx: &mut PollContext<'_>) {
        let key = OverviewKey {
            service: target.service.clone(),
            workspace: target.workspace.clone(),
            root: target.root.to_path_buf(),
        };
        let prewarm = register_workspace(
            target.requests,
            target.requests.lane(),
            target.service.clone(),
            target.workspace,
        )
        .prewarm(key);
        self.prewarms
            .insert((target.workspace.clone(), target.service.clone()), prewarm);
    }

    fn on_prewarm_poll(
        &mut self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        ctx: &mut PollContext<'_>,
    ) -> bool {
        let key = (workspace.clone(), service.clone());
        let Some(prewarm) = self.prewarms.get_mut(&key) else {
            return true;
        };
        self.runtime.poll_prewarm(prewarm, ctx.tasks.waker());
        if prewarm.is_settled() {
            self.prewarms.remove(&key);
            true
        } else {
            false
        }
    }

    fn on_prewarm_cancel(&mut self, workspace: &WorkspaceKey, service: &ServiceId) {
        if let Some(mut prewarm) = self.prewarms.remove(&(workspace.clone(), service.clone())) {
            prewarm.cancel();
        }
    }

    fn on_catalog_updated(&mut self, catalog: &WorkspaceCatalog, ctx: &mut PollContext<'_>) {
        self.catalog = catalog.clone();
        self.maybe_refresh_summaries(ctx);
    }

    fn on_workspace_archived(&mut self, key: &WorkspaceKey, ctx: &mut PollContext<'_>) {
        self.summaries.remove(key);
        self.prewarms.retain(|(ws, _), prewarm| {
            if ws == key {
                prewarm.cancel();
                false
            } else {
                true
            }
        });
        if self
            .foreground
            .as_ref()
            .is_some_and(|fg| &fg.workspace == key)
        {
            self.withdraw_foreground(ctx.active_request);
        }
        self.publish(ctx.active_request);
    }

    fn poll(&mut self, ctx: &mut PollContext<'_>) -> bool {
        let sweeps: Vec<_> = self.pending_sweeps.lock_or_recover().drain(..).collect();
        for sweep in sweeps {
            self.runtime.apply_summaries(
                sweep,
                |key, root| {
                    self.catalog
                        .workspaces
                        .iter()
                        .any(|row| &row.key == key && row.root == root)
                },
                &mut self.summaries,
            );
        }
        if !ctx.stopping {
            if let Some(fg) = &mut self.foreground {
                let key = OverviewKey {
                    service: fg.service.clone(),
                    workspace: fg.workspace.clone(),
                    root: fg.root.clone(),
                };
                self.runtime.poll_overview(
                    &mut fg.observation,
                    ObservationTurn {
                        key,
                        request: ctx.active_request,
                        current_request: &|| ctx.current_request.load(Ordering::Acquire),
                        waker: ctx.tasks.waker(),
                    },
                    register_workspace(
                        &fg.requests,
                        fg.requests.lane(),
                        fg.service.clone(),
                        &fg.workspace,
                    ),
                    &mut self.summaries,
                );
            }
            self.maybe_refresh_summaries(ctx);
            for _ in 0..16 {
                match self.intents.try_recv() {
                    Ok(intent) => {
                        let writes = self
                            .runtime
                            .register(
                                &|| ctx.current_request.load(Ordering::Acquire),
                                self.foreground.as_mut().map(|fg| Foreground {
                                    service: &fg.service,
                                    observation: &mut fg.observation,
                                }),
                                &mut self.published_view,
                            )
                            .submit(intent);
                        if writes {
                            self.maybe_refresh_summaries(ctx);
                        }
                    }
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                }
            }
        }
        self.runtime
            .register(
                &|| ctx.current_request.load(Ordering::Acquire),
                self.foreground.as_mut().map(|fg| Foreground {
                    service: &fg.service,
                    observation: &mut fg.observation,
                }),
                &mut self.published_view,
            )
            .tick(ctx.active_request);
        self.publish(ctx.active_request)
    }

    fn on_shutdown(&mut self, ctx: &mut PollContext<'_>) {
        ctx.tasks.cancel_owner("git:summary");
        while self.intents.try_recv().is_ok() {}
        for (_, mut prewarm) in self.prewarms.drain() {
            prewarm.cancel();
        }
        self.withdraw_foreground(ctx.active_request);
        self.publish(ctx.active_request);
    }
}

/// The mounted ingress shares the worker's request epoch. Admission here only
/// acknowledges mailbox delivery; the receiver validates foreground authority.
pub fn register_intents(
    current_request: impl Fn() -> Option<u64> + 'static,
    enqueue: impl Fn(GitIntent) -> bool + 'static,
) -> Submit {
    Rc::new(move |intent| {
        if current_request() != Some(intent.scope.request) {
            return Err("Git connection changed".into());
        }
        if !enqueue(intent) {
            return Err("Git command mailbox busy or unavailable".into());
        }
        Ok(())
    })
}

pub struct Foreground<'a> {
    pub service: &'a ServiceId,
    pub observation: &'a mut Observation,
}

pub struct Runtime {
    demand: OverviewDemand,
    reader: GitReader,
    cache: OverviewCache,
    sweep: Sweep,
}

impl Runtime {
    pub fn start() -> std::io::Result<Self> {
        Ok(Self {
            demand: OverviewDemand::default(),
            reader: GitReader::start()?,
            cache: OverviewCache::default(),
            sweep: Sweep::default(),
        })
    }

    pub fn demand(&self) -> OverviewDemand {
        self.demand.clone()
    }

    pub fn register<'a>(
        &'a mut self,
        current_request: &'a dyn Fn() -> u64,
        foreground: Option<Foreground<'a>>,
        published: &'a mut GitView,
    ) -> Registration<'a> {
        Registration {
            current_request,
            demand: &self.demand,
            foreground,
            reader: &mut self.reader,
            sweep: &mut self.sweep,
            published,
        }
    }

    pub fn attach(
        &mut self,
        scope: GitScope,
        service_id: ServiceId,
        service: GitService,
        root: PathBuf,
        published: &mut GitView,
    ) {
        self.reader.attach(scope, service_id, service, root);
        *published = self.reader.view.clone();
    }

    pub fn reveal(&mut self, key: &OverviewKey) {
        self.cache.reveal(key, &mut self.reader);
    }

    pub fn publish(&self, published: &mut GitView) -> bool {
        if *published == self.reader.view {
            return false;
        }
        *published = self.reader.view.clone();
        true
    }

    pub fn poll_overview(
        &mut self,
        observation: &mut Observation,
        turn: ObservationTurn<'_>,
        source: WorkspaceRegistration<'_>,
        summaries: &mut HashMap<WorkspaceKey, WorkspaceGitSummary>,
    ) {
        observation.poll(
            turn,
            &self.demand,
            || source.open(),
            &mut self.reader,
            &mut self.cache,
            summaries,
        );
    }

    pub fn poll_prewarm(&mut self, prewarm: &mut Prewarm, waker: &Waker) {
        prewarm.poll(&mut self.cache, waker);
    }

    pub fn refresh_summaries<'a>(
        &mut self,
        connected: bool,
        workspaces: impl Iterator<Item = WorkspaceLocation<'a>>,
        now: Instant,
        replace: impl FnOnce(Option<Scan>),
    ) {
        self.sweep.refresh(connected, workspaces, now, replace);
    }

    pub fn apply_summaries(
        &self,
        sweep: CompletedSweep,
        is_current: impl Fn(&WorkspaceKey, &Path) -> bool,
        summaries: &mut HashMap<WorkspaceKey, WorkspaceGitSummary>,
    ) -> bool {
        self.sweep.apply(sweep, is_current, summaries)
    }
}

/// The Git runtime registered against the host's current workspace turn.
pub struct Registration<'a> {
    current_request: &'a dyn Fn() -> u64,
    demand: &'a OverviewDemand,
    foreground: Option<Foreground<'a>>,
    reader: &'a mut GitReader,
    sweep: &'a mut Sweep,
    published: &'a mut GitView,
}

impl Registration<'_> {
    fn admits(&self, request: u64) -> bool {
        (self.current_request)() == request
            && self.foreground.as_ref().is_some_and(|foreground| {
                foreground
                    .observation
                    .admits(self.demand, request, foreground.service)
            })
    }

    /// Returns whether the dispatched write needs a new sidebar scan.
    pub fn submit(self, intent: GitIntent) -> bool {
        if !self.admits(intent.scope.request) {
            return false;
        }
        let writes = matches!(
            intent.action,
            GitAction::Init(_) | GitAction::Mutate(_) | GitAction::FirstCommit { .. }
        );
        let previous_generation = self.reader.view.generation;
        self.reader.submit(intent);
        *self.published = self.reader.view.clone();
        let refresh = writes && self.reader.view.generation != previous_generation;
        if refresh {
            self.sweep.invalidate();
        }
        refresh
    }

    pub fn tick(self, request: u64) -> bool {
        self.admits(request) && self.reader.tick()
    }

    pub fn withdraw(self) {
        if let Some(foreground) = self.foreground {
            *foreground.observation = Observation::default();
        }
        self.reader.withdraw();
        *self.published = GitView::default();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::atomic::{AtomicBool, AtomicU64},
        task::Waker,
    };

    use octarium_api::{BackendError, BackendId, WorkspaceKey};
    use octarium_domain::workspace::WorkspaceId;
    use octarium_protocol::{Epoch, Limits, ServerIdentity};
    use octarium_transport::TransportError;
    use octarium_ui_ipc::{
        control_lane::ControlLane,
        outbound::Outbound,
        request::{RequestError, Requests},
    };
    use octarium_ui_runtime::tasks::TaskRunner;
    use tokio::sync::Notify;

    use super::*;
    use crate::{
        overview::{ObservationTurn, OverviewKey},
        reader::GitScope,
        setup::SetupStep,
    };

    struct DummyTransport;

    impl octarium_transport::Transport for DummyTransport {
        fn send(&mut self, _frame: &[u8]) -> Result<(), TransportError> {
            Ok(())
        }

        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            Err(TransportError::Closed)
        }
    }

    fn test_requests() -> Arc<Requests> {
        let lane = Arc::new(ControlLane::new(Box::new(DummyTransport), |_| Vec::new()));
        let outbound = Arc::new(Outbound::new(
            Box::new(DummyTransport),
            Limits::default(),
            lane,
        ));
        Arc::new(Requests::new(
            outbound,
            ServerIdentity {
                backend_id: "git-plugin".to_owned(),
                epoch: Epoch(1),
                hostname: None,
            },
        ))
    }

    fn test_map_error(error: RequestError) -> BackendError {
        BackendError::new(octarium_api::ErrorCode::Closed, error.to_string())
    }

    #[test]
    fn install_wires_handle_and_feature_lifecycle() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let env = RuntimeEnv {
                request: Arc::new(AtomicU64::new(5)),
                stop: Arc::new(AtomicBool::new(false)),
                worker_notify: Arc::new(Notify::new()),
                ui_wake: Arc::new(Notify::new()),
                client_directory: PathBuf::new(),
            };
            let (handle, mut feature) = install(&env).unwrap();
            let requests = test_requests();
            let service = ServiceId {
                backend: BackendId::parse(&requests.server().backend_id).unwrap(),
                epoch: requests.server().epoch.0,
            };
            let workspace = WorkspaceKey {
                backend: service.backend.clone(),
                workspace: WorkspaceId::new(),
            };

            let mut tasks = TaskRunner::default();
            let mut ctx = PollContext {
                now: Instant::now(),
                stopping: false,
                active_request: 5,
                current_request: &env.request,
                scope_healthy: true,
                tasks: &mut tasks,
                ui_wake: &env.ui_wake,
            };

            let owner: Arc<dyn std::any::Any + Send + Sync> = Arc::new(());
            let attachment = ScopeAttachment {
                request: 5,
                incarnation: 1,
                service: &service,
                daemon_service: &service,
                workspace: &workspace,
                root: Path::new("/repo"),
                requests: &requests,
                owner: &owner,
                store: None,
                reconnecting: false,
                restore_hints: &[],
                map_request_error: test_map_error,
            };
            feature.on_scope_attached(&attachment, &mut ctx).unwrap();

            let initial = handle.try_take().expect("attach publishes scope");
            assert_eq!(initial.scope.request, 5);
            assert_eq!(initial.value.view.scope.as_ref().unwrap().request, 5);

            handle.set_demand(5, Some(service.clone()));
            feature.poll(&mut ctx);
            let generation = handle.snapshot().view.generation;

            // Stale request must be rejected at handle ingress.
            let stale_intent = GitIntent {
                scope: GitScope {
                    workspace: workspace.clone(),
                    request: 4,
                    incarnation: 1,
                },
                generation,
                action: GitAction::DismissSetup(SetupStep::Worktree),
            };
            assert!(handle.submit(stale_intent).is_err());

            let valid_intent = GitIntent {
                scope: GitScope {
                    workspace,
                    request: 5,
                    incarnation: 1,
                },
                generation,
                action: GitAction::DismissSetup(SetupStep::Worktree),
            };
            handle.submit(valid_intent).unwrap();
            assert!(feature.poll(&mut ctx));
            let updated = handle.try_take().expect("dismiss updates view");
            assert!(updated.value.view.setup.dismissed_worktree);

            feature
                .on_scope_detached(DetachReason::Navigate, &mut ctx)
                .unwrap();
            let detached = handle.try_take().expect("detach clears view");
            assert!(detached.value.view.scope.is_none());

            feature.on_shutdown(&mut ctx);
            assert!(feature.is_settled());
        });
    }

    #[test]
    fn submit_requires_current_request_service_and_visible_generation() {
        let service = ServiceId {
            backend: BackendId::parse("git-runtime").unwrap(),
            epoch: 1,
        };
        let workspace = WorkspaceKey {
            backend: service.backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let scope = GitScope {
            workspace: workspace.clone(),
            request: 17,
            incarnation: 1,
        };
        let mut runtime = Runtime::start().unwrap();
        let demand = runtime.demand();
        let mut observation = Observation::default();
        assert!(!demand.update(None, 17, Some(service.clone())));
        assert!(!demand.update(Some(18), 17, Some(service.clone())));
        assert!(demand.update(Some(17), 17, Some(service.clone())));
        observation.poll(
            ObservationTurn {
                key: OverviewKey {
                    service: service.clone(),
                    workspace,
                    root: "/repo".into(),
                },
                request: 17,
                current_request: &|| 17,
                waker: Waker::noop(),
            },
            &demand,
            || {
                Err(RequestError::Closed(
                    "fixture has no overview stream".into(),
                ))
            },
            &mut runtime.reader,
            &mut runtime.cache,
            &mut Default::default(),
        );
        runtime.reader.view.scope = Some(scope.clone());
        let intent = GitIntent {
            scope,
            generation: runtime.reader.view.generation,
            action: GitAction::DismissSetup(SetupStep::Worktree),
        };
        let mut submit = |current_request, service| {
            runtime.reader.view.setup.dismissed_worktree = false;
            let mut published = GitView::default();
            assert!(
                !runtime
                    .register(
                        &|| current_request,
                        Some(Foreground {
                            service,
                            observation: &mut observation
                        }),
                        &mut published,
                    )
                    .submit(intent.clone())
            );
            published.setup.dismissed_worktree
        };
        let other_service = ServiceId {
            epoch: 2,
            ..service.clone()
        };
        assert!(!submit(18, &service));
        assert!(!submit(17, &other_service));
        assert!(submit(17, &service));
        assert!(demand.update(Some(17), 17, None));
        assert!(demand.update(Some(17), 17, Some(service.clone())));
        assert!(!submit(17, &service));
    }
}
