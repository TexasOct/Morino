//! Platform-agnostic geometric synthesis for terminal Powerline, shade, block,
//! and box-drawing glyphs.
//!
//! Font-rendered copies of these characters are tied to the face's natural
//! ascent + descent and break whenever `line_height` exceeds `1.0×` or a
//! fallback font supplies the glyph. Synthesizing them directly in the cell
//! rectangle guarantees seamless edges across arbitrary line heights and DPRs.

/// Cell bounds in logical points, with `y` increasing downward.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl CellRect {
    #[inline]
    pub fn width(self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }

    #[inline]
    pub fn height(self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }
}

/// Subpixel overlap on flat Powerline edges that touch a same-colored neighbor
/// background, preventing anti-aliasing hairlines between cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeamBleed {
    pub left: bool,
    pub right: bool,
}

/// Metrics controlling pixel snapping and box-drawing stroke weights.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphMetrics {
    pub font_size: f32,
    pub dpr: f32,
}

/// One vector path command in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathCmd {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    Close,
}

/// A single geometric primitive to paint in the glyph's resolved foreground ink.
#[derive(Clone, Debug, PartialEq)]
pub enum DrawOp {
    FillRect(f32, f32, f32, f32),
    FillPath(Vec<PathCmd>),
    StrokePath {
        cmds: Vec<PathCmd>,
        width: f32,
        round_cap: bool,
    },
}

/// Cubic Bézier constant approximating a quarter-circle arc (`4*(sqrt(2)-1)/3`).
const KAPPA: f32 = 0.552_284_8;

#[inline]
fn dpr_or_one(dpr: f32) -> f32 {
    if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    }
}

#[inline]
fn snap(value: f32, dpr: f32) -> f32 {
    let scale = dpr_or_one(dpr);
    (value * scale).round() / scale
}

#[inline]
fn snap_min(value: f32, dpr: f32) -> f32 {
    let scale = dpr_or_one(dpr);
    (value * scale).round().max(1.0) / scale
}

#[inline]
fn bleed_px(dpr: f32) -> f32 {
    0.5 / dpr_or_one(dpr)
}

#[inline]
fn push_rect(out: &mut Vec<DrawOp>, x0: f32, y0: f32, x1: f32, y1: f32) {
    let w = x1 - x0;
    let h = y1 - y0;
    if w > 0.0 && h > 0.0 {
        out.push(DrawOp::FillRect(x0, y0, w, h));
    }
}

/// Whether `c` is synthesized geometrically instead of shaped from a font.
pub fn is_geometric(c: char) -> bool {
    matches!(
        c as u32,
        0x2500..=0x259F | 0xE0B0..=0xE0BF | 0xE0D6..=0xE0D7
    )
}

/// Appends the vector primitives representing `c` inside `rect`.
/// Returns `false` when `c` is not a geometric glyph or `rect` is degenerate.
pub fn emit_glyph(
    c: char,
    rect: CellRect,
    metrics: GlyphMetrics,
    bleed: SeamBleed,
    out: &mut Vec<DrawOp>,
) -> bool {
    if !is_geometric(c) {
        return false;
    }
    if !(rect.x0.is_finite() && rect.y0.is_finite() && rect.x1.is_finite() && rect.y1.is_finite())
        || rect.width() <= 0.0
        || rect.height() <= 0.0
    {
        return false;
    }
    match c as u32 {
        0xE0B0..=0xE0BF | 0xE0D6..=0xE0D7 => emit_powerline(c as u32, rect, metrics, bleed, out),
        0x2580..=0x259F => emit_block(c as u32, rect, metrics, out),
        0x2500..=0x257F => emit_box_drawing(c as u32, rect, metrics, out),
        _ => return false,
    }
    true
}

