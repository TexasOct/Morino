//! Native CLI configuration is confined to this adapter crate.
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use adapter::{LaunchContext, ProgramSpec, adapter};
use morino_api::terminal_agents::TerminalAgentObservation as Observation;
use morino_domain::workspace::{TerminalAgentKind, TerminalAgentRestore};
use tempfile::TempDir;

mod adapter;
mod codec;
mod hooks;
mod inbox;
mod restore;
mod shell;

pub use adapter::TerminalAgentResume;
pub use hooks::run_hook_helper;
pub use shell::{ObservedShellAgent, ShellIntegration, run_shell_helper};

/// Identify a built-in profile by its native executable basename.
pub fn kind_for_program(program: &str) -> Option<TerminalAgentKind> {
    TerminalAgentKind::ALL
        .iter()
        .copied()
        .find(|&kind| adapter(kind).program().program == program)
}

/// Cold CLI launchers can need several seconds before answering `--version`.
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Check a Pi resume report against the exact session the current adapter observed.
pub fn verify_pi_resume_selection(locator: &str, root: &Path, reported_session: &str) -> bool {
    let restore =
        TerminalAgentRestore::new(TerminalAgentKind::Pi).with_locator(Some(locator.to_owned()));
    restore::decode(&restore, root).is_ok_and(|(context, session)| {
        context.validate_environment().is_ok()
            && (session.id == reported_session
                || session.file.as_deref() == Some(Path::new(reported_session)))
            && context.preflight(&session).is_ok()
    })
}

enum AgentDir {
    Ephemeral(TempDir),
    Persistent(PathBuf),
}

impl AgentDir {
    fn path(&self) -> &Path {
        match self {
            Self::Ephemeral(dir) => dir.path(),
            Self::Persistent(path) => path.as_path(),
        }
    }
}

/// Configured daemon-owned overrides injected into a built-in terminal launch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalAgentOverrides {
    pub executable: Option<PathBuf>,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl TerminalAgentOverrides {
    pub fn is_empty(&self) -> bool {
        self.executable.is_none() && self.args.is_empty() && self.env.is_empty()
    }
}

/// Native program names, observation injection, event vocabularies and resume
/// flags stay behind this launch facade.
pub struct PreparedAgent {
    executable: PathBuf,
    arguments: Vec<OsString>,
    environment: Vec<(OsString, OsString)>,
    receiver: Option<hooks::Receiver>,
    directory: Option<AgentDir>,
    supported: bool,
    /// The program reports its own activity (OSC 7501), so adapter state
    /// events are dropped and the terminal light follows the protocol.
    program_activity: bool,
    restore_context: Option<restore::Context>,
}

impl PreparedAgent {
    /// Runs off the foreground thread. Never modifies user or project configuration.
    pub fn prepare(kind: TerminalAgentKind, helper: &Path) -> Result<Self, String> {
        Self::prepare_with(kind, helper, None, &|| false)
    }

    /// Prepare an observed launch that resumes a native session.
    ///
    /// `Last` delegates to the CLI's own most-recent rule. `Session` is an
    /// opaque native identity captured by this adapter or by the caller.
    pub fn prepare_resume(
        kind: TerminalAgentKind,
        helper: &Path,
        resume: TerminalAgentResume,
    ) -> Result<Self, String> {
        Self::prepare_with(kind, helper, Some(resume), &|| false)
    }

    /// Workspace-bound fresh launch. Native identity updates become opaque durable locators.
    pub fn prepare_in(kind: TerminalAgentKind, helper: &Path, root: &Path) -> Result<Self, String> {
        Self::prepare_in_cancellable(kind, helper, root, &|| false)
    }
    /// Workspace-bound preparation with cooperative cancellation, including the
    /// version subprocess. Cancellation kills and reaps the owned probe before
    /// returning and never starts the interactive agent.
    pub fn prepare_in_cancellable(
        kind: TerminalAgentKind,
        helper: &Path,
        root: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        Self::prepare_in_cancellable_with_overrides(
            kind,
            helper,
            root,
            &TerminalAgentOverrides::default(),
            cancelled,
        )
    }

    pub fn prepare_in_cancellable_with_overrides(
        kind: TerminalAgentKind,
        helper: &Path,
        root: &Path,
        overrides: &TerminalAgentOverrides,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        let mut prepared = Self::prepare_with_overrides(kind, helper, None, overrides, cancelled)?;
        if prepared.supported && adapter(kind).can_restore() {
            let context = restore::Context::capture(kind, prepared.executable(), root)?;
            if let Some(receiver) = &mut prepared.receiver {
                receiver.enable_resume();
            }
            prepared.restore_context = Some(context);
        }
        check_cancelled(cancelled)?;
        Ok(prepared)
    }

