use super::*;

#[test]
fn queue_control_terminal_retention_evicts_backend_completion_ownership_without_replaying() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "queue-terminal-capacity");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let first = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let issued = h.issued("clear_queue");
    h.reply(&key, lease.generation, &issued, true, Some(queue_text()));
    let original = queue_receipt(&first);
    for _ in 0..super::super::OUTCOME_CAPACITY {
        let next = h
            .backend
            .command(Command::ClearQueue {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let issued = h.issued("clear_queue");
        h.reply(&key, lease.generation, &issued, true, None);
        assert!(queue_receipt(&next).clear.is_ok());
    }
    assert!(
        !h.backend
            .inner
            .command_completions
            .lock()
            .unwrap()
            .contains_key(first.id()),
        "expired queue text must no longer be owned by the backend completion registry"
    );
    assert!(matches!(
        prompt_outcome(&mut h, first.id()),
        octarium_api::requests::RetainedOutcome::Expired
    ));
    assert_eq!(
        queue_receipt(&first),
        original,
        "a surviving client observer retains its own result"
    );
    assert_eq!(
        h.command_count("clear_queue"),
        super::super::OUTCOME_CAPACITY + 1
    );
    assert_eq!(h.command_count("abort"), 0);
}

#[test]
fn queue_control_matching_clear_text_survives_replacement_between_routing_and_abort_preflight() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "queue-ack-preflight");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let issued = h.issued("clear_queue");
    let event = RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: lease.generation,
        kind: crate::pi::process::RuntimeEventKind::Record(crate::pi::protocol::decode_record(
            serde_json::json!({"type":"response","id":issued,"command":"clear_queue","success":true,"data":queue_text()}),
        )),
    };
    let crate::sessions::service::RoutedExecutionEvent::Delivered(event) =
        h.worker.state.services.runtime.route_event(event.into())
    else {
        panic!("exact service routing");
    };
    let crate::sessions::resource::RoutedEvent::RpcResponse(response) = h
        .worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .route_runtime_event(*event)
    else {
        panic!("exact resource routing");
    };
    // A runtime worker can change actual ownership after routing but before abort.
    let runtime = h.worker.state.services.runtime.test_runtime();
    let replacement = runtime
        .lock()
        .unwrap()
        .start(octarium_agent_protocol::AgentLaunchRequest {
            fresh_membership_epoch: None,
            session: key.session.clone(),
            workspace: h.project_root.to_path_buf(),
            storage_root: Some(h.worker.state.services.runtime.session_root().to_path_buf()),
            resume: None,
            selection: RecordedSelection::default(),
        })
        .unwrap()
        .generation;
    assert_ne!(replacement, lease.generation);
    h.worker
        .inner
        .project_session_response(&key.session, lease.generation, *response);
    let receipt = queue_receipt(&stop);
    assert_eq!(
        receipt.clear.unwrap().steering,
        vec!["", "  \t\n", "後で 🦀", "end"]
    );
    assert_eq!(
        receipt.abort.unwrap().unwrap_err().code,
        ErrorCode::StaleGeneration
    );
    assert_eq!(h.command_count("abort"), 0);
    assert_eq!(
        runtime.lock().unwrap().running.get(&key.session),
        Some(&replacement)
    );
}

#[test]
fn queue_control_preexecution_cancel_foreign_lease_and_inverse_mixed_operation_have_no_effect() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "queue-admission");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let cancelled = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    assert_eq!(
        h.backend.cancel(cancelled.id()).unwrap(),
        Cancellation::CancelledBeforeExecution
    );
    h.worker.inner.run_once();
    assert!(
        matches!(cancelled.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Cancelled)
    );
    let mut foreign = lease.clone();
    foreign.service = super::super::allocate_service_id(lease.service.backend.clone());
    let refused = h
        .backend
        .command(Command::StopWork { lease: foreign })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleService)
    );
    assert_eq!(h.command_count("clear_queue"), 0);
    let clear = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    let duplicate = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    let mixed = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(mixed.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    let issued = h.issued("clear_queue");
    h.reply(&key, lease.generation, &issued, true, Some(queue_text()));
    let first = queue_receipt(&clear);
    let second = queue_receipt(&duplicate);
    assert_eq!(second.operation, *clear.id());
    assert_eq!(second.request, *duplicate.id());
    assert_eq!(second.clear, first.clear);
    assert_eq!(
        first.recovery,
        octarium_api::QueueControlRecovery::ControlClear
    );
    assert_eq!(
        second.recovery,
        octarium_api::QueueControlRecovery::ControlClear
    );
    assert_eq!(second.abort, None);
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 0);
}

