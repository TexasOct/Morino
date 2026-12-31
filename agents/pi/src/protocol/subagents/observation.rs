use std::collections::HashSet;

use morino_domain::session::subagents::{
    InspectionMessageKind, MAX_INSPECTION_BYTES, MAX_INSPECTION_MESSAGES, SubagentEvent,
    observation::{
        InspectProducer, MAX_STEER_TEXT_BYTES, OBSERVATION_CONTROL_KIND,
        OBSERVATION_INSPECTION_KIND, OBSERVATION_KIND, ObservationControlReceipt, ObservationEvent,
        ObservationIdentity, ObservationInspectReply, ObservationInspectRequest,
        ObservationInspection, ObservationNode, ObservationNodeKind, ObservationSnapshot,
        ObservationSteerRequest, ObservationStreamPhase, ObservationTarget,
    },
};
use serde_json::Value;

pub const OBSERVATION_WIDGET_KEY: &str = "morino-subagents";
pub const OBSERVATION_WIDGET_PREFIX: &str = "MORINO_SUBAGENTS_JSON:";
pub const OBSERVATION_INSPECT_WIDGET_KEY: &str = "morino-subagents-inspect";
pub const OBSERVATION_INSPECT_WIDGET_PREFIX: &str = "MORINO_SUBAGENTS_INSPECT_JSON:";
pub const OBSERVATION_CONTROL_WIDGET_KEY: &str = "morino-subagents-control";
pub const OBSERVATION_CONTROL_WIDGET_PREFIX: &str = "MORINO_SUBAGENTS_CONTROL_JSON:";
const MAX_REVISION: u64 = 9_007_199_254_740_991;
const MAX_CONTENT_BYTES: usize = 128 * 1024;
const MAX_DETAIL_BYTES: usize = 1024 * 1024;

