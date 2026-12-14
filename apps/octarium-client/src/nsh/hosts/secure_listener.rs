//! The local listener has one user setting; its address and credentials are not form fields.
use std::cell::RefCell;

use nsh_core::prelude::*;
use octarium_api::ServiceId;
use octarium_i18n::message::MessageId;
use octarium_ui_component::control::switch;
use octarium_ui_surface::frame::dialog;
use octarium_ui_theme::style::{self, ColorRole, ModernStyled, space, typography};
use octarium_ui_workspace::{
    runtime::LocalTlsReply,
    snapshot::{DaemonEndpointSummary, LOCAL_DAEMON_ROW},
};

use super::manager::take_reply;
use crate::{
    nsh::{app::Locale, shell::ShellState as Workspace},
    runtime::WorkspaceHandle,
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

    pub(super) fn poll(self, state: &Workspace, visible: bool) {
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

    fn read(self, state: &Workspace, service: Option<ServiceId>) {
        let reply = service.and_then(|service| {
            state
                .link
                .connection
                .as_ref()?
                .feature::<WorkspaceHandle>()?
                .local_tls(service, None)
                .ok()
        });
        self.status.set(if reply.is_some() {
            Status::Reading
        } else {
            Status::Unavailable
        });
        self.pending
            .with(|pending| *pending.borrow_mut() = reply.map(|reply| (reply, false)));
    }

    fn change(self, state: &Workspace, rendered: Option<&ServiceId>, enabled: bool) {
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
        let Some(handle) = state
            .link
            .connection
            .as_ref()
            .and_then(|conn| conn.feature::<WorkspaceHandle>())
        else {
            return;
        };
        match handle.local_tls(service, Some(enabled)) {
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
        state: &Workspace,
        busy: Signal<bool>,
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
                switch(
                    move || display.get().enabled(),
                    move || blocked() || !matches!(display.get(), Status::Ready(_)),
                    move || tr(MessageId::NavigatorHostSecureListener),
                    move |enabled| {
                        if !blocked() {
                            self.change(&state, service.as_ref(), enabled);
                        }
                    },
                )
                .disabled_style(move |s| {
                    s.opacity(move || {
                        style::availability_opacity(
                            busy.get() || !matches!(display.get(), Status::Ready(_)),
                            1.0,
                        )
                    })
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

fn local_service(state: &Workspace) -> Option<ServiceId> {
    state.link.connection.as_ref()?;
    state.link.model.with_untracked(|model| {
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
