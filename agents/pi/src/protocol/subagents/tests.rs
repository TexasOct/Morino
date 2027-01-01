use std::collections::HashSet;

use morino_domain::session::{
    projection::{ConversationSnapshot, ConversationState},
    subagents::HostMonitorVerdict,
};
use serde_json::json;

use super::*;
use crate::protocol::{DecodedRecord, PiEvent, decode_record};

#[test]
fn inventory_requires_extension_source_and_request_ids_survive_recreation() {
    assert_eq!(
        observation::has_inspection_command(
            &json!({"commands":[{"name":"morino-subagents-inspect","source":"extension","future":true}]})
        ),
        Ok(true)
    );
    assert_eq!(
        observation::has_inspection_command(
            &json!({"commands":[{"name":"morino-subagents-inspect","source":"skill"}]})
        ),
        Ok(false)
    );
    assert!(
        observation::has_inspection_command(&json!({"commands":[{"name":7,"source":"extension"}]}))
            .is_err()
    );
    assert!(observation::has_inspection_command(&json!({"commands":null})).is_err());
    let mut ids = HashSet::new();
    for _ in 0..512 {
        assert!(ids.insert(new_request_id().unwrap()));
    }
}

fn snapshot() -> Value {
    json!({"kind":STATUS_KIND,"version":1,"generatedAt":1,
        "caps":{"maxRuns":20,"maxChildrenPerNode":8,"maxDepth":3,"maxStringLength":160,"maxSerializedBytes":32768},
        "omitted":{"runs":2,"children":3,"byteLimitExceeded":true},
        "runs":[{"id":"run","kind":"workflow","label":"build","state":"running","activity":{"currentTool":"read","turnCount":1},
          "children":[{"id":"step:0","kind":"host-step","label":"CI","state":"complete",
            "hostStep":{"kind":"ci","state":"done","verdict":"pass","stale":false,"report":"report.json"}}]}]})
}

fn widget(payload: Option<&Value>) -> PiEvent {
    let lines = payload.map(|value| vec![format!("{STATUS_WIDGET_PREFIX}{value}")]);
    let raw = json!({"type":"extension_ui_request","method":"setWidget","widgetKey":STATUS_WIDGET_KEY,"widgetLines":lines});
    let DecodedRecord::Event(event) = decode_record(raw) else {
        panic!("event expected")
    };
    *event
}
fn malformed(payload: &Value) {
    assert!(matches!(
        widget(Some(payload)),
        PiEvent::Subagents(SubagentEvent::Malformed { .. })
    ));
}

