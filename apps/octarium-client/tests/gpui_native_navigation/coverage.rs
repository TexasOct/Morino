//! Uses the same plain NSView attachment class GPUI Fast allocates. Never opens
//! or activates a window, and never injects events into the user's application.
use objc2::{
    MainThreadMarker, MainThreadOnly, msg_send,
    rc::{Retained, Weak, autoreleasepool},
    runtime::{AnyClass, AnyObject, Bool},
};
use objc2_app_kit::NSView;
use objc2_foundation::{NSPoint, NSRect, NSSize};

use super::native_coverage::Coverage;

fn contains(r: [f32; 4], p: [f32; 2]) -> bool {
    p[0] >= r[0] && p[1] >= r[1] && p[0] < r[0] + r[2] && p[1] < r[1] + r[3]
}

fn paint_mask(attachment: &NSView) -> Option<Retained<AnyObject>> {
    let layer: Retained<AnyObject> = unsafe { msg_send![attachment, layer] };
    unsafe { msg_send![&*layer, mask] }
}

fn park_and_restore(
    root: &NSView,
    attachment: &NSView,
    input: &NSView,
    underlay: &NSView,
    coverage: &mut Coverage,
) {
    let size = [400., 240.];
    let hole = [[10., 20., 100., 80.]];
    let covered = NSPoint::new(30., 200.);
    let open = NSPoint::new(200., 140.);

    attachment.setHidden(true);
    coverage.update(size, &hole, &[], false);
    assert!(paint_mask(attachment).is_none());
    assert!(coverage.input_rects().is_empty());

    for _ in 0..8 {
        let (old_mask, old_tile) = autoreleasepool(|_| {
            coverage.set_active(true);
            attachment.setHidden(false);
            let mask = paint_mask(attachment).expect("reveal installs the current mask");
            let tiles: Retained<AnyObject> = unsafe { msg_send![&*mask, sublayers] };
            let tile: Retained<AnyObject> = unsafe { msg_send![&*tiles, objectAtIndex: 0usize] };
            assert!(std::ptr::eq(&*root.hitTest(covered).unwrap(), underlay));
            assert!(std::ptr::eq(&*root.hitTest(open).unwrap(), input));

            attachment.setHidden(true);
            coverage.set_active(false);
            assert!(paint_mask(attachment).is_none());
            assert!(coverage.input_rects().is_empty());
            assert!(std::ptr::eq(&*root.hitTest(open).unwrap(), underlay));
            // Drain CA's pending setters before checking the detached object.
            let transaction = AnyClass::get(c"CATransaction").unwrap();
            unsafe {
                let _: () = msg_send![transaction, flush];
            }
            (Weak::from_retained(&mask), Weak::from_retained(&tile))
        });
        assert!(old_mask.load().is_none(), "parking releases the mask tree");
        assert!(old_tile.load().is_none(), "parking releases the mask tiles");
    }

    // Parked updates can replace geometry and input policy without mounting
    // another tree. Reveal must apply the final state to the original child.
    coverage.update(size, &hole, &[], true);
    coverage.update(size, &[], &[[0., 0., 400., 240., 12.]], false);
    assert!(paint_mask(attachment).is_none());
    coverage.set_active(true);
    assert!(paint_mask(attachment).is_some());
    attachment.setHidden(false);
    assert!(std::ptr::eq(&*root.hitTest(covered).unwrap(), input));
    assert!(std::ptr::eq(
        &*root.hitTest(NSPoint::new(1., 239.)).unwrap(),
        underlay
    ));
}

