//! Pages a plugin contributes to the window.
//!
//! A page is data: where it mounts, what it is called and how to build it. The
//! plugin list is the only registry, so a feature no longer registers each
//! page by hand in the client.

use std::fmt;

use nsh_core::prelude::AnyElement;

use crate::{PageDescriptor, Surface};

/// One page a plugin contributes.
pub struct PageContribution {
    pub surface: Surface,
    pub descriptor: PageDescriptor,
    /// Build the element under the host's current NSH owner.
    pub mount: Box<dyn Fn() -> AnyElement>,
}

impl PageContribution {
    pub fn new(
        surface: Surface,
        descriptor: PageDescriptor,
        mount: impl Fn() -> AnyElement + 'static,
    ) -> Self {
        Self {
            surface,
            descriptor,
            mount: Box::new(mount),
        }
    }

    pub fn id(&self) -> crate::PageId {
        self.descriptor.id
    }
}

impl fmt::Debug for PageContribution {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PageContribution")
            .field("surface", &self.surface)
            .field("descriptor", &self.descriptor)
            .finish()
    }
}
