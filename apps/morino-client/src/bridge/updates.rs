//! App update snapshot and command bridge exported as `MorinoUpdates`.

use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;

use crate::updates::{Status, Updates};

thread_local! {
    static UPDATES: RefCell<Option<Rc<Updates>>> = const { RefCell::new(None) };
    static ATTACHED_SETTINGS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(target_os = "macos")]
fn checkpoint_before_update_install() {
    if let Some(core) = crate::core::client::ClientCore::current() {
        core.surface.flush_persistence();
        if let Some(presentation) = &core.presentation {
            let _ = presentation.flush(std::time::Duration::from_secs(2));
        }
    }
    crate::core::process::flush_preferences(std::time::Duration::from_millis(500));
}

fn install_release_action(updates: &Rc<Updates>) -> Option<Rc<dyn Fn(crate::updates::ReleaseId)>> {
    #[cfg(target_os = "macos")]
    {
        let updates = updates.clone();
        Some(Rc::new(move |id| {
            checkpoint_before_update_install();
            let Ok(staged) = updates.stage_for_install(id) else {
                return;
            };
            crate::core::install_exit::begin_install();
            if crate::core::install_exit::commit_staged_update(staged).is_err() {
                return;
            }
            let _ = super::desktop::MorinoHost::finish_update();
        }))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = updates;
        None
    }
}

/// Attaches the shared updater service to `ClientCore`'s `SettingsPanel` once
/// so Settings' Updates page is live in the TSX shell.
pub(crate) fn attach_to_settings_if_ready() {
    if ATTACHED_SETTINGS.with(|flag| flag.get()) {
        return;
    }
    let Some(core) = crate::core::client::ClientCore::current() else {
        return;
    };
    let Some(settings) = core.settings.as_ref() else {
        return;
    };
    ATTACHED_SETTINGS.with(|flag| flag.set(true));
    let updates = service();
    let on_install = install_release_action(&updates);
    crate::core::updates::attach(settings, &updates, on_install);
}

fn service() -> Rc<Updates> {
    if let Some(shared) =
        crate::core::client::ClientCore::current().and_then(|core| core.updates_service.clone())
    {
        return Rc::new(shared);
    }
    UPDATES.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(existing) = slot.as_ref() {
            return existing.clone();
        }
        let updates = Rc::new(Updates::for_app());
        *slot = Some(updates.clone());
        updates
    })
}

/// JSON-compatible snapshot of the app-owned updater.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct UpdateSnapshot {
    /// `disabled | idle | checking | upToDate | available | downloading | ready | opening | downloadFailed | error`.
    pub status: String,
    /// Candidate version when one is available/downloading/ready.
    pub version: Option<String>,
    /// Automatic-check preference.
    pub automatic: bool,
    /// Optional nightly channel preference.
    pub nightly_channel: Option<bool>,
    /// Last successful check timestamp (UTC string).
    pub last_success: Option<String>,
    /// Downloaded byte count while downloading.
    pub downloaded: u64,
    /// Optional total byte count while downloading.
    pub total: Option<u64>,
    /// Whether the staged release can be installed.
    pub can_install: bool,
    /// Whether the release has an external download page.
    pub can_open_page: bool,
}

fn snapshot_of(updates: &Updates) -> UpdateSnapshot {
    let snap = updates.snapshot();
    let (status, version, downloaded, total, can_open_page) = match &snap.status {
        Status::Disabled => ("disabled".to_owned(), None, 0, None, false),
        Status::Idle => ("idle".to_owned(), None, 0, None, false),
        Status::Checking => ("checking".to_owned(), None, 0, None, false),
        Status::UpToDate => ("upToDate".to_owned(), None, 0, None, false),
        Status::Available(candidate) => (
            "available".to_owned(),
            Some(candidate.version.to_string()),
            0,
            None,
            candidate.can_open_page(),
        ),
        Status::Downloading(candidate, progress) => (
            "downloading".to_owned(),
            Some(candidate.version.to_string()),
            progress.downloaded,
            progress.total,
            candidate.can_open_page(),
        ),
        Status::Ready(candidate) => (
            "ready".to_owned(),
            Some(candidate.version.to_string()),
            0,
            None,
            candidate.can_open_page(),
        ),
        Status::Opening(candidate) => (
            "opening".to_owned(),
            Some(candidate.version.to_string()),
            0,
            None,
            candidate.can_open_page(),
        ),
        Status::DownloadFailed(candidate) => (
            "downloadFailed".to_owned(),
            Some(candidate.version.to_string()),
            0,
            None,
            candidate.can_open_page(),
        ),
        Status::Error(error) => (
            format!("error:{error:?}").to_lowercase(),
            None,
            0,
            None,
            false,
        ),
    };
    UpdateSnapshot {
        status,
        version,
        automatic: snap.automatic,
        nightly_channel: snap.nightly_channel,
        last_success: snap
            .last_success
            .map(|last| last.format("%Y-%m-%d %H:%M").to_string()),
        downloaded,
        total,
        can_install: updates.can_install(),
        can_open_page,
    }
}

