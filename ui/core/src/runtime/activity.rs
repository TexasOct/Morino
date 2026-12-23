//! Cross-platform client activity state, power/network signals, and sync policy.
//!
//! Host adapters translate native notifications (AppKit `NSWorkspace`, UIKit,
//! Android Lifecycle/Doze/ConnectivityManager, Windows suspend/display/WTS)
//! into [`PlatformSignal`]. Runtime and feature plugins remain platform-agnostic.

use std::time::Duration;

/// Effective foreground/visibility/power state of the client process.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ClientActivityMode {
    #[default]
    ForegroundActive,
    VisibleUnfocused,
    Background,
    SystemSuspended,
}

impl ClientActivityMode {
    pub fn is_background_or_suspended(self) -> bool {
        matches!(self, Self::Background | Self::SystemSuspended)
    }
}

/// Why a read-only domain revalidation pass was requested.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RevalidateReason {
    SystemWake { sleep_duration: Duration },
    LongUnfocused { away: Duration },
    LinkVerified,
    NetworkChanged,
}

/// Coarse network transport category reported by a platform monitor.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum NetworkKind {
    #[default]
    Unknown,
    Offline,
    Wifi,
    Cellular,
    Wired,
    Other,
}

/// Network path update emitted by the host platform.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkChange {
    pub generation: u64,
    pub kind: NetworkKind,
    pub interface_changed: bool,
}

/// Normalized host lifecycle, power, network, and memory pressure events.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlatformSignal {
    Activity(ClientActivityMode),
    PowerSleeping,
    PowerWoke { sleep_duration: Option<Duration> },
    Network(NetworkChange),
    MemoryWarning,
    ProtectedDataAvailable,
}

/// Runtime sync timing policy parameterized per desktop vs. mobile profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlatformSyncPolicy {
    pub mobile: bool,
    pub background_park_grace: Option<Duration>,
    pub long_unfocused_threshold: Duration,
    pub revalidate_cooldown: Duration,
    pub registry_foreground_interval: Duration,
    pub registry_unfocused_interval: Duration,
    pub allow_background_prewarm: bool,
}

impl PlatformSyncPolicy {
    pub const fn desktop() -> Self {
        Self {
            mobile: false,
            background_park_grace: None,
            long_unfocused_threshold: Duration::from_secs(20),
            revalidate_cooldown: Duration::from_secs(3),
            registry_foreground_interval: Duration::from_secs(30),
            registry_unfocused_interval: Duration::from_secs(60),
            allow_background_prewarm: true,
        }
    }

    pub const fn mobile() -> Self {
        Self {
            mobile: true,
            background_park_grace: Some(Duration::from_secs(8)),
            long_unfocused_threshold: Duration::from_secs(10),
            revalidate_cooldown: Duration::from_secs(3),
            registry_foreground_interval: Duration::from_secs(30),
            registry_unfocused_interval: Duration::from_secs(60),
            allow_background_prewarm: false,
        }
    }

    pub const fn current() -> Self {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            Self::mobile()
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            Self::desktop()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_mode_classifies_background_and_suspended_states() {
        assert!(!ClientActivityMode::ForegroundActive.is_background_or_suspended());
        assert!(!ClientActivityMode::VisibleUnfocused.is_background_or_suspended());
        assert!(ClientActivityMode::Background.is_background_or_suspended());
        assert!(ClientActivityMode::SystemSuspended.is_background_or_suspended());
    }

    #[test]
    fn desktop_and_mobile_policies_differ_on_parking_and_prewarm() {
        let desktop = PlatformSyncPolicy::desktop();
        assert!(!desktop.mobile);
        assert_eq!(desktop.background_park_grace, None);
        assert!(desktop.allow_background_prewarm);
        assert_eq!(
            desktop.registry_foreground_interval,
            Duration::from_secs(30)
        );

        let mobile = PlatformSyncPolicy::mobile();
        assert!(mobile.mobile);
        assert_eq!(mobile.background_park_grace, Some(Duration::from_secs(8)));
        assert!(!mobile.allow_background_prewarm);
    }
}
