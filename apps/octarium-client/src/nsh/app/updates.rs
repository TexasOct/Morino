//! Bridge between the app-owned update service and Settings views.
use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId as T;
use octarium_ui_settings::view::{
    panel::SettingsPanel,
    updates::{ReleasePhase, UpdateAction, UpdateStatus, UpdateView},
};

use crate::updates::{Candidate, CheckError, Snapshot, Status, Updates};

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
    // Subscribe before publishing the initial view so a concurrent update
    // is delivered on the next poll.
    let mut changes = updates.subscribe();
    settings.set_updates(view(updates, changes.borrow_and_update().clone()));
    if matches!(updates.snapshot().status, Status::Disabled) {
        return;
    }
    let settings = settings.clone();
    let updates = updates.clone();
    spawn(async move {
        while changes.changed().await.is_ok() {
            settings.set_updates(view(&updates, changes.borrow_and_update().clone()));
        }
    });
}

fn view(updates: &Updates, snapshot: Snapshot) -> UpdateView {
    let enabled = !matches!(&snapshot.status, Status::Disabled);
    let mut model = UpdateView {
        automatic: snapshot.automatic,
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
    }
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "ota-preview")
    ))]
    if updates.has_private_feed() {
        let service = updates.clone();
        model.configure_token = Some(Rc::new(move |copy| token_dialog(&service, copy)));
    }
    model.status = match snapshot.status {
        Status::Disabled => UpdateStatus::Disabled,
        Status::Idle => UpdateStatus::Idle,
        Status::Checking => UpdateStatus::Checking,
        Status::UpToDate => UpdateStatus::Current,
        Status::Error(CheckError::Offline) => UpdateStatus::Offline,
        Status::Error(CheckError::Credentials) => UpdateStatus::Credentials,
        Status::Error(_) => UpdateStatus::Failed,
        Status::Available(candidate) => {
            release(updates, &mut model, candidate, ReleasePhase::Available)
        }
        Status::Downloading(candidate) => {
            release(updates, &mut model, candidate, ReleasePhase::Downloading)
        }
        Status::Ready(candidate) => release(updates, &mut model, candidate, ReleasePhase::Ready),
        Status::Opening(candidate) => {
            release(updates, &mut model, candidate, ReleasePhase::Opening)
        }
        Status::DownloadFailed(candidate) => {
            release(updates, &mut model, candidate, ReleasePhase::DownloadFailed)
        }
    };
    model
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    not(feature = "ota-preview")
))]
fn token_dialog(updates: &Updates, copy: octarium_ui_settings::view::updates::UpdateTokenCopy) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSAccessibility, NSAlert, NSAlertFirstButtonReturn, NSSecureTextField};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    loop {
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&copy.title));
        alert.setInformativeText(&NSString::from_str(&copy.hint));
        alert.addButtonWithTitle(&NSString::from_str(&copy.save));
        alert.addButtonWithTitle(&NSString::from_str(&copy.cancel));
        let input = NSSecureTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::ZERO, NSSize::new(320.0, 24.0)),
        );
        input.setPlaceholderString(Some(&NSString::from_str(&copy.title)));
        input.setAccessibilityLabel(Some(&NSString::from_str(&copy.title)));
        alert.setAccessoryView(Some(&input));
        alert.window().setInitialFirstResponder(Some(&input));
        if alert.runModal() != NSAlertFirstButtonReturn {
            input.setStringValue(&NSString::from_str(""));
            return;
        }
        let token = input.stringValue().to_string();
        input.setStringValue(&NSString::from_str(""));
        if updates.save_update_token(token.trim()).is_ok() {
            updates.check_now();
            return;
        }
        let error = NSAlert::new(mtm);
        error.setMessageText(&NSString::from_str(&copy.failed));
        error.addButtonWithTitle(&NSString::from_str(&copy.retry));
        error.addButtonWithTitle(&NSString::from_str(&copy.cancel));
        if error.runModal() != NSAlertFirstButtonReturn {
            return;
        }
    }
}

fn release(
    updates: &Updates,
    model: &mut UpdateView,
    candidate: Candidate,
    phase: ReleasePhase,
) -> UpdateStatus {
    let id = candidate.id;
    let action = |label, run: fn(&Updates, crate::updates::ReleaseId)| {
        let service = updates.clone();
        UpdateAction {
            label,
            run: Rc::new(move || run(&service, id)),
        }
    };
    let page = candidate.can_open_page().then(|| {
        action(T::SettingsUpdatesOpen, |service, id| {
            service.perform_primary_action(id, |url| drop(open_url(url.to_string())));
        })
    });
    if !matches!(phase, ReleasePhase::Downloading | ReleasePhase::Opening) {
        model.remind = Some(action(T::SettingsUpdatesLater, Updates::remind_later));
    }
    model.primary = match phase {
        ReleasePhase::Downloading => Some(action(
            T::SettingsUpdatesCancelDownload,
            Updates::cancel_download,
        )),
        ReleasePhase::Ready => Some(action(T::SettingsUpdatesOpenDmg, |service, id| {
            service.open_dmg(id);
        })),
        ReleasePhase::Opening => None,
        ReleasePhase::Available | ReleasePhase::DownloadFailed
            if updates.can_download(&candidate) =>
        {
            if matches!(phase, ReleasePhase::DownloadFailed) {
                model.download_page = page;
            }
            Some(action(T::SettingsUpdatesDownload, |service, id| {
                service.download_dmg(id);
            }))
        }
        ReleasePhase::Available | ReleasePhase::DownloadFailed => page,
    };
    let mut version = candidate.version.to_string();
    if let Some(build) = candidate.build {
        version = format!("{version} ({build})");
    }
    UpdateStatus::Release { version, phase }
}
