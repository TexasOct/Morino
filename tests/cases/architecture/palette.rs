//! Repository-level parity between the public palette and the visual preview.
use octarium_ui_theme::design::{ColorRole, color, opacity};

#[test]
fn palette_matches_preview_roles_in_both_appearances() {
    // Compare against the visual authority, without a second table of raw RGB.
    let path = super::scanner::workspace_root().join("docs/previews/modern.html");
    let preview = super::scanner::source(&path);
    let block = |selector| {
        preview
            .split_once(selector)
            .expect("preview selector")
            .1
            .split_once('}')
            .expect("preview block")
            .0
    };
    let dark = block(":root {");
    let light = block(":root[data-theme=\"light\"] {");
    for (role, token) in [
        (ColorRole::Shell, "shell"),
        (ColorRole::Pane, "surface"),
        (ColorRole::Chrome, "chrome"),
        (ColorRole::Inset, "inset"),
        (ColorRole::Raised, "raised"),
        (ColorRole::Hover, "hover"),
        (ColorRole::Text, "text"),
        (ColorRole::Body, "body"),
        (ColorRole::Muted, "muted"),
        (ColorRole::Quiet, "quiet"),
        (ColorRole::Border, "line"),
        (ColorRole::SoftBorder, "soft-line"),
        (ColorRole::InputBorder, "input-line"),
        (ColorRole::Accent, "accent"),
        (ColorRole::OnAccent, "on-accent"),
        (ColorRole::Selection, "accent-surface"),
        (ColorRole::SelectionBorder, "accent-border"),
        (ColorRole::Focus, "focus"),
        (ColorRole::Success, "success"),
        (ColorRole::SuccessSurface, "success-surface"),
        (ColorRole::Warning, "warning"),
        (ColorRole::Danger, "danger"),
        (ColorRole::DangerSurface, "danger-surface"),
        (ColorRole::Overlay, "overlay-surface"),
        (ColorRole::WindowEdge, "window-edge"),
        (ColorRole::UserMessage, "message-surface"),
        (ColorRole::UserMessageBorder, "message-border"),
        (ColorRole::Composer, "composer-surface"),
        (ColorRole::ComposerBorder, "composer-border"),
    ] {
        let pair = color(role);
        for ((css, rgb), alpha) in [(light, pair.light), (dark, pair.dark)]
            .into_iter()
            .zip(opacity(role))
        {
            let declaration = format!("--{token}:");
            let value = css.split_once(&declaration).expect("preview token").1;
            let value = value.split_once(';').expect("preview value").0.trim();
            let mut expected = format!("#{rgb:06x}");
            if alpha < 1.0 {
                use std::fmt::Write as _;
                write!(expected, "{:02x}", (alpha * 255.0).round() as u8).unwrap();
            }
            assert_eq!(expected, value, "{role:?}");
        }
    }
}
