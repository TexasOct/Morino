//! Shared host form controls, profile add/edit/remove forms, and host/project rename form.

use std::cell::Cell;

use nsh_base::ButtonElement;
use nsh_core::prelude::*;
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::{
    button::with_availability,
    style::{ColorRole, ModernStyled, space, typography},
};
use octarium_ui_surface::frame::dialog::{self, Action};
use octarium_ui_workspace::snapshot::HostChange;

use super::{
    details::{HostScope, HostTarget},
    manager::{HostManager, Page, address_locked, endpoint_text},
    style as host_style,
};
use crate::{
    daemon::ProfileRecord,
    nsh::{app::Locale, shell::ShellState},
};

#[allow(clippy::too_many_arguments)]
pub(super) fn profile_form(
    body: View,
    manager: HostManager,
    copy: Locale,
    state: ShellState,
    revision: u64,
    page: Page,
    name_composing: Signal<bool>,
    address_composing: Signal<bool>,
    blocked: impl Fn() -> bool + Copy + 'static,
) -> View {
    let deleting = matches!(&page, Page::Remove(_));
    let form_incomplete = move || {
        !deleting
            && (manager.name.get().trim().is_empty() || manager.address.get().trim().is_empty())
    };
    let unavailable = move || blocked() || form_incomplete();
    let intrinsically_unavailable = move || manager.busy.get() || form_incomplete();
    let submit = {
        let page = page.clone();
        let state = state.clone();
        move || {
            if !unavailable() {
                manager.submit(&state, revision, &page);
            }
        }
    };
    let cancel_state = state.clone();
    let (body, confirm) = match &page {
        Page::Remove(record) => (
            remove_body(body, copy, record),
            MessageId::NavigatorHostDelete,
        ),
        _ => {
            let locked = matches!(&page, Page::Edit(record) if address_locked(record));
            (
                body.child(field(
                    copy,
                    MessageId::NavigatorHostName,
                    "host-form-name",
                    manager.name,
                    name_composing,
                    move || manager.busy.get(),
                    true,
                    submit.clone(),
                ))
                .child(field(
                    copy,
                    MessageId::NavigatorHostAddress,
                    "host-form-address",
                    manager.address,
                    address_composing,
                    move || locked || manager.busy.get(),
                    false,
                    submit.clone(),
                ))
                .child(
                    text(move || {
                        localize(
                            copy,
                            if locked {
                                MessageId::NavigatorHostAddressLocked
                            } else {
                                MessageId::NavigatorHostAddressHint
                            },
                        )
                    })
                    .modern_secondary(),
                ),
                MessageId::SettingsSave,
            )
        }
    };
    body.child(
        dialog::actions()
            .pt(px(space::XS))
            .child(action(
                copy,
                MessageId::NavigatorCancel,
                blocked,
                move || manager.busy.get(),
                move || manager.dismiss_subdialog(&cancel_state),
            ))
            .child(
                action(
                    copy,
                    confirm,
                    unavailable,
                    intrinsically_unavailable,
                    submit,
                )
                .test_id("host-form-confirm"),
            ),
    )
}

