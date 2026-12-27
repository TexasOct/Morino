//! Ordinary prompt transport and native acceptance are different authorities.
use std::time::Instant;

use morino_agent_protocol::{AgentLaunchRequest, AgentResponse, ResponsePayload, SessionOperation};
use morino_api::{CommandResult, SessionKey, commands::PromptMode, identity::RuntimeLease};
use morino_pi::test_support::FixtureProfile;
use morino_sessions::resource::SessionResource;

use super::*;
use crate::persistence::SplitStorePaths;

fn placeholder() -> Harness {
    harness_with_agent_and_placeholder_policy(
        None,
        None,
        None,
        None,
        Arc::new(FixtureProfile),
        true,
    )
}

fn open_and_attach(h: &mut Harness, id: &str) -> SessionKey {
    // Production's agent directory admits membership before prompt admission;
    // this lightweight runtime fixture has no directory.
    h.worker
        .state
        .services
        .registry
        .assign_session(&h.workspace.workspace, SessionId::new(id))
        .unwrap();
    super::open_and_attach(h, id)
}

fn name(h: &Harness) -> String {
    h.worker
        .state
        .services
        .registry
        .snapshot()
        .workspaces
        .iter()
        .find(|w| w.id == h.workspace.workspace)
        .unwrap()
        .name
        .clone()
}

fn response(
    h: &mut Harness,
    key: &SessionKey,
    receipt: &str,
    generation: u64,
    verb: Option<SessionOperation>,
    success: bool,
    queued: bool,
) -> bool {
    h.worker.project_session_response(
        &key.session,
        generation,
        AgentResponse {
            id: Some(receipt.into()),
            command: verb,
            success,
            error: (!success).then(|| "prompt denied".into()),
            payload: ResponsePayload::Prompt { queued },
            selection_metadata: None,
            output: None,
        },
    )
}

fn prompt(h: &mut Harness, key: &SessionKey, text: &str) -> String {
    let request = admit_test_prompt(h, key, text);
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    h.issued("prompt")
}

#[test]
fn ordinary_naming_requires_exact_positive_native_ack_not_transport_or_completion() {
    let mut h = placeholder();
    let before = name(&h);
    let key = open_and_attach(&mut h, "accepted-workspace-name");
    let receipt = h.issued("prompt");
    let generation = h.worker.attached_generation(&key).unwrap();
    assert_eq!(name(&h), before, "Delivered alone cannot rename");
    for (id, verb, observed_generation) in [
        ("wrong", Some(SessionOperation::Prompt), generation),
        (receipt.as_str(), None, generation),
        (
            receipt.as_str(),
            Some(SessionOperation::ReadSelection),
            generation,
        ),
        (
            receipt.as_str(),
            Some(SessionOperation::Prompt),
            generation + 1,
        ),
    ] {
        response(&mut h, &key, id, observed_generation, verb, true, false);
        assert_eq!(name(&h), before);
    }
    assert!(response(
        &mut h,
        &key,
        &receipt,
        generation,
        Some(SessionOperation::Prompt),
        true,
        true
    ));
    assert_eq!(
        name(&h),
        "first prompt",
        "queued ACK is acceptance, not turn completion"
    );
    let snapshot = h.worker.state.services.registry.snapshot();
    assert!(snapshot.workspace_naming[&h.workspace.workspace].auto_name_settled);
    assert_eq!(
        snapshot.workspace_naming[&h.workspace.workspace].provenance,
        morino_domain::workspace::WorkspaceNameProvenance::FirstUserText
    );
}

