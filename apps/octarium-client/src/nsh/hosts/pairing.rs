//! Desktop host pairing view (6-digit code, link copy, approval, revocation)
//! and mobile/client pairing wizard (UDP discovery, code entry, link paste).
use std::{
    cell::{Cell, RefCell},
    sync::mpsc::{self, Receiver},
    time::Duration,
};

use nsh_core::prelude::*;
use octarium_api::ServiceId;
use octarium_i18n::message::{MessageId, UiText, UiValue};
use octarium_ui_kit::{
    badge::{connection_dot, count_badge},
    button::{ButtonSize, ButtonTone, reactive_button, with_availability},
    style::{self, ColorRole, ModernStyled, dimension, motion, shape, space, typography, weight},
    surface::{item_card, progress_bar},
};
use octarium_ui_surface::{
    frame::dialog::{self, Action},
    plugin::{LinkPhase, format_user_error_text},
};
use octarium_ui_workspace::runtime::{
    PairingAckReply, PairingBeginReply, PairingRevokeReply, PairingStatusReply,
};

use super::{
    details::HostTarget,
    manager::{HostManager, take_reply},
};
use octarium_wire::pairing::{
    PairingPayload, WirePairedDevice, WirePairingSession, WirePendingPair,
};

use crate::{
    ipc::{
        CompletedPairing, DiscoveredHost, PairInput, default_device_name, discover_nearby_hosts,
        pair_with_host, parse_host_port_override,
    },
    nsh::{app::Locale, shell::ShellState},
    persistence::preferences::client_directory,
    runtime::WorkspaceHandle,
};

const STATUS_POLL_TICKS: u8 = 5;

pub(super) fn host_pairing_service(state: &ShellState, target: &HostTarget) -> Option<ServiceId> {
    state.link.connection.as_ref()?;
    state.link.model.with_untracked(|model| {
        let row = target.row(&model.daemons)?;
        if !row.connected || !row.endpoint.supports_host_pairing() {
            return None;
        }
        row.service.clone()
    })
}

fn host_pairing_info(state: &ShellState, target: &HostTarget) -> (String, Option<String>) {
    state.link.model.with(|model| {
        let Some(row) = target.row(&model.daemons) else {
            return (String::new(), None);
        };
        let name = row
            .hostname
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| row.label.clone());
        let current_device_id = row.endpoint.paired_device_id().map(str::to_owned);
        (name, current_device_id)
    })
}

fn tr(copy: Locale, id: MessageId) -> String {
    copy.with(|i| i.borrow_mut().tr(id, &[]))
}

