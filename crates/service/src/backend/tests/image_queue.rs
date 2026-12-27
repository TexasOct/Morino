use morino_agent_protocol::AgentObservation;
use morino_api::commands::PromptMode;
use morino_pi::process::RuntimeEventKind;

use super::*;

#[test]
fn image_rpc_refusal_and_unconsumed_exit_restore_without_replay() {
    for refused in [true, false] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "image-returned");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let before = h.command_count("prompt");
        let image = image_a_payload("YWJj");
        let prompt = h
            .backend
            .command(Command::PromptWithImages {
                session: key.clone(),
                text: "held".into(),
                images: vec![image.clone()],
                mode: PromptMode::Steer,
                client_message_id: None,
            })
            .unwrap();
        h.worker.inner.run_once();
        h.drain_runtime();
        assert!(matches!(
            prompt.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        let request = h.issued("prompt");
        h.reply(
            &key,
            lease.generation,
            &request,
            !refused,
            Some(serde_json::json!({"disposition":"queued"})),
        );
        if !refused {
            h.trace.lock().unwrap().events.push(RuntimeEvent {
                observation: AgentObservation::synthetic(),
                session_id: key.session.clone(),
                generation: lease.generation,
                kind: RuntimeEventKind::Exited { code: Some(1) },
            });
            h.drain_runtime();
        }
        let drafts = h.worker.state.sessions.sessions[&key.session].drafts();
        assert_eq!(drafts.steer, "held");
        assert_eq!(drafts.steer_images, vec![image]);
        assert_eq!(h.command_count("prompt"), before + 1);
    }
}

#[test]
fn image_only_queued_payload_survives_empty_queue_update_and_correlated_clear() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "image-queue-clear");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let image = image_a_payload("YWJj");
    let prompt = h
        .backend
        .command(Command::PromptWithImages {
            session: key.clone(),
            text: String::new(),
            images: vec![image.clone()],
            mode: PromptMode::Steer,
            client_message_id: None,
        })
        .unwrap();
    h.worker.inner.run_once();
    h.drain_runtime();
    assert!(matches!(
        prompt.try_poll().unwrap(),
        RequestPoll::Ready(Ok(morino_api::CommandResult::Delivered(_)))
    ));
    let request = h.issued("prompt");
    let wire = h
        .trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .find(|(_, id, _)| id == &request)
        .unwrap()
        .2
        .clone();
    assert_eq!(wire["message"], "");
    assert_eq!(
        wire["images"][0],
        serde_json::json!({"type":"image","data":&*image.data,"mimeType":image.mime_type})
    );
    assert_eq!(wire["streamingBehavior"], "steer");
    h.reply(
        &key,
        lease.generation,
        &request,
        true,
        Some(serde_json::json!({"disposition":"queued"})),
    );
    let clear = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let request = h.issued("clear_queue");
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: lease.generation,
        kind: RuntimeEventKind::Record(morino_pi::protocol::decode_record(
            serde_json::json!({"type":"queue_update","steering":[],"followUp":[]}),
        )),
    });
    h.drain_runtime();
    assert!(matches!(clear.try_poll().unwrap(), RequestPoll::Pending));
    h.reply(
        &key,
        lease.generation,
        &request,
        true,
        Some(serde_json::json!({"steering":[""],"followUp":[]})),
    );
    let returned = queue_receipt(&clear).clear.unwrap();
    assert_eq!(returned.steering, vec![String::new()]);
    assert_eq!(returned.steering_images, vec![image]);
    assert!(returned.follow_up_images.is_empty());
}

#[test]
fn consumed_image_only_queue_is_not_restored_from_pi_stale_empty_text() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "image-consumption");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let image = image_a_payload("ZGVm");
    let prompt = h
        .backend
        .command(Command::PromptWithImages {
            session: key.clone(),
            text: String::new(),
            images: vec![image.clone()],
            mode: PromptMode::FollowUp,
            client_message_id: None,
        })
        .unwrap();
    h.worker.inner.run_once();
    h.drain_runtime();
    assert!(matches!(
        prompt.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let request = h.issued("prompt");
    h.trace.lock().unwrap().events.push(RuntimeEvent { observation: AgentObservation::synthetic(),
session_id: key.session.clone(), generation: lease.generation, kind: RuntimeEventKind::Record(morino_pi::protocol::decode_record(serde_json::json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":""}, {"type":"image","data":&*image.data,"mimeType":image.mime_type}]}}))) });
    h.drain_runtime();
    h.reply(
        &key,
        lease.generation,
        &request,
        true,
        Some(serde_json::json!({"disposition":"queued"})),
    );
    let clear = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let request = h.issued("clear_queue");
    h.reply(
        &key,
        lease.generation,
        &request,
        true,
        Some(serde_json::json!({"steering":[],"followUp":[""]})),
    );
    assert!(
        queue_receipt(&clear)
            .clear
            .unwrap()
            .follow_up_images
            .is_empty()
    );
}

#[test]
fn image_changes_supersede_same_text_while_opening_delivery_is_held() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "image-intent-change");
    let before = h.command_count("prompt");
    let runtime = h.worker.state.services.runtime.test_runtime();
    let guard = runtime.lock().unwrap();
    let submit = |image| Command::PromptWithImages {
        session: key.clone(),
        text: "same".into(),
        images: vec![image],
        mode: PromptMode::Prompt,
        client_message_id: None,
    };
    let first = h.backend.command(submit(image_a_payload("YWJj"))).unwrap();
    h.worker.inner.run_once();
    let second = h.backend.command(submit(image_a_payload("ZGVm"))).unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(first.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Cancelled)
    );
    assert!(matches!(second.try_poll().unwrap(), RequestPoll::Pending));
    drop(guard);
    h.drain_runtime();
    assert!(matches!(
        second.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let wire = h
        .trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .rev()
        .find(|(_, _, c)| c["type"] == "prompt")
        .unwrap()
        .2
        .clone();
    assert_eq!(wire["images"][0]["data"], "ZGVm");
    assert_eq!(h.command_count("prompt"), before + 1);
}
