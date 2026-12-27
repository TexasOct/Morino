//! Window-owned workspace links dialog; it never navigates a browser page on refresh.

use std::{cell::Cell, rc::Rc, time::Duration};

use morino_api::workspace::BrowserLinksAction;
use morino_domain::workspace::{BrowserTabId, BrowserUrl, SharedBrowserLink};
use morino_plugin_sdk::i18n::message::{MessageId, UiText};
use morino_ui_kit::{
    design::FeedbackLevel,
    dialog::{self, DialogAction},
    style::{self, ColorRole, dimension, space},
};
use morino_ui_surface::plugin::{LinkPhase, PendingRpc, should_silence_background_error};
use nsh_core::{keymap::When, prelude::*};

use super::{BrowserFeedback, tr};
use crate::{
    tab::TabCopy,
    window::{BrowserApi, BrowserScope},
};

#[derive(Clone, PartialEq)]
struct Scope {
    inner: BrowserScope,
    tab: BrowserTabId,
}

#[derive(Clone, Copy)]
pub struct Links {
    scope: Signal<Option<Scope>>,
    records: Signal<Vec<SharedBrowserLink>>,
    loaded: Signal<bool>,
    pending: Signal<bool>,
    error: Signal<bool>,
    generation: Signal<u64>,
    remove: Signal<Option<SharedBrowserLink>>,
    trigger: Signal<Option<ElementRef>>,
    overlay: ElementRef,
    pending_reply: Signal<Option<PendingReply>>,
    reply_token: Stored<Cell<u64>>,
}

/// One in-flight links request, polled reactively instead of awaited.
#[derive(Clone)]
struct PendingReply {
    token: u64,
    generation: u64,
    reply: PendingRpc,
    write: bool,
    feedback: Option<Stored<Option<BrowserFeedback>>>,
    valid: Rc<dyn Fn() -> bool>,
    link_phase: Memo<LinkPhase>,
    request_reconnect: Rc<dyn Fn()>,
}

