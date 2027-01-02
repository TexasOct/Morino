//! Canvas + selectable-text row renderer for the in-tree NSH terminal grid.
//!
//! Plain text rows emit zero canvas nodes. Rows carrying explicit backgrounds,
//! geometric Powerline/shade/block/box-drawing glyphs, underlines, strikethrough,
//! or the cursor paint a single pixel-snapped vector canvas underneath
//! selectable text runs, keeping geometric characters invisible in text so drag
//! selection and copy preserve the exact Unicode stream without double-drawing.

use std::{borrow::Cow, cell::RefCell, collections::HashMap};

use alacritty_terminal::vte::ansi::{CursorShape, NamedColor};
use nsh_base::TerminalColor;
use nsh_core::{
    canvas::{FillRule, LineCap, LineJoin},
    element::{Painter, canvas, measure_text},
    prelude::*,
};

use super::super::{
    emulator::{RenderedCell, RenderedCursor, RenderedRow, RenderedStyle, UnderlineStyle},
    glyphs::{self, CellRect, DrawOp, GlyphMetrics, PathCmd, SeamBleed},
    presentation::Theme,
};
use crate::palette::{DARK_ANSI, LIGHT_ANSI};

#[inline]
pub(super) fn to_rgb(hex: u32) -> [u8; 3] {
    [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8]
}

#[inline]
pub(super) fn to_hsla([r, g, b]: [u8; 3]) -> Hsla {
    nsh_core::Color::rgba(r, g, b, 255).into()
}

#[inline]
pub(super) fn to_hsla_alpha([r, g, b]: [u8; 3], alpha: f32) -> Hsla {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    nsh_core::Color::rgba(r, g, b, a).into()
}

/// 256-color fallback table matching xterm's cube and grayscale ramp.
fn indexed_rgb(index: u8) -> [u8; 3] {
    match index {
        0..=15 => to_rgb(DARK_ANSI[usize::from(index)]),
        16..=231 => {
            let n = index - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            [level(n / 36), level((n / 6) % 6), level(n % 6)]
        }
        _ => {
            let v = 8 + (index - 232) * 10;
            [v, v, v]
        }
    }
}

/// WCAG relative luminance contrast ink for characters under a solid block cursor.
pub(super) fn cursor_contrast_fg(cursor_rgb: [u8; 3]) -> [u8; 3] {
    let luminance = cursor_rgb.map(|channel| {
        let value = f64::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    });
    let light = luminance[0] * 0.2126 + luminance[1] * 0.7152 + luminance[2] * 0.0722;
    if light > 0.179 { [0; 3] } else { [255; 3] }
}

/// Resolved theme + ANSI + dynamic OSC palette for one frame.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct ResolvedPalette {
    pub(super) foreground: [u8; 3],
    pub(super) background: [u8; 3],
    pub(super) explicit_background: Option<[u8; 3]>,
    pub(super) cursor: [u8; 3],
    pub(super) selection: [u8; 3],
    pub(super) success: [u8; 3],
    pub(super) danger: [u8; 3],
    pub(super) ansi: [[u8; 3]; 16],
    overrides: [Option<[u8; 3]>; 269],
}

impl ResolvedPalette {
    pub(super) fn new(is_dark: bool, overrides: [Option<[u8; 3]>; 269]) -> Self {
        let resolve = |role| {
            let pair = morino_ui_kit::style::resolved_rgb(role);
            to_rgb(if is_dark { pair.dark } else { pair.light })
        };
        Self::from_theme_with_status(
            Theme::for_current_preset(is_dark),
            is_dark,
            overrides,
            resolve(morino_ui_kit::design::ColorRole::Success),
            resolve(morino_ui_kit::design::ColorRole::Danger),
        )
    }

    #[cfg(test)]
    pub(super) fn from_theme(
        theme: Theme,
        is_dark: bool,
        overrides: [Option<[u8; 3]>; 269],
    ) -> Self {
        let resolve = |role| {
            let pair = morino_ui_kit::design::color(role);
            to_rgb(if is_dark { pair.dark } else { pair.light })
        };
        Self::from_theme_with_status(
            theme,
            is_dark,
            overrides,
            resolve(morino_ui_kit::design::ColorRole::Success),
            resolve(morino_ui_kit::design::ColorRole::Danger),
        )
    }

