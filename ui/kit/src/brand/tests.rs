use std::{collections::HashMap, sync::Arc};

use nsh_core::{
    ApproxTextEngine, Color, Core, MountItem, NodeId, Points, Size,
    canvas::{CanvasOp, Drawing, Paint},
    element::{Component, Root},
};

use super::*;

#[component]
fn MarksFixture() -> impl IntoElement {
    marks()
}

fn marks() -> impl IntoElement {
    view().flex_col().children(
        [Color(0x202020ff), Color(0xf0f0f0ff)]
            .into_iter()
            .flat_map(|ink| {
                [
                    TerminalAgentKind::ClaudeCode,
                    TerminalAgentKind::Codex,
                    TerminalAgentKind::OpenCode,
                    TerminalAgentKind::Pi,
                ]
                .into_iter()
                .map(move |kind| {
                    agent_icon(kind)
                        .text_color(ink)
                        .label(format!("{kind:?}-{ink:?}"))
                })
            }),
    )
}

#[component]
fn ContainedMarksFixture() -> impl IntoElement {
    scroll()
        .w(px(120.0))
        .h(px(200.0))
        .on_scroll(|_: &ScrollEvent| {})
        .label("Brand list")
        .child(marks())
}

#[component]
fn EveryMarkFixture() -> impl IntoElement {
    every_mark()
}

fn every_mark() -> impl IntoElement {
    view()
        .flex_col()
        .children(MARKS.iter().map(|mark| mark_icon(mark).label(mark.key)))
}

/// A settled fixture: its core, the labels it published and its canvas drawings.
type Mounted = (
    Core<ApproxTextEngine>,
    HashMap<String, NodeId>,
    HashMap<NodeId, Arc<Drawing>>,
);

/// Mounts `C` and settles it, then reports the labels and canvas drawings it published.
fn mounted<C: Component<Props = ()>>() -> Mounted {
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(400.0), Points(400.0)));
    core.mount_root(&Root::new::<C>(|| ()));
    let mut labels = HashMap::new();
    let mut drawings = HashMap::new();
    for _ in 0..8 {
        core.run_component_tasks();
        if let Some(batch) = core.commit() {
            for item in batch.items {
                match item {
                    MountItem::ViewProps { id, props } => {
                        if let Some(label) = props.accessibility.label {
                            labels.insert(label.to_string(), id);
                        }
                    }
                    MountItem::Canvas { id, drawing } => {
                        drawings.insert(id, drawing);
                    }
                    _ => {}
                }
            }
        }
    }
    (core, labels, drawings)
}

#[test]
fn intrinsic_brand_sizes_do_not_create_a_scroll_range() {
    let (core, labels, _) = mounted::<ContainedMarksFixture>();
    let (_, content, viewport, _) = core.scroll_listener(labels["Brand list"]).unwrap();
    assert!(
        content.width.0 <= viewport.width.0,
        "{content:?}, {viewport:?}"
    );
    assert!(
        content.height.0 <= viewport.height.0,
        "{content:?}, {viewport:?}"
    );
}

#[test]
fn official_marks_render_vectors_and_preserve_brand_or_inherited_colors() {
    let (core, labels, drawings) = mounted::<MarksFixture>();
    assert_eq!(labels.len(), 8);
    for ink in [Color(0x202020ff), Color(0xf0f0f0ff)] {
        for (kind, colors) in [
            (TerminalAgentKind::ClaudeCode, vec![Color(0xd97757ff)]),
            (TerminalAgentKind::Codex, vec![ink]),
            (TerminalAgentKind::OpenCode, vec![ink, ink]),
            (
                TerminalAgentKind::Pi,
                vec![Color(0xf09082ff), Color(0x4d9abfff), Color(0xf1be58ff)],
            ),
        ] {
            let id = labels[&format!("{kind:?}-{ink:?}")];
            let ops = &drawings[&id].ops;
            let fills: Vec<_> = ops
                .iter()
                .filter_map(|op| match op {
                    CanvasOp::FillStyle(Paint::Color(color)) => Some(*color),
                    _ => None,
                })
                .collect();
            assert_eq!(fills, colors, "{kind:?} retains its official fills");
            assert_eq!(
                ops.iter()
                    .filter(|op| matches!(op, CanvasOp::Fill(..)))
                    .count(),
                colors.len(),
                "{kind:?} renders real paths rather than a placeholder"
            );
            let bounds = core.measure(id).expect("brand icon bounds");
            assert_eq!(bounds.frame.size.width.0, dimension::ICON);
            assert_eq!(bounds.frame.size.height.0, dimension::ICON);
        }
    }
}

