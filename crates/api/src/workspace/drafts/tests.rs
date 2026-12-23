use octarium_domain::session::prompt::PromptFile;

use super::*;

#[test]
fn ordinary_first_prompt_keeps_frozen_text_occurrences_and_separate_images() {
    let text_file = WorkspaceDraftAttachment::TextFile {
        name: "my 中.txt".into(),
        text: "line one\n\"line two\"".into(),
    };
    let image = WorkspaceDraftAttachment::Image {
        mime_type: "image/png".into(),
        data: STANDARD.encode(b"\x89PNG\r\n\x1a\n"),
        display_name: Some("image.png".into()),
    };
    let payload = WorkspaceDraftPayload {
        text: String::new(),
        attachments: vec![text_file.clone(), image, text_file],
    };
    assert_eq!(
        payload.first_prompt_images().unwrap_err().code,
        ErrorCode::Unsupported
    );
    let (text, images) = payload.into_first_prompt().unwrap();
    let file = PromptFile {
        name: "my 中.txt".into(),
        text: "line one\n\"line two\"".into(),
    };
    assert_eq!(
        text,
        octarium_domain::session::prompt::prompt_delivery_text("", &[file.clone(), file])
    );
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].display_name.as_deref(), Some("image.png"));
}
