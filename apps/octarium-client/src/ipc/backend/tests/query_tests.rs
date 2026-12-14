use std::{num::NonZeroUsize, time::Duration};

use octarium_api::{RequestPoll, SessionKey};
use octarium_domain::SessionId;

use super::test_imports::*;

#[test]
fn count_bounded_history_page_roundtrips_in_fragments() {
    use octarium_api::SessionHistoryPage;
    use octarium_domain::session::history::{EntryMeta, SessionEntry, SessionEntryKind};
    use octarium_protocol::{ChannelId, HistoryData};
    use octarium_transport::Transport as _;
    use octarium_wire::catalog::{OPERATION_QUERY, WireQueryRequest, WireQueryResult};

    use super::permission_tests::{pair, request, workspace};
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
    let queries = Queries::start(
        RequestSequence::new(page.service.clone()),
        NonZeroUsize::MIN,
        client.requests.clone(),
        workspace.to_api().unwrap(),
        request_failed,
        crate::logging::history_query,
    );
    let result = queries
        .submit(Query::SessionHistoryPage {
            session: key.clone(),
            before: Some("opaque-before".into()),
            anchor: None,
            strict_anchor: false,
        })
        .unwrap();
    let RequestPoll::Ready(Ok(result)) = result.wait_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("history query did not complete");
    };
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
