//! Display-only extraction of Pi's generated leading skill invocation.
use std::borrow::Cow;

/// The user-visible message body. A recognized skill invocation stays visible as
/// `/skill:<name>`, followed by the user's own text; an ordinary prompt is
/// returned verbatim. The original prompt remains authoritative for provider
/// delivery and source Copy.
pub fn user_text(text: &str) -> Cow<'_, str> {
    match invocation(text) {
        Some(invocation) => Cow::Owned(invocation.display()),
        None => Cow::Borrowed(text),
    }
}

/// Compact session-title form: the user's own text when present, otherwise the
/// invocation marker. Titles never repeat the skill body or a second line.
pub fn user_title(text: &str) -> Cow<'_, str> {
    match invocation(text) {
        Some(invocation) if invocation.suffix.trim().is_empty() => Cow::Owned(invocation.marker()),
        Some(invocation) => Cow::Borrowed(invocation.suffix),
        None => Cow::Borrowed(text),
    }
}

struct Invocation<'a> {
    name: &'a str,
    suffix: &'a str,
}

impl Invocation<'_> {
    fn marker(&self) -> String {
        format!("/skill:{}", self.name)
    }

    /// Keep the invocation and the user's request as two visible parts. A
    /// command-only message therefore never becomes an empty body.
    fn display(&self) -> String {
        let marker = self.marker();
        if self.suffix.trim().is_empty() {
            marker
        } else {
            format!("{marker}\n\n{}", self.suffix)
        }
    }
}

fn invocation(text: &str) -> Option<Invocation<'_>> {
    strict_invocation(text).or_else(|| loose_invocation(text))
}

/// Pi 1.4.0 expands one command only, with literal attributes and a baseDir
/// preamble. Never scan prose/fences or recursively interpret skill examples.
fn strict_invocation(text: &str) -> Option<Invocation<'_>> {
    let rest = text.strip_prefix("<skill name=\"")?;
    let (name, rest) = rest.split_once("\" location=\"")?;
    valid_name(name).then_some(())?;
    let (location, rest) = rest.split_once("\">\n")?;
    valid_location(location)?;
    // Pi also loads direct root .md files; baseDir is dirname(filePath),
    // including "/" for a skill file directly beneath the filesystem root.
    let (parent, _) = location.rsplit_once('/')?;
    let base = if parent.is_empty() { "/" } else { parent };
    let body = rest.strip_prefix(&format!("References are relative to {base}.\n\n"))?;
    let (body, tail) = body.split_once("\n</skill>")?;
    if body.contains("<skill") || body.contains("</skill>") {
        return None;
    }
    let suffix = suffix_after_close(tail)?;
    Some(Invocation { name, suffix })
}

/// The same producer wrapper without depending on its body wording. Pi may
/// refine the baseDir preamble, and a generated prompt the display cannot
/// classify must still never reach Markdown as a raw `<skill ...>` HTML block:
/// that would hide the whole message. The body itself is never displayed.
fn loose_invocation(text: &str) -> Option<Invocation<'_>> {
    let rest = text.strip_prefix("<skill name=\"")?;
    let (name, rest) = rest.split_once("\" location=\"")?;
    valid_name(name).then_some(())?;
    let (location, rest) = rest.split_once("\">\n")?;
    valid_location(location)?;
    // Close on the producer's own line; the last one cannot be part of the
    // wrapper's leading body line, and a fenced example in the body keeps the
    // body out of display either way.
    let close = rest.rfind("\n</skill>")?;
    let suffix = suffix_after_close(&rest[close + "\n</skill>".len()..])?;
    Some(Invocation { name, suffix })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}

fn valid_location(location: &str) -> Option<()> {
    (location.starts_with('/')
        && location.ends_with(".md")
        && !location.contains(['<', '>', '"', '\n', '\r']))
    .then_some(())
}

