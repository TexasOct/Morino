use serde_json::json;

use crate::{
    domain::session::{
        history::SessionEntryKind,
        message::{ContentBlock, MessageRole},
    },
    pi::{history::entry::decode_history_batch, protocol::normalize_message},
};

#[test]
fn live_and_saved_paths_share_coverage_without_rewriting_source() {
    let raw = json!({"role":"toolResult","toolCallId":"result","content":[
        {"type":"text","text":"  first\n\tcolumn\n"},
        {"type":"text","text":"second\n","futureBlockMetadata":{"kept":true}}
    ],"details":{"futureDetail":[1,2]},"futureEnvelope":7});
    let live = normalize_message(raw.clone());
    let history =
        decode_history_batch(json!({"entries":[{"id":"saved","type":"message","message":raw}]}));
    let SessionEntryKind::Message(saved) = &history.entries[0].kind else {
        panic!("message")
    };
    assert_eq!(live.coverage, saved.coverage);
    assert_eq!(live.blocks, saved.blocks);
    assert_eq!(live.raw, raw);
    assert!(!live.coverage.owns_payload());
    let metadata = live.coverage.additional()[0].value();
    assert_eq!(
        metadata["content"],
        json!([{}, {"futureBlockMetadata":{"kept":true}}])
    );
    assert_eq!(metadata["futureEnvelope"], 7);
    assert_eq!(
        live.blocks[0],
        ContentBlock::Text("  first\n\tcolumn\n".into())
    );
}

#[test]
fn unknown_content_is_source_preserved_and_bad_correspondence_is_not_guessed() {
    let raw = json!({"role":"toolResult","content":[{"type":"future","opaque":[1,2]}]});
    let message = normalize_message(raw.clone());
    assert_eq!(
        message.blocks,
        [ContentBlock::Unknown(raw["content"][0].clone().into())]
    );
    assert_eq!(message.raw, raw);
    // An Unknown block represents exactly its own value, so no payload repeats.
    assert!(!message.coverage.owns_payload());
    let wrong = super::super::prepare(
        &raw,
        None,
        &[ContentBlock::Text("not proved".into())],
        &MessageRole::ToolResult,
    );
    assert!(wrong.owns_payload());
    assert!(
        wrong.additional().is_empty(),
        "full source is borrowed, not duplicated"
    );
}
