//! Explicit request choices; the original worker remains the receipt/no-replay owner.
use crate::message::style::typography::TOOL_COMMAND;
use morino_domain::session::permission::{
    PermissionDecision, PermissionOptionKind, PermissionRequest,
};
use morino_plugin_sdk::i18n::message::UiValue;
use morino_ui_kit::{
    self as ui_kit,
    button::ButtonTone,
    style::{
        self, ColorRole, ModernStyled, dimension,
        shape::{CONTROL, MOBILE_CARD},
        space, typography,
        weight::MEDIUM,
    },
};
use nsh_core::prelude::*;

use super::{Translations, tr};
use crate::{
    composer::{binding::Proposal, state::Composer},
    controller::{DecisionIntent, PermissionTarget, PermissionView},
    style::{
        dimension::COMPOSER_INSET_X,
        shape::SHELF_CARD,
        typography::{COMPOSER_HINT, COMPOSER_PICKER},
    },
};

#[derive(Clone, PartialEq)]
struct Capture {
    connection_request: u64,
    source: Option<Proposal>,
    permission: PermissionView,
}

#[derive(Clone, PartialEq, Eq)]
struct Admission {
    connection_request: u64,
    submission: u64,
    target: PermissionTarget,
    request: PermissionRequest,
    error: Option<String>,
}

#[derive(Clone, Default, PartialEq)]
struct Custody {
    last_accepted: u64,
    pending: Option<Admission>,
    immediate: Option<Admission>,
}

#[derive(Clone)]
struct Choices {
    state: Composer,
    custody: Signal<Custody>,
    copy: Translations,
}

impl Choices {
    fn current_with_source(&self, captured: &Capture, source: Option<Proposal>) -> bool {
        let state = &self.state;
        captured.source.is_some()
            && source == captured.source
            && state.model().with(|model| {
                model.connected()
                    && model.request() == captured.connection_request
                    && model.service() == Some(&captured.permission.target.service)
                    && model.workspace() == Some(&captured.permission.target.session.workspace)
                    && model.sessions().iter().any(|row| {
                        row.key == captured.permission.target.session
                            && row.generation == Some(captured.permission.target.generation)
                            && row.incarnation == captured.permission.target.incarnation
                            && row.permissions.iter().any(|view| {
                                view.enabled
                                    && view.target == captured.permission.target
                                    && view.request == captured.permission.request
                            })
                    })
            })
    }

    fn current(&self, captured: &Capture) -> bool {
        self.current_with_source(captured, self.state.permission_source())
    }

    fn enabled(&self, captured: &Capture) -> bool {
        self.custody.with(|custody| custody.pending.is_none()) && self.current(captured)
    }

    fn available(&self, captured: &Capture) -> bool {
        self.custody.with(|custody| custody.pending.is_none())
            && self.current_with_source(captured, self.state.attachment_add_source())
    }

    fn decide(&self, captured: &Capture, decision: PermissionDecision) {
        if !self.enabled(captured) || !captured.permission.request.accepts(&decision) {
            return;
        }
        let Some(port) = self.state.port() else {
            return;
        };
        let observed = self
            .state
            .model()
            .with(|model| model.permission_submission());
        let floor = self
            .custody
            .with_untracked(|custody| custody.last_accepted.max(observed));
        let next = self.state.next_permission_submission(floor);
        let mut admission = Admission {
            connection_request: captured.connection_request,
            submission: next.unwrap_or(u64::MAX),
            target: captured.permission.target.clone(),
            request: captured.permission.request.clone(),
            error: None,
        };
        let result = next
            .ok_or_else(|| {
                tr(
                    self.copy,
                    crate::i18n::SessionsMessage::ComposerPermissionSequenceExhausted,
                    &[],
                )
            })
            .and_then(|submission| {
                port.decide(
                    captured.connection_request,
                    DecisionIntent {
                        submission,
                        target: captured.permission.target.clone(),
                        request: captured.permission.request.clone(),
                        decision,
                    },
                )
            });
        self.custody.update(|custody| match result {
            Ok(()) => {
                custody.last_accepted = admission.submission;
                custody.pending = Some(admission);
                custody.immediate = None;
            }
            Err(error) => {
                admission.error = Some(error);
                custody.immediate = Some(admission);
            }
        });
    }

    fn status(&self, captured: &Capture) -> String {
        self.custody.with(|custody| {
            let matches = |admission: &&Admission| {
                admission.connection_request == captured.connection_request
                    && admission.target == captured.permission.target
                    && admission.request == captured.permission.request
            };
            if let Some(admission) = custody.immediate.as_ref().filter(matches) {
                return tr(
                    self.copy,
                    crate::i18n::SessionsMessage::ComposerPermissionResponse,
                    &[
                        ("number", UiValue::Unsigned(admission.submission)),
                        (
                            "reason",
                            UiValue::Text(admission.error.clone().unwrap_or_default()),
                        ),
                    ],
                );
            }
            if custody.pending.as_ref().filter(matches).is_some() {
                return tr(
                    self.copy,
                    crate::i18n::SessionsMessage::ComposerPermissionQueued,
                    &[],
                );
            }
            captured.permission.status.clone()
        })
    }
}

