use std::time::Instant;

use morino_wire::{
    WIRE_SCHEMA_VERSION,
    pairing::{
        PairingPayload, WireDirectTransportSnapshot, WireHostTransportEntryStatus,
        WireHostTransportsSnapshot, WirePairedDevice, WirePairingRelay, WirePairingSession,
        WirePairingStatus, WirePendingPair, WireRelayProviderKind, WireRelayStatus,
        WireRouteEnrollment, WireStandbyPolicy,
    },
};
use ratatui::{Terminal, backend::TestBackend};

use super::{layout, theme::Theme, view};
use crate::pair::state::{InputAction, PairState, RpcEvent};

fn sample_session(relay: Option<WirePairingRelay>) -> WirePairingSession {
    let uri = PairingPayload {
        v: 1,
        name: "fedora-texas".into(),
        endpoints: vec!["192.168.1.42".into(), "100.64.0.8".into()],
        port: 47879,
        pin: "a4f918c27d55e1209876543210abcdef0123456789abcdef0123456789ab90e3".into(),
        token: "0123456789abcdef".into(),
        code: "482913".into(),
        relays: relay.into_iter().collect(),
        relay: None,
    }
    .encode_uri();
    WirePairingSession {
        schema: WIRE_SCHEMA_VERSION,
        session_id: "sess-1".into(),
        code: "482913".into(),
        pair_uri: uri,
        port: 47879,
        endpoints: vec!["192.168.1.42".into(), "100.64.0.8".into()],
        pin: "a4f918c27d55e1209876543210abcdef0123456789abcdef0123456789ab90e3".into(),
        host_name: "fedora-texas".into(),
        expires_in_secs: 168,
        bootstrap_relays: Vec::new(),
    }
}

