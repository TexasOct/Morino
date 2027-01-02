use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use morino_api::{
    BackendId, ServiceId, SessionHistoryPage, WorkspaceKey,
    snapshots::{OpeningSnapshot, ReadingWindow},
};
use morino_domain::{
    self as domain, ConversationSnapshot, ConversationState, SessionId,
    session::{
        conversation::HistoryApplyMode,
        event::SessionEvent,
        history::{CanonicalEntryKind, EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{ContentBlock, MessageRole, NormalizedMessage},
    },
    settings::locale::SupportedLocale,
    workspace::WorkspaceId,
};
use serde_json::json;

use super::*;

fn identity() -> (ServiceId, SessionKey) {
    let backend = BackendId::parse("paging").unwrap();
    let service = ServiceId {
        backend: backend.clone(),
        epoch: 1,
    };
    let key = SessionKey {
        workspace: WorkspaceKey {
            backend,
            workspace: WorkspaceId::parse("workspace").unwrap(),
        },
        session: SessionId("session".into()),
    };
    (service, key)
}

fn entry(id: &str, parent: Option<&str>) -> SessionEntry {
    let mut message = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text(id.into())],
        json!({"id": id}),
    );
    message.source_entry_id = Some(id.into());
    SessionEntry {
        meta: EntryMeta::new(
            Some(id.into()),
            parent.map(str::to_owned),
            None,
            json!({"id": id}),
        ),
        kind: SessionEntryKind::Message(message),
    }
}

fn page(
    key: &SessionKey,
    service: &ServiceId,
    incarnation: u64,
    entries: Vec<SessionEntry>,
    next_older: Option<&str>,
) -> SessionHistoryPage {
    SessionHistoryPage {
        session: key.clone(),
        service: service.clone(),
        incarnation,
        view: "view".into(),
        entries,
        next_older: next_older.map(str::to_owned),
        continuity: None,
        source_bytes: 0,
        scanned_bytes: 0,
    }
}

fn lane(key: &SessionKey, service: &ServiceId) -> PagedSession {
    PagedSession::new(key.clone(), service.clone(), 1, 7)
}

fn ids(session: &PagedSession) -> Vec<&str> {
    session
        .entries
        .iter()
        .map(|entry| entry.meta.id.as_deref().unwrap())
        .collect()
}

#[test]
fn an_older_page_slides_a_full_window_instead_of_being_dropped() {
    let (service, key) = identity();
    let mut lane = lane(&key, &service);
    let full: Vec<_> = (0..MAX_WINDOW_ENTRIES)
        .map(|index| entry(&format!("m{index:05}"), None))
        .collect();
    lane.apply_page(page(&key, &service, 1, full, Some("cursor-0")))
        .unwrap();
    assert_eq!(lane.entries.len(), MAX_WINDOW_ENTRIES);

    // A page that does not fit still reaches the window: the newest end slides
    // into the parked segment instead of the page being discarded, so the
    // cursor keeps making progress.
    let older: Vec<_> = (0..16)
        .map(|index| entry(&format!("p{index:05}"), None))
        .collect();
    lane.apply_page(page(&key, &service, 1, older, Some("cursor-1")))
        .unwrap();

    assert_eq!(ids(&lane)[0], "p00000");
    assert_eq!(ids(&lane)[16..20], ["m00000", "m00001", "m00002", "m00003"]);
    assert_eq!(lane.entries.len(), MAX_WINDOW_ENTRIES);
    assert_eq!(lane.parked.len(), 16);
    assert!(!lane.tail_detached);
    assert!(lane.has_newer());
    assert_eq!(lane.next_older.as_deref(), Some("cursor-1"));
}

#[test]
fn a_newer_demand_returns_over_parked_history_without_a_page_read() {
    let (service, key) = identity();
    let mut lane = lane(&key, &service);
    let full: Vec<_> = (0..MAX_WINDOW_ENTRIES)
        .map(|index| entry(&format!("m{index:05}"), None))
        .collect();
    lane.apply_page(page(&key, &service, 1, full, Some("cursor-0")))
        .unwrap();
    let older: Vec<_> = (0..16)
        .map(|index| entry(&format!("p{index:05}"), None))
        .collect();
    lane.apply_page(page(&key, &service, 1, older, Some("cursor-1")))
        .unwrap();
    let revision = lane.revision;

    assert!(lane.slide_newer(4));
    assert_eq!(
        ids(&lane)[MAX_WINDOW_ENTRIES - 4..],
        ["m04080", "m04081", "m04082", "m04083"]
    );
    assert_eq!(lane.parked.len(), 12);
    assert_eq!(lane.revision, revision + 1);
    // The older cursor is untouched: sliding back toward the tail never sends a
    // page read.
    assert_eq!(lane.next_older.as_deref(), Some("cursor-1"));
    // Four more returns exhaust the parked segment and end the newer side.
    assert!(lane.slide_newer(4096));
    assert!(lane.parked.is_empty());
    assert!(!lane.has_newer());
    assert!(!lane.slide_newer(4096));
}

#[test]
fn tail_page_installs_and_advances_the_cursor() {
    let (service, key) = identity();
    let mut lane = lane(&key, &service);
    lane.apply_page(page(
        &key,
        &service,
        1,
        vec![entry("one", Some("zero")), entry("two", Some("one"))],
        Some("older"),
    ))
    .unwrap();

    assert_eq!(ids(&lane), ["one", "two"]);
    assert_eq!(lane.next_older.as_deref(), Some("older"));
    assert_eq!(lane.pages, 1);
}

#[test]
fn older_page_prepends_without_duplicating_the_overlap() {
    let (service, key) = identity();
    let mut lane = lane(&key, &service);
    lane.apply_page(page(
        &key,
        &service,
        1,
        vec![entry("one", Some("zero")), entry("two", Some("one"))],
        Some("older"),
    ))
    .unwrap();
    lane.apply_page(page(
        &key,
        &service,
        1,
        vec![entry("zero", None), entry("one", Some("zero"))],
        None,
    ))
    .unwrap();

    assert_eq!(ids(&lane), ["zero", "one", "two"]);
    assert_eq!(lane.next_older, None);
    assert_eq!(lane.pages, 2);
}

