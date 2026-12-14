//! Mount the existing AppKit component in a GPUI Fast native surface.
//! This deliberately does not translate NSTextView/Grid input into GPUI input.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use nsh_platform_gpui::{
    NativeComponent,
    gpui::{
        AnyElement, AnyWindowHandle, App, AsyncApp, Bounds, Pixels, Window,
        WindowCompositionSurface,
    },
};
use objc2::rc::Retained;
use objc2_app_kit::{NSAutoresizingMaskOptions, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use octarium_client::nsh::native::NativeView as AppKitComponent;

mod coverage;
mod edit;
mod handoff;
mod keyboard;
pub(super) mod lifecycle;
pub(super) mod overlay;
pub(super) mod placement;
use lifecycle::{Event, record};

/// Shared by the NSH root and every AppKit host in its GPUI window. The
/// native thread must not decide custody from a possibly stale mount prop.
#[derive(Clone, Default)]
pub struct FocusGate(Arc<AtomicBool>);

impl PartialEq for FocusGate {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl FocusGate {
    pub(super) fn set_blocked(&self, blocked: bool) {
        self.0.store(blocked, Ordering::Release);
    }

    fn blocked(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

pub struct Host {
    host: Box<dyn AppKitComponent>,
    surface: Option<Surface>,
    scale: f32,
    keyboard: Option<keyboard::Keyboard>,
    focus_blocked: bool,
    focus_gate: Option<FocusGate>,
    placed: bool,
    placement: placement::Placement,
    coverage: Option<coverage::Coverage>,
    managed: bool,
    managed_bounds: Option<Bounds<Pixels>>,
    anchor: Option<Bounds<Pixels>>,
    context: Option<nsh_platform_gpui::ComponentContext>,
}

struct Surface {
    surface: WindowCompositionSurface,
    window: AnyWindowHandle,
    cx: AsyncApp,
}

impl Host {
    pub fn new(host: Box<dyn AppKitComponent>) -> Self {
        record(Event::HostCreated);
        handoff::mounted(host.view());
        Self {
            host,
            surface: None,
            scale: 1.0,
            keyboard: None,
            focus_blocked: false,
            focus_gate: None,
            placed: false,
            placement: placement::Placement::default(),
            coverage: None,
            managed: false,
            managed_bounds: None,
            anchor: None,
            context: None,
        }
    }

    pub fn with_context(mut self, context: nsh_platform_gpui::ComponentContext) -> Self {
        self.context = Some(context);
        self
    }

    pub fn with_focus_gate(mut self, gate: FocusGate) -> Self {
        self.focus_gate = Some(gate);
        self
    }

    fn mount(&mut self, window: &Window, cx: &App) {
        self.scale = window.scale_factor();
        if self.surface.is_some() {
            return;
        }
        let surface = window
            .enable_window_composition()
            .and_then(|composition| composition.create_native_surface())
            .expect("GPUI Fast native composition is required for Octarium's AppKit input hosts");
        record(Event::SurfaceCreated);
        // Keep cleanup ownership even if getting the platform handle fails.
        let owned = Surface {
            surface,
            window: window.window_handle(),
            cx: cx.to_async(),
        };
        let platform = owned.surface.platform_surface().expect("native surface");
        let handle = platform.platform_handle().expect("native surface handle");
        let address = *handle
            .downcast_ref::<usize>()
            .expect("GPUI Fast macOS native surface provides an NSView pointer");
        assert_ne!(address, 0, "GPUI Fast returned a null native surface");
        // SAFETY: the macOS composition attachment documents this handle as an
        // NSView pointer. We retain a borrowed view; Surface owns its lifetime.
        let parent =
            unsafe { Retained::retain(address as *mut NSView) }.expect("retained native surface");
        overlay::configure(&parent);
        let view = self.host.view();
        // Placement sizes both the attachment and its input view explicitly.
        // AppKit autoresizing would apply a later composition-frame delta a
        // second time, after the input view already received its target size.
        view.setAutoresizingMask(NSAutoresizingMaskOptions(0));
        view.setFrame(parent.bounds());
        parent.addSubview(&view);
        let focus_gate = self.focus_gate.clone();
        let key_focus_gate = self.focus_gate.clone();
        self.keyboard = Some(keyboard::Keyboard::with_key_handler(
            view,
            move |host, event| {
                handoff::on_left_mouse_down(
                    host,
                    event,
                    focus_gate.as_ref().is_some_and(FocusGate::blocked),
                );
            },
            move |host| {
                handoff::sync_native_responder(
                    host,
                    key_focus_gate.as_ref().is_some_and(FocusGate::blocked),
                );
            },
        ));
        self.coverage = Some(coverage::Coverage::new(parent));
        platform.set_visible(false).expect("hide unplaced host");
        self.surface = Some(owned);
    }

    fn place_managed(&mut self) {
        // Backend placement supplies the endpoint's real window-space origin
        // and hidden-ancestor state. Measurement supplies only its slot's size.
        let bounds = self
            .anchor
            .zip(self.managed_bounds)
            .map(|(anchor, slot)| Bounds::new(anchor.origin, slot.size));
        self.place(bounds);
    }

    fn place(&mut self, bounds: Option<Bounds<Pixels>>) {
        octarium_ui_terminal::perf::count(octarium_ui_terminal::perf::Counter::Place);
        self.placed =
            bounds.is_some_and(|b| f32::from(b.size.width) > 0.0 && f32::from(b.size.height) > 0.0);
        let Some(surface) = &self.surface else {
            return;
        };
        let platform = surface.surface.platform_surface().expect("native surface");
        let Some(bounds) =
            bounds.filter(|b| f32::from(b.size.width) > 0.0 && f32::from(b.size.height) > 0.0)
        else {
            if self.placement.visibility_changed(false) {
                platform
                    .set_visible(false)
                    .expect("hide parked native host");
                if let Some(coverage) = &mut self.coverage {
                    coverage.set_active(false);
                }
            }
            return;
        };
        let size = [f32::from(bounds.size.width), f32::from(bounds.size.height)];
        if self.managed {
            self.coverage
                .as_ref()
                .expect("mounted native coverage")
                .set_visual_size(size);
        }
        if self
            .placement
            .bounds_changed(bounds.to_device_pixels(self.scale))
        {
            // NSH's ordinary slot owns GPUI hitboxes. Register only the native
            // anchor, not a full rectangular barrier above menus and dialogs.
            // Coverage expands the actual AppKit frame without changing GPUI's
            // cached input bounds or the native press/capture identity.
            let input = if self.managed {
                Bounds::new(
                    bounds.origin,
                    nsh_platform_gpui::gpui::size(
                        nsh_platform_gpui::gpui::px(0.),
                        nsh_platform_gpui::gpui::px(0.),
                    ),
                )
            } else {
                bounds
            };
            platform
                .set_bounds(input.to_device_pixels(self.scale))
                .expect("position native host");
        }
        if self.placement.size_changed(size) {
            self.host.view().setFrame(NSRect::new(
                NSPoint::new(0., 0.),
                NSSize::new(f64::from(size[0]), f64::from(size[1])),
            ));
        }
        if self.placement.visibility_changed(true) {
            if let Some(coverage) = &mut self.coverage {
                coverage.set_active(true);
            }
            platform.set_visible(true).expect("show placed native host");
        }
    }
}

impl NativeComponent for Host {
    fn render(&mut self, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        self.mount(window, cx);
        // NSH may rebuild menus when chrome changes. Native prepaint follows
        // chrome rendering, so repair the current items, never a stale snapshot.
        edit::install();
        if self.managed
            && self.placed
            && let (Some(coverage), Some(anchor)) = (&self.coverage, self.anchor)
        {
            let regions = coverage.input_rects();
            // Native regions exclude NSH hover handling without consuming or
            // replaying original AppKit mouse events.
            for r in regions {
                window.insert_hitbox(
                    Bounds::new(
                        anchor.origin
                            + nsh_platform_gpui::gpui::point(
                                nsh_platform_gpui::gpui::px(r[0]),
                                nsh_platform_gpui::gpui::px(r[1]),
                            ),
                        nsh_platform_gpui::gpui::size(
                            nsh_platform_gpui::gpui::px(r[2]),
                            nsh_platform_gpui::gpui::px(r[3]),
                        ),
                    ),
                    nsh_platform_gpui::gpui::HitboxBehavior::BlockMouse,
                );
            }
        }
        None
    }

    fn placed(&mut self, bounds: Option<Bounds<Pixels>>) {
        let changed = self.anchor != bounds;
        self.anchor = bounds;
        if self.managed {
            self.place_managed();
        } else {
            self.place(bounds);
        }
        // Placement follows native prepaint. One new frame brings exclusion
        // hitboxes to the new anchor, including a newly mounted/visible host.
        if changed
            && self.managed
            && let Some(context) = &self.context
        {
            context.redraw();
        }
    }

    fn set_prop(
        &mut self,
        name: &str,
        value: Option<&serde_json::Value>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.mount(window, cx);
        if name == "gpuiLayout" {
            self.managed = true;
            let clips = value
                .and_then(|v| v.get("clips"))
                .and_then(|v| serde_json::from_value::<Vec<[f32; 5]>>(v.clone()).ok())
                .filter(|clips| {
                    clips.iter().all(|r| {
                        r.iter().all(|v| v.is_finite()) && r[2] >= 0. && r[3] >= 0. && r[4] >= 0.
                    })
                });
            self.managed_bounds = value
                .and_then(|v| v.get("bounds"))
                .and_then(|v| serde_json::from_value::<[f32; 4]>(v.clone()).ok())
                .filter(|b| clips.is_some() && b.iter().all(|v| v.is_finite()))
                .map(|b| {
                    Bounds::new(
                        nsh_platform_gpui::gpui::point(
                            nsh_platform_gpui::gpui::px(b[0]),
                            nsh_platform_gpui::gpui::px(b[1]),
                        ),
                        nsh_platform_gpui::gpui::size(
                            nsh_platform_gpui::gpui::px(b[2]),
                            nsh_platform_gpui::gpui::px(b[3]),
                        ),
                    )
                });
            let holes = value
                .and_then(|v| v.get("holes"))
                .and_then(|v| serde_json::from_value::<Vec<[f32; 4]>>(v.clone()).ok())
                .unwrap_or_default();
            if let (Some(coverage), Some(bounds)) = (&mut self.coverage, self.managed_bounds)
                && f32::from(bounds.size.width) > 0.0
                && f32::from(bounds.size.height) > 0.0
            {
                coverage.update(
                    [f32::from(bounds.size.width), f32::from(bounds.size.height)],
                    &holes,
                    clips.as_deref().unwrap_or_default(),
                    value
                        .and_then(|v| v.get("inputBlocked"))
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                );
            }
            self.place_managed();
            return;
        }
        if name == "focusBlocked" || name == "occluded" {
            self.focus_blocked = value.and_then(serde_json::Value::as_bool).unwrap_or(false);
        }
        // Overlay composition owns coverage. A focus lease only rejects stale
        // programmatic focus; it never hides the whole native attachment.
        self.host.set_prop(name, value);
    }

    fn command(&mut self, name: &str, args: &serde_json::Value, window: &mut Window, cx: &mut App) {
        // Commands can arrive while hidden, without a render callback.
        self.mount(window, cx);
        // A late queued focus request must not steal focus from a popup or
        // resurrect a parked pane. Other protocol commands retain their custody.
        if name == "restoreFocus"
            && (!self.placed
                || self.focus_blocked
                || self.focus_gate.as_ref().is_some_and(FocusGate::blocked))
        {
            return;
        }
        self.host.command(name, args);
    }
}

/// A menu opened over a native editor takes the keyboard from it (see
/// [`octarium_ui_kit::occlusion::KeyboardRelease`]).
pub(super) fn release_keyboard() {
    handoff::release_on_main();
}

/// The counterpart of [`release_keyboard`], run when the overlay closes.
pub(super) fn give_back_keyboard() {
    handoff::give_back_on_main();
}

/// Permanently moves native `firstResponder` onto the surface when an inline
/// non-overlay field gains keyboard focus.
pub(super) fn yield_keyboard() {
    handoff::yield_on_main();
}

/// Repairs the stock Edit menu selectors even before a native component renders.
pub(super) fn install_edit_menu() {
    edit::install_on_main();
}

impl Drop for Host {
    fn drop(&mut self) {
        record(Event::HostDropped);
        // Detach our view before releasing GPUI's parent. Terminal's own Drop
        // still runs and emits Dispose through the original frame protocol.
        self.keyboard.take();
        let view = self.host.view();
        handoff::unmounted(&view);
        view.removeFromSuperview();
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        record(Event::SurfaceDropped);
        if let Ok(platform) = self.surface.platform_surface() {
            let _ = platform.set_visible(false);
        }
        // A component may be dropped while GPUI's app is borrowed. Match the
        // backend's deferred native-surface teardown rather than reenter App.
        let surface = self.surface.clone();
        let window = self.window;
        record(Event::RemovalScheduled);
        self.cx
            .spawn(async move |cx| {
                let result = window.update(cx, |_, window, _| {
                    window
                        .enable_window_composition()?
                        .remove_surface(surface.id())
                });
                record(match result {
                    Ok(Ok(())) => Event::Removed,
                    Ok(Err(_)) => Event::RemoveFailed,
                    Err(_) => Event::WindowUnavailable,
                });
            })
            .detach();
    }
}

#[cfg(feature = "gpui-probes")]
pub(super) mod probe_support {
    use objc2::rc::Retained;
    use objc2::runtime::AnyClass;
    use objc2_app_kit::{NSEvent, NSMenu, NSView};
    use objc2_quartz_core::CAMetalLayer;

    use super::{FocusGate, coverage, edit, keyboard, overlay};

    pub fn keyboard_route(host: &NSView, event: &NSEvent) -> bool {
        keyboard::route(host, event)
    }

    pub struct ProbeKeyboard {
        _keyboard: keyboard::Keyboard,
    }

    impl ProbeKeyboard {
        pub fn new(view: Retained<NSView>, on_click: impl Fn(&NSView, &NSEvent) + 'static) -> Self {
            Self {
                _keyboard: keyboard::Keyboard::new(view, on_click),
            }
        }
    }

    pub fn install_edit_in(menu: &NSMenu) {
        edit::install_in(menu);
    }

    pub fn overlay_layer(attachment: &NSView) -> Option<Retained<CAMetalLayer>> {
        overlay::layer(attachment)
    }

    pub fn overlay_layer_of_class(
        attachment: &NSView,
        class: &AnyClass,
    ) -> Option<Retained<CAMetalLayer>> {
        overlay::layer_of_class(attachment, class)
    }

    pub fn overlay_limit(layer: Option<Retained<CAMetalLayer>>) {
        overlay::limit(layer);
    }

    pub fn install_presentation(gate: FocusGate) {
        super::super::presentation::install(gate);
    }

    pub struct Coverage(coverage::Coverage);

    impl Coverage {
        pub fn new(parent: Retained<NSView>) -> Self {
            Self(coverage::Coverage::new(parent))
        }

        pub fn set_visual_size(&self, size: [f32; 2]) {
            self.0.set_visual_size(size);
        }

        pub fn input_rects(&self) -> Vec<[f32; 4]> {
            self.0.input_rects()
        }

        pub fn update(
            &mut self,
            size: [f32; 2],
            holes: &[[f32; 4]],
            clips: &[[f32; 5]],
            input_blocked: bool,
        ) {
            self.0.update(size, holes, clips, input_blocked);
        }

        pub fn set_active(&mut self, active: bool) {
            self.0.set_active(active);
        }
    }
}
