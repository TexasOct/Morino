//! Reader refresh, withdrawal and retained child history.

use std::{
    fs::{File, OpenOptions},
    time::Duration,
};

use morino_agent_protocol::AgentObservation;
use morino_api::CommandResult;
use morino_domain::{
    ConversationState, HistoryApplyMode, TimelineItem,
    session::subagents::{
        SubagentInspectionRequest,
        observation::{ObservationEvent, ObservationInspectRequest, ObservationInspection},
    },
};
use morino_pi::{self as pi, process::RuntimeEventKind, protocol::PiEvent};
use serde_json::{Value, json};

use super::*;

#[test]
fn refresh_transfer_preserves_full_history_after_old_cancel() {
    {
        for failure in ["missing", "foreign", "partial"] {
            let mut h = harness();
            let key = open_and_attach(&mut h, "refresh-transfer");
            seed(&mut h, &key);
            let target = seed_observation(&mut h, &key, "epoch");
            let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
            let path = h._dir.path().join("child.jsonl");
            let mut text = format!(
                "{}\n",
                json!({"type":"session","version":3,"id":"child","cwd":h.project_root})
            );
            for n in 0..300usize {
                text += &format!(
                    "{}\n",
                    json!({"type":"message","id":format!("m{n}"),"parentId":n.checked_sub(1).map(|p|format!("m{p}")),"message":{"role":"user","content":format!("record {n}")}})
                );
            }
            std::fs::write(&path, text).unwrap();
            let mut old_id = String::new();
            for refresh in [false, true] {
                let q = ObservationInspectRequest {
                    request_id: pi::protocol::subagents::new_request_id().unwrap(),
                    target: target.clone(),
                    limit: 100,
                };
                let command = Command::InspectSubagentObservation {
                    lease: lease.clone(),
                    request: q.clone(),
                };
                let request = SubagentInspectionRequest::Observation(q);
                let dispatch = h.backend.command(command).unwrap();
                h.worker.run_once();
                let receipt = h.issued("get_commands");
                let name = "morino-subagents-inspect";
                h.trace.lock().unwrap().events.push(RuntimeEvent { observation: AgentObservation::synthetic(),
session_id: key.session.clone(), generation: lease.generation, kind: RuntimeEventKind::Record(pi::protocol::decode_record(json!({"type":"response","id":receipt,"command":"get_commands","success":true,"data":{"commands":[{"name":name,"source":"extension"}]}}))) });
                h.drain_runtime();
                assert!(matches!(
                    dispatch.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(_))
                ));
                if refresh {
                    let cancel = h
                        .backend
                        .command(Command::CancelSubagentInspection {
                            lease: lease.clone(),
                            request_id: old_id.clone(),
                        })
                        .unwrap();
                    h.worker.run_once();
                    assert!(matches!(
                        cancel.try_poll().unwrap(),
                        RequestPoll::Ready(Ok(_))
                    ));
                    match failure { "missing" => std::fs::remove_file(&path).unwrap(), "foreign" => std::fs::write(&path, "{\"type\":\"session\",\"version\":3,\"id\":\"foreign\",\"cwd\":\"/\"}\n").unwrap(), _ => std::fs::write(&path, format!("{}\n{{\"type\":",json!({"type":"session","version":3,"id":"child","cwd":h.project_root}))).unwrap() }
                }
                let history = json!({"version":1,"sessionId":"child","sessionFile":path,"entries":[],"leafId":null,"truncated":{"earlier":true,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}});
                let (widget, prefix, reply) = (
                    "morino-subagents-inspect",
                    "MORINO_SUBAGENTS_INSPECT_JSON:",
                    json!({"kind":"morino.subagents.inspect-reply","version":1,"requestId":request.request_id(),"target":target,"revision":1,"messages":[],"history":history,"fields":{"task":"absent","transcript":"available","output":"absent"},"truncated":{"task":false,"messages":0,"transcript":false,"finalOutput":false}}),
                );
                h.trace.lock().unwrap().events.push(RuntimeEvent { observation: AgentObservation::synthetic(),
session_id: key.session.clone(), generation: lease.generation, kind: RuntimeEventKind::Record(pi::protocol::decode_record(json!({"type":"extension_ui_request","method":"setWidget","widgetKey":widget,"widgetLines":[format!("{prefix}{reply}")]}))) });
                h.drain_runtime();
                if refresh {
                    let c = h.worker.state.sessions.sessions[&key.session].conversation();
                    let batch = &c.subagent_observation.inspections.back().unwrap().history;
                    assert_eq!(
                        batch.as_ref().unwrap().entries.len(),
                        300,
                        "bounded replacement must immediately inherit the disposed reader's full evidence"
                    );
                }
                let jobs: Vec<_> = h.jobs.lock().unwrap().drain(..).collect();
                for job in jobs {
                    job();
                }
                h.drain_runtime();
                let c = h.worker.state.sessions.sessions[&key.session].conversation();
                let batch = &c.subagent_observation.inspections.back().unwrap().history;
                assert_eq!(batch.as_ref().unwrap().entries.len(), 300, "{failure}");
                old_id = request.request_id().to_owned();
            }
        }
    }
}