#[test]
fn full_inventory_companion_links_are_typed_and_fail_closed() {
    let mut value = snapshot();
    value["observationCompanion"] = json!({"version":1,"ownerSessionUuid":"owner","epoch":"epoch"});
    value["runs"][0]["observationTarget"] = json!({"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"opaque run","nodeId":"exact child","epoch":"epoch"});
    let PiEvent::Subagents(SubagentEvent::Snapshot(Some(decoded))) = widget(Some(&value)) else {
        panic!("valid companion")
    };
    assert_eq!(
        decoded.runs[0]
            .observation_target
            .as_ref()
            .unwrap()
            .identity
            .node_id,
        "exact child"
    );
    for (field, bad) in [
        ("ownerSessionUuid", "foreign"),
        ("epoch", "old"),
        ("providerId", "unknown"),
        ("nodeId", ""),
    ] {
        let mut bad_value = value.clone();
        bad_value["runs"][0]["observationTarget"][field] = json!(bad);
        malformed(&bad_value);
    }
    value["observationCompanion"]["version"] = json!(2);
    malformed(&value);
}

#[test]
fn valid_recursive_snapshot_keeps_activity_host_and_omission() {
    let mut value = snapshot();
    value["future"] = json!([1, 2, 3]);
    let PiEvent::Subagents(SubagentEvent::Snapshot(Some(value))) = widget(Some(&value)) else {
        panic!()
    };
    assert_eq!(value.omitted.runs, 2);
    assert_eq!(value.omitted.children, 3);
    assert!(value.omitted.byte_limit_exceeded);
    assert_eq!(
        value.runs[0]
            .activity
            .as_ref()
            .unwrap()
            .current_tool
            .as_deref(),
        Some("read")
    );
    assert_eq!(
        value.runs[0].children[0]
            .host_step
            .as_ref()
            .unwrap()
            .verdict,
        Some(HostMonitorVerdict::Pass)
    );
    for kind in ["subagent", "workflow", "step"] {
        for state in [
            "queued", "running", "complete", "failed", "partial", "paused", "stopped", "rejected",
        ] {
            let mut value = snapshot();
            value["runs"][0]["kind"] = json!(kind);
            value["runs"][0]["state"] = json!(state);
            assert!(matches!(
                widget(Some(&value)),
                PiEvent::Subagents(SubagentEvent::Snapshot(Some(_)))
            ));
        }
    }
}

#[test]
fn rejects_malformed_unsupported_and_overbounded_status() {
    for (key, value) in [
        ("version", json!(2)),
        ("kind", json!("future")),
        ("generatedAt", json!("now")),
        ("caps", Value::Null),
    ] {
        let mut payload = snapshot();
        payload[key] = value;
        malformed(&payload);
    }
    for (pointer, value) in [
        ("/runs/0/label", json!("a".repeat(161))),
        ("/caps/maxRuns", json!(0)),
        ("/caps/maxDepth", json!(0)),
        ("/runs/0/children/0/hostStep", Value::Null),
    ] {
        let mut payload = snapshot();
        *payload.pointer_mut(pointer).unwrap() = value;
        malformed(&payload);
    }
    let mut payload = snapshot();
    payload["future"] = json!("a".repeat(MAX_INSPECTION_BYTES));
    malformed(&payload);
    for lines in [
        json!(false),
        json!("bad"),
        json!(["no-prefix"]),
        json!([format!("{STATUS_WIDGET_PREFIX}{{")]),
        json!([false, format!("{STATUS_WIDGET_PREFIX}{}", snapshot())]),
    ] {
        assert!(matches!(
            decode_widget(&json!({"widgetKey":STATUS_WIDGET_KEY,"widgetLines":lines})),
            Some(SubagentEvent::Malformed { .. })
        ));
    }
}

#[test]
fn status_retraction_keeps_drafts_without_stream_widgets() {
    let mut state = ConversationState::default();
    state.drafts.prompt = "draft".into();
    state.apply(widget(Some(&snapshot())));
    assert!(state.extension_widgets.is_empty());
    assert!(state.timeline.is_empty());
    assert_eq!(state.drafts.prompt, "draft");
    assert_eq!(
        ConversationSnapshot::from(&state).subagents,
        state.subagents
    );
    state.apply(widget(None));
    assert!(state.subagents.is_none());
    state.apply(widget(Some(&json!({}))));
    assert!(state.subagent_protocol_error.is_some());
}

#[test]
fn retired_inspection_widget_is_not_a_subagent_protocol() {
    let raw = json!({"widgetKey":"subagent-inspect","widgetLines":["PI_SUBAGENT_INSPECT_JSON:{}"]});
    assert!(decode_widget(&raw).is_none());
}

#[test]
fn full_snapshot_accepts_large_tree_and_rejects_omission_and_errors() {
    let mut value = snapshot();
    value["projection"] = json!("full");
    value["omitted"] = json!({"runs":0,"children":0,"byteLimitExceeded":false});
    value["runs"] = json!((0..1100).map(|i| json!({"id":format!("r{i}"),"label":"x".repeat(100),"kind":"subagent","state":"running"})).collect::<Vec<_>>());
    assert!(matches!(
        widget(Some(&value)),
        PiEvent::Subagents(SubagentEvent::Snapshot(Some(_)))
    ));
    value["omitted"]["runs"] = json!(1);
    malformed(&value);
    value["omitted"]["runs"] = json!(0);
    value["projectionError"] = json!("overflow");
    malformed(&value);
}

#[test]
fn full_depth_bound_is_root_zero() {
    let mut value = snapshot();
    value["projection"] = json!("full");
    value["omitted"] = json!({"runs":0,"children":0,"byteLimitExceeded":false});
    let mut node = json!({"id":"deep","kind":"step","label":"deep","state":"running"});
    for _ in 0..48 {
        node = json!({"id":"parent","kind":"step","label":"parent","state":"running","children":[node]});
    }
    value["runs"] = json!([node]);
    assert!(matches!(
        widget(Some(&value)),
        PiEvent::Subagents(SubagentEvent::Snapshot(Some(_)))
    ));
    value["runs"][0] = json!({"id":"overflow","kind":"step","label":"parent","state":"running","children":[value["runs"][0].clone()]});
    malformed(&value);
    value["projection"] = json!("other");
    malformed(&value);
}

#[test]
fn child_ancestry_unknown_partial_metadata_and_invalid_graphs() {
    let base = json!({"version":1,"leafId":"leaf","entries":[],"truncated":{"earlier":false,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}});
    let parse = |entries: Value, leaf: Value| {
        let mut value = base.clone();
        value["entries"] = entries;
        value["leafId"] = leaf;
        serde_json::from_value::<ChildSessionHistory>(value).unwrap()
    };
    let suffix =
        json!({"type":"custom","id":"leaf","parentId":"missing","opaque":{"original":true}});
    let mut partial = parse(json!([suffix]), json!("leaf"));
    let batch = select_child_history(Some(&mut partial), true)
        .unwrap()
        .unwrap();
    assert_eq!(batch.entries[0].meta.raw, suffix);
    assert!(partial.truncated.earlier);
    for leaf in [Value::Null, json!("absent")] {
        let mut unknown = parse(json!([suffix]), leaf);
        assert!(
            select_child_history(Some(&mut unknown), true)
                .unwrap()
                .unwrap()
                .entries
                .is_empty()
        );
        assert!(unknown.error.is_some());
    }
    for entries in [
        json!([suffix, suffix]),
        json!([{"type":"custom","id":"leaf","parentId":"leaf"}]),
        json!([{"type":"custom","id":"leaf","parentId":42}]),
        json!([{"type":"custom","id":"leaf"}]),
    ] {
        assert!(select_child_history(Some(&mut parse(entries, json!("leaf"))), true).is_err());
    }
    let entries = json!([
        {"type":"session","id":"header"},
        {"type":"message","id":"root","parentId":null,"message":{"role":"user","content":"root"}},
        {"type":"message","id":"abandoned","parentId":"root","message":{"role":"assistant","content":"WRONG"}},
        {"type":"branch_summary","id":"branch","parentId":"root","summary":"selected"},
        {"type":"compaction","id":"compaction","parentId":"branch","summary":"compacted","firstKeptEntryId":"root"},
        {"type":"future","id":"leaf","parentId":"compaction","opaque":true}
    ]);
    let batch = select_child_history(Some(&mut parse(entries.clone(), json!("leaf"))), true)
        .unwrap()
        .unwrap();
    assert_eq!(
        batch
            .entries
            .iter()
            .map(|entry| entry.meta.raw.clone())
            .collect::<Vec<_>>(),
        vec![
            entries[1].clone(),
            entries[3].clone(),
            entries[4].clone(),
            entries[5].clone()
        ]
    );
}

#[test]
fn formal_oracle_verifies_randomized_pi_observation_traces() {
    use morino_agent_protocol::{
        AgentCapabilities, Capability,
        verify::{SubagentTraceOracle, run_stateful_model},
    };
    use morino_domain::session::subagents::observation::{
        ControlDeliveryState, OBSERVATION_CONTROL_KIND, OBSERVATION_INSPECTION_KIND,
        OBSERVATION_KIND, ObservationEvent,
    };

    #[derive(Clone, Debug, PartialEq)]
    enum WidgetOp {
        Snapshot {
            epoch: u8,
            revision: u64,
            omitted: bool,
        },
        Disconnect,
        Inspection {
            epoch: u8,
            req: u8,
        },
        Receipt {
            epoch: u8,
            req: u8,
            state: ControlDeliveryState,
        },
    }

    let caps = AgentCapabilities::none()
        .with(Capability::SubagentEvents)
        .with(Capability::SubagentControl);

    let decode_widget = |key: &str,
                         prefix: &str,
                         payload: Option<&Value>|
     -> Option<ObservationEvent> {
        let lines = payload.map(|value| vec![format!("{prefix}{value}")]);
        let raw = json!({
            "type": "extension_ui_request",
            "method": "setWidget",
            "widgetKey": key,
            "widgetLines": lines
        });
        match decode_record(raw) {
            DecodedRecord::Event(event) => match *event {
                PiEvent::Subagents(SubagentEvent::Observation(observation)) => Some(observation),
                other => panic!("unexpected decoded event: {other:?}"),
            },
            other => panic!("unexpected decoded record: {other:?}"),
        }
    };

    let result = run_stateful_model(
        0..64,
        40,
        |rng, _| match rng.gen_range(4) {
            0 => WidgetOp::Snapshot {
                epoch: rng.gen_range(2) as u8,
                revision: (rng.gen_range(5) + 1) as u64,
                omitted: rng.gen_bool(),
            },
            1 => WidgetOp::Disconnect,
            2 => WidgetOp::Inspection {
                epoch: rng.gen_range(2) as u8,
                req: rng.gen_range(3) as u8,
            },
            _ => WidgetOp::Receipt {
                epoch: rng.gen_range(2) as u8,
                req: rng.gen_range(3) as u8,
                state: match rng.gen_range(4) {
                    0 => ControlDeliveryState::Queued,
                    1 => ControlDeliveryState::Delivered,
                    2 => ControlDeliveryState::Refused,
                    _ => ControlDeliveryState::Unknown,
                },
            },
        },
        |ops| {
            let mut oracle = SubagentTraceOracle::new(caps);
            let mut terminal: std::collections::HashMap<(u8, u8), ControlDeliveryState> =
                std::collections::HashMap::new();
            for op in ops {
                let observation = match *op {
                    WidgetOp::Snapshot {
                        epoch,
                        revision,
                        omitted,
                    } => {
                        let ep = if epoch == 0 { "e1" } else { "e2" };
                        let payload = json!({
                            "kind": OBSERVATION_KIND,
                            "version": 1,
                            "ownerSessionUuid": "owner-1",
                            "epoch": ep,
                            "revision": revision,
                            "coverage": {
                                "complete": !omitted,
                                "modes": ["async"],
                                "limitations": []
                            },
                            "roots": [{
                                "identity": {
                                    "ownerSessionUuid": "owner-1",
                                    "providerId": "pi-subagents",
                                    "runId": "run-1",
                                    "nodeId": "node-1"
                                },
                                "parent": null,
                                "kind": "agent",
                                "label": "worker",
                                "state": "running",
                                "mode": null,
                                "execution": "async",
                                "workflowKey": null,
                                "predecessor": null,
                                "context": null,
                                "runner": null,
                                "freshness": "live",
                                "controls": {"steer": true},
                                "startedAt": null,
                                "updatedAt": null,
                                "endedAt": null,
                                "activity": null,
                                "hostStep": null,
                                "children": []
                            }],
                            "activeExecutions": 1,
                            "omitted": {
                                "roots": u64::from(omitted),
                                "nodes": 0,
                                "history": 0
                            },
                            "historyError": null
                        });
                        decode_widget(
                            observation::OBSERVATION_WIDGET_KEY,
                            observation::OBSERVATION_WIDGET_PREFIX,
                            Some(&payload),
                        )
                    }
                    WidgetOp::Disconnect => decode_widget(
                        observation::OBSERVATION_WIDGET_KEY,
                        observation::OBSERVATION_WIDGET_PREFIX,
                        None,
                    ),
                    WidgetOp::Inspection { epoch, req } => {
                        let ep = if epoch == 0 { "e1" } else { "e2" };
                        let payload = json!({
                            "kind": OBSERVATION_INSPECTION_KIND,
                            "version": 1,
                            "requestId": format!("insp-{req}"),
                            "target": {
                                "ownerSessionUuid": "owner-1",
                                "providerId": "pi-subagents",
                                "runId": "run-1",
                                "nodeId": "node-1",
                                "epoch": ep
                            },
                            "revision": 1,
                            "nodeKind": "agent",
                            "label": "worker",
                            "status": "running",
                            "hostStep": null,
                            "task": null,
                            "messages": [],
                            "transcript": null,
                            "finalOutput": null,
                            "fields": {
                                "task": "absent",
                                "transcript": "available",
                                "output": "absent"
                            },
                            "fieldErrors": null,
                            "truncated": {
                                "task": false,
                                "messages": 0,
                                "finalOutput": false,
                                "transcript": false
                            },
                            "error": null
                        });
                        decode_widget(
                            observation::OBSERVATION_INSPECT_WIDGET_KEY,
                            observation::OBSERVATION_INSPECT_WIDGET_PREFIX,
                            Some(&payload),
                        )
                    }
                    WidgetOp::Receipt { epoch, req, state } => {
                        let key = (epoch, req);
                        let effective = *terminal.get(&key).unwrap_or(&state);
                        if effective.is_terminal() {
                            terminal.insert(key, effective);
                        }
                        let ep = if epoch == 0 { "e1" } else { "e2" };
                        let state_str = match effective {
                            ControlDeliveryState::Queued => "queued",
                            ControlDeliveryState::Delivered => "delivered",
                            ControlDeliveryState::Refused => "refused",
                            ControlDeliveryState::Unknown => "unknown",
                        };
                        let payload = json!({
                            "kind": OBSERVATION_CONTROL_KIND,
                            "version": 1,
                            "requestId": format!("ctrl-{req}"),
                            "target": {
                                "ownerSessionUuid": "owner-1",
                                "providerId": "pi-subagents",
                                "runId": "run-1",
                                "nodeId": "node-1",
                                "epoch": ep
                            },
                            "state": state_str,
                            "reason": null
                        });
                        decode_widget(
                            observation::OBSERVATION_CONTROL_WIDGET_KEY,
                            observation::OBSERVATION_CONTROL_WIDGET_PREFIX,
                            Some(&payload),
                        )
                    }
                };
                if let Some(event) = observation {
                    oracle
                        .record_observation(&event)
                        .map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        },
    );
    assert_eq!(result, Ok(64), "pi observation trace violation: {result:?}");
}
