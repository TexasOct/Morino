//! Dormant saved openings keep only a bounded tail window resident while exact
//! history, unread counts and bookmarks still come from the same pinned file.
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use octarium_api::{Command, ErrorCode, MessageKey, Query, QueryResult, RequestPoll, UnreadCount};
use octarium_store::workspaces::SessionReadSource;

use super::{history_pages::bind_pi_file_backend, *};

fn cold_fixture(h: &Harness, key: &octarium_api::SessionKey, count: usize) -> PathBuf {
    let (path, _) = h.saved_fixture(&key.session.0);
    let mut records = vec![serde_json::json!({
        "type": "session", "version": 3, "id": key.session.0, "cwd": h.project_root
    })];
    for index in 0..count {
        records.push(serde_json::json!({
            "type": "message",
            "id": format!("entry-{index}"),
            "parentId": index.checked_sub(1).map(|previous| format!("entry-{previous}")),
            "message": {
                "role": if index % 2 == 0 { "user" } else { "assistant" },
                "content": format!("old body {index} 雪 tape"),
            },
        }));
    }
    let bytes = records
        .iter()
        .map(|record| format!("{record}\n"))
        .collect::<String>();
    fs::write(&path, bytes).unwrap();
    path
}

fn open_cold(h: &mut Harness, key: &octarium_api::SessionKey, path: &Path) {
    bind_pi_file_backend(h, key, path);
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
}

/// Seed the durable read index the same way a previous `MarkRead` would have.
fn seed_read_source(h: &mut Harness, key: &octarium_api::SessionKey) -> u64 {
    let epoch = h
        .worker
        .state
        .services
        .registry
        .try_active_member_epoch(key)
        .unwrap()
        .unwrap();
    let native = h.worker.state.sessions.sessions[&key.session]
        .native_session_id()
        .expect("native saved identity")
        .clone();
    h.worker.state.services.reading.registry.sessions.insert(
        key.session.clone(),
        SessionReadSource {
            session: key.clone(),
            source_epoch: epoch,
            native_session: native,
            read_through: None,
        },
    );
    epoch
}

/// Cold history results are produced by an accounted opening worker and then
/// settled by the pump, so drive both phases like the daemon does.
fn settle(
    h: &mut Harness,
    query: &octarium_api::RequestHandle<QueryResult>,
) -> RequestPoll<QueryResult> {
    for _ in 0..8 {
        for job in std::mem::take(&mut *h.jobs.lock().unwrap()) {
            job();
        }
        h.worker.inner.pump();
        let observed = query.try_poll().unwrap();
        if !matches!(observed, RequestPoll::Pending) {
            return observed;
        }
    }
    panic!("cold query did not settle");
}

fn message_key(h: &Harness, key: &octarium_api::SessionKey, entry_id: &str) -> MessageKey {
    let source = h.worker.state.services.reading.registry.sessions[&key.session].clone();
    MessageKey {
        session: key.clone(),
        source_epoch: source.source_epoch,
        native_session: source.native_session,
        entry_id: entry_id.into(),
    }
}

