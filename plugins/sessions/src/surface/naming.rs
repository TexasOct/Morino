//! Session rename state, ticket polling, and inline on-tab editing.
use std::{cell::RefCell, rc::Rc, time::Duration};

use morino_api::SessionKey;
use morino_plugin_sdk::i18n::message::{MessageId, UiText};
use morino_ui_kit::{design::FeedbackLevel, style::ColorRole};
use morino_ui_surface::{
    frame::{NamingForm, navigation_blocked, tab_inline_naming},
    plugin::{
        GuardKind, GuardLease, GuardSnapshot, HostBridge, HostCommand, ResourceKey, TabInlineEditor,
    },
};
use nsh_core::prelude::*;

use super::worker::SessionBinding;
use crate::{
    controller::naming::{RenamePhase, SessionCapture, SessionTicket},
    window::tab::SessionTab,
};

#[derive(Clone, Copy)]
struct Fields {
    value: Signal<String>,
    composing: Signal<bool>,
    visible: Signal<bool>,
    phase: Signal<Option<RenamePhase>>,
    ticket: Signal<Option<SessionTicket>>,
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
    fn open(
        self,
        capture: SessionCapture,
        value: String,
        trigger: ElementRef,
        host: HostBridge,
    ) -> SessionRenameForm {
        self.value.set(value.clone());
        self.composing.set(false);
        self.visible.set(true);
        self.phase.set(None);
        self.ticket.set(None);
        SessionRenameForm {
            token: Rc::new(()),
            capture,
            initial: value,
            value: self.value,
            composing: self.composing,
            visible: self.visible,
            phase: self.phase,
            ticket: self.ticket,
            trigger,
            host,
        }
    }
}

#[derive(Clone)]
pub(super) struct SessionRenameForm {
    pub token: Rc<()>,
    pub capture: SessionCapture,
    pub initial: String,
    pub value: Signal<String>,
    pub composing: Signal<bool>,
    pub visible: Signal<bool>,
    pub phase: Signal<Option<RenamePhase>>,
    ticket: Signal<Option<SessionTicket>>,
    trigger: ElementRef,
    host: HostBridge,
}

impl SessionRenameForm {
    fn is_current(&self, token: &Rc<()>) -> bool {
        self.visible.get_untracked() && Rc::ptr_eq(&self.token, token)
    }
}

#[derive(Clone, Copy)]
pub(super) struct SessionNaming {
    form: Signal<Option<SessionRenameForm>>,
    fields: Fields,
    owner: Owner,
}

impl SessionNaming {
    pub(super) fn new() -> Self {
        Self {
            form: signal_with(None, SignalEquals::Never),
            fields: Fields::default(),
            owner: Owner::current(),
        }
    }

    pub(super) fn active(&self) -> bool {
        self.form.with(Option::is_some)
    }

    pub(super) fn active_untracked(&self) -> bool {
        self.form.with_untracked(Option::is_some)
    }

    fn is_current(&self, token: &Rc<()>) -> bool {
        self.form
            .with_untracked(|form| form.as_ref().is_some_and(|form| form.is_current(token)))
    }

    pub(super) fn poll(&self) -> bool {
        let Some(form) = untracked(|| self.form.try_get()).flatten() else {
            return false;
        };
        let Some(ticket) = untracked(|| form.ticket.try_get()).flatten() else {
            return false;
        };
        let phase = ticket.phase();
        let phase_changed = untracked(|| form.phase.try_get()).flatten().as_ref() != Some(&phase);
        if phase_changed {
            let _ = form.phase.try_set(Some(phase.clone()));
        }
        let was_visible = untracked(|| form.visible.try_get()) == Some(true);
        match phase {
            RenamePhase::Pending => true,
            RenamePhase::Unknown(_) => {
                if !was_visible {
                    let _ = self.form.try_set(None);
                    form.host.dispatch(HostCommand::ShowToast {
                        message: UiText::from_ref(
                            crate::i18n::SessionsMessage::NavigatorRenameUnknown,
                        ),
                        level: FeedbackLevel::Warning,
                    });
                    false
                } else {
                    if phase_changed {
                        form.host.dispatch(HostCommand::ShowToast {
                            message: UiText::from_ref(
                                crate::i18n::SessionsMessage::NavigatorRenameUnknown,
                            ),
                            level: FeedbackLevel::Warning,
                        });
                    }
                    true
                }
            }
            RenamePhase::Failed(error) => {
                if was_visible {
                    let _ = form.ticket.try_set(None);
                } else {
                    let _ = self.form.try_set(None);
                }
                if phase_changed || !was_visible {
                    form.host.dispatch(HostCommand::ShowToast {
                        message: UiText::verbatim(error),
                        level: FeedbackLevel::Error,
                    });
                }
                false
            }
            RenamePhase::Completed => {
                let _ = self.form.try_set(None);
                if was_visible && !navigation_blocked(form.host.guards()) {
                    form.trigger.focus();
                }
                false
            }
        }
    }

