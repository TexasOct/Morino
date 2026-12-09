//! Window adapter for Sessions publication, native ownership and Dock placement.
use std::rc::Rc;

use super::*;
use crate::nsh::window::pane::{
    item::PaneItem,
    placement::{ResourceIdentity, ResourcePlacementId},
};
use octarium_ui_message::navigation::Navigation;
use octarium_ui_sessions::{
    controller::CreatedSession,
    reading::row::SessionRow,
    reading::transcript::{HistoryTrigger, ReadingSource},
    window::{
        self as sessions, CommitSessionPlacement, ComposerHostContext, ComposerPlacement,
        CreationStatus, DestinationAvailable, EnsureComposer, HOST_SOFT_LIMIT, HostId, HostModel,
        ReplacementAdmitted, RequestSessionFocus, SelectedSessionLeaf, SessionComposerHost,
        SessionPublication, SourceAvailable,
    },
};
use octarium_ui_window::slot::StoreSlots;

impl ViewState {
    /// Sessions' frame work, in the order the window needs it.
    ///
    /// The plugin owns the store; every step below changes the window, and
    /// sessions shares the leaf set, the selection revision and the publish
    /// phase with it, so the loop lives here rather than behind a host trait.
    pub(in crate::nsh::window) fn sessions_pre_frame(&self) {
        self.reconcile_session_hosts();
    }

    pub(in crate::nsh::window) fn sessions_before_snapshot(&self) {
        self.sessions_window.submit_composers();
    }

    pub(in crate::nsh::window) fn sessions_publish_after(&self) {
        self.reconcile_session_hosts();
        let watermarks = octarium_ui_sessions::store::watermarks(&self.stores);
        self.sessions_window.observe_composers(watermarks);
        self.apply_session_selection();
    }

    /// The window work that follows a frame's sessions write.
    ///
    /// `published` is the plugin's answer: its store took a scoped publication,
    /// which the window treats like an accepted one for the phase after it.
    pub(in crate::nsh::window) fn sessions_after_frame(&self, published: bool) {
        if self.connection.is_none() {
            return;
        }
        if published {
            self.on_model_published();
        }
        // Outcomes and editor acknowledgements can arrive even if the frame's
        // workspace publication was rejected, and without a handle of their own.
        let created = self
            .sessions_handle()
            .map(|sessions| sessions.mailbox().take_created())
            .unwrap_or_default();
        self.dispatch_created_sessions(created);
        self.poll_workspace_creation();
        self.poll_first_send();
        self.drain_session_acknowledgements();
        self.reconcile_session_hosts();
    }

    pub(in crate::nsh::window) fn sessions_cleanup(&self) {
        self.sessions_window.cleanup_composers();
    }

    fn apply_session_selection(&self) {
        let watermarks = octarium_ui_sessions::store::watermarks(&self.stores);
        let rows = octarium_ui_sessions::store::rows(&self.stores);
        let open = self.topology.with_untracked(Tiling::leaves);
        for (index, leaf) in self.leaves.get_untracked().iter().enumerate() {
            if leaf
                .agent_awaiting
                .get()
                .is_some_and(|submission| watermarks.agent >= submission)
            {
                leaf.agent_awaiting.set(None);
            }
            if !self.navigation_blocked() {
                sessions::reconcile_selection(&rows, leaf.selected, leaf.selection_revision);
            }
            if open.contains(&LeafId(index)) {
                self.for_leaf(index).follow_created_session();
            }
        }
    }
}

impl ViewState {
    pub(crate) fn navigate_messages(&self, source: &ReadingSource, action: Navigation) {
        if let Some(handle) = self.sessions_handle()
            && let Err(error) = sessions::navigate_messages(
                handle,
                self.model.with_untracked(|model| model.request),
                source,
                action,
            )
        {
            self.model.update(|model| model.error = Some(error));
        }
    }

    pub(crate) fn request_history(
        &self,
        source: &ReadingSource,
        demand: octarium_ui_sessions::reading::history::HistoryDemand,
        request: u64,
        trigger: HistoryTrigger,
    ) -> Result<(), octarium_api::ErrorCode> {
        sessions::request_history(
            self.sessions_handle(),
            self.model.with_untracked(|model| model.request),
            request,
            source,
            demand,
            trigger,
        )
    }

