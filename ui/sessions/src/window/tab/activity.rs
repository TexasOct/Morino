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
    pub acknowledged: bool,
    /// Producer-reported epoch seconds. `None` is unknown; it is never rendered
    /// as an elapsed/relative time or as an invented current activity.
    pub last_activity: Option<u64>,
}

impl SessionTabSnapshot {
    pub fn from_snapshot(snapshot: &SessionSnapshot) -> Self {
        let latest_entry = snapshot
            .read_state
            .latest
            .as_ref()
            .map(|key| key.entry_id.as_str());
        let already_read = matches!(
            snapshot.read_state.unread,
            octarium_api::UnreadCount::Count(0)
        ) && snapshot.read_state.read_through.is_some();
        let completion = snapshot.conversation.work_completion.map(|work| {
            let receipt = match latest_entry {
                Some(entry_id) => format!("work:{entry_id}:{}", work.duration.as_nanos()),
                None => format!("work:{}", work.duration.as_nanos()),
            };
            (
                receipt,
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
            unread: snapshot.summary.unread_activity && !already_read,
            acknowledged: already_read && !snapshot.summary.unread_activity,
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
        let crash_reason = match runtime {
            RuntimeState::Crashed { reason } => Some(reason.as_str()),
            _ => None,
        };
        let crashed = crash_reason.is_some();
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
            receipt: match crash_reason {
                Some(reason) => Some(format!("crashed:{}:{reason}", incarnation.unwrap_or(0))),
                None => self.completion.as_ref().map(|(id, _)| id.clone()),
            },
            initially_unread: self.unread || crashed,
            acknowledged: self.acknowledged && !crashed,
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

#[cfg(test)]
mod tests {
    use octarium_api::{
        BackendId, MessageKey, SessionReadState, UnreadCount, WorkspaceKey,
        snapshots::SettingsSnapshot,
    };
    use octarium_domain::{
        ConversationSnapshot, ConversationState, SessionId, SessionSummary,
        session::provenance::TranscriptSnapshot, workspace::WorkspaceId,
    };
    use octarium_ui_kit::style::StatusLight;
    use octarium_ui_surface::frame::activity::Ledger;

    use super::*;

    fn test_snapshot(session: &str) -> SessionSnapshot {
        let backend = BackendId::parse("tab-activity").unwrap();
        let workspace = WorkspaceKey {
            backend,
            workspace: WorkspaceId::new(),
        };
        let key = SessionKey {
            workspace,
            session: SessionId::new(session),
        };
        SessionSnapshot {
            key: key.clone(),
            summary: SessionSummary {
                id: key.session,
                session_file: None,
                workspace_root: Default::default(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: RuntimeState::Idle,
                unread_activity: false,
            },
            opening: None,
            generation: None,
            input_capabilities: None,
            permissions: Vec::new(),
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            extension_request_version: None,
            editor_text: None,
            revision: 1,
            transcript: TranscriptSnapshot::default(),
            conversation: ConversationSnapshot::from(&ConversationState::default()),
            reading_window: None,
            read_state: SessionReadState::default(),
            settings: SettingsSnapshot::default(),
            runtime: RuntimeState::Idle,
            queue: Vec::new(),
            queue_state: None,
        }
    }

    #[test]
    fn crashed_session_receipt_prevents_resurrection_after_workspace_release() {
        let service = ServiceId {
            backend: BackendId::parse("tab-activity").unwrap(),
            epoch: 1,
        };
        let snapshot = test_snapshot("crashed-tab");
        let facts = SessionTabSnapshot::from_snapshot(&snapshot);
        let crashed = RuntimeState::Crashed {
            reason: "exit 1".into(),
        };
        let mut ledger = Ledger::<SessionKey, (ServiceId, Option<u64>)>::default();
        let obs = facts.activity(service.clone(), Some(7), &crashed);
        assert!(obs.receipt.is_some());
        ledger.observe(snapshot.key.clone(), obs.clone(), false);
        assert_eq!(ledger.indicator(&snapshot.key).status, StatusLight::Error);

        ledger.read(&snapshot.key);
        assert_eq!(ledger.indicator(&snapshot.key).status, StatusLight::Normal);

        ledger.release_where(|k| k == &snapshot.key);
        ledger.observe(snapshot.key.clone(), obs, false);
        assert_eq!(ledger.indicator(&snapshot.key).status, StatusLight::Normal);
    }

    #[test]
    fn acknowledged_read_state_clears_done_and_disambiguates_completion_receipts() {
        let service = ServiceId {
            backend: BackendId::parse("tab-activity").unwrap(),
            epoch: 1,
        };
        let mut snapshot = test_snapshot("acked-tab");
        snapshot.conversation.work_completion =
            Some(octarium_domain::session::projection::WorkCompletion {
                duration: std::time::Duration::from_secs(2),
                failed: false,
            });
        let msg = |id: &str| MessageKey {
            session: snapshot.key.clone(),
            source_epoch: 1,
            native_session: octarium_domain::SessionId::new("native"),
            entry_id: id.into(),
        };
        snapshot.summary.unread_activity = true;
        snapshot.read_state.latest = Some(msg("m1"));
        let first = SessionTabSnapshot::from_snapshot(&snapshot);
        assert!(!first.acknowledged);
        assert!(first.unread);
        assert_eq!(
            first.completion.as_ref().map(|(r, _)| r.as_str()),
            Some("work:m1:2000000000")
        );

        let mut ledger = Ledger::<SessionKey, (ServiceId, Option<u64>)>::default();
        ledger.observe(
            snapshot.key.clone(),
            first.activity(service.clone(), Some(1), &RuntimeState::Idle),
            false,
        );
        assert_eq!(ledger.indicator(&snapshot.key).status, StatusLight::Done);

        // Once daemon read_state reports read_through with unread == 0, Done clears without focus.
        snapshot.summary.unread_activity = false;
        snapshot.read_state.read_through = Some(msg("m1"));
        snapshot.read_state.unread = UnreadCount::Count(0);
        let second = SessionTabSnapshot::from_snapshot(&snapshot);
        assert!(second.acknowledged);
        assert!(!second.unread);
        ledger.observe(
            snapshot.key.clone(),
            second.activity(service.clone(), Some(1), &RuntimeState::Idle),
            false,
        );
        assert_eq!(ledger.indicator(&snapshot.key).status, StatusLight::Normal);

        // A later message with the exact same turn duration gets a distinct receipt.
        snapshot.read_state.latest = Some(msg("m2"));
        snapshot.read_state.unread = UnreadCount::Count(1);
        snapshot.summary.unread_activity = true;
        let third = SessionTabSnapshot::from_snapshot(&snapshot);
        assert_eq!(
            third.completion.as_ref().map(|(r, _)| r.as_str()),
            Some("work:m2:2000000000")
        );
    }
}
