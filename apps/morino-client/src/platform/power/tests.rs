use std::time::Duration;

use morino_ui_core::runtime::activity::{
    ClientActivityMode, NetworkChange, NetworkKind, PlatformSignal,
};

use super::{codec::*, install};

#[test]
fn network_signal_state_dedups_and_tracks_interface_changes() {
    let mut state = NetworkSignalState::default();
    assert_eq!(
        state.observe(NetworkKind::Wifi),
        Some(PlatformSignal::Network(NetworkChange {
            generation: 1,
            kind: NetworkKind::Wifi,
            interface_changed: false,
        }))
    );
    // Duplicate same kind suppressed.
    assert_eq!(state.observe(NetworkKind::Wifi), None);
    // Same kind with new fingerprint emits interface_changed.
    assert_eq!(
        state.observe_with_fingerprint(NetworkKind::Wifi, Some(42)),
        Some(PlatformSignal::Network(NetworkChange {
            generation: 2,
            kind: NetworkKind::Wifi,
            interface_changed: true,
        }))
    );
    assert_eq!(
        state.observe_with_fingerprint(NetworkKind::Wifi, Some(42)),
        None
    );
    assert_eq!(
        state.observe(NetworkKind::Cellular),
        Some(PlatformSignal::Network(NetworkChange {
            generation: 3,
            kind: NetworkKind::Cellular,
            interface_changed: true,
        }))
    );
}

#[test]
fn ios_notifications_and_apple_nw_path_decode_cleanly() {
    assert_eq!(
        decode_ios_notification("UIApplicationDidReceiveMemoryWarningNotification"),
        Some(PlatformSignal::MemoryWarning)
    );
    assert_eq!(
        decode_ios_notification("UIApplicationProtectedDataDidBecomeAvailable"),
        Some(PlatformSignal::ProtectedDataAvailable)
    );
    assert_eq!(
        decode_ios_notification("UIApplicationProtectedDataWillBecomeUnavailable"),
        Some(PlatformSignal::Activity(ClientActivityMode::Background))
    );
    assert_eq!(
        decode_ios_notification("UIApplicationDidEnterBackgroundNotification"),
        Some(PlatformSignal::Activity(ClientActivityMode::Background))
    );
    assert_eq!(
        decode_ios_notification("UIApplicationWillEnterForegroundNotification"),
        Some(PlatformSignal::PowerWoke {
            sleep_duration: None
        })
    );
    assert_eq!(
        decode_ios_notification("UIApplicationDidBecomeActiveNotification"),
        Some(PlatformSignal::Activity(
            ClientActivityMode::ForegroundActive
        ))
    );
    assert_eq!(
        decode_ios_notification("UIApplicationWillResignActiveNotification"),
        Some(PlatformSignal::Activity(
            ClientActivityMode::VisibleUnfocused
        ))
    );
    assert_eq!(decode_ios_notification("UnknownNotification"), None);

    assert_eq!(
        decode_apple_nw_path(false, true, false, false),
        NetworkKind::Offline
    );
    assert_eq!(
        decode_apple_nw_path(true, true, false, false),
        NetworkKind::Wifi
    );
    assert_eq!(
        decode_apple_nw_path(true, false, true, false),
        NetworkKind::Cellular
    );
    assert_eq!(
        decode_apple_nw_path(true, false, false, true),
        NetworkKind::Wired
    );
    assert_eq!(
        decode_apple_nw_path(true, false, false, false),
        NetworkKind::Other
    );
}