#[test]
fn rejection_then_multiple_inflight_use_exact_text_first_native_admitted_wins() {
    let mut h = placeholder();
    let key = open_and_attach(&mut h, "multiple-native-prompts");
    let generation = h.worker.attached_generation(&key).unwrap();
    let first = h.issued("prompt");
    let before = name(&h);
    response(
        &mut h,
        &key,
        &first,
        generation,
        Some(SessionOperation::Prompt),
        false,
        false,
    );
    assert_eq!(name(&h), before);
    let second = prompt(&mut h, &key, "second original");
    let third = prompt(&mut h, &key, "third original");
    assert_ne!(second, third);
    response(
        &mut h,
        &key,
        &second,
        generation,
        Some(SessionOperation::Prompt),
        true,
        true,
    );
    assert_eq!(
        name(&h),
        "second original",
        "must not borrow latest prompt text"
    );
    response(
        &mut h,
        &key,
        &third,
        generation,
        Some(SessionOperation::Prompt),
        true,
        false,
    );
    assert_eq!(name(&h), "second original");
}

#[test]
fn reverse_ack_order_wins_and_user_rename_closes_auto_path() {
    for user in [false, true] {
        let mut h = placeholder();
        let key = open_and_attach(&mut h, "competing-native-prompts");
        let generation = h.worker.attached_generation(&key).unwrap();
        let first = h.issued("prompt");
        let later = prompt(&mut h, &key, "accepted earlier");
        if user {
            let naming = h
                .worker
                .state
                .services
                .registry
                .workspace_naming(&h.workspace.workspace)
                .unwrap();
            h.worker
                .state
                .services
                .registry
                .rename_workspace(
                    &h.workspace.workspace,
                    naming.revision,
                    "User choice".into(),
                )
                .unwrap();
        }
        response(
            &mut h,
            &key,
            &later,
            generation,
            Some(SessionOperation::Prompt),
            true,
            false,
        );
        response(
            &mut h,
            &key,
            &first,
            generation,
            Some(SessionOperation::Prompt),
            true,
            false,
        );
        assert_eq!(
            name(&h),
            if user {
                "User choice"
            } else {
                "accepted earlier"
            }
        );
    }
}

#[test]
fn owner_replacement_cannot_authorize_old_native_acceptance() {
    let mut h = placeholder();
    let key = open_and_attach(&mut h, "replaced-native-owner");
    let generation = h.worker.attached_generation(&key).unwrap();
    let receipt = h.issued("prompt");
    let before = name(&h);
    let summary = h.worker.state.sessions.sessions[&key.session]
        .summary()
        .clone();
    h.worker
        .state
        .sessions
        .insert(key.session.clone(), SessionResource::new(summary));
    assert!(!response(
        &mut h,
        &key,
        &receipt,
        generation,
        Some(SessionOperation::Prompt),
        true,
        false
    ));
    assert_eq!(name(&h), before);
}

#[test]
fn publication_failure_does_not_undo_native_naming_or_original_delivery() {
    let mut h = placeholder();
    let key = open_and_attach(&mut h, "accepted-name-publication");
    let receipt = h.issued("prompt");
    let generation = h.worker.attached_generation(&key).unwrap();
    h.worker.inner.inner.hub.close().unwrap();
    assert!(response(
        &mut h,
        &key,
        &receipt,
        generation,
        Some(SessionOperation::Prompt),
        true,
        false
    ));
    assert_eq!(name(&h), "first prompt");
    assert!(h.worker.state.sessions.native_prompt_naming.is_empty());
    assert_eq!(h.command_count("prompt"), 1);
}

#[test]
fn persistence_uncertainty_retains_exact_first_evidence_and_never_replays() {
    let mut h = placeholder();
    let key = open_and_attach(&mut h, "uncertain-accepted-naming");
    let generation = h.worker.attached_generation(&key).unwrap();
    let first = h.issued("prompt");
    let later = prompt(&mut h, &key, "later cannot overtake");
    let paths = SplitStorePaths::new(h._dir.path());
    let path = paths.backend_registry_path("gen-one");
    let bytes = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let before = name(&h);
    assert!(response(
        &mut h,
        &key,
        &first,
        generation,
        Some(SessionOperation::Prompt),
        true,
        false
    ));
    assert_eq!(name(&h), before);
    assert!(!h.worker.state.sessions.native_prompt_naming.is_empty());
    fs::remove_dir(&path).unwrap();
    fs::write(&path, bytes).unwrap();
    response(
        &mut h,
        &key,
        &later,
        generation,
        Some(SessionOperation::Prompt),
        true,
        false,
    );
    h.worker.inner.pump();
    assert_eq!(
        name(&h),
        before,
        "restoring persistence must not let later ACK overtake"
    );
    assert_eq!(h.worker.state.sessions.native_prompt_naming.len(), 1);
    assert_eq!(h.command_count("prompt"), 2);
}

