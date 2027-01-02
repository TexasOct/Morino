//! Theme projection of accepted scopes. [`parsing::ScopeDocument`] stays
//! color-independent: this module resolves one requested byte range against the
//! accepted theme, so an appearance change repaints the same document and never
//! reaches the parser.
//!
//! [`parsing::ScopeDocument`]: super::parsing::ScopeDocument
use std::{ops::Range, sync::OnceLock};

use syntect::{
    highlighting::{FontStyle, Highlighter, Style},
    parsing::Scope,
};

use super::{parsing::ScopeDocument, registry::Snapshot};

/// Opaque sRGB color, as a theme state carries it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

/// How one accepted scope run is painted. A run without a font attribute keeps
/// the surface's own weight and slant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextStyle {
    pub color: Rgba,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightSpan {
    pub range: Range<usize>,
    pub style: TextStyle,
}

/// One contiguous paint for exactly the requested range. `diagnostic` reports a
/// selected theme ID that the accepted resources do not contain; the projection
/// then uses the built-in light/dark default, exactly like retained editors.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Highlight {
    pub spans: Vec<HighlightSpan>,
    pub diagnostic: Option<String>,
}

/// Paints exactly `range` of `document` from `snapshot`'s accepted themes. No
/// parser checkpoint is read, so this is the theme-only path: call it again with
/// another selection instead of resubmitting the source.
pub fn project(
    document: &ScopeDocument,
    snapshot: &Snapshot,
    dark: bool,
    selected: Option<&str>,
    range: &Range<usize>,
) -> Highlight {
    let (theme, diagnostic) = snapshot.theme(dark, selected);
    let highlighter = Highlighter::new(&theme);
    // Resolve each distinct scope stack once per projection: a grammar emits the
    // same stack on many runs of a line.
    let mut resolved: Vec<(Vec<_>, TextStyle)> = Vec::new();
    let mut spans = Vec::new();
    for run in document.runs(range) {
        let style = match resolved.iter().find(|(scopes, _)| *scopes == run.scopes) {
            Some((_, style)) => *style,
            None => {
                let style = text_style(
                    highlighter.style_for_stack(&run.scopes),
                    is_comment_scope(&run.scopes),
                );
                resolved.push((run.scopes.clone(), style));
                style
            }
        };
        spans.push(HighlightSpan {
            range: run.range,
            style,
        });
    }
    Highlight { spans, diagnostic }
}

fn comment_scopes() -> &'static [Scope; 2] {
    static SCOPES: OnceLock<[Scope; 2]> = OnceLock::new();
    SCOPES.get_or_init(|| {
        [
            Scope::new("comment").expect("comment scope"),
            Scope::new("punctuation.definition.comment").expect("comment punctuation scope"),
        ]
    })
}

fn is_comment_scope(scopes: &[Scope]) -> bool {
    let prefixes = comment_scopes();
    scopes
        .iter()
        .any(|scope| prefixes.iter().any(|prefix| prefix.is_prefix_of(*scope)))
}

fn text_style(style: Style, is_comment: bool) -> TextStyle {
    let color = style.foreground;
    TextStyle {
        color: Rgba {
            r: color.r,
            g: color.g,
            b: color.b,
            a: color.a,
        },
        bold: style.font_style.contains(FontStyle::BOLD),
        italic: !is_comment && style.font_style.contains(FontStyle::ITALIC),
        underline: style.font_style.contains(FontStyle::UNDERLINE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parsing::SourceText, parsing::parse, registry::ResourceRegistry};

    #[test]
    fn comment_runs_stay_upright_while_keeping_theme_color() {
        let registry = ResourceRegistry::bundled().unwrap();
        let snapshot = registry.snapshot();
        for (lang, source, comment_slice) in [
            ("source.rust", "// comment\nlet x = 1;\n", "// comment"),
            ("source.yaml", "# comment\nname: morino\n", "# comment"),
        ] {
            let parsed = parse(
                SourceText::from(source),
                lang.into(),
                snapshot.clone(),
                None,
                || true,
            )
            .unwrap()
            .unwrap();
            let comment_end = comment_slice.len();
            for theme_id in ["builtin:Catppuccin Latte", "builtin:InspiredGitHub"] {
                let (theme, diagnostic) = snapshot.theme(false, Some(theme_id));
                assert!(diagnostic.is_none(), "{theme_id}: {diagnostic:?}");
                let highlighter = Highlighter::new(&theme);
                let highlighted = project(
                    &parsed.display,
                    &snapshot,
                    false,
                    Some(theme_id),
                    &(0..source.len()),
                );
                let comment_spans: Vec<_> = highlighted
                    .spans
                    .iter()
                    .filter(|span| span.range.start < comment_end)
                    .collect();
                assert!(!comment_spans.is_empty(), "{lang} {theme_id}");
                for span in comment_spans {
                    assert!(
                        !span.style.italic,
                        "{lang} {theme_id} comment span {:?} must not be italic",
                        &source[span.range.clone()]
                    );
                    let raw = parsed
                        .display
                        .runs(&span.range)
                        .into_iter()
                        .next()
                        .unwrap();
                    let expected = highlighter.style_for_stack(&raw.scopes).foreground;
                    assert_eq!(
                        span.style.color,
                        Rgba {
                            r: expected.r,
                            g: expected.g,
                            b: expected.b,
                            a: expected.a,
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn non_comment_italic_spans_remain_italic() {
        let registry = ResourceRegistry::bundled().unwrap();
        let snapshot = registry.snapshot();
        let source = "Plain *emphasis* text\n";
        let parsed = parse(
            SourceText::from(source),
            "text.html.markdown".into(),
            snapshot.clone(),
            None,
            || true,
        )
        .unwrap()
        .unwrap();
        let highlighted = project(
            &parsed.display,
            &snapshot,
            false,
            Some("builtin:Catppuccin Latte"),
            &(0..source.len()),
        );
        let em_start = source.find("emphasis").unwrap();
        let em_end = em_start + "emphasis".len();
        let em_spans: Vec<_> = highlighted
            .spans
            .iter()
            .filter(|span| span.range.start < em_end && span.range.end > em_start)
            .collect();
        assert!(!em_spans.is_empty());
        assert!(
            em_spans.iter().all(|span| span.style.italic),
            "non-comment emphasis must stay italic: {em_spans:?}"
        );
    }
}
