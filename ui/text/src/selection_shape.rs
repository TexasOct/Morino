//! Unified rounded text-selection outline geometry and damped spring animator.
//!
//! Inspired by Ryan's "Selection, selected text drawn as one rounded shape":
//! coalesces per-line fragments, merges touching lines into single closed runs,
//! rounds both outer convex and inner concave corners with circular cubic
//! Bézier arcs (`KAPPA = 4 * (sqrt(2) - 1) / 3`), and animates each line's four
//! edges with critically-damped springs while supporting instant snapping on
//! scroll and reduced-motion preferences.

use nsh_core::prelude::*;

/// Cubic Bézier handle ratio approximating a 90° circular arc within ~0.03%.
const KAPPA: f32 = 0.552_284_75;

/// One axis-aligned line selection rectangle in local viewport points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectionRect {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl SelectionRect {
    pub fn from_bounds(bounds: Bounds<Points>) -> Self {
        Self {
            x1: bounds.origin.x.0,
            y1: bounds.origin.y.0,
            x2: bounds.origin.x.0 + bounds.size.width.0,
            y2: bounds.origin.y.0 + bounds.size.height.0,
        }
    }

    pub fn width(self) -> f32 {
        self.x2 - self.x1
    }

    pub fn height(self) -> f32 {
        self.y2 - self.y1
    }

    pub fn center_y(self) -> f32 {
        (self.y1 + self.y2) * 0.5
    }
}

/// Shape parameters controlling padding, merging, corner radius, and snapping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectionShapeConfig {
    pub radius: f32,
    pub pad_x: f32,
    pub join_gap: f32,
    pub min_overlap: f32,
    pub step_epsilon: f32,
}

impl Default for SelectionShapeConfig {
    fn default() -> Self {
        Self {
            radius: 6.0,
            pad_x: 2.0,
            join_gap: 2.0,
            min_overlap: 1.0,
            step_epsilon: 0.5,
        }
    }
}

impl SelectionShapeConfig {
    /// Tuned for monospace code editors with tighter vertical line stacking.
    pub const EDITOR: Self = Self {
        radius: 5.0,
        pad_x: 2.0,
        join_gap: 2.0,
        min_overlap: 1.0,
        step_epsilon: 0.5,
    };
}

/// One vector path segment emitted by [`build_selection_outlines`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathSeg {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    CubicTo {
        cp1: (f32, f32),
        cp2: (f32, f32),
        to: (f32, f32),
    },
    Close,
}

/// Closed rounded outline for one contiguous run of selected lines.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectionOutline {
    pub segments: Vec<PathSeg>,
    pub corners: usize,
}

/// Builds one rounded closed outline per contiguous run of selected lines.
pub fn build_selection_outlines(
    rects: &[SelectionRect],
    config: SelectionShapeConfig,
) -> Vec<SelectionOutline> {
    let mut lines: Vec<SelectionRect> = Vec::new();
    for &r in rects {
        if r.width() < 0.5 || r.height() < 0.5 {
            continue;
        }
        let cy = r.center_y();
        let h = r.height();
        if let Some(existing) = lines.iter_mut().find(|l| {
            let tol = l.height().min(h) * 0.5;
            (l.center_y() - cy).abs() < tol
        }) {
            existing.x1 = existing.x1.min(r.x1);
            existing.x2 = existing.x2.max(r.x2);
            existing.y1 = existing.y1.min(r.y1);
            existing.y2 = existing.y2.max(r.y2);
        } else {
            lines.push(r);
        }
    }

    if lines.is_empty() {
        return Vec::new();
    }

    for l in &mut lines {
        l.x1 -= config.pad_x;
        l.x2 += config.pad_x;
    }
    lines.sort_by(|a, b| a.y1.total_cmp(&b.y1).then_with(|| a.x1.total_cmp(&b.x1)));

    let mut runs: Vec<Vec<SelectionRect>> = Vec::new();
    for line in lines {
        if let Some(run) = runs.last_mut()
            && let Some(prev) = run.last().copied()
        {
            let gap = line.y1 - prev.y2;
            let overlap = prev.x2.min(line.x2) - prev.x1.max(line.x1);
            if gap <= config.join_gap && overlap > config.min_overlap {
                run.push(line);
                continue;
            }
        }
        runs.push(vec![line]);
    }

    runs.into_iter()
        .filter_map(|mut run| outline_for_run(&mut run, config))
        .collect()
}