#[test]
fn naming_cleanup_never_waits_for_registry_or_drops_a_blocked_original_on_contention() {
    let mut h = placeholder();
    let key = open_and_attach(&mut h, "contended-naming-cleanup");
    let generation = h.worker.attached_generation(&key).unwrap();
    let receipt = h.issued("prompt");
    let paths = SplitStorePaths::new(h._dir.path());
    let path = paths.backend_registry_path("gen-one");
    let bytes = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(response(
        &mut h,
        &key,
        &receipt,
        generation,
        Some(SessionOperation::Prompt),
        true,
        false
    ));
    fs::remove_dir(&path).unwrap();
    fs::write(&path, bytes).unwrap();
    assert_eq!(h.worker.state.sessions.native_prompt_naming.len(), 1);

    let registry = h.worker.state.services.registry.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        registry.hold_state_for_test(ready_tx, release_rx, Duration::from_secs(2));
    });
    ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    h.worker.clean_prompt_naming();
    // A successful send proves cleanup returned BEFORE the holder's watchdog
    // released the genuine lock, without relying on a fast-machine threshold.
    release_tx
        .send(())
        .expect("cleanup must not wait for the registry watchdog");
    holder.join().unwrap();
    assert_eq!(h.worker.state.sessions.native_prompt_naming.len(), 1);
    assert_eq!(h.command_count("prompt"), 1);

    h.worker
        .state
        .services
        .registry
        .remove_workspace(&h.workspace.workspace)
        .unwrap();
    h.worker.clean_prompt_naming();
    assert!(
        h.worker.state.sessions.native_prompt_naming.is_empty(),
        "only an actual readable removal clears the blocker"
    );
}

#[test]
fn membership_remove_readd_aba_rejects_captured_epoch() {
    let mut h = placeholder();
    let key = open_and_attach(&mut h, "accepted-naming-aba");
    let first = h.issued("prompt");
    let generation = h.worker.attached_generation(&key).unwrap();
    let before = name(&h);
    let mut definition = h
        .worker
        .state
        .services
        .registry
        .snapshot()
        .workspaces
        .into_iter()
        .find(|w| w.id == h.workspace.workspace)
        .unwrap();
    definition.session_ids.clear();
    h.worker
        .state
        .services
        .registry
        .update_workspace(definition)
        .unwrap();
    h.worker
        .state
        .services
        .registry
        .assign_session(&h.workspace.workspace, key.session.clone())
        .unwrap();
    response(
        &mut h,
        &key,
        &first,
        generation,
        Some(SessionOperation::Prompt),
        true,
        false,
    );
    assert_eq!(name(&h), before);
}