fn emit_powerline(
    code: u32,
    rect: CellRect,
    metrics: GlyphMetrics,
    bleed: SeamBleed,
    out: &mut Vec<DrawOp>,
) {
    let CellRect { x0, y0, x1, y1 } = rect;
    let w = x1 - x0;
    let h = y1 - y0;
    let ry = h * 0.5;
    let ym = y0 + ry;
    let dpr = dpr_or_one(metrics.dpr);
    let b = bleed_px(dpr);
    let lb = if bleed.left { b } else { 0.0 };
    let rb = if bleed.right { b } else { 0.0 };
    let bl = x0 - lb;
    let br = x1 + rb;
    let light = snap_min((metrics.font_size / 14.0).max(1.0), dpr);

    match code {
        // U+E0B0  solid right triangle
        0xE0B0 => out.push(DrawOp::FillPath(vec![
            PathCmd::MoveTo(bl, y0),
            PathCmd::LineTo(x1, ym),
            PathCmd::LineTo(bl, y1),
            PathCmd::Close,
        ])),
        // U+E0B1  thin right chevron
        0xE0B1 => out.push(DrawOp::StrokePath {
            cmds: vec![
                PathCmd::MoveTo(x0, y0),
                PathCmd::LineTo(x1, ym),
                PathCmd::LineTo(x0, y1),
            ],
            width: light,
            round_cap: true,
        }),
        // U+E0B2  solid left triangle
        0xE0B2 => out.push(DrawOp::FillPath(vec![
            PathCmd::MoveTo(br, y0),
            PathCmd::LineTo(x0, ym),
            PathCmd::LineTo(br, y1),
            PathCmd::Close,
        ])),
        // U+E0B3  thin left chevron
        0xE0B3 => out.push(DrawOp::StrokePath {
            cmds: vec![
                PathCmd::MoveTo(x1, y0),
                PathCmd::LineTo(x0, ym),
                PathCmd::LineTo(x1, y1),
            ],
            width: light,
            round_cap: true,
        }),
        // U+E0B4  solid right half-pill cap
        0xE0B4 => {
            let mut cmds = Vec::with_capacity(6);
            cmds.push(PathCmd::MoveTo(bl, y0));
            if lb > 0.0 {
                cmds.push(PathCmd::LineTo(x0, y0));
            }
            cmds.push(PathCmd::CubicTo(
                x0 + w * KAPPA,
                y0,
                x1,
                ym - ry * KAPPA,
                x1,
                ym,
            ));
            cmds.push(PathCmd::CubicTo(
                x1,
                ym + ry * KAPPA,
                x0 + w * KAPPA,
                y1,
                x0,
                y1,
            ));
            if lb > 0.0 {
                cmds.push(PathCmd::LineTo(bl, y1));
            }
            cmds.push(PathCmd::Close);
            out.push(DrawOp::FillPath(cmds));
        }
        // U+E0B5  thin right curved separator
        0xE0B5 => out.push(DrawOp::StrokePath {
            cmds: vec![
                PathCmd::MoveTo(x0, y0),
                PathCmd::CubicTo(x0 + w * KAPPA, y0, x1, ym - ry * KAPPA, x1, ym),
                PathCmd::CubicTo(x1, ym + ry * KAPPA, x0 + w * KAPPA, y1, x0, y1),
            ],
            width: light,
            round_cap: true,
        }),
        // U+E0B6  solid left half-pill cap
        0xE0B6 => {
            let mut cmds = Vec::with_capacity(6);
            cmds.push(PathCmd::MoveTo(br, y0));
            if rb > 0.0 {
                cmds.push(PathCmd::LineTo(x1, y0));
            }
            cmds.push(PathCmd::CubicTo(
                x1 - w * KAPPA,
                y0,
                x0,
                ym - ry * KAPPA,
                x0,
                ym,
            ));
            cmds.push(PathCmd::CubicTo(
                x0,
                ym + ry * KAPPA,
                x1 - w * KAPPA,
                y1,
                x1,
                y1,
            ));
            if rb > 0.0 {
                cmds.push(PathCmd::LineTo(br, y1));
            }
            cmds.push(PathCmd::Close);
            out.push(DrawOp::FillPath(cmds));
        }
        // U+E0B7  thin left curved separator
        0xE0B7 => out.push(DrawOp::StrokePath {
            cmds: vec![
                PathCmd::MoveTo(x1, y0),
                PathCmd::CubicTo(x1 - w * KAPPA, y0, x0, ym - ry * KAPPA, x0, ym),
                PathCmd::CubicTo(x0, ym + ry * KAPPA, x1 - w * KAPPA, y1, x1, y1),
            ],
            width: light,
            round_cap: true,
        }),
        // U+E0B8  solid lower-left wedge
        0xE0B8 => out.push(DrawOp::FillPath(vec![
            PathCmd::MoveTo(bl, y0),
            PathCmd::LineTo(x1, y1),
            PathCmd::LineTo(bl, y1),
            PathCmd::Close,
        ])),
        // U+E0B9  / U+E0BF  thin backslash diagonal
        0xE0B9 | 0xE0BF => out.push(DrawOp::StrokePath {
            cmds: vec![PathCmd::MoveTo(x0, y0), PathCmd::LineTo(x1, y1)],
            width: light,
            round_cap: false,
        }),
        // U+E0BA  solid lower-right wedge
        0xE0BA => out.push(DrawOp::FillPath(vec![
            PathCmd::MoveTo(br, y0),
            PathCmd::LineTo(br, y1),
            PathCmd::LineTo(x0, y1),
            PathCmd::Close,
        ])),
        // U+E0BB  / U+E0BD  thin slash diagonal
        0xE0BB | 0xE0BD => out.push(DrawOp::StrokePath {
            cmds: vec![PathCmd::MoveTo(x0, y1), PathCmd::LineTo(x1, y0)],
            width: light,
            round_cap: false,
        }),
        // U+E0BC  solid upper-left wedge
        0xE0BC => out.push(DrawOp::FillPath(vec![
            PathCmd::MoveTo(bl, y0),
            PathCmd::LineTo(x1, y0),
            PathCmd::LineTo(bl, y1),
            PathCmd::Close,
        ])),
        // U+E0BE  solid upper-right wedge
        0xE0BE => out.push(DrawOp::FillPath(vec![
            PathCmd::MoveTo(x0, y0),
            PathCmd::LineTo(br, y0),
            PathCmd::LineTo(br, y1),
            PathCmd::Close,
        ])),
        // U+E0D6  right hard divider inverse (flat left edge, concave right cutout)
        0xE0D6 => out.push(DrawOp::FillPath(vec![
            PathCmd::MoveTo(bl, y0),
            PathCmd::LineTo(x1, y0),
            PathCmd::LineTo(x0, ym),
            PathCmd::LineTo(x1, y1),
            PathCmd::LineTo(bl, y1),
            PathCmd::Close,
        ])),
        // U+E0D7  left hard divider inverse (flat right edge, concave left cutout)
        0xE0D7 => out.push(DrawOp::FillPath(vec![
            PathCmd::MoveTo(x0, y0),
            PathCmd::LineTo(br, y0),
            PathCmd::LineTo(br, y1),
            PathCmd::LineTo(x0, y1),
            PathCmd::LineTo(x1, ym),
            PathCmd::Close,
        ])),
        _ => {}
    }
}