#[test]
fn a_page_from_another_reader_never_replaces_the_prefix() {
    let (service, key) = identity();
    let mut lane = lane(&key, &service);
    lane.apply_page(page(
        &key,
        &service,
        1,
        vec![entry("one", None)],
        Some("older"),
    ))
    .unwrap();

    assert!(
        lane.apply_page(page(&key, &service, 2, vec![entry("intruder", None)], None,))
            .is_err()
    );
    assert_eq!(ids(&lane), ["one"]);
    assert_eq!(lane.next_older.as_deref(), Some("older"));
}

#[test]
fn projection_joins_the_paged_prefix_to_the_snapshot() {
    let (service, key) = identity();
    let mut snapshot = crate::controller::input::drafts::composer::test_snapshot(&key);
    snapshot.reading_window = Some(ReadingWindow {
        timeline_start: 0,
        omitted_entries: 2,
    });
    snapshot.conversation.leaf_id = Some("two".into());
    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
    let mut lane = lane(&key, &service);
    // A paused reader keeps its paged window; following would release it.
    lane.navigation.following = false;
    lane.apply_page(page(
        &key,
        &service,
        1,
        vec![entry("one", None), entry("two", Some("one"))],
        None,
    ))
    .unwrap();
    pager.sessions.insert(key.clone(), lane);

    let (rows, namespace) = pager.project(&key, &service, &snapshot).unwrap();

    assert!(!rows.is_empty());
    assert_ne!(namespace, 0);
}

#[test]
fn retain_discards_removed_sessions() {
    let (service, key) = identity();
    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
    pager.sessions.insert(key.clone(), lane(&key, &service));

    pager.retain(&HashSet::new());

    assert!(pager.sessions.is_empty());
}

#[test]
fn live_projection_creates_a_lane_before_any_page() {
    let (service, key) = identity();
    let snapshot = crate::controller::input::drafts::composer::test_snapshot(&key);
    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);

    let (rows, namespace) = pager.project(&key, &service, &snapshot).unwrap();

    assert!(rows.is_empty());
    assert_ne!(namespace, 0);
    assert_eq!(pager.view(&key).unwrap().pages, 0);
    assert!(!pager.view(&key).unwrap().has_older);

    let snapshot = paging_snapshot(&key);
    assert!(pager.project(&key, &service, &snapshot).is_some());
    assert!(pager.view(&key).unwrap().has_older);

    // Paging is a paused-reading feature: a following lane projects the live
    // window and releases any paged prefix.
    let lane = pager.sessions.get_mut(&key).unwrap();
    lane.navigation.following = false;
    lane.apply_page(page(&key, &service, 1, vec![entry("oldest", None)], None))
        .unwrap();
    assert!(pager.project(&key, &service, &snapshot).is_some());
    assert!(
        !pager.view(&key).unwrap().has_older,
        "the cursor is exhausted"
    );
}

#[test]
fn a_changed_source_view_preserves_the_prefix_until_a_connected_tail_arrives() {
    let (service, key) = identity();
    let mut lane = lane(&key, &service);
    lane.apply_page(page(
        &key,
        &service,
        1,
        vec![entry("one", None)],
        Some("older"),
    ))
    .unwrap();

    let mut changed = page(&key, &service, 1, vec![entry("other", None)], None);
    changed.view = "rewritten".into();

    assert_eq!(
        lane.apply_page(changed.clone()).unwrap_err().code,
        ErrorCode::HistoryResetRequired
    );
    assert_eq!(
        lane.install_page(changed, true).unwrap_err().code,
        ErrorCode::HistoryResetRequired
    );
    let mut reused_id = page(
        &key,
        &service,
        1,
        vec![entry("one", Some("different-parent"))],
        None,
    );
    reused_id.view = "rewritten".into();
    assert_eq!(
        lane.install_page(reused_id, true).unwrap_err().code,
        ErrorCode::HistoryResetRequired,
        "a reused native ID is not proof of an unchanged record"
    );
    assert_eq!(ids(&lane), ["one"]);
    assert_eq!(lane.pages, 1);
    assert_eq!(lane.revision, 1);
    assert_eq!(lane.next_older.as_deref(), Some("older"));

    let mut recovered = page(&key, &service, 1, vec![entry("one", None)], None);
    recovered.view = "rewritten".into();
    lane.install_page(recovered, true).unwrap();
    assert_eq!(ids(&lane), ["one"]);
    assert_eq!(lane.view.as_deref(), Some("rewritten"));
    assert_eq!(lane.next_older, None);
}

#[test]
fn parking_and_opening_epoch_changes_keep_the_reading_but_drop_pending_io() {
    let (service, key) = identity();
    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
    let mut snapshot = paging_snapshot(&key);
    snapshot.summary.session_file = Some("first.jsonl".into());
    let (_, namespace) = pager.project(&key, &service, &snapshot).unwrap();
    let session = pager.sessions.get_mut(&key).unwrap();
    session.read = ReadState::Waiting {
        due: pager.clock.now(),
        generation: 1,
        direction: HistoryRequest::Tail,
        retry_spent: false,
    };
    pager.park(&key);
    assert!(matches!(pager.sessions[&key].read, ReadState::Idle));
    assert_eq!(pager.parked(&key, &service).unwrap().1, namespace);

    snapshot.opening = Some(OpeningSnapshot {
        incarnation: 2,
        history_loading: false,
        history_error: None,
        source_revision: 0,
    });
    pager.fence_source(&snapshot);
    pager.fence_read(&snapshot);
    assert_eq!(pager.sessions[&key].incarnation, 2);
    assert_eq!(
        pager.project(&key, &service, &snapshot).unwrap().1,
        namespace
    );

    snapshot.summary.session_file = Some("replacement.jsonl".into());
    pager.fence_source(&snapshot);
    assert!(pager.parked(&key, &service).is_none());
    assert_ne!(
        pager.project(&key, &service, &snapshot).unwrap().1,
        namespace
    );
}

