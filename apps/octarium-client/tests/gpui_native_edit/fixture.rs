use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::atomic::{AtomicU8, AtomicUsize, Ordering},
    time::Duration,
};

#[path = "clipboard.rs"]
mod clipboard;

use nsh_core::prelude::*;
use nsh_platform_gpui::{AppOptions, AppSource, Components, Root};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained, runtime::AnyObject, sel,
};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSMenu, NSMenuItem, NSScrollView,
    NSTextView, NSView, NSWindow,
};
use objc2_foundation::{NSData, NSPoint, NSRect, NSSize, NSString};
use octarium_client::nsh::framework::gpui::probes::Host;
use octarium_client::nsh::native::NativeView;
use octarium_client::nsh::native::composer as macos;
use octarium_domain::session::DraftMode;
use octarium_ui_sessions::composer::{
    binding::{Proposal, Source},
    protocol::{AttachmentPaste, EditorRequest, Selection},
};

static REBUILD: AtomicU8 = AtomicU8::new(0);
static CUSTOM_CALLS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static VIEW: RefCell<Option<Retained<PasteView>>> = const { RefCell::new(None) };
    static COMPOSER: RefCell<Option<Retained<NSTextView>>> = const { RefCell::new(None) };
    static EVENTS: RefCell<Vec<(String, serde_json::Value)>> = const { RefCell::new(Vec::new()) };
    static INITIAL_PASTE_TAG: Cell<isize> = const { Cell::new(-1) };
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "OctariumGpuiPasteProbe"]
    #[ivars = Cell<usize>]
    struct PasteView;
    impl PasteView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool { true }
        #[unsafe(method(paste:))]
        fn paste(&self, _sender: Option<&AnyObject>) { self.ivars().set(self.ivars().get() + 1); }
        #[unsafe(method(validateUserInterfaceItem:))]
        fn validate(&self, _item: &AnyObject) -> bool { true }
        #[unsafe(method(runProbe:))]
        fn run_probe(&self, _sender: Option<&AnyObject>) {
            match check_menu() {
                Ok(()) => {
                    REBUILD.store(1, Ordering::Release);
                    // Let the engine replace its menu, then re-enter from the
                    // AppKit loop, outside GPUI's App borrow again.
                    unsafe { let _: () = msg_send![self, performSelector: sel!(checkRebuilt:), withObject: Option::<&AnyObject>::None, afterDelay: 1.0f64]; }
                }
                Err(error) => { eprintln!("GPUI native Paste routing FAILED: {error}"); std::process::exit(1); }
            }
        }
        #[unsafe(method(checkRebuilt:))]
        fn check_rebuilt(&self, _sender: Option<&AnyObject>) {
            match check_custom() {
                Ok(()) => {
                    REBUILD.store(2, Ordering::Release);
                    unsafe { let _: () = msg_send![self, performSelector: sel!(checkRestored:), withObject: Option::<&AnyObject>::None, afterDelay: 1.0f64]; }
                }
                Err(error) => { eprintln!("GPUI custom menu FAILED: {error}"); std::process::exit(1); }
            }
        }
        #[unsafe(method(checkRestored:))]
        fn check_restored(&self, _sender: Option<&AnyObject>) {
            match check_rebuilt() {
                Ok(()) => {
                    println!("GPUI native menu/Command-V, PNG, text, disabled paste, custom menu and menu replacement passed");
                    std::process::exit(0);
                }
                Err(error) => { eprintln!("GPUI restored menu FAILED: {error}"); std::process::exit(1); }
            }
        }
    }
);

struct Spy(Retained<PasteView>);
impl NativeView for Spy {
    fn view(&self) -> Retained<NSView> {
        Retained::from(&*self.0 as &NSView)
    }
    fn set_prop(&mut self, _name: &str, _value: Option<&serde_json::Value>) {}
}

fn paste_item(menu: &NSMenu) -> Option<(Retained<NSMenu>, isize, Retained<NSMenuItem>)> {
    for (index, item) in menu.itemArray().iter().enumerate() {
        if item.keyEquivalent().to_string() == "v" {
            return Some((Retained::from(menu), index as isize, item));
        }
        if let Some(submenu) = item.submenu()
            && let Some(found) = paste_item(&submenu)
        {
            return Some(found);
        }
    }
    None
}

fn check_menu() -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("main thread required")?;
    VIEW.with(|slot| {
        let slot = slot.borrow();
        let view = slot.as_ref().ok_or("native view not mounted")?;
        let window = view.window().ok_or("native window missing")?;
        if !window.makeFirstResponder(Some(view)) {
            return Err("native responder rejected focus".into());
        }
        let app = NSApplication::sharedApplication(mtm);
        let main = app.mainMenu().ok_or("main menu missing")?;
        let (menu, index, item) = paste_item(&main).ok_or("Paste item missing")?;
        INITIAL_PASTE_TAG.with(|tag| tag.set(item.tag()));
        println!(
            "Paste menu action={:?}, target={:?}, tag={}",
            item.action(),
            item.target(),
            item.tag()
        );
        menu.update();
        menu.performActionForItemAtIndex(index);
        if view.ivars().get() != 1 {
            return Err(format!(
                "menu Paste must reach native responder once, got {}",
                view.ivars().get()
            ));
        }
        command_v(&app, &window);
        if view.ivars().get() != 2 {
            return Err(format!(
                "Command-V must reach native responder once, got total {}",
                view.ivars().get()
            ));
        }
        check_composer(&app, &menu, index)?;
        Ok(())
    })
}

