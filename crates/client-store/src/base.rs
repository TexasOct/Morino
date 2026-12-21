//! Base storage primitives: no business types, no operation state machines.
//!
//! Nothing under `persistence::base` may mention workspaces, sessions, files,
//! drafts, or UI layout.

pub mod atomic;
pub mod draft_io;
pub mod kv;
mod private_blob;
pub mod private_directory;

pub use draft_io::{
    lock_document, private_directory, private_directory_with_sandbox_and_sync,
    private_directory_with_sync, sync_directory, verify_private_directory,
};
pub use private_blob::PrivateBlobStore;
pub use private_directory::Directory;
