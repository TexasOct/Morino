use octarium_agent_protocol::AgentObservation;
use octarium_api::SessionKey;
use octarium_domain::session::subagents::{
    SubagentEvent, SubagentInspectionRequest, SubagentSnapshot,
    observation::{
        ObservationControls, ObservationEvent, ObservationFreshness, ObservationInspectRequest,
        ObservationSnapshot, ObservationTarget,
    },
};
use octarium_pi::{
    self as pi,
    process::RuntimeEventKind,
    protocol::{DecodedRecord, PiEvent},
};

use super::*;

mod command_discovery;
mod observation_refresh;
mod refresh;
mod steering;
mod typed_inspection;
mod typed_observation;

// Existing full-file fixtures seed replies directly; give each its explicit
// presentation reader rather than granting every cached reply a native watch.
fn register_seeded_readers(h: &mut Harness, key: &SessionKey) {
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    // Fixtures cross the same Pi boundary as production before registration.
    let c = h
        .worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut();
    for inspection in &mut c.subagent_observation.inspections {
        let event = pi::protocol::decode_record(
            serde_json::json!({"type":"extension_ui_request", "method":"setWidget", "widgetKey":"octarium-subagents-inspect", "widgetLines":[format!("MORINO_SUBAGENTS_INSPECT_JSON:{}", inspection.source)]}),
        );
        let DecodedRecord::Event(event) = event else {
            panic!("inspection fixture");
        };
        let PiEvent::Subagents(SubagentEvent::Observation(ObservationEvent::Inspection(Some(
            decoded,
        )))) = *event
        else {
            panic!("validated inspection fixture");
        };
        inspection.reply = decoded.reply;
    }
    let c = h.worker.state.sessions.sessions[&key.session].conversation();
    let requests: Vec<_> = c
        .subagent_observation
        .inspections
        .iter()
        .map(|i| {
            SubagentInspectionRequest::Observation(ObservationInspectRequest {
                request_id: i.reply.request_id.clone(),
                target: i.reply.target.clone(),
                limit: 100,
            })
        })
        .collect();
    for request in requests {
        h.worker.register_child_reader(&lease, &request).unwrap();
    }
}

fn inspection_request(h: &mut Harness, key: &SessionKey) -> ObservationInspectRequest {
    let target = seed_observation(h, key, "epoch");
    pi::protocol::subagents::observation::new_inspection_request(target, 100).unwrap()
}

fn seed(h: &mut Harness, key: &SessionKey) {
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let prompt = h.issued("prompt");
    h.reply(key, lease.generation, &prompt, true, None);
    let snapshot: SubagentSnapshot = serde_json::from_value(serde_json::json!({
        "kind":"pi-subagents.async-status-snapshot","version":1,"generatedAt":1,
        "caps":{"maxRuns":20,"maxChildrenPerNode":8,"maxDepth":3,"maxStringLength":160,"maxSerializedBytes":32768},
        "omitted":{"runs":0,"children":0,"byteLimitExceeded":false},
        "runs":[{"id":"run","kind":"workflow","label":"build","state":"running","children":[
            {"id":"step:0","kind":"step","label":"build","state":"running"}
        ]}]
    })).unwrap();
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .apply(PiEvent::Subagents(SubagentEvent::Snapshot(Some(Box::new(
            snapshot,
        )))));
}

fn seed_observation(h: &mut Harness, key: &SessionKey, epoch: &str) -> ObservationTarget {
    let target: ObservationTarget = serde_json::from_value(serde_json::json!({
        "ownerSessionUuid": key.session.0, "providerId":"pi-subagents",
        "runId":"opaque run / 空格", "nodeId":"child:0", "epoch":epoch,
    }))
    .unwrap();
    let snapshot: ObservationSnapshot = serde_json::from_value(serde_json::json!({
        "kind":"octarium.subagents.snapshot", "version":1, "ownerSessionUuid":key.session.0,
        "epoch":epoch, "revision":1, "coverage":{"complete":false,"modes":[],"limitations":[]},
        "roots":[{"identity":target.identity,"kind":"agent","label":"worker","state":"running","children":[]}],
        "activeExecutions":1,"omitted":{"roots":0,"nodes":0,"history":0},
    })).unwrap();
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .apply(PiEvent::Subagents(SubagentEvent::Observation(
            ObservationEvent::Snapshot(Some(Box::new(snapshot))),
        )));
    target
}

fn reply_observation_discovery(
    h: &mut Harness,
    key: &SessionKey,
    generation: u64,
    receipt: &str,
    command: &str,
) {
    let raw = serde_json::json!({"type":"response","id":receipt,"command":"get_commands","success":true,"data":{"commands":[{"name":command,"source":"extension"}]}});
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Record(pi::protocol::decode_record(raw)),
    });
    h.drain_runtime();
}

fn seed_control(h: &mut Harness, key: &SessionKey) -> ObservationTarget {
    let target = seed_observation(h, key, "control-epoch");
    let node = &mut h
        .worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .subagent_observation
        .snapshot
        .as_mut()
        .unwrap()
        .roots[0];
    node.freshness = Some(ObservationFreshness::Live);
    node.controls = Some(ObservationControls { steer: true });
    target
}
