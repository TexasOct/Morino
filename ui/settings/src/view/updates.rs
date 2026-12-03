//! Update presentation only. The client owns validation, scheduling and actions.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_ui_component::{
    button::{ButtonSize, ButtonTone, labeled_button},
    control::switch,
};
use octarium_ui_theme::style::{ModernStyled, space, typography};

use super::{copy::MessageId as T, panel::SettingsPanel};

pub struct UpdateActions {
    pub open: Option<Rc<dyn Fn()>>,
    pub remind: Rc<dyn Fn()>,
}

#[derive(Clone, Default)]
pub enum UpdateStatus {
    #[default]
    Disabled,
    Idle,
    Checking,
    Current,
    Available {
        version: String,
        actions: Rc<UpdateActions>,
    },
    Offline,
    Failed,
}

#[derive(Clone, Default)]
pub struct UpdateView {
    pub status: UpdateStatus,
    pub automatic: bool,
    pub preview: bool,
    pub last_success: Option<String>,
    pub check: Option<Rc<dyn Fn()>>,
    pub set_automatic: Option<Rc<dyn Fn(bool)>>,
}

impl SettingsPanel {
    pub fn set_updates(&self, view: UpdateView) {
        self.updates.set(view);
    }
}

pub(super) fn category(panel: SettingsPanel) -> impl IntoElement {
    let copy = panel.copy;
    let updates = panel.updates;
    let blocked = panel.interaction_blocked();
    view().flex_col().gap(px(space::SM)).child(dynamic(move || {
        let model = updates.get();
        let status = match &model.status {
            UpdateStatus::Disabled => Some(T::SettingsUpdatesDisabled),
            UpdateStatus::Idle | UpdateStatus::Available { .. } => None,
            UpdateStatus::Checking => Some(T::SettingsUpdatesChecking),
            UpdateStatus::Current => Some(T::SettingsUpdatesCurrent),
            UpdateStatus::Offline => Some(T::SettingsUpdatesOffline),
            UpdateStatus::Failed => Some(T::SettingsUpdatesFailed),
        };
        let checking = matches!(model.status, UpdateStatus::Checking);
        let available = match model.status {
            UpdateStatus::Available { version, actions } => Some((version, actions)),
            _ => None,
        };
        view()
            .flex_col()
            .gap(px(space::SM))
            .child(model.preview.then(|| {
                text(move || copy.text(T::SettingsUpdatesPreview))
                    .modern_type(typography::SETTINGS_NOTE)
            }))
            .child(
                status.map(|id| text(move || copy.text(id)).modern_type(typography::SETTINGS_NOTE)),
            )
            .child(model.last_success.map(|time| {
                text(move || copy.format(T::SettingsUpdatesLast, &[("time", time.clone())]))
                    .modern_type(typography::SETTINGS_NOTE)
            }))
            .child(model.set_automatic.map(|set| {
                let automatic = model.automatic;
                switch(
                    move || automatic,
                    move || blocked.get(),
                    move || copy.text(T::SettingsUpdatesAutomatic),
                    move |enabled| set(enabled),
                )
                .child(
                    text(move || copy.text(T::SettingsUpdatesAutomatic))
                        .modern_type(typography::SETTINGS_ROW),
                )
            }))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(space::SM))
                    .child(model.check.map(|check| {
                        labeled_button(ButtonTone::Secondary, ButtonSize::Default, "refresh-cw")
                            .child(text(move || copy.text(T::SettingsUpdatesCheck)))
                            .disabled(move || checking || blocked.get())
                            .on_press(move || check())
                    })),
            )
            .child(available.map(|(version, actions)| {
                let remind = actions.remind.clone();
                view()
                    .flex_col()
                    .gap(px(space::SM))
                    .child(
                        text(move || {
                            copy.format(
                                T::SettingsUpdatesAvailable,
                                &[("version", version.clone())],
                            )
                        })
                        .modern_type(typography::SETTINGS_ROW),
                    )
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(space::SM))
                            .child(actions.open.clone().map(|open| {
                                labeled_button(
                                    ButtonTone::Primary,
                                    ButtonSize::Default,
                                    "external-link",
                                )
                                .child(text(move || copy.text(T::SettingsUpdatesOpen)))
                                .disabled(move || blocked.get())
                                .on_press(move || open())
                            }))
                            .child(
                                labeled_button(ButtonTone::Secondary, ButtonSize::Default, "clock")
                                    .child(text(move || copy.text(T::SettingsUpdatesLater)))
                                    .disabled(move || blocked.get())
                                    .on_press(move || remind()),
                            ),
                    )
            }))
    }))
}
