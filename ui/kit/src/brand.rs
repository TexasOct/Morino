//! Official agent artwork shared across product surfaces.
//!
//! One bundled mark per agent, keyed by the ACP registry id that names it and by
//! the product keys the daemon registers. Adapted agents ([`TerminalAgentKind`])
//! also own launch paths; every other mark is display-only, so an agent the client
//! can name but not yet drive still shows its own artwork instead of a placeholder.
use morino_domain::workspace::TerminalAgentKind;
use nsh_core::{element::ImageSrc, prelude::*};

use crate::style::dimension;

/// One bundled agent mark: artwork, the agent it identifies and its other keys.
#[derive(Debug, PartialEq, Eq)]
pub struct AgentMark {
    /// The stable key, which is also the bundled asset's file stem.
    pub key: &'static str,
    /// The adapted agent this mark identifies; `None` for a display-only mark.
    pub adapted: Option<TerminalAgentKind>,
    /// Other keys that name the same agent: registry ids, product keys and the
    /// spellings older clients persisted.
    pub aliases: &'static [&'static str],
    pub markup: &'static str,
}

impl AgentMark {
    fn answers_to(&self, key: &str) -> bool {
        self.key == key || self.aliases.contains(&key)
    }
}

macro_rules! marks {
    ($(($key:literal, $adapted:expr, [$($alias:literal),* $(,)?])),* $(,)?) => {
        &[$(AgentMark {
            key: $key,
            adapted: $adapted,
            aliases: &[$($alias),*],
            markup: include_str!(concat!("../../../assets/icons/brand/", $key, ".svg")),
        }),*]
    };
}

/// Sorted by key so the table reads like the directory it embeds.
pub const MARKS: &[AgentMark] = marks![
    ("agoragentic-acp", None, []),
    ("amp-acp", None, ["amp"]),
    (
        "antigravity-acp",
        Some(TerminalAgentKind::Antigravity),
        ["agy", "antigravity"]
    ),
    ("auggie", None, []),
    ("autohand", None, []),
    ("bob", None, []),
    (
        "claude-code",
        Some(TerminalAgentKind::ClaudeCode),
        ["claude", "claude_code", "claude-acp"]
    ),
    ("cline", None, []),
    ("codebuddy-code", None, ["codebuddy"]),
    ("codex", Some(TerminalAgentKind::Codex), ["codex-acp"]),
    ("cortex-code", None, []),
    ("corust-agent", None, []),
    ("crow-cli", None, []),
    (
        "cursor",
        Some(TerminalAgentKind::Cursor),
        ["cursor-agent", "cursor-cli"]
    ),
    ("deepagents", None, []),
    ("devin", None, []),
    ("dimcode", None, []),
    (
        "factory-droid",
        Some(TerminalAgentKind::Droid),
        ["droid", "factory"]
    ),
    ("fast-agent", None, []),
    ("gemini", None, ["gemini-cli"]),
    (
        "github-copilot",
        Some(TerminalAgentKind::Copilot),
        ["github-copilot-cli", "copilot"]
    ),
    ("glm-acp-agent", None, ["glm"]),
    ("goose", None, []),
    ("grok-build", None, ["grok"]),
    ("harn", None, []),
    ("junie", None, ["jetbrains-junie"]),
    (
        "kilo",
        Some(TerminalAgentKind::Kilo),
        ["kilo-code", "kilocode"]
    ),
    ("kimchi", None, []),
    ("kimi", None, ["kimi-code", "kimi-cli"]),
    ("kiro", None, []),
    ("minimax-code", None, []),
    ("minion-code", None, []),
    ("mistral-vibe", None, ["mistral", "vibe"]),
    ("muse-code", None, []),
    ("nova", None, []),
    (
        "opencode",
        Some(TerminalAgentKind::OpenCode),
        ["opencode-acp"]
    ),
    ("pi", Some(TerminalAgentKind::Pi), ["pi-acp"]),
    ("poolside", None, []),
    ("qoder", None, []),
    ("qwen-code", None, ["qwen"]),
    ("sigit", None, []),
    ("stakpak", None, []),
];

