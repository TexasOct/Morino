use std::{cell::RefCell, rc::Rc};

use alacritty_terminal::term::cell::Flags;
use morino_ui_terminal::view::protocol::Shape;
use objc2_app_kit::{
    NSBezierPath, NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName,
    NSGraphicsContext,
};

use super::{
    draw::{PaintResources, adaptive},
    *,
};

#[test]
fn host_events_preserve_names_payloads_and_order() {
    let received = Rc::new(RefCell::new(Vec::new()));
    let sink = received.clone();
    let events = Events(Box::new(move |name, value| {
        sink.borrow_mut().push((name.to_owned(), value));
    }));
    let terminal = serde_json::json!({"mount": 7, "generation": 3, "text": "中文😀"});
    let composition = serde_json::json!(false);
    events.emit("terminal", terminal.clone());
    events.emit("terminal-composition", composition.clone());
    assert_eq!(
        *received.borrow(),
        vec![
            ("terminal".to_owned(), terminal),
            ("terminal-composition".to_owned(), composition),
        ]
    );
}

#[test]
fn ime_unspecified_selection_does_not_reject_composition() {
    assert_eq!(
        composition_selection("中文😀", NSRange::new(NSNotFound as usize, 0)),
        Some(NSRange::new(4, 0))
    );
}

#[test]
fn ime_selection_is_clamped_in_utf16_units_without_overflow() {
    assert_eq!(
        composition_selection("中文😀", NSRange::new(2, 2)),
        Some(NSRange::new(2, 2))
    );
    assert_eq!(
        composition_selection("中文😀", NSRange::new(2, usize::MAX)),
        Some(NSRange::new(2, 2))
    );
    assert_eq!(
        composition_selection("中文😀", NSRange::new(99, 1)),
        Some(NSRange::new(4, 0))
    );
    assert_eq!(
        composition_selection("", NSRange::new(NSNotFound as usize, 0)),
        Some(NSRange::new(0, 0))
    );
}

#[test]
fn long_composition_is_allowed_but_remains_bounded() {
    let text = "中".repeat(4096);
    assert_eq!(
        composition_selection(&text, NSRange::new(4096, 0)),
        Some(NSRange::new(4096, 0))
    );
    let text = "a".repeat(protocol::MAX_TEXT);
    assert!(composition_selection(&text, NSRange::new(text.len(), 0)).is_some());
    assert!(composition_selection(&(text + "a"), NSRange::new(0, 0)).is_none());
}

/// Clearing the grid reveals the workspace while preserving explicit fills.
/// No AppKit window is created.
#[test]
fn terminal_background_reveals_workspace_without_fading_explicit_fills() {
    use objc2_app_kit::{NSBitmapImageRep, NSDeviceRGBColorSpace};

    objc2::rc::autoreleasepool(|_| {
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(), 16, 8, 8, 4, true, false,
                NSDeviceRGBColorSpace, 0, 0,
            )
        }.expect("offscreen bitmap");
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap).unwrap();
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        let bounds = NSRect::new(NSPoint::ZERO, NSSize::new(16.0, 8.0));
        let cell = NSRect::new(NSPoint::new(8.0, 0.0), NSSize::new(8.0, 8.0));
        let solid = adaptive([128, 128, 128]);
        let clear = NSColor::clearColor();
        let alpha = |x| bitmap.colorAtX_y(x, 4).unwrap().alphaComponent();

        draw::fill_background(bounds, None, || solid.setFill());
        assert_eq!(alpha(4), 1.0);
        for _ in 0..2 {
            draw::fill_background(bounds, Some(&clear), || unreachable!());
            draw::fill_background(cell, None, || solid.setFill());
            assert_eq!(alpha(4), 0.0);
            assert_eq!(alpha(12), 1.0);
            draw::fill_background(cell, Some(&clear), || unreachable!());
            assert_eq!(alpha(12), 0.0);
        }
        draw::fill_background(bounds, None, || solid.setFill());
        assert_eq!(alpha(4), 1.0);
        NSGraphicsContext::restoreGraphicsState_class();
    });
}

