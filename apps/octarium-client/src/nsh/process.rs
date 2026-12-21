//! Process-wide client state behind the app root.
//!
//! The endpoint this process renders, the registration it was reopened with and
//! the presentation store its layout lives in are published once by the runner
//! and read by the app, window and settings layers.

type PresentationStore = octarium_ui_core::store::ClientStore;
type PreparedPresentationStore = octarium_ui_core::store::PreparedClientStore;

static PROFILE: std::sync::OnceLock<crate::management::LocalProfile> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
static STARTUP_PROFILE: std::sync::OnceLock<crate::daemon::ProfileId> = std::sync::OnceLock::new();

/// The endpoint this client renders. A desktop client manages the bundled
/// daemon; a mobile client has none and only ever attaches.
#[cfg(target_os = "macos")]
pub(crate) fn profile() -> crate::management::LocalProfile {
    PROFILE
        .get_or_init(crate::daemon::managed_profile_from_environment)
        .clone()
}

#[cfg(target_os = "ios")]
pub(crate) fn profile() -> crate::management::LocalProfile {
    PROFILE
        .get_or_init(|| {
            crate::management::LocalProfile::attach(crate::daemon::default_socket_path())
        })
        .clone()
}

/// Whether the iOS shell renders without dialing. Simulator builds default to
/// the offline style preview (`MORINO_IOS_OFFLINE_PREVIEW=0` dials attach-only);
/// physical device builds default to online attach mode
/// (`MORINO_IOS_OFFLINE_PREVIEW=1` opts into offline preview).
#[cfg(target_os = "ios")]
pub(crate) fn offline_preview() -> bool {
    crate::daemon::ios_offline_preview()
}

/// The registration this process was reopened with, if the runner resolved
/// one: the window attaches to that daemon instead of the startup default.
#[cfg(target_os = "macos")]
pub(crate) fn startup_profile() -> Option<crate::daemon::ProfileId> {
    STARTUP_PROFILE.get().cloned()
}

#[cfg(target_os = "macos")]
pub(crate) fn publish_profile(profile: crate::management::LocalProfile) {
    assert!(
        PROFILE.set(profile).is_ok(),
        "startup profile initialized once"
    );
}

#[cfg(target_os = "macos")]
pub(crate) fn publish_startup_profile(id: crate::daemon::ProfileId) {
    assert!(
        STARTUP_PROFILE.set(id).is_ok(),
        "startup registration initialized once"
    );
}

static PREFERENCE_SHUTDOWN: std::sync::Mutex<
    Vec<octarium_ui_settings::preferences::PreferenceShutdown>,
> = std::sync::Mutex::new(Vec::new());

pub(crate) fn retain_preference_shutdown(
    shutdown: octarium_ui_settings::preferences::PreferenceShutdown,
) {
    PREFERENCE_SHUTDOWN
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(shutdown);
}

static PREFERENCE_FLUSH: std::sync::Mutex<
    Vec<octarium_ui_settings::preferences::LocalStateHandle>,
> = std::sync::Mutex::new(Vec::new());

pub(crate) fn retain_preference_flush(handle: octarium_ui_settings::preferences::LocalStateHandle) {
    PREFERENCE_FLUSH
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(handle);
}

pub(crate) fn flush_preferences(timeout: std::time::Duration) {
    let handles = PREFERENCE_FLUSH
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    for handle in handles {
        if let Err(error) = handle.flush_blocking(timeout) {
            eprintln!("Preference checkpoint flush: {error}");
        }
    }
}

static PREPARED_PRESENTATION: std::sync::Mutex<Option<Result<PreparedPresentationStore, String>>> =
    std::sync::Mutex::new(None);
static PRESENTATION: std::sync::OnceLock<Result<PresentationStore, String>> =
    std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
pub(crate) fn prepare_presentation_store() {
    let mut slot = PREPARED_PRESENTATION
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if slot.is_none() && PRESENTATION.get().is_none() {
        *slot = Some(
            PresentationStore::prepare(&crate::persistence::preferences::client_directory())
                .map_err(|e| e.to_string()),
        );
    }
}

pub(crate) fn presentation_store() -> Result<PresentationStore, String> {
    PRESENTATION
        .get_or_init(|| {
            let prepared = PREPARED_PRESENTATION
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take();
            let runtime = crate::async_runtime::runtime();
            match prepared {
                Some(Ok(prepared)) => prepared.start_on(runtime).map_err(|e| e.to_string()),
                Some(Err(error)) => Err(error),
                None => PresentationStore::open_on(
                    &crate::persistence::preferences::client_directory(),
                    runtime,
                )
                .map_err(|e| e.to_string()),
            }
        })
        .clone()
}

