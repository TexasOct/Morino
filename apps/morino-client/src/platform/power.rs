//! Cross-platform native sleep, wake, lifecycle, memory-warning, and network-change observers.
//!
//! All OS-specific bindings (`NSWorkspace`, UIKit `NSNotificationCenter`, Apple
//! `NWPathMonitor`, Android JNI bridge, Win32 power/IP notifications, Linux
//! Netlink + D-Bus `logind`) stay strictly inside this module and translate
//! into `PlatformSignal` values for `PlatformSyncPolicy`.

use morino_ui_core::runtime::activity::PlatformSignal;

pub(crate) mod codec;

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple_network;
#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(test)]
mod tests;

/// RAII registration guard; dropping it unsubscribes all OS observers and stops
/// any platform monitor threads.
pub(crate) struct PowerGuard {
    #[cfg(target_os = "macos")]
    _inner: macos::Guard,
    #[cfg(target_os = "ios")]
    _inner: ios::Guard,
    #[cfg(target_os = "android")]
    _inner: android::Guard,
    #[cfg(target_os = "windows")]
    _inner: windows::Guard,
    #[cfg(target_os = "linux")]
    _inner: linux::Guard,
}

/// Install platform-native lifecycle, power, memory, and network observers.
///
/// The emitter MUST be `Send + Sync + 'static` because native callbacks may
/// fire on dispatch queues, JNI binder threads, Win32 worker threads, or the
/// Linux Netlink/D-Bus monitor thread.
pub(crate) fn install(emit: impl Fn(PlatformSignal) + Send + Sync + 'static) -> PowerGuard {
    let emit = std::sync::Arc::new(emit);
    #[cfg(target_os = "macos")]
    {
        PowerGuard {
            _inner: macos::install(emit),
        }
    }
    #[cfg(target_os = "ios")]
    {
        PowerGuard {
            _inner: ios::install(emit),
        }
    }
    #[cfg(target_os = "android")]
    {
        PowerGuard {
            _inner: android::install(emit),
        }
    }
    #[cfg(target_os = "windows")]
    {
        PowerGuard {
            _inner: windows::install(emit),
        }
    }
    #[cfg(target_os = "linux")]
    {
        PowerGuard {
            _inner: linux::install(emit),
        }
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "android",
        target_os = "windows",
        target_os = "linux"
    )))]
    {
        let _ = emit;
        PowerGuard {}
    }
}
