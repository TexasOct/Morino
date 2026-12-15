//! Public discovery behavior against the real durable registry.
use std::sync::Arc;

use octarium_agent_protocol::AgentKey;
use octarium_sync::PoisonExt;

use octarium_agents::AgentDirectory;

use crate::test_support::{DiscoveryGate, Trace, fixture, registry};

#[test]
fn agent_discovery_lists_each_registered_agent_concurrently() {
    let f = fixture();
    let trace = Arc::new(Trace::default());
    let gate = Arc::new(DiscoveryGate::default());
    *trace.discovery_gate.lock_or_recover() = Some(gate.clone());
    let directory = AgentDirectory::new(
        registry(&trace, [&["first-saved"], &["second-saved"]]),
        AgentKey::new("first"),
    )
    .unwrap();
    let saved = directory
        .composite_catalog()
        .saved_sessions(&f.root, &f.root)
        .unwrap();
    assert!(
        gate.overlapped(),
        "per-agent discovery must overlap instead of listing sequentially"
    );
    assert_eq!(saved.len(), 2);
}