    pub(in crate::nsh::window) fn dispatch_created_sessions(&self, created: Vec<CreatedSession>) {
        let rows = octarium_ui_sessions::store::rows(&self.stores);
        for (index, leaf) in self.leaves.get_untracked().into_iter().enumerate() {
            let owner = self.for_leaf(index);
            let selected = leaf.selected;
            let primary_surface = leaf.primary_surface;
            let selection_revision = leaf.selection_revision;
            sessions::dispatch_created_sessions(
                leaf.agent_selection,
                &created,
                primary_surface.get_untracked(),
                || {
                    !owner.leaf_close_locked()
                        && self
                            .topology
                            .with_untracked(|tree| tree.contains(LeafId(index)))
                },
                |next| {
                    self.model.with_untracked(|model| {
                        next.destination(
                            &agent::SelectionProjection {
                                connection: model.request,
                                service: model.service.as_ref(),
                                connected: model.connected,
                                workspace: model.selected.as_ref(),
                                sessions: &rows,
                                project_matches: &|workspace, project| {
                                    model.workspaces.iter().any(|row| {
                                        &row.key == workspace && &row.project_id == project
                                    })
                                },
                            },
                            selected.get_untracked().as_ref(),
                            selection_revision.get_untracked(),
                            owner
                                .selected_host()
                                .is_some_and(|host| host.composer.composing().get_untracked())
                                || self.files_window.composing.get_untracked()
                                || !primary_surface.get_untracked()
                                || self.navigation_blocked()
                                || owner
                                    .selected_host()
                                    .is_none_or(|host| host.composer.permission_source().is_none()),
                        )
                    })
                },
                |key| {
                    owner.admit_session(key.clone());
                },
            );
        }
    }

    pub(crate) fn select_session(&self, key: SessionKey) {
        if self.routed {
            return self.active().select_session(key);
        }
        self.admit_session(key);
    }
    pub(in crate::nsh::window) fn admit_session(&self, key: SessionKey) -> bool {
        let rows = octarium_ui_sessions::store::rows(&self.stores);
        let resource = self
            .model
            .with_untracked(|model| session_publication(model, &rows).resource(&key));
        self.sessions_window.admit_session(
            self.placements,
            self.leaf_id(),
            resource,
            key,
            &self.bus,
        )
    }

    /// Ask for one new session in the selected workspace. The App opens it
    /// once the worker reports it and the workspace lists it; the request is
    /// never replayed.
    pub(crate) fn create_session(&self) {
        self.create_session_with(None);
    }

    pub(in crate::nsh::window) fn create_session_with(&self, first: Option<FirstSession>) -> bool {
        if self.routed {
            return self.active().create_session_with(first);
        }
        self.activate();
        if self.creating_blocked().get_untracked() {
            return false;
        }
        let (Some(connection), Some(workspace)) = (
            &self.connection,
            self.model.with_untracked(|model| model.selected.clone()),
        ) else {
            return false;
        };
        let Some(sessions) = connection.feature::<SessionsHandle>() else {
            return false;
        };
        match sessions::create_session(
            sessions,
            workspace,
            self.session_awaiting,
            first,
            |receipt, submission| {
                self.first_send_creating(receipt, submission);
            },
        ) {
            Ok(()) => true,
            Err(error) => {
                self.model.update(|model| model.error = Some(error));
                false
            }
        }
    }

    /// New-session presses are unavailable without an observed workspace,
    /// during composition, or while one creation is still open.
    pub(crate) fn creating_blocked(&self) -> Memo<bool> {
        let unavailable = self.creating_unavailable();
        let state = self.clone();
        computed(move || unavailable.get() || state.navigation_blocked())
    }

    pub(crate) fn creating_unavailable(&self) -> Memo<bool> {
        let (model, awaiting) = (self.model, self.session_awaiting);
        let unavailable = self.connection.is_none();
        let state = self.clone();
        let stores = self.stores.clone();
        computed(move || {
            unavailable
                || state.leaf_close_locked()
                || awaiting.get().is_some()
                || model.with(|model| {
                    CreationStatus {
                        connected: model.connected,
                        has_workspace: model.selected.is_some(),
                        has_service: model.service.is_some(),
                        creating: octarium_ui_sessions::store::creating(&stores).is_some(),
                        archived_project: model
                            .selected
                            .as_ref()
                            .is_some_and(|key| model.workspace_project_archived(key)),
                    }
                    .unavailable()
                })
        })
    }
}

