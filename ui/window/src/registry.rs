use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt,
};

use super::{AnyElement, Page, PageDescriptor, PageId, Surface};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DuplicatePage(pub PageId);

impl fmt::Display for DuplicatePage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let PageId(id) = self.0;
        write!(formatter, "surface page already registered: {id}")
    }
}

#[cfg(test)]
mod tests;

impl std::error::Error for DuplicatePage {}

struct Contribution {
    surface: Surface,
    descriptor: PageDescriptor,
    mount: Box<dyn Fn() -> AnyElement>,
}

/// Host-owned registry. Registration stores factories, allowing each mount to
/// build under the current NSH owner with fresh view state.
#[derive(Default)]
pub struct Registry {
    pages: BTreeMap<PageId, Contribution>,
}

impl Registry {
    pub fn descriptor(&self, surface: Surface, id: PageId) -> Option<PageDescriptor> {
        self.contribution(surface, id).map(|page| page.descriptor)
    }

    pub fn mount(&self, surface: Surface, id: PageId) -> Option<AnyElement> {
        self.contribution(surface, id).map(|page| (page.mount)())
    }

    fn contribution(&self, surface: Surface, id: PageId) -> Option<&Contribution> {
        self.pages.get(&id).filter(|page| page.surface == surface)
    }

    pub fn register<P: Page>(
        &mut self,
        surface: Surface,
        page: impl Fn() -> P + 'static,
    ) -> Result<(), DuplicatePage> {
        self.register_factory(surface, P::DESCRIPTOR, move || page().mount())
    }

    /// Register a host-composed page whose layout or state belongs to the shell.
    pub fn register_factory(
        &mut self,
        surface: Surface,
        descriptor: PageDescriptor,
        mount: impl Fn() -> AnyElement + 'static,
    ) -> Result<(), DuplicatePage> {
        match self.pages.entry(descriptor.id) {
            Entry::Vacant(entry) => {
                entry.insert(Contribution {
                    surface,
                    descriptor,
                    mount: Box::new(mount),
                });
                Ok(())
            }
            Entry::Occupied(_) => Err(DuplicatePage(descriptor.id)),
        }
    }
}