fn command_v(app: &NSApplication, window: &NSWindow) {
    let key = NSString::from_str("v");
    // SAFETY: NSEvent's documented constructor; nil graphics context.
    let event: Retained<NSEvent> = unsafe {
        msg_send![NSEvent::class(),
            keyEventWithType: NSEventType::KeyDown,
            location: NSPoint::new(0.0, 0.0),
            modifierFlags: NSEventModifierFlags::Command,
            timestamp: 0.0f64,
            windowNumber: window.windowNumber(),
            context: Option::<&AnyObject>::None,
            characters: &*key,
            charactersIgnoringModifiers: &*key,
            isARepeat: false,
            keyCode: 9u16
        ]
    };
    // Real application key-equivalent route, not a direct paste: invocation.
    unsafe {
        let _: () = msg_send![app, sendEvent: &*event];
    }
}

fn proposal() -> Proposal {
    Proposal {
        request: EditorRequest {
            request_id: 7,
            text: "draft".into(),
            selection: Some(Selection { anchor: 5, head: 5 }),
            editable: true,
            ..Default::default()
        },
        source: Source {
            key: None,
            slot: DraftMode::Prompt,
            binding: 11,
            restoration: 1,
        },
        authority_request: 13,
        observed_context: None,
        predecessor: None,
    }
}

fn check_composer(app: &NSApplication, menu: &NSMenu, index: isize) -> Result<(), String> {
    let clipboard = clipboard::Clipboard::new();
    let board = &clipboard.board;
    // Valid 1x1 PNG: capture must preserve the exact original bytes.
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4,
        0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 100, 248, 15, 0, 1, 5,
        1, 1, 39, 24, 227, 102, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    COMPOSER.with(|slot| {
        let slot = slot.borrow();
        let view = slot.as_ref().ok_or("composer not mounted")?;
        let window = view.window().ok_or("composer window missing")?;
        assert!(window.makeFirstResponder(Some(view)));
        board.clearContents();
        assert!(board.setData_forType(Some(&NSData::with_bytes(PNG)), &NSString::from_str("public.png")));
        EVENTS.with(|events| events.borrow_mut().clear());
        menu.update();
        menu.performActionForItemAtIndex(index);
        command_v(app, &window);
        let attachments: Vec<AttachmentPaste> = EVENTS.with(|events| events.borrow().iter()
            .filter(|(name, _)| name == "attachmentPaste")
            .map(|(_, value)| serde_json::from_value(value.clone()).unwrap()).collect());
        assert_eq!(attachments.len(), 2, "one image event for each menu/keyboard gesture");
        for attachment in attachments {
            assert_eq!(attachment.proposal, proposal(), "retain frozen source authority");
            assert_eq!(attachment.snapshot.text, "draft");
            assert!(attachment.snapshot.editable);
            assert_eq!(attachment.snapshot.selection, Selection { anchor: 5, head: 5 });
            assert_eq!(attachment.image.as_deref(), Some("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="));
            assert!(attachment.files.is_empty() && attachment.failure.is_none());
        }
        assert_eq!(view.string().to_string(), "draft", "images must not mutate native draft");
        board.clearContents();
        assert!(board.setString_forType(&NSString::from_str(" pasted"), &NSString::from_str("public.utf8-plain-text")));
        command_v(app, &window);
        assert_eq!(view.string().to_string(), "draft pasted", "plain text still uses native paste");
        let count = EVENTS.with(|events| events.borrow().iter().filter(|(name, _)| name == "attachmentPaste").count());
        assert_eq!(count, 2, "plain text is not an attachment gesture");
        view.setEditable(false);
        board.clearContents();
        assert!(board.setData_forType(Some(&NSData::with_bytes(PNG)), &NSString::from_str("public.png")));
        command_v(app, &window);
        let count = EVENTS.with(|events| events.borrow().iter().filter(|(name, _)| name == "attachmentPaste").count());
        assert_eq!(count, 2, "disabled composer must not import an image");
        Ok(())
    })
}

fn check_custom() -> Result<(), String> {
    VIEW.with(|slot| {
        let slot = slot.borrow();
        let view = slot.as_ref().ok_or("native view missing")?;
        let window = view.window().ok_or("native window missing")?;
        assert!(window.makeFirstResponder(Some(view)));
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        let main = app.mainMenu().ok_or("main menu missing")?;
        let (menu, index, item) = paste_item(&main).ok_or("custom item missing")?;
        assert_eq!(item.title().to_string(), "自定义粘贴");
        assert_eq!(
            item.action(),
            Some(sel!(handleGPUIMenuItem:)),
            "custom callback is not a standard paste role"
        );
        let before = view.ivars().get();
        menu.update();
        menu.performActionForItemAtIndex(index);
        assert_eq!(
            view.ivars().get(),
            before,
            "custom command must not invoke native paste"
        );
        Ok(())
    })
}