#[test]
fn locale_reaches_the_saved_history_projector() {
    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
    let locale = SupportedLocale::ZhCn;

    assert!(pager.set_locale(locale));
    assert!(!pager.set_locale(locale));
}

#[test]
fn new_session_first_message_with_omitted_headers_or_markers_has_no_earlier_history() {
    let (service, key) = identity();
    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);

    // Case 1: Brand-new session on first live message before canonical commit.
    let mut live_only = crate::controller::input::drafts::composer::test_snapshot(&key);
    live_only.reading_window = Some(ReadingWindow {
        timeline_start: 0,
        omitted_entries: 2,
    });
    live_only.conversation.timeline = vec![domain::TimelineItem::Message(NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("hello".into())],
        json!({}),
    ))];
    pager.project(&key, &service, &live_only).unwrap();
    assert!(!pager.view(&key).unwrap().has_older);

    // Case 2: First committed message chained back to model_change (root) via metadata.
    let mut rooted = crate::controller::input::drafts::composer::test_snapshot(&key);
    rooted.reading_window = Some(ReadingWindow {
        timeline_start: 0,
        omitted_entries: 1,
    });
    let first_msg = entry("user-1", Some("thinking-1"));
    let SessionEntryKind::Message(message) = first_msg.kind else {
        unreachable!();
    };
    rooted.conversation.timeline = vec![domain::TimelineItem::HistoryMessage(message)];
    rooted.conversation.history_entries = vec![
        EntryMeta::new(Some("model-1".into()), None, None, json!({})),
        EntryMeta::new(
            Some("thinking-1".into()),
            Some("model-1".into()),
            None,
            json!({}),
        ),
        first_msg.meta,
    ];
    pager.project(&key, &service, &rooted).unwrap();
    assert!(!pager.view(&key).unwrap().has_older);

    // Case 3: First committed message after a leading live message or marker
    // when non-timeline entries sit in omitted_entries.
    let mut live_head = crate::controller::input::drafts::composer::test_snapshot(&key);
    live_head.reading_window = Some(ReadingWindow {
        timeline_start: 0,
        omitted_entries: 2,
    });
    let live_user = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("hello".into())],
        json!({}),
    );
    let committed_reply = entry("assistant-1", Some("user-1"));
    let SessionEntryKind::Message(reply_msg) = committed_reply.kind else {
        unreachable!();
    };
    live_head.conversation.timeline = vec![
        domain::TimelineItem::Message(live_user),
        domain::TimelineItem::HistoryMessage(reply_msg),
    ];
    live_head.conversation.history_entries = vec![committed_reply.meta];
    pager.project(&key, &service, &live_head).unwrap();
    assert!(!pager.view(&key).unwrap().has_older);

    // Case 4: Leading root model marker followed by a live message and a
    // committed reply whose intermediate parent is live.
    let mut marker_head = crate::controller::input::drafts::composer::test_snapshot(&key);
    marker_head.reading_window = Some(ReadingWindow {
        timeline_start: 0,
        omitted_entries: 1,
    });
    let live_user_after_marker = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("hello".into())],
        json!({}),
    );
    let reply_after_marker = entry("assistant-2", Some("user-2"));
    let SessionEntryKind::Message(reply_msg_2) = reply_after_marker.kind else {
        unreachable!();
    };
    marker_head.conversation.timeline = vec![
        domain::TimelineItem::Marker(domain::TimelineMarker {
            id: "model-root:model".into(),
            kind: domain::MarkerKind::ModelChange,
            title: "Model changed".into(),
            detail: None,
            state: None,
            raw: None,
            source: domain::TimelineSource::History,
        }),
        domain::TimelineItem::Message(live_user_after_marker),
        domain::TimelineItem::HistoryMessage(reply_msg_2),
    ];
    marker_head.conversation.history_entries = vec![
        EntryMeta::new(Some("model-root".into()), None, None, json!({})),
        reply_after_marker.meta,
    ];
    pager.project(&key, &service, &marker_head).unwrap();
    assert!(!pager.view(&key).unwrap().has_older);
}

#[test]
fn unclipped_snapshot_with_unlinked_parent_reports_no_earlier_history() {
    let (service, key) = identity();
    for omitted_entries in [0, 1] {
        let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
        let mut snapshot = crate::controller::input::drafts::composer::test_snapshot(&key);
        snapshot.reading_window = Some(ReadingWindow {
            timeline_start: 0,
            omitted_entries,
        });
        let first = entry("first-msg", Some("hidden-control"));
        let SessionEntryKind::Message(message) = first.kind else {
            unreachable!();
        };
        snapshot.conversation.timeline = vec![domain::TimelineItem::HistoryMessage(message)];
        snapshot.conversation.history_entries = vec![first.meta];
        pager.project(&key, &service, &snapshot).unwrap();
        assert!(!pager.view(&key).unwrap().has_older);
    }
}

#[test]
fn strict_tail_anchored_at_first_retained_entry_accepts_empty_eof_page() {
    let (service, key) = identity();
    let mut lane = lane(&key, &service);
    lane.entries = vec![entry("first", Some("hidden-predecessor"))];
    lane.tail_available = true;
    lane.tail_anchor = Some("first".into());

    lane.install_older_page(
        page(&key, &service, 1, Vec::new(), None),
        true,
        true,
        &[],
        |_| None,
    )
    .expect("empty strict page before first entry confirms EOF");

    assert_eq!(ids(&lane), ["first"]);
    assert_eq!(lane.pages, 1);
    assert_eq!(lane.next_older, None);
    assert!(!lane.stale);
    assert!(!lane.has_older());
}

