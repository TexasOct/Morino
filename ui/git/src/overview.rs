//! Visibility-scoped observation and display cache for Git status.
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::Arc,
    task::Waker,
};

use octarium_api::{ServiceId, WorkspaceKey, observe::resources::GitOverview};
use octarium_client_ipc::{
    control_lane::ControlLane,
    request::{RequestError, Requests},
};

use crate::{
    ipc::overview::Overview,
    reader::{GitReader, OverviewDemand, WorkspaceGitSummary},
};

#[derive(PartialEq, Eq)]
pub struct OverviewKey {
    pub service: ServiceId,
    pub workspace: WorkspaceKey,
    pub root: PathBuf,
}

pub struct WorkspaceRegistration<'a> {
    requests: &'a Arc<Requests>,
    lane: &'a ControlLane,
    service: ServiceId,
    workspace: &'a WorkspaceKey,
}

pub fn register_workspace<'a>(
    requests: &'a Arc<Requests>,
    lane: &'a ControlLane,
    service: ServiceId,
    workspace: &'a WorkspaceKey,
) -> WorkspaceRegistration<'a> {
    WorkspaceRegistration {
        requests,
        lane,
        service,
        workspace,
    }
}

impl WorkspaceRegistration<'_> {
    fn open(self) -> Result<Overview, RequestError> {
        Overview::open(
            self.requests.clone(),
            self.lane,
            &self.service,
            self.workspace.clone(),
        )
    }

    pub fn prewarm(self, key: OverviewKey) -> Prewarm {
        Prewarm(self.open().ok().map(|stream| (key, stream)))
    }
}

/// A speculative stream can supply one cached baseline without granting intent authority.
pub struct Prewarm(Option<(OverviewKey, Overview)>);

impl Prewarm {
    pub fn is_settled(&self) -> bool {
        self.0.is_none()
    }

    pub fn cancel(&mut self) {
        self.0 = None;
    }

    pub fn poll(&mut self, cache: &mut OverviewCache, waker: &Waker) {
        let Some((key, mut stream)) = self.0.take() else {
            return;
        };
        match stream.poll_woken(waker) {
            Ok(Some(overview)) => {
                if matches!(overview, GitOverview::Repository { repository, .. } if repository.workspace_root == key.root)
                {
                    cache.replace(key, Some(Arc::new(overview.clone())));
                }
            }
            Err(_) => {}
            Ok(None) => self.0 = Some((key, stream)),
        }
    }
}

#[derive(Default)]
pub struct OverviewCache(VecDeque<(OverviewKey, Arc<GitOverview>)>);

impl OverviewCache {
    fn replace(&mut self, key: OverviewKey, value: Option<Arc<GitOverview>>) {
        const MAX_WORKSPACES: usize = 16;
        self.0.retain(|(saved, _)| saved != &key);
        if let Some(value) = value {
            self.0.push_back((key, value));
            if self.0.len() > MAX_WORKSPACES {
                self.0.pop_front();
            }
        }
    }

    pub fn reveal(&self, key: &OverviewKey, reader: &mut GitReader) {
        reader.view.cached_overview = self
            .0
            .iter()
            .find(|(saved, _)| saved == key)
            .map(|(_, value)| value.clone());
        reader.view.overview_pending = reader.view.cached_overview.is_some();
    }
}

#[derive(Default)]
pub struct Observation {
    generation: Option<u64>,
    stream: Option<Overview>,
}

/// Facts from the host's captured workspace lane and foreground selection.
pub struct ObservationTurn<'a> {
    pub key: OverviewKey,
    pub request: u64,
    pub demand: &'a OverviewDemand,
    pub current_request: &'a dyn Fn() -> u64,
    pub waker: &'a Waker,
}

impl ObservationTurn<'_> {
    fn wanted(&self) -> Option<u64> {
        ((self.current_request)() == self.request)
            .then(|| self.demand.wanted(self.request, &self.key.service))
            .flatten()
    }
}

impl Observation {
    pub fn admits(&self, demand: &OverviewDemand, request: u64, service: &ServiceId) -> bool {
        let wanted = demand.wanted(request, service);
        wanted.is_some() && wanted == self.generation
    }

    pub fn poll_registered(
        &mut self,
        turn: ObservationTurn<'_>,
        source: WorkspaceRegistration<'_>,
        reader: &mut GitReader,
        cache: &mut OverviewCache,
        summaries: &mut HashMap<WorkspaceKey, WorkspaceGitSummary>,
    ) {
        self.poll(turn, || source.open(), reader, cache, summaries);
    }

    pub(crate) fn poll(
        &mut self,
        turn: ObservationTurn<'_>,
        open: impl FnOnce() -> Result<Overview, RequestError>,
        reader: &mut GitReader,
        cache: &mut OverviewCache,
        summaries: &mut HashMap<WorkspaceKey, WorkspaceGitSummary>,
    ) {
        let wanted = turn.wanted();
        let mut opened = false;
        let mut failure = None;
        if self.generation != wanted {
            self.stream = None;
            self.generation = wanted;
            reader.hide();
            if wanted.is_some() {
                match open() {
                    Ok(stream) => {
                        self.stream = Some(stream);
                        opened = true;
                    }
                    Err(error) => failure = Some(error),
                }
            }
        }
        // Register on open and on each wake. Check demand again before publishing
        // even an open failure: hide/show can race a poll on the same service.
        let polled = self
            .stream
            .as_mut()
            .map(|stream| stream.poll_woken(turn.waker));
        if wanted.is_none() || wanted != turn.wanted() {
            return;
        }
        if opened {
            cache.reveal(&turn.key, reader);
            reader.view.overview_pending = true;
        }
        match (failure, polled) {
            (Some(error), _) | (_, Some(Err(error))) => {
                summaries.remove(&turn.key.workspace);
                cache.replace(turn.key, None);
                reader.fail_overview(&error.to_string());
            }
            (_, Some(Ok(Some(overview)))) => {
                if let Some(summary) = reader.accept_overview(overview, &turn.key.root) {
                    summaries.insert(turn.key.workspace.clone(), summary);
                } else {
                    summaries.remove(&turn.key.workspace);
                }
                cache.replace(turn.key, reader.view.overview.clone());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;
    use crate::reader::GitPresence;

    #[test]
    fn open_failure_after_hide_and_show_is_not_published() {
        let service = ServiceId {
            backend: BackendId::parse("git-overview").unwrap(),
            epoch: 1,
        };
        let workspace = WorkspaceKey {
            backend: service.backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let demand = OverviewDemand::default();
        demand.set(17, Some(service.clone()));
        let mut observation = Observation::default();
        let mut reader = GitReader::start().unwrap();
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
                demand.set(17, None);
                demand.set(17, Some(service.clone()));
                Err(RequestError::Closed("old Git overview".into()))
            },
            &mut reader,
            &mut OverviewCache::default(),
            &mut HashMap::default(),
        );
        assert!(!observation.admits(&demand, 17, &service));
        assert_ne!(reader.view.presence, GitPresence::Failed);
        assert!(reader.view.diagnostic.is_none());
    }
}
