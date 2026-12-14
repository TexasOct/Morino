//! Shared Dock add-menu data and rendering.
use std::rc::Rc;

use nsh_core::prelude::{AnyElement, IntoElement};
use octarium_i18n::message::UiText;

use crate::dock::tabs::DockCopy;
use octarium_ui_plugin_wire::KindId;

/// Where one menu row sits. Rendering walks these in order, so a kind may
/// contribute to several sections without controlling the final sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockMenuSection {
    Primary,
    Profile,
    Agent,
}

impl DockMenuSection {
    pub const ALL: [Self; 3] = [Self::Primary, Self::Profile, Self::Agent];

    /// Whether this section starts a new group.
    pub fn starts_group(self) -> bool {
        matches!(self, Self::Profile)
    }

    fn index(self) -> usize {
        match self {
            Self::Primary => 0,
            Self::Profile => 1,
            Self::Agent => 2,
        }
    }
}

/// The leading artwork for one Dock menu row.
pub enum DockMenuIcon {
    Named(&'static str),
    Element(Box<AnyElement>),
}

/// One contribution to the add menu, supplied by the kind that owns it.
pub struct DockMenuEntry {
    /// The contributing kind, so activation returns to the same kind.
    pub kind: KindId,
    /// Stable id within the kind, for activation.
    pub id: &'static str,
    pub section: DockMenuSection,
    pub icon: DockMenuIcon,
    pub label: UiText,
    pub disabled: bool,
}

/// Render contributed entries grouped by section, in section order. A kind
/// contributes data; activation goes back through the registry.
pub fn render(
    entries: Vec<DockMenuEntry>,
    copy: DockCopy,
    activate: impl Fn(&KindId, &'static str) + 'static,
) -> Vec<AnyElement> {
    let mut buckets: [Vec<DockMenuEntry>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for entry in entries {
        buckets[entry.section.index()].push(entry);
    }
    let activate = Rc::new(activate);
    let mut menu = Vec::new();
    for bucket in buckets {
        for entry in bucket {
            if entry.section.starts_group() {
                menu.push(crate::menu::separator().into_element());
            }
            let label = copy.with(|i18n| i18n.borrow_mut().render(&entry.label));
            let row = match entry.icon {
                DockMenuIcon::Named(icon) => crate::menu::action(icon, label),
                DockMenuIcon::Element(icon) => crate::menu::action_with_icon(*icon, label),
            };
            let kind = entry.kind;
            let id = entry.id;
            let activate = activate.clone();
            menu.push(
                row.disabled(entry.disabled)
                    .on_select(move || activate(&kind, id))
                    .into_element(),
            );
        }
    }
    menu
}