#[test]
fn bound_pi_cold_open_keeps_a_tail_window_but_serves_exact_history_and_bookmarks() {
    let mut h = harness();
    let key = h.session_key("pi-cold");
    let path = cold_fixture(&h, &key, 300);
    open_cold(&mut h, &key, &path);

    {
        let cold = h
            .worker
            .inner
            .cold_history(&key.session)
            .expect("dormant saved window");
        assert_eq!(cold.messages.len(), 300);
        assert_eq!(cold.window.omitted_entries, 172);
        assert_eq!(cold.window.timeline_start, 172);
        assert!(cold.selection.has_messages);
    }
    // Only the tail is resident; opening did not hydrate 300 old bodies.
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        128
    );
    let snapshot = public_snapshot(&mut h, &key);
    assert_eq!(
        snapshot.reading_window,
        Some(octarium_api::snapshots::ReadingWindow {
            timeline_start: 172,
            omitted_entries: 172,
        })
    );

    let all = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    let RequestPoll::Ready(Ok(QueryResult::History(all))) = settle(&mut h, &all) else {
        panic!("exact saved history");
    };
    assert_eq!(all.entries.len(), 300);
    assert_eq!(
        all.entries.first().and_then(|entry| entry.meta.id.clone()),
        Some("entry-0".into())
    );
    assert_eq!(all.leaf_id.as_deref(), Some("entry-299"));

    // A cursor from the omitted prefix returns the exact remaining source
    // bytes, not just the retained window.
    let prefix = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: Some("entry-5".into()),
        })
        .unwrap();
    let RequestPoll::Ready(Ok(QueryResult::History(prefix))) = settle(&mut h, &prefix) else {
        panic!("exact prefix continuation");
    };
    assert_eq!(prefix.entries.len(), 294);
    assert_eq!(prefix.leaf_id.as_deref(), Some("entry-299"));

    let unknown = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: Some("missing".into()),
        })
        .unwrap();
    let RequestPoll::Ready(Err(error)) = settle(&mut h, &unknown) else {
        panic!("unknown cursor resolved");
    };
    assert_eq!(error.code, ErrorCode::Rejected);
    assert_eq!(
        error.detail,
        "History cursor is unavailable; request full history"
    );

    // Unread and bookmark facts use the whole pinned branch, not the window.
    seed_read_source(&mut h, &key);
    let snapshot = public_snapshot(&mut h, &key);
    assert_eq!(snapshot.read_state.unread, UnreadCount::Count(300));
    assert_eq!(
        h.worker
            .inner
            .bookmark_boundary(&message_key(&h, &key, "entry-3")),
        Ok(Some("entry-11".into()))
    );
    let missing = h
        .worker
        .inner
        .bookmark_boundary(&message_key(&h, &key, "not-there"))
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
}

#[test]
fn appending_to_the_saved_source_drops_cold_window_facts_until_a_retry() {
    let mut h = harness();
    let key = h.session_key("pi-cold-append");
    let path = cold_fixture(&h, &key, 300);
    open_cold(&mut h, &key, &path);
    assert!(h.worker.inner.cold_history(&key.session).is_some());

    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(
        format!(
            "{}\n",
            serde_json::json!({
                "type": "message", "id": "entry-300", "parentId": "entry-299",
                "message": {"role": "user", "content": "appended outside"}
            })
        )
        .as_bytes(),
    );
    fs::write(&path, bytes).unwrap();

    // The idle tick notices the new revision without a request.
    h.worker
        .inner
        .refresh_cold_sources(Instant::now() + Duration::from_secs(1));
    {
        let opening = &h.worker.state.sessions.opening.sessions[&key.session];
        assert!(opening.reading.is_none());
        let error = opening.history_error.as_ref().expect("retryable failure");
        assert_eq!(error.code, ErrorCode::ReadFailed);
        assert!(error.detail.contains("Retry"));
    }
    assert_eq!(public_snapshot(&mut h, &key).reading_window, None);

    // Stale window facts are never served as exact history.
    let query = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    let RequestPoll::Ready(Err(error)) = settle(&mut h, &query) else {
        panic!("stale source refuses history");
    };
    assert_eq!(error.code, ErrorCode::ReadFailed);
}

#[test]
fn starting_pi_promotes_the_same_saved_revision_to_a_full_reducer_state() {
    let mut h = harness();
    let key = h.session_key("pi-cold-promote");
    let path = cold_fixture(&h, &key, 300);
    open_cold(&mut h, &key, &path);
    assert!(h.worker.inner.cold_history(&key.session).is_some());

    assert!(!h.worker.inner.prepare_cold_runtime(&key).unwrap());
    h.worker.run_once();
    assert!(h.worker.inner.cold_history(&key.session).is_none());
    assert!(
        h.worker.state.sessions.opening.sessions[&key.session]
            .history_error
            .is_none()
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        300
    );
    assert!(h.worker.inner.prepare_cold_runtime(&key).unwrap());
    assert_eq!(public_snapshot(&mut h, &key).reading_window, None);
}

