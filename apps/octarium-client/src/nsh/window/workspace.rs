//! Window workspace selection and reconnect admission.
use octarium_api::{ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use octarium_domain::workspace::ProjectId;
use octarium_sync::PoisonExt;

use crate::runtime::session::FirstSession;

pub(super) struct ProjectRegistration {
    request: u64,
    service: ServiceId,
    page: Page,
    receipt: crate::runtime::ProjectRegistration,
    added: Option<ProjectId>,
    destination: ProjectDestination,
}

#[derive(Clone, Copy)]
enum ProjectDestination {
    OpenDraft(Signal<bool>),
    SelectInDraft {
        visit: u64,
        status: Signal<DraftProjectAdd>,
    },
}

#[derive(Clone, Default, PartialEq)]
pub(crate) enum DraftProjectAdd {
    #[default]
    Idle,
    Picking,
    Pending,
    Failed(String),
}

impl DraftProjectAdd {
    pub(crate) fn is_busy(&self) -> bool {
        matches!(self, Self::Picking | Self::Pending)
    }
}

#[derive(Clone)]
pub(super) enum Creation {
    Registering {
        request: u64,
        service: ServiceId,
        receipt: crate::runtime::CreateWorkspaceResult,
        first: FirstSession,
    },
    Opening {
        request: u64,
        key: WorkspaceKey,
        first: FirstSession,
    },
}

use super::*;

impl ViewState {
    pub(in crate::nsh) fn remove_project(
        &self,
        request: u64,
        service: ServiceId,
        project: ProjectId,
        version: RegistryVersion,
    ) -> Result<(), String> {
        let Some(connection) = &self.connection else {
            return Ok(());
        };
        connection.remove_project(crate::runtime::archive::RemoveProject {
            request,
            service,
            project,
            version,
        })
    }

    /// App owns the selected workspace; the model supplies its current label.
    /// An admitted target can be shown while its observation is still opening.
    pub(crate) fn workspace(&self) -> Memo<Option<WorkspaceRow>> {
        let selection = self.workspace_selection;
        let model = self.model;
        computed(move || {
            let selected = selection.with(|selection| selection.selected().cloned());
            model.with(|model| {
                model
                    .workspaces
                    .iter()
                    .find(|row| selected.as_ref() == Some(&row.key))
                    .cloned()
            })
        })
    }
    pub(crate) fn reconnect(&self) {
        if self.navigation_blocked() {
            return;
        }
        if let Some(connection) = &self.connection {
            let mut selection = self.workspace_selection.get_untracked();
            match selection.reconnect(connection.as_ref()) {
                Ok(()) => {
                    let request = selection.request();
                    self.workspace_selection.set(selection);
                    // Navigation ends every leaf's wait without replaying requests.
                    self.clear_leaf_selections();
                    self.model.set(Model::connecting(request));
                }
                Err(error) => self.model.update(|model| model.error = Some(error)),
            }
        }
    }
    pub(super) fn clear_leaf_selections(&self) {
        self.cancel_file_preparation();
        for leaf in self.leaves.get_untracked() {
            leaf.selection_revision.update(|revision| *revision += 1);
            leaf.selected.set(None);
            leaf.primary_surface.set(true);
            leaf.session_awaiting.set(None);
            leaf.agent_awaiting.set(None);
            leaf.agent_selection.set(agent::Selection::default());
        }
    }
    /// Ask for a project folder with the system panel and hand it to the
    /// worker, which validates and registers it with the daemon. Cancelling
    /// the panel does nothing. `title` and `button` are the panel's localized
    /// copy.
    pub(crate) fn pick_draft_project(
        &self,
        service: ServiceId,
        title: String,
        button: String,
        status: Signal<DraftProjectAdd>,
        owner: Owner,
    ) {
        self.pick_draft_project_with(service, status, owner, async move {
            nsh_core::element::pick_paths(
                nsh_core::file_dialog::OpenDialog::folders()
                    .title(title)
                    .button_label(button),
            )
            .await
            .map_err(|error| error.to_string())
        });
    }

    pub(super) fn pick_draft_project_with(
        &self,
        service: ServiceId,
        status: Signal<DraftProjectAdd>,
        owner: Owner,
        picker: impl std::future::Future<Output = Result<Option<Vec<std::path::PathBuf>>, String>>
        + 'static,
    ) {
        if !owner.is_live()
            || !self.can_add_draft_project(&service)
            || status.get_untracked().is_busy()
        {
            return;
        }
        let state = self.clone();
        let request = self.workspace_selection.get_untracked().request();
        let visit = self.draft_visit.get_untracked();
        status.set(DraftProjectAdd::Picking);
        // The menu can unmount before the picker first polls. The draft owns the task.
        owner.run(|| {
            spawn(async move {
                let picked = picker.await;
                if state.draft_visit.get_untracked() != visit
                    || state.page.get_untracked() != Page::LocalDraft
                {
                    status.set(DraftProjectAdd::Idle);
                    return;
                }
                match picked {
                    Ok(Some(paths))
                        if state.workspace_selection.get_untracked().request() == request
                            && state.can_add_draft_project(&service) =>
                    {
                        if let Some(root) = paths.into_iter().next() {
                            status.set(DraftProjectAdd::Pending);
                            state.register_project_on(
                                root,
                                request,
                                service,
                                ProjectDestination::SelectInDraft { visit, status },
                            );
                        } else {
                            status.set(DraftProjectAdd::Idle);
                        }
                    }
                    Err(error) => status.set(DraftProjectAdd::Failed(error)),
                    _ => status.set(DraftProjectAdd::Idle),
                }
            })
        });
    }

    fn can_add_draft_project(&self, service: &ServiceId) -> bool {
        self.page.get_untracked() == Page::LocalDraft
            && !self.navigation_blocked()
            && self.project_registration.borrow().is_none()
            && self
                .model
                .with_untracked(|model| model.draft_projects(service).is_some())
    }

    pub(crate) fn draft_visit(&self) -> ReadSignal<u64> {
        self.draft_visit.read_only()
    }

    pub(in crate::nsh) fn read_draft_branches(
        &self,
        source: draft_checkout::Source,
    ) -> Result<draft_checkout::Receipt, String> {
        self.connection
            .as_ref()
            .ok_or_else(|| "Daemon connection unavailable".to_owned())?
            .draft_worktree(source)
    }

    pub(crate) fn add_draft_project(
        &self,
        service: ServiceId,
        root: std::path::PathBuf,
        status: Signal<DraftProjectAdd>,
    ) {
        if !self.can_add_draft_project(&service) || status.get_untracked().is_busy() {
            return;
        }
        status.set(DraftProjectAdd::Pending);
        self.register_project_on(
            root,
            self.workspace_selection.get_untracked().request(),
            service,
            ProjectDestination::SelectInDraft {
                visit: self.draft_visit.get_untracked(),
                status,
            },
        );
    }

    pub(crate) fn register_project(&self, root: std::path::PathBuf, drawer: Signal<bool>) {
        let request = self.workspace_selection.get_untracked().request();
        let Some(service) = self.model.with_untracked(|model| {
            let service = model.registry_service.as_ref()?;
            model
                .matches_registry(request, service)
                .then(|| service.clone())
        }) else {
            return;
        };
        if self.navigation_blocked() || self.project_registration.borrow().is_some() {
            return;
        }
        self.register_project_on(
            root,
            request,
            service,
            ProjectDestination::OpenDraft(drawer),
        );
    }

    fn register_project_on(
        &self,
        root: std::path::PathBuf,
        request: u64,
        service: ServiceId,
        destination: ProjectDestination,
    ) {
        let result = self
            .connection
            .as_ref()
            .ok_or_else(|| "Connection unavailable".to_owned())
            .and_then(|connection| connection.add_project(root, request, service.clone()));
        match result {
            Ok(receipt) => {
                self.project_registration.replace(Some(ProjectRegistration {
                    request,
                    service,
                    page: self.page.get_untracked(),
                    receipt,
                    added: None,
                    destination,
                }));
            }
            Err(error) => self.project_add_error(destination, error),
        }
    }

    fn project_add_error(&self, destination: ProjectDestination, error: String) {
        match destination {
            ProjectDestination::OpenDraft(_) => {
                self.model.update(|model| model.error = Some(error))
            }
            ProjectDestination::SelectInDraft { status, .. } => {
                status.try_set(DraftProjectAdd::Failed(error));
            }
        }
    }

    pub(super) fn poll_project_registration(&self) {
        use std::sync::mpsc::TryRecvError;

        let Some(mut pending) = self.project_registration.take() else {
            return;
        };
        if matches!(pending.destination, ProjectDestination::SelectInDraft { visit, .. } if visit != self.draft_visit.get_untracked())
            || self.workspace_selection.get_untracked().request() != pending.request
            || self.page.get_untracked() != pending.page
            || !self.model.with_untracked(|model| {
                model.request == pending.request && model.draft_projects(&pending.service).is_some()
            })
        {
            if let ProjectDestination::SelectInDraft { status, .. } = pending.destination {
                status.try_set(DraftProjectAdd::Idle);
            }
            return;
        }
        if pending.added.is_none() {
            match pending.receipt.try_recv() {
                Ok(Ok(project)) => pending.added = Some(project),
                Ok(Err(error)) => {
                    self.project_add_error(pending.destination, error);
                    return;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.project_add_error(
                        pending.destination,
                        "Project registration unavailable".into(),
                    );
                    return;
                }
            }
        }
        if let Some(project) = &pending.added
            && self.model.with_untracked(|model| {
                model
                    .draft_projects(&pending.service)
                    .is_some_and(|rows| rows.iter().any(|row| &row.id == project))
            })
        {
            let selection = (pending.request, pending.service.clone(), project.clone());
            match pending.destination {
                ProjectDestination::OpenDraft(drawer)
                    if self.open_draft(Some(selection.clone())) =>
                {
                    drawer.set(false);
                    return;
                }
                ProjectDestination::SelectInDraft { status, .. } if !self.navigation_blocked() => {
                    batch(|| {
                        if status.try_set(DraftProjectAdd::Idle) {
                            self.draft_project.set(Some(selection));
                        }
                    });
                    return;
                }
                _ => {}
            }
        }
        self.project_registration.replace(Some(pending));
    }
    pub(crate) fn workspace_creation_blocked(&self) -> Memo<bool> {
        let state = self.clone();
        computed(move || {
            state.connection.is_none()
                || state.workspace_creation.get().is_some()
                || state.first_send.with(Option::is_some)
                || state.navigation_blocked()
                || state.model.with(|model| !model.connected)
        })
    }

    #[cfg(test)]
    pub(in crate::nsh) fn create_workspace(
        &self,
        project: ProjectId,
        first: FirstSession,
        animate_dock: bool,
    ) -> bool {
        if self.page.get_untracked() != Page::LocalDraft
            || self.workspace_creation_blocked().get_untracked()
        {
            return false;
        }
        let Some((request, service)) = self.model.with_untracked(|model| {
            let service = model.registry_service.clone()?;
            model
                .projects
                .iter()
                .any(|row| row.id == project)
                .then_some((model.request, service))
        }) else {
            return false;
        };

        self.create_workspace_on(request, service, project, first, animate_dock, None)
    }

    /// Submit the captured composer configuration on its own host.
    pub(in crate::nsh) fn create_workspace_on(
        &self,
        request: u64,
        service: ServiceId,
        project: ProjectId,
        first: FirstSession,
        animate_dock: bool,
        worktree_base: Option<String>,
    ) -> bool {
        if self.page.get_untracked() != Page::LocalDraft
            || self.workspace_creation_blocked().get_untracked()
            || !self.model.with_untracked(|model| {
                model.request == request
                    && model
                        .draft_projects(&service)
                        .is_some_and(|rows| rows.iter().any(|row| row.id == project))
            })
        {
            return false;
        }
        let Some(connection) = &self.connection else {
            return false;
        };
        let Some(title) = first.initial.name.clone() else {
            return false;
        };
        match connection.create_workspace(request, service.clone(), project, title, worktree_base) {
            Ok(receipt) => {
                self.start_first_send(first.receipt.clone(), animate_dock);
                self.workspace_creation.set(Some(Creation::Registering {
                    request,
                    service,
                    receipt,
                    first,
                }));
                true
            }
            Err(error) => {
                self.model.update(|model| model.error = Some(error));
                false
            }
        }
    }

    pub(super) fn poll_workspace_creation(&self) {
        match self.workspace_creation.get_untracked() {
            Some(Creation::Registering {
                request,
                service,
                receipt,
                first,
            }) => {
                if !self.model.with_untracked(|model| {
                    model.request == request && model.draft_projects(&service).is_some()
                }) {
                    // A newer workspace selection/reconnect wins. A registered row
                    // remains in the daemon even if we no longer open it here.
                    self.workspace_creation.set(None);
                    *first.receipt.lock_or_recover() = Some(false);
                    return;
                }
                let Some(result) = receipt.lock_or_recover().take() else {
                    return;
                };
                self.workspace_creation.set(None);
                let result = result.and_then(|(key, project)| {
                    if self.page.get_untracked() != Page::LocalDraft
                        || !self.first_send_owns_navigation(&first.receipt)
                        || self.navigation_blocked()
                    {
                        return Err(
                            "The workspace was created, but the composer is no longer active"
                                .into(),
                        );
                    }
                    let connection = self.connection.as_ref().ok_or("Connection unavailable")?;
                    self.checkpoint_layout();
                    let mut selection = self.workspace_selection.get_untracked();
                    let request =
                        connection.select_provisioned(key.clone(), request, service, project)?;
                    selection.record_admitted(request, key.clone());
                    batch(|| {
                        self.first_send_opening(request, key.clone());
                        self.present_workspace_selection(selection);
                    });
                    self.workspace_creation.set(Some(Creation::Opening {
                        request,
                        key,
                        first: first.clone(),
                    }));
                    Ok(())
                });
                if let Err(error) = result {
                    *first.receipt.lock_or_recover() = Some(false);
                    self.model.update(|model| model.error = Some(error));
                }
            }
            Some(Creation::Opening {
                request,
                key,
                first,
            }) => {
                let (current, observing, opening) = self.model.with_untracked(|model| {
                    (
                        model.request == request && model.selected.as_ref() == Some(&key),
                        model.status == Status::Observing && model.service.is_some(),
                        model.status == Status::OpeningWorkspace,
                    )
                });
                if !current
                    || !self.first_send_owns_navigation(&first.receipt)
                    || (!opening && !observing)
                {
                    self.workspace_creation.set(None);
                    *first.receipt.lock_or_recover() = Some(false);
                } else if observing {
                    // The observed workspace owns the first send. Local layout
                    // hydration and native focus may never complete.
                    self.workspace_creation.set(None);
                    if !self.create_session_with(Some(first.clone())) {
                        *first.receipt.lock_or_recover() = Some(false);
                    }
                }
            }
            None => {}
        }
    }

    /// Open the configurable composer without registering a workspace.
    pub(crate) fn open_draft(
        &self,
        project: Option<(
            u64,
            octarium_api::ServiceId,
            octarium_domain::workspace::ProjectId,
        )>,
    ) -> bool {
        self.show_draft(project, true)
    }

    /// `explicit` records a user navigation. A default draft leaves the startup
    /// workspace restore free to win, so it never claims that intent.
    fn show_draft(
        &self,
        project: Option<(
            u64,
            octarium_api::ServiceId,
            octarium_domain::workspace::ProjectId,
        )>,
        explicit: bool,
    ) -> bool {
        if self.navigation_blocked() {
            return false;
        }
        // A retained project action is valid only for its original registry.
        // Refuse it before opening the generic composer or closing the drawer.
        if let Some((request, service, id)) = &project
            && !self.model.with_untracked(|model| {
                model.request == *request
                    && model
                        .draft_projects(service)
                        .is_some_and(|rows| rows.iter().any(|row| &row.id == id))
            })
        {
            return false;
        }
        batch(|| {
            self.abandon_first_send();
            if explicit {
                self.explicit_workspace_navigation.set(true);
            }
            self.draft_visit
                .update(|visit| *visit = visit.wrapping_add(1));
            self.page.set(Page::LocalDraft);
            self.draft_project.set(project);
        });
        true
    }

    /// The shell's default surface while no workspace is selected.
    pub(crate) fn open_default_draft(&self) -> bool {
        self.defaults_to_draft() && self.show_draft(None, false)
    }

    /// A settled window with no selected workspace opens the new-workspace
    /// draft: the empty shell offers creation instead of an interstitial
    /// "select a workspace" landing.
    fn defaults_to_draft(&self) -> bool {
        self.page.get() == Page::Workspace
            && !self.first_send_held()
            && !self.navigation_blocked()
            && self.model.with(|model| {
                model.selected.is_none()
                    && model.connected
                    && model.registry_service.is_some()
                    && model.registry_request == Some(model.request)
                    && !matches!(
                        model.status,
                        Status::Connecting | Status::WorkerUnavailable | Status::OpeningWorkspace
                    )
            })
    }

    pub(crate) fn checkpoint_archive_layout(&self, key: &octarium_api::WorkspaceKey) {
        if self.selected_workspace.get_untracked().as_ref() == Some(key) {
            self.checkpoint_layout();
        }
    }

    /// A draft can retain a selected key without displaying that workspace.
    pub(crate) fn is_current_workspace(&self, key: &octarium_api::WorkspaceKey) -> bool {
        self.page.get_untracked() == Page::Workspace
            && self.selected_workspace.get_untracked().as_ref() == Some(key)
    }

    pub(crate) fn select_workspace(&self, key: octarium_api::WorkspaceKey) {
        if self.navigation_blocked() {
            return;
        }
        self.explicit_workspace_navigation.set(true);
        if self.is_current_workspace(&key) {
            self.abandon_first_send();
            return;
        }
        let started = std::time::Instant::now();
        self.checkpoint_layout();
        let checkpoint_duration = started.elapsed();
        if let Some(connection) = &self.connection {
            let hints = self.placements.with_untracked(|placements| {
                let mut hints = Vec::new();
                for ((workspace, _), tabs) in &placements.destinations {
                    if workspace == &key
                        && let Some(session) = tabs
                            .selected
                            .as_ref()
                            .and_then(crate::nsh::window::pane::item::PaneItem::as_session)
                        && !hints.contains(session)
                        && !self.dock_session_closed(&key, session)
                    {
                        hints.push(session.clone());
                    }
                }
                hints
            });
            let mut selection = self.workspace_selection.get_untracked();
            match selection.select_workspace_with_hints(connection.as_ref(), key, hints) {
                Ok(()) => {
                    let request = selection.request();
                    batch(|| {
                        self.abandon_first_send();
                        self.present_workspace_selection(selection);
                    });
                    crate::logging::workspace_selection(
                        request,
                        "layout_checkpoint",
                        "ready",
                        checkpoint_duration,
                    );
                    crate::logging::workspace_selection(
                        request,
                        "opening_model",
                        "ready",
                        started.elapsed(),
                    );
                }
                Err(error) => self.model.update(|model| model.error = Some(error)),
            }
        }
    }

    fn present_workspace_selection(&self, selection: WorkspaceSelection) {
        let request = selection.request();
        let selected = selection.selected().cloned();
        // Publish the target and clear outgoing selections together so pane
        // projections never recompute against a half-switched workspace.
        batch(|| {
            self.explicit_workspace_navigation.set(true);
            self.workspace_selection.set(selection);
            self.page.set(Page::Workspace);
            self.clear_leaf_selections();
            if let Some(workspace) = &selected {
                self.stage_workspace_frame(workspace);
            }
            // Drop the old binding facts. Admission is not observation.
            self.model.update(|model| {
                model.request = request;
                model.selected = selected;
                model.service = None;
                model.registry_request = None;
                model.sessions.clear();
                model.error = None;
                model.status = Status::OpeningWorkspace;
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use nsh_core::element::reactive::Runtime;
    use octarium_api::{BackendId, WorkspaceKey};
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;
    use crate::nsh::window::pane::projection::{Pane, PaneItem};

    #[test]
    fn admitted_workspace_switch_publishes_only_target_pane_items() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let workspace = |name| WorkspaceKey {
            backend: BackendId::parse("pane-test").unwrap(),
            workspace: WorkspaceId::parse(name).unwrap(),
        };
        let (outgoing, incoming) = (workspace("outgoing"), workspace("incoming"));
        let session = SessionKey {
            workspace: outgoing.clone(),
            session: SessionId::new("outgoing-session"),
        };
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (owner, state) = create_root(|| {
            let state = ViewState::fixture_unavailable().for_leaf(0);
            state.model.update(|model| model.selected = Some(outgoing));
            state.selected.set(Some(session.clone()));
            state.placements.update(|placements| {
                let target = placements
                    .destinations
                    .entry((incoming.clone(), LeafId(0)))
                    .or_default();
                target.items = vec![PaneItem::terminal(7)];
            });
            let items = Pane::new(&state).items();
            let seen = Rc::clone(&seen);
            effect(move || seen.borrow_mut().push(items.get()));
            state
        });
        assert_eq!(*seen.borrow(), vec![vec![PaneItem::session(session)]]);
        seen.borrow_mut().clear();

        let mut selection = state.workspace_selection.get_untracked();
        selection.record_admitted(7, incoming.clone());
        state.present_workspace_selection(selection);

        assert_eq!(*seen.borrow(), vec![vec![PaneItem::terminal(7)]]);
        assert!(state.selected.get_untracked().is_none());
        state.model.with_untracked(|model| {
            assert_eq!(model.selected.as_ref(), Some(&incoming));
            assert_eq!(model.request, 7);
            assert_eq!(model.status, Status::OpeningWorkspace);
        });
        owner.dispose();
    }

    #[test]
    fn a_settled_registry_without_a_selection_opens_the_new_workspace_draft() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, state) = create_root(|| {
            let state = ViewState::fixture_unavailable().for_leaf(0);
            state.model.update(|model| {
                model.connected = true;
                model.registry_request = Some(model.request);
                model.registry_service = Some(octarium_api::ServiceId {
                    backend: BackendId::parse("draft-default").unwrap(),
                    epoch: 1,
                });
                model.status = Status::SelectWorkspace;
            });
            state
        });
        assert_eq!(state.page.get_untracked(), Page::Workspace);
        assert!(state.open_default_draft());
        assert_eq!(state.page.get_untracked(), Page::LocalDraft);
        assert!(
            !state.explicit_workspace_navigation.get_untracked(),
            "a default draft never claims a navigation the user did not make"
        );

        // A selected workspace is never replaced by a draft, and an unsettled
        // registry keeps the landing while the worker is still connecting.
        state.page.set(Page::Workspace);
        state.model.update(|model| {
            model.selected = Some(WorkspaceKey {
                backend: BackendId::parse("draft-default").unwrap(),
                workspace: WorkspaceId::new(),
            });
        });
        assert!(!state.open_default_draft());
        assert_eq!(state.page.get_untracked(), Page::Workspace);
        state.model.update(|model| {
            model.selected = None;
            model.status = Status::Connecting;
        });
        assert!(!state.open_default_draft());
        assert_eq!(state.page.get_untracked(), Page::Workspace);
        owner.dispose();
    }
}