impl ViewState {
    /// The placement questions a Sessions pane asks, answered on the bus.
    pub(super) fn register_session_placement_events(&self) {
        let source = self.clone();
        self.bus
            .register::<SourceAvailable, bool>(std::rc::Rc::new(move |_: &SourceAvailable| {
                !source.navigation_blocked()
                    && !source.leaf_close_locked()
                    && source
                        .topology
                        .with_untracked(|tree| tree.contains(source.leaf_id()))
            }));
        let destination = self.clone();
        self.bus
            .register::<DestinationAvailable, bool>(std::rc::Rc::new(
                move |event: &DestinationAvailable| {
                    destination
                        .topology
                        .with_untracked(|tree| tree.contains(event.0))
                },
            ));
        let selected = self.clone();
        self.bus
            .register::<SelectedSessionLeaf, Option<LeafId>>(std::rc::Rc::new(
                move |event: &SelectedSessionLeaf| {
                    let key = &event.0;
                    selected.leaves.with_untracked(|leaves| {
                        leaves.iter().enumerate().find_map(|(index, leaf)| {
                            let id = LeafId(index);
                            (id != selected.leaf_id()
                                && selected.topology.with_untracked(|tree| tree.contains(id))
                                && leaf.selected.get_untracked().as_ref() == Some(key))
                            .then_some(id)
                        })
                    })
                },
            ));
        let replacement = self.clone();
        self.bus
            .register::<ReplacementAdmitted, bool>(std::rc::Rc::new(
                move |event: &ReplacementAdmitted| {
                    untracked(|| {
                        replacement.session_replacement_admitted(&event.resource, event.leaf)
                    })
                },
            ));
        let composer = self.clone();
        self.bus.register::<EnsureComposer, bool>(std::rc::Rc::new(
            move |event: &EnsureComposer| composer.ensure_session_host(&event.0),
        ));
        let focus = self.clone();
        self.bus
            .register::<RequestSessionFocus, bool>(std::rc::Rc::new(
                move |event: &RequestSessionFocus| {
                    if let Some(sessions) = focus.sessions_handle()
                        && let Err(error) = sessions.mailbox().focus(
                            focus.model.with_untracked(|model| model.request),
                            event.0.clone(),
                        )
                    {
                        focus.model.update(|model| model.error = Some(error));
                        return false;
                    }
                    true
                },
            ));
        let commit = self.clone();
        self.bus
            .register::<CommitSessionPlacement, ()>(std::rc::Rc::new(
                move |event: &CommitSessionPlacement| {
                    commit.commit_session_placement(
                        event.resource.clone(),
                        event.key.clone(),
                        event.leaf,
                    );
                },
            ));
    }

    /// The placement commit, in one batch over leaves and placements.
    fn commit_session_placement(&self, resource: ResourcePlacementId, key: SessionKey, id: LeafId) {
        let item = PaneItem::session(key.clone());
        let target = self.for_leaf(id.0);
        self.cancel_file_preparation();
        self.closed_tabs.update(|tabs| {
            tabs.retain(|(workspace, known)| workspace != &key.workspace || known != &item)
        });
        batch(|| {
            self.placements.update(|placements| {
                placements.place_resource(resource, id);
                placements.place_item(&key.workspace, &item, id);
            });
            for (index, leaf) in self.leaves.get_untracked().iter().enumerate() {
                if index != id.0 && leaf.selected.get_untracked().as_ref() == Some(&key) {
                    leaf.selected.set(None);
                    leaf.selection_revision.update(|revision| *revision += 1);
                }
            }
            target.activate();
            target.selection_revision.update(|revision| *revision += 1);
            target.selected.set(Some(key));
            target.primary_surface.set(true);
        });
    }
}

fn session_publication<'a>(model: &'a Model, rows: &'a [SessionRow]) -> SessionPublication<'a> {
    SessionPublication {
        request: model.request,
        service: model.service.as_ref(),
        workspace: model.selected.as_ref(),
        rows,
    }
}

fn project_host_model(
    stores: &StoreSlots,
    published: &Model,
    id: &HostId,
    retired: bool,
) -> HostModel {
    let watermarks = octarium_ui_sessions::store::watermarks(stores);
    let rows = octarium_ui_sessions::store::rows(stores);
    HostModel::project(
        published.request,
        published.connected,
        published.selected.as_ref(),
        published.service.as_ref(),
        watermarks.permission,
        published.error.as_deref(),
        &rows,
        id,
        retired,
    )
}

