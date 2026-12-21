//! Worker-side Git reader, overview cache, and sidebar scan coordination.

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_sync::PoisonExt;
use octarium_ui_core::ipc::request::Requests;
use octarium_ui_core::runtime::{
    activity::ClientActivityMode,
    prewarm::{PrewarmEntry, Prewarms},
    scope::{PrewarmTarget, ScopeAttachment, WorkspaceCatalog},
    tasks::TaskKey,
    worker::{WorkerEvent, WorkerHost, WorkerPlugin},
};
use tokio::sync::mpsc::{self, error::TryRecvError};

use super::publication::{GitPublication, Publisher};
use crate::{
    ipc::RemoteGit,
    local_summary::{CompletedSweep, WorkspaceLocation},
    overview::{Observation, ObservationTurn, OverviewKey, Prewarm, register_workspace},
    reader::{GitIntent, GitScope, GitView, WorkspaceGitSummary},
    runtime::{Foreground, Runtime},
};

struct ForegroundBinding {
    request: u64,
    service: ServiceId,
    workspace: WorkspaceKey,
    root: PathBuf,
    requests: Arc<Requests>,
    observation: Observation,
}

pub(super) struct GitFeature {
    runtime: Runtime,
    intents: mpsc::Receiver<GitIntent>,
    foreground: Option<ForegroundBinding>,
    prewarms: Prewarms<Prewarm>,
    catalog: WorkspaceCatalog,
    pending_sweeps: Arc<Mutex<VecDeque<CompletedSweep>>>,
    published_view: GitView,
    summaries: HashMap<WorkspaceKey, WorkspaceGitSummary>,
    publisher: Publisher,
    request: Arc<AtomicU64>,
    activity: ClientActivityMode,
}

impl PrewarmEntry for Prewarm {
    fn is_settled(&self) -> bool {
        Prewarm::is_settled(self)
    }

    fn cancel(&mut self) {
        Prewarm::cancel(self);
    }
}

impl GitFeature {
    pub(super) fn new(
        runtime: Runtime,
        intents: mpsc::Receiver<GitIntent>,
        publisher: Publisher,
        request: Arc<AtomicU64>,
    ) -> Self {
        Self {
            runtime,
            intents,
            foreground: None,
            prewarms: Prewarms::default(),
            catalog: WorkspaceCatalog::default(),
            pending_sweeps: Arc::default(),
            published_view: GitView::default(),
            summaries: HashMap::new(),
            publisher,
            request,
            activity: ClientActivityMode::ForegroundActive,
        }
    }

