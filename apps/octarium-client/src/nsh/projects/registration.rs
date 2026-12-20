//! Explicit registry actions from the sidebar: add projects (starting empty)
//! and directly create default workspaces with an initial session.
use std::{cell::RefCell, path::PathBuf, rc::Rc, sync::mpsc::TryRecvError, time::Duration};

use nsh_core::{keymap::When, prelude::*};
use octarium_api::ServiceId;
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::{MessageId as T, UiText};
use octarium_ui_kit::{
    button::{ButtonSize, ButtonTone, labeled_button, toolbar_icon_button, with_availability},
    design::FeedbackLevel,
    menu::tooltip,
    occlusion::{modal as occlusion_modal, region},
    style::{
        self, ColorRole, ModernStyled, SurfaceRole, dimension, shape, space, typography, weight,
    },
};
use octarium_ui_surface::{
    frame::dialog,
    plugin::{GuardKind, GuardLease},
};

use crate::nsh::{
    app::{Locale, tr},
    shell::{ShellState as Workspace, notifications::WindowNotifications},
};

fn finish(pending: Signal<bool>, notifications: WindowNotifications, result: Result<(), String>) {
    if pending.try_set(false)
        && let Err(reason) = result
    {
        notifications.try_publish_at(UiText::verbatim(reason), FeedbackLevel::Error);
    }
}

/// Direct per-project `+` button: creates a default-named workspace under
/// `project` and queues an initial session once observed.
pub(in crate::nsh) fn create(
    state: Workspace,
    copy: Locale,
    backend: Option<octarium_api::BackendId>,
    project: ProjectId,
) -> impl IntoElement {
    let model = state.link.model;
    let pending = signal(false);
    let target = project.clone();
    let available_backend = backend.clone();
    let available = computed(move || {
        model.with(|m| m.project_create_scope(available_backend.as_ref(), &target))
    });
    let disabled_state = state.clone();
    let unavailable = computed(move || pending.get() || available.get().is_none());
    view()
        .tooltip(tooltip(move || tr(copy, T::NavigatorNewWorkspace)))
        .child(
            with_availability(
                toolbar_icon_button("plus", dimension::TITLEBAR_ACTION)
                    .accessibility_label(move || Some(tr(copy, T::NavigatorNewWorkspace).into()))
                    .disabled(move || unavailable.get() || disabled_state.blocked())
                    .on_press(move || {
                        state.create_default_workspace(
                            backend.clone(),
                            project.clone(),
                            tr(copy, T::WorkspaceCreateTitle),
                            Some(pending),
                        );
                    }),
                unavailable,
            ),
        )
}

/// Modal state for entering a remote host's project directory path when the
/// user clicks "Add project" while targeting a remote daemon.
#[derive(Clone, Copy)]
pub(in crate::nsh) struct AddRemoteProject {
    pub target: Signal<Option<(u64, ServiceId)>>,
    on_added: Stored<RefCell<Option<Rc<dyn Fn()>>>>,
    modal_guard: Stored<RefCell<Option<GuardLease>>>,
}

impl AddRemoteProject {
    pub(in crate::nsh) fn new() -> Self {
        Self {
            target: signal(None),
            on_added: stored(RefCell::new(None)),
            modal_guard: stored(RefCell::new(None)),
        }
    }

    pub(in crate::nsh) fn open(
        &self,
        state: &Workspace,
        request: u64,
        service: ServiceId,
        on_added: Rc<dyn Fn()>,
    ) {
        if state.blocked() {
            return;
        }
        let lease = state.guards().acquire(GuardKind::ModalConfirm);
        self.modal_guard
            .with(|slot| *slot.borrow_mut() = Some(lease));
        self.on_added
            .with(|slot| *slot.borrow_mut() = Some(on_added));
        self.target.set(Some((request, service)));
    }

    pub(in crate::nsh) fn close(&self) {
        self.modal_guard.with(|slot| slot.borrow_mut().take());
        self.on_added.with(|slot| slot.borrow_mut().take());
        if self.target.with_untracked(Option::is_some) {
            self.target.set(None);
        }
    }
}

