use octarium_domain::RuntimeState;

use super::*;

#[test]
fn rename_only_attachment_becomes_idle_after_confirmed_state_without_a_turn() {
    let mut h = harness();
    let key = h.session_key("rename-idle");
    h.worker.open_session(key.clone()).unwrap();
    let rename = h
        .backend
        .command(rename_command(&h, &key, "renamed".into()))
        .unwrap();
    h.worker.run_once();
    assert!(matches!(rename.try_poll().unwrap(), RequestPoll::Pending));
    h.settle_start(&key.session);
    let generation = h.worker.attached_generation(&key).unwrap();
    h.worker.run_once();
    super::rename::rename_ack(&mut h, &key);
    assert!(matches!(
        rename.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert_eq!(
        public_snapshot(&mut h, &key).summary.name.as_deref(),
        Some("renamed")
    );
    let request = h.issued("get_state");
    let mut data = effective_state(&key, "high");
    data["isStreaming"] = false.into();
    data["isCompacting"] = false.into();
    h.reply(&key, generation, &request, true, Some(data));
    assert_eq!(
        public_snapshot(&mut h, &key).summary.runtime_state,
        RuntimeState::Idle
    );
    assert_eq!(h.command_count("set_session_name"), 1);
    assert_eq!(h.command_count("prompt"), 0);
}

#[test]
fn rename_startup_requires_explicit_idle_evidence_and_never_clears_active_work() {
    for (streaming, compacting, state, success) in [
        (Some(false), Some(false), RuntimeState::Running, true),
        (Some(true), Some(false), RuntimeState::Starting, true),
        (Some(false), Some(true), RuntimeState::Starting, true),
        (None, None, RuntimeState::Starting, true),
        (Some(false), Some(false), RuntimeState::Starting, false),
    ] {
        let mut h = harness();
        let key = h.session_key("rename-evidence");
        h.worker.open_session(key.clone()).unwrap();
        let rename = h
            .backend
            .command(rename_command(&h, &key, "renamed".into()))
            .unwrap();
        h.worker.run_once();
        h.settle_start(&key.session);
        let generation = h.worker.attached_generation(&key).unwrap();
        h.worker.run_once();
        super::rename::rename_ack(&mut h, &key);
        assert!(matches!(
            rename.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        h.worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .unwrap()
            .set_runtime_state(state.clone());
        let request = h.issued("get_state");
        let mut data = effective_state(&key, "high");
        if let Some(flag) = streaming {
            data["isStreaming"] = flag.into();
        }
        if let Some(flag) = compacting {
            data["isCompacting"] = flag.into();
        }
        h.reply(&key, generation, &request, success, Some(data));
        assert_eq!(public_snapshot(&mut h, &key).summary.runtime_state, state);
    }
}
