use std::sync::Arc;

use morino_ui_text::native::ReadingKind;
use serde_json::json;

use super::{Content, ContentKind, MAX_ENCODED_IMAGE};
use crate::message::{
    presentation::DisplayKey,
    rows::{RowId, Section, SectionPresentation},
};

mod coverage;

use morino_domain::{MarkerKind, session::message::ContentBlock};

#[test]
fn marker_values_are_complete_plain_text_and_other_markers_keep_raw() {
    let long_model = "a-long-model-identifier-".repeat(8);
    for (kind, detail, raw) in [
        (
            MarkerKind::ModelChange,
            "openai / gpt-6.1-sol".to_owned(),
            json!({"type":"model_change","provider":"openai","modelId":"gpt-6.1-sol","id":"model","parentId":"previous","timestamp":"2026-10-03T16:15:44.184Z"}),
        ),
        (
            MarkerKind::ModelChange,
            format!("openai / {long_model}"),
            json!({"provider":"openai","modelId":long_model}),
        ),
        (
            MarkerKind::ModelChange,
            "openai".to_owned(),
            json!({"provider":"openai"}),
        ),
        (
            MarkerKind::ModelChange,
            "model-only".to_owned(),
            json!({"modelId":"model-only"}),
        ),
        (
            MarkerKind::ThinkingLevelChange,
            "low".to_owned(),
            json!({"type":"thinking_level_change","thinkingLevel":"low"}),
        ),
        (
            MarkerKind::ThinkingLevelChange,
            "xhigh".to_owned(),
            json!({"type":"thinking_level_change","thinkingLevel":"xhigh"}),
        ),
        (
            MarkerKind::BackgroundTask,
            "cargo test".to_owned(),
            json!({"detail":"cargo test","result":{"code":0}}),
        ),
    ] {
        let contents = Content::marker_details(kind, Some(&detail), Some(&raw));
        assert_eq!(contents.len(), 1, "{kind:?}");
        if kind == MarkerKind::BackgroundTask {
            assert_eq!(contents[0].kind, ContentKind::Json);
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&contents[0].text).unwrap(),
                raw
            );
        } else {
            assert_eq!(contents[0].kind, ContentKind::Text);
            assert_eq!(contents[0].text.as_ref(), detail);
        }
    }
}

#[test]
fn unmatched_marker_details_remain_complete_and_independent() {
    let detail = "Additional complete details\n\twith whitespace";
    for (kind, raw) in [
        (MarkerKind::BackgroundTask, json!({"detail":"different"})),
        (MarkerKind::Subagent, json!({"detail":{"unparsed":detail}})),
    ] {
        let contents = Content::marker_details(kind, Some(detail), Some(&raw));
        assert_eq!(contents.len(), 2);
        assert_eq!(contents[0].text.as_ref(), detail);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&contents[1].text).unwrap(),
            raw
        );
    }
    let contents = Content::marker_details(MarkerKind::ModelChange, Some(detail), None);
    assert_eq!(contents.len(), 1);
    assert_eq!(contents[0].text.as_ref(), detail);
}

#[test]
fn model_and_level_fallbacks_use_only_nonempty_explicit_strings() {
    for (kind, raw, expected) in [
        (
            MarkerKind::ModelChange,
            json!({"provider":"openai","modelId":"full-model"}),
            Some("openai / full-model"),
        ),
        (
            MarkerKind::ModelChange,
            json!({"provider":{},"modelId":"model"}),
            Some("model"),
        ),
        (
            MarkerKind::ModelChange,
            json!({"provider":"provider","modelId":42}),
            Some("provider"),
        ),
        (
            MarkerKind::ModelChange,
            json!({"provider":[],"modelId":{}}),
            None,
        ),
        (
            MarkerKind::ThinkingLevelChange,
            json!({"thinkingLevel":"xhigh"}),
            Some("xhigh"),
        ),
        (
            MarkerKind::ThinkingLevelChange,
            json!({"thinkingLevel":{},"detail":"invented"}),
            None,
        ),
        (
            MarkerKind::ThinkingLevelChange,
            json!({"thinkingLevel":"  "}),
            None,
        ),
    ] {
        let original = raw.clone();
        for detail in [None, Some("  ")] {
            let contents = Content::marker_details(kind, detail, Some(&raw));
            assert_eq!(contents.first().map(|c| c.text.as_ref()), expected);
            assert_eq!(contents.len(), usize::from(expected.is_some()));
            assert!(contents.iter().all(|c| c.kind == ContentKind::Text));
        }
        let contents = Content::marker_details(kind, Some("normalized\n\tcomplete"), Some(&raw));
        assert_eq!(contents.len(), 1);
        assert_eq!(contents[0].text.as_ref(), "normalized\n\tcomplete");
        assert_eq!(raw, original);
    }
    assert!(Content::marker_details(MarkerKind::ModelChange, None, None).is_empty());
}

