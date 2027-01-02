//! Platform-independent decoders, classifiers, and network-signal deduplication.
//!
//! Compiled on every target so iOS, Android, Windows, and Linux signal logic is
//! unit-tested on the host machine without requiring cross-platform hardware.

use std::time::Duration;

use morino_ui_core::runtime::activity::{
    ClientActivityMode, NetworkChange, NetworkKind, PlatformSignal,
};

/// Deduplicates OS network callbacks and assigns monotonic generations.
#[derive(Clone, Debug, Default)]
pub(crate) struct NetworkSignalState {
    generation: u64,
    last_kind: Option<NetworkKind>,
    last_fingerprint: Option<u64>,
}

impl NetworkSignalState {
    #[allow(dead_code)]
    pub(crate) fn observe(&mut self, kind: NetworkKind) -> Option<PlatformSignal> {
        self.observe_with_fingerprint(kind, None)
    }

    pub(crate) fn observe_with_fingerprint(
        &mut self,
        kind: NetworkKind,
        fingerprint: Option<u64>,
    ) -> Option<PlatformSignal> {
        let same_kind = self.last_kind == Some(kind);
        let same_fp = match (self.last_fingerprint, fingerprint) {
            (Some(a), Some(b)) => a == b,
            (None, None) => true,
            _ => false,
        };
        if same_kind && same_fp {
            return None;
        }
        let interface_changed = self.last_kind.is_some();
        self.last_kind = Some(kind);
        self.last_fingerprint = fingerprint;
        self.generation = self.generation.wrapping_add(1).max(1);
        Some(PlatformSignal::Network(NetworkChange {
            generation: self.generation,
            kind,
            interface_changed,
        }))
    }
}

/// Map UIKit notification names to `PlatformSignal`.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) fn decode_ios_notification(name: &str) -> Option<PlatformSignal> {
    match name {
        "UIApplicationDidReceiveMemoryWarningNotification" => Some(PlatformSignal::MemoryWarning),
        "UIApplicationProtectedDataDidBecomeAvailable" => {
            Some(PlatformSignal::ProtectedDataAvailable)
        }
        "UIApplicationProtectedDataWillBecomeUnavailable" => {
            Some(PlatformSignal::Activity(ClientActivityMode::Background))
        }
        "UIApplicationDidEnterBackgroundNotification" => {
            Some(PlatformSignal::Activity(ClientActivityMode::Background))
        }
        "UIApplicationWillEnterForegroundNotification" => Some(PlatformSignal::PowerWoke {
            sleep_duration: None,
        }),
        "UIApplicationDidBecomeActiveNotification" => Some(PlatformSignal::Activity(
            ClientActivityMode::ForegroundActive,
        )),
        "UIApplicationWillResignActiveNotification" => Some(PlatformSignal::Activity(
            ClientActivityMode::VisibleUnfocused,
        )),
        _ => None,
    }
}

/// Map Apple `Network.framework` `nw_path_t` facts into `NetworkKind`.
#[cfg_attr(not(any(target_os = "macos", target_os = "ios")), allow(dead_code))]
pub(crate) fn decode_apple_nw_path(
    satisfied: bool,
    is_wifi: bool,
    is_cellular: bool,
    is_wired: bool,
) -> NetworkKind {
    if !satisfied {
        NetworkKind::Offline
    } else if is_wifi {
        NetworkKind::Wifi
    } else if is_cellular {
        NetworkKind::Cellular
    } else if is_wired {
        NetworkKind::Wired
    } else {
        NetworkKind::Other
    }
}

/// Android `MorinoLifecycleBridge` activity codes.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn decode_android_activity(code: i32) -> Option<PlatformSignal> {
    let mode = match code {
        0 => ClientActivityMode::ForegroundActive,
        1 => ClientActivityMode::VisibleUnfocused,
        2 => ClientActivityMode::Background,
        3 => ClientActivityMode::SystemSuspended,
        _ => return None,
    };
    Some(PlatformSignal::Activity(mode))
}

/// Android power-state codes (`0 = sleeping`, `1 = woke`).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn decode_android_power(code: i32, sleep_ms: i64) -> Option<PlatformSignal> {
    match code {
        0 => Some(PlatformSignal::PowerSleeping),
        1 => Some(PlatformSignal::PowerWoke {
            sleep_duration: (sleep_ms > 0).then(|| Duration::from_millis(sleep_ms as u64)),
        }),
        _ => None,
    }
}

/// Android network transport codes.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn decode_android_network(code: i32) -> NetworkKind {
    match code {
        0 => NetworkKind::Offline,
        1 => NetworkKind::Wifi,
        2 => NetworkKind::Cellular,
        3 => NetworkKind::Wired,
        4 => NetworkKind::Other,
        _ => NetworkKind::Unknown,
    }
}

/// Android `ComponentCallbacks2.onTrimMemory(level)` decoder.
///
/// Only emits `MemoryWarning` for real memory-pressure thresholds:
/// `TRIM_MEMORY_RUNNING_LOW` (10), `TRIM_MEMORY_RUNNING_CRITICAL` (15),
/// `TRIM_MEMORY_BACKGROUND` (40), `TRIM_MEMORY_MODERATE` (60), and
/// `TRIM_MEMORY_COMPLETE` (80). Explicitly excludes `TRIM_MEMORY_UI_HIDDEN`
/// (20, ordinary backgrounding) and `TRIM_MEMORY_RUNNING_MODERATE` (5).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn decode_android_trim_memory(level: i32) -> Option<PlatformSignal> {
    if level == 10 || level == 15 || level >= 40 {
        Some(PlatformSignal::MemoryWarning)
    } else {
        None
    }
}