#[test]
fn reader_withdrawal_keeps_cached_history_rejects_late_and_preserves_second_reader() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "reader-withdrawal");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let target = seed_observation(&mut h, &key, "epoch");
    let mut requests = Vec::new();
    for _ in 0..2 {
        let request =
            pi::protocol::subagents::observation::new_inspection_request(target.clone(), 100)
                .unwrap();
        let handle = h
            .backend
            .command(Command::InspectSubagentObservation {
                lease: lease.clone(),
                request: request.clone(),
            })
            .unwrap();
        h.worker.run_once();
        let receipt = h.issued("get_commands");
        h.trace.lock().unwrap().events.push(RuntimeEvent { observation: AgentObservation::synthetic(),
session_id: key.session.clone(), generation: lease.generation,
            kind: RuntimeEventKind::Record(pi::protocol::decode_record(serde_json::json!({"type":"response","id":receipt,"command":"get_commands","success":true,"data":{"commands":[{"name":"morino-subagents-inspect","source":"extension"}]}}))) });
        h.drain_runtime();
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::ObservationInspectionDispatched { .. }))
        ));
        requests.push(request);
    }
    let send = |h: &mut Harness, index: usize, text: &str| {
        let raw = serde_json::json!({"type":"extension_ui_request","method":"setWidget","widgetKey":"morino-subagents-inspect","widgetLines":[format!("MORINO_SUBAGENTS_INSPECT_JSON:{}",serde_json::json!({"kind":"morino.subagents.inspect-reply","version":1,"requestId":requests[index].request_id,"target":requests[index].target,"revision":1,"fields":{"task":"absent","transcript":"available","output":"absent"},"truncated":{"task":false,"messages":0,"transcript":false,"finalOutput":false},"messages":[{"role":"assistant","kind":"text","text":text}]}))]});
        h.trace.lock().unwrap().events.push(RuntimeEvent {
            observation: AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation: lease.generation,
            kind: RuntimeEventKind::Record(pi::protocol::decode_record(raw)),
        });
        h.drain_runtime();
    };
    send(&mut h, 0, "good cached");
    let cancel = h
        .backend
        .command(Command::CancelSubagentInspection {
            lease: lease.clone(),
            request_id: requests[0].request_id.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        cancel.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    send(&mut h, 0, "late overwrite");
    send(&mut h, 1, "second reader");
    let c = h.worker.state.sessions.sessions[&key.session].conversation();
    assert_eq!(c.subagent_observation.inspections.len(), 2);
    assert_eq!(
        c.subagent_observation.inspections[0].reply.messages[0].text,
        "good cached"
    );
    assert_eq!(
        c.subagent_observation.inspections[1].reply.messages[0].text,
        "second reader"
    );
}

#[test]
fn observed_failed_attempt_does_not_follow_resumed_session_and_final_leaf_can_arrive_late() {
    use std::io::Write;

    let mut h = harness();
    let key = open_and_attach(&mut h, "attempt-history");
    let target = seed_observation(&mut h, &key, "epoch");
    let mut resumed_target = target.clone();
    resumed_target.identity.run_id = "resumed exact run".into();
    {
        let snapshot = h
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
            .unwrap();
        let mut resumed = snapshot.roots[0].clone();
        resumed.identity = resumed_target.identity.clone();
        snapshot.roots.push(resumed);
    }
    let path = h._dir.path().join("shared-attempts.jsonl");
    let mut file = File::create(&path).unwrap();
    writeln!(
        file,
        "{}",
        serde_json::json!({"type":"session","version":3,"id":"child","cwd":h.project_root})
    )
    .unwrap();
    let record = |id: &str, parent: Option<&str>| serde_json::json!({"type":"message","id":id,"parentId":parent,"message":{"role":"assistant","content":id}});
    writeln!(file, "{}", record("start-A", None)).unwrap();
    let raw = serde_json::json!({"kind":"morino.subagents.inspect-reply","version":1,"requestId":"original","target":target,"revision":1,
        "status":"failed","executionError":"Subagent timed out after 1800000ms.",
        "fields":{"task":"absent","transcript":"available","output":"absent"},
        "truncated":{"task":false,"messages":0,"transcript":false,"finalOutput":false},
        "history":{"version":1,"sessionId":"child","sessionFile":path,"entries":[],"leafId":null,"executionLeafId":"final-A",
            "truncated":{"earlier":true,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}}});
    let inspection = ObservationInspection {
        history: None,
        source: raw.to_string(),
        reply: serde_json::from_value(raw).unwrap(),
    };
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .apply(PiEvent::Subagents(SubagentEvent::Observation(
            ObservationEvent::Inspection(Some(Box::new(inspection))),
        )));
    register_seeded_readers(&mut h, &key);
    let refresh = |h: &mut Harness| {
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let request_id = h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .subagent_observation
            .inspections
            .back()
            .unwrap()
            .reply
            .request_id
            .clone();
        h.worker.withdraw_child_reader(&lease, &request_id);
        let inspection = h
            .worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .unwrap()
            .conversation_mut()
            .subagent_observation
            .inspections
            .back_mut()
            .unwrap();
        inspection.reply.request_id.push_str("_refresh");
        let mut source: Value = serde_json::from_str(&inspection.source).unwrap();
        source["requestId"] = serde_json::json!(inspection.reply.request_id);
        inspection.source = source.to_string();
        let request = SubagentInspectionRequest::Observation(ObservationInspectRequest {
            request_id: inspection.reply.request_id.clone(),
            target: target.clone(),
            limit: 100,
        });
        h.worker.register_child_reader(&lease, &request).unwrap();
    };
    let reconcile = |h: &mut Harness| {
        let mut changed = Vec::new();
        h.worker.tick_child_history(&mut changed);
        loop {
            let job = h.jobs.lock().unwrap().pop_front();
            if let Some(job) = job {
                job();
            } else {
                break;
            }
        }
        h.worker.tick_child_history(&mut changed);
    };
    reconcile(&mut h);
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .subagent_observation
            .inspections
            .back()
            .unwrap()
            .history
            .is_none(),
        "missing final leaf is not a partial success"
    );
    writeln!(file, "{}", record("final-A", Some("start-A"))).unwrap();
    // A fresh correlated reader retries immediately; the native watcher remains
    // independently covered by append/watch tests.
    refresh(&mut h);
    reconcile(&mut h);
    let good = h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .subagent_observation
        .inspections
        .back()
        .unwrap()
        .history
        .clone()
        .unwrap();
    assert_eq!(good.leaf_id.as_deref(), Some("final-A"));
    writeln!(file, "{}", record("resume-B", Some("final-A"))).unwrap();
    refresh(&mut h);
    reconcile(&mut h);
    let original = h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .subagent_observation
        .inspections
        .back()
        .unwrap();
    assert_eq!(original.history.as_ref(), Some(&good));
    assert_eq!(
        original.reply.status,
        Some(morino_domain::session::subagents::SubagentState::Failed)
    );
    assert!(
        original
            .reply
            .execution_error
            .as_ref()
            .unwrap()
            .contains("1800000ms")
    );
    // Both exact targets can observe the same physical file concurrently.
    // Equal labels and a shared session do not join their attempt boundaries.
    let mut resumed_raw: Value = serde_json::from_str(&original.source).unwrap();
    resumed_raw["requestId"] = serde_json::json!("resumed");
    resumed_raw["target"] = serde_json::json!(resumed_target);
    resumed_raw["status"] =
        serde_json::json!(morino_domain::session::subagents::SubagentState::Complete);
    resumed_raw["executionError"] = Value::Null;
    resumed_raw["history"]["executionLeafId"] = serde_json::json!("resume-B");
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .subagent_observation
        .inspections
        .push_front(ObservationInspection {
            history: None,
            source: resumed_raw.to_string(),
            reply: serde_json::from_value(resumed_raw).unwrap(),
        });
    register_seeded_readers(&mut h, &key);
    reconcile(&mut h);
    let inspections = &h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .subagent_observation
        .inspections;
    let resumed = inspections.front().unwrap();
    assert_eq!(resumed.reply.target, resumed_target);
    assert_eq!(
        resumed.history.as_ref().unwrap().leaf_id.as_deref(),
        Some("resume-B")
    );
    assert_eq!(resumed.history.as_ref().unwrap().entries.len(), 3);
    assert_eq!(inspections.back().unwrap().history.as_ref(), Some(&good));
    // Withdraw/replacement may reuse last-good only for the exact boundary.
    // A replacement requesting the later attempt must not inherit A while its
    // own declared final commit is still missing.
    {
        let inspection = h
            .worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .unwrap()
            .conversation_mut()
            .subagent_observation
            .inspections
            .back_mut()
            .unwrap();
        inspection.history = None;
        inspection.reply.history.as_mut().unwrap().execution_leaf_id = Some("final-B".into());
        let mut raw: Value = serde_json::from_str(&inspection.source).unwrap();
        raw["history"]["executionLeafId"] = serde_json::json!("final-B");
        inspection.source = raw.to_string();
    }
    refresh(&mut h);
    reconcile(&mut h);
    let waiting = h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .subagent_observation
        .inspections
        .back()
        .unwrap();
    assert!(
        waiting.history.is_none(),
        "different boundary cannot inherit A's retained batch"
    );
    assert!(
        waiting
            .reply
            .history
            .as_ref()
            .unwrap()
            .error
            .as_ref()
            .unwrap()
            .contains("Missing Pi session ancestor")
    );
    writeln!(file, "{}", record("final-B", Some("resume-B"))).unwrap();
    refresh(&mut h);
    reconcile(&mut h);
    let resumed = h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .subagent_observation
        .inspections
        .back()
        .unwrap()
        .history
        .as_ref()
        .unwrap();
    assert_eq!(resumed.leaf_id.as_deref(), Some("final-B"));
    assert_eq!(resumed.entries.len(), 4);
    assert_eq!(good.entries.len(), 2, "A's frozen capture remains isolated");
}

