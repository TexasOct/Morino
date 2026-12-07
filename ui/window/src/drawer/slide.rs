//! Shared horizontal position for the drawer pages and tab indicator.

use std::{cell::RefCell, rc::Rc, time::Duration};

use nsh_core::prelude::*;

const DURATION: Duration = Duration::from_millis(180);

/// Position is in page units, not points, so resizing the drawer mid-slide
/// keeps the pages and the indicator aligned with their own viewports.
#[derive(Clone, Copy)]
pub struct Slide {
    selected: Memo<usize>,
    present: Memo<bool>,
    position: Memo<f32>,
}

impl Slide {
    pub fn new(selected: Memo<usize>, present: Memo<bool>) -> Self {
        let value = signal(selected.get_untracked() as f32);
        let task = Rc::new(RefCell::new(None::<nsh_core::element::Spawned<()>>));
        let cleanup_task = task.clone();
        cleanup(move || {
            if let Some(task) = cleanup_task.borrow_mut().take() {
                task.cancel();
            }
        });
        effect(move || {
            let destination = selected.get() as f32;
            let animate = present.get() && !reduce_motion();
            if let Some(previous) = task.borrow_mut().take() {
                previous.cancel();
            }
            let start = value.get_untracked();
            if !animate || start == destination {
                value.set(destination);
                return;
            }
            let started = nsh_core::time::now();
            let ticking = Rc::downgrade(&task);
            *task.borrow_mut() = Some(set_interval(Duration::from_millis(16), move || {
                let elapsed = nsh_core::time::now().saturating_duration_since(started);
                let t = (elapsed.as_secs_f32() / DURATION.as_secs_f32()).min(1.0);
                let next = if t == 1.0 {
                    destination
                } else {
                    start + (destination - start) * (1.0 - (1.0 - t).powi(3))
                };
                value.set(next);
                if t == 1.0
                    && let Some(ticking) = ticking.upgrade()
                    && let Some(task) = ticking.borrow_mut().take()
                {
                    task.cancel();
                }
            }));
        });
        let position = computed(move || {
            if !present.get() || reduce_motion() {
                selected.get() as f32
            } else {
                value.get()
            }
        });
        Self {
            selected,
            present,
            position,
        }
    }

    pub(super) fn position(self) -> f32 {
        self.position.get()
    }

    /// Mount in a relative, clipped viewport. Only intersecting pages paint;
    /// they remain mounted so switching back preserves scroll and local state.
    pub fn page(self, index: usize, child: impl IntoElement) -> View {
        let offset = move || index as f32 - self.position();
        let interactive = move || self.present.get() && self.selected.get() == index;
        view()
            .absolute()
            .top(px(0.0))
            .bottom(px(0.0))
            .left(move || relative(offset()))
            .w(relative(1.0))
            .flex_col()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .style_when(
                move || !self.present.get() || offset().abs() >= 1.0,
                |s| s.hidden(),
            )
            .pointer_events(move || {
                if interactive() {
                    PointerEvents::Auto
                } else {
                    PointerEvents::None
                }
            })
            .accessibility_elements_hidden(move || !interactive())
            .child(child)
    }
}
