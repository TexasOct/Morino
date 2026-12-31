//! App update snapshot and command bridge exported as `MorinoUpdates`.

use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;

use crate::updates::{Status, Updates};

/// One updater command dispatched from Rust Settings to an external platform
/// updater driver (Android `nsh/updater`).
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct UpdateExternalCommand {
    /// `checkNow | updateAndRestart | cancel | remindLater | openPage | setAutomatic | setNightlyChannel`.
    pub command: String,
    /// Optional boolean payload (`setAutomatic`, `setNightlyChannel`).
    pub value: Option<bool>,
}

thread_local! {
    static UPDATES: RefCell<Option<Rc<Updates>>> = const { RefCell::new(None) };
    static UPDATE_SIGNAL: RefCell<Option<Signal<UpdateSnapshot>>> = const { RefCell::new(None) };
    static EXTERNAL_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static EXTERNAL_LISTENERS: RefCell<Vec<(u64, Callback<UpdateExternalCommand>)>> =
        const { RefCell::new(Vec::new()) };
    static NEXT_EXTERNAL_LISTENER_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn emit_external_command(command: &'static str, value: Option<bool>) {
    let listeners: Vec<Callback<UpdateExternalCommand>> =
        EXTERNAL_LISTENERS.with(|list| list.borrow().iter().map(|(_, cb)| cb.clone()).collect());
    for listener in listeners {
        listener.post(UpdateExternalCommand {
            command: command.to_owned(),
            value,
        });
    }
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

#[cfg(target_os = "macos")]
fn install_release(updates: &Updates, id: crate::updates::ReleaseId) -> bool {
    if !updates.mark_opening(id) {
        return false;
    }
    checkpoint_before_update_install();
    let updates = updates.clone();
    nsh_core::element::Owner::detached().run(|| {
        spawn(async move {
            let stage_updates = updates.clone();
            let staged = match crate::async_runtime::spawn_blocking(move || {
                stage_updates.stage_for_install(id)
            })
            .await
            {
                Ok(Ok(staged)) => staged,
                Ok(Err(err)) => {
                    crate::logging::update_install_failed("stage");
                    eprintln!("OTA stage failed: {err}");
                    updates.restore_ready_or_failed(id, true);
                    return;
                }
                Err(err) => {
                    crate::logging::update_install_failed("stage_worker");
                    eprintln!("OTA stage worker failed: {err}");
                    updates.restore_ready_or_failed(id, true);
                    return;
                }
            };
            crate::core::install_exit::begin_install();
            match crate::async_runtime::spawn_blocking(move || {
                crate::core::install_exit::commit_staged_update(staged)
            })
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(failure)) => {
                    crate::logging::update_install_failed(failure.stage);
                    eprintln!("OTA commit failed ({}): {}", failure.stage, failure.message);
                    updates.restore_ready_or_failed(id, true);
                    return;
                }
                Err(err) => {
                    crate::core::install_exit::reset_install_state();
                    crate::logging::update_install_failed("commit_worker");
                    eprintln!("OTA commit worker failed: {err}");
                    updates.restore_ready_or_failed(id, true);
                    return;
                }
            }
            let outcome = super::desktop::MorinoHost::finish_update();
            if !matches!(
                outcome.status,
                super::desktop::UpdateRestartStatus::Restarting
            ) {
                crate::logging::update_install_failed("restart");
                eprintln!(
                    "OTA restart dispatch failed: {}",
                    outcome.detail.as_deref().unwrap_or("unknown error")
                );
                updates.restore_ready_or_failed(id, false);
            }
        });
    });
    true
}

fn install_release_action(updates: &Rc<Updates>) -> Option<Rc<dyn Fn(crate::updates::ReleaseId)>> {
    #[cfg(target_os = "macos")]
    {
        let updates = updates.clone();
        Some(Rc::new(move |id| {
            let _ = install_release(&updates, id);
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
    let Some(core) = crate::core::client::ClientCore::current() else {
        return;
    };
    let Some(settings) = core.settings.as_ref() else {
        return;
    };
    if core.bridge.updates_attached.replace(true) {
        return;
    }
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
        if !EXTERNAL_ACTIVE.with(|flag| flag.get()) {
            attach_to_settings_if_ready();
        }
        let state = global::<UpdateSnapshot>();
        UPDATE_SIGNAL.with(|slot| *slot.borrow_mut() = Some(state));
        if !EXTERNAL_ACTIVE.with(|flag| flag.get()) {
            state.set(snapshot_of(&updates));
        }
        let mut changes = updates.subscribe();
        let reader = updates.clone();
        spawn(async move {
            while changes.changed().await.is_ok() {
                if EXTERNAL_ACTIVE.with(|flag| flag.get()) {
                    continue;
                }
                let snap = snapshot_of(&reader);
                state.set(snap);
                #[cfg(target_os = "macos")]
                if let Status::Ready(candidate) = reader.snapshot().status
                    && reader.take_auto_install(candidate.id)
                {
                    let _ = install_release(&reader, candidate.id);
                }
            }
        });
        let has_core_updates = crate::core::client::ClientCore::current()
            .is_some_and(|core| core.updates_service.is_some());
        if !has_core_updates && !EXTERNAL_ACTIVE.with(|flag| flag.get()) {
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

    /// Publishes an external platform updater snapshot (Android/iOS `nsh/updater`)
    /// into the shared `MorinoUpdates` signal and Rust Settings panel.
    pub fn sync_external(snapshot: UpdateSnapshot, _cx: &mut ModuleCx) {
        EXTERNAL_ACTIVE.with(|flag| flag.set(true));
        if let Some(state) = UPDATE_SIGNAL.with(|slot| *slot.borrow()) {
            state.set(snapshot.clone());
        }
        if let Some(settings) =
            crate::core::client::ClientCore::current().and_then(|core| core.settings.clone())
        {
            crate::core::updates::apply_external_snapshot(
                &settings,
                &snapshot,
                Rc::new(emit_external_command),
            );
        }
    }

    /// Subscribes to commands dispatched from Rust Settings to an external
    /// platform updater driver (Android `nsh/updater`).
    pub fn on_external_command(#[args(command)] listener: Callback<UpdateExternalCommand>) -> Stop {
        let id = NEXT_EXTERNAL_LISTENER_ID.with(|cell| {
            let id = cell.get();
            cell.set(id.wrapping_add(1).max(1));
            id
        });
        EXTERNAL_LISTENERS.with(|list| list.borrow_mut().push((id, listener)));
        Stop::new(move || {
            EXTERNAL_LISTENERS.with(|list| list.borrow_mut().retain(|(entry, _)| *entry != id));
        })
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

    /// Starts download-and-restart (or installs immediately if ready).
    pub fn download() -> bool {
        Self::update_and_restart()
    }

    /// Downloads (if needed), stages, commits, and restarts the app in one click.
    pub fn update_and_restart() -> bool {
        #[cfg(target_os = "macos")]
        {
            let updates = service();
            match updates.snapshot().status {
                Status::Ready(candidate) => install_release(&updates, candidate.id),
                Status::Available(candidate) | Status::DownloadFailed(candidate) => {
                    updates.request_update_and_restart(candidate.id)
                }
                _ => false,
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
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
        Self::update_and_restart()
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
