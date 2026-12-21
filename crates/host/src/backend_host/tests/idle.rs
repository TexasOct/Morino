use std::{
    sync::{Arc, Mutex, mpsc},
    time::Instant,
};

use octarium_api::{
    Command, CommandResult, Query, QueryResult, RequestPoll, SessionKey, snapshots::SessionSnapshot,
};

use super::super::*;
use crate::{
    pi::protocol::PiEvent,
    test_support::{Runtime, Trace, event, reader, stores},
};

fn admitted<T>(mut attempt: impl FnMut() -> Result<T, octarium_api::BackendError>) -> T {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match attempt() {
            Ok(request) => return request,
            Err(error) if error.code == octarium_api::ErrorCode::Busy => {
                assert!(Instant::now() < deadline, "admission remained busy");
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("public request admission failed: {error:?}"),
        }
    }
}

#[test]
fn shared_registry_host_keeps_hidden_output_and_original_generation_until_explicit_release() {
    let f = stores();
    let trace = Arc::new(Mutex::new(Trace::default()));
    let factory_trace = Arc::clone(&trace);
    let dependencies = RuntimeDependencies::new(
        move || {
            Box::new(Runtime {
                trace: Arc::clone(&factory_trace),
                stop_entered: None,
                stop_gate: None,
            })
        },
        reader(),
    );
    let paths = paths_for_metadata_store(&f.store);
    let adopted = activate(&paths, &f.store, &f.drafts).unwrap();
    let registry = WorkspaceRegistryAdapter::open_published(
        paths.clone(),
        adopted.generation.clone(),
        adopted.backend_id.clone(),
    )
    .unwrap();
    let raw = f.directory.path().join("raw/../sessions");
    let mut host = LocalBackendHost::compose_configured_shared(
        paths,
        adopted,
        Some(f.workspace.clone()),
        Some(raw.clone()),
        dependencies,
        Some(registry),
    )
    .unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let handle = host.handle().unwrap();
        let service = handle.identity();
        let RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))) = admitted(|| {
            handle.command(Command::CreateSession {
                workspace: f.workspace.clone(),
            })
        })
        .wait_timeout(Duration::from_secs(2))
        .unwrap() else {
            panic!("create pending");
        };
        wait_for(&handle, &session, |value| value.settings.catalog_loaded);
        let prompt = admitted(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                text: "original hidden prompt".into(),
                mode: octarium_api::commands::PromptMode::Prompt,
            })
        });
        let prompt_id = prompt.id().clone();
        assert!(
            matches!(prompt.wait_timeout(Duration::from_secs(2)).unwrap(), RequestPoll::Ready(Ok(CommandResult::Delivered(ref receipt))) if receipt.request == prompt_id)
        );
        wait_for(&handle, &session, |value| {
            matches!(value.runtime, crate::domain::RuntimeState::Running)
        });
        drop(handle.snapshot_subscribe(vec![], None).unwrap());
        let record = crate::pi::protocol::decode_record(
            serde_json::json!({"type":"message_end","message":{"role":"user","content":"complete hidden source bytes"}}),
        );
        trace.lock().unwrap().events.extend([
            crate::pi::process::RuntimeEvent {
                observation: octarium_agent_protocol::AgentObservation::synthetic(),
                session_id: session.session.clone(),
                generation: 41,
                kind: crate::pi::process::RuntimeEventKind::Record(record),
            },
            event(&session.session, 41, PiEvent::AgentSettled),
        ]);
        let settled = wait_for(&handle, &session, |value| {
            matches!(value.runtime, crate::domain::RuntimeState::Idle)
        });
        let messages = settled
            .conversation
            .timeline
            .iter()
            .filter_map(|item| {
                if let octarium_domain::session::conversation::TimelineItem::Message(message) = item
                {
                    Some(message.raw.value()["content"].clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(
            messages,
            vec![serde_json::json!("complete hidden source bytes")]
        );
        assert!(settled.conversation.timeline.iter().any(|item| {
            matches!(item,
                crate::domain::TimelineItem::Message(message)
                if message.role == octarium_domain::session::message::MessageRole::User
                    && message.blocks == vec![octarium_domain::session::message::ContentBlock::Text("complete hidden source bytes".into())]
            )
        }));
        std::thread::sleep(Duration::from_millis(5200));
        assert_eq!(snapshot(&handle, &session).generation, Some(41));
        assert_eq!(handle.identity(), service);
        assert!(trace.lock().unwrap().stops.is_empty());
        let later = admitted(|| {
            handle.command(Command::Prompt {
                session: session.clone(),
                text: "later explicit prompt".into(),
                mode: octarium_api::commands::PromptMode::Prompt,
            })
        });
        assert!(matches!(
            later.wait_timeout(Duration::from_secs(2)).unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
        ));
        assert_eq!(trace.lock().unwrap().starts.len(), 1);
        let lease = octarium_api::identity::RuntimeLease {
            service,
            session: session.clone(),
            generation: 41,
        };
        let release = admitted(|| {
            handle.command(Command::ReleaseSession {
                lease: lease.clone(),
            })
        });
        assert!(
            matches!(release.wait_timeout(Duration::from_secs(2)).unwrap(), RequestPoll::Ready(Ok(CommandResult::Released { lease: released })) if released == lease)
        );
        assert_eq!(snapshot(&handle, &session).generation, None);
        assert_eq!(trace.lock().unwrap().stops.len(), 1);
        assert_eq!(trace.lock().unwrap().starts[0].2, raw);
        assert_eq!(std::fs::read(f.store.path()).unwrap(), f.rollback);
    }));
    let cleanup = host.shutdown(Duration::from_secs(3));
    assert!(host.worker.is_none(), "physical worker must be joined");
    cleanup.unwrap();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn shared_host_rejects_changed_address_before_creating_runtime_adapter() {
    let f = stores();
    let paths = paths_for_metadata_store(&f.store);
    let adopted = activate(&paths, &f.store, &f.drafts).unwrap();
    let registry = WorkspaceRegistryAdapter::open_published(
        paths.clone(),
        adopted.generation.clone(),
        adopted.backend_id.clone(),
    )
    .unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for changed in 0..3 {
        let mut target_paths = paths.clone();
        let mut target = adopted.clone();
        match changed {
            0 => target_paths = SplitStorePaths::new(f.directory.path().join("foreign")),
            1 => target.generation.push_str("-changed"),
            _ => target.backend_id = BackendId::parse("foreign-backend").unwrap(),
        }
        let count = Arc::clone(&calls);
        let dependencies = RuntimeDependencies::new(
            move || {
                count.fetch_add(1, Ordering::SeqCst);
                Box::new(Runtime {
                    trace: Arc::new(Mutex::new(Trace::default())),
                    stop_entered: None,
                    stop_gate: None,
                })
            },
            reader(),
        );
        let result = LocalBackendHost::compose_configured_shared(
            target_paths,
            target,
            Some(f.workspace.clone()),
            None,
            dependencies,
            Some(registry.clone()),
        );
        assert!(
            matches!(result, Err(HostError::Backend(ref detail)) if detail == "shared registry address changed")
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read(f.store.path()).unwrap(), f.rollback);
}

#[test]
fn retained_host_refuses_legacy_rebind_and_recovery_before_adapter_effects() {
    for scoped in [false, true] {
        let f = stores();
        let paths = paths_for_metadata_store(&f.store);
        let adopted = activate(&paths, &f.store, &f.drafts).unwrap();
        let registry = WorkspaceRegistryAdapter::open_published(
            paths.clone(),
            adopted.generation.clone(),
            adopted.backend_id.clone(),
        )
        .unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let trace = Arc::new(Mutex::new(Trace::default()));
        let count = Arc::clone(&calls);
        let traced = Arc::clone(&trace);
        let dependencies = RuntimeDependencies::new(
            move || {
                count.fetch_add(1, Ordering::SeqCst);
                Box::new(Runtime {
                    trace: Arc::clone(&traced),
                    stop_entered: None,
                    stop_gate: None,
                })
            },
            reader(),
        );
        let mut legacy = LocalBackendHost::compose_configured(
            paths.clone(),
            adopted.clone(),
            None,
            None,
            dependencies.clone(),
        )
        .unwrap();
        let token = legacy
            .prepare_rebind(&legacy.binding(), Some(f.workspace.clone()))
            .unwrap();
        let mut retained = LocalBackendHost::compose_configured_shared(
            paths,
            adopted,
            scoped.then(|| f.workspace.clone()),
            None,
            dependencies,
            Some(registry.clone()),
        )
        .unwrap();
        let binding = retained.binding();
        let count = calls.load(Ordering::SeqCst);
        assert!(
            matches!(retained.prepare_rebind(&binding, None), Err(HostError::Backend(ref text)) if text == "retained workspace hosts cannot use legacy rebind")
        );
        assert!(
            matches!(retained.recover_rebind(&token, None, Duration::from_secs(2)), Err(HostError::Backend(ref text)) if text == "retained workspace hosts cannot use legacy rebind")
        );
        assert_eq!(retained.binding(), binding);
        assert_eq!(calls.load(Ordering::SeqCst), count);
        assert_eq!(
            retained
                .shared_registry
                .as_ref()
                .unwrap()
                .registered(&f.workspace.workspace),
            registry.registered(&f.workspace.workspace)
        );
        assert!(trace.lock().unwrap().stops.is_empty());
        retained.shutdown(Duration::from_secs(3)).unwrap();
        legacy.shutdown(Duration::from_secs(3)).unwrap();
        assert!(retained.worker.is_none());
        assert!(legacy.worker.is_none());
    }
}

fn snapshot(handle: &octarium_api::BackendHandle, session: &SessionKey) -> SessionSnapshot {
    let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) = admitted(|| {
        handle.query(Query::Session {
            session: session.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(2))
    .unwrap() else {
        panic!("session query did not complete")
    };
    *snapshot
}

fn wait_for(
    handle: &octarium_api::BackendHandle,
    session: &SessionKey,
    predicate: impl Fn(&SessionSnapshot) -> bool,
) -> SessionSnapshot {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let value = snapshot(handle, session);
        if predicate(&value) {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "session did not reach expected state: {value:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn public_host_settled_five_seconds_schedules_then_exactly_drains_without_losing_history() {
    let f = stores();
    let trace = Arc::new(Mutex::new(Trace::default()));
    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let (gate_tx, gate_rx) = mpsc::sync_channel(1);
    let gate = Arc::new(Mutex::new(Some(gate_rx)));
    let factory_trace = Arc::clone(&trace);
    let dependencies = RuntimeDependencies::new(
        move || {
            Box::new(Runtime {
                trace: Arc::clone(&factory_trace),
                stop_entered: Some(entered_tx.clone()),
                stop_gate: gate.lock().unwrap().take(),
            })
        },
        reader(),
    );
    let raw = f.directory.path().join("raw/../sessions");
    let mut host = LocalBackendHost::open_with_runtime_dependencies(
        &f.store,
        &f.drafts,
        Some(f.workspace.clone()),
        Some(raw.clone()),
        dependencies,
    )
    .unwrap();
    let mut gate_tx = Some(gate_tx);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let handle = host.handle().unwrap();
        let RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))) = handle
            .command(Command::CreateSession {
                workspace: f.workspace.clone(),
            })
            .unwrap()
            .wait_timeout(Duration::from_secs(2))
            .unwrap()
        else {
            panic!("create did not complete")
        };
        wait_for(&handle, &session, |value| value.settings.catalog_loaded);
        assert!(matches!(
            handle
                .command(Command::Prompt {
                    session: session.clone(),
                    text: "retained prompt".into(),
                    mode: octarium_api::commands::PromptMode::Prompt
                })
                .unwrap()
                .wait_timeout(Duration::from_secs(2))
                .unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
        ));
        wait_for(&handle, &session, |value| {
            matches!(value.runtime, crate::domain::RuntimeState::Running)
        });
        wait_for(&handle, &session, |value| {
            !value.settings.pending && value.settings.operation.is_none()
        });
        let bootstrap = handle.snapshot_subscribe(vec![], None).unwrap();
        drop(bootstrap.subscription);
        assert!(entered_rx.recv_timeout(Duration::from_millis(30)).is_err());
        {
            let mut trace = trace.lock().unwrap();
            trace.hold_history = true;
            trace.history_reply = Some(serde_json::json!({
                "entries": [{
                    "id": "idle-history-receipt",
                    "type": "message",
                    "message": {"role": "user", "content": "retained source bytes"}
                }],
                "leafId": "idle-history-receipt"
            }));
        }
        let history_event = crate::pi::protocol::decode_record(
            serde_json::json!({"type":"message_end","message":{"role":"user","content":"retained source bytes"}}),
        );
        trace
            .lock()
            .unwrap()
            .events
            .push_back(crate::pi::process::RuntimeEvent {
                observation: octarium_agent_protocol::AgentObservation::synthetic(),
                session_id: session.session.clone(),
                generation: 41,
                kind: crate::pi::process::RuntimeEventKind::Record(history_event),
            });
        // MessageEnd starts a real history catchup. A settlement observed
        // while that receipt is outstanding cannot start the idle grace, and
        // completion of the read must not manufacture a new settlement.
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let mut trace = trace.lock().unwrap();
            if !trace.held_history.is_empty() {
                trace.hold_history = false;
                let responses = trace.held_history.drain(..).collect::<Vec<_>>();
                trace.events.extend(responses);
                break;
            }
            drop(trace);
            assert!(
                Instant::now() < until,
                "MessageEnd did not start history catchup"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        wait_for(&handle, &session, |value| {
            value.conversation.leaf_id.as_deref() == Some("idle-history-receipt")
                && !value.settings.pending
                && value.settings.operation.is_none()
        });
        trace
            .lock()
            .unwrap()
            .events
            .push_back(event(&session.session, 41, PiEvent::AgentSettled));
        let settled = wait_for(&handle, &session, |value| {
            matches!(value.runtime, crate::domain::RuntimeState::Idle)
        });
        assert!(!settled.conversation.timeline.is_empty());
        let observed = Instant::now();
        assert!(
            entered_rx
                .recv_timeout(Duration::from_millis(4800))
                .is_err(),
            "stop entered before the five-second grace"
        );
        assert_eq!(snapshot(&handle, &session).generation, Some(41));
        assert_eq!(
            entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("a real quiet AgentSettled must schedule a stop after five seconds"),
            session.session
        );
        assert!(observed.elapsed() >= Duration::from_millis(4800));
        let held = snapshot(&handle, &session);
        assert_eq!(held.generation, Some(41), "scheduling is not release");
        assert_eq!(
            format!("{:?}", held.conversation),
            format!("{:?}", settled.conversation)
        );
        drop(gate_tx.take());
        let detached = wait_for(&handle, &session, |value| value.generation.is_none());
        assert_eq!(detached.summary.id, session.session);
        assert_eq!(detached.summary.workspace_root, f.root);
        assert_eq!(
            format!("{:?}", detached.conversation),
            format!("{:?}", settled.conversation)
        );
        let bootstrap = handle.snapshot_subscribe(vec![], None).unwrap();
        assert_eq!(
            bootstrap.snapshot.sessions[0].generation,
            detached.generation
        );
        let trace = trace.lock().unwrap();
        assert_eq!(trace.stops.len(), 1);
        assert!(trace.stops[0].1 <= crate::sessions::service::STOP_TIMEOUT);
        assert_eq!(trace.starts[0].2, raw);
        assert_eq!(std::fs::read(f.store.path()).unwrap(), f.rollback);
    }));
    drop(gate_tx.take());
    let cleanup = host.shutdown(Duration::from_secs(3));
    assert!(host.worker.is_none(), "Host-owned worker must be joined");
    cleanup.unwrap();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn public_host_actual_preparation_freezes_grace_then_cancel_and_none_rebind_preserve_policy() {
    let f = stores();
    let trace = Arc::new(Mutex::new(Trace::default()));
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let factory_trace = Arc::clone(&trace);
    let factory_count = Arc::clone(&count);
    let raw = f.directory.path().join("captured/../sessions");
    let dependencies = RuntimeDependencies::new(
        move || {
            factory_count.fetch_add(1, Ordering::SeqCst);
            Box::new(Runtime {
                trace: Arc::clone(&factory_trace),
                stop_entered: None,
                stop_gate: None,
            })
        },
        reader(),
    );
    // Run actual runtime jobs to completion on the host's background worker.
    // This success-path test must not race poll's runtime mutex with the
    // original Prepare/Validate/Commit requests. Held-poll tests in binding
    // keep exercising the real Busy refusal separately.
    let paths = paths_for_metadata_store(&f.store);
    let adopted = activate(&paths, &f.store, &f.drafts).unwrap();
    let policy = dependencies.clone();
    let runtime_root = raw.clone();
    let mut host = LocalBackendHost::compose_with_registry(
        paths,
        adopted,
        Some(f.workspace.clone()),
        move |service, _| {
            Ok(RuntimeService::with_catalog_runtime(
                service.clone(),
                policy.scoped_runtime(service),
                crate::sessions::WorkerSpawner::new(|job| job()),
                runtime_root,
                policy.catalog(),
            )
            .with_agent_profile(policy.profile()))
        },
        dependencies.offline_reader(),
        None,
        dependencies,
    )
    .unwrap();
    host.session_root_override = Some(raw.clone());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let handle = host.handle().unwrap();
        let first_service = handle.identity();
        let RequestPoll::Ready(Ok(CommandResult::SessionCreated(session))) = handle
            .command(Command::CreateSession {
                workspace: f.workspace.clone(),
            })
            .unwrap()
            .wait_timeout(Duration::from_secs(2))
            .unwrap()
        else {
            panic!("create pending")
        };
        wait_for(&handle, &session, |value| value.settings.catalog_loaded);
        let prompt = handle
            .command(Command::Prompt {
                session: session.clone(),
                text: "captured prompt".into(),
                mode: octarium_api::commands::PromptMode::Prompt,
            })
            .unwrap();
        let prompt_id = prompt.id().clone();
        let prompt_outcome = prompt.wait_timeout(Duration::from_secs(2)).unwrap();
        eprintln!("original prompt {prompt_id:?} outcome: {prompt_outcome:?}");
        assert!(
            matches!(&prompt_outcome,
                RequestPoll::Ready(Ok(CommandResult::Delivered(receipt)))
                    if receipt.request == prompt_id),
            "original prompt {prompt_id:?} outcome: {prompt_outcome:?}"
        );
        wait_for(&handle, &session, |value| {
            matches!(value.runtime, crate::domain::RuntimeState::Running)
        });
        trace
            .lock()
            .unwrap()
            .events
            .push_back(event(&session.session, 41, PiEvent::AgentSettled));
        wait_for(&handle, &session, |value| {
            matches!(value.runtime, crate::domain::RuntimeState::Idle)
        });
        let RequestPoll::Ready(Ok(CommandResult::Prepared(preparation))) = handle
            .command(Command::PrepareWorkspaceRelease {
                workspace: f.workspace.clone(),
            })
            .unwrap()
            .wait_timeout(Duration::from_secs(2))
            .unwrap()
        else {
            panic!("actual preparation did not complete")
        };
        let captured = preparation.leases.clone();
        std::thread::sleep(Duration::from_millis(5200));
        assert!(trace.lock().unwrap().stops.is_empty());
        assert_eq!(snapshot(&handle, &session).generation, Some(41));
        assert_eq!(captured[0].session, session);
        assert!(matches!(
            admitted(|| handle.command(Command::CancelWorkspaceRelease {
                token: preparation.token.clone()
            }))
            .wait_timeout(Duration::from_secs(2))
            .unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ));
        wait_for(&handle, &session, |value| value.generation.is_none());
        assert_eq!(trace.lock().unwrap().stops.len(), 1);
        let token = host.prepare_rebind(&host.binding(), None).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let state = host.poll_rebind(&token).unwrap();
            if matches!(state, HostRebindPoll::Prepared(_)) {
                break;
            }
            assert!(
                !matches!(state, HostRebindPoll::Failed { .. }),
                "rebind failed: {state:?}"
            );
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        host.approve_rebind(&token).unwrap();
        loop {
            let state = host.poll_rebind(&token).unwrap();
            if matches!(state, HostRebindPoll::Approved(_)) {
                break;
            }
            assert!(!matches!(state, HostRebindPoll::Failed { .. }));
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        host.commit_rebind(&token, Duration::from_secs(2)).unwrap();
        loop {
            let state = host.poll_rebind(&token).unwrap();
            if matches!(state, HostRebindPoll::Rebound(_)) {
                break;
            }
            assert!(
                !matches!(state, HostRebindPoll::Failed { .. }),
                "rebind failed: {state:?}"
            );
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(host.handle().is_none());
        assert!(host.worker.is_none());
        assert_eq!(host.session_root_override, Some(raw));
        assert_eq!(count.load(Ordering::SeqCst), 1, "None creates no runtime");
        assert_eq!(handle.identity(), first_service);
        assert_eq!(
            handle
                .command(Command::CreateSession {
                    workspace: f.workspace.clone()
                })
                .err()
                .unwrap()
                .code,
            octarium_api::ErrorCode::Closed
        );
        assert_eq!(
            trace
                .lock()
                .unwrap()
                .commands
                .iter()
                .filter(|(_, _, command)| command["type"] == "prompt")
                .count(),
            1
        );
        assert_eq!(std::fs::read(f.store.path()).unwrap(), f.rollback);
    }));
    let cleanup = host.shutdown(Duration::from_secs(3));
    assert!(host.worker.is_none());
    cleanup.unwrap();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn explicit_session_close_persists_across_reopen_while_workspace_release_preserves_open_sessions() {
    let f = stores();
    let trace = Arc::new(Mutex::new(Trace::default()));
    let paths = paths_for_metadata_store(&f.store);
    let adopted = activate(&paths, &f.store, &f.drafts).unwrap();
    let registry = WorkspaceRegistryAdapter::open_published(
        paths.clone(),
        adopted.generation.clone(),
        adopted.backend_id.clone(),
    )
    .unwrap();
    let raw = f.directory.path().join("sessions");

    let open_host = |registry: WorkspaceRegistryAdapter, trace: Arc<Mutex<Trace>>| {
        let mut adopted = adopted.clone();
        let snap = registry.snapshot();
        adopted.published.backend_state.projects = snap
            .projects
            .into_iter()
            .map(|project| (project.id.clone(), project))
            .collect();
        adopted.published.backend_state.workspaces = snap
            .workspaces
            .into_iter()
            .map(|workspace| (workspace.id.clone(), workspace))
            .collect();
        let deps = RuntimeDependencies::new(
            move || {
                Box::new(Runtime {
                    trace: Arc::clone(&trace),
                    stop_entered: None,
                    stop_gate: None,
                })
            },
            reader(),
        );
        LocalBackendHost::compose_configured_shared(
            paths.clone(),
            adopted,
            Some(f.workspace.clone()),
            Some(raw.clone()),
            deps,
            Some(registry),
        )
        .unwrap()
    };

    let s1 = SessionKey {
        workspace: f.workspace.clone(),
        session: crate::domain::SessionId::new("s-persist-open"),
    };
    let s2 = SessionKey {
        workspace: f.workspace.clone(),
        session: crate::domain::SessionId::new("s-persist-closed-dormant"),
    };
    let s3 = SessionKey {
        workspace: f.workspace.clone(),
        session: crate::domain::SessionId::new("s-persist-closed-attached"),
    };
    for key in [&s1, &s2, &s3] {
        registry
            .bind_session_launch(
                &f.workspace.workspace,
                key.session.clone(),
                Some("pi"),
                "pi",
            )
            .unwrap();
    }

    let mut host = open_host(registry.clone(), Arc::clone(&trace));
    let handle = host.handle().unwrap();
    for key in [&s1, &s2, &s3] {
        let RequestPoll::Ready(Ok(CommandResult::SessionOpened(_))) = admitted(|| {
            handle.command(Command::OpenSession {
                session: key.clone(),
            })
        })
        .wait_timeout(Duration::from_secs(2))
        .unwrap() else {
            panic!("open {key:?} failed");
        };
    }

    // Start a runtime for s3 so we cover the attached close path too.
    wait_for(&handle, &s3, |value| value.settings.catalog_loaded);
    let prompt = admitted(|| {
        handle.command(Command::Prompt {
            session: s3.clone(),
            text: "attach s3".into(),
            mode: octarium_api::commands::PromptMode::Prompt,
        })
    });
    assert!(matches!(
        prompt.wait_timeout(Duration::from_secs(2)).unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    wait_for(&handle, &s3, |value| value.generation.is_some());

    // Explicitly close dormant s2 and attached s3.
    for key in [&s2, &s3] {
        let response = admitted(|| {
            handle.command(Command::PrepareSessionClose {
                session: key.clone(),
            })
        })
        .wait_timeout(Duration::from_secs(2))
        .unwrap();
        let RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { token, .. })) = response
        else {
            panic!("prepare close {key:?} failed: {response:?}");
        };
        assert!(matches!(
            admitted(|| {
                handle.command(Command::CommitSessionClose {
                    token: token.clone(),
                })
            })
            .wait_timeout(Duration::from_secs(2))
            .unwrap(),
            RequestPoll::Ready(Ok(
                CommandResult::Applied { .. } | CommandResult::Released { .. }
            ))
        ));
    }
    assert_eq!(
        registry
            .open_workspace_sessions(&f.workspace.workspace)
            .unwrap(),
        vec![s1.session.clone()]
    );

    // Workspace release must NOT mark remaining open session s1 as closed.
    let RequestPoll::Ready(Ok(CommandResult::Prepared(release_prep))) = admitted(|| {
        handle.command(Command::PrepareWorkspaceRelease {
            workspace: f.workspace.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(2))
    .unwrap() else {
        panic!("prepare workspace release failed");
    };
    let approve_resp = admitted(|| {
        handle.command(Command::ApproveWorkspaceRelease {
            token: release_prep.token.clone(),
            leases: release_prep.leases.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(2))
    .unwrap();
    assert!(
        matches!(
            approve_resp,
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ),
        "approve workspace release failed: {approve_resp:?}"
    );
    let commit_resp = admitted(|| {
        handle.command(Command::CommitWorkspaceRelease {
            token: release_prep.token.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(2))
    .unwrap();
    assert!(
        matches!(
            commit_resp,
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ),
        "commit workspace release failed: {commit_resp:?}"
    );
    assert_eq!(
        registry
            .open_workspace_sessions(&f.workspace.workspace)
            .unwrap(),
        vec![s1.session.clone()],
        "workspace release must leave open_sessions untouched"
    );
    host.shutdown(Duration::from_secs(3)).unwrap();

    // Fresh host reopen hydrates only s1 as dormant without launching any agent process.
    let reopen_trace = Arc::new(Mutex::new(Trace::default()));
    let mut reopened = open_host(registry.clone(), Arc::clone(&reopen_trace));
    let reopened_handle = reopened.handle().unwrap();
    let bootstrap = reopened_handle.snapshot_subscribe(vec![], None).unwrap();
    let ids: Vec<_> = bootstrap
        .snapshot
        .sessions
        .iter()
        .map(|s| s.key.session.clone())
        .collect();
    assert_eq!(ids, vec![s1.session.clone()]);
    assert_eq!(snapshot(&reopened_handle, &s1).generation, None);
    assert!(
        reopen_trace.lock().unwrap().starts.is_empty(),
        "dormant hydration must not spawn agent runtimes"
    );

    // Explicit OpenSession on closed s2 reopens it and persists it again.
    let RequestPoll::Ready(Ok(CommandResult::SessionOpened(_))) = admitted(|| {
        reopened_handle.command(Command::OpenSession {
            session: s2.clone(),
        })
    })
    .wait_timeout(Duration::from_secs(2))
    .unwrap() else {
        panic!("explicit reopen failed");
    };
    assert_eq!(
        registry
            .open_workspace_sessions(&f.workspace.workspace)
            .unwrap(),
        vec![s1.session.clone(), s2.session.clone()]
    );
    reopened.shutdown(Duration::from_secs(3)).unwrap();
}
