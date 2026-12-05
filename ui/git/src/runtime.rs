//! Foreground runtime policy over the workspace and publication bound by the host.
use octarium_api::ServiceId;
use std::rc::Rc;

use crate::{
    local_summary::Sweep,
    overview::Observation,
    reader::{GitAction, GitIntent, GitReader, GitView, OverviewDemand},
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

/// The Git runtime registered against the host's current workspace turn.
pub struct Registration<'a> {
    pub current_request: &'a dyn Fn() -> u64,
    pub demand: &'a OverviewDemand,
    pub foreground: Option<Foreground<'a>>,
    pub reader: &'a mut GitReader,
    pub sweep: &'a mut Sweep,
    pub published: &'a mut GitView,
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
    use std::task::Waker;

    use octarium_api::{BackendId, WorkspaceKey};
    use octarium_client_ipc::request::RequestError;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;
    use crate::{
        overview::{ObservationTurn, OverviewKey},
        reader::GitScope,
        setup::SetupStep,
    };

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
        let demand = OverviewDemand::default();
        let mut observation = Observation::default();
        let mut reader = GitReader::start().unwrap();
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
                demand: &demand,
                current_request: &|| 17,
                waker: Waker::noop(),
            },
            || {
                Err(RequestError::Closed(
                    "fixture has no overview stream".into(),
                ))
            },
            &mut reader,
            &mut Default::default(),
            &mut Default::default(),
        );
        reader.view.scope = Some(scope.clone());
        let intent = GitIntent {
            scope,
            generation: reader.view.generation,
            action: GitAction::DismissSetup(SetupStep::Worktree),
        };
        let mut sweep = Sweep::default();
        let mut submit = |current_request, service| {
            reader.view.setup.dismissed_worktree = false;
            let mut published = GitView::default();
            let registration = Registration {
                current_request: &|| current_request,
                demand: &demand,
                foreground: Some(Foreground {
                    service,
                    observation: &mut observation,
                }),
                reader: &mut reader,
                sweep: &mut sweep,
                published: &mut published,
            };
            assert!(!registration.submit(intent.clone()));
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