    fn from_theme_with_status(
        theme: Theme,
        is_dark: bool,
        overrides: [Option<[u8; 3]>; 269],
        success: [u8; 3],
        danger: [u8; 3],
    ) -> Self {
        let base = if is_dark { DARK_ANSI } else { LIGHT_ANSI };
        let ansi = std::array::from_fn(|i| overrides[i].unwrap_or_else(|| to_rgb(base[i])));
        let explicit_background = overrides[NamedColor::Background as usize];
        Self {
            foreground: overrides[NamedColor::Foreground as usize].unwrap_or(theme.foreground),
            background: explicit_background.unwrap_or(theme.background),
            explicit_background,
            cursor: overrides[NamedColor::Cursor as usize].unwrap_or(theme.foreground),
            selection: theme.selection,
            success,
            danger,
            ansi,
            overrides,
        }
    }

    pub(super) fn color_rgb(&self, color: TerminalColor) -> [u8; 3] {
        match color {
            TerminalColor::Rgb(r, g, b) => [r, g, b],
            TerminalColor::Indexed(n) => {
                let index = usize::from(n);
                if index < 16 {
                    self.ansi[index]
                } else {
                    self.overrides
                        .get(index)
                        .copied()
                        .flatten()
                        .unwrap_or_else(|| indexed_rgb(n))
                }
            }
        }
    }

    /// Resolves `(foreground_rgb, optional_background_rgb)` after SGR 7 inverse.
    pub(super) fn resolve_colors(&self, style: RenderedStyle) -> ([u8; 3], Option<[u8; 3]>) {
        let fg = style
            .fg
            .map(|c| self.color_rgb(c))
            .unwrap_or(self.foreground);
        let bg = style.bg.map(|c| self.color_rgb(c));
        if style.inverse {
            (bg.unwrap_or(self.background), Some(fg))
        } else {
            (fg, bg)
        }
    }
}

/// Snaps a column's left edge to the nearest physical device pixel.
#[inline]
pub(super) fn snap_x(col: u16, cell_width: f32, dpr: f32) -> f32 {
    let scale = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    (f32::from(col) * cell_width * scale).round() / scale
}

#[inline]
fn snap_y(y: f32, dpr: f32) -> f32 {
    let scale = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    (y * scale).round() / scale
}

/// Coalesces adjacent cells sharing the same explicit background into `(start, end, rgb)` runs.
pub(super) fn background_runs(
    cells: &[RenderedCell],
    palette: &ResolvedPalette,
) -> Vec<(u16, u16, [u8; 3])> {
    let mut runs: Vec<(u16, u16, [u8; 3])> = Vec::new();
    for cell in cells {
        let (_, Some(bg)) = palette.resolve_colors(cell.style) else {
            continue;
        };
        let end = cell.col.saturating_add(u16::from(cell.width.max(1)));
        if let Some(last) = runs.last_mut()
            && last.1 == cell.col
            && last.2 == bg
        {
            last.1 = end;
        } else {
            runs.push((cell.col, end, bg));
        }
    }
    runs
}

/// Computes neighbor-color bleed flags for one geometric glyph at index `idx`.
pub(super) fn seam_bleed(
    cells: &[RenderedCell],
    idx: usize,
    fg_rgb: [u8; 3],
    palette: &ResolvedPalette,
) -> SeamBleed {
    let cell = &cells[idx];
    let left = idx
        .checked_sub(1)
        .and_then(|prev| cells.get(prev))
        .is_some_and(|prev| {
            prev.col.saturating_add(u16::from(prev.width.max(1))) == cell.col
                && palette.resolve_colors(prev.style).1 == Some(fg_rgb)
        });
    let cell_end = cell.col.saturating_add(u16::from(cell.width.max(1)));
    let right = cells.get(idx + 1).is_some_and(|next| {
        next.col == cell_end && palette.resolve_colors(next.style).1 == Some(fg_rgb)
    });
    SeamBleed { left, right }
}

