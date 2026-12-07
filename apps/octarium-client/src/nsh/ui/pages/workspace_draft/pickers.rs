//! Host-scoped draft targets. Changing the target never takes custody of the editor.
use super::*;
use crate::nsh::{
    ui::shell::sidebar::hosts::HostManager,
    window::{
        DraftProjectAdd, ViewState,
        model::{DaemonEndpointSummary, DaemonRow, Model},
    },
};
use nsh_core::keymap::When;
use octarium_ui_sessions::composer::view::{PickerAction, draft_target_picker};
use octarium_ui_theme::style::{ColorRole, dimension};
use octarium_ui_window::dialog;

#[derive(Clone, Copy)]
pub(super) struct Pickers {
    pub owner: nsh_core::element::reactive::Owner,
    pub selected_host: Signal<Option<BackendId>>,
    pub selected_project: Signal<Option<(BackendId, ProjectId)>>,
    pub target: Signal<Option<WorkspaceDraftTarget>>,
    pub dirty: Signal<bool>,
    pub save: SaveFeedback,
    pub status: Signal<DraftProjectAdd>,
    pub sending: Signal<bool>,
}

impl Pickers {
    fn backend(self, model: &Model) -> Option<BackendId> {
        self.selected_host
            .get()
            .or_else(|| self.selected_project.get().map(|(backend, _)| backend))
            .or_else(|| {
                model
                    .registry_service
                    .as_ref()
                    .map(|service| service.backend.clone())
            })
            .or_else(|| {
                model.daemons.iter().find_map(|host| {
                    host.service
                        .as_ref()
                        .filter(|_| host.connected)
                        .map(|service| service.backend.clone())
                })
            })
    }

    fn service(self, model: &Model) -> Option<&ServiceId> {
        model.draft_service(&self.backend(model)?)
    }

    fn blocked(self, state: &ViewState) -> bool {
        self.sending.get() || self.status.get().is_busy() || state.navigation_blocked()
    }

    pub(super) fn host_label(self, model: Signal<Model>) -> Option<String> {
        model.with(|model| {
            let backend = self.backend(model)?;
            model
                .daemons
                .iter()
                .find(|host| host_backend(host) == Some(&backend))
                .map(host_name)
                .or_else(|| model.server_hostname.clone())
        })
    }

    pub(super) fn project_label(self, model: Signal<Model>, copy: Copy) -> String {
        let current = self.selected_project.get();
        model
            .with(|model| {
                let (backend, id) = current.as_ref()?;
                if self.backend(model).as_ref() != Some(backend) {
                    return None;
                }
                let service = model.draft_service(backend)?;
                model
                    .draft_projects(service)?
                    .iter()
                    .find(|row| &row.id == id)
                    .map(|row| row.title.clone())
            })
            .unwrap_or_else(|| tr(copy, MessageId::WorkspaceDraftProject))
    }

    fn choose(self, state: &ViewState, service: &ServiceId, project: ProjectRow) {
        batch(|| {
            if choose_project(
                state,
                self.selected_project,
                self.target,
                self.dirty,
                project,
                service,
            ) {
                self.selected_host.set(Some(service.backend.clone()));
                self.status.set(DraftProjectAdd::Idle);
                edited(self.save);
            }
        });
    }

    fn switch(self, state: &ViewState, service: &ServiceId) {
        if self.blocked(state) {
            return;
        }
        let next = state.model.with(|model| {
            let rows = model.draft_projects(service)?;
            if self.backend(model).as_ref() == Some(&service.backend) {
                return None;
            }
            Some(rows.first().cloned())
        });
        match next {
            Some(Some(row)) => self.choose(state, service, row),
            Some(None) => batch(|| {
                self.selected_host.set(Some(service.backend.clone()));
                self.selected_project.set(None);
                self.target.set(None);
                self.status.set(DraftProjectAdd::Idle);
                self.dirty.set(true);
                edited(self.save);
            }),
            None => {}
        }
    }

