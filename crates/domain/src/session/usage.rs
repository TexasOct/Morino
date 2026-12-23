//! Absolute adapter-normalized usage observations, not billing estimates.
//!
//! Cache/reasoning counts may be subsets of input/output. Consumers must not
//! sum the breakdown to derive a total or accumulate repeated snapshots.

use serde::{Deserialize, Serialize};
use serde_json::Value;
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TokenUsage {
    pub input: u64,
    pub cached_input: u64,
    pub cache_write_input: u64,
    pub output: u64,
    pub reasoning_output: u64,
    pub total: u64,
}

/// Adapter-owned observation ordering, not an execution receipt. Sequence is
/// comparable only within the exact source; repeated reads must retain it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct UsageObservation {
    pub source: String,
    pub sequence: u64,
}
impl UsageObservation {
    pub fn new(source: String, sequence: u64) -> Self {
        Self { source, sequence }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct UsageSnapshot {
    pub observation: Option<UsageObservation>,
    /// None preserves legacy producers; false explicitly means consumption
    /// counters were not reported. Occupancy alone is not token consumption.
    pub counters_available: Option<bool>,
    pub last: TokenUsage,
    pub total: TokenUsage,
    /// Provider-defined current occupancy, distinct from cumulative consumption.
    pub context_tokens: Option<u64>,
    pub context_window: Option<u64>,
    /// Effective model when observed; never reinterpret this window after a
    /// model switch. Missing identity does not authorize a model match.
    pub provider: Option<String>,
    pub model: Option<String>,
    /// Inspection evidence only, never interpreted by generic consumers.
    pub raw: Value,
}

impl UsageSnapshot {
    /// No cross-source ordering or counter-size heuristic is authorized.
    pub fn is_older_than(&self, other: &Self) -> bool {
        match (&self.observation, &other.observation) {
            (Some(a), Some(b)) => a.source == b.source && a.sequence < b.sequence,
            _ => false,
        }
    }
}
