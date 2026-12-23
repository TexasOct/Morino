//! Activity facts from the admitted Terminal agent run or a program report.
use octarium_api::terminal_agents::{
    TerminalAgentLifecycle, TerminalAgentRunId, TerminalAgentSnapshot, TerminalAgentTurn,
    TerminalAgentWork,
};
use octarium_domain::workspace::TerminalAgentKind;
use octarium_ui_surface::frame::activity::{Observation, Outcome};

use crate::pty::{ProgramState, ProgramStatus};

/// What identifies this activity source: one agent run, or a program report
/// for a product when no agent was admitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityScope {
    Agent(TerminalAgentRunId),
    Program(TerminalAgentKind),
}

/// An interrupted program or a returned shell reports nothing. Without
/// `None`, the last working state would outlive its source.
pub fn activity(
    agent: Option<&TerminalAgentSnapshot>,
    program: Option<&ProgramStatus>,
) -> Option<Observation<ActivityScope>> {
    let reported = program
        .and_then(|report| TerminalAgentKind::from_program_status_app(report.app.as_deref()?));
    let (scope, kind) = match agent {
        Some(agent) => (ActivityScope::Agent(agent.run.clone()), agent.kind),
        None => {
            let kind = reported?;
            (ActivityScope::Program(kind), kind)
        }
    };
    // A program report only speaks for the product it names.
    let osc = program.filter(|_| reported == Some(kind));
    // PTY lifecycle is not activity: a failed start or a non-zero exit stays
    // authoritative even if the program also claims to be working.
    let start_failed =
        agent.is_some_and(|agent| agent.lifecycle == TerminalAgentLifecycle::StartFailed);
    let failed_exit = agent.is_some_and(|agent| agent.exit_code.is_some_and(|code| code != 0));
    let native_active = agent.is_some_and(|agent| {
        matches!(
            agent.lifecycle,
            TerminalAgentLifecycle::Starting | TerminalAgentLifecycle::Stopping
        ) || (agent.lifecycle == TerminalAgentLifecycle::Alive
            && agent.work == TerminalAgentWork::Working)
    });
    let native_waiting = agent.is_some_and(|agent| {
        matches!(
            agent.work,
            TerminalAgentWork::WaitingForInput | TerminalAgentWork::WaitingForPermission
        )
    });
    let native_outcome = agent.and_then(|agent| {
        if native_active {
            None
        } else if start_failed || failed_exit || agent.last_turn == TerminalAgentTurn::Failed {
            Some(Outcome::Error)
        } else if agent.last_turn == TerminalAgentTurn::Ended {
            Some(Outcome::Success)
        } else {
            None
        }
    });
    // The protocol is the baseline once a program speaks it; native
    // observation supplies the fallback until then.
    let (active, waiting, outcome) = match osc {
        Some(report) => {
            let reported = match report.state {
                ProgramState::Done => Some(Outcome::Success),
                ProgramState::Error => Some(Outcome::Error),
                _ => None,
            };
            (
                matches!(
                    report.state,
                    ProgramState::Working
                        | ProgramState::WaitingForInput
                        | ProgramState::WaitingForPermission
                        | ProgramState::WaitingForAuth
                ),
                matches!(
                    report.state,
                    ProgramState::WaitingForInput | ProgramState::WaitingForPermission
                ),
                (start_failed || failed_exit)
                    .then_some(Outcome::Error)
                    .or(reported),
            )
        }
        None => (native_active, native_waiting, native_outcome),
    };
    Some(Observation {
        scope,
        active,
        waiting,
        outcome,
        receipt: None, // Revision also changes for names/coverage: not a turn ID.
        initially_unread: true,
        acknowledged: false,
    })
}
