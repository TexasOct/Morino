//! Platform framework boundary.
//!
//! This is the client's only module that names a rendering host. The app root,
//! window and feature views depend on [`Host`], the rendering profile in
//! [`host`], the retained native views in [`native`] and the host-neutral
//! services in [`os`] and [`quit`]; an AppKit or GPUI concern lives in
//! its own adapter file instead of spreading `cfg` arms through shared code.

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod app;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod host;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod material;
pub(crate) mod power;

#[cfg(target_os = "macos")]
pub(crate) mod os;
#[cfg(target_os = "macos")]
pub(crate) mod quit;
#[cfg(target_os = "macos")]
pub(crate) mod startup;
#[cfg(target_os = "macos")]
pub(crate) mod tray;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use app::App;

/// Retained native views both macOS hosts mount. Their code is the client's
/// platform adaptation; feature crates supply the protocol they speak.
#[cfg(target_os = "macos")]
pub mod native;

#[cfg(all(target_os = "macos", feature = "appkit", not(feature = "gpui")))]
pub(crate) mod appkit;
#[cfg(all(target_os = "macos", feature = "gpui-probes"))]
pub mod gpui;
#[cfg(all(target_os = "macos", feature = "gpui", not(feature = "gpui-probes")))]
pub(crate) mod gpui;
#[cfg(target_os = "ios")]
pub(crate) mod ios;

/// Which desktop host runs this process.
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Host {
    /// NSH's own AppKit runner.
    #[cfg(not(feature = "gpui"))]
    AppKit,
    /// The GPUI Fast runner composing the same NSH app root.
    #[cfg(feature = "gpui")]
    Gpui,
}

#[cfg(target_os = "macos")]
impl Host {
    pub(crate) const fn logging(self) -> crate::logging::Host {
        match self {
            #[cfg(not(feature = "gpui"))]
            Self::AppKit => crate::logging::Host::AppKit,
            #[cfg(feature = "gpui")]
            Self::Gpui => crate::logging::Host::Gpui,
        }
    }
}

#[cfg(target_os = "macos")]
static HOST: std::sync::OnceLock<Host> = std::sync::OnceLock::new();

/// Publishes the host the runner started. One process runs one host.
#[cfg(target_os = "macos")]
fn install(host: Host) {
    assert!(HOST.set(host).is_ok(), "one host per process");
}

#[cfg(target_os = "macos")]
pub(crate) fn try_host() -> Option<Host> {
    HOST.get().copied()
}

/// Explicit native-host bootstrap for the TSX entry, before `mount()`.
#[cfg(target_os = "macos")]
pub(crate) fn bootstrap_tsx() -> bool {
    #[cfg(feature = "gpui")]
    return gpui::bootstrap_tsx_host();
    #[cfg(all(feature = "appkit", not(feature = "gpui")))]
    return appkit::bootstrap_tsx_host();
}

/// Runs the desktop client on the host selected by the crate features.
///
/// `gpui` wins when both host features are on, so the workspace
/// `--all-features` gate still builds one host; build one host explicitly to
/// compile only its NSH backend.
#[cfg(target_os = "macos")]
pub fn run() -> std::process::ExitCode {
    #[cfg(feature = "gpui")]
    return gpui::run();
    #[cfg(all(feature = "appkit", not(feature = "gpui")))]
    return appkit::run();
}

#[cfg(target_os = "ios")]
pub fn run() -> std::process::ExitCode {
    ios::run();
    std::process::ExitCode::SUCCESS
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub fn run() -> std::process::ExitCode {
    eprintln!("The Morino client hosts currently support macOS and iOS only.");
    std::process::ExitCode::FAILURE
}