fn tr_args(copy: Locale, id: MessageId, args: &[(&'static str, UiValue)]) -> String {
    copy.with(|i| i.borrow_mut().tr(id, args))
}

fn format_code(code: &str) -> String {
    if code.len() == 6 {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_owned()
    }
}

#[derive(Clone, Copy)]
pub(super) struct HostPairing {
    target: Signal<Option<HostTarget>>,
    service: Signal<Option<ServiceId>>,
    pub(super) active: Signal<Option<WirePairingSession>>,
    pub(super) pending: Signal<Option<WirePendingPair>>,
    pub(super) devices: Signal<Vec<WirePairedDevice>>,
    remaining_secs: Signal<u64>,
    total_secs: Signal<u64>,
    pub(super) busy: Signal<bool>,
    pub(super) error: Signal<Option<String>>,
    confirm_self_revoke: Signal<bool>,
    status_ticks: Stored<Cell<u8>>,
    expires_at: Stored<Cell<Option<octarium_ui_core::runtime::clock::ContinuousDeadline>>>,
    prev_foreground: Stored<Cell<bool>>,
    begin_reply: Stored<RefCell<Option<(PairingBeginReply, ServiceId)>>>,
    status_reply: Stored<RefCell<Option<(PairingStatusReply, ServiceId)>>>,
    decide_reply: Stored<RefCell<Option<(PairingAckReply, ServiceId)>>>,
    cancel_reply: Stored<RefCell<Option<(PairingAckReply, ())>>>,
    revoke_reply: Stored<RefCell<Option<(PairingRevokeReply, ServiceId)>>>,
}

impl HostPairing {
    pub(super) fn new() -> Self {
        Self {
            target: signal(None),
            service: signal(None),
            active: signal(None),
            pending: signal(None),
            devices: signal(Vec::new()),
            remaining_secs: signal(0),
            total_secs: signal(180),
            busy: signal(false),
            error: signal(None),
            confirm_self_revoke: signal(false),
            status_ticks: stored(Cell::new(0)),
            expires_at: stored(Cell::new(None)),
            prev_foreground: stored(Cell::new(true)),
            begin_reply: stored(RefCell::new(None)),
            status_reply: stored(RefCell::new(None)),
            decide_reply: stored(RefCell::new(None)),
            cancel_reply: stored(RefCell::new(None)),
            revoke_reply: stored(RefCell::new(None)),
        }
    }

    fn reset_state(self) {
        self.active.set(None);
        self.pending.set(None);
        self.devices.set(Vec::new());
        self.remaining_secs.set(0);
        self.total_secs.set(180);
        self.error.set(None);
        self.busy.set(false);
        self.confirm_self_revoke.set(false);
        self.begin_reply.with(|slot| slot.borrow_mut().take());
        self.status_reply.with(|slot| slot.borrow_mut().take());
        self.decide_reply.with(|slot| slot.borrow_mut().take());
        self.revoke_reply.with(|slot| slot.borrow_mut().take());
        self.status_ticks.with(|c| c.set(0));
        self.expires_at.with(|c| c.set(None));
    }

    pub(super) fn begin(self, state: &ShellState, target: HostTarget) {
        let same_target = self.target.get_untracked().as_ref() == Some(&target);
        if !same_target {
            self.cancel(state);
            self.reset_state();
        }
        let Some(service) = host_pairing_service(state, &target) else {
            self.target.set(Some(target));
            self.service.set(None);
            self.active.set(None);
            self.pending.set(None);
            self.busy.set(false);
            return;
        };
        let Some(handle) = state
            .link
            .connection
            .as_ref()
            .and_then(|conn| conn.feature::<WorkspaceHandle>())
        else {
            return;
        };
        self.target.set(Some(target));
        self.service.set(Some(service.clone()));
        self.error.set(None);
        self.pending.set(None);
        self.confirm_self_revoke.set(false);
        self.busy.set(true);
        match handle.pairing_begin(service.clone()) {
            Ok(reply) => {
                self.begin_reply
                    .with(|slot| *slot.borrow_mut() = Some((reply, service)));
            }
            Err(error) => {
                self.busy.set(false);
                self.error.set(Some(error));
            }
        }
    }

    pub(super) fn refresh_status(self, state: &ShellState, target: &HostTarget) {
        let same_target = self.target.get_untracked().as_ref() == Some(target);
        if !same_target {
            self.reset_state();
            self.target.set(Some(target.clone()));
        } else if self.status_reply.with(|slot| slot.borrow().is_some()) {
            return;
        }
        let Some(service) = host_pairing_service(state, target) else {
            self.service.set(None);
            return;
        };
        let Some(handle) = state
            .link
            .connection
            .as_ref()
            .and_then(|conn| conn.feature::<WorkspaceHandle>())
        else {
            return;
        };
        self.service.set(Some(service.clone()));
        if let Ok(reply) = handle.pairing_status(service.clone()) {
            self.status_reply
                .with(|slot| *slot.borrow_mut() = Some((reply, service)));
        }
    }

    pub(super) fn cancel(self, state: &ShellState) {
        let had_active = self.active.get_untracked().is_some()
            || self.pending.get_untracked().is_some()
            || self.begin_reply.with(|slot| slot.borrow().is_some());
        self.active.set(None);
        self.pending.set(None);
        self.remaining_secs.set(0);
        self.expires_at.with(|c| c.set(None));
        self.busy.set(false);
        self.confirm_self_revoke.set(false);
        self.begin_reply.with(|slot| slot.borrow_mut().take());
        if !had_active {
            return;
        }
        let Some(service) = self.service.get_untracked().or_else(|| {
            let target = self.target.get_untracked()?;
            host_pairing_service(state, &target)
        }) else {
            return;
        };
        let Some(handle) = state
            .link
            .connection
            .as_ref()
            .and_then(|conn| conn.feature::<WorkspaceHandle>())
        else {
            return;
        };
        if let Ok(reply) = handle.pairing_cancel(service) {
            self.cancel_reply
                .with(|slot| *slot.borrow_mut() = Some((reply, ())));
        }
    }

    fn current_service(self, state: &ShellState) -> Option<ServiceId> {
        let target = self.target.get_untracked();
        if let Some(target) = target.as_ref()
            && let Some(service) = host_pairing_service(state, target)
        {
            return Some(service);
        }
        self.service.get_untracked()
    }

    fn decide(self, state: &ShellState, request_id: String, approve: bool) {
        let Some(service) = self.current_service(state) else {
            return;
        };
        let Some(handle) = state
            .link
            .connection
            .as_ref()
            .and_then(|conn| conn.feature::<WorkspaceHandle>())
        else {
            return;
        };
        self.busy.set(true);
        self.error.set(None);
        match handle.pairing_decide(service.clone(), request_id, approve) {
            Ok(reply) => {
                self.decide_reply
                    .with(|slot| *slot.borrow_mut() = Some((reply, service)));
            }
            Err(error) => {
                self.busy.set(false);
                self.error.set(Some(error));
            }
        }
    }

    fn revoke(self, state: &ShellState, device_id: String) {
        let Some(service) = self.current_service(state) else {
            return;
        };
        let Some(handle) = state
            .link
            .connection
            .as_ref()
            .and_then(|conn| conn.feature::<WorkspaceHandle>())
        else {
            return;
        };
        self.busy.set(true);
        self.error.set(None);
        self.confirm_self_revoke.set(false);
        match handle.pairing_revoke(service.clone(), device_id) {
            Ok(reply) => {
                self.revoke_reply
                    .with(|slot| *slot.borrow_mut() = Some((reply, service)));
            }
            Err(error) => {
                self.busy.set(false);
                self.error.set(Some(error));
            }
        }
    }

    pub(super) fn poll(
        self,
        state: &ShellState,
        copy: Locale,
        visible_target: Option<&HostTarget>,
    ) {
        if let Some(target) = visible_target
            && self.target.get_untracked().as_ref() != Some(target)
        {
            self.reset_state();
            self.target.set(Some(target.clone()));
            self.refresh_status(state, target);
        }
        let current = self.service.get_untracked();
        if let Some((result, reply_service)) = self.begin_reply.with(|slot| take_reply(slot))
            && current.as_ref() == Some(&reply_service)
        {
            self.busy.set(false);
            match result {
                Ok(Ok(session)) => {
                    self.remaining_secs.set(session.expires_in_secs);
                    self.total_secs.set(session.expires_in_secs.max(1));
                    self.expires_at.with(|c| {
                        c.set(Some(
                            octarium_ui_core::runtime::clock::ContinuousDeadline::after(
                                Duration::from_secs(session.expires_in_secs),
                            ),
                        ));
                    });
                    style::animate_disclosure();
                    self.active.set(Some(session));
                    self.pending.set(None);
                    self.error.set(None);
                    if let Some(target) = visible_target {
                        self.refresh_status(state, target);
                    }
                }
                Ok(Err(error)) => self.error.set(Some(error)),
                Err(_) => self
                    .error
                    .set(Some(tr(copy, MessageId::NavigatorPairUnavailable))),
            }
        }
        if let Some((result, reply_service)) = self.status_reply.with(|slot| take_reply(slot))
            && current.as_ref() == Some(&reply_service)
            && let Ok(Ok(status)) = result
        {
            if let Some(session) = &status.active {
                self.remaining_secs.set(session.expires_in_secs);
                if self.total_secs.get_untracked() < session.expires_in_secs {
                    self.total_secs.set(session.expires_in_secs.max(1));
                }
                self.expires_at.with(|c| {
                    c.set(Some(
                        octarium_ui_core::runtime::clock::ContinuousDeadline::after(
                            Duration::from_secs(session.expires_in_secs),
                        ),
                    ));
                });
            } else {
                self.expires_at.with(|c| c.set(None));
            }
            if status.pending.is_some() != self.pending.with_untracked(Option::is_some)
                || status.active.is_some() != self.active.with_untracked(Option::is_some)
            {
                style::animate_disclosure();
            }
            self.active.set(status.active);
            self.pending.set(status.pending);
            self.devices.set(status.devices);
        }
        if let Some((result, reply_service)) = self.decide_reply.with(|slot| take_reply(slot))
            && current.as_ref() == Some(&reply_service)
        {
            self.busy.set(false);
            match result {
                Ok(Ok(_)) => {
                    if let Some(target) = visible_target {
                        self.refresh_status(state, target);
                    }
                }
                Ok(Err(error)) => self.error.set(Some(error)),
                Err(_) => {}
            }
        }
        let _ = self.cancel_reply.with(|slot| take_reply(slot));
        if let Some((result, reply_service)) = self.revoke_reply.with(|slot| take_reply(slot))
            && current.as_ref() == Some(&reply_service)
        {
            self.busy.set(false);
            match result {
                Ok(Ok(res)) => {
                    if res.revoked {
                        state.notifications.try_publish_at(
                            UiText::message(MessageId::NavigatorPairDeviceRevoked),
                            octarium_ui_kit::design::FeedbackLevel::Info,
                        );
                    }
                    if let Some(target) = visible_target {
                        self.refresh_status(state, target);
                    }
                }
                Ok(Err(error)) => self.error.set(Some(error)),
                Err(_) => {}
            }
        }
        let Some(target) = visible_target else {
            self.prev_foreground
                .with(|c| c.set(state.window_foreground.get_untracked()));
            return;
        };
        let fg = state.window_foreground.get_untracked();
        let was_fg = self.prev_foreground.with(|c| c.replace(fg));
        if fg && !was_fg {
            self.refresh_status(state, target);
        }
        let next_tick = self.status_ticks.with(|c| {
            let v = c.get().wrapping_add(1);
            c.set(v);
            v
        });
        if next_tick >= STATUS_POLL_TICKS {
            self.status_ticks.with(|c| c.set(0));
            self.refresh_status(state, target);
        }
        if let Some(deadline) = self.expires_at.with(|c| c.get()) {
            let rem = deadline.remaining().as_secs();
            if self.remaining_secs.get_untracked() != rem {
                self.remaining_secs.set(rem);
            }
        }
    }

    pub(super) fn host_view(
        self,
        state: &ShellState,
        target: HostTarget,
        copy: Locale,
        blocked: impl Fn() -> bool + Copy + 'static,
        on_back: impl Fn() + Clone + 'static,
    ) -> View {
        let has_service = host_pairing_service(state, &target).is_some();
        let (host_label, current_device_id) = host_pairing_info(state, &target);
        let copy_state = state.clone();
        let regen_state = state.clone();
        let header_regen_state = state.clone();
        let decide_state = state.clone();
        let devices_state = state.clone();
        let regen_target = target.clone();
        let header_regen_target = target.clone();
        let mut body = view().flex_col().gap(px(space::MD)).w_full();
        if !host_label.is_empty() {
            body = body.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(space::SM))
                    .px(px(space::MD))
                    .py(px(space::SM))
                    .adaptive_rounded(shape::CONTROL, shape::MOBILE_CARD)
                    .bg(style::surface_tint())
                    .border(px(dimension::BORDER))
                    .border_color(style::surface_border())
                    .child(
                        style::adaptive_icon("server", dimension::ICON, dimension::MOBILE_ICON_MD)
                            .text_color(style::color(ColorRole::Muted))
                            .accessibility_elements_hidden(true),
                    )
                    .child(connection_dot(move || has_service))
                    .child(
                        text(move || {
                            tr_args(
                                copy,
                                MessageId::NavigatorPairHostBanner,
                                &[("host", UiValue::Text(host_label.clone()))],
                            )
                        })
                        .modern_type(typography::PROJECT)
                        .style_when(style::is_touch_layout, |s| {
                            s.modern_type(typography::MOBILE_UI)
                        })
                        .truncate(),
                    ),
            );
        }
        if !has_service {
            return body
                .child(dialog::notice(
                    "alert-circle",
                    move || tr(copy, MessageId::NavigatorPairUnavailable),
                    ColorRole::Muted,
                ))
                .child(
                    dialog::actions().child(with_availability(
                        dialog::action("arrow-left", Action::Neutral)
                            .accessibility_label(move || {
                                Some(tr(copy, MessageId::NavigatorHostBack).into())
                            })
                            .disabled(blocked)
                            .on_press(on_back)
                            .child(text(move || tr(copy, MessageId::NavigatorHostBack))),
                        computed(move || self.busy.get()),
                    )),
                );
        }
        body = body
            .child(when(
                move || self.error.get().is_some(),
                move || {
                    dialog::notice(
                        "alert-circle",
                        move || {
                            let raw = self.error.get().unwrap_or_default();
                            let formatted = format_user_error_text(&raw, LinkPhase::Disconnected);
                            copy.with(|i| i.borrow_mut().render(&formatted))
                        },
                        ColorRole::Danger,
                    )
                },
            ))
            .child(when(
                move || self.active.get().is_none() && self.busy.get(),
                move || {
                    dialog::notice(
                        "loader-circle",
                        move || tr(copy, MessageId::NavigatorPairStarting),
                        ColorRole::Muted,
                    )
                },
            ))
            .child(when(
                move || self.active.get().is_some(),
                move || {
                    let copy_state = copy_state.clone();
                    let regen_state = regen_state.clone();
                    let regen_target = regen_target.clone();
                    view()
                        .flex_col()
                        .gap(px(space::MD))
                        .p(px(space::LG))
                        .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
                        .bg(style::surface_tint())
                        .border(px(dimension::BORDER))
                        .border_color(style::surface_border())
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(space::SM))
                                .child(
                                    text(move || tr(copy, MessageId::NavigatorPairCodeLabel))
                                        .modern_type(typography::SECONDARY)
                                        .style_when(style::is_touch_layout, |s| {
                                            s.modern_type(typography::MOBILE_META)
                                        })
                                        .font_weight(weight::MEDIUM)
                                        .text_color(style::color(ColorRole::Muted)),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .flex_none()
                                        .items_center()
                                        .gap(px(space::XS))
                                        .px(px(space::SM))
                                        .py(px(space::XXS))
                                        .rounded_full()
                                        .bg(style::wash_surface())
                                        .child(
                                            style::icon("clock")
                                                .w(px(dimension::COMPACT_ICON))
                                                .h(px(dimension::COMPACT_ICON))
                                                .text_color(move || {
                                                    style::color(
                                                        if self.remaining_secs.get() <= 30 {
                                                            ColorRole::Warning
                                                        } else {
                                                            ColorRole::Muted
                                                        },
                                                    )
                                                })
                                                .accessibility_elements_hidden(true),
                                        )
                                        .child(
                                            text(move || {
                                                tr_args(
                                                    copy,
                                                    MessageId::NavigatorPairExpiresIn,
                                                    &[(
                                                        "seconds",
                                                        UiValue::Text(
                                                            self.remaining_secs.get().to_string(),
                                                        ),
                                                    )],
                                                )
                                            })
                                            .modern_secondary()
                                            .text_color(move || {
                                                style::color(if self.remaining_secs.get() <= 30 {
                                                    ColorRole::Warning
                                                } else {
                                                    ColorRole::Muted
                                                })
                                            })
                                            .tabular_nums(),
                                        ),
                                ),
                        )
                        .child(
                            view()
                                .w_full()
                                .items_center()
                                .justify_center()
                                .py(px(space::MD))
                                .px(px(space::LG))
                                .modern_inset()
                                .border(px(dimension::BORDER))
                                .border_color(style::line_border())
                                .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
                                .child(
                                    text(move || {
                                        self.active.with(|s| {
                                            s.as_ref()
                                                .map(|s| format_code(&s.code))
                                                .unwrap_or_default()
                                        })
                                    })
                                    .test_id("pair-host-code")
                                    .font_family(typography::KEYBOARD_FAMILY)
                                    .tabular_nums()
                                    .text_size(px(34.0))
                                    .line_height(px(44.0))
                                    .font_weight(weight::STRONG)
                                    .text_color(style::color(ColorRole::Text))
                                    .text_center(),
                                ),
                        )
                        .child(progress_bar(
                            move || {
                                let total = self.total_secs.get().max(1) as f32;
                                (self.remaining_secs.get() as f32 / total).clamp(0.0, 1.0)
                            },
                            move || {
                                style::color(if self.remaining_secs.get() <= 30 {
                                    ColorRole::Warning
                                } else {
                                    ColorRole::Accent
                                })
                                .into()
                            },
                            None,
                        ))
                        .child(
                            text(move || tr(copy, MessageId::NavigatorPairCodeHint))
                                .modern_secondary()
                                .text_center(),
                        )
                        .child(
                            dialog::actions()
                                .justify_center()
                                .child(with_availability(
                                    dialog::text_action(|| Action::Neutral)
                                        .test_id("pair-host-regenerate")
                                        .disabled(blocked)
                                        .on_press(move || {
                                            self.begin(&regen_state, regen_target.clone())
                                        })
                                        .child(
                                            style::adaptive_icon(
                                                "refresh-cw",
                                                dimension::ICON,
                                                dimension::MOBILE_ICON_MD,
                                            )
                                            .style_when(
                                                move || {
                                                    self.busy.get() && style::animations_active()
                                                },
                                                |s| s.animate_spin(),
                                            )
                                            .accessibility_elements_hidden(true),
                                        )
                                        .child(text(move || {
                                            tr(copy, MessageId::NavigatorPairNewCode)
                                        })),
                                    computed(move || self.busy.get()),
                                ))
                                .child(with_availability(
                                    dialog::text_action(move || {
                                        if self.pending.get().is_some() {
                                            Action::Neutral
                                        } else {
                                            Action::Primary
                                        }
                                    })
                                    .test_id("pair-host-copy-link")
                                    .disabled(blocked)
                                    .on_press(move || {
                                        if let Some(uri) = self.active.with_untracked(|s| {
                                            s.as_ref().map(|s| s.pair_uri.clone())
                                        }) {
                                            drop(nsh_core::element::set_clipboard_text(uri));
                                            copy_state.notifications.try_publish_at(
                                                UiText::message(MessageId::NavigatorPairLinkCopied),
                                                octarium_ui_kit::design::FeedbackLevel::Info,
                                            );
                                        }
                                    })
                                    .child(style::icon("copy").accessibility_elements_hidden(true))
                                    .child(text(move || {
                                        tr(copy, MessageId::NavigatorPairCopyLink)
                                    })),
                                    computed(move || self.busy.get()),
                                )),
                        )
                },
            ))
            .child(when(
                move || self.pending.get().is_some(),
                move || {
                    let allow_state = decide_state.clone();
                    let decline_state = decide_state.clone();
                    let pending_enter = motion().entering(
                        MotionSpec::new(
                            KeyframeTiming::new(motion::FAST_MS).easing(Easing::EaseOut),
                        )
                        .values(MotionChannel::Opacity, [0.0, 1.0])
                        .values(MotionChannel::TranslateY, [8.0, 0.0]),
                    );
                    let mut card = item_card().test_id("pair-host-pending");
                    if !reduce_motion() {
                        card = card.bind_motion(&pending_enter);
                    }
                    card.adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
                        .border(px(dimension::BORDER))
                        .border_color(style::tint(ColorRole::Accent, 0.5))
                        .bg(style::tint(ColorRole::Accent, 0.08))
                        .flex_col()
                        .gap(px(space::SM))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(space::SM))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(space::XS))
                                        .min_w(px(0.0))
                                        .flex_1()
                                        .child(
                                            style::icon("circle-check")
                                                .w(px(dimension::ICON))
                                                .h(px(dimension::ICON))
                                                .text_color(style::color(ColorRole::Accent))
                                                .accessibility_elements_hidden(true),
                                        )
                                        .child(
                                            text(move || {
                                                tr(copy, MessageId::NavigatorPairPendingTitle)
                                            })
                                            .modern_type(typography::HEADING)
                                            .truncate(),
                                        ),
                                )
                                .child(
                                    view()
                                        .flex_none()
                                        .px(px(space::SM))
                                        .py(px(space::XXS))
                                        .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
                                        .bg(style::neutral(style::surface::BADGE))
                                        .border(px(dimension::BORDER))
                                        .border_color(style::tint(ColorRole::Accent, 0.45))
                                        .child(
                                            text(move || {
                                                self.pending.with(|p| {
                                                    p.as_ref()
                                                        .map(|p| format_code(&p.verification_code))
                                                        .unwrap_or_default()
                                                })
                                            })
                                            .test_id("pair-host-pending-code")
                                            .font_family(typography::KEYBOARD_FAMILY)
                                            .tabular_nums()
                                            .modern_type(typography::PROJECT)
                                            .font_weight(weight::STRONG)
                                            .text_color(style::color(ColorRole::Text)),
                                        ),
                                ),
                        )
                        .child(
                            text(move || {
                                let device = self.pending.with(|p| {
                                    p.as_ref()
                                        .map(|p| p.device_name.clone())
                                        .unwrap_or_default()
                                });
                                tr_args(
                                    copy,
                                    MessageId::NavigatorPairPendingPrompt,
                                    &[("device", UiValue::Text(device))],
                                )
                            })
                            .modern_type(typography::PROJECT)
                            .font_weight(weight::MEDIUM),
                        )
                        .child(
                            text(move || tr(copy, MessageId::NavigatorPairVerifyCode))
                                .modern_secondary(),
                        )
                        .child(
                            dialog::actions()
                                .child(with_availability(
                                    dialog::action("close", Action::Danger)
                                        .test_id("pair-host-decline")
                                        .disabled(blocked)
                                        .on_press(move || {
                                            if let Some(id) = self.pending.with_untracked(|p| {
                                                p.as_ref().map(|p| p.request_id.clone())
                                            }) {
                                                self.decide(&decline_state, id, false);
                                            }
                                        })
                                        .child(text(move || {
                                            tr(copy, MessageId::NavigatorPairDecline)
                                        })),
                                    computed(move || self.busy.get()),
                                ))
                                .child(with_availability(
                                    dialog::action("check", Action::Primary)
                                        .test_id("pair-host-allow")
                                        .disabled(blocked)
                                        .on_press(move || {
                                            if let Some(id) = self.pending.with_untracked(|p| {
                                                p.as_ref().map(|p| p.request_id.clone())
                                            }) {
                                                self.decide(&allow_state, id, true);
                                            }
                                        })
                                        .child(text(move || {
                                            tr(copy, MessageId::NavigatorPairAllow)
                                        })),
                                    computed(move || self.busy.get()),
                                )),
                        )
                },
            ))
            .child(when(
                move || self.active.get().is_some() || self.pending.get().is_some(),
                style::divider,
            ))
            .child(self.paired_devices_section(
                &devices_state,
                current_device_id,
                copy,
                blocked,
                Some(std::rc::Rc::new(move || {
                    self.begin(&header_regen_state, header_regen_target.clone());
                })),
            ))
            .child(style::divider())
            .child(
                dialog::actions().justify_start().child(with_availability(
                    dialog::action("arrow-left", Action::Neutral)
                        .accessibility_label(move || {
                            Some(tr(copy, MessageId::NavigatorHostBack).into())
                        })
                        .disabled(blocked)
                        .on_press(on_back)
                        .child(text(move || tr(copy, MessageId::NavigatorHostBack))),
                    computed(move || self.busy.get()),
                )),
            );
        body
    }

    pub(super) fn paired_devices_section(
        self,
        state: &ShellState,
        current_device_id: Option<String>,
        copy: Locale,
        blocked: impl Fn() -> bool + Copy + 'static,
        on_new_code: Option<std::rc::Rc<dyn Fn()>>,
    ) -> View {
        let state = state.clone();
        let has_new_code = on_new_code.is_some();
        view()
            .flex_col()
            .gap(px(space::SM))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(space::SM))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::SM))
                            .child(
                                text(move || tr(copy, MessageId::NavigatorPairDevicesTitle))
                                    .modern_type(typography::HEADING)
                                    .style_when(style::is_touch_layout, |s| {
                                        s.modern_type(typography::MOBILE_UI)
                                            .font_weight(weight::STRONG)
                                    }),
                            )
                            .child(when(
                                move || !self.devices.with(Vec::is_empty),
                                move || {
                                    count_badge(move || {
                                        self.devices.with(|d| d.len().to_string())
                                    })
                                },
                            )),
                    )
                    .child(when(
                        move || has_new_code && self.active.get().is_none() && !self.busy.get(),
                        {
                            let on_new_code = on_new_code.clone();
                            move || {
                                let cb = on_new_code.clone();
                                with_availability(
                                    dialog::action("refresh-cw", Action::Primary)
                                        .test_id("pair-host-regenerate")
                                        .disabled(blocked)
                                        .on_press(move || {
                                            if let Some(f) = &cb {
                                                f();
                                            }
                                        })
                                        .child(text(move || {
                                            tr(copy, MessageId::NavigatorPairNewCode)
                                        })),
                                    computed(move || self.busy.get()),
                                )
                            }
                        },
                    )),
            )
            .child(dynamic(move || {
                let devices = self.devices.get();
                if devices.is_empty() {
                    return text(move || tr(copy, MessageId::NavigatorPairDevicesEmpty))
                        .modern_secondary()
                        .into_element();
                }
                let state = state.clone();
                view()
                    .flex_col()
                    .gap(px(space::XS))
                    .children(
                        devices
                            .into_iter()
                            .map(|device| {
                                let state = state.clone();
                                let device_id = device.device_id.clone();
                                let online = device.connected;
                                let is_this_device =
                                    current_device_id.as_deref() == Some(device.device_id.as_str());
                                item_card()
                                    .test_id("pair-device-row")
                                    .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
                                    .border(px(dimension::BORDER))
                                    .border_color(style::surface_border())
                                    .bg(style::surface_tint())
                                    .px(px(space::MD))
                                    .py(px(space::SM + 2.0))
                                    .style_when(style::is_touch_layout, |s| {
                                        s.px(px(space::MOBILE_ROW_INSET_X))
                                            .py(px(space::MOBILE_ROW_INSET_Y))
                                    })
                                    .flex_row()
                                    .items_center()
                                    .gap(px(space::SM))
                                    .child(
                                        view()
                                            .flex_none()
                                            .size(px(dimension::CONTROL_HEIGHT))
                                            .items_center()
                                            .justify_center()
                                            .adaptive_rounded(
                                                shape::CONTROL,
                                                shape::MOBILE_CONTROL,
                                            )
                                            .bg(style::wash_surface())
                                            .child(
                                                style::adaptive_icon(
                                                    "server",
                                                    dimension::ICON,
                                                    dimension::MOBILE_ICON_MD,
                                                )
                                                .text_color(style::color(if online {
                                                    ColorRole::Accent
                                                } else {
                                                    ColorRole::Muted
                                                }))
                                                .accessibility_elements_hidden(true),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_col()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .gap(px(space::XXS))
                                            .child(
                                                text(device.device_name)
                                                    .modern_type(typography::PROJECT)
                                                    .style_when(style::is_touch_layout, |s| {
                                                        s.modern_type(typography::MOBILE_UI)
                                                    })
                                                    .font_weight(weight::MEDIUM)
                                                    .truncate(),
                                            )
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(dimension::DETAIL_GAP))
                                                    .child(connection_dot(move || online))
                                                    .child(
                                                        text(move || {
                                                            let status = tr(
                                                                copy,
                                                                if online {
                                                                    MessageId::NavigatorHostOnline
                                                                } else {
                                                                    MessageId::NavigatorHostOffline
                                                                },
                                                            );
                                                            if is_this_device {
                                                                format!(
                                                                    "{status} · {}",
                                                                    tr(
                                                                        copy,
                                                                        MessageId::NavigatorPairThisDevice
                                                                    )
                                                                )
                                                            } else {
                                                                status
                                                            }
                                                        })
                                                        .modern_secondary()
                                                        .truncate(),
                                                    ),
                                            ),
                                    )
                                    .child(with_availability(
                                        dialog::action("close", Action::Danger)
                                            .test_id("pair-device-revoke")
                                            .disabled(blocked)
                                            .on_press(move || {
                                                if is_this_device
                                                    && !self.confirm_self_revoke.get_untracked()
                                                {
                                                    self.confirm_self_revoke.set(true);
                                                } else {
                                                    self.revoke(&state, device_id.clone());
                                                }
                                            })
                                            .child(text(move || {
                                                if is_this_device && self.confirm_self_revoke.get()
                                                {
                                                    tr(
                                                        copy,
                                                        MessageId::NavigatorPairConfirmRevokeSelf,
                                                    )
                                                } else {
                                                    tr(copy, MessageId::NavigatorPairRevoke)
                                                }
                                            })),
                                        computed(move || self.busy.get()),
                                    ))
                            })
                            .collect::<Vec<_>>(),
                    )
                    .into_element()
            }))
    }
}