/// Pi appends `\n\n<user text>` after the closing tag, or nothing at all.
fn suffix_after_close(tail: &str) -> Option<&str> {
    if tail.is_empty() {
        Some("")
    } else {
        tail.strip_prefix("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const WRAPPER: &str = "<skill name=\"design\" location=\"/tmp/skills/design.md\">\nReferences are relative to /tmp/skills.\n\n# Design\nExact **bytes** 🦀\n</skill>";

    #[test]
    fn generated_skill_empty_body_shows_invocation_in_display_and_compact_titles() {
        use crate::session::message::{ContentBlock, MessageRole, NormalizedMessage};
        let wrapper = "<skill name=\"empty\" location=\"/tmp/skills/empty.md\">\nReferences are relative to /tmp/skills.\n\n\n</skill>";
        for (raw, display, title) in [
            (wrapper.to_owned(), "/skill:empty", "/skill:empty"),
            (
                format!("{wrapper}\n\nActual request"),
                "/skill:empty\n\nActual request",
                "Actual request",
            ),
        ] {
            assert_eq!(user_text(&raw), display);
            assert_eq!(crate::session::catalog::display_title(&raw), title);
            let message = NormalizedMessage::new(
                MessageRole::User,
                vec![ContentBlock::Text(raw.clone())],
                serde_json::json!({"text": raw, "content": raw}),
            );
            assert_eq!(
                crate::session::catalog::first_user_display_title(&message).as_deref(),
                Some(title)
            );
            assert_eq!(message.raw.value()["text"], raw);
        }
    }

    #[test]
    fn generated_skill_display_keeps_invocation_hides_payload_and_preserves_suffix() {
        assert_eq!(user_text(WRAPPER), "/skill:design");
        let raw = format!("{WRAPPER}\n\nPlease design this.\n");
        assert_eq!(user_text(&raw), "/skill:design\n\nPlease design this.\n");
        assert_eq!(
            crate::session::catalog::display_title(&raw),
            "Please design this."
        );
        let root = WRAPPER
            .replace("/tmp/skills/design.md", "/design.md")
            .replace("relative to /tmp/skills.", "relative to /.");
        assert_eq!(user_text(&root), "/skill:design");
        let large = WRAPPER.replace("# Design", &"injected body\n".repeat(10_000));
        assert_eq!(user_text(&large), "/skill:design");
        assert_eq!(
            crate::session::catalog::display_title(&large),
            "/skill:design"
        );
    }

    #[test]
    fn generated_skill_body_wording_cannot_turn_a_generated_prompt_into_markdown_html() {
        // Pi owns the baseDir preamble. A body that contains a skill example, or a
        // producer that rewords the preamble, still identifies the invocation; the
        // payload never becomes display text and never reaches Markdown as raw HTML.
        for input in [
            WRAPPER.replace("# Design", "<skill name=\"nested\">"),
            WRAPPER.replace("References are relative to", "References:"),
            WRAPPER.replace("# Design\nExact **bytes** 🦀\n", ""),
        ] {
            assert_eq!(user_text(&input), "/skill:design");
            assert_eq!(
                user_text(&format!("{input}\n\nActual request")),
                "/skill:design\n\nActual request"
            );
        }
    }

    #[test]
    fn generated_skill_examples_and_malformed_wrappers_remain_prose() {
        for input in [
            format!("Example:\n{WRAPPER}"),
            format!("```xml\n{WRAPPER}\n```"),
            WRAPPER.replace("<skill", "&lt;skill"),
            WRAPPER.replace("</skill>", ""),
            format!("{WRAPPER}trailing"),
            WRAPPER.replace("design.md", "example.xml"),
            WRAPPER.replace(
                "<skill name=\"design\"",
                "<skill name=\"design/with/slash\"",
            ),
        ] {
            assert_eq!(user_text(&input), input);
        }
    }

    #[test]
    fn generated_skill_mixed_blocks_sanitize_once_without_reinterpreting_suffix() {
        use crate::session::message::{ContentBlock, MessageRole, NormalizedMessage};
        let suffix_example = format!("{WRAPPER}\n\n{WRAPPER}");
        let message = NormalizedMessage::new(
            MessageRole::User,
            vec![
                ContentBlock::Text(suffix_example),
                ContentBlock::Text("additional request".into()),
            ],
            serde_json::json!({"content":[]}),
        );
        let expected = format!("{WRAPPER} additional request").replace('\n', " ");
        assert_eq!(
            crate::session::catalog::first_user_display_title(&message).unwrap(),
            expected
        );
    }

    #[test]
    fn generated_skill_title_projection_preserves_normalized_and_provider_source() {
        use crate::session::message::{ContentBlock, MessageRole, NormalizedMessage};
        let input = format!("{WRAPPER}\n\nActual request");
        let raw = serde_json::json!({"role":"user","content":[{"type":"text","text":input}]});
        let before = serde_json::to_vec(&raw).unwrap();
        let message = NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text(input.clone())],
            raw,
        );
        assert_eq!(
            crate::session::catalog::first_user_display_title(&message).as_deref(),
            Some("Actual request")
        );
        assert_eq!(message.blocks, vec![ContentBlock::Text(input)]);
        assert_eq!(serde_json::to_vec(&message.raw).unwrap(), before);
    }
}
