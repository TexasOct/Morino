use super::*;

#[test]
fn identical_queue_images_consume_steering_before_follow_up() {
    let image = PromptImage {
        mime_type: "image/png".into(),
        data: "YWJj".into(),
        display_name: None,
    };
    let mut host = SessionRuntimeHost::<()>::default();
    host.retain_prompt(
        "follow".into(),
        "same".into(),
        vec![image.clone()],
        true,
        ComposerMode::FollowUp,
    );
    host.retain_prompt(
        "steer".into(),
        "same".into(),
        vec![image.clone()],
        true,
        ComposerMode::Steer,
    );
    host.prompt_response("follow", true, true);
    host.prompt_response("steer", true, true);
    let message = octarium_domain::session::message::NormalizedMessage::new(
        octarium_domain::session::message::MessageRole::User,
        vec![
            octarium_domain::session::message::ContentBlock::Text("same".into()),
            octarium_domain::session::message::ContentBlock::Image {
                mime_type: Some(image.mime_type.clone()),
                data: Some(image.data.to_string()),
            },
        ],
        // Another adapter's native source need not have Pi's role/content shape.
        serde_json::json!({"speaker":"human","payload":"opaque-source"}),
    );
    let request = host.matching_prompt_request(&message).unwrap();
    assert_eq!(request, "steer");
    host.consume_prompt_request(&request);
    let returned = host.cleared_images(&[], &["same".into()]);
    assert!(returned.0.is_empty());
    assert_eq!(returned.1, vec![image]);
}

#[test]
fn prompt_custody_uses_only_complete_normalized_user_payloads() {
    use octarium_domain::session::message::{ContentBlock, MessageRole, NormalizedMessage};
    let mut host = SessionRuntimeHost::<()>::default();
    host.retain_prompt(
        "accepted".into(),
        " same ".into(),
        Vec::new(),
        true,
        ComposerMode::Steer,
    );
    let forged_raw = serde_json::json!({"role":"user","content":[{"type":"text","text":"same"}]});
    for (role, blocks) in [
        (
            MessageRole::Assistant,
            vec![ContentBlock::Text("same".into())],
        ),
        (
            MessageRole::User,
            vec![ContentBlock::Text("different".into())],
        ),
        (
            MessageRole::User,
            vec![
                ContentBlock::Text("same".into()),
                ContentBlock::Unknown(serde_json::json!({"future":"attachment"}).into()),
            ],
        ),
        (
            MessageRole::User,
            vec![
                ContentBlock::Text("same".into()),
                ContentBlock::Image {
                    mime_type: Some("image/png".into()),
                    data: None,
                },
            ],
        ),
    ] {
        let message = NormalizedMessage::new(role, blocks, forged_raw.clone());
        assert_eq!(host.matching_prompt_request(&message), None);
        assert_eq!(
            host.accepted_prompts.len(),
            1,
            "evidence cannot retire custody"
        );
    }
    let message = NormalizedMessage::new(
        MessageRole::User,
        vec![
            ContentBlock::Text("sa".into()),
            ContentBlock::Text("me".into()),
        ],
        serde_json::json!({"foreign":"schema"}),
    );
    assert_eq!(
        host.matching_prompt_request(&message).as_deref(),
        Some("accepted")
    );
    host.consume_prompt_request("accepted");
    assert!(host.accepted_prompts.is_empty());
}

#[test]
fn accepted_requests_and_start_reservations_are_exact() {
    let mut host = SessionRuntimeHost::<()>::default();
    let now = Instant::now();
    assert!(host.reserve_start(4, now));
    assert!(!host.reserve_start(5, now));
    assert!(!host.finish_start(5));
    assert!(host.finish_start(4));
    assert!(host.correlate("unaccepted").is_none());
    host.accepted("id".into(), "get_entries".into(), true);
    assert!(host.correlate("id").unwrap().cursor);
    assert!(host.correlate("id").is_none());
    host.quarantine(4);
    assert!(!host.reserve_start(6, now));
}

#[test]
fn exact_deferred_prompt_survives_duplicate_then_changes_version() {
    let mut host = SessionRuntimeHost::<()>::default();
    let prompt = |text: &str| DeferredIntent::Prompt {
        text: text.into(),
        images: Vec::new(),
        queue: false,
        mode: ComposerMode::Steer,
    };
    host.defer(prompt(" a "));
    let version = host.pending_prompt.as_ref().unwrap().version;
    host.defer(prompt(" a "));
    assert_eq!(host.pending_prompt.as_ref().unwrap().version, version);
    host.defer(prompt("a"));
    assert_ne!(host.pending_prompt.as_ref().unwrap().version, version);
}
