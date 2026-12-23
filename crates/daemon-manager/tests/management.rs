use std::{
    fs::Permissions,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

use octarium_daemon_manager::{
    ChangeIntent, Connector, DaemonManager, DeploymentLock, FailureKind, LocalLaunch, LocalProfile,
    ManagementError, RuntimeState, validate_private_directory,
};

struct Fake {
    calls: AtomicUsize,
    fail: Option<FailureKind>,
}
impl Connector for Fake {
    type Connection = usize;
    fn connect(&self, _: &Path) -> Result<(usize, String), ManagementError> {
        let count = self.calls.fetch_add(1, Ordering::Relaxed);
        if let Some(kind) = self.fail {
            return Err(ManagementError::new(kind, "probe", "fixture refusal"));
        }
        Ok((
            count,
            if count == 0 {
                "backend-one"
            } else {
                "backend-two"
            }
            .into(),
        ))
    }
}

#[test]
fn attach_only_never_creates_management_state_or_starts_a_process() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("missing/daemon.sock");
    let manager = DaemonManager::new(
        LocalProfile::attach(&socket),
        Fake {
            calls: AtomicUsize::new(0),
            fail: Some(FailureKind::Unavailable),
        },
    );
    assert_eq!(manager.observe().unwrap().runtime(), RuntimeState::Unknown);
    assert_eq!(
        manager.connect().unwrap_err().kind(),
        FailureKind::Unavailable
    );
    assert!(!root.path().join("missing").exists());
    assert!(
        manager
            .plan_change(ChangeIntent::Start)
            .blocked_reason()
            .is_some()
    );
}

#[test]
fn read_only_directory_validation_preserves_missing_paths_and_permissions() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("client");
    assert_eq!(
        validate_private_directory(&directory).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    assert!(!directory.exists());
    std::fs::create_dir(&directory).unwrap();
    std::fs::set_permissions(&directory, Permissions::from_mode(0o750)).unwrap();
    validate_private_directory(&directory).unwrap();
    assert_eq!(
        std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
        0o750
    );
    let alias = root.path().join("alias");
    symlink(&directory, &alias).unwrap();
    assert_eq!(
        validate_private_directory(&alias).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    std::fs::set_permissions(root.path(), Permissions::from_mode(0o777)).unwrap();
    assert_eq!(
        validate_private_directory(&directory).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    std::fs::set_permissions(root.path(), Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn authentication_and_compatibility_failures_never_start_or_create_files() {
    for kind in [
        FailureKind::Denied,
        FailureKind::Incompatible,
        FailureKind::WrongBackend,
    ] {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let profile = LocalProfile::managed(
            root.path().join("daemon.sock"),
            LocalLaunch::new("/no/daemon", "/no/supervisor", &data, data.join("sessions")),
        );
        let manager = DaemonManager::new(
            profile,
            Fake {
                calls: AtomicUsize::new(0),
                fail: Some(kind),
            },
        );
        assert_eq!(manager.connect().unwrap_err().kind(), kind);
        assert!(!data.exists());
    }
}

#[test]
fn a_new_lane_must_not_rebind_an_existing_backend() {
    let manager = DaemonManager::new(
        LocalProfile::attach("/unused"),
        Fake {
            calls: AtomicUsize::new(0),
            fail: None,
        },
    );
    assert_eq!(manager.connect().unwrap(), 0);
    assert_eq!(
        manager.connect().unwrap_err().kind(),
        FailureKind::WrongBackend
    );
}

#[test]
fn saved_registration_pin_is_checked_by_a_fresh_manager_before_any_writes() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    for profile in [
        LocalProfile::attach(root.path().join("daemon.sock")),
        LocalProfile::managed(
            root.path().join("daemon.sock"),
            LocalLaunch::new("/no/daemon", "/no/supervisor", &data, data.join("sessions")),
        ),
    ] {
        let manager = DaemonManager::new(
            profile.with_expected_backend("not-backend-one"),
            Fake {
                calls: AtomicUsize::new(0),
                fail: None,
            },
        );
        assert_eq!(
            manager.connect().unwrap_err().kind(),
            FailureKind::WrongBackend
        );
        assert!(
            !data.exists(),
            "wrong identity grants no deployment write/start authority"
        );
    }
    let manager = DaemonManager::new(
        LocalProfile::attach("/unused").with_expected_backend("backend-one"),
        Fake {
            calls: AtomicUsize::new(0),
            fail: None,
        },
    );
    assert_eq!(manager.connect().unwrap(), 0);
    assert_eq!(
        manager.connect().unwrap_err().kind(),
        FailureKind::WrongBackend
    );
}

#[test]
fn update_and_stop_are_blocked_without_atomic_backend_drain() {
    let manager = DaemonManager::new(
        LocalProfile::attach("/unused"),
        Fake {
            calls: AtomicUsize::new(0),
            fail: None,
        },
    );
    for intent in [
        ChangeIntent::Stop,
        ChangeIntent::Update,
        ChangeIntent::Rollback,
    ] {
        let plan = manager.plan_change(intent);
        assert!(plan.blocked_reason().is_some());
        assert_eq!(
            manager.apply_change(&plan).unwrap_err().kind(),
            FailureKind::Unsupported
        );
    }
}

#[test]
fn storage_and_endpoint_are_not_launch_identity() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let data = root.join("data");
    let portable = LocalProfile::managed(
        root.join("daemon.sock"),
        LocalLaunch::new(
            "/no/daemon",
            "/no/supervisor",
            &data,
            // A tree copied to another host keeps its own paths; a moved session
            // root is not a reason to refuse starting.
            root.join("different-sessions"),
        ),
    );
    let manager = DaemonManager::new(
        portable,
        Fake {
            calls: AtomicUsize::new(0),
            fail: None,
        },
    );
    assert_eq!(manager.connect().unwrap(), 0);
}

#[test]
fn lock_is_stable_exclusive_and_refuses_symlinks() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("lock");
    let lock = DeploymentLock::acquire(&path).unwrap();
    assert!(DeploymentLock::acquire(&path).is_err());
    drop(lock);
    assert!(path.is_file());
    let lock = DeploymentLock::acquire(&path).unwrap();
    drop(lock);
    let alias = root.path().join("alias");
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    assert!(DeploymentLock::acquire(&alias).is_err());
}