#[test]
fn incomplete_arguments_and_terminal_text_preserve_original_bytes() {
    let partial = "{\n  \"path\": \"未完成";
    let content = Content::arguments(&json!({}), partial);
    assert_eq!(content.kind, ContentKind::IncompleteJson);
    assert_eq!(content.text.as_ref(), partial);
    let terminal = "  before\n\tcolumn  spaces\n  after\n";
    let content = Content::terminal(terminal);
    assert_eq!(content.text.as_ref(), terminal);
    assert!(content.has_surface());
    assert!(!Content::text(terminal).has_surface());
}

#[test]
fn only_identified_source_read_output_becomes_code_and_thinking_stays_unfilled() {
    let text = "  fn main() {\n\tprintln!(\"hello\");\n}\n";
    let mut content = Content::text(text);
    content.read_output(true, Some("/repo/main.rs"));
    assert_eq!(content.kind, ContentKind::Code);
    assert_eq!(content.text.as_ref(), text);
    assert!(content.has_surface());
    let mut content = Content::text(text);
    content.read_output(false, Some("/repo/main.rs"));
    assert!(!content.has_surface());
    let content = Content::blocks(&[ContentBlock::Thinking("42".into())], true);
    assert!(!content[0].has_surface());
}

/// A 1x1 RGBA PNG: a real decodable payload, not just base64-shaped text.
const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

fn image(mime_type: Option<&str>, data: Option<&str>) -> ContentBlock {
    ContentBlock::Image {
        mime_type: mime_type.map(str::to_owned),
        data: data.map(str::to_owned),
    }
}

#[test]
fn oversized_wire_image_is_not_decoded_into_another_large_buffer() {
    let data = "A".repeat(MAX_ENCODED_IMAGE.div_ceil(3) * 4 + 4);
    assert!(super::decode_image(Some("image/png"), &data).is_none());
}

#[test]
fn image_payload_prepares_bytes_and_keeps_the_placeholder_when_unusable() {
    let decoded = super::image_decodes();
    let contents = Content::blocks(&[image(Some("image/png"), Some(PNG_1X1))], false);
    assert_eq!(contents.len(), 1);
    assert_eq!(contents[0].kind, ContentKind::Image);
    // The text representation survives beside the prepared bytes, so the
    // collapsed preview, the accessible label and Copy keep their wording.
    assert_eq!(contents[0].text.as_ref(), "[image: image/png]");
    let prepared = contents[0].image_payload().expect("prepared image");
    assert_eq!(prepared.format(), super::ImageFormat::Png);
    assert_eq!(&prepared.bytes()[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(super::image_decodes(), decoded + 1);
    assert!(contents[0].has_surface());

    // Absent data never reaches the decoder; malformed base64 and a format
    // the native reader cannot read keep the same text placeholder.
    let absent = Content::blocks(&[image(Some("image/png"), None)], false);
    assert_eq!(super::image_decodes(), decoded + 1);
    for (mime_type, data, placeholder) in [
        (Some("image/png"), None, "[image: image/png]"),
        (Some("image/png"), Some("not*base64"), "[image: image/png]"),
        (
            Some("image/not-a-format"),
            Some("AA=="),
            "[image: image/not-a-format]",
        ),
        (None, Some("AA=="), "[image: unknown]"),
    ] {
        let contents = Content::blocks(&[image(mime_type, data)], false);
        assert_eq!(contents.len(), 1);
        assert_eq!(
            contents[0].kind,
            ContentKind::Text,
            "{mime_type:?} {data:?}"
        );
        assert!(contents[0].image_payload().is_none());
        assert_eq!(contents[0].text.as_ref(), placeholder);
    }
    assert_eq!(absent[0].kind, ContentKind::Text);
}

#[test]
fn json_content_defers_formatted_copy_until_section_display_request() {
    let raw = r#"{"b":2,"a":1}"#;
    let content = Content::arguments(&json!({"b": 2, "a": 1}), raw);
    assert_eq!(content.kind, ContentKind::Json);
    assert!(content.formatted().is_none());

    let section = Section {
        key: (RowId::new(1, DisplayKey(1)), None, 0, 0),
        presentation: SectionPresentation::Code,
        streaming: false,
        label: String::new(),
        text: content.text.clone(),
        kind: ReadingKind::Code(Some("json".into())),
        formatted: content.formatted().map(Arc::from),
        markdown_context: None,
        image: None,
        file: None,
    };
    assert_eq!(
        section.formatted_display().as_deref(),
        Some("{\n  \"b\": 2,\n  \"a\": 1\n}")
    );
}