    fn current_scope(&self, active_request: u64) -> octarium_ui_core::runtime::scope::ScopeStamp {
        match &self.foreground {
            Some(fg) => octarium_ui_core::runtime::scope::ScopeStamp {
                request: fg.request,
                service: Some(fg.service.clone()),
                workspace: Some(fg.workspace.clone()),
            },
            None => octarium_ui_core::runtime::scope::ScopeStamp {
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
        self.publisher
            .publish(self.current_scope(active_request), next)
    }

    fn withdraw_foreground(&mut self, active_request: u64, retain_view: bool) {
        let foreground = self.foreground.as_mut().map(|fg| Foreground {
            service: &fg.service,
            observation: &mut fg.observation,
        });
        let current = || active_request;
        let registration = self
            .runtime
            .register(&current, foreground, &mut self.published_view);
        if retain_view {
            registration.withdraw_retaining_view();
        } else {
            registration.withdraw();
            self.published_view = GitView::default();
        }
        self.foreground = None;
    }

    fn maybe_refresh_summaries(&mut self, host: &mut dyn WorkerHost, now: Instant) {
        if self.activity.is_background_or_suspended() {
            return;
        }
        let workspaces = self.catalog.workspaces.iter().map(|row| WorkspaceLocation {
            key: &row.key,
            root: &row.root,
            local: row.local,
        });
        let pending = self.pending_sweeps.clone();
        let tasks = host.tasks();
        self.runtime.refresh_summaries(
            self.catalog.connected,
            workspaces,
            &self.catalog.backend_requests,
            now,
            |scan| {
                tasks.cancel_owner("git:summary");
                if let Some(scan) = scan {
                    tasks.spawn(TaskKey::new("git:summary", 0), async move {
                        if let Some(sweep) = scan.run().await {
                            pending.lock_or_recover().push_back(sweep);
                        }
                    });
                }
            },
        );
    }

    fn on_scope_attached(&mut self, scope: &ScopeAttachment<'_>) {
        if self.foreground.is_some() {
            self.withdraw_foreground(scope.request, scope.reconnecting);
        }
        let service = RemoteGit::new(
            scope.requests.clone(),
            scope.workspace.clone(),
            scope.map_request_error,
        )
        .service();
        let git_scope = GitScope {
            workspace: scope.workspace.clone(),
            request: scope.request,
            incarnation: scope.incarnation,
        };
        if scope.reconnecting {
            self.runtime.attach_retaining_view(
                git_scope,
                scope.service.clone(),
                service,
                scope.root.to_path_buf(),
                &mut self.published_view,
            );
        } else {
            self.runtime.attach(
                git_scope,
                scope.service.clone(),
                service,
                scope.root.to_path_buf(),
                &mut self.published_view,
            );
        }
        self.foreground = Some(ForegroundBinding {
            request: scope.request,
            service: scope.service.clone(),
            workspace: scope.workspace.clone(),
            root: scope.root.to_path_buf(),
            requests: scope.requests.clone(),
            observation: Observation::default(),
        });
        self.publish(scope.request);
    }

    fn on_scope_revealed(&mut self, scope: &ScopeAttachment<'_>) {
        self.runtime.reveal(&OverviewKey {
            service: scope.service.clone(),
            workspace: scope.workspace.clone(),
            root: scope.root.to_path_buf(),
        });
        self.publish(scope.request);
    }

    fn on_scope_detached(
        &mut self,
        reason: octarium_ui_core::runtime::worker::DetachReason,
        active_request: u64,
    ) {
        let retain_view = matches!(
            reason,
            octarium_ui_core::runtime::worker::DetachReason::LinkLost
                | octarium_ui_core::runtime::worker::DetachReason::Reconnect
                | octarium_ui_core::runtime::worker::DetachReason::Parked
        );
        self.withdraw_foreground(active_request, retain_view);
        self.publish(active_request);
    }

    fn on_prewarm_start(&mut self, target: &PrewarmTarget<'_>) {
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
            .insert(target.workspace.clone(), target.service.clone(), prewarm);
    }

    fn on_prewarm_poll(
        &mut self,
        workspace: &WorkspaceKey,
        service: &ServiceId,
        host: &mut dyn WorkerHost,
    ) {
        let Some(mut prewarm) = self.prewarms.take(workspace, service) else {
            return;
        };
        self.runtime
            .poll_prewarm(&mut prewarm, host.tasks().waker());
        self.prewarms
            .put(workspace.clone(), service.clone(), prewarm);
    }

    fn on_workspace_archived(&mut self, key: &WorkspaceKey, active_request: u64) {
        self.summaries.remove(key);
        self.prewarms.retain_workspace(key);
        if self
            .foreground
            .as_ref()
            .is_some_and(|fg| &fg.workspace == key)
        {
            self.withdraw_foreground(active_request, false);
        }
        self.publish(active_request);
    }

    fn on_shutdown(&mut self, active_request: u64, host: &mut dyn WorkerHost) {
        host.tasks().cancel_owner("git:summary");
        while self.intents.try_recv().is_ok() {}
        self.prewarms.drain_cancel();
        self.withdraw_foreground(active_request, false);
        self.publish(active_request);
    }
}

impl WorkerPlugin for GitFeature {
    fn id(&self) -> &'static str {
        "octarium.git"
    }

    fn event(&mut self, event: WorkerEvent<'_>, host: &mut dyn WorkerHost) {
        match event {
            WorkerEvent::ScopeAttached { scope } => self.on_scope_attached(scope),
            WorkerEvent::ScopeRevealed { scope } => self.on_scope_revealed(scope),
            WorkerEvent::ScopeDetached { reason, .. } => {
                self.on_scope_detached(reason, host.request());
            }
            WorkerEvent::PrewarmStart { target } => self.on_prewarm_start(target),
            WorkerEvent::PrewarmPoll { workspace, service } => {
                self.on_prewarm_poll(workspace, service, host);
            }
            WorkerEvent::PrewarmCancel { workspace, service } => {
                self.prewarms.cancel(workspace, service);
            }
            WorkerEvent::CatalogUpdated { catalog } => {
                self.catalog = catalog.clone();
                let before = self.summaries.len();
                self.summaries
                    .retain(|key, _| catalog.workspaces.iter().any(|row| &row.key == key));
                if self.summaries.len() != before {
                    self.publish(host.request());
                }
                self.maybe_refresh_summaries(host, Instant::now());
            }
            WorkerEvent::ActivityChanged(mode) => {
                self.activity = mode;
            }
            WorkerEvent::Revalidate { .. } => {
                if let Some(fg) = &mut self.foreground {
                    fg.observation.request_reopen();
                }
                self.runtime.invalidate_summaries();
                self.maybe_refresh_summaries(host, Instant::now());
            }
            WorkerEvent::MemoryWarning => {
                self.runtime.clear_cache();
            }
            WorkerEvent::Archived { key } => self.on_workspace_archived(key, host.request()),
            WorkerEvent::Shutdown => self.on_shutdown(host.request(), host),
            WorkerEvent::Connected
            | WorkerEvent::SelectStarted { .. }
            | WorkerEvent::LocaleChanged(_) => {}
        }
    }

    fn poll(&mut self, host: &mut dyn WorkerHost) -> bool {
        let active_request = host.request();
        let current_request = self.request.load(Ordering::Acquire);
        let sweeps: Vec<_> = self.pending_sweeps.lock_or_recover().drain(..).collect();
        let catalog = &self.catalog;
        for sweep in sweeps {
            self.runtime.apply_summaries(
                sweep,
                |key, root| {
                    catalog
                        .workspaces
                        .iter()
                        .any(|row| &row.key == key && row.root == root)
                },
                &mut self.summaries,
            );
        }
        if !host.stopping() {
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
                        request: active_request,
                        current_request: &|| current_request,
                        waker: host.tasks().waker(),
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
            self.maybe_refresh_summaries(host, Instant::now());
            for _ in 0..16 {
                match self.intents.try_recv() {
                    Ok(intent) => {
                        let writes = self
                            .runtime
                            .register(
                                &|| current_request,
                                self.foreground.as_mut().map(|fg| Foreground {
                                    service: &fg.service,
                                    observation: &mut fg.observation,
                                }),
                                &mut self.published_view,
                            )
                            .submit(intent);
                        if writes {
                            self.maybe_refresh_summaries(host, Instant::now());
                        }
                    }
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                }
            }
        }
        self.runtime
            .register(
                &|| current_request,
                self.foreground.as_mut().map(|fg| Foreground {
                    service: &fg.service,
                    observation: &mut fg.observation,
                }),
                &mut self.published_view,
            )
            .tick(active_request);
        self.publish(active_request)
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.foreground
            .as_ref()
            .and_then(|fg| fg.observation.next_deadline())
    }

    fn settled(&self) -> bool {
        self.foreground.is_none()
    }

    fn finished(&mut self) {
        while self.intents.try_recv().is_ok() {}
        self.prewarms.drain_cancel();
    }
}
