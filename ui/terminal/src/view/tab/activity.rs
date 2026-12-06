//! Activity facts from the admitted Terminal agent run or a program report.
use octarium_api::terminal_agents::{
    TerminalAgentKind, TerminalAgentLifecycle as L, TerminalAgentRunId, TerminalAgentSnapshot,
    TerminalAgentTurn as T, TerminalAgentWork as W,
};
use octarium_ui_surface::window::tab::activity::{Observation, Outcome};

use crate::pty::{ProgramState as P, ProgramStatus};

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
    let active = agent.is_some_and(|agent| {
        matches!(agent.lifecycle, L::Starting | L::Stopping)
            || (agent.lifecycle == L::Alive && agent.work == W::Working)
    }) || osc.is_some_and(|report| {
        matches!(
            report.state,
            P::Working | P::WaitingForInput | P::WaitingForPermission | P::WaitingForAuth
        )
    });
    let waiting = agent
        .is_some_and(|agent| matches!(agent.work, W::WaitingForInput | W::WaitingForPermission))
        || osc.is_some_and(|report| {
            matches!(report.state, P::WaitingForInput | P::WaitingForPermission)
        });
    let native_outcome = agent.and_then(|agent| {
        if matches!(agent.lifecycle, L::Starting | L::Stopping)
            || (agent.lifecycle == L::Alive && agent.work == W::Working)
        {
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
        }
    });
    let outcome = native_outcome.or_else(|| {
        osc.and_then(|report| match report.state {
            P::Done => Some(Outcome::Success),
            P::Error => Some(Outcome::Error),
            _ => None,
        })
    });
    Some(Observation {
        scope,
        active,
        waiting,
        outcome,
        receipt: None, // Revision also changes for names/coverage: not a turn ID.
        initially_unread: true,
    })
}