impl ViewState {
    pub(crate) fn session_hosts(&self) -> Vec<SessionComposerHost> {
        self.sessions_window.hosts.get()
    }

    pub(crate) fn selected_host(&self) -> Option<SessionComposerHost> {
        let key = self.selected.get()?;
        let incarnation = octarium_ui_sessions::store::row(&self.stores, &key)?.incarnation;
        self.sessions_window
            .selected_composer(&key, incarnation, |id| {
                self.placed_host_leaf(id) == Some(self.leaf_id())
            })
    }

    /// A selected logical tab can be waiting for an incarnation transition.
    /// This is presentation, not permission to use the old native host.
    pub(crate) fn session_transition(&self) -> Option<octarium_i18n::message::MessageId> {
        if self.selected_host().is_some() || !self.primary_surface.get() {
            return None;
        }
        let workspace = self.selected_workspace.get()?;
        let rows = octarium_ui_sessions::store::rows(&self.stores);
        self.model.with(|model| {
            self.placements.with(|placements| {
                session_publication(model, &rows).transition(
                    placements,
                    sessions::SessionTransition {
                        leaf: self.leaf_id(),
                        window_workspace: &workspace,
                        observing: matches!(model.status, Status::Observing)
                            && model
                                .observed_scope()
                                .is_some_and(|(_, current)| current == &workspace),
                        selected: self.selected.get().as_ref(),
                    },
                    || self.navigation_blocked(),
                    |resource, leaf| self.session_replacement_admitted(resource, leaf),
                )
            })
        })
    }

    /// Reconcile only already-admitted logical tabs. No focus/Open call, selection
    /// mutation or receipt replay: publication replaces the exact resource in place.
    pub(in crate::nsh::window) fn reconcile_session_hosts(&self) {
        self.reconcile_session_placements();
        self.collect_session_hosts();
    }