pub(super) fn token(text: &str) -> Result<(), String> {
    if text.is_empty() || text.encode_utf16().count() > 256 || text.chars().any(char::is_control) {
        return Err("invalid observation identity".into());
    }
    Ok(())
}
pub(super) fn identity(value: &ObservationIdentity, owner: &str) -> Result<(), String> {
    if value.owner_session_uuid != owner
        || !matches!(
            value.provider_id.as_str(),
            "pi-subagents" | "pi-session-observer"
        )
    {
        return Err("foreign observation identity".into());
    }
    for text in [
        &value.owner_session_uuid,
        &value.provider_id,
        &value.run_id,
        &value.node_id,
    ] {
        token(text)?;
    }
    Ok(())
}
fn text(value: &str, chars: usize) -> Result<(), String> {
    if value.chars().count() > chars {
        Err("observation text exceeds bound".into())
    } else {
        Ok(())
    }
}
fn optional(value: &Option<String>, max: usize) -> Result<(), String> {
    value.as_deref().map_or(Ok(()), |value| text(value, max))
}
fn revision(value: u64) -> Result<(), String> {
    if value > MAX_REVISION {
        Err("observation revision exceeds producer range".into())
    } else {
        Ok(())
    }
}
fn node(
    value: &ObservationNode,
    owner: &str,
    parent: Option<&ObservationIdentity>,
    depth: usize,
    identities: &mut HashSet<ObservationIdentity>,
) -> Result<(), String> {
    if depth > 16 || identities.len() >= 1024 {
        return Err("observation tree exceeds bounds".into());
    }
    identity(&value.identity, owner)?;
    if !identities.insert(value.identity.clone()) {
        return Err("duplicate observation identity".into());
    }
    if let Some(parent) = parent {
        if value.parent.as_ref() != Some(parent) {
            return Err("observation parent does not match tree".into());
        }
    } else if let Some(parent) = &value.parent {
        identity(parent, owner)?;
    }
    if let Some(predecessor) = &value.predecessor {
        identity(predecessor, owner)?;
    }
    text(&value.label, 160)?;
    if value
        .controls
        .as_ref()
        .is_some_and(|controls| controls.steer)
        && value.kind != ObservationNodeKind::Agent
    {
        return Err("only an agent node can advertise steering".into());
    }
    for value in [&value.mode, &value.workflow_key, &value.context] {
        optional(value, 256)?;
    }
    if let Some(activity) = &value.activity {
        optional(&activity.state, 160)?;
        optional(&activity.current_tool, 160)?;
    }
    if let Some(runner) = &value.runner {
        text(&runner.kind, 64)?;
        optional(&runner.provider, 160)?;
        optional(&runner.machine, 160)?;
    }
    if (value.kind == ObservationNodeKind::HostStep) != value.host_step.is_some() {
        return Err("invalid observed host-step metadata".into());
    }
    if let Some(host) = &value.host_step {
        for value in [
            &host.provider,
            &host.role,
            &host.reason_code,
            &host.detail,
            &host.target,
            &host.report,
        ] {
            optional(value, 2000)?;
        }
    }
    for child in &value.children {
        node(child, owner, Some(&value.identity), depth + 1, identities)?;
    }
    Ok(())
}
pub(crate) fn snapshot(value: &ObservationSnapshot) -> Result<(), String> {
    if value.inventory_mode.as_deref().is_some_and(|mode| {
        !matches!(
            mode,
            "full-tree-companion" | "native-tree-companion" | "independent-companion"
        )
    }) {
        return Err("unsupported observation inventory mode".into());
    }
    token(&value.owner_session_uuid)?;
    token(&value.epoch)?;
    revision(value.revision)?;
    for count in [
        value.active_executions,
        value.omitted.roots,
        value.omitted.nodes,
        value.omitted.history,
    ] {
        revision(count)?;
    }
    if value.roots.len() > 50
        || value.coverage.modes.len() > 32
        || value.coverage.limitations.len() > 32
    {
        return Err("observation inventory exceeds bound".into());
    }
    for mode in &value.coverage.modes {
        text(mode, 64)?;
    }
    for limitation in &value.coverage.limitations {
        text(limitation, 2000)?;
    }
    optional(&value.history_error, 2000)?;
    let mut identities = HashSet::new();
    for root in &value.roots {
        node(root, &value.owner_session_uuid, None, 0, &mut identities)?;
    }
    Ok(())
}
fn structured_evidence(id: Option<&str>, content: Option<&Vec<Value>>) -> Result<(), String> {
    if let Some(id) = id {
        token(id)?;
    }
    if let Some(content) = content
        && serde_json::to_vec(content)
            .map_err(|e| e.to_string())?
            .len()
            > MAX_CONTENT_BYTES
    {
        return Err("observation structured content exceeds byte bound".into());
    }
    Ok(())
}
pub(super) fn original_evidence(
    raw: Option<&Value>,
    event: Option<&Value>,
    role: &str,
    tool_id: Option<&str>,
    kind: InspectionMessageKind,
    phase: Option<ObservationStreamPhase>,
) -> Result<(), String> {
    if raw.is_some() && event.is_some() {
        return Err("ambiguous original observation evidence".into());
    }
    for value in [raw, event].into_iter().flatten() {
        if !value.is_object()
            || serde_json::to_vec(value).map_err(|e| e.to_string())?.len() > MAX_CONTENT_BYTES
        {
            return Err("original observation envelope exceeds bound or is not an object".into());
        }
    }
    if raw.is_some_and(|raw| {
        raw["role"].as_str() != Some(role)
            || (role == "toolResult" && raw["toolCallId"].as_str() != tool_id)
    }) {
        return Err("original observation message identity does not match".into());
    }
    if let Some(event) = event
        && (!matches!(
            event["type"].as_str(),
            Some("tool_execution_update" | "tool_execution_end")
        ) || role != "toolResult"
            || kind != InspectionMessageKind::ToolResult
            || tool_id.is_none()
            || event["toolCallId"].as_str() != tool_id
            || phase
                != Some(if event["type"] == "tool_execution_update" {
                    ObservationStreamPhase::Streaming
                } else {
                    ObservationStreamPhase::Complete
                }))
    {
        return Err("original tool observation identity does not match".into());
    }
    Ok(())
}
pub(super) fn evidence_correspondence(
    raw: Option<&Value>,
    event: Option<&Value>,
    content: Option<&Vec<Value>>,
    name: Option<&str>,
    is_error: Option<bool>,
) -> Result<(), String> {
    let original = raw.or_else(|| {
        event.map(|event| {
            if event["type"] == "tool_execution_update" {
                &event["partialResult"]
            } else {
                &event["result"]
            }
        })
    });
    if let (Some(original), Some(content)) = (original, content)
        && original.get("content").is_some_and(|value| match value {
            Value::String(text) => !matches!(content.as_slice(), [block] if block["type"] == "text" && block["text"].as_str() == Some(text.as_str())),
            Value::Array(values) => values != content,
            _ => true,
        })
    {
        return Err("original observation content does not match".into());
    }
    if let Some(original) = raw.filter(|raw| raw["role"] == "toolResult").or(event)
        && (name.is_some()
            && original
                .get("toolName")
                .and_then(Value::as_str)
                .is_some_and(|original| Some(original) != name)
            || is_error.is_some()
                && original
                    .get("isError")
                    .and_then(Value::as_bool)
                    .is_some_and(|original| Some(original) != is_error))
    {
        return Err("original tool observation state does not match".into());
    }
    Ok(())
}
fn reply(value: &ObservationInspectReply) -> Result<(), String> {
    if !super::request_id_valid(&value.request_id) || value.messages.len() > MAX_INSPECTION_MESSAGES
    {
        return Err("invalid observation request or message count".into());
    }
    identity(
        &value.target.identity,
        &value.target.identity.owner_session_uuid,
    )?;
    token(&value.target.epoch)?;
    revision(value.revision)?;
    revision(value.truncated.messages)?;
    optional(&value.label, 160)?;
    optional(&value.task, 2000)?;
    optional(&value.execution_error, 2000)?;
    if value
        .final_output
        .as_ref()
        .is_some_and(|value| value.len() > 8000)
        || value
            .transcript
            .as_ref()
            .is_some_and(|value| value.len() > 16_000)
    {
        return Err("observation detail exceeds byte bound".into());
    }
    if let Some(error) = &value.error {
        text(&error.message, 2000)?;
    }
    if let Some(errors) = &value.field_errors {
        optional(&errors.transcript, 2000)?;
        optional(&errors.output, 2000)?;
    }
    for message in &value.messages {
        structured_evidence(message.tool_call_id.as_deref(), message.content.as_ref())?;
        original_evidence(
            message.raw_message.as_ref(),
            message.tool_event.as_ref(),
            &message.role,
            message.tool_call_id.as_deref(),
            message.kind,
            message.phase,
        )?;
        evidence_correspondence(
            message.raw_message.as_ref(),
            message.tool_event.as_ref(),
            message.content.as_ref(),
            message.name.as_deref(),
            message.is_error,
        )?;
        text(&message.role, 32)?;
        optional(&message.name, 96)?;
        if message.text.len() > MAX_CONTENT_BYTES {
            return Err("observation message exceeds byte bound".into());
        }
    }
    if let Some(stream) = &value.stream {
        token(&stream.attempt)?;
        token(&stream.session_id)?;
        if value
            .history
            .as_ref()
            .and_then(|history| history.session_id.as_ref())
            .is_some_and(|id| id != &stream.session_id)
        {
            return Err("observation stream and history sessions differ".into());
        }
        revision(stream.sequence)?;
        for id in [&stream.task_entry_id, &stream.task_message_key]
            .into_iter()
            .flatten()
        {
            token(id)?;
        }
        if let Some(loss) = &stream.content_loss {
            if loss.canonical_ids.len() > 200 {
                return Err("observation content loss exceeds bound".into());
            }
            let mut ids = HashSet::new();
            for id in &loss.canonical_ids {
                token(id)?;
                if !ids.insert(id) {
                    return Err("duplicate observation content loss identity".into());
                }
            }
        }
        if let Some(metadata) = &stream.metadata {
            optional(&metadata.model, 256)?;
            optional(&metadata.provider, 256)?;
            optional(&metadata.thinking, 256)?;
            for count in [metadata.context_tokens, metadata.context_window]
                .into_iter()
                .flatten()
            {
                revision(count)?;
            }
        }
        if let Some(id) = &stream.committed_through {
            token(id)?;
        }
        if stream.messages.len() > 32 {
            return Err("observation stream exceeds message bound".into());
        }
        let mut keys = HashSet::new();
        let mut slots = HashSet::new();
        for message in &stream.messages {
            structured_evidence(message.tool_call_id.as_deref(), message.content.as_ref())?;
            original_evidence(
                message.raw_message.as_ref(),
                message.tool_event.as_ref(),
                &message.role,
                message.tool_call_id.as_deref(),
                message.kind,
                Some(message.phase),
            )?;
            evidence_correspondence(
                message.raw_message.as_ref(),
                message.tool_event.as_ref(),
                message.content.as_ref(),
                message.name.as_deref(),
                Some(message.is_error),
            )?;
            token(&message.key)?;
            if !keys.insert(&message.key) {
                return Err("duplicate observation stream key".into());
            }
            text(&message.role, 32)?;
            optional(&message.name, 96)?;
            if message.text.len() > MAX_CONTENT_BYTES {
                return Err("observation stream text exceeds byte bound".into());
            }
            if let Some(key) = &message.message_key {
                token(key)?;
                let offset = message
                    .block_offset
                    .ok_or("message slot is missing its block offset")?;
                if !slots.insert((key, offset)) {
                    return Err("duplicate observation message slot".into());
                }
            }
            if message
                .block_offset
                .is_some_and(|offset| offset > 1_000_000)
            {
                return Err("observation block offset exceeds bound".into());
            }
            if let Some(id) = &message.canonical_id {
                token(id)?;
                if message.phase != ObservationStreamPhase::Complete {
                    return Err("uncommitted observation stream has canonical identity".into());
                }
            }
        }
    }
    if value.evidence_producer() == InspectProducer::Plugin && value.stream.is_some() {
        return Err("plugin reply must not carry live capture frames".into());
    }
    Ok(())
}

