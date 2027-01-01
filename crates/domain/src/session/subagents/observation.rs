//! Producer-assigned observation identities and retained facts; no runtime authority.
use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    ChildMessageEvidence, ChildSessionHistory, InspectionError, InspectionMessage,
    InspectionMessageKind, MAX_RETAINED_INSPECTIONS, SubagentActivity, SubagentHostStep,
    SubagentState,
};
use crate::session::history::HistoryBatch;

pub const OBSERVATION_KIND: &str = "morino.subagents.snapshot";
pub const OBSERVATION_INSPECTION_KIND: &str = "morino.subagents.inspect-reply";
pub const OBSERVATION_CONTROL_KIND: &str = "morino.subagents.control-reply";
pub const MAX_STEER_TEXT_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationIdentity {
    pub owner_session_uuid: String,
    pub provider_id: String,
    pub run_id: String,
    pub node_id: String,
}

impl ObservationIdentity {
    /// One captured child conversation. `node_id` is the transport handle of a
    /// single capture connection: a producer that reconnects after a restart
    /// rotates it while the child stays the same conversation, so it never
    /// separates two presentations of one child. Dispatch still addresses the
    /// exact capture through the full identity.
    pub fn same_child(&self, other: &Self) -> bool {
        self.owner_session_uuid == other.owner_session_uuid
            && self.provider_id == other.provider_id
            && self.run_id == other.run_id
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ObservationTarget {
    #[serde(flatten)]
    pub identity: ObservationIdentity,
    pub epoch: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ObservationNodeKind {
    Run,
    Agent,
    HostStep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ObservationFreshness {
    Live,
    LastKnown,
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObservationExecution {
    Foreground,
    Async,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationRunner {
    pub kind: String,
    pub provider: Option<String>,
    pub machine: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationControls {
    pub steer: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationNode {
    pub identity: ObservationIdentity,
    pub parent: Option<ObservationIdentity>,
    pub kind: ObservationNodeKind,
    pub label: String,
    pub state: SubagentState,
    pub mode: Option<String>,
    pub execution: Option<ObservationExecution>,
    #[serde(default)]
    pub detached: bool,
    pub workflow_key: Option<String>,
    pub predecessor: Option<ObservationIdentity>,
    pub context: Option<String>,
    pub runner: Option<ObservationRunner>,
    pub freshness: Option<ObservationFreshness>,
    pub controls: Option<ObservationControls>,
    pub started_at: Option<f64>,
    pub updated_at: Option<f64>,
    pub ended_at: Option<f64>,
    pub activity: Option<SubagentActivity>,
    pub host_step: Option<SubagentHostStep>,
    #[serde(default)]
    pub children: Vec<ObservationNode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationCoverage {
    pub complete: bool,
    pub modes: Vec<String>,
    pub limitations: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationOmitted {
    pub roots: u64,
    pub nodes: u64,
    pub history: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationSnapshot {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_mode: Option<String>,
    pub version: u32,
    pub owner_session_uuid: String,
    pub epoch: String,
    pub revision: u64,
    pub coverage: ObservationCoverage,
    pub roots: Vec<ObservationNode>,
    pub active_executions: u64,
    pub omitted: ObservationOmitted,
    pub history_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObservationField {
    Available,
    Unattributed,
    Absent,
    Unsupported,
    Unavailable,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationFields {
    pub task: ObservationField,
    pub transcript: ObservationField,
    pub output: ObservationField,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservationFieldErrors {
    pub transcript: Option<String>,
    pub output: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationTruncated {
    pub task: bool,
    pub messages: u64,
    pub final_output: bool,
    pub transcript: bool,
}
/// Absolute live projection for one producer attempt. Canonical record IDs come
/// from the actual child session commit, never content or display identities.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationStream {
    pub attempt: String,
    pub sequence: u64,
    pub session_id: String,
    pub committed_through: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_entry_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_message_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ObservationMetadata>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_loss: Option<ObservationContentLoss>,
    pub messages: Vec<ObservationStreamMessage>,
}
/// Projection loss, recovered only by adopted canonical record identities.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ObservationContentLoss {
    pub canonical_ids: Vec<String>,
    pub unidentified: bool,
}
/// Current child runtime facts, never inherited from the parent session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationMetadata {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub thinking: Option<String>,
    pub context_tokens: Option<u64>,
    pub context_window: Option<u64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObservationStreamPhase {
    Streaming,
    Complete,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationStreamMessage {
    /// Implementation-normalized evidence; never deserialized from source JSON.
    #[serde(skip)]
    pub normalized: Option<Box<ChildMessageEvidence>>,
    /// Original bounded message envelope; unlike text fallback, preserves metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_message: Option<Value>,
    /// Original tool execution event for parity with the main event adapter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_event: Option<Value>,
    /// Actual message slot assigned by the capture, not parsed from a display key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_key: Option<String>,
    /// Original position in the child message, supplied by the capture owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_offset: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<Value>>,
    pub key: String,
    pub role: String,
    pub kind: InspectionMessageKind,
    pub text: String,
    pub name: Option<String>,
    #[serde(default)]
    pub is_error: bool,
    pub phase: ObservationStreamPhase,
    pub canonical_id: Option<String>,
}
/// Who produced an inspect reply's message evidence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InspectProducer {
    /// Morino's own capture of the child session: typed raw messages only.
    Capture,
    /// The subagents plugin's preview-only inspection: status metadata without
    /// typed child evidence.
    #[default]
    Plugin,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationInspectReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<ObservationStream>,
    #[serde(default)]
    pub history: Option<ChildSessionHistory>,
    /// Explicit producer marker; legacy replies stay classified by typed evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer: Option<InspectProducer>,
    pub kind: String,
    pub version: u32,
    pub request_id: String,
    pub target: ObservationTarget,
    pub revision: u64,
    pub node_kind: Option<ObservationNodeKind>,
    pub label: Option<String>,
    pub status: Option<SubagentState>,
    /// Execution failure, independent of observation and transcript errors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_error: Option<String>,
    pub host_step: Option<SubagentHostStep>,
    pub task: Option<String>,
    #[serde(default)]
    pub messages: Vec<InspectionMessage>,
    pub transcript: Option<String>,
    pub final_output: Option<String>,
    pub fields: ObservationFields,
    pub field_errors: Option<ObservationFieldErrors>,
    pub truncated: ObservationTruncated,
    pub error: Option<InspectionError>,
}
impl ObservationInspectReply {
    /// Explicit producer marker, or the typed evidence subagents never sends.
    pub fn evidence_producer(&self) -> InspectProducer {
        self.producer.unwrap_or({
            if self.stream.is_some() || self.history.is_some() {
                InspectProducer::Capture
            } else {
                InspectProducer::Plugin
            }
        })
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct ObservationInspection {
    pub history: Option<HistoryBatch>,
    pub reply: ObservationInspectReply,
    /// Exact received JSON, including compatible future fields.
    pub source: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationInspectRequest {
    pub request_id: String,
    pub target: ObservationTarget,
    pub limit: usize,
}
impl ObservationInspectRequest {
    pub fn matches(&self, reply: &ObservationInspectReply) -> bool {
        self.request_id == reply.request_id && self.target == reply.target
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationSteerRequest {
    pub request_id: String,
    pub target: ObservationTarget,
    pub message: String,
    #[serde(default)]
    pub receipt_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlDeliveryState {
    Queued,
    Delivered,
    Refused,
    Unknown,
}

impl ControlDeliveryState {
    /// Terminal delivery states (`Delivered`, `Refused`, `Unknown`) are absorbing.
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Queued)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationControlReceipt {
    pub kind: String,
    pub version: u32,
    pub request_id: String,
    pub target: ObservationTarget,
    pub state: ControlDeliveryState,
    pub reason: Option<String>,
}
impl ObservationSteerRequest {
    pub fn matches(&self, receipt: &ObservationControlReceipt) -> bool {
        self.request_id == receipt.request_id && self.target == receipt.target
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum ObservationEvent {
    Snapshot(Option<Box<ObservationSnapshot>>),
    Inspection(Option<Box<ObservationInspection>>),
    Control(Option<Box<ObservationControlReceipt>>),
}
impl ObservationEvent {
    pub fn owner(&self) -> Option<&str> {
        match self {
            Self::Snapshot(Some(snapshot)) => Some(&snapshot.owner_session_uuid),
            Self::Inspection(Some(inspection)) => {
                Some(&inspection.reply.target.identity.owner_session_uuid)
            }
            Self::Control(Some(receipt)) => Some(&receipt.target.identity.owner_session_uuid),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RetainedObservation {
    pub snapshot: Option<ObservationSnapshot>,
    pub inspections: VecDeque<ObservationInspection>,
    pub control_receipts: VecDeque<ObservationControlReceipt>,
    pub connected: bool,
    pub saved_details: Vec<ObservationSavedDetail>,
    pub history_error: Option<String>,
    retired_epochs: VecDeque<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ObservationSavedDetail {
    pub identity: ObservationIdentity,
    pub task: Option<String>,
    pub task_truncated: bool,
    pub final_output: Option<String>,
    pub output_truncated: bool,
    /// Serialized saved artifact entry; never a fabricated RPC receipt.
    pub source: String,
}
impl RetainedObservation {
    pub fn restore(&mut self, history: Self) {
        // Late local hydration must not replace a live or previously retained feed.
        if self.snapshot.is_none() && !self.connected {
            *self = history;
        }
    }
    pub fn apply(&mut self, event: ObservationEvent) {
        match event {
            ObservationEvent::Snapshot(Some(snapshot)) => {
                if self.retired_epochs.contains(&snapshot.epoch) {
                    return;
                }
                if let Some(previous) = &self.snapshot {
                    if previous.owner_session_uuid != snapshot.owner_session_uuid {
                        return;
                    }
                    if previous.epoch == snapshot.epoch && previous.revision > snapshot.revision {
                        return;
                    }
                    if previous.epoch != snapshot.epoch {
                        self.retired_epochs.push_back(previous.epoch.clone());
                        while self.retired_epochs.len() > 16 {
                            self.retired_epochs.pop_front();
                        }
                        self.inspections.clear();
                        self.control_receipts.clear();
                    }
                }
                self.snapshot = Some(*snapshot);
                self.connected = true;
                self.saved_details.clear();
                self.history_error = None;
            }
            ObservationEvent::Snapshot(None) => self.disconnect(),
            ObservationEvent::Inspection(Some(mut inspection)) => {
                let target = &inspection.reply.target;
                if !self.connected
                    || !self.snapshot.as_ref().is_some_and(|snapshot| {
                        snapshot.owner_session_uuid == target.identity.owner_session_uuid
                            && snapshot.epoch == target.epoch
                    })
                {
                    return;
                }
                if let Some(previous) = self.inspections.iter().find(|previous| {
                    previous.reply.request_id == inspection.reply.request_id
                        && previous.reply.target == inspection.reply.target
                }) {
                    match (&previous.reply.stream, &inspection.reply.stream) {
                        (Some(prev_stream), Some(next_stream))
                            if prev_stream.attempt == next_stream.attempt
                                && prev_stream.session_id == next_stream.session_id
                                && next_stream.sequence < prev_stream.sequence =>
                        {
                            return;
                        }
                        (None, None) if inspection.reply.revision < previous.reply.revision => {
                            return;
                        }
                        _ => {}
                    }
                    if inspection.history.is_none()
                        && let Some(prev_batch) = previous.history.as_ref()
                        && let (Some(prev_h), Some(next_h)) =
                            (&previous.reply.history, &inspection.reply.history)
                        && prev_h.session_id == next_h.session_id
                        && prev_h.execution_leaf_id == next_h.execution_leaf_id
                        && ((prev_h.locator.is_some() && prev_h.locator == next_h.locator)
                            || (prev_h.locator.is_none()
                                && next_h.locator.is_none()
                                && prev_h.leaf_id == next_h.leaf_id))
                    {
                        inspection.history = Some(prev_batch.clone());
                    }
                }
                self.inspections
                    .retain(|previous| previous.reply.request_id != inspection.reply.request_id);
                while self.inspections.len() >= MAX_RETAINED_INSPECTIONS {
                    self.inspections.pop_front();
                }
                self.inspections.push_back(*inspection);
            }
            ObservationEvent::Inspection(None) => {}
            ObservationEvent::Control(Some(receipt)) => {
                if !self.connected
                    || !self.snapshot.as_ref().is_some_and(|snapshot| {
                        snapshot.owner_session_uuid == receipt.target.identity.owner_session_uuid
                            && snapshot.epoch == receipt.target.epoch
                    })
                {
                    return;
                }
                if self
                    .control_receipts
                    .iter()
                    .any(|old| old.request_id == receipt.request_id && old.state.is_terminal())
                {
                    return;
                }
                self.control_receipts
                    .retain(|old| old.request_id != receipt.request_id);
                while self.control_receipts.len() >= MAX_RETAINED_INSPECTIONS {
                    self.control_receipts.pop_front();
                }
                self.control_receipts.push_back(*receipt);
            }
            ObservationEvent::Control(None) => {}
        }
    }
    pub fn disconnect(&mut self) {
        self.connected = false;
        fn mark(nodes: &mut [ObservationNode]) {
            for node in nodes {
                node.freshness = Some(ObservationFreshness::Disconnected);
                node.controls = None;
                mark(&mut node.children);
            }
        }
        if let Some(snapshot) = &mut self.snapshot {
            mark(&mut snapshot.roots);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unmarked_replies_classify_by_the_typed_evidence_only_capture_can_send() {
        let raw = serde_json::json!({
            "kind": "morino.subagents.inspect-reply", "version": 1, "requestId": "request",
            "target": {"ownerSessionUuid": "owner", "providerId": "pi-subagents",
                "runId": "run", "nodeId": "node", "epoch": "epoch"},
            "revision": 1, "messages": [],
            "fields": {"task": "absent", "transcript": "available", "output": "absent"},
            "truncated": {"task": false, "messages": 0, "finalOutput": false, "transcript": false}
        });
        let plugin: ObservationInspectReply = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(plugin.producer, None);
        assert_eq!(plugin.evidence_producer(), InspectProducer::Plugin);
        let mut marked = raw.clone();
        marked["producer"] = serde_json::json!("capture");
        let capture: ObservationInspectReply = serde_json::from_value(marked).unwrap();
        assert_eq!(capture.evidence_producer(), InspectProducer::Capture);
        let mut typed = raw;
        typed["history"] = serde_json::json!({"version": 1, "entries": [],
            "truncated": {"earlier": false, "oversizedRecords": 0, "malformedRecords": 0,
                "partialRecords": 0}});
        let legacy: ObservationInspectReply = serde_json::from_value(typed).unwrap();
        assert_eq!(legacy.evidence_producer(), InspectProducer::Capture);
    }

    #[test]
    fn terminal_control_receipts_never_regress_or_flip() {
        let make_snapshot = |epoch: &str, revision: u64| {
            ObservationEvent::Snapshot(Some(Box::new(ObservationSnapshot {
                kind: OBSERVATION_KIND.into(),
                inventory_mode: None,
                version: 1,
                owner_session_uuid: "owner".into(),
                epoch: epoch.into(),
                revision,
                coverage: ObservationCoverage {
                    complete: true,
                    modes: Vec::new(),
                    limitations: Vec::new(),
                },
                roots: Vec::new(),
                active_executions: 0,
                omitted: ObservationOmitted {
                    roots: 0,
                    nodes: 0,
                    history: 0,
                },
                history_error: None,
            })))
        };
        let make_receipt = |epoch: &str, request_id: &str, state: ControlDeliveryState| {
            ObservationEvent::Control(Some(Box::new(ObservationControlReceipt {
                kind: OBSERVATION_CONTROL_KIND.into(),
                version: 1,
                request_id: request_id.into(),
                target: ObservationTarget {
                    identity: ObservationIdentity {
                        owner_session_uuid: "owner".into(),
                        provider_id: "provider".into(),
                        run_id: "run".into(),
                        node_id: "node".into(),
                    },
                    epoch: epoch.into(),
                },
                state,
                reason: None,
            })))
        };

        let mut retained = RetainedObservation::default();
        retained.apply(make_snapshot("epoch-1", 1));
        retained.apply(make_receipt(
            "epoch-1",
            "req-1",
            ControlDeliveryState::Queued,
        ));
        assert_eq!(
            retained.control_receipts[0].state,
            ControlDeliveryState::Queued
        );
        retained.apply(make_receipt(
            "epoch-1",
            "req-1",
            ControlDeliveryState::Delivered,
        ));
        assert_eq!(
            retained.control_receipts[0].state,
            ControlDeliveryState::Delivered
        );
        retained.apply(make_receipt(
            "epoch-1",
            "req-1",
            ControlDeliveryState::Queued,
        ));
        retained.apply(make_receipt(
            "epoch-1",
            "req-1",
            ControlDeliveryState::Refused,
        ));
        retained.apply(make_receipt(
            "epoch-1",
            "req-1",
            ControlDeliveryState::Unknown,
        ));
        assert_eq!(retained.control_receipts.len(), 1);
        assert_eq!(
            retained.control_receipts[0].state,
            ControlDeliveryState::Delivered
        );

        retained.apply(make_snapshot("epoch-2", 1));
        assert!(retained.control_receipts.is_empty());
        retained.apply(make_receipt(
            "epoch-2",
            "req-1",
            ControlDeliveryState::Queued,
        ));
        assert_eq!(
            retained.control_receipts[0].state,
            ControlDeliveryState::Queued
        );
    }

    #[test]
    fn inspection_apply_rejects_regressed_sequence_and_preserves_hydrated_history() {
        use crate::session::history::HistoryBatch;
        let make_snapshot = |epoch: &str, revision: u64| {
            ObservationEvent::Snapshot(Some(Box::new(ObservationSnapshot {
                kind: OBSERVATION_KIND.into(),
                inventory_mode: None,
                version: 1,
                owner_session_uuid: "owner".into(),
                epoch: epoch.into(),
                revision,
                coverage: ObservationCoverage {
                    complete: true,
                    modes: Vec::new(),
                    limitations: Vec::new(),
                },
                roots: Vec::new(),
                active_executions: 0,
                omitted: ObservationOmitted {
                    roots: 0,
                    nodes: 0,
                    history: 0,
                },
                history_error: None,
            })))
        };
        let make_inspection = |seq: u64, rev: u64, text: &str, batch: Option<HistoryBatch>| {
            let reply: ObservationInspectReply = serde_json::from_value(serde_json::json!({
                "kind": OBSERVATION_INSPECTION_KIND,
                "version": 1,
                "requestId": "req-mono",
                "target": {
                    "ownerSessionUuid": "owner",
                    "providerId": "provider",
                    "runId": "run",
                    "nodeId": "node",
                    "epoch": "epoch-1"
                },
                "revision": rev,
                "fields": { "task": "absent", "transcript": "available", "output": "available" },
                "truncated": { "task": false, "messages": 0, "finalOutput": false, "transcript": false },
                "history": {
                    "version": 1,
                    "sessionId": "child-1",
                    "leafId": "leaf-1",
                    "executionLeafId": "leaf-1",
                    "entries": [],
                    "truncated": { "earlier": false, "oversizedRecords": 0, "malformedRecords": 0, "partialRecords": 0 }
                },
                "stream": {
                    "attempt": "att-1",
                    "sequence": seq,
                    "sessionId": "child-1",
                    "messages": [{
                        "key": "m1",
                        "role": "assistant",
                        "kind": "text",
                        "text": text,
                        "name": null,
                        "phase": "streaming",
                        "canonicalId": null
                    }]
                }
            }))
            .unwrap();
            ObservationEvent::Inspection(Some(Box::new(ObservationInspection {
                history: batch,
                reply,
                source: text.into(),
            })))
        };
        let hydrated = HistoryBatch {
            leaf_id: Some("leaf-1".into()),
            entries: Vec::new(),
            usage: None,
            hooks: Vec::new(),
            hook_retention: None,
        };
        let mut retained = RetainedObservation::default();
        retained.apply(make_snapshot("epoch-1", 1));
        retained.apply(make_inspection(5, 5, "newer", Some(hydrated.clone())));
        // Regressed sequence is ignored.
        retained.apply(make_inspection(4, 9, "stale", None));
        assert_eq!(retained.inspections.len(), 1);
        assert_eq!(retained.inspections[0].source, "newer");
        // Newer push with matching history identity preserves hydrated batch.
        retained.apply(make_inspection(6, 6, "newest", None));
        assert_eq!(retained.inspections[0].source, "newest");
        assert_eq!(retained.inspections[0].history, Some(hydrated));
    }
}