#[test]
fn an_anchored_tail_reopen_merges_a_seeded_window_instead_of_resetting() {
    let (service, key) = identity();
    let mut lane = lane(&key, &service);
    // The client seeded its list from a publication after jumping to latest.
    lane.apply_page(page(
        &key,
        &service,
        1,
        vec![entry("b", Some("a")), entry("c", Some("b"))],
        None,
    ))
    .unwrap();
    // The anchored tail read carries older context plus the seeded messages,
    // which is not an exact suffix of the retained window.
    lane.apply_page(page(
        &key,
        &service,
        1,
        vec![
            entry("a", None),
            entry("b", Some("a")),
            entry("c", Some("b")),
        ],
        Some("older"),
    ))
    .expect("an anchored reopen merges by id instead of resetting");
    assert_eq!(ids(&lane), ["a", "b", "c"]);
}

#[test]
fn parked_paged_lanes_survive_a_workspace_switch() {
    let (service, key) = identity();
    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
    let mut paged = lane(&key, &service);
    paged
        .apply_page(page(
            &key,
            &service,
            1,
            vec![entry("one", None), entry("two", Some("one"))],
            Some("older"),
        ))
        .unwrap();
    pager.sessions.insert(key.clone(), paged);

    let other = SessionKey {
        session: SessionId("idle".into()),
        ..key.clone()
    };
    pager.sessions.insert(other.clone(), lane(&other, &service));

    pager.retain(&HashSet::new());
    assert!(
        pager.sessions.contains_key(&key),
        "a parked reading keeps its committed list across a workspace switch"
    );
    assert!(
        !pager.sessions.contains_key(&other),
        "a lane that owns no content is still dropped"
    );
}

#[test]
fn reaching_the_live_tail_keeps_the_paged_window() {
    let (service, key) = identity();
    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
    let mut lane = lane(&key, &service);
    lane.navigation.following = false;
    lane.apply_page(page(
        &key,
        &service,
        1,
        vec![entry("one", None), entry("two", Some("one"))],
        Some("older"),
    ))
    .unwrap();
    pager.sessions.insert(key.clone(), lane);

    let follow = |pager: &mut HistoryPager, sequence: u64| {
        pager
            .navigate(
                &key,
                crate::message::navigation::NavigationIntent {
                    namespace: 0,
                    sequence,
                    action: crate::message::navigation::Navigation::Follow(true),
                },
            )
            .unwrap()
    };
    let revision = pager.sessions[&key].revision;
    for sequence in 1..=2 {
        assert!(follow(&mut pager, sequence));
        let lane = &pager.sessions[&key];
        assert!(lane.navigation.following);
        assert_eq!(
            lane.entries.len(),
            2,
            "reaching the tail must not drop older rows"
        );
        assert_eq!(lane.pages, 1);
        assert!(lane.next_older.is_some());
        assert_eq!(
            lane.revision, revision,
            "following must not reset the history cache"
        );
    }

    assert!(
        pager
            .navigate(
                &key,
                crate::message::navigation::NavigationIntent {
                    namespace: 0,
                    sequence: 3,
                    action: crate::message::navigation::Navigation::JumpLatest,
                }
            )
            .unwrap()
    );
    let lane = &pager.sessions[&key];
    assert!(lane.entries.is_empty());
    assert_eq!(lane.pages, 0);
    assert!(lane.next_older.is_none());
    assert!(lane.revision > revision);
}

#[test]
fn jump_latest_preserves_committed_entries_when_pages_are_unsupported_and_unpaged() {
    let (service, key) = identity();
    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
    let mut lane = lane(&key, &service);
    lane.navigation.following = false;
    lane.entries = vec![entry("e-1", None), entry("e-2", Some("e-1"))];
    lane.pages_unsupported = true;
    pager.sessions.insert(key.clone(), lane);
    assert_eq!(pager.sessions[&key].entries.len(), 2);

    assert!(
        pager
            .navigate(
                &key,
                crate::message::navigation::NavigationIntent {
                    namespace: 0,
                    sequence: 9,
                    action: crate::message::navigation::Navigation::JumpLatest,
                }
            )
            .unwrap()
    );
    let lane = &pager.sessions[&key];
    assert_eq!(
        lane.entries.len(),
        2,
        "unpaged unsupported session must not drop older committed entries on JumpLatest"
    );
    assert!(lane.navigation.following);
    assert_eq!(lane.navigation.latest_revision, 9);
    assert_eq!(lane.navigation_sequence, 9);
    assert_eq!(lane.pages, 0);
    assert!(lane.pages_unsupported);
}

#[test]
fn unsupported_before_confirmed_history_clears_once_confirmed_history_arrives() {
    let (service, key) = identity();
    let mut lane = lane(&key, &service);
    let mut unconfirmed = paging_snapshot(&key);
    unconfirmed.conversation.leaf_id = None;
    unconfirmed.conversation.history_entries.clear();

    lane.update_tail(&unconfirmed);
    lane.record_failure(BackendError::new(
        ErrorCode::Unsupported,
        "no confirmed entries yet",
    ));
    assert!(lane.pages_unsupported);
    assert!(lane.pages_unsupported_before_confirmation);
    assert!(!lane.has_older());

    // Still unconfirmed -> stays retired without looping.
    lane.update_tail(&unconfirmed);
    assert!(lane.pages_unsupported);

    // Confirmed history arrives -> clears provisional unsupported latch.
    let mut confirmed = paging_snapshot(&key);
    confirmed.conversation.leaf_id = Some("e-2".into());
    let mut meta = EntryMeta::new(Some("e-2".into()), Some("e-1".into()), None, json!({}));
    meta.canonical_kind = CanonicalEntryKind::Message;
    confirmed.conversation.history_entries = vec![meta];
    lane.update_tail(&confirmed);
    assert!(!lane.pages_unsupported);
    assert!(!lane.pages_unsupported_before_confirmation);
    assert!(lane.has_older());

    // Unsupported AFTER confirmed history stays permanently retired.
    lane.record_failure(BackendError::new(
        ErrorCode::Unsupported,
        "adapter has no page port",
    ));
    assert!(lane.pages_unsupported);
    assert!(!lane.pages_unsupported_before_confirmation);
    lane.update_tail(&confirmed);
    assert!(lane.pages_unsupported);
}

