use std::collections::HashMap;

/// Terminal-agent runs owned by the worker. The map is the authoritative
/// projection; terminal events only update entries already admitted here.
pub(in crate::backend) struct TerminalState {
    pub(in crate::backend) terminal_agents:
        HashMap<octarium_api::terminal_agents::TerminalAgentRunId, crate::backend::terminal::Run>,
}