#[test]
fn retry_after_an_append_reads_the_new_revision_instead_of_serving_the_old_window() {
    let mut h = harness();
    let key = h.session_key("pi-cold-retry");
    let path = cold_fixture(&h, &key, 600);
    open_cold(&mut h, &key, &path);
    let owner = octarium_api::backend::HistoryPageOwner::default();
    let browse = |h: &mut Harness, before, anchor| {
        let request = h
            .backend
            .history_page_query(
                Query::SessionHistoryPage {
                    session: key.clone(),
                    before,
                    anchor,
                    strict_anchor: false,
                },
                owner.clone(),
            )
            .unwrap();
        h.worker.inner.pump();
        settle(h, &request)
    };
    let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(old))) = browse(&mut h, None, None)
    else {
        panic!("page before append");
    };
    let old_cursor = old.next_older.clone().expect("older page");
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(
        format!(
            "{}\n",
            serde_json::json!({
                "type": "message", "id": "entry-600", "parentId": "entry-599",
                "message": {"role": "user", "content": "appended outside"}
            })
        )
        .as_bytes(),
    );
    fs::write(&path, bytes).unwrap();
    h.worker
        .inner
        .refresh_cold_sources(Instant::now() + Duration::from_secs(1));
    h.worker.inner.pump();
    assert!(
        h.worker.state.sessions.opening.sessions[&key.session]
            .history_error
            .is_some()
    );

    h.worker.inner.retry_opening_history(&key);
    h.worker.run_once();
    assert!(
        h.worker.state.sessions.opening.sessions[&key.session]
            .history_error
            .is_none()
    );
    let query = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    let RequestPoll::Ready(Ok(QueryResult::History(batch))) = settle(&mut h, &query) else {
        panic!("retried exact history");
    };
    assert_eq!(batch.entries.len(), 601);
    assert_eq!(
        batch.entries.last().and_then(|entry| entry.meta.id.clone()),
        Some("entry-600".into())
    );
    assert_eq!(batch.leaf_id.as_deref(), Some("entry-600"));
    assert!(h.worker.inner.cold_history(&key.session).is_some());
    assert!(matches!(browse(&mut h, Some(old_cursor), None),
        RequestPoll::Ready(Err(error)) if error.code == ErrorCode::HistoryResetRequired));
    let boundary = old
        .entries
        .first()
        .and_then(|entry| entry.meta.id.clone())
        .unwrap();
    let RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(recovered))) =
        browse(&mut h, None, Some(boundary))
    else {
        panic!("fresh exclusive anchored page on new proof");
    };
    assert_ne!(old.view, recovered.view);
    assert_eq!(recovered.entries.len(), 88);
    assert_eq!(
        recovered.entries.last().unwrap().meta.id.as_deref(),
        Some("entry-87")
    );
}

#[test]
fn four_bound_pi_sessions_in_one_workspace_all_stay_cold() {
    use octarium_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};
    use octarium_store::persistence::SessionBinding;

    let mut h = harness();
    let keys: Vec<_> = (0..4)
        .map(|i| h.session_key(&format!("pi-cold-multi-{i}")))
        .collect();
    let paths: Vec<_> = keys.iter().map(|key| cold_fixture(&h, key, 300)).collect();
    bind_pi_file_backend(&mut h, &keys[0], &paths[0]);
    for (key, path) in keys.iter().zip(&paths).skip(1) {
        let registry = &h.worker.state.services.registry;
        registry
            .bind_session_agent(
                &h.workspace.workspace,
                key.session.clone(),
                Some("pi"),
                "pi",
            )
            .unwrap();
        registry
            .confirm_session_binding(SessionBinding::new(
                key.session.clone(),
                h.workspace.workspace.clone(),
                AgentKey::new("pi"),
                NativeSessionIdentity::new(key.session.clone(), NativeSessionRef::file(path)),
            ))
            .unwrap();
    }
    for key in &keys {
        let open = h
            .backend
            .command(Command::OpenSession {
                session: key.clone(),
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(
            open.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
    }
    for key in &keys {
        let cold = h
            .worker
            .inner
            .cold_history(&key.session)
            .expect("each session stays cold beyond INDEX_VIEWS=2");
        assert_eq!(cold.window.timeline_start, 172);
        assert_eq!(cold.window.omitted_entries, 172);
        assert_eq!(
            h.worker.state.sessions.sessions[&key.session]
                .conversation()
                .history_entries
                .len(),
            128
        );
    }
}

#[test]
fn live_history_query_retains_transient_completed_without_cloning_batch() {
    let mut h = harness();
    let key = h.session_key("pi-live-outcome");
    let path = cold_fixture(&h, &key, 10);
    open_cold(&mut h, &key, &path);
    // Promote to full hydrated reducer state so `Query::History` takes the
    // synchronous `dispatch::apply_query` path rather than cold worker IO.
    assert!(h.worker.inner.prepare_cold_runtime(&key).unwrap());

    let query = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(QueryResult::History(batch))) = query.try_poll().unwrap() else {
        panic!("expected exact history batch");
    };
    assert_eq!(batch.entries.len(), 10);

    let outcome = h
        .backend
        .query(Query::RequestOutcome {
            request: query.id().clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        outcome.try_poll().unwrap(),
        RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
            octarium_api::requests::RetainedOutcome::TransientCompleted,
        )))
    ));
}