#[test]
fn durable_view_epoch_change_rearms_cold_eof_on_same_incarnation() {
    let (service, key) = identity();
    let mut pager = HistoryPager::default();

    let mut initial = paging_snapshot(&key);
    initial.conversation.durable_view.epoch = 1;
    pager.project(&key, &service, &initial);

    let lane = pager.sessions.get_mut(&key).unwrap();
    lane.pages = 1;
    lane.next_older = None;
    lane.stale = false;
    lane.entries = vec![entry("e500", Some("e499")), entry("e501", Some("e500"))];
    assert!(!lane.has_older());

    // Authoritative replacement advances durable_view.epoch on the same incarnation.
    let mut expanded = initial.clone();
    expanded.conversation.durable_view.epoch = 2;
    pager.project(&key, &service, &expanded);

    let lane = pager.sessions.get(&key).unwrap();
    assert!(lane.stale);
    assert!(lane.has_older());
}

#[test]
fn committed_projection_keeps_work_durations_at_their_segment_boundaries() {
    let (service, key) = identity();
    let mut snapshot = crate::controller::input::drafts::composer::test_snapshot(&key);

    let msg = |id: &str, role: MessageRole, text: &str, blocks: Vec<ContentBlock>| {
        let mut message = NormalizedMessage::new(role, blocks, json!({"id": id}));
        message.source_entry_id = Some(id.into());
        message.producer_message_id = Some(format!("producer-{id}"));
        let _ = text;
        message
    };
    let saved = |id: &str, parent: Option<&str>, message: NormalizedMessage| SessionEntry {
        meta: EntryMeta::new(
            Some(id.into()),
            parent.map(str::to_owned),
            None,
            json!({"id": id}),
        ),
        kind: SessionEntryKind::Message(message),
    };

    let t0 = Instant::now();
    let mut state = ConversationState::default();
    // Simulate a live turn where every message was committed and absorbed into
    // `committed`, plus a prior finished turn and a live turn after a new prompt.
    let u1 = msg(
        "u1",
        MessageRole::User,
        "first prompt",
        vec![ContentBlock::Text("first prompt".into())],
    );
    let a1 = msg(
        "a1",
        MessageRole::Assistant,
        "",
        vec![
            ContentBlock::Thinking("thinking".into()),
            ContentBlock::Text("first answer".into()),
        ],
    );
    let u2 = msg(
        "u2",
        MessageRole::User,
        "steered prompt",
        vec![ContentBlock::Text("steered prompt".into())],
    );
    let a2 = msg(
        "a2",
        MessageRole::Assistant,
        "second answer",
        vec![ContentBlock::Text("second answer".into())],
    );
    let u3 = msg(
        "u3",
        MessageRole::User,
        "开始修复",
        vec![ContentBlock::Text("开始修复".into())],
    );

    // Build turn 1 (9m 10s), turn 2 (11m 45s), and active turn 3 (live timer).
    state.start_work(t0);
    state.apply(SessionEvent::MessageEnd {
        message: u1.clone(),
    });
    state.apply(SessionEvent::MessageEnd {
        message: a1.clone(),
    });
    state.apply(SessionEvent::AgentEnd { will_retry: false });
    state.apply(SessionEvent::AgentSettled);
    state.finish_work(t0 + Duration::from_secs(9 * 60 + 10));

    state.start_work(t0 + Duration::from_secs(600));
    state.apply(SessionEvent::MessageEnd {
        message: u2.clone(),
    });
    state.apply(SessionEvent::MessageEnd {
        message: a2.clone(),
    });
    state.apply(SessionEvent::AgentEnd { will_retry: false });
    state.apply(SessionEvent::AgentSettled);
    state.finish_work(t0 + Duration::from_secs(600 + 11 * 60 + 45));

    // Commit history entries (simulating HistoryBatch / EntryAppended before & after),
    // leaving WorkDuration(9m 10s) and WorkDuration(11m 45s) at their segment ends.
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![
                saved("u1", None, u1.clone()),
                saved("a1", Some("u1"), a1.clone()),
                saved("u2", Some("a1"), u2.clone()),
                saved("a2", Some("u2"), a2.clone()),
                saved("u3", Some("a2"), u3.clone()),
            ],
            leaf_id: Some("u3".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    state.start_work(t0 + Duration::from_secs(1400));

    snapshot.conversation = ConversationSnapshot::from(&state);
    snapshot.transcript.sources = 1;

    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
    let (rows, _) = pager.project(&key, &service, &snapshot).unwrap();

    let summary: Vec<String> = rows
        .iter()
        .map(|row| {
            if row.work_footer {
                if row.work_started_at.is_some() {
                    "live_timer".into()
                } else {
                    format!("worked:{}", row.title)
                }
            } else if row.group {
                "group".into()
            } else {
                let text = row
                    .sections
                    .iter()
                    .map(|s| s.text.as_ref())
                    .collect::<Vec<_>>()
                    .join("|");
                format!("{:?}:{text}", row.presentation)
            }
        })
        .collect();

    assert_eq!(
        summary,
        vec![
            "User:first prompt",
            "group",
            "Assistant:first answer",
            "worked:Worked for 9m 10s",
            "User:steered prompt",
            "Assistant:second answer",
            "worked:Worked for 11m 45s",
            "User:开始修复",
            "live_timer",
        ]
    );
}

#[test]
fn committed_projection_does_not_misalign_work_duration_sequence_ahead_of_operations() {
    let (service, key) = identity();
    let mut snapshot = crate::controller::input::drafts::composer::test_snapshot(&key);

    let msg = |id: &str, role: MessageRole, blocks: Vec<ContentBlock>| {
        let mut message = NormalizedMessage::new(role, blocks, json!({"id": id}));
        message.source_entry_id = Some(id.into());
        message.producer_message_id = Some(format!("producer-{id}"));
        message
    };
    let saved = |id: &str, parent: Option<&str>, message: NormalizedMessage| SessionEntry {
        meta: EntryMeta::new(
            Some(id.into()),
            parent.map(str::to_owned),
            None,
            json!({"id": id}),
        ),
        kind: SessionEntryKind::Message(message),
    };

    let t0 = Instant::now();
    let mut state = ConversationState::default();
    let u1 = msg(
        "u1",
        MessageRole::User,
        vec![ContentBlock::Text("design multi-daemon".into())],
    );
    let a1 = msg(
        "a1",
        MessageRole::Assistant,
        vec![
            ContentBlock::Thinking("step 1".into()),
            ContentBlock::ToolCall {
                id: "call-1".into(),
                name: "read".into(),
                arguments: json!({"path":"a.rs"}).into(),
                argument_buffer: String::new(),
            },
        ],
    );
    let mut tr1 = msg(
        "tr1",
        MessageRole::ToolResult,
        vec![ContentBlock::Text("file contents".into())],
    );
    tr1.tool_call_id = Some("call-1".into());
    tr1.tool_name = Some("read".into());
    let a2 = msg(
        "a2",
        MessageRole::Assistant,
        vec![ContentBlock::Text("final markdown".into())],
    );

    // Live observations assign sequential observation_sequence values: u1 < a1 < tr1 < a2 < WorkDuration.
    state.start_work(t0);
    state.apply(SessionEvent::MessageEnd {
        message: u1.clone(),
    });
    state.apply(SessionEvent::MessageEnd {
        message: a1.clone(),
    });
    state.apply(SessionEvent::MessageEnd {
        message: tr1.clone(),
    });
    state.apply(SessionEvent::MessageEnd {
        message: a2.clone(),
    });
    state.apply(SessionEvent::AgentEnd { will_retry: false });
    state.apply(SessionEvent::AgentSettled);
    state.finish_work(t0 + Duration::from_secs(8 * 60 + 5));

    state.apply_history_batch(
        HistoryBatch {
            entries: vec![
                saved("u1", None, u1),
                saved("a1", Some("u1"), a1),
                saved("tr1", Some("a1"), tr1),
                saved("a2", Some("tr1"), a2),
            ],
            leaf_id: Some("a2".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    snapshot.conversation = ConversationSnapshot::from(&state);
    snapshot.transcript.sources = 1;

    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
    let (rows, _) = pager.project(&key, &service, &snapshot).unwrap();
    let summary: Vec<String> = rows
        .iter()
        .map(|row| {
            if row.work_footer {
                row.title.clone()
            } else if row.group {
                "group".into()
            } else {
                let text = row
                    .sections
                    .iter()
                    .map(|s| s.text.as_ref())
                    .collect::<Vec<_>>()
                    .join("|");
                format!("{:?}:{text}", row.presentation)
            }
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            "User:design multi-daemon",
            "group",
            "Assistant:final markdown",
            "Worked for 8m 5s",
        ]
    );
}

#[test]
fn window_byte_trimmers_preserve_min_keep_and_order() {
    let sized_entry = |id: &str, payload: usize| -> SessionEntry {
        let mut msg = NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text("x".repeat(payload))],
            json!({"id": id}),
        );
        msg.source_entry_id = Some(id.into());
        SessionEntry {
            meta: EntryMeta::new(Some(id.into()), None, None, json!({"id": id})),
            kind: SessionEntryKind::Message(msg),
        }
    };

    // Absorb trimmer: drops parked front first, preserving parked back (followed tail).
    let mut entries = vec![sized_entry("e1", 1_000), sized_entry("e2", 1_000)];
    let mut parked = VecDeque::from([
        sized_entry("p1", 1_000),
        sized_entry("p2", 1_000),
        sized_entry("p3", 1_000),
    ]);
    let one = estimate_entry_bytes(&entries[0]);
    window::trim_absorb_bytes(
        &mut entries,
        &mut parked,
        2,
        one * 3 + 64,
        estimate_entry_bytes,
    );
    let remaining_absorb: Vec<&str> = entries
        .iter()
        .chain(parked.iter())
        .map(|e| e.meta.id.as_deref().unwrap())
        .collect();
    assert_eq!(remaining_absorb, vec!["e1", "e2", "p3"]);

    // When parked empties, entries front is trimmed down to min_keep.
    window::trim_absorb_bytes(&mut entries, &mut parked, 1, one + 64, estimate_entry_bytes);
    let remaining_absorb_entries: Vec<&str> = entries
        .iter()
        .chain(parked.iter())
        .map(|e| e.meta.id.as_deref().unwrap())
        .collect();
    assert_eq!(remaining_absorb_entries, vec!["e2"]);

    // Prepend trimmer: drops parked back first, then entries back, returning detached count.
    let mut entries = vec![
        sized_entry("e1", 1_000),
        sized_entry("e2", 1_000),
        sized_entry("e3", 1_000),
    ];
    let mut parked = VecDeque::from([sized_entry("p1", 1_000), sized_entry("p2", 1_000)]);
    let detached = window::trim_prepend_bytes(
        &mut entries,
        &mut parked,
        2,
        one * 2 + 64,
        estimate_entry_bytes,
    );
    assert_eq!(detached, 3);
    let remaining_prepend: Vec<&str> = entries
        .iter()
        .chain(parked.iter())
        .map(|e| e.meta.id.as_deref().unwrap())
        .collect();
    assert_eq!(remaining_prepend, vec!["e1", "e2"]);
}

#[test]
fn history_pager_retain_two_tier_mru_eviction_sheds_projector_then_evicts_coldest() {
    let (service, base_key) = identity();
    let make_session = |name: &str| {
        let key = SessionKey {
            session: SessionId(name.into()),
            ..base_key.clone()
        };
        let mut snapshot = crate::controller::input::drafts::composer::test_snapshot(&key);
        let mut state = ConversationState::default();
        let mut msg = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("y".repeat(4_096))],
            json!({"id": name}),
        );
        msg.source_entry_id = Some(format!("m-{name}"));
        let saved = SessionEntry {
            meta: EntryMeta::new(Some(format!("m-{name}")), None, None, json!({})),
            kind: SessionEntryKind::Message(msg),
        };
        state.apply_history_batch(
            HistoryBatch {
                entries: vec![saved],
                leaf_id: Some(format!("m-{name}")),
                usage: None,
                hooks: vec![],
                hook_retention: None,
            },
            HistoryApplyMode::Full,
        );
        snapshot.conversation = ConversationSnapshot::from(&state);
        snapshot.transcript.sources = 1;
        (key, snapshot)
    };

    let (ka, sa) = make_session("a");
    let (kb, sb) = make_session("b");
    let (kc, sc) = make_session("c");

    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
    let (_, ns_a) = pager.project(&ka, &service, &sa).unwrap();
    assert_ne!(ns_a, 0);
    pager.project(&kb, &service, &sb).unwrap();
    pager.project(&kc, &service, &sc).unwrap();

    // Give A a small entry window without inflating last_accessed past B/C.
    let before_a_projector = pager.transcripts.estimated_bytes(&ka);
    assert!(before_a_projector > 0);
    let a_entries_only = pager.sessions[&ka].estimated_bytes();
    let b_total = pager.sessions[&kb].estimated_bytes() + pager.transcripts.estimated_bytes(&kb);
    let a_total = pager.sessions[&ka].estimated_bytes() + before_a_projector;

    // Tier 1: budget sits below (a_total + b_total) but above (a_entries_only + b_total),
    // so only coldest parked lane A sheds heavy projector caches while keeping namespace.
    pager.parked_budget_bytes = a_entries_only + b_total + 64;
    pager.max_parked_lanes = 32;
    assert!(pager.parked_budget_bytes < a_total + b_total);

    let live = HashSet::from([kc.clone()]);
    pager.retain(&live);
    assert!(pager.sessions.contains_key(&ka));
    assert!(pager.sessions.contains_key(&kb));
    assert!(pager.sessions.contains_key(&kc));
    assert_eq!(pager.sessions[&ka].namespace, ns_a);
    assert!(pager.sessions[&ka].rows.is_empty());
    assert!(pager.transcripts.estimated_bytes(&ka) < before_a_projector);

    // Re-projecting A restores its rows and preserves the disclosure namespace.
    let (restored_rows, restored_ns) = pager.project(&ka, &service, &sa).unwrap();
    assert_eq!(restored_ns, ns_a);
    assert!(!restored_rows.is_empty());

    // Make A coldest again, then force Tier 2 eviction of A while B fits under budget.
    pager.sessions.get_mut(&ka).unwrap().last_accessed = 0;
    pager.parked_budget_bytes = b_total + 1024;
    pager.max_parked_lanes = 1;
    pager.retain(&live);
    assert!(!pager.sessions.contains_key(&ka));
    assert_eq!(pager.transcripts.estimated_bytes(&ka), 0);
    assert!(pager.sessions.contains_key(&kb));
    assert!(pager.sessions.contains_key(&kc));
}

