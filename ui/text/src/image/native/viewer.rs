//! One owner-scoped full-overlay image viewer shared by transcript and draft attachments.
use std::{cell::Cell, rc::Rc, sync::Arc};

use nsh_base::{button, dialog};
use nsh_core::{
    TouchEvent, TouchPhase,
    element::{StyleRefinement, set_clipboard_image},
    prelude::*,
};
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space, typography};

use super::{ImageLabels, NativeRaster, NativeStatus, load};
use crate::image::{ImageRequest, Resolution};

mod geometry;
use geometry::Geometry;

#[derive(Clone)]
struct OverlayEntry(u64, Rc<dyn Fn() -> AnyElement>);

impl PartialEq for OverlayEntry {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

/// Window-root overlay portal so full-window image previews render directly inside
/// the active desktop window above all workspace panes and modal chrome.
#[derive(Clone, Copy)]
pub struct ImageOverlayHost {
    entry: Signal<Option<OverlayEntry>>,
    next_id: Signal<u64>,
}

impl ImageOverlayHost {
    /// Install an image overlay host into the current window context.
    pub fn install() -> Self {
        let host = Self {
            entry: signal(None),
            next_id: signal(1),
        };
        provide_context(host);
        host
    }

    /// Mount the portal container inside the window's top-level overlay stack.
    pub fn view(self) -> AnyElement {
        each(
            move || self.entry.get().into_iter().collect::<Vec<_>>(),
            |entry| entry.0,
            move |entry, _| entry.with_untracked(|entry| (entry.1)()),
        )
        .into_element()
    }

    fn show(self, render: Rc<dyn Fn() -> AnyElement>) -> u64 {
        let id = self.next_id.get_untracked();
        self.next_id.set(id.wrapping_add(1).max(1));
        self.entry.set(Some(OverlayEntry(id, render)));
        id
    }