#[test]
fn cold_open_reads_bounded_window_while_registry_is_held() {
    let mut h = harness();
    let key = h.session_key("pi-cold-busy");
    let path = cold_fixture(&h, &key, 300);
    bind_pi_file_backend(&mut h, &key, &path);

    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    // Drive the service worker once to admit the cold job before holding the
    // registry lock across the opening worker's `open_cold` execution.
    h.worker.inner.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let jobs = std::mem::take(&mut *h.jobs.lock().unwrap());
    assert!(!jobs.is_empty());

    let registry = h.worker.state.services.registry.clone();
    std::thread::scope(|scope| {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        scope.spawn(move || {
            registry.hold_state_for_test(ready_tx, release_rx, Duration::from_secs(2));
        });
        ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        for job in jobs {
            job();
        }
        h.worker.inner.pump();
        assert!(h.worker.inner.cold_history(&key.session).is_some());
        release_tx
            .send(())
            .expect("registry writer must still hold the lock");
    });

    assert!(
        h.worker.state.sessions.opening.sessions[&key.session]
            .history_error
            .is_none()
    );
    assert!(h.worker.inner.cold_history(&key.session).is_some());
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        128
    );
}

#[test]
fn busy_registry_during_cold_refresh_keeps_cold_window_and_allows_promotion() {
    let mut h = harness();
    let key = h.session_key("pi-cold-refresh-busy");
    let path = cold_fixture(&h, &key, 300);
    open_cold(&mut h, &key, &path);
    assert!(h.worker.inner.cold_history(&key.session).is_some());

    let registry = h.worker.state.services.registry.clone();
    std::thread::scope(|scope| {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        scope.spawn(move || {
            registry.hold_state_for_test(ready_tx, release_rx, Duration::from_secs(2));
        });
        ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        h.worker
            .inner
            .refresh_cold_sources(Instant::now() + Duration::from_secs(1));
        drop(release_tx);
    });

    assert!(
        h.worker.inner.cold_history(&key.session).is_some(),
        "registry contention must not drop the retained cold window"
    );
    assert!(
        h.worker.state.sessions.opening.sessions[&key.session]
            .history_error
            .is_none(),
        "registry contention must not latch Saved session changed on disk"
    );
    assert!(public_snapshot(&mut h, &key).reading_window.is_some());

    assert!(!h.worker.inner.prepare_cold_runtime(&key).unwrap());
    h.worker.run_once();
    assert!(h.worker.inner.cold_history(&key.session).is_none());
    assert!(
        h.worker.state.sessions.opening.sessions[&key.session]
            .history_error
            .is_none()
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        300
    );
    assert!(h.worker.inner.prepare_cold_runtime(&key).unwrap());
}