#[test]
fn full_history_refresh_retains_success_and_rejects_foreign_identity() {
    use std::io::Write;

    let mut h = harness();
    let key = open_and_attach(&mut h, "full-child-history");
    seed(&mut h, &key);
    let target = seed_observation(&mut h, &key, "epoch");
    let path = h._dir.path().join("exact-child.jsonl");
    let mut file = File::create(&path).unwrap();
    writeln!(
        file,
        "{}",
        serde_json::json!({"type":"session","version":3,"id":"exact-child","cwd":h.project_root})
    )
    .unwrap();
    for n in 0..300usize {
        writeln!(file,"{}",serde_json::json!({"type":"message","id":format!("m{n}"),"parentId":n.checked_sub(1).map(|p|format!("m{p}")),"message":{"role":"user","content":"x".repeat(2048)}})).unwrap();
    }
    let source = serde_json::json!({"kind":"morino.subagents.inspect-reply","version":1,"requestId":"original","target":target,"revision":1,"fields":{"task":"absent","transcript":"available","output":"absent"},"truncated":{"task":false,"messages":0,"transcript":false,"finalOutput":false},"messages":[],"history":{"version":1,"sessionId":"exact-child","sessionFile":path,"entries":[],"leafId":null,"truncated":{"earlier":true,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}}});
    let inspection = ObservationInspection {
        reply: serde_json::from_value(source.clone()).unwrap(),
        source: source.to_string(),
        history: None,
    };
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .subagent_observation
        .inspections
        .push_back(inspection);
    register_seeded_readers(&mut h, &key);
    let mut changed = Vec::new();
    h.worker.tick_child_history(&mut changed);
    loop {
        let job = h.jobs.lock().unwrap().pop_front();
        match job {
            Some(job) => job(),
            None => break,
        }
    }
    h.worker.tick_child_history(&mut changed);
    let current = &h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .subagent_observation
        .inspections
        .back()
        .unwrap()
        .history;
    assert_eq!(current.as_ref().unwrap().entries.len(), 300);
    let good = current.clone();
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let request =
        pi::protocol::subagents::observation::new_inspection_request(target.clone(), 100).unwrap();
    let request = SubagentInspectionRequest::Observation(request);
    let mut foreign = lease.clone();
    foreign.generation += 1;
    assert!(
        h.worker
            .validate_child_inspection(&foreign, &request)
            .is_err()
    );
    let mut foreign_target = target.clone();
    foreign_target.identity.run_id = "foreign-run".into();
    let foreign_request =
        pi::protocol::subagents::observation::new_inspection_request(foreign_target, 100).unwrap();
    assert!(
        h.worker
            .validate_child_inspection(
                &lease,
                &SubagentInspectionRequest::Observation(foreign_request)
            )
            .is_err()
    );
    // A new producer refresh must display the old full content while loading.
    let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
    let mut refresh = resource
        .conversation()
        .subagent_observation
        .inspections
        .back()
        .unwrap()
        .clone();
    refresh.reply.request_id = "refresh".into();
    refresh.source = refresh.source.replace("original", "refresh");
    refresh.history = None;
    resource
        .conversation_mut()
        .subagent_observation
        .inspections
        .push_back(refresh);
    register_seeded_readers(&mut h, &key);
    // Corrupt the header identity; failed read cannot replace successful evidence.
    std::fs::write(
        &path,
        "{\"type\":\"session\",\"version\":3,\"id\":\"foreign\",\"cwd\":\"/\"}\n",
    )
    .unwrap();
    h.worker.tick_child_history(&mut changed);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .subagent_observation
            .inspections
            .back()
            .unwrap()
            .history,
        good
    );
    loop {
        let job = h.jobs.lock().unwrap().pop_front();
        match job {
            Some(job) => job(),
            None => break,
        }
    }
    h.worker.tick_child_history(&mut changed);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .subagent_observation
            .inspections
            .back()
            .unwrap()
            .history,
        good
    );
}