pub(super) fn decode_widget(raw: &Value) -> Option<SubagentEvent> {
    let key = raw.get("widgetKey")?.as_str()?;
    if key == OBSERVATION_CONTROL_WIDGET_KEY {
        let decode = || -> Result<SubagentEvent, String> {
            let Some(lines) = raw.get("widgetLines").filter(|lines| !lines.is_null()) else {
                return Ok(SubagentEvent::Observation(ObservationEvent::Control(None)));
            };
            let lines = lines
                .as_array()
                .ok_or("control widgetLines must be an array")?;
            if lines.len() != 1 {
                return Err("expected one control receipt line".into());
            }
            let source = lines[0]
                .as_str()
                .and_then(|line| line.strip_prefix(OBSERVATION_CONTROL_WIDGET_PREFIX))
                .ok_or("missing control receipt prefix")?;
            if source.len() > MAX_INSPECTION_BYTES {
                return Err("control receipt exceeds transport bound".into());
            }
            let receipt: ObservationControlReceipt =
                super::parse(source, OBSERVATION_CONTROL_KIND)?;
            if !super::request_id_valid(&receipt.request_id) {
                return Err("invalid control request ID".into());
            }
            identity(
                &receipt.target.identity,
                &receipt.target.identity.owner_session_uuid,
            )?;
            token(&receipt.target.epoch)?;
            optional(&receipt.reason, 2000)?;
            Ok(SubagentEvent::Observation(ObservationEvent::Control(Some(
                Box::new(receipt),
            ))))
        };
        return Some(decode().unwrap_or_else(|message| SubagentEvent::Malformed {
            widget_key: key.to_owned(),
            message,
        }));
    }
    let (prefix, is_snapshot) = match key {
        OBSERVATION_WIDGET_KEY => (OBSERVATION_WIDGET_PREFIX, true),
        OBSERVATION_INSPECT_WIDGET_KEY => (OBSERVATION_INSPECT_WIDGET_PREFIX, false),
        _ => return None,
    };
    let event = |event| SubagentEvent::Observation(event);
    let Some(lines) = raw.get("widgetLines").filter(|lines| !lines.is_null()) else {
        return Some(event(if is_snapshot {
            ObservationEvent::Snapshot(None)
        } else {
            ObservationEvent::Inspection(None)
        }));
    };
    let decode =
        || -> Result<SubagentEvent, String> {
            let lines = lines.as_array().ok_or("widgetLines must be an array")?;
            if lines.len() != 1 {
                return Err("expected one observation line".into());
            }
            let source = lines[0]
                .as_str()
                .and_then(|line| line.strip_prefix(prefix))
                .ok_or("missing observation prefix")?;
            let max_bytes = if is_snapshot {
                MAX_INSPECTION_BYTES
            } else {
                MAX_DETAIL_BYTES
            };
            if source.len() > max_bytes {
                return Err("observation frame exceeds byte bound".into());
            }
            if is_snapshot {
                let value: ObservationSnapshot = super::parse(source, OBSERVATION_KIND)?;
                snapshot(&value)?;
                Ok(event(ObservationEvent::Snapshot(Some(Box::new(value)))))
            } else {
                let mut value: ObservationInspectReply =
                    super::parse(source, OBSERVATION_INSPECTION_KIND)?;
                reply(&value)?;
                crate::agent::child::normalize_observation_reply(&mut value);
                crate::agent::child::locate_history(value.history.as_mut(), source);
                Ok(event(ObservationEvent::Inspection(Some(Box::new(
                    ObservationInspection {
                        history: {
                            if value.history.as_ref().is_some_and(|history| {
                                history.entries.len() > MAX_INSPECTION_MESSAGES
                            }) {
                                return Err("child history exceeds entry bound".into());
                            }
                            // The complete observation frame has its own bounded
                            // budget. Legacy detail retains its original 64-KiB cap.
                            super::select_child_history(value.history.as_mut(), false)?
                        },
                        reply: value,
                        source: source.to_owned(),
                    },
                )))))
            }
        };
    Some(decode().unwrap_or_else(|message| SubagentEvent::Malformed {
        widget_key: key.to_owned(),
        message,
    }))
}

