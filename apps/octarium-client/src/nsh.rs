#[cfg(any(target_os = "macos", target_os = "ios"))]
mod app;
#[cfg(all(target_os = "macos", target_arch = "aarch64", feature = "cef-browser"))]
mod chromium;
#[cfg(all(target_os = "macos", feature = "gpui"))]
mod gpui;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod host;
#[cfg(target_os = "macos")]
mod install_exit;
#[cfg(any(target_os = "macos", test))]
mod launch;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod ui;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod window;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use app::App;
#[cfg(all(test, target_os = "macos"))]
pub(crate) use ui::shell::sidebar::assert_background_activity_row;

#[cfg(all(target_os = "macos", feature = "appkit"))]
pub(crate) fn register_components(components: &nsh_platform_macos::Components) {
    appkit_components::register(components);
}

#[cfg(all(target_os = "macos", feature = "appkit"))]
mod appkit_components;

/// The iOS shell draws its own Rust views: no native component of the app's
/// is mounted yet, so the platform registry keeps only NSH's own.
#[cfg(target_os = "ios")]
pub(crate) fn register_components(_components: &nsh_platform_ios::Components) {}

#[cfg(any(target_os = "macos", target_os = "ios"))]
static PROFILE: std::sync::OnceLock<crate::management::LocalProfile> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
static STARTUP_PROFILE: std::sync::OnceLock<crate::daemon::ProfileId> = std::sync::OnceLock::new();

/// The endpoint this client renders. A desktop client manages the bundled
/// daemon; a mobile client has none and only ever attaches.
#[cfg(target_os = "macos")]
pub(crate) fn profile() -> crate::management::LocalProfile {
    PROFILE
        .get_or_init(crate::managed_profile_from_environment)
        .clone()
}

#[cfg(target_os = "ios")]
pub(crate) fn profile() -> crate::management::LocalProfile {
    PROFILE
        .get_or_init(|| crate::management::LocalProfile::attach(crate::default_socket_path()))
        .clone()
}

/// Whether the iOS shell renders without dialing: the style preview is the
/// default until an endpoint is configured on the device, and
/// `OCTARIUM_IOS_OFFLINE_PREVIEW=0` dials the attach-only profile instead.
#[cfg(target_os = "ios")]
pub(crate) fn offline_preview() -> bool {
    std::env::var_os("OCTARIUM_IOS_OFFLINE_PREVIEW").is_none_or(|value| value != "0")
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
static PREFERENCE_SHUTDOWN: std::sync::Mutex<
    Vec<octarium_ui_settings::preferences::PreferenceShutdown>,
> = std::sync::Mutex::new(Vec::new());

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn retain_preference_shutdown(
    shutdown: octarium_ui_settings::preferences::PreferenceShutdown,
) {
    PREFERENCE_SHUTDOWN
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(shutdown);
}

type PresentationStore = crate::persistence::client_store::ClientStore;
type PreparedPresentationStore = crate::persistence::client_store::PreparedClientStore;
static PREPARED_PRESENTATION: std::sync::Mutex<Option<Result<PreparedPresentationStore, String>>> =
    std::sync::Mutex::new(None);
static PRESENTATION: std::sync::OnceLock<Result<PresentationStore, String>> =
    std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
fn prepare_presentation_store() {
    let mut slot = PREPARED_PRESENTATION
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if slot.is_none() && PRESENTATION.get().is_none() {
        *slot = Some(
            PresentationStore::prepare(&crate::preferences::client_directory())
                .map_err(|e| e.to_string()),
        );
    }
}

fn presentation_store() -> Result<PresentationStore, String> {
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
                None => {
                    PresentationStore::open_on(&crate::preferences::client_directory(), runtime)
                        .map_err(|e| e.to_string())
                }
            }
        })
        .clone()
}