#[test]
fn retained_child_histories_refresh_fairly_and_observed_epoch_rejects_late_reads() {
    use std::io::Write;

    let mut h = harness();
    let key = open_and_attach(&mut h, "interleaved-child-history");
    seed(&mut h, &key);
    let target = seed_observation(&mut h, &key, "epoch-a");
    let mut files = Vec::new();
    for index in 0..3 {
        let path = h._dir.path().join(format!("child-{index}.jsonl"));
        let mut file = File::create(&path).unwrap();
        writeln!(
            file,
            "{}",
            json!({"type":"session","version":3,"id":format!("child-{index}"),"cwd":h.project_root})
        )
        .unwrap();
        writeln!(file, "{}", json!({"type":"message","id":"m0","parentId":null,"message":{"role":"user","content":format!("child {index}")}})).unwrap();
        for n in 1..300usize {
            writeln!(
                file,
                "{}",
                json!({"type":"message","id":format!("m{n}"),"parentId":format!("m{}",n-1),
                "message":{"role":"user","content":"x".repeat(2048)}})
            )
            .unwrap();
        }
        assert!(file.metadata().unwrap().len() > 256 * 1024);
        let history = json!({"version":1,"sessionId":format!("child-{index}"),"sessionFile":path,"entries":[],"leafId":null,
            "truncated":{"earlier":true,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}});
        let conversation = h
            .worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .unwrap()
            .conversation_mut();
        let mut child_target = target.clone();
        child_target.identity.node_id = format!("child:{index}");
        let snapshot = conversation.subagent_observation.snapshot.as_mut().unwrap();
        let mut node = snapshot.roots[0].clone();
        node.identity = child_target.identity.clone();
        if index == 0 {
            snapshot.roots.clear();
        }
        snapshot.roots.push(node);
        let source = json!({"kind":"morino.subagents.inspect-reply","version":1,"requestId":format!("request-{index}"),
            "target":child_target,"revision":1,"messages":[],"history":history,
            "fields":{"task":"absent","transcript":"available","output":"absent"},
            "truncated":{"task":false,"messages":0,"transcript":true,"finalOutput":false}});
        conversation
            .subagent_observation
            .inspections
            .push_back(ObservationInspection {
                reply: serde_json::from_value(source.clone()).unwrap(),
                source: source.to_string(),
                history: None,
            });
        files.push(path);
    }
    register_seeded_readers(&mut h, &key);
    let mut changed = Vec::new();
    for revision in 0..3 {
        if revision > 0 {
            for (index, path) in files.iter().enumerate() {
                let mut file = OpenOptions::new().append(true).open(path).unwrap();
                writeln!(file, "{}", json!({"type":"message","id":format!("m{}",299+revision),"parentId":format!("m{}",298+revision),
                    "message":{"role":"user","content":format!("child {index} revision {revision}")}})).unwrap();
            }
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            h.worker.tick_child_history(&mut changed);
            if h.jobs.lock().unwrap().len() == 3 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "native history notifications timed out"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        // Finish the last child first, then interleave intake with the other workers.
        let mut jobs: Vec<_> = h.jobs.lock().unwrap().drain(..).collect();
        assert_eq!(jobs.len(), 3);
        while let Some(job) = jobs.pop() {
            job();
            h.worker.tick_child_history(&mut changed);
        }
        let conversation = h.worker.state.sessions.sessions[&key.session].conversation();
        let batches: Vec<_> = conversation
            .subagent_observation
            .inspections
            .iter()
            .map(|i| i.history.as_ref().unwrap())
            .collect();
        assert_eq!(batches.len(), 3);
        for (index, batch) in batches.iter().enumerate() {
            assert_eq!(batch.entries.len(), revision + 300);
            assert_eq!(
                batch.entries[0].meta.raw.value()["message"]["content"],
                format!("child {index}")
            );
        }
    }
    let mut final_file = OpenOptions::new().append(true).open(&files[2]).unwrap();
    writeln!(
        final_file,
        "{}",
        json!({"type":"message","id":"m302","parentId":"m301",
        "message":{"role":"user","content":"must not enter replacement epoch"}})
    )
    .unwrap();
    drop(final_file);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        h.worker.tick_child_history(&mut changed);
        if !h.jobs.lock().unwrap().is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "final native history notification timed out"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let jobs: Vec<_> = h.jobs.lock().unwrap().drain(..).collect();
    // Only the changed child needs a read; platforms may also emit an ambiguous
    // parent-directory event and reconcile its other explicitly registered paths.
    assert!((1..=3).contains(&jobs.len()));
    let stale = h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .subagent_observation
        .inspections[2]
        .clone();
    seed_observation(&mut h, &key, "epoch-b");
    // Even a retained old inspection cannot admit a result in a replacement epoch.
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .subagent_observation
        .inspections
        .push_back(stale.clone());
    for job in jobs {
        job();
    }
    h.worker.tick_child_history(&mut changed);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .subagent_observation
            .inspections[0],
        stale
    );
}

