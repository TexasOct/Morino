use std::{
    cell::RefCell,
    fs::Permissions,
    os::unix::fs::{PermissionsExt, symlink},
};

use morino_paths::UserPaths;

use super::*;

fn id(value: &str) -> ProfileId {
    ProfileId::parse(value).unwrap()
}
fn local(label: &str, socket: &str) -> ProfileDraft {
    ProfileDraft {
        label: label.into(),
        endpoint: ProfileEndpoint::Unix {
            socket: socket.into(),
        },
    }
}
fn store() -> (tempfile::TempDir, ProfileStore) {
    let root = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(root.path().join("client")).unwrap();
    (root, store)
}

#[test]
fn offline_registration_round_trip_edit_remove_and_conflict() {
    let (_root, store) = store();
    assert_eq!(store.load().unwrap(), ProfileCatalog::default());
    let first = store
        .edit(
            0,
            ProfileEdit::Add {
                id: id("local"),
                configuration: local("Local", "/tmp/first.sock"),
            },
        )
        .unwrap();
    assert_eq!(first.revision, 1);
    let independent = ProfileStore::new(store.directory.clone()).unwrap();
    assert_eq!(independent.load().unwrap(), first);
    assert!(matches!(
        independent.edit(0, ProfileEdit::Remove { id: id("local") }),
        Err(ProfileError::Conflict)
    ));
    let second = independent
        .edit(
            1,
            ProfileEdit::Update {
                id: id("local"),
                configuration: local("Renamed", "/tmp/second.sock"),
            },
        )
        .unwrap();
    assert_eq!(
        second.get(&id("local")).unwrap().configuration.label,
        "Renamed"
    );
    let last = store
        .edit(2, ProfileEdit::Remove { id: id("local") })
        .unwrap();
    assert!(last.profiles.is_empty());
    assert_eq!(last.revision, 3);
}

#[test]
fn invalid_or_future_documents_are_preserved_not_replaced_with_defaults() {
    for bytes in [
        b"{".as_slice(),
        br#"{"version":2,"revision":0,"profiles":[]}"#,
        br#"{"version":1,"revision":0,"profiles":[],"private_key":"not-accepted"}"#,
    ] {
        let (_root, store) = store();
        std::fs::create_dir_all(&store.directory).unwrap();
        let path = store.directory.join("profiles.json");
        std::fs::write(&path, bytes).unwrap();
        assert!(store.load().is_err());
        assert!(
            store
                .edit(
                    0,
                    ProfileEdit::Add {
                        id: id("new"),
                        configuration: local("New", "/tmp/new.sock")
                    }
                )
                .is_err()
        );
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn remote_registration_is_offline_and_never_reports_connected() {
    let (_root, store) = store();
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: id("remote"),
                configuration: ProfileDraft {
                    label: "Remote pinned QUIC not deployed".into(),
                    endpoint: ProfileEndpoint::Remote {
                        host: "example.test".into(),
                        port: 7878,
                        server_pin: Some("ab".repeat(32)),
                    },
                },
            },
        )
        .unwrap();
    let mut flow = ProfileConnections::new(store.clone());
    assert_eq!(flow.snapshot().unwrap()[0].1, ProfileStatus::Unsupported);
    assert!(matches!(
        flow.connect(&id("remote")),
        Err(ProfileError::Unsupported)
    ));
    // Unsupported is a capability state, not a failed network attempt.
    assert_eq!(flow.snapshot().unwrap()[0].1, ProfileStatus::Unsupported);
    assert!(store.load().unwrap().profiles[0].expected_backend.is_none());
}

#[test]
fn url_profile_parses_normalizes_and_rejects_invalid_inputs() {
    assert_eq!(
        ProfileEndpoint::parse_url("TCP://127.0.0.1:7878").unwrap(),
        ProfileEndpoint::Url {
            url: "tcp://127.0.0.1:7878".into()
        }
    );
    assert_eq!(
        ProfileEndpoint::parse_url("morino://[::1]:7878").unwrap(),
        ProfileEndpoint::Url {
            url: "morino://[::1]:7878".into()
        }
    );
    assert_eq!(
        ProfileEndpoint::parse_url("unix:///tmp/morino.sock").unwrap(),
        ProfileEndpoint::Unix {
            socket: PathBuf::from("/tmp/morino.sock")
        }
    );
    for invalid in [
        "127.0.0.1:7878",
        "http://127.0.0.1:7878",
        "tcp://user@127.0.0.1:7878",
        "tcp://127.0.0.1:7878/path",
        "tcp://127.0.0.1:0",
        "tcp://127.0.0.1",
        "unix://relative.sock",
    ] {
        assert!(
            ProfileEndpoint::parse_url(invalid).is_err(),
            "expected error for {invalid}"
        );
    }
}

