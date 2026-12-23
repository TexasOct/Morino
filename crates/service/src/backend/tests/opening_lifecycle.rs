use std::{panic::AssertUnwindSafe, sync::atomic::AtomicUsize};

use octarium_api::{
    CommandResult, RequestId,
    commands::{SessionOpenSource, SettingsIntent},
    identity::ResourceKey,
    requests::RetainedOutcome,
};
use serde_json::Value;

use super::*;

#[test]
fn opening_executor_is_independent_and_accepts_both_completion_orders() {
    for reverse in [false, true] {
        let opening: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
        let queue = opening.clone();
        let mut h = harness_with_opening_executor(Some(WorkerSpawner::new(move |job| {
            queue.lock().unwrap().push_back(job);
        })));
        let key = h.session_key("independent-opening");
        h.saved_fixture("independent-opening");
        let request = h
            .backend
            .command(Command::OpenSession {
                session: key.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
        let discovery = opening.lock().unwrap().pop_front().unwrap();
        std::thread::spawn(discovery).join().unwrap();
        h.worker.inner.pump();
        assert_eq!(opening.lock().unwrap().len(), 2);
        for _ in 0..2 {
            let job = if reverse {
                opening.lock().unwrap().pop_back()
            } else {
                opening.lock().unwrap().pop_front()
            }
            .unwrap();
            std::thread::spawn(job).join().unwrap();
            h.worker.inner.pump();
        }
        assert!(opening.lock().unwrap().is_empty());
        assert!(matches!(
            request.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        let query = h
            .backend
            .query(Query::Session {
                session: key.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) = query.try_poll().unwrap()
        else {
            panic!("actual session observation")
        };
        assert!(!snapshot.settings.catalog_loading);
        assert!(snapshot.settings.models.is_empty());
        assert!(
            h.worker.state.sessions.sessions[&key.session]
                .settings
                .catalog_loaded
        );
        assert!(
            !h.worker.state.sessions.sessions[&key.session]
                .conversation()
                .timeline
                .is_empty()
        );
        assert!(snapshot.generation.is_none());
        h.worker
            .state
            .services
            .runtime
            .ensure_runtime(&key.session, Default::default())
            .unwrap();
        assert!(opening.lock().unwrap().is_empty());
        assert!(!h.jobs.lock().unwrap().is_empty());
        h.run_jobs();
        h.worker.inner.pump();
        assert!(h.worker.state.sessions.sessions[&key.session].has_runtime());
        assert!(opening.lock().unwrap().is_empty());
    }
}

#[test]
fn discovery_executor_separates_saved_history_and_catalog_jobs() {
    let opening: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
    let discovery: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
    let o = opening.clone();
    let d = discovery.clone();
    let mut h = harness_with_executors(
        Some(WorkerSpawner::new(move |job| {
            o.lock().unwrap().push_back(job)
        })),
        Some(WorkerSpawner::new(move |job| {
            d.lock().unwrap().push_back(job)
        })),
    );
    h.saved_fixture("discovered-a");
    let key = h.session_key("discovered-a");
    let request = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert_eq!(discovery.lock().unwrap().len(), 1);
    assert!(opening.lock().unwrap().is_empty());
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    std::thread::spawn(discovery.lock().unwrap().pop_front().unwrap())
        .join()
        .unwrap();
    h.worker.inner.pump();
    assert!(discovery.lock().unwrap().is_empty());
    assert_eq!(opening.lock().unwrap().len(), 2);
    while let Some(job) = opening.lock().unwrap().pop_back() {
        std::thread::spawn(job).join().unwrap();
        h.worker.inner.pump();
    }
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let snapshot = public_snapshot(&mut h, &key);
    assert!(snapshot.generation.is_none());
    assert!(snapshot.settings.catalog_loaded);
    assert!(!snapshot.conversation.timeline.is_empty());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn discovery_executor_two_saved_sessions_own_four_opening_jobs_without_effects() {
    let opening: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
    let discovery: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
    let o = opening.clone();
    let d = discovery.clone();
    let mut h = harness_with_executors(
        Some(WorkerSpawner::new(move |job| {
            o.lock().unwrap().push_back(job)
        })),
        Some(WorkerSpawner::new(move |job| {
            d.lock().unwrap().push_back(job)
        })),
    );
    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    h.worker.state.services.offline_reader = Arc::new(move |_| {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(local_catalog("a"))
    });
    let fixtures = [h.saved_fixture("four-a"), h.saved_fixture("four-b")];
    let keys = [h.session_key("four-a"), h.session_key("four-b")];
    let directory = h._dir.path().join("sessions");
    let fixture_root = h._dir.path().to_path_buf();
    assert!(directory.is_dir());
    let mut before: Vec<_> = fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    before.sort();
    let discover = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert_eq!(discovery.lock().unwrap().len(), 1);
    let mut requests = Vec::new();
    for (key, (path, _)) in keys.iter().zip(&fixtures) {
        requests.push(
            h.backend
                .command(Command::OpenSessionAt {
                    session: key.clone(),
                    source: SessionOpenSource::SavedFile(path.clone()),
                    workspace_root: h.project_root.clone(),
                })
                .unwrap(),
        );
    }
    let ids: Vec<_> = requests
        .iter()
        .map(|request| request.id().clone())
        .collect();
    assert_ne!(ids[0], ids[1]);
    h.worker.inner.run_once();
    assert_eq!(opening.lock().unwrap().len(), 4);
    assert_eq!(discovery.lock().unwrap().len(), 1);
    assert!(matches!(discover.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0);
    for index in [3, 1, 1, 0] {
        let job = opening.lock().unwrap().remove(index).unwrap();
        std::thread::spawn(job).join().unwrap();
        h.worker.inner.pump();
    }
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(opening.lock().unwrap().is_empty());
    std::thread::spawn(discovery.lock().unwrap().pop_front().unwrap())
        .join()
        .unwrap();
    h.worker.inner.pump();
    let RequestPoll::Ready(Ok(QueryResult::Sessions(records))) = discover.try_poll().unwrap()
    else {
        panic!("actual discovery result")
    };
    assert_eq!(records.len(), 2);
    for ((request, id), (key, (path, bytes))) in
        requests.iter().zip(ids).zip(keys.iter().zip(&fixtures))
    {
        assert_eq!(request.id(), &id);
        assert!(matches!(
            request.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        let snapshot = public_snapshot(&mut h, key);
        assert_eq!(snapshot.key, *key);
        assert_eq!(snapshot.summary.session_file.as_ref(), Some(path));
        assert!(snapshot.generation.is_none());
        assert!(snapshot.settings.catalog_loaded);
        assert_eq!(snapshot.settings.models.len(), 2);
        assert!(!snapshot.conversation.timeline.is_empty());
        let raw: Vec<Value> = std::str::from_utf8(bytes)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        use octarium_domain::session::conversation::{
            MarkerKind, TimelineItem, TimelineMarker, TimelineSource, UnknownTimelineItem,
        };
        let expected = vec![
            TimelineItem::Marker(TimelineMarker {
                id: "model:model".into(),
                kind: MarkerKind::ModelChange,
                title: "Model changed".into(),
                detail: Some("p / a".into()),
                state: None,
                raw: Some(raw[1].clone()),
                source: TimelineSource::History,
            }),
            TimelineItem::Marker(TimelineMarker {
                id: "thinking:thinking".into(),
                kind: MarkerKind::ThinkingLevelChange,
                title: "Thinking level changed".into(),
                detail: Some("low".into()),
                state: None,
                raw: Some(raw[2].clone()),
                source: TimelineSource::History,
            }),
            TimelineItem::HistoryMessage({
                let mut message = octarium_pi::protocol::normalize_message(
                    serde_json::json!({"role":"user","content":"First exact message\nnext line"}),
                );
                message.source_entry_id = Some("user".into());
                message
            }),
            TimelineItem::Marker(TimelineMarker {
                id: "discarded:model".into(),
                kind: MarkerKind::ModelChange,
                title: "Model changed".into(),
                detail: Some("p / b".into()),
                state: None,
                raw: Some(raw[4].clone()),
                source: TimelineSource::History,
            }),
            TimelineItem::Unknown(UnknownTimelineItem {
                source_entry_id: Some("future".into()),
                label: "Unknown entry: future-kind".into(),
                raw: raw[7].clone(),
                source: TimelineSource::History,
            }),
            TimelineItem::Marker(TimelineMarker {
                id: "tail:thinking".into(),
                kind: MarkerKind::ThinkingLevelChange,
                title: "Thinking level changed".into(),
                detail: Some("high".into()),
                state: None,
                raw: Some(raw[8].clone()),
                source: TimelineSource::History,
            }),
        ];
        assert_eq!(snapshot.conversation.timeline, expected);
        assert_eq!(fs::read(path).unwrap(), *bytes);
    }
    let mut after: Vec<_> = fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    after.sort();
    assert_eq!(before, after);
    assert!(discovery.lock().unwrap().is_empty());
    let adapter = h.worker.state.services.runtime.test_runtime();
    let runtime = adapter.lock().unwrap();
    assert_eq!(runtime.start_calls, 0);
    assert!(runtime.stop_calls.is_empty());
    assert!(runtime.running.is_empty());
    assert!(h.trace.lock().unwrap().commands.is_empty());
    drop(runtime);
    drop(adapter);
    drop(requests);
    drop(discover);
    drop(h);
    drop(opening);
    drop(discovery);
    assert!(!directory.exists());
    assert!(!fixture_root.exists());
}

fn opening_producer_outcome(h: &mut Harness, request: &RequestId) -> RetainedOutcome {
    let lookup = h
        .backend
        .query(Query::RequestOutcome {
            request: request.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(QueryResult::RequestOutcome(outcome))) = lookup.try_poll().unwrap()
    else {
        panic!("original outcome lookup must complete");
    };
    outcome
}

fn opening_producer_retire(h: &mut Harness) {
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    h.run_jobs();
    h.worker.inner.pump();
    assert!(h.worker.inner.finish_retirement().unwrap());
    assert!(h.worker.inner.finish_retirement().unwrap());
}

#[test]
fn opening_producer_discover_busy_completes_original_and_retires_directly() {
    let mut h = harness();
    let request = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker
        .inner
        .test_with_opening_producers_held(|worker| worker.run_once());
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    assert!(h.jobs.lock().unwrap().is_empty());
    assert!(h.worker.state.sessions.opening.retirement_ready().unwrap());
    for _ in 0..2 {
        assert!(
            matches!(opening_producer_outcome(&mut h, request.id()), RetainedOutcome::Query(Err(error)) if error.code == ErrorCode::Busy)
        );
        h.worker.inner.pump();
    }
    opening_producer_retire(&mut h);
    assert!(
        matches!(opening_producer_outcome(&mut h, request.id()), RetainedOutcome::Query(Err(error)) if error.code == ErrorCode::Busy)
    );
}

#[test]
fn opening_producer_open_busy_completes_original_and_retires_directly() {
    let mut h = harness();
    let key = h.session_key("refused-open");
    h.saved_fixture(&key.session.0);
    let request = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker
        .inner
        .test_with_opening_producers_held(|worker| worker.run_once());
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    assert!(h.jobs.lock().unwrap().is_empty());
    assert!(!h.worker.state.sessions.contains(&key.session));
    assert!(h.worker.state.sessions.opening.retirement_ready().unwrap());
    for _ in 0..2 {
        assert!(
            matches!(opening_producer_outcome(&mut h, request.id()), RetainedOutcome::Command(Err(error)) if error.code == ErrorCode::Busy)
        );
        h.worker.inner.pump();
    }
    opening_producer_retire(&mut h);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
}

#[test]
fn opening_producer_saved_refusal_retains_identity_and_truthful_history_error() {
    let mut h = harness();
    let key = h.session_key("saved-refusal");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    let request = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    h.run_held_job(0);
    h.worker.inner.test_hold_next_saved_opening_registration();
    h.worker.inner.pump();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::SessionOpened(opened))) if opened == key)
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .session_file
            .as_ref(),
        Some(&path)
    );
    let snapshot = h
        .worker
        .state
        .sessions
        .opening
        .snapshot(&key.session)
        .unwrap();
    assert!(!snapshot.history_loading);
    let error = snapshot.history_error.unwrap();
    assert_eq!(error.code, ErrorCode::Busy);
    assert_eq!(
        error.resource,
        Some(Box::new(ResourceKey::Session(key.clone())))
    );
    let settings = h.settings_snapshot(&key);
    assert!(!settings.catalog_loading);
    assert!(
        settings
            .catalog_error
            .as_ref()
            .is_some_and(|detail| detail.contains("busy"))
    );
    assert!(settings.operation.is_none());
    let history = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(history.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    for _ in 0..2 {
        h.worker.inner.pump();
        assert!(
            matches!(opening_producer_outcome(&mut h, history.id()), RetainedOutcome::Query(Err(error)) if error.code == ErrorCode::Busy)
        );
    }
    assert!(h.worker.state.sessions.opening.retirement_ready().unwrap());
    opening_producer_retire(&mut h);
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn opening_producer_failed_history_refresh_retry_refusals_keep_registered_catalog() {
    for intent in [SettingsIntent::Refresh, SettingsIntent::Retry] {
        for catalog_first in [false, true] {
            let mut h = harness();
            let key = h.session_key("failed-history-refusal");
            let (path, bytes) = h.saved_fixture(&key.session.0);
            h.held_saved_open(&key);
            let history_job = h.jobs.lock().unwrap().remove(1).unwrap();
            fs::write(
                &path,
                format!(
                    "{}invalid-json\n",
                    String::from_utf8(bytes.clone()).unwrap()
                ),
            )
            .unwrap();
            history_job();
            h.worker.inner.pump();
            assert_eq!(
                h.worker
                    .inner
                    .session_history(key.clone(), None)
                    .unwrap_err()
                    .code,
                ErrorCode::ReadFailed
            );
            fs::write(&path, &bytes).unwrap();
            let resource = &h.worker.state.sessions.sessions[&key.session];
            let context = resource.settings.context;
            let operation = format!("{:?}", resource.settings.operation);
            let guard = h.worker.inner.prompt_opening_guard(&key.session);
            let before = h
                .worker
                .state
                .sessions
                .opening
                .snapshot(&key.session)
                .unwrap();
            let jobs = h.jobs.lock().unwrap().len();
            let refused = h
                .backend
                .command(Command::Settings {
                    session: key.clone(),
                    intent: intent.clone(),
                })
                .unwrap();
            h.worker
                .inner
                .test_with_opening_producers_held(|worker| worker.run_once());
            assert!(
                matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
            );
            let after = h
                .worker
                .state
                .sessions
                .opening
                .snapshot(&key.session)
                .unwrap();
            assert!(!after.history_loading);
            assert_eq!(after.history_error.unwrap().code, ErrorCode::Busy);
            assert_eq!(after.incarnation, before.incarnation);
            assert_eq!(after.source_revision, before.source_revision);
            assert_eq!(h.worker.inner.prompt_opening_guard(&key.session), guard);
            let resource = &h.worker.state.sessions.sessions[&key.session];
            assert!(resource.settings.catalog_loading);
            assert_eq!(resource.settings.context, context);
            assert_eq!(format!("{:?}", resource.settings.operation), operation);
            assert_eq!(h.jobs.lock().unwrap().len(), jobs);
            let history = h
                .backend
                .query(Query::History {
                    session: key.clone(),
                    since: None,
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(
                matches!(history.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
            );
            assert!(
                matches!(opening_producer_outcome(&mut h, refused.id()), RetainedOutcome::Command(Err(error)) if error.code == ErrorCode::Busy)
            );
            let retry = h
                .backend
                .command(Command::Settings {
                    session: key.clone(),
                    intent: SettingsIntent::Retry,
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(retry.try_poll().unwrap(), RequestPoll::Pending));
            let catalog = h.jobs.lock().unwrap().pop_back().unwrap();
            let history_job = h.jobs.lock().unwrap().pop_back().unwrap();
            if catalog_first {
                catalog();
                h.worker.inner.pump();
                history_job();
            } else {
                history_job();
                h.worker.inner.pump();
                catalog();
            }
            h.worker.inner.pump();
            assert!(matches!(
                retry.try_poll().unwrap(),
                RequestPoll::Ready(Ok(_))
            ));
            assert!(h.worker.inner.session_history(key.clone(), None).is_ok());
            assert!(
                matches!(opening_producer_outcome(&mut h, refused.id()), RetainedOutcome::Command(Err(error)) if error.code == ErrorCode::Busy)
            );
            assert_eq!(fs::read(path).unwrap(), bytes);
            opening_producer_retire(&mut h);
        }
    }
}

#[test]
fn opening_producer_refused_catalog_replacement_preserves_original_observers_and_other_session() {
    for reverse in [false, true] {
        let mut h = harness();
        let a = h.session_key("registered-a");
        let b = h.session_key("registered-b");
        let (path_a, bytes_a) = h.saved_fixture(&a.session.0);
        let (path_b, bytes_b) = h.saved_fixture(&b.session.0);
        h.held_saved_open(&a);
        let open_b = h
            .backend
            .command(Command::OpenSession { session: b.clone() })
            .unwrap();
        h.worker.inner.run_once();
        let discovery_b = h.jobs.lock().unwrap().pop_back().unwrap();
        discovery_b();
        h.worker.inner.pump();
        assert!(matches!(
            open_b.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        let history_a = h
            .backend
            .query(Query::History {
                session: a.clone(),
                since: None,
            })
            .unwrap();
        let history_b = h
            .backend
            .query(Query::History {
                session: b.clone(),
                since: None,
            })
            .unwrap();
        let refresh = h
            .backend
            .command(Command::Settings {
                session: a.clone(),
                intent: SettingsIntent::Refresh,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(refresh.try_poll().unwrap(), RequestPoll::Pending));
        assert!(matches!(
            history_a.try_poll().unwrap(),
            RequestPoll::Pending
        ));
        assert!(matches!(
            history_b.try_poll().unwrap(),
            RequestPoll::Pending
        ));
        let guard_a = h.worker.inner.prompt_opening_guard(&a.session);
        let guard_b = h.worker.inner.prompt_opening_guard(&b.session);
        let settings = &h.worker.state.sessions.sessions[&a.session].settings;
        let context = settings.context;
        let operation = format!("{:?}", settings.operation);
        let before_a = h
            .worker
            .state
            .sessions
            .opening
            .snapshot(&a.session)
            .unwrap();
        let before_b = h
            .worker
            .state
            .sessions
            .opening
            .snapshot(&b.session)
            .unwrap();
        let count = h.jobs.lock().unwrap().len();
        let refused = h
            .backend
            .command(Command::Settings {
                session: a.clone(),
                intent: SettingsIntent::Retry,
            })
            .unwrap();
        h.worker
            .inner
            .test_with_opening_producers_held(|worker| worker.run_once());
        assert!(
            matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
        );
        assert_eq!(h.worker.inner.prompt_opening_guard(&a.session), guard_a);
        assert_eq!(h.worker.inner.prompt_opening_guard(&b.session), guard_b);
        assert_eq!(
            format!(
                "{:?}",
                h.worker
                    .state
                    .sessions
                    .opening
                    .snapshot(&a.session)
                    .unwrap()
            ),
            format!("{before_a:?}")
        );
        assert_eq!(
            format!(
                "{:?}",
                h.worker
                    .state
                    .sessions
                    .opening
                    .snapshot(&b.session)
                    .unwrap()
            ),
            format!("{before_b:?}")
        );
        assert_eq!(
            h.worker.state.sessions.sessions[&a.session]
                .settings
                .context,
            context
        );
        assert_eq!(
            format!(
                "{:?}",
                h.worker.state.sessions.sessions[&a.session]
                    .settings
                    .operation
            ),
            operation
        );
        assert_eq!(h.jobs.lock().unwrap().len(), count);
        assert!(!h.worker.state.sessions.opening.retirement_ready().unwrap());
        let mut jobs = std::mem::take(&mut *h.jobs.lock().unwrap());
        while let Some(job) = if reverse {
            jobs.pop_back()
        } else {
            jobs.pop_front()
        } {
            job();
            assert!(!h.worker.state.sessions.opening.retirement_ready().unwrap());
        }
        h.worker.inner.pump();
        assert!(matches!(
            refresh.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        assert!(matches!(
            history_a.try_poll().unwrap(),
            RequestPoll::Ready(Ok(QueryResult::History(_)))
        ));
        assert!(matches!(
            history_b.try_poll().unwrap(),
            RequestPoll::Ready(Ok(QueryResult::History(_)))
        ));
        for _ in 0..2 {
            assert!(matches!(
                opening_producer_outcome(&mut h, refresh.id()),
                RetainedOutcome::Command(Ok(_))
            ));
            assert!(
                matches!(opening_producer_outcome(&mut h, refused.id()), RetainedOutcome::Command(Err(error)) if error.code == ErrorCode::Busy)
            );
        }
        assert_eq!(fs::read(path_a).unwrap(), bytes_a);
        assert_eq!(fs::read(path_b).unwrap(), bytes_b);
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        opening_producer_retire(&mut h);
    }
}

#[test]
fn opening_producer_refused_discovery_does_not_supersede_registered_discovery() {
    let mut h = harness();
    let key = h.session_key("discover-preserved");
    h.saved_fixture(&key.session.0);
    let first = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let refused = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker
        .inner
        .test_with_opening_producers_held(|worker| worker.run_once());
    assert!(
        matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    assert_eq!(h.jobs.lock().unwrap().len(), 1);
    h.run_jobs();
    h.worker.inner.pump();
    assert!(
        matches!(first.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::Sessions(summaries))) if summaries.iter().any(|summary| summary.key == key))
    );
    assert!(matches!(
        opening_producer_outcome(&mut h, first.id()),
        RetainedOutcome::Query(Ok(_))
    ));
    assert!(
        matches!(opening_producer_outcome(&mut h, refused.id()), RetainedOutcome::Query(Err(error)) if error.code == ErrorCode::Busy)
    );
    opening_producer_retire(&mut h);
}

#[test]
fn opening_producer_poison_and_exhaustion_keep_distinct_terminal_errors() {
    for poisoned in [true, false] {
        let mut h = harness();
        if poisoned {
            let panic = std::panic::catch_unwind(AssertUnwindSafe(|| {
                h.worker
                    .inner
                    .test_with_opening_producers_held(|_| panic!("poison genuine opening ledger"));
            }));
            assert!(panic.is_err());
        } else {
            h.worker
                .state
                .sessions
                .opening
                .test_producer_sequence(u64::MAX);
        }
        let expected = if poisoned {
            ErrorCode::WorkerFailed
        } else {
            ErrorCode::Closed
        };
        let discover = h
            .backend
            .query(Query::DiscoverSessions {
                workspace: h.workspace.clone(),
            })
            .unwrap();
        let open = h
            .backend
            .command(Command::OpenSession {
                session: h.session_key("broken-ledger"),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(discover.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == expected)
        );
        assert!(
            matches!(open.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == expected)
        );
        assert!(h.jobs.lock().unwrap().is_empty());
        assert_eq!(
            h.worker
                .state
                .sessions
                .opening
                .retirement_ready()
                .unwrap_err()
                .code,
            ErrorCode::WorkerFailed
        );
        assert!(
            matches!(opening_producer_outcome(&mut h, discover.id()), RetainedOutcome::Query(Err(error)) if error.code == expected)
        );
        assert!(
            matches!(opening_producer_outcome(&mut h, open.id()), RetainedOutcome::Command(Err(error)) if error.code == expected)
        );
        h.backend.begin_retirement().unwrap();
        h.worker.inner.begin_retirement();
        assert_eq!(
            h.worker.inner.finish_retirement().unwrap_err().code,
            ErrorCode::WorkerFailed
        );
        assert_eq!(
            h.worker.inner.finish_retirement().unwrap_err().code,
            ErrorCode::WorkerFailed
        );
    }
}