#[test]
fn busy_registry_does_not_mask_an_actual_disk_append_during_cold_refresh() {
    let mut h = harness();
    let key = h.session_key("pi-cold-refresh-busy-append");
    let path = cold_fixture(&h, &key, 300);
    open_cold(&mut h, &key, &path);

    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(
        format!(
            "{}\n",
            serde_json::json!({
                "type": "message", "id": "entry-300", "parentId": "entry-299",
                "message": {"role": "user", "content": "appended outside"}
            })
        )
        .as_bytes(),
    );
    fs::write(&path, bytes).unwrap();

    let registry = h.worker.state.services.registry.clone();
    std::thread::scope(|scope| {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        scope.spawn(move || {
            registry.hold_state_for_test(ready_tx, release_rx, Duration::from_secs(2));
        });
        ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        h.worker
            .inner
            .refresh_cold_sources(Instant::now() + Duration::from_secs(1));
        drop(release_tx);
    });

    let opening = &h.worker.state.sessions.opening.sessions[&key.session];
    assert!(opening.reading.is_none());
    let error = opening.history_error.as_ref().expect("retryable failure");
    assert_eq!(error.code, ErrorCode::ReadFailed);
    assert!(error.detail.contains("Retry"));
}

#[test]
fn connection_history_pages_isolate_cold_views_under_churn_and_revoke_pending_reads() {
    use octarium_api::backend::HistoryPageOwner;

    let mut h = harness();
    let key = h.session_key("pi-cold-owned-pages");
    let path = cold_fixture(&h, &key, 1600);
    open_cold(&mut h, &key, &path);
    assert!(h.worker.inner.cold_history(&key.session).is_some());

    let a = HistoryPageOwner::default();
    let b = HistoryPageOwner::default();
    let query = |before| Query::SessionHistoryPage {
        session: key.clone(),
        before,
        anchor: None,
        strict_anchor: false,
    };
    let observe = |h: &mut Harness, owner: &HistoryPageOwner, before| {
        let request = h
            .backend
            .history_page_query(query(before), owner.clone())
            .unwrap();
        h.worker.inner.pump();
        settle(h, &request)
    };
    let page = |result| match result {
        RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page))) => page,
        other => panic!("expected history page, got {other:?}"),
    };
    let first = page(observe(&mut h, &a, None));
    let second = page(observe(&mut h, &b, None));
    assert_eq!(first.entries, second.entries);
    assert_ne!(first.view, second.view);
    let a_token = first.next_older.clone().unwrap();
    let b_token = second.next_older.clone().unwrap();
    for (owner, other_token) in [(&a, &b_token), (&b, &a_token)] {
        assert!(matches!(observe(&mut h, owner, Some(other_token.clone())),
            RequestPoll::Ready(Err(error)) if error.code == ErrorCode::HistoryResetRequired));
    }
    let another = page(observe(&mut h, &a, None));
    assert_ne!(first.view, another.view);
    // Exceed both the old shared cursor capacity and the registry view cap.
    for _ in 0..66 {
        page(observe(&mut h, &b, None));
    }
    let older = page(observe(&mut h, &a, Some(a_token)));
    assert_eq!(first.view, older.view);
    assert_ne!(first.entries, older.entries);
    assert_eq!(
        page(observe(&mut h, &a, another.next_older.clone())).view,
        another.view
    );

    let pending = h
        .backend
        .history_page_query(query(None), b.clone())
        .unwrap();
    h.worker.inner.pump();
    assert!(matches!(pending.try_poll().unwrap(), RequestPoll::Pending));
    b.revoke();
    assert!(matches!(settle(&mut h, &pending),
        RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Closed));
    // Also revoke after native IO but before the service adopts the result.
    let c = HistoryPageOwner::default();
    let produced = h
        .backend
        .history_page_query(query(None), c.clone())
        .unwrap();
    h.worker.inner.pump();
    for job in std::mem::take(&mut *h.jobs.lock().unwrap()) {
        job();
    }
    assert!(matches!(produced.try_poll().unwrap(), RequestPoll::Pending));
    c.revoke();
    assert!(matches!(settle(&mut h, &produced),
        RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Closed));
    assert!(h.worker.inner.cold_history(&key.session).is_some());
    assert_eq!(
        page(observe(&mut h, &a, older.next_older.clone())).view,
        first.view
    );
}