#[inline]
fn is_cell_geometric(cell: &RenderedCell) -> bool {
    cell.width == 1
        && cell.zerowidth.is_none()
        && !cell.style.hidden
        && glyphs::is_geometric(cell.c)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CursorPaint {
    pub(super) cursor: RenderedCursor,
    pub(super) focused: bool,
    pub(super) visible: bool,
}

#[inline]
fn is_under_block_cursor(cell: &RenderedCell, cursor: Option<CursorPaint>) -> bool {
    let Some(cursor) = cursor else {
        return false;
    };
    if !cursor.focused || !cursor.visible || cursor.cursor.shape != CursorShape::Block {
        return false;
    }
    let cell_end = cell.col.saturating_add(u16::from(cell.width.max(1)));
    cursor.cursor.col >= cell.col && cursor.cursor.col < cell_end
}

pub(super) fn row_needs_canvas(
    row: &RenderedRow,
    cursor: Option<CursorPaint>,
    exit_mark: Option<bool>,
) -> bool {
    if exit_mark.is_some() || cursor.is_some_and(|c| c.visible) {
        return true;
    }
    row.cells.iter().any(|cell| {
        cell.style.bg.is_some()
            || cell.style.inverse
            || cell.style.underline != UnderlineStyle::None
            || cell.style.strikethrough
            || is_cell_geometric(cell)
    })
}

fn apply_path_cmds(mut painter: Painter, cmds: &[PathCmd]) -> Painter {
    painter = painter.begin_path();
    for cmd in cmds {
        painter = match *cmd {
            PathCmd::MoveTo(x, y) => painter.move_to(x, y),
            PathCmd::LineTo(x, y) => painter.line_to(x, y),
            PathCmd::CubicTo(x1, y1, x2, y2, x, y) => painter.bezier_curve_to(
                point(px(x1), px(y1)),
                point(px(x2), px(y2)),
                point(px(x), px(y)),
            ),
            PathCmd::Close => painter.close_path(),
        };
    }
    painter
}

fn paint_ops(mut painter: Painter, ops: &[DrawOp], color: Hsla) -> Painter {
    for op in ops {
        painter = match op {
            DrawOp::FillRect(x, y, w, h) => painter.fill_color(color).fill_rect(*x, *y, *w, *h),
            DrawOp::FillPath(cmds) => apply_path_cmds(painter, cmds)
                .fill_color(color)
                .fill_with(FillRule::NonZero),
            DrawOp::StrokePath {
                cmds,
                width,
                round_cap,
            } => apply_path_cmds(painter, cmds)
                .stroke_color(color)
                .line_width(*width)
                .line_cap(if *round_cap {
                    LineCap::Round
                } else {
                    LineCap::Butt
                })
                .line_join(LineJoin::Round)
                .stroke(),
        };
    }
    painter
}

fn paint_decorations(
    mut painter: Painter,
    style: RenderedStyle,
    rect: CellRect,
    ink: Hsla,
    dpr: f32,
) -> Painter {
    let CellRect { x0, y0, x1, y1 } = rect;
    let h = y1 - y0;
    let thickness = (1.0_f32 * dpr).round().max(1.0) / dpr;

    if style.underline != UnderlineStyle::None {
        let base_y = snap_y(y1 - thickness - 1.0, dpr).max(y0);
        match style.underline {
            UnderlineStyle::None => {}
            UnderlineStyle::Single => {
                painter = painter
                    .fill_color(ink)
                    .fill_rect(x0, base_y, x1 - x0, thickness);
            }
            UnderlineStyle::Double => {
                let top_y = (base_y - thickness * 2.0).max(y0);
                painter = painter
                    .fill_color(ink)
                    .fill_rect(x0, top_y, x1 - x0, thickness)
                    .fill_rect(x0, base_y, x1 - x0, thickness);
            }
            UnderlineStyle::Curly => {
                let amp = (h * 0.08).clamp(1.0, 2.0);
                let cy = (y1 - amp - 0.5).max(y0 + amp);
                let mid = (x0 + x1) * 0.5;
                let cmds = vec![
                    PathCmd::MoveTo(x0, cy),
                    PathCmd::CubicTo(
                        x0 + (mid - x0) * 0.5,
                        cy - amp,
                        mid - (mid - x0) * 0.5,
                        cy - amp,
                        mid,
                        cy,
                    ),
                    PathCmd::CubicTo(
                        mid + (x1 - mid) * 0.5,
                        cy + amp,
                        x1 - (x1 - mid) * 0.5,
                        cy + amp,
                        x1,
                        cy,
                    ),
                ];
                painter = apply_path_cmds(painter, &cmds)
                    .stroke_color(ink)
                    .line_width(thickness)
                    .line_cap(LineCap::Round)
                    .line_join(LineJoin::Round)
                    .stroke();
            }
            UnderlineStyle::Dotted | UnderlineStyle::Dashed => {
                let dash = if style.underline == UnderlineStyle::Dotted {
                    1.0_f32
                } else {
                    2.0_f32
                };
                let mut x = x0;
                while x < x1 {
                    let run = dash.min(x1 - x);
                    painter = painter.fill_color(ink).fill_rect(x, base_y, run, thickness);
                    x += dash * 2.0;
                }
            }
        }
    }

    if style.strikethrough {
        let strike_y = snap_y(y0 + (h - thickness) * 0.5, dpr);
        painter = painter
            .fill_color(ink)
            .fill_rect(x0, strike_y, x1 - x0, thickness);
    }

    painter
}

fn build_row_painter(
    row: &RenderedRow,
    cell_width: f32,
    line_height: f32,
    font_size: f32,
    dpr: f32,
    palette: &ResolvedPalette,
    cursor: Option<CursorPaint>,
    exit_mark: Option<bool>,
) -> Painter {
    let mut painter = Painter::new();

    if let Some(ok) = exit_mark {
        let bar_color = if ok {
            to_hsla_alpha(palette.success, 0.55)
        } else {
            to_hsla_alpha(palette.danger, 0.85)
        };
        painter =
            painter
                .fill_color(bar_color)
                .fill_rect(0.0, 2.0, 2.0, (line_height - 4.0).max(2.0));
    }

    // 1a. Coalesced pixel-snapped cell backgrounds.
    for (start, end, rgb) in background_runs(&row.cells, palette) {
        let x0 = snap_x(start, cell_width, dpr);
        let x1 = snap_x(end, cell_width, dpr);
        if x1 > x0 {
            painter = painter
                .fill_color(to_hsla(rgb))
                .fill_rect(x0, 0.0, x1 - x0, line_height);
        }
    }

    // 1b. Focused solid block cursor before glyphs and text.
    if let Some(c) = cursor
        && c.focused
        && c.visible
        && c.cursor.shape == CursorShape::Block
    {
        let span = if c.cursor.wide { 2 } else { 1 };
        let x0 = snap_x(c.cursor.col, cell_width, dpr);
        let x1 = snap_x(c.cursor.col.saturating_add(span), cell_width, dpr);
        if x1 > x0 {
            painter = painter.fill_color(to_hsla(palette.cursor)).fill_rect(
                x0,
                0.0,
                x1 - x0,
                line_height,
            );
        }
    }

    // 1c. Geometric Powerline, shade, block, and box-drawing glyphs.
    let metrics = GlyphMetrics { font_size, dpr };
    let mut ops = Vec::new();
    for (idx, cell) in row.cells.iter().enumerate() {
        if !is_cell_geometric(cell) {
            continue;
        }
        let (mut fg_rgb, _) = palette.resolve_colors(cell.style);
        let bleed = seam_bleed(&row.cells, idx, fg_rgb, palette);
        if is_under_block_cursor(cell, cursor) {
            fg_rgb = cursor_contrast_fg(palette.cursor);
        }
        let alpha = if cell.style.dim { 0.6 } else { 1.0 };
        let color = to_hsla_alpha(fg_rgb, alpha);
        let rect = CellRect {
            x0: snap_x(cell.col, cell_width, dpr),
            y0: 0.0,
            x1: snap_x(cell.col.saturating_add(1), cell_width, dpr),
            y1: line_height,
        };
        ops.clear();
        if glyphs::emit_glyph(cell.c, rect, metrics, bleed, &mut ops) {
            painter = paint_ops(painter, &ops, color);
        }
    }

    // 1d. Underlines (including SGR 58 color & variants) and strikethrough.
    for cell in &row.cells {
        if cell.style.underline == UnderlineStyle::None && !cell.style.strikethrough {
            continue;
        }
        let (mut fg_rgb, _) = palette.resolve_colors(cell.style);
        if is_under_block_cursor(cell, cursor) {
            fg_rgb = cursor_contrast_fg(palette.cursor);
        }
        let ink_rgb = cell
            .style
            .underline_color
            .map(|c| palette.color_rgb(c))
            .unwrap_or(fg_rgb);
        let alpha = if cell.style.dim { 0.6 } else { 1.0 };
        let rect = CellRect {
            x0: snap_x(cell.col, cell_width, dpr),
            y0: 0.0,
            x1: snap_x(
                cell.col.saturating_add(u16::from(cell.width.max(1))),
                cell_width,
                dpr,
            ),
            y1: line_height,
        };
        painter = paint_decorations(
            painter,
            cell.style,
            rect,
            to_hsla_alpha(ink_rgb, alpha),
            dpr,
        );
    }

    // 1e. Non-block and unfocused cursors.
    if let Some(c) = cursor
        && c.visible
    {
        let span = if c.cursor.wide { 2 } else { 1 };
        let x0 = snap_x(c.cursor.col, cell_width, dpr);
        let x1 = snap_x(c.cursor.col.saturating_add(span), cell_width, dpr);
        if !c.focused || c.cursor.shape == CursorShape::HollowBlock {
            let color = to_hsla_alpha(palette.cursor, 0.65);
            let inset = 0.5_f32;
            let cmds = vec![
                PathCmd::MoveTo(x0 + inset, inset),
                PathCmd::LineTo(x1 - inset, inset),
                PathCmd::LineTo(x1 - inset, line_height - inset),
                PathCmd::LineTo(x0 + inset, line_height - inset),
                PathCmd::Close,
            ];
            painter = apply_path_cmds(painter, &cmds)
                .stroke_color(color)
                .line_width(1.0)
                .line_cap(LineCap::Butt)
                .line_join(LineJoin::Miter)
                .stroke();
        } else {
            match c.cursor.shape {
                CursorShape::Beam => {
                    let beam_w = snap_y(2.0, dpr).max(1.0 / dpr);
                    painter = painter.fill_color(to_hsla(palette.cursor)).fill_rect(
                        x0,
                        0.0,
                        beam_w,
                        line_height,
                    );
                }
                CursorShape::Underline => {
                    let bar_h = snap_y(2.0, dpr).max(1.0 / dpr);
                    painter = painter.fill_color(to_hsla(palette.cursor)).fill_rect(
                        x0,
                        line_height - bar_h,
                        (x1 - x0).max(1.0),
                        bar_h,
                    );
                }
                CursorShape::Block | CursorShape::HollowBlock | CursorShape::Hidden => {}
            }
        }
    }

    painter
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RunStyle {
    pub(super) fg: Option<[u8; 3]>,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) dim: bool,
    pub(super) transparent: bool,
    pub(super) font_size_hundredths: Option<u32>,
}

impl Eq for RunStyle {}

pub(super) struct TextRun {
    pub(super) text: String,
    pub(super) style: RunStyle,
}

pub(super) struct Segment {
    pub(super) x: f32,
    pub(super) spacing: f32,
    pub(super) runs: Vec<TextRun>,
}

nsh_core::pooled_thread_local! {
    static ADVANCES: RefCell<HashMap<(String, String), f32>> = RefCell::new(HashMap::new());
}

fn styled_font_css(
    base_css: &str,
    base_size: f32,
    font_size: f32,
    bold: bool,
    italic: bool,
) -> Cow<'_, str> {
    if !bold && !italic && (font_size - base_size).abs() <= 0.01 {
        return Cow::Borrowed(base_css);
    }
    let families = base_css
        .split_once(char::is_whitespace)
        .map_or("monospace", |(_, rest)| rest.trim_start());
    let mut out = String::with_capacity(base_css.len() + 16);
    if italic {
        out.push_str("italic ");
    }
    if bold {
        out.push_str("bold ");
    }
    use std::fmt::Write as _;
    let _ = write!(out, "{font_size:.2}px {families}");
    Cow::Owned(out)
}

