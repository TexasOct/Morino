use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_platform_gpui::{
    NativeComponent,
    gpui::{self, AppContext, InteractiveElement, IntoElement, ParentElement, Render, Styled},
};
use objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use octarium_client::nsh::native::NativeView as AppKitComponent;

struct Input(Retained<NSView>);
impl AppKitComponent for Input {
    fn view(&self) -> Retained<NSView> {
        self.0.clone()
    }
    fn set_prop(&mut self, _: &str, _: Option<&serde_json::Value>) {}
}
struct Probe {
    host: super::native::Host,
    clicks: Rc<Cell<usize>>,
    clipped: bool,
    size: [f32; 2],
}

fn anchor() -> gpui::Bounds<gpui::Pixels> {
    gpui::Bounds::new(
        gpui::point(gpui::px(0.), gpui::px(0.)),
        gpui::size(gpui::px(0.), gpui::px(0.)),
    )
}

impl Render for Probe {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        self.host.set_prop(
            "gpuiLayout",
            Some(&serde_json::json!({
                "bounds": [0.,0.,self.size[0],self.size[1]], "clips": [],
                "holes": if self.clipped { vec![[20.,20.,100.,60.]] } else { vec![] },
            })),
            window,
            cx,
        );
        self.host.placed(Some(anchor()));
        self.host.render(window, cx);
        let clicks = self.clicks.clone();
        gpui::div().size_full().children(self.clipped.then(|| {
            gpui::div()
                .absolute()
                .left(gpui::px(20.))
                .top(gpui::px(20.))
                .w(gpui::px(100.))
                .h(gpui::px(60.))
                .on_mouse_down(gpui::MouseButton::Left, move |_, _, _| {
                    clicks.set(clicks.get() + 1);
                })
        }))
    }
}

fn has_mask(parent: &NSView) -> bool {
    let layer: Retained<AnyObject> = unsafe { msg_send![parent, layer] };
    let mask: Option<Retained<AnyObject>> = unsafe { msg_send![&*layer, mask] };
    mask.is_some()
}

fn assert_parked(parent: &NSView) {
    assert!(parent.isHidden());
    assert!(
        !has_mask(parent),
        "a parked GPUI attachment releases its mask"
    );
}

fn assert_visual(input: &NSView, size: [f64; 2], covered: bool) {
    let parent = unsafe { input.superview() }.expect("same native attachment remains mounted");
    assert_eq!(
        parent.bounds().size,
        NSSize::new(size[0], size[1]),
        "composition sync must retain nonempty native visuals"
    );
    assert_eq!(input.frame().size, parent.bounds().size);
    assert!(!parent.isHidden());
    assert_eq!(has_mask(&parent), covered);
    let point = NSPoint::new(40., size[1] - 40.);
    // NSView::hitTest takes its superview's coordinates, not its own.
    let point = parent.convertPoint_toView(point, unsafe { parent.superview() }.as_deref());
    let hit = parent.hitTest(point);
    if covered {
        assert!(
            hit.is_none(),
            "AppKit and GPUI must both let the popup receive input"
        );
    } else {
        assert_eq!(
            hit.as_deref().map(|v| v as *const NSView),
            Some(input as *const NSView),
            "closing the popup restores the original native input view"
        );
    }
}
pub fn run() {
    gpui_platform::application().run(|cx| {
        let clicks = Rc::new(Cell::new(0));
        let observed = clicks.clone();
        let mtm = MainThreadMarker::new().unwrap();
        let input = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::new(0.,0.),NSSize::new(300.,200.)));
        let retained = input.clone();
        let opened = cx.open_window(gpui::WindowOptions { show: false, focus: false, window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(gpui::point(gpui::px(0.),gpui::px(0.)),gpui::size(gpui::px(400.),gpui::px(240.))))), ..Default::default() }, |_, cx| cx.new(|_| {
            Probe { host: super::native::Host::new(Box::new(Input(input))), clicks, clipped: true, size: [300.,200.] }
        }));
        let handle = cx.foreground_executor().block_on(opened).expect("private hidden GPUI window");
        let any: gpui::AnyWindowHandle = handle.into();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            any.update(cx, |_, window, cx| {
                window.draw(cx).clear(cx);
                assert_visual(&retained,[300.,200.],true);
                window.dispatch_event(gpui::PlatformInput::MouseDown(gpui::MouseDownEvent { button: gpui::MouseButton::Left, position: gpui::point(gpui::px(40.),gpui::px(40.)), click_count: 1, ..Default::default() }), cx);
                window.dispatch_event(gpui::PlatformInput::MouseUp(gpui::MouseUpEvent { button: gpui::MouseButton::Left, position: gpui::point(gpui::px(40.),gpui::px(40.)), click_count: 1, ..Default::default() }), cx);
                assert_eq!(observed.get(), 1, "a GPUI popup above a retained native terminal must receive its real composition hitbox click");
            }).unwrap();
            handle.update(cx, |probe, window, cx| {
                let parent = unsafe { retained.superview() }.unwrap();
                probe.host.placed(None);
                assert_parked(&parent);
                probe.host.placed(Some(anchor()));
                assert_visual(&retained, [300., 200.], true);

                probe.host.placed(None);
                probe.host.set_prop(
                    "gpuiLayout",
                    Some(&serde_json::json!({
                        "bounds": [0., 0., 260., 160.], "clips": [], "holes": [],
                    })),
                    window,
                    cx,
                );
                assert_parked(&parent);
                probe.host.placed(Some(anchor()));
                assert_visual(&retained, [260., 160.], false);
                let restored_parent = unsafe { retained.superview() }.unwrap();
                assert!(std::ptr::eq(&*parent, &*restored_parent));
            }).unwrap();
            handle.update(cx, |probe, _, cx| {
                probe.clipped = false;
                probe.size = [280., 180.];
                cx.notify();
            }).unwrap();
            any.update(cx, |_, window, cx| {
                window.draw(cx).clear(cx);
                assert_visual(&retained, [280., 180.], false);
                println!("Real hidden GPUI composition: popup click, park and reveal, resize and native recovery passed");
                window.remove_window();
                cx.quit();
            }).unwrap();
        }).detach();
    });
}