    fn dismiss(&self) {
        let Some(form) = self.form.get_untracked() else {
            return;
        };
        if form.composing.get_untracked() {
            return;
        }
        untracked(|| {
            if matches!(form.phase.get_untracked(), Some(RenamePhase::Pending)) {
                form.visible.set(false);
            } else {
                self.form.set(None);
            }
        });
        if !navigation_blocked(form.host.guards()) {
            form.trigger.focus();
        }
    }

    fn check(&self) {
        let Some(form) = self.form.get_untracked() else {
            return;
        };
        if let Some(ticket) = form.ticket.get_untracked()
            && let Err(error) = ticket.check()
        {
            form.phase.set(Some(RenamePhase::Unknown(error)));
        }
    }
}

fn capture_for(state: &SessionBinding, key: &SessionKey) -> Option<(SessionCapture, String)> {
    let scope = state.scope.get();
    let service = scope.service?;
    if scope.workspace.as_ref() != Some(&key.workspace) || service.backend != key.workspace.backend
    {
        return None;
    }
    state.window.store.with(|store| {
        let mut matching = store.rows.iter().filter(|row| &row.key == key);
        let row = matching.next()?;
        if matching.next().is_some() {
            return None;
        }
        let opening_incarnation = row.incarnation?;
        let raw = SessionTab {
            facts: store.tab_facts(key, None),
            state: None,
            copy: None,
        }
        .close_title();
        let initial = if raw.trim().is_empty() || raw == "Untitled session" {
            String::new()
        } else {
            raw
        };
        Some((
            SessionCapture {
                request: scope.request,
                service,
                session: key.clone(),
                opening_incarnation,
            },
            initial,
        ))
    })
}

fn capture_untracked(state: &SessionBinding, key: &SessionKey) -> Option<(SessionCapture, String)> {
    untracked(|| capture_for(state, key))
}

fn capture_is_current(state: &SessionBinding, capture: &SessionCapture) -> bool {
    let scope = state.scope.get();
    let scope_pair = scope.service.as_ref().zip(scope.workspace.as_ref());
    state
        .window
        .store
        .with(|store| capture.current(scope.request, scope_pair, &store.rows))
}

pub(super) fn can_rename(
    state: &SessionBinding,
    key: &SessionKey,
    host: &HostBridge,
    guards: Memo<GuardSnapshot>,
) -> bool {
    let guard_snapshot = guards.get();
    let blocked = guard_snapshot.is_active(GuardKind::NavigationBlock)
        || guard_snapshot.is_active(GuardKind::ModalConfirm)
        || guard_snapshot.is_active(GuardKind::ImeComposition);
    host.snapshot.connected.get()
        && !blocked
        && state.handle.is_some()
        && !state.naming.active()
        && capture_for(state, key).is_some()
}

pub(super) fn open(
    state: &Rc<SessionBinding>,
    key: &SessionKey,
    trigger: ElementRef,
    host: &HostBridge,
) {
    if !host.snapshot.connected.get_untracked()
        || navigation_blocked(host.guards())
        || state.handle.is_none()
        || state.naming.active_untracked()
    {
        return;
    }
    let Some((capture, initial)) = capture_untracked(state, key) else {
        return;
    };
    state.naming.form.set(Some(state.naming.fields.open(
        capture,
        initial,
        trigger,
        host.clone(),
    )));
}

