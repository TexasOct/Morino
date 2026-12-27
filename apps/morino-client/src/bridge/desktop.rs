//! Narrow host lifecycle bridge exported as `MorinoHost`.
//!
//! TSX owns presentation through `nsh/desktop` (`Tray`, `Application`) and
//! `nsh`. This module exposes only host gaps with no TSX API: atomic quit and
//! update teardown plus activation policy changes.

use std::{cell::Cell, time::Duration};

use nsh_core::prelude::*;

/// Whether a quit request completed its teardown or failed to stop the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum QuitOutcomeStatus {
    /// The app may quit.
    #[prop(rename = "ok")]
    Ok,
    /// The managed daemon could not be stopped; the app stays running.
    #[prop(rename = "failed")]
    Failed,
}

/// Typed result of [`MorinoHost::before_quit`].
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct QuitOutcome {
    /// `ok` when the app may quit, `failed` when stopping the service failed.
    pub status: QuitOutcomeStatus,
    /// Failure choice: keep the app running.
    pub keep_running: bool,
    /// Failure choice: retry stopping the local daemon.
    pub retry: bool,
    /// Failure choice: quit without stopping the local daemon.
    pub quit_without_stopping: bool,
}

impl QuitOutcome {
    fn ok() -> Self {
        Self {
            status: QuitOutcomeStatus::Ok,
            keep_running: false,
            retry: false,
            quit_without_stopping: false,
        }
    }

    fn failed() -> Self {
        Self {
            status: QuitOutcomeStatus::Failed,
            keep_running: true,
            retry: true,
            quit_without_stopping: true,
        }
    }
}

/// Whether an update teardown scheduled the host restart or failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PropEnum)]
pub enum UpdateRestartStatus {
    /// Teardown completed and the host restart was dispatched.
    #[prop(rename = "restarting")]
    Restarting,
    /// The host could not schedule the restart.
    #[prop(rename = "failed")]
    Failed,
}

/// Typed result of [`MorinoHost::finish_update`].
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct UpdateRestartOutcome {
    /// `restarting` when the host restart was dispatched, `failed` otherwise.
    pub status: UpdateRestartStatus,
    /// Failure detail when the restart could not be dispatched.
    pub detail: Option<String>,
}

impl UpdateRestartOutcome {
    fn restarting() -> Self {
        Self {
            status: UpdateRestartStatus::Restarting,
            detail: None,
        }
    }

    fn failed(detail: String) -> Self {
        Self {
            status: UpdateRestartStatus::Failed,
            detail: Some(detail),
        }
    }
}

fn test_runner() -> bool {
    std::env::var_os("NSH_TEST_MODE").is_some()
        || std::env::current_exe()
            .ok()
            .and_then(|path| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
            })
            .is_some_and(|stem| stem.contains("nsh-app-") && stem.ends_with("-test"))
}

/// Live host environment values consumed by the TSX shell material policy.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct SystemEnvironmentSnapshot {
    /// AppKit/macOS Reduce Transparency flag, fail-closed when unavailable.
    pub reduce_transparency: bool,
    /// Most preferred OS language tag (for `LocalePreference::System`).
    pub preferred_language: String,
}

thread_local! {
    static SYSTEM_ENVIRONMENT_STARTED: Cell<bool> = const { Cell::new(false) };
}

fn preferred_language() -> String {
    #[cfg(target_os = "macos")]
    {
        crate::platform::os::preferred_languages()
            .into_iter()
            .next()
            .unwrap_or_default()
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::panic::catch_unwind(nsh_core::element::locale_settings)
            .ok()
            .map(|settings| settings.languages.first().to_string())
            .unwrap_or_default()
    }
}

#[cfg(target_os = "macos")]
fn read_system_environment_on_main() -> SystemEnvironmentSnapshot {
    SystemEnvironmentSnapshot {
        reduce_transparency: crate::platform::os::reduce_transparency(),
        preferred_language: preferred_language(),
    }
}

#[cfg(target_os = "macos")]
fn fallback_host() -> crate::platform::Host {
    #[cfg(feature = "gpui")]
    {
        crate::platform::Host::Gpui
    }
    #[cfg(not(feature = "gpui"))]
    {
        crate::platform::Host::AppKit
    }
}

#[cfg(target_os = "macos")]
fn current_host() -> crate::platform::Host {
    crate::platform::try_host().unwrap_or(fallback_host())
}

/// Host gaps behind the TSX desktop shell.
#[module]
pub struct MorinoHost;

#[module]
impl MorinoHost {
    /// Explicit host bootstrap invoked from the TSX entry before `mount()`.
    ///
    /// Prepares the shared startup session, single-instance lock, logging and
    /// presentation store once. Headless tests skip native side effects.
    pub fn bootstrap() -> bool {
        #[cfg(target_os = "macos")]
        {
            crate::platform::bootstrap_tsx()
        }
        #[cfg(not(target_os = "macos"))]
        {
            if std::env::var_os("MORINO_HOME").is_none_or(|value| value.is_empty())
                && let Some(data_dir) = nsh_core::data_dir()
                && !data_dir.as_os_str().is_empty()
            {
                let morino_home = data_dir.join("morino");
                let _ = std::fs::create_dir_all(&morino_home);
                // SAFETY: Called synchronously once at TSX startup before worker threads spawn.
                unsafe {
                    std::env::set_var("MORINO_HOME", &morino_home);
                }
            }
            true
        }
    }

    /// Returns the compile-time host profile (host, geometry quantum, resize deferral).
    pub fn host_profile() -> crate::platform::host::HostProfile {
        crate::platform::host::profile()
    }

