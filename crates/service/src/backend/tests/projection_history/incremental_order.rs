//! Controls for the real history receipt owner, not a guessed user/reply pairing.
use octarium_agent_protocol::{HistoryAnchor, SessionIntent};
use octarium_api::SessionKey;
use octarium_domain::{ConversationState, TimelineItem};

use super::*;

fn texts(h: &Harness, key: &SessionKey) -> Vec<String> {
    h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                Some(message.plain_text())
            }
            _ => None,
        })
        .collect()
}

fn message_event(key: &SessionKey, generation: u64, kind: &str, message: &Value) -> RuntimeEvent {
    let DecodedRecord::Event(decoded) =
        octarium_pi::protocol::decode_record(json!({"type":kind,"message":message}))
    else {
        panic!("message event")
    };
    event(key, generation, *decoded)
}

#[test]
fn normal_user_events_keep_order_through_delayed_cursor_receipt_and_republication() {
    for seeded in [false, true] {
        for batched in [false, true] {
            let (mut h, key, generation) = started_for_projection();
            let startup = startup_history(&mut h, &key, generation);
            let prefix = if seeded {
                json!([
                    {"type":"message","id":"prior-u","message":{"role":"user","content":"prior request"}},
                    {"type":"message","id":"prior-a","parentId":"prior-u","message":{"role":"assistant","content":"prior response"}},
                    {"type":"usage","id":"root","parentId":"prior-a"}
                ])
            } else {
                json!([{"type":"usage","id":"root"}])
            };
            deliver(
                &mut h,
                vec![response(
                    &key,
                    generation,
                    &startup,
                    "get_entries",
                    true,
                    Some(history(prefix.clone(), "root")),
                    None,
                )],
            );
            // History chooses its cursor independently of selection reads.
            let receipt = h
                .worker
                .send_history_read(
                    &key.session,
                    SessionIntent::ReadHistory {
                        anchor: HistoryAnchor::After("root".into()),
                    },
                )
                .unwrap()
                .expect("accepted history read");
            assert!(
                h.worker
                    .state
                    .services
                    .runtime
                    .test_pending_command(&key.session, &receipt)
                    .unwrap()
                    .cursor
            );
            assert!(
                h.trace
                    .lock()
                    .unwrap()
                    .commands
                    .iter()
                    .any(|(_, id, command)| id == &receipt && command["since"] == "root")
            );
            let user =
                json!({"role":"user","content":[{"type":"text","text":"request"}],"timestamp":1});
            let reply = json!({"role":"assistant","content":[{"type":"text","text":"response"}],"timestamp":2});
            let expected_prefix = if seeded {
                vec!["prior request", "prior response"]
            } else {
                vec![]
            };
            let mut expected = expected_prefix.clone();
            let events = [
                message_event(&key, generation, "message_start", &user),
                message_event(&key, generation, "message_end", &user),
                message_event(&key, generation, "message_start", &reply),
                message_event(&key, generation, "message_end", &reply),
            ];
            if batched {
                deliver(&mut h, events.into());
            } else {
                for (index, event) in events.into_iter().enumerate() {
                    deliver(&mut h, vec![event]);
                    let mut at_event = expected_prefix.clone();
                    if index >= 1 {
                        at_event.push("request");
                    }
                    if index >= 3 {
                        at_event.push("response");
                    }
                    assert_eq!(texts(&h, &key), at_event);
                }
            }
            expected.extend(["request", "response"]);
            assert_eq!(texts(&h, &key), expected);
            let user_entry = json!({"type":"message","id":"u","parentId":"root","message":user});
            let reply_entry = json!({"type":"message","id":"a","parentId":"u","message":reply});
            // A suffix captured before assistant persistence can arrive after its
            // MessageEnd. The already-observed user is an exact raw anchor.
            deliver(
                &mut h,
                vec![response(
                    &key,
                    generation,
                    &receipt,
                    "get_entries",
                    true,
                    Some(history(json!([user_entry]), "u")),
                    None,
                )],
            );
            assert_eq!(texts(&h, &key), expected);
            let snapshot = h.worker.state.sessions.sessions[&key.session]
                .conversation()
                .clone();
            assert_eq!(snapshot.last_entry_id.as_deref(), Some("u"));
            // An immutable observation can be adopted without losing that order.
            let mut adopted = ConversationState::default();
            adopted.replace_observation((&snapshot).into());
            assert_eq!(adopted.timeline, snapshot.timeline);
            h.worker.inner.pump();
            assert_eq!(texts(&h, &key), expected);
            let full = h
                .worker
                .send_history_read(
                    &key.session,
                    SessionIntent::ReadHistory {
                        anchor: HistoryAnchor::Head,
                    },
                )
                .unwrap()
                .expect("accepted history read");
            let mut confirmed = prefix.as_array().unwrap().clone();
            confirmed.extend([user_entry, reply_entry]);
            deliver(
                &mut h,
                vec![response(
                    &key,
                    generation,
                    &full,
                    "get_entries",
                    true,
                    Some(history(json!(confirmed), "a")),
                    None,
                )],
            );
            assert_eq!(texts(&h, &key), expected);
        }
    }
}
