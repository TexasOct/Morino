//! Compile-time Tabler artwork keyed by stable Morino icon names.
//!
//! The registry maps semantic names to upstream SVGs in `assets/icons/tabler`.
//! Renderers supply the tint via `currentColor`; Morino defaults to Tabler
//! `filled` artwork and retains `outline` variants for icons without an
//! upstream `filled` glyph, unselected state-pair counterparts, and hollow
//! desktop window controls.

macro_rules! drawings {
    ($($name:literal => $file:literal),* $(,)?) => {
        &[$((
            $name,
            include_str!(concat!("../../../assets/icons/tabler/", $file)),
        )),*]
    };
}

/// Sorted by semantic name for binary search, not by upstream filename.
pub const DRAWINGS: &[(&str, &str)] = drawings![
    "alert-circle" => "filled/alert-circle.svg",
    "archive" => "filled/archive.svg",
    "arrow-down" => "outline/arrow-down.svg",
    "arrow-left" => "outline/arrow-left.svg",
    "arrow-right" => "outline/arrow-right.svg",
    "arrow-up" => "outline/arrow-up.svg",
    "arrows-maximize" => "outline/arrows-maximize.svg",
    "asterisk" => "outline/asterisk.svg",
    "ban" => "filled/ban.svg",
    "bell" => "filled/bell.svg",
    "book-open" => "filled/book.svg",
    "bot" => "outline/robot.svg",
    "brain" => "outline/brain.svg",
    "brain-circuit" => "outline/circuit-cell.svg",
    "browser" => "filled/compass.svg",
    "calendar" => "filled/calendar.svg",
    "case-sensitive" => "outline/letter-case.svg",
    "check" => "filled/check.svg",
    "chevron-down" => "filled/chevron-down.svg",
    "chevron-left" => "outline/chevron-left.svg",
    "chevron-right" => "filled/chevron-right.svg",
    "chevron-up" => "outline/chevron-up.svg",
    "chevrons-up-down" => "filled/caret-up-down.svg",
    "circle-check" => "filled/circle-check.svg",
    "circle-gauge" => "filled/gauge.svg",
    "circle-minus" => "filled/circle-minus.svg",
    "circle-x" => "filled/circle-x.svg",
    "clipboard" => "filled/clipboard.svg",
    "clock" => "filled/clock.svg",
    "close" => "filled/x.svg",
    "cloud" => "filled/cloud.svg",
    "code" => "outline/code.svg",
    "columns-2" => "outline/layout-columns.svg",
    "copy" => "outline/copy.svg",
    "dash" => "outline/minus.svg",
    "ellipsis" => "filled/dots.svg",
    "external-link" => "filled/external-link.svg",
    "eye" => "outline/eye.svg",
    "eye-off" => "outline/eye-off.svg",
    "file" => "filled/file.svg",
    "file-plus" => "outline/file-plus.svg",
    "file-text" => "filled/file-description.svg",
    "files" => "filled/files.svg",
    "fold" => "outline/fold.svg",
    "folder" => "filled/folder.svg",
    "folder-open" => "filled/folder-open.svg",
    "folder-plus" => "outline/folder-plus.svg",
    "git" => "outline/brand-git.svg",
    "git-all" => "outline/git-all.svg",
    "git-branch" => "outline/git-branch.svg",
    "git-commit" => "outline/git-commit.svg",
    "globe" => "filled/world.svg",
    "image" => "filled/photo.svg",
    "import" => "filled/download.svg",
    "inbox" => "filled/inbox.svg",
    "info" => "filled/info-circle.svg",
    "inspector" => "filled/layout-sidebar-right.svg",
    "key" => "outline/key.svg",
    "keyboard" => "filled/keyboard.svg",
    "layers" => "filled/stack-2.svg",
    "layout-dashboard" => "filled/layout-dashboard.svg",
    "link" => "filled/link.svg",
    "list" => "filled/list.svg",
    "loader" => "outline/loader.svg",
    "loader-circle" => "outline/loader-2.svg",
    "maximize" => "outline/maximize.svg",
    "message-square" => "filled/message.svg",
    "minimize" => "outline/minimize.svg",
    "minus" => "outline/minus.svg",
    "moon" => "filled/moon.svg",
    "palette" => "filled/palette.svg",
    "panel-bottom" => "filled/layout-bottombar.svg",
    "panel-bottom-open" => "filled/layout-bottombar-expand.svg",
    "panel-left" => "outline/layout-sidebar.svg",
    "panel-left-close" => "filled/layout-sidebar-left-collapse.svg",
    "panel-left-fill" => "filled/layout-sidebar.svg",
    "panel-left-open" => "filled/layout-sidebar-left-expand.svg",
    "panel-right" => "outline/layout-sidebar-right.svg",
    "panel-right-close" => "filled/layout-sidebar-right-collapse.svg",
    "panel-right-fill" => "filled/layout-sidebar-right.svg",
    "panel-right-open" => "filled/layout-sidebar-right-expand.svg",
    "paperclip" => "outline/paperclip.svg",
    "pause" => "filled/player-pause.svg",
    "pencil" => "filled/pencil.svg",
    "play" => "filled/player-play.svg",
    "plus" => "filled/plus.svg",
    "refresh-cw" => "outline/reload.svg",
    "replace" => "filled/replace.svg",
    "rows-2" => "outline/layout-rows.svg",
    "save" => "filled/device-floppy.svg",
    "search" => "outline/search.svg",
    "server" => "outline/server.svg",
    "settings" => "filled/settings.svg",
    "settings-2" => "filled/adjustments-horizontal.svg",
    "shield" => "outline/shield.svg",
    "signal" => "outline/signal.svg",
    "sort-ascending" => "filled/sort-ascending-2.svg",
    "sort-descending" => "filled/sort-descending-2.svg",
    "space" => "outline/space.svg",
    "square" => "filled/square.svg",
    "square-terminal" => "filled/terminal-2.svg",
    "star" => "outline/star.svg",
    "star-fill" => "filled/star.svg",
    "sun" => "filled/sun.svg",
    "tag" => "filled/tag.svg",
    "tailscale" => "filled/tailscale.svg",
    "terminal" => "outline/terminal.svg",
    "trash" => "filled/trash.svg",
    "triangle-alert" => "filled/alert-triangle.svg",
    "undo-2" => "outline/arrow-back-up.svg",
    "unfold" => "outline/unfold.svg",
    "unlink" => "outline/unlink.svg",
    "user" => "filled/user.svg",
    "wifi" => "outline/wifi.svg",
    "window-close" => "filled/x.svg",
    "window-maximize" => "outline/square.svg",
    "window-minimize" => "outline/minus.svg",
    "window-restore" => "outline/squares.svg",
    "worktree" => "filled/binary-tree-2.svg",
    "wrap-text" => "outline/wrap-text.svg",
    "wrench" => "filled/tool.svg",
];

