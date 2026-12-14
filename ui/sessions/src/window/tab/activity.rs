//! Session facts for tabs, derived from the same admitted snapshot as the row.
use std::collections::{HashMap, HashSet};

use octarium_api::identity::ResourceKey;
use octarium_api::{ServiceId, SessionKey, WorkspaceKey, snapshots::SessionSnapshot};
use octarium_domain::RuntimeState;
use octarium_ui_surface::frame::activity::{Observation, Outcome};

use crate::reading::row::SessionRow;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionTabSnapshot {
    /// Exact advertised agent; the tab resolves its mark from this key, so
    /// native and ACP Codex share one mark without a second mapping table.
    pub settings_agent: Option<String>,
    pub history_loading: bool,
    pub completion: Option<(String, Outcome)>,
    pub unread: bool,
    /// Producer-reported epoch seconds. `None` is unknown; it is never rendered
    /// as an elapsed/relative time or as an invented current activity.
    pub last_activity: Option<u64>,
}

impl SessionTabSnapshot {
    pub fn from_snapshot(snapshot: &SessionSnapshot) -> Self {
        let completion = snapshot.conversation.work_completion.map(|work| {
            (
                format!("work:{}", work.duration.as_nanos()),
                if work.failed {
                    Outcome::Error
                } else {
                    Outcome::Success
                },
            )
        });
        Self {
            settings_agent: snapshot.settings.agent.clone(),
            history_loading: snapshot
                .opening
                .as_ref()
                .is_some_and(|opening| opening.history_loading),
            completion,
            unread: snapshot.summary.unread_activity,
            last_activity: (snapshot.summary.last_activity != 0)
                .then_some(snapshot.summary.last_activity),
        }
    }
}
impl SessionTabSnapshot {
    pub fn activity(
        &self,
        service: ServiceId,
        incarnation: Option<u64>,
        runtime: &RuntimeState,
    ) -> Observation<(ServiceId, Option<u64>)> {
        let crashed = matches!(runtime, RuntimeState::Crashed { .. });
        Observation {
            scope: (service, incarnation),
            active: matches!(
                runtime,
                RuntimeState::Starting
                    | RuntimeState::Running
                    | RuntimeState::Retrying
                    | RuntimeState::Compacting
                    | RuntimeState::Stopping
            ),
            waiting: matches!(runtime, RuntimeState::WaitingForInput),
            outcome: if crashed {
                Some(Outcome::Error)
            } else {
                self.completion.as_ref().map(|(_, outcome)| *outcome)
            },
            receipt: if crashed {
                None
            } else {
                self.completion.as_ref().map(|(id, _)| id.clone())
            },
            initially_unread: self.unread || crashed,
        }
    }
}

/// Incremental session-row tracker yielding tab activity observations and retired keys.
#[derive(Default)]
pub struct SessionActivityTracker {
    scope: Option<(u64, Option<ServiceId>, Option<WorkspaceKey>)>,
    /// The facts each present key was last observed for: its row publication
    /// and the tab snapshot derived from it. A key is re-observed when either
    /// side changes, so no publication has to mark keys dirty.
    publications: HashMap<SessionKey, (u64, SessionTabSnapshot)>,
}

impl SessionActivityTracker {
    /// Folds the rows a window holds into tab activity.
    ///
    /// A key is observed when its row publication or its tab facts changed, so
    /// the fold needs no dirty list and nothing to clear: the row set it is
    /// given is the authority, and a key that left it is retired.
    #[allow(clippy::too_many_arguments)]
    pub fn collect<S>(
        &mut self,
        connected: bool,
        request: u64,
        service: Option<&ServiceId>,
        selected: Option<&WorkspaceKey>,
        rows: &[SessionRow],
        snapshots: &HashMap<SessionKey, SessionTabSnapshot>,
        is_reading: impl Fn(&(WorkspaceKey, ResourceKey)) -> bool,
        map_scope: impl Fn(ServiceId, Option<u64>) -> S,
        mut on_observed: impl FnMut((WorkspaceKey, ResourceKey), Observation<S>),
        mut on_retired: impl FnMut((WorkspaceKey, ResourceKey)),
    ) {
        let current_scope = (request, service.cloned(), selected.cloned());
        if self.scope.as_ref() != Some(&current_scope) {
            self.publications.clear();
            self.scope = Some(current_scope);
        }
        let (true, Some(service)) = (connected, service) else {
            return;
        };
        let mut present = HashSet::new();
        for row in rows {
            if selected.is_some_and(|ws| ws != &row.key.workspace) {
                continue;
            }
            present.insert(row.key.clone());
            let key = (
                row.key.workspace.clone(),
                ResourceKey::Session(row.key.clone()),
            );
            let fallback = SessionTabSnapshot::default();
            let facts = snapshots.get(&row.key).unwrap_or(&fallback);
            let fingerprint = (row.publication(), facts.clone());
            let changed = self
                .publications
                .insert(row.key.clone(), fingerprint.clone())
                != Some(fingerprint);
            if !(changed || is_reading(&key)) {
                continue;
            }
            on_observed(
                key,
                facts
                    .activity(service.clone(), row.incarnation, &row.state)
                    .map_scope(|(service, incarnation)| map_scope(service, incarnation)),
            );
        }
        self.publications.retain(|key, _| {
            let retained = present.contains(key);
            if !retained {
                on_retired((key.workspace.clone(), ResourceKey::Session(key.clone())));
            }
            retained
        });
    }
}