pub fn inspection_command(request: &ObservationInspectRequest) -> Result<Value, String> {
    if !super::request_id_valid(&request.request_id)
        || !(1..=MAX_INSPECTION_MESSAGES).contains(&request.limit)
    {
        return Err("invalid observation request".into());
    }
    identity(
        &request.target.identity,
        &request.target.identity.owner_session_uuid,
    )?;
    token(&request.target.epoch)?;
    let source = serde_json::to_vec(request).map_err(|error| error.to_string())?;
    if source.len() > 4096 {
        return Err("observation request exceeds bound".into());
    }
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(source);
    Ok(
        serde_json::json!({"type":"prompt", "message":format!("/morino-subagents-inspect {encoded}")}),
    )
}

pub fn has_inspection_command(data: &Value) -> Result<bool, String> {
    super::has_extension_command(data, "morino-subagents-inspect")
}

pub fn uninspect_command(request_id: &str) -> Result<Value, String> {
    if !super::request_id_valid(request_id) {
        return Err("invalid observation unsubscribe request".into());
    }
    Ok(serde_json::json!({
        "type": "prompt",
        "message": format!("/morino-subagents-uninspect {request_id}")
    }))
}

pub fn new_inspection_request(
    target: ObservationTarget,
    limit: usize,
) -> Result<ObservationInspectRequest, String> {
    let request_id = super::new_request_id()?;
    let request = ObservationInspectRequest {
        request_id,
        target,
        limit,
    };
    inspection_command(&request)?;
    Ok(request)
}

pub fn steer_command(request: &ObservationSteerRequest) -> Result<Value, String> {
    if !super::request_id_valid(&request.request_id)
        || request.request_id.len() > 128
        || !request
            .request_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        || (!request.receipt_only && request.message.trim().is_empty())
        || request.message.len() > MAX_STEER_TEXT_BYTES
    {
        return Err("invalid child steering request".into());
    }
    identity(
        &request.target.identity,
        &request.target.identity.owner_session_uuid,
    )?;
    token(&request.target.epoch)?;
    let source = serde_json::to_vec(request).map_err(|error| error.to_string())?;
    if source.len() > 24 * 1024 {
        return Err("encoded child steering request exceeds bound".into());
    }
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(source);
    Ok(serde_json::json!({"type":"prompt", "message":format!("/morino-subagents-steer {encoded}")}))
}

pub fn has_steer_command(data: &Value) -> Result<bool, String> {
    super::has_extension_command(data, "morino-subagents-steer")
}