/// The mark a registered product or ACP registry key names. Unknown agents have
/// none, and a display label is never a key.
pub fn agent_mark(key: &str) -> Option<&'static AgentMark> {
    let key = key.trim().to_ascii_lowercase();
    let key = key.as_str();
    MARKS.iter().find(|mark| mark.answers_to(key))
}

const OSC_TITLE_PHRASES: &[(&[&str], &str)] = &[
    (&["claude", "code"], "claude-code"),
    (&["github", "copilot"], "github-copilot"),
    (&["factory", "droid"], "factory-droid"),
    (&["kilo", "code"], "kilo"),
    (&["gemini", "cli"], "gemini"),
    (&["cursor", "agent"], "cursor"),
    (&["cursor", "cli"], "cursor"),
    (&["mistral", "vibe"], "mistral-vibe"),
    (&["qwen", "code"], "qwen-code"),
    (&["kimi", "code"], "kimi"),
    (&["kimi", "cli"], "kimi"),
    (&["minimax", "code"], "minimax-code"),
    (&["minion", "code"], "minion-code"),
    (&["cortex", "code"], "cortex-code"),
    (&["corust", "agent"], "corust-agent"),
    (&["crow", "cli"], "crow-cli"),
    (&["fast", "agent"], "fast-agent"),
    (&["grok", "build"], "grok-build"),
    (&["jetbrains", "junie"], "junie"),
    (&["muse", "code"], "muse-code"),
    (&["codebuddy", "code"], "codebuddy-code"),
    (&["open", "code"], "opencode"),
    (&["glm", "agent"], "glm-acp-agent"),
];

const OSC_TITLE_TOKENS: &[(&str, &str)] = &[
    ("claude-code", "claude-code"),
    ("claude_code", "claude-code"),
    ("claude-acp", "claude-code"),
    ("claude", "claude-code"),
    ("codex-acp", "codex"),
    ("codex", "codex"),
    ("opencode-acp", "opencode"),
    ("opencode", "opencode"),
    ("antigravity-acp", "antigravity-acp"),
    ("antigravity", "antigravity-acp"),
    ("github-copilot-cli", "github-copilot"),
    ("github-copilot", "github-copilot"),
    ("copilot", "github-copilot"),
    ("kilo-code", "kilo"),
    ("kilocode", "kilo"),
    ("kilo", "kilo"),
    ("gemini-cli", "gemini"),
    ("gemini", "gemini"),
    ("cursor-agent", "cursor"),
    ("cursor-cli", "cursor"),
    ("cursor", "cursor"),
    ("factory-droid", "factory-droid"),
    ("droid", "factory-droid"),
    ("cline", "cline"),
    ("codebuddy-code", "codebuddy-code"),
    ("codebuddy", "codebuddy-code"),
    ("goose", "goose"),
    ("kiro", "kiro"),
    ("qoder", "qoder"),
    ("kimi-code", "kimi"),
    ("kimi-cli", "kimi"),
    ("kimi", "kimi"),
    ("qwen-code", "qwen-code"),
    ("qwen", "qwen-code"),
    ("minimax-code", "minimax-code"),
    ("minimax", "minimax-code"),
    ("mistral-vibe", "mistral-vibe"),
    ("mistral", "mistral-vibe"),
    ("devin", "devin"),
    ("jetbrains-junie", "junie"),
    ("junie", "junie"),
    ("auggie", "auggie"),
    ("autohand", "autohand"),
    ("deepagents", "deepagents"),
    ("dimcode", "dimcode"),
    ("grok-build", "grok-build"),
    ("grok", "grok-build"),
    ("harn", "harn"),
    ("kimchi", "kimchi"),
    ("poolside", "poolside"),
    ("sigit", "sigit"),
    ("stakpak", "stakpak"),
    ("agoragentic-acp", "agoragentic-acp"),
    ("agoragentic", "agoragentic-acp"),
];

const OSC_TITLE_ANCHORED_PREFIXES: &[(&str, &str)] = &[
    ("pi", "pi"),
    ("agy", "antigravity-acp"),
    ("amp", "amp-acp"),
    ("bob", "bob"),
    ("glm", "glm-acp-agent"),
    ("nova", "nova"),
];

fn is_osc_title_boundary(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '(' | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | ':'
                | ';'
                | ','
                | '|'
                | '—'
                | '–'
                | '·'
                | '"'
                | '\''
                | '!'
                | '?'
        )
}