/// Offscreen AppKit raster check: no NSApplication, window, user UI or PTY.
#[test]
fn coalesced_backgrounds_match_original_bitmap_at_scales_and_dirty_clips() {
    use morino_ui_terminal::view::{
        paint,
        presentation::Theme,
        protocol::{Cell, Cursor, Ink, Selection},
    };
    use objc2_app_kit::{NSBitmapImageRep, NSDeviceRGBColorSpace};

    fn raster(
        frame: &Frame,
        theme: Theme,
        coalesced: bool,
        scale: f64,
        partial: bool,
        geometry: u8,
    ) -> Vec<u8> {
        let bitmap = unsafe {
            // Null planes asks AppKit to own this 192×128 RGBA buffer.
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(), 192, 128, 8, 4, true, false,
                NSDeviceRGBColorSpace, 0, 0,
            )
        }.expect("offscreen bitmap");
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap).unwrap();
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        adaptive(theme.background).setFill();
        NSBezierPath::fillRect(NSRect::new(NSPoint::ZERO, NSSize::new(192.0, 128.0)));
        // Match metrics(): whole backing pixels per cell, including non-1x scale.
        let fraction = if geometry == 2 { 0.25 } else { 0.0 };
        let (width, height) = (
            (7.25 * scale).ceil() + fraction,
            (15.5 * scale).ceil() + fraction,
        );
        let inset = 12.0 * scale + if geometry == 1 { 0.25 } else { 0.0 };
        NSBezierPath::clipRect(NSRect::new(
            NSPoint::new(inset, inset),
            NSSize::new(4.0 * width, f64::from(frame.rows) * height),
        ));
        if partial {
            NSBezierPath::clipRect(NSRect::new(
                NSPoint::new(inset + width, inset + height / 2.0),
                NSSize::new(2.5 * width, 1.5 * height),
            ));
        }
        let fill = |line: i32, column: u16, cells: u32, rgb: [u8; 3]| {
            adaptive(rgb).setFill();
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(
                    inset + f64::from(column) * width,
                    inset + (i64::from(line) + frame.offset as i64) as f64 * height,
                ),
                NSSize::new(f64::from(cells) * width, height),
            ));
        };
        if coalesced {
            let rows = if partial {
                paint::Rows::new(inset + height / 2.0, 1.5 * height, inset, height)
            } else {
                paint::Rows::all()
            };
            if partial {
                assert!(
                    frame
                        .cells
                        .iter()
                        .any(|cell| !rows.contains(cell.line, frame.offset))
                );
            }
            for run in paint::backgrounds(
                frame,
                theme,
                paint::aligned(inset, inset, width, height),
                rows,
            ) {
                fill(
                    run.line,
                    run.column,
                    run.end - u32::from(run.column),
                    run.rgb,
                );
            }
        } else {
            for cell in &frame.cells {
                let flags = Flags::from_bits_retain(cell.flags);
                let cells = if flags.contains(Flags::WIDE_CHAR) {
                    2
                } else {
                    1
                };
                let ink = if flags.contains(Flags::INVERSE) {
                    cell.foreground
                } else {
                    cell.background
                };
                let rgb = match ink {
                    Ink::Rgb(rgb) => rgb,
                    Ink::Indexed(index) => theme.color(usize::from(index), &frame.overrides),
                    Ink::Named(index) => theme.color(usize::from(index), &frame.overrides),
                };
                fill(cell.line, cell.column, cells, rgb);
                if frame.selection.as_ref().is_some_and(|selection| {
                    let position = (cell.line, usize::from(cell.column));
                    if selection.block {
                        (selection.start.0.min(selection.end.0)
                            ..=selection.start.0.max(selection.end.0))
                            .contains(&position.0)
                            && (selection.start.1.min(selection.end.1)
                                ..=selection.start.1.max(selection.end.1))
                                .contains(&position.1)
                    } else {
                        position >= selection.start && position <= selection.end
                    }
                }) {
                    fill(cell.line, cell.column, cells, theme.selection);
                }
            }
        }
        context.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        // Buffer owned by bitmap is alive for this copy; no pointers escape.
        unsafe {
            std::slice::from_raw_parts(bitmap.bitmapData(), bitmap.bytesPerRow() as usize * 128)
        }
        .to_vec()
    }

    objc2::rc::autoreleasepool(|_| {
        let mut frame = Frame {
            mount: 1,
            sequence: 1,
            generation: 1,
            rows: 4,
            columns: 4,
            offset: 0,
            mode: 0,
            links: Vec::new(),
            images: Vec::new(),
            cursor: Cursor {
                line: 0,
                column: 0,
                shape: Shape::Hidden,
            },
            cells: (0..4)
                .flat_map(|line| {
                    (0..4).map(move |column| Cell {
                        line,
                        column,
                        text: "界\u{301}".into(),
                        flags: 0,
                        foreground: Ink::Rgb([20, 40, 80]),
                        background: Ink::Rgb([80, 40, 20]),
                        underline: None,
                    })
                })
                .collect(),
            selection: None,
            overrides: vec![],
        };
        frame.cells[0].flags = Flags::WIDE_CHAR.bits();
        frame.cells[1].flags = Flags::WIDE_CHAR_SPACER.bits();
        frame.cells[2].flags = Flags::INVERSE.bits();
        frame.cells[3].flags = Flags::WIDE_CHAR.bits();
        frame.cells[4].flags = Flags::HIDDEN.bits();
        frame.cells[5].flags = Flags::LEADING_WIDE_CHAR_SPACER.bits();
        // 2 offsets × 2 themes × 3 selection modes × 3 scales × 2 clips ×
        // 3 geometry modes = 216 byte-exact comparisons (432 bitmap renders).
        for offset in [0, 17] {
            frame.offset = offset;
            for (index, cell) in frame.cells.iter_mut().enumerate() {
                cell.line = (index / 4) as i32 - offset as i32;
            }
            for dark in [false, true] {
                let theme = Theme::new(dark);
                for selection in [
                    None,
                    Some(Selection {
                        start: (-(offset as i32), 0),
                        end: (1 - offset as i32, 1),
                        block: false,
                    }),
                    Some(Selection {
                        start: (1 - offset as i32, 2),
                        end: (-(offset as i32), 0),
                        block: true,
                    }),
                ] {
                    frame.selection = selection;
                    for scale in [1.0, 1.25, 2.0] {
                        for partial in [false, true] {
                            for geometry in 0..3 {
                                let original =
                                    raster(&frame, theme, false, scale, partial, geometry);
                                let coalesced =
                                    raster(&frame, theme, true, scale, partial, geometry);
                                let differences = original
                                    .iter()
                                    .zip(&coalesced)
                                    .filter(|(old, new)| old != new)
                                    .count();
                                assert_eq!(
                                    differences, 0,
                                    "offset={offset}, dark={dark}, scale={scale}, partial={partial}, geometry={geometry}"
                                );
                            }
                        }
                    }
                }
            }
        }
    });
}

