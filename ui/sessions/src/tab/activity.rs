//! Session facts for tabs, derived from the same admitted snapshot as the row.
use octarium_api::{ServiceId, snapshots::SessionSnapshot};
use octarium_domain::RuntimeState;
use octarium_ui_surface::window::tab::activity::{Observation, Outcome};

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