fn outline_for_run(
    run: &mut [SelectionRect],
    config: SelectionShapeConfig,
) -> Option<SelectionOutline> {
    if run.is_empty() {
        return None;
    }

    // Snap adjacent left/right edge transitions within `step_epsilon` outward so
    // tiny font-metric jitter never creates micro-notches or slanted edges.
    snap_edge_chain(run, config.step_epsilon, true);
    snap_edge_chain(run, config.step_epsilon, false);

    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(run.len() * 4);
    pts.push((run[0].x1, run[0].y1));
    pts.push((run[0].x2, run[0].y1));
    for i in 0..run.len() - 1 {
        let ym = (run[i].y2 + run[i + 1].y1) * 0.5;
        pts.push((run[i].x2, ym));
        pts.push((run[i + 1].x2, ym));
    }
    let last = run[run.len() - 1];
    pts.push((last.x2, last.y2));
    pts.push((last.x1, last.y2));
    for i in (0..run.len() - 1).rev() {
        let ym = (run[i].y2 + run[i + 1].y1) * 0.5;
        pts.push((run[i + 1].x1, ym));
        pts.push((run[i].x1, ym));
    }

    let vertices = simplify_orthogonal(&pts);
    if vertices.len() < 4 {
        return None;
    }

    let n = vertices.len();
    let mut segments: Vec<PathSeg> = Vec::with_capacity(n * 2 + 1);
    for i in 0..n {
        let prev = vertices[(i + n - 1) % n];
        let v = vertices[i];
        let next = vertices[(i + 1) % n];

        let da = dist(prev, v);
        let db = dist(v, next);
        let r = config.radius.max(0.0).min(da * 0.5).min(db * 0.5);

        if r <= 1e-4 {
            if i == 0 {
                segments.push(PathSeg::MoveTo(v.0, v.1));
            } else {
                segments.push(PathSeg::LineTo(v.0, v.1));
            }
            continue;
        }

        let u_prev = ((prev.0 - v.0) / da, (prev.1 - v.1) / da);
        let u_next = ((next.0 - v.0) / db, (next.1 - v.1) / db);
        let s = (v.0 + u_prev.0 * r, v.1 + u_prev.1 * r);
        let e = (v.0 + u_next.0 * r, v.1 + u_next.1 * r);
        let cp1 = (s.0 + (v.0 - s.0) * KAPPA, s.1 + (v.1 - s.1) * KAPPA);
        let cp2 = (e.0 + (v.0 - e.0) * KAPPA, e.1 + (v.1 - e.1) * KAPPA);

        if i == 0 {
            segments.push(PathSeg::MoveTo(s.0, s.1));
        } else {
            segments.push(PathSeg::LineTo(s.0, s.1));
        }
        segments.push(PathSeg::CubicTo { cp1, cp2, to: e });
    }
    segments.push(PathSeg::Close);

    Some(SelectionOutline {
        segments,
        corners: n,
    })
}

fn snap_edge_chain(run: &mut [SelectionRect], epsilon: f32, right_edge: bool) {
    let mut start = 0;
    while start < run.len() {
        let mut end = start;
        let mut extreme = if right_edge {
            run[start].x2
        } else {
            run[start].x1
        };
        while end + 1 < run.len() {
            let prev = if right_edge { run[end].x2 } else { run[end].x1 };
            let next = if right_edge {
                run[end + 1].x2
            } else {
                run[end + 1].x1
            };
            if (next - prev).abs() <= epsilon {
                extreme = if right_edge {
                    extreme.max(next)
                } else {
                    extreme.min(next)
                };
                end += 1;
            } else {
                break;
            }
        }
        if end > start {
            for r in &mut run[start..=end] {
                if right_edge {
                    r.x2 = extreme;
                } else {
                    r.x1 = extreme;
                }
            }
        }
        start = end + 1;
    }
}

fn simplify_orthogonal(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    const EPS: f32 = 1e-3;
    let mut pts: Vec<(f32, f32)> = points.to_vec();
    loop {
        let before = pts.len();
        // Remove consecutive duplicates (including wrap-around).
        let mut deduped: Vec<(f32, f32)> = Vec::with_capacity(pts.len());
        for p in pts {
            if let Some(&last) = deduped.last()
                && dist(last, p) <= EPS
            {
                continue;
            }
            deduped.push(p);
        }
        while deduped.len() >= 2 && dist(deduped[0], *deduped.last().unwrap()) <= EPS {
            deduped.pop();
        }
        pts = deduped;

        // Remove collinear vertices along horizontal or vertical runs.
        if pts.len() >= 3 {
            let n = pts.len();
            let mut kept: Vec<(f32, f32)> = Vec::with_capacity(n);
            for i in 0..n {
                let prev = pts[(i + n - 1) % n];
                let curr = pts[i];
                let next = pts[(i + 1) % n];
                let collinear_h = (prev.1 - curr.1).abs() <= EPS && (curr.1 - next.1).abs() <= EPS;
                let collinear_v = (prev.0 - curr.0).abs() <= EPS && (curr.0 - next.0).abs() <= EPS;
                if !(collinear_h || collinear_v) {
                    kept.push(curr);
                }
            }
            pts = kept;
        }
        if pts.len() == before || pts.len() < 3 {
            break;
        }
    }
    pts
}

#[inline]
fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    (b.0 - a.0).hypot(b.1 - a.1)
}

/// Critically-damped single-axis spring for one edge of a selection line.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SpringEdge {
    pos: f32,
    vel: f32,
    target: f32,
}

impl SpringEdge {
    const fn settled(value: f32) -> Self {
        Self {
            pos: value,
            vel: 0.0,
            target: value,
        }
    }

    /// Exact analytical critically-damped spring update (`response ≈ 0.045s`).
    fn step(&mut self, dt: f32, omega: f32) -> bool {
        let x0 = self.pos - self.target;
        let v0 = self.vel;
        if x0.abs() < 0.15 && v0.abs() < 0.5 {
            let moved = (self.pos - self.target).abs() > f32::EPSILON || self.vel != 0.0;
            self.pos = self.target;
            self.vel = 0.0;
            return moved;
        }
        let exp = (-omega * dt).exp();
        let coeff = v0 + omega * x0;
        let next_x = (x0 + coeff * dt) * exp;
        let next_v = (v0 - omega * coeff * dt) * exp;
        if next_x.abs() < 0.15 && next_v.abs() < 0.5 {
            self.pos = self.target;
            self.vel = 0.0;
        } else {
            self.pos = self.target + next_x;
            self.vel = next_v;
        }
        true
    }

