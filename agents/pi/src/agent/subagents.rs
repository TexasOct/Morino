//! Pi active child transport and bounded command discovery normalization.
use morino_agent_protocol::{
    AgentCommandError, AgentRuntimeHost, Receipt, SessionIntent, SubagentAction, SubagentObserver,
    response::{AgentCommand, CommandInventory},
};
use morino_domain::{
    SessionId,
    session::subagents::{SubagentInspectionRequest, observation::ObservationSteerRequest},
};
use serde_json::Value;

use crate::{
    process::{RuntimeStatus, RuntimeSupervisor},
    protocol::subagents,
};

pub fn encode_action(action: &SubagentAction) -> Result<Value, AgentCommandError> {
    match action {
        SubagentAction::Refresh => {
            Ok(serde_json::json!({"type":"prompt","message":"/morino-subagents-observe"}))
        }
        SubagentAction::Inspect(SubagentInspectionRequest::Observation(request)) => {
            subagents::observation::inspection_command(request)
        }
        SubagentAction::Steer(request) => subagents::observation::steer_command(request),
    }
    .map_err(|_| AgentCommandError::InvalidCommand)
}
fn dispatch(
    host: &mut RuntimeSupervisor,
    id: &SessionId,
    action: SubagentAction,
) -> Result<Receipt, AgentCommandError> {
    let native = match host.status(id) {
        RuntimeStatus::Running { generation } => host
            .native_sessions
            .get(&(id.clone(), generation))
            .map(|native| native.session_id.0.as_str()),
        _ => None,
    };
    let foreign = match &action {
        SubagentAction::Inspect(SubagentInspectionRequest::Observation(request)) => {
            native != Some(request.target.identity.owner_session_uuid.as_str())
        }
        SubagentAction::Steer(request) => {
            native != Some(request.target.identity.owner_session_uuid.as_str())
        }
        _ => false,
    };
    if foreign {
        return Err(AgentCommandError::InvalidCommand);
    }
    let command = encode_action(&action)?;
    // Native extension command is prompt-shaped, but its receipt is tracked by
    // the active-child owner, never as a parent prompt/queue mutation.
    let receipt = host.send_command(id, command)?;
    if let RuntimeStatus::Running { generation } = host.status(id) {
        host.agent_pending
            .insert((id.clone(), generation, receipt.clone()), "prompt".into());
    }
    Ok(Receipt(receipt))
}
impl SubagentObserver for RuntimeSupervisor {
    fn validate(
        &mut self,
        _session: &SessionId,
        action: &SubagentAction,
    ) -> Result<(), AgentCommandError> {
        encode_action(action).map(|_| ())
    }
    fn discover(&mut self, id: &SessionId) -> Result<Receipt, AgentCommandError> {
        AgentRuntimeHost::send(self, id, SessionIntent::DiscoverCommands)
    }
    fn refresh(&mut self, id: &SessionId) -> Result<Receipt, AgentCommandError> {
        dispatch(self, id, SubagentAction::Refresh)
    }
    fn inspect(
        &mut self,
        id: &SessionId,
        request: SubagentInspectionRequest,
    ) -> Result<Receipt, AgentCommandError> {
        dispatch(self, id, SubagentAction::Inspect(request))
    }
    fn steer(
        &mut self,
        id: &SessionId,
        request: ObservationSteerRequest,
    ) -> Result<Receipt, AgentCommandError> {
        dispatch(self, id, SubagentAction::Steer(request))
    }
    fn unsubscribe(&mut self, id: &SessionId, request_id: &str) {
        let Ok(command) = subagents::observation::uninspect_command(request_id) else {
            return;
        };
        let RuntimeStatus::Running { generation } = self.status(id) else {
            return;
        };
        if self
            .agent_pending
            .iter()
            .any(|((sid, entry_gen, _), kind)| {
                sid == id
                    && *entry_gen == generation
                    && matches!(
                        kind.as_str(),
                        "prompt" | "reload" | "new_session" | "switch_session"
                    )
            })
        {
            return;
        }
        if let Ok(receipt) = self.send_command(id, command) {
            if self.ignored_uninspect_receipts.len() >= 64 {
                let mut ignored = std::mem::take(&mut self.ignored_uninspect_receipts);
                ignored.retain(|(sid, entry_gen, _)| {
                    matches!(self.status(sid), RuntimeStatus::Running { generation: cur } if cur == *entry_gen)
                });
                if ignored.len() >= 64 {
                    ignored.clear();
                }
                self.ignored_uninspect_receipts = ignored;
            }
            self.ignored_uninspect_receipts
                .insert((id.clone(), generation, receipt));
        }
    }
}

pub fn command_inventory(data: &Value) -> Result<CommandInventory, String> {
    let commands = data
        .get("commands")
        .and_then(Value::as_array)
        .filter(|v| v.len() <= 4096)
        .ok_or("invalid command inventory")?;
    let mut inventory = CommandInventory::default();
    let active_valid = commands
        .iter()
        .all(|c| c.get("source").and_then(Value::as_str).is_some());
    for command in commands {
        let name = command
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| {
                !name.is_empty() && name.len() <= 512 && !name.chars().any(char::is_whitespace)
            })
            .ok_or("invalid command name")?;
        let source = command
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("extension");
        if active_valid && source == "extension" {
            match name {
                "morino-subagents-observe" => inventory.subagents.refresh = true,
                "morino-subagents-inspect" => inventory.subagents.inspect = true,
                "morino-subagents-steer" => inventory.subagents.steer = true,
                _ => {}
            }
        }
        inventory.commands.push(AgentCommand {
            name: name.into(),
            input_hint: None,
            description: command
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_owned),
            source: source.into(),
        });
    }
    Ok(inventory)
}

