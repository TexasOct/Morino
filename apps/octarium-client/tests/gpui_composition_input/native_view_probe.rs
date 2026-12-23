//! Isolate GPUI Fast NativeView input from Octarium's production AppKit host.
use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    rc::Rc,
    time::Duration,
};

use nsh_core::prelude::*;
use nsh_platform_gpui::{
    App, AppOptions, AppView, Components, NativeComponent, Root,
    gpui::{self, AppContext as _, IntoElement as _},
};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained};
use objc2_app_kit::{NSEvent, NSResponder, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use serde_json::Value;

use super::nsh_probe::{appkit_click_at_window_point, appkit_key};

thread_local! {
    static OVERLAY_PRESSES: Cell<usize> = const { Cell::new(0) };
}

#[derive(Default)]
struct Events {
    downs: Cell<usize>,
    ups: Cell<usize>,
    keys: Cell<usize>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctariumGpuiNativeInputProbe"]
    #[ivars = Events]
    struct InputView;

    impl InputView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool { true }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _: &NSEvent) {
            self.ivars().downs.set(self.ivars().downs.get() + 1);
            // Like interactive AppKit controls, request focus only after receiving the click.
            if let Some(window) = self.window() {
                let responder: &NSResponder = self;
                window.makeFirstResponder(Some(responder));
            }
        }
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _: &NSEvent) { self.ivars().ups.set(self.ivars().ups.get() + 1); }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, _: &NSEvent) { self.ivars().keys.set(self.ivars().keys.get() + 1); }
    }
);

fn attach(input: &InputView, window: &mut gpui::Window, cx: &mut gpui::App) -> gpui::NativeView {
    // SAFETY: the live, main-thread NSView is unparented until GPUI attaches it.
    unsafe { gpui::NativeView::new(NonNull::from(input).cast(), window, cx) }.unwrap()
}

struct Bare(gpui::NativeView);
impl gpui::Render for Bare {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{ParentElement as _, Styled as _};
        gpui::div().size_full().child(
            gpui::div()
                .absolute()
                .left(gpui::px(24.))
                .top(gpui::px(24.))
                .w(gpui::px(280.))
                .h(gpui::px(160.))
                .rounded(gpui::px(24.))
                .overflow_hidden()
                .child(self.0.clone()),
        )
    }
}

struct NshFixture;
impl Component for NshFixture {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        view()
            .w_full()
            .h_full()
            .relative()
            .child(
                view()
                    .absolute()
                    .left(px(24.))
                    .top(px(24.))
                    .w(px(280.))
                    .h(px(160.))
                    .rounded(px(24.))
                    .overflow_hidden()
                    .child(native("native-input-probe").w_full().h_full()),
            )
            .child(
                view().absolute().left(px(72.)).top(px(60.)).child(
                    nsh_base::button()
                        .w(px(100.))
                        .h(px(48.))
                        .on_press(|| OVERLAY_PRESSES.with(|n| n.set(n.get() + 1)))
                        .child(text("NSH overlay")),
                ),
            )
    }
}

struct Embedded(Retained<InputView>, Option<gpui::NativeView>);
impl NativeComponent for Embedded {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Option<gpui::AnyElement> {
        let native = self.1.get_or_insert_with(|| attach(&self.0, window, cx));
        Some(native.clone().into_any_element())
    }

    fn set_prop(&mut self, _: &str, _: Option<&Value>, _: &mut gpui::Window, _: &mut gpui::App) {}
}

fn open(input: &Retained<InputView>, embedded: bool, cx: &mut gpui::App) -> gpui::AnyWindowHandle {
    let options = gpui::WindowOptions {
        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
            gpui::point(gpui::px(40.), gpui::px(40.)),
            gpui::size(gpui::px(360.), gpui::px(240.)),
        ))),
        ..Default::default()
    };
    if !embedded {
        let input = input.clone();
        let opened = cx.open_window(options, move |window, cx| {
            let native = attach(&input, window, cx);
            cx.new(|_| Bare(native))
        });
        return cx.foreground_executor().block_on(opened).unwrap().into();
    }
    let input = input.clone();
    let components = Components::default();
    // NSH can request more than one presentation of a component. Never attach the same NSView twice.
    let pending = RefCell::new(Some(input));
    components.register(
        "native-input-probe",
        Rc::new(move |_| {
            Box::new(Embedded(
                pending
                    .borrow_mut()
                    .take()
                    .expect("single NSH probe component"),
                None,
            ))
        }),
    );
    let opened = cx.open_window(options, |window, cx| {
        cx.new(|cx| {
            let view = AppView::new(
                AppOptions {
                    components,
                    ..Default::default()
                },
                window,
                cx,
            );
            view.load(App::Rust(Root::new::<NshFixture>(|| ())));
            view
        })
    });
    cx.foreground_executor().block_on(opened).unwrap().into()
}

