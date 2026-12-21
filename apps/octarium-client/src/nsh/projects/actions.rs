//! Project actions shared by the sidebar row context menu and trailing menu button.
use std::cell::RefCell;

use nsh_core::prelude::*;
use octarium_api::{ServiceId, snapshots::RegistryVersion};
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_kit::dialog::confirm_dialog;
use octarium_ui_surface::plugin::{GuardKind, GuardLease};
use octarium_ui_workspace::snapshot::RemoveProject;

use crate::{
    nsh::{app::Locale, shell::ShellState as Workspace},
    runtime::WorkspaceHandle,
};

#[derive(Clone, PartialEq)]
pub(in crate::nsh) struct TargetProject {
    pub request: u64,
    pub service: ServiceId,
    pub project: ProjectId,
    pub title: String,
    pub version: RegistryVersion,
}

#[derive(Clone, Copy)]
pub(in crate::nsh) struct Removal {
    pub target: Signal<Option<TargetProject>>,
    modal_guard: Stored<RefCell<Option<GuardLease>>>,
}

impl Removal {
    pub(in crate::nsh) fn new() -> Self {
        Self {
            target: signal(None),
            modal_guard: stored(RefCell::new(None)),
        }
    }

    pub(in crate::nsh) fn confirm(&self, state: &Workspace, target: TargetProject) {
        if state.blocked() {
            return;
        }
        let lease = state.guards().acquire(GuardKind::ModalConfirm);
        self.modal_guard
            .with(|slot| *slot.borrow_mut() = Some(lease));
        self.target.set(Some(target));
    }

    pub(in crate::nsh) fn cancel(&self) {
        self.modal_guard.with(|slot| slot.borrow_mut().take());
        if self.target.with_untracked(Option::is_some) {
            self.target.set(None);
        }
    }
}

pub(in crate::nsh) fn capture(
    state: &Workspace,
    request: u64,
    service: Option<&ServiceId>,
    project: &ProjectId,
    title: &str,
) -> Option<TargetProject> {
    let service = service?;
    let remove = state
        .link
        .model
        .with(|model| model.project_removal_target(request, service, project))?;
    Some(TargetProject {
        request: remove.request,
        service: remove.service,
        project: remove.project,
        title: title.to_owned(),
        version: remove.version,
    })
}

pub(in crate::nsh) fn can_remove(
    state: &Workspace,
    request: u64,
    service: Option<&ServiceId>,
    project: &ProjectId,
    title: &str,
) -> bool {
    can_remove_with(state, state.blocked(), request, service, project, title)
}

pub(in crate::nsh) fn can_remove_ignoring_ime(
    state: &Workspace,
    request: u64,
    service: Option<&ServiceId>,
    project: &ProjectId,
    title: &str,
) -> bool {
    can_remove_with(state, state.unavailable(), request, service, project, title)
}

fn can_remove_with(
    state: &Workspace,
    blocked: bool,
    request: u64,
    service: Option<&ServiceId>,
    project: &ProjectId,
    title: &str,
) -> bool {
    state.link.connection.is_some()
        && !blocked
        && capture(state, request, service, project, title).is_some()
}

pub(in crate::nsh) fn can_open(state: &Workspace, service: Option<&ServiceId>) -> bool {
    let Some(service) = service else {
        return false;
    };
    cfg!(target_os = "macos")
        && state
            .link
            .model
            .with(|model| model.is_local_daemon_connected(service))
}

pub(in crate::nsh) fn open_in_finder(
    state: &Workspace,
    service: Option<&ServiceId>,
    project: &ProjectId,
) {
    if !can_open(state, service) {
        return;
    }
    let path = project.as_path().to_path_buf();
    crate::async_runtime::spawn_blocking(move || {
        path.is_dir()
            && std::process::Command::new("/usr/bin/open")
                .arg(path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
    });
}

pub(in crate::nsh) fn modal(state: Workspace, copy: Locale) -> impl IntoElement {
    let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
    let removal = use_context::<Removal>().expect("removal state");
    when(
        move || removal.target.with(Option::is_some),
        move || {
            let submit = state.clone();
            confirm_dialog(
                55,
                "remove-project-dialog",
                "trash",
                move || tr(MessageId::NavigatorRemoveProject),
                move || {
                    let title = removal.target.with(|target| {
                        target
                            .as_ref()
                            .map(|target| target.title.clone())
                            .unwrap_or_default()
                    });
                    copy.with(|i| {
                        i.borrow_mut().tr(
                            MessageId::NavigatorRemoveProjectConfirm,
                            &[("project", UiValue::Text(title))],
                        )
                    })
                },
                move || tr(MessageId::NavigatorCancel),
                move || tr(MessageId::NavigatorRemoveProject),
                None,
                || false,
                None,
                move || removal.cancel(),
                move || {
                    let target = removal.target.get_untracked();
                    removal.cancel();
                    let Some(target) = target else {
                        return;
                    };
                    if submit.close_pending() {
                        return;
                    }
                    let result = submit
                        .link
                        .connection
                        .as_ref()
                        .and_then(|conn| conn.feature::<WorkspaceHandle>())
                        .ok_or_else(|| "Workspace owner is unavailable".to_owned())
                        .and_then(|ws| {
                            ws.remove_project(RemoveProject {
                                request: target.request,
                                service: target.service,
                                project: target.project,
                                version: target.version,
                            })
                        });
                    if let Err(error) = result {
                        let phase = submit.link.model.with_untracked(|m| {
                            match octarium_ui_workspace::hosts::selected_link_phase(m) {
                                octarium_ui_workspace::hosts::HostConnectionPhase::Connected => {
                                    octarium_ui_surface::plugin::LinkPhase::Connected
                                }
                                octarium_ui_workspace::hosts::HostConnectionPhase::Syncing => {
                                    octarium_ui_surface::plugin::LinkPhase::Syncing
                                }
                                octarium_ui_workspace::hosts::HostConnectionPhase::Connecting => {
                                    octarium_ui_surface::plugin::LinkPhase::Connecting
                                }
                                octarium_ui_workspace::hosts::HostConnectionPhase::Reconnecting => {
                                    octarium_ui_surface::plugin::LinkPhase::Reconnecting
                                }
                                octarium_ui_workspace::hosts::HostConnectionPhase::Disconnected
                                | octarium_ui_workspace::hosts::HostConnectionPhase::Unsupported => {
                                    octarium_ui_surface::plugin::LinkPhase::Disconnected
                                }
                            }
                        });
                        match octarium_ui_surface::plugin::evaluate_error_text(
                            octarium_ui_surface::plugin::RequestKind::Mutation,
                            &error,
                            phase,
                        ) {
                            octarium_ui_surface::plugin::FailureDisposition::Silent => {}
                            octarium_ui_surface::plugin::FailureDisposition::WakeSilently => {
                                if let Some(connection) = &submit.link.connection {
                                    connection.probe_offline_daemons();
                                }
                            }
                            octarium_ui_surface::plugin::FailureDisposition::WakeAndNotify(
                                text,
                            ) => {
                                if let Some(connection) = &submit.link.connection {
                                    connection.probe_offline_daemons();
                                }
                                submit
                                    .notifications
                                    .try_publish_at(text, FeedbackLevel::Error);
                            }
                            octarium_ui_surface::plugin::FailureDisposition::Notify(text) => {
                                submit
                                    .notifications
                                    .try_publish_at(text, FeedbackLevel::Error);
                            }
                        }
                    }
                },
            )
        },
    )
}
