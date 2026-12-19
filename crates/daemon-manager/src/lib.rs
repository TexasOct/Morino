//! Background-only lifecycle entrypoint. Business authentication remains in the
//! injected connector; this crate never executes workspace or agent operations.
mod local;
mod model;

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub use model::{
    ChangeIntent, ChangePlan, FailureKind, LocalLaunch, LocalProfile, ManagementError,
    ManagementSnapshot, RuntimeState,
};
pub use octarium_paths::private::{
    DeploymentLock, ensure_private_directory, validate_private_directory,
};

/// The `octarium-daemon` that ships inside this installation.
///
/// Companions are part of the bundle, not user configuration: they are resolved
/// beside the running executable, so a packaged app never starts a binary from a
/// recorded or user-supplied path.
pub fn bundled_daemon() -> std::path::PathBuf {
    local::companion(local::DAEMON)
}

/// The `octarium-supervisor` that ships inside this installation.
pub fn bundled_supervisor() -> std::path::PathBuf {
    local::companion(local::SUPERVISOR)
}

/// Ask the managed local supervisor to stop its worker and exit, for a quit
/// that ends the whole app rather than only its window.
///
/// Fire-and-forget: the request is written and the caller quits right after, so
/// a supervisor that is already gone cannot delay it. Attach-only profiles own
/// no process and are refused instead of silently stopping someone else's.
pub fn stop_local(profile: &LocalProfile) -> Result<(), ManagementError> {
    if profile.launch().is_none() {
        return Err(ManagementError::new(
            FailureKind::Unsupported,
            "stop",
            "attach-only profiles own no process to stop",
        ));
    }
    local::stop(profile).map_err(Into::into)
}

/// Stop the managed supervisor and its worker, waiting until both are gone.
///
/// For a quit that ends the whole app: the request is not fire-and-forget, so a
/// caller that exits right after cannot leave a supervised worker running. An
/// attach-only profile owns no process and answers immediately.
pub fn shutdown_local(profile: &LocalProfile, timeout: Duration) -> Result<(), ManagementError> {
    local::shutdown(profile, timeout)
}

/// Ask a running supervisor at `directory` to perform a planned daemon reload
/// without stopping hosted container processes or consuming the crash-loop budget.
pub fn reload_deployment(directory: &Path) -> Result<ManagementSnapshot, ManagementError> {
    local::reload_deployment(directory)
}

/// Ask the managed local supervisor to perform a planned daemon reload.
/// Attach-only profiles own no process and are refused.
pub fn reload_local(profile: &LocalProfile) -> Result<ManagementSnapshot, ManagementError> {
    if profile.launch().is_none() {
        return Err(ManagementError::new(
            FailureKind::Unsupported,
            "reload",
            "attach-only profiles own no process to reload",
        ));
    }
    reload_deployment(&profile.directory()?)
}

/// Connect exactly once. Errors distinguish absence from refusal: only absence
/// permits an authorized local start. Never retry a business mutation here.
pub trait Connector: Send + Sync {
    type Connection;
    fn connect(
        &self,
        socket: &std::path::Path,
    ) -> Result<(Self::Connection, String), ManagementError>;
}

pub struct DaemonManager<C> {
    profile: LocalProfile,
    connector: C,
    binding: Mutex<Option<String>>,
}
impl<C: Connector> DaemonManager<C> {
    pub fn new(profile: LocalProfile, connector: C) -> Self {
        Self {
            profile,
            connector,
            binding: Mutex::new(None),
        }
    }
    pub fn profile(&self) -> &LocalProfile {
        &self.profile
    }

    /// Read-only; never creates directories, installs services or starts workers.
    pub fn observe(&self) -> Result<ManagementSnapshot, ManagementError> {
        local::observe(&self.profile)
    }

