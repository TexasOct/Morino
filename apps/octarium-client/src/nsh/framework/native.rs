//! Retained native views mounted by either desktop host.
//!
//! The NSH tree names a component; the host resolves that name to one retained
//! AppKit view and forwards props and commands to it. The views live here
//! because they are the client's platform code: they own `NSResponder` and
//! `NSTextInputClient` behavior, drawing and the pasteboard. Feature crates
//! supply only the platform-neutral protocol they speak: a bounded terminal
//! frame with input commands, or one serialized composer proposal with editor
//! events. Nothing here holds a session, controller, runtime or daemon handle.

mod view;

pub mod composer;
pub mod terminal;

pub use view::NativeView;