fn emit_block(code: u32, rect: CellRect, metrics: GlyphMetrics, out: &mut Vec<DrawOp>) {
    let CellRect { x0, y0, x1, y1 } = rect;
    let w = x1 - x0;
    let h = y1 - y0;
    let dpr = dpr_or_one(metrics.dpr);
    let sx = |f: f32| snap(x0 + w * f, dpr);
    let sy = |f: f32| snap(y0 + h * f, dpr);
    let xm = sx(0.5);
    let ym = sy(0.5);

    match code {
        // U+2580 ▀ upper half
        0x2580 => push_rect(out, x0, y0, x1, ym),
        // U+2581..=U+2588 ▁..█ lower 1/8 .. 8/8
        0x2581..=0x2587 => {
            let frac = (code - 0x2580) as f32 / 8.0;
            push_rect(out, x0, sy(1.0 - frac), x1, y1);
        }
        0x2588 => push_rect(out, x0, y0, x1, y1),
        // U+2589..=U+258F ▉..▏ left 7/8 .. 1/8
        0x2589..=0x258F => {
            let frac = (0x2590 - code) as f32 / 8.0;
            push_rect(out, x0, y0, sx(frac), y1);
        }
        // U+2590 ▐ right half
        0x2590 => push_rect(out, xm, y0, x1, y1),
        // U+2591 ░, U+2592 ▒, U+2593 ▓ shades
        0x2591 => emit_shade(rect, dpr, Shade::Light, out),
        0x2592 => emit_shade(rect, dpr, Shade::Medium, out),
        0x2593 => emit_shade(rect, dpr, Shade::Dark, out),
        // U+2594 ▔ upper 1/8
        0x2594 => push_rect(out, x0, y0, x1, sy(1.0 / 8.0)),
        // U+2595 ▕ right 1/8
        0x2595 => push_rect(out, sx(7.0 / 8.0), y0, x1, y1),
        // Quadrants: bits (UL=1, UR=2, LL=4, LR=8)
        0x2596..=0x259F => {
            let mask = match code {
                0x2596 => 0b0100, // ▖ LL
                0x2597 => 0b1000, // ▗ LR
                0x2598 => 0b0001, // ▘ UL
                0x2599 => 0b1101, // ▙ UL+LL+LR
                0x259A => 0b1001, // ▚ UL+LR
                0x259B => 0b0111, // ▛ UL+UR+LL
                0x259C => 0b1011, // ▜ UL+UR+LR
                0x259D => 0b0010, // ▝ UR
                0x259E => 0b0110, // ▞ UR+LL
                0x259F => 0b1110, // ▟ UR+LL+LR
                _ => 0,
            };
            if mask & 0b0001 != 0 {
                push_rect(out, x0, y0, xm, ym);
            }
            if mask & 0b0010 != 0 {
                push_rect(out, xm, y0, x1, ym);
            }
            if mask & 0b0100 != 0 {
                push_rect(out, x0, ym, xm, y1);
            }
            if mask & 0b1000 != 0 {
                push_rect(out, xm, ym, x1, y1);
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy)]
enum Shade {
    Light,
    Medium,
    Dark,
}

fn emit_shade(rect: CellRect, dpr: f32, shade: Shade, out: &mut Vec<DrawOp>) {
    let CellRect { x0, y0, x1, y1 } = rect;
    let w = x1 - x0;
    let h = y1 - y0;
    // Keep stipple dots crisp at ~1pt on low-DPI screens and >=1 device pixel on HiDPI.
    let tile = 1.0_f32.max(1.0 / dpr);
    let nx = (((w / tile).round() as usize + 2) / 4).max(1) * 4;
    let ny = (((h / tile).round() as usize).max(4)) & !1;

    let tx = |i: usize| {
        if i == 0 {
            x0
        } else if i == nx {
            x1
        } else {
            snap(x0 + w * (i as f32) / (nx as f32), dpr)
        }
    };
    let ty = |j: usize| {
        if j == 0 {
            y0
        } else if j == ny {
            y1
        } else {
            snap(y0 + h * (j as f32) / (ny as f32), dpr)
        }
    };

    for j in 0..ny {
        let ry0 = ty(j);
        let ry1 = ty(j + 1);
        let phase = 2 * (j & 1);
        let mut start: Option<usize> = None;
        for i in 0..=nx {
            let filled = if i == nx {
                false
            } else {
                match shade {
                    Shade::Light => (i + phase) % 4 == 0,
                    Shade::Medium => (i + j) % 2 == 0,
                    Shade::Dark => (i + phase) % 4 != 2,
                }
            };
            match (start, filled) {
                (None, true) => start = Some(i),
                (Some(s), false) => {
                    push_rect(out, tx(s), ry0, tx(i), ry1);
                    start = None;
                }
                _ => {}
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Arm {
    None,
    Light,
    Heavy,
    Double,
}

fn arms_for(code: u32) -> Option<(Arm, Arm, Arm, Arm)> {
    use Arm::{Double as D, Heavy as H, Light as L, None as N};
    // (left, right, up, down)
    Some(match code {
        0x2500 => (L, L, N, N), // ─
        0x2501 => (H, H, N, N), // ━
        0x2502 => (N, N, L, L), // │
        0x2503 => (N, N, H, H), // ┃
        0x250C => (N, L, N, L), // ┌
        0x250D => (N, H, N, L), // ┍
        0x250E => (N, L, N, H), // ┎
        0x250F => (N, H, N, H), // ┏
        0x2510 => (L, N, N, L), // ┐
        0x2511 => (H, N, N, L), // ┑
        0x2512 => (L, N, N, H), // ┒
        0x2513 => (H, N, N, H), // ┓
        0x2514 => (N, L, L, N), // └
        0x2515 => (N, H, L, N), // ┕
        0x2516 => (N, L, H, N), // ┖
        0x2517 => (N, H, H, N), // ┗
        0x2518 => (L, N, L, N), // ┘
        0x2519 => (H, N, L, N), // ┙
        0x251A => (L, N, H, N), // ┚
        0x251B => (H, N, H, N), // ┛
        0x251C => (N, L, L, L), // ├
        0x251D => (N, H, L, L), // ┝
        0x251E => (N, L, H, L), // ┞
        0x251F => (N, L, L, H), // ┟
        0x2520 => (N, L, H, H), // ┠
        0x2521 => (N, H, H, L), // ┡
        0x2522 => (N, H, L, H), // ┢
        0x2523 => (N, H, H, H), // ┣
        0x2524 => (L, N, L, L), // ┤
        0x2525 => (H, N, L, L), // ┥
        0x2526 => (L, N, H, L), // ┦
        0x2527 => (L, N, L, H), // ┧
        0x2528 => (L, N, H, H), // ┨
        0x2529 => (H, N, H, L), // ┩
        0x252A => (H, N, L, H), // ┪
        0x252B => (H, N, H, H), // ┫
        0x252C => (L, L, N, L), // ┬
        0x252D => (H, L, N, L), // ┭
        0x252E => (L, H, N, L), // ┮
        0x252F => (H, H, N, L), // ┯
        0x2530 => (L, L, N, H), // ┰
        0x2531 => (H, L, N, H), // ┱
        0x2532 => (L, H, N, H), // ┲
        0x2533 => (H, H, N, H), // ┳
        0x2534 => (L, L, L, N), // ┴
        0x2535 => (H, L, L, N), // ┵
        0x2536 => (L, H, L, N), // ┶
        0x2537 => (H, H, L, N), // ┷
        0x2538 => (L, L, H, N), // ┸
        0x2539 => (H, L, H, N), // ┹
        0x253A => (L, H, H, N), // ┺
        0x253B => (H, H, H, N), // ┻
        0x253C => (L, L, L, L), // ┼
        0x253D => (H, L, L, L), // ┽
        0x253E => (L, H, L, L), // ┾
        0x253F => (H, H, L, L), // ┿
        0x2540 => (L, L, H, L), // ╀
        0x2541 => (L, L, L, H), // ╁
        0x2542 => (L, L, H, H), // ╂
        0x2543 => (H, L, H, L), // ╃
        0x2544 => (L, H, H, L), // ╄
        0x2545 => (H, L, L, H), // ╅
        0x2546 => (L, H, L, H), // ╆
        0x2547 => (H, H, H, L), // ╇
        0x2548 => (H, H, L, H), // ╈
        0x2549 => (H, L, H, H), // ╉
        0x254A => (L, H, H, H), // ╊
        0x254B => (H, H, H, H), // ╋
        0x2550 => (D, D, N, N), // ═
        0x2551 => (N, N, D, D), // ║
        0x2552 => (N, D, N, L), // ╒
        0x2553 => (N, L, N, D), // ╓
        0x2554 => (N, D, N, D), // ╔
        0x2555 => (D, N, N, L), // ╕
        0x2556 => (L, N, N, D), // ╖
        0x2557 => (D, N, N, D), // ╗
        0x2558 => (N, D, L, N), // ╘
        0x2559 => (N, L, D, N), // ╙
        0x255A => (N, D, D, N), // ╚
        0x255B => (D, N, L, N), // ╛
        0x255C => (L, N, D, N), // ╜
        0x255D => (D, N, D, N), // ╝
        0x255E => (N, D, L, L), // ╞
        0x255F => (N, L, D, D), // ╟
        0x2560 => (N, D, D, D), // ╠
        0x2561 => (D, N, L, L), // ╡
        0x2562 => (L, N, D, D), // ╢
        0x2563 => (D, N, D, D), // ╣
        0x2564 => (D, D, N, L), // ╤
        0x2565 => (L, L, N, D), // ╥
        0x2566 => (D, D, N, D), // ╦
        0x2567 => (D, D, L, N), // ╧
        0x2568 => (L, L, D, N), // ╨
        0x2569 => (D, D, D, N), // ╩
        0x256A => (D, D, L, L), // ╪
        0x256B => (L, L, D, D), // ╫
        0x256C => (D, D, D, D), // ╬
        0x2574 => (L, N, N, N), // ╴
        0x2575 => (N, N, L, N), // ╵
        0x2576 => (N, L, N, N), // ╶
        0x2577 => (N, N, N, L), // ╷
        0x2578 => (H, N, N, N), // ╸
        0x2579 => (N, N, H, N), // ╹
        0x257A => (N, H, N, N), // ╺
        0x257B => (N, N, N, H), // ╻
        0x257C => (L, H, N, N), // ╼
        0x257D => (N, N, L, H), // ╽
        0x257E => (H, L, N, N), // ╾
        0x257F => (N, N, H, L), // ╿
        _ => return None,
    })
}

fn emit_box_drawing(code: u32, rect: CellRect, metrics: GlyphMetrics, out: &mut Vec<DrawOp>) {
    let CellRect { x0, y0, x1, y1 } = rect;
    let w = x1 - x0;
    let h = y1 - y0;
    let dpr = dpr_or_one(metrics.dpr);
    let light = snap_min((metrics.font_size / 14.0).max(1.0), dpr);
    let heavy = light * 2.0;

    // Centered single/heavy axes snapped cleanly to the physical pixel grid.
    let cx_l = snap(x0 + (w - light) * 0.5, dpr);
    let cy_l = snap(y0 + (h - light) * 0.5, dpr);
    let cx_h = snap(x0 + (w - heavy) * 0.5, dpr);
    let cy_h = snap(y0 + (h - heavy) * 0.5, dpr);
    // Double-line outer coordinates: two `light` bars separated by a `light` gap.
    let dx0 = snap(x0 + (w - light * 3.0) * 0.5, dpr);
    let dx1 = dx0 + light * 2.0;
    let dy0 = snap(y0 + (h - light * 3.0) * 0.5, dpr);
    let dy1 = dy0 + light * 2.0;

    let mid_x = cx_l + light * 0.5;
    let mid_y = cy_l + light * 0.5;

    // Dashed lines
    match code {
        0x2504 | 0x2505 | 0x2508 | 0x2509 | 0x254C | 0x254D => {
            let (count, thick, y) = match code {
                0x2504 => (3, light, cy_l),
                0x2505 => (3, heavy, cy_h),
                0x2508 => (4, light, cy_l),
                0x2509 => (4, heavy, cy_h),
                0x254C => (2, light, cy_l),
                _ => (2, heavy, cy_h),
            };
            let step = w / (count as f32);
            let seg = step * 0.65;
            for i in 0..count {
                let sx = snap(x0 + step * (i as f32) + (step - seg) * 0.5, dpr);
                let ex = snap(sx + seg, dpr).min(x1);
                push_rect(out, sx, y, ex, y + thick);
            }
            return;
        }
        0x2506 | 0x2507 | 0x250A | 0x250B | 0x254E | 0x254F => {
            let (count, thick, x) = match code {
                0x2506 => (3, light, cx_l),
                0x2507 => (3, heavy, cx_h),
                0x250A => (4, light, cx_l),
                0x250B => (4, heavy, cx_h),
                0x254E => (2, light, cx_l),
                _ => (2, heavy, cx_h),
            };
            let step = h / (count as f32);
            let seg = step * 0.65;
            for i in 0..count {
                let sy = snap(y0 + step * (i as f32) + (step - seg) * 0.5, dpr);
                let ey = snap(sy + seg, dpr).min(y1);
                push_rect(out, x, sy, x + thick, ey);
            }
            return;
        }
        // Rounded corners: ╭ ╮ ╯ ╰
        0x256D..=0x2570 => {
            let r = w.min(h) * 0.48;
            let k = r * KAPPA;
            let cmds = match code {
                // ╭ bottom -> right
                0x256D => vec![
                    PathCmd::MoveTo(mid_x, y1),
                    PathCmd::LineTo(mid_x, mid_y + r),
                    PathCmd::CubicTo(mid_x, mid_y + r - k, mid_x + r - k, mid_y, mid_x + r, mid_y),
                    PathCmd::LineTo(x1, mid_y),
                ],
                // ╮ bottom -> left
                0x256E => vec![
                    PathCmd::MoveTo(mid_x, y1),
                    PathCmd::LineTo(mid_x, mid_y + r),
                    PathCmd::CubicTo(mid_x, mid_y + r - k, mid_x - r + k, mid_y, mid_x - r, mid_y),
                    PathCmd::LineTo(x0, mid_y),
                ],
                // ╯ top -> left
                0x256F => vec![
                    PathCmd::MoveTo(mid_x, y0),
                    PathCmd::LineTo(mid_x, mid_y - r),
                    PathCmd::CubicTo(mid_x, mid_y - r + k, mid_x - r + k, mid_y, mid_x - r, mid_y),
                    PathCmd::LineTo(x0, mid_y),
                ],
                // ╰ top -> right
                _ => vec![
                    PathCmd::MoveTo(mid_x, y0),
                    PathCmd::LineTo(mid_x, mid_y - r),
                    PathCmd::CubicTo(mid_x, mid_y - r + k, mid_x + r - k, mid_y, mid_x + r, mid_y),
                    PathCmd::LineTo(x1, mid_y),
                ],
            };
            out.push(DrawOp::StrokePath {
                cmds,
                width: light,
                round_cap: false,
            });
            return;
        }
        // Diagonals: ╱ ╲ ╳
        0x2571 => {
            out.push(DrawOp::StrokePath {
                cmds: vec![PathCmd::MoveTo(x0, y1), PathCmd::LineTo(x1, y0)],
                width: light,
                round_cap: false,
            });
            return;
        }
        0x2572 => {
            out.push(DrawOp::StrokePath {
                cmds: vec![PathCmd::MoveTo(x0, y0), PathCmd::LineTo(x1, y1)],
                width: light,
                round_cap: false,
            });
            return;
        }
        0x2573 => {
            out.push(DrawOp::StrokePath {
                cmds: vec![
                    PathCmd::MoveTo(x0, y1),
                    PathCmd::LineTo(x1, y0),
                    PathCmd::MoveTo(x0, y0),
                    PathCmd::LineTo(x1, y1),
                ],
                width: light,
                round_cap: false,
            });
            return;
        }
        _ => {}
    }

    let Some((left, right, up, down)) = arms_for(code) else {
        return;
    };

    let vert_span = |a: Arm| match a {
        Arm::None => None,
        Arm::Light => Some((cx_l, cx_l + light)),
        Arm::Heavy => Some((cx_h, cx_h + heavy)),
        Arm::Double => Some((dx0, dx1 + light)),
    };
    let horiz_span = |a: Arm| match a {
        Arm::None => None,
        Arm::Light => Some((cy_l, cy_l + light)),
        Arm::Heavy => Some((cy_h, cy_h + heavy)),
        Arm::Double => Some((dy0, dy1 + light)),
    };

    // Maximum orthogonal extent so corners and tees join without missing center pixels.
    let v_left = [up, down]
        .into_iter()
        .filter_map(vert_span)
        .map(|(a, _)| a)
        .fold(mid_x, f32::min);
    let v_right = [up, down]
        .into_iter()
        .filter_map(vert_span)
        .map(|(_, b)| b)
        .fold(mid_x, f32::max);
    let h_top = [left, right]
        .into_iter()
        .filter_map(horiz_span)
        .map(|(a, _)| a)
        .fold(mid_y, f32::min);
    let h_bottom = [left, right]
        .into_iter()
        .filter_map(horiz_span)
        .map(|(_, b)| b)
        .fold(mid_y, f32::max);

    // Draw horizontal arms.
    if left != Arm::None {
        match left {
            Arm::Light => push_rect(out, x0, cy_l, v_right, cy_l + light),
            Arm::Heavy => push_rect(out, x0, cy_h, v_right, cy_h + heavy),
            Arm::Double => {
                let top_end = match (up, right) {
                    (Arm::Double, Arm::None) => dx1 + light,
                    (Arm::Double, _) => dx0 + light,
                    (Arm::Light, Arm::None) => cx_l + light,
                    (Arm::Heavy, Arm::None) => cx_h + heavy,
                    _ => v_right,
                };
                let bot_end = match (down, right) {
                    (Arm::Double, Arm::None) => dx1 + light,
                    (Arm::Double, _) => dx0 + light,
                    (Arm::Light, Arm::None) => cx_l + light,
                    (Arm::Heavy, Arm::None) => cx_h + heavy,
                    _ => v_right,
                };
                push_rect(out, x0, dy0, top_end, dy0 + light);
                push_rect(out, x0, dy1, bot_end, dy1 + light);
            }
            Arm::None => {}
        }
    }
    if right != Arm::None {
        match right {
            Arm::Light => push_rect(out, v_left, cy_l, x1, cy_l + light),
            Arm::Heavy => push_rect(out, v_left, cy_h, x1, cy_h + heavy),
            Arm::Double => {
                let top_start = match (up, left) {
                    (Arm::Double, Arm::None) => dx0,
                    (Arm::Double, _) => dx1,
                    (Arm::Light, Arm::None) => cx_l,
                    (Arm::Heavy, Arm::None) => cx_h,
                    _ => v_left,
                };
                let bot_start = match (down, left) {
                    (Arm::Double, Arm::None) => dx0,
                    (Arm::Double, _) => dx1,
                    (Arm::Light, Arm::None) => cx_l,
                    (Arm::Heavy, Arm::None) => cx_h,
                    _ => v_left,
                };
                push_rect(out, top_start, dy0, x1, dy0 + light);
                push_rect(out, bot_start, dy1, x1, dy1 + light);
            }
            Arm::None => {}
        }
    }

    // Draw vertical arms.
    if up != Arm::None {
        match up {
            Arm::Light => push_rect(out, cx_l, y0, cx_l + light, h_bottom),
            Arm::Heavy => push_rect(out, cx_h, y0, cx_h + heavy, h_bottom),
            Arm::Double => {
                let left_end = match (left, down) {
                    (Arm::Double, Arm::None) => dy1 + light,
                    (Arm::Double, _) => dy0 + light,
                    (Arm::Light, Arm::None) => cy_l + light,
                    (Arm::Heavy, Arm::None) => cy_h + heavy,
                    _ => h_bottom,
                };
                let right_end = match (right, down) {
                    (Arm::Double, Arm::None) => dy1 + light,
                    (Arm::Double, _) => dy0 + light,
                    (Arm::Light, Arm::None) => cy_l + light,
                    (Arm::Heavy, Arm::None) => cy_h + heavy,
                    _ => h_bottom,
                };
                push_rect(out, dx0, y0, dx0 + light, left_end);
                push_rect(out, dx1, y0, dx1 + light, right_end);
            }
            Arm::None => {}
        }
    }
    if down != Arm::None {
        match down {
            Arm::Light => push_rect(out, cx_l, h_top, cx_l + light, y1),
            Arm::Heavy => push_rect(out, cx_h, h_top, cx_h + heavy, y1),
            Arm::Double => {
                let left_start = match (left, up) {
                    (Arm::Double, Arm::None) => dy0,
                    (Arm::Double, _) => dy1,
                    (Arm::Light, Arm::None) => cy_l,
                    (Arm::Heavy, Arm::None) => cy_h,
                    _ => h_top,
                };
                let right_start = match (right, up) {
                    (Arm::Double, Arm::None) => dy0,
                    (Arm::Double, _) => dy1,
                    (Arm::Light, Arm::None) => cy_l,
                    (Arm::Heavy, Arm::None) => cy_h,
                    _ => h_top,
                };
                push_rect(out, dx0, left_start, dx0 + light, y1);
                push_rect(out, dx1, right_start, dx1 + light, y1);
            }
            Arm::None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(ops: &[DrawOp]) -> (f32, f32, f32, f32) {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut visit = |x: f32, y: f32| {
            assert!(
                x.is_finite() && y.is_finite(),
                "non-finite coord ({x}, {y})"
            );
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        };
        for op in ops {
            match op {
                DrawOp::FillRect(x, y, w, h) => {
                    assert!(*w > 0.0 && *h > 0.0);
                    visit(*x, *y);
                    visit(x + w, y + h);
                }
                DrawOp::FillPath(cmds) | DrawOp::StrokePath { cmds, .. } => {
                    for cmd in cmds {
                        match *cmd {
                            PathCmd::MoveTo(x, y) | PathCmd::LineTo(x, y) => visit(x, y),
                            PathCmd::CubicTo(x1, y1, x2, y2, x, y) => {
                                visit(x1, y1);
                                visit(x2, y2);
                                visit(x, y);
                            }
                            PathCmd::Close => {}
                        }
                    }
                }
            }
        }
        (min_x, min_y, max_x, max_y)
    }

    #[test]
    fn every_geometric_codepoint_emits_bounded_primitives() {
        let rect = CellRect {
            x0: 10.0,
            y0: 20.0,
            x1: 18.4,
            y1: 40.5,
        };
        let metrics = GlyphMetrics {
            font_size: 14.0,
            dpr: 2.0,
        };
        let mut ops = Vec::new();
        for range in [0x2500u32..=0x259F, 0xE0B0..=0xE0BF, 0xE0D6..=0xE0D7] {
            for code in range {
                let c = char::from_u32(code).unwrap();
                assert!(is_geometric(c), "U+{code:04X} should be geometric");
                ops.clear();
                assert!(
                    emit_glyph(c, rect, metrics, SeamBleed::default(), &mut ops),
                    "U+{code:04X} emitted false"
                );
                assert!(!ops.is_empty(), "U+{code:04X} emitted no ops");
                let (min_x, min_y, max_x, max_y) = bounds(&ops);
                assert!(
                    min_x >= rect.x0 - 1.0
                        && max_x <= rect.x1 + 1.0
                        && min_y >= rect.y0 - 1.0
                        && max_y <= rect.y1 + 1.0,
                    "U+{code:04X} out of bounds: ({min_x}, {min_y})..({max_x}, {max_y}) vs {rect:?}"
                );
            }
        }
        assert!(!is_geometric('A'));
        assert!(!is_geometric('中'));
        assert!(!is_geometric('\u{E711}'));
    }

    #[test]
    fn powerline_shades_blocks_and_vertical_bars_span_full_line_height() {
        let glyphs = [
            '\u{E0B4}', '\u{E0B6}', '\u{E0B0}', '\u{E0B2}', '█', '░', '▒', '▓', '│', '╭',
        ];
        for line_height in [18.5_f32, 20.5, 22.5, 28.0] {
            for dpr in [1.0_f32, 2.0, 3.0] {
                let rect = CellRect {
                    x0: 8.0,
                    y0: 0.0,
                    x1: 16.4,
                    y1: line_height,
                };
                let metrics = GlyphMetrics {
                    font_size: 14.0,
                    dpr,
                };
                for c in glyphs {
                    let mut ops = Vec::new();
                    assert!(emit_glyph(c, rect, metrics, SeamBleed::default(), &mut ops));
                    let (_, min_y, _, max_y) = bounds(&ops);
                    if c != '╭' {
                        assert!(
                            (min_y - rect.y0).abs() < 1e-4 && (max_y - rect.y1).abs() < 1e-4,
                            "{c:?} (lh={line_height}, dpr={dpr}) y=({min_y}, {max_y}) != ({}, {})",
                            rect.y0,
                            rect.y1
                        );
                    } else {
                        assert!(
                            (max_y - rect.y1).abs() < 1e-4,
                            "╭ bottom y={max_y} != {}",
                            rect.y1
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn seam_bleed_extends_only_requested_flat_edges() {
        let rect = CellRect {
            x0: 10.0,
            y0: 0.0,
            x1: 18.0,
            y1: 20.0,
        };
        let metrics = GlyphMetrics {
            font_size: 14.0,
            dpr: 2.0,
        };
        let mut plain = Vec::new();
        emit_glyph('\u{E0B4}', rect, metrics, SeamBleed::default(), &mut plain);
        let (min_x, _, max_x, _) = bounds(&plain);
        assert_eq!(min_x, rect.x0);
        assert_eq!(max_x, rect.x1);

        let mut bled = Vec::new();
        emit_glyph(
            '\u{E0B4}',
            rect,
            metrics,
            SeamBleed {
                left: true,
                right: false,
            },
            &mut bled,
        );
        let (min_x, _, max_x, _) = bounds(&bled);
        assert_eq!(min_x, rect.x0 - 0.25);
        assert_eq!(max_x, rect.x1);

        let mut left_cap = Vec::new();
        emit_glyph(
            '\u{E0B6}',
            rect,
            metrics,
            SeamBleed {
                left: false,
                right: true,
            },
            &mut left_cap,
        );
        let (min_x, _, max_x, _) = bounds(&left_cap);
        assert_eq!(min_x, rect.x0);
        assert_eq!(max_x, rect.x1 + 0.25);
    }
}
