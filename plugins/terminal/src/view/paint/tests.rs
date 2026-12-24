use alacritty_terminal::vte::ansi::NamedColor;

use super::*;
use crate::view::protocol::{Cursor, Shape};

fn backgrounds(
    frame: &Frame,
    theme: Theme,
    coalesce: bool,
) -> impl Iterator<Item = BackgroundRun> + '_ {
    super::backgrounds(frame, theme, coalesce, Rows::all())
}

fn frame(rows: u16, columns: u16) -> Frame {
    Frame {
        mount: 1,
        sequence: 1,
        generation: 1,
        rows,
        columns,
        offset: 0,
        mode: 0,
        cells: (0..rows)
            .flat_map(|line| {
                (0..columns).map(move |column| Cell {
                    line: i32::from(line),
                    column,
                    text: "x".into(),
                    flags: 0,
                    foreground: Ink::Named(NamedColor::Foreground as u16),
                    background: Ink::Named(NamedColor::Background as u16),
                    underline: None,
                })
            })
            .collect(),
        links: Vec::new(),
        images: Vec::new(),
        cursor: Cursor {
            line: 0,
            column: 0,
            shape: Shape::Hidden,
        },
        selection: None,
        overrides: vec![None; alacritty_terminal::term::color::COUNT],
    }
}

#[test]
fn only_semantic_default_backgrounds_take_the_window_tint_opacity() {
    let mut frame = frame(1, 4);
    let theme = Theme::new(false);
    let osc_background = [10, 20, 30];
    frame.overrides[NamedColor::Background as usize] = Some(osc_background);
    frame.cells[1].background = Ink::Rgb(osc_background);
    frame.cells[2].foreground = Ink::Named(NamedColor::Background as u16);
    frame.cells[2].flags = Flags::INVERSE.bits();
    frame.selection = Some(Selection {
        start: (0, 3),
        end: (0, 3),
        block: false,
    });

    let runs: Vec<_> = backgrounds(&frame, theme, true)
        .map(|run| (run.column, run.end, run.rgb, run.default_background))
        .collect();
    assert_eq!(
        runs,
        [
            (0, 1, osc_background, true),
            (1, 3, osc_background, false),
            (3, 4, osc_background, true),
            (3, 4, theme.selection, false),
        ],
    );
}

/// Independent copy of the old two-fill-per-selected-cell semantics. Do not use
/// the new selection/ink helpers here: this is the regression oracle.
fn original(frame: &Frame, theme: Theme) -> Vec<BackgroundRun> {
    let resolve = |ink| match ink {
        Ink::Rgb(rgb) => rgb,
        Ink::Indexed(index) => theme.color(usize::from(index), &frame.overrides),
        Ink::Named(index) => theme.color(usize::from(index), &frame.overrides),
    };
    let mut runs = Vec::new();
    for cell in &frame.cells {
        let flags = Flags::from_bits_retain(cell.flags);
        let mut background = resolve(cell.background);
        if flags.contains(Flags::INVERSE) {
            background = resolve(cell.foreground);
        }
        let run = BackgroundRun {
            line: cell.line,
            column: cell.column,
            end: u32::from(cell.column)
                + if flags.contains(Flags::WIDE_CHAR) {
                    2
                } else {
                    1
                },
            rgb: background,
            default_background: !flags.contains(Flags::INVERSE)
                && matches!(cell.background, Ink::Named(n) if n == NamedColor::Background as u16),
        };
        runs.push(run);
        let position = (cell.line, usize::from(cell.column));
        let selected = frame.selection.as_ref().is_some_and(|selection| {
            if selection.block {
                (selection.start.0.min(selection.end.0)..=selection.start.0.max(selection.end.0))
                    .contains(&position.0)
                    && (selection.start.1.min(selection.end.1)
                        ..=selection.start.1.max(selection.end.1))
                        .contains(&position.1)
            } else {
                position >= selection.start && position <= selection.end
            }
        });
        if selected {
            runs.push(BackgroundRun {
                rgb: theme.selection,
                default_background: false,
                ..run
            });
        }
    }
    runs
}

