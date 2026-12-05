//! Window-owned session bodies. Placements move; native parents never do.

mod model;

use std::{cell::Cell, rc::Rc};

use model::HostModel;
use nsh_core::{
    element::reactive::{Owner, create_root},
    prelude::*,
};
use octarium_api::SessionKey;
use octarium_ui_sessions::{composer::state::Composer, controller::mailbox::Watermarks};
use octarium_ui_surface::dock::tiling::LeafId;

use crate::nsh::window::{
    Model, ViewState,
    pane::{
        item::PaneItem,
        placement::{ResourceIdentity, ResourcePlacementId},
    },
    session::reconcile_selection,
};

/// Revision/generation are receipt fences, not native-host identity.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct HostId {
    pub(crate) key: SessionKey,
    pub(crate) incarnation: Option<u64>,
}

#[derive(Clone)]
pub(crate) struct SessionHost {
    pub(crate) id: HostId,
    pub(crate) composer: Composer<HostModel>,
    pub(crate) model: Signal<HostModel>,
    owner: Owner,
    alive: Rc<Cell<bool>>,
    mounted: Rc<Cell<bool>>,
    retired: Signal<bool>,
    last_used: Rc<Cell<u64>>,
}

impl PartialEq for SessionHost {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl SessionHost {
    pub(crate) fn live(&self) -> bool {
        self.alive.get() && self.owner.is_live()
    }

    /// The keyed row is the native parent's lifetime boundary. Dispose reactive
    /// custody only after that row's callbacks have been disconnected.
    pub(crate) fn mount(&self) {
        assert!(!self.mounted.replace(true), "session host mounted twice");
        let host = self.clone();
        cleanup(move || {
            host.mounted.set(false);
            host.dispose();
        });
    }

    fn dispose(&self) {
        self.alive.set(false);
        self.owner.dispose();
    }
}

/// Admission pressure bound. Inactive bodies are reclaimed only after every
/// custody, close/reservation and selected-body pin has been released.
pub(crate) const HOST_SOFT_LIMIT: usize = 8;

impl ViewState {
    pub(crate) fn session_hosts(&self) -> Vec<SessionHost> {
        self.hosts.get()
    }

    pub(crate) fn selected_host(&self) -> Option<SessionHost> {
        let key = self.selected.get()?;
        let incarnation = self.model.with(|m| {
            m.sessions
                .iter()
                .find(|r| r.key == key)
                .map(|r| r.incarnation)
        })?;
        self.hosts.with(|hosts| {
            hosts
                .iter()
                .find(|h| {
                    h.id.key == key
                        && h.id.incarnation == incarnation
                        && !h.retired.get()
                        && self.placed_host_leaf(&h.id) == Some(self.leaf_id())
                })
                .cloned()
        })
    }

    /// A selected logical tab can be waiting for an incarnation transition.
    /// This is presentation, not permission to use the old native host.
    pub(crate) fn session_transition(&self) -> Option<octarium_i18n::message::MessageId> {
        use octarium_i18n::message::MessageId;
        if self.selected_host().is_some() || !self.primary_surface.get() {
            return None;
        }
        let workspace = self.selected_workspace.get()?;
        if self.model.with(|model| {
            matches!(model.status, super::Status::Observing)
                && model
                    .observed_scope()
                    .is_some_and(|(_, current)| current == &workspace)
                && self.placements.with(|p| {
                    p.destinations
                        .get(&(workspace.clone(), self.leaf_id()))
                        .and_then(|tabs| tabs.selected.as_ref())
                        .and_then(PaneItem::as_session)
                        .is_some_and(|key| !model.sessions.iter().any(|row| &row.key == key))
                })
        }) {
            return Some(MessageId::SessionReadingLoading);
        }
        let key = self.selected.get()?;
        let resource = self.model.with(|model| {
            let row = model.sessions.iter().find(|row| row.key == key)?;
            (model.selected.as_ref() == Some(&key.workspace)).then(|| ResourcePlacementId {
                workspace: key.workspace.clone(),
                identity: ResourceIdentity::Session {
                    key: key.clone(),
                    authority_request: model.request,
                    service: model.service.clone(),
                    incarnation: row.incarnation,
                    generation: row.generation,
                    revision: row.revision,
                },
            })
        })?;
        if !self.placements.with(|p| {
            p.resources
                .iter()
                .any(|(known, leaf)| resource.replaces(known) && *leaf == self.leaf_id())
        }) {
            return None;
        }
        Some(if self.navigation_blocked() {
            MessageId::SessionPreparingComposition
        } else if !self.session_replacement_admitted(&resource, self.leaf_id()) {
            MessageId::SessionPreparingClose
        } else {
            MessageId::SessionPreparingChanged
        })
    }