#[cfg(target_os = "macos")]
fn finish_preferences(for_install: bool) -> bool {
    let mut saved = !for_install;
    *PREPARED_PRESENTATION
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
    if let Some(Ok(store)) = PRESENTATION.get() {
        use crate::persistence::client_store::FlushOutcome;
        let timeout = std::time::Duration::from_secs(2);
        let result = if for_install {
            store.freeze_and_flush(timeout)
        } else {
            store.flush(timeout)
        };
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
    saved &= !for_install || !pending.is_empty();
    for shutdown in pending {
        if let Err(error) = shutdown.wait() {
            eprintln!("{error}");
            saved = false;
        }
    }
    saved
}

#[cfg(all(target_os = "macos", feature = "appkit"))]
pub fn run() -> std::process::ExitCode {
    use std::process::Termination;

    use nsh_platform_macos as platform;

    #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
    if let Some(code) = crate::updates::install::run_helper() {
        return code;
    }
    #[cfg(feature = "ota-preview")]
    if let Some(code) = crate::updates::exit_probe::run_helper() {
        return code;
    }
    let (socket, registered) = match launch::parse(std::env::args_os().skip(1)) {
        Ok(launch::Launch::Help) => {
            println!("{}\n{}", launch::help(), launch::DAEMON_HELP);
            return std::process::ExitCode::SUCCESS;
        }
        Ok(launch::Launch::Daemons(command)) => return launch::daemons::run(command),
        Ok(launch::Launch::Registered(id)) => match launch::registered_profile(&id) {
            Ok(profile) => {
                assert!(STARTUP_PROFILE.set(id).is_ok());
                (None, Some(profile))
            }
            Err(error) => {
                eprintln!("{error}");
                return std::process::ExitCode::FAILURE;
            }
        },
        Ok(launch::Launch::Normal { socket }) => (socket, None),
        Err(error) => {
            eprintln!("{error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let _desktop = match crate::updates::startup::enter() {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("could not acquire desktop startup lock: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };
    #[cfg(feature = "ota-preview")]
    if let Err(error) = install_exit::configure_preview(socket.as_deref()) {
        eprintln!("{error}");
        return std::process::ExitCode::FAILURE;
    }
    let logging = crate::logging::begin(
        if socket.is_some() || registered.is_some() {
            crate::logging::LaunchMode::Attach
        } else {
            crate::logging::LaunchMode::Managed
        },
        crate::logging::Host::AppKit,
    );
    let profile = registered.unwrap_or_else(|| match socket {
        Some(path) => crate::management::LocalProfile::attach(path),
        None => crate::managed_profile_from_environment(),
    });
    assert!(
        PROFILE.set(profile).is_ok(),
        "startup profile initialized once"
    );
    prepare_presentation_store();
    #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
    if let Err(error) = chromium::prepare(objc2::MainThreadMarker::new().unwrap(), false) {
        eprintln!("Chromium unavailable: {error}");
    }
    platform::set_components(register_components);
    let started = std::time::Instant::now();
    let code = platform::run_app(
        platform::AppSource::Rust(
            platform::Root::of::<App>().tokens(octarium_ui_theme::style::tokens()),
        ),
        platform::AppOptions {
            title: "Octarium".into(),
            size: (1180, 780),
            ..Default::default()
        },
    )
    .report();
    app::desktop::tray::clear();
    let code = install_exit::finish(code);
    let code = crate::logging::finish(logging, started.elapsed(), code);
    install_exit::handoff(code)
}

/// Run the NSH app using the GPUI Fast host.
#[cfg(all(target_os = "macos", feature = "gpui"))]
pub fn run_gpui() -> std::process::ExitCode {
    gpui::run()
}

#[cfg(all(not(target_os = "macos"), feature = "gpui"))]
pub fn run_gpui() -> std::process::ExitCode {
    eprintln!("The GPUI Fast host currently supports macOS only.");
    std::process::ExitCode::FAILURE
}

#[cfg(not(target_os = "macos"))]
pub fn run() -> std::process::ExitCode {
    eprintln!(
        "The Octarium NSH UI currently supports macOS only; no legacy UI is started automatically."
    );
    std::process::ExitCode::FAILURE
}
