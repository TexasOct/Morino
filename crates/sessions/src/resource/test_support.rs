//! Test-only command-inventory fixture.
use super::SessionResource;

impl SessionResource {
    /// Fixture-only prompt inventory uses the same canonical owner as discovery.
    pub(crate) fn cache_prompt_commands(&mut self, names: impl IntoIterator<Item = String>) {
        let inventory = octarium_agent_protocol::response::CommandInventory {
            commands: names
                .into_iter()
                .map(|name| octarium_agent_protocol::response::AgentCommand {
                    name,
                    description: None,
                    input_hint: None,
                    source: "prompt".into(),
                })
                .collect(),
            ..Default::default()
        };
        assert!(self.adopt_command_inventory(inventory, false));
    }
}
