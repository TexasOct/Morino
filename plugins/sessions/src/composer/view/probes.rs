//! Test-only counts at the production control-property callbacks.
use std::cell::Cell;
thread_local! {
    static SEND: Cell<usize> = const { Cell::new(0) };
    static ATTACHMENT: Cell<usize> = const { Cell::new(0) };
}
pub(super) fn send() {
    SEND.set(SEND.get() + 1);
}
pub(super) fn attachment() {
    ATTACHMENT.set(ATTACHMENT.get() + 1);
}
pub(super) fn take() -> (usize, usize) {
    (SEND.replace(0), ATTACHMENT.replace(0))
}