    /// Restore exactly the persisted session, or fail without launching a fresh CLI.
    pub fn restore(
        saved: &TerminalAgentRestore,
        helper: &Path,
        root: &Path,
    ) -> Result<Self, String> {
        Self::restore_cancellable(saved, helper, root, &|| false)
    }
    /// Exact restoration with the same cancellation and subprocess custody as a
    /// fresh workspace launch; cancellation never falls back to a fresh session.
    pub fn restore_cancellable(
        saved: &TerminalAgentRestore,
        helper: &Path,
        root: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        Self::restore_cancellable_with_overrides(
            saved,
            helper,
            root,
            &TerminalAgentOverrides::default(),
            cancelled,
        )
    }

    /// Exact restoration with configured daemon-owned launch overrides.
    pub fn restore_cancellable_with_overrides(
        saved: &TerminalAgentRestore,
        helper: &Path,
        root: &Path,
        overrides: &TerminalAgentOverrides,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        check_cancelled(cancelled)?;
        let kind = saved
            .kind()
            .ok_or("unsupported terminal agent restore kind or version")?;
        if !adapter(kind).can_restore() {
            return Err(adapter::NO_RESUME.into());
        }
        let (context, session) = restore::decode(saved, root)?;
        let executable = resolve_with_overrides(kind, overrides)?;
        if fs::canonicalize(&executable).map_err(|e| e.to_string())? != context.executable() {
            return Err("terminal agent executable changed since the saved session".into());
        }
        context.validate_environment()?;
        let target = adapter(kind).resume_target(&session)?;
        let mut prepared = Self::prepare_program_with(kind, executable, helper, None, cancelled)?;
        if !prepared.supported {
            return Err(
                "this agent version cannot safely restore an observed terminal session".into(),
            );
        }
        // Validate after the potentially slow version probe, as close to native
        // launch as possible. Native observers additionally check loaded identity.
        context.validate_environment()?;
        context.preflight(&session)?;
        adapter(kind).configure_restore(
            &target,
            &mut prepared.arguments,
            &mut prepared.environment,
        )?;
        prepared
            .environment
            .push(("MORINO_RESUME_SESSION_ID".into(), session.id.clone().into()));
        prepared.environment.extend(context.environment());
        apply_overrides(
            &mut prepared.arguments,
            &mut prepared.environment,
            overrides,
        );
        prepared.restore_context = Some(context);
        if let Some(receiver) = &mut prepared.receiver {
            receiver.expect_resume(session.id);
        }
        check_cancelled(cancelled)?;
        Ok(prepared)
    }

    fn prepare_with(
        kind: TerminalAgentKind,
        helper: &Path,
        resume: Option<TerminalAgentResume>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        Self::prepare_with_overrides(
            kind,
            helper,
            resume,
            &TerminalAgentOverrides::default(),
            cancelled,
        )
    }

    fn prepare_with_overrides(
        kind: TerminalAgentKind,
        helper: &Path,
        resume: Option<TerminalAgentResume>,
        overrides: &TerminalAgentOverrides,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        check_cancelled(cancelled)?;
        let executable = resolve_with_overrides(kind, overrides)?;
        Self::prepare_program_with_overrides(
            kind,
            executable,
            helper,
            resume.as_ref(),
            cancelled,
            overrides,
        )
    }

    #[cfg(test)]
    fn prepare_program(
        kind: TerminalAgentKind,
        executable: PathBuf,
        helper: &Path,
    ) -> Result<Self, String> {
        Self::prepare_program_with(kind, executable, helper, None, &|| false)
    }

