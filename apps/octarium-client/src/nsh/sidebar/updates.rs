//! Update prompt banner mounted above the sidebar footer.
use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::{
    button::{ButtonSize, ButtonTone, icon_button, labeled_button},
    style::{self, ColorRole, dimension, shape, space, weight},
};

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
    #[cfg(target_os = "macos")]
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
        let (candidate, note) = match status.get() {
            Status::Available(c) => (c, None),
            Status::Downloading(c, _) => (c, Some(MessageId::SettingsUpdatesDownloading)),
            Status::Ready(c) => (c, Some(MessageId::SettingsUpdatesDmgReady)),
            Status::Opening(c) => (c, Some(MessageId::SettingsUpdatesOpeningDmg)),
            Status::DownloadFailed(c) => (c, Some(MessageId::SettingsUpdatesDmgFailed)),
            _ => return view().into_element(),
        };
        let id = candidate.id;
        let phase = status.get_untracked();
        let version = candidate.version.to_string();
        let service = service.clone();
        #[cfg(target_os = "macos")]
        let install = install
            .clone()
            .filter(|_| matches!(phase, Status::Ready(_)) && service.can_install());
        let primary = match phase {
            Status::Downloading(..) => Some((
                MessageId::SettingsUpdatesCancelDownload,
                "x",
                ButtonTone::Secondary,
            )),
            Status::Opening(_) => None,
            #[cfg(target_os = "macos")]
            Status::Ready(_) if install.is_some() => Some((
                MessageId::SettingsUpdatesInstallRestart,
                "download",
                ButtonTone::Primary,
            )),
            Status::Ready(_) if candidate.can_open_page() => Some((
                MessageId::SettingsUpdatesOpen,
                "external-link",
                ButtonTone::Primary,
            )),
            Status::Ready(_) => None,
            _ if service.can_download(&candidate) => Some((
                MessageId::SettingsUpdatesDownload,
                "download",
                ButtonTone::Primary,
            )),
            _ if candidate.can_open_page() => Some((
                MessageId::SettingsUpdatesOpen,
                "external-link",
                ButtonTone::Primary,
            )),
            _ => None,
        };
        let dismiss = service.clone();
        let closable = !matches!(phase, Status::Opening(_) | Status::Downloading(..));
        let manual_page = (matches!(phase, Status::Ready(_))
            && cfg!(target_os = "macos")
            && candidate.can_open_page())
        .then(|| {
            let service = service.clone();
            labeled_button(ButtonTone::Ghost, ButtonSize::Compact, "external-link")
                .accessibility_label(move || Some(tr(copy, MessageId::SettingsUpdatesOpen).into()))
                .on_press(move || {
                    service.perform_primary_action(id, |url| drop(open_url(url.to_string())));
                })
                .child(text(move || tr(copy, MessageId::SettingsUpdatesOpen)))
                .into_element()
        });
        let fallback = (matches!(phase, Status::DownloadFailed(_))
            && service.can_download(&candidate))
        .then(|| {
            let service = service.clone();
            labeled_button(ButtonTone::Ghost, ButtonSize::Compact, "external-link")
                .accessibility_label(move || Some(tr(copy, MessageId::SettingsUpdatesOpen).into()))
                .on_press(move || {
                    service.perform_primary_action(id, |url| drop(open_url(url.to_string())));
                })
                .child(text(move || tr(copy, MessageId::SettingsUpdatesOpen)))
        });
        let mut secondary: Vec<AnyElement> = Vec::new();
        if let Some(button) = fallback {
            secondary.push(button.into_element());
        }
        if let Some(button) = manual_page {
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
                                        MessageId::SettingsUpdatesAvailable,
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
                                Some(tr(copy, MessageId::SettingsUpdatesDismiss).into())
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
                        #[cfg(target_os = "macos")]
                        MessageId::SettingsUpdatesInstallRestart => {
                            if let Some(install) = &install {
                                (install.0)(id);
                            }
                        }
                        MessageId::SettingsUpdatesCancelDownload => service.cancel_download(id),
                        MessageId::SettingsUpdatesDownload => {
                            service.download(id);
                        }
                        _ => {
                            service
                                .perform_primary_action(id, |url| drop(open_url(url.to_string())));
                        }
                    })
                    .w_full()
                    .child(text(move || tr(copy, label)).truncate())
            }))
            .children(secondary)
            .into_element()
    })
}
