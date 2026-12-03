//! Repair Octarium's stock NSH Edit menu, whose roles use private GPUI actions.
//! AppKit's first responder gets its normal opportunity, then GPUI's delegate
//! falls back to the same action (identified by the unchanged tag).
//!
//! NSH does not expose role metadata here. Do not infer arbitrary custom-menu
//! semantics from shortcuts: only the stock Edit menu shape is supported.
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu};

pub(super) fn install() {
    let Some(marker) = MainThreadMarker::new() else {
        return;
    };
    if let Some(menu) = NSApplication::sharedApplication(marker).mainMenu() {
        install_in(&menu);
    }
}

#[allow(dead_code)]
pub(super) fn install_on_main() {
    if MainThreadMarker::new().is_some() {
        install();
        return;
    }
    unsafe extern "C" {
        static _dispatch_main_q: std::ffi::c_void;
        fn dispatch_async_f(
            queue: *const std::ffi::c_void,
            context: *mut std::ffi::c_void,
            work: extern "C" fn(*mut std::ffi::c_void),
        );
    }
    extern "C" fn run(_: *mut std::ffi::c_void) {
        install();
    }
    // SAFETY: dispatches a stateless main-thread menu check onto libdispatch's main queue.
    unsafe {
        dispatch_async_f(
            std::ptr::addr_of!(_dispatch_main_q).cast(),
            std::ptr::null_mut(),
            run,
        );
    }
}

pub(super) fn install_in(menu: &NSMenu) {
    for parent in menu.itemArray() {
        let Some(edit) = parent.submenu() else {
            continue;
        };
        if !is_stock_edit(&edit) {
            continue;
        }
        for (index, action) in [
            (3, sel!(cut:)),
            (4, sel!(copy:)),
            (5, sel!(paste:)),
            (6, sel!(selectAll:)),
        ] {
            let item = edit.itemAtIndex(index).expect("checked stock menu shape");
            if item.action() == Some(sel!(handleGPUIMenuItem:)) {
                // SAFETY: standard responder-chain actions with one sender.
                // GPUI's delegate implements these fallback aliases. Preserve
                // each live item's tag, target and enabled state.
                unsafe {
                    item.setAction(Some(action));
                }
            }
        }
    }
}

fn is_stock_edit(menu: &NSMenu) -> bool {
    // AppKit may append AutoFill, Dictation and Emoji items after this prefix.
    if menu.numberOfItems() < 7 {
        return false;
    }
    let command = NSEventModifierFlags::Command;
    for (index, key, modifiers) in [
        (0, "z", command),
        (1, "z", command | NSEventModifierFlags::Shift),
        (3, "x", command),
        (4, "c", command),
        (5, "v", command),
        (6, "a", command),
    ] {
        let item = menu.itemAtIndex(index).expect("checked item count");
        let action = item.action();
        let supported = action == Some(sel!(handleGPUIMenuItem:))
            || action
                == Some(match key {
                    "x" => sel!(cut:),
                    "c" => sel!(copy:),
                    "v" => sel!(paste:),
                    "a" => sel!(selectAll:),
                    _ => sel!(handleGPUIMenuItem:),
                });
        if !supported
            || item.target().is_some()
            || item.submenu().is_some()
            || item.keyEquivalent().to_string() != key
            || item.keyEquivalentModifierMask() != modifiers
        {
            return false;
        }
    }
    menu.itemAtIndex(2)
        .is_some_and(|item| item.isSeparatorItem())
}

#[cfg(test)]
#[allow(unused)]
mod tests {
    use objc2::MainThreadOnly;
    use objc2_app_kit::NSMenuItem;
    use objc2_foundation::NSString;

    use super::*;

    #[test]
    fn install_repairs_localized_stock_edit_menu_and_ignores_custom_menus() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let root = NSMenu::new(mtm);
        let edit_parent = NSMenuItem::new(mtm);
        edit_parent.setTitle(&NSString::from_str("编辑"));
        let edit = NSMenu::new(mtm);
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
        add(&edit, "撤销", "z", cmd);
        add(&edit, "重做", "z", cmd | NSEventModifierFlags::Shift);
        edit.addItem(&NSMenuItem::separatorItem(mtm));
        add(&edit, "剪切", "x", cmd);
        add(&edit, "拷贝", "c", cmd);
        add(&edit, "粘贴", "v", cmd);
        add(&edit, "全选", "a", cmd);
        edit_parent.setSubmenu(Some(&edit));
        root.addItem(&edit_parent);

        let custom_parent = NSMenuItem::new(mtm);
        custom_parent.setTitle(&NSString::from_str("自定义"));
        let custom = NSMenu::new(mtm);
        add(&custom, "自定义粘贴", "v", cmd);
        custom_parent.setSubmenu(Some(&custom));
        root.addItem(&custom_parent);

        install_in(&root);

        assert_eq!(edit.itemAtIndex(3).unwrap().action(), Some(sel!(cut:)));
        assert_eq!(edit.itemAtIndex(4).unwrap().action(), Some(sel!(copy:)));
        assert_eq!(edit.itemAtIndex(5).unwrap().action(), Some(sel!(paste:)));
        assert_eq!(
            edit.itemAtIndex(6).unwrap().action(),
            Some(sel!(selectAll:))
        );
        assert_eq!(
            custom.itemAtIndex(0).unwrap().action(),
            Some(sel!(handleGPUIMenuItem:))
        );
    }
}
