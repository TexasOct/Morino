//! Host-scoped catalog and connection settings in the host manager.
use octarium_api::{ServiceId, snapshots::RegistryVersion};
use octarium_domain::workspace::ProjectId;

use super::*;
use crate::{
    daemon::ProfileId,
    nsh::window::{
        host_settings::HostChange,
        model::{ATTACHED_DAEMON_ROW, DaemonEndpointSummary, DaemonRow, LOCAL_DAEMON_ROW},
    },
};

#[derive(Clone, PartialEq)]
pub(super) enum HostTarget {
    Local,
    Attached,
    Remote(ProfileId),
}

impl HostTarget {
    fn row<'a>(&self, rows: &'a [DaemonRow]) -> Option<&'a DaemonRow> {
        rows.iter().find(|row| match self {
            Self::Local => row.key == LOCAL_DAEMON_ROW,
            Self::Attached => row.key == ATTACHED_DAEMON_ROW,
            Self::Remote(id) => row.id.as_ref() == Some(id),
        })
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct HostScope {
    service: ServiceId,
    version: RegistryVersion,
}

impl HostScope {
    fn capture(row: Option<&DaemonRow>) -> Option<Self> {
        let row = row?;
        if !row.connected || !matches!(row.endpoint, DaemonEndpointSummary::Unix { .. }) {
            return None;
        }
        Some(Self {
            service: row.service.clone()?,
            version: row.registry_version.clone()?,
        })
    }

    fn send(
        self,
        state: &ViewState,
        target: &HostTarget,
        change: HostChange,
    ) -> Result<HostReply, String> {
        let current = state
            .model
            .with_untracked(|model| Self::capture(target.row(&model.daemons)));
        if current.as_ref() != Some(&self) {
            return Err("The host or project list changed. Open its settings again.".into());
        }
        state.change_host(self.service, self.version, change)
    }
}

pub(super) struct Detail<'a, B> {
    pub(super) state: &'a ViewState,
    pub(super) manager: HostManager,
    pub(super) copy: Locale,
    pub(super) blocked: B,
}

impl<B: Fn() -> bool + Copy + 'static> Detail<'_, B> {
    pub(super) fn local_row(&self) -> View {
        let Self {
            state,
            manager,
            copy,
            blocked,
        } = *self;
        let model = state.model;
        octarium_ui_component::surface::item_card()
            .rounded(px(shape::MEDIA))
            .border(px(0.0))
            .bg(style::neutral(style::surface::BADGE))
            .test_id("host-manager-local")
            .child(
                text(move || {
                    model.with(|m| {
                        HostTarget::Local
                            .row(&m.daemons)
                            .and_then(|r| r.hostname.clone())
                            .unwrap_or_else(|| localize(copy, MessageId::NavigatorHostLocal))
                    })
                })
                .modern_type(typography::PROJECT)
                .truncate(),
            )
            .child(
                text(move || {
                    let id = model.with(|m| status(HostTarget::Local.row(&m.daemons)));
                    localize(copy, id)
                })
                .modern_secondary(),
            )
            .child(dialog::actions().child(action(
                copy,
                MessageId::NavigatorHostDetails,
                blocked,
                move || manager.inspect(HostTarget::Local),
            )))
    }

    pub(super) fn attached_row(&self) -> Option<View> {
        let Self {
            state,
            manager,
            copy,
            blocked,
        } = *self;
        let model = state.model.get();
        let row = HostTarget::Attached.row(&model.daemons)?;
        Some(
            octarium_ui_component::surface::item_card()
                .rounded(px(shape::MEDIA))
                .border(px(0.0))
                .bg(style::neutral(style::surface::BADGE))
                .child(
                    text(
                        row.hostname
                            .clone()
                            .unwrap_or_else(|| localize(copy, MessageId::NavigatorHostAttached)),
                    )
                    .modern_type(typography::PROJECT)
                    .truncate(),
                )
                .child(text(localize(copy, status(Some(row)))).modern_secondary())
                .child(dialog::actions().child(action(
                    copy,
                    MessageId::NavigatorHostDetails,
                    blocked,
                    move || manager.inspect(HostTarget::Attached),
                ))),
        )
    }

