//! Bridge between the app-owned update service and Settings views.
use std::{rc::Rc, time::Duration};

use morino_i18n::message::MessageId;
use morino_ui_settings::view::{
    panel::SettingsPanel,
    updates::{ReleasePhase, UpdateAction, UpdateProgress, UpdateStatus, UpdateView},
};
use nsh_core::prelude::*;

#[cfg(target_os = "macos")]
use crate::updates::CheckError;
use crate::updates::{Candidate, ReleaseId, Snapshot, Status, Updates};

pub(super) fn install() -> Updates {
    let updates = Updates::for_app();
    let service = updates.clone();
    effect(move || {
        if nsh_core::element::lifecycle() == nsh_core::platform::Lifecycle::Active {
            let service = service.clone();
            set_timeout(Duration::from_millis(300), move || service.check_if_due());
        }
    });
    updates
}

pub(crate) fn attach(
    settings: &SettingsPanel,
    updates: &Updates,
    on_install: Option<Rc<dyn Fn(ReleaseId)>>,
) {
    let mut changes = updates.subscribe();
    settings.set_updates(view(
        updates,
        changes.borrow_and_update().clone(),
        on_install.as_ref(),
    ));
    if matches!(updates.snapshot().status, Status::Disabled) {
        return;
    }
    let settings = settings.clone();
    let updates = updates.clone();
    spawn(async move {
        while changes.changed().await.is_ok() {
            settings.set_updates(view(
                &updates,
                changes.borrow_and_update().clone(),
                on_install.as_ref(),
            ));
        }
    });
}

fn view(
    updates: &Updates,
    snapshot: Snapshot,
    on_install: Option<&Rc<dyn Fn(ReleaseId)>>,
) -> UpdateView {
    let enabled = !matches!(&snapshot.status, Status::Disabled);
    let mut model = UpdateView {
        automatic: snapshot.automatic,
        nightly_channel: snapshot.nightly_channel,
        last_success: snapshot
            .last_success
            .map(|last| last.format("%Y-%m-%d %H:%M").to_string()),
        ..UpdateView::default()
    };
    if enabled {
        let check = updates.clone();
        model.check = Some(Rc::new(move || {
            check.check_now();
        }));
        let automatic = updates.clone();
        model.set_automatic = Some(Rc::new(move |enabled| automatic.set_automatic(enabled)));
        if snapshot.nightly_channel.is_some() {
            let service = updates.clone();
            model.set_nightly_channel = Some(Rc::new(move |nightly| {
                service.set_nightly_channel(nightly);
            }));
        }
    }
    model.status = match snapshot.status {
        Status::Disabled => UpdateStatus::Disabled,
        Status::Idle => UpdateStatus::Idle,
        Status::Checking => UpdateStatus::Checking,
        Status::UpToDate => UpdateStatus::Current,
        #[cfg(target_os = "macos")]
        Status::Error(CheckError::Offline) => UpdateStatus::Offline,
        Status::Error(error) => {
            let _ = error;
            UpdateStatus::Failed
        }
        Status::Available(candidate) => release(
            updates,
            &mut model,
            candidate,
            ReleasePhase::Available,
            on_install,
        ),
        Status::Downloading(candidate, progress) => {
            model.progress = Some(UpdateProgress {
                downloaded_bytes: progress.downloaded,
                total_bytes: progress.total,
            });
            release(
                updates,
                &mut model,
                candidate,
                ReleasePhase::Downloading,
                on_install,
            )
        }
        Status::Ready(candidate) => release(
            updates,
            &mut model,
            candidate,
            ReleasePhase::Ready,
            on_install,
        ),
        Status::Opening(candidate) => release(
            updates,
            &mut model,
            candidate,
            ReleasePhase::Opening,
            on_install,
        ),
        Status::DownloadFailed(candidate) => release(
            updates,
            &mut model,
            candidate,
            ReleasePhase::DownloadFailed,
            on_install,
        ),
    };
    model
}

fn release(
    updates: &Updates,
    model: &mut UpdateView,
    candidate: Candidate,
    phase: ReleasePhase,
    on_install: Option<&Rc<dyn Fn(ReleaseId)>>,
) -> UpdateStatus {
    let id = candidate.id;
    let action = |label, run: fn(&Updates, ReleaseId)| {
        let service = updates.clone();
        UpdateAction {
            label,
            run: Rc::new(move || run(&service, id)),
        }
    };
    let page = candidate.can_open_page().then(|| {
        action(MessageId::SettingsUpdatesOpen.into(), |service, id| {
            service.perform_primary_action(id, |url| drop(open_url(url.to_string())));
        })
    });
    if !matches!(phase, ReleasePhase::Downloading | ReleasePhase::Opening) {
        model.remind = Some(action(
            MessageId::SettingsUpdatesLater.into(),
            Updates::remind_later,
        ));
    }
    model.primary = match phase {
        ReleasePhase::Downloading => Some(action(
            MessageId::SettingsUpdatesCancelDownload.into(),
            Updates::cancel_download,
        )),
        ReleasePhase::Ready if updates.can_install() => on_install
            .map(|install| {
                let install = install.clone();
                UpdateAction {
                    label: MessageId::SettingsUpdatesInstallRestart.into(),
                    run: Rc::new(move || install(id)),
                }
            })
            .or(page),
        ReleasePhase::Ready => page,
        ReleasePhase::Opening => None,
        ReleasePhase::Available | ReleasePhase::DownloadFailed
            if updates.can_download(&candidate) =>
        {
            if matches!(phase, ReleasePhase::DownloadFailed) {
                model.download_page = page;
            }
            Some(action(
                MessageId::SettingsUpdatesDownload.into(),
                |service, id| {
                    service.download(id);
                },
            ))
        }
        ReleasePhase::Available | ReleasePhase::DownloadFailed => page,
    };
    UpdateStatus::Release {
        version: candidate.version.to_string(),
        phase,
    }
}
