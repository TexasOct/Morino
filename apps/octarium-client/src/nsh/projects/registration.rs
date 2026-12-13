//! Explicit registry actions from the sidebar. Never synthesize a workspace
//! from a draft or send its contents when creating an empty workspace.
use crate::{
    nsh::{
        app::{Locale, tr},
        shell::{Notice, ShellState as Workspace},
    },
    runtime::{Snapshot, WorkspaceHandle},
};
use nsh_core::prelude::*;
use octarium_api::ServiceId;
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::MessageId as T;
use octarium_i18n::message::UiText;
use octarium_ui_component::button::{ButtonSize, ButtonTone, labeled_button, toolbar_icon_button};
use octarium_ui_theme::design::FeedbackLevel;
use octarium_ui_theme::style::{ModernStyled, dimension, typography};
use octarium_ui_workspace::snapshot::DaemonEndpointSummary;
use std::{sync::mpsc::TryRecvError, time::Duration};

fn current(m: &Snapshot) -> Option<(u64, ServiceId)> {
    let service = m.registry_service.as_ref()?;
    m.matches_registry(m.request, service)
        .then(|| (m.request, service.clone()))
}
fn local(m: &Snapshot) -> Option<(u64, ServiceId)> {
    let (request, service) = current(m)?;
    let row = m.daemon_for_backend(&service.backend)?;
    (row.connected
        && row.service.as_ref() == Some(&service)
        && matches!(row.endpoint, DaemonEndpointSummary::Unix { .. }))
    .then_some((request, service))
}
fn finish(pending: Signal<bool>, notice: Notice, result: Result<(), String>) {
    if pending.try_set(false)
        && let Err(reason) = result
    {
        notice.try_set(Some((UiText::verbatim(reason), FeedbackLevel::Error)));
    }
}
pub(in crate::nsh) fn register(state: Workspace, copy: Locale) -> impl IntoElement {
    let model = state.link.model;
    let pending = signal(false);
    let notice = state.notice;
    let available = computed(move || model.with(local));
    labeled_button(ButtonTone::Ghost, ButtonSize::Compact, "folder-plus")
        .modern_type(typography::WORKSPACE)
        .h(px(dimension::TITLEBAR_ACTION))
        .min_h(px(dimension::TITLEBAR_ACTION))
        .justify_start()
        .style_when(move || available.get().is_none(), |s| s.hidden())
        .disabled(move || pending.get())
        .accessibility_label(move || Some(tr(copy, T::NavigatorAddProjectFolder).into()))
        .on_press(move || {
            if pending.get_untracked() || state.blocked() {
                return;
            }
            let Some((request, service)) = available.get_untracked() else {
                return;
            };
            let Some(connection) = state.link.connection.clone() else {
                return;
            };
            let dialog = nsh_core::file_dialog::OpenDialog::folders()
                .button_label(tr(copy, T::NavigatorAddProject));
            pending.set(true);
            spawn(async move {
                let result = async {
                    let Some(path) = nsh_core::element::pick_paths(dialog)
                        .await
                        .map_err(|e| e.to_string())?
                        .and_then(|v| v.into_iter().next())
                    else {
                        return Ok(());
                    };
                    if available.try_get().flatten() != Some((request, service.clone())) {
                        return Ok(());
                    }
                    let receipt = connection.add_project(path, request, service)?;
                    loop {
                        match receipt.try_recv() {
                            Ok(result) => return result.map(|_| ()),
                            Err(TryRecvError::Disconnected) => {
                                return Err("Project registration stopped".into());
                            }
                            Err(TryRecvError::Empty) => {
                                nsh_core::element::timer(Duration::from_millis(30)).await
                            }
                        }
                    }
                }
                .await;
                finish(pending, notice, result);
            });
        })
        .child(
            text(move || tr(copy, T::NavigatorAddProject))
                .truncate()
                .modern_type(typography::WORKSPACE),
        )
}

