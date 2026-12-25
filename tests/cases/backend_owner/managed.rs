//! Real local worker startup without any saved daemon registration.
use std::{
    collections::BTreeMap,
    fs,
    io::Error,
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use morino_client::{
    ClientControl,
    service_tests::{LocalLaunch, LocalProfile, ensure_private_directory},
};
use serde_json::Value;

use super::BackendOwner;

/// Only this fixture's freshly created process group may be signalled. Keep
/// the leader unreaped until the last group signal, so its ID cannot be reused.
struct OwnedSupervisor(Child);
impl Drop for OwnedSupervisor {
    fn drop(&mut self) {
        let group = self.0.id() as i32;
        // SAFETY: pre_exec creates this child's own session/group. Neither the
        // production daemon nor any process discovered by name/PID is targeted.
        unsafe {
            libc::kill(-group, libc::SIGTERM);
        }
        std::thread::sleep(Duration::from_millis(500));
        // The empty fixture has no agent/PTY activity. Bound teardown even when
        // the worker has not finished draining; the leader is still unreaped.
        unsafe {
            libc::kill(-group, libc::SIGKILL);
        }
        let _ = self.0.wait();
    }
}

#[test]
fn managed_local_worker_connects_without_a_registration_catalog() {
    let daemon = std::env::var_os("MORINO_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let supervisor = std::env::var_os("MORINO_TEST_SUPERVISOR")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let root = tempfile::Builder::new()
        .prefix("managed-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = root.path().join("daemon.sock");
    let client_directory = root.path().join("client");
    let data = root.path().join("data");
    let home = root.path().join("home");
    let deployment = data.join("manager/local");
    ensure_private_directory(&deployment).unwrap();
    ensure_private_directory(&home).unwrap();
    let environment = BTreeMap::from([
        ("HOME".into(), home.to_str().unwrap().into()),
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("MORINO_UI_DATA_DIR".into(), data.to_str().unwrap().into()),
        (
            "MORINO_SESSION_DIR".into(),
            root.path().join("sessions").to_str().unwrap().into(),
        ),
        (
            "MORINO_LOG_DIR".into(),
            root.path().join("logs").to_str().unwrap().into(),
        ),
    ]);
    let launch = LocalLaunch::new(
        daemon,
        supervisor.clone(),
        &data,
        root.path().join("sessions"),
    )
    .with_environment(environment.clone());
    // Own the real supervisor explicitly so this test can always tear it down.
    // Endpoint and private directory travel on the command line: nothing about
    // this deployment is read back from disk.
    let diagnostics = fs::File::create(root.path().join("supervisor-stderr.log")).unwrap();
    let mut command = Command::new(supervisor);
    command
        .arg("--deployment")
        .arg(&deployment)
        .arg("--socket")
        .arg(&socket)
        .arg("--worker")
        .arg(launch.daemon())
        .env_clear()
        .envs(environment)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(diagnostics);
    // SAFETY: setsid is async-signal-safe and does not touch inherited Rust locks.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let _supervisor = OwnedSupervisor(command.spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !deployment.join("control.sock").exists() {
        assert!(
            Instant::now() < deadline,
            "fixture supervisor was not ready"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!socket.exists(), "the worker must start on demand");
    assert!(!client_directory.exists());
    let mut owner = BackendOwner::new(
        LocalProfile::managed(&socket, launch).with_timeout(Duration::from_secs(10)),
        client_directory.clone(),
    );
    let (_, service) = owner
        .connect()
        .unwrap_or_else(|error| panic!("managed connect failed: {}", error.detail));
    owner.control().unwrap().registry_snapshot().unwrap();
    assert!(socket.exists());
    assert!(deployment.join("backend.json").exists());
    assert!(
        !client_directory.exists(),
        "local managed startup must not require or create daemon registrations"
    );
    let attached = ClientControl::connect_socket(&socket, "local-attach-test", "test").unwrap();
    assert_eq!(attached.daemon_service_id().unwrap(), service);
    owner.disconnect();
    attached.registry_snapshot().unwrap();
    let (_, rebound) = owner
        .connect()
        .unwrap_or_else(|error| panic!("managed reconnect failed: {}", error.detail));
    assert_eq!(rebound, service);
    let status: Value =
        serde_json::from_slice(&fs::read(deployment.join("status.json")).unwrap()).unwrap();
    assert_eq!(status["starts"], 1, "reconnect must reuse the live worker");
    owner.disconnect();
    drop(attached);
}