#[cfg(target_os = "macos")]
pub(crate) fn finish_preferences() -> bool {
    let mut saved = true;
    *PREPARED_PRESENTATION
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
    if let Some(Ok(store)) = PRESENTATION.get() {
        use octarium_ui_core::store::FlushOutcome;
        let result = store.flush(std::time::Duration::from_secs(2));
        saved = matches!(result, FlushOutcome::Durable { .. });
        if !saved {
            eprintln!("Workspace layout flush: {result:?}");
        }
    }
    let pending = std::mem::take(
        &mut *PREFERENCE_SHUTDOWN
            .lock()
            .unwrap_or_else(|p| p.into_inner()),
    );
    for shutdown in pending {
        if let Err(error) = shutdown.wait() {
            eprintln!("{error}");
            saved = false;
        }
    }
    saved
}

#[cfg(target_os = "macos")]
fn flush_for_install(
    presentation: Option<&Result<PresentationStore, String>>,
    shutdowns: &[octarium_ui_settings::preferences::PreferenceShutdown],
) -> Result<(), String> {
    if let Some(Ok(store)) = presentation {
        use octarium_ui_core::store::FlushOutcome;
        let result = store.flush(std::time::Duration::from_secs(2));
        if !matches!(result, FlushOutcome::Durable { .. }) {
            eprintln!("Workspace layout flush: {result:?}");
            return Err(format!(
                "workspace layout flush did not complete ({result:?})"
            ));
        }
    }
    for shutdown in shutdowns {
        if let Err(error) = shutdown.wait_for_install() {
            eprintln!("{error}");
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn flush_for_install_from(
    presentation: Option<&Result<PresentationStore, String>>,
    registry: &std::sync::Mutex<Vec<octarium_ui_settings::preferences::PreferenceShutdown>>,
) -> Result<(), String> {
    let shutdowns = registry.lock().unwrap_or_else(|p| p.into_inner()).clone();
    flush_for_install(presentation, &shutdowns)
}

#[cfg(target_os = "macos")]
pub(crate) fn flush_preferences_for_install() -> Result<(), String> {
    flush_for_install_from(PRESENTATION.get(), &PREFERENCE_SHUTDOWN)
}

#[cfg(target_os = "macos")]
fn freeze_presentation(presentation: Option<&Result<PresentationStore, String>>) {
    if let Some(Ok(store)) = presentation {
        use octarium_ui_core::store::FlushOutcome;
        let result = store.freeze_and_flush(std::time::Duration::from_secs(2));
        if !matches!(result, FlushOutcome::Durable { .. }) {
            eprintln!("Workspace layout freeze flush: {result:?}");
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn freeze_presentation_after_install() {
    *PREPARED_PRESENTATION
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
    freeze_presentation(PRESENTATION.get());
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use octarium_domain::settings::appearance::AppearancePreference;
    use octarium_ui_core::store::{FlushOutcome, Patch, SettingsPatch};
    use octarium_ui_settings::preferences::{Preferences, Update};

    use super::*;

    #[test]
    fn install_flush_allows_ota_when_presentation_store_failed_to_open() {
        let failed = Err("invalid persisted settings".to_string());
        assert_eq!(flush_for_install(Some(&failed), &[]), Ok(()));
    }

    #[test]
    fn install_flush_allows_ota_when_uninitialized_and_no_shutdowns() {
        assert_eq!(flush_for_install(None, &[]), Ok(()));
    }

    #[test]
    fn install_flush_keeps_presentation_writable_until_post_swap_freeze() {
        let dir = tempfile::tempdir().unwrap();
        let store = PresentationStore::open_on(dir.path(), crate::async_runtime::runtime())
            .expect("open presentation store");
        let opened = Ok(store.clone());

        assert_eq!(flush_for_install(Some(&opened), &[]), Ok(()));

        let before = store.save_status().accepted;
        let ticket = store
            .submit(Patch::Settings(SettingsPatch::Appearance(
                AppearancePreference::Dark,
            )))
            .expect("store must stay writable after install flush");
        assert!(ticket.accepted_revision() > before);
        assert!(matches!(
            store.flush(std::time::Duration::from_secs(2)),
            FlushOutcome::Durable { .. }
        ));

        freeze_presentation(Some(&opened));
        let late = store.submit(Patch::Settings(SettingsPatch::Appearance(
            AppearancePreference::Light,
        )));
        assert!(late.is_err(), "store must be frozen after swap");
    }

    #[test]
    fn install_flush_does_not_drain_preference_shutdowns_and_allows_retry() {
        let runtime = crate::async_runtime::runtime();
        let worker = Preferences::start_with_local_retry_on(
            runtime,
            || Ok(octarium_ui_settings::SettingsPreferences::default()),
            || {
                Err::<octarium_client_store::ClientPreferenceStore, _>(
                    "bootstrap unavailable".into(),
                )
            },
        )
        .unwrap();
        loop {
            if let Some(Update::LocalLoaded(_)) = worker.take_next() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        worker.activate();
        loop {
            if let Some(Update::Error(_)) = worker.take_next() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let registry = std::sync::Mutex::new(vec![worker.shutdown_handle()]);
        assert_eq!(flush_for_install_from(None, &registry), Ok(()));
        assert_eq!(registry.lock().unwrap().len(), 1);
        assert_eq!(flush_for_install_from(None, &registry), Ok(()));
        assert_eq!(registry.lock().unwrap().len(), 1);
    }
}