    /// Every NEW lane uses the same captured configuration and backend binding.
    /// Existing request outcomes/cancellation remain on their original lane.
    pub fn connect(&self) -> Result<C::Connection, ManagementError> {
        match self.try_connect() {
            Ok(connection) => return Ok(connection),
            Err(error) if error.kind() == FailureKind::Unavailable => {}
            Err(error) => return Err(error),
        }
        if self.profile.launch().is_none() {
            return Err(ManagementError::new(
                FailureKind::Unavailable,
                "connect",
                "external daemon is unavailable; this profile has no start authority",
            ));
        }
        local::ensure(&self.profile)?;
        let deadline = Instant::now() + self.profile.timeout();
        loop {
            match self.try_connect() {
                Ok(connection) => return Ok(connection),
                Err(error) if error.kind() == FailureKind::Unavailable => {}
                Err(error) => return Err(error),
            }
            let snapshot = self.observe()?;
            if matches!(
                snapshot.runtime(),
                RuntimeState::Failed | RuntimeState::CrashLoop
            ) {
                return Err(ManagementError::new(
                    FailureKind::Startup,
                    "readiness",
                    snapshot.detail().unwrap_or("worker startup failed"),
                ));
            }
            if Instant::now() >= deadline {
                return Err(ManagementError::new(
                    FailureKind::Startup,
                    "readiness",
                    snapshot
                        .detail()
                        .unwrap_or("authenticated backend readiness timed out"),
                ));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn try_connect(&self) -> Result<C::Connection, ManagementError> {
        let (connection, backend) = self.connector.connect(self.profile.socket())?;
        // A saved registration is independent of this manager instance. Check
        // its pin before configuration writes, managed binding or publication.
        if self
            .profile
            .expected_backend()
            .is_some_and(|expected| expected != backend)
        {
            return Err(ManagementError::new(
                FailureKind::WrongBackend,
                "identity",
                "endpoint does not match the saved registration; explicit rebinding is required",
            ));
        }
        let mut binding = self.binding.lock().map_err(|_| {
            ManagementError::new(
                FailureKind::InvalidState,
                "identity",
                "backend binding is poisoned",
            )
        })?;
        let expected = if self.profile.launch().is_some() {
            local::read_binding(&self.profile)?
        } else {
            None
        };
        if binding
            .as_ref()
            .or(expected.as_ref())
            .is_some_and(|expected| expected != &backend)
        {
            return Err(ManagementError::new(
                FailureKind::WrongBackend,
                "identity",
                "endpoint belongs to a different backend; explicit rebinding is required",
            ));
        }
        if binding.is_none() {
            if self.profile.launch().is_some() {
                local::bind(&self.profile, &backend)?;
            }
            *binding = Some(backend);
        }
        Ok(connection)
    }

    /// Unsupported changes are explicit blocked plans, never disguised starts
    /// or unsafe SIGTERM updates. Remote implementations can share this seam.
    pub fn plan_change(&self, intent: ChangeIntent) -> ChangePlan {
        let reason = match intent {
            ChangeIntent::Start if self.profile.launch().is_some() => None,
            ChangeIntent::Start => Some("attach-only profiles do not authorize start"),
            ChangeIntent::Stop | ChangeIntent::Update | ChangeIntent::Rollback => Some(
                "backend atomic idle/drain/quarantine support is required; no process will be stopped or artifact replaced",
            ),
        };
        ChangePlan::new(intent, reason)
    }
    pub fn apply_change(&self, plan: &ChangePlan) -> Result<ManagementSnapshot, ManagementError> {
        if let Some(reason) = plan.blocked_reason() {
            return Err(ManagementError::new(
                FailureKind::Unsupported,
                "plan",
                reason,
            ));
        }
        if plan.intent() != ChangeIntent::Start || self.profile.launch().is_none() {
            return Err(ManagementError::new(
                FailureKind::Denied,
                "plan",
                "this profile does not authorize the requested change",
            ));
        }
        self.connect()?;
        self.observe()
    }
}

/// A lease is shared across control and workspace lanes, not across deployments.
pub type ConnectionLease<C> = Arc<DaemonManager<C>>;