#[cfg(test)]
mod tests {
    use morino_domain::session::subagents::observation::ObservationTarget;
    use serde_json::json;

    use super::*;

    fn target() -> ObservationTarget {
        serde_json::from_value(json!({"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"opaque run / 空格","nodeId":"node:0","epoch":"epoch-2"})).unwrap()
    }
    #[test]
    fn bounded_discovery_requires_explicit_extension_authority() {
        for source in ["prompt", "skill", "extension"] {
            let data = json!({"commands":[{"name":"morino-subagents-steer","source":source}]});
            let result = command_inventory(&data).unwrap();
            assert_eq!(result.subagents.steer, source == "extension");
            assert!(!result.subagents.inspect);
        }
        assert!(command_inventory(&json!({})).is_err());
        assert!(
            command_inventory(&json!({"commands":[]}))
                .unwrap()
                .commands
                .is_empty()
        );
        assert!(command_inventory(&json!({"commands":[{"name":"bad name"}]})).is_err());
        assert!(!command_inventory(&json!({"commands":[{"name":"morino-subagents-steer","source":"extension"},{"name":"legacy-no-source"}]})).unwrap().subagents.steer);
        assert!(
            command_inventory(
                &json!({"commands":vec![json!({"name":"ok","source":"extension"});4097]})
            )
            .is_err()
        );
    }
    #[test]
    fn exact_request_epoch_and_uncertainty_probe_round_trip_in_pi_only() {
        use base64::Engine as _;
        let request = ObservationSteerRequest {
            request_id: "same-request".into(),
            target: target(),
            message: String::new(),
            receipt_only: true,
        };
        let subagents = encode_action(&SubagentAction::Steer(request.clone())).unwrap();
        let encoded = subagents["message"]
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
        let mut invalid = request;
        invalid.receipt_only = false;
        assert_eq!(
            encode_action(&SubagentAction::Steer(invalid)),
            Err(AgentCommandError::InvalidCommand)
        );
    }

    #[cfg(unix)]
    #[test]
    fn actual_optional_port_dispatches_observed_refresh_and_probe() {
        use std::{
            os::unix::fs::PermissionsExt,
            sync::{Arc, mpsc},
            time::{Duration, Instant},
        };
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("echo-port");
        std::fs::write(
            &script,
            format!("#!/usr/bin/env python3\nimport sys,json\nfor line in sys.stdin:\n command=json.loads(line)\n if command['type']=='get_state':\n  print(json.dumps({{'type':'response','id':command['id'],'success':True,'data':{{'sessionId':'owner','sessionFile':{}}}}}),flush=True)\n else: print(line.strip(),flush=True)\n", serde_json::json!(directory.path().join("native.jsonl").to_str().unwrap())),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut host = RuntimeSupervisor::new(script);
        let (tx, rx) = mpsc::channel();
        AgentRuntimeHost::set_event_ready_wake(
            &mut host,
            Some(Arc::new(move || {
                let _ = tx.send(());
            })),
        );
        let id = SessionId::new("owner");
        let mut launch =
            morino_agent_protocol::AgentLaunchRequest::new(id.clone(), directory.path());
        launch.storage_root = Some(directory.path().join("sessions"));
        AgentRuntimeHost::start(&mut host, launch).unwrap();
        let port =
            AgentRuntimeHost::subagents(&mut host).expect("declared active capability has a port");
        let discovery = port.discover(&id).unwrap();
        let observed = morino_domain::session::subagents::observation::ObservationInspectRequest {
            request_id: "observed-exact".into(),
            target: target(),
            limit: 7,
        };
        let probe = ObservationSteerRequest {
            request_id: "probe-exact".into(),
            target: target(),
            message: String::new(),
            receipt_only: true,
        };
        let expected = [
            SubagentAction::Inspect(SubagentInspectionRequest::Observation(observed.clone())),
            SubagentAction::Refresh,
            SubagentAction::Steer(probe.clone()),
        ];
        let receipts = [
            port.inspect(&id, SubagentInspectionRequest::Observation(observed))
                .unwrap(),
            port.refresh(&id).unwrap(),
            port.steer(&id, probe.clone()).unwrap(),
        ];
        let mut foreign = probe;
        foreign.target.identity.owner_session_uuid = "foreign".into();
        assert_eq!(
            port.steer(&id, foreign),
            Err(AgentCommandError::InvalidCommand)
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut commands = Vec::new();
        while commands.len() < 4 {
            for event in AgentRuntimeHost::poll(&mut host) {
                if let morino_agent_protocol::AgentEvent::Session(
                    morino_domain::session::event::SessionEvent::Unknown { raw, .. },
                ) = event.kind
                {
                    commands.push(raw);
                }
            }
            if commands.len() < 4 {
                rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("enqueued command wake");
            }
        }
        assert_eq!(commands[0]["type"], "get_commands");
        assert_eq!(commands[0]["id"], discovery.0);
        for ((command, action), receipt) in commands[1..].iter().zip(expected).zip(receipts) {
            assert_eq!(
                command["message"],
                encode_action(&action).unwrap()["message"]
            );
            assert_eq!(command["id"], receipt.0);
        }
        AgentRuntimeHost::stop(&mut host, &id, Duration::from_secs(1));
    }
}