/// Win32 `PBT_*` power broadcast event decoder.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn decode_windows_power_event(event: u32) -> Option<PlatformSignal> {
    const PBT_APMSUSPEND: u32 = 0x0004;
    const PBT_APMRESUMESUSPEND: u32 = 0x0007;
    const PBT_APMRESUMEAUTOMATIC: u32 = 0x0012;
    match event {
        PBT_APMSUSPEND => Some(PlatformSignal::PowerSleeping),
        PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC => Some(PlatformSignal::PowerWoke {
            sleep_duration: None,
        }),
        _ => None,
    }
}

/// Whether a Linux `NETLINK_ROUTE` `nlmsg_type` indicates a link, address, or route change.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn decode_linux_netlink_msg_type(nlmsg_type: u16) -> bool {
    matches!(nlmsg_type, 16 | 17 | 20 | 21 | 24 | 25)
}

/// Classify Linux `/sys/class/net` snapshots into a primary `NetworkKind`.
/// Each entry is `(interface_name, operstate_is_up, has_wireless_dir)`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn classify_linux_sysfs_interfaces(entries: &[(&str, bool, bool)]) -> NetworkKind {
    let mut saw_wifi = false;
    let mut saw_wired = false;
    let mut saw_cellular = false;
    let mut saw_other = false;
    for &(name, up, is_wireless) in entries {
        if !up || name == "lo" {
            continue;
        }
        if is_wireless || name.starts_with("wl") {
            saw_wifi = true;
        } else if name.starts_with("ww") || name.starts_with("rmnet") || name.starts_with("ccmni") {
            saw_cellular = true;
        } else if name.starts_with("en") || name.starts_with("eth") {
            saw_wired = true;
        } else {
            saw_other = true;
        }
    }
    if saw_wired {
        NetworkKind::Wired
    } else if saw_wifi {
        NetworkKind::Wifi
    } else if saw_cellular {
        NetworkKind::Cellular
    } else if saw_other {
        NetworkKind::Other
    } else {
        NetworkKind::Offline
    }
}

/// Decode a `org.freedesktop.login1.Manager.PrepareForSleep(bool)` signal.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn decode_dbus_prepare_for_sleep_signal(
    member: &str,
    going_to_sleep: bool,
) -> Option<PlatformSignal> {
    if member != "PrepareForSleep" {
        return None;
    }
    if going_to_sleep {
        Some(PlatformSignal::PowerSleeping)
    } else {
        Some(PlatformSignal::PowerWoke {
            sleep_duration: None,
        })
    }
}

/// Parse one raw D-Bus binary message frame (little- or big-endian) and return
/// `Some(PlatformSignal)` when it is a `PrepareForSleep(bool)` signal.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_dbus_prepare_for_sleep_frame(
    frame: &[u8],
) -> Option<(usize, Option<PlatformSignal>)> {
    if frame.len() < 16 {
        return None;
    }
    let little = match frame[0] {
        b'l' => true,
        b'B' => false,
        _ => return None,
    };
    let read_u32 = |offset: usize| -> Option<u32> {
        let bytes: [u8; 4] = frame.get(offset..offset + 4)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };
    let msg_type = frame[1];
    let body_len = read_u32(4)? as usize;
    let fields_len = read_u32(12)? as usize;
    let fields_start = 16usize;
    let fields_end = fields_start.checked_add(fields_len)?;
    let body_start = (fields_end + 7) & !7;
    let total_len = body_start.checked_add(body_len)?;
    if frame.len() < total_len {
        return None;
    }
    // D-Bus message type 4 is SIGNAL.
    if msg_type != 4 {
        return Some((total_len, None));
    }
    let mut member: Option<&str> = None;
    let mut sig_is_bool = false;
    let mut pos = fields_start;
    while pos < fields_end {
        // Align each struct in a(yv) to an 8-byte boundary relative to frame start.
        pos = (pos + 7) & !7;
        if pos >= fields_end {
            break;
        }
        let code = *frame.get(pos)?;
        pos += 1;
        let sig_len = *frame.get(pos)? as usize;
        pos += 1;
        let sig = frame.get(pos..pos + sig_len)?;
        pos += sig_len;
        // Skip trailing NUL of signature.
        pos = pos.checked_add(1)?;
        match sig {
            b"s" | b"o" => {
                pos = (pos + 3) & !3;
                let str_len = read_u32(pos)? as usize;
                pos += 4;
                let value = std::str::from_utf8(frame.get(pos..pos + str_len)?).ok()?;
                pos += str_len + 1;
                if code == 3 {
                    member = Some(value);
                }
            }
            b"g" => {
                let g_len = *frame.get(pos)? as usize;
                pos += 1;
                let g = frame.get(pos..pos + g_len)?;
                pos += g_len + 1;
                if code == 8 {
                    sig_is_bool = g == b"b";
                }
            }
            b"u" => {
                pos = (pos + 3) & !3;
                pos += 4;
            }
            _ => return Some((total_len, None)),
        }
    }
    let signal = if let Some(member) = member
        && sig_is_bool
        && body_len >= 4
    {
        let going_to_sleep = read_u32(body_start)? != 0;
        decode_dbus_prepare_for_sleep_signal(member, going_to_sleep)
    } else {
        None
    };
    Some((total_len, signal))
}