    pub(super) fn host(self, state: ViewState, copy: Copy) -> impl IntoElement {
        let model = state.model;
        let manager = use_context::<HostManager>();
        let guard = state.clone();
        let inventory = move || {
            model.with(|snapshot| {
                let current = self.backend(snapshot);
                snapshot
                    .daemons
                    .iter()
                    .map(|host| {
                        let state = state.clone();
                        let guard = state.clone();
                        let service = host.service.clone();
                        let enabled_service = service.clone();
                        let label = host_name(host);
                        let status = tr(
                            copy,
                            if host.connected {
                                MessageId::NavigatorHostOnline
                            } else if host.connecting {
                                MessageId::NavigatorHostConnecting
                            } else {
                                MessageId::NavigatorHostOffline
                            },
                        );
                        let endpoint = match &host.endpoint {
                            DaemonEndpointSummary::Unix { .. } => {
                                tr(copy, MessageId::NavigatorHostLocal)
                            }
                            DaemonEndpointSummary::Remote { host, port } => {
                                format!("{host}:{port}")
                            }
                        };
                        ComposerPickerOption {
                            id: host.key.clone(),
                            aria_label: Some(label.clone()),
                            label,
                            mark: None,
                            description: Some(format!("{status} · {endpoint}")),
                            tooltip: None,
                            group: None,
                            selected: current
                                .as_ref()
                                .is_some_and(|backend| host_backend(host) == Some(backend)),
                            enabled: Rc::new(move || {
                                !self.blocked(&guard)
                                    && enabled_service.as_ref().is_some_and(|service| {
                                        model.with(|model| model.draft_projects(service).is_some())
                                    })
                            }),
                            select: Rc::new(move || {
                                if let Some(service) = &service {
                                    self.switch(&state, service);
                                }
                            }),
                        }
                    })
                    .collect()
            })
        };
        draft_target_picker(
            ComposerPickerKind::Options,
            copy,
            move || tr(copy, MessageId::NavigatorContextHost),
            move || {
                self.host_label(model)
                    .unwrap_or_else(|| tr(copy, MessageId::NavigatorContextHost))
            },
            inventory,
            move || {
                octarium_ui_component::badge::connection_dot(move || {
                    model.with(|model| self.service(model).is_some())
                })
                .into_element()
            },
            PickerAction {
                label: MessageId::NavigatorHostAdd,
                icon: "plus",
                enabled: Rc::new(move || manager.is_some() && !self.blocked(&guard)),
                select: Rc::new(move || {
                    if let Some(manager) = manager {
                        manager.add();
                    }
                }),
            },
        )
    }

    pub(super) fn project(
        self,
        state: ViewState,
        copy: Copy,
        remote_path: Signal<Option<ServiceId>>,
    ) -> impl IntoElement {
        let model = state.model;
        let guard = state.clone();
        let adding = state.clone();
        draft_target_picker(
            ComposerPickerKind::Project,
            copy,
            move || tr(copy, MessageId::WorkspaceDraftProject),
            move || {
                if self.status.get() == DraftProjectAdd::Pending {
                    tr(copy, MessageId::WorkspaceDraftProjectAdding)
                } else {
                    self.project_label(model, copy)
                }
            },
            move || {
                model.with(|snapshot| {
                    let Some(service) = self.service(snapshot) else {
                        return Vec::new();
                    };
                    let current = self.selected_project.get();
                    snapshot
                        .draft_projects(service)
                        .unwrap_or_default()
                        .iter()
                        .map(|row| {
                            let path = row.id.as_path().to_string_lossy().into_owned();
                            let service = service.clone();
                            let state = state.clone();
                            let guard = state.clone();
                            let row = row.clone();
                            ComposerPickerOption {
                                id: path.clone(),
                                label: row.title.clone(),
                                mark: None,
                                description: Some(path),
                                tooltip: None,
                                aria_label: Some(row.title.clone()),
                                group: None,
                                selected: current.as_ref().is_some_and(|(backend, id)| {
                                    backend == &service.backend && id == &row.id
                                }),
                                enabled: Rc::new(move || !self.blocked(&guard)),
                                select: Rc::new(move || {
                                    if !self.blocked(&state)
                                        && model.with(|model| self.service(model) == Some(&service))
                                    {
                                        self.choose(&state, &service, row.clone());
                                    }
                                }),
                            }
                        })
                        .collect()
                })
            },
            move || {
                when(
                    move || self.status.get() == DraftProjectAdd::Pending,
                    || octarium_ui_component::surface::spinner(dimension::MENU_ICON),
                )
                .otherwise(|| style::icon("folder").size(px(dimension::MENU_ICON)))
                .into_element()
            },
            PickerAction {
                label: MessageId::NavigatorAddProject,
                icon: "folder-plus",
                enabled: Rc::new(move || {
                    guard.connection.is_some()
                        && !self.blocked(&guard)
                        && model.with(|model| self.service(model).is_some())
                }),
                select: Rc::new(move || {
                    if self.blocked(&adding) {
                        return;
                    }
                    let Some((service, remote)) = model.with(|model| {
                        let service = self.service(model)?;
                        let remote = model
                            .daemons
                            .iter()
                            .find(|host| host.service.as_ref() == Some(service))
                            .is_some_and(|host| {
                                matches!(host.endpoint, DaemonEndpointSummary::Remote { .. })
                            });
                        Some((service.clone(), remote))
                    }) else {
                        return;
                    };
                    self.status.set(DraftProjectAdd::Idle);
                    if remote {
                        remote_path.set(Some(service));
                    } else {
                        adding.pick_draft_project(
                            service,
                            tr(copy, MessageId::NavigatorAddProjectFolder),
                            tr(copy, MessageId::NavigatorAddProject),
                            self.status,
                            self.owner,
                        );
                    }
                }),
            },
        )
    }