    fn is_settled(&self) -> bool {
        (self.pos - self.target).abs() < 0.15 && self.vel.abs() < 0.5
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SpringLine {
    x1: SpringEdge,
    y1: SpringEdge,
    x2: SpringEdge,
    y2: SpringEdge,
}

impl SpringLine {
    fn settled(rect: SelectionRect) -> Self {
        Self {
            x1: SpringEdge::settled(rect.x1),
            y1: SpringEdge::settled(rect.y1),
            x2: SpringEdge::settled(rect.x2),
            y2: SpringEdge::settled(rect.y2),
        }
    }

    fn set_target(&mut self, rect: SelectionRect) {
        self.x1.target = rect.x1;
        self.y1.target = rect.y1;
        self.x2.target = rect.x2;
        self.y2.target = rect.y2;
    }

    fn step(&mut self, dt: f32, omega: f32) -> bool {
        let mut moved = false;
        moved |= self.x1.step(dt, omega);
        moved |= self.y1.step(dt, omega);
        moved |= self.x2.step(dt, omega);
        moved |= self.y2.step(dt, omega);
        moved
    }

    fn is_settled(&self) -> bool {
        self.x1.is_settled() && self.y1.is_settled() && self.x2.is_settled() && self.y2.is_settled()
    }

    fn rect(&self) -> SelectionRect {
        SelectionRect {
            x1: self.x1.pos,
            y1: self.y1.pos,
            x2: self.x2.pos,
            y2: self.y2.pos,
        }
    }

    fn center_y(&self) -> f32 {
        (self.y1.target + self.y2.target) * 0.5
    }

    fn height(&self) -> f32 {
        (self.y2.target - self.y1.target).max(1.0)
    }
}

/// Per-line 4-edge critically-damped spring animator for smooth selection changes.
#[derive(Clone, Debug)]
pub struct SmoothSelectionAnimator {
    lines: Vec<SpringLine>,
    omega: f32,
    animating: bool,
}

impl Default for SmoothSelectionAnimator {
    fn default() -> Self {
        Self::new(0.045)
    }
}

impl SmoothSelectionAnimator {
    /// Creates an animator with the given spring response period in seconds.
    pub fn new(response_secs: f32) -> Self {
        let response = response_secs.max(0.01);
        Self {
            lines: Vec::new(),
            omega: std::f32::consts::TAU / response,
            animating: false,
        }
    }

    /// Updates target rectangles, either springing from the current lines or snapping immediately.
    pub fn set_target(&mut self, mut rects: Vec<SelectionRect>, animate: bool) {
        rects.retain(|r| r.width() >= 0.5 && r.height() >= 0.5);
        rects.sort_by(|a, b| a.y1.total_cmp(&b.y1).then_with(|| a.x1.total_cmp(&b.x1)));

        if !animate || rects.is_empty() || self.lines.is_empty() {
            self.snap(rects);
            return;
        }

        let prev_top = self
            .lines
            .first()
            .map(|l| l.y1.target)
            .unwrap_or(rects[0].y1);
        let prev_bottom = self
            .lines
            .last()
            .map(|l| l.y2.target)
            .unwrap_or(rects[rects.len() - 1].y2);

        let mut used = vec![false; self.lines.len()];
        let mut next_lines: Vec<SpringLine> = Vec::with_capacity(rects.len());

        for rect in rects {
            let cy = rect.center_y();
            let half_h = rect.height() * 0.5;
            let best = self
                .lines
                .iter()
                .enumerate()
                .filter(|(idx, l)| {
                    !used[*idx] && (l.center_y() - cy).abs() <= half_h.max(l.height() * 0.5)
                })
                .min_by(|(_, a), (_, b)| {
                    (a.center_y() - cy)
                        .abs()
                        .total_cmp(&(b.center_y() - cy).abs())
                })
                .map(|(idx, _)| idx);

            if let Some(idx) = best {
                used[idx] = true;
                let mut line = self.lines[idx];
                line.set_target(rect);
                next_lines.push(line);
            } else {
                // Grow newly added lines out of their leading edge.
                let seed_x = if rect.y2 <= prev_top + 1.0 && rect.y1 < prev_bottom {
                    rect.x2
                } else {
                    rect.x1
                };
                let mut line = SpringLine::settled(SelectionRect {
                    x1: seed_x,
                    y1: rect.y1,
                    x2: seed_x,
                    y2: rect.y2,
                });
                line.set_target(rect);
                next_lines.push(line);
            }
        }

        self.animating = next_lines.iter().any(|l| !l.is_settled());
        self.lines = next_lines;
    }

    /// Snaps every edge directly to `rects` with zero velocity.
    pub fn snap(&mut self, mut rects: Vec<SelectionRect>) {
        rects.retain(|r| r.width() >= 0.5 && r.height() >= 0.5);
        rects.sort_by(|a, b| a.y1.total_cmp(&b.y1).then_with(|| a.x1.total_cmp(&b.x1)));
        self.lines = rects.into_iter().map(SpringLine::settled).collect();
        self.animating = false;
    }

    /// Advances all line springs by `dt_secs` (clamped to `0.05s`).
    /// Returns `true` if any edge changed.
    pub fn step(&mut self, dt_secs: f32) -> bool {
        if !self.animating {
            return false;
        }
        let dt = dt_secs.clamp(0.0, 0.05);
        if dt == 0.0 {
            return false;
        }
        let mut any_moved = false;
        for line in &mut self.lines {
            any_moved |= line.step(dt, self.omega);
        }
        self.animating = self.lines.iter().any(|l| !l.is_settled());
        any_moved
    }

    pub fn is_animating(&self) -> bool {
        self.animating
    }

    pub fn current_rects(&self) -> Vec<SelectionRect> {
        self.lines.iter().map(SpringLine::rect).collect()
    }
}

/// Paints rounded selection outlines onto a `Canvas` `Painter`, optionally clipped.
pub fn paint_selection_outlines(
    mut painter: Painter,
    outlines: &[SelectionOutline],
    color: nsh_core::color::Hsla,
    clip: Option<Bounds<Points>>,
) -> Painter {
    if outlines.is_empty() {
        return painter;
    }
    if let Some(bounds) = clip {
        painter = painter.save().begin_path().rect(bounds).clip();
    }
    painter = painter.fill_style(color);
    for outline in outlines {
        painter = painter.begin_path();
        for seg in &outline.segments {
            painter = match *seg {
                PathSeg::MoveTo(x, y) => painter.move_to(px(x), px(y)),
                PathSeg::LineTo(x, y) => painter.line_to(px(x), px(y)),
                PathSeg::CubicTo { cp1, cp2, to } => painter.bezier_curve_to(
                    point(px(cp1.0), px(cp1.1)),
                    point(px(cp2.0), px(cp2.1)),
                    point(px(to.0), px(to.1)),
                ),
                PathSeg::Close => painter.close_path(),
            };
        }
        painter = painter.fill();
    }
    if clip.is_some() {
        painter = painter.restore();
    }
    painter
}

/// Returns the native `selection_color` that hides NSH's sharp rectangle
/// highlights while optionally keeping mobile drag handles opaque.
///
/// On desktop (`preserve_touch_handles == false`), returns full transparency.
/// On touch devices (`preserve_touch_handles == true`), keeps the theme RGB
/// with alpha `1/255` (`0x01`): virtually invisible for sharp rectangles, yet
/// promoted to `0xff` by `nsh_core::selection::handle_color` and Android's
/// `SelectionColors.handle`.
pub fn hidden_native_selection_hsla(preserve_touch_handles: bool) -> nsh_core::color::Hsla {
    if !preserve_touch_handles {
        return nsh_core::Color::TRANSPARENT.into();
    }
    let base = nsh_core::Color::from(morino_ui_kit::style::text_selection_hsla());
    let mut hsla = nsh_core::color::Hsla::from(nsh_core::Color((base.0 & 0xffff_ff00) | 0x01));
    hsla.a = 1.0 / 255.0;
    if (nsh_core::Color::from(hsla).0 & 0xff) == 0 {
        hsla.a = 1.4 / 255.0;
    }
    hsla
}

/// Pads selection rectangles horizontally while clamping them within `[0, max_width]`
/// so an `.inset_0()` canvas never clips rounded arcs or overflows its parent box.
pub fn clamp_and_pad_rects(
    rects: &[SelectionRect],
    pad_x: f32,
    max_width: f32,
) -> Vec<SelectionRect> {
    let mut out = Vec::with_capacity(rects.len());
    for &r in rects {
        if r.width() < 0.5 || r.height() < 0.5 {
            continue;
        }
        let x1 = (r.x1 - pad_x).max(0.0);
        let raw_x2 = r.x2 + pad_x;
        let x2 = if max_width > 0.0 {
            raw_x2.min(max_width).max(x1)
        } else {
            raw_x2.max(x1)
        };
        if x2 - x1 >= 0.5 {
            out.push(SelectionRect {
                x1,
                y1: r.y1,
                x2,
                y2: r.y2,
            });
        }
    }
    out
}

/// Separator emitted between two adjacent selectable blocks when copied by NSH.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockGap {
    None,
    Tab,
    Newline,
    BlankLine,
}

impl BlockGap {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Tab => "\t",
            Self::Newline => "\n",
            Self::BlankLine => "\n\n",
        }
    }
}