fn measure_advance(
    base_css: &str,
    base_size: f32,
    grapheme: &str,
    font_size: f32,
    bold: bool,
    italic: bool,
) -> f32 {
    let font = styled_font_css(base_css, base_size, font_size, bold, italic);
    let key = (font.as_ref().to_owned(), grapheme.to_owned());
    if let Some(width) = ADVANCES.with_borrow(|cache| cache.get(&key).copied()) {
        return width;
    }
    let width = measure_text(font.as_ref(), grapheme).0;
    ADVANCES.with_borrow_mut(|cache| {
        if cache.len() >= 4096 {
            cache.clear();
        }
        cache.insert(key, width);
    });
    width
}

fn quantize_font_size(size: f32, min_size: f32, max_size: f32) -> f32 {
    ((size * 4.0).floor() / 4.0).clamp(min_size, max_size)
}

fn fit_font_size(
    target_width: f32,
    drawn_at_base: f32,
    base_size: f32,
    measure: &mut impl FnMut(f32) -> f32,
) -> (f32, f32) {
    let min_size = 4.0_f32.min(base_size);
    if !target_width.is_finite()
        || target_width <= 0.0
        || !drawn_at_base.is_finite()
        || drawn_at_base <= 0.0
    {
        return (base_size, drawn_at_base.max(0.0));
    }
    let est = (base_size * (target_width / drawn_at_base)).clamp(min_size, base_size);
    let mut cand = quantize_font_size(est, min_size, base_size);
    let mut width = measure(cand);
    if (!width.is_finite() || width <= 0.0) && cand > min_size {
        return (cand, target_width);
    }
    if width > target_width * 1.01 && cand > min_size {
        let refined = (cand * (target_width / width)).clamp(min_size, cand);
        let cand2 = quantize_font_size(refined, min_size, cand);
        if cand2 < cand {
            cand = cand2;
            width = measure(cand);
        } else if cand > min_size {
            cand = (cand - 0.25).max(min_size);
            width = measure(cand);
        }
    }
    (cand, width)
}

