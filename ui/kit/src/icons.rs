//! Compile-time Tabler artwork keyed by stable Morino icon names.
//!
//! The registry maps semantic names to upstream SVGs in `assets/icons/tabler`.
//! Renderers supply the tint via `currentColor`; filled variants communicate state.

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
    "alert-circle" => "outline/alert-circle.svg",
    "archive" => "outline/archive.svg",
    "arrow-down" => "outline/arrow-down.svg",
    "arrow-left" => "outline/arrow-left.svg",
    "arrow-right" => "outline/arrow-right.svg",
    "arrow-up" => "outline/arrow-up.svg",
    "asterisk" => "outline/asterisk.svg",
    "ban" => "outline/ban.svg",
    "book-open" => "outline/book.svg",
    "bot" => "outline/robot.svg",
    "brain" => "outline/brain.svg",
    "brain-circuit" => "outline/circuit-cell.svg",
    "calendar" => "outline/calendar.svg",
    "case-sensitive" => "outline/letter-case.svg",
    "check" => "outline/check.svg",
    "chevron-down" => "outline/chevron-down.svg",
    "chevron-left" => "outline/chevron-left.svg",
    "chevron-right" => "outline/chevron-right.svg",
    "chevron-up" => "outline/chevron-up.svg",
    "chevrons-up-down" => "outline/selector.svg",
    "circle-check" => "outline/circle-check.svg",
    "circle-gauge" => "outline/gauge.svg",
    "circle-minus" => "outline/circle-minus.svg",
    "circle-x" => "outline/circle-x.svg",
    "clipboard" => "outline/clipboard.svg",
    "clock" => "outline/clock.svg",
    "close" => "outline/x.svg",
    "cloud" => "outline/cloud.svg",
    "code" => "outline/code.svg",
    "columns-2" => "outline/layout-columns.svg",
    "copy" => "outline/copy.svg",
    "dash" => "outline/minus.svg",
    "ellipsis" => "outline/dots.svg",
    "external-link" => "outline/external-link.svg",
    "eye" => "outline/eye.svg",
    "eye-off" => "outline/eye-off.svg",
    "file" => "outline/file.svg",
    "file-plus" => "outline/file-plus.svg",
    "file-text" => "outline/file-description.svg",
    "files" => "outline/files.svg",
    "fold" => "outline/fold.svg",
    "folder" => "outline/folder.svg",
    "folder-open" => "outline/folder-open.svg",
    "folder-plus" => "outline/folder-plus.svg",
    "git-all" => "outline/git-all.svg",
    "git-branch" => "outline/git-branch.svg",
    "git-commit" => "outline/git-commit.svg",
    "globe" => "outline/globe.svg",
    "image" => "outline/photo.svg",
    "import" => "outline/download.svg",
    "inbox" => "outline/inbox.svg",
    "info" => "outline/info-circle.svg",
    "inspector" => "outline/layout-sidebar-right.svg",
    "layers" => "outline/stack-2.svg",
    "layout-dashboard" => "outline/layout-dashboard.svg",
    "link" => "outline/link.svg",
    "list" => "outline/list.svg",
    "loader" => "outline/loader.svg",
    "loader-circle" => "outline/loader-2.svg",
    "maximize" => "outline/maximize.svg",
    "message-square" => "outline/message.svg",
    "minimize" => "outline/minimize.svg",
    "minus" => "outline/minus.svg",
    "moon" => "outline/moon.svg",
    "palette" => "outline/palette.svg",
    "panel-bottom" => "outline/layout-bottombar.svg",
    "panel-bottom-open" => "outline/layout-bottombar-expand.svg",
    "panel-left" => "outline/layout-sidebar.svg",
    "panel-left-close" => "outline/layout-sidebar-left-collapse.svg",
    "panel-left-fill" => "filled/layout-sidebar.svg",
    "panel-left-open" => "outline/layout-sidebar-left-expand.svg",
    "panel-right" => "outline/layout-sidebar-right.svg",
    "panel-right-close" => "outline/layout-sidebar-right-collapse.svg",
    "panel-right-fill" => "filled/layout-sidebar-right.svg",
    "panel-right-open" => "outline/layout-sidebar-right-expand.svg",
    "paperclip" => "outline/paperclip.svg",
    "pause" => "outline/player-pause.svg",
    "pencil" => "outline/pencil.svg",
    "play" => "outline/player-play.svg",
    "plus" => "outline/plus.svg",
    "refresh-cw" => "outline/refresh.svg",
    "replace" => "outline/replace.svg",
    "rows-2" => "outline/layout-rows.svg",
    "save" => "outline/device-floppy.svg",
    "search" => "outline/search.svg",
    "server" => "outline/server.svg",
    "settings" => "outline/settings.svg",
    "settings-2" => "outline/adjustments-horizontal.svg",
    "sort-ascending" => "outline/sort-ascending.svg",
    "sort-descending" => "outline/sort-descending.svg",
    "space" => "outline/space.svg",
    "square" => "outline/square.svg",
    "square-terminal" => "outline/terminal-2.svg",
    "star" => "outline/star.svg",
    "star-fill" => "filled/star.svg",
    "sun" => "outline/sun.svg",
    "tag" => "outline/tag.svg",
    "terminal" => "outline/terminal.svg",
    "trash" => "outline/trash.svg",
    "triangle-alert" => "outline/alert-triangle.svg",
    "undo-2" => "outline/arrow-back-up.svg",
    "unfold" => "outline/unfold.svg",
    "unlink" => "outline/unlink.svg",
    "user" => "outline/user.svg",
    "window-close" => "outline/x.svg",
    "window-maximize" => "outline/square.svg",
    "window-minimize" => "outline/minus.svg",
    "window-restore" => "outline/squares.svg",
    "worktree" => "outline/git-fork.svg",
    "wrap-text" => "outline/wrap-text.svg",
    "wrench" => "outline/tool.svg",
];

/// Look up SVG markup for a semantic icon name (not an upstream filename).
pub fn markup(name: &str) -> Option<&'static str> {
    if name == "keyboard" {
        return Some(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="6" width="18" height="12" rx="2"/><path d="M7 10h.01m5 0h.01m5 0h.01M7 14h.01m3 0h4m3 0h.01"/></svg>"#,
        );
    }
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
        for name in ["arrow-left", "archive", "undo-2", "trash", "unlink"] {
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
            let attributes: &[&str] = if *name == "star-fill" {
                &["fill=\"currentColor\""]
            } else {
                &[
                    "fill=\"none\"",
                    "stroke=\"currentColor\"",
                    "stroke-width=\"2\"",
                    "stroke-linecap=\"round\"",
                    "stroke-linejoin=\"round\"",
                ]
            };
            for attribute in attributes {
                assert!(svg.contains(attribute), "{name} must declare {attribute}");
            }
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
