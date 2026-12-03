//! Window-owned workspace links dialog; it never navigates a WebView on refresh.
use std::time::Duration;

use nsh_core::{keymap::When, prelude::*};
use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::workspace::{BrowserTabId, BrowserUrl, SharedBrowserLink};
use octarium_i18n::message::{MessageId as M, UiText};
use octarium_ui_component::dialog::{self, DialogAction};
use octarium_ui_theme::{
    design::FeedbackLevel,
    style::{self, ColorRole, dimension, space},
};
use octarium_wire::workspace::browser_links::BrowserLinksAction as Action;

use crate::nsh::{
    ui::notifications::Notifications,
    window::{ViewState, kinds::TabCopy, pane::projection::Pane},
};

use super::tr;

#[derive(Clone, PartialEq)]
struct Scope {
    workspace: WorkspaceKey,
    request: u64,
    service: ServiceId,
    leaf: usize,
    tab: BrowserTabId,
}

#[derive(Clone, Copy)]
pub(in crate::nsh) struct Links {
    scope: Signal<Option<Scope>>,
    records: Signal<Vec<SharedBrowserLink>>,
    loaded: Signal<bool>,
    pending: Signal<bool>,
    error: Signal<bool>,
    generation: Signal<u64>,
    remove: Signal<Option<SharedBrowserLink>>,
    trigger: Signal<Option<ElementRef>>,
    overlay: ElementRef,
}