fn cell_grapheme(cell: &RenderedCell, out: &mut String) {
    out.clear();
    if cell.style.hidden {
        out.push_str(if cell.width == 2 { "  " } else { " " });
    } else {
        out.push(cell.c);
        if let Some(zw) = cell.zerowidth.as_deref() {
            out.extend(zw.iter().copied());
        }
    }
}

fn cell_run_style(
    cell: &RenderedCell,
    palette: &ResolvedPalette,
    cursor: Option<CursorPaint>,
    font_size: Option<f32>,
) -> RunStyle {
    let transparent = is_cell_geometric(cell);
    let font_size_hundredths = font_size.map(|sz| (sz * 100.0).round().max(0.0) as u32);
    if transparent || cell.style.hidden {
        RunStyle {
            fg: None,
            bold: false,
            italic: false,
            dim: false,
            transparent: true,
            font_size_hundredths,
        }
    } else {
        let (mut fg_rgb, _) = palette.resolve_colors(cell.style);
        let under_cursor = is_under_block_cursor(cell, cursor);
        if under_cursor {
            fg_rgb = cursor_contrast_fg(palette.cursor);
        }
        let explicit_fg = if !under_cursor
            && !cell.style.inverse
            && cell.style.fg.is_none()
            && fg_rgb == palette.foreground
        {
            None
        } else {
            Some(fg_rgb)
        };
        RunStyle {
            fg: explicit_fg,
            bold: cell.style.bold,
            italic: cell.style.italic,
            dim: cell.style.dim,
            transparent: false,
            font_size_hundredths,
        }
    }
}