#[test]
fn validation_and_duplicate_endpoints_do_not_modify_the_catalog() {
    let (_root, store) = store();
    assert!(ProfileId::parse("../bad").is_err());
    assert!(ProfileId::parse("bad\n").is_err());
    for configuration in [
        local("", "/tmp/ok.sock"),
        local("Bad", "relative.sock"),
        local("Bad", "/tmp/../ok.sock"),
        ProfileDraft {
            label: "Bad".into(),
            endpoint: ProfileEndpoint::Remote {
                host: "token@example.test".into(),
                port: 7878,
                server_pin: None,
            },
        },
        ProfileDraft {
            label: "Bad".into(),
            endpoint: ProfileEndpoint::Remote {
                host: "example.test".into(),
                port: 0,
                server_pin: None,
            },
        },
    ] {
        assert!(
            store
                .edit(
                    0,
                    ProfileEdit::Add {
                        id: id("bad"),
                        configuration
                    }
                )
                .is_err()
        );
        assert_eq!(store.load().unwrap().revision, 0);
    }
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: id("a"),
                configuration: local("A", "/tmp/a.sock"),
            },
        )
        .unwrap();
    assert!(
        store
            .edit(
                1,
                ProfileEdit::Add {
                    id: id("b"),
                    configuration: local("B", "/tmp/a.sock")
                }
            )
            .is_err()
    );
    assert_eq!(store.load().unwrap().profiles.len(), 1);
}

#[test]
fn reading_registrations_rejects_redirected_or_writable_directories_without_mutation() {
    let (root, store) = store();
    assert_eq!(store.load().unwrap(), ProfileCatalog::default());
    assert!(
        !store.directory.exists(),
        "read must not create directories"
    );
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: id("a"),
                configuration: local("A", "/tmp/a.sock"),
            },
        )
        .unwrap();
    let alias = root.path().join("redirect");
    symlink(&store.directory, &alias).unwrap();
    assert!(
        ProfileStore::new(alias).unwrap().load().is_err(),
        "a redirected catalog must not grant desktop attach authority"
    );
    std::fs::set_permissions(root.path(), Permissions::from_mode(0o777)).unwrap();
    assert!(store.load().is_err(), "a writable ancestor must be refused");
    assert_eq!(
        std::fs::metadata(root.path()).unwrap().permissions().mode() & 0o777,
        0o777,
        "read must not repair permissions or mutate trust storage"
    );
    std::fs::set_permissions(root.path(), Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&store.directory, Permissions::from_mode(0o750)).unwrap();
    assert_eq!(store.load().unwrap().profiles.len(), 1);
    assert_eq!(
        std::fs::metadata(&store.directory)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o750
    );
}