#[test]
fn image_only_acceptance_leaves_placeholder_eligible_for_later_original_text() {
    let mut h = placeholder();
    let key = open_and_attach(&mut h, "image-only-naming");
    let generation = h.worker.attached_generation(&key).unwrap();
    let first = h.issued("prompt");
    response(
        &mut h,
        &key,
        &first,
        generation,
        Some(SessionOperation::Prompt),
        false,
        false,
    );
    let before = name(&h);
    let request = h
        .backend
        .command(Command::PromptWithImages {
            session: key.clone(),
            text: String::new(),
            images: vec![image_a_payload("YWJj")],
            mode: PromptMode::Steer,
            client_message_id: None,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    let image = h.issued("prompt");
    response(
        &mut h,
        &key,
        &image,
        generation,
        Some(SessionOperation::Prompt),
        true,
        true,
    );
    assert_eq!(name(&h), before);
    assert!(h.worker.state.sessions.native_prompt_naming.is_empty());
    let later = prompt(&mut h, &key, "text after image");
    response(
        &mut h,
        &key,
        &later,
        generation,
        Some(SessionOperation::Prompt),
        true,
        false,
    );
    assert_eq!(name(&h), "text after image");
}

#[test]
fn unsent_replacement_transfers_only_replacement_candidate() {
    let mut h = placeholder();
    let key = h.session_key("replacement-naming");
    h.worker
        .state
        .services
        .registry
        .assign_session(&h.workspace.workspace, key.session.clone())
        .unwrap();
    let opened = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        opened.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
    ));
    let first = admit_test_prompt(&mut h, &key, "superseded source");
    let replacement = admit_test_prompt(&mut h, &key, "replacement source");
    assert!(matches!(
        first.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    h.settle_start(&key.session);
    assert!(matches!(
        replacement.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    let receipt = h.issued("prompt");
    let generation = h.worker.attached_generation(&key).unwrap();
    response(
        &mut h,
        &key,
        &receipt,
        generation,
        Some(SessionOperation::Prompt),
        true,
        false,
    );
    assert_eq!(name(&h), "replacement source");
    assert_eq!(h.command_count("prompt"), 1);
}

fn reserve_automatic_retirement(h: &mut Harness, key: &SessionKey) -> RuntimeLease {
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    // Drain physical poll ownership without a backend maintenance turn that
    // would submit another poll before the exact idle reservation.
    h.run_jobs();
    h.worker.state.services.runtime.receive_poll_batch();
    assert!(h.worker.state.services.runtime.take_events().is_empty());
    let runtime = &mut h.worker.state.services.runtime;
    runtime.set_active_work(&key.session, false);
    let now = Instant::now();
    runtime.note_settled(&lease, now).unwrap();
    assert!(
        runtime
            .try_release_settled(&lease, now + Duration::from_secs(5), Duration::from_secs(5))
            .unwrap()
            .is_some()
    );
    assert!(runtime.test_idle_stop_pending(&key.session, lease.generation));
    lease
}

#[test]
fn automatic_retirement_startup_preserves_first_text_and_exact_ack_authority() {
    for replace_owner in [false, true] {
        let mut h = placeholder();
        let key = open_and_attach(&mut h, "retirement-naming");
        let old_receipt = h.issued("prompt");
        let old_generation = h.worker.attached_generation(&key).unwrap();
        response(
            &mut h,
            &key,
            &old_receipt,
            old_generation,
            Some(SessionOperation::Prompt),
            false,
            false,
        );
        let before = name(&h);
        let owner = h.worker.state.sessions.sessions[&key.session].retained_owner();
        let old_lease = reserve_automatic_retirement(&mut h, &key);
        let pending = admit_test_prompt(&mut h, &key, "first valid while retiring");
        let version = h.worker.deferred_prompt_version(&key).unwrap();
        assert!(matches!(pending.try_poll().unwrap(), RequestPoll::Pending));
        assert_eq!(
            h.worker.state.services.runtime.lease(&key.session),
            Some(old_lease.clone())
        );
        assert_eq!(h.command_count("prompt"), 1);
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .test_runtime()
                .lock()
                .unwrap()
                .start_calls,
            1
        );
        h.drain_runtime();
        h.settle_attached_settings(&key);
        let RequestPoll::Ready(Ok(CommandResult::Delivered(delivered))) =
            pending.try_poll().unwrap()
        else {
            panic!("continuation must deliver")
        };
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        assert_ne!(lease.generation, old_generation);
        assert_eq!(lease.service, old_lease.service);
        assert_eq!(lease.session, old_lease.session);
        assert_eq!(delivered.lease, lease);
        assert_eq!(delivered.prompt_version, Some(version));
        assert!(owner.same_owner(&h.worker.state.sessions.sessions[&key.session].retained_owner()));
        assert!(matches!(
            h.worker
                .state
                .services
                .runtime
                .release_result(&key.session, old_generation),
            Some(Ok(()))
        ));
        let receipt = h.issued("prompt");
        assert_ne!(receipt, old_receipt);
        assert_eq!(name(&h), before, "transport cannot name");
        if replace_owner {
            assert!(!response(
                &mut h,
                &key,
                &receipt,
                old_generation,
                Some(SessionOperation::Prompt),
                true,
                false
            ));
            assert_eq!(name(&h), before, "old generation cannot accept new receipt");
            let summary = h.worker.state.sessions.sessions[&key.session]
                .summary()
                .clone();
            h.worker
                .state
                .sessions
                .insert(key.session.clone(), SessionResource::new(summary));
            assert!(!response(
                &mut h,
                &key,
                &receipt,
                lease.generation,
                Some(SessionOperation::Prompt),
                true,
                false
            ));
            assert_eq!(name(&h), before);
        } else {
            // A later inflight candidate must not win merely because the first
            // candidate crossed the authorized g1 retirement/startup boundary.
            let later = prompt(&mut h, &key, "later valid text");
            assert!(response(
                &mut h,
                &key,
                &receipt,
                lease.generation,
                Some(SessionOperation::Prompt),
                true,
                true
            ));
            assert_eq!(name(&h), "first valid while retiring");
            response(
                &mut h,
                &key,
                &later,
                lease.generation,
                Some(SessionOperation::Prompt),
                true,
                false,
            );
            assert_eq!(name(&h), "first valid while retiring");
            assert_eq!(h.command_count("prompt"), 3);
        }
        let runtime = h.worker.state.services.runtime.test_runtime();
        let runtime = runtime.lock().unwrap();
        assert_eq!(runtime.start_calls, 2);
        assert_eq!(
            runtime.stop_calls,
            vec![(key.session.clone(), old_generation)]
        );
    }
}

#[test]
fn bound_run_naming_rejects_unrelated_generation_replacement_before_delivery() {
    let mut h = placeholder();
    let key = open_and_attach(&mut h, "bound-run-naming");
    let old_generation = h.worker.attached_generation(&key).unwrap();
    let before = name(&h);
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let pending = admit_test_prompt(&mut h, &key, "must not migrate");
    assert!(matches!(pending.try_poll().unwrap(), RequestPoll::Pending));
    drop(held);
    let replacement = runtime
        .lock()
        .unwrap()
        .start(AgentLaunchRequest {
            fresh_membership_epoch: None,
            session: key.session.clone(),
            workspace: h.project_root.to_path_buf(),
            storage_root: Some(h._dir.path().join("sessions")),
            resume: None,
            selection: RecordedSelection::default(),
        })
        .unwrap()
        .generation;
    assert_ne!(replacement, old_generation);
    h.drain_runtime();
    assert!(matches!(
        pending.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    let receipt = h.issued("prompt");
    response(
        &mut h,
        &key,
        &receipt,
        replacement,
        Some(SessionOperation::Prompt),
        true,
        false,
    );
    assert_eq!(name(&h), before);
    assert_eq!(
        h.command_count("prompt"),
        1,
        "replacement cannot dispatch captured text"
    );
}

#[test]
fn live_native_custody_is_bounded_and_owner_retirement_reclaims_it() {
    let mut h = placeholder();
    let key = open_and_attach(&mut h, "bounded-naming");
    for _ in 1..REQUEST_CAPACITY {
        prompt(&mut h, &key, "bounded candidate");
    }
    assert_eq!(
        h.worker.state.sessions.native_prompt_naming.len(),
        REQUEST_CAPACITY
    );
    let refused = admit_test_prompt(&mut h, &key, "not dispatched");
    assert!(
        matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::QueueFull)
    );
    assert_eq!(h.command_count("prompt"), REQUEST_CAPACITY);
    let summary = h.worker.state.sessions.sessions[&key.session]
        .summary()
        .clone();
    h.worker
        .state
        .sessions
        .insert(key.session.clone(), SessionResource::new(summary));
    h.worker.clean_prompt_naming();
    assert!(h.worker.state.sessions.native_prompt_naming.is_empty());
}
