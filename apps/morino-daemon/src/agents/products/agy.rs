//! Antigravity CLI (`agy`) over its ACP server.
//!
//! `agy acp` is the product's own editor integration: it speaks ACP over
//! stdin/stdout and reuses the CLI's cached sign-in, models and permission
//! rules. The daemon only chooses the command and the product profile; protocol
//! work stays in `morino-acp`.
use std::{path::PathBuf, sync::Arc};

use morino_acp::{
    AcpAgentConfig,
    agent::{AcpHost, AutoApproveSpec, Catalog, Product},
};
use morino_agent_protocol::{
    AgentCapabilities, AgentFactory, AgentIdentity, AgentKey, AgentProfile, AgentRegistration,
    AgentRuntimeHost, AgentVersion, AutoApproveMode, Capability, SessionRecoverySupport,
    SettingsDiscovery, process_host::ProcessHost,
};
use morino_domain::session::subagents::{SubagentInspectionRequest, SubagentInspectionTarget};
use tokio::runtime::Handle;

/// Native namespace and provenance of the Antigravity product.
pub(crate) const KEY: &str = "agy";

const AUTO_APPROVE: AutoApproveSpec = AutoApproveSpec::new("turbo", "Turbo")
    .with_description("Run all commands without restrictions.")
    .with_companion_mode("auto")
    .with_restricted_modes(&["plan"]);

/// `agy` documents no variable that relocates its store, so `HOME` alone is the
/// captured authority.
const PRODUCT: Product = Product::new(KEY, ".gemini/antigravity-cli", None, &["PATH", "HOME"])
    .with_auto_approve(AUTO_APPROVE)
    .with_prompt_steering();

struct Profile;
impl AgentProfile for Profile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new(PRODUCT.key()),
            display_name: "Antigravity".into(),
            version: AgentVersion {
                sdk: Some("3.6.0".into()),
                ..AgentVersion::default()
            },
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
            .with(Capability::SavedHistory)
            .with(Capability::StreamingDeltas)
            .with(Capability::ToolEvents)
            .with(Capability::ModelSwitch)
            .with(Capability::ThinkingLevels)
            .with(Capability::SessionOptions)
            .with(Capability::Approvals)
            .with(Capability::AutoApproveMode)
            .with(Capability::CommandTargets)
            .with(Capability::QueueSteering)
            .with(Capability::QueueFollowUp)
            .with(Capability::QueueControl)
            .with(Capability::QueueResume)
            .with(Capability::SubagentEvents)
            .with(Capability::SubagentControl)
    }
    fn new_subagent_inspection(
        &self,
        target: SubagentInspectionTarget,
        limit: usize,
    ) -> Result<SubagentInspectionRequest, String> {
        match target {
            SubagentInspectionTarget::Observation(target) => {
                morino_acp::new_subagent_inspection(target, limit)
                    .map(SubagentInspectionRequest::Observation)
            }
        }
    }
    fn auto_approve_mode(&self) -> Option<AutoApproveMode> {
        PRODUCT.auto_approve_mode()
    }
    /// The session-free catalog answers models and thinking from one probe
    /// session, so the composer never asks for a connection first.
    fn settings_discovery(&self) -> SettingsDiscovery {
        SettingsDiscovery::Offline
    }
    fn recovery_support(&self) -> SessionRecoverySupport {
        SessionRecoverySupport {
            exact_native_load: true,
            history_replay: true,
            live_reattach: false,
        }
    }
    fn prompt_acceptance_is_authoritative(&self) -> bool {
        false
    }
}
struct Factory(
    AcpAgentConfig,
    Catalog,
    Option<Handle>,
    Option<Arc<dyn ProcessHost>>,
);
impl AgentFactory for Factory {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        let mut host = AcpHost::with_catalog(self.0.clone(), self.1.clone());
        if let Some(runtime) = &self.2 {
            host = host.with_runtime(runtime.clone());
        }
        if let Some(process_host) = &self.3 {
            host = host.with_process_host(Arc::clone(process_host));
        }
        Box::new(host)
    }
}
pub(crate) fn registration_on(
    runtime: Option<Handle>,
    process_host: Option<Arc<dyn ProcessHost>>,
) -> AgentRegistration {
    let config = AcpAgentConfig::new(
        std::env::var_os("MORINO_AGY_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| "agy".into()),
    )
    .arg("acp");
    let catalog = Catalog::new(PRODUCT, config.clone());
    AgentRegistration::new(
        Arc::new(Profile),
        Arc::new(Factory(config, catalog.clone(), runtime, process_host)),
    )
    .with_catalog(Arc::new(catalog))
}