/// Look up SVG markup for a semantic icon name (not an upstream filename).
pub fn markup(name: &str) -> Option<&'static str> {
    if name == "grip-vertical" {
        return Some(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="9" cy="5" r="1"/><circle cx="9" cy="12" r="1"/><circle cx="9" cy="19" r="1"/><circle cx="15" cy="5" r="1"/><circle cx="15" cy="12" r="1"/><circle cx="15" cy="19" r="1"/></svg>"#,
        );
    }
    if name == "corner-down-left" {
        return Some(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 6v6a3 3 0 0 1 -3 3h-10l4 -4m0 8l-4 -4"/></svg>"#,
        );
    }
    DRAWINGS
        .binary_search_by_key(&name, |(candidate, _)| *candidate)
        .ok()
        .and_then(|index| {
            // Tabler source files start with a metadata comment. Pass only the
            // SVG element to renderers that expect markup to start at the root.
            let source = DRAWINGS[index].1;
            source.find("<svg").map(|start| &source[start..])
        })
}

/// Look up bytes for callers using the `icons/<name>.svg` asset path.
pub fn drawing(path: &str) -> Option<&'static [u8]> {
    let name = path.strip_prefix("icons/")?.strip_suffix(".svg")?;
    markup(name).map(str::as_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawings_are_sorted_and_unique() {
        for pair in DRAWINGS.windows(2) {
            assert!(
                pair[0].0 < pair[1].0,
                "{} must sort before {}",
                pair[0].0,
                pair[1].0
            );
        }
    }

    #[test]
    fn drawings_answer_only_kit_icon_paths() {
        assert!(drawing("icons/plus.svg").is_some());
        assert!(drawing("icons/grip-vertical.svg").is_some());
        assert!(drawing("icons/corner-down-left.svg").is_some());
        let grip = markup("grip-vertical").unwrap();
        assert!(grip.starts_with("<svg"));
        assert!(!grip.contains('#'));
        let enter = markup("corner-down-left").unwrap();
        assert!(enter.starts_with("<svg"));
        assert!(!enter.contains('#'));
        assert!(drawing("icons/brain.svg").is_some());
        assert!(drawing("icons/brain-circuit.svg").is_some());
        assert!(drawing("plus.svg").is_none());
        assert!(drawing("icons/plus.png").is_none());
        assert!(drawing("other/plus.svg").is_none());
    }

    #[test]
    fn modern_foundation_icons_are_registered_and_close_is_reused() {
        for name in [
            "sun",
            "moon",
            "list",
            "layers",
            "circle-gauge",
            "image",
            "close",
            "wrench",
        ] {
            assert!(drawing(&format!("icons/{name}.svg")).is_some(), "{name}");
        }
    }

    #[test]
    fn host_and_project_action_icons_are_registered() {
        for name in ["arrow-left", "archive", "bell", "undo-2", "trash", "unlink"] {
            assert!(drawing(&format!("icons/{name}.svg")).is_some(), "{name}");
        }
    }

    #[test]
    fn drawings_keep_tabler_geometry_and_theme_tint() {
        for (name, _) in DRAWINGS {
            let svg = markup(name).unwrap_or_else(|| panic!("{name} is not an SVG"));
            assert!(svg.starts_with("<svg"), "{name} is not an SVG");
            assert!(svg.contains("viewBox=\"0 0 24 24\""), "{name} grid");
            assert!(!svg.contains('#'), "{name} must stay tintable");
            for forbidden in ["<text", "<image", "<script", "<foreignObject", "<style"] {
                assert!(
                    !svg.contains(forbidden),
                    "{name} must not contain {forbidden}"
                );
            }
            let is_filled = svg.contains("fill=\"currentColor\"") && !svg.contains("fill=\"none\"");
            let is_outline = [
                "fill=\"none\"",
                "stroke=\"currentColor\"",
                "stroke-width=\"2\"",
                "stroke-linecap=\"round\"",
                "stroke-linejoin=\"round\"",
            ]
            .iter()
            .all(|attr| svg.contains(attr));
            assert!(
                is_filled || is_outline,
                "{name} must be pure Tabler filled or 2px outline artwork"
            );
        }

        for name in [
            "settings",
            "folder",
            "folder-open",
            "browser",
            "cloud",
            "globe",
            "sun",
            "moon",
            "trash",
            "keyboard",
            "panel-left-fill",
            "panel-right-fill",
            "star-fill",
            "ban",
            "circle-minus",
            "inbox",
            "square-terminal",
            "worktree",
            "wrench",
            "sort-ascending",
            "sort-descending",
            "chevrons-up-down",
        ] {
            let svg = markup(name).unwrap();
            assert!(
                svg.contains("fill=\"currentColor\"") && !svg.contains("fill=\"none\""),
                "{name} must use Tabler filled artwork"
            );
        }

        for name in [
            "arrows-maximize",
            "columns-2",
            "copy",
            "eye",
            "file-plus",
            "git",
            "star",
            "panel-left",
            "panel-right",
            "refresh-cw",
            "rows-2",
            "search",
            "server",
            "window-maximize",
            "window-restore",
            "window-minimize",
        ] {
            let svg = markup(name).unwrap();
            assert!(
                svg.contains("fill=\"none\""),
                "{name} must stay Tabler outline artwork"
            );
        }
    }

    #[test]
    fn state_pairs_use_distinct_artwork() {
        for (a, b) in [
            ("star", "star-fill"),
            ("folder", "folder-open"),
            ("window-maximize", "window-restore"),
            ("panel-left", "panel-left-fill"),
            ("panel-left-open", "panel-left-close"),
            ("panel-right", "panel-right-fill"),
            ("panel-right-open", "panel-right-close"),
        ] {
            assert_ne!(markup(a).unwrap(), markup(b).unwrap(), "{a} / {b}");
        }
    }
}
