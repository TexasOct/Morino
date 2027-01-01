//! Agent-neutral formal verification primitives for the full agent protocol.
//!
//! Organized into three zero-dependency modules shared by contract tests and
//! adapter verification suites:
//! * [`engine`]: explicit-state BFS model checker, deterministic PRNG, and
//!   stateful property runner with delta-shrinking.
//! * [`protocol`]: whole-protocol trace oracle, capability-soundness prober,
//!   and bounded history-pagination verifier.
//! * [`subagents`]: Assume-Guarantee trace oracle for subagent observations
//!   and active control receipts.
//! * [`ui_delivery`]: trace oracle for UI-delivered timeline convergence,
//!   chronology, settings continuity, and advertised option honesty.

pub mod engine;
pub mod protocol;
pub mod subagents;
pub mod ui_delivery;

pub use engine::{
    Counterexample, DeterministicRng, InvariantViolation, ModelCheckReport, StateModel,
    StatefulFailure, explore_bfs, run_stateful_model,
};
pub use protocol::{
    ProtocolTraceOracle, verify_history_page_source, verify_host_capability_soundness,
};
pub use subagents::SubagentTraceOracle;
pub use ui_delivery::UiDeliveryOracle;