#[test]
fn queue_control_interleaved_command_query_admissions_have_distinct_original_ids() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "queue-identities");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let command = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    let query = h
        .backend
        .query(Query::RequestOutcome {
            request: command.id().clone(),
        })
        .unwrap();
    let duplicate = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    let query_two = h.backend.query(Query::Registry).unwrap();
    assert_ne!(command.id(), query.id());
    assert_ne!(command.id(), query_two.id());
    assert_ne!(duplicate.id(), query.id());
    assert_ne!(duplicate.id(), query_two.id());
    assert!(command.id().sequence < query.id().sequence);
    assert!(query.id().sequence < duplicate.id().sequence);
    assert!(duplicate.id().sequence < query_two.id().sequence);
    h.worker.inner.run_once();
    assert!(matches!(
        query.try_poll().unwrap(),
        RequestPoll::Ready(Ok(octarium_api::QueryResult::RequestOutcome(
            octarium_api::requests::RetainedOutcome::Pending(_)
        )))
    ));
    let clear = h.issued("clear_queue");
    h.reply(&key, lease.generation, &clear, true, Some(queue_text()));
    let expected = queue_receipt(&command);
    for _ in 0..4 {
        let octarium_api::requests::RetainedOutcome::Command(Ok(value)) =
            prompt_outcome(&mut h, command.id())
        else {
            panic!("original command survives query IDs");
        };
        let octarium_api::CommandResult::QueueControlled(receipt) = *value else {
            panic!("queue result");
        };
        assert_eq!(receipt, expected);
    }
    assert_eq!(queue_receipt(&duplicate).operation, *command.id());
}

#[test]
fn queue_control_tolerant_clear_payloads_are_terminal_typed_lists() {
    for data in [
        None,
        Some(serde_json::Value::Null),
        Some(serde_json::json!(false)),
        Some(serde_json::json!([])),
        Some(serde_json::json!({"steering":42,"followUp":null})),
        Some(queue_text()),
    ] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "tolerant-queue");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let clear = h
            .backend
            .command(Command::ClearQueue {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let issued = h.issued("clear_queue");
        h.reply(&key, lease.generation, &issued, true, data.clone());
        let receipt = queue_receipt(&clear);
        assert_eq!(receipt.abort, None);
        let text = receipt.clear.unwrap();
        if data == Some(queue_text()) {
            assert_eq!(text.steering, vec!["", "  \t\n", "後で 🦀", "end"]);
            assert_eq!(text.follow_up, vec!["é\n", ""]);
        } else {
            assert_eq!(text, octarium_api::QueuedText::default());
        }
        assert_eq!(h.command_count("abort"), 0);
    }
}