fn matches_anchored_prefix(lower: &str, prefix: &str) -> bool {
    let Some(rest) = lower.strip_prefix(prefix) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let trimmed = rest.trim_start();
    if trimmed
        .chars()
        .next()
        .is_some_and(|ch| matches!(ch, '-' | '—' | '–' | '·' | ':' | '|' | '/'))
    {
        return true;
    }
    if rest.starts_with(char::is_whitespace) {
        let after_v = trimmed.strip_prefix('v').unwrap_or(trimmed);
        return after_v.chars().next().is_some_and(|ch| ch.is_ascii_digit());
    }
    false
}

/// Match an OSC 0/2 terminal title to a bundled [`AgentMark`] using Herdr-style
/// spinner stripping and word/phrase/anchored-prefix rules so short keys like
/// `pi`, `amp`, and `bob` do not false-match ordinary paths, hostnames, or words.
pub fn match_osc_title(raw_title: &str) -> Option<&'static AgentMark> {
    let normalized = morino_domain::workspace::normalize_osc_title(raw_title);
    if normalized.is_empty() {
        return None;
    }
    // Tier 1: unambiguous leading symbols/prefixes.
    if let Some(rest) = normalized.strip_prefix('π')
        && (rest.is_empty()
            || rest.starts_with(char::is_whitespace)
            || rest
                .trim_start()
                .chars()
                .next()
                .is_some_and(|ch| matches!(ch, '-' | '—' | '–' | '·' | ':' | '|' | '/')))
    {
        return agent_mark("pi");
    }
    let lower = normalized.to_lowercase();
    if let Some(rest) = lower.strip_prefix("oc") {
        let trimmed = rest.trim_start();
        if trimmed
            .chars()
            .next()
            .is_some_and(|ch| matches!(ch, '|' | ':' | '—' | '–' | '·'))
            || (rest.starts_with(char::is_whitespace) && trimmed.starts_with('-'))
        {
            return agent_mark("opencode");
        }
    }

    // Tier 2: multi-word brand phrases on word boundaries.
    let phrase_tokens: Vec<&str> = lower
        .split(|ch: char| !ch.is_alphanumeric() && ch != '@' && ch != '/' && ch != '.')
        .filter(|token| !token.is_empty())
        .collect();
    for &(phrase, key) in OSC_TITLE_PHRASES {
        if phrase_tokens
            .windows(phrase.len())
            .any(|window| window == phrase)
        {
            return agent_mark(key);
        }
    }

    // Tier 3: standalone brand tokens (keeping @, /, ., - inside tokens to
    // avoid matching hostnames like `user@codex`, paths, or `my-pi-project`).
    for token in lower
        .split(is_osc_title_boundary)
        .map(|part| part.trim_matches(|ch: char| ch == '-' || ch == '_'))
        .filter(|part| !part.is_empty())
    {
        if let Some((_, key)) = OSC_TITLE_TOKENS.iter().find(|&&(name, _)| name == token) {
            return agent_mark(key);
        }
    }

    // Tier 4: strict anchored prefixes for short/ambiguous names.
    for &(prefix, key) in OSC_TITLE_ANCHORED_PREFIXES {
        if matches_anchored_prefix(&lower, prefix) {
            return agent_mark(key);
        }
    }
    None
}

/// The mark of an adapted agent. Every [`TerminalAgentKind`] has one.
pub fn adapted_mark(kind: TerminalAgentKind) -> &'static AgentMark {
    MARKS
        .iter()
        .find(|mark| mark.adapted == Some(kind))
        .expect("every adapted agent has a bundled mark")
}

/// A decorative agent mark. The containing control supplies its accessible name.
/// Authored brand colors are preserved; monochrome marks inherit the foreground.
pub fn mark_icon(mark: &AgentMark) -> Svg {
    sized(mark, dimension::ICON)
}

pub fn agent_icon(kind: TerminalAgentKind) -> Svg {
    mark_icon(adapted_mark(kind))
}

pub fn composer_mark(mark: &AgentMark) -> Svg {
    sized(mark, dimension::COMPOSER_AGENT_MARK).style_when(crate::style::is_touch_layout, |s| {
        s.w(px(dimension::MOBILE_BRAND_MARK))
            .h(px(dimension::MOBILE_BRAND_MARK))
    })
}