    fn clear(self, id: u64) {
        if self
            .entry
            .with_untracked(|entry| entry.as_ref().is_some_and(|entry| entry.0 == id))
        {
            self.entry.set(None);
        }
    }
}

/// Mount directly in an open branch. Closing/removing that branch releases the
/// full-resolution lease and all viewer-local geometry and keyboard bindings.
pub fn mount_viewer(
    key: impl Into<String>,
    request: ImageRequest,
    labels: impl IntoReactive<ImageLabels>,
    close: impl Fn() + Clone + 'static,
) -> AnyElement {
    let key = key.into();
    let labels = labels.into_reactive();
    let labels = computed(move || labels.get());
    let name = request.label().to_owned();
    let state = load(request, Resolution::Full);

    if let Some(host) = use_context::<ImageOverlayHost>() {
        let overlay_key = key;
        let overlay_name = name;
        let overlay_close = close;
        let id = host.show(Rc::new(move || {
            build_overlay(
                overlay_key.clone(),
                overlay_name.clone(),
                state,
                labels,
                overlay_close.clone(),
                true,
            )
        }));
        cleanup(move || host.clear(id));
        return view().into_element();
    }

    let cancel = close.clone();
    let modal_close = close.clone();
    let modal_name = name.clone();
    let title = computed(move || {
        if modal_name.is_empty() {
            labels.get().preview
        } else {
            modal_name.clone()
        }
    });
    let modal_key = key.clone();
    dialog()
        .key(key)
        .test_id("image-viewer-modal")
        .label(move || title.get())
        .close_on_escape(true)
        .close_on_backdrop_press(true)
        .close_on_swipe(false)
        .on_cancel(cancel)
        .on_close(modal_close)
        .child(build_overlay(modal_key, name, state, labels, close, false))
        .into_element()
}

fn build_overlay(
    key: String,
    name: String,
    state: Signal<Option<Result<Arc<NativeRaster>, String>>>,
    labels: Memo<ImageLabels>,
    close: impl Fn() + Clone + 'static,
    in_portal: bool,
) -> AnyElement {
    octarium_ui_kit::occlusion::modal();

    let title = computed(move || {
        if name.is_empty() {
            labels.get().preview
        } else {
            name.clone()
        }
    });
    let geometry = signal(Geometry::default());
    let status = signal(NativeStatus::Loading);
    let ready = computed(move || state.with(|s| matches!(s, Some(Ok(_)))));
    let current_uri = computed(move || {
        state.with(|s| match s {
            Some(Ok(raster)) => Some(raster.uri.clone()),
            _ => None,
        })
    });
    let diagnostic = computed(move || {
        state.with(|s| match s {
            None => labels.get().loading,
            Some(Err(error)) => format!("{}: {error}", labels.get().unavailable),
            Some(Ok(_)) => match status.get() {
                NativeStatus::Loading => labels.get().loading,
                NativeStatus::Ready => String::new(),
                NativeStatus::Failed(error) => format!("{}: {error}", labels.get().unavailable),
            },
        })
    });
    let details = computed(move || {
        let metadata = state.with(|s| match s {
            Some(Ok(raster)) => raster.metadata.clone(),
            _ => String::new(),
        });
        format!(
            "{metadata}\n{}\n{} · {}",
            diagnostic.get(),
            labels.get().actual_size,
            labels.get().controls_hint
        )
    });

    let dragging = signal(false);
    let drag_origin = signal((0.0, 0.0));
    let touch_pinch_distance = Cell::new(None::<f32>);
    let canvas_origin = Rc::new(Cell::new((0.0_f32, 0.0_f32)));
    let layout_origin = Rc::clone(&canvas_origin);
    let context_open = signal(false);
    let focus_root = element_ref();
    let focused = Cell::new(false);

    if in_portal {
        let escape_close = close.clone();
        on_key_with(
            "escape",
            KeyOptions {
                when: nsh_core::keymap::When::Always,
                repeat: false,
                pass_through: false,
                ..Default::default()
            },
            move |_| {
                if !context_open.get_untracked() {
                    escape_close();
                }
            },
        );
    }
    on_key_with(
        "mod+c",
        KeyOptions {
            when: nsh_core::keymap::When::Always,
            repeat: false,
            pass_through: false,
            ..Default::default()
        },
        move |_| {
            if let Some(uri) = current_uri.get_untracked() {
                set_clipboard_image(uri.as_ref());
            }
        },
    );
    for shortcut in [
        "plus",
        "shift+plus",
        "minus",
        "0",
        "1",
        "left",
        "right",
        "up",
        "down",
    ] {
        on_key_with(
            shortcut,
            KeyOptions {
                when: nsh_core::keymap::When::Always,
                repeat: true,
                pass_through: false,
                ..Default::default()
            },
            move |key| {
                if !ready.get() {
                    return;
                }
                geometry.update(|g| match key {
                    "plus" | "shift+plus" => g.zoom(1.25, g.center()),
                    "minus" => g.zoom(0.8, g.center()),
                    "0" => g.initial(),
                    "1" => g.actual(),
                    "left" => g.drag_to((g.offset().0 + 40.0, g.offset().1)),
                    "right" => g.drag_to((g.offset().0 - 40.0, g.offset().1)),
                    "up" => g.drag_to((g.offset().0, g.offset().1 + 40.0)),
                    "down" => g.drag_to((g.offset().0, g.offset().1 - 40.0)),
                    _ => {}
                });
            },
        );
    }

    let backdrop_close = close.clone();
    let menu_close = close.clone();
    let canvas = view()
        .test_id("image-viewer-canvas")
        .element_ref(&focus_root)
        .focusable(true)
        .outline(px(0.0))
        .absolute()
        .inset_0()
        .overflow_hidden()
        .on_layout(move |bounds: &nsh_core::Bounds<Points>| {
            layout_origin.set((bounds.origin.x.0, bounds.origin.y.0));
            geometry.update(|g| g.resize(bounds.size.width.0, bounds.size.height.0));
            if !focused.replace(true) {
                focus_root.focus();
            }
        })
        .style_when(
            move || ready.get() && geometry.get().can_drag(),
            |s| s.cursor(Cursor::Grab),
        )
        .style_when(move || dragging.get(), |s| s.cursor(Cursor::Grabbing))
        .on_pinch(move |e: &PinchEvent| {
            if !ready.get() {
                return;
            }
            let delta = e.delta.0;
            if delta.is_finite() && delta != 0.0 {
                let factor = (1.0 + delta).clamp(0.25, 4.0);
                geometry.update(|g| g.zoom(factor, (e.position.x.0, e.position.y.0)));
            }
        })
        .on_wheel(move |e: &WheelEvent| {
            if !ready.get() {
                return;
            }
            let delta = e.delta.points(px(20.0)).y.0;
            if delta.is_finite() && delta != 0.0 {
                geometry.update(|g| {
                    g.zoom(
                        (-delta * 0.005).clamp(-1.0, 1.0).exp(),
                        (e.position.x.0, e.position.y.0),
                    )
                });
            }
        })
        .on_touch(move |e: &TouchEvent| {
            if !ready.get()
                || e.points.len() < 2
                || matches!(e.phase, TouchPhase::End | TouchPhase::Cancel)
            {
                touch_pinch_distance.set(None);
                return;
            }
            let a = e.points[0].page;
            let b = e.points[1].page;
            let distance = (a.x.0 - b.x.0).hypot(a.y.0 - b.y.0);
            if !distance.is_finite() || distance <= 1.0 {
                return;
            }
            if let Some(prev) = touch_pinch_distance.replace(Some(distance))
                && prev > 1.0
            {
                let factor = (distance / prev).clamp(0.25, 4.0);
                if (factor - 1.0).abs() > f32::EPSILON {
                    let origin = canvas_origin.get();
                    let mid = (
                        (a.x.0 + b.x.0) * 0.5 - origin.0,
                        (a.y.0 + b.y.0) * 0.5 - origin.1,
                    );
                    geometry.update(|g| g.zoom(factor, mid));
                }
            }
        })
        .claim_touches(TouchClaim::on_move().ask(move |r: &ClaimRequest| {
            let d = r.event.gesture.delta;
            if ready.get()
                && r.event.gesture.active_touches == 1
                && geometry.get().can_drag()
                && d.x.0.hypot(d.y.0) >= 4.0
            {
                r.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| {
            drag_origin.set(geometry.get().offset());
            dragging.set(true);
        })
        .on_responder_move(move |e: &ResponderEvent| {
            let origin = drag_origin.get();
            geometry.update(|g| {
                g.drag_to((
                    origin.0 + e.gesture.delta.x.0,
                    origin.1 + e.gesture.delta.y.0,
                ))
            });
        })
        .on_responder_release(move |_: &ResponderEvent| dragging.set(false))
        .on_responder_terminate(move |_: &ResponderEvent| dragging.set(false))
        .child(
            button()
                .test_id("image-viewer-backdrop")
                .accessibility_label(move || Some(labels.get().close.into()))
                .absolute()
                .inset_0()
                .bg(style::viewer_scrim())
                .on_press(backdrop_close),
        )
        .child(
            view()
                .pointer_events(PointerEvents::None)
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .p(px(space::LG))
                .style_when(move || diagnostic.get().is_empty(), |s| s.hidden())
                .child(
                    text(move || diagnostic.get())
                        .modern_type(typography::UI)
                        .text_color(style::color(ColorRole::Muted))
                        .number_of_lines(4u32),
                ),
        )
        .child(dynamic(move || {
            state.with(|s| match s {
                Some(Ok(raster)) => {
                    geometry.update(|g| g.open(raster.width, raster.height));
                    let lease = raster.clone();
                    image(raster.uri.clone())
                        .absolute()
                        .left(move || px(geometry.get().origin().0))
                        .top(move || px(geometry.get().origin().1))
                        .w(move || px(geometry.get().size().0))
                        .h(move || px(geometry.get().size().1))
                        .rounded(px(4.0))
                        .shadow_lg()
                        .object_fit(ResizeMode::Contain)
                        .on_load(
                            move |_: &nsh_core::Size<nsh_core::geometry::DevicePixels>| {
                                let _ = &lease;
                                status.set(NativeStatus::Ready);
                            },
                        )
                        .on_error(move |error: &str| {
                            status.set(NativeStatus::Failed(error.to_owned()))
                        })
                        .into_element()
                }
                _ => view().into_element(),
            })
        }));

    view()
        .key(key)
        .test_id("image-viewer")
        .label(move || title.get())
        .accessibility_description(move || details.get())
        .element_ref(&octarium_ui_kit::occlusion::region(|| true))
        .absolute()
        .inset_0()
        .z_index(45)
        .child(
            octarium_ui_kit::occlusion::context_menu(|_| {})
                .disabled(move || !ready.get())
                .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
                .on_open(move || context_open.set(true))
                .on_close(move || context_open.set(false))
                .popup_style(viewer_menu_card)
                .trigger(canvas)
                .child(when(|| true, octarium_ui_kit::occlusion::modal))
                .child(
                    view()
                        .flex_col()
                        .flex_none()
                        .min_w(px(dimension::MENU_MIN_WIDTH))
                        .child(viewer_menu_item(
                            "copy",
                            move || labels.get().copy,
                            move || current_uri.get().is_some(),
                            move || {
                                if let Some(uri) = current_uri.get_untracked() {
                                    set_clipboard_image(uri.as_ref());
                                }
                            },
                        ))
                        .child(octarium_ui_kit::menu::menu_separator())
                        .child(viewer_menu_item(
                            "plus",
                            move || labels.get().zoom_in,
                            move || ready.get() && geometry.get().can_zoom_in(),
                            move || geometry.update(|g| g.zoom(1.25, g.center())),
                        ))
                        .child(viewer_menu_item(
                            "minus",
                            move || labels.get().zoom_out,
                            move || ready.get() && geometry.get().can_zoom_out(),
                            move || geometry.update(|g| g.zoom(0.8, g.center())),
                        ))
                        .child(viewer_menu_item(
                            "image",
                            move || labels.get().actual_size,
                            move || ready.get(),
                            move || geometry.update(Geometry::actual),
                        ))
                        .child(viewer_menu_item(
                            "maximize",
                            move || labels.get().fit,
                            move || ready.get(),
                            move || geometry.update(Geometry::initial),
                        ))
                        .child(octarium_ui_kit::menu::menu_separator())
                        .child(viewer_menu_item(
                            "close",
                            move || labels.get().close,
                            || true,
                            menu_close,
                        )),
                ),
        )
        .into_element()
}

fn viewer_menu_card(style: StyleRefinement) -> StyleRefinement {
    style.modern_menu_card()
}

fn viewer_menu_item(
    icon_name: &'static str,
    label: impl Fn() -> String + Copy + 'static,
    enabled: impl Fn() -> bool + 'static,
    on_select: impl Fn() + 'static,
) -> impl IntoElement {
    let disabled = computed(move || !enabled());
    octarium_ui_kit::menu::reactive_menu_item(Some(icon_name), label)
        .disabled(move || disabled.get())
        .on_select(on_select)
}