pub(in crate::nsh) fn add_remote_modal(state: Workspace, copy: Locale) -> impl IntoElement {
    let modal = use_context::<AddRemoteProject>().expect("add remote project state");
    let guards = state.guards().clone();
    let notifications = state.notifications;
    let model = state.link.model;
    let path = signal(String::new());
    let composing = signal(false);
    let pending = signal(false);
    let ime_guard = stored(RefCell::new(None::<GuardLease>));
    effect(move || {
        let active = modal.target.with(Option::is_some) && composing.get();
        ime_guard.with(|slot| {
            let mut slot = slot.borrow_mut();
            if active {
                if slot.is_none() {
                    *slot = Some(guards.acquire(GuardKind::ImeComposition));
                }
            } else {
                slot.take();
            }
        });
    });
    let scrim = region(move || modal.target.with(Option::is_some));
    let card = region(move || modal.target.with(Option::is_some));
    when(
        move || modal.target.with(Option::is_some),
        move || {
            cleanup(move || modal.close());
            path.set(String::new());
            composing.set(false);
            pending.set(false);
            let dismiss = move || {
                if !composing.get_untracked() && !pending.get_untracked() {
                    modal.close();
                }
            };
            on_key_with(
                "escape",
                KeyOptions {
                    when: When::Always,
                    repeat: false,
                    pass_through: false,
                    ..Default::default()
                },
                move |_| dismiss(),
            );
            let field = element_ref();
            let focused = stored(std::cell::Cell::new(false));
            let invalid = move || !path.with(|v| std::path::Path::new(v.trim()).is_absolute());
            let submit_unavailable = computed(move || pending.get() || invalid());
            let submit_blocked = move || submit_unavailable.get() || composing.get();
            let owner = Owner::current();
            let submit_state = state.clone();
            let submit = Rc::new(move || {
                if pending.get_untracked() || composing.get_untracked() {
                    return;
                }
                let trimmed = path.with_untracked(|v| v.trim().to_owned());
                if !std::path::Path::new(&trimmed).is_absolute() {
                    return;
                }
                let Some((request, service)) = modal.target.get_untracked() else {
                    return;
                };
                let Some(connection) = submit_state.link.connection.clone() else {
                    return;
                };
                pending.set(true);
                owner.run(|| {
                    spawn(async move {
                        let result: Result<bool, String> = async {
                            let receipt = connection.add_project(
                                PathBuf::from(trimmed),
                                request,
                                service.clone(),
                            )?;
                            loop {
                                if modal.target.try_get().flatten().as_ref()
                                    != Some(&(request, service.clone()))
                                    || model.try_get().is_some_and(|m| !m.connected)
                                {
                                    return Ok(false);
                                }
                                match receipt.try_recv() {
                                    Ok(res) => {
                                        let _ = res?;
                                        return Ok(true);
                                    }
                                    Err(TryRecvError::Empty) => {
                                        nsh_core::element::timer(Duration::from_millis(30)).await;
                                    }
                                    Err(TryRecvError::Disconnected) => {
                                        return Err("Project registration stopped".into());
                                    }
                                }
                            }
                        }
                        .await;
                        let _ = pending.try_set(false);
                        match result {
                            Ok(true) => {
                                let callback = modal.on_added.with(|slot| slot.borrow_mut().take());
                                modal.close();
                                if let Some(on_added) = callback {
                                    on_added();
                                }
                            }
                            Ok(false) => modal.close(),
                            Err(reason) => {
                                notifications
                                    .try_publish_at(UiText::verbatim(reason), FeedbackLevel::Error);
                            }
                        }
                    });
                });
            });
            let enter = submit.clone();
            let click = submit.clone();
            dialog::overlay(55)
                .test_id("add-remote-project-dialog")
                .label(move || SharedString::from(tr(copy, T::NavigatorAddProject)))
                .child(when(|| true, occlusion_modal))
                .child(dialog::backdrop().element_ref(&scrim).on_press(dismiss))
                .child(
                    dialog::card(420.0)
                        .element_ref(&card)
                        .on_layout(move |_: &Bounds<Points>| {
                            if !focused.with(|v| v.replace(true)) {
                                field.focus();
                            }
                        })
                        .p(px(dimension::DIALOG_INSET))
                        .gap(px(space::MD))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(space::SM))
                                .child(
                                    dialog::heading("folder-plus", move || {
                                        tr(copy, T::NavigatorAddProject)
                                    })
                                    .flex_1(),
                                )
                                .child(with_availability(
                                    dialog::close_button()
                                        .disabled(move || pending.get() || composing.get())
                                        .accessibility_label(move || {
                                            Some(tr(copy, T::NavigatorCancel).into())
                                        })
                                        .on_press(dismiss),
                                    computed(move || pending.get()),
                                )),
                        )
                        .child(
                            text(move || tr(copy, T::WorkspaceDraftProjectPathHint))
                                .modern_secondary(),
                        )
                        .child(
                            dialog::field()
                                .element_ref(&field)
                                .label(move || tr(copy, T::WorkspaceDraftProjectPath))
                                .placeholder(move || tr(copy, T::WorkspaceDraftProjectPath))
                                .value(move || path.get())
                                .disabled(move || pending.get())
                                .on_change(move |v: &str| path.set(v.to_owned()))
                                .on_composition_change(move |e: &Composition| {
                                    composing.set(e.composing)
                                })
                                .on_submit(move |_: &str| enter()),
                        )
                        .child(when(
                            move || pending.get(),
                            move || {
                                dialog::notice(
                                    "loader-circle",
                                    move || tr(copy, T::WorkspaceDraftProjectAdding),
                                    ColorRole::Muted,
                                )
                            },
                        ))
                        .child(
                            dialog::actions()
                                .child(with_availability(
                                    dialog::text_action(|| dialog::Action::Neutral)
                                        .disabled(move || pending.get() || composing.get())
                                        .on_press(dismiss)
                                        .child(text(move || tr(copy, T::NavigatorCancel))),
                                    computed(move || pending.get()),
                                ))
                                .child(with_availability(
                                    dialog::text_action(|| dialog::Action::Primary)
                                        .disabled(submit_blocked)
                                        .on_press(move || click())
                                        .child(text(move || tr(copy, T::NavigatorAddProject))),
                                    submit_unavailable,
                                )),
                        ),
                )
        },
    )
}

