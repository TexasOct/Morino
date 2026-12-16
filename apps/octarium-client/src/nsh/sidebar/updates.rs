//! Update prompt banner mounted above the sidebar footer.
use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::button::{ButtonSize, ButtonTone, icon_button, labeled_button};
use octarium_ui_kit::style::{self, ColorRole, dimension, shape, space, weight};

use super::tr;
use crate::{
    nsh::app::Locale,
    updates::{Status, Updates},
};

pub(super) fn banner(copy: Locale) -> impl IntoElement {
    let Some(service) = use_context::<Updates>() else {
        return view().into_element();
    };
    let initial = service.snapshot();
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "ota-preview")
    ))]
    let install = use_context::<crate::nsh::install_exit::InstallAction>();
    if matches!(initial.status, Status::Disabled) {
        return view().into_element();
    }
    let status = signal_with(initial.status, SignalEquals::Never);
    let mut changes = service.subscribe();
    spawn(async move {
        loop {
            status.set(changes.borrow_and_update().status.clone());
            if changes.changed().await.is_err() {
                break;
            }
        }
    });
    dynamic(move || {
        use MessageId as T;
        let (candidate, note) = match status.get() {
            Status::Available(c) => (c, None),
            Status::Downloading(c) => (c, Some(T::SettingsUpdatesDownloading)),
            Status::Ready(c) => (c, Some(T::SettingsUpdatesDmgReady)),
            Status::Opening(c) => (c, Some(T::SettingsUpdatesOpeningDmg)),
            Status::DownloadFailed(c) => (c, Some(T::SettingsUpdatesDmgFailed)),
            _ => return view().into_element(),
        };
        let id = candidate.id;
        let phase = status.get_untracked();
        let build = candidate.build;
        let mut version = candidate.version.to_string();
        if let Some(build) = build {
            version = format!("{version} ({build})");
        }
        let service = service.clone();
        #[cfg(all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "ota-preview")
        ))]
        let install = install
            .clone()
            .filter(|_| matches!(phase, Status::Ready(_)) && service.can_install());
        let primary = match phase {
            Status::Downloading(_) => {
                Some((T::SettingsUpdatesCancelDownload, "x", ButtonTone::Secondary))
            }
            #[cfg(all(
                target_os = "macos",
                target_arch = "aarch64",
                not(feature = "ota-preview")
            ))]
            Status::Opening(_) if service.can_cancel_install(id) => {
                Some((T::SettingsUpdatesCancelInstall, "x", ButtonTone::Secondary))
            }
            Status::Opening(_) => None,
            #[cfg(all(
                target_os = "macos",
                target_arch = "aarch64",
                not(feature = "ota-preview")
            ))]
            Status::Ready(_) if install.is_some() => Some((
                T::SettingsUpdatesInstallRestart,
                "download",
                ButtonTone::Primary,
            )),
            Status::Ready(_) if candidate.has_dmg() => Some((
                T::SettingsUpdatesOpenDmg,
                "external-link",
                ButtonTone::Primary,
            )),
            Status::Ready(_) if candidate.can_open_page() => {
                Some((T::SettingsUpdatesOpen, "external-link", ButtonTone::Primary))
            }
            Status::Ready(_) => None,
            _ if service.can_download(&candidate) => {
                Some((T::SettingsUpdatesDownload, "download", ButtonTone::Primary))
            }
            _ if candidate.can_open_page() => {
                Some((T::SettingsUpdatesOpen, "external-link", ButtonTone::Primary))
            }
            _ => None,
        };
        let dismiss = service.clone();
        let closable = !matches!(phase, Status::Opening(_) | Status::Downloading(_));
        #[cfg(all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "ota-preview")
        ))]
        let manual_image = install.is_some().then(|| {
            let service = service.clone();
            let has_dmg = candidate.has_dmg();
            let label = if has_dmg {
                T::SettingsUpdatesOpenDmg
            } else {
                T::SettingsUpdatesOpen
            };
            labeled_button(ButtonTone::Ghost, ButtonSize::Compact, "external-link")
                .accessibility_label(move || Some(tr(copy, label).into()))
                .on_press(move || {
                    if has_dmg {
                        service.open_dmg(id);
                    } else {
                        service.perform_primary_action(id, |url| drop(open_url(url.to_string())));
                    }
                })
                .child(text(move || tr(copy, label)))
                .into_element()
        });
        #[cfg(not(all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "ota-preview")
        )))]
        let manual_image = None::<AnyElement>;
        let fallback = (matches!(phase, Status::DownloadFailed(_))
            && service.can_download(&candidate))
        .then(|| {
            let service = service.clone();
            labeled_button(ButtonTone::Ghost, ButtonSize::Compact, "external-link")
                .accessibility_label(move || Some(tr(copy, T::SettingsUpdatesOpen).into()))
                .on_press(move || {
                    service.perform_primary_action(id, |url| drop(open_url(url.to_string())));
                })
                .child(text(move || tr(copy, T::SettingsUpdatesOpen)))
        });
        let mut secondary: Vec<AnyElement> = Vec::new();
        if let Some(button) = fallback {
            secondary.push(button.into_element());
        }
        if let Some(button) = manual_image {
            secondary.push(button);
        }
        view()
            .flex_col()
            .gap(px(space::XS))
            .mx(px(dimension::PROJECT_LIST_INSET_X))
            .mb(px(space::XS))
            .p(px(space::SM))
            .rounded(px(shape::CARD))
            .bg(style::wash_surface())
            .border(px(dimension::BORDER))
            .border_color(style::line_border())
            .min_w(px(0.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(space::SM))
                    .child(
                        view().flex_1().min_w(px(0.0)).child(
                            text(move || {
                                copy.with(|i| {
                                    i.borrow_mut().tr(
                                        T::SettingsUpdatesAvailable,
                                        &[("version", UiValue::Text(version.clone()))],
                                    )
                                })
                            })
                            .font_weight(weight::STRONG)
                            .truncate(),
                        ),
                    )
                    .child(closable.then(|| {
                        icon_button(ButtonTone::Ghost, ButtonSize::Compact, "x")
                            .accessibility_label(move || {
                                Some(tr(copy, T::SettingsUpdatesDismiss).into())
                            })
                            .on_press(move || dismiss.remind_later(id))
                    })),
            )
            .child(note.map(|note| {
                text(move || tr(copy, note))
                    .truncate()
                    .text_color(style::color(ColorRole::Quiet))
            }))
            .child(primary.map(|(label, icon, tone)| {
                labeled_button(tone, ButtonSize::Compact, icon)
                    .accessibility_label(move || Some(tr(copy, label).into()))
                    .on_press(move || match label {
                        #[cfg(all(
                            target_os = "macos",
                            target_arch = "aarch64",
                            not(feature = "ota-preview")
                        ))]
                        T::SettingsUpdatesCancelInstall => service.cancel_install(id),
                        #[cfg(all(
                            target_os = "macos",
                            target_arch = "aarch64",
                            not(feature = "ota-preview")
                        ))]
                        T::SettingsUpdatesInstallRestart => {
                            if let Some(install) = &install {
                                (install.0)(id);
                            }
                        }
                        T::SettingsUpdatesCancelDownload => service.cancel_download(id),
                        T::SettingsUpdatesOpenDmg => {
                            service.open_dmg(id);
                        }
                        T::SettingsUpdatesDownload => {
                            service.download_dmg(id);
                        }
                        _ => {
                            service
                                .perform_primary_action(id, |url| drop(open_url(url.to_string())));
                        }
                    })
                    .w_full()
                    .child(text(move || tr(copy, label)).truncate())
            }))
            .child((!secondary.is_empty()).then(|| {
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(space::XS))
                    .children(secondary)
                    .into_element()
            }))
            .into_element()
    })
    .into_element()
}
