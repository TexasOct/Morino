//! One bounded AppKit draw of the retained frame.
//!
//! Nothing here retains text or glyphs: font, backing scale, theme and OSC
//! overrides are re-read per draw, and reuse lasts only for that one draw.

use alacritty_terminal::term::cell::Flags;
use morino_ui_terminal::view::{
    glyphs::{self, CellRect, DrawOp, GlyphMetrics, PathCmd, SeamBleed},
    paint,
    presentation::Theme,
    protocol::{Cell, Frame, Shape},
};
use objc2::{DefinedClass, msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSGraphicsContext, NSLineCapStyle, NSLineJoinStyle,
};
use objc2_foundation::{NSAttributedStringKey, NSDictionary, NSPoint, NSRect, NSSize, NSString};

use super::Grid;

impl Grid {
    pub(super) fn paint(&self, dirty: NSRect) {
        NSGraphicsContext::saveGraphicsState_class();
        // The Dock's actual ancestor clips the retained subtree, including this
        // native view. A second all-corner clip here cannot preserve its border
        // and creates rounded cut-outs immediately below the tab header.
        NSBezierPath::clipRect(self.bounds());
        let content = self.content();
        let content_rect = NSRect::new(
            NSPoint::new(content.x, content.y),
            NSSize::new(content.width, content.height),
        );
        let theme = self.ivars().theme.get();
        let frame = self.ivars().frame.borrow();
        let background = frame.as_ref().map_or(theme.background, |frame| {
            theme.color(
                alacritty_terminal::vte::ansi::NamedColor::Background as usize,
                &frame.overrides,
            )
        });
        let explicit_background = frame.as_ref().is_some_and(|frame| {
            frame.overrides[alacritty_terminal::vte::ansi::NamedColor::Background as usize]
                .is_some()
        });
        let clear =
            (self.ivars().reveal_workspace.get() && !explicit_background).then(NSColor::clearColor);
        let (font, width, height) = self.metrics();
        // Rotation can map a native dirty rectangle across logical rows. Keep
        // the original complete scan there rather than infer transformed damage.
        let rows = if self.isRotatedFromBase() {
            paint::Rows::all()
        } else {
            paint::Rows::new(dirty.origin.y, dirty.size.height, content.y, height)
        };
        // Fixed-budget reuse lasts only for this draw: no text/glyph retention,
        // and font, backing-scale, theme and OSC changes need no invalidation key.
        let mut resources = PaintResources::default();
        // GPUI draws the workspace underneath this surface; the grid owns
        // only explicit terminal colors or the solid fallback.
        fill_background(self.bounds(), clear.as_deref(), || {
            resources.color(background).setFill()
        });
        if let Some(frame) = frame.as_ref() {
            let cursor_color = theme.color(
                alacritty_terminal::vte::ansi::NamedColor::Cursor as usize,
                &frame.overrides,
            );
            let grid = NSRect::new(
                NSPoint::new(content.x, content.y),
                NSSize::new(
                    f64::from(frame.columns) * width,
                    f64::from(frame.rows) * height,
                ),
            );
            NSBezierPath::clipRect(content_rect);
            NSBezierPath::clipRect(grid);
            // Pass 1: every cell background, including wide-character spacers, so a
            // spacer can never paint over a glyph drawn by its leading wide cell.
            let backing = self.convertRectToBacking(NSRect::new(
                NSPoint::new(content.x, content.y),
                NSSize::new(width, height),
            ));
            let coalesce = !self.isRotatedFromBase()
                && paint::aligned(
                    backing.origin.x,
                    backing.origin.y,
                    backing.size.width,
                    backing.size.height,
                );
            for run in paint::backgrounds(frame, theme, coalesce, rows) {
                let row = i64::from(run.line) + frame.offset as i64;
                let rect = NSRect::new(
                    NSPoint::new(
                        content.x + f64::from(run.column) * width,
                        content.y + row as f64 * height,
                    ),
                    NSSize::new(f64::from(run.end - u32::from(run.column)) * width, height),
                );
                // Keep default runs in order: a default spacer can restore the
                // workspace beneath part of a preceding wide cell or selection.
                let clear = clear.as_deref().filter(|_| run.default_background);
                fill_background(rect, clear, || resources.color(run.rgb).setFill());
            }
            let block_cell = frame
                .cells
                .iter()
                .find(|cell| cell.line == frame.cursor.line && cell.column == frame.cursor.column);
            if matches!(frame.cursor.shape, Shape::Block) {
                let mut rect = self.cursor_rect();
                if block_cell.is_some_and(|cell| {
                    Flags::from_bits_retain(cell.flags).contains(Flags::WIDE_CHAR)
                }) {
                    rect.size.width *= 2.0;
                }
                resources.color(cursor_color).setFill();
                NSBezierPath::fillRect(rect);
            }
            let pressed_link =
                self.ivars().file_press.borrow().as_ref().and_then(|click| {
                    morino_ui_terminal::view::links::pressed_osc_range(frame, click)
                });
            let dpr = self
                .window()
                .map_or(1.0, |window| window.backingScaleFactor())
                .max(1.0) as f32;
            let glyph_metrics = GlyphMetrics {
                font_size: font.pointSize() as f32,
                dpr,
            };
            let mut glyph_ops = Vec::new();
            // Pass 2: glyphs and their decorations in exact cell positions.
            for (index, cell) in frame.cells.iter().enumerate() {
                if !rows.contains(cell.line, frame.offset) {
                    continue;
                }
                let flags = Flags::from_bits_retain(cell.flags);
                if flags.intersects(
                    Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER | Flags::HIDDEN,
                ) {
                    continue;
                }
                let glyph = paint::glyph(&cell.text);
                let pressed = pressed_link
                    .as_ref()
                    .is_some_and(|range| range.contains(&index));
                if !glyph && !paint::decorated(flags) && !pressed {
                    continue;
                }
                let row = i64::from(cell.line) + frame.offset as i64;
                let point = NSPoint::new(
                    content.x + f64::from(cell.column) * width,
                    content.y + row as f64 * height,
                );
                let wide = flags.contains(Flags::WIDE_CHAR);
                let cell_width = if wide { width * 2.0 } else { width };
                let mut foreground = paint::resolve(paint::foreground(cell), theme, frame);
                if matches!(frame.cursor.shape, Shape::Block)
                    && cell.line == frame.cursor.line
                    && cell.column == frame.cursor.column
                {
                    // Terminal raster data, not UI theme literals. Choose the
                    // higher-contrast extreme against the actual cursor fill.
                    let luminance = cursor_color.map(|channel| {
                        let value = f64::from(channel) / 255.0;
                        if value <= 0.04045 {
                            value / 12.92
                        } else {
                            ((value + 0.055) / 1.055).powf(2.4)
                        }
                    });
                    let light =
                        luminance[0] * 0.2126 + luminance[1] * 0.7152 + luminance[2] * 0.0722;
                    foreground = if light > 0.179 { [0; 3] } else { [255; 3] };
                }
                if glyph {
                    let geometric = if !wide {
                        let mut chars = cell.text.chars();
                        chars
                            .next()
                            .filter(|ch| chars.next().is_none() && glyphs::is_geometric(*ch))
                    } else {
                        None
                    };
                    if let Some(ch) = geometric {
                        let bleed = native_seam_bleed(frame, index, foreground, theme);
                        let rect = CellRect {
                            x0: point.x as f32,
                            y0: point.y as f32,
                            x1: (point.x + cell_width) as f32,
                            y1: (point.y + height) as f32,
                        };
                        glyph_ops.clear();
                        if glyphs::emit_glyph(ch, rect, glyph_metrics, bleed, &mut glyph_ops) {
                            resources.color(foreground).setFill();
                            resources.color(foreground).setStroke();
                            paint_native_ops(&glyph_ops);
                        }
                    } else {
                        let ns_text = NSString::from_str(&cell.text);
                        let is_block_cursor = matches!(frame.cursor.shape, Shape::Block)
                            && cell.line == frame.cursor.line
                            && cell.column == frame.cursor.column;
                        let draw_direct = cell.text.len() == 1 && cell.text.is_ascii();
                        let (mut draw_point, mut clip_width, mut draw_attrs) =
                            (point, cell_width, None);
                        let mut regular_attrs = None;
                        if draw_direct {
                            regular_attrs = Some(resources.attributes(foreground, &font).clone());
                        } else {
                            let attrs = resources.attributes(foreground, &font).clone();
                            let drawn: NSSize =
                                unsafe { msg_send![&*ns_text, sizeWithAttributes: &*attrs] };
                            if drawn.width <= cell_width * 1.01 && drawn.height <= height * 1.01 {
                                regular_attrs = Some(attrs);
                            } else {
                                let can_spill = !wide
                                    && !is_block_cursor
                                    && !paint::decorated(flags)
                                    && !pressed
                                    && native_can_spill_right(frame, index, cell, theme);
                                clip_width = if can_spill { width * 2.0 } else { cell_width };
                                if drawn.width <= clip_width * 1.01 && drawn.height <= height * 1.01
                                {
                                    regular_attrs = Some(attrs);
                                } else {
                                    let scale = ((clip_width * 0.96) / drawn.width.max(1.0))
                                        .min((height * 0.96) / drawn.height.max(1.0))
                                        .clamp(0.25, 1.0);
                                    let scaled_size = (font.pointSize() * scale).max(4.0);
                                    let scaled_font = NSFont::fontWithDescriptor_size(
                                        &font.fontDescriptor(),
                                        scaled_size,
                                    )
                                    .unwrap_or_else(|| font.clone());
                                    let color = resources.color(foreground);
                                    let scaled_attrs: Retained<
                                        NSDictionary<NSAttributedStringKey, AnyObject>,
                                    > = NSDictionary::from_slices(
                                        &[unsafe { NSFontAttributeName }, unsafe {
                                            NSForegroundColorAttributeName
                                        }],
                                        &[scaled_font.as_ref(), color.as_ref()],
                                    );
                                    let scaled_size_px: NSSize = unsafe {
                                        msg_send![&*ns_text, sizeWithAttributes: &*scaled_attrs]
                                    };
                                    draw_point = NSPoint::new(
                                        point.x
                                            + (clip_width - scaled_size_px.width).max(0.0) * 0.5,
                                        point.y + (height - scaled_size_px.height).max(0.0) * 0.5,
                                    );
                                    draw_attrs = Some(scaled_attrs);
                                }
                            }
                        }
                        let active_attrs = draw_attrs
                            .as_ref()
                            .or(regular_attrs.as_ref())
                            .expect("glyph attributes");
                        NSGraphicsContext::saveGraphicsState_class();
                        NSBezierPath::clipRect(NSRect::new(point, NSSize::new(clip_width, height)));
                        // Combining scalars already travel inside the cell text, so a cell
                        // paints as one shaped string at its exact origin (or scaled/centered).
                        unsafe {
                            let _: () = msg_send![&*ns_text, drawAtPoint: draw_point, withAttributes: &**active_attrs];
                        }
                        NSGraphicsContext::restoreGraphicsState_class();
                    }
                }
                if !paint::decorated(flags) && !pressed {
                    continue;
                }
                let ink = cell
                    .underline
                    .map_or(foreground, |ink| paint::resolve(ink, theme, frame));
                resources.color(ink).setFill();
                // Each decoration is drawn as its own visible style.
                if pressed || flags.intersects(Flags::ALL_UNDERLINES) {
                    let thickness = if pressed || flags.contains(Flags::DOUBLE_UNDERLINE) {
                        2.0
                    } else {
                        1.0
                    };
                    let broken = !pressed
                        && flags.intersects(
                            Flags::UNDERCURL | Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE,
                        );
                    let y = point.y + height - thickness;
                    if broken {
                        let dash: f64 = if flags.contains(Flags::DOTTED_UNDERLINE) {
                            1.0
                        } else {
                            2.0
                        };
                        let mut x = point.x;
                        while x < point.x + cell_width {
                            let run = dash.min(point.x + cell_width - x);
                            NSBezierPath::fillRect(NSRect::new(
                                NSPoint::new(x, y),
                                NSSize::new(run, thickness),
                            ));
                            x += dash * 2.0;
                        }
                    } else {
                        NSBezierPath::fillRect(NSRect::new(
                            NSPoint::new(point.x, y),
                            NSSize::new(cell_width, thickness),
                        ));
                    }
                }
                if flags.contains(Flags::STRIKEOUT) {
                    NSBezierPath::fillRect(NSRect::new(
                        NSPoint::new(point.x, point.y + height / 2.0),
                        NSSize::new(cell_width, 1.0),
                    ));
                }
            }
            let mut rect = self.cursor_rect();
            match frame.cursor.shape {
                Shape::Hidden => {}
                Shape::Beam => {
                    resources.color(cursor_color).setFill();
                    rect.size.width = 1.0;
                    NSBezierPath::fillRect(rect);
                }
                Shape::Underline => {
                    resources.color(cursor_color).setFill();
                    rect.origin.y += height - 1.0;
                    rect.size.height = 1.0;
                    NSBezierPath::fillRect(rect);
                }
                Shape::Block => {} // Background already painted before glyphs.
                Shape::HollowBlock => {
                    resources.color(cursor_color).setStroke();
                    NSBezierPath::bezierPathWithRect(rect).stroke();
                }
            }
        }
        NSBezierPath::clipRect(content_rect);
        // Composition is local and never enters the emulator frame.
        if !self.ivars().marked.borrow().is_empty() {
            let attributes = resources.attributes(theme.foreground, &font);
            unsafe {
                let _: () = msg_send![&*NSString::from_str(&self.ivars().marked.borrow()), drawAtPoint: self.cursor_rect().origin, withAttributes: &**attributes];
            }
        }
        NSGraphicsContext::restoreGraphicsState_class();
    }
}

