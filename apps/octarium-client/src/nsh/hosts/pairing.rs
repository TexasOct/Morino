//! Desktop host pairing view (3+3 code tiles, link copy, approval)
//! and mobile/client two-step pairing wizard (host discovery -> 3+3 OTP entry, or link paste).
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc::{self, Receiver},
    time::Duration,
};

use nsh_core::{element::input, prelude::*};
use octarium_api::ServiceId;
use octarium_i18n::message::{MessageId, UiText, UiValue};
use octarium_ui_core::runtime::clock::ContinuousDeadline;
use octarium_ui_kit::{
    badge::connection_dot,
    button::with_availability,
    control::{SegmentedOption, segmented_toggle},
    design::FeedbackLevel,
    style::{
        self, ColorRole, ModernStyled, dimension, motion, shape, space, surface::BADGE, typography,
        weight,
    },
    surface::{item_card, progress_bar},
};
use octarium_ui_surface::{
    frame::dialog::{self, Action},
    plugin::{LinkPhase, format_user_error_text},
};
use octarium_ui_workspace::runtime::{
    PairingAckReply, PairingBeginReply, PairingRevokeReply, PairingStatusReply,
};
use octarium_wire::pairing::{
    PairingPayload, WirePairedDevice, WirePairingSession, WirePendingPair,
};

