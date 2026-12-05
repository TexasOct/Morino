use std::{num::NonZeroUsize, sync::mpsc, time::Duration};

use octarium_api::{BackendId, RequestPoll, SessionKey};
use octarium_client_ipc::query_queue::Queries;
use octarium_domain::SessionId;

use super::super::*;

#[test]
fn count_bounded_history_page_roundtrips_in_fragments() {
    use octarium_api::SessionHistoryPage;
    use octarium_domain::session::history::{EntryMeta, SessionEntry, SessionEntryKind};
    use octarium_protocol::{ChannelId, HistoryData};
    use octarium_transport::Transport as _;
    use octarium_wire::catalog::{OPERATION_QUERY, WireQueryRequest, WireQueryResult};

    use super::super::permissions::tests::{pair, request, workspace};
    let workspace = workspace();
    let key = SessionKey {
        workspace: workspace.to_api().unwrap(),
        session: SessionId::new("paged"),
    };
    let page = SessionHistoryPage {
        session: key.clone(),
        service: ServiceId {
            backend: key.workspace.backend.clone(),
            epoch: 7,
        },
        incarnation: 9,
        view: "opaque-view".into(),
        entries: vec![SessionEntry {
            meta: EntryMeta::new(
                Some("large-record".into()),
                None,
                None,
                serde_json::json!({
                    "type": "message", "id": "large-record", "parentId": null,
                    "message": { "role": "user", "content": "雪🦀".repeat(220_000) }
                }),
            ),
            kind: SessionEntryKind::Usage,
        }],
        next_older: Some("opaque-older".into()),
        continuity: None,
        source_bytes: 1_540_000,
        scanned_bytes: 1_550_000,
    };
    let server_page = page.clone();
    let expected_key = key.clone();
    let (client, server) = pair(move |mut lane, session| {
        let call = request(&mut lane, &session);
        assert_eq!(call.name.as_str(), OPERATION_QUERY);
        let decoded: WireQueryRequest = serde_json::from_value(call.arguments.clone()).unwrap();
        let query = Query::try_from(decoded.query).unwrap();
        assert!(
            matches!(query, Query::SessionHistoryPage { session, before: Some(token), anchor: None, .. } if session == expected_key && token == "opaque-before")
        );
        let result = QueryResult::SessionHistoryPage(Arc::new(server_page));
        let encoded = serde_json::to_vec(&WireQueryResult::try_from(&result).unwrap()).unwrap();
        let capacity = HistoryData::fragment_capacity(&session.limits, ChannelId::CONTROL);
        assert!(encoded.len() > capacity);
        let mut offset = 0;
        for bytes in encoded.chunks(capacity).chain(std::iter::once(&[][..])) {
            lane.send(
                &HistoryData {
                    sequence: call.id.sequence,
                    offset,
                    bytes,
                }
                .encode(ChannelId::CONTROL, &session.limits)
                .unwrap(),
            )
            .unwrap();
            offset += bytes.len() as u64;
        }
    });
    let result = execute_query(
        &client,
        &workspace.to_api().unwrap(),
        77,
        &Query::SessionHistoryPage {
            session: key.clone(),
            before: Some("opaque-before".into()),
            anchor: None,
            strict_anchor: false,
        },
    )
    .unwrap();
    let QueryResult::SessionHistoryPage(actual) = result else {
        panic!("wrong query result")
    };
    assert_eq!(actual.session, key);
    assert_eq!(actual.service, page.service);
    assert_eq!(actual.incarnation, 9);
    assert_eq!(actual.view, page.view);
    assert_eq!(actual.next_older, page.next_older);
    assert_eq!(actual.entries, page.entries);
    server.join().unwrap();
    client.disconnect("test complete");
}

#[test]
fn session_snapshot_is_not_queued_behind_slow_discovery() {
    let backend = BackendId::parse("query-scheduling-test").unwrap();
    let workspace = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::parse("workspace").unwrap(),
    };
    let service = ServiceId { backend, epoch: 1 };
    let (entered, observed) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let gate = Arc::new(Mutex::new(gate));
    let queries = Queries::start_async(
        RequestSequence::new(service),
        NonZeroUsize::new(2).unwrap(),
        Arc::new(move |sequence, query| {
            let entered = entered.clone();
            let gate = gate.clone();
            Box::pin(async move {
                crate::async_runtime::spawn_blocking(move || {
                    entered
                        .send((sequence, matches!(query, Query::Session { .. })))
                        .unwrap();
                    if matches!(query, Query::DiscoverSessions { .. }) {
                        gate.lock().unwrap().recv().unwrap();
                    }
                    Ok(QueryResult::Sessions(Vec::new()))
                })
                .await
                .unwrap()
            })
        }),
    );
    let discovery = queries
        .submit(Query::DiscoverSessions {
            workspace: workspace.clone(),
        })
        .unwrap();
    let (discovery_sequence, _) = observed.recv_timeout(Duration::from_secs(1)).unwrap();
    let summary = queries
        .submit(Query::Session {
            session: SessionKey {
                workspace,
                session: SessionId::new("new-session"),
            },
        })
        .unwrap();
    let before_release = observed.recv_timeout(Duration::from_secs(1));
    // Always release/join the earlier request, even when the regression fails.
    release.send(()).unwrap();
    assert!(matches!(
        discovery.wait_timeout(Duration::from_secs(1)).unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(matches!(
        summary.wait_timeout(Duration::from_secs(1)).unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let (summary_sequence, is_session) =
        before_release.expect("session summary was blocked behind discovery");
    assert!(is_session);
    assert_ne!(
        summary_sequence, discovery_sequence,
        "both lanes must share correlation IDs"
    );
}
