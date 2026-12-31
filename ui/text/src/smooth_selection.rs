//! Smooth rounded text-selection primitives built on NSH's public
//! `Text::on_text_layout` (`TextGeometry::range_rects`) and `View::selectable`.
//!
//! Native selection gestures, copy, select-all, context menus, and mobile
//! teardrop handles remain 100% native while a strictly `.inset_0()` canvas
//! behind each text node renders Ryan's unified rounded polygon with damped
//! spring edge transitions.

use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use nsh_core::{
    Color, TextGeometry,
    element::{Spawned, Text},
    prelude::*,
};

use morino_ui_kit::style;

use crate::selection_shape::{
    BlockGap, SelectionBlockText, SelectionShapeConfig, SmoothSelectionAnimator,
    build_selection_outlines, clamp_and_pad_rects, hidden_native_selection_hsla,
    map_selection_to_blocks, paint_selection_outlines,
};

mod highlight;
mod markdown;

pub use self::markdown::{
    SmoothMarkdown, SmoothMarkdownCopyCodeEvent, SmoothMarkdownEvent, SmoothMarkdownImageEvent,
    SmoothMarkdownLinkEvent, SmoothMarkdownProps,
};

/// Cached layout metrics retained across `dynamic` in-place `<Text>`
/// reconciliations where NSH skips re-emitting `TextLayout` for unchanged nodes.
#[derive(Clone)]
pub(crate) struct RetainedSlotLayout {
    pub plain_text: String,
    pub geometry: TextGeometry,
    pub copied_to_source: Option<(Vec<u32>, Vec<u32>)>,
    pub box_width: f32,
}

/// Shared per-`<Text>` selection highlight slot backed by an on-demand
/// spring animation loop (zero idle timers when no selection is animating).
#[derive(Clone)]
pub(crate) struct SmoothTextSlot {
    geometry: Rc<RefCell<Option<TextGeometry>>>,
    plain_text: Rc<RefCell<String>>,
    copied_to_source: Rc<RefCell<Option<(Vec<u32>, Vec<u32>)>>>,
    box_width: Rc<Cell<f32>>,
    active_range: Rc<RefCell<Option<Range<u32>>>>,
    animator: Rc<RefCell<SmoothSelectionAnimator>>,
    paint_rev: Signal<u64>,
    anim_task: Rc<RefCell<Option<Spawned<()>>>>,
    last_tick: Rc<Cell<Instant>>,
    config: SelectionShapeConfig,
}