#[test]
fn exact_reference_hydrates_child_metadata_and_original_tool_messages() {
    use std::io::Write;

    let mut h = harness();
    let key = open_and_attach(&mut h, "original-child-schema");
    seed(&mut h, &key);
    let target = seed_observation(&mut h, &key, "epoch");
    let path = h._dir.path().join("original-child.jsonl");
    let mut file = File::create(&path).unwrap();
    let records = serde_json::json!([
        {"type":"session","version":3,"id":"real-child","cwd":h.project_root},
        {"type":"model_change","id":"model","parentId":null,"provider":"child-provider","modelId":"child-model"},
        {"type":"thinking_level_change","id":"thinking","parentId":"model","thinkingLevel":"xhigh"},
        {"type":"message","id":"task","parentId":"thinking","message":{"role":"user","content":"delegated task"}},
        {"type":"message","id":"call","parentId":"task","message":{"role":"assistant","provider":"child-provider","model":"child-model","content":[{"type":"toolCall","id":"actual-call","name":"read","arguments":{"path":"src/file.rs"}}],"usage":{"input":1200,"cacheRead":300,"cacheWrite":100,"output":20}}},
        {"type":"message","id":"result","parentId":"call","message":{"role":"toolResult","toolCallId":"actual-call","toolName":"read","content":[{"type":"text","text":"first block"},{"type":"text","text":"second block"}],"isError":false,"durationMs":1240,"details":{"original":true}}}
    ]);
    for record in records.as_array().unwrap() {
        writeln!(file, "{record}").unwrap();
    }
    drop(file);
    let source = serde_json::json!({"kind":"morino.subagents.inspect-reply","version":1,"requestId":"original-schema","target":target,"revision":1,"fields":{"task":"absent","transcript":"available","output":"absent"},"truncated":{"task":false,"messages":0,"transcript":false,"finalOutput":false},"messages":[],"history":{"version":1,"sessionId":"real-child","sessionFile":path,"taskEntryId":"task","entries":[],"truncated":{"earlier":true,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}}});
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .subagent_observation
        .inspections
        .push_back(ObservationInspection {
            reply: serde_json::from_value(source.clone()).unwrap(),
            source: source.to_string(),
            history: None,
        });
    register_seeded_readers(&mut h, &key);
    let mut changed = Vec::new();
    h.worker.tick_child_history(&mut changed);
    while let Some(job) = h.jobs.lock().unwrap().pop_front() {
        job();
    }
    h.worker.tick_child_history(&mut changed);
    let inspection = h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .subagent_observation
        .inspections
        .back()
        .unwrap();
    let batch = inspection
        .history
        .clone()
        .expect("native child history must be hydrated, not text-only fallback");
    assert_eq!(
        inspection
            .reply
            .history
            .as_ref()
            .unwrap()
            .task_entry_id
            .as_deref(),
        Some("task")
    );
    let mut conversation = ConversationState::default();
    let _ = conversation.apply_history_batch(batch, HistoryApplyMode::Full);
    assert_eq!(
        conversation.current_provider.as_deref(),
        Some("child-provider")
    );
    assert_eq!(conversation.current_model.as_deref(), Some("child-model"));
    assert_eq!(
        conversation.current_thinking_level.as_deref(),
        Some("xhigh")
    );
    assert_eq!(conversation.context_tokens, Some(1600));
    let result = conversation
        .timeline
        .iter()
        .find_map(|item| match item {
            TimelineItem::HistoryMessage(message)
                if message.tool_call_id.as_deref() == Some("actual-call") =>
            {
                Some(message)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(
        result.blocks.len(),
        2,
        "one multi-block tool result, not two textual result rows"
    );
    assert_eq!(result.raw.value()["details"]["original"], true);
    assert_eq!(result.raw.value()["durationMs"], 1240);
}

#[test]
fn raw_child_locator_alone_never_creates_a_capture_or_watch() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "raw-locator");
    seed(&mut h, &key);
    let target = seed_observation(&mut h, &key, "epoch");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let path = h._dir.path().join("raw-child.jsonl");
    std::fs::write(
        &path,
        format!(
            "{}\n",
            serde_json::json!({"type":"session","version":3,"id":"child","cwd":h.project_root})
        ),
    )
    .unwrap();
    let raw = serde_json::json!({"kind":"morino.subagents.inspect-reply","version":1,"requestId":"raw-only","target":target,"revision":1,"fields":{"task":"absent","transcript":"available","output":"absent"},"truncated":{"task":false,"messages":0,"transcript":false,"finalOutput":false},"messages":[],"history":{"version":1,"sessionId":"child","sessionFile":path,"entries":[],"truncated":{"earlier":false,"oversizedRecords":0,"malformedRecords":0,"partialRecords":0}}});
    let reply = serde_json::from_value(raw.clone()).unwrap();
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .subagent_observation
        .inspections
        .push_back(ObservationInspection {
            history: None,
            reply,
            source: raw.to_string(),
        });
    let request = SubagentInspectionRequest::Observation(ObservationInspectRequest {
        request_id: "raw-only".into(),
        target,
        limit: 100,
    });
    h.worker.register_child_reader(&lease, &request).unwrap();
    h.worker.tick_child_history(&mut Vec::new());
    assert!(h.jobs.lock().unwrap().is_empty());
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .subagent_observation
            .inspections
            .back()
            .unwrap()
            .history
            .is_none()
    );
}

