//! iOS host surface.
//!
//! UIKit owns the window and the app's life; the client mounts no native
//! component of its own, so the platform registry keeps only NSH's own.

pub(crate) fn register_components(_components: &nsh_platform_ios::Components) {}
