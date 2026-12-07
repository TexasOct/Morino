//! The window close choice: hide to the menu bar, quit the client, or cancel.
//!
//! Hiding keeps the panels and the connection; quitting closes only the client,
//! because the local service outlives its window. The overlay follows the app's
//! one window-level dialog structure (`nsh::ui::dock::confirmation`): a scrim
//! backdrop, a card, and Escape as the cancel path.
use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_theme::style::{self, ColorRole, ModernStyled, dimension, space, typography};
use octarium_ui_window::dialog::{self, Action};

use super::Desktop;

pub(super) fn overlay(desktop: Desktop) -> impl IntoElement + 'static {
    let choice = desktop.choice;
    each(
        move || choice.get().then_some(()).into_iter().collect::<Vec<()>>(),
        |_| 0u8,
        move |_, _| dialog(desktop.clone()),
    )
}

fn dialog(desktop: Desktop) -> impl IntoElement + 'static {
    let copy = desktop.copy.get();
    let title = {
        let copy = copy.clone();
        move || copy.borrow_mut().tr(MessageId::WindowCloseChoiceTitle, &[])
    };
    let detail = {
        let copy = copy.clone();
        move || {
            copy.borrow_mut()
                .tr(MessageId::WindowCloseChoiceDetail, &[])
        }
    };
    let cancel_label = {
        let copy = copy.clone();
        move || copy.borrow_mut().tr(MessageId::WindowCloseCancel, &[])
    };
    let quit_label = {
        let copy = copy.clone();
        move || copy.borrow_mut().tr(MessageId::WindowQuitClient, &[])
    };
    let hide_label = move || copy.borrow_mut().tr(MessageId::WindowCloseHide, &[]);
    let hide = {
        let desktop = desktop.clone();
        move || desktop.hide_window()
    };
    let cancel = {
        let desktop = desktop.clone();
        move || desktop.dismiss_choice()
    };
    let quit = {
        let desktop = desktop.clone();
        move || desktop.request_close_client()
    };
    let escape = cancel.clone();
    nsh_core::element::on_key_with(
        "escape",
        nsh_core::element::KeyOptions {
            when: nsh_core::keymap::When::Always,
            repeat: false,
            pass_through: false,
            ..Default::default()
        },
        move |_| escape(),
    );
    let scrim = octarium_ui_theme::occlusion::region(|| true);
    let card = octarium_ui_theme::occlusion::region(|| true);
    octarium_ui_theme::occlusion::modal();
    let dismissed = cancel.clone();
    let dialog_title = title.clone();
    dialog::overlay(50)
        .test_id("close-choice")
        .label(move || SharedString::from(dialog_title()))
        .child(
            dialog::backdrop()
                .test_id("close-choice-backdrop")
                .element_ref(&scrim)
                .on_press(dismissed),
        )
        .child(
            dialog::card(400.0).element_ref(&card).child(
                style::quiet_scroll().min_h(px(0.0)).child(
                    view()
                        .flex_col()
                        .flex_none()
                        .p(px(dimension::DIALOG_INSET))
                        .gap(px(space::MD))
                        .child(dialog::heading("window-close", title))
                        .child(
                            text(detail)
                                .modern_type(typography::UI)
                                .text_color(style::color(ColorRole::Body)),
                        )
                        .child(
                            dialog::actions()
                                .child(
                                    dialog::action("close", Action::Neutral)
                                        .child(text(cancel_label))
                                        .on_press(cancel),
                                )
                                .child(
                                    dialog::action("circle-x", Action::Danger)
                                        .child(text(quit_label))
                                        .on_press(quit),
                                )
                                .child(
                                    dialog::action("eye-off", Action::Primary)
                                        .child(text(hide_label))
                                        .on_press(hide),
                                ),
                        ),
                ),
            ),
        )
}
