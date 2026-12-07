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
        let path = store.directory.join("daemon-profiles-v1.json");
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
        ProfileEndpoint::parse_url("octarium://[::1]:7878").unwrap(),
        ProfileEndpoint::Url {
            url: "octarium://[::1]:7878".into()
        }
    );
    assert_eq!(
        ProfileEndpoint::parse_url("unix:///tmp/octarium.sock").unwrap(),
        ProfileEndpoint::Unix {
            socket: PathBuf::from("/tmp/octarium.sock")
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
    use std::os::unix::fs::{PermissionsExt, symlink};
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
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(store.load().is_err(), "a writable ancestor must be refused");
    assert_eq!(
        std::fs::metadata(root.path()).unwrap().permissions().mode() & 0o777,
        0o777,
        "read must not repair permissions or mutate trust storage"
    );
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&store.directory, std::fs::Permissions::from_mode(0o750)).unwrap();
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
    let visited = std::cell::RefCell::new(Vec::new());
    storage::prepare_directory(&store.directory, |path| {
        visited.borrow_mut().push(path.to_path_buf());
        if path == store.directory.parent().unwrap() {
            Err(io::Error::other("injected parent sync failure"))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert!(!store.directory.join("daemon-profiles-v1.json").exists());
    assert_eq!(visited.borrow()[0], store.directory);
    let retried = std::cell::RefCell::new(Vec::new());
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
fn profile_connect_allows_an_unrelated_edit_during_first_trust() {
    use octarium_wire::ids::{WireBackendId, WireServiceId};

    let (root, store) = store();
    let profile = id("secondary");
    let backend = BackendId::parse("secondary-backend").unwrap();
    let (socket_dir, socket, server) = crate::ipc::fixtures::scripted_registry_daemon(
        WireServiceId {
            backend: WireBackendId {
                value: backend.as_str().into(),
            },
            epoch: 7,
        },
        {
            let store = store.clone();
            let other_socket = root.path().join("other.sock");
            move || {
                let catalog = store.load().unwrap();
                store
                    .edit(
                        catalog.revision,
                        ProfileEdit::Add {
                            id: id("other"),
                            configuration: local("Other", other_socket.to_str().unwrap()),
                        },
                    )
                    .unwrap();
            }
        },
    );
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: profile.clone(),
                configuration: local("Secondary", socket.to_str().unwrap()),
            },
        )
        .unwrap();
    let mut connections = ProfileConnections::new(store.clone());
    connections.connect(&profile).unwrap();
    assert_eq!(
        connections
            .control(&profile)
            .unwrap()
            .daemon_service_id()
            .unwrap()
            .backend,
        backend
    );
    let saved = store.load().unwrap();
    assert_eq!(saved.get(&profile).unwrap().expected_backend, Some(backend));
    assert!(saved.get(&id("other")).is_some());
    connections.disconnect(&profile);
    server.join().unwrap();
    drop(socket_dir);
}

#[test]
fn two_local_registrations_connect_disconnect_and_remove_independently() {
    struct DaemonGuard(Option<crate::LocalDaemon>);
    impl Drop for DaemonGuard {
        fn drop(&mut self) {
            if let Some(daemon) = self.0.take() {
                daemon.shutdown();
            }
        }
    }
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let root = tempfile::Builder::new()
        .prefix("profiles-")
        .tempdir_in("/tmp")
        .unwrap();
    let a_socket = root.path().join("a.sock");
    let b_socket = root.path().join("b.sock");
    let mut a = DaemonGuard(Some(
        crate::LocalDaemon::start(
            program.clone(),
            &a_socket,
            root.path().join("data-a"),
            None,
            "profiles-test",
            "test",
        )
        .unwrap(),
    ));
    let _b = DaemonGuard(Some(
        crate::LocalDaemon::start(
            program,
            &b_socket,
            root.path().join("data-b"),
            None,
            "profiles-test",
            "test",
        )
        .unwrap(),
    ));
    let store = ProfileStore::new(root.path().join("client")).unwrap();
    let first = store
        .edit(
            0,
            ProfileEdit::Add {
                id: id("a"),
                configuration: local("A", a_socket.to_str().unwrap()),
            },
        )
        .unwrap();
    store
        .edit(
            first.revision,
            ProfileEdit::Add {
                id: id("b"),
                configuration: local("B", b_socket.to_str().unwrap()),
            },
        )
        .unwrap();
    assert!(
        store.local_profile(&id("a")).is_err(),
        "unverified registration cannot launch the desktop"
    );
    let mut flow = ProfileConnections::new(store.clone());
    flow.connect(&id("a")).unwrap();
    flow.connect(&id("b")).unwrap();
    let original_a = flow.control(&id("a")).unwrap();
    let original_b = flow.control(&id("b")).unwrap();
    let a_service = original_a.daemon_service_id().unwrap();
    let b_service = original_b.daemon_service_id().unwrap();
    assert_ne!(a_service.backend, b_service.backend);
    let resolved = store.local_profile(&id("a")).unwrap();
    assert!(resolved.launch().is_none());
    assert_eq!(
        resolved.expected_backend(),
        Some(a_service.backend.as_str())
    );
    flow.disconnect(&id("a"));
    assert!(flow.control(&id("a")).is_err());
    original_a.registry_snapshot().unwrap();
    flow.control(&id("b")).unwrap().registry_snapshot().unwrap();
    flow.connect(&id("a")).unwrap();
    let catalog = store.load().unwrap();
    flow.edit(catalog.revision, ProfileEdit::Remove { id: id("a") })
        .unwrap();
    assert!(flow.control(&id("a")).is_err());
    original_a.registry_snapshot().unwrap();
    flow.control(&id("b")).unwrap().registry_snapshot().unwrap();
    a.0.take().unwrap().shutdown();
    assert_eq!(
        flow.control(&id("b")).unwrap().daemon_service_id().unwrap(),
        b_service
    );
    let saved = store.load().unwrap();
    assert_eq!(saved.profiles.len(), 1);
    assert_eq!(
        saved.profiles[0].expected_backend.as_ref(),
        Some(&b_service.backend)
    );
}

#[test]
fn locked_store_refuses_a_competing_writer_and_uses_private_files() {
    use std::os::unix::fs::PermissionsExt;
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
        std::fs::metadata(store.directory.join("daemon-profiles-v1.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[test]
fn dial_policy_distinguishes_desktop_managed_attach_only_remote_and_connector() {
    let attached = DaemonTarget::attach("/tmp/attach-only.sock");
    assert_eq!(attached.policy(), DialPolicy::AttachOnly);
    assert_eq!(
        attached.local_socket(),
        Some(std::path::Path::new("/tmp/attach-only.sock"))
    );

    let remote = DaemonTarget::remote("127.0.0.1", 7000, Some("b1".into()));
    assert_eq!(remote.policy(), DialPolicy::Remote);
    assert!(remote.local_socket().is_none());

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let managed = DaemonTarget::from_local_profile(managed_profile_from_environment());
        assert_eq!(managed.policy(), DialPolicy::DesktopManaged);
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
    };
    assert_eq!(
        DaemonTarget::from_profile_record(&unix_record)
            .unwrap()
            .policy(),
        DialPolicy::AttachOnly
    );

    let remote_record = ProfileRecord {
        id: id("r"),
        revision: 0,
        configuration: ProfileDraft::from_url("Remote", "tcp://127.0.0.1:9000").unwrap(),
        expected_backend: None,
    };
    assert_eq!(
        DaemonTarget::from_profile_record(&remote_record)
            .unwrap()
            .policy(),
        DialPolicy::Remote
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
    };
    assert!(matches!(
        DaemonTarget::from_profile_record(&pinned_quic),
        Err(ProfileError::Unsupported)
    ));
}
