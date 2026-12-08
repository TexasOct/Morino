//! The macOS menu-bar item both desktop hosts share.
//!
//! The app decides which rows exist and what each command means; this module
//! owns the native `NSStatusItem`, its template icon and menu, and the
//! activation policy that comes with living in the menu bar rather than the
//! Dock.

use std::cell::RefCell;

use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSAlert, NSAlertSecondButtonReturn, NSAlertThirdButtonReturn, NSApplication,
    NSApplicationActivationPolicy, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
};
use objc2_foundation::{NSData, NSObject, NSString};

pub(crate) const TITLE: &str = "Octarium";

/// One menu row the app asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Row {
    /// A selectable command. `select` receives its ordinal among command rows.
    Command(String),
    /// A status line with no action.
    Status(String),
    Separator,
}

thread_local! {
    // AppKit objects for the lifetime of the standalone app, not its window.
    static SHOWN: RefCell<Option<State>> = const { RefCell::new(None) };
}

struct State {
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    // NSMenuItem does not own its action target.
    _target: Retained<Target>,
}

/// Shows the menu-bar item and replaces its menu.
pub(crate) fn show(rows: Vec<Row>, select: impl Fn(usize) -> bool + Send + 'static) {
    let mtm = MainThreadMarker::new().expect("tray updates run on the main thread");
    // SAFETY: initialize our own class with this ivar on the main thread.
    let target: Retained<Target> = unsafe {
        msg_send![
            super(Target::alloc(mtm).set_ivars(Selection {
                select: Box::new(select),
            })),
            init
        ]
    };
    SHOWN.with(|shown| {
        let mut shown = shown.borrow_mut();
        let state = shown.get_or_insert_with(|| {
            let item = NSStatusBar::systemStatusBar().statusItemWithLength(-1.0);
            if let Some(button) = item.button(mtm) {
                let title = NSString::from_str(TITLE);
                let image = icon();
                image.setAccessibilityDescription(Some(&title));
                button.setImage(Some(&image));
                button.setAccessibilityLabel(Some(&title));
                button.setToolTip(Some(&title));
            }
            let menu = NSMenu::new(mtm);
            menu.setAutoenablesItems(false);
            item.setMenu(Some(&menu));
            State {
                item,
                menu,
                _target: target.clone(),
            }
        });
        state.item.setVisible(true);
        populate_menu(mtm, &state.menu, &target, rows);
        state._target = target;
    });
}

fn icon() -> Retained<NSImage> {
    let bytes = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/icons/brand/octarium-tray.pdf"
    ));
    let data = NSData::with_bytes(bytes);
    let image = NSImage::initWithData(NSImage::alloc(), &data)
        .expect("embedded Octarium tray icon must be a valid image");
    image.setTemplate(true);
    image
}

pub(crate) fn enter_tray_mode() {
    let mtm = MainThreadMarker::new().expect("activation policy runs on the main thread");
    NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
}

pub(crate) fn activate_app() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    app.unhide(None);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

/// Shows the stop-failure alert and returns the chosen action.
///
/// The default button keeps the app running: quitting without stopping the
/// service or retrying both require an explicit choice.
pub(crate) fn shutdown_failure<A: Copy>(
    message: String,
    keep: (String, A),
    quit: (String, A),
    retry: (String, A),
) -> A {
    let mtm = MainThreadMarker::new().expect("shutdown alert runs on the main thread");
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(&message));
    alert.addButtonWithTitle(&NSString::from_str(&keep.0));
    alert.addButtonWithTitle(&NSString::from_str(&quit.0));
    alert.addButtonWithTitle(&NSString::from_str(&retry.0));
    match alert.runModal() {
        response if response == NSAlertThirdButtonReturn => retry.1,
        response if response == NSAlertSecondButtonReturn => quit.1,
        _ => keep.1,
    }
}

pub(crate) fn clear() {
    let state = SHOWN.with(|shown| shown.borrow_mut().take());
    if let Some(state) = state {
        NSStatusBar::systemStatusBar().removeStatusItem(&state.item);
    }
}

fn populate_menu(mtm: MainThreadMarker, menu: &NSMenu, target: &Target, rows: Vec<Row>) {
    menu.removeAllItems();
    let mut next_tag = 0;
    for row in rows {
        match row {
            Row::Command(label) => {
                // SAFETY: the selector is implemented by the retained target,
                // and an NSMenuItem action's sender is the item itself.
                let item = unsafe {
                    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(&label),
                        Some(sel!(octariumTraySelect:)),
                        &NSString::from_str(""),
                    );
                    item.setTarget(Some(target));
                    item
                };
                item.setTag(next_tag);
                next_tag += 1;
                menu.addItem(&item);
            }
            Row::Status(label) => {
                // SAFETY: an item without an action has no selector to invoke.
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(&label),
                        None,
                        &NSString::from_str(""),
                    )
                };
                item.setEnabled(false);
                menu.addItem(&item);
            }
            Row::Separator => menu.addItem(&NSMenuItem::separatorItem(mtm)),
        }
    }
}

struct Selection {
    select: Box<dyn Fn(usize) -> bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Selection]
    struct Target;

    impl Target {
        #[unsafe(method(octariumTraySelect:))]
        fn select(&self, sender: &NSMenuItem) {
            if let Ok(index) = usize::try_from(sender.tag()) {
                let _ = (self.ivars().select)(index);
            }
        }
    }
);
