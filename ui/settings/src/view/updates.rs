//! Update presentation. The client owns validation, scheduling and actions.
use std::rc::Rc;

use nsh_base::{SelectItem, SelectValue};
use nsh_core::prelude::*;
use octarium_i18n::message::MessageId as T;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space, typography, weight};
use octarium_ui_kit::{
    button::{ButtonSize, ButtonTone, button},
    control::switch,
    input::select_trigger,
    row::setting_row,
    surface::spinner,
};

use super::panel::SettingsPanel;

#[derive(Clone)]
pub struct UpdateAction {
    pub label: T,
    pub run: Rc<dyn Fn()>,
}

#[derive(Clone, Default)]
pub enum UpdateStatus {
    #[default]
    Disabled,
    Idle,
    Checking,
    Current,
    Release {
        version: String,
        phase: ReleasePhase,
    },
    Offline,
    Failed,
}

#[derive(Clone, Copy)]
pub enum ReleasePhase {
    Available,
    Downloading,
    Ready,
    Opening,
    DownloadFailed,
}

impl UpdateStatus {
    fn busy(&self) -> bool {
        matches!(
            self,
            Self::Checking
                | Self::Release {
                    phase: ReleasePhase::Downloading | ReleasePhase::Opening,
                    ..
                }
        )
    }

    fn note(&self) -> T {
        match self {
            Self::Disabled => T::SettingsUpdatesDisabled,
            Self::Idle => T::SettingsUpdatesIdle,
            Self::Checking => T::SettingsUpdatesChecking,
            Self::Current => T::SettingsUpdatesCurrent,
            Self::Offline => T::SettingsUpdatesOffline,
            Self::Failed => T::SettingsUpdatesFailed,
            Self::Release { phase, .. } => match phase {
                ReleasePhase::Available => T::SettingsUpdatesAvailable,
                ReleasePhase::Downloading => T::SettingsUpdatesDownloading,
                ReleasePhase::Ready => T::SettingsUpdatesDmgReady,
                ReleasePhase::Opening => T::SettingsUpdatesOpeningDmg,
                ReleasePhase::DownloadFailed => T::SettingsUpdatesDmgFailed,
            },
        }
    }
}