#[test]
fn queue_control_exit_poison_and_close_end_owned_phases_without_replay() {
    for failure in ["exit", "poison", "close"] {
        for acknowledged_clear in [false, true] {
            let mut h = harness();
            let key = open_and_attach(&mut h, "queue-lifecycle-failure");
            let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
            let stop = h
                .backend
                .command(Command::StopWork {
                    lease: lease.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            let clear = h.issued("clear_queue");
            if acknowledged_clear {
                h.reply(&key, lease.generation, &clear, true, Some(queue_text()));
            }
            let runtime = h.worker.state.services.runtime.test_runtime();
            match failure {
                "exit" => {
                    h.trace.lock().unwrap().events.push(RuntimeEvent {
                        observation: octarium_agent_protocol::AgentObservation::synthetic(),
                        session_id: key.session.clone(),
                        generation: lease.generation,
                        kind: crate::pi::process::RuntimeEventKind::Exited { code: Some(1) },
                    });
                    h.drain_runtime();
                }
                "close" => {
                    h.worker
                        .state
                        .services
                        .runtime
                        .close_session(&key.session, Some(lease.generation));
                    h.worker
                        .inner
                        .advance_queue_controls(std::time::Instant::now());
                }
                _ => {
                    let cloned = Arc::clone(&runtime);
                    assert!(
                        std::thread::spawn(move || {
                            let _guard = cloned.lock().unwrap();
                            panic!("fixture queue poison");
                        })
                        .join()
                        .is_err()
                    );
                    h.worker
                        .inner
                        .advance_queue_controls(std::time::Instant::now());
                }
            }
            let receipt = queue_receipt(&stop);
            let expected = match failure {
                "exit" => ErrorCode::StaleGeneration,
                "close" => ErrorCode::Stopping,
                _ => ErrorCode::WorkerFailed,
            };
            if acknowledged_clear {
                assert!(receipt.clear.is_ok());
                assert_eq!(
                    receipt.abort.as_ref().unwrap().as_ref().unwrap_err().code,
                    expected
                );
            } else {
                assert_eq!(receipt.clear.as_ref().unwrap_err().code, expected);
                assert_eq!(receipt.abort, None);
            }
            assert_eq!(h.command_count("abort"), usize::from(acknowledged_clear));
            assert_eq!(queue_receipt(&stop), receipt);
        }
    }
}

#[test]
fn queue_control_matching_clear_success_or_rejection_precedes_one_acknowledged_abort() {
    for success in [true, false] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "ordered-stop");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let stop = h
            .backend
            .command(Command::StopWork {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let clear = h.issued("clear_queue");
        assert_eq!(h.command_count("abort"), 0);
        h.reply(&key, lease.generation, &clear, success, Some(queue_text()));
        assert_eq!(h.command_count("abort"), 1);
        assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
        h.reply(
            &key,
            lease.generation,
            &clear,
            true,
            Some(serde_json::json!({"steering":["duplicate"]})),
        );
        assert_eq!(h.command_count("abort"), 1);
        let abort = h.issued("abort");
        h.reply(&key, lease.generation, &abort, true, None);
        let receipt = queue_receipt(&stop);
        assert_eq!(receipt.lease, lease);
        assert_eq!(receipt.operation, *stop.id());
        assert_eq!(receipt.request, *stop.id());
        assert_eq!(receipt.kind, octarium_api::QueueControlKind::StopWork);
        assert_eq!(
            receipt.recovery,
            octarium_api::QueueControlRecovery::ControlClear
        );
        assert_eq!(receipt.abort, Some(Ok(())));
        if success {
            assert_eq!(
                receipt.clear.unwrap(),
                octarium_api::QueuedText {
                    steering: vec!["".into(), "  \t\n".into(), "後で 🦀".into(), "end".into()],
                    follow_up: vec!["é\n".into(), "".into()],
                    ..Default::default()
                }
            );
        } else {
            assert_eq!(receipt.clear.unwrap_err().code, ErrorCode::Rejected);
        }
        let frozen = queue_receipt(&stop);
        h.reply(&key, lease.generation, &abort, false, None);
        assert_eq!(queue_receipt(&stop), frozen);
        assert_eq!(h.command_count("abort"), 1);
        assert_eq!(h.worker.attached_generation(&key), Some(lease.generation));
    }
}

#[test]
fn queue_control_phase_delivery_and_acknowledgement_errors_preserve_clear_text() {
    for delivery_failure in [true, false] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "failed-abort");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let stop = h
            .backend
            .command(Command::StopWork {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let clear = h.issued("clear_queue");
        if delivery_failure {
            h.worker
                .state
                .services
                .runtime
                .test_runtime()
                .lock()
                .unwrap()
                .send_error = Some(RuntimeCommandError::Backpressure {
                session_id: key.session.clone(),
                capacity: 1,
            });
        }
        h.reply(&key, lease.generation, &clear, true, Some(queue_text()));
        if !delivery_failure {
            assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
            let abort = h.issued("abort");
            h.reply(&key, lease.generation, &abort, false, None);
        }
        let receipt = queue_receipt(&stop);
        assert_eq!(
            receipt.clear.as_ref().unwrap().steering,
            vec!["", "  \t\n", "後で 🦀", "end"]
        );
        assert_eq!(
            receipt.abort.unwrap().unwrap_err().code,
            if delivery_failure {
                ErrorCode::Backpressure
            } else {
                ErrorCode::Rejected
            }
        );
        assert_eq!(h.command_count("abort"), usize::from(!delivery_failure));
        assert_eq!(h.worker.attached_generation(&key), Some(lease.generation));
        assert!(
            matches!(prompt_outcome(&mut h, stop.id()), octarium_api::requests::RetainedOutcome::Command(Ok(value)) if matches!(*value, octarium_api::CommandResult::QueueControlled(_)))
        );
    }
}

#[test]
fn queue_control_clear_delivery_refusal_has_no_accepted_effect_or_compound_success() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "clear-refusal");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .send_error = Some(RuntimeCommandError::Disconnected {
        session_id: key.session.clone(),
    });
    let clear = h.backend.command(Command::ClearQueue { lease }).unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(clear.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::NotRunning)
    );
    assert_eq!(h.command_count("clear_queue"), 0);
    assert_eq!(h.command_count("abort"), 0);
    assert!(h.worker.state.queue.queue_controls.is_empty());
}