    fn prepare_program_with(
        kind: TerminalAgentKind,
        executable: PathBuf,
        helper: &Path,
        resume: Option<&TerminalAgentResume>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, String> {
        Self::prepare_program_with_overrides(
            kind,
            executable,
            helper,
            resume,
            cancelled,
            &TerminalAgentOverrides::default(),
        )
    }

    fn prepare_program_with_overrides(
        kind: TerminalAgentKind,
        executable: PathBuf,
        helper: &Path,
        resume: Option<&TerminalAgentResume>,
        cancelled: &dyn Fn() -> bool,
        overrides: &TerminalAgentOverrides,
    ) -> Result<Self, String> {
        check_cancelled(cancelled)?;
        let behavior = adapter(kind);
        if !behavior.can_observe() {
            let mut arguments = resume
                .map(|target| behavior.resume_arguments(target))
                .transpose()?
                .unwrap_or_default();
            let mut environment = Vec::new();
            apply_overrides(&mut arguments, &mut environment, overrides);
            return Ok(Self {
                executable,
                arguments,
                environment,
                receiver: None,
                directory: None,
                supported: false,
                program_activity: false,
                restore_context: None,
            });
        }
        let directory = tempfile::Builder::new()
            .prefix("morino-agent-")
            .tempdir_in("/tmp")
            .map_err(|e| e.to_string())?;
        let version = probe_version(&executable, directory.path(), cancelled)?;
        let supported = behavior.version_supported(&version);
        let program_activity = supported && behavior.activity_from_program(&version);
        let inject_hooks = supported && behavior.inject_hooks(&version);
        let mut arguments = Vec::new();
        let mut environment = Vec::new();
        let (receiver, directory) = if inject_hooks {
            let socket = directory.path().join("events");
            let token = random_hex()?;
            let receiver = hooks::Receiver::bind(&socket, token.clone(), kind)?;
            let mut launch = LaunchContext::new(
                directory.path(),
                &socket,
                &token,
                helper,
                &mut arguments,
                &mut environment,
            );
            behavior.configure(&mut launch)?;
            (Some(receiver), Some(directory))
        } else {
            (None, None)
        };
        if let Some(resume) = resume {
            arguments.extend(behavior.resume_arguments(resume)?);
        }
        apply_overrides(&mut arguments, &mut environment, overrides);
        check_cancelled(cancelled)?;
        Ok(Self {
            executable,
            arguments,
            environment,
            receiver,
            program_activity,
            directory: directory.map(AgentDir::Ephemeral),
            supported,
            restore_context: None,
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }
    pub fn arguments(&self) -> &[OsString] {
        &self.arguments
    }
    pub fn environment(&self) -> &[(OsString, OsString)] {
        &self.environment
    }
    pub fn supported(&self) -> bool {
        self.supported
    }
    /// Return the hook directory, token, and activity flag without disarming cleanup.
    pub fn hook_dir_and_token(&self) -> Option<(PathBuf, String, bool)> {
        let receiver = self.receiver.as_ref()?;
        let dir = self.directory.as_ref()?;
        Some((
            dir.path().to_path_buf(),
            receiver.token().to_owned(),
            self.program_activity,
        ))
    }
    /// Persist the hook directory across daemon handoff so `Drop` leaves
    /// extension/hook scripts and the events socket path intact.
    pub fn retain_hook_dir(&mut self) -> Option<(PathBuf, String, bool)> {
        let token = self.receiver.as_ref()?.token().to_owned();
        let dir = self.directory.take()?;
        let path = match dir {
            AgentDir::Ephemeral(temp) => temp.keep(),
            AgentDir::Persistent(existing) => existing,
        };
        self.directory = Some(AgentDir::Persistent(path.clone()));
        Some((path, token, self.program_activity))
    }
    /// Re-bind the hook receiver socket inside a previously retained directory.
    pub fn reattach_receiver(
        kind: TerminalAgentKind,
        dir: PathBuf,
        token: String,
        program_activity: bool,
    ) -> Result<Self, String> {
        if !dir.is_dir() {
            return Err(format!("agent hook directory missing: {}", dir.display()));
        }
        let socket = dir.join("events");
        let _ = fs::remove_file(&socket);
        let receiver = hooks::Receiver::bind(&socket, token, kind)?;
        Ok(Self {
            executable: PathBuf::new(),
            arguments: Vec::new(),
            environment: Vec::new(),
            receiver: Some(receiver),
            directory: Some(AgentDir::Persistent(dir)),
            supported: true,
            program_activity,
            restore_context: None,
        })
    }
    /// Remove a previously retained agent hook directory.
    pub fn cleanup_hook_dir(dir: &Path) {
        if dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("morino-agent-"))
        {
            let _ = fs::remove_dir_all(dir);
        }
    }
    pub fn drain(&mut self) -> Vec<Observation> {
        let Some(receiver) = &mut self.receiver else {
            return Vec::new();
        };
        let mut events = receiver.drain();
        if self.program_activity {
            events.retain(|event| !reports_activity(event));
        }
        if let Some(context) = &self.restore_context {
            context.wrap(&mut events);
        }
        events
    }
}

/// Adapter state events that OSC 7501 supersedes. Identity, recovery,
/// lifecycle and coverage keep flowing from the adapter.
fn reports_activity(event: &Observation) -> bool {
    matches!(
        event,
        Observation::Idle
            | Observation::State { .. }
            | Observation::Working
            | Observation::WaitingForInput { .. }
            | Observation::WaitingForPermission { .. }
            | Observation::RequestResolved { .. }
            | Observation::Ready { .. }
            | Observation::StopAttempt
            | Observation::SessionEnded
            | Observation::Interrupted
    )
}

#[cfg(test)]
fn version_supported(kind: TerminalAgentKind, version: &str) -> bool {
    adapter(kind).version_supported(version)
}

#[cfg(test)]
fn program_activity(kind: TerminalAgentKind, version: &str) -> bool {
    adapter(kind).activity_from_program(version)
}

/// An API compatibility floor, not a release allowlist. Newer releases still
/// inject the observer; actual evidence determines coverage and working state.
fn version_at_least(version: &str, prefix: &str, minimum: [u64; 3]) -> bool {
    let Some(number) = version
        .trim()
        .strip_prefix(prefix)
        .and_then(|s| s.split_whitespace().next())
    else {
        return false;
    };
    let parts = number
        .split('.')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>();
    parts.is_ok_and(|parts| parts.len() == 3 && parts.as_slice() >= minimum.as_slice())
}

fn random_hex() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn apply_overrides(
    arguments: &mut Vec<OsString>,
    environment: &mut Vec<(OsString, OsString)>,
    overrides: &TerminalAgentOverrides,
) {
    for argument in &overrides.args {
        arguments.push(OsString::from(argument));
    }
    for (key, value) in &overrides.env {
        environment.retain(|(existing, _)| existing != OsStr::new(key));
        environment.push((OsString::from(key), OsString::from(value)));
    }
}

fn resolve(spec: &ProgramSpec) -> Result<PathBuf, String> {
    resolve_program(
        spec,
        std::env::var_os(spec.env_override).as_deref(),
        std::env::var_os("PATH").as_deref(),
    )
}

fn resolve_with_overrides(
    kind: TerminalAgentKind,
    overrides: &TerminalAgentOverrides,
) -> Result<PathBuf, String> {
    if let Some(executable) = &overrides.executable {
        return if executable.is_absolute() && executable_file(executable) {
            Ok(executable.clone())
        } else {
            Err(format!(
                "configured terminal agent executable must be an absolute executable path: {}",
                executable.display()
            ))
        };
    }
    resolve(&adapter(kind).program())
}

fn resolve_program(
    spec: &ProgramSpec,
    explicit: Option<&OsStr>,
    search_path: Option<&OsStr>,
) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        let path = PathBuf::from(path);
        return if path.is_absolute() && executable_file(&path) {
            Ok(path)
        } else {
            Err(format!(
                "{} must be an absolute executable path",
                spec.env_override
            ))
        };
    }
    let directories: Vec<PathBuf> = search_path
        .map(|p| {
            std::env::split_paths(p)
                .filter(|p| p.is_absolute())
                .collect()
        })
        .unwrap_or_default();
    directories
        .into_iter()
        .map(|p| p.join(spec.program))
        .find(|p| executable_file(p))
        .ok_or_else(|| {
            format!(
                "{} executable not found on the launch PATH; configure {} with an absolute executable path",
                spec.program, spec.env_override
            )
        })
}

