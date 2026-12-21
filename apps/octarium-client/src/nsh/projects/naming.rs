//! Project and workspace rename state, dialogs, and titlebar status action.
use std::{cell::RefCell, rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::button::{ButtonSize, ButtonTone, icon_button, with_availability};
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_kit::style::ColorRole;
use octarium_ui_surface::{
    frame::{NamingForm, naming_dialog},
    plugin::{GuardKind, GuardLease},
};
use octarium_ui_workspace::{
    runtime::rename::{
        NameError, Phase, ProjectCapture, RenameTicket, WorkspaceCapture, validate_name,
        validate_registry_name,
    },
    snapshot::Snapshot,
};

use crate::{
    nsh::{app::Locale, shell::ShellState as Workspace},
    runtime::WorkspaceHandle,
};

type RegistryTicket = RenameTicket<crate::ipc::RegistryCommandObservation>;

#[derive(Clone)]
pub(in crate::nsh) enum Target {
    Project(ProjectCapture),
    Workspace(WorkspaceCapture),
}

impl Target {
    fn validate(&self, model: &Snapshot, value: &str) -> Result<(), NameError> {
        match self {
            Self::Project(_) => validate_registry_name(value),
            Self::Workspace(capture) => validate_name(
                model.workspaces_for_backend(&capture.service.backend),
                &capture.workspace,
                value,
            ),
        }
    }

    fn current(&self, model: &Snapshot) -> bool {
        match self {
            Self::Project(capture) => project_current(capture, model),
            Self::Workspace(capture) => capture.current(
                model.can_manage_archive_for(capture.request, &capture.service),
                model.workspaces_for_backend(&capture.service.backend),
            ),
        }
    }
}

fn project_current(capture: &ProjectCapture, model: &Snapshot) -> bool {
    capture.current(
        model.can_manage_archive_for(capture.request, &capture.service),
        model.projects_for_backend(&capture.service.backend),
    )
}

#[derive(Clone, Copy)]
struct Fields {
    value: Signal<String>,
    composing: Signal<bool>,
    visible: Signal<bool>,
    phase: Signal<Option<Phase>>,
    ticket: Signal<Option<RegistryTicket>>,
}

impl Default for Fields {
    fn default() -> Self {
        Self {
            value: signal(String::new()),
            composing: signal(false),
            visible: signal(false),
            phase: signal_with(None, SignalEquals::Never),
            ticket: signal_with(None, SignalEquals::Never),
        }
    }
}

impl Fields {
    fn open(self, capture: Target, value: String, trigger: ElementRef) -> Form {
        self.value.set(value);
        self.composing.set(false);
        self.visible.set(true);
        self.phase.set(None);
        self.ticket.set(None);
        Form {
            token: Rc::new(()),
            capture,
            value: self.value,
            composing: self.composing,
            visible: self.visible,
            phase: self.phase,
            ticket: self.ticket,
            trigger,
        }
    }
}

#[derive(Clone)]
pub(in crate::nsh) struct Form {
    pub token: Rc<()>,
    pub capture: Target,
    pub value: Signal<String>,
    pub composing: Signal<bool>,
    pub visible: Signal<bool>,
    pub phase: Signal<Option<Phase>>,
    ticket: Signal<Option<RegistryTicket>>,
    trigger: ElementRef,
}

impl Form {
    fn is_current(&self, token: &Rc<()>) -> bool {
        self.visible.get_untracked() && Rc::ptr_eq(&self.token, token)
    }
}

#[derive(Clone, Copy)]
pub(in crate::nsh) struct NamingState {
    form: Signal<Option<Form>>,
    fields: Fields,
    modal_guard: Stored<RefCell<Option<GuardLease>>>,
}

impl NamingState {
    pub(in crate::nsh) fn new() -> Self {
        Self {
            form: signal_with(None, SignalEquals::Never),
            fields: Fields::default(),
            modal_guard: stored(RefCell::new(None)),
        }
    }

    pub(in crate::nsh) fn active(&self) -> bool {
        self.form.with(|n| n.is_some())
    }

    fn acquire_guard(&self, state: &Workspace) {
        let lease = state.guards().acquire(GuardKind::ModalConfirm);
        self.modal_guard
            .with(|slot| *slot.borrow_mut() = Some(lease));
    }

    fn release_guard(&self) {
        self.modal_guard.with(|slot| slot.borrow_mut().take());
    }
}

pub(in crate::nsh) fn can_rename_workspace(
    state: &Workspace,
    naming_state: NamingState,
    request: u64,
    service: &Option<ServiceId>,
    key: &WorkspaceKey,
) -> bool {
    can_rename_workspace_with(state, state.blocked(), naming_state, request, service, key)
}

pub(in crate::nsh) fn can_rename_workspace_ignoring_ime(
    state: &Workspace,
    naming_state: NamingState,
    request: u64,
    service: &Option<ServiceId>,
    key: &WorkspaceKey,
) -> bool {
    can_rename_workspace_with(
        state,
        state.unavailable(),
        naming_state,
        request,
        service,
        key,
    )
}

fn can_rename_workspace_with(
    state: &Workspace,
    blocked: bool,
    naming_state: NamingState,
    request: u64,
    service: &Option<ServiceId>,
    key: &WorkspaceKey,
) -> bool {
    !blocked
        && !naming_state.active()
        && state.link.connection.is_some()
        && state.link.model.with(|model| {
            let rows = model.workspaces_for_backend(&key.backend);
            service
                .as_ref()
                .is_some_and(|service| model.can_manage_archive_for(request, service))
                && rows.iter().filter(|row| &row.key == key).count() == 1
                && rows
                    .iter()
                    .any(|row| &row.key == key && row.naming.is_some())
        })
}

pub(in crate::nsh) fn rename_workspace(
    state: &Workspace,
    naming_state: NamingState,
    request: u64,
    service: Option<ServiceId>,
    key: WorkspaceKey,
    trigger: ElementRef,
) {
    if !can_rename_workspace(state, naming_state, request, &service, &key) {
        return;
    }
    let Some((capture, value)) = state.link.model.with_untracked(|model| {
        let row = model
            .workspaces_for_backend(&key.backend)
            .iter()
            .find(|row| row.key == key)?;
        Some((
            WorkspaceCapture {
                request,
                service: service.clone()?,
                workspace: key.clone(),
                naming: row.naming.clone()?,
            },
            row.title.clone(),
        ))
    }) else {
        return;
    };
    naming_state.acquire_guard(state);
    naming_state.form.set(Some(naming_state.fields.open(
        Target::Workspace(capture),
        value,
        trigger,
    )));
}

pub(in crate::nsh) fn project_rename_capture(
    state: &Workspace,
    naming_state: NamingState,
    request: u64,
    service: Option<ServiceId>,
    project: &ProjectId,
    title: &str,
) -> Option<ProjectCapture> {
    project_rename_capture_with(
        state,
        state.blocked(),
        naming_state,
        request,
        service,
        project,
        title,
    )
}

pub(in crate::nsh) fn project_rename_capture_ignoring_ime(
    state: &Workspace,
    naming_state: NamingState,
    request: u64,
    service: Option<ServiceId>,
    project: &ProjectId,
    title: &str,
) -> Option<ProjectCapture> {
    project_rename_capture_with(
        state,
        state.unavailable(),
        naming_state,
        request,
        service,
        project,
        title,
    )
}

fn project_rename_capture_with(
    state: &Workspace,
    blocked: bool,
    naming_state: NamingState,
    request: u64,
    service: Option<ServiceId>,
    project: &ProjectId,
    title: &str,
) -> Option<ProjectCapture> {
    if blocked || naming_state.active() || state.link.connection.is_none() {
        return None;
    }
    let service = service?;
    state.link.model.with(|model| {
        let row = model
            .projects_for_backend(&service.backend)
            .iter()
            .find(|row| &row.id == project)?;
        let capture = ProjectCapture {
            request,
            service,
            project: project.clone(),
            title: title.into(),
            version: row.version.clone()?,
        };
        project_current(&capture, model).then_some(capture)
    })
}

pub(in crate::nsh) fn rename_project(
    state: &Workspace,
    naming_state: NamingState,
    capture: ProjectCapture,
    trigger: ElementRef,
) {
    if state.blocked() || naming_state.active() {
        return;
    }
    naming_state.acquire_guard(state);
    naming_state.form.set(Some(naming_state.fields.open(
        Target::Project(capture.clone()),
        capture.title,
        trigger,
    )));
}

fn name_is_current(naming_state: NamingState, token: &Rc<()>) -> bool {
    naming_state
        .form
        .with_untracked(|naming| naming.as_ref().is_some_and(|form| form.is_current(token)))
}

fn confirm_name(state: &Workspace, naming_state: NamingState) {
    let Some(naming) = naming_state.form.get_untracked() else {
        return;
    };
    if !naming.visible.get_untracked()
        || naming.composing.get_untracked()
        || state.close_pending()
        || matches!(
            naming.phase.get_untracked(),
            Some(Phase::Pending | Phase::Unknown(_) | Phase::Completed)
        )
    {
        return;
    }
    let name = naming.value.get_untracked().trim().to_owned();
    let result = (|| -> Result<RegistryTicket, String> {
        state
            .link
            .model
            .with_untracked(|model| naming.capture.validate(model, &name))
            .map_err(|e| e.to_string())?;
        if !state
            .link
            .model
            .with_untracked(|model| naming.capture.current(model))
        {
            return Err("The captured target changed; cancel and reopen Rename".into());
        }
        let connection = state
            .link
            .connection
            .as_ref()
            .ok_or_else(|| "Daemon connection is unavailable".to_owned())?;
        let ws = connection
            .feature::<WorkspaceHandle>()
            .ok_or_else(|| "Workspace owner is unavailable".to_owned())?;
        match naming.capture.clone() {
            Target::Project(capture) => ws.rename_project(capture, name),
            Target::Workspace(capture) => ws.rename_workspace(capture, name),
        }
    })();

    match result {
        Ok(ticket) => {
            naming.ticket.set(Some(ticket));
            naming.phase.set(Some(Phase::Pending));
            poll_ticket(state.clone(), naming_state);
        }
        Err(error) => {
            naming.phase.set(None);
            let phase = state.link.model.with_untracked(|m| {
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
                    if let Some(connection) = &state.link.connection {
                        connection.probe_offline_daemons();
                    }
                }
                octarium_ui_surface::plugin::FailureDisposition::WakeAndNotify(text) => {
                    if let Some(connection) = &state.link.connection {
                        connection.probe_offline_daemons();
                    }
                    state
                        .notifications
                        .try_publish_at(text, FeedbackLevel::Error);
                }
                octarium_ui_surface::plugin::FailureDisposition::Notify(text) => {
                    state
                        .notifications
                        .try_publish_at(text, FeedbackLevel::Error);
                }
            }
        }
    }
}

fn poll_ticket(state: Workspace, naming_state: NamingState) {
    let form_slot = naming_state.form;
    let close_state = state.clone();
    state.owner.run(|| {
        spawn(async move {
            loop {
                nsh_core::element::timer(Duration::from_millis(30)).await;
                let Some(naming) = untracked(|| form_slot.try_get()).flatten() else {
                    break;
                };
                let Some(ticket) = untracked(|| naming.ticket.try_get()).flatten() else {
                    break;
                };
                let phase = ticket.phase();
                if untracked(|| naming.phase.try_get())
                    .flatten()
                    .as_ref()
                    .map(|p| matches!(p, Phase::Pending))
                    != Some(matches!(phase, Phase::Pending))
                    || matches!(
                        phase,
                        Phase::Completed | Phase::Failed(_) | Phase::Unknown(_)
                    )
                {
                    let _ = naming.phase.try_set(Some(phase.clone()));
                }
                match phase {
                    Phase::Failed(error) => {
                        let _ = naming.ticket.try_set(None);
                        let _ = naming.phase.try_set(None);
                        let phase = state.link.model.with_untracked(|m| {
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
                                if let Some(connection) = &state.link.connection {
                                    connection.probe_offline_daemons();
                                }
                            }
                            octarium_ui_surface::plugin::FailureDisposition::WakeAndNotify(text) => {
                                if let Some(connection) = &state.link.connection {
                                    connection.probe_offline_daemons();
                                }
                                state
                                    .notifications
                                    .try_publish_at(text, FeedbackLevel::Error);
                            }
                            octarium_ui_surface::plugin::FailureDisposition::Notify(text) => {
                                state
                                    .notifications
                                    .try_publish_at(text, FeedbackLevel::Error);
                            }
                        }
                        break;
                    }
                    Phase::Completed => {
                        let was_visible = untracked(|| naming.visible.try_get()) == Some(true);
                        naming_state.release_guard();
                        let _ = form_slot.try_set(None);
                        if was_visible && !close_state.close_pending() {
                            naming.trigger.focus();
                        }
                        break;
                    }
                    Phase::Pending | Phase::Unknown(_) => {}
                }
            }
        });
    });
}

pub(in crate::nsh) fn cancel_name(state: &Workspace, naming_state: NamingState) {
    let Some(naming) = naming_state.form.get_untracked() else {
        return;
    };
    if naming.composing.get_untracked() || state.close_pending() {
        return;
    }
    naming_state.release_guard();
    if matches!(
        naming.phase.get_untracked(),
        Some(Phase::Pending | Phase::Unknown(_))
    ) {
        naming.visible.set(false);
    } else {
        naming_state.form.set(None);
    }
    naming.trigger.focus();
}

fn check_name(naming_state: NamingState) {
    let Some(naming) = naming_state.form.get_untracked() else {
        return;
    };
    if let Some(ticket) = naming.ticket.get_untracked() {
        match ticket.check_future() {
            Ok(future) => {
                crate::async_runtime::spawn(future);
            }
            Err(error) => {
                naming.phase.set(Some(Phase::Unknown(error)));
            }
        }
    }
}

pub(in crate::nsh) fn can_resume_name(state: &Workspace) -> bool {
    !state.blocked()
}

pub(in crate::nsh) fn resume_name(state: &Workspace, naming_state: NamingState) -> bool {
    let Some(mut naming) = naming_state.form.get_untracked() else {
        return false;
    };
    if !can_resume_name(state) || naming.visible.get_untracked() {
        return false;
    }
    naming.token = Rc::new(());
    let visible = naming.visible;
    naming_state.acquire_guard(state);
    batch(|| {
        naming_state.form.set(Some(naming));
        visible.set(true);
    });
    true
}

/// Reopen a hidden pending rename without selecting a different workspace.
pub(in crate::nsh) fn resume_button(state: Workspace, copy: Locale) -> impl IntoElement {
    let naming_state = use_context::<NamingState>().expect("naming state");
    let form = naming_state.form;
    let resume = state.clone();
    let guard = state.clone();
    let unavailable = {
        let state = state.clone();
        computed(move || state.close_pending())
    };
    view().flex_row().flex_none().child(
        with_availability(
            icon_button(ButtonTone::Ghost, ButtonSize::Default, "clock"),
            unavailable,
        )
        .accessibility_label(move || {
            Some(
                copy.with(|i| i.borrow_mut().tr(MessageId::NavigatorRenameStatus, &[]))
                    .into(),
            )
        })
        .style_when(
            move || form.with(|n| n.as_ref().is_none_or(|n| n.visible.get())),
            |s| s.hidden(),
        )
        .disabled(move || !can_resume_name(&guard))
        .on_press(move || {
            resume_name(&resume, naming_state);
        }),
    )
}

pub(in crate::nsh) fn modal(state: Workspace, copy: Locale) -> impl IntoElement {
    let naming_state = use_context::<NamingState>().expect("naming state");
    let current = naming_state.form;
    each(
        move || {
            current.with(|n| {
                n.as_ref()
                    .filter(|n| n.visible.get())
                    .map(|n| n.token.clone())
                    .into_iter()
                    .collect::<Vec<_>>()
            })
        },
        Rc::as_ptr,
        move |_, _| {
            let Some(naming) = current.get_untracked() else {
                return view().into_element();
            };
            let value = naming.value;
            let composing = naming.composing;
            let phase = naming.phase;
            let model = state.link.model;
            let target = naming.capture.clone();
            let title = match &target {
                Target::Project(_) => MessageId::NavigatorRenameProject,
                Target::Workspace(_) => MessageId::NavigatorRenameWorkspace,
            };
            let current_target = target.clone();
            let available = computed(move || model.with(|m| current_target.current(m)));
            let validation =
                computed(move || model.with(|m| target.validate(m, value.get().trim())));
            let valid = computed(move || validation.get().is_ok());
            let submitted_invalid_name = signal(false);
            let busy = computed(move || {
                matches!(
                    phase.get(),
                    Some(Phase::Pending | Phase::Unknown(_) | Phase::Completed)
                )
            });
            let guarded = naming_state;
            let token = naming.token.clone();
            let enter = state.clone();
            let cancel = state.clone();
            let check = naming_state;
            let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
            naming_dialog(
                NamingForm {
                    value,
                    composing,
                    title: Rc::new(move || tr(title)),
                    confirm_label: Rc::new(move || tr(MessageId::NavigatorSave)),
                    dismiss_label: Rc::new(move || {
                        tr(if busy.get() {
                            MessageId::NoticeDismiss
                        } else {
                            MessageId::NavigatorCancel
                        })
                    }),
                    check_label: Rc::new(move || tr(MessageId::NavigatorRenameCheckResult)),
                    editable: computed(move || !busy.get() && available.get()),
                    confirmable: computed(move || {
                        !composing.get() && !busy.get() && valid.get() && available.get()
                    }),
                    cancellable: computed(move || !composing.get()),
                    check_visible: computed(move || matches!(phase.get(), Some(Phase::Unknown(_)))),
                    check_enabled: computed(move || !composing.get()),
                    current: Rc::new(move || name_is_current(guarded, &token)),
                    changed: Rc::new(move |text| {
                        batch(|| {
                            if value.get_untracked() != text {
                                submitted_invalid_name.set(false);
                            }
                            value.set(text);
                            if matches!(phase.get_untracked(), Some(Phase::Failed(_))) {
                                phase.set(None);
                            }
                        });
                    }),
                    confirm: Rc::new(move || {
                        if composing.get_untracked()
                            || busy.get_untracked()
                            || !available.get_untracked()
                        {
                            return;
                        }
                        if valid.get_untracked() {
                            confirm_name(&enter, naming_state);
                        } else {
                            submitted_invalid_name.set(true);
                        }
                    }),
                    dismiss: Rc::new(move || cancel_name(&cancel, naming_state)),
                    check: Rc::new(move || check_name(check)),
                    status: Rc::new(move || {
                        let (message, role) = match phase.get() {
                            Some(Phase::Pending) => {
                                (MessageId::NavigatorRenamePending, ColorRole::Muted)
                            }
                            Some(Phase::Unknown(_)) => {
                                (MessageId::NavigatorRenameUnknown, ColorRole::Warning)
                            }
                            _ if !available.get() => {
                                (MessageId::NavigatorRenameUnavailable, ColorRole::Muted)
                            }
                            Some(Phase::Failed(_)) => return (String::new(), ColorRole::Muted),
                            _ if submitted_invalid_name.get() && !composing.get() => {
                                let message = match validation.get() {
                                    Ok(()) => return (String::new(), ColorRole::Muted),
                                    Err(NameError::Duplicate) => {
                                        MessageId::NavigatorRenameDuplicate
                                    }
                                    Err(NameError::Unavailable) => {
                                        MessageId::NavigatorRenameUnavailable
                                    }
                                    Err(NameError::Invalid) => {
                                        let value = value.get();
                                        let name = value.trim();
                                        if name.is_empty() {
                                            MessageId::NavigatorRenameEmpty
                                        } else if name.chars().any(char::is_control) {
                                            MessageId::NavigatorRenameInvalid
                                        } else {
                                            MessageId::NavigatorRenameTooLong
                                        }
                                    }
                                };
                                (message, ColorRole::Danger)
                            }
                            _ => return (String::new(), ColorRole::Muted),
                        };
                        (tr(message), role)
                    }),
                },
                move || tr(MessageId::NavigatorRenameNewName),
            )
            .into_element()
        },
    )
}