#[test]
fn every_bundled_mark_draws_vectors_without_fonts_or_raster_images() {
    for mark in MARKS {
        assert!(
            !mark.markup.contains("<text") && !mark.markup.contains("<image"),
            "{} must draw without fonts or images: the canvas replay has neither",
            mark.key
        );
    }
    let (_, labels, drawings) = mounted::<EveryMarkFixture>();
    for mark in MARKS {
        let id = labels[mark.key];
        assert!(
            !drawings[&id].ops.is_empty(),
            "{} renders real vector operations",
            mark.key
        );
    }
}

#[test]
fn keys_and_aliases_name_exactly_one_mark() {
    let mut seen = HashMap::new();
    for mark in MARKS {
        assert_eq!(mark.key, mark.key.trim().to_ascii_lowercase());
        for key in std::iter::once(mark.key).chain(mark.aliases.iter().copied()) {
            if let Some(other) = seen.insert(key, mark.key) {
                panic!("{key} names both {other} and {}", mark.key);
            }
            assert_eq!(agent_mark(key).map(|mark| mark.key), Some(mark.key));
        }
    }
}

#[test]
fn every_adapted_kind_owns_exactly_one_mark() {
    for &kind in TerminalAgentKind::ALL {
        assert_eq!(adapted_mark(kind).adapted, Some(kind));
        assert_eq!(
            MARKS
                .iter()
                .filter(|mark| mark.adapted == Some(kind))
                .count(),
            1,
            "{kind:?} owns exactly one mark"
        );
    }
}

#[test]
fn agent_mark_recognizes_registered_native_and_acp_keys_only() {
    for (key, mark) in [
        ("pi", "pi"),
        ("pi-acp", "pi"),
        ("codex", "codex"),
        ("codex-acp", "codex"),
        ("Codex", "codex"),
        ("claude", "claude-code"),
        ("claude-code", "claude-code"),
        ("claude_code", "claude-code"),
        ("claude-acp", "claude-code"),
        ("opencode", "opencode"),
        ("opencode-acp", "opencode"),
    ] {
        assert_eq!(agent_mark(key).map(|mark| mark.key), Some(mark), "{key}");
    }
    for (key, kind) in [
        ("pi", TerminalAgentKind::Pi),
        ("codex-acp", TerminalAgentKind::Codex),
        ("claude", TerminalAgentKind::ClaudeCode),
        ("opencode", TerminalAgentKind::OpenCode),
    ] {
        assert_eq!(agent_mark(key).and_then(|mark| mark.adapted), Some(kind));
    }
    assert_eq!(agent_mark("fixture"), None);
}

#[test]
fn unadapted_agents_have_marks_without_becoming_adapted() {
    // The ACP registration and terminal profile share a brand, not a runtime.
    let antigravity = agent_mark("agy").expect("antigravity mark");
    assert_eq!(antigravity.key, "antigravity-acp");
    assert_eq!(agent_mark("antigravity-acp"), Some(antigravity));
    assert_eq!(antigravity.adapted, Some(TerminalAgentKind::Antigravity));
    for key in ["gemini", "goose", "qwen"] {
        let mark = agent_mark(key).expect("bundled mark");
        assert_eq!(mark.adapted, None, "{key} is not an adapted agent");
    }
    assert_eq!(agent_mark("  Gemini ").map(|mark| mark.key), Some("gemini"));
}
