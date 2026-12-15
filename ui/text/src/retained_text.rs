//! Selectable native text; original-source Copy belongs to TextDocument.
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{TextDocument, ansi};

pub(crate) fn render_document(document: &TextDocument) -> AnyElement {
    let Some(projection) = document.terminal_projection() else {
        return text(document.source().clone())
            .key(document.key().to_owned())
            .selectable(true)
            .into_element();
    };
    let mut leaf = text("").key(document.key().to_owned()).selectable(true);
    let mut offset = 0;
    // Preserve one native paragraph, not a row of independently selectable spans.
    for span in &projection.spans {
        if offset < span.range.start {
            leaf = leaf.child(projection.visible[offset..span.range.start].to_owned());
        }
        let style = span.style;
        leaf = leaf.child(
            text(projection.visible[span.range.clone()].to_owned()).text_color(move || {
                let t = theme();
                let surfaces = [
                    t.background,
                    t.card,
                    t.muted,
                    t.secondary,
                    t.popover,
                    t.sidebar,
                ];
                let foreground = |dark: bool| {
                    let pick = |c: AdaptiveColor| if dark { c.dark } else { c.light };
                    let appearance = ansi::Appearance::new(pick(t.foreground), surfaces.map(pick));
                    appearance.foreground(
                        style
                            .foreground
                            .map(|c| nsh_core::color::rgb(c).into())
                            .unwrap_or(appearance.default),
                        style.dim,
                    )
                };
                AdaptiveColor::new(foreground(false), foreground(true))
            }),
        );
        offset = span.range.end;
    }
    if offset < projection.visible.len() {
        leaf = leaf.child(projection.visible[offset..].to_owned());
    }
    leaf.into_element()
}