fn render_text(state: &PairState, width: u16, height: u16, no_color: bool) -> String {
    let plan = layout::compute(state, width, height);
    let backend = TestBackend::new(width, plan.inline_height.min(height));
    let mut terminal = Terminal::new(backend).unwrap();
    let now = Instant::now();
    terminal
        .draw(|frame| view::render(frame, state, plan, Theme::forced(no_color), now))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn wide_viewport_renders_qr_side_by_side_with_code_and_relay() {
    let now = Instant::now();
    let mut state = PairState::new(
        "fedora-texas".into(),
        "/run/user/1000/daemon.sock".into(),
        true,
    );
    state.apply_rpc(
        RpcEvent::SessionStarted(Ok(sample_session(Some(
            WirePairingRelay::MorinoRelay {
                url: "https://relay.example.com".into(),
                host_id: None,
                pair_token: "tok-123".into(),
            },
        )))),
        now,
    );
    let text = render_text(&state, 140, 56, false);
    assert!(text.contains("◆ Morino · fedora-texas"), "{text}");
    assert!(text.contains("482 913"), "{text}");
    assert!(
        text.contains("https://relay.example.com · active"),
        "{text}"
    );
    assert!(!text.contains("Cloudflare Worker"), "{text}");
    assert!(text.contains("SPKI Pin"), "{text}");
    assert!(text.contains("Link"), "{text}");
    assert!(
        text.contains('█') || text.contains('▀') || text.contains('▄'),
        "{text}"
    );
}

#[test]
fn compact_viewport_falls_back_gracefully_without_clipped_qr() {
    let now = Instant::now();
    let mut state = PairState::new(
        "fedora-texas".into(),
        "/run/user/1000/daemon.sock".into(),
        true,
    );
    state.apply_rpc(RpcEvent::SessionStarted(Ok(sample_session(None))), now);
    let text = render_text(&state, 80, 24, true);
    assert!(text.contains("482 913"), "{text}");
    assert!(text.contains("SPKI Pin"), "{text}");
    assert!(text.contains("Link"), "{text}");
    assert!(text.contains("Terminal needs ≥"), "{text}");
    assert!(text.contains("press c to copy link"), "{text}");
    assert!(!text.contains('█'), "{text}");
}

#[test]
fn pending_approval_raw_link_and_devices_revoke_render_cleanly() {
    let now = Instant::now();
    let mut state = PairState::new(
        "fedora-texas".into(),
        "/run/user/1000/daemon.sock".into(),
        false,
    );
    let session = sample_session(None);
    let expected_uri = session.pair_uri.clone();
    state.apply_rpc(RpcEvent::SessionStarted(Ok(session.clone())), now);

    // Raw link view.
    state.apply_input(InputAction::ToggleRawLink, now);
    let raw = render_text(&state, 100, 28, false);
    assert!(raw.contains("Raw pairing link"), "{raw}");
    assert!(
        raw.replace('\n', "").contains(&expected_uri),
        "raw link must remain intact without side borders:\n{raw}"
    );
    state.apply_input(InputAction::Escape, now);

    // Inline approval card.
    state.apply_rpc(
        RpcEvent::StatusUpdated(Ok(WirePairingStatus {
            schema: WIRE_SCHEMA_VERSION,
            active: Some(session),
            pending: Some(WirePendingPair {
                request_id: "req-9e41".into(),
                device_name: "Texas MacBook Air".into(),
                verification_code: "482913".into(),
            }),
            devices: vec![WirePairedDevice {
                device_id: "dev-8f1c9a2b".into(),
                device_name: "Studio Mini".into(),
                fingerprint: "abcd1234ef567890".into(),
                paired_at_unix: 100,
                connected: true,
            }],
        })),
        now,
    );
    let approval = render_text(&state, 100, 28, false);
    assert!(approval.contains("Incoming pairing request"), "{approval}");
    assert!(approval.contains("Texas MacBook Air"), "{approval}");
    assert!(approval.contains("Allow"), "{approval}");
    assert!(approval.contains("Decline"), "{approval}");

    // Devices tab with inline revoke confirmation (reachable via Tab even while pending).
    state.apply_input(InputAction::SwitchTab, now);
    state.apply_input(InputAction::RevokeShortcut, now);
    let devices = render_text(&state, 100, 28, true);
    assert!(devices.contains("Studio Mini"), "{devices}");
    assert!(devices.contains("online"), "{devices}");
    assert!(devices.contains("Revoke \"Studio Mini\""), "{devices}");

    // Transport tab renders Direct controls and configured relays cleanly.
    let mut transport_state = PairState::new(
        "fedora-texas".into(),
        "/run/user/1000/daemon.sock".into(),
        false,
    );
    transport_state.transport = Some(WireHostTransportsSnapshot {
        schema: WIRE_SCHEMA_VERSION,
        route_revision: 3,
        direct: WireDirectTransportSnapshot {
            enabled: true,
            listening_port: Some(47879),
            endpoints: vec!["192.168.1.42".into()],
            advertise_hosts: vec![],
            managed_by_env: false,
            discovery_active: true,
            discovery_mdns: true,
            discovery_udp_port: 47878,
        },
        transports: vec![
            WireHostTransportEntryStatus {
                id: "ep-1".into(),
                canonical_key_short: "relay:abc12345".into(),
                label: "Tokyo Relay".into(),
                provider: WireRelayProviderKind::MorinoRelay,
                enabled: true,
                allow_p2p: true,
                priority: 1,
                standby_policy: WireStandbyPolicy::Auto,
                standby_cap: 2,
                managed_by_env: false,
                secret_configured: true,
                url: Some("https://relay.example.com".into()),
                public_url: None,
                hostname: None,
                tailnet_id: None,
                needs_host_auth: false,
                host_auth_url: None,
                enrollment: WireRouteEnrollment::Implicit,
                status: WireRelayStatus::Connected {
                    endpoint_summary: "relay.example.com".into(),
                },
            },
            WireHostTransportEntryStatus {
                id: "ep-2".into(),
                canonical_key_short: "ts:def67890".into(),
                label: "Tailscale".into(),
                provider: WireRelayProviderKind::Tailscale,
                enabled: true,
                allow_p2p: false,
                priority: 2,
                standby_policy: WireStandbyPolicy::Disabled,
                standby_cap: 0,
                managed_by_env: false,
                secret_configured: false,
                url: None,
                public_url: None,
                hostname: Some("fedora-texas.ts.net".into()),
                tailnet_id: None,
                needs_host_auth: false,
                host_auth_url: None,
                enrollment: WireRouteEnrollment::UpstreamAuth {
                    network_label: "Tailscale".into(),
                    upstream_url: Some("https://login.tailscale.com".into()),
                },
                status: WireRelayStatus::Disabled,
            },
        ],
        paired_device_count: 1,
    });
    transport_state.apply_input(InputAction::OpenTransport, now);
    let transport_view = render_text(&transport_state, 100, 28, false);
    assert!(transport_view.contains("Direct"), "{transport_view}");
    assert!(transport_view.contains("Tokyo Relay"), "{transport_view}");
    assert!(transport_view.contains("Morino Relay"), "{transport_view}");
    assert!(
        !transport_view.contains("Cloudflare Worker"),
        "{transport_view}"
    );
    assert!(transport_view.contains("Tailscale"), "{transport_view}");
    assert!(
        transport_view.contains("relay.example.com"),
        "{transport_view}"
    );
}
