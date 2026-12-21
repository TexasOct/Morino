//! Worker-side Git reader, overview cache, and sidebar scan coordination.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    task::Waker,
    time::Instant,
};

use octarium_api::{ServiceId, WorkspaceKey};

use crate::{
    local_summary::{CompletedSweep, Scan, Sweep, WorkspaceLocation},
    overview::{
        Observation, ObservationTurn, OverviewCache, OverviewKey, Prewarm, WorkspaceRegistration,
    },
    port::GitService,
    reader::{
        GitAction, GitIntent, GitReader, GitScope, GitView, OverviewDemand, WorkspaceGitSummary,
    },
    view::git::Submit,
};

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

    pub fn attach_retaining_view(
        &mut self,
        scope: GitScope,
        service_id: ServiceId,
        service: GitService,
        root: PathBuf,
        published: &mut GitView,
    ) {
        self.reader
            .attach_retaining_view(scope, service_id, service, root);
        *published = self.reader.view.clone();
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

    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    pub fn invalidate_summaries(&mut self) {
        self.sweep.invalidate();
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
        backend_requests: &[octarium_ui_core::runtime::scope::BackendRequests],
        now: Instant,
        replace: impl FnOnce(Option<Scan>),
    ) {
        self.sweep
            .refresh(connected, workspaces, backend_requests, now, replace);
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

    pub fn withdraw_retaining_view(self) {
        if let Some(foreground) = self.foreground {
            *foreground.observation = Observation::default();
        }
        self.reader.withdraw_retaining_view();
    }
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;
    use octarium_ui_core::ipc::request::RequestError;

    use super::*;
    use crate::setup::SetupStep;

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

    #[test]
    fn attach_retaining_view_preserves_presence_and_setup_across_reconnect() {
        let service_v1 = ServiceId {
            backend: BackendId::parse("git-reconnect").unwrap(),
            epoch: 1,
        };
        let service_v2 = ServiceId {
            epoch: 2,
            ..service_v1.clone()
        };
        let workspace = WorkspaceKey {
            backend: service_v1.backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let mut runtime = Runtime::start().unwrap();
        let mut published = GitView::default();
        let git_service = GitService::new(|_| {
            crate::port::PreparedGit::new(std::sync::Arc::new(|| {}), || {
                Err(octarium_api::BackendError::new(
                    octarium_api::ErrorCode::Cancelled,
                    "unused",
                ))
            })
        });
        runtime.attach(
            GitScope {
                workspace: workspace.clone(),
                request: 1,
                incarnation: 1,
            },
            service_v1,
            git_service.clone(),
            "/repo".into(),
            &mut published,
        );
        runtime.reader.view.presence = crate::reader::GitPresence::Repository;
        runtime.reader.view.setup.dismissed_worktree = true;
        runtime.reader.view.error = Some("transient link loss".into());

        runtime.attach_retaining_view(
            GitScope {
                workspace: workspace.clone(),
                request: 2,
                incarnation: 2,
            },
            service_v2,
            git_service,
            "/repo".into(),
            &mut published,
        );
        assert_eq!(published.presence, crate::reader::GitPresence::Repository);
        assert!(published.setup.dismissed_worktree);
        assert!(published.error.is_none());
        assert_eq!(published.scope.as_ref().unwrap().request, 2);
    }
}
