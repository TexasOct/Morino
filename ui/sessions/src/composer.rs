//! The composer's UI-thread protocol: native editor requests/events, the
//! adoption binding, local edit custody and agent slash completion.
//!
//! This is presentation-side state that lives with the retained native input,
//! not worker state: canonical drafts, IO and the original Open/Send handles
//! stay in [`crate::controller`]. A native edit reaches the worker only as a
//! captured `LocalEdit`; it leaves the FIFO only through an exact `EditAck`.
/// The NSH native component name the composer's editor mounts under. The name
/// belongs to the feature; the client registers the retained AppKit view that
/// serves it.
pub const NATIVE_COMPONENT: &str = "octarium/session-composer";

pub mod binding;
pub mod completion;
pub mod edits;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod local_draft;
pub mod port;
pub mod protocol;
pub mod state;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod view;
