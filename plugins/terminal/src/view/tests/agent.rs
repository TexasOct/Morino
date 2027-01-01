//! Text-only projection of daemon evidence. No screen or elapsed-time guesses.
use morino_api::terminal_agents::{
    TerminalAgentCoverage, TerminalAgentLifecycle, TerminalAgentSnapshot, TerminalAgentWork,
};

use crate::controller::TerminalState;

pub(super) fn title(
    state: TerminalState,
    agent: Option<&TerminalAgentSnapshot>,
    fallback: &str,
) -> String {
    let normalized = morino_domain::workspace::normalize_osc_title(fallback);
    if !normalized.is_empty() {
        return normalized;
    }
    if state == TerminalState::Running
        && let Some(agent) = agent
    {
        return agent.kind.name().to_owned();
    }
    "Terminal".into()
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
        TerminalAgentLifecycle::Starting => return "Agent starting".into(),
        TerminalAgentLifecycle::Stopping => return "Agent stopping".into(),
        TerminalAgentLifecycle::Exited => return "Agent exited".into(),
        TerminalAgentLifecycle::StartFailed => return "Agent failed to start".into(),
        TerminalAgentLifecycle::Alive => {}
    }
    // Disconnected evidence cannot keep presenting an old Working/Ready claim.
    if matches!(
        agent.coverage,
        TerminalAgentCoverage::Disconnected | TerminalAgentCoverage::Unsupported
    ) {
        return "Activity unknown · no native events".into();
    }
    let work = match agent.work {
        TerminalAgentWork::Unknown => "Activity unknown",
        TerminalAgentWork::Ready => "Ready",
        TerminalAgentWork::Working => "Working",
        TerminalAgentWork::WaitingForInput => "Waiting for input",
        TerminalAgentWork::WaitingForPermission => "Waiting for permission",
    };
    if agent.coverage == TerminalAgentCoverage::Partial {
        format!("{work} · partial coverage")
    } else {
        work.into()
    }
}

#[cfg(test)]
mod tests {
    use morino_api::{BackendId, ServiceId, WorkspaceKey, terminal_agents::TerminalAgentRunId};
    use morino_domain::workspace::{TerminalAgentKind, WorkspaceId, WorkspaceTerminalId};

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
        agent.lifecycle = TerminalAgentLifecycle::Alive;
        agent
    }

    #[test]
    fn process_only_identity_is_not_ready_or_success() {
        let mut agent = snapshot();
        assert_eq!(
            title(TerminalState::Running, Some(&agent), ""),
            "Claude Code"
        );
        assert_eq!(
            title(TerminalState::Running, Some(&agent), "shell"),
            "shell"
        );
        assert_eq!(
            state(TerminalState::Running, Some(&agent), None),
            "Activity unknown · no native events"
        );
        agent.work = TerminalAgentWork::Ready;
        assert_eq!(
            state(TerminalState::Running, Some(&agent), None),
            "Activity unknown · no native events"
        );
    }

    #[test]
    fn wait_and_coverage_are_independent_of_terminal_title() {
        let mut agent = snapshot();
        agent.coverage = TerminalAgentCoverage::Healthy;
        agent.work = TerminalAgentWork::WaitingForPermission;
        assert_eq!(
            title(TerminalState::Running, Some(&agent), "shell"),
            "shell"
        );
        assert_eq!(
            state(TerminalState::Running, Some(&agent), None),
            "Waiting for permission"
        );
        agent.coverage = TerminalAgentCoverage::Partial;
        agent.work = TerminalAgentWork::Working;
        assert_eq!(
            title(TerminalState::Running, Some(&agent), "⠋ Working"),
            "Working"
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
