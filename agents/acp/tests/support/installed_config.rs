//! Configuration only for explicit ignored installed-provider controls.
use std::path::PathBuf;

use agent_client_protocol::AcpAgentConfig;

pub fn codex_config() -> AcpAgentConfig {
    AcpAgentConfig::new(
        std::env::var_os("MORINO_CODEX_ACP_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| "codex-acp".into()),
    )
}