fn confirm(state: &Rc<SessionBinding>) {
    let Some(form) = state.naming.form.get_untracked() else {
        return;
    };
    if !form.visible.get_untracked()
        || form.composing.get_untracked()
        || matches!(
            form.phase.get_untracked(),
            Some(RenamePhase::Pending | RenamePhase::Unknown(_) | RenamePhase::Completed)
        )
    {
        return;
    }
    let name = form.value.get_untracked().trim().to_owned();
    if name == form.initial && !form.initial.is_empty() {
        state.naming.dismiss();
        return;
    }
    if !SessionCapture::validate_title(&name) {
        return;
    }
    let current = untracked(|| capture_is_current(state, &form.capture));
    let result = if !form.host.snapshot.connected.get_untracked() || !current {
        Err("The captured target changed; cancel and reopen Rename".into())
    } else if let Some(handle) = &state.handle {
        handle.rename_session(form.capture.clone(), name)
    } else {
        Err("Session worker unavailable".into())
    };
    match result {
        Ok(ticket) => {
            form.ticket.set(Some(ticket));
            form.phase.set(Some(RenamePhase::Pending));
            let naming = state.naming;
            state.naming.owner.run(|| {
                spawn(async move {
                    loop {
                        nsh_core::element::timer(Duration::from_millis(30)).await;
                        if !naming.poll() {
                            break;
                        }
                    }
                });
            });
        }
        Err(error) => {
            form.phase.set(None);
            form.host.dispatch(HostCommand::ShowToast {
                message: UiText::verbatim(error),
                level: FeedbackLevel::Error,
            });
        }
    }
}

enum ValidationError {
    Empty,
    Invalid,
    TooLong,
}

fn validate_trimmed_title(name: &str) -> Result<(), ValidationError> {
    if name.is_empty() {
        return Err(ValidationError::Empty);
    }
    if name.chars().any(char::is_control) {
        return Err(ValidationError::Invalid);
    }
    if name.len() > 256 || !SessionCapture::validate_title(name) {
        return Err(ValidationError::TooLong);
    }
    Ok(())
}

pub(super) fn guard_overlay(state: Rc<SessionBinding>, host: HostBridge) -> AnyElement {
    let current = state.naming.form;

    let ime_guard = Rc::new(RefCell::new(None::<GuardLease>));
    let ime_host = host.clone();
    effect(move || {
        let composing = current.with(|form| {
            form.as_ref()
                .is_some_and(|form| form.visible.get() && form.composing.get())
        });
        if composing {
            if ime_guard.borrow().is_none() {
                *ime_guard.borrow_mut() = Some(ime_host.acquire_guard(GuardKind::ImeComposition));
            }
        } else {
            ime_guard.borrow_mut().take();
        }
    });

    let last_active = RefCell::new(None::<Option<ResourceKey>>);
    let nav_state = state;
    let nav_host = host;
    effect(move || {
        let active = nav_host.snapshot.active_resource.get();
        let target = current.with(|form| {
            form.as_ref()
                .filter(|f| {
                    f.visible.get()
                        && !f.composing.get_untracked()
                        && !matches!(f.phase.get_untracked(), Some(RenamePhase::Pending))
                })
                .map(|f| crate::window::identity::resource(&f.capture.session))
        });
        if target.is_none() {
            *last_active.borrow_mut() = None;
            return;
        }
        let mut prev = last_active.borrow_mut();
        let changed = prev.as_ref().is_some_and(|before| *before != active);
        *prev = Some(active.clone());
        drop(prev);
        if changed
            && let Some(target_res) = target
            && active.as_ref() != Some(&target_res)
        {
            nav_state.naming.dismiss();
        }
    });

    view().hidden().into_element()
}