    pub(super) fn host(
        &self,
        body: View,
        target: HostTarget,
        catalog: Option<&ProfileCatalog>,
    ) -> View {
        let Self {
            state,
            manager,
            copy,
            blocked,
        } = *self;
        let model = state.model.get();
        let row = target.row(&model.daemons);
        let scope = HostScope::capture(row);
        let record = match &target {
            HostTarget::Local | HostTarget::Attached => None,
            HostTarget::Remote(id) => catalog.and_then(|c| c.get(id)),
        };
        let name = record
            .map(|r| r.configuration.label.clone())
            .or_else(|| row.and_then(|r| r.hostname.clone()))
            .unwrap_or_else(|| {
                localize(
                    copy,
                    match &target {
                        HostTarget::Local => MessageId::NavigatorHostLocal,
                        HostTarget::Attached => MessageId::NavigatorHostAttached,
                        HostTarget::Remote(_) => MessageId::NavigatorHostRemote,
                    },
                )
            });
        let mut body = body
            .child(text(name.clone()).modern_type(typography::HEADING))
            .child(text(localize(copy, status(row))).modern_secondary());
        let connected = row.is_some_and(|r| r.connected);
        let connecting = row.is_some_and(|r| r.connecting);
        let startup = row.is_some_and(|row| row.primary);
        match &target {
            HostTarget::Local | HostTarget::Attached => {
                let retry = state.clone();
                let edit_target = target.clone();
                let retry_name = name.clone();
                body = body
                    .child(
                        text(localize(copy, MessageId::NavigatorHostPrivateConnection))
                            .modern_secondary(),
                    )
                    .child(
                        dialog::actions()
                            .child(action(
                                copy,
                                MessageId::NavigatorHostName,
                                {
                                    let disabled = scope.is_none();
                                    move || blocked() || disabled
                                },
                                {
                                    let scope = scope.clone();
                                    move || {
                                        if let Some(scope) = scope.clone() {
                                            manager.edit_name(
                                                edit_target.clone(),
                                                scope,
                                                None,
                                                name.clone(),
                                            );
                                        }
                                    }
                                },
                            ))
                            .child((startup && !connected && state.has_host_connection()).then(
                                || {
                                    connection_action(
                                        copy,
                                        MessageId::NavigatorHostRetry,
                                        retry_name,
                                        move || blocked() || connecting,
                                        move || retry.reconnect(),
                                    )
                                },
                            )),
                    );
            }
            HostTarget::Remote(id) => {
                if let Some(record) = record {
                    let edit = record.clone();
                    let id = id.clone();
                    let host = state.clone();
                    let unsupported = record.configuration.endpoint.is_unsupported();
                    let shares_local = row.is_some_and(|row| row.key == LOCAL_DAEMON_ROW);
                    let retry = state.clone();
                    let edit_target = target.clone();
                    let host_name = row
                        .and_then(|r| r.hostname.clone())
                        .unwrap_or_else(|| name.clone());
                    body = body.child(
                        dialog::actions()
                            .child(action(
                                copy,
                                MessageId::NavigatorHostEdit,
                                blocked,
                                move || manager.show(Page::Edit(edit.clone())),
                            ))
                            .child(scope.clone().map(|scope| {
                                action(
                                    copy,
                                    MessageId::NavigatorHostRenameAdvertised,
                                    blocked,
                                    move || {
                                        manager.edit_name(
                                            edit_target.clone(),
                                            scope.clone(),
                                            None,
                                            host_name.clone(),
                                        )
                                    },
                                )
                            }))
                            .child((!shares_local).then(|| {
                                connection_action(
                                    copy,
                                    if connected {
                                        MessageId::NavigatorHostDisconnect
                                    } else if startup {
                                        MessageId::NavigatorHostRetry
                                    } else {
                                        MessageId::NavigatorHostConnect
                                    },
                                    name.clone(),
                                    move || blocked() || connecting || unsupported,
                                    move || {
                                        if host.has_host_connection() {
                                            if connected {
                                                manager
                                                    .error
                                                    .set(host.disconnect_daemon(id.clone()).err());
                                            } else if startup {
                                                retry.reconnect();
                                            } else {
                                                manager.enqueue_host(
                                                    host.connect_daemon(id.clone()),
                                                    None,
                                                );
                                            }
                                        }
                                    },
                                )
                            })),
                    );
                }
            }
        }
        if matches!(target, HostTarget::Local) {
            body = body.child(manager.secure_listener.row(state, copy, blocked));
        }
        if let Some(error) = row.and_then(|r| r.error.as_ref()).filter(|_| !connected) {
            body = body.child(text(error.clone()).modern_secondary());
        }
        let archived = manager.show_archived.get();
        body = body.child(
            text(localize(
                copy,
                if archived {
                    MessageId::NavigatorHostArchivedProjects
                } else {
                    MessageId::NavigatorProjects
                },
            ))
            .modern_type(typography::HEADING),
        );
        if let Some(row) = row.filter(|r| r.registry_version.is_some()) {
            if !connected {
                body = body.child(
                    text(localize(copy, MessageId::NavigatorHostProjectsCached)).modern_secondary(),
                );
            }
            let mut projects: Vec<_> = row
                .projects
                .iter()
                .filter(|p| p.archived == archived)
                .collect();
            projects.sort_by(|a, b| {
                a.title
                    .cmp(&b.title)
                    .then_with(|| a.id.as_str().cmp(b.id.as_str()))
            });
            if projects.is_empty() {
                body = body.child(
                    text(localize(
                        copy,
                        if archived {
                            MessageId::NavigatorHostArchivedEmpty
                        } else {
                            MessageId::NavigatorNoProjects
                        },
                    ))
                    .modern_secondary(),
                );
            }
            body = body.children(projects.into_iter().map(|project| {
                let target = target.clone();
                let id = project.id.clone();
                dialog::action("folder", Action::Neutral)
                    .disabled(blocked)
                    .on_press(move || manager.show(Page::Project(target.clone(), id.clone())))
                    .child(text(project.title.clone()).truncate())
            }));
        } else {
            body = body.child(
                text(localize(
                    copy,
                    if connected {
                        MessageId::NavigatorHostProjectsPending
                    } else {
                        MessageId::NavigatorHostProjectsUnavailable
                    },
                ))
                .modern_secondary(),
            );
        }
        let pick = (target == HostTarget::Local && !archived)
            .then_some(scope)
            .flatten();
        body.child(
            dialog::actions()
                .child(action(
                    copy,
                    MessageId::NavigatorHostBack,
                    blocked,
                    move || manager.show(Page::List),
                ))
                .child(action(
                    copy,
                    if archived {
                        MessageId::NavigatorProjects
                    } else {
                        MessageId::NavigatorHostArchivedProjects
                    },
                    blocked,
                    move || {
                        manager.error.set(None);
                        manager.show_archived.set(!archived);
                    },
                ))
                .child(pick.map(|scope| {
                    let state = state.clone();
                    action(
                        copy,
                        MessageId::NavigatorAddProjectFolder,
                        blocked,
                        move || {
                            let scope = scope.clone();
                            let state = state.clone();
                            manager.busy.set(true);
                            let title = localize(copy, MessageId::NavigatorAddProjectFolder);
                            let button = localize(copy, MessageId::NavigatorAddProject);
                            spawn(async move {
                                let picked = nsh_core::element::pick_paths(
                                    nsh_core::file_dialog::OpenDialog::folders()
                                        .title(title)
                                        .button_label(button),
                                )
                                .await;
                                manager.busy.set(false);
                                match picked {
                                    Ok(Some(paths)) => {
                                        if let Some(path) = paths.into_iter().next() {
                                            manager.enqueue_host(
                                                scope.send(
                                                    &state,
                                                    &HostTarget::Local,
                                                    HostChange::RegisterProject(path),
                                                ),
                                                None,
                                            );
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(error) => manager.error.set(Some(error.to_string())),
                                }
                            });
                        },
                    )
                })),
        )
    }

    pub(super) fn project(&self, mut body: View, target: HostTarget, id: ProjectId) -> View {
        let Self {
            state,
            manager,
            copy,
            blocked,
        } = *self;
        let model = state.model.get();
        let row = target.row(&model.daemons);
        let back = target.clone();
        let buttons = dialog::actions().child(action(
            copy,
            MessageId::NavigatorHostBack,
            blocked,
            move || manager.show(Page::Details(back.clone())),
        ));
        let Some((row, project)) =
            row.and_then(|row| row.projects.iter().find(|p| p.id == id).map(|p| (row, p)))
        else {
            return body
                .child(
                    text(localize(copy, MessageId::NavigatorHostProjectsUnavailable))
                        .modern_secondary(),
                )
                .child(buttons);
        };
        body = body.child(text(project.title.clone()).modern_type(typography::HEADING));
        if project.archived || !row.connected {
            body = body.child(
                text(localize(
                    copy,
                    if !row.connected {
                        MessageId::NavigatorHostProjectsCached
                    } else {
                        MessageId::NavigatorHostProjectArchived
                    },
                ))
                .modern_secondary(),
            );
        }
        let mut workspaces: Vec<_> = row
            .workspaces
            .iter()
            .filter(|w| w.project_id == id)
            .collect();
        workspaces.sort_by(|a, b| a.title.cmp(&b.title));
        body = body.children(workspaces.iter().map(|workspace| {
            let state = state.clone();
            let key = workspace.key.clone();
            let connected = row.connected;
            dialog::action("folder", Action::Neutral)
                .disabled(move || blocked() || !connected || state.navigation_blocked())
                .on_press({
                    let state = self.state.clone();
                    move || {
                        if !state.navigation_blocked() {
                            manager.open.set(false);
                            state.select_workspace(key.clone());
                        }
                    }
                })
                .child(text(workspace.title.clone()).truncate())
        }));
        let mut buttons = buttons;
        if workspaces.is_empty()
            && !project.archived
            && let Some(service) = row.service.clone().filter(|_| row.connected)
        {
            let (state, request, id) = (state.clone(), model.request, id.clone());
            buttons = buttons.child(action(
                copy,
                MessageId::NavigatorHostOpenProject,
                blocked,
                move || {
                    if state.open_draft(Some((request, service.clone(), id.clone()))) {
                        manager.open.set(false);
                    }
                },
            ));
        }
        if let Some(scope) = HostScope::capture(Some(row)).filter(|_| project.version.is_some()) {
            let archived = !project.archived;
            let rename = (
                target.clone(),
                id.clone(),
                project.title.clone(),
                scope.clone(),
            );
            let state = state.clone();
            buttons = buttons
                .child(action(
                    copy,
                    MessageId::NavigatorRenameProject,
                    blocked,
                    move || {
                        manager.edit_name(
                            rename.0.clone(),
                            rename.3.clone(),
                            Some(rename.1.clone()),
                            rename.2.clone(),
                        );
                    },
                ))
                .child(action(
                    copy,
                    if archived {
                        MessageId::NavigatorHostArchiveProject
                    } else {
                        MessageId::NavigatorHostRestoreProject
                    },
                    blocked,
                    move || {
                        manager.enqueue_host(
                            scope.clone().send(
                                &state,
                                &target,
                                HostChange::ProjectArchived {
                                    project: id.clone(),
                                    archived,
                                },
                            ),
                            None,
                        )
                    },
                ));
            if !project.archived {
                body = body.child(
                    text(localize(copy, MessageId::NavigatorHostArchiveKeepsWork))
                        .modern_secondary(),
                );
            }
        }
        body.child(buttons)
    }

    pub(super) fn name_form(
        &self,
        body: View,
        target: HostTarget,
        scope: HostScope,
        project: Option<ProjectId>,
        composing: Signal<bool>,
    ) -> View {
        let Self {
            state,
            manager,
            copy,
            blocked,
        } = *self;
        let next = match &project {
            Some(id) => Page::Project(target.clone(), id.clone()),
            None => Page::Details(target.clone()),
        };
        let state = state.clone();
        let label = if project.is_some() {
            MessageId::NavigatorRenameProject
        } else {
            MessageId::NavigatorHostName
        };
        let current = state.model;
        let (captured, captured_target) = (scope.clone(), target.clone());
        let unavailable = move || {
            blocked()
                || manager.name.with(|name| name.trim().is_empty())
                || current.with(|m| {
                    HostScope::capture(captured_target.row(&m.daemons)).as_ref() != Some(&captured)
                })
        };
        let submit = {
            let next = next.clone();
            let unavailable = unavailable.clone();
            move || {
                if unavailable() {
                    return;
                }
                let name = manager.name.get_untracked().trim().to_owned();
                let change = match &project {
                    Some(project) => HostChange::ProjectName {
                        project: project.clone(),
                        name,
                    },
                    None => HostChange::Name(name),
                };
                manager.enqueue_host(
                    scope.clone().send(&state, &target, change),
                    Some(next.clone()),
                );
            }
        };
        body.child(field(
            copy,
            label,
            manager.name,
            composing,
            blocked,
            true,
            submit.clone(),
        ))
        .child(
            dialog::actions()
                .child(action(
                    copy,
                    MessageId::NavigatorCancel,
                    blocked,
                    move || manager.show(next.clone()),
                ))
                .child(action(copy, MessageId::SettingsSave, unavailable, submit)),
        )
    }
}

fn status(row: Option<&DaemonRow>) -> MessageId {
    if row.is_some_and(|r| r.connected) {
        MessageId::NavigatorHostOnline
    } else if row.is_some_and(|r| r.connecting) {
        MessageId::NavigatorHostConnecting
    } else {
        MessageId::NavigatorHostOffline
    }
}

fn localize(copy: Locale, id: MessageId) -> String {
    copy.with(|i| i.borrow_mut().tr(id, &[]))
}