pub fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let frame = NSRect::new(NSPoint::new(0., 0.), NSSize::new(400., 240.));
    let root = NSView::initWithFrame(NSView::alloc(mtm), frame);
    let underlay = NSView::initWithFrame(NSView::alloc(mtm), frame);
    let attachment = NSView::initWithFrame(NSView::alloc(mtm), frame);
    let input = NSView::initWithFrame(NSView::alloc(mtm), frame);
    root.addSubview(&underlay);
    root.addSubview(&attachment);
    attachment.addSubview(&input);
    attachment.setWantsLayer(true);
    let layer: Retained<AnyObject> = unsafe { msg_send![&*attachment, layer] };
    unsafe {
        let _: () = msg_send![&*layer, setMasksToBounds: Bool::YES];
    }
    let mut coverage = Coverage::new(attachment.clone());
    park_and_restore(&root, &attachment, &input, &underlay, &mut coverage);
    coverage.update([400., 240.], &[[10., 20., 100., 80.]], &[], false);
    let mask: Retained<AnyObject> = unsafe { msg_send![&*layer, mask] };
    let tiles: Retained<AnyObject> = unsafe { msg_send![&*mask, sublayers] };
    let count: usize = unsafe { msg_send![&*tiles, count] };
    assert_eq!(
        count, 4,
        "paint mask subtracts the same popup rectangle as hit testing"
    );
    coverage.update([400., 240.], &[[10., 20., 100., 80.]], &[], true);
    assert!(coverage.input_rects().is_empty());
    assert!(std::ptr::eq(&*paint_mask(&attachment).unwrap(), &*mask));
    coverage.update([400., 240.], &[[10., 20., 100., 80.]], &[], false);
    let rects = coverage.input_rects();
    assert!(!rects.iter().any(|r| contains(*r, [30., 40.])));
    assert!(rects.iter().any(|r| contains(*r, [200., 100.])));
    // Coverage uses top-left logical coordinates; the plain NSView is unflipped.
    let covered = NSPoint::new(30., 240. - 40.);
    let hit = root.hitTest(covered).unwrap();
    assert_eq!(
        Retained::as_ptr(&hit),
        Retained::as_ptr(&underlay),
        "covered native parent must fall through to the NSH/GPUI scene"
    );
    let hit = root.hitTest(NSPoint::new(200., 100.)).unwrap();
    assert_eq!(
        Retained::as_ptr(&hit),
        Retained::as_ptr(&input),
        "uncovered terminal/editor stays interactive"
    );
    assert!(
        !attachment.isHidden(),
        "a small popup cannot hide the whole terminal"
    );
    coverage.update([400., 240.], &[], &[[0., 0., 400., 240., 0.]], false);
    let mask: Option<Retained<AnyObject>> = unsafe { msg_send![&*layer, mask] };
    assert!(mask.is_none(), "a full-slot rectangle needs no paint mask");
    let hit = root.hitTest(covered).unwrap();
    assert_eq!(
        Retained::as_ptr(&hit),
        Retained::as_ptr(&input),
        "closing a popup restores the same native view"
    );
    coverage.update([400., 240.], &[], &[[0., 0., 399., 240., 0.]], false);
    assert!(paint_mask(&attachment).is_some());
    coverage.update([400., 240.], &[], &[[20., 20., 200., 120., 12.]], false);
    let mask: Retained<AnyObject> = unsafe { msg_send![&*layer, mask] };
    let clip: Retained<AnyObject> = unsafe { msg_send![&*mask, mask] };
    let tiles: Retained<AnyObject> = unsafe { msg_send![&*clip, sublayers] };
    let tile: Retained<AnyObject> = unsafe { msg_send![&*tiles, objectAtIndex: 0usize] };
    let radius: f64 = unsafe { msg_send![&*tile, cornerRadius] };
    assert_eq!(radius, 12., "paint mask retains rounded ancestor clipping");
    let rects = coverage.input_rects();
    assert!(!rects.iter().any(|r| contains(*r, [20., 20.])));
    assert!(rects.iter().any(|r| contains(*r, [60., 60.])));
    for r in rects {
        assert!(r[0] >= 20. && r[1] >= 20. && r[0] + r[2] <= 220. && r[1] + r[3] <= 140.);
    }
    let outside = root.hitTest(NSPoint::new(250., 100.)).unwrap();
    assert_eq!(
        Retained::as_ptr(&outside),
        Retained::as_ptr(&underlay),
        "ancestor clip cannot leave a native input blocker outside its viewport"
    );
    let corner = root.hitTest(NSPoint::new(20., 240. - 20.)).unwrap();
    assert_eq!(
        Retained::as_ptr(&corner),
        Retained::as_ptr(&underlay),
        "rounded clip and hit shape must agree"
    );
    let inside = root.hitTest(NSPoint::new(60., 240. - 60.)).unwrap();
    assert_eq!(Retained::as_ptr(&inside), Retained::as_ptr(&input));
    coverage.update([400., 240.], &[], &[], true);
    let mask: Option<Retained<AnyObject>> = unsafe { msg_send![&*layer, mask] };
    assert!(
        mask.is_none(),
        "a modal blocks input without erasing terminal paint"
    );
    assert!(coverage.input_rects().is_empty());
    let hit = root.hitTest(covered).unwrap();
    assert_eq!(
        Retained::as_ptr(&hit),
        Retained::as_ptr(&underlay),
        "full modal blocks native input"
    );
    coverage.update([400., 240.], &[], &[], false);
    attachment.setFrameOrigin(NSPoint::new(50., 30.));
    coverage.update([400., 240.], &[[10., 20., 100., 80.]], &[], false);
    let hit = root.hitTest(NSPoint::new(80., 30. + 240. - 40.)).unwrap();
    assert_eq!(
        Retained::as_ptr(&hit),
        Retained::as_ptr(&underlay),
        "parent-space hit point must be converted to the attachment"
    );
    // GPUI's composition input tree uses the *submitted* bounds, independently
    // of AppKit hitTest:. Empty submitted bounds must not collapse the visual
    // native slot, or retaining the terminal would just trade clicks for blanks.
    coverage.set_visual_size([400., 240.]);
    attachment.setFrame(NSRect::new(NSPoint::new(50., 270.), NSSize::new(0., 0.)));
    assert_eq!(
        attachment.frame().size,
        NSSize::new(400., 240.),
        "empty GPUI input bounds must retain the full native visual frame"
    );
    assert_eq!(
        attachment.frame().origin,
        NSPoint::new(50., 30.),
        "the zero-sized top-left anchor must expand toward the slot bottom"
    );
    let hit = root.hitTest(NSPoint::new(250., 130.)).unwrap();
    assert_eq!(
        Retained::as_ptr(&hit),
        Retained::as_ptr(&input),
        "uncovered native input still uses the original responder/capture path"
    );
    let hit = root.hitTest(NSPoint::new(80., 230.)).unwrap();
    assert_eq!(
        Retained::as_ptr(&hit),
        Retained::as_ptr(&underlay),
        "popup clicks must reach GPUI with empty composition input bounds"
    );
    coverage.set_visual_size([320., 180.]);
    assert_eq!(
        attachment.frame(),
        NSRect::new(NSPoint::new(50., 90.), NSSize::new(320., 180.)),
        "size-only changes must update the visual frame even when GPUI deduplicates its zero anchor"
    );
    attachment.setFrame(NSRect::new(NSPoint::new(50., 270.), NSSize::new(0., 0.)));
    assert_eq!(
        attachment.frame(),
        NSRect::new(NSPoint::new(50., 90.), NSSize::new(320., 180.)),
        "later GPUI composition synchronization must preserve the resized visual frame"
    );
    println!("coverage: empty GPUI input bounds retain native visuals and regional AppKit routing");
    check_detached_keyboard_and_edit_menu();
}