/// Plain text descriptor for one selectable block participating in a shared
/// `selectable` container selection.
#[derive(Clone, Copy, Debug)]
pub struct SelectionBlockText<'a> {
    pub text: &'a str,
    pub marker: Option<&'a str>,
    pub gap_before: BlockGap,
}

fn utf16_len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

fn strip_marker<'a>(s: &'a str, marker: Option<&str>) -> Option<&'a str> {
    let m = marker?;
    s.strip_prefix(m)?.strip_prefix(' ')
}

fn gap_candidates(gap: BlockGap) -> &'static [&'static str] {
    match gap {
        BlockGap::None => &[""],
        BlockGap::Tab => &["\t", "\n", "\n\n"],
        BlockGap::BlankLine => &["\n\n", "\n"],
        BlockGap::Newline => &["\n", "\n\n"],
    }
}

fn is_separator_only(s: &str) -> bool {
    s.chars().all(|c| matches!(c, '\n' | '\t'))
}

#[allow(clippy::too_many_arguments)]
fn match_tail(
    blocks: &[SelectionBlockText<'_>],
    k: usize,
    rem: &str,
    approx_start: u32,
    ranges: &mut Vec<(usize, std::ops::Range<u32>)>,
    consider: &mut impl FnMut(u32, bool, Vec<(usize, std::ops::Range<u32>)>),
    budget: &mut usize,
) {
    if rem.is_empty() || is_separator_only(rem) {
        consider(approx_start, true, ranges.clone());
    }
    if k >= blocks.len() || *budget == 0 {
        return;
    }
    *budget -= 1;

    let bk = &blocks[k];
    let mut any_sep_matched = false;
    for &sep in gap_candidates(bk.gap_before) {
        let Some(after_gap) = rem.strip_prefix(sep) else {
            continue;
        };
        any_sep_matched = true;
        if after_gap.is_empty() || is_separator_only(after_gap) {
            consider(approx_start, true, ranges.clone());
            if bk.text.is_empty() && !after_gap.is_empty() {
                match_tail(
                    blocks,
                    k + 1,
                    after_gap,
                    approx_start,
                    ranges,
                    consider,
                    budget,
                );
            }
            continue;
        }
        if bk.text.is_empty() {
            match_tail(
                blocks,
                k + 1,
                after_gap,
                approx_start,
                ranges,
                consider,
                budget,
            );
            continue;
        }

        let stripped = strip_marker(after_gap, bk.marker);
        let mut body_candidates: [&str; 2] = ["", ""];
        let mut count = 0;
        if let Some(s) = stripped {
            body_candidates[count] = s;
            count += 1;
        }
        body_candidates[count] = after_gap;
        count += 1;

        for &body in &body_candidates[..count] {
            if !body.is_empty() && bk.text.starts_with(body) {
                let end_u16 = utf16_len(body);
                if end_u16 > 0 {
                    ranges.push((k, 0..end_u16));
                    consider(approx_start, true, ranges.clone());
                    ranges.pop();
                }
            }
            if let Some(rest) = body.strip_prefix(bk.text) {
                let end_u16 = utf16_len(bk.text);
                let pushed = end_u16 > 0;
                if pushed {
                    ranges.push((k, 0..end_u16));
                }
                if rest.is_empty() || is_separator_only(rest) {
                    consider(approx_start, true, ranges.clone());
                }
                if !rest.is_empty() && k + 1 < blocks.len() {
                    match_tail(blocks, k + 1, rest, approx_start, ranges, consider, budget);
                }
                if pushed {
                    ranges.pop();
                }
            }
        }
    }

    if bk.text.is_empty() && !any_sep_matched {
        match_tail(blocks, k + 1, rem, approx_start, ranges, consider, budget);
    }
}

/// Maps an NSH `on_text_selection_change` payload (`selected_text` and optional
/// UTF-16 `start_utf16`) back to per-block UTF-16 ranges.
pub fn map_selection_to_blocks(
    blocks: &[SelectionBlockText<'_>],
    selected_text: &str,
    start_utf16: Option<u32>,
) -> Vec<(usize, std::ops::Range<u32>)> {
    if selected_text.is_empty() || blocks.is_empty() {
        return Vec::new();
    }

    let mut est_start = Vec::with_capacity(blocks.len());
    let mut marker_len = Vec::with_capacity(blocks.len());
    let mut cursor = 0u32;
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            cursor += utf16_len(b.gap_before.as_str());
        }
        est_start.push(cursor);
        let ml = b.marker.map_or(0, |m| utf16_len(m) + 1);
        marker_len.push(ml);
        cursor += ml + utf16_len(b.text);
    }

    let mut best: Option<(u32, bool, Vec<(usize, std::ops::Range<u32>)>)> = None;
    let mut consider = |approx: u32, is_multi: bool, ranges: Vec<(usize, std::ops::Range<u32>)>| {
        if ranges.is_empty() {
            return;
        }
        let dist = match start_utf16 {
            Some(target) => approx.abs_diff(target),
            None => approx,
        };
        let replace = match &best {
            None => true,
            Some((best_dist, best_multi, _)) => {
                dist < *best_dist || (dist == *best_dist && !is_multi && *best_multi)
            }
        };
        if replace {
            best = Some((dist, is_multi, ranges));
        }
    };

    // 1. Exact single-block matches (handles internal newlines in code blocks too).
    for (i, b) in blocks.iter().enumerate() {
        if b.text.len() >= selected_text.len() {
            for (byte_pos, _) in b.text.char_indices() {
                if byte_pos + selected_text.len() > b.text.len() {
                    break;
                }
                if b.text[byte_pos..].starts_with(selected_text) {
                    let start_u16 = utf16_len(&b.text[..byte_pos]);
                    let end_u16 = start_u16 + utf16_len(selected_text);
                    consider(
                        est_start[i] + marker_len[i] + start_u16,
                        false,
                        vec![(i, start_u16..end_u16)],
                    );
                }
            }
        }
        if let Some(after_marker) = strip_marker(selected_text, b.marker)
            && !after_marker.is_empty()
            && b.text.starts_with(after_marker)
        {
            let end_u16 = utf16_len(after_marker);
            consider(est_start[i], false, vec![(i, 0..end_u16)]);
        }
    }

    // 2. Exact multi-block matches split at '\n' or '\t' boundaries with bounded backtracking.
    let split_positions: Vec<usize> = selected_text
        .char_indices()
        .filter_map(|(pos, ch)| matches!(ch, '\n' | '\t').then_some(pos))
        .collect();
    if !split_positions.is_empty() && blocks.len() > 1 {
        let mut budget = 4096usize;
        for first in 0..blocks.len() - 1 {
            let b0 = &blocks[first];
            let max_prefix_bytes = b0.text.len() + b0.marker.map_or(0, |m| m.len() + 1);
            for &sep_pos in &split_positions {
                if sep_pos > max_prefix_bytes {
                    break;
                }
                let prefix = &selected_text[..sep_pos];
                let first_match = if !prefix.is_empty() && b0.text.ends_with(prefix) {
                    let start_byte = b0.text.len() - prefix.len();
                    let start_u16 = utf16_len(&b0.text[..start_byte]);
                    let end_u16 = utf16_len(b0.text);
                    Some((
                        est_start[first] + marker_len[first] + start_u16,
                        start_u16..end_u16,
                    ))
                } else if let Some(after_marker) = strip_marker(prefix, b0.marker)
                    && after_marker == b0.text
                {
                    let end_u16 = utf16_len(b0.text);
                    Some((est_start[first], 0..end_u16))
                } else if prefix.is_empty() && b0.text.is_empty() {
                    Some((est_start[first] + marker_len[first], 0..0))
                } else {
                    None
                };
                let Some((approx_start, first_range)) = first_match else {
                    continue;
                };

                let mut ranges = Vec::new();
                if first_range.start < first_range.end {
                    ranges.push((first, first_range));
                }
                match_tail(
                    blocks,
                    first + 1,
                    &selected_text[sep_pos..],
                    approx_start,
                    &mut ranges,
                    &mut consider,
                    &mut budget,
                );
            }
        }
    }

    best.map_or_else(Vec::new, |(_, _, ranges)| ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x1: f32, y1: f32, x2: f32, y2: f32) -> SelectionRect {
        SelectionRect { x1, y1, x2, y2 }
    }

    /// Computes outer-convex minus inner-concave corner count on simplified orthogonal vertices.
    fn turning_balance(run: &mut [SelectionRect], config: SelectionShapeConfig) -> i32 {
        snap_edge_chain(run, config.step_epsilon, true);
        snap_edge_chain(run, config.step_epsilon, false);
        let mut pts = Vec::new();
        pts.push((run[0].x1, run[0].y1));
        pts.push((run[0].x2, run[0].y1));
        for i in 0..run.len() - 1 {
            let ym = (run[i].y2 + run[i + 1].y1) * 0.5;
            pts.push((run[i].x2, ym));
            pts.push((run[i + 1].x2, ym));
        }
        let last = run[run.len() - 1];
        pts.push((last.x2, last.y2));
        pts.push((last.x1, last.y2));
        for i in (0..run.len() - 1).rev() {
            let ym = (run[i].y2 + run[i + 1].y1) * 0.5;
            pts.push((run[i + 1].x1, ym));
            pts.push((run[i].x1, ym));
        }
        let v = simplify_orthogonal(&pts);
        let n = v.len();
        let mut balance = 0;
        for i in 0..n {
            let prev = v[(i + n - 1) % n];
            let curr = v[i];
            let next = v[(i + 1) % n];
            let cross =
                (curr.0 - prev.0) * (next.1 - curr.1) - (curr.1 - prev.1) * (next.0 - curr.0);
            if cross > 0.0 {
                balance += 1;
            } else if cross < 0.0 {
                balance -= 1;
            }
        }
        balance
    }

    #[test]
    fn single_line_builds_four_rounded_corners() {
        let outlines = build_selection_outlines(
            &[rect(10.0, 20.0, 110.0, 40.0)],
            SelectionShapeConfig::default(),
        );
        assert_eq!(outlines.len(), 1);
        assert_eq!(outlines[0].corners, 4);
        assert!(matches!(
            outlines[0].segments.first(),
            Some(PathSeg::MoveTo(..))
        ));
        assert!(matches!(outlines[0].segments.last(), Some(PathSeg::Close)));
        let cubics = outlines[0]
            .segments
            .iter()
            .filter(|s| matches!(s, PathSeg::CubicTo { .. }))
            .count();
        assert_eq!(cubics, 4);
    }

    #[test]
    fn multiline_selection_satisfies_outer_minus_inner_equals_four() {
        let mut run = [
            rect(80.0, 0.0, 220.0, 20.0),
            rect(10.0, 20.0, 260.0, 40.0),
            rect(10.0, 40.0, 140.0, 60.0),
        ];
        assert_eq!(
            turning_balance(&mut run, SelectionShapeConfig::default()),
            4
        );
        let outlines = build_selection_outlines(&run, SelectionShapeConfig::default());
        assert_eq!(outlines.len(), 1);
        assert_eq!(outlines[0].corners, 10);
    }

    #[test]
    fn disjoint_lines_split_into_separate_outlines() {
        // Horizontal disjoint (last word of line 1, first word of line 2).
        let horiz = build_selection_outlines(
            &[rect(200.0, 0.0, 260.0, 20.0), rect(10.0, 20.0, 60.0, 40.0)],
            SelectionShapeConfig::default(),
        );
        assert_eq!(horiz.len(), 2);

        // Vertical gap larger than join_gap.
        let vert = build_selection_outlines(
            &[rect(10.0, 0.0, 120.0, 20.0), rect(10.0, 40.0, 120.0, 60.0)],
            SelectionShapeConfig::default(),
        );
        assert_eq!(vert.len(), 2);
    }

    #[test]
    fn micro_steps_under_epsilon_collapse_without_extra_corners() {
        let outlines = build_selection_outlines(
            &[rect(10.0, 0.0, 120.0, 20.0), rect(10.3, 20.0, 120.4, 40.0)],
            SelectionShapeConfig::default(),
        );
        assert_eq!(outlines.len(), 1);
        assert_eq!(outlines[0].corners, 4);
    }

    #[test]
    fn same_line_fragments_coalesce_into_single_box() {
        let outlines = build_selection_outlines(
            &[
                rect(10.0, 10.0, 40.0, 30.0),
                rect(40.0, 11.0, 90.0, 29.0),
                rect(90.0, 10.0, 130.0, 30.0),
            ],
            SelectionShapeConfig::default(),
        );
        assert_eq!(outlines.len(), 1);
        assert_eq!(outlines[0].corners, 4);
    }

    #[test]
    fn narrow_step_clamps_corner_radius_to_half_shortest_side() {
        let config = SelectionShapeConfig {
            radius: 6.0,
            pad_x: 0.0,
            ..SelectionShapeConfig::default()
        };
        let outlines = build_selection_outlines(
            &[rect(10.0, 0.0, 100.0, 20.0), rect(10.0, 20.0, 104.0, 40.0)],
            config,
        );
        assert_eq!(outlines.len(), 1);
        assert_eq!(outlines[0].corners, 6);
        // The 4px step must share r = 2px between outer and inner corners (no overshoot past x=104).
        for seg in &outlines[0].segments {
            if let PathSeg::CubicTo { cp1, cp2, to } = *seg {
                assert!(cp1.0 <= 104.01 && cp2.0 <= 104.01 && to.0 <= 104.01);
            }
        }
    }

    #[test]
    fn spring_animator_converges_and_respects_snap() {
        let mut anim = SmoothSelectionAnimator::default();
        anim.set_target(vec![rect(10.0, 0.0, 80.0, 20.0)], true);
        assert!(!anim.is_animating(), "initial population snaps immediately");

        // Extend rightward and add a second line below.
        anim.set_target(
            vec![rect(10.0, 0.0, 180.0, 20.0), rect(10.0, 20.0, 120.0, 40.0)],
            true,
        );
        assert!(anim.is_animating());
        let first_frame = anim.current_rects();
        assert_eq!(first_frame.len(), 2);
        // Newly added bottom line grows out from its leading x1 edge.
        assert!((first_frame[1].x2 - 10.0).abs() < 1e-3);

        let mut steps = 0;
        while anim.is_animating() && steps < 120 {
            anim.step(1.0 / 60.0);
            steps += 1;
        }
        assert!(!anim.is_animating(), "spring must settle cleanly");
        let settled = anim.current_rects();
        assert!((settled[0].x2 - 180.0).abs() < 0.2);
        assert!((settled[1].x2 - 120.0).abs() < 0.2);

        // Snap (used on scroll / reduce_motion) converges instantly.
        anim.set_target(vec![rect(20.0, 50.0, 220.0, 70.0)], false);
        assert!(!anim.is_animating());
        assert_eq!(anim.current_rects(), vec![rect(20.0, 50.0, 220.0, 70.0)]);
    }

    #[test]
    fn hidden_native_selection_preserves_handles_on_touch_and_is_transparent_on_desktop() {
        use nsh_core::{ApproxTextEngine, Core, Points, Size, element::Root};

        #[component]
        fn Probe() -> impl IntoElement {
            let desktop = hidden_native_selection_hsla(false);
            assert_eq!(nsh_core::Color::from(desktop).0 & 0xff, 0);

            let touch = hidden_native_selection_hsla(true);
            let touch_color = nsh_core::Color::from(touch);
            assert_eq!(touch_color.0 & 0xff, 1, "touch alpha byte must stay 0x01");
            assert_eq!(
                nsh_core::selection::handle_color(touch_color).0 & 0xff,
                0xff
            );
            view()
        }

        let mut core = Core::new(ApproxTextEngine, Size::new(Points(200.0), Points(100.0)));
        core.mount_root(&Root::new::<Probe>(|| ()));
        core.commit().unwrap();
    }

    #[test]
    fn clamp_and_pad_rects_preserves_inner_breathing_without_negative_x() {
        let padded = clamp_and_pad_rects(
            &[rect(0.0, 0.0, 100.0, 20.0), rect(20.0, 20.0, 199.0, 40.0)],
            2.0,
            200.0,
        );
        assert_eq!(padded.len(), 2);
        assert_eq!(padded[0], rect(0.0, 0.0, 102.0, 20.0));
        assert_eq!(padded[1], rect(18.0, 20.0, 200.0, 40.0));
    }

    #[test]
    fn map_selection_to_blocks_covers_cjk_emoji_repeats_lists_tables_and_code() {
        // Single-block CJK + emoji (UTF-16 surrogate pair counts as 2 units).
        let cjk = [SelectionBlockText {
            text: "你好🙂世界",
            marker: None,
            gap_before: BlockGap::None,
        }];
        let mapped = map_selection_to_blocks(&cjk, "🙂世", Some(2));
        assert_eq!(mapped, vec![(0, 2..5)]);

        // Repeated substring disambiguated by start_utf16.
        let repeats = [
            SelectionBlockText {
                text: "alpha beta",
                marker: None,
                gap_before: BlockGap::None,
            },
            SelectionBlockText {
                text: "gamma beta",
                marker: None,
                gap_before: BlockGap::BlankLine,
            },
        ];
        assert_eq!(
            map_selection_to_blocks(&repeats, "beta", Some(6)),
            vec![(0, 6..10)]
        );
        assert_eq!(
            map_selection_to_blocks(&repeats, "beta", Some(18)),
            vec![(1, 6..10)]
        );

        // Multi-paragraph selection across blank line (\n\n).
        assert_eq!(
            map_selection_to_blocks(&repeats, "beta\n\ngam", Some(6)),
            vec![(0, 6..10), (1, 0..3)]
        );

        // List items with markers.
        let list = [
            SelectionBlockText {
                text: "first item",
                marker: Some("•"),
                gap_before: BlockGap::None,
            },
            SelectionBlockText {
                text: "second item",
                marker: Some("•"),
                gap_before: BlockGap::Newline,
            },
        ];
        assert_eq!(
            map_selection_to_blocks(&list, "• first item\n• sec", Some(0)),
            vec![(0, 0..10), (1, 0..3)]
        );

        // Table cells joined by '\t' and rows by '\n'.
        let table = [
            SelectionBlockText {
                text: "colA",
                marker: None,
                gap_before: BlockGap::None,
            },
            SelectionBlockText {
                text: "colB",
                marker: None,
                gap_before: BlockGap::Tab,
            },
            SelectionBlockText {
                text: "val1",
                marker: None,
                gap_before: BlockGap::Newline,
            },
            SelectionBlockText {
                text: "val2",
                marker: None,
                gap_before: BlockGap::Tab,
            },
        ];
        assert_eq!(
            map_selection_to_blocks(&table, "lA\tcolB\nval1\tva", Some(2)),
            vec![(0, 2..4), (1, 0..4), (2, 0..4), (3, 0..2)]
        );

        // Multi-line code block with internal '\n'.
        let code = [SelectionBlockText {
            text: "fn main() {\n    let x = 1;\n}",
            marker: None,
            gap_before: BlockGap::None,
        }];
        assert_eq!(
            map_selection_to_blocks(&code, "{\n    let x", Some(10)),
            vec![(0, 10..21)]
        );
    }

    #[test]
    fn map_selection_backtracks_newline_before_code_block_with_leading_newline() {
        let blocks = [
            SelectionBlockText {
                text: "Heading",
                marker: None,
                gap_before: BlockGap::None,
            },
            SelectionBlockText {
                text: "\nlet x = 1;",
                marker: None,
                gap_before: BlockGap::Newline,
            },
        ];
        assert_eq!(
            map_selection_to_blocks(&blocks, "Heading\n\nlet x = 1;", Some(0)),
            vec![(0, 0..7), (1, 0..11)]
        );
    }

    #[test]
    fn map_selection_handles_mixed_blocks_empty_cells_and_trailing_separators() {
        let doc = [
            SelectionBlockText {
                text: "Intro",
                marker: None,
                gap_before: BlockGap::None,
            },
            SelectionBlockText {
                text: "item one",
                marker: Some("•"),
                gap_before: BlockGap::BlankLine,
            },
            SelectionBlockText {
                text: "item two",
                marker: Some("•"),
                gap_before: BlockGap::Newline,
            },
            SelectionBlockText {
                text: "let y = 2;",
                marker: None,
                gap_before: BlockGap::BlankLine,
            },
            SelectionBlockText {
                text: "A",
                marker: None,
                gap_before: BlockGap::BlankLine,
            },
            SelectionBlockText {
                text: "",
                marker: None,
                gap_before: BlockGap::Tab,
            },
            SelectionBlockText {
                text: "C",
                marker: None,
                gap_before: BlockGap::Tab,
            },
            SelectionBlockText {
                text: "",
                marker: None,
                gap_before: BlockGap::Tab,
            },
            SelectionBlockText {
                text: "Outro",
                marker: None,
                gap_before: BlockGap::BlankLine,
            },
        ];
        let copied = "Intro\n\n• item one\n• item two\n\nlet y = 2;\n\nA\t\tC\t\n\nOutro";
        assert_eq!(
            map_selection_to_blocks(&doc, copied, Some(0)),
            vec![
                (0, 0..5),
                (1, 0..8),
                (2, 0..8),
                (3, 0..10),
                (4, 0..1),
                (6, 0..1),
                (8, 0..5),
            ]
        );

        // Trailing '\t' and '\n\n' do not drop the matched blocks.
        let single_cell_rows = [
            SelectionBlockText {
                text: "RowA",
                marker: None,
                gap_before: BlockGap::None,
            },
            SelectionBlockText {
                text: "RowB",
                marker: None,
                gap_before: BlockGap::Newline,
            },
        ];
        assert_eq!(
            map_selection_to_blocks(&single_cell_rows, "RowA\n\nRowB\n\n", Some(0)),
            vec![(0, 0..4), (1, 0..4)]
        );
        assert_eq!(
            map_selection_to_blocks(&single_cell_rows, "RowA\t", Some(0)),
            vec![(0, 0..4)]
        );
    }
}