pub(super) fn build_segments(
    row: &RenderedRow,
    cell_width: f32,
    font_size: f32,
    palette: &ResolvedPalette,
    cursor: Option<CursorPaint>,
    mut measure: impl FnMut(&str, f32, bool, bool) -> f32,
) -> Vec<Segment> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        Narrow,
        Fitted {
            advance_hundredths: i32,
            cells: usize,
        },
        Standalone,
    }
    let mut out: Vec<(Kind, bool, u16, Segment)> = Vec::new();
    let mut grapheme = String::new();
    let mut idx = 0;
    while idx < row.cells.len() {
        let cell = &row.cells[idx];
        cell_grapheme(cell, &mut grapheme);
        let cells = usize::from(cell.width.max(1));
        let base_slot = cells as f32 * cell_width;
        let special_invisible = cell.style.hidden || is_cell_geometric(cell);
        let drawn = if special_invisible {
            if cells == 1 && grapheme.is_ascii() {
                cell_width
            } else {
                let w = measure(&grapheme, font_size, false, false);
                if w.is_finite() && w > 0.0 {
                    w
                } else {
                    base_slot
                }
            }
        } else if cells == 1 && grapheme.is_ascii() && !cell.style.bold && !cell.style.italic {
            cell_width
        } else {
            let w = measure(&grapheme, font_size, cell.style.bold, cell.style.italic);
            if w.is_finite() && w > 0.0 {
                w
            } else {
                base_slot
            }
        };

        // Never emit negative letter_spacing: oversized non-invisible glyphs
        // either spill into an eligible empty right neighbor or scale uniformly.
        if !special_invisible && drawn > base_slot * 1.01 {
            let right_in_viewport = row.columns == 0 || cell.col.saturating_add(1) < row.columns;
            let eligible_base = cells == 1
                && !is_under_block_cursor(cell, cursor)
                && cell.style.underline == UnderlineStyle::None
                && !cell.style.strikethrough
                && right_in_viewport;
            let cell_bg = palette.resolve_colors(cell.style).1;
            let next_cell = row.cells.get(idx + 1);
            let explicit_space_spill = eligible_base
                && next_cell.is_some_and(|next| {
                    next.col == cell.col.saturating_add(1)
                        && next.width == 1
                        && next.c == ' '
                        && next.zerowidth.is_none()
                        && !next.style.hidden
                        && next.style.underline == UnderlineStyle::None
                        && !next.style.strikethrough
                        && palette.resolve_colors(next.style).1 == cell_bg
                        && !is_under_block_cursor(next, cursor)
                });
            let implicit_empty_spill = eligible_base
                && row.columns > 0
                && next_cell.is_none_or(|next| next.col > cell.col.saturating_add(1));

            if explicit_space_spill {
                let spill_slot = 2.0 * cell_width;
                let max_glyph_w = spill_slot - (0.15 * cell_width).max(1.0);
                let (fitted_size, actual_w) = if drawn <= max_glyph_w {
                    (None, drawn)
                } else {
                    let (sz, w) = fit_font_size(max_glyph_w, drawn, font_size, &mut |sz| {
                        measure(&grapheme, sz, cell.style.bold, cell.style.italic)
                    });
                    (Some(sz), w)
                };
                let rem = (spill_slot - actual_w).max(0.5);
                let space_size = (font_size * (rem / cell_width)).clamp(1.0, font_size);
                let run_style = cell_run_style(cell, palette, cursor, fitted_size);
                let space_style = RunStyle {
                    fg: None,
                    bold: false,
                    italic: false,
                    dim: false,
                    transparent: false,
                    font_size_hundredths: Some((space_size * 100.0).round().max(0.0) as u32),
                };
                out.push((
                    Kind::Standalone,
                    true,
                    cell.col.saturating_add(2),
                    Segment {
                        x: cell_width * f32::from(cell.col),
                        spacing: 0.0,
                        runs: vec![
                            TextRun {
                                text: grapheme.clone(),
                                style: run_style,
                            },
                            TextRun {
                                text: " ".to_owned(),
                                style: space_style,
                            },
                        ],
                    },
                ));
                idx += 2;
                continue;
            } else if implicit_empty_spill {
                let spill_slot = 2.0 * cell_width;
                let fitted_size = if drawn <= spill_slot {
                    None
                } else {
                    let (sz, _) = fit_font_size(spill_slot * 0.98, drawn, font_size, &mut |sz| {
                        measure(&grapheme, sz, cell.style.bold, cell.style.italic)
                    });
                    Some(sz)
                };
                let run_style = cell_run_style(cell, palette, cursor, fitted_size);
                out.push((
                    Kind::Standalone,
                    true,
                    cell.col.saturating_add(1),
                    Segment {
                        x: cell_width * f32::from(cell.col),
                        spacing: 0.0,
                        runs: vec![TextRun {
                            text: grapheme.clone(),
                            style: run_style,
                        }],
                    },
                ));
                idx += 1;
                continue;
            } else {
                let target_w = base_slot * 0.96;
                let (sz, actual_w) = fit_font_size(target_w, drawn, font_size, &mut |sz| {
                    measure(&grapheme, sz, cell.style.bold, cell.style.italic)
                });
                let slack = (base_slot - actual_w).max(0.0);
                let run_style = cell_run_style(cell, palette, cursor, Some(sz));
                out.push((
                    Kind::Standalone,
                    true,
                    cell.col.saturating_add(u16::from(cell.width.max(1))),
                    Segment {
                        x: cell_width * f32::from(cell.col) + slack * 0.5,
                        spacing: 0.0,
                        runs: vec![TextRun {
                            text: grapheme.clone(),
                            style: run_style,
                        }],
                    },
                ));
                idx += 1;
                continue;
            }
        }

        let kind = if cells == 1 && (drawn - cell_width).abs() <= cell_width * 0.01 {
            Kind::Narrow
        } else {
            Kind::Fitted {
                advance_hundredths: (drawn * 100.0).round() as i32,
                cells,
            }
        };
        let contiguous = kind != Kind::Standalone
            && out.last().is_some_and(|(k, closed, end_col, _)| {
                *k == kind && !*closed && *end_col == cell.col
            });
        if !contiguous {
            let (x, spacing) = match kind {
                Kind::Narrow | Kind::Standalone => (cell_width * f32::from(cell.col), 0.0),
                Kind::Fitted {
                    advance_hundredths,
                    cells,
                } => {
                    let spacing =
                        (cells as f32 * cell_width - advance_hundredths as f32 / 100.0).max(0.0);
                    (cell_width * f32::from(cell.col) + spacing * 0.5, spacing)
                }
            };
            out.push((
                kind,
                false,
                cell.col,
                Segment {
                    x,
                    spacing,
                    runs: Vec::new(),
                },
            ));
        }
        let (_, closed, end_col, segment) = out.last_mut().expect("segment");
        let run_style = cell_run_style(cell, palette, cursor, None);
        match segment.runs.last_mut() {
            Some(last) if last.style == run_style => last.text.push_str(&grapheme),
            _ => segment.runs.push(TextRun {
                text: grapheme.clone(),
                style: run_style,
            }),
        }
        *closed = kind != Kind::Narrow && grapheme.ends_with('\u{200D}');
        *end_col = cell.col.saturating_add(u16::from(cell.width.max(1)));
        idx += 1;
    }
    out.into_iter().map(|(_, _, _, segment)| segment).collect()
}