#[test]
fn queue_control_clear_rejection_is_retained_without_abort() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "rejected-clear");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let clear = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let issued = h.issued("clear_queue");
    h.reply(&key, lease.generation, &issued, false, None);
    let receipt = queue_receipt(&clear);
    assert_eq!(receipt.clear.unwrap_err().code, ErrorCode::Rejected);
    assert_eq!(receipt.abort, None);
    assert_eq!(receipt.kind, octarium_api::QueueControlKind::ClearQueue);
    assert_eq!(h.command_count("abort"), 0);
}

#[test]
fn queue_control_foreign_unknown_wrong_kind_and_stale_generation_cannot_authorize_abort() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "correlated-stop");
    let other = open_and_attach(&mut h, "foreign-stop");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let foreign_generation = h.worker.attached_generation(&other).unwrap();
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let clear = h.issued("clear_queue");
    h.reply(
        &key,
        lease.generation,
        "unknown-request",
        true,
        Some(queue_text()),
    );
    h.reply(&other, foreign_generation, &clear, true, Some(queue_text()));
    h.reply(&key, foreign_generation, &clear, true, Some(queue_text()));
    h.trace.lock().unwrap().events.push(RuntimeEvent { observation: octarium_agent_protocol::AgentObservation::synthetic(),
session_id: key.session.clone(), generation: lease.generation, kind: crate::pi::process::RuntimeEventKind::Record(crate::pi::protocol::decode_record(serde_json::json!({"type":"response","id":clear,"command":"abort","success":true,"data":queue_text()}))) });
    h.drain_runtime();
    assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("abort"), 0);
    h.reply(&key, lease.generation, &clear, true, Some(queue_text()));
    assert_eq!(h.command_count("abort"), 1);
    let abort = h.issued("abort");
    h.reply(&key, lease.generation, &abort, true, None);
    assert!(queue_receipt(&stop).clear.is_ok());
}

#[test]
fn queue_control_actual_replacement_is_untouched_and_late_clear_cannot_abort() {
    for attach in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "replaced-queue");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let stop = h
            .backend
            .command(Command::StopWork {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let clear = h.issued("clear_queue");
        let runtime = h.worker.state.services.runtime.test_runtime();
        let replacement = runtime
            .lock()
            .unwrap()
            .start(octarium_agent_protocol::AgentLaunchRequest {
                fresh_membership_epoch: None,
                session: key.session.clone(),
                workspace: h.project_root.to_path_buf(),
                storage_root: Some(h.worker.state.services.runtime.session_root().to_path_buf()),
                resume: None,
                selection: RecordedSelection::default(),
            })
            .unwrap()
            .generation;
        assert_ne!(replacement, lease.generation);
        if attach {
            h.worker
                .state
                .services
                .runtime
                .attach_started_runtime(&key.session, replacement)
                .unwrap();
        }
        h.reply(&key, lease.generation, &clear, true, Some(queue_text()));
        let frozen = queue_receipt(&stop);
        assert_eq!(
            frozen.clear.as_ref().unwrap_err().code,
            ErrorCode::StaleGeneration
        );
        assert_eq!(frozen.abort, None);
        h.reply(&key, replacement, &clear, true, Some(queue_text()));
        assert_eq!(queue_receipt(&stop), frozen);
        assert_eq!(
            runtime.lock().unwrap().running.get(&key.session),
            Some(&replacement)
        );
        assert_eq!(h.command_count("abort"), 0);
        assert_eq!(runtime.lock().unwrap().stop_calls.len(), 0);
    }
}