pub(super) fn permissions(state: Composer, copy: Translations) -> impl IntoElement {
    // This owner is created once beside the retained editor, never per request/session.
    let custody = signal(Custody::default());
    let choices = Choices {
        state: state.clone(),
        custody,
        copy,
    };
    let processing = state.clone();
    effect(move || {
        let model = processing.model().get();
        let pending = custody.with_untracked(|custody| custody.pending.clone());
        let Some(pending) = pending else { return };
        // The same retained Connection processes one ordered UI sequence. A new
        // authoritative selection may retire local admission custody even if the
        // old target disappeared. Its original result stays with Permissions.
        let authoritative = processing.permission_source().is_some_and(|source| {
            model.connected()
                && source.authority_request == model.request()
                && model.service().is_some_and(|service| {
                    source
                        .source
                        .key
                        .as_ref()
                        .is_some_and(|key| service.validate_workspace(&key.workspace).is_ok())
                })
        });
        if model.permission_submission() >= pending.submission && authoritative {
            let submission = pending.submission;
            spawn(async move {
                custody.update(|custody| {
                    if custody
                        .pending
                        .as_ref()
                        .is_some_and(|admission| admission.submission == submission)
                    {
                        custody.pending = None;
                    }
                });
            });
        }
    });
    let captures = computed(move || {
        let source = state.permission_source();
        let request = state.model().with(|model| model.request());
        state
            .current()
            .get()
            .map(|row| {
                row.permissions
                    .iter()
                    .cloned()
                    .map(|permission| Capture {
                        connection_request: request,
                        source: source.clone(),
                        permission,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    each(
        move || captures.get(),
        |capture: &Capture| {
            (
                (
                    capture.connection_request,
                    capture.permission.target.clone(),
                    capture
                        .source
                        .as_ref()
                        .map(|source| source.request.request_id),
                ),
                (
                    capture.permission.request.title.clone(),
                    capture.permission.request.tool.clone(),
                    capture
                        .permission
                        .request
                        .options
                        .iter()
                        .map(|option| (option.id.clone(), option.label.clone(), option.kind as u8))
                        .collect::<Vec<_>>(),
                ),
            )
        },
        move |capture, _| permission_row(capture, choices.clone()),
    )
}

fn permission_row(capture: ReadSignal<Capture>, choices: Choices) -> impl IntoElement {
    let copy = choices.copy;
    let status = {
        let choices = choices.clone();
        computed(move || choices.status(&capture.get()))
    };
    let title = move || capture.get().permission.request.title;
    let tool = move || capture.get().permission.request.tool;
    view()
        .test_id("composer-permission")
        .flex_col()
        .gap(px(space::SM))
        .px(px(COMPOSER_INSET_X))
        .py(px(space::MD))
        .style_when(style::is_touch_layout, |s| {
            s.p(px(space::MD))
                .pb(px(space::MD - dimension::MOBILE_COMPACT_ACTION_HALO_Y))
                .gap(px(
                    space::MOBILE_TOOLBAR_GAP - dimension::MOBILE_COMPACT_ACTION_HALO_Y
                ))
        })
        .adaptive_rounded(SHELF_CARD, MOBILE_CARD)
        .bg(style::color(ColorRole::SelectedRow))
        .shadow(style::selected_row_shadows())
        .style_when(dark, |s| s.shadow(style::selected_row_shadows_for(true)))
        .min_w(px(0.0))
        .child(
            view()
                .flex_col()
                .gap(px(space::SM))
                .min_w(px(0.0))
                .child(operation(title, tool, copy))
                .child(when(
                    move || !status.with(String::is_empty),
                    move || text(move || status.get()).modern_secondary().min_w(px(0.0)),
                )),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .flex_wrap()
                .gap(px(space::SM))
                .min_w(px(0.0))
                .child(each(
                    move || capture.get().permission.request.options,
                    |option| option.id.clone(),
                    move |option, _| {
                        // Capture immutable request bytes and source for this mounted action.
                        let original = capture.get_untracked();
                        let option_id = option.get_untracked().id;
                        let gate_original = original.clone();
                        let gate = choices.clone();
                        let avail_original = original.clone();
                        let avail = choices.clone();
                        let submit = choices.clone();
                        let kind = option.get_untracked().kind;
                        let icon = match kind {
                            PermissionOptionKind::AllowOnce | PermissionOptionKind::AllowAlways => {
                                "check"
                            }
                            PermissionOptionKind::RejectOnce
                            | PermissionOptionKind::RejectAlways => "close",
                        };
                        let tone = match kind {
                            PermissionOptionKind::AllowOnce => ButtonTone::AccentSoft,
                            PermissionOptionKind::AllowAlways => ButtonTone::SuccessSoft,
                            PermissionOptionKind::RejectOnce
                            | PermissionOptionKind::RejectAlways => ButtonTone::DangerSoft,
                        };
                        choice_button(
                            move || option.get().label,
                            icon,
                            tone,
                            move || !gate.enabled(&gate_original),
                            move || !avail.available(&avail_original),
                            move || {
                                submit.decide(
                                    &original,
                                    PermissionDecision::Select(option_id.clone()),
                                )
                            },
                        )
                    },
                )),
        )
}

fn operation(
    title: impl Fn() -> String + Clone + 'static,
    tool: impl Fn() -> String + 'static,
    copy: Translations,
) -> View {
    let expanded = signal(false);
    let long = computed({
        let title = title.clone();
        move || folds(&title())
    });
    view()
        .flex_col()
        .gap(px(space::XS))
        .min_w(px(0.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(space::XS))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::XS))
                        .child(
                            style::adaptive_icon(
                                "wrench",
                                dimension::COMPACT_ICON,
                                dimension::MOBILE_ICON_SM,
                            )
                            .accessibility_elements_hidden(true),
                        )
                        .child(
                            text(move || {
                                tr(
                                    copy,
                                    crate::i18n::SessionsMessage::ComposerPermissionTitle,
                                    &[],
                                )
                            })
                            .modern_type(COMPOSER_PICKER)
                            .style_when(style::is_touch_layout, |s| {
                                s.modern_type(typography::MOBILE_SEGMENT)
                            })
                            .font_weight(MEDIUM),
                        )
                        .text_color(style::color(ColorRole::Muted)),
                )
                .child(
                    view()
                        .flex_none()
                        .px(px(space::XS))
                        .rounded_full()
                        .bg(style::wash_surface())
                        .child(
                            text(tool)
                                .modern_type(COMPOSER_HINT)
                                .style_when(style::is_touch_layout, |s| {
                                    s.modern_type(typography::MOBILE_META)
                                })
                                .text_color(style::color(ColorRole::Muted)),
                        ),
                )
                .child(when(
                    move || long.get(),
                    move || fold_toggle(expanded, copy),
                )),
        )
        .child(
            ui_kit::surface::code_box()
                .flex_col()
                .rounded(px(CONTROL))
                .child(when(move || expanded.get(), {
                    let title = title.clone();
                    move || {
                        style::quiet_scroll()
                            .max_h(px(crate::style::dimension::COMPOSER_POPUP_MAX))
                            .min_h(px(0.0))
                            .child(command_text(title.clone()).selectable(true))
                    }
                }))
                .child(when(
                    move || !expanded.get(),
                    move || {
                        let title = title.clone();
                        command_text(move || {
                            let content = title();
                            // A preview never visually merges two lines of a command.
                            content.lines().next().unwrap_or_default().to_owned()
                        })
                        .style_when(move || long.get(), |s| s.truncate())
                    },
                )),
        )
}

fn command_text(title: impl Fn() -> String + 'static) -> Text {
    text(title)
        .font_family("monospace")
        .modern_type(TOOL_COMMAND)
        .text_color(style::color(ColorRole::Text))
        .min_w(px(0.0))
}

fn fold_toggle(expanded: Signal<bool>, copy: Translations) -> impl IntoElement {
    let label = move || {
        tr(
            copy,
            if expanded.get() {
                crate::i18n::SessionsMessage::ComposerPermissionCollapse
            } else {
                crate::i18n::SessionsMessage::ComposerPermissionExpand
            },
            &[],
        )
    };
    // Keep the same button mounted across disclosure so keyboard focus stays put.
    ui_kit::button::disclosure_toggle(
        move || expanded.get(),
        label,
        move || expanded.update(|open| *open = !*open),
    )
    .min_h(px(dimension::CONTROL_HEIGHT))
    .modern_type(COMPOSER_PICKER)
    .accessibility_label(move || Some(label().into()))
}

fn folds(title: &str) -> bool {
    const ONE_LINE_CHARS: usize = 72;
    title.chars().count() > ONE_LINE_CHARS || title.contains('\n')
}

fn choice_button(
    label: impl Fn() -> String + Clone + 'static,
    icon: &str,
    tone: ButtonTone,
    disabled: impl Fn() -> bool + 'static,
    unavailable: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    // All responses remain explicit peers; color distinguishes consequence, not
    // a preselected default.
    let accessible = label.clone();
    ui_kit::button::compact_action_button(tone, icon, label)
        .accessibility_label(move || Some(accessible().into()))
        .disabled_style(move |s| {
            s.bg(AdaptiveColor::TRANSPARENT)
                .opacity(move || style::availability_opacity(unavailable(), 1.0))
        })
        .disabled(disabled)
        .on_press(press)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_commands_fold_instead_of_scrolling() {
        assert!(!folds("git status"));
        assert!(!folds(&"y".repeat(72)));
        assert!(folds(&"y".repeat(73)));
        assert!(folds("git status -u &&\necho done"));
    }
}
