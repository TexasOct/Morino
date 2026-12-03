//! Octarium's native macOS menu bar item, shared by both window hosts.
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
use tokio::sync::mpsc::UnboundedSender;

use super::{TRAY_TITLE, TrayAction, TrayEntry};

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

pub(super) fn show(entries: Vec<TrayEntry>, send: UnboundedSender<TrayAction>) {
    let mtm = MainThreadMarker::new().expect("tray updates run on the main thread");
    if send.is_closed() {
        return;
    }
    let actions = entries
        .iter()
        .filter_map(|entry| match entry {
            TrayEntry::Item(_, action) => *action,
            TrayEntry::Separator => None,
        })
        .collect();
    // SAFETY: initialize our own class with these ivars on the main thread.
    let target: Retained<Target> = unsafe {
        msg_send![
            super(Target::alloc(mtm).set_ivars(Selection { send, actions })),
            init
        ]
    };
    SHOWN.with(|shown| {
        let mut shown = shown.borrow_mut();
        let state = shown.get_or_insert_with(|| {
            let item = NSStatusBar::systemStatusBar().statusItemWithLength(-1.0);
            if let Some(button) = item.button(mtm) {
                let title = NSString::from_str(TRAY_TITLE);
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
        populate_menu(mtm, &state.menu, &target, entries);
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

pub(super) fn enter_tray_mode() {
    let mtm = MainThreadMarker::new().expect("activation policy runs on the main thread");
    NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
}

pub(super) fn activate_app() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    app.unhide(None);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

pub(super) fn shutdown_failure([message, retry, keep, quit]: [String; 4]) -> TrayAction {
    let mtm = MainThreadMarker::new().expect("shutdown alert runs on the main thread");
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(&message));
    // Default to keeping the app alive. Retrying or quitting without stopping
    // the service requires an explicit choice.
    alert.addButtonWithTitle(&NSString::from_str(&keep));
    alert.addButtonWithTitle(&NSString::from_str(&quit));
    alert.addButtonWithTitle(&NSString::from_str(&retry));
    match alert.runModal() {
        response if response == NSAlertThirdButtonReturn => TrayAction::RetryShutdown,
        response if response == NSAlertSecondButtonReturn => TrayAction::QuitWithoutStopping,
        _ => TrayAction::KeepRunning,
    }
}

pub(crate) fn clear() {
    let state = SHOWN.with(|shown| shown.borrow_mut().take());
    if let Some(state) = state {
        NSStatusBar::systemStatusBar().removeStatusItem(&state.item);
    }
}

fn populate_menu(mtm: MainThreadMarker, menu: &NSMenu, target: &Target, entries: Vec<TrayEntry>) {
    menu.removeAllItems();
    let mut next_tag = 0;
    for entry in entries {
        match entry {
            TrayEntry::Item(label, action) => {
                let selector = action.map(|_| sel!(octariumTraySelect:));
                // SAFETY: the selector is implemented by the retained target, and an
                // NSMenuItem action's sender is the item itself.
                let item = unsafe {
                    let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(&label),
                        selector,
                        &NSString::from_str(""),
                    );
                    item.setTarget(Some(target));
                    item
                };
                if action.is_some() {
                    item.setTag(next_tag);
                    next_tag += 1;
                }
                item.setEnabled(action.is_some());
                menu.addItem(&item);
            }
            TrayEntry::Separator => menu.addItem(&NSMenuItem::separatorItem(mtm)),
        }
    }
}

struct Selection {
    send: UnboundedSender<TrayAction>,
    actions: Vec<TrayAction>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Selection]
    struct Target;

    impl Target {
        #[unsafe(method(octariumTraySelect:))]
        fn select(&self, sender: &NSMenuItem) {
            let selection = self.ivars();
            if let Ok(index) = usize::try_from(sender.tag())
                && let Some(&action) = selection.actions.get(index)
            {
                // The engine receiver ends with its reactive owner.
                let _ = selection.send.send(action);
            }
        }
    }
);