#[test]
fn queue_control_one_deadline_survives_duplicates_silence_and_late_replies_in_both_phases() {
    for acknowledged_clear in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "queue-deadline");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let stop = h
            .backend
            .command(Command::StopWork {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
        let duplicate = h
            .backend
            .command(Command::StopWork {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert_eq!(
            h.worker.state.queue.queue_controls[&key.session].deadline,
            deadline
        );
        let clear = h.issued("clear_queue");
        if acknowledged_clear {
            h.reply(&key, lease.generation, &clear, true, Some(queue_text()));
        }
        assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
        h.worker
            .inner
            .advance_queue_controls(deadline + Duration::from_millis(1));
        let frozen = queue_receipt(&stop);
        if acknowledged_clear {
            assert!(frozen.clear.is_ok());
            assert_eq!(
                frozen.abort.as_ref().unwrap().as_ref().unwrap_err().code,
                ErrorCode::DeadlineExceeded
            );
            let abort = h.issued("abort");
            h.reply(&key, lease.generation, &abort, true, None);
        } else {
            assert_eq!(
                frozen.clear.as_ref().unwrap_err().code,
                ErrorCode::DeadlineExceeded
            );
            assert_eq!(frozen.abort, None);
        }
        h.reply(&key, lease.generation, &clear, true, Some(queue_text()));
        assert_eq!(queue_receipt(&stop), frozen);
        let duplicate_receipt = queue_receipt(&duplicate);
        assert_eq!(duplicate_receipt.operation, frozen.operation);
        assert_eq!(duplicate_receipt.request, *duplicate.id());
        assert_eq!(duplicate_receipt.clear, frozen.clear);
        assert_eq!(duplicate_receipt.abort, frozen.abort);
        assert_eq!(h.command_count("clear_queue"), 1);
        assert_eq!(h.command_count("abort"), usize::from(acknowledged_clear));
        assert_eq!(h.worker.attached_generation(&key), Some(lease.generation));
    }
}

#[test]
fn queue_control_observer_drop_cancel_coalescing_and_repeated_queries_keep_original_identity() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "queue-observers");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let first = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    let operation = first.id().clone();
    h.worker.inner.run_once();
    assert_eq!(h.backend.cancel(&operation).unwrap(), Cancellation::TooLate);
    drop(first);
    let observer = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    let mixed = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(mixed.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    assert!(matches!(
        prompt_outcome(&mut h, &operation),
        octarium_api::requests::RetainedOutcome::Pending(_)
    ));
    let clear = h.issued("clear_queue");
    h.reply(&key, lease.generation, &clear, true, Some(queue_text()));
    let abort = h.issued("abort");
    h.reply(&key, lease.generation, &abort, true, None);
    let receipt = queue_receipt(&observer);
    assert_eq!(receipt.operation, operation);
    assert_eq!(receipt.request, *observer.id());
    assert_ne!(receipt.operation, receipt.request);
    for _ in 0..3 {
        let octarium_api::requests::RetainedOutcome::Command(Ok(value)) =
            prompt_outcome(&mut h, &operation)
        else {
            panic!("original retained outcome");
        };
        let octarium_api::CommandResult::QueueControlled(original) = *value else {
            panic!("typed original outcome");
        };
        assert_eq!(original.request, operation);
        assert_eq!(original.operation, operation);
        assert_eq!(original.clear, receipt.clear);
        assert_eq!(original.abort, receipt.abort);
    }
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 1);
}

