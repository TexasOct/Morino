//! The update prompt lives immediately above the shared archive/settings row.
use super::*;
use crate::updates::{Status, Updates};
use octarium_ui_component::button::{ButtonSize, ButtonTone, labeled_button};
use octarium_ui_theme::style::space;

pub(super) fn banner(copy: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>) -> impl IntoElement {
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
        let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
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
        let later = service.clone();
        let can_remind = !matches!(phase, Status::Opening(_) | Status::Downloading(_));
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
                .accessibility_label(move || Some(tr(label).into()))
                .on_press(move || {
                    if has_dmg {
                        service.open_dmg(id);
                    } else {
                        service.perform_primary_action(id, |url| drop(open_url(url.to_string())));
                    }
                })
                .child(text(move || tr(label)))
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
                .accessibility_label(move || Some(tr(T::SettingsUpdatesOpen).into()))
                .on_press(move || {
                    service.perform_primary_action(id, |url| drop(open_url(url.to_string())));
                })
                .child(text(move || tr(T::SettingsUpdatesOpen)))
        });
        view()
            .flex_col()
            .gap(px(space::XS))
            .py(px(space::XS))
            .min_w(px(0.0))
            .child(
                text(move || {
                    copy.with(|i| {
                        i.borrow_mut().tr(
                            T::SettingsUpdatesAvailable,
                            &[("version", UiValue::Text(version.clone()))],
                        )
                    })
                })
                .font_weight(weight::STRONG),
            )
            .child(
                note.map(|note| text(move || tr(note)).text_color(style::color(ColorRole::Quiet))),
            )
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(space::XS))
                    .child(primary.map(|(label, icon, tone)| {
                        labeled_button(tone, ButtonSize::Compact, icon)
                            .accessibility_label(move || Some(tr(label).into()))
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
                                    service.perform_primary_action(id, |url| {
                                        drop(open_url(url.to_string()))
                                    });
                                }
                            })
                            .child(text(move || tr(label)))
                    }))
                    .child(can_remind.then(|| {
                        labeled_button(ButtonTone::Ghost, ButtonSize::Compact, "clock")
                            .accessibility_label(move || Some(tr(T::SettingsUpdatesLater).into()))
                            .on_press(move || later.remind_later(id))
                            .child(text(move || tr(T::SettingsUpdatesLater)))
                    }))
                    .child(fallback)
                    .child(manual_image),
            )
            .into_element()
    })
    .into_element()
}