    fn reconcile_session_placements(&self) {
        let rows = octarium_ui_sessions::store::rows(&self.stores);
        self.model.with_untracked(|model| {
            self.sessions_window.reconcile_placements(
                self.placements,
                session_publication(model, &rows),
                ComposerPlacement {
                    body_required: &|key| self.session_body_required(key),
                    ensure_body: &|key| self.ensure_session_host(key),
                    replacement_admitted: &|resource, leaf| {
                        self.session_replacement_admitted(resource, leaf)
                    },
                },
            )
        });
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

    pub(crate) fn current(&self) -> Option<octarium_ui_sessions::reading::row::SessionRow> {
        self.selected_host()?.composer.current().get()
    }

    pub(in crate::nsh::window) fn ensure_session_host(&self, key: &SessionKey) -> bool {
        let incarnation =
            octarium_ui_sessions::store::with_store_untracked(&self.stores, |store| {
                store.row(key).map(|row| row.incarnation)
            })
            .flatten();
        self.sessions_window.ensure_composer(
            key,
            incarnation,
            || self.collect_session_hosts(),
            |id| self.composer_required(id),
            || {
                let state = self.clone();
                let error_model = self.model;
                let stores = self.stores.clone();
                ComposerHostContext {
                    owner: self.leaf_owner,
                    published: self.model,
                    project: Rc::new(move |model: &Model, id: &HostId, retired| {
                        project_host_model(&stores, model, id, retired)
                    }),
                    publish_error: Rc::new(move |error| {
                        if error_model.with_untracked(|m| m.error.as_ref() != Some(&error)) {
                            error_model.update(|m| m.error = Some(error));
                        }
                    }),
                    composition_ended: Rc::new(move |id| state.host_composition_end(id)),
                    render: self.render_reading_text(),
                }
            },
        )
    }

    pub(crate) fn host_leaf(&self, id: &HostId) -> Option<LeafId> {
        self.sessions_window.composer_leaf(
            id,
            || self.published_host(id),
            || self.placed_host_leaf(id),
        )
    }

    fn published_host(&self, id: &HostId) -> bool {
        let selected = self.model.with(|model| model.selected.clone());
        selected.as_ref() == Some(&id.key.workspace)
            && octarium_ui_sessions::store::with_store(&self.stores, |store| {
                store
                    .row(&id.key)
                    .is_some_and(|row| row.incarnation == id.incarnation)
            })
            .unwrap_or(false)
    }

    fn placed_host_leaf(&self, id: &HostId) -> Option<LeafId> {
        self.placements.with(|p| p.resources.iter().find_map(|(r, leaf)| {
            matches!(&r.identity, ResourceIdentity::Session { key, incarnation, .. } if key == &id.key && *incarnation == id.incarnation)
                .then_some(*leaf).filter(|leaf| self.topology.with(|t| t.contains(*leaf)))
        }))
    }

    pub(crate) fn can_focus_host(&self, host: &SessionComposerHost) -> bool {
        host.live()
            && !host.retired.get()
            && self.published_host(&host.id)
            && self.host_leaf(&host.id).is_some()
    }

    pub(crate) fn focus_host(&self, host: &SessionComposerHost) {
        if !self.can_focus_host(host) {
            return;
        }
        self.sessions_window.touch_composer(host);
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
        let rows = octarium_ui_sessions::store::rows(&self.stores);
        sessions::reconcile_selection(&rows, state.selected, state.selection_revision);
    }

    pub(in crate::nsh::window) fn close_session_host(
        &self,
        key: &SessionKey,
        incarnation: Option<u64>,
    ) {
        self.sessions_window.retire_composer(key, incarnation);
    }

    pub(in crate::nsh::window) fn collect_session_hosts(&self) {
        let rows = octarium_ui_sessions::store::rows(&self.stores);
        self.sessions_window.collect_retired_composers(&rows);
        self.sessions_window
            .reclaim_composers(HOST_SOFT_LIMIT, |id| self.composer_required(id));
        self.sessions_window.collect_instances(self.placements);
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

    fn host_close_locked(&self, id: &HostId) -> bool {
        let key = &id.key;
        let placed = self.placed_host_leaf(id);
        self.closes.with_untracked(|queue| {
            queue.requests.iter().any(|request| {
                let capture = &request.capture;
                Some(capture.leaf) == placed
                    || capture
                        .resources
                        .iter()
                        .any(|(_, identity)| session_identity_matches(identity, id))
                    || capture
                        .background
                        .iter()
                        .any(|resource| session_identity_matches(&resource.identity, id))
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

    fn composer_required(&self, id: &HostId) -> bool {
        !self.published_host(id)
            || self.session_body_required(&id.key)
            || self.host_close_locked(id)
    }

    #[cfg(test)]
    pub(in crate::nsh::window) fn submit_session_hosts(&self) {
        self.sessions_window.submit_composers();
    }

    #[cfg(test)]
    pub(in crate::nsh::window) fn observe_session_hosts(
        &self,
        watermarks: octarium_ui_sessions::controller::mailbox::Watermarks,
    ) {
        self.sessions_window.observe_composers(watermarks);
    }

    pub(in crate::nsh::window) fn drain_session_acknowledgements(&self) {
        let acks = self
            .sessions_window
            .port()
            .map_or_else(Vec::new, |port| port.take_applied_edits());
        self.acknowledge_session_hosts(acks);
    }

    pub(in crate::nsh::window) fn acknowledge_session_hosts(
        &self,
        acks: Vec<octarium_ui_sessions::composer::edits::EditAck>,
    ) {
        self.sessions_window.acknowledge_composers(acks);
        self.collect_session_hosts();
    }

    #[cfg(test)]
    pub(in crate::nsh::window) fn cleanup_session_hosts(&self) {
        self.sessions_window.cleanup_composers();
    }
}

fn session_identity_matches(identity: &ResourceIdentity, id: &HostId) -> bool {
    matches!(identity,
        ResourceIdentity::Session { key, incarnation, .. }
            if key == &id.key && *incarnation == id.incarnation)
}

impl ViewState {
    #[cfg(test)]
    pub(crate) fn session_instances(&self) -> Vec<sessions::SessionInstance> {
        self.sessions_window.instances.get()
    }
}

impl ViewState {
    /// The sessions runtime handle for the current connection.
    ///
    /// Plugins read it from the frame's handle table; the window keeps this for
    /// its own frame driving.
    fn sessions_handle(&self) -> Option<&octarium_ui_sessions::plugin::SessionsHandle> {
        self.connection
            .as_ref()?
            .feature::<octarium_ui_sessions::plugin::SessionsHandle>()
    }
}