#[test]
fn queue_control_blocks_competing_session_mutations_preparations_release_and_idle() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "queue-exclusive");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    for command in [
        Command::Prompt {
            session: key.clone(),
            text: "new work".into(),
            mode: octarium_api::commands::PromptMode::Prompt,
        },
        Command::Settings {
            session: key.clone(),
            intent: octarium_api::commands::SettingsIntent::Refresh,
        },
        rename_command(&h, &key, "new".into()),
        Command::PrepareSessionClose {
            session: key.clone(),
        },
        Command::PrepareWorkspaceRelease {
            workspace: h.workspace.clone(),
        },
        Command::ReleaseSession {
            lease: lease.clone(),
        },
    ] {
        let refused = h.backend.command(command).unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
        );
    }
    assert!(
        h.worker
            .state
            .services
            .runtime
            .tick_idle(std::time::Instant::now(), Duration::ZERO)
            .is_empty()
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .tick_idle(
                std::time::Instant::now() + Duration::from_secs(60),
                Duration::ZERO
            )
            .is_empty()
    );
    assert!(h.worker.state.sessions.prompts.is_empty());
    assert!(h.worker.state.lifecycle.session_closes.is_empty());
    assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
    assert_eq!(h.command_count("abort"), 0);
    assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
    let clear = h.issued("clear_queue");
    h.reply(&key, lease.generation, &clear, true, Some(queue_text()));
    let abort = h.issued("abort");
    h.reply(&key, lease.generation, &abort, true, None);
    let new_prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "explicit later work".into(),
            mode: octarium_api::commands::PromptMode::Prompt,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        new_prompt.try_poll().unwrap(),
        RequestPoll::Ready(Ok(octarium_api::CommandResult::Delivered(_)))
    ));
    assert_eq!(h.command_count("abort"), 1);
}

#[test]
fn queue_control_refuses_preexisting_close_settings_and_unsent_prompt_ownership() {
    for owner in ["close", "settings", "prompt"] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "owned-queue");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        match owner {
            "close" => {
                let prepared = h
                    .backend
                    .command(Command::PrepareSessionClose {
                        session: key.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                assert!(matches!(
                    prepared.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(_))
                ));
            }
            "settings" => {
                h.thinking_setter(&key);
            }
            _ => {
                h.worker.state.services.runtime.hold_prompt(
                    &key.session,
                    "held".into(),
                    false,
                    octarium_domain::session::presentation::ComposerMode::Steer,
                );
            }
        }
        let stop = h.backend.command(Command::StopWork { lease }).unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(stop.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
        );
        assert_eq!(h.command_count("clear_queue"), 0);
        assert_eq!(h.command_count("abort"), 0);
    }
}

#[test]
fn queue_control_observer_capacity_preserves_pending_work_and_bounds_terminal_retention() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "queue-capacity");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let first = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    for _ in 1..super::super::OUTCOME_CAPACITY {
        let observer = h
            .backend
            .command(Command::ClearQueue {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(observer.try_poll().unwrap(), RequestPoll::Pending));
    }
    let refused = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    assert!(matches!(
        prompt_outcome(&mut h, first.id()),
        octarium_api::requests::RetainedOutcome::Pending(_)
    ));
    let clear = h.issued("clear_queue");
    h.reply(&key, lease.generation, &clear, true, Some(queue_text()));
    assert!(queue_receipt(&first).clear.is_ok());
    assert!(h.worker.state.queue.queue_controls.is_empty());
    for _ in 0..super::super::OUTCOME_CAPACITY {
        let query = h.backend.query(Query::Registry).unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            query.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
    }
    assert!(matches!(
        prompt_outcome(&mut h, first.id()),
        octarium_api::requests::RetainedOutcome::Expired
    ));
    assert!(queue_receipt(&first).clear.is_ok());
    assert_eq!(h.command_count("clear_queue"), 1);
}

#[test]
fn queue_control_red_stop_waits_for_clear_before_abort() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "held-queue-stop");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let stop = h.backend.command(Command::StopWork { lease }).unwrap();
    h.worker.inner.run_once();
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(
        h.command_count("abort"),
        0,
        "held clear cannot authorize abort"
    );
    assert!(matches!(stop.try_poll().unwrap(), RequestPoll::Pending));
}

#[test]
fn queue_control_red_clear_keeps_original_completion_pending() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "held-queue-clear");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let clear = h.backend.command(Command::ClearQueue { lease }).unwrap();
    h.worker.inner.run_once();
    assert_eq!(h.command_count("clear_queue"), 1);
    assert!(matches!(clear.try_poll().unwrap(), RequestPoll::Pending));
    assert!(matches!(
        prompt_outcome(&mut h, clear.id()),
        octarium_api::requests::RetainedOutcome::Pending(_)
    ));
}