#[test]
fn pushed_inspection_updates_in_place_and_cancel_unsubscribes_adapter() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "push-sub");
    seed(&mut h, &key);
    let target = seed_observation(&mut h, &key, "epoch");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let request = ObservationInspectRequest {
        request_id: "push-req-1".into(),
        target: target.clone(),
        limit: 50,
    };
    let wrapped = SubagentInspectionRequest::Observation(request.clone());
    h.worker.register_child_reader(&lease, &wrapped).unwrap();
    let push = |h: &mut Harness, text: &str, rev: u64| {
        let raw = serde_json::json!({
            "kind": "morino.subagents.inspect-reply",
            "version": 1,
            "requestId": "push-req-1",
            "target": target,
            "revision": rev,
            "fields": { "task": "absent", "transcript": "available", "output": "available" },
            "truncated": { "task": false, "messages": 0, "finalOutput": false, "transcript": false },
            "messages": [{ "role": "assistant", "kind": "text", "text": text }],
            "finalOutput": text
        });
        let inspection = ObservationInspection {
            history: None,
            reply: serde_json::from_value(raw.clone()).unwrap(),
            source: raw.to_string(),
        };
        let event = morino_agent_protocol::AgentEnvelope {
            session_id: key.session.clone(),
            generation: lease.generation,
            observation: morino_agent_protocol::AgentObservation::synthetic(),
            kind: morino_agent_protocol::AgentEvent::Session(
                morino_domain::session::event::SessionEvent::Subagents(
                    morino_domain::session::subagents::SubagentEvent::Observation(
                        morino_domain::session::subagents::observation::ObservationEvent::Inspection(
                            Some(Box::new(inspection)),
                        ),
                    ),
                ),
            ),
        };
        assert!(h.worker.admit_child_reply(&event));
        h.worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .unwrap()
            .conversation_mut()
            .subagent_observation
            .apply(
                morino_domain::session::subagents::observation::ObservationEvent::Inspection(
                    Some(Box::new(ObservationInspection {
                        history: None,
                        reply: serde_json::from_value(raw.clone()).unwrap(),
                        source: raw.to_string(),
                    })),
                ),
            );
    };
    push(&mut h, "delta-1", 1);
    push(&mut h, "delta-2", 2);
    let inspections = &h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .subagent_observation
        .inspections;
    assert_eq!(inspections.len(), 1, "repeated pushes replace in place");
    assert_eq!(
        inspections.back().unwrap().reply.final_output.as_deref(),
        Some("delta-2")
    );

    h.worker
        .cancel_inspection_discovery(lease, "push-req-1")
        .unwrap();
    assert!(!h.worker.has_child_reader(
        &h.worker.state.services.runtime.lease(&key.session).unwrap(),
        "push-req-1"
    ));
    assert_eq!(
        h.trace.lock().unwrap().unsubscribed,
        vec![(key.session.clone(), "push-req-1".to_owned())]
    );
}