impl SmoothTextSlot {
    pub(crate) fn new(config: SelectionShapeConfig) -> Self {
        let anim_task: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));
        let cleanup_task = anim_task.clone();
        cleanup(move || {
            if let Some(task) = cleanup_task.borrow_mut().take() {
                task.cancel();
            }
        });
        Self {
            geometry: Rc::new(RefCell::new(None)),
            plain_text: Rc::new(RefCell::new(String::new())),
            copied_to_source: Rc::new(RefCell::new(None)),
            box_width: Rc::new(Cell::new(0.0)),
            active_range: Rc::new(RefCell::new(None)),
            animator: Rc::new(RefCell::new(SmoothSelectionAnimator::default())),
            paint_rev: signal(0u64),
            anim_task,
            last_tick: Rc::new(Cell::new(Instant::now())),
            config,
        }
    }

    pub(crate) fn plain_text(&self) -> String {
        self.plain_text.borrow().clone()
    }

    pub(crate) fn set_fallback_text(&self, text: impl Into<String>) {
        let mut slot = self.plain_text.borrow_mut();
        if self.geometry.borrow().is_none() {
            *slot = text.into();
        }
    }

    pub(crate) fn snapshot_layout(&self) -> Option<RetainedSlotLayout> {
        let geo = self.geometry.borrow().clone()?;
        Some(RetainedSlotLayout {
            plain_text: self.plain_text.borrow().clone(),
            geometry: geo,
            copied_to_source: self.copied_to_source.borrow().clone(),
            box_width: self.box_width.get(),
        })
    }

    pub(crate) fn seed_layout(&self, cached: RetainedSlotLayout) {
        *self.geometry.borrow_mut() = Some(cached.geometry);
        *self.plain_text.borrow_mut() = cached.plain_text;
        *self.copied_to_source.borrow_mut() = cached.copied_to_source;
        self.box_width.set(cached.box_width);
    }

    fn compute_rects(&self, range: Option<&Range<u32>>) -> Vec<crate::selection_shape::SelectionRect> {
        let Some(range) = range.filter(|r| r.start < r.end) else {
            return Vec::new();
        };
        let Some(geo) = self.geometry.borrow().clone() else {
            return Vec::new();
        };
        let source_range = if let Some((starts, ends)) = self.copied_to_source.borrow().as_ref() {
            let a = (range.start as usize).min(starts.len());
            let b = (range.end as usize).min(ends.len());
            if a >= b {
                return Vec::new();
            }
            starts[a]..ends[b - 1]
        } else {
            range.clone()
        };
        let raw: Vec<_> = geo
            .range_rects(source_range)
            .into_iter()
            .map(crate::selection_shape::SelectionRect::from_bounds)
            .collect();
        clamp_and_pad_rects(&raw, self.config.pad_x, self.box_width.get())
    }

    fn bump_rev(&self) {
        if let Some(rev) = self.paint_rev.try_get() {
            self.paint_rev.try_set(rev.wrapping_add(1));
        }
    }

    fn ensure_anim_loop(&self) {
        if !self.animator.borrow().is_animating() || self.anim_task.borrow().is_some() {
            return;
        }
        let owner = Owner::current();
        let animator = self.animator.clone();
        let last_tick = self.last_tick.clone();
        let paint_rev = self.paint_rev;
        let anim_task = self.anim_task.clone();
        let task = spawn(async move {
            loop {
                timer(Duration::from_millis(16)).await;
                if !owner.is_live() {
                    break;
                }
                let now = Instant::now();
                let dt = now.duration_since(last_tick.get()).as_secs_f32();
                last_tick.set(now);
                let still_animating = {
                    let mut anim = animator.borrow_mut();
                    if !anim.is_animating() {
                        false
                    } else {
                        let _ = anim.step(dt);
                        anim.is_animating()
                    }
                };
                if let Some(rev) = paint_rev.try_get() {
                    paint_rev.try_set(rev.wrapping_add(1));
                }
                if !still_animating {
                    break;
                }
            }
            anim_task.borrow_mut().take();
        });
        *self.anim_task.borrow_mut() = Some(task);
    }

    pub(crate) fn on_text_layout(&self, geo: &TextGeometry) {
        let lines = geo.lines();
        let has_attachment = lines.iter().any(|l| l.text.contains('\u{FFFC}'));
        let rebuilt = if !has_attachment {
            let mut out = String::new();
            for line in &lines {
                out.push_str(&line.text);
            }
            *self.copied_to_source.borrow_mut() = None;
            out
        } else {
            let mut out = String::new();
            let mut starts = Vec::new();
            let mut ends = Vec::new();
            for line in &lines {
                let mut src_at = line.start;
                for ch in line.text.chars() {
                    let w = ch.len_utf16() as u32;
                    if ch != '\u{FFFC}' {
                        out.push(ch);
                        for u in 0..w {
                            starts.push(src_at + u);
                            ends.push(src_at + u + 1);
                        }
                    }
                    src_at += w;
                }
            }
            *self.copied_to_source.borrow_mut() = Some((starts, ends));
            out
        };
        *self.geometry.borrow_mut() = Some(geo.clone());
        *self.plain_text.borrow_mut() = rebuilt;
        let active = self.active_range.borrow().clone();
        if active.is_some() {
            let rects = self.compute_rects(active.as_ref());
            self.animator.borrow_mut().set_target(rects, false);
            self.bump_rev();
        }
    }

    pub(crate) fn on_layout_width(&self, width: f32) {
        let prev = self.box_width.replace(width);
        if (prev - width).abs() > 0.5 && self.active_range.borrow().is_some() {
            let active = self.active_range.borrow().clone();
            let rects = self.compute_rects(active.as_ref());
            self.animator.borrow_mut().set_target(rects, false);
            self.bump_rev();
        }
    }

    pub(crate) fn set_range(&self, range: Option<Range<u32>>, animate: bool) {
        let normalized = range.filter(|r| r.start < r.end);
        {
            let mut active = self.active_range.borrow_mut();
            if *active == normalized {
                return;
            }
            *active = normalized.clone();
        }
        let rects = self.compute_rects(normalized.as_ref());
        let animate_now = animate && !reduce_motion();
        if animate_now {
            self.last_tick.set(Instant::now());
        }
        self.animator.borrow_mut().set_target(rects, animate_now);
        self.bump_rev();
        if animate_now {
            self.ensure_anim_loop();
        }
    }

    pub(crate) fn wrap_text(&self, text_el: Text, shrink_wrap: bool) -> View {
        let layout_slot = self.clone();
        let width_slot = self.clone();
        let paint_rev = self.paint_rev;
        let animator = self.animator.clone();
        let draw_config = SelectionShapeConfig {
            pad_x: 0.0,
            ..self.config
        };
        let highlight_layer = canvas(move || {
            paint_rev.get();
            let rects = animator.borrow().current_rects();
            if rects.is_empty() {
                return Painter::new();
            }
            let outlines = build_selection_outlines(&rects, draw_config);
            paint_selection_outlines(Painter::new(), &outlines, style::text_selection_hsla(), None)
        })
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::None);

        let text_with_layout = text_el.on_text_layout(move |geo: &TextGeometry| {
            layout_slot.on_text_layout(geo);
        });

        view()
            .relative()
            .when(!shrink_wrap, |v| v.w_full())
            .min_w(px(0.0))
            .on_layout(move |bounds: &Bounds<Points>| {
                width_slot.on_layout_width(bounds.size.width.0);
            })
            .child(highlight_layer)
            .child(text_with_layout)
    }
}