fn sized(mark: &AgentMark, size: f32) -> Svg {
    svg(ImageSrc::svg_markup(mark.markup))
        .flex_none()
        .w(px(size))
        .h(px(size))
        // Intrinsic SVG dimensions must not inflate an ancestor's scroll range.
        .overflow_hidden()
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, f32::consts::TAU, sync::Arc};

    use nsh_core::{
        ApproxTextEngine, Color, Core, MountItem, NodeId, Points, Size,
        canvas::{CanvasOp, Drawing, Paint, PathOp},
        element::{Component, Root},
    };

    use super::*;

    #[component]
    fn MarksFixture() -> impl IntoElement {
        marks()
    }

    fn marks() -> impl IntoElement {
        view()
            .flex_col()
            .children(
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
    fn every_bundled_mark_follows_icon_canvas_and_optical_bounds() {
        let (_, labels, drawings) = mounted::<EveryMarkFixture>();
        let mut violations = Vec::new();
        for mark in MARKS {
            let trimmed = mark.markup.trim();
            if !trimmed.starts_with("<svg") {
                violations.push(format!(
                    "{} must start with <svg (no XML prolog or DOCTYPE)",
                    mark.key
                ));
                continue;
            }
            for forbidden in ["<text", "<image", "<script", "<foreignObject", "<style"] {
                if trimmed.contains(forbidden) {
                    violations.push(format!("{} must not contain {forbidden}", mark.key));
                }
            }
            let Some((vx, vy, vw, vh)) = parse_view_box(trimmed) else {
                violations.push(format!("{} must declare a valid viewBox", mark.key));
                continue;
            };
            if !(vx.abs() < 1e-3 && vy.abs() < 1e-3 && vw > 0.0 && (vw - vh).abs() < 1e-3) {
                violations.push(format!(
                    "{} viewBox must be square with origin 0 0, got ({vx}, {vy}, {vw}, {vh})",
                    mark.key
                ));
            }
            if !matches!(mark.key, "claude-code" | "pi") {
                if trimmed.contains('#') {
                    violations.push(format!(
                        "{} monochrome mark must not hardcode hex colors",
                        mark.key
                    ));
                }
                if !trimmed.contains("currentColor") {
                    violations.push(format!(
                        "{} monochrome mark must use currentColor",
                        mark.key
                    ));
                }
            }

            let id = labels[mark.key];
            let Some((min_x, min_y, max_x, max_y)) = drawing_bounds(&drawings[&id].ops) else {
                violations.push(format!("{} drew no measurable geometry", mark.key));
                continue;
            };
            let icon = dimension::ICON;
            if !(min_x >= -0.5 && min_y >= -0.5 && max_x <= icon + 0.5 && max_y <= icon + 0.5) {
                violations.push(format!(
                    "{} clips outside icon bounds [0, {icon}]: ({min_x:.3}, {min_y:.3})..({max_x:.3}, {max_y:.3})",
                    mark.key
                ));
            }
            let cx = (min_x + max_x) * 0.5;
            let cy = (min_y + max_y) * 0.5;
            let max_center_offset = 0.08 * icon;
            if (cx - icon * 0.5).abs() > max_center_offset
                || (cy - icon * 0.5).abs() > max_center_offset
            {
                violations.push(format!(
                    "{} center ({cx:.3}, {cy:.3}) drifts more than {max_center_offset:.3} from ({:.3}, {:.3}) [bounds ({min_x:.3}, {min_y:.3})..({max_x:.3}, {max_y:.3})]",
                    mark.key,
                    icon * 0.5,
                    icon * 0.5
                ));
            }
            if mark.key != "claude-code" {
                let extent = (max_x - min_x).max(max_y - min_y);
                let min_extent = 0.50 * icon;
                let max_extent = 0.72 * icon;
                if !(min_extent..=max_extent).contains(&extent) {
                    violations.push(format!(
                        "{} optical extent {extent:.3} outside [{min_extent:.3}, {max_extent:.3}] (bounds ({min_x:.3}, {min_y:.3})..({max_x:.3}, {max_y:.3}))",
                        mark.key
                    ));
                }
            }
        }
        assert!(
            violations.is_empty(),
            "icon specification violations:\n{}",
            violations.join("\n")
        );
    }

    fn parse_view_box(svg: &str) -> Option<(f32, f32, f32, f32)> {
        let marker = "viewBox=\"";
        let start = svg.find(marker)? + marker.len();
        let end = start + svg[start..].find("\"")?;
        let values: Vec<f32> = svg[start..end]
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|part| !part.is_empty())
            .map(|part| part.parse::<f32>().ok())
            .collect::<Option<Vec<_>>>()?;
        match values.as_slice() {
            [x, y, w, h] => Some((*x, *y, *w, *h)),
            _ => None,
        }
    }

    fn drawing_bounds(ops: &[CanvasOp]) -> Option<(f32, f32, f32, f32)> {
        let num = |n: nsh_core::canvas::Num| n.get(|_| 0.0);
        let mul = |a: [f32; 6], b: [f32; 6]| -> [f32; 6] {
            [
                a[0] * b[0] + a[2] * b[1],
                a[1] * b[0] + a[3] * b[1],
                a[0] * b[2] + a[2] * b[3],
                a[1] * b[2] + a[3] * b[3],
                a[0] * b[4] + a[2] * b[5] + a[4],
                a[1] * b[4] + a[3] * b[5] + a[5],
            ]
        };
        let apply = |m: [f32; 6], x: f32, y: f32| -> (f32, f32) {
            (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
        };
        let include = |acc: &mut Option<(f32, f32, f32, f32)>, x: f32, y: f32| {
            if !x.is_finite() || !y.is_finite() {
                return;
            }
            *acc = Some(match *acc {
                Some((lx, ly, hx, hy)) => (lx.min(x), ly.min(y), hx.max(x), hy.max(y)),
                None => (x, y, x, y),
            });
        };
        let union_pad =
            |acc: &mut Option<(f32, f32, f32, f32)>, b: Option<(f32, f32, f32, f32)>, pad: f32| {
                if let Some((lx, ly, hx, hy)) = b {
                    include(acc, lx - pad, ly - pad);
                    include(acc, hx + pad, hy + pad);
                }
            };
        let trace_path_op = |op: &PathOp,
                             m: [f32; 6],
                             cur: &mut (f32, f32),
                             subpath_start: &mut (f32, f32),
                             acc: &mut Option<(f32, f32, f32, f32)>| {
            let steps = 16usize;
            match op {
                PathOp::MoveTo(x, y) => {
                    let p = (num(*x), num(*y));
                    *cur = p;
                    *subpath_start = p;
                    let (tx, ty) = apply(m, p.0, p.1);
                    include(acc, tx, ty);
                }
                PathOp::LineTo(x, y) => {
                    let p = (num(*x), num(*y));
                    *cur = p;
                    let (tx, ty) = apply(m, p.0, p.1);
                    include(acc, tx, ty);
                }
                PathOp::QuadTo([cpx, cpy, x, y]) => {
                    let (x0, y0) = *cur;
                    let (x1, y1) = (num(*cpx), num(*cpy));
                    let (x2, y2) = (num(*x), num(*y));
                    for i in 1..=steps {
                        let t = i as f32 / steps as f32;
                        let u = 1.0 - t;
                        let px = u * u * x0 + 2.0 * u * t * x1 + t * t * x2;
                        let py = u * u * y0 + 2.0 * u * t * y1 + t * t * y2;
                        let (tx, ty) = apply(m, px, py);
                        include(acc, tx, ty);
                    }
                    *cur = (x2, y2);
                }
                PathOp::CubicTo([cp1x, cp1y, cp2x, cp2y, x, y]) => {
                    let (x0, y0) = *cur;
                    let (x1, y1) = (num(*cp1x), num(*cp1y));
                    let (x2, y2) = (num(*cp2x), num(*cp2y));
                    let (x3, y3) = (num(*x), num(*y));
                    for i in 1..=steps {
                        let t = i as f32 / steps as f32;
                        let u = 1.0 - t;
                        let px = u * u * u * x0
                            + 3.0 * u * u * t * x1
                            + 3.0 * u * t * t * x2
                            + t * t * t * x3;
                        let py = u * u * u * y0
                            + 3.0 * u * u * t * y1
                            + 3.0 * u * t * t * y2
                            + t * t * t * y3;
                        let (tx, ty) = apply(m, px, py);
                        include(acc, tx, ty);
                    }
                    *cur = (x3, y3);
                }
                PathOp::Arc {
                    x,
                    y,
                    radius,
                    start,
                    end,
                    ccw,
                } => {
                    let (cx, cy, r) = (num(*x), num(*y), num(*radius));
                    let (s, mut e) = (num(*start), num(*end));
                    if *ccw && e > s {
                        e -= TAU;
                    } else if !*ccw && e < s {
                        e += TAU;
                    }
                    for i in 0..=steps {
                        let a = s + (e - s) * (i as f32 / steps as f32);
                        let px = cx + r * a.cos();
                        let py = cy + r * a.sin();
                        let (tx, ty) = apply(m, px, py);
                        include(acc, tx, ty);
                    }
                    *cur = (cx + r * e.cos(), cy + r * e.sin());
                }
                PathOp::ArcTo([x1, y1, x2, y2, _r]) => {
                    let p1 = (num(*x1), num(*y1));
                    let p2 = (num(*x2), num(*y2));
                    let (tx1, ty1) = apply(m, p1.0, p1.1);
                    let (tx2, ty2) = apply(m, p2.0, p2.1);
                    include(acc, tx1, ty1);
                    include(acc, tx2, ty2);
                    *cur = p1;
                }
                PathOp::Ellipse {
                    geometry: [x, y, rx, ry, rot],
                    start,
                    end,
                    ccw,
                } => {
                    let (cx, cy, rx, ry, rot) = (num(*x), num(*y), num(*rx), num(*ry), num(*rot));
                    let (sr, cr) = rot.sin_cos();
                    let (s, mut e) = (num(*start), num(*end));
                    if *ccw && e > s {
                        e -= TAU;
                    } else if !*ccw && e < s {
                        e += TAU;
                    }
                    for i in 0..=steps {
                        let a = s + (e - s) * (i as f32 / steps as f32);
                        let lx = rx * a.cos();
                        let ly = ry * a.sin();
                        let px = cx + lx * cr - ly * sr;
                        let py = cy + lx * sr + ly * cr;
                        let (tx, ty) = apply(m, px, py);
                        include(acc, tx, ty);
                    }
                    let lx = rx * e.cos();
                    let ly = ry * e.sin();
                    *cur = (cx + lx * cr - ly * sr, cy + lx * sr + ly * cr);
                }
                PathOp::Rect([x, y, w, h]) | PathOp::RoundRect([x, y, w, h], _) => {
                    let (x, y, w, h) = (num(*x), num(*y), num(*w), num(*h));
                    for (px, py) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)] {
                        let (tx, ty) = apply(m, px, py);
                        include(acc, tx, ty);
                    }
                    *cur = (x, y);
                    *subpath_start = (x, y);
                }
                PathOp::Close => {
                    *cur = *subpath_start;
                }
            }
        };

        let mut stack: Vec<([f32; 6], f32)> = Vec::new();
        let mut m: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let mut line_width = 1.0f32;
        let mut cur = (0.0f32, 0.0f32);
        let mut subpath_start = (0.0f32, 0.0f32);
        let mut path_bounds: Option<(f32, f32, f32, f32)> = None;
        let mut bounds: Option<(f32, f32, f32, f32)> = None;

        for op in ops {
            match op {
                CanvasOp::Save => stack.push((m, line_width)),
                CanvasOp::Restore => {
                    if let Some((saved_m, saved_w)) = stack.pop() {
                        m = saved_m;
                        line_width = saved_w;
                    }
                }
                CanvasOp::Translate(tx, ty) => {
                    m = mul(m, [1.0, 0.0, 0.0, 1.0, num(*tx), num(*ty)]);
                }
                CanvasOp::Scale(sx, sy) => {
                    m = mul(m, [num(*sx), 0.0, 0.0, num(*sy), 0.0, 0.0]);
                }
                CanvasOp::Rotate(angle) => {
                    let (s, c) = num(*angle).sin_cos();
                    m = mul(m, [c, s, -s, c, 0.0, 0.0]);
                }
                CanvasOp::Transform(vals) => {
                    m = mul(m, vals.map(num));
                }
                CanvasOp::SetTransform(vals) => {
                    m = vals.map(num);
                }
                CanvasOp::LineWidth(w) => {
                    line_width = num(*w);
                }
                CanvasOp::BeginPath => {
                    path_bounds = None;
                    cur = (0.0, 0.0);
                    subpath_start = (0.0, 0.0);
                }
                CanvasOp::Path(path_op) => {
                    trace_path_op(path_op, m, &mut cur, &mut subpath_start, &mut path_bounds);
                }
                CanvasOp::Fill(path, _) => {
                    let b = match path {
                        Some(ops) => {
                            let mut sub_cur = (0.0, 0.0);
                            let mut sub_start = (0.0, 0.0);
                            let mut sub_b = None;
                            for p in ops.iter() {
                                trace_path_op(p, m, &mut sub_cur, &mut sub_start, &mut sub_b);
                            }
                            sub_b
                        }
                        None => path_bounds,
                    };
                    union_pad(&mut bounds, b, 0.0);
                }
                CanvasOp::Stroke(path) => {
                    let b = match path {
                        Some(ops) => {
                            let mut sub_cur = (0.0, 0.0);
                            let mut sub_start = (0.0, 0.0);
                            let mut sub_b = None;
                            for p in ops.iter() {
                                trace_path_op(p, m, &mut sub_cur, &mut sub_start, &mut sub_b);
                            }
                            sub_b
                        }
                        None => path_bounds,
                    };
                    let scale = m[0].hypot(m[1]).max(m[2].hypot(m[3]));
                    union_pad(&mut bounds, b, 0.5 * line_width * scale);
                }
                CanvasOp::FillRect([x, y, w, h]) => {
                    let (x, y, w, h) = (num(*x), num(*y), num(*w), num(*h));
                    for (px, py) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)] {
                        let (tx, ty) = apply(m, px, py);
                        include(&mut bounds, tx, ty);
                    }
                }
                CanvasOp::StrokeRect([x, y, w, h]) => {
                    let (x, y, w, h) = (num(*x), num(*y), num(*w), num(*h));
                    let mut rect_b = None;
                    for (px, py) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)] {
                        let (tx, ty) = apply(m, px, py);
                        include(&mut rect_b, tx, ty);
                    }
                    let scale = m[0].hypot(m[1]).max(m[2].hypot(m[3]));
                    union_pad(&mut bounds, rect_b, 0.5 * line_width * scale);
                }
                _ => {}
            }
        }
        bounds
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

    #[test]
    fn match_osc_title_matches_brands_and_avoids_short_word_false_positives() {
        for (title, expected) in [
            ("✳ Claude Code", Some("claude-code")),
            ("⠋ Fix bug — Claude Code", Some("claude-code")),
            ("◐ Working on relay: codex", Some("codex")),
            ("codex", Some("codex")),
            ("OC | Refactor relay", Some("opencode")),
            ("OC - Fix session", Some("opencode")),
            ("opencode", Some("opencode")),
            ("π - Octarium", Some("pi")),
            ("pi - session", Some("pi")),
            ("pi: chat", Some("pi")),
            ("pi v1.4", Some("pi")),
            ("pi", Some("pi")),
            ("Gemini CLI", Some("gemini")),
            ("Cursor Agent", Some("cursor")),
            ("GitHub Copilot", Some("github-copilot")),
            ("Kilo Code", Some("kilo")),
            ("Factory Droid", Some("factory-droid")),
            ("Antigravity", Some("antigravity-acp")),
            ("agy - chat", Some("antigravity-acp")),
            ("Kimi Code", Some("kimi")),
            ("Qwen Code", Some("qwen-code")),
            ("Goose", Some("goose")),
            ("Cline", Some("cline")),
            ("amp - task", Some("amp-acp")),
            ("", None),
            ("   ", None),
            ("⠋", None),
            ("user@host: ~/Workspace/api", None),
            ("vim pipeline.rs", None),
            ("pip install foo", None),
            ("bob@macbook: ~/example", None),
            ("my-pi-project", None),
            ("user@pi: ~", None),
            ("vim api.rs", None),
            ("docker compose up", None),
            ("git status", None),
            ("zsh", None),
        ] {
            assert_eq!(
                match_osc_title(title).map(|mark| mark.key),
                expected,
                "title={title:?}"
            );
        }
    }
}
