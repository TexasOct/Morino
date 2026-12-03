//! Bridge between the app-owned update service and Settings views.
use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_ui_settings::view::{
    panel::SettingsPanel,
    updates::{UpdateActions, UpdateStatus, UpdateView},
};

use crate::updates::{CheckError, Snapshot, Status, Updates};

pub(super) fn install() -> Updates {
    let updates = Updates::for_app();
    let service = updates.clone();
    effect(move || {
        if nsh_core::element::lifecycle() == nsh_core::platform::Lifecycle::Active {
            let service = service.clone();
            // Schedule after mounting rather than on the first-frame path.
            set_timeout(Duration::from_millis(300), move || service.check_if_due());
        }
    });
    updates
}

pub(super) fn attach(settings: &SettingsPanel, updates: &Updates) {
    let snapshot = updates.snapshot();
    if matches!(snapshot.status, Status::Disabled) {
        return;
    }
    // Subscribe before spawning the view-owned task; read the receiver's initial
    // value to include changes made between attachment and the first poll.
    let mut changes = updates.subscribe();
    let settings = settings.clone();
    let updates = updates.clone();
    spawn(async move {
        loop {
            settings.set_updates(view(&updates, changes.borrow_and_update().clone()));
            if changes.changed().await.is_err() {
                break;
            }
        }
    });
}

fn view(updates: &Updates, snapshot: Snapshot) -> UpdateView {
    let status = match snapshot.status {
        Status::Disabled => UpdateStatus::Disabled,
        Status::Idle => UpdateStatus::Idle,
        Status::Checking | Status::Downloading(_) | Status::Opening(_) => UpdateStatus::Checking,
        Status::UpToDate => UpdateStatus::Current,
        Status::Error(CheckError::Offline) => UpdateStatus::Offline,
        Status::Error(_) => UpdateStatus::Failed,
        Status::Available(candidate)
        | Status::Ready(candidate)
        | Status::DownloadFailed(candidate) => {
            let id = candidate.id;
            let open = candidate.can_open_page().then(|| {
                let service = updates.clone();
                Rc::new(move || {
                    service.perform_primary_action(id, |url| drop(open_url(url.to_string())));
                }) as Rc<dyn Fn()>
            });
            let service = updates.clone();
            let remind = Rc::new(move || service.remind_later(id));
            let mut version = candidate.version.to_string();
            if let Some(build) = candidate.build {
                version = format!("{version} ({build})");
            }
            UpdateStatus::Available {
                version,
                actions: Rc::new(UpdateActions { open, remind }),
            }
        }
    };
    let check = updates.clone();
    let automatic = updates.clone();
    UpdateView {
        status,
        automatic: snapshot.automatic,
        preview: snapshot.preview,
        last_success: snapshot
            .last_success
            .map(|last| last.format("%Y-%m-%d %H:%M").to_string()),
        check: Some(Rc::new(move || {
            check.check_now();
        })),
        set_automatic: Some(Rc::new(move |enabled| automatic.set_automatic(enabled))),
    }
}
