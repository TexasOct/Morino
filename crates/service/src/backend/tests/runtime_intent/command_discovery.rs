//! The original discovery intent owns startup and its one catalog read.
use std::time::{Duration, Instant};

use octarium_agent_protocol::AgentResponse;
use octarium_api::{
    RequestHandle,
    commands::SessionOpenSource,
    requests::{RequestPhase, RetainedOutcome},
};
use octarium_pi::protocol::DecodedRecord;

use super::*;

fn dormant(h: &mut Harness, id: &str) -> SessionKey {
    let key = h.session_key(id);
    let open = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(
        h.worker
            .state
            .services
            .runtime
            .lease(&key.session)
            .is_none()
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    key
}

fn discover(h: &mut Harness, key: &SessionKey) -> RequestHandle<CommandResult> {
    let handle = h
        .backend
        .command(Command::DiscoverSessionCommands {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    handle
}

fn response() -> AgentResponse {
    let DecodedRecord::Response(response) =
        octarium_pi::protocol::decode_record(serde_json::json!({
            "type": "response", "command": "get_commands", "success": true,
            "data": {"commands": [{"name": "skill:actual", "source": "prompt"}]}
        }))
    else {
        panic!("catalog response fixture")
    };
    AgentResponse::from(response)
}

#[test]
fn discovery_intent_starts_once_and_retains_its_original_observer_through_the_catalog() {
    let mut h = harness();
    let key = dormant(&mut h, "discover-original");
    let first = discover(&mut h, &key);
    let second = discover(&mut h, &key);
    h.drain_runtime();
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("get_commands"), 2);
    for handle in [&first, &second] {
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        assert!(matches!(
            prompt_outcome(&mut h, handle.id()),
            RetainedOutcome::Pending(RequestPhase::Executing)
        ));
    }
    let receipts: Vec<_> = h
        .trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .filter(|(_, _, command)| command["type"] == "get_commands")
        .map(|(_, receipt, _)| receipt.clone())
        .collect();
    for receipt in &receipts {
        // Neither another generation nor another transport receipt can settle
        // the retained command observer or consume its actual read.
        h.worker.complete_command_discovery(
            &key.session,
            lease.generation + 1,
            receipt,
            &response(),
        );
        h.worker.complete_command_discovery(
            &key.session,
            lease.generation,
            "foreign-receipt",
            &response(),
        );
    }
    for handle in [&first, &second] {
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    }
    for receipt in &receipts {
        h.worker
            .complete_command_discovery(&key.session, lease.generation, receipt, &response());
    }
    for handle in [&first, &second] {
        let RequestPoll::Ready(Ok(CommandResult::SessionCommandsDiscovered {
            lease: actual,
            commands,
        })) = handle.try_poll().unwrap()
        else {
            panic!("original discovery observer must receive its final catalog")
        };
        assert_eq!(actual, lease);
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].name, "skill:actual");
        assert!(matches!(
            prompt_outcome(&mut h, handle.id()),
            RetainedOutcome::Command(Ok(result))
                if matches!(&*result, CommandResult::SessionCommandsDiscovered { lease: actual, .. } if actual == &lease)
        ));
    }
    assert_eq!(h.command_count("prompt"), 0);
    assert_eq!(h.command_count("set_session_name"), 0);
}

#[test]
fn discovery_intent_does_not_replay_after_expiry_or_retirement() {
    for retire in [false, true] {
        let mut h = harness();
        let key = dormant(&mut h, "discover-terminal");
        let handle = discover(&mut h, &key);
        h.drain_runtime();
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let receipt = h.issued("get_commands");
        if retire {
            h.worker.begin_retirement();
        } else {
            h.worker
                .advance_command_discoveries(Instant::now() + Duration::from_secs(3600));
        }
        let expected = if retire {
            ErrorCode::Closed
        } else {
            ErrorCode::DeadlineExceeded
        };
        let RequestPoll::Ready(Err(original)) = handle.try_poll().unwrap() else {
            panic!("original terminal discovery result")
        };
        assert_eq!(original.code, expected);
        h.worker
            .complete_command_discovery(&key.session, lease.generation, &receipt, &response());
        h.worker.expire_command_discoveries();
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error == original)
        );
        assert!(matches!(
            prompt_outcome(&mut h, handle.id()),
            RetainedOutcome::Command(Err(error)) if error == original
        ));
        assert_eq!(h.command_count("get_commands"), 1);
        assert_eq!(h.trace.lock().unwrap().start_calls, 1);
        assert_eq!(h.command_count("prompt"), 0);
    }
}

#[test]
fn discovery_intent_attached_catalog_is_independent_of_failed_opening_settings() {
    let mut h = harness();
    h.worker.state.services.offline_reader =
        Arc::new(|_| Err("offline catalog unavailable".into()));
    let key = dormant(&mut h, "discover-failed-settings");
    assert!(
        public_snapshot(&mut h, &key)
            .settings
            .catalog_error
            .is_some()
    );
    let attached = admit(&mut h, &key);
    h.drain_runtime();
    let RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease })) =
        attached.try_poll().unwrap()
    else {
        panic!("explicit attachment remains allowed")
    };
    let handle = discover(&mut h, &key);
    let receipt = h.issued("get_commands");
    h.worker
        .complete_command_discovery(&key.session, lease.generation, &receipt, &response());
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::SessionCommandsDiscovered { lease: actual, .. })) if actual == lease)
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("prompt"), 0);
}