impl Links {
    pub(in crate::nsh) fn install() -> Self {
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
        };
        provide_context(links);
        links
    }

    fn close(self) {
        if let Some(trigger) = self.trigger.get_untracked() {
            trigger.focus_back(self.overlay);
            self.trigger.set(None);
        }
        batch(|| {
            self.scope.set(None);
            self.remove.set(None);
            self.generation.update(|n| *n = n.wrapping_add(1));
        });
    }

    fn valid(scope: &Scope, state: &ViewState) -> bool {
        state.is_current_workspace(&scope.workspace)
            && state.model.with_untracked(|m| {
                m.connected
                    && m.selected.as_ref() == Some(&scope.workspace)
                    && m.request == scope.request
                    && m.service.as_ref() == Some(&scope.service)
            })
    }

    pub(super) fn open(self, state: &ViewState, tab: BrowserTabId, trigger: ElementRef) {
        let scope = state.model.with_untracked(|m| {
            Some(Scope {
                workspace: m.selected.clone()?,
                request: m.request,
                service: m.service.clone()?,
                leaf: state.leaf_id().0,
                tab,
            })
        });
        let Some(scope) = scope.filter(|scope| Self::valid(scope, state)) else {
            return;
        };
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
        self.request(state, Action::List, None);
    }

    fn request(self, state: &ViewState, action: Action, notifications: Option<Notifications>) {
        if self.pending.get_untracked() {
            return;
        }
        let Some(scope) = self.scope.get_untracked().filter(|s| Self::valid(s, state)) else {
            return;
        };
        let Some(lane) = state
            .connection
            .as_ref()
            .and_then(|c| c.workspace_lane(&scope.workspace))
        else {
            self.error.set(true);
            return;
        };
        let generation = self.generation.get_untracked();
        let is_write = !matches!(action, Action::List);
        self.pending.set(true);
        let state = state.clone();
        spawn(async move {
            let reply = crate::async_runtime::spawn(async move {
                tokio::time::timeout(Duration::from_secs(8), lane.browser_links(action)).await
            })
            .await;
            if self.generation.get_untracked() != generation || !Self::valid(&scope, &state) {
                return;
            }
            batch(|| {
                self.pending.set(false);
                match reply {
                    Ok(Ok(Ok(records))) => {
                        self.records.set(records);
                        self.loaded.set(true);
                        self.error.set(false);
                    }
                    _ => {
                        self.error.set(true);
                        if is_write && let Some(notifications) = notifications {
                            notifications.publish_at(
                                UiText::message(M::BrowserLinksWriteFailed),
                                FeedbackLevel::Error,
                            );
                        }
                    }
                }
            });
        });
    }

    pub(in crate::nsh) fn modal(self, state: ViewState, copy: TabCopy) -> impl IntoElement {
        let notifications = use_context::<Notifications>();
        let poll = state.clone();
        set_interval(Duration::from_secs(2), move || {
            if let Some(scope) = self.scope.get_untracked() {
                if Self::valid(&scope, &poll) {
                    self.request(&poll, Action::List, None);
                } else {
                    self.close();
                }
            }
        });
        let tr = move |id| tr(copy, id);
        let confirm_state = state.clone();
        view()
            .element_ref(&self.overlay)
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::None)
            .style_when(move || self.scope.with(Option::is_none), |s| s.hidden())
            .child(when(
                move || self.scope.with(Option::is_some) && self.remove.with(Option::is_none),
                move || {
                    let submit = state.clone();
                    let open = state.clone();
                    let urls = state.browser_urls;
                    let share_url = move || {
                        self.scope.with(|scope| {
                            scope.as_ref().and_then(|scope| {
                                urls.with(|urls| {
                                    urls.get(&(scope.workspace.clone(), scope.tab.clone()))
                                        .map(BrowserUrl::for_sharing)
                                })
                            })
                        })
                    };
                    let close = element_ref();
                    let focused = std::cell::Cell::new(false);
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
                        .label(move || SharedString::from(tr(M::BrowserLinks)))
                        .child(when(|| true, octarium_ui_theme::occlusion::modal))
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
                                            dialog::heading("link", move || tr(M::BrowserLinks))
                                                .flex_1(),
                                        )
                                        .child(
                                            dialog::close_button()
                                                .element_ref(&close)
                                                .accessibility_label(tr(M::NavigatorCancel))
                                                .on_press(move || self.close()),
                                        ),
                                )
                                .child(when(
                                    move || self.error.get(),
                                    move || {
                                        dialog::notice(
                                            "circle-alert",
                                            move || tr(M::BrowserLinksUnavailable),
                                            ColorRole::Danger,
                                        )
                                    },
                                ))
                                .child(when(
                                    move || !self.loaded.get() && self.pending.get(),
                                    move || {
                                        dialog::notice(
                                            "loader-circle",
                                            move || tr(M::BrowserLinksLoading),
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
                                            move || tr(M::BrowserLinksEmpty),
                                            ColorRole::Muted,
                                        )
                                    },
                                ))
                                .child(style::quiet_scroll().min_h(px(0.0)).flex_shrink(1.0).child(
                                    view().flex_col().gap(px(space::XS)).child(each(
                                        move || self.records.get(),
                                        |link| link.id.clone(),
                                        move |link, _| {
                                            let state = open.clone();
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
                                                                |scope| Self::valid(scope, &state),
                                                            )
                                                        {
                                                            let url = link.get_untracked().url;
                                                            self.close();
                                                            Pane::new(&state.for_leaf(scope.leaf))
                                                                .open_browser_at(Some(url));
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
                                                                    tr(M::BrowserLinksRemove),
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
                                            move || tr(M::BrowserLinksShareHint),
                                            ColorRole::Muted,
                                        )
                                    },
                                ))
                                .child(
                                    dialog::actions().child(
                                        dialog::action("share", DialogAction::Neutral)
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
                                                        Action::Share {
                                                            id: scope.tab,
                                                            url,
                                                            expected_revision,
                                                        },
                                                        notifications,
                                                    );
                                                }
                                            })
                                            .child(text(move || tr(M::BrowserLinksShare))),
                                    ),
                                ),
                        )
                },
            ))
            .child(when(
                move || self.remove.with(Option::is_some),
                move || {
                    let confirm = confirm_state.clone();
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
                        move || tr(M::BrowserLinksRemove),
                        move || tr(M::BrowserLinksRemoveConfirm),
                        move || tr(M::NavigatorCancel),
                        move || tr(M::BrowserLinksRemove),
                        None,
                        move || self.pending.get(),
                        None,
                        move || self.remove.set(None),
                        move || {
                            if let Some(link) = self.remove.get_untracked() {
                                self.remove.set(None);
                                self.request(
                                    &confirm,
                                    Action::Remove {
                                        id: link.id,
                                        expected_revision: link.revision,
                                    },
                                    notifications,
                                );
                            }
                        },
                    )
                },
            ))
    }
}