#[derive(Clone, Default)]
pub struct UpdateView {
    pub status: UpdateStatus,
    pub automatic: bool,
    pub nightly_channel: Option<bool>,
    pub set_nightly_channel: Option<Rc<dyn Fn(bool)>>,
    pub last_success: Option<String>,
    pub check: Option<Rc<dyn Fn()>>,
    pub set_automatic: Option<Rc<dyn Fn(bool)>>,
    pub primary: Option<UpdateAction>,
    pub download_page: Option<UpdateAction>,
    pub remind: Option<UpdateAction>,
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
    let details = view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .child(
            text(move || copy.text(T::SettingsUpdates))
                .modern_type(typography::SETTINGS_TITLE)
                .font_weight(weight::EMPHASIS)
                .text_color(style::color(ColorRole::Text)),
        )
        .child(
            text(move || {
                updates.with(|model| match &model.status {
                    UpdateStatus::Release { version, .. } => {
                        copy.format(T::SettingsUpdatesAvailable, &[("version", version.clone())])
                    }
                    status => copy.text(status.note()),
                })
            })
            .modern_type(typography::SETTINGS_INTRO)
            .text_color(style::color(ColorRole::Muted)),
        )
        .child(dynamic(move || {
            let model = updates.get();
            let note = match model.status {
                UpdateStatus::Release {
                    phase: ReleasePhase::Available,
                    ..
                } => None,
                UpdateStatus::Release { .. } => Some(model.status.note()),
                _ => None,
            };
            view()
                .flex_col()
                .min_w(px(0.0))
                .gap(px(space::XS))
                .child(note.map(|note| {
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::XS))
                        .child(model.status.busy().then(|| spinner(12.0)))
                        .child(
                            text(move || copy.text(note))
                                .min_w(px(0.0))
                                .modern_type(typography::SETTINGS_NOTE)
                                .text_color(style::color(ColorRole::Muted)),
                        )
                }))
                .child(model.last_success.map(|time| {
                    text(move || copy.format(T::SettingsUpdatesLast, &[("time", time.clone())]))
                        .modern_type(typography::SETTINGS_NOTE)
                        .text_color(style::color(ColorRole::Quiet))
                }))
        }));
    let actions = view()
        .flex_col()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap(px(space::SM))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::SM))
                        .flex_shrink(0.0)
                        .child(dynamic(move || {
                            updates.with(|model| model.nightly_channel).map(|_| {
                                let expanded = signal(false);
                                style::settings_select()
                                    .items(|| {
                                        vec![
                                            SelectItem::new("stable", "Stable"),
                                            SelectItem::new("nightly", "Nightly"),
                                        ]
                                    })
                                    .value(move || {
                                        SelectValue::Controlled(Some(
                                            channel_key(
                                                updates.with(|model| model.nightly_channel),
                                            )
                                            .into(),
                                        ))
                                    })
                                    .disabled(move || {
                                        blocked.get()
                                            || updates.with(|model| {
                                                model.status.busy()
                                                    || model.set_nightly_channel.is_none()
                                            })
                                    })
                                    .accessibility_label(move || {
                                        Some(copy.text(T::SettingsUpdatesChannel).into())
                                    })
                                    .on_open_change(move |event: &nsh_base::SelectEvent| {
                                        if let nsh_base::SelectEvent::OpenChange(open, _) = event {
                                            expanded.set(*open);
                                        }
                                    })
                                    .on_change(move |value: &Option<SharedString>| {
                                        if blocked.get() {
                                            return;
                                        }
                                        let nightly = match value.as_deref() {
                                            Some("stable") => false,
                                            Some("nightly") => true,
                                            _ => return,
                                        };
                                        if let Some(set) = updates.with_untracked(|model| {
                                            model.set_nightly_channel.clone()
                                        }) {
                                            set(nightly);
                                        }
                                    })
                                    .trigger(
                                        select_trigger(
                                            "settings-2",
                                            move || {
                                                if updates.with(|model| model.nightly_channel)
                                                    == Some(true)
                                                {
                                                    "Nightly".into()
                                                } else {
                                                    "Stable".into()
                                                }
                                            },
                                            move || expanded.get(),
                                        )
                                        .disabled_style(
                                            move |s| {
                                                s.opacity(move || {
                                                    style::availability_opacity(
                                                        updates.with(|model| {
                                                            model.status.busy()
                                                                || model
                                                                    .set_nightly_channel
                                                                    .is_none()
                                                        }),
                                                        1.0,
                                                    )
                                                })
                                            },
                                        ),
                                    )
                            })
                        }))
                        .child(
                            button(ButtonTone::Secondary, ButtonSize::Default)
                                .accessibility_label(move || {
                                    Some(copy.text(T::SettingsUpdatesCheck).into())
                                })
                                .disabled_style(move |s| {
                                    s.opacity(move || {
                                        style::availability_opacity(
                                            updates.with(|model| {
                                                model.check.is_none() || model.status.busy()
                                            }),
                                            1.0,
                                        )
                                    })
                                })
                                .disabled(move || {
                                    blocked.get()
                                        || updates.with(|model| {
                                            model.check.is_none() || model.status.busy()
                                        })
                                })
                                .on_press(move || {
                                    if let Some(check) =
                                        updates.with_untracked(|model| model.check.clone())
                                    {
                                        check();
                                    }
                                })
                                .child(text(move || copy.text(T::SettingsUpdatesCheck))),
                        ),
                )
                .child({
                    let label = move || {
                        let id = updates.with(|model| {
                            model
                                .primary
                                .as_ref()
                                .map_or(T::SettingsUpdatesAction, |action| action.label)
                        });
                        copy.text(id)
                    };
                    button(ButtonTone::Primary, ButtonSize::Default)
                        .accessibility_label(move || Some(label().into()))
                        .disabled_style(move |s| {
                            s.opacity(move || {
                                style::availability_opacity(
                                    updates.with(|model| model.primary.is_none()),
                                    1.0,
                                )
                            })
                        })
                        .disabled(move || {
                            blocked.get() || updates.with(|model| model.primary.is_none())
                        })
                        .on_press(move || {
                            if let Some(action) =
                                updates.with_untracked(|model| model.primary.clone())
                            {
                                (action.run)();
                            }
                        })
                        .child(text(label))
                }),
        )
        .child(dynamic(move || {
            let model = updates.get();
            view().flex_row().flex_wrap().justify_end().children(
                [model.download_page, model.remind]
                    .into_iter()
                    .flatten()
                    .map(|action| {
                        let label = move || copy.text(action.label);
                        button(ButtonTone::Ghost, ButtonSize::Compact)
                            .accessibility_label(move || Some(label().into()))
                            .disabled_style(|s| s.opacity(1.0))
                            .disabled(move || blocked.get())
                            .on_press(move || (action.run)())
                            .child(text(label))
                    })
                    .collect::<Vec<_>>(),
            )
        }));
    let update_controls = view()
        .flex_col()
        .gap(px(space::SM))
        .py(px(dimension::SETTINGS_ROW_INSET_Y))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(dimension::SETTINGS_ROW_GAP))
                .style_when(
                    || window().width.0 <= dimension::SETTINGS_STACK_WINDOW,
                    |s| s.flex_col().items_stretch().gap(px(space::SM)),
                )
                .child(details)
                .child(actions),
        )
        .child(
            switch(
                move || updates.with(|model| model.automatic),
                move || blocked.get() || updates.with(|model| model.set_automatic.is_none()),
                move || copy.text(T::SettingsUpdatesAutomatic),
                move |enabled| {
                    if let Some(set) = updates.with_untracked(|model| model.set_automatic.clone()) {
                        set(enabled);
                    }
                },
            )
            .disabled_style(move |s| {
                s.opacity(move || {
                    style::availability_opacity(
                        updates.with(|model| model.set_automatic.is_none()),
                        1.0,
                    )
                })
            })
            .child(
                text(move || copy.text(T::SettingsUpdatesAutomatic))
                    .modern_type(typography::SETTINGS_ROW)
                    .text_color(style::color(ColorRole::Text)),
            ),
        );
    view()
        .flex_col()
        .child(panel.app_version.map(|version| {
            setting_row(
                || "Octarium".into(),
                None::<fn() -> String>,
                text(move || copy.format(T::SettingsAboutVersion, &[("version", version.into())]))
                    .modern_type(typography::SETTINGS_ROW)
                    .text_color(style::color(ColorRole::Muted)),
            )
            .border_b(px(dimension::BORDER))
            .border_b_color(style::color(ColorRole::SoftBorder))
        }))
        .child(update_controls)
}

fn channel_key(nightly: Option<bool>) -> &'static str {
    if nightly == Some(true) {
        "nightly"
    } else {
        "stable"
    }
}