/// Props for [`SmoothText`].
#[derive(Clone, Copy, PartialEq, Props)]
pub struct SmoothTextProps {
    /// Text content to display.
    pub text: Prop<SharedString>,
    /// Optional Tailwind class names applied to the inner `<Text>`.
    pub text_class: Prop<Option<SharedString>>,
    /// Optional font size override in points.
    pub font_size: Prop<Option<f32>>,
    /// Optional line height override in points.
    pub line_height: Prop<Option<f32>>,
    /// Optional font family CSS stack override.
    pub font_family: Prop<Option<SharedString>>,
    /// Optional numeric font weight override (e.g. 400, 480, 600).
    pub font_weight: Prop<Option<u16>>,
    /// Uses monospace editor corner-radius tuning when true.
    #[prop(default)]
    pub mono: Prop<bool>,
    /// Avoids forcing full width so horizontal `<Scroll>` measures natural width.
    #[prop(default)]
    pub shrink_wrap: Prop<bool>,
    /// Enables native text selection with rounded polygon painting.
    #[prop(default = true)]
    pub selectable: Prop<bool>,
}

/// Selectable text primitive that keeps native gestures/copy/handles while
/// drawing Ryan's unified rounded polygon selection highlight behind the text.
#[component]
pub fn SmoothText(props: SmoothTextProps) -> impl IntoElement {
    let config = if props.mono.get_untracked() {
        SelectionShapeConfig::EDITOR
    } else {
        SelectionShapeConfig::default()
    };
    let slot = SmoothTextSlot::new(config);
    slot.set_fallback_text(props.text.get_untracked().as_ref());

    let selection_slot = slot.clone();
    let text_prop = props.text;
    let text_class = props.text_class;
    let font_size = props.font_size;
    let line_height = props.line_height;
    let font_family = props.font_family;
    let font_weight = props.font_weight;
    let selectable = props.selectable;
    let shrink_wrap = props.shrink_wrap.get_untracked();

    let inner_text = text(move || text_prop.get().to_string())
        .when(!shrink_wrap, |t| t.w_full())
        .min_w(px(0.0))
        .app_class(move || text_class.get().unwrap_or_default())
        .style_when(
            move || font_size.get().is_some(),
            move |s| s.text_size(move || px(font_size.get().unwrap_or(14.0))),
        )
        .style_when(
            move || line_height.get().is_some(),
            move |s| s.line_height(move || px(line_height.get().unwrap_or(20.0))),
        )
        .style_when(
            move || font_family.get().is_some(),
            move |s| {
                s.font_family(move || {
                    font_family
                        .get()
                        .map(|f| f.to_string())
                        .unwrap_or_default()
                })
            },
        )
        .style_when(
            move || font_weight.get().is_some(),
            move |s| s.font_weight(FontWeight(font_weight.get().unwrap_or(400))),
        );

    view()
        .relative()
        .when(!shrink_wrap, |v| v.w_full())
        .min_w(px(0.0))
        .selectable(selectable)
        .selection_color(move || {
            if selectable.get() {
                hidden_native_selection_hsla(style::is_touch_layout())
            } else {
                Color::TRANSPARENT.into()
            }
        })
        .on_text_selection_change(move |e: &TextSelectionEvent| {
            if e.text.is_empty() {
                selection_slot.set_range(None, true);
                return;
            }
            let current_plain = selection_slot.plain_text();
            let fallback = text_prop.get_untracked();
            let source = if current_plain.is_empty() {
                fallback.as_ref()
            } else {
                current_plain.as_str()
            };
            let blocks = [SelectionBlockText {
                text: source,
                marker: None,
                gap_before: BlockGap::None,
            }];
            let mapped = map_selection_to_blocks(&blocks, &e.text, e.start);
            let range = mapped
                .into_iter()
                .find(|(idx, _)| *idx == 0)
                .map(|(_, r)| r);
            selection_slot.set_range(range, true);
        })
        .child(slot.wrap_text(inner_text, shrink_wrap))
}

#[cfg(test)]
mod tests;
