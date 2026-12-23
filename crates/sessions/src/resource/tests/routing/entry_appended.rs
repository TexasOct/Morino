use octarium_domain::{ConversationPhase, TimelineItem};
use octarium_pi::process::RuntimeEvent;
use serde_json::Value;

use super::{
    DecodedRecord, EventRejection, PiEvent, RoutedEvent, RuntimeEventKind, RuntimeState, event,
    json, pi_event, resource,
};

fn append(session: &str, generation: u64, entry: Value) -> RuntimeEvent {
    event(
        session,
        generation,
        RuntimeEventKind::Record(octarium_pi::protocol::decode_record(
            json!({"type":"entry_appended","entry":entry}),
        )),
    )
}

#[test]
fn committed_entries_update_title_and_sources_without_settling_stream_or_settings() {
    let mut r = resource("appended");
    r.attach_runtime(1).unwrap();
    r.route_runtime_event((pi_event("appended", 1, PiEvent::AgentStart)).into());
    let DecodedRecord::Event(start) = octarium_pi::protocol::decode_record(
        json!({"type":"message_start","message":{"role":"assistant","content":"ongoing"}}),
    ) else {
        panic!()
    };
    r.route_runtime_event((pi_event("appended", 1, *start)).into());
    let active = r
        .transcript_revision
        .active
        .as_ref()
        .map(|epoch| (epoch.epoch, epoch.generation, epoch.role.clone()));
    let stream_revision = r.transcript_revision.stream;
    let source_revision = r.transcript_revision.sources;
    let started = r.conversation().work_started_at;
    assert_eq!(
        r.route_runtime_event(
            (append(
                "appended",
                1,
                json!({"type":"session_info","id":"name","name":"Actual name"})
            ))
            .into()
        ),
        RoutedEvent::Applied
    );
    assert_eq!(r.summary().name.as_deref(), Some("Actual name"));
    assert_eq!(r.transcript_revision.stream, stream_revision);
    assert_eq!(
        r.transcript_revision.active.as_ref().map(|epoch| (
            epoch.epoch,
            epoch.generation,
            epoch.role.clone()
        )),
        active
    );
    assert!(r.transcript_revision.sources > source_revision);
    assert_eq!(r.runtime_state(), &RuntimeState::Running);
    assert_eq!(r.conversation().phase, ConversationPhase::Streaming);
    assert_eq!(r.conversation().work_started_at, started);
    assert!(r.conversation().streaming.is_some());
    assert!(r.conversation().last_entry_id.is_none());
    assert!(!r.runtime.parent_settled);
    assert!(r.settings.confirmed.is_none());
    assert_eq!(r.route_runtime_event((append("appended",1,json!({"type":"custom_message","id":"notice","customType":"subagent_supervisor_request","content":"Actual request","display":true}))).into()),RoutedEvent::Applied);
    assert!(
        matches!(&r.conversation().timeline[0],TimelineItem::HistoryMessage(m) if m.plain_text()=="Actual request")
    );
    assert_eq!(r.runtime_state(), &RuntimeState::Running);
    assert_eq!(
        r.transcript_revision.active.as_ref().map(|epoch| (
            epoch.epoch,
            epoch.generation,
            epoch.role.clone()
        )),
        active
    );
}

#[test]
fn committed_entries_obey_session_generation_fences_and_cache_first_user_message() {
    let mut r = resource("appended");
    r.attach_runtime(3).unwrap();
    let user = json!({"type":"message","id":"first","message":{"role":"user","content":"first exact user"}});
    for (owner, generation, reason) in [
        ("other", 3, EventRejection::ForeignSession),
        ("appended", 2, EventRejection::StaleGeneration),
    ] {
        assert_eq!(
            r.route_runtime_event((append(owner, generation, user.clone())).into()),
            RoutedEvent::Rejected(reason)
        );
        assert!(r.conversation().history_entries.is_empty());
        assert!(r.summary().first_message.is_none());
    }
    assert_eq!(
        r.route_runtime_event((append("appended", 3, user)).into()),
        RoutedEvent::Applied
    );
    assert_eq!(
        r.summary().first_message.as_deref(),
        Some("first exact user")
    );
    assert_eq!(r.conversation().history_entries.len(), 1);
    assert_eq!(r.runtime_state(), &RuntimeState::Starting);
    assert!(r.conversation().last_entry_id.is_none());
}