impl Links {
    pub fn install() -> Self {
        let links = Self {
            scope: signal(None),
            records: signal(vec![]),
            loaded: signal(false),
            pending: signal(false),
            error: signal(false),
            generation: signal(0),
            remove: signal(None),
            trigger: signal(None),
            overlay: element_ref(),
            pending_reply: signal_with(None, SignalEquals::Never),
            reply_token: stored(Cell::new(0)),
        };
        provide_context(links);
        let watched = links;
        effect(move || {
            let Some(pending) = watched.pending_reply.get() else {
                return;
            };
            let Some(reply) = pending.reply.settle() else {
                return;
            };
            let still_current = watched.pending_reply.with_untracked(|slot| {
                slot.as_ref()
                    .is_some_and(|slot| slot.token == pending.token)
            });
            if !still_current {
                return;
            }
            spawn(async move {
                if watched.generation.get_untracked() != pending.generation || !(pending.valid)() {
                    let _ = watched.pending_reply.try_set(None);
                    return;
                }
                let reply = match reply {
                    Ok(value) => serde_json::from_value::<Vec<SharedBrowserLink>>(value)
                        .map_err(|error| error.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                batch(|| {
                    let _ = watched.pending.try_set(false);
                    match reply {
                        Ok(records) => {
                            let _ = watched.records.try_set(records);
                            let _ = watched.loaded.try_set(true);
                            let _ = watched.error.try_set(false);
                        }
                        Err(error) => {
                            if !pending.write
                                && should_silence_background_error(
                                    &error,
                                    pending.link_phase.get_untracked(),
                                )
                            {
                                (pending.request_reconnect)();
                                let _ = watched.pending_reply.try_set(None);
                                return;
                            }
                            let _ = watched.error.try_set(true);
                            if let Some(feedback) = pending.feedback {
                                feedback.with(|feedback| {
                                    if let Some(feedback) = feedback {
                                        let message = if pending.write {
                                            crate::i18n::BrowserMessage::BrowserLinksWriteFailed
                                        } else {
                                            crate::i18n::BrowserMessage::BrowserLinksUnavailable
                                        };
                                        (feedback.0)(
                                            UiText::from_ref(message),
                                            FeedbackLevel::Error,
                                        );
                                    }
                                });
                            }
                        }
                    }
                    let _ = watched.pending_reply.try_set(None);
                });
            });
        });
        links
    }

    fn close(self) {
        if let Some(pending) = self.pending_reply.get_untracked() {
            pending.reply.cancel();
        }
        if let Some(trigger) = self.trigger.get_untracked() {
            trigger.focus_back(self.overlay);
            self.trigger.set(None);
        }
        batch(|| {
            self.pending_reply.set(None);
            self.pending.set(false);
            self.scope.set(None);
            self.remove.set(None);
            self.generation.update(|n| *n = n.wrapping_add(1));
        });
    }

    fn valid(scope: &Scope, host: &BrowserApi) -> bool {
        host.is_scope_valid(&scope.inner)
    }

    pub(super) fn open(self, host: &BrowserApi, tab: BrowserTabId, trigger: ElementRef) {
        let Some(inner) = host.current_scope() else {
            return;
        };
        let scope = Scope { inner, tab };
        if !Self::valid(&scope, host) {
            return;
        }
        batch(|| {
            self.close();
            trigger.focus_back_origin();
            self.trigger.set(Some(trigger));
            self.records.set(vec![]);
            self.loaded.set(false);
            self.pending.set(false);
            self.error.set(false);
            self.scope.set(Some(scope));
        });
        self.request(host, BrowserLinksAction::List, None);
    }

    fn request(
        self,
        host: &BrowserApi,
        action: BrowserLinksAction,
        feedback: Option<Stored<Option<BrowserFeedback>>>,
    ) {
        let is_write = !matches!(action, BrowserLinksAction::List);
        if self.pending.get_untracked() {
            if is_write
                && let Some(active) = self.pending_reply.get_untracked()
                && !active.write
            {
                active.reply.cancel();
                batch(|| {
                    untracked(|| self.pending_reply.set(None));
                    untracked(|| self.pending.set(false));
                });
            } else {
                return;
            }
        }
        let Some(scope) = self.scope.get_untracked().filter(|s| Self::valid(s, host)) else {
            return;
        };
        let Some(reply) = host.request_links(&scope.inner.workspace, action) else {
            untracked(|| self.error.set(true));
            if let Some(feedback) = &feedback {
                feedback.with(|feedback| {
                    if let Some(feedback) = feedback {
                        (feedback.0)(
                            UiText::from_ref(crate::i18n::BrowserMessage::BrowserLinksUnavailable),
                            FeedbackLevel::Error,
                        );
                    }
                });
            }
            return;
        };
        let generation = self.generation.get_untracked();
        untracked(|| self.pending.set(true));
        let valid = {
            let host = host.clone();
            let scope = scope.clone();
            Rc::new(move || Self::valid(&scope, &host))
        };
        let token = self.reply_token.with(|token| {
            let next = token.get().wrapping_add(1);
            token.set(next);
            next
        });
        untracked(|| {
            self.pending_reply.set(Some(PendingReply {
                token,
                generation,
                reply,
                write: is_write,
                feedback,
                valid,
                link_phase: host.link_phase,
                request_reconnect: host.request_reconnect.clone(),
            }));
        });
    }

    pub fn modal(self, host: BrowserApi, copy: TabCopy) -> impl IntoElement {
        let feedback = Some(stored(use_context::<BrowserFeedback>()));
        let poll = host.clone();
        set_interval(Duration::from_secs(2), move || {
            if poll.link_phase.get_untracked() != LinkPhase::Connected {
                return;
            }
            if let Some(scope) = self.scope.get_untracked() {
                if Self::valid(&scope, &poll) {
                    self.request(&poll, BrowserLinksAction::List, None);
                } else if let Some(new_scope) = poll
                    .current_scope()
                    .filter(|next| next.workspace == scope.inner.workspace)
                {
                    self.scope.set(Some(Scope {
                        inner: new_scope,
                        tab: scope.tab,
                    }));
                    self.request(&poll, BrowserLinksAction::List, None);
                } else {
                    self.close();
                }
            }
        });
        let phase_host = host.clone();
        let prev_phase = Cell::new(phase_host.link_phase.get_untracked());
        effect(move || {
            let phase = phase_host.link_phase.get();
            let prev = prev_phase.replace(phase);
            if phase == LinkPhase::Connected
                && prev != LinkPhase::Connected
                && let Some(scope) = self.scope.get_untracked()
            {
                let phase_host = phase_host.clone();
                spawn(async move {
                    let valid = if Self::valid(&scope, &phase_host) {
                        true
                    } else if let Some(new_scope) = phase_host
                        .current_scope()
                        .filter(|next| next.workspace == scope.inner.workspace)
                    {
                        let _ = self.scope.try_set(Some(Scope {
                            inner: new_scope,
                            tab: scope.tab,
                        }));
                        true
                    } else {
                        false
                    };
                    if valid
                        && (self.error.get_untracked() || !self.loaded.get_untracked())
                        && !self.pending.get_untracked()
                    {
                        self.request(&phase_host, BrowserLinksAction::List, None);
                    }
                });
            }
        });
        let tr = move |id: morino_plugin_sdk::i18n::message::MessageRef| tr(copy, id);
        let confirm_host = host.clone();
        view()
            .element_ref(&self.overlay)
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::None)
            .style_when(move || self.scope.with(Option::is_none), |s| s.hidden())
            .child(when(
                move || self.scope.with(Option::is_some) && self.remove.with(Option::is_none),
                move || {
                    let submit = host.clone();
                    let open = host.clone();
                    let urls = host.browser_window().urls;
                    let share_url = move || {
                        self.scope.with(|scope| {
                            scope.as_ref().and_then(|scope| {
                                urls.with(|urls| {
                                    urls.get(&(scope.inner.workspace.clone(), scope.tab.clone()))
                                        .map(BrowserUrl::for_sharing)
                                })
                            })
                        })
                    };
                    let close = element_ref();
                    let focused = Cell::new(false);
                    on_key_with(
                        "escape",
                        KeyOptions {
                            when: When::Always,
                            pass_through: false,
                            ..Default::default()
                        },
                        move |_| self.close(),
                    );
                    dialog::overlay(55)
                        .pointer_events(PointerEvents::Auto)
                        .label(move || SharedString::from(tr(crate::i18n::BrowserMessage::BrowserLinks.into())))
                        .child(when(|| true, morino_ui_kit::occlusion::modal))
                        .child(dialog::backdrop().on_press(move || self.close()))
                        .child(
                            dialog::card(500.0)
                                .p(px(dimension::DIALOG_INSET))
                                .gap(px(space::SM))
                                .on_layout(move |_: &Bounds<Points>| {
                                    if !focused.replace(true) {
                                        close.focus();
                                    }
                                })
                                .child(
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(space::SM))
                                        .child(
                                            dialog::heading("link", move || tr(crate::i18n::BrowserMessage::BrowserLinks.into()))
                                                .flex_1(),
                                        )
                                        .child(
                                            dialog::close_button()
                                                .element_ref(&close)
                                                .accessibility_label(tr(MessageId::CommonCancel.into()))
                                                .on_press(move || self.close()),
                                        ),
                                )
                                .child(when(
                                    move || !self.loaded.get() && self.pending.get(),
                                    move || {
                                        dialog::notice(
                                            "loader-circle",
                                            move || tr(crate::i18n::BrowserMessage::BrowserLinksLoading.into()),
                                            ColorRole::Muted,
                                        )
                                    },
                                ))
                                .child(when(
                                    move || {
                                        !self.error.get()
                                            && self.loaded.get()
                                            && self.records.with(Vec::is_empty)
                                    },
                                    move || {
                                        dialog::notice(
                                            "link",
                                            move || tr(crate::i18n::BrowserMessage::BrowserLinksEmpty.into()),
                                            ColorRole::Muted,
                                        )
                                    },
                                ))
                                .child(style::quiet_scroll().min_h(px(0.0)).flex_shrink(1.0).child(
                                    view().flex_col().gap(px(space::XS)).child(each(
                                        move || self.records.get(),
                                        |link| link.id.clone(),
                                        move |link, _| {
                                            let host = open.clone();
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(space::XS))
                                                .child(
                                                    dialog::action(
                                                        "external-link",
                                                        DialogAction::Neutral,
                                                    )
                                                    .justify_start()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .accessibility_label(move || {
                                                        Some(
                                                            link.with(|l| {
                                                                l.url.as_str().to_owned()
                                                            })
                                                            .into(),
                                                        )
                                                    })
                                                    .on_press(move || {
                                                        if let Some(scope) =
                                                            self.scope.get_untracked().filter(
                                                                |scope| Self::valid(scope, &host),
                                                            )
                                                        {
                                                            let url = link.get_untracked().url;
                                                            self.close();
                                                            host.open_browser_at(
                                                                scope.inner.leaf,
                                                                Some(url),
                                                            );
                                                        }
                                                    })
                                                    .child(
                                                        text(move || {
                                                            link.with(|l| l.url.as_str().to_owned())
                                                        })
                                                        .flex_1()
                                                        .min_w(px(0.0))
                                                        .truncate(),
                                                    ),
                                                )
                                                .child(
                                                    dialog::action("trash", DialogAction::Neutral)
                                                        .accessibility_label(move || {
                                                            Some(
                                                                format!(
                                                                    "{}: {}",
                                                                    tr(crate::i18n::BrowserMessage::BrowserLinksRemove.into()),
                                                                    link.with(|entry| entry
                                                                        .url
                                                                        .as_str()
                                                                        .to_owned())
                                                                )
                                                                .into(),
                                                            )
                                                        })
                                                        .disabled(move || {
                                                            !self.loaded.get() || self.error.get()
                                                        })
                                                        .on_press(move || {
                                                            self.remove
                                                                .set(Some(link.get_untracked()))
                                                        }),
                                                )
                                        },
                                    )),
                                ))
                                .child(when(
                                    move || share_url().is_some(),
                                    move || {
                                        dialog::notice(
                                            "info",
                                            move || tr(crate::i18n::BrowserMessage::BrowserLinksShareHint.into()),
                                            ColorRole::Muted,
                                        )
                                    },
                                ))
                                .child(
                                    dialog::actions().child(
                                        dialog::action("link", DialogAction::Neutral)
                                            .disabled(move || {
                                                !self.loaded.get()
                                                    || self.pending.get()
                                                    || self.error.get()
                                                    || share_url().is_none()
                                            })
                                            .on_press(move || {
                                                if let (Some(scope), Some(url)) =
                                                    (self.scope.get_untracked(), share_url())
                                                {
                                                    let expected_revision =
                                                        self.records.with_untracked(|links| {
                                                            links
                                                                .iter()
                                                                .find(|l| l.id == scope.tab)
                                                                .map(|l| l.revision)
                                                        });
                                                    self.request(
                                                        &submit,
                                                        BrowserLinksAction::Share {
                                                            id: scope.tab,
                                                            url,
                                                            expected_revision,
                                                        },
                                                        feedback,
                                                    );
                                                }
                                            })
                                            .child(text(move || tr(crate::i18n::BrowserMessage::BrowserLinksShare.into()))),
                                    ),
                                ),
                        )
                },
            ))
            .child(when(
                move || self.remove.with(Option::is_some),
                move || {
                    let confirm = confirm_host.clone();
                    on_key_with(
                        "escape",
                        KeyOptions {
                            when: When::Always,
                            pass_through: false,
                            ..Default::default()
                        },
                        move |_| {
                            if !self.pending.get_untracked() {
                                self.remove.set(None);
                            }
                        },
                    );
                    dialog::confirm_dialog(
                        55,
                        "browser-link-remove",
                        "trash",
                        move || tr(crate::i18n::BrowserMessage::BrowserLinksRemove.into()),
                        move || tr(crate::i18n::BrowserMessage::BrowserLinksRemoveConfirm.into()),
                        move || tr(MessageId::CommonCancel.into()),
                        move || tr(crate::i18n::BrowserMessage::BrowserLinksRemove.into()),
                        None,
                        move || self.pending.get(),
                        None,
                        move || self.remove.set(None),
                        move || {
                            if let Some(link) = self.remove.get_untracked() {
                                self.remove.set(None);
                                self.request(
                                    &confirm,
                                    BrowserLinksAction::Remove {
                                        id: link.id,
                                        expected_revision: link.revision,
                                    },
                                    feedback,
                                );
                            }
                        },
                    )
                },
            ))
    }
}
