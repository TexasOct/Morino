//! Business-free window orchestration primitives for the Octarium client.

pub mod activity;
pub mod browser;
pub mod closing;
pub mod drag;
pub mod feature;
pub mod kinds;
pub mod pane;
pub mod placement;

use nsh_core::prelude::AnyElement;
use octarium_i18n::message::MessageId;

pub mod dialog;
pub mod dock;
pub mod drawer;
pub mod menu;
pub mod naming;
#[cfg(target_os = "macos")]
pub mod native_view;
pub mod notifications;
mod registry;
pub mod window;
pub use registry::{DuplicatePage, Registry};

/// Stable, namespaced contribution identifier, such as `octarium.files/explorer`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct PageId(pub &'static str);

/// Host-provided mount for Dock pages: the shell owns the registry, feature
/// crates only name the page they want inside a tile.
#[derive(Clone)]
pub struct DockPages(pub std::rc::Rc<dyn Fn(PageId) -> Option<AnyElement>>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageDescriptor {
    pub id: PageId,
    pub title: MessageId,
    pub icon: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Surface {
    Window,
    Dock,
    Drawer,
}

/// A page configured with the feature state and callbacks supplied by its host.
pub trait Page: 'static {
    const DESCRIPTOR: PageDescriptor;

    /// Build the element under the host's current NSH owner.
    fn mount(self) -> AnyElement;
}
