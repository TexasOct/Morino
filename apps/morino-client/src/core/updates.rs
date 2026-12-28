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
            let snapshot = changes.borrow_and_update().clone();
            if let Status::Ready(candidate) = &snapshot.status
                && let Some(install) = on_install.as_ref()
                && updates.take_auto_install(candidate.id)
            {
                let id = candidate.id;
                settings.set_updates(view(&updates, snapshot, on_install.as_ref()));
                install(id);
                continue;
            }
            settings.set_updates(view(&updates, snapshot, on_install.as_ref()));
        }
    });
}

/// Projects an external platform updater snapshot (Android `nsh/updater`) into
/// Settings using the same one-click "Update and Restart" contract.
pub(crate) fn apply_external_snapshot(
    settings: &SettingsPanel,
    snapshot: &crate::bridge::updates::UpdateSnapshot,
    dispatch: Rc<dyn Fn(&'static str, Option<bool>)>,
) {
    let enabled = snapshot.status != "disabled";
    let mut model = UpdateView {
        automatic: snapshot.automatic,
        nightly_channel: snapshot.nightly_channel,
        last_success: snapshot.last_success.clone(),
        ..UpdateView::default()
    };
    if enabled {
        let d = dispatch.clone();
        model.check = Some(Rc::new(move || d("checkNow", None)));
        let d = dispatch.clone();
        model.set_automatic = Some(Rc::new(move |val| d("setAutomatic", Some(val))));
        if snapshot.nightly_channel.is_some() {
            let d = dispatch.clone();
            model.set_nightly_channel = Some(Rc::new(move |nightly| {
                d("setNightlyChannel", Some(nightly))
            }));
        }
    }
    let version = snapshot.version.clone().unwrap_or_default();
    let make_action = |label: morino_i18n::message::MessageRef, cmd: &'static str| {
        let d = dispatch.clone();
        UpdateAction {
            label,
            run: Rc::new(move || d(cmd, None)),
        }
    };
    model.status = match snapshot.status.as_str() {
        "disabled" => UpdateStatus::Disabled,
        "idle" => UpdateStatus::Idle,
        "checking" => UpdateStatus::Checking,
        "upToDate" => UpdateStatus::Current,
        "error:offline" => UpdateStatus::Offline,
        s if s.starts_with("error") => UpdateStatus::Failed,
        "available" => {
            model.remind = Some(make_action(
                MessageId::SettingsUpdatesLater.into(),
                "remindLater",
            ));
            let page = snapshot
                .can_open_page
                .then(|| make_action(MessageId::SettingsUpdatesOpen.into(), "openPage"));
            model.primary = if snapshot.can_install {
                Some(make_action(
                    MessageId::SettingsUpdatesInstallRestart.into(),
                    "updateAndRestart",
                ))
            } else {
                page
            };
            UpdateStatus::Release {
                version,
                phase: ReleasePhase::Available,
            }
        }
        "downloading" => {
            model.progress = Some(UpdateProgress {
                downloaded_bytes: snapshot.downloaded,
                total_bytes: snapshot.total,
            });
            model.primary = Some(make_action(
                MessageId::SettingsUpdatesCancelDownload.into(),
                "cancel",
            ));
            UpdateStatus::Release {
                version,
                phase: ReleasePhase::Downloading,
            }
        }
        "ready" => {
            model.remind = Some(make_action(
                MessageId::SettingsUpdatesLater.into(),
                "remindLater",
            ));
            let page = snapshot
                .can_open_page
                .then(|| make_action(MessageId::SettingsUpdatesOpen.into(), "openPage"));
            model.primary = if snapshot.can_install {
                Some(make_action(
                    MessageId::SettingsUpdatesInstallRestart.into(),
                    "updateAndRestart",
                ))
            } else {
                page
            };
            UpdateStatus::Release {
                version,
                phase: ReleasePhase::Ready,
            }
        }
        "opening" => UpdateStatus::Release {
            version,
            phase: ReleasePhase::Opening,
        },
        "downloadFailed" => {
            model.remind = Some(make_action(
                MessageId::SettingsUpdatesLater.into(),
                "remindLater",
            ));
            let page = snapshot
                .can_open_page
                .then(|| make_action(MessageId::SettingsUpdatesOpen.into(), "openPage"));
            if snapshot.can_install {
                model.download_page = page;
                model.primary = Some(make_action(
                    MessageId::SettingsUpdatesRetry.into(),
                    "updateAndRestart",
                ));
            } else {
                model.primary = page;
            }
            UpdateStatus::Release {
                version,
                phase: ReleasePhase::DownloadFailed,
            }
        }
        _ => UpdateStatus::Idle,
    };
    settings.set_updates(model);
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
            let label = if matches!(phase, ReleasePhase::DownloadFailed) {
                model.download_page = page;
                MessageId::SettingsUpdatesRetry.into()
            } else {
                MessageId::SettingsUpdatesInstallRestart.into()
            };
            Some(action(label, |service, id| {
                service.request_update_and_restart(id);
            }))
        }
        ReleasePhase::Available | ReleasePhase::DownloadFailed => page,
    };
    UpdateStatus::Release {
        version: candidate.version.to_string(),
        phase,
    }
}