#[test]
fn android_codes_and_trim_memory_exclude_ui_hidden() {
    assert_eq!(
        decode_android_activity(0),
        Some(PlatformSignal::Activity(
            ClientActivityMode::ForegroundActive
        ))
    );
    assert_eq!(
        decode_android_activity(1),
        Some(PlatformSignal::Activity(
            ClientActivityMode::VisibleUnfocused
        ))
    );
    assert_eq!(
        decode_android_activity(2),
        Some(PlatformSignal::Activity(ClientActivityMode::Background))
    );
    assert_eq!(
        decode_android_activity(3),
        Some(PlatformSignal::Activity(
            ClientActivityMode::SystemSuspended
        ))
    );
    assert_eq!(decode_android_activity(99), None);

    assert_eq!(decode_android_power(0, 0), Some(PlatformSignal::PowerSleeping));
    assert_eq!(
        decode_android_power(1, 4_500),
        Some(PlatformSignal::PowerWoke {
            sleep_duration: Some(Duration::from_millis(4_500)),
        })
    );
    assert_eq!(decode_android_network(0), NetworkKind::Offline);
    assert_eq!(decode_android_network(1), NetworkKind::Wifi);
    assert_eq!(decode_android_network(2), NetworkKind::Cellular);
    assert_eq!(decode_android_network(3), NetworkKind::Wired);
    assert_eq!(decode_android_network(4), NetworkKind::Other);
    assert_eq!(decode_android_network(99), NetworkKind::Unknown);

    // Real memory-pressure levels fire MemoryWarning; UI_HIDDEN (20) & RUNNING_MODERATE (5) do not.
    assert_eq!(decode_android_trim_memory(5), None);
    assert_eq!(decode_android_trim_memory(20), None);
    assert_eq!(
        decode_android_trim_memory(10),
        Some(PlatformSignal::MemoryWarning)
    );
    assert_eq!(
        decode_android_trim_memory(15),
        Some(PlatformSignal::MemoryWarning)
    );
    assert_eq!(
        decode_android_trim_memory(40),
        Some(PlatformSignal::MemoryWarning)
    );
    assert_eq!(
        decode_android_trim_memory(80),
        Some(PlatformSignal::MemoryWarning)
    );
}

#[test]
fn windows_and_linux_decoders_and_dbus_wire_frame() {
    assert_eq!(
        decode_windows_power_event(0x0004),
        Some(PlatformSignal::PowerSleeping)
    );
    assert_eq!(
        decode_windows_power_event(0x0012),
        Some(PlatformSignal::PowerWoke {
            sleep_duration: None
        })
    );
    assert_eq!(
        decode_windows_power_event(0x0007),
        Some(PlatformSignal::PowerWoke {
            sleep_duration: None
        })
    );
    assert_eq!(decode_windows_power_event(0x000A), None);

    assert!(decode_linux_netlink_msg_type(16));
    assert!(decode_linux_netlink_msg_type(24));
    assert!(!decode_linux_netlink_msg_type(1));

    assert_eq!(
        classify_linux_sysfs_interfaces(&[("lo", true, false)]),
        NetworkKind::Offline
    );
    assert_eq!(
        classify_linux_sysfs_interfaces(&[("lo", true, false), ("wlan0", true, true)]),
        NetworkKind::Wifi
    );
    assert_eq!(
        classify_linux_sysfs_interfaces(&[("wlan0", true, true), ("eth0", true, false)]),
        NetworkKind::Wired
    );
    assert_eq!(
        classify_linux_sysfs_interfaces(&[("rmnet0", true, false)]),
        NetworkKind::Cellular
    );

    // Construct synthetic little-endian D-Bus SIGNAL PrepareForSleep(true).
    fn build_signal(member: &str, going: bool) -> Vec<u8> {
        let mut fields = Vec::new();
        // code 3 = MEMBER ('s')
        fields.extend_from_slice(&[3, 1, b's', 0]);
        fields.extend_from_slice(&(member.len() as u32).to_le_bytes());
        fields.extend_from_slice(member.as_bytes());
        fields.push(0);
        // align to 8 relative to frame start (fields starts at offset 16, which is 8-aligned)
        while fields.len() % 8 != 0 {
            fields.push(0);
        }
        // code 8 = SIGNATURE ('g' = "b")
        fields.extend_from_slice(&[8, 1, b'g', 0, 1, b'b', 0]);
        let body = (u32::from(going)).to_le_bytes();
        let mut frame = Vec::new();
        frame.extend_from_slice(&[b'l', 4, 0, 1]); // little-endian SIGNAL
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
        frame.extend_from_slice(&1u32.to_le_bytes());
        frame.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        frame.extend_from_slice(&fields);
        while frame.len() % 8 != 0 {
            frame.push(0);
        }
        frame.extend_from_slice(&body);
        frame
    }

    let sleep_frame = build_signal("PrepareForSleep", true);
    assert_eq!(
        parse_dbus_prepare_for_sleep_frame(&sleep_frame),
        Some((sleep_frame.len(), Some(PlatformSignal::PowerSleeping)))
    );
    let wake_frame = build_signal("PrepareForSleep", false);
    assert_eq!(
        parse_dbus_prepare_for_sleep_frame(&wake_frame),
        Some((
            wake_frame.len(),
            Some(PlatformSignal::PowerWoke {
                sleep_duration: None
            })
        ))
    );
    assert_eq!(
        parse_dbus_prepare_for_sleep_frame(&sleep_frame[..10]),
        None
    );
}

#[test]
fn power_guard_install_and_drop_are_raii_safe() {
    let guard = install(|_signal| {});
    drop(guard);
}