#[test]
fn detached_full_resync_before_paging_resets_seeded_entries_to_new_tail_anchor() {
    let (service, key) = identity();
    let make_snapshot = |ids: &[(&str, Option<&str>)], epoch: u64, omitted: u64| {
        let mut snapshot = crate::controller::input::drafts::composer::test_snapshot(&key);
        let mut state = ConversationState::default();
        let entries: Vec<SessionEntry> = ids
            .iter()
            .map(|(id, parent)| {
                let mut msg = NormalizedMessage::new(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text(format!("msg-{id}"))],
                    json!({"id": id}),
                );
                msg.source_entry_id = Some((*id).into());
                SessionEntry {
                    meta: EntryMeta::new(
                        Some((*id).into()),
                        parent.map(str::to_owned),
                        None,
                        json!({}),
                    ),
                    kind: SessionEntryKind::Message(msg),
                }
            })
            .collect();
        let leaf = ids.last().map(|(id, _)| (*id).to_owned());
        state.apply_history_batch(
            HistoryBatch {
                entries,
                leaf_id: leaf,
                usage: None,
                hooks: vec![],
                hook_retention: None,
            },
            HistoryApplyMode::Full,
        );
        snapshot.conversation = ConversationSnapshot::from(&state);
        snapshot.conversation.durable_view.epoch = epoch;
        snapshot.transcript.sources = epoch;
        snapshot.reading_window = Some(morino_api::snapshots::ReadingWindow {
            timeline_start: omitted,
            omitted_entries: omitted,
        });
        snapshot
    };

    let mut pager = HistoryPager::default().with_parked_budget(32, usize::MAX);
    // Cold pre-sync window with live-turn IDs (`pages == 0`).
    let cold = make_snapshot(
        &[("live-1", Some("live-0")), ("live-2", Some("live-1"))],
        1,
        5,
    );
    pager.project(&key, &service, &cold).unwrap();
    assert_eq!(pager.sessions[&key].pages, 0);
    assert_eq!(
        pager.sessions[&key]
            .entries
            .iter()
            .map(|e| e.meta.id.as_deref().unwrap())
            .collect::<Vec<_>>(),
        vec!["live-1", "live-2"]
    );
    assert_eq!(pager.sessions[&key].tail_anchor.as_deref(), Some("live-1"));

    // Latch `pages_unsupported` prior to epoch bump and confirm epoch bump clears it.
    pager.sessions.get_mut(&key).unwrap().pages_unsupported = true;

    // Detached Full resync (e.g. ACP `session/load` replay IDs).
    let synced = make_snapshot(
        &[
            ("replay-10", Some("replay-9")),
            ("replay-11", Some("replay-10")),
        ],
        2,
        10,
    );
    pager.project(&key, &service, &synced).unwrap();
    let lane = &pager.sessions[&key];
    assert_eq!(lane.pages, 0);
    assert!(!lane.pages_unsupported);
    assert_eq!(lane.tail_anchor.as_deref(), Some("replay-10"));
    assert_eq!(
        lane.entries
            .iter()
            .map(|e| e.meta.id.as_deref().unwrap())
            .collect::<Vec<_>>(),
        vec!["replay-10", "replay-11"],
        "stale pre-sync entries must be replaced on detached full sync"
    );
    assert!(lane.has_older());
}

