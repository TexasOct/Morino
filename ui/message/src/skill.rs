//! User display projection, shared by settled, live and direct row rendering.
use octarium_domain::session::message::ContentBlock;
use serde_json::Value;

use super::presentation::{ProseBlock, prose_blocks};

pub(crate) fn user_prose_blocks(blocks: &[ContentBlock], command: Option<&str>) -> Vec<ProseBlock> {
    let has_image = blocks
        .iter()
        .any(|block| matches!(block, ContentBlock::Image { .. }));
    let mut projected = Vec::new();
    for block in blocks {
        if let ContentBlock::Text(text) = block {
            let text_without_notes = has_image.then(|| strip_image_resize_notes(text)).flatten();
            let text = text_without_notes.unwrap_or(text);
            let frame = octarium_domain::session::prompt::split_prompt_files(text);
            let caption = frame.as_ref().map_or(text, |(caption, _)| *caption);
            let caption = octarium_domain::display::user_text(caption);
            if (frame.is_none() && text_without_notes.is_none()) || !caption.trim().is_empty() {
                projected.push(ProseBlock {
                    literal_json: serde_json::from_str::<Value>(&caption).is_ok(),
                    text: Some(caption.into_owned().into()),
                    markdown_context: None,
                    image: None,
                    file: None,
                });
            }
            if let Some((_, files)) = frame {
                projected.extend(files.into_iter().map(|file| ProseBlock {
                    text: Some(file.text.clone()),
                    literal_json: false,
                    markdown_context: None,
                    image: None,
                    file: Some(file),
                }));
            }
        } else {
            projected.extend(prose_blocks(std::slice::from_ref(block)));
        }
    }
    if let Some(command) = command {
        // The client-recorded command is ordinary message text, in front of the
        // expansion Pi persisted. It never becomes Markdown structure.
        match projected
            .iter_mut()
            .find(|block| block.image.is_none() && block.file.is_none() && block.text.is_some())
        {
            Some(block) => {
                let body = block.text.as_deref().unwrap_or_default();
                block.literal_json = false;
                block.text = Some(
                    if body.trim().is_empty() {
                        command.to_owned()
                    } else {
                        format!("{command}\n\n{body}")
                    }
                    .into(),
                );
            }
            None => projected.insert(
                0,
                ProseBlock {
                    markdown_context: None,
                    literal_json: false,
                    text: Some(command.into()),
                    image: None,
                    file: None,
                },
            ),
        }
    }
    projected
}

// Pi appends a final paragraph of coordinate hints after the submitted prompt
// (and after any file frame). Keep it in the source message for the model.
fn strip_image_resize_notes(text: &str) -> Option<&str> {
    let (caption, notes) = text.rsplit_once("\n\n").unwrap_or(("", text));
    notes
        .split('\n')
        .all(is_image_resize_note)
        .then_some(caption)
}

fn is_image_resize_note(line: &str) -> bool {
    fn digits(value: &str) -> bool {
        !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
    }
    let dimensions = |value: &str| {
        value
            .split_once('x')
            .is_some_and(|(width, height)| digits(width) && digits(height))
    };
    let fields = line
        .strip_prefix("[Image: original ")
        .and_then(|line| line.strip_suffix(" to map to original image.]"))
        .and_then(|line| line.split_once(", displayed at "))
        .and_then(|(original, line)| {
            let (displayed, scale) = line.split_once(". Multiply coordinates by ")?;
            Some((original, displayed, scale))
        });
    fields.is_some_and(|(original, displayed, scale)| {
        dimensions(original)
            && dimensions(displayed)
            && scale.split_once('.').is_some_and(|(whole, fraction)| {
                digits(whole) && fraction.len() == 2 && digits(fraction)
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESIZE_NOTE: &str = "[Image: original 3742x352, displayed at 2000x188. Multiply coordinates by 1.87 to map to original image.]";

    fn image() -> ContentBlock {
        ContentBlock::Image {
            mime_type: Some("image/png".into()),
            data: Some("aW1hZ2U=".into()),
        }
    }

    fn texts(blocks: &[ContentBlock], command: Option<&str>) -> Vec<String> {
        user_prose_blocks(blocks, command)
            .into_iter()
            .filter(|block| block.image.is_none())
            .filter_map(|block| block.text.map(|text| text.to_string()))
            .collect()
    }

    #[test]
    fn submitted_command_is_ordinary_text_before_the_persisted_expansion() {
        let body = ContentBlock::Text("# Start Session\n\nInitialize the session.".into());
        assert_eq!(
            texts(std::slice::from_ref(&body), Some("/trellis-start")),
            vec!["/trellis-start\n\n# Start Session\n\nInitialize the session."]
        );
        // A command that expanded to nothing still renders its own row text.
        assert_eq!(
            texts(&[ContentBlock::Text(String::new())], Some("/compact")),
            vec!["/compact"]
        );
        // Ordinary prompts and skills keep their existing projection.
        assert_eq!(
            texts(std::slice::from_ref(&body), None),
            vec!["# Start Session\n\nInitialize the session."]
        );
    }

    #[test]
    fn hides_the_final_resize_note_paragraph_without_hiding_the_caption_or_images() {
        let caption = "修正下 header 的样式\n\n靠左右对齐";
        let blocks = [
            ContentBlock::Text(format!("{caption}\n\n{RESIZE_NOTE}\n{RESIZE_NOTE}")),
            image(),
            image(),
        ];
        let projected = user_prose_blocks(&blocks, None);
        assert_eq!(projected[0].text.as_deref(), Some(caption));
        assert_eq!(
            projected
                .iter()
                .filter(|block| block.image.is_some())
                .count(),
            2
        );
    }

    #[test]
    fn resize_notes_alone_do_not_create_a_text_bubble() {
        let blocks = [ContentBlock::Text(format!("\n\n{RESIZE_NOTE}")), image()];
        let projected = user_prose_blocks(&blocks, None);
        assert_eq!(projected.len(), 1);
        assert!(projected[0].image.is_some());
        assert_eq!(texts(&blocks, Some("/review")), vec!["/review"]);
    }

    #[test]
    fn preserves_note_like_prose_outside_the_image_suffix() {
        let text = format!("Caption\n\n{RESIZE_NOTE}");
        assert_eq!(texts(&[ContentBlock::Text(text.clone())], None), vec![text]);
        for text in [
            format!("{RESIZE_NOTE}\n\nThis is part of the prompt."),
            "Caption\n\n[Image: original 3742x352, displayed at 2000x188.]".into(),
        ] {
            assert_eq!(
                texts(&[ContentBlock::Text(text.clone()), image()], None),
                vec![text]
            );
        }
    }

    #[test]
    fn command_prefix_keeps_literal_json_off_and_survives_image_only_rows() {
        let projected = user_prose_blocks(
            &[ContentBlock::Text("{\"pattern\":\"literal\"}".into())],
            Some("/trellis-start"),
        );
        assert!(!projected[0].literal_json);
        assert_eq!(
            projected[0].text.as_deref(),
            Some("/trellis-start\n\n{\"pattern\":\"literal\"}")
        );

        let projected = user_prose_blocks(
            &[ContentBlock::Image {
                mime_type: Some("image/png".into()),
                data: None,
            }],
            Some("/compact"),
        );
        assert!(
            projected[0]
                .text
                .as_deref()
                .is_some_and(|text| text.starts_with("/compact")),
            "an image row still shows the command text: {:?}",
            projected[0].text
        );
    }
}
