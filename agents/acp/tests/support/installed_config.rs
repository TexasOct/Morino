//! Configuration only for explicit ignored installed-provider controls.
use agent_client_protocol::AcpAgentConfig;

pub fn codex_config() -> AcpAgentConfig {
    AcpAgentConfig::new(
        std::env::var_os("OCTARIUM_CODEX_ACP_PATH")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "codex-acp".into()),
    )
}

/// The registration control never opens a real agy session.
#[allow(dead_code)]
pub fn agy_config() -> AcpAgentConfig {
    AcpAgentConfig::new(
        std::env::var_os("OCTARIUM_AGY_PATH")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "agy".into()),
    )
    .arg("acp")
}