fn style_text(mut el: Text, style: RunStyle) -> Text {
    if style.transparent {
        el = el.text_color(AdaptiveColor::TRANSPARENT);
    } else if let Some(rgb) = style.fg {
        el = el.text_color(to_hsla(rgb));
    }
    if style.bold {
        el = el.font_weight(FontWeight::BOLD);
    }
    if style.italic {
        el = el.italic();
    }
    if let Some(hundredths) = style.font_size_hundredths {
        el = el.text_size(px(hundredths as f32 / 100.0));
    }
    el
}

fn segment_view(mut runs: Vec<TextRun>) -> Text {
    if runs.len() == 1 && !runs[0].style.dim {
        let run = runs.pop().expect("one run");
        return style_text(text(run.text), run.style);
    }
    text("").children(
        runs.into_iter()
            .map(|run| {
                let mut el = style_text(text(run.text), run.style);
                if run.style.dim && !run.style.transparent {
                    el = el.opacity(0.6);
                }
                el.into_element()
            })
            .collect::<Vec<_>>(),
    )
}

/// Renders one terminal row: optional canvas layer plus selectable text segments.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_row(
    row: &RenderedRow,
    font_css: &str,
    cell_width: f32,
    line_height: f32,
    font_size: f32,
    dpr: f32,
    palette: &ResolvedPalette,
    cursor: Option<CursorPaint>,
    exit_mark: Option<bool>,
) -> Vec<AnyElement> {
    let mut children = Vec::new();
    if row_needs_canvas(row, cursor, exit_mark) {
        let painter = build_row_painter(
            row,
            cell_width,
            line_height,
            font_size,
            dpr,
            palette,
            cursor,
            exit_mark,
        );
        children.push(
            canvas(painter)
                .absolute()
                .inset_0()
                .pointer_events(PointerEvents::None)
                .into_element(),
        );
    }
    let segments = build_segments(
        row,
        cell_width,
        font_size,
        palette,
        cursor,
        |g, sz, b, i| measure_advance(font_css, font_size, g, sz, b, i),
    );
    if segments.is_empty() {
        children.push(text("").select_text().into_element());
    } else {
        children.extend(segments.into_iter().enumerate().map(|(i, segment)| {
            let (x, spacing) = (segment.x, segment.spacing);
            segment_view(segment.runs)
                .select_text()
                .selection_color(morino_ui_kit::style::text_selection_hsla)
                .whitespace_nowrap()
                .when(i > 0, |t| t.continues_text(true))
                .absolute()
                .left(px(x))
                .when(spacing > 0.0, |t| t.letter_spacing(px(spacing)))
                .into_element()
        }));
    }
    children
}