#[test]
fn draw_local_native_attributes_match_uncached_colors_and_fonts() {
    objc2::rc::autoreleasepool(|_| {
        for size in [10.0, 14.0] {
            let font = NSFont::monospacedSystemFontOfSize_weight(size, 0.0);
            let mut resources = PaintResources::default();
            for rgb in [[1, 2, 3], [65, 2, 3], [0, 0, 0], [255, 255, 255]] {
                let expected: Retained<NSDictionary<NSAttributedStringKey, AnyObject>> =
                    NSDictionary::from_slices(
                        &[unsafe { NSFontAttributeName }, unsafe {
                            NSForegroundColorAttributeName
                        }],
                        &[font.as_ref(), adaptive(rgb).as_ref()],
                    );
                let first = resources.attributes(rgb, &font);
                assert!(first.isEqual(Some(&expected)));
                let first = Retained::as_ptr(first);
                for _ in 0..1920 {
                    assert_eq!(Retained::as_ptr(resources.attributes(rgb, &font)), first);
                }
                assert!(resources.color(rgb).isEqual(Some(&adaptive(rgb))));
            }
        }
    });
}

/// Blank glyph elision against the old NSString draw, without any live window.
#[test]
fn blank_glyph_skip_matches_appkit_bitmap_with_decorations_and_cursor_fill() {
    use objc2_app_kit::{NSBitmapImageRep, NSDeviceRGBColorSpace};

    fn raster(
        text: &str,
        skip: bool,
        size: f64,
        scale: f64,
        fractional: bool,
        flags: Flags,
    ) -> Vec<u8> {
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(), 96, 96, 8, 4, true, false,
                NSDeviceRGBColorSpace, 0, 0,
            )
        }.unwrap();
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap).unwrap();
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        adaptive([19, 37, 61]).setFill();
        NSBezierPath::fillRect(NSRect::new(NSPoint::ZERO, NSSize::new(96.0, 96.0)));
        let origin = 12.0 * scale + if fractional { 0.25 } else { 0.0 };
        let point = NSPoint::new(origin, origin);
        let (width, height) = (size * scale, size * 2.0 * scale);
        // Cursor/selection/background coverage precedes the glyph path.
        adaptive([80, 120, 160]).setFill();
        NSBezierPath::fillRect(NSRect::new(point, NSSize::new(width, height)));
        if !skip || paint::glyph(text) {
            let font = NSFont::monospacedSystemFontOfSize_weight(size * scale, 0.0);
            let mut resources = PaintResources::default();
            let attributes = resources.attributes([230, 220, 210], &font);
            NSGraphicsContext::saveGraphicsState_class();
            NSBezierPath::clipRect(NSRect::new(point, NSSize::new(width, height)));
            unsafe {
                let _: () = msg_send![&*NSString::from_str(text), drawAtPoint: point, withAttributes: &**attributes];
            }
            NSGraphicsContext::restoreGraphicsState_class();
        }
        // Kept independent of glyph eligibility, as in production.
        adaptive([240, 80, 60]).setFill();
        if flags.intersects(Flags::ALL_UNDERLINES) {
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(origin, origin + height - 1.0),
                NSSize::new(width, 1.0),
            ));
        }
        if flags.contains(Flags::STRIKEOUT) {
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(origin, origin + height / 2.0),
                NSSize::new(width, 1.0),
            ));
        }
        context.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        unsafe {
            std::slice::from_raw_parts(bitmap.bitmapData(), bitmap.bytesPerRow() as usize * 96)
        }
        .to_vec()
    }

    objc2::rc::autoreleasepool(|_| {
        for text in ["", " ", " \u{301}", "界", "😀"] {
            for size in [10.0, 14.0] {
                for scale in [1.0, 1.25, 2.0] {
                    for fractional in [false, true] {
                        for flags in [
                            Flags::empty(),
                            Flags::UNDERLINE,
                            Flags::STRIKEOUT,
                            Flags::UNDERLINE | Flags::STRIKEOUT,
                        ] {
                            assert_eq!(
                                raster(text, false, size, scale, fractional, flags),
                                raster(text, true, size, scale, fractional, flags),
                                "text={text:?} size={size} scale={scale} fractional={fractional} flags={flags:?}"
                            );
                        }
                    }
                }
            }
        }
    });
}