/// Top sidebar toolbar action to add a project folder (which starts empty).
pub(in crate::nsh) fn add_project_button(
    state: Workspace,
    host_filter: ReadSignal<Option<String>>,
    copy: Locale,
    on_added: Rc<dyn Fn()>,
) -> impl IntoElement {
    let model = state.link.model;
    let compact = state.compact;
    let notifications = state.notifications;
    let add_remote = use_context::<AddRemoteProject>().expect("add remote project state");
    let pending = signal(false);
    let target = computed(move || {
        let filter = host_filter.get();
        model.with(|m| m.project_registration_scope(filter.as_deref()))
    });
    let blocked_state = state.clone();
    let disabled = computed(move || {
        blocked_state.blocked() || pending.get() || target.get().is_none()
    });
    let owner = Owner::current();
    view()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .tooltip(tooltip(move || tr(copy, T::NavigatorAddProjectFolder)))
        .child(
            labeled_button(ButtonTone::Ghost, ButtonSize::Compact, "folder-plus")
                .test_id("sidebar-add-project")
                .modern_type(typography::WORKSPACE)
                .font_weight(weight::MEDIUM)
                .h(px(dimension::TITLEBAR_ACTION))
                .min_h(px(dimension::TITLEBAR_ACTION))
                .rounded(px(shape::CONTROL))
                .hover(|s| {
                    s.bg(style::wash_surface())
                        .text_color(style::color(ColorRole::Text))
                })
                .style_when(
                    move || compact.get(),
                    |s| {
                        s.h(px(dimension::MOBILE_DIALOG_ACTION))
                            .min_h(px(dimension::MOBILE_DIALOG_ACTION))
                            .px(px(space::MD))
                            .bg(style::surface_fill(SurfaceRole::Card))
                    },
                )
                .min_w(px(0.0))
                .flex_shrink(1.0)
                .disabled_style(|s| s.opacity(1.0))
                .accessibility_label(move || Some(tr(copy, T::NavigatorAddProject).into()))
                .disabled(move || disabled.get())
                .on_press(move || {
                    if pending.get_untracked() || state.blocked() {
                        return;
                    }
                    let Some((request, service, local)) = target.get_untracked() else {
                        return;
                    };
                    if !local {
                        add_remote.open(&state, request, service, on_added.clone());
                        return;
                    }
                    let Some(connection) = state.link.connection.clone() else {
                        return;
                    };
                    pending.set(true);
                    let title = tr(copy, T::NavigatorAddProjectFolder);
                    let button = tr(copy, T::NavigatorAddProject);
                    let on_added = on_added.clone();
                    owner.run(|| {
                        spawn(async move {
                            let result: Result<(), String> = async {
                                let picked = nsh_core::element::pick_paths(
                                    nsh_core::file_dialog::OpenDialog::folders()
                                        .title(title)
                                        .button_label(button),
                                )
                                .await
                                .map_err(|e| e.to_string())?;
                                let Some(path) = picked.and_then(|paths| paths.into_iter().next())
                                else {
                                    return Ok(());
                                };
                                if target.try_get().flatten() != Some((request, service.clone(), true))
                                {
                                    return Err("The project registry changed before registration".into());
                                }
                                let receipt = connection.add_project(path, request, service.clone())?;
                                loop {
                                    if model.try_get().is_some_and(|m| !m.connected) {
                                        return Ok(());
                                    }
                                    match receipt.try_recv() {
                                        Ok(res) => {
                                            let _ = res?;
                                            on_added();
                                            return Ok(());
                                        }
                                        Err(TryRecvError::Empty) => {
                                            nsh_core::element::timer(Duration::from_millis(30)).await;
                                        }
                                        Err(TryRecvError::Disconnected) => {
                                            return Err("Project registration stopped".into());
                                        }
                                    }
                                }
                            }
                            .await;
                            finish(pending, notifications, result);
                        });
                    });
                })
                .child(
                    text(move || tr(copy, T::NavigatorAddProject))
                        .min_w(px(0.0))
                        .truncate(),
                ),
        )
}

#[cfg(test)]
mod tests {
    use octarium_api::ServiceId;

    use octarium_ui_workspace::snapshot::Snapshot;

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
        assert_eq!(m.current_registry_scope(), Some((1, service)));
        m.request += 1;
        assert!(m.current_registry_scope().is_none());
    }
}
