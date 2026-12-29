//! Unit tests for `remote_tls`: migration v1->v2, deduplication, and conflicts.
use std::{fs, os::unix::fs::PermissionsExt, sync::Arc};

use morino_wire::{
    WIRE_SCHEMA_VERSION,
    error::WireErrorCode,
    ids::{WireBackendId, WireServiceId},
    pairing::{
        WireRelayProviderConfig, WireStandbyPolicy, WireTransportUpdate, WireTransportUpsert,
    },
};
use tokio::sync::oneshot;

use super::{Service, collect_endpoints_with, config, validate_advertise_hosts};

#[test]
fn migration_matrix_covers_direct_relay_legacy_file_and_fresh_install() {
    // 1. Legacy transport.json mode=direct with relay -> direct enabled, relay kept disabled.
    let dir1 = tempfile::tempdir().unwrap();
    fs::write(
        dir1.path().join(config::TRANSPORT_FILE),
        r#"{"mode":"direct","advertise_hosts":["a.example.com"],"relay":{"kind":"cloudflare_worker","url":"https://relay.example.com","secret":"s1"}}"#,
    )
    .unwrap();
    fs::set_permissions(
        dir1.path().join(config::TRANSPORT_FILE),
        PermissionsExt::from_mode(0o600),
    )
    .unwrap();
    let (v2_1, migrated_1) = config::load_or_migrate(dir1.path());
    assert!(migrated_1);
    assert!(v2_1.direct.enabled);
    assert_eq!(v2_1.direct.advertise_hosts, vec!["a.example.com"]);
    assert_eq!(v2_1.transports.len(), 1);
    assert_eq!(v2_1.transports[0].id, "relay-primary");
    assert!(!v2_1.transports[0].enabled);

    // 2. Legacy transport.json mode=relay with relay -> direct disabled, relay enabled.
    let dir2 = tempfile::tempdir().unwrap();
    fs::write(
        dir2.path().join(config::TRANSPORT_FILE),
        r#"{"mode":"relay","advertise_hosts":[],"relay":{"kind":"cloudflare_worker","url":"https://relay.example.com","secret":"s1"}}"#,
    )
    .unwrap();
    fs::set_permissions(
        dir2.path().join(config::TRANSPORT_FILE),
        PermissionsExt::from_mode(0o600),
    )
    .unwrap();
    let (v2_2, migrated_2) = config::load_or_migrate(dir2.path());
    assert!(migrated_2);
    assert!(!v2_2.direct.enabled);
    assert_eq!(v2_2.transports.len(), 1);
    assert!(v2_2.transports[0].enabled);

    // 3. No transport.json, only legacy relay.json -> direct enabled, relay enabled.
    let dir3 = tempfile::tempdir().unwrap();
    fs::write(
        dir3.path().join(config::LEGACY_RELAY_FILE),
        r#"{"kind":"cloudflare_worker","url":"https://relay.example.com","secret":"s1"}"#,
    )
    .unwrap();
    fs::set_permissions(
        dir3.path().join(config::LEGACY_RELAY_FILE),
        PermissionsExt::from_mode(0o600),
    )
    .unwrap();
    let (v2_3, migrated_3) = config::load_or_migrate(dir3.path());
    assert!(migrated_3);
    assert!(v2_3.direct.enabled);
    assert_eq!(v2_3.transports.len(), 1);
    assert!(v2_3.transports[0].enabled);

    // 4. Fresh install -> direct enabled, empty transports, revision 1.
    let dir4 = tempfile::tempdir().unwrap();
    let (v2_4, migrated_4) = config::load_or_migrate(dir4.path());
    assert!(!migrated_4);
    assert!(v2_4.direct.enabled);
    assert!(v2_4.transports.is_empty());
    assert_eq!(v2_4.route_revision, 1);
}

#[tokio::test]
async fn canonical_key_upsert_deduplicates_and_update_rejects_collisions() {
    let dir = tempfile::tempdir().unwrap();
    let (_ctrl, mut svc) = Service::new(
        dir.path().to_path_buf(),
        "backend-test".to_owned(),
        Arc::new(|| "TestHost".to_owned()),
    );
    let make_upsert = |url: &str, label: &str| WireTransportUpsert {
        schema: WIRE_SCHEMA_VERSION,
        service: WireServiceId {
            backend: WireBackendId {
                value: "backend-test".to_owned(),
            },
            epoch: 1,
        },
        label: label.to_owned(),
        enabled: false,
        priority: None,
        standby_policy: WireStandbyPolicy::Auto,
        config: WireRelayProviderConfig::MorinoRelay {
            url: url.to_owned(),
            public_url: None,
            secret: Some("shared-secret".to_owned()),
            allow_p2p: true,
        },
    };
    let (tx1, rx1) = oneshot::channel();
    svc.start_transport_upsert(make_upsert("https://relay-a.example.com", "Relay A"), tx1);
    let r1 = rx1.await.unwrap().unwrap();
    assert!(!r1.reused);

    // Same normalized URL + secret -> reused.
    let (tx2, rx2) = oneshot::channel();
    svc.start_transport_upsert(make_upsert("https://RELAY-A.example.com/", "Relay A2"), tx2);
    let r2 = rx2.await.unwrap().unwrap();
    assert!(r2.reused);
    assert_eq!(r2.endpoint_id, r1.endpoint_id);

    // Distinct URL -> new entry.
    let (tx3, rx3) = oneshot::channel();
    svc.start_transport_upsert(make_upsert("https://relay-b.example.com", "Relay B"), tx3);
    let r3 = rx3.await.unwrap().unwrap();
    assert!(!r3.reused);
    assert_ne!(r3.endpoint_id, r1.endpoint_id);

    // Updating B to collide with A's URL returns Conflict.
    let collision = svc.transport_update(WireTransportUpdate {
        schema: WIRE_SCHEMA_VERSION,
        service: WireServiceId {
            backend: WireBackendId {
                value: "backend-test".to_owned(),
            },
            epoch: 1,
        },
        endpoint_id: r3.endpoint_id,
        label: None,
        enabled: None,
        priority: None,
        allow_p2p: None,
        standby_policy: None,
        url: Some("https://relay-a.example.com".to_owned()),
        public_url: None,
    });
    assert_eq!(collision.unwrap_err().code, WireErrorCode::Conflict);
}

#[test]
fn advertise_hosts_validation_and_endpoint_collection() {
    assert_eq!(
        validate_advertise_hosts(&[
            " host.example.com ".into(),
            "1.2.3.4".into(),
            "1.2.3.4".into()
        ])
        .unwrap(),
        vec!["host.example.com", "1.2.3.4"]
    );
    assert!(validate_advertise_hosts(&["https://bad.example.com".into()]).is_err());
    let endpoints = collect_endpoints_with(
        Some("pub.example.com"),
        vec!["192.168.1.20".into(), "192.168.1.10".into()],
    );
    assert_eq!(
        endpoints,
        vec![
            "pub.example.com",
            "192.168.1.10",
            "192.168.1.20",
            "127.0.0.1"
        ]
    );
}
