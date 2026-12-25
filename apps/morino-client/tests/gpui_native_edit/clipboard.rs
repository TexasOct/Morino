//! Process-local clipboard substitution: never read/write the user's clipboard.
use std::cell::RefCell;

use objc2::{
    ClassType, msg_send,
    rc::Retained,
    runtime::{AnyClass, Imp, Sel},
    sel,
};
use objc2_app_kit::NSPasteboard;

thread_local! {
    static BOARD: RefCell<Option<Retained<NSPasteboard>>> = const { RefCell::new(None) };
}

pub(super) struct Clipboard {
    pub board: Retained<NSPasteboard>,
    original: Imp,
}

unsafe extern "C-unwind" fn isolated_board(_class: &AnyClass, _selector: Sel) -> *mut NSPasteboard {
    BOARD.with(|slot| Retained::autorelease_return(slot.borrow().as_ref().unwrap().clone()))
}

impl Clipboard {
    pub fn new() -> Self {
        let board = NSPasteboard::pasteboardWithUniqueName();
        BOARD.with(|slot| *slot.borrow_mut() = Some(board.clone()));
        let method = NSPasteboard::class()
            .class_method(sel!(generalPasteboard))
            .unwrap();
        // SAFETY: test-only single-process replacement of this exact class
        // method; the function returns an autoreleased NSPasteboard (+0).
        let original = unsafe {
            method.set_implementation(std::mem::transmute::<
                unsafe extern "C-unwind" fn(&AnyClass, Sel) -> *mut NSPasteboard,
                Imp,
            >(isolated_board))
        };
        Self { board, original }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        let method = NSPasteboard::class()
            .class_method(sel!(generalPasteboard))
            .unwrap();
        // SAFETY: restore the exact IMP before dropping the isolated board.
        unsafe {
            method.set_implementation(self.original);
            let _: () = msg_send![&*self.board, releaseGlobally];
        }
        BOARD.with(|slot| slot.borrow_mut().take());
    }
}