pub(in crate::nsh) fn create(
    state: Workspace,
    copy: Locale,
    backend: Option<octarium_api::BackendId>,
    project: ProjectId,
) -> impl IntoElement {
    let model = state.link.model;
    let pending = signal(false);
    let notice = state.notice;
    let overlay = state.overlay;
    let target = project.clone();
    let available = computed(move || {
        model.with(|m| {
            if let Some(backend) = &backend {
                let row = m.daemon_for_backend(backend)?;
                let service = row.service.as_ref()?;
                (row.connected && row.projects.iter().any(|p| !p.archived && p.id == target))
                    .then(|| (m.request, service.clone()))
            } else {
                let (request, service) = current(m)?;
                m.projects_for_backend(&service.backend)
                    .iter()
                    .any(|row| !row.archived && row.id == target)
                    .then_some((request, service))
            }
        })
    });
    use octarium_ui_component::menu::{menu_separator, reactive_menu_item};
    use octarium_ui_workspace::registry::{WorktreeBranch, WorktreeSource};
    use std::rc::Rc;
    let connection = state.link.connection.clone();
    let source = project.clone();
    let owner = Owner::current();
    let create = Rc::new(move |base: Option<String>| {
        if pending.get_untracked() || state.blocked() {
            return;
        }
        let Some((request, service)) = available.get_untracked() else {
            return;
        };
        let Some(connection) = state.link.connection.clone() else {
            return;
        };
        let Some(worker) = connection.feature::<WorkspaceHandle>() else {
            return;
        };
        let project = project.clone();
        let receipt = worker.create_workspace(
            request,
            service.clone(),
            project.clone(),
            tr(copy, T::WorkspaceCreateTitle),
            base,
        );
        pending.set(true);
        owner.run(|| {
            spawn(async move {
                let result = async {
                    let receipt = receipt?;
                    loop {
                        if available.try_get().flatten() != Some((request, service.clone())) {
                            return Ok(());
                        }
                        let result = match receipt.try_lock() {
                            Ok(mut slot) => slot.take(),
                            Err(std::sync::TryLockError::WouldBlock) => None,
                            Err(_) => return Err("Workspace creation stopped".into()),
                        };
                        if let Some(result) = result {
                            let (key, parent) = result?;
                            if parent != project || key.backend != service.backend {
                                return Err("Workspace creation returned another project".into());
                            }
                            connection.select_provisioned(key, request, service, parent)?;
                            overlay.try_set(false);
                            return Ok(());
                        }
                        nsh_core::element::timer(Duration::from_millis(30)).await;
                    }
                }
                .await;
                finish(pending, notice, result);
            })
        });
    });
    let folder = create.clone();
    let branches = signal(Vec::<WorktreeBranch>::new());
    let loading = signal(false);
    let capture = signal(None);
    let visit = signal(0_u64);
    let current = computed(move || capture.get().is_some() && capture.get() == available.get());
    octarium_ui_theme::occlusion::menu()
        .popup_style(|s| s.modern_menu_card())
        .trigger(
            toolbar_icon_button("plus", dimension::TITLEBAR_ACTION)
                .accessibility_label(move || Some(tr(copy, T::NavigatorNewWorkspace).into()))
                .disabled(move || pending.get() || available.get().is_none()),
        )
        .on_open_change(move |event: &nsh_base::MenuEvent| {
            let nsh_base::MenuEvent::OpenChange(open, _) = event else {
                return;
            };
            visit.update(|n| *n = n.wrapping_add(1));
            if !open {
                return;
            }
            let generation = visit.get_untracked();
            branches.set(Vec::new());
            loading.set(false);
            let Some((request, service)) = available.get_untracked() else {
                return;
            };
            capture.set(Some((request, service.clone())));
            let Some(worker) = connection
                .as_ref()
                .and_then(|c| c.feature::<WorkspaceHandle>())
            else {
                return;
            };
            let Ok(receipt) = worker.draft_worktree(WorktreeSource {
                request,
                service,
                project: source.clone(),
            }) else {
                return;
            };
            loading.set(true);
            spawn(async move {
                loop {
                    if visit.try_get() != Some(generation) || current.try_get() != Some(true) {
                        return;
                    }
                    match receipt.try_recv() {
                        Ok(Ok(mut rows)) => {
                            rows.sort_by_key(|row| !row.current);
                            branches.set(rows);
                            break;
                        }
                        Ok(Err(_)) | Err(TryRecvError::Disconnected) => break,
                        Err(TryRecvError::Empty) => {
                            nsh_core::element::timer(Duration::from_millis(30)).await
                        }
                    }
                }
                loading.set(false);
            });
        })
        .child(
            reactive_menu_item(Some("folder"), move || {
                tr(copy, T::WorkspaceDraftFolderProject)
            })
            .disabled(move || !current.get())
            .on_select(move || {
                if current.get_untracked() {
                    folder(None)
                }
            }),
        )
        .child(menu_separator())
        .child(
            reactive_menu_item(Some("git-branch"), move || {
                tr(
                    copy,
                    if !current.get() {
                        T::WorkspaceDraftCheckoutUnavailable
                    } else if loading.get() {
                        T::ComposerLoadingChoices
                    } else if branches.with(Vec::is_empty) {
                        T::WorkspaceDraftCheckoutUnavailable
                    } else {
                        T::WorkspaceDraftFolderWorktree
                    },
                )
            })
            .disabled(true),
        )
        .child(each(
            move || {
                if current.get() {
                    branches.get()
                } else {
                    vec![]
                }
            },
            |row| row.name.clone(),
            move |row, _| {
                let create = create.clone();
                reactive_menu_item(Some("git-branch"), move || row.with(|r| r.name.clone()))
                    .on_select(move || {
                        if current.get_untracked() && !loading.get_untracked() {
                            let selected = row.get_untracked();
                            if branches.with_untracked(|rows| rows.contains(&selected)) {
                                create(Some(selected.oid));
                            }
                        }
                    })
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registration_requires_a_verified_local_registry() {
        let mut m = Snapshot::connecting(1);
        let service = ServiceId {
            backend: octarium_api::BackendId::parse("local").unwrap(),
            epoch: 2,
        };
        m.connected = true;
        m.registry_service = Some(service.clone());
        m.registry_request = Some(1);
        assert_eq!(current(&m), Some((1, service)));
        assert!(local(&m).is_none());
        m.request += 1;
        assert!(current(&m).is_none());
    }
}
