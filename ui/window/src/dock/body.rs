//! Dock body factories, registered by the kinds that grow native hosts.
use crate::{dock::tabs::DockCopy, pane::PaneItem};
use nsh_core::prelude::{AnyElement, Memo};
use octarium_ui_plugin_wire::KindId;

/// A kind's native body mount. The host supplies the window facts the body
/// reads; this crate only decides which registered factory answers a kind id.
pub type DockBody<H> = fn(H, PaneItem, DockCopy, Memo<bool>) -> AnyElement;

/// The registered body factories of one window.
pub struct DockBodies<H: 'static> {
    entries: &'static [(KindId, DockBody<H>)],
}

impl<H: 'static> Clone for DockBodies<H> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<H: 'static> Copy for DockBodies<H> {}

impl<H: 'static> DockBodies<H> {
    pub const fn new(entries: &'static [(KindId, DockBody<H>)]) -> Self {
        Self { entries }
    }

    /// The factory registered for `kind`, if any.
    pub fn mount_for(&self, kind: &KindId) -> Option<DockBody<H>> {
        self.entries
            .iter()
            .find_map(|(id, mount)| (id == kind).then_some(*mount))
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::prelude::IntoElement;

    use super::*;

    fn body(_host: (), _item: PaneItem, _copy: DockCopy, _interactive: Memo<bool>) -> AnyElement {
        nsh_core::element::view().into_element()
    }

    #[test]
    fn only_registered_kinds_have_a_body() {
        static BODIES: [(KindId, DockBody<()>); 2] = [
            (KindId::from_static("browser"), body),
            (KindId::from_static("git"), body),
        ];
        let bodies = DockBodies::new(&BODIES);
        assert!(bodies.mount_for(&KindId::from_static("browser")).is_some());
        assert!(bodies.mount_for(&KindId::from_static("git")).is_some());
        assert!(bodies.mount_for(&KindId::from_static("unknown")).is_none());
    }
}