#[test]
fn cold_start_bookmark_restores_scroll_and_streaming_message_without_page_read() {
    use crate::{
        message::transcripts::{CapturedViewport, ProseLocation},
        reading::viewport_cache::Cache,
    };
    use morino_api::snapshots::ViewportSource;
    use morino_domain::session::projection::StreamingMessage;

    let temp = tempfile::tempdir().unwrap();
    let (service_1, key) = identity();
    let mut snapshot = crate::controller::input::drafts::composer::test_snapshot(&key);
    let e1 = entry("e1", None);
    let e2 = entry("e2", Some("e1"));
    let SessionEntryKind::Message(m1) = e1.kind.clone() else {
        unreachable!();
    };
    let SessionEntryKind::Message(m2) = e2.kind.clone() else {
        unreachable!();
    };
    snapshot.conversation.timeline = vec![
        domain::TimelineItem::HistoryMessage(m1),
        domain::TimelineItem::HistoryMessage(m2),
    ];
    snapshot.conversation.history_entries = vec![e1.meta.clone(), e2.meta.clone()];
    snapshot.conversation.history_entries[0].canonical_kind = CanonicalEntryKind::Message;
    snapshot.conversation.history_entries[1].canonical_kind = CanonicalEntryKind::Message;
    snapshot.conversation.leaf_id = Some("e2".into());
    snapshot.conversation.durable_view.epoch = 1;
    let marker = morino_api::MessageKey {
        session: key.clone(),
        source_epoch: 1,
        native_session: SessionId("native-cold".into()),
        entry_id: "e1".into(),
    };
    snapshot.read_state.latest = Some(morino_api::MessageKey {
        entry_id: "e2".into(),
        ..marker.clone()
    });
    let capture = CapturedViewport {
        following: Some(false),
        bookmark: Some(marker),
        rows: vec![],
        anchor: ProseLocation {
            entry_id: "e1".into(),
            block_index: 0,
        },
        intra: 18.5,
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut writer_cache = Cache::open_bookmarks(temp.path().to_path_buf());
    writer_cache.capture(
        &key,
        &capture,
        &ViewportSource {
            service: service_1.clone(),
            publication: std::num::NonZeroU64::new(1).unwrap(),
        },
    );
    writer_cache.flush_now(rt.handle());
    writer_cache.finish(rt.handle());

    // Simulate mobile cold restart with a fresh daemon ServiceId epoch and
    // an active in-progress StreamingMessage arriving on the session detail.
    let service_2 = ServiceId {
        epoch: 2,
        ..service_1
    };
    let mut streaming = StreamingMessage::default();
    streaming
        .blocks
        .insert(0, ContentBlock::Text("streaming tail...".into()));
    snapshot.conversation.streaming = Some(streaming);

    let reader_cache = Cache::open_bookmarks(temp.path().to_path_buf());
    let persisted = reader_cache
        .get(&key)
        .expect("bookmark persisted across cold restart");
    assert_eq!(persisted.capture.following, Some(false));
    assert_eq!(persisted.capture.intra, 18.5);
    assert_eq!(persisted.capture.anchor.entry_id.as_ref(), "e1");

    let mut pager = HistoryPager::default();
    let (rows, _ns) = pager.project(&key, &service_2, &snapshot).unwrap();
    assert!(
        pager.resume_if_pristine(&key, &persisted.capture, &snapshot),
        "cold bookmark must restore paused anchor without issuing page reads"
    );
    let nav = &pager.sessions[&key].navigation;
    assert!(!nav.following);
    assert!(nav.anchor.is_some());
    assert_eq!(pager.sessions[&key].pages, 0);
    // Confirm the active streaming tail is projected alongside the confirmed entries
    // with no duplicate confirmed message entries.
    let e1_count = rows
        .iter()
        .filter(|row| row.sections.iter().any(|section| !section.streaming && section.text.as_ref() == "e1"))
        .count();
    let e2_count = rows
        .iter()
        .filter(|row| row.sections.iter().any(|section| !section.streaming && section.text.as_ref() == "e2"))
        .count();
    let has_streaming = rows.iter().any(|row| {
        row.sections
            .iter()
            .any(|section| section.streaming && section.text.contains("streaming tail..."))
    });
    assert!(has_streaming, "in-progress streaming message must survive cold restore");
    assert_eq!(e1_count, 1, "confirmed entry e1 must not duplicate on cold restore");
    assert_eq!(e2_count, 1, "confirmed entry e2 must not duplicate on cold restore");

    // Also verify live-following cold restore surfaces streaming draft cleanly.
    let mut follow_pager = HistoryPager::default();
    let (follow_rows, _) = follow_pager.project(&key, &service_2, &snapshot).unwrap();
    assert!(follow_pager.sessions[&key].navigation.following);
    assert!(follow_rows.iter().any(|row| {
        row.sections
            .iter()
            .any(|section| section.streaming && section.text.contains("streaming tail..."))
    }));
}