use super::{
    details::HostTarget,
    manager::{HostManager, take_reply},
    style as host_style,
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ClientStep {
    Select,
    Code,
}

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

fn host_pairing_label(state: &ShellState, target: &HostTarget) -> String {
    state.link.model.with(|model| {
        let Some(row) = target.row(&model.daemons) else {
            return String::new();
        };
        row.hostname
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| row.label.clone())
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

fn code_digit_tile(digit: impl Fn() -> String + 'static) -> View {
    view()
        .flex_none()
        .w(px(host_style::PAIR_CODE_DIGIT_WIDTH))
        .h(px(host_style::PAIR_CODE_DIGIT_HEIGHT))
        .adaptive_rounded(shape::CONTROL, shape::CONTROL)
        .bg(style::color(ColorRole::SelectedRow))
        .shadow(style::selected_row_shadows())
        .style_when(dark, |s| s.shadow(style::selected_row_shadows_for(true)))
        .items_center()
        .justify_center()
        .child(
            text(digit)
                .font_family(typography::KEYBOARD_FAMILY)
                .tabular_nums()
                .text_size(px(host_style::PAIR_CODE_FONT_SIZE))
                .line_height(px(host_style::PAIR_CODE_LINE_HEIGHT))
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Text)),
        )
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
    expires_at: Stored<Cell<Option<ContinuousDeadline>>>,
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
                        c.set(Some(ContinuousDeadline::after(Duration::from_secs(
                            session.expires_in_secs,
                        ))));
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
                    c.set(Some(ContinuousDeadline::after(Duration::from_secs(
                        session.expires_in_secs,
                    ))));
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
                            FeedbackLevel::Info,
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
        let host_label = host_pairing_label(state, &target);
        let copy_state = state.clone();
        let regen_state = state.clone();
        let empty_regen_state = state.clone();
        let decide_state = state.clone();
        let regen_target = target.clone();
        let empty_regen_target = target.clone();
        let mut body = view().flex_col().gap(px(space::MD - 2.0)).w_full();
        if !has_service {
            let unavailable_body = if host_label.is_empty() {
                body
            } else {
                body.child(
                    text(move || {
                        tr_args(
                            copy,
                            MessageId::NavigatorPairHostBanner,
                            &[("host", UiValue::Text(host_label.clone()))],
                        )
                    })
                    .modern_secondary(),
                )
            };
            return unavailable_body
                .child(dialog::notice(
                    "alert-circle",
                    move || tr(copy, MessageId::NavigatorPairUnavailable),
                    ColorRole::Muted,
                ))
                .child(when(style::is_mobile_layout, move || {
                    let on_back = on_back.clone();
                    dialog::actions().child(with_availability(
                        host_style::pill_action("arrow-left", Action::Neutral)
                            .accessibility_label(move || {
                                Some(tr(copy, MessageId::NavigatorHostBack).into())
                            })
                            .disabled(blocked)
                            .on_press(on_back)
                            .child(text(move || tr(copy, MessageId::NavigatorHostBack))),
                        computed(move || self.busy.get()),
                    ))
                }));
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
                        .bg(style::tint(ColorRole::Accent, 0.10))
                        .p(px(space::MD))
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
                                            .modern_type(typography::PROJECT)
                                            .font_weight(weight::STRONG)
                                            .truncate(),
                                        ),
                                )
                                .child(
                                    view()
                                        .flex_none()
                                        .px(px(space::SM))
                                        .py(px(space::XXS))
                                        .rounded_full()
                                        .bg(style::neutral(BADGE))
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
                                            .modern_type(typography::SECONDARY)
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
                                    host_style::pill_action("close", Action::Danger)
                                        .h(px(host_style::DESKTOP_SMALL_ACTION_HEIGHT))
                                        .px(px(10.0))
                                        .style_when(style::is_touch_layout, |s| {
                                            s.h(px(host_style::MOBILE_SMALL_ACTION_HEIGHT))
                                                .px(px(11.0))
                                        })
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
                                    host_style::pill_action("check", Action::Primary)
                                        .h(px(host_style::DESKTOP_SMALL_ACTION_HEIGHT))
                                        .px(px(10.0))
                                        .style_when(style::is_touch_layout, |s| {
                                            s.h(px(host_style::MOBILE_SMALL_ACTION_HEIGHT))
                                                .px(px(11.0))
                                        })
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
                    let digit_at = move |idx: usize| {
                        self.active.with(|s| {
                            s.as_ref()
                                .and_then(|s| s.code.chars().nth(idx))
                                .map(|c| c.to_string())
                                .unwrap_or_default()
                        })
                    };
                    view()
                        .flex_col()
                        .gap(px(space::SM + 2.0))
                        .p(px(space::MD))
                        .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
                        .bg(style::surface_tint())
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
                                        .font_weight(weight::STRONG)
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
                                .test_id("pair-host-code")
                                .label(move || {
                                    SharedString::from(self.active.with(|s| {
                                        s.as_ref()
                                            .map(|s| format_code(&s.code))
                                            .unwrap_or_default()
                                    }))
                                })
                                .flex_row()
                                .w_full()
                                .items_center()
                                .justify_center()
                                .gap(px(10.0))
                                .py(px(space::SM + 2.0))
                                .px(px(space::MD))
                                .bg(style::wash_surface())
                                .adaptive_rounded(shape::CONTROL, shape::MOBILE_CONTROL)
                                .child(
                                    view()
                                        .flex_row()
                                        .gap(px(4.0))
                                        .child(code_digit_tile(move || digit_at(0)))
                                        .child(code_digit_tile(move || digit_at(1)))
                                        .child(code_digit_tile(move || digit_at(2))),
                                )
                                .child(
                                    view()
                                        .flex_none()
                                        .w(px(8.0))
                                        .h(px(2.0))
                                        .rounded_full()
                                        .bg(style::color(ColorRole::Quiet))
                                        .opacity(0.5)
                                        .accessibility_elements_hidden(true),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .gap(px(4.0))
                                        .child(code_digit_tile(move || digit_at(3)))
                                        .child(code_digit_tile(move || digit_at(4)))
                                        .child(code_digit_tile(move || digit_at(5))),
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
                                    host_style::pill_text_action(|| Action::Neutral)
                                        .h(px(host_style::DESKTOP_SMALL_ACTION_HEIGHT))
                                        .px(px(10.0))
                                        .style_when(style::is_touch_layout, |s| {
                                            s.h(px(host_style::MOBILE_SMALL_ACTION_HEIGHT))
                                                .px(px(11.0))
                                        })
                                        .test_id("pair-host-regenerate")
                                        .disabled(blocked)
                                        .on_press(move || {
                                            self.begin(&regen_state, regen_target.clone())
                                        })
                                        .child(
                                            style::adaptive_icon(
                                                "refresh-cw",
                                                dimension::COMPACT_ICON,
                                                dimension::MOBILE_ICON_SM,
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
                                    host_style::pill_text_action(move || {
                                        if self.pending.get().is_some() {
                                            Action::Neutral
                                        } else {
                                            Action::Primary
                                        }
                                    })
                                    .h(px(host_style::DESKTOP_SMALL_ACTION_HEIGHT))
                                    .px(px(10.0))
                                    .style_when(style::is_touch_layout, |s| {
                                        s.h(px(host_style::MOBILE_SMALL_ACTION_HEIGHT))
                                            .px(px(11.0))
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
                                                FeedbackLevel::Info,
                                            );
                                        }
                                    })
                                    .child(
                                        style::icon("copy")
                                            .size(px(dimension::COMPACT_ICON))
                                            .accessibility_elements_hidden(true),
                                    )
                                    .child(text(move || {
                                        tr(copy, MessageId::NavigatorPairCopyLink)
                                    })),
                                    computed(move || self.busy.get()),
                                )),
                        )
                },
            ))
            .child(when(
                move || self.active.get().is_none() && !self.busy.get(),
                move || {
                    let empty_regen_state = empty_regen_state.clone();
                    let empty_regen_target = empty_regen_target.clone();
                    view()
                        .flex_col()
                        .items_center()
                        .gap(px(space::SM))
                        .p(px(space::MD))
                        .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
                        .bg(style::surface_tint())
                        .child(with_availability(
                            host_style::pill_action("refresh-cw", Action::Primary)
                                .test_id("pair-host-regenerate")
                                .disabled(blocked)
                                .on_press(move || {
                                    self.begin(&empty_regen_state, empty_regen_target.clone())
                                })
                                .child(text(move || tr(copy, MessageId::NavigatorPairNewCode))),
                            computed(move || self.busy.get()),
                        ))
                },
            ));
        body
    }

    pub(super) fn paired_devices_list(
        self,
        state: &ShellState,
        current_device_id: Option<String>,
        copy: Locale,
        blocked: impl Fn() -> bool + Copy + 'static,
    ) -> View {
        let state = state.clone();
        view().w_full().child(dynamic(move || {
            let devices = self.devices.get();
            if devices.is_empty() {
                return host_style::group_surface()
                    .px(px(space::MD))
                    .py(px(space::LG))
                    .items_center()
                    .child(
                        text(move || tr(copy, MessageId::NavigatorPairDevicesEmpty))
                            .modern_secondary(),
                    )
                    .into_element();
            }
            let state = state.clone();
            let mut list = host_style::group_surface();
            for device in devices {
                let state = state.clone();
                let device_id = device.device_id.clone();
                let online = device.connected;
                let is_this_device =
                    current_device_id.as_deref() == Some(device.device_id.as_str());
                list = list.child(
                    view()
                        .test_id("pair-device-row")
                        .flex_row()
                        .items_center()
                        .w_full()
                        .min_h(px(host_style::COMPACT_ROW_HEIGHT))
                        .px(px(space::MD - 2.0))
                        .py(px(space::XS + 2.0))
                        .gap(px(space::SM))
                        .adaptive_rounded(shape::CONTROL, shape::MOBILE_ROW)
                        .style_when(style::is_touch_layout, |s| {
                            s.min_h(px(dimension::MOBILE_ROW_HEIGHT))
                                .px(px(space::MOBILE_ROW_INSET_X))
                                .py(px(space::MOBILE_ROW_INSET_Y))
                        })
                        .child(
                            style::adaptive_icon(
                                "server",
                                dimension::ICON - 1.0,
                                dimension::MOBILE_ICON_MD,
                            )
                            .flex_none()
                            .text_color(style::color(if online {
                                ColorRole::Accent
                            } else {
                                ColorRole::Muted
                            }))
                            .accessibility_elements_hidden(true),
                        )
                        .child(
                            view()
                                .flex_row()
                                .flex_1()
                                .min_w(px(0.0))
                                .items_center()
                                .gap(px(space::XS + 3.0))
                                .child(
                                    text(device.device_name)
                                        .min_w(px(0.0))
                                        .modern_type(typography::PROJECT)
                                        .style_when(style::is_touch_layout, |s| {
                                            s.modern_type(typography::MOBILE_UI)
                                        })
                                        .font_weight(weight::EMPHASIS)
                                        .text_color(style::color(ColorRole::Text))
                                        .truncate(),
                                )
                                .child(when(
                                    move || is_this_device,
                                    move || {
                                        view()
                                            .flex_none()
                                            .px(px(5.0))
                                            .py(px(1.0))
                                            .rounded_full()
                                            .bg(style::selection_surface())
                                            .child(
                                                text(move || {
                                                    tr(copy, MessageId::NavigatorPairThisDevice)
                                                })
                                                .modern_type(typography::SECONDARY)
                                                .text_color(style::color(ColorRole::Accent)),
                                            )
                                    },
                                ))
                                .child(
                                    view()
                                        .flex_row()
                                        .flex_none()
                                        .items_center()
                                        .gap(px(space::XS))
                                        .child(connection_dot(move || online))
                                        .child(
                                            text(move || {
                                                tr(
                                                    copy,
                                                    if online {
                                                        MessageId::NavigatorHostOnline
                                                    } else {
                                                        MessageId::NavigatorHostOffline
                                                    },
                                                )
                                            })
                                            .modern_type(typography::SECONDARY)
                                            .text_color(style::color(ColorRole::Quiet)),
                                        ),
                                ),
                        )
                        .child(host_style::quiet_revoke_button(
                            move || is_this_device && self.confirm_self_revoke.get(),
                            blocked,
                            computed(move || self.busy.get()),
                            move || {
                                if is_this_device && self.confirm_self_revoke.get() {
                                    tr(copy, MessageId::NavigatorPairConfirmRevokeSelf)
                                } else {
                                    tr(copy, MessageId::NavigatorPairRevoke)
                                }
                            },
                            move || {
                                if is_this_device && !self.confirm_self_revoke.get_untracked() {
                                    self.confirm_self_revoke.set(true);
                                } else {
                                    self.revoke(&state, device_id.clone());
                                }
                            },
                        )),
                );
            }
            list.into_element()
        }))
    }
}

