use domain::{ContentBlock, MessageRole, NormalizedMessage};
use octarium_domain::session::message as domain;
use serde_json::json;

use super::*;
use crate::conversation::WireNormalizedMessage;

fn roundtrip(message: &NormalizedMessage) -> NormalizedMessage {
    serde_json::from_value::<WireNormalizedMessage>(serde_json::to_value(message).unwrap()).unwrap()
}

fn message() -> NormalizedMessage {
    let mut message = NormalizedMessage::new(
        MessageRole::Custom("other-agent-event".into()),
        vec![ContentBlock::Text(
            "  literal source\n**not rewritten**\n".into(),
        )],
        json!({"source":"unchanged", "unknown":{"future":true}}),
    );
    message.details = Some(json!({"arbitrary":"source details"}).into());
    message
}

#[test]
fn neutral_notice_variants_and_original_sources_survive_owned_json_transport() {
    for kind in [
        domain::MessageNoticeKind::Info,
        domain::MessageNoticeKind::Attention,
        domain::MessageNoticeKind::LongRunning,
        domain::MessageNoticeKind::Result,
        domain::MessageNoticeKind::DeliveryFailed,
        domain::MessageNoticeKind::DeliveryPartial,
        domain::MessageNoticeKind::DeliveryRecovered,
    ] {
        let mut message = message();
        message.notice = Some(domain::MessageNotice {
            kind,
            summary: vec![
                domain::MessageNoticeFact::Text("external subject".into()),
                domain::MessageNoticeFact::Duration(std::time::Duration::from_millis(60_123)),
            ]
            .into_iter()
            .chain(
                [
                    domain::MessageNoticeOutcome::Completed,
                    domain::MessageNoticeOutcome::Failed,
                    domain::MessageNoticeOutcome::Paused,
                    domain::MessageNoticeOutcome::Stopped,
                ]
                .map(|outcome| domain::MessageNoticeFact::Outcome {
                    subject: "worker".into(),
                    outcome,
                }),
            )
            .collect(),
        });
        let restored = roundtrip(&message);
        assert_eq!(restored.notice, message.notice);
        assert_eq!(restored.blocks, message.blocks);
        assert_eq!(restored.details, message.details);
        assert_eq!(restored.raw, message.raw);
        assert_eq!(restored.state, None);
    }
}

#[test]
fn supervisor_request_display_facts_survive_without_gaining_a_reply_capability() {
    for reason in [
        domain::SupervisorNoticeReason::Decision,
        domain::SupervisorNoticeReason::Interview,
        domain::SupervisorNoticeReason::Progress,
    ] {
        for expects_reply in [None, Some(false), Some(true)] {
            let mut message = message();
            message.supervisor_notice = Some(domain::SupervisorNotice {
                reason,
                expects_reply,
                agent: "scout".into(),
                request_body: "  exact request\n".into(),
            });
            let restored = roundtrip(&message);
            assert_eq!(restored.supervisor_notice, message.supervisor_notice);
            assert_eq!(restored.raw, message.raw);
            assert_eq!(restored.state, None);
        }
    }
}

#[test]
fn absent_optional_facts_and_unknown_source_fields_preserve_the_generic_message() {
    let message = message();
    let mut encoded = serde_json::to_value(&message).unwrap();
    assert!(encoded.get("notice").is_none());
    assert!(encoded.get("supervisor_notice").is_none());
    encoded["future_optional_display_field"] = json!({"unknown":true});
    let restored: NormalizedMessage = serde_json::from_value(encoded.clone()).unwrap();
    assert!(restored.notice.is_none() && restored.supervisor_notice.is_none());
    assert_eq!(restored.blocks, message.blocks);
    assert_eq!(restored.raw, message.raw);
    encoded["notice"] = json!(null);
    encoded["supervisor_notice"] = json!(null);
    let restored: NormalizedMessage = serde_json::from_value(encoded).unwrap();
    assert!(restored.notice.is_none() && restored.supervisor_notice.is_none());
}

#[test]
fn notice_duration_uses_existing_wire_bounds_and_unknown_tags_are_refused() {
    let duration = domain::MessageNotice {
        kind: domain::MessageNoticeKind::LongRunning,
        summary: vec![domain::MessageNoticeFact::Duration(
            std::time::Duration::from_millis(u64::MAX),
        )],
    };
    let encoded = serde_json::to_value(&duration).unwrap();
    assert_eq!(
        encoded["summary"][0]["elapsed_ms"],
        crate::clock::MAX_WIRE_ELAPSED_MS
    );
    let mut invalid = encoded.clone();
    invalid["summary"][0]["elapsed_ms"] = (crate::clock::MAX_WIRE_ELAPSED_MS + 1).into();
    assert!(serde_json::from_value::<WireMessageNotice>(invalid).is_err());
    let mut unknown = encoded.clone();
    unknown["kind"] = "future_notice_kind".into();
    assert!(serde_json::from_value::<WireMessageNotice>(unknown).is_err());
    let mut unknown = encoded;
    unknown["summary"][0]["kind"] = "future_fact".into();
    assert!(serde_json::from_value::<WireMessageNotice>(unknown).is_err());
}