fn executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if cancelled() {
        Err("terminal agent preparation cancelled".into())
    } else {
        Ok(())
    }
}

fn probe_version(
    executable: &Path,
    directory: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<String, String> {
    probe_version_with_group(executable, directory, cancelled, true)
}

fn probe_version_with_group(
    executable: &Path,
    directory: &Path,
    cancelled: &dyn Fn() -> bool,
    own_group: bool,
) -> Result<String, String> {
    use std::os::unix::process::CommandExt as _;
    check_cancelled(cancelled)?;
    let path = directory.join("version");
    let output = fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut command = Command::new(executable);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(output)
        .stderr(Stdio::null());
    if own_group {
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    wait_for_version_probe_cancellable(&mut child, VERSION_PROBE_TIMEOUT, cancelled, own_group)?;
    let mut version = String::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(4096)
        .read_to_string(&mut version)
        .map_err(|e| e.to_string())?;
    Ok(version)
}

#[cfg(test)]
fn wait_for_version_probe(child: &mut Child, timeout: Duration) -> Result<(), String> {
    wait_for_version_probe_cancellable(child, timeout, &|| false, false)
}

fn wait_for_version_probe_cancellable(
    child: &mut Child,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
    private_group: bool,
) -> Result<(), String> {
    // This guard also covers unwinding from the caller's cancellation callback.
    // Only probes created with process_group(0) may signal the owned group.
    struct Probe<'a> {
        child: &'a mut Child,
        private_group: bool,
        finished: bool,
    }
    impl Drop for Probe<'_> {
        fn drop(&mut self) {
            if !self.finished {
                if self.private_group
                    && let Ok(pid) = i32::try_from(self.child.id())
                {
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                }
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
    let mut probe = Probe {
        child,
        private_group,
        finished: false,
    };
    let deadline = Instant::now() + timeout;
    loop {
        check_cancelled(cancelled)?;
        match probe.child.try_wait() {
            Ok(Some(status)) => {
                probe.finished = true;
                return if status.success() {
                    Ok(())
                } else {
                    Err("agent version probe failed or timed out".into())
                };
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => return Err("agent version probe failed or timed out".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::panic::AssertUnwindSafe;

    use morino_api::terminal_agents::TerminalAgentTurn as AgentTurn;
    use morino_domain::workspace::TerminalAgentRestore;

    use super::*;

    #[test]
    fn executable_resolution_only_uses_explicit_override_or_launch_path() {
        use std::{ffi::OsStr, os::unix::fs::PermissionsExt as _};
        let spec = adapter(TerminalAgentKind::ClaudeCode).program();
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("custom-install");
        let second = directory.path().join("another-install");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let first_program = first.join(spec.program);
        let second_program = second.join(spec.program);
        fs::copy(version_script(&first, "2.1.318"), &first_program).unwrap();
        fs::copy(version_script(&second, "2.1.318"), &second_program).unwrap();
        let search = std::env::join_paths([&first, &second]).unwrap();
        assert_eq!(
            resolve_program(&spec, None, Some(&search)).unwrap(),
            first_program
        );
        assert_eq!(
            resolve_program(&spec, Some(second_program.as_os_str()), Some(&search)).unwrap(),
            second_program,
        );
        // A broken explicit override must not silently run another installation.
        assert!(
            resolve_program(&spec, Some(OsStr::new("relative/claude")), Some(&search)).is_err()
        );
        assert!(resolve_program(&spec, Some(OsStr::new("")), Some(&search)).is_err());
        assert!(resolve_program(&spec, None, None).is_err());
        assert!(resolve_program(&spec, None, Some(OsStr::new(".:relative:"))).is_err());
        fs::set_permissions(&first_program, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            resolve_program(&spec, None, Some(&search)).unwrap(),
            second_program
        );
        assert!(resolve_program(&spec, Some(first_program.as_os_str()), Some(&search)).is_err());
    }

    fn version_script(directory: &Path, version: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.join("agent");
        fs::write(&path, format!("#!/bin/sh\nprintf '%s' '{version}'\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn older_profiles_launch_without_observation() {
        let directory = tempfile::tempdir().unwrap();
        let program = version_script(directory.path(), "0.0.1");
        let helper = directory.path().join("not-needed");
        for (kind, binary, env) in [
            (TerminalAgentKind::Antigravity, "agy", "MORINO_AGY_BIN"),
            (TerminalAgentKind::Kilo, "kilo", "MORINO_KILO_BIN"),
            (
                TerminalAgentKind::Cursor,
                "cursor-agent",
                "MORINO_CURSOR_BIN",
            ),
            (TerminalAgentKind::Copilot, "copilot", "MORINO_COPILOT_BIN"),
            (TerminalAgentKind::Droid, "droid", "MORINO_DROID_BIN"),
        ] {
            let spec = adapter(kind).program();
            assert_eq!((spec.program, spec.env_override), (binary, env));
            assert_eq!(kind_for_program(binary), Some(kind));
            let mut prepared =
                PreparedAgent::prepare_program(kind, program.clone(), &helper).unwrap();
            assert_eq!(prepared.executable(), program);
            assert!(prepared.arguments().is_empty());
            assert!(prepared.environment().is_empty());
            assert!(!prepared.supported());
            assert!(prepared.drain().is_empty());

            let saved =
                TerminalAgentRestore::new(kind).with_locator(Some("invalid locator".into()));
            assert_eq!(
                PreparedAgent::restore(&saved, &helper, directory.path())
                    .err()
                    .as_deref(),
                Some(adapter::NO_RESUME),
            );
        }
    }

    #[test]
    fn slow_version_probe_can_finish_before_the_startup_budget() {
        let root = tempfile::tempdir().unwrap();
        let executable = version_script(root.path(), "1.5.0");
        fs::write(&executable, "#!/bin/sh\nsleep 4\nprintf '1.5.0'\n").unwrap();
        let prepared = PreparedAgent::prepare_program(
            TerminalAgentKind::Pi,
            executable,
            Path::new("/bin/true"),
        )
        .expect("a four-second cold version probe must not fail startup");
        assert!(prepared.supported());
    }

    #[test]
    fn cancellation_and_callback_unwind_reap_the_owned_probe() {
        for unwind in [false, true] {
            let mut child = Command::new("/bin/sleep")
                .arg("30")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let pid = child.id() as libc::pid_t;
            let start = Instant::now();
            let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                wait_for_version_probe_cancellable(
                    &mut child,
                    Duration::from_secs(15),
                    &|| {
                        if start.elapsed() >= Duration::from_millis(30) {
                            assert!(!unwind, "fixture cancellation callback panic");
                            true
                        } else {
                            false
                        }
                    },
                    false,
                )
            }));
            if unwind {
                assert!(result.is_err());
            } else {
                assert_eq!(
                    result.unwrap().unwrap_err(),
                    "terminal agent preparation cancelled"
                );
            }
            assert!(start.elapsed() < Duration::from_secs(2));
            assert!(
                child.try_wait().unwrap().is_some(),
                "cancelled probe reaped"
            );
            assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::ESRCH)
            );
        }
    }
    #[test]
    fn expired_version_probe_is_killed_and_reaped() {
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let start = Instant::now();
        let error = wait_for_version_probe(&mut child, Duration::from_millis(50)).unwrap_err();
        assert_eq!(error, "agent version probe failed or timed out");
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(child.try_wait().unwrap().is_some(), "the child is reaped");
        // SAFETY: signal 0 only checks whether the child still exists.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[test]
    fn prepares_verified_hook_and_plugin_configuration() {
        let helper = Path::new("/bin/true");
        let root = tempfile::tempdir().unwrap();

        let claude = PreparedAgent::prepare_program(
            TerminalAgentKind::ClaudeCode,
            version_script(root.path(), "2.1.316 (Claude Code)"),
            helper,
        )
        .unwrap();
        assert!(claude.supported());
        let settings = claude
            .arguments()
            .windows(2)
            .find(|pair| pair[0] == "--settings")
            .unwrap();
        let settings = fs::read_to_string(&settings[1]).unwrap();
        assert!(settings.contains("SessionStart"));
        assert!(settings.contains("PermissionDenied"));

        let codex = PreparedAgent::prepare_program(
            TerminalAgentKind::Codex,
            version_script(root.path(), "codex-cli 0.166.0"),
            helper,
        )
        .unwrap();
        assert!(codex.supported());
        assert!(
            codex
                .arguments()
                .iter()
                .any(|arg| arg.to_string_lossy().contains("hooks.PermissionRequest="))
        );

        let opencode = PreparedAgent::prepare_program(
            TerminalAgentKind::OpenCode,
            version_script(root.path(), "opencode v2.2.0"),
            helper,
        )
        .unwrap();
        assert!(opencode.supported());
        assert!(opencode.arguments().iter().any(|arg| arg == "--standalone"));
        let config = opencode
            .environment()
            .iter()
            .find(|(key, _)| key == "OPENCODE_CONFIG_CONTENT")
            .map(|(_, value)| value.to_string_lossy().into_owned())
            .unwrap();
        assert!(config.contains("\"plugins\""));
        assert!(
            opencode
                .directory
                .as_ref()
                .unwrap()
                .path()
                .join("observer/server.js")
                .is_file()
        );

        let pi = PreparedAgent::prepare_program(
            TerminalAgentKind::Pi,
            version_script(root.path(), "1.4.0"),
            helper,
        )
        .unwrap();
        assert!(pi.supported());
        let extension = pi
            .arguments()
            .windows(2)
            .find(|pair| pair[0] == "--extension")
            .unwrap();
        assert!(
            extension[1]
                .as_os_str()
                .to_string_lossy()
                .ends_with("pi.js")
        );
        assert!(
            fs::read_to_string(&extension[1])
                .unwrap()
                .contains("agent_settled")
        );
        assert!(
            pi.environment()
                .iter()
                .any(|(key, _)| key == "MORINO_PI_OBSERVER_SOCKET")
        );
        assert!(
            pi.environment()
                .iter()
                .any(|(key, _)| key == "MORINO_PI_OBSERVER_TOKEN")
        );
        let directory = Path::new(&extension[1]).parent().unwrap();
        assert!(directory.join("markdown-links.mjs").is_file());
        assert!(directory.join("vendor/lezer-markdown.mjs").is_file());
        assert!(
            pi.environment()
                .iter()
                .any(|(key, value)| key == "PI_HYPERLINKS" && (value == "1" || value == "0"))
        );
    }

    #[test]
    fn resume_arguments_follow_observer_configuration() {
        let helper = Path::new("/bin/true");
        let root = tempfile::tempdir().unwrap();

        let codex = PreparedAgent::prepare_program_with(
            TerminalAgentKind::Codex,
            version_script(root.path(), "codex-cli 0.166.0"),
            helper,
            Some(&TerminalAgentResume::Session("thread-1".into())),
            &|| false,
        )
        .unwrap();
        assert!(codex.arguments().iter().any(|arg| arg == "-c"));
        assert_eq!(
            codex
                .arguments()
                .iter()
                .rev()
                .take(2)
                .rev()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            ["resume", "thread-1"]
        );

        let claude = PreparedAgent::prepare_program_with(
            TerminalAgentKind::ClaudeCode,
            version_script(root.path(), "2.1.316 (Claude Code)"),
            helper,
            Some(&TerminalAgentResume::Session("claude-1".into())),
            &|| false,
        )
        .unwrap();
        assert_eq!(
            claude
                .arguments()
                .iter()
                .rev()
                .take(2)
                .rev()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            ["--resume", "claude-1"]
        );

        let pi = PreparedAgent::prepare_program_with(
            TerminalAgentKind::Pi,
            version_script(root.path(), "1.4.0"),
            helper,
            Some(&TerminalAgentResume::Last),
            &|| false,
        )
        .unwrap();
        assert_eq!(pi.arguments().last().unwrap(), "--continue");
    }

    #[test]
    fn modern_codex_launches_and_resumes_without_hook_injection() {
        let helper = Path::new("/bin/true");
        let root = tempfile::tempdir().unwrap();
        let executable = version_script(root.path(), "codex-cli 0.177.4");

        let mut fresh =
            PreparedAgent::prepare_program(TerminalAgentKind::Codex, executable.clone(), helper)
                .unwrap();
        assert!(fresh.supported());
        assert!(fresh.program_activity);
        assert!(fresh.receiver.is_none());
        assert!(fresh.directory.is_none());
        assert!(fresh.arguments().is_empty());
        assert!(fresh.environment().is_empty());
        assert!(fresh.drain().is_empty());

        let resumed = PreparedAgent::prepare_program_with(
            TerminalAgentKind::Codex,
            executable,
            helper,
            Some(&TerminalAgentResume::Session("thread-1".into())),
            &|| false,
        )
        .unwrap();
        assert!(resumed.supported());
        assert!(resumed.program_activity);
        assert!(resumed.receiver.is_none());
        assert!(resumed.directory.is_none());
        assert!(resumed.environment().is_empty());
        assert_eq!(
            resumed
                .arguments()
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            ["resume", "thread-1"]
        );
    }

    #[test]
    fn versions_below_the_api_floor_can_still_resume_without_observation() {
        let helper = Path::new("/bin/true");
        let root = tempfile::tempdir().unwrap();
        let pi = PreparedAgent::prepare_program_with(
            TerminalAgentKind::Pi,
            version_script(root.path(), "0.84.3"),
            helper,
            Some(&TerminalAgentResume::Last),
            &|| false,
        )
        .unwrap();
        assert!(!pi.supported());
        assert!(pi.environment().is_empty());
        assert_eq!(pi.arguments().last().unwrap(), "--continue");
    }

    #[test]
    fn observation_gates_only_require_the_used_public_api() {
        for (kind, below, minimum) in [
            (
                TerminalAgentKind::ClaudeCode,
                "2.1.88 (Claude Code)",
                "2.1.89 (Claude Code)",
            ),
            (
                TerminalAgentKind::Codex,
                "codex-cli 0.149.0",
                "codex-cli 0.150.0",
            ),
            (
                TerminalAgentKind::OpenCode,
                "opencode v1.99.0",
                "opencode v2.0.0",
            ),
            (TerminalAgentKind::Pi, "0.84.3", "0.84.4"),
        ] {
            assert!(!version_supported(kind, below), "{kind:?}: {below}");
            assert!(version_supported(kind, minimum), "{kind:?}: {minimum}");
        }
    }

    #[test]
    fn observation_api_floors_do_not_impose_version_ceilings() {
        assert!(version_supported(
            TerminalAgentKind::ClaudeCode,
            "2.1.316 (Claude Code)"
        ));
        assert!(version_supported(
            TerminalAgentKind::Codex,
            "codex-cli 0.166.0"
        ));
        assert!(version_supported(
            TerminalAgentKind::OpenCode,
            "opencode v2.2.0"
        ));
        assert!(version_supported(
            TerminalAgentKind::ClaudeCode,
            "2.2.0 (Claude Code)"
        ));
        assert!(version_supported(
            TerminalAgentKind::OpenCode,
            "opencode v2.3.0"
        ));
        assert!(!version_supported(
            TerminalAgentKind::ClaudeCode,
            "2.1.316-beta"
        ));
        assert!(version_supported(TerminalAgentKind::Pi, "1.4.0"));
        assert!(version_supported(TerminalAgentKind::Pi, "1.5.0"));
        assert!(version_supported(
            TerminalAgentKind::Codex,
            "codex-cli 0.167.0"
        ));
        assert!(!version_supported(
            TerminalAgentKind::OpenCode,
            "opencode v1.9.0"
        ));
    }
    #[test]
    fn only_verified_clis_take_activity_from_the_program() {
        for (kind, version) in [
            (TerminalAgentKind::Pi, "1.8.0"),
            (TerminalAgentKind::ClaudeCode, "2.1.337 (Claude Code)"),
            (TerminalAgentKind::Codex, "codex-cli 0.174.0"),
            (TerminalAgentKind::OpenCode, "opencode v2.4.5"),
            (TerminalAgentKind::Copilot, "GitHub Copilot CLI 1.0.121."),
        ] {
            assert!(program_activity(kind, version), "{kind:?} {version}");
        }
        for (kind, version) in [
            // Older releases still rely on the adapter's own observation.
            (TerminalAgentKind::Pi, "1.0.0"),
            (TerminalAgentKind::ClaudeCode, "2.1.294"),
            (TerminalAgentKind::Codex, "codex-cli 0.173.0"),
            (TerminalAgentKind::OpenCode, "opencode v2.0.0"),
            (TerminalAgentKind::Copilot, "GitHub Copilot CLI 1.0.118."),
            // Not migrated yet: unverified working report or no report at all.
            (TerminalAgentKind::Antigravity, "1.5.24"),
            (TerminalAgentKind::Kilo, "7.8.40"),
            (TerminalAgentKind::Cursor, "2026.12.02-8b70b6c"),
            (TerminalAgentKind::Droid, "1.28.0"),
        ] {
            assert!(!program_activity(kind, version), "{kind:?} {version}");
        }
    }

    #[test]
    fn program_activity_drops_only_the_events_the_protocol_replaces() {
        for event in [
            Observation::Idle,
            Observation::State {
                working: true,
                input: Vec::new(),
                permission: Vec::new(),
                last_turn: AgentTurn::Unknown,
            },
            Observation::Working,
            Observation::WaitingForInput {
                request: "q".into(),
            },
            Observation::WaitingForPermission {
                request: "p".into(),
            },
            Observation::RequestResolved {
                request: "p".into(),
            },
            Observation::Ready {
                turn: AgentTurn::Ended,
            },
            Observation::StopAttempt,
            Observation::SessionEnded,
            Observation::Interrupted,
        ] {
            assert!(reports_activity(&event), "{event:?}");
        }
        for event in [
            Observation::Started,
            Observation::StartFailed,
            Observation::SessionSelected,
            Observation::ResumeLocator { locator: None },
            Observation::Connected { complete: true },
            Observation::Lost,
            Observation::Stopping,
            Observation::Exited { code: None },
        ] {
            assert!(!reports_activity(&event), "{event:?}");
        }
    }
}