    /// Reconcile only already-admitted logical tabs. No focus/Open call, selection
    /// mutation or receipt replay: publication replaces the exact resource in place.
    pub(in crate::nsh::window) fn reconcile_session_hosts(&self) {
        self.model
            .with_untracked(|model| self.reconcile_session_placements(model));
        self.collect_session_hosts();
    }

    fn reconcile_session_placements(&self, model: &Model) {
        let known = self.placements.with_untracked(|p| p.resources.clone());
        for (old, leaf) in known {
            let ResourceIdentity::Session { key, .. } = &old.identity else {
                continue;
            };
            let Some(row) = model.sessions.iter().find(|row| &row.key == key) else {
                continue;
            };
            if model.selected.as_ref() != Some(&key.workspace) || row.incarnation.is_none() {
                continue;
            }
            let resource = ResourcePlacementId {
                workspace: key.workspace.clone(),
                identity: ResourceIdentity::Session {
                    key: key.clone(),
                    authority_request: model.request,
                    service: model.service.clone(),
                    incarnation: row.incarnation,
                    generation: row.generation,
                    revision: row.revision,
                },
            };
            let body_required = self.session_body_required(key);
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
                    self.ensure_session_host(key);
                }
                continue;
            }
            // Use the complete logical replacement/capture set, in every close
            // phase, plus duplicate tab/selection reservations from admission.
            if !self.session_replacement_admitted(&resource, leaf) {
                continue;
            }
            if body_required && !body_present && !self.ensure_session_host(key) {
                continue;
            }
            // Inactive tabs keep advancing their exact placement authority even
            // while their native body is evicted; a revision must not resurrect
            // an inactive body. The selected body above is recreated explicitly.
            self.placements.update(|p| p.place_resource(resource, leaf));
        }
    }

    fn session_replacement_admitted(&self, resource: &ResourcePlacementId, leaf: LeafId) -> bool {
        let ResourceIdentity::Session { key, .. } = &resource.identity else {
            return false;
        };
        let item = PaneItem::session(key.clone());
        self.resource_admitted(resource, leaf)
            && !self.placements.with(|p| {
                p.destinations.iter().any(|((workspace, owner), tabs)| {
                    workspace == &key.workspace
                        && tabs.items.contains(&item)
                        && self.for_leaf(owner.0).leaf_close_locked()
                })
            })
            && !self.leaves.with(|leaves| {
                leaves.iter().enumerate().any(|(index, state)| {
                    state.selected.get().as_ref() == Some(key)
                        && self.for_leaf(index).leaf_close_locked()
                })
            })
    }

    pub(crate) fn composing(&self) -> Memo<bool> {
        let state = self.clone();
        computed(move || {
            state
                .selected_host()
                .is_some_and(|h| h.composer.composing().get())
        })
    }

    pub(crate) fn current(&self) -> Option<octarium_ui_sessions::row::SessionRow> {
        self.selected_host()?.composer.current().get()
    }

    pub(in crate::nsh::window) fn ensure_session_host(&self, key: &SessionKey) -> bool {
        let Some(incarnation) = self.model.with_untracked(|m| {
            m.sessions
                .iter()
                .find(|r| &r.key == key)
                .map(|r| r.incarnation)
        }) else {
            return false;
        };
        let id = HostId {
            key: key.clone(),
            incarnation,
        };
        if let Some(admitted_host) = self
            .hosts
            .with_untracked(|hosts| hosts.iter().find(|h| h.id == id).cloned())
        {
            let admitted = !admitted_host.retired.get_untracked();
            if admitted {
                self.touch_host(&admitted_host);
            }
            return admitted;
        }
        self.collect_session_hosts();
        // Keep one slot for the requested body. If every candidate is pinned,
        // admission still succeeds and later acknowledgement/polling collects
        // the released body instead of discarding custody or showing a toast.
        self.reclaim_session_hosts(HOST_SOFT_LIMIT.saturating_sub(1));
        let state = self.clone();
        let last_used = Rc::new(Cell::new(self.next_host_recency()));
        let host = self.leaf_owner.run(|| {
            let alive = Rc::new(Cell::new(true));
            let end_alive = alive.clone();
            let end_id = id.clone();
            let (owner, (model, composer, retired)) = create_root(|| {
                let initial = self
                    .model
                    .with_untracked(|m| HostModel::project(m, &id, false));
                let model = signal(initial);
                let retired = signal(false);
                let selected = signal(Some(id.key.clone())); // Immutable for this host.
                let published = self.model;
                let filter_id = id.clone();
                effect(move || {
                    // Observe retirement even while the published row is absent.
                    let retired = retired.get();
                    let next = published.with(|m| HostModel::project(m, &filter_id, retired));
                    model.set(next);
                });
                let error_model = self.model;
                effect(move || {
                    if let Some(error) = model.with(|m| m.error.clone())
                        && error_model.with_untracked(|m| m.error.as_ref() != Some(&error))
                    {
                        error_model.update(|m| m.error = Some(error));
                    }
                });
                let render = self.render_reading_text();
                let mut composer = Composer::with_sequencer(
                    model,
                    selected,
                    self.port.clone(),
                    Rc::new(move || {
                        if end_alive.get() {
                            state.host_composition_end(&end_id);
                        }
                    }),
                    self.sequencer.clone(),
                );
                if let Some(render) = render {
                    composer = composer.with_render(render);
                }
                composer.start();
                (model, composer, retired)
            });
            SessionHost {
                id,
                composer,
                model,
                owner,
                alive,
                mounted: Rc::new(Cell::new(false)),
                retired,
                last_used,
            }
        });
        self.host_custody.borrow_mut().push(host.clone());
        batch(|| {
            self.ensure_instance(key);
            self.hosts.update(|hosts| hosts.push(host));
        });
        true
    }

    pub(crate) fn host_leaf(&self, id: &HostId) -> Option<LeafId> {
        // Authoritative replacement withdraws command authority immediately,
        // but an existing marked native transaction must remain on screen
        // until its real end callback releases the pin.
        if !self.hosts.with(|hs| {
            hs.iter().any(|h| {
                &h.id == id
                    && h.live()
                    && ((!h.retired.get() && self.published_host(id))
                        || h.composer.composing().get())
            })
        }) {
            return None;
        }
        self.placed_host_leaf(id)
    }

    fn published_host(&self, id: &HostId) -> bool {
        self.model.with(|model| {
            model.selected.as_ref() == Some(&id.key.workspace)
                && model
                    .sessions
                    .iter()
                    .any(|row| row.key == id.key && row.incarnation == id.incarnation)
        })
    }

    fn placed_host_leaf(&self, id: &HostId) -> Option<LeafId> {
        self.placements.with(|p| p.resources.iter().find_map(|(r, leaf)| {
            matches!(&r.identity, ResourceIdentity::Session { key, incarnation, .. } if key == &id.key && *incarnation == id.incarnation)
                .then_some(*leaf).filter(|leaf| self.topology.with(|t| t.contains(*leaf)))
        }))
    }

    pub(crate) fn can_focus_host(&self, host: &SessionHost) -> bool {
        host.live()
            && !host.retired.get()
            && self.published_host(&host.id)
            && self.host_leaf(&host.id).is_some()
    }

    pub(crate) fn focus_host(&self, host: &SessionHost) {
        if !self.can_focus_host(host) {
            return;
        }
        self.touch_host(host);
        if let Some(leaf) = self.host_leaf(&host.id) {
            let state = self.for_leaf(leaf.0);
            if state.selected_host().is_some_and(|h| h.id == host.id) {
                state.activate();
            }
        }
    }

    fn host_composition_end(&self, id: &HostId) {
        let Some(leaf) = self.placed_host_leaf(id) else {
            return;
        };
        let state = self.for_leaf(leaf.0);
        self.model
            .with(|model| reconcile_selection(model, state.selected, state.selection_revision));
    }

    pub(in crate::nsh::window) fn close_session_host(
        &self,
        key: &SessionKey,
        incarnation: Option<u64>,
    ) {
        for host in self.hosts.get_untracked() {
            if &host.id.key == key && host.id.incarnation == incarnation {
                host.retired.set(true);
            }
        }
    }

    fn collect_session_hosts(&self) {
        let removed = self.model.with_untracked(|model| {
            self.hosts.with_untracked(|hosts| {
                for host in hosts {
                    if model.sessions.iter().any(|row| {
                        row.key == host.id.key
                            && row.incarnation.is_some()
                            && row.incarnation != host.id.incarnation
                    }) {
                        host.retired.set(true);
                    }
                }
            });
            self.hosts.with_untracked(|hosts| {
                hosts
                    .iter()
                    // Filtering/sync effects can still be queued inside a frame's
                    // batch. Removal requires the native editor to be revoked.
                    .filter(|h| {
                        h.retired.get_untracked()
                            && !model.sessions.iter().any(|row| {
                                row.key == h.id.key && row.incarnation == h.id.incarnation
                            })
                            && h.model.with_untracked(|m| m.sessions.is_empty())
                            && !h.composer.editor_request().editable
                            && !h.composer.retention_pending()
                    })
                    .cloned()
                    .collect()
            })
        });
        self.remove_session_hosts(removed);
        self.reclaim_session_hosts(HOST_SOFT_LIMIT);
        self.collect_instances();
    }

    fn touch_host(&self, host: &SessionHost) {
        host.last_used.set(self.next_host_recency());
    }

    fn next_host_recency(&self) -> u64 {
        self.hosts
            .with_untracked(|hosts| hosts.iter().map(|h| h.last_used.get()).max().unwrap_or(0))
            .saturating_add(1)
    }

    fn session_body_required(&self, key: &SessionKey) -> bool {
        self.selected.get_untracked().as_ref() == Some(key)
            || self.leaves.with_untracked(|leaves| {
                leaves.iter().enumerate().any(|(index, state)| {
                    state.selected.get_untracked().as_ref() == Some(key)
                        && self.topology.with_untracked(|t| t.contains(LeafId(index)))
                })
            })
    }

    fn host_close_locked(&self, host: &SessionHost) -> bool {
        let key = &host.id.key;
        let placed = self.placed_host_leaf(&host.id);
        self.closes.with_untracked(|queue| {
            queue.requests.iter().any(|request| {
                let capture = &request.capture;
                Some(capture.leaf) == placed
                    || capture
                        .resources
                        .iter()
                        .any(|(_, identity)| session_identity_matches(identity, &host.id))
                    || capture
                        .background
                        .iter()
                        .any(|resource| session_identity_matches(&resource.identity, &host.id))
                    || self
                        .for_leaf(capture.leaf.0)
                        .selected
                        .get_untracked()
                        .as_ref()
                        == Some(key)
                    || self.placements.with_untracked(|placements| {
                        placements
                            .destinations
                            .get(&(key.workspace.clone(), capture.leaf))
                            .is_some_and(|tabs| {
                                tabs.items.iter().any(|item| item.as_session() == Some(key))
                            })
                    })
            })
        })
    }

    fn host_evictable(&self, host: &SessionHost) -> bool {
        host.live()
            && !host.retired.get_untracked()
            && self.published_host(&host.id)
            && !self.session_body_required(&host.id.key)
            && !host.composer.composing().get_untracked()
            && !host.composer.retention_pending()
            && !self.host_close_locked(host)
    }

    fn reclaim_session_hosts(&self, limit: usize) {
        loop {
            if self.hosts.with_untracked(Vec::len) <= limit {
                return;
            }
            let victim = self.hosts.with_untracked(|hosts| {
                hosts
                    .iter()
                    .enumerate()
                    .filter(|(_, host)| self.host_evictable(host))
                    .min_by_key(|(index, host)| (host.last_used.get(), *index))
                    .map(|(_, host)| host.clone())
            });
            let Some(victim) = victim else {
                return;
            };
            self.remove_session_hosts(vec![victim]);
        }
    }

    fn remove_session_hosts(&self, removed: Vec<SessionHost>) {
        if removed.is_empty() {
            return;
        }
        // Invalidate callbacks before any keyed row or owner is disposed.
        for host in &removed {
            host.alive.set(false);
        }
        self.hosts.update(|hosts| {
            hosts.retain(|host| !removed.iter().any(|old| old.id == host.id));
        });
        // Mounted rows dispose their owner through keyed cleanup; unmounted
        // bodies have no keyed lifetime left to wait for.
        self.host_custody
            .borrow_mut()
            .retain(|host| !removed.iter().any(|old| old.id == host.id));
        for host in removed {
            if !host.mounted.get() {
                host.dispose();
            }
        }
    }

    pub(in crate::nsh::window) fn submit_session_hosts(&self) {
        for host in self.hosts.get_untracked() {
            host.composer.submit_pending();
        }
    }

    pub(in crate::nsh::window) fn observe_session_hosts(&self, watermarks: Watermarks) {
        for host in self.hosts.get_untracked() {
            host.composer.observe_watermarks(watermarks);
        }
    }

    pub(in crate::nsh::window) fn drain_session_acknowledgements(&self) {
        let acks = self
            .port
            .as_ref()
            .map_or_else(Vec::new, |port| port.take_applied_edits());
        self.acknowledge_session_hosts(acks);
    }

    pub(in crate::nsh::window) fn acknowledge_session_hosts(
        &self,
        acks: Vec<octarium_ui_sessions::composer::edits::EditAck>,
    ) {
        for host in self.hosts.get_untracked() {
            host.composer.retire_applied_edits(acks.clone());
        }
        self.collect_session_hosts();
    }

    pub(in crate::nsh::window) fn cleanup_session_hosts(&self) {
        for host in self.host_custody.borrow_mut().drain(..) {
            // Invalidate callbacks before any keyed row or owner is disposed.
            if host.mounted.get() {
                host.alive.set(false);
            } else {
                host.dispose();
            }
        }
    }
}

fn session_identity_matches(identity: &ResourceIdentity, id: &HostId) -> bool {
    matches!(identity,
        ResourceIdentity::Session { key, incarnation, .. }
            if key == &id.key && *incarnation == id.incarnation)
}

#[cfg(test)]
pub(crate) mod tests;