#[derive(Clone, Copy)]
pub(super) struct ClientPairing {
    hosts: Signal<Vec<DiscoveredHost>>,
    discovering: Signal<bool>,
    selected_pin: Signal<Option<String>>,
    code: Signal<String>,
    device_name: Signal<String>,
    link: Signal<String>,
    remote_address: Signal<String>,
    waiting_host: Signal<Option<String>>,
    error: Signal<Option<String>>,
    discover_rx: Stored<RefCell<Option<Receiver<Vec<DiscoveredHost>>>>>,
    pair_rx: Stored<RefCell<Option<(String, Receiver<Result<CompletedPairing, String>>)>>>,
    connect_rx: Stored<RefCell<Option<(String, Receiver<Result<(), String>>)>>>,
}

impl ClientPairing {
    pub(super) fn new() -> Self {
        Self {
            hosts: signal(Vec::new()),
            discovering: signal(false),
            selected_pin: signal(None),
            code: signal(String::new()),
            device_name: signal(default_device_name()),
            link: signal(String::new()),
            remote_address: signal(String::new()),
            waiting_host: signal(None),
            error: signal(None),
            discover_rx: stored(RefCell::new(None)),
            pair_rx: stored(RefCell::new(None)),
            connect_rx: stored(RefCell::new(None)),
        }
    }

