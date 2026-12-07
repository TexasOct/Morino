//! Session facts for tabs, derived from the same admitted snapshot as the row.
use std::collections::{HashMap, HashSet};

use octarium_api::{ServiceId, SessionKey, WorkspaceKey, snapshots::SessionSnapshot};
use octarium_domain::RuntimeState;
use octarium_ui_window::{
    pane::PaneItem,
    window::{
        resource::ResourceKey,
        tab::activity::{Observation, Outcome},
    },
};

use crate::row::SessionRow;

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
            receipt: self.completion.as_ref().map(|(id, _)| id.clone()),
            initially_unread: self.unread || crashed,
        }
    }
}

/// Incremental session-row tracker yielding tab activity observations and retired keys.
#[derive(Default)]
pub struct SessionActivityTracker {
    scope: Option<(u64, Option<ServiceId>, Option<WorkspaceKey>)>,
    publications: HashMap<SessionKey, u64>,
}

impl SessionActivityTracker {
    #[allow(clippy::too_many_arguments)]
    pub fn collect<S>(
        &mut self,
        connected: bool,
        request: u64,
        service: Option<&ServiceId>,
        selected: Option<&WorkspaceKey>,
        reset: bool,
        dirty_keys: &[SessionKey],
        rows: &[SessionRow],
        snapshots: &HashMap<SessionKey, SessionTabSnapshot>,
        is_reading: impl Fn(&(WorkspaceKey, ResourceKey)) -> bool,
        map_scope: impl Fn(ServiceId, Option<u64>) -> S,
        mut on_observed: impl FnMut((WorkspaceKey, ResourceKey), Observation<S>),
        mut on_retired: impl FnMut((WorkspaceKey, ResourceKey)),
    ) {
        let current_scope = (request, service.cloned(), selected.cloned());
        if self.scope.as_ref() != Some(&current_scope) || reset {
            self.publications.clear();
            self.scope = Some(current_scope);
        }
        let (Some(connected), Some(service)) = (connected.then_some(()), service) else {
            return;
        };
        let _ = connected;
        // Native rows are published by dirty key: re-observing an
        // unchanged row cannot learn a new fact, while the focused
        // or closed tab still has to clear its read receipt.
        let dirty = dirty_keys.iter().collect::<HashSet<_>>();
        let mut present = HashSet::new();
        for row in rows {
            present.insert(&row.key);
            let key = (
                row.key.workspace.clone(),
                PaneItem::session(row.key.clone()).resource_key(),
            );
            let publication_changed =
                self.publications.insert(row.key.clone(), row.publication()) != Some(row.publication());
            if !(reset || dirty.contains(&row.key) || is_reading(&key) || publication_changed) {
                continue;
            }
            let fallback = SessionTabSnapshot::default();
            let facts = snapshots.get(&row.key).unwrap_or(&fallback);
            on_observed(
                key,
                facts
                    .activity(service.clone(), row.incarnation, &row.state)
                    .map_scope(|(service, incarnation)| map_scope(service, incarnation)),
            );
        }
        // A removed source row has no retained snapshot, so its
        // dirty key is the only signal that its ledger entry has
        // to be retired. This also applies to a reset scope, whose
        // dirty set contains both the full replacement and any
        // removed keys.
        for key in dirty_keys {
            if !present.contains(key) {
                on_retired((
                    key.workspace.clone(),
                    PaneItem::session(key.clone()).resource_key(),
                ));
            }
        }
        self.publications.retain(|key, _| {
            let retained = present.contains(key);
            if !retained {
                on_retired((
                    key.workspace.clone(),
                    PaneItem::session(key.clone()).resource_key(),
                ));
            }
            retained
        });
    }
}
