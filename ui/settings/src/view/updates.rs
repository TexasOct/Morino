//! Update presentation. The client owns validation, scheduling and actions.
use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId as T;
use octarium_ui_kit::{
    button::{ButtonSize, ButtonTone, button},
    control::{SegmentedOption, segmented_toggle, switch},
    row::setting_row,
    style::{self, ColorRole, ModernStyled, dimension, shape, space, typography, weight},
    surface::{brand_app_icon, edge_progress_bar, spinner},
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
                ReleasePhase::Downloading => T::SettingsUpdatesDownloadingVersion,
                ReleasePhase::Ready => T::SettingsUpdatesDmgReady,
                ReleasePhase::Opening => T::SettingsUpdatesOpeningDmg,
                ReleasePhase::DownloadFailed => T::SettingsUpdatesDmgFailed,
            },
        }
    }

    fn icon(&self) -> &'static str {
        match self {
            Self::Current => "circle-check",
            Self::Release {
                phase: ReleasePhase::Available | ReleasePhase::Ready,
                ..
            } => "import",
            Self::Offline | Self::Failed => "triangle-alert",
            Self::Release {
                phase: ReleasePhase::DownloadFailed,
                ..
            } => "triangle-alert",
            Self::Idle | Self::Disabled => "info",
            Self::Checking
            | Self::Release {
                phase: ReleasePhase::Downloading | ReleasePhase::Opening,
                ..
            } => "loader-circle",
        }
    }

    fn tone(&self) -> ColorRole {
        match self {
            Self::Current => ColorRole::Success,
            Self::Checking
            | Self::Release {
                phase: ReleasePhase::Available | ReleasePhase::Downloading | ReleasePhase::Opening,
                ..
            } => ColorRole::Accent,
            Self::Release {
                phase: ReleasePhase::Ready,
                ..
            } => ColorRole::Success,
            Self::Offline
            | Self::Failed
            | Self::Release {
                phase: ReleasePhase::DownloadFailed,
                ..
            } => ColorRole::Danger,
            Self::Idle | Self::Disabled => ColorRole::Muted,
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
    let app_version = panel.app_version;
    let copied = signal(false);
    let copy_seq = signal(0_u64);

    let version_pill = app_version.map(|version| {
        nsh_base::button()
            .test_id("settings-version-pill")
            .flex_row()
            .flex_shrink(1.0)
            .items_center()
            .gap(px(5.0))
            .max_w(percentage(1.0))
            .min_w(px(0.0))
            .overflow_hidden()
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(shape::CONTROL))
            .bg(style::color(ColorRole::Raised))
            .border(px(dimension::BORDER))
            .border_color(style::color(ColorRole::SoftBorder))
            .hover(|s| s.border_color(style::line_border()))
            .focus_visible(|s| s.border_color(style::color(ColorRole::Focus)))
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || blocked.get())
            .accessibility_label(move || {
                Some(
                    copy.format(T::SettingsVersionCopy, &[("version", version.into())])
                        .into(),
                )
            })
            .on_press(move || {
                if blocked.get() {
                    return;
                }
                drop(nsh_core::element::set_clipboard_text(version.to_owned()));
                let token = copy_seq.get_untracked().wrapping_add(1);
                copy_seq.set(token);
                copied.set(true);
                spawn(async move {
                    nsh_core::element::timer(Duration::from_millis(1500)).await;
                    if copy_seq.get_untracked() == token {
                        copied.try_set(false);
                    }
                });
            })
            .child(
                text(move || {
                    if copied.get() {
                        copy.text(T::SettingsVersionCopied)
                    } else {
                        version.to_owned()
                    }
                })
                .modern_type(typography::SETTINGS_NOTE)
                .font_family(style::typography::KEYBOARD_FAMILY)
                .tabular_nums()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .truncate()
                .style_when(
                    move || copied.get(),
                    |s| s.text_color(style::color(ColorRole::Success)),
                )
                .style_when(
                    move || !copied.get(),
                    |s| s.text_color(style::color(ColorRole::Muted)),
                ),
            )
            .child(
                style::icon("check")
                    .w(px(11.0))
                    .h(px(11.0))
                    .flex_none()
                    .text_color(style::color(ColorRole::Success))
                    .style_when(move || !copied.get(), |s| s.hidden()),
            )
            .child(
                style::icon("copy")
                    .w(px(11.0))
                    .h(px(11.0))
                    .flex_none()
                    .text_color(style::color(ColorRole::Quiet))
                    .style_when(move || copied.get(), |s| s.hidden()),
            )
    });

    let status_line = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(space::XS))
        .min_w(px(0.0))
        .child(dynamic(move || {
            updates.with(|model| {
                let busy = model.status.busy();
                let icon_name = model.status.icon();
                let tone = model.status.tone();
                if busy {
                    view()
                        .flex_none()
                        .text_color(style::color(tone))
                        .child(spinner(12.0))
                        .into_element()
                } else {
                    style::icon(icon_name)
                        .w(px(12.0))
                        .h(px(12.0))
                        .flex_none()
                        .text_color(style::color(tone))
                        .into_element()
                }
            })
        }))
        .child(
            text(move || {
                updates.with(|model| match &model.status {
                    UpdateStatus::Release { version, phase } => match phase {
                        ReleasePhase::Available => copy
                            .format(T::SettingsUpdatesAvailable, &[("version", version.clone())]),
                        ReleasePhase::Downloading => copy.format(
                            T::SettingsUpdatesDownloadingVersion,
                            &[("version", version.clone())],
                        ),
                        ReleasePhase::Ready => copy.text(T::SettingsUpdatesDmgReady),
                        ReleasePhase::Opening => copy.text(T::SettingsUpdatesOpeningDmg),
                        ReleasePhase::DownloadFailed => copy.text(T::SettingsUpdatesDmgFailed),
                    },
                    status => copy.text(status.note()),
                })
            })
            .modern_type(typography::SETTINGS_NOTE)
            .text_color(move || updates.with(|model| style::color(model.status.tone())))
            .min_w(px(0.0))
            .truncate(),
        )
        .child(dynamic(move || {
            let model = updates.get();
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(space::XS))
                .children(
                    [model.download_page, model.remind]
                        .into_iter()
                        .flatten()
                        .map(|action| {
                            let label = move || copy.text(action.label);
                            button(ButtonTone::Ghost, ButtonSize::Compact)
                                .min_h(px(20.0))
                                .px(px(space::XS))
                                .text_color(style::color(ColorRole::Muted))
                                .accessibility_label(move || Some(label().into()))
                                .disabled_style(|s| s.opacity(1.0))
                                .disabled(move || blocked.get())
                                .on_press(move || (action.run)())
                                .child(
                                    text(label)
                                        .modern_type(typography::SETTINGS_NOTE)
                                        .underline(),
                                )
                        })
                        .collect::<Vec<_>>(),
                )
        }));

    let action_button = dynamic(move || {
        let model = updates.get();
        if let Some(action) = model.primary {
            let is_cancel = matches!(
                model.status,
                UpdateStatus::Release {
                    phase: ReleasePhase::Downloading,
                    ..
                }
            );
            let is_opening = matches!(
                model.status,
                UpdateStatus::Release {
                    phase: ReleasePhase::Opening,
                    ..
                }
            );
            let tone = if is_cancel {
                ButtonTone::Secondary
            } else {
                ButtonTone::Primary
            };
            let icon_name = match model.status {
                UpdateStatus::Release {
                    phase: ReleasePhase::Downloading,
                    ..
                } => "close",
                UpdateStatus::Release {
                    phase: ReleasePhase::Ready,
                    ..
                } => "refresh-cw",
                UpdateStatus::Release {
                    phase: ReleasePhase::Available,
                    ..
                } => "import",
                UpdateStatus::Release {
                    phase: ReleasePhase::DownloadFailed,
                    ..
                } => "external-link",
                _ => "refresh-cw",
            };
            let label = move || copy.text(action.label);
            let run = action.run;
            button(tone, ButtonSize::Default)
                .test_id("settings-update-action")
                .flex_none()
                .accessibility_label(move || Some(label().into()))
                .disabled_style(move |s| {
                    s.opacity(move || style::availability_opacity(is_opening, 1.0))
                })
                .disabled(move || blocked.get() || is_opening)
                .on_press(move || {
                    if !blocked.get() && !is_opening {
                        run();
                    }
                })
                .child(if is_opening {
                    view().flex_none().child(spinner(13.0)).into_element()
                } else {
                    style::icon(icon_name)
                        .w(px(13.0))
                        .h(px(13.0))
                        .flex_none()
                        .into_element()
                })
                .child(text(label))
                .into_element()
        } else {
            let checking = matches!(model.status, UpdateStatus::Checking);
            let unavailable = model.check.is_none() || checking;
            let label_id = match model.status {
                UpdateStatus::Checking => T::SettingsUpdatesChecking,
                UpdateStatus::Offline | UpdateStatus::Failed => T::SettingsUpdatesRetry,
                _ => T::SettingsUpdatesCheck,
            };
            let label = move || copy.text(label_id);
            button(ButtonTone::Secondary, ButtonSize::Default)
                .test_id("settings-update-action")
                .flex_none()
                .accessibility_label(move || Some(label().into()))
                .disabled_style(move |s| {
                    s.opacity(move || style::availability_opacity(unavailable, 1.0))
                })
                .disabled(move || blocked.get() || unavailable)
                .on_press(move || {
                    if !blocked.get()
                        && let Some(check) = updates.with_untracked(|model| model.check.clone())
                    {
                        check();
                    }
                })
                .child(if checking {
                    view().flex_none().child(spinner(13.0)).into_element()
                } else {
                    style::icon("refresh-cw")
                        .w(px(13.0))
                        .h(px(13.0))
                        .flex_none()
                        .into_element()
                })
                .child(text(label))
                .into_element()
        }
    });

    let hero = view()
        .relative()
        .overflow_hidden()
        .test_id("settings-about-hero")
        .flex_row()
        .items_center()
        .gap(px(space::MD))
        .py(px(dimension::SETTINGS_ROW_INSET_Y))
        .style_when(
            || window().width.0 <= dimension::SETTINGS_STACK_WINDOW,
            |s| s.flex_col().items_stretch().gap(px(space::SM)),
        )
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap(px(space::MD))
                .child(brand_app_icon(36.0))
                .child(
                    view()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(4.0))
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .w_full()
                                .gap(px(space::SM))
                                .min_w(px(0.0))
                                .child(
                                    text("Morino")
                                        .modern_type(typography::SETTINGS_TITLE)
                                        .font_weight(weight::STRONG)
                                        .text_color(style::color(ColorRole::Text)),
                                )
                                .child(version_pill),
                        )
                        .child(status_line),
                ),
        )
        .child(
            view()
                .flex_row()
                .flex_none()
                .items_center()
                .justify_end()
                .child(action_button),
        )
        .child(edge_progress_bar(
            move || updates.with(|model| model.status.busy()),
            Some("settings-update-edge-progress"),
        ));

    let channel_row = when(
        move || updates.with(|model| model.nightly_channel.is_some()),
        move || {
            let unavailable = move || {
                updates.with(|model| model.status.busy() || model.set_nightly_channel.is_none())
            };
            view()
                .border_t(px(dimension::BORDER))
                .border_color(style::color(ColorRole::SoftBorder))
                .child(setting_row(
                    move || copy.text(T::SettingsUpdatesChannel),
                    None::<fn() -> String>,
                    segmented_toggle(
                        vec![
                            SegmentedOption {
                                icon: "circle-check",
                                label: Rc::new(move || copy.text(T::SettingsUpdatesStable)),
                                test_id: "settings-update-channel-stable",
                            },
                            SegmentedOption {
                                icon: "moon",
                                label: Rc::new(move || copy.text(T::SettingsUpdatesNightly)),
                                test_id: "settings-update-channel-nightly",
                            },
                        ],
                        move || {
                            usize::from(updates.with(|model| model.nightly_channel == Some(true)))
                        },
                        move || blocked.get(),
                        unavailable,
                        move |index| {
                            if let Some(set) =
                                updates.with_untracked(|model| model.set_nightly_channel.clone())
                            {
                                set(index == 1);
                            }
                        },
                        "settings-update-channel",
                    ),
                ))
        },
    );

    let automatic_row = view()
        .border_t(px(dimension::BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
        .py(px(dimension::SETTINGS_ROW_INSET_Y))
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
        .child(hero)
        .child(channel_row)
        .child(automatic_row)
}