#[test]
fn oversized_glyph_spill_eligibility_and_scaled_offscreen_draw() {
    use morino_ui_terminal::view::{
        presentation::Theme,
        protocol::{Cell, Cursor, Ink},
    };
    use objc2_app_kit::{NSBitmapImageRep, NSDeviceRGBColorSpace};

    let theme = Theme::new(true);
    let make_cell = |column: u16, text: &str, flags: u16, bg: Ink| Cell {
        line: 0,
        column,
        text: text.into(),
        flags,
        foreground: Ink::Rgb([230, 230, 230]),
        background: bg,
        underline: None,
    };
    let bg = Ink::Rgb([20, 24, 30]);
    let other_bg = Ink::Rgb([60, 70, 80]);
    let frame = Frame {
        mount: 1,
        sequence: 1,
        generation: 1,
        rows: 1,
        columns: 4,
        offset: 0,
        mode: 0,
        links: Vec::new(),
        images: Vec::new(),
        cursor: Cursor {
            line: 0,
            column: 3,
            shape: Shape::Hidden,
        },
        cells: vec![
            make_cell(0, "①", 0, bg),
            make_cell(1, " ", 0, bg),
            make_cell(2, "②", 0, bg),
            make_cell(3, "x", 0, bg),
        ],
        selection: None,
        overrides: Vec::new(),
    };
    assert!(draw::native_can_spill_right(
        &frame,
        0,
        &frame.cells[0],
        theme
    ));
    assert!(!draw::native_can_spill_right(
        &frame,
        2,
        &frame.cells[2],
        theme
    ));
    let mut diff_bg = frame.clone();
    diff_bg.cells[1].background = other_bg;
    assert!(!draw::native_can_spill_right(
        &diff_bg,
        0,
        &diff_bg.cells[0],
        theme
    ));

    // Verify scaled font drawing paints visible ink inside a strict 1-cell clip.
    objc2::rc::autoreleasepool(|_| {
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(), 48, 48, 8, 4, true, false,
                NSDeviceRGBColorSpace, 0, 0,
            )
        }.expect("offscreen bitmap");
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap).unwrap();
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&context));
        adaptive([0, 0, 0]).setFill();
        NSBezierPath::fillRect(NSRect::new(NSPoint::ZERO, NSSize::new(48.0, 48.0)));
        let base_font = NSFont::monospacedSystemFontOfSize_weight(14.0, 0.0);
        let ns_text = NSString::from_str("①");
        let base_attrs: Retained<NSDictionary<NSAttributedStringKey, AnyObject>> =
            NSDictionary::from_slices(
                &[unsafe { NSFontAttributeName }, unsafe {
                    NSForegroundColorAttributeName
                }],
                &[base_font.as_ref(), adaptive([255, 255, 255]).as_ref()],
            );
        let drawn: NSSize = unsafe { msg_send![&*ns_text, sizeWithAttributes: &*base_attrs] };
        let cell_width = 8.4;
        let height = 21.0;
        let scale = ((cell_width * 0.96) / drawn.width.max(1.0))
            .min((height * 0.96) / drawn.height.max(1.0))
            .clamp(0.25, 1.0);
        let scaled_font = NSFont::fontWithDescriptor_size(
            &base_font.fontDescriptor(),
            (base_font.pointSize() * scale).max(4.0),
        )
        .unwrap_or_else(|| base_font.clone());
        let scaled_attrs: Retained<NSDictionary<NSAttributedStringKey, AnyObject>> =
            NSDictionary::from_slices(
                &[unsafe { NSFontAttributeName }, unsafe {
                    NSForegroundColorAttributeName
                }],
                &[scaled_font.as_ref(), adaptive([255, 255, 255]).as_ref()],
            );
        let scaled_px: NSSize = unsafe { msg_send![&*ns_text, sizeWithAttributes: &*scaled_attrs] };
        let origin = NSPoint::new(
            10.0 + (cell_width - scaled_px.width).max(0.0) * 0.5,
            10.0 + (height - scaled_px.height).max(0.0) * 0.5,
        );
        NSBezierPath::clipRect(NSRect::new(
            NSPoint::new(10.0, 10.0),
            NSSize::new(cell_width, height),
        ));
        unsafe {
            let _: () = msg_send![&*ns_text, drawAtPoint: origin, withAttributes: &**scaled_attrs];
        }
        context.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        let data = unsafe {
            std::slice::from_raw_parts(bitmap.bitmapData(), bitmap.bytesPerRow() as usize * 48)
        };
        let lit = data.chunks_exact(4).filter(|px| px[0] > 20).count();
        assert!(lit > 0, "expected visible ink for scaled oversized glyph");
    });
}
