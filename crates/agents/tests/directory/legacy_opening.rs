use std::{sync::Arc, time::Duration};

use octarium_agent_protocol::{
    AgentCatalogError, AgentKey, AgentRegistration, AgentRegistry, ModelCatalog, NativeSessionRef,
};
use octarium_domain::SessionId;

use octarium_agents::AgentDirectory;

use crate::test_support::{Fake, Fixture, Trace, fixture};

fn directory(f: &Fixture) -> AgentDirectory {
    let fake = Arc::new(Fake {
        key: "first",
        saved: vec![],
        trace: Arc::new(Trace::default()),
    });
    let mut registry = AgentRegistry::new();
    registry
        .register(
            AgentRegistration::new(fake.clone(), fake).with_catalog(Arc::new(
                octarium_pi::agent::catalog::PiCatalog::with_model_reader(Arc::new(|_| {
                    Ok(ModelCatalog::default())
                })),
            )),
        )
        .unwrap();
    AgentDirectory::new(registry, AgentKey::new("first"))
        .unwrap()
        .scoped(f.registry.clone(), f.workspace.clone())
}

#[test]
fn legacy_file_adopts_native_header_only_after_current_opening_acceptance() {
    for scenario in ["accepted", "aba", "foreign", "legacy", "duplicate"] {
        let f = fixture();
        let directory = directory(&f);
        let local = SessionId::new("local-retained-tab");
        directory.bind(&local).unwrap();
        let catalog = directory.bound_catalog(&local).unwrap();
        let foreign = f._dir.path().join("other-workspace");
        std::fs::create_dir(&foreign).unwrap();
        let path = f.root.join("native.jsonl");
        let bytes = format!(
            "{}\n",
            serde_json::json!({
                "type": "session", "version": if scenario == "legacy" {2} else {3},
                "id": "agent-native-id", "cwd": if scenario == "foreign" { &foreign } else { &f.root },
            })
        );
        std::fs::write(&path, &bytes).unwrap();
        let native = NativeSessionRef::file(&path);
        let result = catalog.open_saved(&f.root, &local, &native);
        assert!(
            f.registry.session_binding(&local).is_none(),
            "producer is read-only"
        );
        if matches!(scenario, "foreign" | "legacy") {
            assert!(result.is_err());
        } else {
            let opening = result.unwrap();
            assert_eq!(opening.session, local);
            assert_eq!(
                opening.binding.as_ref().unwrap().native.session_id.0,
                "agent-native-id"
            );
            if scenario == "aba" {
                let mut definition = f
                    .registry
                    .snapshot()
                    .workspaces
                    .into_iter()
                    .find(|workspace| workspace.id == f.workspace.workspace)
                    .unwrap();
                definition.session_ids.clear();
                f.registry.update_workspace(definition).unwrap();
                directory.bind(&local).unwrap();
            } else if scenario == "duplicate" {
                let another = SessionId::new("another-local");
                directory.bind(&another).unwrap();
                f.registry
                    .confirm_session_binding(octarium_store::persistence::SessionBinding::new(
                        another,
                        f.workspace.workspace.clone(),
                        AgentKey::new("first"),
                        opening.binding.as_ref().unwrap().native.clone(),
                    ))
                    .unwrap();
            }
            let accepted = catalog.admit_opening(opening);
            if scenario == "accepted" {
                let opened = accepted.unwrap();
                assert!(opened.history.batch.entries.is_empty());
                let binding = f.registry.session_binding(&local).unwrap();
                assert_eq!(binding.native.session_id.0, "agent-native-id");
                assert_eq!(binding.native.locator, native);
                let cold = directory
                    .bound_catalog(&local)
                    .unwrap()
                    .open_saved(&f.root, &local, &native)
                    .unwrap();
                assert_eq!(cold.session, local);
                let other_path = f.root.join("different-native-source.jsonl");
                std::fs::write(&other_path, &bytes).unwrap();
                assert!(matches!(
                    directory.bound_catalog(&local).unwrap().open_saved(
                        &f.root,
                        &local,
                        &NativeSessionRef::file(other_path)
                    ),
                    Err(AgentCatalogError::Conflict { .. })
                ));
            } else {
                assert!(accepted.is_err());
                assert!(f.registry.session_binding(&local).is_none());
            }
        }
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes.as_bytes(),
            "native store is unchanged"
        );
    }
}

#[cfg(unix)]
#[test]
fn legacy_opening_refuses_a_fifo_without_waiting_for_a_writer() {
    use std::{ffi::CString, os::unix::ffi::OsStrExt as _};
    let f = fixture();
    let directory = directory(&f);
    let local = SessionId::new("fifo-local");
    directory.bind(&local).unwrap();
    let catalog = directory.bound_catalog(&local).unwrap();
    let path = f.root.join("native.fifo");
    let cpath = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: cpath is NUL-terminated and lives through the call.
    assert_eq!(unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) }, 0);
    let (send, receive) = std::sync::mpsc::channel();
    let worker_path = path.clone();
    let workspace = f.root.clone();
    let worker = std::thread::spawn(move || {
        send.send(
            catalog
                .open_saved(&workspace, &local, &NativeSessionRef::file(worker_path))
                .is_err(),
        )
        .unwrap();
    });
    let result = receive.recv_timeout(Duration::from_secs(2));
    if result.is_err() {
        // Unblock a regressed blocking open before joining the test thread.
        let _ = std::fs::OpenOptions::new().write(true).open(path);
    }
    worker.join().unwrap();
    assert!(result.unwrap());
}