#[test]
fn fixed_frame_reduces_background_and_useless_decoration_calls() {
    let frame = frame(24, 80);
    let theme = Theme::new(false);
    let old = original(&frame, theme);
    let runs: Vec<_> = backgrounds(&frame, theme, true).collect();
    // Red-capable budget: the original painter emits 1,920 rectangles/fills and
    // another 1,920 decoration fills despite this frame having no decorations.
    assert_eq!(old.len(), 1920);
    assert_eq!(runs.len(), 24);
    assert_eq!(
        frame
            .cells
            .iter()
            .filter(|cell| decorated(Flags::from_bits_retain(cell.flags)))
            .count(),
        0
    );
    let mut colors = Reuse::default();
    let mut color_builds = 0;
    for run in runs {
        colors.get_or_insert_with(run.rgb, || {
            color_builds += 1;
        });
    }
    assert_eq!(color_builds, 1);
    let mut attributes = Reuse::default();
    let mut attribute_builds = 0;
    for cell in &frame.cells {
        attributes.get_or_insert_with(resolve(foreground(cell), theme, &frame), || {
            attribute_builds += 1;
        });
    }
    assert_eq!(attribute_builds, 1);
    eprintln!(
        "synthetic 24x80: cell-background fill/setFill 1920 -> 24; decoration setFill 1920 -> 0; background color factories 1920 -> {color_builds}; glyph dictionaries 1920 -> {attribute_builds}"
    );
}

#[test]
fn decorations_and_inverse_foreground_keep_original_ink() {
    let mut frame = frame(1, 1);
    let cell = &mut frame.cells[0];
    assert_eq!(foreground(cell), cell.foreground);
    cell.flags = Flags::INVERSE.bits();
    assert_eq!(foreground(cell), cell.background);
    for flag in [
        Flags::UNDERLINE,
        Flags::DOUBLE_UNDERLINE,
        Flags::UNDERCURL,
        Flags::DOTTED_UNDERLINE,
        Flags::DASHED_UNDERLINE,
        Flags::STRIKEOUT,
    ] {
        assert!(decorated(flag));
    }
    assert!(!decorated(Flags::INVERSE | Flags::WIDE_CHAR));
}

#[test]
fn selected_wide_cell_spacer_and_right_edge_keep_overpaint_order() {
    let mut frame = frame(1, 4);
    frame.cells[0].flags = Flags::WIDE_CHAR.bits();
    frame.cells[0].text = "界\u{301}".into();
    frame.cells[1].flags = Flags::WIDE_CHAR_SPACER.bits();
    frame.cells[1].text.clear();
    frame.cells[3].flags = Flags::WIDE_CHAR.bits();
    frame.selection = Some(Selection {
        start: (0, 0),
        end: (0, 0),
        block: false,
    });
    let theme = Theme::new(false);
    let runs: Vec<_> = backgrounds(&frame, theme, true).collect();
    assert_eq!(
        runs,
        vec![
            BackgroundRun {
                line: 0,
                column: 0,
                end: 2,
                rgb: theme.background,
                default_background: true,
            },
            BackgroundRun {
                line: 0,
                column: 0,
                end: 2,
                rgb: theme.selection,
                default_background: false,
            },
            BackgroundRun {
                line: 0,
                column: 1,
                end: 5,
                rgb: theme.background,
                default_background: true,
            },
        ]
    );
    // The spacer must still overpaint the second column of the selected wide
    // cell. Right-edge overflow is intentionally left for the existing grid clip.
    assert_eq!(coverage(&runs, 0.0, 1.5), Some(theme.background));
    assert_eq!(coverage(&runs, 0.0, 0.5), Some(theme.selection));
}

/// Logical opaque coverage in cell coordinates, not AppKit antialiasing.
fn coverage(runs: &[BackgroundRun], row: f64, column: f64) -> Option<[u8; 3]> {
    runs.iter()
        .rev()
        .find(|run| {
            row >= f64::from(run.line)
                && row < f64::from(run.line) + 1.0
                && column >= f64::from(run.column)
                && column < f64::from(run.end)
        })
        .map(|run| run.rgb)
}