    pub(super) fn reset_and_discover(self) {
        self.error.set(None);
        self.waiting_host.set(None);
        self.code.set(String::new());
        self.link.set(String::new());
        self.remote_address.set(String::new());
        self.selected_pin.set(None);
        if self.device_name.with_untracked(|s| s.trim().is_empty()) {
            self.device_name.set(default_device_name());
        }
        self.pair_rx.with(|slot| slot.borrow_mut().take());
        self.connect_rx.with(|slot| slot.borrow_mut().take());
        self.start_discovery();
    }

    fn start_discovery(self) {
        if self.discovering.get_untracked() {
            return;
        }
        self.discovering.set(true);
        let (tx, rx) = mpsc::sync_channel(1);
        self.discover_rx.with(|slot| *slot.borrow_mut() = Some(rx));
        std::thread::spawn(move || {
            let found = discover_nearby_hosts(Duration::from_millis(1200));
            let _ = tx.send(found);
        });
    }

    fn begin_pair(self, input: PairInput, label: String) {
        self.error.set(None);
        style::animate_disclosure();
        self.waiting_host.set(Some(label.clone()));
        let dir = client_directory();
        let (tx, rx) = mpsc::sync_channel(1);
        self.pair_rx
            .with(|slot| *slot.borrow_mut() = Some((label, rx)));
        std::thread::spawn(move || {
            let result = pair_with_host(input, &dir);
            let _ = tx.send(result);
        });
    }