    pub(super) fn registration(
        self,
        state: ViewState,
        copy: Copy,
        remote_path: Signal<Option<ServiceId>>,
    ) -> impl IntoElement {
        let model = state.model;
        let page = state.page;
        let path = signal(String::new());
        let composing = signal(false);
        effect(move || {
            if page.get() != crate::nsh::window::Page::LocalDraft {
                remote_path.set(None);
            }
            if remote_path.with(|service| {
                service
                    .as_ref()
                    .is_some_and(|service| model.with(|model| self.service(model) != Some(service)))
            }) {
                remote_path.set(None);
            }
        });
        let blocked = move || {
            composing.get() || !path.with(|path| std::path::Path::new(path.trim()).is_absolute())
        };
        let submit = Rc::new(move || {
            if blocked() || self.blocked(&state) {
                return;
            }
            if let Some(service) = remote_path.get_untracked() {
                state.add_draft_project(
                    service,
                    path.with_untracked(|value| value.trim().into()),
                    self.status,
                );
                if self.status.get_untracked() != DraftProjectAdd::Idle {
                    remote_path.set(None);
                }
            }
        });
        view()
            .flex_col()
            .gap(px(space::XS))
            .child(when(
                move || remote_path.with(Option::is_some),
                move || {
                    path.set(String::new());
                    composing.set(false);
                    let enter = submit.clone();
                    let submit = submit.clone();
                    let field = element_ref();
                    let focused = stored(std::cell::Cell::new(false));
                    on_key_with(
                        "escape",
                        KeyOptions {
                            when: When::Always,
                            repeat: false,
                            pass_through: false,
                            ..Default::default()
                        },
                        move |_| {
                            if !composing.get_untracked() {
                                remote_path.set(None);
                            }
                        },
                    );
                    view()
                        .on_layout(move |_: &Bounds<Points>| {
                            if !focused.with(|focused| focused.replace(true)) {
                                field.focus();
                            }
                        })
                        .modern_card()
                        .flex_col()
                        .gap(px(space::SM))
                        .p(px(space::MD))
                        .child(
                            text(move || tr(copy, MessageId::WorkspaceDraftProjectPath))
                                .modern_type(typography::BODY),
                        )
                        .child(
                            text(move || tr(copy, MessageId::WorkspaceDraftProjectPathHint))
                                .modern_secondary(),
                        )
                        .child(
                            dialog::field()
                                .element_ref(&field)
                                .label(move || tr(copy, MessageId::WorkspaceDraftProjectPath))
                                .placeholder(move || tr(copy, MessageId::WorkspaceDraftProjectPath))
                                .value(move || path.get())
                                .on_change(move |value: &str| path.set(value.to_owned()))
                                .on_composition_change(move |event: &Composition| {
                                    composing.set(event.composing)
                                })
                                .on_submit(move |_: &str| enter()),
                        )
                        .child(
                            dialog::actions()
                                .child(
                                    dialog::text_action(|| dialog::Action::Neutral)
                                        .on_press(move || remote_path.set(None))
                                        .child(text(move || tr(copy, MessageId::NavigatorCancel))),
                                )
                                .child(
                                    dialog::text_action(|| dialog::Action::Primary)
                                        .disabled(blocked)
                                        .on_press(move || submit())
                                        .child(text(move || {
                                            tr(copy, MessageId::NavigatorAddProject)
                                        })),
                                ),
                        )
                },
            ))
            .child(when(
                move || matches!(self.status.get(), DraftProjectAdd::Failed(_)),
                move || {
                    dialog::notice(
                        "triangle-alert",
                        move || match self.status.get() {
                            DraftProjectAdd::Failed(error) => error,
                            _ => String::new(),
                        },
                        ColorRole::Danger,
                    )
                },
            ))
    }
}

fn host_backend(host: &DaemonRow) -> Option<&BackendId> {
    host.service
        .as_ref()
        .map(|service| &service.backend)
        .or(host.verified_backend.as_ref())
}

fn host_name(host: &DaemonRow) -> String {
    if host.label.is_empty() {
        host.hostname.clone().unwrap_or_else(|| host.key.clone())
    } else {
        host.label.clone()
    }
}
