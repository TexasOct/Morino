//! Update presentation. The client owns validation, scheduling and actions.
use std::{rc::Rc, time::Duration};

use morino_i18n::message::MessageId;
use morino_ui_kit::{
    button::{ButtonSize, ButtonTone, button},
    control::{SegmentedOption, segmented_toggle, switch},
    style::{self, ColorRole, ModernStyled, space, typography::KEYBOARD_FAMILY, weight},
    surface::{EdgeProgress, brand_app_icon, edge_progress_bar, spinner},
};
use nsh_core::prelude::*;

use super::panel::SettingsPanel;
use crate::style::{
    dimension::{SETTINGS_ROW_INSET_Y, SETTINGS_STACK_WINDOW},
    typography::{self, SETTINGS_ROW},
};

#[derive(Clone)]
pub struct UpdateAction {
    pub label: morino_i18n::message::MessageRef,
    pub run: Rc<dyn Fn()>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UpdateProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

impl UpdateProgress {
    pub fn ratio(&self) -> Option<f32> {
        let total = self.total_bytes.filter(|&n| n > 0)?;
        if self.downloaded_bytes == 0 {
            return None;
        }
        Some((self.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }

    pub fn percent(&self) -> Option<u8> {
        self.ratio().map(|ratio| (ratio * 100.0).round() as u8)
    }
}

fn format_size_with_unit(bytes: u64, divisor: f64, decimals: bool) -> String {
    let value = bytes as f64 / divisor;
    if decimals {
        format!("{value:.1}")
    } else {
        format!("{}", value.round() as u64)
    }
}

fn format_transfer(progress: UpdateProgress) -> Option<(String, Option<String>)> {
    if progress.downloaded_bytes == 0 {
        return None;
    }
    if let Some(total) = progress.total_bytes.filter(|&n| n > 0) {
        let (unit, divisor, decimals) = if total >= 1024 * 1024 * 1024 {
            ("GB", (1024.0 * 1024.0 * 1024.0), true)
        } else if total >= 1024 * 1024 {
            ("MB", (1024.0 * 1024.0), true)
        } else if total >= 1024 {
            ("KB", 1024.0, false)
        } else {
            ("B", 1.0, false)
        };
        let done = format_size_with_unit(progress.downloaded_bytes.min(total), divisor, decimals);
        let total_str = format_size_with_unit(total, divisor, decimals);
        let pct = progress.percent().map(|p| format!("{p}%"));
        Some((format!("{done} / {total_str} {unit}"), pct))
    } else {
        let (unit, divisor, decimals) = if progress.downloaded_bytes >= 1024 * 1024 * 1024 {
            ("GB", (1024.0 * 1024.0 * 1024.0), true)
        } else if progress.downloaded_bytes >= 1024 * 1024 {
            ("MB", (1024.0 * 1024.0), true)
        } else if progress.downloaded_bytes >= 1024 {
            ("KB", 1024.0, false)
        } else {
            ("B", 1.0, false)
        };
        Some((
            format!(
                "{} {unit}",
                format_size_with_unit(progress.downloaded_bytes, divisor, decimals)
            ),
            None,
        ))
    }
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

    fn shows_spinner(&self) -> bool {
        matches!(
            self,
            Self::Checking
                | Self::Release {
                    phase: ReleasePhase::Opening,
                    ..
                }
        )
    }

    fn edge_progress(&self, progress: Option<UpdateProgress>) -> EdgeProgress {
        match self {
            Self::Checking
            | Self::Release {
                phase: ReleasePhase::Opening,
                ..
            } => EdgeProgress::Indeterminate,
            Self::Release {
                phase: ReleasePhase::Downloading,
                ..
            } => progress
                .and_then(|p| p.ratio())
                .map_or(EdgeProgress::Indeterminate, EdgeProgress::Determinate),
            _ => EdgeProgress::Idle,
        }
    }

    fn note(&self) -> morino_i18n::message::MessageRef {
        match self {
            Self::Disabled => MessageId::SettingsUpdatesDisabled.into(),
            Self::Idle => MessageId::SettingsUpdatesIdle.into(),
            Self::Checking => MessageId::SettingsUpdatesChecking.into(),
            Self::Current => MessageId::SettingsUpdatesCurrent.into(),
            Self::Offline => MessageId::SettingsUpdatesOffline.into(),
            Self::Failed => MessageId::SettingsUpdatesFailed.into(),
            Self::Release { phase, .. } => match phase {
                ReleasePhase::Available => MessageId::SettingsUpdatesAvailable.into(),
                ReleasePhase::Downloading => MessageId::SettingsUpdatesDownloadingVersion.into(),
                ReleasePhase::Ready => MessageId::SettingsUpdatesReadyVersion.into(),
                ReleasePhase::Opening => MessageId::SettingsUpdatesOpeningVersion.into(),
                ReleasePhase::DownloadFailed => MessageId::SettingsUpdatesFailedVersion.into(),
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
            Self::Release {
                phase: ReleasePhase::Downloading,
                ..
            } => "download",
            Self::Checking
            | Self::Release {
                phase: ReleasePhase::Opening,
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
    pub progress: Option<UpdateProgress>,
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
        let a11y_version = Rc::clone(&version);
        let press_version = Rc::clone(&version);
        nsh_base::button()
            .test_id("settings-version-pill")
            .flex_row()
            .flex_shrink(1.0)
            .items_center()
            .gap(px(5.0))
            .max_w(percentage(1.0))
            .min_w(px(0.0))
            .overflow_hidden()
            .px(px(9.0))
            .py(px(2.0))
            .style_when(
                || style::is_touch_layout() && !cfg!(target_os = "ios"),
                |s| s.min_h(px(32.0)).px(px(10.0)).py(px(4.0)),
            )
            .style_when(
                || cfg!(target_os = "ios"),
                |s| s.min_h(px(24.0)).px(px(8.0)).py(px(2.0)),
            )
            .hit_slop(nsh_core::EdgeInsets {
                top: px(8.0),
                right: px(4.0),
                bottom: px(8.0),
                left: px(4.0),
            })
            .rounded_full()
            .border(px(0.5))
            .border_color(style::surface_border())
            .shadow(style::glass_pill_shadows())
            .style_when(dark, |s| s.shadow(style::glass_pill_shadows_for(true)))
            .bg(style::color(ColorRole::Raised))
            .hover(|s| s.bg(style::wash_surface()))
            .focus_visible(|s| s.bg(style::focus_surface()))
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || blocked.get())
            .accessibility_label(move || {
                Some(
                    copy.format(
                        crate::i18n::SettingsMessage::SettingsVersionCopy,
                        &[("version", a11y_version.as_ref().into())],
                    )
                    .into(),
                )
            })
            .on_press(move || {
                if blocked.get() {
                    return;
                }
                drop(nsh_core::element::set_clipboard_text(
                    press_version.to_string(),
                ));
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
                        copy.text(crate::i18n::SettingsMessage::SettingsVersionCopied)
                    } else {
                        version.to_string()
                    }
                })
                .modern_type(typography::SETTINGS_NOTE)
                .font_family(KEYBOARD_FAMILY)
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
        .test_id("settings-update-status-line")
        .flex_row()
        .items_center()
        .gap(px(space::XS))
        .min_w(px(0.0))
        .style_when(
            move || {
                !updates.with(|model| {
                    matches!(
                        model.status,
                        UpdateStatus::Release {
                            phase: ReleasePhase::Downloading,
                            ..
                        }
                    )
                })
            },
            |s| s.flex_wrap(),
        )
        .child(dynamic(move || {
            updates.with(|model| {
                let shows_spinner = model.status.shows_spinner();
                let icon_name = model.status.icon();
                let tone = model.status.tone();
                if shows_spinner {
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
                        ReleasePhase::Available => copy.format(
                            MessageId::SettingsUpdatesAvailable,
                            &[("version", version.clone())],
                        ),
                        ReleasePhase::Downloading => copy.format(
                            MessageId::SettingsUpdatesDownloadingVersion,
                            &[("version", version.clone())],
                        ),
                        ReleasePhase::Ready => copy.format(
                            MessageId::SettingsUpdatesReadyVersion,
                            &[("version", version.clone())],
                        ),
                        ReleasePhase::Opening => copy.format(
                            MessageId::SettingsUpdatesOpeningVersion,
                            &[("version", version.clone())],
                        ),
                        ReleasePhase::DownloadFailed => copy.format(
                            MessageId::SettingsUpdatesFailedVersion,
                            &[("version", version.clone())],
                        ),
                    },
                    status => copy.text(status.note()),
                })
            })
            .modern_type(typography::SETTINGS_NOTE)
            .text_color(move || updates.with(|model| style::color(model.status.tone())))
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .truncate(),
        )
        .child(dynamic(move || {
            let meta = updates.with(|model| {
                if matches!(
                    model.status,
                    UpdateStatus::Release {
                        phase: ReleasePhase::Downloading,
                        ..
                    }
                ) {
                    model.progress.and_then(format_transfer)
                } else {
                    None
                }
            });
            let Some((size_text, pct_text)) = meta else {
                return view().hidden().into_element();
            };
            let mut row = view()
                .test_id("settings-update-progress-meta")
                .flex_row()
                .flex_none()
                .items_center()
                .gap(px(4.0))
                .pl(px(space::XXS))
                .child(
                    text(size_text)
                        .modern_type(typography::SETTINGS_NOTE)
                        .font_family(KEYBOARD_FAMILY)
                        .tabular_nums()
                        .text_color(style::color(ColorRole::Quiet)),
                );
            if let Some(pct) = pct_text {
                row = row
                    .child(
                        text("·")
                            .modern_type(typography::SETTINGS_NOTE)
                            .text_color(style::color(ColorRole::Quiet)),
                    )
                    .child(
                        text(pct)
                            .modern_type(typography::SETTINGS_NOTE)
                            .font_family(KEYBOARD_FAMILY)
                            .tabular_nums()
                            .font_weight(weight::MEDIUM)
                            .text_color(style::color(ColorRole::Text)),
                    );
            }
            row.into_element()
        }))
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
            let icon_name = match action.label {
                morino_i18n::message::MessageRef::Core(
                    MessageId::SettingsUpdatesCancelDownload,
                ) => "close",
                morino_i18n::message::MessageRef::Core(MessageId::SettingsUpdatesOpen) => {
                    "external-link"
                }
                morino_i18n::message::MessageRef::Core(
                    MessageId::SettingsUpdatesInstallRestart,
                ) => "arrow-up",
                _ => "refresh-cw",
            };
            let label = move || copy.text(action.label);
            let run = action.run;
            button(tone, ButtonSize::Default)
                .rounded_full()
                .px(px(if cfg!(target_os = "ios") { 12.0 } else { 14.0 }))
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
            if super::navigation::mobile_pruned() && model.check.is_none() {
                return view().hidden().into_element();
            }
            let checking = matches!(model.status, UpdateStatus::Checking);
            let unavailable = model.check.is_none() || checking;
            let label_id: morino_i18n::message::MessageRef = match model.status {
                UpdateStatus::Checking => MessageId::SettingsUpdatesChecking.into(),
                UpdateStatus::Offline | UpdateStatus::Failed => {
                    crate::i18n::SettingsMessage::SettingsUpdatesRetry.into()
                }
                _ => MessageId::SettingsUpdatesCheck.into(),
            };
            let label = move || copy.text(label_id);
            button(ButtonTone::Secondary, ButtonSize::Default)
                .rounded_full()
                .px(px(14.0))
                .border(px(0.5))
                .border_color(style::surface_border())
                .shadow(style::glass_pill_shadows())
                .style_when(dark, |s| s.shadow(style::glass_pill_shadows_for(true)))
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

    let pruned = super::navigation::mobile_pruned();
    let hide_status_line = cfg!(target_os = "ios");
    let show_status_line = move || {
        !hide_status_line
            && (!pruned
                || updates.with(|model| {
                    !matches!(model.status, UpdateStatus::Disabled)
                        || model.check.is_some()
                        || model.primary.is_some()
                }))
    };
    let show_action_slot =
        move || !pruned || updates.with(|model| model.primary.is_some() || model.check.is_some());
    let hero = view()
        .relative()
        .overflow_hidden()
        .test_id("settings-about-hero")
        .flex_row()
        .items_center()
        .gap(px(space::MD))
        .pt(px(SETTINGS_ROW_INSET_Y))
        .pb(px(SETTINGS_ROW_INSET_Y + 4.0))
        .style_when(
            move || !hide_status_line && window().width.0 <= SETTINGS_STACK_WINDOW,
            |s| s.flex_col().items_stretch().gap(px(space::SM)),
        )
        .style_when(move || hide_status_line, |s| s.gap(px(space::SM)))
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
                                .style_when(
                                    move || hide_status_line,
                                    |s| s.flex_col().items_start().gap(px(4.0)),
                                )
                                .child(
                                    text("Morino")
                                        .flex_none()
                                        .modern_type(typography::SETTINGS_TITLE)
                                        .font_weight(weight::STRONG)
                                        .text_color(style::color(ColorRole::Text)),
                                )
                                .child(version_pill),
                        )
                        .child(status_line.style_when(move || !show_status_line(), |s| s.hidden())),
                ),
        )
        .child(
            view()
                .flex_row()
                .flex_none()
                .items_center()
                .justify_end()
                .style_when(move || !show_action_slot(), |s| s.hidden())
                .child(action_button),
        )
        .child(edge_progress_bar(
            move || updates.with(|model| model.status.edge_progress(model.progress)),
            6.0,
            0.0,
            Some("settings-update-edge-progress"),
            Some("settings-update-edge-progress-fill"),
        ));

    let channel_row = when(
        move || updates.with(|model| model.nightly_channel.is_some()),
        move || {
            let unavailable = move || {
                updates.with(|model| model.status.busy() || model.set_nightly_channel.is_none())
            };
            view()
                .test_id("settings-update-channel-row")
                .flex_col()
                .child(crate::style::settings_hairline())
                .child(crate::style::setting_row(
                    move || copy.text(crate::i18n::SettingsMessage::SettingsUpdatesChannel),
                    None::<fn() -> String>,
                    segmented_toggle(
                        vec![
                            SegmentedOption {
                                icon: "circle-check",
                                label: Rc::new(move || {
                                    copy.text(crate::i18n::SettingsMessage::SettingsUpdatesStable)
                                }),
                                test_id: "settings-update-channel-stable",
                            },
                            SegmentedOption {
                                icon: "moon",
                                label: Rc::new(move || {
                                    copy.text(crate::i18n::SettingsMessage::SettingsUpdatesNightly)
                                }),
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
        .pt(px(SETTINGS_ROW_INSET_Y))
        .pb(px(SETTINGS_ROW_INSET_Y + 4.0))
        .child(
            switch(
                move || updates.with(|model| model.automatic),
                move || blocked.get() || updates.with(|model| model.set_automatic.is_none()),
                move || copy.text(crate::i18n::SettingsMessage::SettingsUpdatesAutomatic),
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
                text(move || copy.text(crate::i18n::SettingsMessage::SettingsUpdatesAutomatic))
                    .modern_type(SETTINGS_ROW)
                    .text_color(style::color(ColorRole::Text)),
            ),
        );

    view().flex_col().child(hero).child(channel_row).child(
        view()
            .flex_col()
            .child(crate::style::settings_hairline())
            .child(automatic_row)
            .style_when(
                move || pruned && updates.with(|model| model.set_automatic.is_none()),
                |s| s.hidden(),
            ),
    )
}