pub(super) fn fill_background(
    rect: NSRect,
    clear: Option<&NSColor>,
    set_solid_fill: impl FnOnce(),
) {
    if let Some(clear) = clear {
        // Replace pixels in the grid’s own backing, including any old opaque
        // fill. Source-over with clear color would leave those pixels intact.
        clear.setFill();
        objc2_app_kit::NSRectFillUsingOperation(rect, objc2_app_kit::NSCompositingOperation::Copy);
    } else {
        set_solid_fill();
        NSBezierPath::fillRect(rect);
    }
}

fn cell_background_rgb(cell: &Cell, theme: Theme, frame: &Frame) -> [u8; 3] {
    let flags = Flags::from_bits_retain(cell.flags);
    let ink = if flags.contains(Flags::INVERSE) {
        cell.foreground
    } else {
        cell.background
    };
    paint::resolve(ink, theme, frame)
}

pub(super) fn native_can_spill_right(
    frame: &Frame,
    index: usize,
    cell: &Cell,
    theme: Theme,
) -> bool {
    if cell.column.saturating_add(1) >= frame.columns {
        return false;
    }
    let Some(next) = frame.cells.get(index + 1) else {
        return true;
    };
    if next.line != cell.line || next.column > cell.column.saturating_add(1) {
        return true;
    }
    if next.column != cell.column.saturating_add(1) {
        return false;
    }
    let next_flags = Flags::from_bits_retain(next.flags);
    let next_under_cursor = matches!(frame.cursor.shape, Shape::Block)
        && next.line == frame.cursor.line
        && next.column == frame.cursor.column;
    next.text == " "
        && !next_under_cursor
        && !next_flags.intersects(
            Flags::WIDE_CHAR
                | Flags::WIDE_CHAR_SPACER
                | Flags::LEADING_WIDE_CHAR_SPACER
                | Flags::HIDDEN,
        )
        && !paint::decorated(next_flags)
        && cell_background_rgb(next, theme, frame) == cell_background_rgb(cell, theme, frame)
}

