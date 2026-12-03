//! The local listener has one user setting; its address and credentials are not form fields.
use octarium_api::ServiceId;

use super::*;
use crate::nsh::window::{
    host_settings::LocalTlsReply,
    model::{DaemonEndpointSummary, LOCAL_DAEMON_ROW},
};

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Unavailable,
    Reading,
    Ready(bool),
    Changing(bool),
}

impl Status {
    fn enabled(self) -> bool {
        matches!(self, Self::Ready(true) | Self::Changing(true))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Setting {
    service: Signal<Option<ServiceId>>,
    status: Signal<Status>,
    failed: Signal<bool>,
    pending: Stored<RefCell<Option<(LocalTlsReply, bool)>>>,
}

impl Setting {
    pub(super) fn new() -> Self {
        Self {
            service: signal(None),
            status: signal(Status::Unavailable),
            failed: signal(false),
            pending: stored(RefCell::new(None)),
        }
    }

    pub(super) fn poll(self, state: &ViewState, visible: bool) {
        let service = visible.then(|| local_service(state)).flatten();
        if self.service.get_untracked() != service {
            // Do not adopt a read or write receipt from a replaced daemon.
            self.pending.with(|pending| pending.borrow_mut().take());
            self.service.set(service.clone());
            self.failed.set(false);
            self.status.set(Status::Unavailable);
            if service.is_some() {
                self.read(state, service.clone());
            }
        }
        if let Some((receipt, changing)) = self.pending.with(|pending| take_reply(pending)) {
            match receipt {
                Ok(Ok(enabled)) => self.status.set(Status::Ready(enabled)),
                _ if changing => {
                    self.failed.set(true);
                    // An interrupted write may have succeeded. Reread; never replay it.
                    self.read(state, service);
                }
                _ => self.status.set(Status::Unavailable),
            }
        }
    }

    fn read(self, state: &ViewState, service: Option<ServiceId>) {
        let reply = service.and_then(|service| state.local_tls(service, None).ok());
        self.status.set(if reply.is_some() {
            Status::Reading
        } else {
            Status::Unavailable
        });
        self.pending
            .with(|pending| *pending.borrow_mut() = reply.map(|reply| (reply, false)));
    }

    fn change(self, state: &ViewState, rendered: Option<&ServiceId>, enabled: bool) {
        let Status::Ready(current) = self.status.get_untracked() else {
            return;
        };
        let Some(service) = local_service(state) else {
            return;
        };
        if rendered != Some(&service)
            || self.service.get_untracked().as_ref() != Some(&service)
            || enabled == current
        {
            return;
        }
        if !state.has_host_connection() {
            return;
        }
        match state.local_tls(service, Some(enabled)) {
            Ok(reply) => {
                self.failed.set(false);
                self.status.set(Status::Changing(current));
                self.pending
                    .with(|pending| *pending.borrow_mut() = Some((reply, true)));
            }
            Err(_) => self.failed.set(true),
        }
    }

    pub(super) fn row(
        self,
        state: &ViewState,
        copy: Locale,
        blocked: impl Fn() -> bool + Copy + 'static,
    ) -> impl IntoElement {
        let service = local_service(state);
        let display_service = service.clone();
        let display = computed(move || {
            if display_service.is_none() {
                Status::Unavailable
            } else if self.service.get() == display_service {
                self.status.get()
            } else {
                Status::Reading
            }
        });
        let state = state.clone();
        let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
        view()
            .flex_col()
            .gap(px(space::XS))
            .child(
                nsh_base::switch()
                    .checked(move || display.get().enabled())
                    .disabled(move || blocked() || !matches!(display.get(), Status::Ready(_)))
                    .accessibility_label(move || {
                        Some(tr(MessageId::NavigatorHostSecureListener).into())
                    })
                    .flex_row_reverse()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(px(space::MD))
                    .py(px(space::XS))
                    .disabled_style(|s| {
                        s.opacity(octarium_ui_theme::design::state::DISABLED_OPACITY)
                    })
                    .track_class("w-9 h-5 rounded-full p-0.5")
                    .track_style(move |s| {
                        s.bg(style::color(if display.get().enabled() {
                            ColorRole::Accent
                        } else {
                            ColorRole::Border
                        }))
                    })
                    .thumb_class("w-4 h-4 rounded-full checked:translate-x-4")
                    .thumb_style(|s| s.bg(style::color(ColorRole::Pane)))
                    .on_change(move |enabled: &bool| {
                        if !blocked() {
                            self.change(&state, service.as_ref(), *enabled);
                        }
                    })
                    .child(
                        text(move || tr(MessageId::NavigatorHostSecureListener))
                            .modern_type(typography::SETTINGS_TITLE),
                    ),
            )
            .child(
                text(move || tr(MessageId::NavigatorHostSecureListenerDescription))
                    .modern_secondary(),
            )
            .child(when(
                move || display.get() == Status::Reading,
                move || {
                    text(move || tr(MessageId::NavigatorHostSecureListenerLoading))
                        .modern_secondary()
                },
            ))
            .child(when(
                move || display.get() == Status::Unavailable,
                move || {
                    text(move || tr(MessageId::NavigatorHostSecureListenerUnavailable))
                        .modern_secondary()
                },
            ))
            .child(when(
                move || self.failed.get(),
                move || {
                    dialog::notice(
                        "alert-circle",
                        move || tr(MessageId::NavigatorHostSecureListenerFailed),
                        ColorRole::Danger,
                    )
                },
            ))
    }
}

fn local_service(state: &ViewState) -> Option<ServiceId> {
    if !state.has_host_connection() {
        return None;
    }
    state.model.with_untracked(|model| {
        model
            .daemons
            .iter()
            .find(|row| {
                row.key == LOCAL_DAEMON_ROW
                    && row.connected
                    && matches!(row.endpoint, DaemonEndpointSummary::Unix { .. })
            })?
            .service
            .clone()
    })
}