/// App updater bridge; all network, verification and installation stay in Rust.
#[module]
pub struct MorinoUpdates;

#[module]
impl MorinoUpdates {
    /// Starts the reactive updater stream and due-check scheduling.
    pub fn start(_cx: &mut ModuleCx) -> Signal<UpdateSnapshot> {
        let updates = service();
        attach_to_settings_if_ready();
        let state = global::<UpdateSnapshot>();
        state.set(snapshot_of(&updates));
        let mut changes = updates.subscribe();
        let reader = updates.clone();
        spawn(async move {
            while changes.changed().await.is_ok() {
                state.set(snapshot_of(&reader));
            }
        });
        let has_core_updates = crate::core::client::ClientCore::current()
            .is_some_and(|core| core.updates_service.is_some());
        if !has_core_updates {
            let due = updates.clone();
            drop(nsh_core::element::set_timeout(
                std::time::Duration::from_millis(300),
                move || {
                    due.check_if_due();
                },
            ));
        }
        state
    }

    /// Reads the current updater state.
    pub fn snapshot() -> UpdateSnapshot {
        snapshot_of(&service())
    }

    /// Starts an immediate check; returns false when checks are disabled/rate-limited.
    pub fn check_now() -> bool {
        service().check_now()
    }

    /// Persists the automatic-check preference.
    pub fn set_automatic(enabled: bool) {
        service().set_automatic(enabled);
    }

    /// Persists the nightly channel preference; returns false when unavailable.
    pub fn set_nightly_channel(nightly: bool) -> bool {
        service().set_nightly_channel(nightly)
    }

    /// Downloads the currently available release.
    pub fn download() -> bool {
        let updates = service();
        if let Status::Available(candidate) = updates.snapshot().status {
            return updates.download(candidate.id);
        }
        false
    }

    /// Cancels an in-flight download for the current release.
    pub fn cancel() -> bool {
        let updates = service();
        match updates.snapshot().status {
            Status::Downloading(candidate, _)
            | Status::Available(candidate)
            | Status::Ready(candidate) => {
                updates.cancel_download(candidate.id);
                true
            }
            _ => false,
        }
    }

    /// Schedules a later reminder for the current release.
    pub fn remind_later() -> bool {
        let updates = service();
        match updates.snapshot().status {
            Status::Available(candidate)
            | Status::Ready(candidate)
            | Status::Downloading(candidate, _) => {
                updates.remind_later(candidate.id);
                true
            }
            _ => false,
        }
    }

    /// Stages and commits the ready update, then restarts the app.
    pub fn install_and_restart() -> bool {
        #[cfg(target_os = "macos")]
        {
            let updates = service();
            let Status::Ready(candidate) = updates.snapshot().status else {
                return false;
            };
            checkpoint_before_update_install();
            let Ok(staged) = updates.stage_for_install(candidate.id) else {
                return false;
            };
            crate::core::install_exit::begin_install();
            if crate::core::install_exit::commit_staged_update(staged).is_err() {
                return false;
            }
            let outcome = super::desktop::MorinoHost::finish_update();
            matches!(
                outcome.status,
                super::desktop::UpdateRestartStatus::Restarting
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Opens the release page through the platform opener when one exists.
    pub fn open_page() -> bool {
        let updates = service();
        match updates.snapshot().status {
            Status::Available(candidate)
            | Status::Ready(candidate)
            | Status::Downloading(candidate, _)
            | Status::Opening(candidate)
            | Status::DownloadFailed(candidate) => {
                updates.perform_primary_action(candidate.id, |url| {
                    #[cfg(target_os = "macos")]
                    {
                        let _ = std::process::Command::new("open").arg(url.as_str()).spawn();
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        let _ = url;
                    }
                })
            }
            _ => false,
        }
    }
}