fn check_detached_keyboard_and_edit_menu() {
    use std::cell::Cell;

    use objc2::{DefinedClass, define_class, sel};
    use objc2_app_kit::{
        NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType, NSMenu, NSMenuItem,
        NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSObjectProtocol, NSString};

    define_class!(
        #[unsafe(super(NSView))]
        #[thread_kind = objc2::MainThreadOnly]
        #[ivars = Cell<u16>]
        #[name = "OctariumDetachedKeyboardProbe"]
        struct ProbeView;
        unsafe impl NSObjectProtocol for ProbeView {}
        impl ProbeView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> bool {
                true
            }
            #[unsafe(method(keyDown:))]
            fn key_down(&self, event: &NSEvent) {
                self.ivars().set(event.keyCode());
            }
        }
    );

    let mtm = MainThreadMarker::new().expect("coverage harness runs on main thread");
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::ZERO, NSSize::new(200.0, 100.0)),
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let view = ProbeView::alloc(mtm).set_ivars(Cell::new(0));
    let view: Retained<ProbeView> = unsafe {
        msg_send![super(view), initWithFrame: NSRect::new(NSPoint::ZERO, NSSize::new(200.0, 100.0))]
    };
    window.setContentView(Some(&view));
    assert!(window.makeFirstResponder(Some(&view)));
    let host: &NSView = &view;
    let key_event = |code: u16, ch: &str| {
        let s = NSString::from_str(ch);
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::ZERO,
            NSEventModifierFlags::Function,
            0.0,
            window.windowNumber(),
            None,
            &s,
            &s,
            false,
            code,
        )
        .unwrap()
    };
    for (code, ch) in [
        (115, "\u{f729}"),
        (116, "\u{f72c}"),
        (117, "\u{f728}"),
        (119, "\u{f72b}"),
        (121, "\u{f72d}"),
        (123, "\u{f702}"),
    ] {
        view.ivars().set(0);
        assert!(super::keyboard::keyboard_route(host, &key_event(code, ch)));
        assert_eq!(view.ivars().get(), code);
    }
    assert!(!super::keyboard::keyboard_route(
        host,
        &key_event(51, "\x7f")
    ));
    assert!(!super::keyboard::keyboard_route(host, &key_event(0, "a")));

    // Localized stock Edit menu repair.
    let root = NSMenu::new(mtm);
    let edit_parent = NSMenuItem::new(mtm);
    edit_parent.setTitle(&NSString::from_str("编辑"));
    let edit_menu = NSMenu::new(mtm);
    let cmd = NSEventModifierFlags::Command;
    let add = |menu: &NSMenu, title: &str, key: &str, mods: NSEventModifierFlags| {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(sel!(handleGPUIMenuItem:)),
                &NSString::from_str(key),
            )
        };
        item.setKeyEquivalentModifierMask(mods);
        menu.addItem(&item);
    };
    add(&edit_menu, "撤销", "z", cmd);
    add(&edit_menu, "重做", "z", cmd | NSEventModifierFlags::Shift);
    edit_menu.addItem(&NSMenuItem::separatorItem(mtm));
    add(&edit_menu, "剪切", "x", cmd);
    add(&edit_menu, "拷贝", "c", cmd);
    add(&edit_menu, "粘贴", "v", cmd);
    add(&edit_menu, "全选", "a", cmd);
    edit_parent.setSubmenu(Some(&edit_menu));
    root.addItem(&edit_parent);
    super::edit::install_edit_in(&root);
    assert_eq!(edit_menu.itemAtIndex(3).unwrap().action(), Some(sel!(cut:)));
    assert_eq!(
        edit_menu.itemAtIndex(4).unwrap().action(),
        Some(sel!(copy:))
    );
    assert_eq!(
        edit_menu.itemAtIndex(5).unwrap().action(),
        Some(sel!(paste:))
    );
    assert_eq!(
        edit_menu.itemAtIndex(6).unwrap().action(),
        Some(sel!(selectAll:))
    );
    println!("detached: Forward Delete/navigation routing and localized Edit menu repair passed");
}