fn check_rebuilt() -> Result<(), String> {
    VIEW.with(|slot| {
        let slot = slot.borrow();
        let view = slot.as_ref().ok_or("native view missing")?;
        let window = view.window().ok_or("native window missing")?;
        assert!(window.makeFirstResponder(Some(view)));
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        let main = app.mainMenu().ok_or("main menu missing")?;
        let (menu, index, item) = paste_item(&main).ok_or("rebuilt Paste item missing")?;
        assert_eq!(
            CUSTOM_CALLS.load(Ordering::Acquire),
            1,
            "custom menu callback ran once"
        );
        assert_eq!(
            item.title().to_string(),
            "Paste",
            "engine restored the stock menu"
        );
        assert_eq!(item.action(), Some(sel!(paste:)));
        INITIAL_PASTE_TAG.with(|tag| {
            assert_ne!(
                item.tag(),
                tag.get(),
                "replacement uses its new action table entry"
            );
        });
        let before = view.ivars().get();
        menu.update();
        menu.performActionForItemAtIndex(index);
        command_v(&app, &window);
        assert_eq!(
            view.ivars().get(),
            before + 2,
            "replacement routes each gesture once"
        );
        // A non-native first responder still resolves to GPUI's delegate alias.
        let content = window.contentView().ok_or("window content missing")?;
        assert!(window.makeFirstResponder(Some(&content)));
        let target = unsafe { app.targetForAction_to_from(sel!(paste:), None, Some(&item)) };
        let delegate = app.delegate().ok_or("GPUI app delegate missing")?;
        assert!(
            target.is_some_and(|target| std::ptr::eq(
                &*target,
                &*delegate as *const _ as *const AnyObject
            )),
            "unhandled native action retains GPUI fallback"
        );
        Ok(())
    })
}

#[component]
fn Fixture() -> impl IntoElement {
    set_interval(Duration::from_millis(50), || {
        use nsh_core::element::desktop::{MenuItem, set_application_menu};
        match REBUILD.swap(0, Ordering::AcqRel) {
            1 => set_application_menu(vec![MenuItem::submenu(
                "编辑",
                [MenuItem::new("自定义粘贴").shortcut("mod+v").on_select(|| {
                    CUSTOM_CALLS.fetch_add(1, Ordering::AcqRel);
                })],
            )]),
            2 => set_application_menu(None),
            _ => {}
        }
    });
    view()
        .w_full()
        .h_full()
        .flex_col()
        .child(native("octarium/paste-probe").w_full().h(px(60.0)))
        .child(native("octarium/composer-probe").w_full().h(px(100.0)))
}

pub(super) fn run() {
    // Bounded native test even if rendering/scheduling never reaches the probe.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(30));
        eprintln!("GPUI native edit probe timed out");
        std::process::exit(1);
    });
    let components = Components::default();
    components.register("octarium/paste-probe", Rc::new(|context| {
        let mtm = MainThreadMarker::new().unwrap();
        let view = PasteView::alloc(mtm).set_ivars(Cell::new(0));
        let view: Retained<PasteView> = unsafe { msg_send![super(view), initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 200.0))] };
        VIEW.with(|slot| *slot.borrow_mut() = Some(view.clone()));
        // Run from AppKit's event loop, outside GPUI's mutable App borrow.
        unsafe { let _: () = msg_send![&*view, performSelector: sel!(runProbe:), withObject: Option::<&AnyObject>::None, afterDelay: 1.0f64]; }
        Box::new(Host::new(Box::new(Spy(view))).with_context(context))
    }));
    components.register(
        "octarium/composer-probe",
        Rc::new(|context| {
            let mut host = macos::native_host(|name, value| {
                EVENTS.with(|events| events.borrow_mut().push((name.into(), value)))
            });
            let root = host.view();
            let scroll = root.downcast_ref::<NSScrollView>().unwrap();
            // SAFETY: the production composer exposes a retained NSTextView document.
            let view: Retained<NSTextView> = unsafe { msg_send![scroll, documentView] };
            COMPOSER.with(|slot| *slot.borrow_mut() = Some(view));
            host.set_prop("proposal", Some(&serde_json::to_value(proposal()).unwrap()));
            Box::new(Host::new(host).with_context(context))
        }),
    );
    let _ = nsh_platform_gpui::run_app(
        AppSource::Rust(Root::of::<Fixture>()),
        AppOptions {
            title: "Octarium isolated native edit regression".into(),
            size: (400, 200),
            components,
            ..Default::default()
        },
    );
    panic!("native regression exited before its probe");
}