fn native_seam_bleed(frame: &Frame, index: usize, foreground: [u8; 3], theme: Theme) -> SeamBleed {
    let cell = &frame.cells[index];
    let left = index
        .checked_sub(1)
        .and_then(|prev| frame.cells.get(prev))
        .is_some_and(|prev| {
            let prev_w = if Flags::from_bits_retain(prev.flags).contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            prev.line == cell.line
                && prev.column.saturating_add(prev_w) == cell.column
                && cell_background_rgb(prev, theme, frame) == foreground
        });
    let right = frame.cells.get(index + 1).is_some_and(|next| {
        next.line == cell.line
            && next.column == cell.column.saturating_add(1)
            && cell_background_rgb(next, theme, frame) == foreground
    });
    SeamBleed { left, right }
}

fn build_native_path(cmds: &[PathCmd]) -> Retained<NSBezierPath> {
    let path = NSBezierPath::bezierPath();
    for cmd in cmds {
        match *cmd {
            PathCmd::MoveTo(x, y) => path.moveToPoint(NSPoint::new(f64::from(x), f64::from(y))),
            PathCmd::LineTo(x, y) => path.lineToPoint(NSPoint::new(f64::from(x), f64::from(y))),
            PathCmd::CubicTo(x1, y1, x2, y2, x, y) => {
                path.curveToPoint_controlPoint1_controlPoint2(
                    NSPoint::new(f64::from(x), f64::from(y)),
                    NSPoint::new(f64::from(x1), f64::from(y1)),
                    NSPoint::new(f64::from(x2), f64::from(y2)),
                );
            }
            PathCmd::Close => path.closePath(),
        }
    }
    path
}

