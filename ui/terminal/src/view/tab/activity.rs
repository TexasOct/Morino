//! Activity facts from the admitted Terminal agent run.
use octarium_api::terminal_agents::{
    TerminalAgentLifecycle as L, TerminalAgentRunId, TerminalAgentSnapshot, TerminalAgentTurn as T,
    TerminalAgentWork as W,
};
use octarium_ui_surface::window::tab::activity::{Observation, Outcome};

pub fn activity(agent: &TerminalAgentSnapshot) -> Observation<TerminalAgentRunId> {
    let active = matches!(agent.lifecycle, L::Starting | L::Stopping)
        || (agent.lifecycle == L::Alive && agent.work == W::Working);
    Observation {
        scope: agent.run.clone(),
        active,
        waiting: matches!(agent.work, W::WaitingForInput | W::WaitingForPermission),
        outcome: if active {
            None
        } else if agent.lifecycle == L::StartFailed
            || agent.exit_code.is_some_and(|code| code != 0)
            || agent.last_turn == T::Failed
        {
            Some(Outcome::Error)
        } else if agent.last_turn == T::Ended {
            Some(Outcome::Success)
        } else {
            None
        },
        receipt: None, // Revision also changes for names/coverage: not a turn ID.
        initially_unread: true,
    }
}