fn remove_body(body: View, copy: Locale, record: &ProfileRecord) -> View {
    let address = endpoint_text(&record.configuration.endpoint);
    body.child(
        host_style::group_surface().child(
            view()
                .flex_row()
                .items_center()
                .min_h(px(host_style::COMPACT_ROW_HEIGHT))
                .px(px(space::SM + 2.0))
                .py(px(space::XS + 2.0))
                .gap(px(space::SM))
                .child(
                    octarium_ui_kit::style::adaptive_icon(
                        "server",
                        octarium_ui_kit::style::dimension::ICON - 1.0,
                        octarium_ui_kit::style::dimension::MOBILE_ICON_MD,
                    )
                    .flex_none()
                    .text_color(octarium_ui_kit::style::color(ColorRole::Muted))
                    .accessibility_elements_hidden(true),
                )
                .child(
                    text(record.configuration.label.clone())
                        .flex_1()
                        .min_w(px(0.0))
                        .modern_type(typography::PROJECT)
                        .font_weight(octarium_ui_kit::style::weight::EMPHASIS)
                        .text_color(octarium_ui_kit::style::color(ColorRole::Text))
                        .truncate(),
                )
                .child(
                    text(address)
                        .modern_type(typography::SECONDARY)
                        .font_family(typography::KEYBOARD_FAMILY)
                        .text_color(octarium_ui_kit::style::color(ColorRole::Quiet))
                        .truncate(),
                ),
        ),
    )
    .child(dialog::notice(
        "alert-circle",
        move || localize(copy, MessageId::NavigatorHostRemoveHint),
        ColorRole::Danger,
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn name_form(
    body: View,
    state: &ShellState,
    manager: HostManager,
    copy: Locale,
    blocked: impl Fn() -> bool + Copy + 'static,
    target: HostTarget,
    scope: HostScope,
    project: Option<ProjectId>,
    composing: Signal<bool>,
) -> View {
    let next = match &project {
        Some(_) => Page::Projects(target.clone()),
        None => Page::Details(target.clone()),
    };
    let state = state.clone();
    let label = if project.is_some() {
        MessageId::NavigatorRenameProject
    } else {
        MessageId::NavigatorHostName
    };
    let current = state.link.model;
    let (captured, captured_target) = (scope.clone(), target.clone());
    let name_invalid = computed(move || {
        manager.name.with(|name| name.trim().is_empty())
            || current.with(|m| {
                HostScope::capture(captured_target.row(&m.daemons)).as_ref() != Some(&captured)
            })
    });
    let unavailable = move || blocked() || name_invalid.get();
    let intrinsically_unavailable = move || manager.busy.get() || name_invalid.get();
    let submit = {
        let next = next.clone();
        move || {
            if unavailable() {
                return;
            }
            let name = manager.name.get_untracked().trim().to_owned();
            let change = match &project {
                Some(project) => HostChange::ProjectName {
                    project: project.clone(),
                    name,
                },
                None => HostChange::Name(name),
            };
            manager.enqueue_host(
                scope.clone().send(&state, &target, change),
                Some(next.clone()),
            );
        }
    };
    body.child(field(
        copy,
        label,
        "host-form-name",
        manager.name,
        composing,
        blocked,
        true,
        submit.clone(),
    ))
    .child(
        dialog::actions()
            .pt(px(space::XS))
            .child(action(
                copy,
                MessageId::NavigatorCancel,
                blocked,
                move || manager.busy.get(),
                move || manager.show(next.clone()),
            ))
            .child(action(
                copy,
                MessageId::SettingsSave,
                unavailable,
                intrinsically_unavailable,
                submit,
            )),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn field(
    copy: Locale,
    label: MessageId,
    test_id: &'static str,
    value: Signal<String>,
    composing: Signal<bool>,
    disabled: impl Fn() -> bool + 'static,
    autofocus: bool,
    submit: impl Fn() + 'static,
) -> impl IntoElement {
    let field = element_ref();
    let focused = stored(Cell::new(false));
    let title = move || localize(copy, label);
    view()
        .flex_col()
        .gap(px(space::XS))
        .on_layout(move |_: &Bounds<Points>| {
            if autofocus && !focused.with(|state| state.replace(true)) {
                field.focus();
            }
        })
        .child(text(title).modern_secondary())
        .child(
            dialog::field()
                .test_id(test_id)
                .element_ref(&field)
                .on_submit(move |_: &str| {
                    if !composing.get_untracked() {
                        submit();
                    }
                })
                .label(title)
                .value(move || value.get())
                .disabled(disabled)
                .on_composition_change(move |event: &Composition| composing.set(event.composing))
                .on_blur(move || composing.set(false))
                .on_change(move |s: &str| value.set(s.to_owned())),
        )
}

pub(super) fn action(
    copy: Locale,
    label: MessageId,
    disabled: impl Fn() -> bool + 'static,
    unavailable: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> ButtonElement {
    labeled_action(
        label,
        move || localize(copy, label),
        disabled,
        unavailable,
        press,
    )
}

pub(super) fn connection_action(
    copy: Locale,
    label: MessageId,
    host: String,
    disabled: impl Fn() -> bool + 'static,
    unavailable: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    labeled_action(
        label,
        move || {
            copy.with(|i| {
                i.borrow_mut()
                    .tr(label, &[("host", UiValue::Text(host.clone()))])
            })
        },
        disabled,
        unavailable,
        press,
    )
}

fn labeled_action(
    label: MessageId,
    title: impl Fn() -> String + Clone + 'static,
    disabled: impl Fn() -> bool + 'static,
    unavailable: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> ButtonElement {
    let (icon, tone) = match label {
        MessageId::NavigatorHostAdd => ("plus", Action::Primary),
        MessageId::SettingsSave => ("check", Action::Primary),
        MessageId::NavigatorHostDelete => ("trash", Action::Danger),
        MessageId::NavigatorHostEdit
        | MessageId::NavigatorHostName
        | MessageId::NavigatorHostRenameAdvertised => ("pencil", Action::Neutral),
        MessageId::NavigatorHostProfilesReload | MessageId::NavigatorHostRetry => {
            ("refresh-cw", Action::Neutral)
        }
        MessageId::NavigatorHostDetails => ("server", Action::Neutral),
        MessageId::NavigatorHostConnect => ("link", Action::Neutral),
        MessageId::NavigatorHostDisconnect => ("close", Action::Neutral),
        MessageId::NavigatorAddProjectFolder => ("plus", Action::Neutral),
        MessageId::NavigatorRenameProject => ("pencil", Action::Neutral),
        MessageId::NavigatorHostArchiveProject => ("archive", Action::Neutral),
        MessageId::NavigatorHostRestoreProject => ("undo-2", Action::Neutral),
        MessageId::NavigatorHostBack => ("arrow-left", Action::Neutral),
        MessageId::NavigatorHostArchivedProjects => ("archive", Action::Neutral),
        _ => ("close", Action::Neutral),
    };
    let accessibility = title.clone();
    let unavailable = computed(unavailable);
    with_availability(
        host_style::pill_action(icon, tone)
            .accessibility_label(move || Some(accessibility().into()))
            .disabled(disabled)
            .on_press(press)
            .child(text(title)),
        unavailable,
    )
}

pub(super) fn localize(copy: Locale, id: MessageId) -> String {
    copy.with(|i| i.borrow_mut().tr(id, &[]))
}
