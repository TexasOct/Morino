use super::SessionRuntimeHost;
use crate::resource::ComposerMode;

#[test]
fn partial_clear_retains_foreign_caption_occurrences_equal_to_an_original() {
    let mut host = SessionRuntimeHost::<()>::default();
    host.retain_prompt(
        "one".into(),
        " exact \n".into(),
        vec![],
        true,
        ComposerMode::Steer,
    );
    assert!(host.prompt_response("one", true, true).is_none());
    let returned = host.cleared_payload(
        vec![
            "exact".into(),
            "exact".into(),
            "foreign".into(),
            "foreign".into(),
        ],
        vec![],
    );
    assert_eq!(
        returned.steering,
        [" exact \n", "exact", "foreign", "foreign"]
    );
    assert!(returned.steering_images.is_empty());
    assert!(host.accepted_prompts.is_empty());
}

#[test]
fn text_only_queue_payload_has_receipt_identity_until_consumption() {
    let mut host = SessionRuntimeHost::<()>::default();
    host.retain_prompt(
        "one".into(),
        " same \n\t".into(),
        vec![],
        true,
        ComposerMode::FollowUp,
    );
    host.retain_prompt(
        "two".into(),
        " same \n\t".into(),
        vec![],
        true,
        ComposerMode::FollowUp,
    );
    assert!(host.prompt_response("foreign", true, true).is_none());
    assert!(host.prompt_response("one", true, true).is_none());
    assert!(host.prompt_response("two", true, true).is_none());
    assert_eq!(host.accepted_prompts.len(), 2);
    host.consume_prompt_request("one");
    assert_eq!(host.accepted_prompts.len(), 1);
    assert_eq!(host.accepted_prompts[0].request_id, "two");
    assert_eq!(host.accepted_prompts[0].text, " same \n\t");
    host.cleared_images(&[], &["same".into()]);
    assert!(host.accepted_prompts.is_empty());
}

#[test]
fn text_only_refusal_returns_original_source_once_without_retaining_immediate_prompt() {
    let mut host = SessionRuntimeHost::<()>::default();
    host.retain_prompt(
        "immediate".into(),
        "plain".into(),
        vec![],
        false,
        ComposerMode::Steer,
    );
    assert!(host.accepted_prompts.is_empty());
    host.retain_prompt(
        "queued".into(),
        " \nexact\t".into(),
        vec![],
        true,
        ComposerMode::Steer,
    );
    assert_eq!(
        host.prompt_response("queued", false, false).unwrap().text,
        " \nexact\t"
    );
    assert!(host.prompt_response("queued", false, false).is_none());
}
