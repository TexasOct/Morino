//! Reconcile exact resource authority without replacing a native composer on revision changes.
use nsh_core::prelude::*;
use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_i18n::message::MessageId;
use octarium_ui_surface::dock::tiling::LeafId;
use octarium_ui_window::{
    pane::PaneItem,
    placement::{Placements, ResourceIdentity, ResourcePlacementId},
};

use crate::row::SessionRow;

use super::{HostId, SessionsWindowState};

pub struct SessionPublication<'a> {
    pub request: u64,
    pub service: Option<&'a ServiceId>,
    pub workspace: Option<&'a WorkspaceKey>,
    pub rows: &'a [SessionRow],
}

pub struct ComposerPlacement<'a> {
    pub body_required: &'a dyn Fn(&SessionKey) -> bool,
    pub ensure_body: &'a dyn Fn(&SessionKey) -> bool,
    pub replacement_admitted: &'a dyn Fn(&ResourcePlacementId, LeafId) -> bool,
}

impl SessionPublication<'_> {
    pub fn resource(&self, key: &SessionKey) -> Option<ResourcePlacementId> {
        if self.workspace != Some(&key.workspace) {
            return None;
        }
        let row = self.rows.iter().find(|row| &row.key == key)?;
        Some(ResourcePlacementId {
            workspace: key.workspace.clone(),
            identity: ResourceIdentity::Session {
                key: key.clone(),
                authority_request: self.request,
                service: self.service.cloned(),
                incarnation: row.incarnation,
                generation: row.generation,
                revision: row.revision,
            },
        })
    }
}

pub struct SessionTransition<'a> {
    pub leaf: LeafId,
    pub window_workspace: &'a WorkspaceKey,
    pub observing: bool,
    pub selected: Option<&'a SessionKey>,
}

impl SessionPublication<'_> {
    pub fn transition(
        &self,
        placements: &Placements,
        view: SessionTransition<'_>,
        navigation_blocked: impl FnOnce() -> bool,
        replacement_admitted: impl FnOnce(&ResourcePlacementId, LeafId) -> bool,
    ) -> Option<MessageId> {
        if view.observing
            && placements
                .destinations
                .get(&(view.window_workspace.clone(), view.leaf))
                .and_then(|tabs| tabs.selected.as_ref())
                .and_then(PaneItem::as_session)
                .is_some_and(|key| !self.rows.iter().any(|row| &row.key == key))
        {
            return Some(MessageId::SessionReadingLoading);
        }
        let resource = self.resource(view.selected?)?;
        if !placements
            .resources
            .iter()
            .any(|(known, leaf)| resource.replaces(known) && *leaf == view.leaf)
        {
            return None;
        }
        Some(if navigation_blocked() {
            MessageId::SessionPreparingComposition
        } else if !replacement_admitted(&resource, view.leaf) {
            MessageId::SessionPreparingClose
        } else {
            MessageId::SessionPreparingChanged
        })
    }
}

pub fn place_session(
    placements: &mut Placements,
    resource: ResourcePlacementId,
    key: &SessionKey,
    leaf: LeafId,
) {
    let item = PaneItem::session(key.clone());
    placements.place_resource(resource, leaf);
    for ((workspace, other), tabs) in &mut placements.destinations {
        if workspace == &key.workspace && *other != leaf {
            tabs.items.retain(|known| known != &item);
            if tabs.selected.as_ref() == Some(&item) {
                tabs.selected = None;
            }
        }
    }
    let tabs = placements
        .destinations
        .entry((key.workspace.clone(), leaf))
        .or_default();
    if !tabs.items.contains(&item) {
        tabs.items.push(item.clone());
    }
    tabs.selected = Some(item);
}

pub trait SessionPlacementHost {
    fn session_destination_available(&self, leaf: LeafId) -> bool;
    fn session_source_available(&self) -> bool;
    fn selected_session_leaf(&self, key: &SessionKey) -> Option<LeafId>;
    fn replacement_admitted(&self, resource: &ResourcePlacementId, leaf: LeafId) -> bool;
    fn ensure_composer(&self, key: &SessionKey) -> bool;
    fn request_session_focus(&self, key: &SessionKey) -> bool;
    fn commit_session_placement(
        &self,
        resource: ResourcePlacementId,
        key: SessionKey,
        leaf: LeafId,
    );
}

impl SessionsWindowState {
    pub fn admit_session(
        &self,
        placements: Signal<Placements>,
        source: LeafId,
        resource: Option<ResourcePlacementId>,
        key: SessionKey,
        host: &impl SessionPlacementHost,
    ) -> bool {
        let Some(resource) = resource.filter(|_| host.session_source_available()) else {
            return false;
        };
        let item = PaneItem::session(key.clone());
        let target = placements
            .with_untracked(|placements| {
                placements
                    .resources
                    .iter()
                    .find_map(|(known, leaf)| {
                        (resource.replaces(known) && host.session_destination_available(*leaf))
                            .then_some(*leaf)
                    })
                    .or_else(|| {
                        placements
                            .destinations
                            .iter()
                            .find_map(|((workspace, leaf), tabs)| {
                                (workspace == &key.workspace
                                    && host.session_destination_available(*leaf)
                                    && tabs.items.contains(&item))
                                .then_some(*leaf)
                            })
                    })
            })
            .or_else(|| host.selected_session_leaf(&key))
            .unwrap_or(source);
        if !host.replacement_admitted(&resource, target)
            || !host.ensure_composer(&key)
            || !host.request_session_focus(&key)
        {
            return false;
        }
        host.commit_session_placement(resource, key, target);
        true
    }

    pub fn reconcile_placements(
        &self,
        placements: Signal<Placements>,
        published: SessionPublication<'_>,
        window: ComposerPlacement<'_>,
    ) {
        let known = placements.with_untracked(|p| p.resources.clone());
        for (old, leaf) in known {
            let ResourceIdentity::Session { key, .. } = &old.identity else {
                continue;
            };
            let Some(row) = published.rows.iter().find(|row| &row.key == key) else {
                continue;
            };
            let Some(resource) = published
                .resource(key)
                .filter(|_| row.incarnation.is_some())
            else {
                continue;
            };
            let body_required = (window.body_required)(key);
            let id = HostId {
                key: key.clone(),
                incarnation: row.incarnation,
            };
            let body_present = self.hosts.with_untracked(|hosts| {
                hosts
                    .iter()
                    .any(|h| h.id == id && !h.retired.get_untracked())
            });
            // Native host identity is key/incarnation, but close admission uses
            // the complete current observation, including revision/generation.
            if resource == old {
                // A selected body can disappear only through reclamation, and
                // its placement keeps the old receipt fence. Recreate the body
                // without rewriting that already-authoritative logical resource.
                if body_required && !body_present {
                    (window.ensure_body)(key);
                }
                continue;
            }
            // Use the complete logical replacement/capture set, in every close
            // phase, plus duplicate tab/selection reservations from admission.
            if !(window.replacement_admitted)(&resource, leaf) {
                continue;
            }
            if body_required && !body_present && !(window.ensure_body)(key) {
                continue;
            }
            // Inactive tabs keep advancing their exact placement authority even
            // while their native body is evicted; a revision must not resurrect
            // an inactive body. The selected body above is recreated explicitly.
            placements.update(|p| p.place_resource(resource, leaf));
        }
    }
}