    /// Feeds one window size into the shared live-resize tracker.
    pub fn report_window_size(width: f32, height: f32, _cx: &mut ModuleCx) {
        if let Some(core) = crate::core::client::ClientCore::current() {
            core.drag.beat((width, height), std::time::Instant::now());
        }
    }

    /// Reactive live-resize signal shared with native views.
    pub fn live_resize(_cx: &mut ModuleCx) -> Signal<bool> {
        crate::core::client::ClientCore::ensure_surface()
            .drag
            .live()
    }

    /// Reactive shared client activity mode.
    pub fn activity_mode(_cx: &mut ModuleCx) -> Signal<String> {
        crate::core::client::ClientCore::ensure_surface().activity_mode
    }

    /// Reactive OS environment values for material and locale policies.
    pub fn system_environment(_cx: &mut ModuleCx) -> Signal<SystemEnvironmentSnapshot> {
        let state = global::<SystemEnvironmentSnapshot>();
        state.set(SystemEnvironmentSnapshot {
            reduce_transparency: false,
            preferred_language: preferred_language(),
        });
        let already_started = SYSTEM_ENVIRONMENT_STARTED.with(|flag| {
            if flag.get() {
                true
            } else {
                flag.set(true);
                false
            }
        });
        if !already_started {
            #[cfg(target_os = "macos")]
            spawn(async move {
                loop {
                    let next =
                        nsh_core::element::run_on_main_thread(read_system_environment_on_main)
                            .await
                            .unwrap_or_else(|_| SystemEnvironmentSnapshot {
                                reduce_transparency: true,
                                preferred_language: preferred_language(),
                            });
                    if state.get_untracked() != next {
                        state.set(next);
                    }
                    nsh_core::element::timer(Duration::from_millis(500)).await;
                }
            });
            #[cfg(not(target_os = "macos"))]
            {
                #[cfg(any(target_os = "ios", target_os = "android"))]
                morino_ui_kit::fonts::register_embedded_mobile_fonts();
                set_interval(Duration::from_millis(500), move || {
                    let next = SystemEnvironmentSnapshot {
                        reduce_transparency: false,
                        preferred_language: preferred_language(),
                    };
                    if state.get_untracked() != next {
                        state.set(next);
                    }
                });
            }
        }
        state
    }

    /// Reads OS font families on the main thread, cached for both TSX and Settings.
    pub async fn font_families() -> Vec<String> {
        #[cfg(target_os = "macos")]
        {
            crate::platform::os::cached_font_families()
                .await
                .unwrap_or_default()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Vec::new()
        }
    }

    /// Stops the managed daemon when quitting the service, flushes preferences,
    /// and releases native desktop resources.
    ///
    /// TSX calls `Application.quit()` on `ok` and offers the typed failure
    /// choices on `failed`.
    pub fn before_quit(kind: String, force: bool) -> QuitOutcome {
        if test_runner() {
            return QuitOutcome::ok();
        }
        #[cfg(target_os = "macos")]
        {
            if kind == "quitService" && !force {
                let profile = crate::core::process::profile();
                if crate::management::shutdown_local(&profile, Duration::from_secs(5)).is_err() {
                    return QuitOutcome::failed();
                }
            }
            crate::platform::quit::teardown();
            QuitOutcome::ok()
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (kind, force);
            QuitOutcome::ok()
        }
    }

    /// Switches the app's activation policy (`regular` or `accessory`).
    pub fn set_activation_policy(mode: String) -> bool {
        if test_runner() {
            return true;
        }
        #[cfg(target_os = "macos")]
        {
            let accessory = match mode.as_str() {
                "accessory" => true,
                "regular" => false,
                _ => return false,
            };
            drop(nsh_core::element::run_on_main_thread(move || {
                if accessory {
                    crate::platform::tray::enter_tray_mode();
                } else {
                    crate::platform::tray::activate_app();
                }
            }));
            true
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = mode;
            false
        }
    }

    /// Activates the app and restores its Dock presence after a reopen.
    pub fn activate() -> bool {
        if test_runner() {
            return true;
        }
        #[cfg(target_os = "macos")]
        {
            drop(nsh_core::element::run_on_main_thread(
                crate::platform::tray::activate_app,
            ));
            true
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Runs shared teardown after an update swap and dispatches restart through
    /// the active host.
    pub fn finish_update() -> UpdateRestartOutcome {
        if test_runner() {
            return UpdateRestartOutcome::restarting();
        }
        #[cfg(target_os = "macos")]
        {
            crate::platform::quit::teardown();
            match crate::platform::quit::restart(current_host()) {
                Ok(()) => UpdateRestartOutcome::restarting(),
                Err(detail) => UpdateRestartOutcome::failed(detail),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            UpdateRestartOutcome::failed("update restart is only supported on macOS".to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_failure_preserves_all_three_choices() {
        let failed = QuitOutcome::failed();
        assert_eq!(failed.status, QuitOutcomeStatus::Failed);
        assert!(failed.keep_running);
        assert!(failed.retry);
        assert!(failed.quit_without_stopping);
    }

    #[test]
    fn quit_success_disables_failure_choices() {
        let ok = QuitOutcome::ok();
        assert_eq!(ok.status, QuitOutcomeStatus::Ok);
        assert!(!ok.keep_running);
        assert!(!ok.retry);
        assert!(!ok.quit_without_stopping);
    }

    #[test]
    fn update_restart_failure_keeps_detail() {
        let failed = UpdateRestartOutcome::failed("spawn failed".to_owned());
        assert_eq!(failed.status, UpdateRestartStatus::Failed);
        assert_eq!(failed.detail.as_deref(), Some("spawn failed"));
    }
}
