//! Text-only projection of daemon evidence. No screen or elapsed-time guesses.
use octarium_api::terminal_agents::{
    TerminalAgentCoverage as Coverage, TerminalAgentLifecycle as Lifecycle, TerminalAgentSnapshot,
    TerminalAgentWork as Work,
};

use crate::controller::TerminalState;

pub(super) fn title(
    state: TerminalState,
    agent: Option<&TerminalAgentSnapshot>,
    fallback: &str,
) -> String {
    if state == TerminalState::Running
        && let Some(agent) = agent
    {
        let product = agent.kind.name();
        return agent
            .session_name
            .as_ref()
            .map_or_else(|| product.to_owned(), |name| format!("{product} · {name}"));
    }
    if fallback.is_empty() {
        "Terminal".into()
    } else {
        fallback.into()
    }
}

pub(super) fn state(
    state: TerminalState,
    agent: Option<&TerminalAgentSnapshot>,
    exit: Option<u32>,
) -> String {
    let Some(agent) = agent.filter(|_| state == TerminalState::Running) else {
        return super::state_label(state, exit);
    };
    match agent.lifecycle {
        Lifecycle::Starting => return "Agent starting".into(),
        Lifecycle::Stopping => return "Agent stopping".into(),
        Lifecycle::Exited => return "Agent exited".into(),
        Lifecycle::StartFailed => return "Agent failed to start".into(),
        Lifecycle::Alive => {}
    }
    // Disconnected evidence cannot keep presenting an old Working/Ready claim.
    if matches!(
        agent.coverage,
        Coverage::Disconnected | Coverage::Unsupported
    ) {
        return "Activity unknown · no native events".into();
    }
    let work = match agent.work {
        Work::Unknown => "Activity unknown",
        Work::Ready => "Ready",
        Work::Working => "Working",
        Work::WaitingForInput => "Waiting for input",
        Work::WaitingForPermission => "Waiting for permission",
    };
    if agent.coverage == Coverage::Partial {
        format!("{work} · partial coverage")
    } else {
        work.into()
    }
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_api::ServiceId;
    use octarium_api::WorkspaceKey;
    use octarium_api::terminal_agents::TerminalAgentRunId;
    use octarium_domain::workspace::TerminalAgentKind;
    use octarium_domain::workspace::{WorkspaceId, WorkspaceTerminalId};

    use super::*;

    fn snapshot() -> TerminalAgentSnapshot {
        let backend = BackendId::parse("local").unwrap();
        let mut agent = TerminalAgentSnapshot::starting(
            TerminalAgentRunId::new(
                ServiceId {
                    backend: backend.clone(),
                    epoch: 1,
                },
                WorkspaceTerminalId::new(),
                1,
            ),
            WorkspaceKey {
                backend,
                workspace: WorkspaceId::new(),
            },
            TerminalAgentKind::ClaudeCode,
        );
        agent.lifecycle = Lifecycle::Alive;
        agent
    }

    #[test]
    fn process_only_identity_is_not_ready_or_success() {
        let mut agent = snapshot();
        assert_eq!(
            title(TerminalState::Running, Some(&agent), "shell"),
            "Claude Code"
        );
        assert_eq!(
            state(TerminalState::Running, Some(&agent), None),
            "Activity unknown · no native events"
        );
        agent.work = Work::Ready;
        assert_eq!(
            state(TerminalState::Running, Some(&agent), None),
            "Activity unknown · no native events"
        );
    }

    #[test]
    fn native_rename_wait_and_clear_are_independent_of_terminal_title() {
        let mut agent = snapshot();
        agent.session_name = Some("Review changes".into());
        agent.coverage = Coverage::Healthy;
        agent.work = Work::WaitingForPermission;
        assert_eq!(
            title(TerminalState::Running, Some(&agent), "shell"),
            "Claude Code · Review changes"
        );
        assert_eq!(
            state(TerminalState::Running, Some(&agent), None),
            "Waiting for permission"
        );
        agent.session_name = None;
        agent.coverage = Coverage::Partial;
        agent.work = Work::Working;
        assert_eq!(
            title(TerminalState::Running, Some(&agent), "shell"),
            "Claude Code"
        );
        assert_eq!(
            state(TerminalState::Running, Some(&agent), None),
            "Working · partial coverage"
        );
        assert_eq!(title(TerminalState::Running, None, "zsh"), "zsh");
        assert_eq!(state(TerminalState::Running, None, None), "Running");
        assert_eq!(
            state(TerminalState::Exited, Some(&agent), Some(7)),
            "Exited with code 7"
        );
    }
}