    fn submit_code(self, copy: Locale) {
        if self.waiting_host.get_untracked().is_some() {
            return;
        }
        let hosts = self.hosts.get_untracked();
        let selected = self
            .selected_pin
            .get_untracked()
            .and_then(|pin| hosts.iter().find(|h| h.pin == pin).cloned())
            .or_else(|| (hosts.len() == 1).then(|| hosts[0].clone()));
        let Some(host) = selected else {
            self.error
                .set(Some(tr(copy, MessageId::NavigatorPairNoNearbyHosts)));
            return;
        };
        let digits: String = self
            .code
            .get_untracked()
            .chars()
            .filter(char::is_ascii_digit)
            .collect();
        if digits.len() != 6 {
            self.error
                .set(Some(tr(copy, MessageId::NavigatorPairInvalidCode)));
            return;
        }
        let name = self.device_name.get_untracked();
        let label = host.host_name.clone();
        self.begin_pair(
            PairInput {
                endpoints: host.endpoints,
                port: host.port,
                pin: host.pin,
                code: Some(digits),
                token: None,
                device_name: if name.trim().is_empty() {
                    default_device_name()
                } else {
                    name.trim().to_owned()
                },
            },
            label,
        );
    }

    fn submit_link(self, copy: Locale) {
        if self.waiting_host.get_untracked().is_some() {
            return;
        }
        let raw = self.link.get_untracked();
        let Ok(payload) = PairingPayload::decode_uri(raw.trim()) else {
            self.error
                .set(Some(tr(copy, MessageId::NavigatorPairInvalidLink)));
            return;
        };
        let raw_addr = self.remote_address.get_untracked();
        let (endpoints, port) = if raw_addr.trim().is_empty() {
            (payload.endpoints, payload.port)
        } else {
            let Ok((host, port)) = parse_host_port_override(&raw_addr, payload.port) else {
                self.error
                    .set(Some(tr(copy, MessageId::NavigatorPairInvalidRemoteAddress)));
                return;
            };
            if port == payload.port {
                let mut merged = vec![host];
                for ep in payload.endpoints {
                    let trimmed = ep.trim();
                    if !trimmed.is_empty() && !merged.iter().any(|existing| existing == trimmed) {
                        merged.push(trimmed.to_owned());
                    }
                }
                (merged, port)
            } else {
                (vec![host], port)
            }
        };
        let name = self.device_name.get_untracked();
        let label = payload.name.clone();
        self.begin_pair(
            PairInput {
                endpoints,
                port,
                pin: payload.pin,
                code: Some(payload.code),
                token: Some(payload.token),
                device_name: if name.trim().is_empty() {
                    default_device_name()
                } else {
                    name.trim().to_owned()
                },
            },
            label,
        );
    }

