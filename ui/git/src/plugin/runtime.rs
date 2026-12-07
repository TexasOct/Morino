//! Worker-side `FeatureRuntime` implementation for Git.

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, atomic::Ordering},
};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_sync::PoisonExt;
use octarium_ui_ipc::request::Requests;
use octarium_ui_plugin::api::{
    runtime::{FeatureRuntime, PollContext, PrewarmEvent, TaskKey},
    scope::{DetachReason, ScopeAttachment, WorkspaceCatalog},
};
use octarium_ui_runtime::{
    prewarm::{PrewarmEntry, Prewarms},
    scope::ScopeStamp,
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
        }
    }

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
        self.publisher
            .publish(self.current_scope(active_request), next)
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

    fn on_prewarm(&mut self, event: PrewarmEvent<'_>, ctx: &mut PollContext<'_>) -> bool {
        match event {
            PrewarmEvent::Start(target) => {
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
                self.prewarms.insert(
                    target.workspace.clone(),
                    target.service.clone(),
                    prewarm,
                );
                true
            }
            PrewarmEvent::Poll { workspace, service } => {
                let Some(mut prewarm) = self.prewarms.take(workspace, service) else {
                    return true;
                };
                self.runtime.poll_prewarm(&mut prewarm, ctx.tasks.waker());
                self.prewarms
                    .put(workspace.clone(), service.clone(), prewarm)
            }
            PrewarmEvent::Cancel { workspace, service } => {
                self.prewarms.cancel(workspace, service);
                true
            }
        }
    }

    fn on_catalog_updated(&mut self, catalog: &WorkspaceCatalog, ctx: &mut PollContext<'_>) {
        self.catalog = catalog.clone();
        self.maybe_refresh_summaries(ctx);
    }

    fn on_workspace_archived(&mut self, key: &WorkspaceKey, ctx: &mut PollContext<'_>) {
        self.summaries.remove(key);
        self.prewarms.retain_workspace(key);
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
        self.prewarms.drain_cancel();
        self.withdraw_foreground(ctx.active_request);
        self.publish(ctx.active_request);
    }
}