#[test]
fn varied_frames_match_original_coverage_at_dirty_edges_and_backing_scales() {
    // 40 generated frames × 2 themes × 3 selection modes. Includes hidden,
    // inverse, wide/spacer and leading-spacer cells; no user terminal content.
    let mut random = 0x3141_5926_u32;
    for case in 0..40 {
        let mut frame = frame(3, 8);
        frame.offset = if case % 2 == 0 { 0 } else { 17 };
        for cell in &mut frame.cells {
            cell.line -= frame.offset as i32;
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let rgb = [random as u8, (random >> 8) as u8, (random >> 16) as u8];
            cell.background = match random % 3 {
                0 => Ink::Rgb(rgb),
                1 => Ink::Indexed((random >> 24) as u8),
                _ => Ink::Named(NamedColor::Background as u16),
            };
            cell.foreground = Ink::Rgb(rgb.map(|value| value ^ 0xff));
            cell.flags = match random % 7 {
                0 => Flags::INVERSE,
                1 => Flags::WIDE_CHAR,
                2 => Flags::WIDE_CHAR_SPACER,
                3 => Flags::HIDDEN,
                4 => Flags::INVERSE | Flags::WIDE_CHAR,
                5 => Flags::LEADING_WIDE_CHAR_SPACER,
                _ => Flags::empty(),
            }
            .bits();
        }
        frame.overrides[NamedColor::Background as usize] = Some([1, 2, 3]);
        for dark in [false, true] {
            let theme = Theme::new(dark);
            for selection in [
                None,
                Some(Selection {
                    start: (1 - frame.offset as i32, 2),
                    end: (2 - frame.offset as i32, 5),
                    block: false,
                }),
                Some(Selection {
                    start: (2 - frame.offset as i32, 5),
                    end: (-1 - frame.offset as i32, 2),
                    block: true,
                }),
            ] {
                frame.selection = selection;
                let old = original(&frame, theme);
                let new: Vec<_> = backgrounds(&frame, theme, true).collect();
                assert!(new.len() <= old.len());
                assert_eq!(backgrounds(&frame, theme, false).collect::<Vec<_>>(), old);
                for scale in [1.0, 1.25, 2.0] {
                    // Dyadic, fractional font metrics and content inset; model
                    // an arbitrary dirty clip touching a cell boundary too.
                    let (width, height, inset) = (7.25 * scale, 15.5 * scale, 12.0 * scale);
                    for dirty in [
                        (inset, inset, 8.0 * width, 3.0 * height),
                        (
                            inset + width,
                            inset + height / 2.0,
                            2.5 * width,
                            1.5 * height,
                        ),
                    ] {
                        for y in 0..12 {
                            for x in 0..32 {
                                let px = inset + f64::from(x) * width / 4.0;
                                let py = inset + f64::from(y) * height / 4.0;
                                if px < dirty.0
                                    || px >= dirty.0 + dirty.2
                                    || py < dirty.1
                                    || py >= dirty.1 + dirty.3
                                {
                                    continue;
                                }
                                let row = (py - inset) / height - frame.offset as f64;
                                let column = (px - inset) / width;
                                assert_eq!(
                                    coverage(&old, row, column),
                                    coverage(&new, row, column),
                                    "case={case}, dark={dark}, scale={scale}, point=({px},{py})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn empty_checkerboard_and_palette_aliases_are_bounded() {
    assert_eq!(
        backgrounds(&frame(0, 0), Theme::new(false), true).count(),
        0
    );
    let mut frame = frame(24, 80);
    for cell in &mut frame.cells {
        cell.background = Ink::Rgb(if cell.column % 2 == 0 {
            [1, 2, 3]
        } else {
            [4, 5, 6]
        });
    }
    assert_eq!(backgrounds(&frame, Theme::new(false), true).count(), 1920);
    // Compare final RGB rather than enum discriminants/indices.
    frame.cells[0].background = Ink::Indexed(0);
    frame.overrides[0] = Some([4, 5, 6]);
    assert_eq!(backgrounds(&frame, Theme::new(false), true).count(), 1919);
}

#[test]
fn theme_and_osc_updates_resolve_again_each_draw() {
    let mut frame = frame(1, 1);
    let light = backgrounds(&frame, Theme::new(false), true)
        .next()
        .unwrap()
        .rgb;
    let dark = backgrounds(&frame, Theme::new(true), true)
        .next()
        .unwrap()
        .rgb;
    assert_ne!(light, dark);
    frame.overrides[NamedColor::Background as usize] = Some([4, 5, 6]);
    for dark in [false, true] {
        assert_eq!(
            backgrounds(&frame, Theme::new(dark), true)
                .next()
                .unwrap()
                .rgb,
            [4, 5, 6]
        );
    }
    frame.overrides[NamedColor::Background as usize] = None;
    assert_eq!(
        backgrounds(&frame, Theme::new(false), true)
            .next()
            .unwrap()
            .rgb,
        light
    );
}

#[test]
fn fractional_or_nonfinite_backing_geometry_disables_merging() {
    assert!(aligned(12.0, 24.0, 15.0, 31.0));
    for geometry in [
        (12.25, 24.0, 15.0, 31.0),
        (12.0, 24.5, 15.0, 31.0),
        (12.0, 24.0, 15.5, 31.0),
        (12.0, 24.0, 15.0, 31.5),
        (f64::NAN, 0.0, 1.0, 1.0),
        (0.0, 0.0, f64::INFINITY, 1.0),
    ] {
        assert!(!aligned(geometry.0, geometry.1, geometry.2, geometry.3));
    }
}

#[test]
fn empty_glyph_fast_path_preserves_font_dependent_spaces_and_other_text() {
    assert!(!glyph(""));
    for text in [
        " ",
        " \u{301}",
        "\u{301}",
        "e\u{301}",
        "界",
        "😀",
        "👩\u{200d}💻",
        "\u{a0}",
        "\u{2003}",
        "\t",
        "  ",
        "x",
    ] {
        assert!(glyph(text), "must still shape {text:?}");
    }
    // Blank glyph decisions never suppress a decoration. These are separate
    // operations in the native painter, including custom underline ink.
    for flag in [
        Flags::UNDERLINE,
        Flags::DOUBLE_UNDERLINE,
        Flags::UNDERCURL,
        Flags::DOTTED_UNDERLINE,
        Flags::DASHED_UNDERLINE,
        Flags::STRIKEOUT,
    ] {
        assert!(!glyph(""));
        assert!(glyph(" "), "a custom font can give a space visible ink");
        assert!(decorated(flag));
    }
}

#[test]
fn blank_cells_keep_selected_inverse_wide_and_spacer_backgrounds() {
    let mut frame = frame(2, 8);
    frame.selection = Some(Selection {
        start: (0, 1),
        end: (1, 4),
        block: false,
    });
    for (index, cell) in frame.cells.iter_mut().enumerate() {
        cell.text = if index % 2 == 0 { "" } else { " " }.into();
        cell.flags = [
            Flags::INVERSE,
            Flags::WIDE_CHAR,
            Flags::WIDE_CHAR_SPACER,
            Flags::LEADING_WIDE_CHAR_SPACER,
            Flags::HIDDEN,
            Flags::UNDERLINE,
            Flags::STRIKEOUT,
            Flags::empty(),
        ][index % 8]
            .bits();
    }
    assert_eq!(
        frame.cells.iter().filter(|cell| glyph(&cell.text)).count(),
        frame.cells.len() / 2
    );
    for dark in [false, true] {
        let theme = Theme::new(dark);
        assert_eq!(
            backgrounds(&frame, theme, false).collect::<Vec<_>>(),
            original(&frame, theme)
        );
    }
}

#[test]
fn dirty_rows_keep_fractional_edges_decorations_and_scrollback() {
    for scale in [1.0, 1.25, 2.0] {
        for height in [1.0, 1.25, 15.5, 31.0] {
            let (origin, height) = (12.25 * scale, height * scale);
            for offset in [0, 17, 10_000] {
                for dirty_start in [-2.0, 0.0, 0.25, 1.0, 2.75, 7.0] {
                    for dirty_height in [0.0, 0.25, 1.0, 3.5] {
                        let y = origin + dirty_start * height;
                        let end = y + dirty_height * height;
                        let rows = Rows::new(y, end - y, origin, height);
                        for row in 0..12 {
                            let top = origin + f64::from(row) * height;
                            // Glyphs are clipped to their row. Decorations may
                            // reach one point upward with a 1pt-high cell.
                            if top - 1.0 <= end && top + height + 1.0 >= y {
                                assert!(
                                    rows.contains(row - offset as i32, offset),
                                    "scale={scale} height={height} row={row} dirty=({y},{end})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    let rows = Rows::new(12.25 + 10.0 * 15.5, 15.5, 12.25, 15.5);
    assert!(!rows.contains(0, 0));
    assert!(rows.contains(10, 0));
    assert!(!rows.contains(20, 0));
}

#[test]
fn dirty_rows_invalid_geometry_falls_back_to_complete_scan() {
    for (y, height, origin, cell_height) in [
        (f64::NAN, 1.0, 12.0, 15.0),
        (0.0, f64::INFINITY, 12.0, 15.0),
        (0.0, 1.0, f64::NAN, 15.0),
        (0.0, -1.0, 12.0, 15.0),
        (0.0, 1.0, 12.0, 0.0),
        (0.0, 1.0, 12.0, 0.5),
        (f64::MAX, f64::MAX, 0.0, 1.0),
    ] {
        let rows = Rows::new(y, height, origin, cell_height);
        assert!(rows.contains(-500, 0));
        assert!(rows.contains(500, 1000));
    }
}

#[test]
fn dirty_background_plan_matches_full_scan_inside_region() {
    let mut frame = frame(24, 8);
    frame.offset = 17;
    for (index, cell) in frame.cells.iter_mut().enumerate() {
        cell.line -= 17;
        cell.background = Ink::Rgb([index as u8, 42, 17]);
        if index % 5 == 0 {
            cell.flags = Flags::WIDE_CHAR.bits();
        }
    }
    frame.selection = Some(Selection {
        start: (-10, 1),
        end: (0, 4),
        block: true,
    });
    for dark in [false, true] {
        let theme = Theme::new(dark);
        let full = original(&frame, theme);
        for height in [1.0, 15.5, 31.0] {
            for start in [0.0, 3.25, 10.0, 22.75] {
                let rows = Rows::new(12.25 + start * height, 1.5 * height, 12.25, height);
                for coalesce in [false, true] {
                    let partial: Vec<_> =
                        super::backgrounds(&frame, theme, coalesce, rows).collect();
                    assert!(partial.len() < full.len());
                    for y in 0..6 {
                        let row = start + f64::from(y) / 4.0 - frame.offset as f64;
                        for x in 0..32 {
                            let column = f64::from(x) / 4.0;
                            assert_eq!(
                                coverage(&full, row, column),
                                coverage(&partial, row, column)
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn full_invalidation_is_stateless_across_skipped_frames_and_non_row_changes() {
    let mut latest = frame(24, 8);
    // Model latest-only delivery: no plan for sequences 2..8 is ever painted.
    // None of the new culling decisions depends on that missing history.
    for sequence in [1, 9, 9, 15] {
        latest.sequence = sequence;
        latest.generation += 1;
        latest.offset += 17;
        latest.cursor.line -= 1;
        latest.cursor.shape = Shape::Block;
        latest.selection = Some(Selection {
            start: (-100, 0),
            end: (100, 3),
            block: true,
        });
        latest.overrides[NamedColor::Background as usize] = Some([sequence as u8, 20, 30]);
        for (index, cell) in latest.cells.iter_mut().enumerate() {
            cell.line = (index / 8) as i32 - latest.offset as i32;
        }
        for dark in [false, true] {
            for height in [1.0, 15.5, 31.0] {
                // The real host continues to request full display on adoption,
                // show, font, backing and theme changes (also on local IME).
                let rows = Rows::new(0.0, 12.25 + 24.0 * height, 12.25, height);
                assert_eq!(
                    super::backgrounds(&latest, Theme::new(dark), false, rows).collect::<Vec<_>>(),
                    original(&latest, Theme::new(dark))
                );
            }
        }
    }
}

#[test]
fn damage_reports_only_changed_rows() {
    let base = frame(4, 3);
    let mut next = base.clone();
    next.sequence = 2;
    // One glyph on row 2, one background on row 3: the cursor stays put.
    let index = next
        .cells
        .iter()
        .position(|cell| cell.line == 2 && cell.column == 1)
        .expect("row 2 cell");
    next.cells[index].text = "y".into();
    let index = next
        .cells
        .iter()
        .position(|cell| cell.line == 3 && cell.column == 0)
        .expect("row 3 cell");
    next.cells[index].background = Ink::Rgb([1, 2, 3]);
    assert_eq!(damage(&base, &next), Damage::Rows([2, 3]));
    // An idle repeat is not damage: callers skip the invalidation entirely.
    assert_eq!(damage(&base, &base), Damage::None);
}

#[test]
fn damage_covers_the_old_and_new_cursor_rows() {
    let base = frame(4, 3);
    let mut next = base.clone();
    next.cursor = Cursor {
        line: 3,
        column: 1,
        shape: Shape::Block,
    };
    assert_eq!(damage(&base, &next), Damage::Rows([0, 3]));
}

#[test]
fn damage_falls_back_to_everything_when_geometry_moves() {
    let base = frame(4, 3);
    let mut scrolled = base.clone();
    scrolled.offset = 1;
    assert_eq!(damage(&base, &scrolled), Damage::All);
    let mut resized = base.clone();
    resized.columns = 4;
    assert_eq!(damage(&base, &resized), Damage::All);
    let mut selected = base.clone();
    selected.selection = Some(crate::view::protocol::Selection {
        start: (0, 0),
        end: (1, 1),
        block: false,
    });
    assert_eq!(damage(&base, &selected), Damage::All);
    let mut reordered = base.clone();
    reordered.cells.reverse();
    assert_eq!(damage(&base, &reordered), Damage::All);
}
