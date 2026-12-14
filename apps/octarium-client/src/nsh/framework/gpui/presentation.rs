//! GPUI-specific native sizing, overlay hit regions and keyboard custody.
use std::{collections::BTreeMap, rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_ui_theme::{
    native::{ClipScope, Presentation},
    occlusion::{CoverageObserver, FocusObserver, KeyboardRelease, KeyboardYield},
};

#[derive(Clone, Default)]
pub(super) struct Clips(pub(super) Vec<Memo<Option<[f32; 5]>>>);

/// Clip context is construction-local, not a new lifetime for retained bodies.
/// Restore it on unwind too, so sibling slots never inherit each other's clips.
pub(in crate::nsh) struct RestoreClips(Clips);
impl Drop for RestoreClips {
    fn drop(&mut self) {
        provide_context(self.0.clone());
    }
}

/// Deferred Dock rows must capture clipping before leaving the construction
/// scope, then enter it under their own retained owner (never a wrapper owner).
#[cfg(test)]
#[derive(Clone)]
pub(in crate::nsh) struct CapturedClips(Clips);
#[cfg(test)]
impl CapturedClips {
    pub(in crate::nsh) fn enter(&self) -> RestoreClips {
        let restore = RestoreClips(use_context::<Clips>().unwrap_or_default());
        provide_context(self.0.clone());
        restore
    }
}

#[cfg(test)]
pub(in crate::nsh) fn capture_clips() -> Option<CapturedClips> {
    use_context::<Presentation>().map(|_| CapturedClips(use_context::<Clips>().unwrap_or_default()))
}

fn measured(element: ElementRef) -> Signal<Option<[f32; 4]>> {
    // Measure at display rate only while the slot is settling. An unchanged slot
    // re-polls at half rate instead of waking the engine 60 times a second.
    const FAST: Duration = Duration::from_millis(16);
    const SETTLED: Duration = Duration::from_millis(33);
    const FAST_TICKS: u32 = 12;
    let legacy = octarium_ui_terminal::perf::legacy();
    let bounds = signal(None::<[f32; 4]>);
    spawn(async move {
        let mut quiet = 0u32;
        loop {
            octarium_ui_terminal::perf::count(octarium_ui_terminal::perf::Counter::MeasureTick);
            let next = element.measure().await.map(|m| {
                [
                    m.page.x.0,
                    m.page.y.0,
                    m.frame.size.width.0,
                    m.frame.size.height.0,
                ]
            });
            if next.is_some() {
                octarium_ui_terminal::perf::count(
                    octarium_ui_terminal::perf::Counter::MeasureResolved,
                );
            }
            if bounds.get() != next {
                bounds.set(next);
                quiet = 0;
            } else {
                quiet = quiet.saturating_add(1);
            }
            timer(if legacy || quiet < FAST_TICKS {
                FAST
            } else {
                SETTLED
            })
            .await;
        }
    });
    bounds
}

// Passed from the Rust launcher, never decoded from UI/JS props.
impl nsh_core::element::Props for super::native::FocusGate {
    fn spec(_: &mut nsh_core::element::TsTypes) -> Vec<nsh_core::element::PropSpec> {
        Vec::new()
    }

    fn initial() -> Self {
        Self::default()
    }

    fn set(
        &mut self,
        name: &str,
        value: Option<nsh_core::element::AnyValue>,
    ) -> Result<bool, nsh_core::element::PropError> {
        ().set(name, value)
    }

    fn set_slot(&mut self, _: &str, _: Option<Slot>) -> bool {
        false
    }

    fn set_children(&mut self, _: Children) -> bool {
        false
    }
}

pub(in crate::nsh) fn install(focus_gate: super::native::FocusGate) {
    super::native::install_edit_menu();
    provide_context(FocusObserver(Rc::new(move |blocked| {
        focus_gate.set_blocked(blocked);
    })));
    let covers = signal(BTreeMap::<usize, Option<[f32; 4]>>::new());
    provide_context(CoverageObserver(Rc::new(move |id, region| {
        untracked(|| {
            if let Some(mut current) = covers.try_get() {
                match region {
                    Some(region) => {
                        current.insert(id, region);
                    }
                    None => {
                        current.remove(&id);
                    }
                }
                covers.try_set(current);
            }
        });
    })));
    provide_context(KeyboardRelease {
        take: Rc::new(super::native::release_keyboard),
        give_back: Rc::new(super::native::give_back_keyboard),
    });
    provide_context(KeyboardYield(Rc::new(super::native::yield_keyboard)));
    provide_context(ClipScope(Rc::new(|element, radius, child| {
        let inherited = use_context::<Clips>().unwrap_or_default();
        let bounds = measured(element);
        let clip = computed(move || bounds.get().map(|b| [b[0], b[1], b[2], b[3], radius()]));
        let mut clips = inherited.clone();
        clips.0.push(clip);
        let _restore = RestoreClips(inherited);
        provide_context(clips);
        // Actions, tab metadata and body must share the retained row's owner.
        // A logical `when`, even permanently true, would create a child owner.
        child()
    })));
    provide_context(Presentation(Rc::new(move |native, slot| {
        let element = element_ref();
        // Measurements resolve after commit; at most one query per owner is outstanding.
        let bounds = measured(element);
        let clips = use_context::<Clips>().unwrap_or_default();
        slot.relative().element_ref(&element)
            .child(
                native
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .w(px(0.))
                    .h(px(0.))
                    .prop("gpuiLayout", move || {
                        octarium_ui_terminal::perf::count(
                            octarium_ui_terminal::perf::Counter::LayoutProp,
                        );
                        let bounds = bounds.get();
                        let holes = bounds
                            .map(|b| {
                                covers.with(|covers| {
                                    covers
                                        .values()
                                        .filter_map(|r| r.as_ref())
                                        .map(|r| [r[0] - b[0], r[1] - b[1], r[2], r[3]])
                                        .collect::<Vec<_>>()
                                })
                            })
                            .unwrap_or_default();
                        // A modal blocks background input, not all background
                        // pixels. Only measured cards cut holes in native paint.
                        let input_blocked = covers.with(|covers| covers.values().any(Option::is_none));
                        let clips = bounds.and_then(|b| {
                            clips
                                .0
                                .iter()
                                .map(|clip| {
                                    clip.get()
                                        .map(|r| [r[0] - b[0], r[1] - b[1], r[2], r[3], r[4]])
                                })
                                .collect::<Option<Vec<_>>>()
                        });
                        serde_json::json!({"bounds": bounds, "holes": holes, "clips": clips, "inputBlocked": input_blocked})
                    }),
            )
            .into_element()
    })));
}