#[derive(Clone, Copy)]
pub(super) struct ClientPairing {
    active_tab: Signal<usize>,
    pub(super) step: Signal<ClientStep>,
    hosts: Signal<Vec<DiscoveredHost>>,
    discovering: Signal<bool>,
    selected_pin: Signal<Option<String>>,
    code: Signal<String>,
    otp_focused: Signal<bool>,
    device_name: Signal<String>,
    link: Signal<String>,
    remote_address: Signal<String>,
    pub(super) waiting_host: Signal<Option<String>>,
    error: Signal<Option<String>>,
    discover_rx: Stored<RefCell<Option<Receiver<Vec<DiscoveredHost>>>>>,
    pair_rx: Stored<RefCell<Option<(String, Receiver<Result<CompletedPairing, String>>)>>>,
    connect_rx: Stored<RefCell<Option<(String, Receiver<Result<(), String>>)>>>,
}

impl ClientPairing {
    pub(super) fn new() -> Self {
        Self {
            active_tab: signal(0),
            step: signal(ClientStep::Select),
            hosts: signal(Vec::new()),
            discovering: signal(false),
            selected_pin: signal(None),
            code: signal(String::new()),
            otp_focused: signal(false),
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
        self.active_tab.set(0);
        self.step.set(ClientStep::Select);
        self.error.set(None);
        self.waiting_host.set(None);
        self.code.set(String::new());
        self.otp_focused.set(false);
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

    pub(super) fn back_to_select(self) {
        self.error.set(None);
        self.otp_focused.set(false);
        self.step.set(ClientStep::Select);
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
                if let Some(sel) = self.selected_pin.get_untracked()
                    && !found.iter().any(|h| h.pin == sel)
                {
                    self.selected_pin.set(None);
                    if self.step.get_untracked() == ClientStep::Code {
                        self.step.set(ClientStep::Select);
                    }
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
                    self.step.set(ClientStep::Select);
                    self.code.set(String::new());
                    state.notifications.try_publish_at(
                        UiText::message(MessageId::NavigatorPairSucceeded)
                            .with_arg("host", UiValue::Text(label)),
                        FeedbackLevel::Info,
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
        let nearby_count = computed(move || {
            let len = self.hosts.with(Vec::len);
            (len > 0 && !self.discovering.get()).then_some(len)
        });
        let back_for_link = on_back.clone();
        let device_field = move || {
            view()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(space::XS))
                .child(
                    text(move || tr(copy, MessageId::NavigatorPairDeviceName)).modern_secondary(),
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
                )
        };
        let otp_slot = move |idx: usize| {
            let is_filled = move || {
                self.code
                    .with(|s| s.chars().filter(char::is_ascii_digit).count() > idx)
            };
            let is_active = move || {
                self.otp_focused.get()
                    && !waiting()
                    && self
                        .code
                        .with(|s| s.chars().filter(char::is_ascii_digit).count().min(5) == idx)
            };
            let ch = move || {
                self.code.with(|s| {
                    s.chars()
                        .filter(char::is_ascii_digit)
                        .nth(idx)
                        .map(|c| c.to_string())
                        .unwrap_or_default()
                })
            };
            view()
                .flex_none()
                .w(px(host_style::OTP_SLOT_WIDTH))
                .h(px(host_style::OTP_SLOT_HEIGHT))
                .adaptive_rounded(shape::CONTROL, shape::CONTROL)
                .style_when(style::is_touch_layout, |s| {
                    s.w(px(host_style::MOBILE_OTP_SLOT_WIDTH))
                        .h(px(host_style::MOBILE_OTP_SLOT_HEIGHT))
                        .rounded(px(shape::MOBILE_CONTROL))
                })
                .bg(move || -> AdaptiveColor {
                    if is_active() {
                        style::focus_surface().into()
                    } else if is_filled() {
                        style::color(ColorRole::SelectedRow).into()
                    } else {
                        style::color(ColorRole::Inset).into()
                    }
                })
                .style_when(
                    move || is_filled() && !is_active(),
                    |s| {
                        s.shadow(style::selected_row_shadows())
                            .style_when(dark, |s| s.shadow(style::selected_row_shadows_for(true)))
                    },
                )
                .style_when(is_active, |s| {
                    s.ring(px(2.0)).ring_color(style::tint(ColorRole::Accent, 0.42))
                })
                .items_center()
                .justify_center()
                .child(when(is_filled, move || {
                    text(ch)
                        .font_family(typography::KEYBOARD_FAMILY)
                        .tabular_nums()
                        .text_size(px(host_style::OTP_FONT_SIZE))
                        .style_when(style::is_touch_layout, |s| {
                            s.text_size(px(host_style::MOBILE_OTP_FONT_SIZE))
                        })
                        .font_weight(weight::STRONG)
                        .text_color(style::color(ColorRole::Text))
                }))
                .child(when(
                    move || is_active() && !is_filled(),
                    move || {
                        view()
                            .flex_none()
                            .w(px(1.5))
                            .h(px(host_style::OTP_CARET_HEIGHT))
                            .rounded_full()
                            .bg(style::color(ColorRole::Accent))
                    },
                ))
        };

        view()
            .flex_col()
            .gap(px(space::MD - 2.0))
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
            .child(dynamic(move || {
                if self.active_tab.get() == 0 && self.step.get() == ClientStep::Code {
                    let selected_host = self.hosts.with(|hosts| {
                        let pin = self.selected_pin.get();
                        pin.and_then(|pin| hosts.iter().find(|h| h.pin == pin).cloned())
                            .or_else(|| hosts.first().cloned())
                    });
                    let (host_name, endpoint) = match selected_host {
                        Some(h) => {
                            let ep = h
                                .endpoints
                                .first()
                                .map(|e| format!("{e}:{}", h.port))
                                .unwrap_or_default();
                            (h.host_name, ep)
                        }
                        None => (String::new(), String::new()),
                    };
                    let otp_ref = element_ref();
                    let otp_autofocused = stored(Cell::new(false));
                    let code_complete = computed(move || {
                        self.code
                            .with(|s| s.chars().filter(char::is_ascii_digit).count() == 6)
                    });
                    return view()
                        .flex_col()
                        .gap(px(space::MD - 2.0))
                        .w_full()
                        .child(
                            host_style::group_surface().child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .w_full()
                                    .min_h(px(host_style::COMPACT_ROW_HEIGHT))
                                    .px(px(space::SM + 2.0))
                                    .py(px(space::XS + 2.0))
                                    .gap(px(space::SM))
                                    .child(
                                        style::adaptive_icon(
                                            "server",
                                            dimension::ICON - 1.0,
                                            dimension::MOBILE_ICON_MD,
                                        )
                                        .flex_none()
                                        .text_color(style::color(ColorRole::Accent))
                                        .accessibility_elements_hidden(true),
                                    )
                                    .child(
                                        text(host_name)
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .modern_type(typography::PROJECT)
                                            .font_weight(weight::EMPHASIS)
                                            .text_color(style::color(ColorRole::Text))
                                            .truncate(),
                                    )
                                    .child(
                                        text(endpoint)
                                            .modern_type(typography::SECONDARY)
                                            .font_family(typography::KEYBOARD_FAMILY)
                                            .tabular_nums()
                                            .text_color(style::color(ColorRole::Quiet))
                                            .truncate(),
                                    ),
                            ),
                        )
                        .child(
                            view()
                                .flex_col()
                                .w_full()
                                .gap(px(space::XS + 2.0))
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            text(move || tr(copy, MessageId::NavigatorPairCodeLabel))
                                                .modern_secondary(),
                                        )
                                        .child(
                                            text(move || {
                                                let count = self.code.with(|s| {
                                                    s.chars().filter(char::is_ascii_digit).count()
                                                });
                                                format!("{count}/6")
                                            })
                                            .modern_type(typography::SECONDARY)
                                            .tabular_nums()
                                            .text_color(style::color(ColorRole::Quiet)),
                                        ),
                                )
                                .child(
                                    view()
                                        .relative()
                                        .w_full()
                                        .py(px(space::XS))
                                        .items_center()
                                        .justify_center()
                                        .on_layout(move |_: &Bounds<Points>| {
                                            if !waiting()
                                                && !otp_autofocused.with(|f| f.replace(true))
                                            {
                                                otp_ref.focus();
                                            }
                                        })
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .justify_center()
                                                .gap(px(10.0))
                                                .pointer_events(PointerEvents::None)
                                                .accessibility_elements_hidden(true)
                                                .child(
                                                    view()
                                                        .flex_row()
                                                        .gap(px(4.0))
                                                        .child(otp_slot(0))
                                                        .child(otp_slot(1))
                                                        .child(otp_slot(2)),
                                                )
                                                .child(
                                                    view()
                                                        .flex_none()
                                                        .w(px(8.0))
                                                        .h(px(2.0))
                                                        .rounded_full()
                                                        .bg(style::color(ColorRole::Quiet))
                                                        .opacity(0.5),
                                                )
                                                .child(
                                                    view()
                                                        .flex_row()
                                                        .gap(px(4.0))
                                                        .child(otp_slot(3))
                                                        .child(otp_slot(4))
                                                        .child(otp_slot(5)),
                                                ),
                                        )
                                        .child(
                                            input()
                                                .test_id("pair-code-input")
                                                .element_ref(&otp_ref)
                                                .absolute()
                                                .inset_0()
                                                .w_full()
                                                .h_full()
                                                .opacity(0.0)
                                                .border(px(0.0))
                                                .bg(transparent_black())
                                                .label(move || {
                                                    tr(copy, MessageId::NavigatorPairCodeLabel)
                                                })
                                                .value(move || self.code.get())
                                                .disabled(disabled)
                                                .on_focus(move || self.otp_focused.set(true))
                                                .on_blur(move || {
                                                    input_composing.set(false);
                                                    self.otp_focused.set(false);
                                                })
                                                .on_composition_change(move |e: &Composition| {
                                                    input_composing.set(e.composing)
                                                })
                                                .on_submit(move |_: &str| {
                                                    if !input_composing.get_untracked() {
                                                        self.submit_code(copy);
                                                    }
                                                })
                                                .on_change(move |s: &str| {
                                                    let cleaned: String = s
                                                        .chars()
                                                        .filter(char::is_ascii_digit)
                                                        .take(6)
                                                        .collect();
                                                    self.code.set(cleaned);
                                                }),
                                        ),
                                )
                                .child(
                                    text(move || tr(copy, MessageId::NavigatorPairInvalidCode))
                                        .modern_secondary()
                                        .text_center(),
                                ),
                        )
                        .child(device_field())
                        .child(
                            dialog::actions()
                                .justify_between()
                                .child(with_availability(
                                    host_style::pill_action("arrow-left", Action::Neutral)
                                        .accessibility_label(move || {
                                            Some(tr(copy, MessageId::NavigatorHostBack).into())
                                        })
                                        .disabled(disabled)
                                        .on_press(move || self.back_to_select())
                                        .child(text(move || tr(copy, MessageId::NavigatorHostBack))),
                                    busy,
                                ))
                                .child(with_availability(
                                    host_style::pill_action("link", Action::Primary)
                                        .test_id("pair-submit-code")
                                        .disabled(move || disabled() || !code_complete.get())
                                        .on_press(move || self.submit_code(copy))
                                        .child(text(move || tr(copy, MessageId::NavigatorPairSubmit))),
                                    computed(move || waiting() || !code_complete.get()),
                                )),
                        )
                        .into_element();
                }

                let is_link = self.active_tab.get() == 1;
                let mut container = view().flex_col().gap(px(space::MD - 2.0)).w_full().child(
                    segmented_toggle(
                        vec![
                            SegmentedOption {
                                icon: "globe",
                                label: Rc::new(move || {
                                    tr(copy, MessageId::NavigatorPairNearbyHosts)
                                }),
                                test_id: "pair-tab-nearby",
                            },
                            SegmentedOption {
                                icon: "link",
                                label: Rc::new(move || {
                                    tr(copy, MessageId::NavigatorPairLinkHeading)
                                }),
                                test_id: "pair-tab-link",
                            },
                        ],
                        move || self.active_tab.get(),
                        disabled,
                        move || busy.get(),
                        move |idx| {
                            self.error.set(None);
                            self.step.set(ClientStep::Select);
                            self.active_tab.set(idx);
                        },
                        "pair-client-tabs",
                    )
                    .w_full(),
                );
                if !is_link {
                    container = container.child(
                        view()
                            .flex_col()
                            .gap(px(space::SM))
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(space::SM))
                                    .child(host_style::section_head(
                                        move || tr(copy, MessageId::NavigatorPairNearbyHosts),
                                        Some(nearby_count),
                                    ))
                                    .child(with_availability(
                                        host_style::pill_text_action(|| Action::Neutral)
                                            .h(px(host_style::DESKTOP_SMALL_ACTION_HEIGHT))
                                            .px(px(10.0))
                                            .style_when(style::is_touch_layout, |s| {
                                                s.h(px(host_style::MOBILE_SMALL_ACTION_HEIGHT))
                                                    .px(px(11.0))
                                            })
                                            .test_id("pair-refresh-nearby")
                                            .disabled(move || disabled() || self.discovering.get())
                                            .on_press(move || self.start_discovery())
                                            .child(
                                                style::adaptive_icon(
                                                    "refresh-cw",
                                                    dimension::COMPACT_ICON,
                                                    dimension::MOBILE_ICON_SM,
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
                                            .child(text(move || {
                                                tr(copy, MessageId::NavigatorPairRefresh)
                                            })),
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
                                    return host_style::group_surface()
                                        .px(px(space::MD))
                                        .py(px(space::LG))
                                        .items_center()
                                        .child(
                                            text(move || {
                                                tr(copy, MessageId::NavigatorPairNoNearbyHosts)
                                            })
                                            .modern_secondary()
                                            .text_center(),
                                        )
                                        .into_element();
                                }
                                let mut list = host_style::group_surface();
                                for host in hosts {
                                    let pin = host.pin.clone();
                                    let endpoint = host
                                        .endpoints
                                        .first()
                                        .map(|e| format!("{e}:{}", host.port))
                                        .unwrap_or_default();
                                    let label_name = host.host_name.clone();
                                    let label_endpoint = endpoint.clone();
                                    list = list.child(style::press_feedback(
                                        nsh_base::button()
                                            .test_id("pair-nearby-host")
                                            .accessibility_label(move || {
                                                Some(format!("{label_name} {label_endpoint}").into())
                                            })
                                            .flex_row()
                                            .w_full()
                                            .min_h(px(host_style::NEARBY_ROW_HEIGHT))
                                            .style_when(style::is_touch_layout, |s| {
                                                s.min_h(px(dimension::MOBILE_ROW_HEIGHT))
                                                    .px(px(space::MOBILE_ROW_INSET_X))
                                            })
                                            .px(px(space::SM + 2.0))
                                            .py(px(space::XS + 2.0))
                                            .gap(px(space::SM))
                                            .adaptive_rounded(shape::CONTROL, shape::MOBILE_ROW)
                                            .items_center()
                                            .hover(|s| s.bg(style::wash_surface()))
                                            .active(|s| s.bg(style::line_border()))
                                            .disabled(disabled)
                                            .disabled_style(|s| s.opacity(1.0))
                                            .on_press(move || {
                                                if !waiting() {
                                                    self.selected_pin.set(Some(pin.clone()));
                                                    self.code.set(String::new());
                                                    self.error.set(None);
                                                    self.step.set(ClientStep::Code);
                                                }
                                            })
                                            .child(
                                                style::adaptive_icon(
                                                    "server",
                                                    dimension::ICON - 1.0,
                                                    dimension::MOBILE_ICON_MD,
                                                )
                                                .flex_none()
                                                .text_color(style::color(ColorRole::Muted))
                                                .accessibility_elements_hidden(true),
                                            )
                                            .child(
                                                view()
                                                    .flex_col()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .gap(px(1.0))
                                                    .items_start()
                                                    .child(
                                                        text(host.host_name)
                                                            .modern_type(typography::PROJECT)
                                                            .style_when(
                                                                style::is_touch_layout,
                                                                |s| {
                                                                    s.modern_type(
                                                                        typography::MOBILE_UI,
                                                                    )
                                                                },
                                                            )
                                                            .font_weight(weight::STRONG)
                                                            .truncate(),
                                                    )
                                                    .child(
                                                        text(endpoint)
                                                            .modern_secondary()
                                                            .font_family(
                                                                typography::KEYBOARD_FAMILY,
                                                            )
                                                            .tabular_nums()
                                                            .truncate(),
                                                    ),
                                            )
                                            .child(
                                                style::adaptive_icon(
                                                    "chevron-right",
                                                    dimension::COMPACT_ICON,
                                                    dimension::MOBILE_ICON_XS,
                                                )
                                                .flex_none()
                                                .text_color(style::color(ColorRole::Quiet))
                                                .accessibility_elements_hidden(true),
                                            ),
                                        motion::ROW_PRESS_SCALE,
                                    ));
                                }
                                list.into_element()
                            })),
                    );
                    container.into_element()
                } else {
                    let on_back = back_for_link.clone();
                    container
                        .child(
                            item_card()
                                .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
                                .bg(style::surface_tint())
                                .p(px(space::MD))
                                .gap(px(space::SM + 2.0))
                                .child(
                                    view()
                                        .flex_col()
                                        .gap(px(space::XS))
                                        .child(
                                            text(move || {
                                                tr(copy, MessageId::NavigatorPairLinkHeading)
                                            })
                                            .modern_secondary(),
                                        )
                                        .child(
                                            dialog::field()
                                                .test_id("pair-link-input")
                                                .placeholder(move || {
                                                    tr(
                                                        copy,
                                                        MessageId::NavigatorPairLinkPlaceholder,
                                                    )
                                                })
                                                .label(move || {
                                                    tr(copy, MessageId::NavigatorPairLinkHeading)
                                                })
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
                                                .on_change(move |s: &str| {
                                                    self.link.set(s.to_owned())
                                                }),
                                        ),
                                )
                                .child(
                                    view()
                                        .flex_col()
                                        .gap(px(space::XS))
                                        .child(
                                            text(move || {
                                                tr(copy, MessageId::NavigatorPairRemoteAddress)
                                            })
                                            .modern_secondary(),
                                        )
                                        .child(
                                            dialog::field()
                                                .test_id("pair-remote-address-input")
                                                .placeholder(move || {
                                                    tr(
                                                        copy,
                                                        MessageId::NavigatorPairRemoteAddressPlaceholder,
                                                    )
                                                })
                                                .label(move || {
                                                    tr(copy, MessageId::NavigatorPairRemoteAddress)
                                                })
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
                        .child(device_field())
                        .child(
                            dialog::actions()
                                .justify_between()
                                .child(with_availability(
                                    host_style::pill_action("close", Action::Neutral)
                                        .accessibility_label(move || {
                                            Some(tr(copy, MessageId::NavigatorCancel).into())
                                        })
                                        .disabled(blocked)
                                        .on_press(on_back)
                                        .child(text(move || tr(copy, MessageId::NavigatorCancel))),
                                    busy,
                                ))
                                .child(with_availability(
                                    host_style::pill_action("link", Action::Primary)
                                        .test_id("pair-submit-link")
                                        .disabled(disabled)
                                        .on_press(move || self.submit_link(copy))
                                        .child(text(move || tr(copy, MessageId::NavigatorPairSubmit))),
                                    busy,
                                )),
                        )
                        .into_element()
                }
            }))
    }
}