pub fn new_steer_request(
    target: ObservationTarget,
    message: String,
) -> Result<ObservationSteerRequest, String> {
    let request_id = super::new_request_id()?;
    let request = ObservationSteerRequest {
        request_id,
        target,
        message,
        receipt_only: false,
    };
    steer_command(&request)?;
    Ok(request)
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use morino_domain::{
        ConversationState,
        session::{
            event::SessionEvent,
            subagents::observation::{ControlDeliveryState, ObservationFreshness},
        },
    };
    use serde_json::json;

    use super::*;

    #[test]
    fn plugin_replies_cannot_claim_captured_typed_evidence() {
        let inspect = |value: Value| {
            decode_widget(&json!({"widgetKey": OBSERVATION_INSPECT_WIDGET_KEY,
                "widgetLines":[format!("{OBSERVATION_INSPECT_WIDGET_PREFIX}{value}")]}))
            .unwrap()
        };
        let value = json!({"kind": OBSERVATION_INSPECTION_KIND, "version":1,"requestId":"inspect",
            "target":{"epoch":"epoch","ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node"},
            "revision":1,"messages":[],"producer":"plugin",
            "fields":{"task":"absent","transcript":"available","output":"absent"},
            "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
            "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","messages":[]}});
        assert!(matches!(
            inspect(value.clone()),
            SubagentEvent::Malformed { .. }
        ));
        let mut captured = value;
        captured["producer"] = json!("capture");
        let SubagentEvent::Observation(ObservationEvent::Inspection(Some(inspection))) =
            inspect(captured)
        else {
            panic!("a captured reply must decode");
        };
        assert_eq!(
            inspection.reply.evidence_producer(),
            InspectProducer::Capture
        );
    }

    #[test]
    fn independent_session_observer_retains_its_namespace_and_partial_coverage() {
        let value = json!({"kind": OBSERVATION_KIND, "version":1, "ownerSessionUuid":"owner",
            "epoch":"epoch", "revision":1, "inventoryMode":"independent-companion",
            "coverage":{"complete":false,"modes":["native-session"],"limitations":["No inferred run identities"]},
            "roots":[{"identity":{"ownerSessionUuid":"owner","providerId":"pi-session-observer","runId":"session","nodeId":"capture"},
                "kind":"agent","label":"Observed Pi session","state":"paused","freshness":"disconnected","children":[]}],
            "activeExecutions":0,"omitted":{"roots":0,"nodes":0,"history":0}});
        let snapshot: ObservationSnapshot = serde_json::from_value(value).unwrap();
        super::snapshot(&snapshot).unwrap();
        assert!(!snapshot.coverage.complete);
        let mut foreign = snapshot;
        foreign.roots[0].identity.provider_id = "unregistered-provider".into();
        assert!(super::snapshot(&foreign).is_err());
    }

    #[test]
    fn stream_capture_decodes_exact_ids_and_rejects_unbounded_or_uncommitted_identity() {
        let value = json!({"kind": OBSERVATION_INSPECTION_KIND, "version":1,"requestId":"inspect",
            "target":{"epoch":"epoch","ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"attempt-node"},
            "revision":2,"messages":[],"fields":{"task":"absent","transcript":"available","output":"absent"},
            "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
            "stream":{"attempt":"attempt","sequence":4,"sessionId":"child","committedThrough":"record",
              "messages":[{"key":"message:0","role":"assistant","kind":"text","text":"increment","phase":"complete","canonicalId":"record"}]}});
        let decode = |value: &Value| {
            decode_widget(&json!({"widgetKey": OBSERVATION_INSPECT_WIDGET_KEY,
                "widgetLines":[format!("{OBSERVATION_INSPECT_WIDGET_PREFIX}{value}")]}))
            .unwrap()
        };
        let SubagentEvent::Observation(ObservationEvent::Inspection(Some(inspection))) =
            decode(&value)
        else {
            panic!("expected a bounded stream inspection");
        };
        assert_eq!(
            inspection.reply.stream.as_ref().unwrap().messages[0]
                .canonical_id
                .as_deref(),
            Some("record")
        );
        assert!(inspection.source.contains("increment"));
        let mut bad = value.clone();
        bad["stream"]["messages"][0]["phase"] = json!("streaming");
        assert!(matches!(decode(&bad), SubagentEvent::Malformed { .. }));
        bad = value.clone();
        bad["stream"]["messages"][0]["text"] = json!("😀".repeat(MAX_CONTENT_BYTES / 4 + 1));
        assert!(matches!(decode(&bad), SubagentEvent::Malformed { .. }));
        bad = value.clone();
        bad["stream"]["messages"] = json!(vec![value["stream"]["messages"][0].clone(); 33]);
        assert!(matches!(decode(&bad), SubagentEvent::Malformed { .. }));
        bad = value.clone();
        bad["stream"]["sequence"] = json!(9_007_199_254_740_992_u64);
        assert!(matches!(decode(&bad), SubagentEvent::Malformed { .. }));
        bad = value.clone();
        bad["stream"]["messages"][0]["messageKey"] = json!("message");
        assert!(
            matches!(decode(&bad), SubagentEvent::Malformed { .. }),
            "grouping needs an original offset"
        );
        bad["stream"]["messages"][0]["blockOffset"] = json!(0);
        let mut duplicate = bad["stream"]["messages"][0].clone();
        duplicate["key"] = json!("different-display-key");
        bad["stream"]["messages"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        assert!(
            matches!(decode(&bad), SubagentEvent::Malformed { .. }),
            "display keys cannot conceal duplicate message slots"
        );
        let mut legacy = value;
        legacy.as_object_mut().unwrap().remove("stream");
        assert!(!matches!(decode(&legacy), SubagentEvent::Malformed { .. }));
    }

    #[test]
    fn execution_boundary_failure_and_recoverable_loss_are_optional_bounded_evidence() {
        let mut value = json!({"kind":OBSERVATION_INSPECTION_KIND,"version":1,"requestId":"inspect",
            "target":{"epoch":"epoch","ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node"},
            "revision":1,"executionError":"Subagent timed out after 1800000ms.",
            "history":{"version":1,"sessionId":"child","leafId":null,"executionLeafId":"final-A","entries":[],
                "truncated":{"earlier":true,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}},
            "fields":{"task":"absent","transcript":"available","output":"absent"},
            "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
            "stream":{"attempt":"attempt","sequence":1,"sessionId":"child",
                "contentLoss":{"canonicalIds":["actual-record"],"unidentified":false},"messages":[]}});
        let decode = |v: &Value| {
            decode_widget(&json!({"widgetKey":OBSERVATION_INSPECT_WIDGET_KEY,
            "widgetLines":[format!("{OBSERVATION_INSPECT_WIDGET_PREFIX}{v}")]}))
            .unwrap()
        };
        let SubagentEvent::Observation(ObservationEvent::Inspection(Some(inspection))) =
            decode(&value)
        else {
            panic!("new optional evidence decodes");
        };
        assert_eq!(
            inspection
                .reply
                .history
                .unwrap()
                .execution_leaf_id
                .as_deref(),
            Some("final-A")
        );
        assert_eq!(
            inspection.reply.execution_error.as_deref(),
            Some("Subagent timed out after 1800000ms.")
        );
        value["stream"]["contentLoss"]["canonicalIds"] = json!(["same", "same"]);
        assert!(matches!(decode(&value), SubagentEvent::Malformed { .. }));
        value["stream"]["contentLoss"]["canonicalIds"] = json!([]);
        value["history"]["executionLeafId"] = json!("");
        assert!(matches!(decode(&value), SubagentEvent::Malformed { .. }));
        value["history"]
            .as_object_mut()
            .unwrap()
            .remove("executionLeafId");
        value.as_object_mut().unwrap().remove("executionError");
        value["stream"]
            .as_object_mut()
            .unwrap()
            .remove("contentLoss");
        assert!(
            !matches!(decode(&value), SubagentEvent::Malformed { .. }),
            "old producer remains readable"
        );
    }

    // Genuine current-SDK/stock-producer acceptance lives in
    // tests/node/installed/subagents-startup.test.mjs. Execution-owned legacy wire
    // decoding below remains covered without an unavailable fork/capture harness.

    fn fixture() -> Value {
        json!({"kind":OBSERVATION_KIND,"version":1,"ownerSessionUuid":"owner","epoch":"epoch-a","revision":2,
            "coverage":{"complete":false,"modes":["single","delegated"],"limitations":["Fixture coverage"]},
            "roots":[{"identity":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"one","nodeId":"root"},
                "kind":"run","label":"single","state":"complete","children":[
                    {"identity":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"one","nodeId":"child:0"},
                     "parent":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"one","nodeId":"root"},
                     "kind":"agent","label":"worker","state":"complete","children":[]}
                ]}],"activeExecutions":0,"omitted":{"roots":0,"nodes":0,"history":0}})
    }
    fn frame(value: &Value) -> SubagentEvent {
        decode_widget(&json!({"widgetKey":OBSERVATION_WIDGET_KEY,"widgetLines":[format!("{OBSERVATION_WIDGET_PREFIX}{value}")]})).unwrap()
    }
    fn apply(state: &mut ConversationState, value: &Value) {
        state.apply(SessionEvent::Subagents(frame(value)));
    }

    #[test]
    fn observation_revisions_epochs_and_disconnect_retain_facts_without_retirement_authority() {
        let mut state = ConversationState::default();
        let mut value = fixture();
        value["roots"][0]["children"][0]["state"] = json!("running");
        value["activeExecutions"] = json!(1);
        apply(&mut state, &value);
        assert!(state.subagent_observation.connected);
        assert!(
            !state.has_retained_extension_work(),
            "Observation is not the registered liveness provider"
        );
        value["revision"] = json!(1);
        value["roots"][0]["label"] = json!("obsolete");
        apply(&mut state, &value);
        assert_eq!(
            state
                .subagent_observation
                .snapshot
                .as_ref()
                .unwrap()
                .revision,
            2
        );
        value["epoch"] = json!("replacement");
        apply(&mut state, &value);
        value["epoch"] = json!("epoch-a");
        value["revision"] = json!(99);
        apply(&mut state, &value);
        assert_eq!(
            state.subagent_observation.snapshot.as_ref().unwrap().epoch,
            "replacement"
        );
        state.apply(SessionEvent::Subagents(SubagentEvent::Observation(
            ObservationEvent::Snapshot(None),
        )));
        assert!(!state.subagent_observation.connected);
        let retained = &state.subagent_observation.snapshot.as_ref().unwrap().roots[0].children[0];
        assert_eq!(retained.freshness, Some(ObservationFreshness::Disconnected));
        assert_eq!(
            retained.state,
            morino_domain::session::subagents::SubagentState::Running
        );
    }

    #[test]
    fn identities_parents_duplicate_nodes_and_oversize_frames_are_validated_at_pi_boundary() {
        for mutate in 0..7 {
            let mut value = fixture();
            match mutate {
                0 => {
                    value["roots"][0]["children"][0]["identity"]["ownerSessionUuid"] =
                        json!("foreign")
                }
                1 => value["roots"][0]["children"][0]["parent"]["nodeId"] = json!("wrong"),
                2 => {
                    let duplicate = value["roots"][0]["children"][0].clone();
                    value["roots"][0]["children"]
                        .as_array_mut()
                        .unwrap()
                        .push(duplicate);
                }
                3 => value["revision"] = json!(MAX_REVISION + 1),
                4 => value["future"] = json!("x".repeat(MAX_INSPECTION_BYTES)),
                5 => value["omitted"]["history"] = json!(MAX_REVISION + 1),
                _ => value["activeExecutions"] = json!(MAX_REVISION + 1),
            }
            assert!(
                matches!(frame(&value), SubagentEvent::Malformed { .. }),
                "case {mutate}"
            );
        }
        let mut value = fixture();
        value["future"] = json!({"compatible":true});
        assert!(matches!(
            frame(&value),
            SubagentEvent::Observation(ObservationEvent::Snapshot(Some(_)))
        ));
    }

    #[test]
    fn encoded_command_preserves_opaque_identifiers_and_inspection_retraction_preserves_exact_source()
     {
        let request = ObservationInspectRequest {
            request_id: "inspect_42".into(),
            limit: 100,
            target: ObservationTarget {
                epoch: "epoch-a".into(),
                identity: ObservationIdentity {
                    owner_session_uuid: "owner".into(),
                    provider_id: "pi-subagents".into(),
                    run_id: "opaque --id / 空格".into(),
                    node_id: "child:0".into(),
                },
            },
        };
        let command = inspection_command(&request).unwrap();
        let encoded = command["message"]
            .as_str()
            .unwrap()
            .strip_prefix("/morino-subagents-inspect ")
            .unwrap();
        assert!(!encoded.contains(char::is_whitespace));
        let decoded: ObservationInspectRequest = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(encoded)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(request, decoded);
        let detail = json!({"kind":OBSERVATION_INSPECTION_KIND,"version":1,"requestId":request.request_id,"target":request.target,
            "revision":2,"nodeKind":"agent","task":"任务\nexact","messages":[],"finalOutput":"output",
            "fields":{"task":"available","transcript":"absent","output":"available"},
            "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},"future":{"original":true}});
        let source = serde_json::to_string_pretty(&detail).unwrap();
        let event = decode_widget(&json!({"widgetKey":OBSERVATION_INSPECT_WIDGET_KEY,"widgetLines":[format!("{OBSERVATION_INSPECT_WIDGET_PREFIX}{source}")]})).unwrap();
        let mut state = ConversationState::default();
        apply(&mut state, &fixture());
        state.apply(SessionEvent::Subagents(event));
        state.apply(SessionEvent::Subagents(
            decode_widget(&json!({"widgetKey":OBSERVATION_INSPECT_WIDGET_KEY})).unwrap(),
        ));
        assert_eq!(state.subagent_observation.inspections.len(), 1);
        let received = state.subagent_observation.inspections.back().unwrap();
        assert_eq!(received.source, source);
        assert!(request.matches(&received.reply));
    }

    #[test]
    fn child_control_command_preserves_text_and_bounds_the_actual_frame() {
        let target: ObservationTarget = serde_json::from_value(json!({"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"same name / 空格","nodeId":"child:0","epoch":"epoch-a"})).unwrap();
        let request = new_steer_request(target.clone(), "  exact 😀\n".into()).unwrap();
        let command = steer_command(&request).unwrap();
        let encoded = command["message"]
            .as_str()
            .unwrap()
            .strip_prefix("/morino-subagents-steer ")
            .unwrap();
        let decoded: ObservationSteerRequest = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(encoded)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(decoded, request);
        assert!(serde_json::to_vec(&command).unwrap().len() < MAX_INSPECTION_BYTES);
        for text in [" \n".to_owned(), "😀".repeat(2049), "\0".repeat(8000)] {
            assert!(new_steer_request(target.clone(), text).is_err());
        }
    }

    #[test]
    fn control_receipts_are_correlated_and_retraction_does_not_clear_or_grant_liveness() {
        let mut state = ConversationState::default();
        apply(&mut state, &fixture());
        let target = json!({"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"one","nodeId":"child:0","epoch":"epoch-a"});
        let receipt = json!({"kind":OBSERVATION_CONTROL_KIND,"version":1,"requestId":"control-42","target":target,"state":"queued"});
        let event = decode_widget(&json!({"widgetKey":OBSERVATION_CONTROL_WIDGET_KEY,"widgetLines":[format!("{OBSERVATION_CONTROL_WIDGET_PREFIX}{receipt}")]})).unwrap();
        state.apply(SessionEvent::Subagents(event));
        state.apply(SessionEvent::Subagents(
            decode_widget(&json!({"widgetKey":OBSERVATION_CONTROL_WIDGET_KEY})).unwrap(),
        ));
        assert_eq!(state.subagent_observation.control_receipts.len(), 1);
        assert_eq!(
            state.subagent_observation.control_receipts[0].state,
            ControlDeliveryState::Queued
        );
        let mut foreign = receipt;
        foreign["target"]["epoch"] = json!("wrong");
        foreign["state"] = json!("delivered");
        state.apply(SessionEvent::Subagents(decode_widget(&json!({"widgetKey":OBSERVATION_CONTROL_WIDGET_KEY,"widgetLines":[format!("{OBSERVATION_CONTROL_WIDGET_PREFIX}{foreign}")]})).unwrap()));
        assert_eq!(
            state.subagent_observation.control_receipts[0].state,
            ControlDeliveryState::Queued
        );
        assert!(!state.has_retained_extension_work());
    }

    #[test]
    fn observed_external_history_selects_active_branch_and_copy_records() {
        let entries = json!([
            {"type":"message","id":"u","parentId":null,"message":{"role":"user","content":"task"}},
            {"type":"message","id":"a","parentId":"u","message":{"role":"assistant","content":"abandoned"}},
            {"type":"custom","id":"b","parentId":"u","opaque":{"kept":true}}
        ]);
        let detail = json!({"kind":OBSERVATION_INSPECTION_KIND,"version":1,"requestId":"inspect","target":{"epoch":"epoch-a","ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node"},"revision":2,"nodeKind":"agent","messages":[],"fields":{"task":"absent","transcript":"available","output":"absent"},"truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},"history":{"version":1,"leafId":"b","entries":entries,"truncated":{"earlier":false,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}}});
        let event = decode_widget(&json!({"widgetKey":OBSERVATION_INSPECT_WIDGET_KEY,"widgetLines":[format!("{OBSERVATION_INSPECT_WIDGET_PREFIX}{detail}")]})).unwrap();
        let SubagentEvent::Observation(ObservationEvent::Inspection(Some(child))) = event else {
            panic!("{event:?}")
        };
        assert_eq!(
            child.reply.history.unwrap().entries,
            vec![entries[0].clone(), entries[2].clone()]
        );
        let expected = crate::history::entry::decode_history_batch(
            json!({"leafId":"b","entries":[entries[0],entries[2]]}),
        );
        assert_eq!(child.history, Some(expected));
    }

    #[test]
    fn structured_tool_identity_content_and_legacy_decode_with_bounded_evidence() {
        let mut value = json!({"kind":OBSERVATION_INSPECTION_KIND,"version":1,"requestId":"inspect",
        "target":{"epoch":"epoch","ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node"},
        "revision":1,"messages":[],"fields":{"task":"absent","transcript":"available","output":"absent"},
        "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
        "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","messages":[
            {"key":"display-key","role":"assistant","kind":"toolCall","name":"bash","text":"{}","toolCallId":"actual-call","content":[{"type":"toolCall","id":"actual-call","name":"bash","arguments":{}}],"phase":"streaming"}
        ]}});
        let decode = |value: &Value| {
            decode_widget(&json!({"widgetKey":OBSERVATION_INSPECT_WIDGET_KEY,"widgetLines":[format!("{OBSERVATION_INSPECT_WIDGET_PREFIX}{value}")]})).unwrap()
        };
        let SubagentEvent::Observation(ObservationEvent::Inspection(Some(inspection))) =
            decode(&value)
        else {
            panic!("structured reply");
        };
        let message = &inspection.reply.stream.unwrap().messages[0];
        assert_eq!(message.tool_call_id.as_deref(), Some("actual-call"));
        assert_eq!(message.content.as_ref().unwrap()[0]["id"], "actual-call");
        let mut bad = value.clone();
        bad["stream"]["messages"][0]["toolCallId"] = json!("");
        assert!(matches!(decode(&bad), SubagentEvent::Malformed { .. }));
        bad = value.clone();
        bad["stream"]["messages"][0]["content"] =
            json!([{"type":"text","text":"x".repeat(MAX_CONTENT_BYTES)}]);
        assert!(matches!(decode(&bad), SubagentEvent::Malformed { .. }));
        value["stream"]["messages"][0]
            .as_object_mut()
            .unwrap()
            .remove("toolCallId");
        value["stream"]["messages"][0]
            .as_object_mut()
            .unwrap()
            .remove("content");
        assert!(!matches!(decode(&value), SubagentEvent::Malformed { .. }));
    }

    #[test]
    fn long_detail_keeps_structured_content_and_does_not_expand_inventory_budget() {
        let value = json!({"kind": OBSERVATION_INSPECTION_KIND, "version":1,"requestId":"inspect",
            "target":{"epoch":"epoch","ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node"},
            "revision":1,"messages":[],"fields":{"task":"absent","transcript":"available","output":"absent"},
            "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
            "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","messages":[
              {"key":"message:1","blockOffset":1,"role":"assistant","kind":"text","text":"文".repeat(24000),"phase":"streaming",
               "content":[{"type":"thinking","thinking":"文".repeat(24000)}]}]}});
        let source = value.to_string();
        assert!(source.len() > MAX_INSPECTION_BYTES);
        let SubagentEvent::Observation(ObservationEvent::Inspection(Some(inspection))) = decode_widget(&json!({
            "widgetKey":OBSERVATION_INSPECT_WIDGET_KEY,"widgetLines":[format!("{OBSERVATION_INSPECT_WIDGET_PREFIX}{source}")]
        })).unwrap() else { panic!("long structured observation must decode"); };
        assert_eq!(
            inspection.reply.stream.as_ref().unwrap().messages[0].block_offset,
            Some(1)
        );
        assert_eq!(inspection.source, source);
        assert!(matches!(
            decode_widget(&json!({"widgetKey":OBSERVATION_WIDGET_KEY,
            "widgetLines":[format!("{OBSERVATION_WIDGET_PREFIX}{source}")]})),
            Some(SubagentEvent::Malformed { .. })
        ));
    }

    #[test]
    fn native_companion_mode_is_explicitly_supported_without_claiming_full_inventory() {
        let mut value = fixture();
        value["inventoryMode"] = json!("native-tree-companion");
        let SubagentEvent::Observation(ObservationEvent::Snapshot(Some(snapshot))) = frame(&value)
        else {
            panic!("native companion must decode");
        };
        assert!(!snapshot.coverage.complete);
        assert_eq!(
            snapshot.inventory_mode.as_deref(),
            Some("native-tree-companion")
        );
        value["inventoryMode"] = json!("guess-a-tree");
        assert!(matches!(frame(&value), SubagentEvent::Malformed { .. }));
    }

    #[test]
    fn original_child_envelopes_are_bounded_correlated_and_backward_compatible() {
        let mut value = json!({"kind":OBSERVATION_INSPECTION_KIND,"version":1,"requestId":"inspect",
        "target":{"epoch":"epoch","ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"node"},
        "revision":1,"messages":[],"fields":{"task":"absent","transcript":"available","output":"absent"},
        "truncated":{"task":false,"messages":0,"finalOutput":false,"transcript":false},
        "stream":{"attempt":"attempt","sequence":1,"sessionId":"child","messages":[
            {"key":"tool","role":"toolResult","kind":"toolResult","toolCallId":"actual","name":"read","text":"output","phase":"complete",
             "rawMessage":{"role":"toolResult","toolCallId":"actual","toolName":"read","content":[{"type":"text","text":"output"}],"details":{"keep":true},"durationMs":1200}}
        ]}});
        let decode = |value: &Value| {
            decode_widget(&json!({"widgetKey":OBSERVATION_INSPECT_WIDGET_KEY,"widgetLines":[format!("{OBSERVATION_INSPECT_WIDGET_PREFIX}{value}")]})).unwrap()
        };
        let SubagentEvent::Observation(ObservationEvent::Inspection(Some(detail))) = decode(&value)
        else {
            panic!("original envelope")
        };
        assert_eq!(
            detail.reply.stream.as_ref().unwrap().messages[0]
                .raw_message
                .as_ref()
                .unwrap()["details"]["keep"],
            true
        );
        value["stream"]["messages"][0]["rawMessage"]["role"] = json!("assistant");
        assert!(matches!(decode(&value), SubagentEvent::Malformed { .. }));
        value["stream"]["messages"][0]
            .as_object_mut()
            .unwrap()
            .remove("rawMessage");
        value["stream"]["messages"][0]["toolEvent"] = json!({"type":"tool_execution_update","toolCallId":"actual","toolName":"read","partialResult":{"content":[{"type":"text","text":"partial"}],"details":{"keep":true}}});
        assert!(
            matches!(decode(&value), SubagentEvent::Malformed { .. }),
            "progress event cannot claim completion"
        );
        value["stream"]["messages"][0]["phase"] = json!("streaming");
        assert!(!matches!(decode(&value), SubagentEvent::Malformed { .. }));
        value["stream"]["messages"][0]["rawMessage"] =
            json!({"role":"toolResult","toolCallId":"actual","content":[]});
        assert!(
            matches!(decode(&value), SubagentEvent::Malformed { .. }),
            "one projection cannot carry two contradictory originals"
        );
        value["stream"]["messages"][0]
            .as_object_mut()
            .unwrap()
            .remove("rawMessage");
        value["stream"]["messages"][0]["toolEvent"]["toolCallId"] = json!("foreign");
        assert!(matches!(decode(&value), SubagentEvent::Malformed { .. }));
        value["stream"]["messages"][0]["toolEvent"]["toolCallId"] = json!("actual");
        value["stream"]["messages"][0]["toolEvent"]["isError"] = json!(true);
        assert!(
            matches!(decode(&value), SubagentEvent::Malformed { .. }),
            "outer success cannot contradict original failure"
        );
        value["stream"]["messages"][0]["isError"] = json!(true);
        value["stream"]["messages"][0]["content"] = json!([{"type":"text","text":"wrong payload"}]);
        assert!(
            matches!(decode(&value), SubagentEvent::Malformed { .. }),
            "outer content cannot contradict original output"
        );
        value["stream"]["messages"][0]
            .as_object_mut()
            .unwrap()
            .remove("content");
        value["stream"]["messages"][0]["toolEvent"]["partialResult"]["huge"] =
            json!("x".repeat(MAX_CONTENT_BYTES));
        assert!(matches!(decode(&value), SubagentEvent::Malformed { .. }));
        value["stream"]["messages"][0]
            .as_object_mut()
            .unwrap()
            .remove("toolEvent");
        assert!(
            !matches!(decode(&value), SubagentEvent::Malformed { .. }),
            "older bounded producers still decode"
        );
    }
}
