//! Project actions shared by the row context menu and its trailing button.
use octarium_api::{ServiceId, snapshots::RegistryVersion};
use octarium_domain::workspace::ProjectId;

use super::*;
use crate::nsh::window::model::DaemonEndpointSummary;

#[derive(Clone, PartialEq)]
pub(crate) struct TargetProject {
    request: u64,
    service: ServiceId,
    project: ProjectId,
    title: String,
    version: RegistryVersion,
}

#[derive(Clone, Copy)]
pub(crate) struct Removal(pub(crate) Signal<Option<TargetProject>>);

fn capture(state: &ViewState, row: &Row) -> Option<TargetProject> {
    let (Target::Project(project), Some(service)) = (&row.target, &row.service) else {
        return None;
    };
    if row.diagnostic.is_some() || row.occurrence != 0 {
        return None;
    }
    state.model.with(|model| {
        if model.request != row.request {
            return None;
        }
        let version = model
            .draft_projects(service)?
            .iter()
            .find(|row| &row.id == project)?
            .version
            .clone()?;
        Some(TargetProject {
            request: row.request,
            service: service.clone(),
            project: project.clone(),
            title: row.title.clone(),
            version,
        })
    })
}

pub(super) fn can_remove(state: &ViewState, row: &Row) -> bool {
    state.has_host_connection() && !state.navigation_blocked() && capture(state, row).is_some()
}

pub(super) fn can_open(state: &ViewState, row: &Row) -> bool {
    cfg!(target_os = "macos")
        && capture(state, row).is_some_and(|target| {
            state.model.with(|model| {
                model.daemons.iter().any(|host| {
                    host.connected
                        && host.service.as_ref() == Some(&target.service)
                        && matches!(host.endpoint, DaemonEndpointSummary::Unix { .. })
                })
            })
        })
}

pub(super) fn confirm(state: &ViewState, row: &Row, removal: Removal) {
    if can_remove(state, row) {
        removal.0.set(capture(state, row));
    }
}

pub(super) fn open(state: &ViewState, row: &Row) {
    if !can_open(state, row) {
        return;
    }
    let Some(target) = capture(state, row) else {
        return;
    };
    // Keep Finder startup off the UI thread. The action has no registry effects.
    crate::async_runtime::spawn_blocking(move || {
        let path = target.project.as_path();
        path.is_dir()
            && std::process::Command::new("/usr/bin/open")
                .arg(path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
    });
}

pub(crate) fn modal(
    state: ViewState,
    removal: Removal,
    copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
    when(
        move || removal.0.with(Option::is_some),
        move || {
            let submit = state.clone();
            octarium_ui_component::dialog::confirm_dialog(
                55,
                "remove-project-dialog",
                "trash",
                move || tr(MessageId::NavigatorRemoveProject),
                move || {
                    let title = removal.0.with(|target| {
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
                move || removal.0.set(None),
                move || {
                    let Some(target) = removal.0.get_untracked() else {
                        return;
                    };
                    removal.0.set(None);
                    if submit.navigation_blocked() {
                        return;
                    }
                    if let Err(error) = submit.remove_project(
                        target.request,
                        target.service,
                        target.project,
                        target.version,
                    ) {
                        submit.model.update(|m| m.error = Some(error));
                    }
                },
            )
        },
    )
}
