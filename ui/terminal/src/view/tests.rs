mod agent;

fn state_label(state: crate::controller::TerminalState, exit: Option<u32>) -> String {
    use crate::controller::TerminalState;
    match state {
        TerminalState::Idle => "Not started".into(),
        TerminalState::Launching => "Launching".into(),
        TerminalState::Running => "Running".into(),
        TerminalState::Exited => exit.map_or_else(
            || "Exited".into(),
            |code| format!("Exited with code {code}"),
        ),
        TerminalState::Closing => "Closing".into(),
        TerminalState::CloseFailed => "Close not confirmed".into(),
        TerminalState::Closed => "Closed".into(),
        TerminalState::Failed => "Failed".into(),
    }
}