#[test]
fn first_save_syncs_ancestors_and_a_failed_sync_is_not_acknowledged() {
    let (_root, store) = store();
    let visited = RefCell::new(Vec::new());
    storage::prepare_directory(&store.directory, |path| {
        visited.borrow_mut().push(path.to_path_buf());
        if path == store.directory.parent().unwrap() {
            Err(io::Error::other("injected parent sync failure"))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert!(!store.directory.join("profiles.json").exists());
    assert_eq!(visited.borrow()[0], store.directory);
    let retried = RefCell::new(Vec::new());
    storage::prepare_directory(&store.directory, |path| {
        retried.borrow_mut().push(path.to_path_buf());
        Ok(())
    })
    .unwrap();
    assert_eq!(
        *retried.borrow(),
        store
            .directory
            .ancestors()
            .map(std::path::Path::to_path_buf)
            .collect::<Vec<_>>()
    );
}

#[test]
fn pinned_endpoint_cannot_be_retargeted_and_identity_is_not_silently_rebound() {
    let (_root, store) = store();
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: id("a"),
                configuration: local("A", "/tmp/a.sock"),
            },
        )
        .unwrap();
    let backend = BackendId::parse("backend-a").unwrap();
    let pinned = store.bind(1, &id("a"), &backend).unwrap();
    assert!(
        store
            .edit(
                pinned.revision,
                ProfileEdit::Update {
                    id: id("a"),
                    configuration: local("B", "/tmp/b.sock")
                }
            )
            .is_err()
    );
    assert!(matches!(
        store.bind(2, &id("a"), &BackendId::parse("other").unwrap()),
        Err(ProfileError::WrongBackend)
    ));
    let renamed = store
        .edit(
            2,
            ProfileEdit::Update {
                id: id("a"),
                configuration: local("Renamed", "/tmp/a.sock"),
            },
        )
        .unwrap();
    assert_eq!(
        renamed.profiles[0].expected_backend.as_ref(),
        Some(&backend)
    );
    let with_second = store
        .edit(
            renamed.revision,
            ProfileEdit::Add {
                id: id("alias"),
                configuration: local("Alias", "/tmp/alias.sock"),
            },
        )
        .unwrap();
    assert!(matches!(
        store.bind(with_second.revision, &id("alias"), &backend),
        Err(ProfileError::DuplicateBackend)
    ));
    assert_eq!(
        store.load().unwrap(),
        with_second,
        "duplicate backend cannot persist a second trust or merge authority"
    );
}

#[test]
fn locked_store_refuses_a_competing_writer_and_uses_private_files() {
    let (_root, store) = store();
    let lock = storage::lock(&store.directory).unwrap();
    assert!(
        store
            .edit(
                0,
                ProfileEdit::Add {
                    id: id("a"),
                    configuration: local("A", "/tmp/a.sock")
                }
            )
            .is_err()
    );
    drop(lock);
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: id("a"),
                configuration: local("A", "/tmp/a.sock"),
            },
        )
        .unwrap();
    assert_eq!(
        std::fs::metadata(store.directory.join("profiles.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[test]
fn target_kinds_keep_local_socket_scope_and_reject_unsupported_profiles() {
    let attached = DaemonTarget::attach("/tmp/attach-only.sock");
    assert_eq!(
        attached.local_socket(),
        Some(std::path::Path::new("/tmp/attach-only.sock"))
    );

    let remote = DaemonTarget::remote("127.0.0.1", 7000, Some("b1".into()));
    assert!(remote.local_socket().is_none());

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let managed = DaemonTarget::from_local_profile(managed_profile_from_environment());
        assert!(managed.is_default_local_socket());
    }

    let unix_record = ProfileRecord {
        id: id("u"),
        revision: 0,
        configuration: ProfileDraft {
            label: "Unix".into(),
            endpoint: ProfileEndpoint::Unix {
                socket: std::path::PathBuf::from("/tmp/saved.sock"),
            },
        },
        expected_backend: Some(BackendId::parse("saved-backend").unwrap()),
        color: None,
    };
    assert_eq!(
        DaemonTarget::from_profile_record(&unix_record)
            .unwrap()
            .local_socket(),
        Some(std::path::Path::new("/tmp/saved.sock"))
    );

    let remote_record = ProfileRecord {
        id: id("r"),
        revision: 0,
        configuration: ProfileDraft::from_url("Remote", "tcp://127.0.0.1:9000").unwrap(),
        expected_backend: None,
        color: None,
    };
    assert!(
        DaemonTarget::from_profile_record(&remote_record)
            .unwrap()
            .local_socket()
            .is_none()
    );

    let pinned_quic = ProfileRecord {
        id: id("q"),
        revision: 0,
        configuration: ProfileDraft {
            label: "Pinned".into(),
            endpoint: ProfileEndpoint::Remote {
                host: "example.com".into(),
                port: 9443,
                server_pin: Some("00".repeat(32)),
            },
        },
        expected_backend: None,
        color: None,
    };
    assert!(matches!(
        DaemonTarget::from_profile_record(&pinned_quic),
        Err(ProfileError::Unsupported)
    ));
}

#[test]
fn ios_readonly_container_saves_credentials_and_profiles_without_syncing_above_sandbox_root() {
    struct UnlockGuard(std::path::PathBuf);
    impl Drop for UnlockGuard {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, Permissions::from_mode(0o755));
        }
    }

    let root = tempfile::tempdir().unwrap();
    let container = root.path().join("container");
    let library = container.join("Library");
    std::fs::create_dir_all(&library).unwrap();
    std::fs::set_permissions(&library, Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&container, Permissions::from_mode(0o555)).unwrap();
    let _unlock = UnlockGuard(container.clone());

    let home_os = container.as_os_str().to_os_string();
    let paths = UserPaths::from_ios_environment(|name| (name == "HOME").then(|| home_os.clone()));
    let client_dir = paths.client().to_path_buf();
    let profile_dir = client_dir.join("hosts");
    let credentials_dir = paths.paired_credentials();
    let app_support = library.join("Application Support");
    let morino = app_support.join("Morino");
    assert_eq!(client_dir, morino.join("data/client"));

    let visited = RefCell::new(Vec::new());
    storage::prepare_directory_with_sandbox(&profile_dir, Some(&app_support), |path| {
        visited.borrow_mut().push(path.to_path_buf());
        Ok(())
    })
    .unwrap();
    assert_eq!(
        *visited.borrow(),
        vec![
            profile_dir.clone(),
            client_dir.clone(),
            morino.join("data"),
            morino.clone(),
            app_support.clone()
        ]
    );

    let creds = credentials::PairedCredentials {
        device_id: "ios-device-1".into(),
        server_pin: format!("sha256:{}", "ab".repeat(32)),
        client_cert_der_b64: "AQID".into(),
        client_key_der_b64: "BAUG".into(),
        route_revision: 0,
        direct: None,
        relays: Vec::new(),
        relay: None,
    };
    let cred_store = credentials::CredentialStore::new(&credentials_dir);
    cred_store.save(&creds).unwrap();
    let cred_path = credentials_dir.join("ios-device-1.json");
    assert_eq!(
        std::fs::metadata(&cred_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(cred_store.load("ios-device-1").unwrap(), creds);

    let store = ProfileStore::new(profile_dir)
        .unwrap()
        .with_credentials_dir(credentials_dir);
    let backend = BackendId::parse("paired-backend").unwrap();
    let (profile_id, saved) = store
        .add_paired(
            ProfileDraft {
                label: "Mac".into(),
                endpoint: ProfileEndpoint::PairedTls {
                    host: "127.0.0.1".into(),
                    port: 47879,
                    server_pin: creds.server_pin.clone(),
                    device_id: creds.device_id.clone(),
                    endpoints: vec!["127.0.0.1".into()],
                    user_override: None,
                },
            },
            backend,
        )
        .unwrap();
    assert_eq!(store.load().unwrap(), saved);
    assert!(saved.get(&profile_id).is_some());

    let legacy_err =
        credentials::CredentialStore::new(&container.join(".morino/client/paired-credentials"))
            .save(&creds)
            .unwrap_err();
    assert_eq!(legacy_err.kind(), io::ErrorKind::PermissionDenied);
    assert!(!container.join(".morino").exists());
}

#[test]
fn relay_only_paired_tls_profile_validates_and_drops_direct_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let creds_dir = dir.path().join("creds");
    let store = ProfileStore::new(dir.path().join("profiles")).unwrap();
    let pin = format!("sha256:{}", "cd".repeat(32));
    let backend = BackendId::parse("relay-backend").unwrap();
    let (id, saved) = store
        .add_paired(
            ProfileDraft {
                label: "Fedora Relay".into(),
                endpoint: ProfileEndpoint::PairedTls {
                    host: "relay".into(),
                    port: 0,
                    server_pin: pin,
                    device_id: "dev-relay-1".into(),
                    endpoints: vec![],
                    user_override: None,
                },
            },
            backend,
        )
        .unwrap();
    let record = saved.get(&id).unwrap();
    let target = DaemonTarget::from_profile_record_in(record, &creds_dir).unwrap();
    assert!(matches!(
        target,
        DaemonTarget::PairedTls {
            port: 0,
            endpoints,
            ..
        } if endpoints.is_empty()
    ));

    let store_creds = credentials::CredentialStore::new(&creds_dir);
    store_creds
        .save(&credentials::PairedCredentials {
            device_id: "dev-relay-1".into(),
            server_pin: format!("sha256:{}", "cd".repeat(32)),
            client_cert_der_b64: "AQID".into(),
            client_key_der_b64: "BAUG".into(),
            route_revision: 1,
            direct: None,
            relays: vec![morino_wire::pairing::WireRelayGrant {
                endpoint_id: "relay-1".into(),
                label: "Primary".into(),
                priority: 1,
                enrollment: morino_wire::pairing::WireRouteEnrollment::Implicit,
                target: morino_wire::pairing::WireRelayGrantTarget::MorinoRelay {
                    url: "https://relay.example.com/".into(),
                    host_id: "h".repeat(64),
                    device_id: "dev-relay-1".into(),
                    device_relay_key_b64: "AQID".into(),
                    allow_p2p: true,
                },
            }],
            relay: None,
        })
        .unwrap();
    let target_with_relay = DaemonTarget::from_profile_record_in(record, &creds_dir).unwrap();
    assert_eq!(
        target_with_relay.endpoint_summary(),
        morino_ui_workspace::snapshot::DaemonEndpointSummary::PairedTls {
            host: String::new(),
            port: 0,
            device_id: "dev-relay-1".into(),
        }
    );
    assert_eq!(
        credentials::relay_address_for_device(&creds_dir, "dev-relay-1").as_deref(),
        Some("https://relay.example.com")
    );
}
