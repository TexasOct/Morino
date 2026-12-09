//! Dock body factories, registered by the kinds that grow native hosts.
use crate::{dock::tabs::DockCopy, pane::PaneItem};
use nsh_core::prelude::{AnyElement, Memo};
use octarium_ui_plugin_wire::KindId;

/// A kind's native body mount. The host supplies the window facts the body
/// reads; this crate only decides which registered factory answers a kind id.
pub type DockBody<H> = fn(H, PaneItem, DockCopy, Memo<bool>) -> AnyElement;

/// The registered body factories of one window, in registration order.
///
/// Owned rather than a `'static` table: the window assembles its features at
/// start-up, so the bodies arrive as data like every other part of a feature.
#[derive(Clone)]
pub struct DockBodies<H: 'static> {
    entries: Vec<(KindId, DockBody<H>)>,
}

impl<H: 'static> DockBodies<H> {
    pub fn new(entries: impl IntoIterator<Item = (KindId, DockBody<H>)>) -> Self {
        Self {
            entries: entries.into_iter().collect(),
        }
    }

    /// Every registered body, in registration order.
    pub fn iter(&self) -> impl Iterator<Item = (&KindId, DockBody<H>)> {
        self.entries.iter().map(|(kind, body)| (kind, *body))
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
        let bodies = DockBodies::new([
            (KindId::from_static("browser"), body as DockBody<()>),
            (KindId::from_static("git"), body),
        ]);
        assert!(bodies.mount_for(&KindId::from_static("browser")).is_some());
        assert!(bodies.mount_for(&KindId::from_static("git")).is_some());
        assert!(bodies.mount_for(&KindId::from_static("unknown")).is_none());
    }
}