fn check(input: &InputView, embedded: bool) -> bool {
    let view: &NSView = input;
    let win = view.window().expect("mounted NativeView window");
    let content = win.contentView().expect("GPUI content view");
    // Match GPUI's mouse-down routing: NativeView is a sibling of GPUI's
    // content, so hit-testing just the content can never find it.
    // SAFETY: the window and its content stay live throughout the probe.
    let frame = unsafe { content.superview() };
    let root = frame.as_deref().unwrap_or(&content);
    let bounds = view.bounds();
    let point = |x, y: f64| {
        let y = if view.isFlipped() {
            y
        } else {
            bounds.size.height - y
        };
        NSPoint::new(bounds.origin.x + x, bounds.origin.y + y)
    };
    let click = |label, x, y| {
        let location = view.convertPoint_toView(point(x, y), None);
        let hit = root.hitTest(location);
        let picked_native =
            hit.is_some_and(|hit| std::ptr::eq(&*hit, view) || hit.isDescendantOf(view));
        let events = input.ivars();
        let before = (events.downs.get(), events.ups.get());
        appkit_click_at_window_point(&win, location);
        let downs = events.downs.get() - before.0;
        let ups = events.ups.get() - before.1;
        let responder: &NSResponder = view;
        let focused = win
            .firstResponder()
            .is_some_and(|r| std::ptr::eq(&*r, responder));
        println!("{label}: picked_native={picked_native} down={downs} up={ups} focused={focused}");
        (picked_native, downs, ups, focused)
    };
    let uncovered = click("uncovered", 26., 76.);
    appkit_key(&win, "x", 7);
    let keys = input.ivars().keys.get();
    println!("uncovered: key_down={keys}");
    let corner = click("clipped corner", 1., 1.);
    let mut passed = uncovered == (true, 1, 1, true)
        && keys == 1
        && (corner.0, corner.1, corner.2) == (false, 0, 0);
    if embedded {
        let covered = click("NSH overlay", 76., 56.);
        passed &= (covered.0, covered.1, covered.2) == (false, 0, 0);
    }
    passed
}

pub(super) fn run(embedded: bool) {
    gpui_platform::application().run(move |cx| {
        cx.set_activation_policy(gpui::ActivationPolicy::Regular);
        cx.activate(true);
        let view = InputView::alloc(MainThreadMarker::new().unwrap()).set_ivars(Events::default());
        // SAFETY: initializes the allocated NSView subclass on the main thread.
        let input: Retained<InputView> =
            unsafe { msg_send![super(view), initWithFrame: NSRect::ZERO] };
        let window = open(&input, embedded, cx);
        cx.spawn(async move |cx| {
            for _ in 0..120 {
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
                if input.frame().size == NSSize::new(280., 160.) && input.window().is_some() {
                    break;
                }
            }
            assert_eq!(
                input.frame().size,
                NSSize::new(280., 160.),
                "NativeView was not placed"
            );
            let win = input.window().unwrap();
            win.makeKeyAndOrderFront(None);
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            assert!(win.isKeyWindow(), "probe window is not key");
            // Deliver through AppKit outside a GPUI App/Window update.
            let mut passed = check(&input, embedded);
            if embedded {
                // NSH dispatches the press callback on its UI loop.
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let presses = OVERLAY_PRESSES.with(Cell::get);
                println!("NSH overlay: presses={presses}");
                passed &= presses == 1;
            }
            if !passed {
                eprintln!("NativeView input regression: see per-click results above");
                std::process::exit(1);
            }
            window
                .update(cx, |_, window, cx| {
                    window.remove_window();
                    cx.quit();
                })
                .unwrap();
        })
        .detach();
    });
}