fn paint_native_ops(ops: &[DrawOp]) {
    for op in ops {
        match op {
            DrawOp::FillRect(x, y, w, h) => NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(f64::from(*x), f64::from(*y)),
                NSSize::new(f64::from(*w), f64::from(*h)),
            )),
            DrawOp::FillPath(cmds) => build_native_path(cmds).fill(),
            DrawOp::StrokePath {
                cmds,
                width,
                round_cap,
            } => {
                let path = build_native_path(cmds);
                path.setLineWidth(f64::from(*width));
                path.setLineCapStyle(if *round_cap {
                    NSLineCapStyle::Round
                } else {
                    NSLineCapStyle::Butt
                });
                path.setLineJoinStyle(NSLineJoinStyle::Round);
                path.stroke();
            }
        }
    }
}

pub(super) fn adaptive([r, g, b]: [u8; 3]) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
        1.0,
    )
}

/// One font per paint, keyed only by already-resolved RGB; never by PTY text.
#[derive(Default)]
pub(super) struct PaintResources {
    colors: paint::Reuse<Retained<NSColor>>,
    attributes: paint::Reuse<Retained<NSDictionary<NSAttributedStringKey, AnyObject>>>,
}

impl PaintResources {
    pub(super) fn color(&mut self, rgb: [u8; 3]) -> &NSColor {
        self.colors.get_or_insert_with(rgb, || adaptive(rgb))
    }

    pub(super) fn attributes(
        &mut self,
        rgb: [u8; 3],
        font: &NSFont,
    ) -> &Retained<NSDictionary<NSAttributedStringKey, AnyObject>> {
        self.attributes.get_or_insert_with(rgb, || {
            let color = self.colors.get_or_insert_with(rgb, || adaptive(rgb));
            NSDictionary::from_slices(
                &[unsafe { NSFontAttributeName }, unsafe {
                    NSForegroundColorAttributeName
                }],
                &[font.as_ref(), color.as_ref()],
            )
        })
    }
}