pub(super) fn tab_editor(
    state: Rc<SessionBinding>,
    key: SessionKey,
    host: HostBridge,
) -> TabInlineEditor {
    let naming = state.naming;
    let current = naming.form;
    let copy = host.snapshot.locale;
    let match_key = key.clone();
    let active = computed(move || {
        current.with(|form| {
            form.as_ref()
                .filter(|form| form.visible.get() && form.capture.session == match_key)
                .map(|form| form.token.clone())
        })
    });
    let mount: Rc<dyn Fn() -> AnyElement> = Rc::new(move || {
        let Some(form) = current.get_untracked() else {
            return view().into_element();
        };
        if form.capture.session != key {
            return view().into_element();
        }
        let value = form.value;
        let composing = form.composing;
        let phase = form.phase;
        let capture = form.capture.clone();
        let token = form.token.clone();
        let available = {
            let state = state.clone();
            let host = host.clone();
            let capture = capture.clone();
            computed(move || host.snapshot.connected.get() && capture_is_current(&state, &capture))
        };
        let valid = computed(move || validate_trimmed_title(value.get().trim()).is_ok());
        let submitted_invalid_name = signal(false);
        let busy = computed(move || {
            matches!(
                phase.get(),
                Some(RenamePhase::Pending | RenamePhase::Unknown(_) | RenamePhase::Completed)
            )
        });
        let tr = move |id: morino_plugin_sdk::i18n::message::MessageRef| {
            copy.with(|i| i.borrow_mut().tr_ref(id, &[]))
        };
        let enter_state = state.clone();
        let toast_host = host.clone();
        tab_inline_naming(
            NamingForm {
                value,
                composing,
                title: Rc::new(move || {
                    tr(crate::i18n::SessionsMessage::NavigatorRenameSession.into())
                }),
                confirm_label: Rc::new(move || tr(MessageId::CommonSave.into())),
                dismiss_label: Rc::new(move || {
                    tr(if busy.get() {
                        MessageId::NoticeDismiss.into()
                    } else {
                        MessageId::CommonCancel.into()
                    })
                }),
                check_label: Rc::new(move || {
                    tr(crate::i18n::SessionsMessage::NavigatorRenameCheckResult.into())
                }),
                editable: computed(move || !busy.get() && available.get()),
                confirmable: computed(move || {
                    !composing.get() && !busy.get() && valid.get() && available.get()
                }),
                cancellable: computed(move || !composing.get()),
                check_visible: computed(move || {
                    matches!(phase.get(), Some(RenamePhase::Unknown(_)))
                }),
                check_enabled: computed(move || !composing.get()),
                current: Rc::new(move || naming.is_current(&token)),
                changed: Rc::new(move |text| {
                    batch(|| {
                        if value.get_untracked() != text {
                            submitted_invalid_name.set(false);
                        }
                        value.set(text);
                        if matches!(phase.get_untracked(), Some(RenamePhase::Failed(_))) {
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
                    let trimmed = value.get_untracked();
                    match validate_trimmed_title(trimmed.trim()) {
                        Ok(()) => confirm(&enter_state),
                        Err(err) => {
                            submitted_invalid_name.set(true);
                            let msg: morino_plugin_sdk::i18n::message::MessageRef = match err {
                                ValidationError::Empty => MessageId::NavigatorRenameEmpty.into(),
                                ValidationError::Invalid => {
                                    MessageId::NavigatorRenameInvalid.into()
                                }
                                ValidationError::TooLong => {
                                    crate::i18n::SessionsMessage::NavigatorRenameTooLong.into()
                                }
                            };
                            toast_host.dispatch(HostCommand::ShowToast {
                                message: UiText::from_ref(msg),
                                level: FeedbackLevel::Error,
                            });
                        }
                    }
                }),
                dismiss: Rc::new(move || naming.dismiss()),
                check: Rc::new(move || naming.check()),
                status: Rc::new(move || {
                    let (message, role): (morino_plugin_sdk::i18n::message::MessageRef, _) =
                        match phase.get() {
                            Some(RenamePhase::Pending) => (
                                crate::i18n::SessionsMessage::NavigatorRenamePending.into(),
                                ColorRole::Muted,
                            ),
                            Some(RenamePhase::Unknown(_)) => (
                                crate::i18n::SessionsMessage::NavigatorRenameUnknown.into(),
                                ColorRole::Warning,
                            ),
                            _ if !available.get() => (
                                MessageId::NavigatorRenameUnavailable.into(),
                                ColorRole::Muted,
                            ),
                            Some(RenamePhase::Failed(_)) => {
                                return (String::new(), ColorRole::Muted);
                            }
                            _ if submitted_invalid_name.get() && !composing.get() => {
                                let message: morino_plugin_sdk::i18n::message::MessageRef =
                                    match validate_trimmed_title(value.get().trim()) {
                                        Ok(()) => return (String::new(), ColorRole::Muted),
                                        Err(ValidationError::Empty) => {
                                            MessageId::NavigatorRenameEmpty.into()
                                        }
                                        Err(ValidationError::Invalid) => {
                                            MessageId::NavigatorRenameInvalid.into()
                                        }
                                        Err(ValidationError::TooLong) => {
                                            crate::i18n::SessionsMessage::NavigatorRenameTooLong
                                                .into()
                                        }
                                    };
                                (message, ColorRole::Danger)
                            }
                            _ => return (String::new(), ColorRole::Muted),
                        };
                    (tr(message), role)
                }),
            },
            move || tr(MessageId::NavigatorRenameNewName.into()),
            None,
        )
        .into_element()
    });
    TabInlineEditor { active, mount }
}