    pub(super) fn poll(self, state: &ShellState, manager: HostManager, copy: Locale) {
        let discovered = self.discover_rx.with(|slot| {
            let mut slot = slot.borrow_mut();
            match slot.as_ref()?.try_recv() {
                Ok(hosts) => {
                    slot.take();
                    Some(Some(hosts))
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    slot.take();
                    Some(None)
                }
                Err(mpsc::TryRecvError::Empty) => None,
            }
        });
        if let Some(result) = discovered {
            self.discovering.set(false);
            if let Some(found) = result {
                style::animate_disclosure();
                if found.len() == 1 && self.selected_pin.get_untracked().is_none() {
                    self.selected_pin.set(Some(found[0].pin.clone()));
                } else if let Some(sel) = self.selected_pin.get_untracked()
                    && !found.iter().any(|h| h.pin == sel)
                {
                    self.selected_pin.set(found.first().map(|h| h.pin.clone()));
                }
                self.hosts.set(found);
            }
        }
        let paired = self.pair_rx.with(|slot| {
            let mut slot = slot.borrow_mut();
            match slot.as_ref()?.1.try_recv() {
                Ok(res) => slot.take().map(|(label, _)| (label, Ok(res))),
                Err(mpsc::TryRecvError::Disconnected) => {
                    slot.take().map(|(label, _)| (label, Err(())))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            }
        });
        if let Some((label, outcome)) = paired {
            match outcome {
                Ok(Ok(completed)) => {
                    let Some(connection) = &state.link.connection else {
                        self.waiting_host.set(None);
                        self.error.set(Some("Client connection unavailable".into()));
                        return;
                    };
                    match connection
                        .add_paired_and_connect(completed.draft, completed.expected_backend)
                    {
                        Ok(reply) => {
                            let host_label = if completed.host_name.trim().is_empty() {
                                label
                            } else {
                                completed.host_name
                            };
                            self.connect_rx
                                .with(|slot| *slot.borrow_mut() = Some((host_label, reply)));
                        }
                        Err(error) => {
                            self.waiting_host.set(None);
                            self.error.set(Some(error));
                        }
                    }
                }
                Ok(Err(error)) => {
                    self.waiting_host.set(None);
                    self.error.set(Some(error));
                }
                Err(()) => {
                    self.waiting_host.set(None);
                    self.error
                        .set(Some("Pairing task exited unexpectedly".into()));
                }
            }
        }
        let connected = self.connect_rx.with(|slot| {
            let mut slot = slot.borrow_mut();
            match slot.as_ref()?.1.try_recv() {
                Ok(res) => slot.take().map(|(label, _)| (label, Ok(res))),
                Err(mpsc::TryRecvError::Disconnected) => {
                    slot.take().map(|(label, _)| (label, Err(())))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            }
        });
        if let Some((label, outcome)) = connected {
            self.waiting_host.set(None);
            match outcome {
                Ok(Ok(())) => {
                    state.notifications.try_publish_at(
                        UiText::message(MessageId::NavigatorPairSucceeded)
                            .with_arg("host", UiValue::Text(label)),
                        octarium_ui_kit::design::FeedbackLevel::Info,
                    );
                    manager.close();
                }
                Ok(Err(error)) => {
                    self.error.set(Some(error));
                }
                Err(()) => {
                    let msg = tr(copy, MessageId::NavigatorHostProfilesUnavailable);
                    self.error.set(Some(msg));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn client_view(
        self,
        copy: Locale,
        name_composing: Signal<bool>,
        input_composing: Signal<bool>,
        blocked: impl Fn() -> bool + Copy + 'static,
        on_back: impl Fn() + Clone + 'static,
    ) -> View {
        let waiting = move || self.waiting_host.get().is_some();
        let disabled = move || blocked() || waiting();
        let busy = computed(waiting);
        view()
            .flex_col()
            .gap(px(space::MD))
            .w_full()
            .child(when(
                move || self.error.get().is_some(),
                move || {
                    dialog::notice(
                        "alert-circle",
                        move || {
                            let raw = self.error.get().unwrap_or_default();
                            let formatted = format_user_error_text(&raw, LinkPhase::Disconnected);
                            copy.with(|i| i.borrow_mut().render(&formatted))
                        },
                        ColorRole::Danger,
                    )
                },
            ))
            .child(when(waiting, move || {
                dialog::notice(
                    "loader-circle",
                    move || {
                        let host = self.waiting_host.get().unwrap_or_default();
                        tr_args(
                            copy,
                            MessageId::NavigatorPairWaitingApproval,
                            &[("host", UiValue::Text(host))],
                        )
                    },
                    ColorRole::Accent,
                )
            }))
            .child(
                item_card()
                    .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
                    .border(px(dimension::BORDER))
                    .border_color(style::surface_border())
                    .bg(style::surface_tint())
                    .gap(px(space::MD))
                    .style_when(style::is_touch_layout, |s| {
                        s.gap(px(space::MOBILE_SECTION_GAP))
                    })
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(space::SM))
                            .child(
                                text(move || tr(copy, MessageId::NavigatorPairNearbyHosts))
                                    .modern_type(typography::HEADING)
                                    .style_when(style::is_touch_layout, |s| {
                                        s.modern_type(typography::MOBILE_UI)
                                            .font_weight(weight::STRONG)
                                    }),
                            )
                            .child(with_availability(
                                dialog::text_action(|| Action::Neutral)
                                    .test_id("pair-refresh-nearby")
                                    .disabled(move || disabled() || self.discovering.get())
                                    .on_press(move || self.start_discovery())
                                    .child(
                                        style::adaptive_icon(
                                            "refresh-cw",
                                            dimension::ICON,
                                            dimension::MOBILE_ICON_MD,
                                        )
                                        .style_when(
                                            move || {
                                                self.discovering.get()
                                                    && style::animations_active()
                                            },
                                            |s| s.animate_spin(),
                                        )
                                        .accessibility_elements_hidden(true),
                                    )
                                    .child(text(move || tr(copy, MessageId::NavigatorPairRefresh))),
                                computed(move || waiting() || self.discovering.get()),
                            )),
                    )
                    .child(when(
                        move || self.discovering.get() && self.hosts.with(Vec::is_empty),
                        move || {
                            dialog::notice(
                                "loader-circle",
                                move || tr(copy, MessageId::NavigatorPairSearching),
                                ColorRole::Muted,
                            )
                        },
                    ))
                    .child(dynamic(move || {
                        let hosts = self.hosts.get();
                        if hosts.is_empty() && !self.discovering.get() {
                            return text(move || tr(copy, MessageId::NavigatorPairNoNearbyHosts))
                                .modern_secondary()
                                .into_element();
                        }
                        view()
                            .flex_col()
                            .gap(px(space::XS))
                            .children(
                                hosts
                                    .into_iter()
                                    .map(|host| {
                                        let pin = host.pin.clone();
                                        let sel_pin = host.pin.clone();
                                        let selected = computed(move || {
                                            self.selected_pin.get().as_deref()
                                                == Some(sel_pin.as_str())
                                        });
                                        let endpoint = host
                                            .endpoints
                                            .first()
                                            .map(|e| format!("{e}:{}", host.port))
                                            .unwrap_or_default();
                                        let label_name = host.host_name.clone();
                                        let label_endpoint = endpoint.clone();
                                        reactive_button(
                                            move || {
                                                if selected.get() {
                                                    ButtonTone::AccentSoft
                                                } else {
                                                    ButtonTone::Surface
                                                }
                                            },
                                            ButtonSize::Default,
                                        )
                                        .test_id("pair-nearby-host")
                                        .accessibility_label(move || {
                                            Some(format!("{label_name} {label_endpoint}").into())
                                        })
                                        .w_full()
                                        .h(px(dimension::MOBILE_TOUCH + space::MD))
                                        .px(px(space::MD))
                                        .py(px(space::SM))
                                        .gap(px(space::SM))
                                        .justify_start()
                                        .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
                                        .disabled(disabled)
                                        .disabled_style(|s| s.opacity(1.0))
                                        .on_press(move || {
                                            if !waiting() {
                                                style::animate_disclosure();
                                                self.selected_pin.set(Some(pin.clone()));
                                            }
                                        })
                                        .child(
                                            view()
                                                .flex_none()
                                                .size(px(dimension::CONTROL_HEIGHT))
                                                .items_center()
                                                .justify_center()
                                                .adaptive_rounded(
                                                    shape::CONTROL,
                                                    shape::MOBILE_CONTROL,
                                                )
                                                .bg(style::wash_surface())
                                                .child(
                                                    style::adaptive_icon(
                                                        "server",
                                                        dimension::ICON,
                                                        dimension::MOBILE_ICON_MD,
                                                    )
                                                    .text_color(style::color(ColorRole::Accent))
                                                    .accessibility_elements_hidden(true),
                                                ),
                                        )
                                        .child(
                                            view()
                                                .flex_col()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .gap(px(space::XXS))
                                                .items_start()
                                                .child(
                                                    text(host.host_name)
                                                        .modern_type(typography::PROJECT)
                                                        .style_when(style::is_touch_layout, |s| {
                                                            s.modern_type(typography::MOBILE_UI)
                                                        })
                                                        .font_weight(weight::STRONG)
                                                        .truncate(),
                                                )
                                                .child(
                                                    text(endpoint)
                                                        .modern_secondary()
                                                        .font_family(typography::KEYBOARD_FAMILY)
                                                        .tabular_nums()
                                                        .truncate(),
                                                ),
                                        )
                                        .child(when(
                                            move || selected.get(),
                                            move || {
                                                style::adaptive_icon(
                                                    "check",
                                                    dimension::ICON,
                                                    dimension::MOBILE_ICON_MD,
                                                )
                                                .flex_none()
                                                .text_color(style::color(ColorRole::Accent))
                                                .accessibility_elements_hidden(true)
                                            },
                                        ))
                                    })
                                    .collect::<Vec<_>>(),
                            )
                            .into_element()
                    }))
                    .child(when(
                        move || self.selected_pin.get().is_some(),
                        move || {
                            let code_enter = motion().entering(
                                MotionSpec::new(
                                    KeyframeTiming::new(motion::FAST_MS).easing(Easing::EaseOut),
                                )
                                .values(MotionChannel::Opacity, [0.0, 1.0])
                                .values(MotionChannel::TranslateY, [8.0, 0.0]),
                            );
                            let mut panel = view()
                                .flex_col()
                                .gap(px(space::XS))
                                .pt(px(space::SM))
                                .border_t(px(dimension::BORDER))
                                .border_color(style::line_border());
                            if !reduce_motion() {
                                panel = panel.bind_motion(&code_enter);
                            }
                            panel
                                .child(
                                    text(move || tr(copy, MessageId::NavigatorPairCodeLabel))
                                        .modern_secondary(),
                                )
                                .child(
                                    dialog::field()
                                        .test_id("pair-code-input")
                                        .font_family(typography::KEYBOARD_FAMILY)
                                        .tabular_nums()
                                        .placeholder(move || {
                                            tr(copy, MessageId::NavigatorPairCodePlaceholder)
                                        })
                                        .label(move || tr(copy, MessageId::NavigatorPairCodeLabel))
                                        .value(move || self.code.get())
                                        .disabled(disabled)
                                        .disabled_style(|s| s.opacity(1.0))
                                        .on_composition_change(move |e: &Composition| {
                                            input_composing.set(e.composing)
                                        })
                                        .on_blur(move || input_composing.set(false))
                                        .on_submit(move |_: &str| {
                                            if !input_composing.get_untracked() {
                                                self.submit_code(copy);
                                            }
                                        })
                                        .on_change(move |s: &str| self.code.set(s.to_owned())),
                                )
                                .child(
                                    dialog::actions().child(with_availability(
                                        dialog::action("link", Action::Primary)
                                            .test_id("pair-submit-code")
                                            .disabled(disabled)
                                            .on_press(move || self.submit_code(copy))
                                            .child(text(move || {
                                                tr(copy, MessageId::NavigatorPairSubmit)
                                            })),
                                        busy,
                                    )),
                                )
                        },
                    )),
            )
            .child(
                view()
                    .flex_col()
                    .gap(px(space::XS))
                    .child(
                        text(move || tr(copy, MessageId::NavigatorPairDeviceName))
                            .modern_secondary(),
                    )
                    .child(
                        dialog::field()
                            .label(move || tr(copy, MessageId::NavigatorPairDeviceName))
                            .value(move || self.device_name.get())
                            .disabled(disabled)
                            .disabled_style(|s| s.opacity(1.0))
                            .on_composition_change(move |e: &Composition| {
                                name_composing.set(e.composing)
                            })
                            .on_blur(move || name_composing.set(false))
                            .on_change(move |s: &str| self.device_name.set(s.to_owned())),
                    ),
            )
            .child(
                item_card()
                    .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
                    .border(px(dimension::BORDER))
                    .border_color(style::surface_border())
                    .bg(style::surface_tint())
                    .gap(px(space::SM))
                    .style_when(style::is_touch_layout, |s| {
                        s.gap(px(space::MOBILE_SECTION_GAP))
                    })
                    .child(
                        text(move || tr(copy, MessageId::NavigatorPairLinkHeading))
                            .modern_type(typography::HEADING)
                            .style_when(style::is_touch_layout, |s| {
                                s.modern_type(typography::MOBILE_UI)
                                    .font_weight(weight::STRONG)
                            }),
                    )
                    .child(
                        dialog::field()
                            .test_id("pair-link-input")
                            .placeholder(move || tr(copy, MessageId::NavigatorPairLinkPlaceholder))
                            .label(move || tr(copy, MessageId::NavigatorPairLinkHeading))
                            .value(move || self.link.get())
                            .disabled(disabled)
                            .disabled_style(|s| s.opacity(1.0))
                            .on_composition_change(move |e: &Composition| {
                                input_composing.set(e.composing)
                            })
                            .on_blur(move || input_composing.set(false))
                            .on_submit(move |_: &str| {
                                if !input_composing.get_untracked() {
                                    self.submit_link(copy);
                                }
                            })
                            .on_change(move |s: &str| self.link.set(s.to_owned())),
                    )
                    .child(
                        view()
                            .flex_col()
                            .gap(px(space::XS))
                            .child(
                                text(move || tr(copy, MessageId::NavigatorPairRemoteAddress))
                                    .modern_secondary(),
                            )
                            .child(
                                dialog::field()
                                    .test_id("pair-remote-address-input")
                                    .placeholder(move || {
                                        tr(copy, MessageId::NavigatorPairRemoteAddressPlaceholder)
                                    })
                                    .label(move || tr(copy, MessageId::NavigatorPairRemoteAddress))
                                    .value(move || self.remote_address.get())
                                    .disabled(disabled)
                                    .disabled_style(|s| s.opacity(1.0))
                                    .on_composition_change(move |e: &Composition| {
                                        input_composing.set(e.composing)
                                    })
                                    .on_blur(move || input_composing.set(false))
                                    .on_submit(move |_: &str| {
                                        if !input_composing.get_untracked() {
                                            self.submit_link(copy);
                                        }
                                    })
                                    .on_change(move |s: &str| {
                                        self.remote_address.set(s.to_owned())
                                    }),
                            ),
                    ),
            )
            .child(style::divider())
            .child(
                dialog::actions()
                    .justify_between()
                    .child(with_availability(
                        dialog::action("arrow-left", Action::Neutral)
                            .accessibility_label(move || {
                                Some(tr(copy, MessageId::NavigatorHostBack).into())
                            })
                            .disabled(blocked)
                            .on_press(on_back)
                            .child(text(move || tr(copy, MessageId::NavigatorHostBack))),
                        busy,
                    ))
                    .child(with_availability(
                        dialog::text_action(move || {
                            if self.selected_pin.get().is_none() {
                                Action::Primary
                            } else {
                                Action::Neutral
                            }
                        })
                        .test_id("pair-submit-link")
                        .disabled(disabled)
                        .on_press(move || self.submit_link(copy))
                        .child(style::icon("link").accessibility_elements_hidden(true))
                        .child(text(move || {
                            tr(copy, MessageId::NavigatorPairConnectWithLink)
                        })),
                        busy,
                    )),
            )
    }
}
