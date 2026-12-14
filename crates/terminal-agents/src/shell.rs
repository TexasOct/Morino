//! Invocation-scoped native observation for ordinary interactive shells.
//! No output parsing and no user startup/configuration files are written.
use std::{
    cell::RefCell,
    ffi::OsString,
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use octarium_api::terminal_agents::TerminalAgentObservation;
use octarium_domain::workspace::TerminalAgentKind as Kind;
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::{
    adapter::{LaunchContext, adapter},
    hooks, probe_version_with_group, random_hex, resolve_program,
};

/// Shell argv and environment edits, without changing global process state.
pub type ShellConfiguration = (Vec<OsString>, Vec<(OsString, OsString)>);

const WRAPPER_MARKER: &str = ".octarium-terminal-wrapper";
const LIMIT: u64 = 4096;
const KINDS: [(Kind, &str); 9] = [
    (Kind::Pi, "pi"),
    (Kind::ClaudeCode, "claude"),
    (Kind::Codex, "codex"),
    (Kind::OpenCode, "opencode"),
    (Kind::Antigravity, "agy"),
    (Kind::Kilo, "kilo"),
    (Kind::Cursor, "cursor-agent"),
    (Kind::Copilot, "copilot"),
    (Kind::Droid, "droid"),
];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    token: String,
    program: String,
    pid: u32,
    restore_context: Option<crate::restore::Context>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    socket: PathBuf,
    token: String,
}

/// Private startup overlay and launch endpoint, retained for the PTY lifetime.
/// Other shells keep ordinary login behavior with PATH-based best-effort loading.
pub struct ShellIntegration {
    directory: TempDir,
    inbox: RefCell<crate::inbox::Inbox>,
    token: String,
}

impl ShellIntegration {
    pub fn prepare(helper: &Path) -> Result<Self, String> {
        if helper.to_str().is_none() {
            return Err("shell helper path is not UTF-8".into());
        }
        let directory = tempfile::Builder::new()
            .prefix("octarium-shell-")
            .tempdir_in("/tmp")
            .map_err(|e| e.to_string())?;
        let socket = directory.path().join("launch");
        let inbox = RefCell::new(crate::inbox::Inbox::bind(&socket, LIMIT as usize)?);
        let token = random_hex()?;
        let bin = directory.path().join("bin");
        fs::create_dir(&bin).map_err(|e| e.to_string())?;
        fs::write(bin.join(WRAPPER_MARKER), b"1").map_err(|e| e.to_string())?;
        for (_, program) in KINDS {
            let path = bin.join(program);
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\nexec {} --octarium-terminal-launch {} {} {} {} \"$@\"\n",
                    quote(helper.as_os_str()),
                    quote(socket.as_os_str()),
                    quote(token.as_ref()),
                    quote(bin.as_os_str()),
                    program
                ),
            )
            .map_err(|e| e.to_string())?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }
        Ok(Self {
            directory,
            inbox,
            token,
        })
    }

    /// Arguments/environment are applied only to this new shell. Zsh runs its
    /// normal login files through a private ZDOTDIR overlay; original ZDOTDIR is
    /// restored before .zlogin so nested shells and logout retain user behavior.
    pub fn configure(&self, shell: &Path) -> Result<ShellConfiguration, String> {
        self.configure_environment(
            shell,
            std::env::var_os("HOME").unwrap_or_default(),
            std::env::var_os("ZDOTDIR"),
        )
    }

    fn configure_environment(
        &self,
        shell: &Path,
        home: OsString,
        original: Option<OsString>,
    ) -> Result<ShellConfiguration, String> {
        if home.to_str().is_none()
            || original
                .as_ref()
                .is_some_and(|value| value.to_str().is_none())
        {
            return Err("shell startup path is not UTF-8".into());
        }
        let bin = self.directory.path().join("bin");
        let path = prefixed_path(&bin)?;
        let mut env = vec![("PATH".into(), path)];
        let args = vec!["-l".into()];
        if shell.file_name().is_some_and(|s| s == "zsh") {
            let source = original.as_ref().unwrap_or(&home);
            let overlay = quote(self.directory.path().as_os_str());
            for file in [".zshenv", ".zprofile", ".zshrc", ".zlogin"] {
                // Each user file sees its real ZDOTDIR, including redirects made
                // by an earlier file. Only shell lookup uses the private overlay.
                let restore = if file == ".zshenv" {
                    format!(
                        "typeset -g _octarium_zdot_set={} _octarium_zdot={}\n",
                        u8::from(original.is_some()),
                        quote(source)
                    )
                } else {
                    String::new()
                };
                let route = if file == ".zlogin" {
                    "unset _octarium_zdot _octarium_zdot_set\n".into()
                } else {
                    format!(
                        "_octarium_zdot_set=${{+ZDOTDIR}}\n_octarium_zdot=${{ZDOTDIR-$HOME}}\nexport ZDOTDIR={overlay}\n"
                    )
                };
                let prefix = if file == ".zshrc" || file == ".zlogin" {
                    format!("export PATH={}:\"$PATH\"\n", quote(bin.as_os_str()))
                } else {
                    String::new()
                };
                fs::write(self.directory.path().join(file), format!("{restore}if (( _octarium_zdot_set )); then export ZDOTDIR=\"$_octarium_zdot\"; else unset ZDOTDIR; fi\n[[ -r \"${{ZDOTDIR-$HOME}}/{file}\" ]] && source \"${{ZDOTDIR-$HOME}}/{file}\"\n{prefix}{route}"))
                    .map_err(|e| e.to_string())?;
            }
            env.push((
                "ZDOTDIR".into(),
                self.directory.path().as_os_str().to_owned(),
            ));
        } else if shell.file_name().is_some_and(|s| s == "bash") {
            // Export private forwarding functions, then exec a real login shell.
            // Unlike --rcfile emulation this preserves login flags, startup and
            // logout ordering, even when profiles replace PATH completely.
            let mut bootstrap = String::new();
            for (_, program) in KINDS {
                bootstrap.push_str(&format!("if ! declare -F {program} >/dev/null; then {program}() {{ {} \"$@\"; }}; export -f {program}; fi\n", quote(bin.join(program).as_os_str())));
            }
            bootstrap.push_str("exec \"$0\" -l\n");
            return Ok((
                vec![
                    "--noprofile".into(),
                    "--norc".into(),
                    "-c".into(),
                    bootstrap.into(),
                    shell.as_os_str().to_owned(),
                ],
                env,
            ));
        }
        Ok((args, env))
    }

    /// The same invocation entry point a command typed in a shell would use.
    fn profile_command(&self, kind: Kind) -> OsString {
        self.directory
            .path()
            .join("bin")
            .join(adapter(kind).program().program)
            .into()
    }

    /// Run one foreground command at startup and return to the shell when it exits.
    pub fn configure_profile(
        &self,
        shell: &Path,
        root: &Path,
        kind: Kind,
    ) -> Option<ShellConfiguration> {
        self.configure_command(shell, root, &self.profile_command(kind), &[])
    }

    /// Run an exact argument vector without a shell string, then return to the
    /// same shell. Used for protocol-provided resume commands.
    pub fn configure_command(
        &self,
        shell: &Path,
        root: &Path,
        program: &std::ffi::OsStr,
        rest: &[std::ffi::OsString],
    ) -> Option<ShellConfiguration> {
        let (mut args, env) = self.configure(shell).ok()?;
        // Run the program as a foreground job, then reopen the login shell so
        // the terminal stays usable after the agent exits.
        let script =
            "if ! CDPATH= cd -- \"$1\"; then exit 1; fi; shift; command -- \"$@\"; exec \"$0\" -i";
        match shell.file_name()?.to_str()? {
            "bash" => {
                let bootstrap = args.get_mut(3)?;
                let prefix = bootstrap.to_str()?.strip_suffix("exec \"$0\" -l\n")?;
                *bootstrap =
                    format!("{prefix}exec \"$0\" -ilc \"$1\" \"$0\" \"$2\" \"${{@:3}}\"\n").into();
                args.extend([script.into(), root.as_os_str().into(), program.to_owned()]);
                args.extend(rest.iter().cloned());
            }
            "zsh" | "sh" | "ksh" => {
                args = vec![
                    "-ilc".into(),
                    script.into(),
                    shell.as_os_str().to_owned(),
                    root.as_os_str().to_owned(),
                    program.to_owned(),
                ];
                args.extend(rest.iter().cloned());
            }
            "fish" if rest.is_empty() => {
                args = vec![
                    "-ilc".into(),
                    "if cd -- $argv[1]; command -- $argv[2]; end; exec $argv[3] -i".into(),
                    "--".into(),
                    root.as_os_str().to_owned(),
                    program.to_owned(),
                    shell.as_os_str().to_owned(),
                ];
            }
            _ => return None,
        }
        Some((args, env))
    }

    /// Accept at most one bounded foreground invocation per turn. The endpoint
    /// is fresh per invocation, so delayed hooks cannot mutate a replacement run.
    pub fn accept(&self, shell: u32, foreground: Option<i32>) -> Option<ObservedShellAgent> {
        let (mut stream, bytes) = self.inbox.borrow_mut().drain(1).into_iter().next()?.ok()?;
        let request: Request = serde_json::from_slice(&bytes).ok()?;
        if request.token != self.token {
            return None;
        }
        let kind = KINDS.iter().find(|(_, name)| *name == request.program)?.0;
        if !foreground_process(request.pid, shell, foreground) {
            return None;
        }
        let started = process_start(request.pid)?;
        let directory = tempfile::Builder::new()
            .prefix("octarium-invoke-")
            .tempdir_in("/tmp")
            .ok()?;
        let socket = directory.path().join("events");
        let token = random_hex().ok()?;
        let mut receiver = hooks::Receiver::bind(&socket, token.clone(), kind).ok()?;
        if request.restore_context.is_some() {
            receiver.enable_resume();
        }
        let response = serde_json::to_vec(&Endpoint { socket, token }).ok()?;
        stream.write_all(&response).ok()?;
        Some(ObservedShellAgent {
            kind,
            pid: request.pid,
            started,
            receiver,
            restore_context: request.restore_context,
            _directory: directory,
        })
    }
}

/// Parent-owned codec and native-event endpoint, never owned by a UI mount.
pub struct ObservedShellAgent {
    kind: Kind,
    pid: u32,
    started: (u64, u64),
    receiver: hooks::Receiver,
    restore_context: Option<crate::restore::Context>,
    _directory: TempDir,
}
impl ObservedShellAgent {
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn process_id(&self) -> u32 {
        self.pid
    }
    pub fn is_alive(&self, shell: u32) -> bool {
        if self.pid > i32::MAX as u32 || shell > i32::MAX as u32 {
            return false;
        }
        match process_start(self.pid) {
            Some(started) => {
                started == self.started && unsafe { libc::getsid(self.pid as i32) == shell as i32 }
            }
            // Numeric group existence cannot authenticate continuity after the
            // launcher departs. Unwitnessed descendants use process-only fallback
            // rather than inherit this invocation's endpoint/generation.
            None => false,
        }
    }
    pub fn is_foreground(&self, shell: u32, group: Option<i32>) -> bool {
        self.is_alive(shell) && foreground_process(self.pid, shell, group)
    }
    pub fn drain(&mut self) -> Vec<TerminalAgentObservation> {
        let mut events = self.receiver.drain();
        if let Some(context) = &self.restore_context {
            context.wrap(&mut events);
        } else {
            events.retain(|event| !matches!(event, TerminalAgentObservation::ResumeLocator { .. }));
        }
        events
    }
}

fn foreground_process(pid: u32, shell: u32, group: Option<i32>) -> bool {
    pid > 0
        && pid <= i32::MAX as u32
        && shell <= i32::MAX as u32
        && group.is_some_and(|group| {
            group > 0
                && unsafe {
                    libc::getsid(pid as i32) == shell as i32 && libc::getpgid(pid as i32) == group
                }
        })
}

// PID alone is insufficient: a recycled PID in the same PTY session must not
// inherit a former invocation's endpoint, codec or generation.
fn process_start(pid: u32) -> Option<(u64, u64)> {
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let count = unsafe {
            libc::proc_pidinfo(
                pid as i32,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                std::mem::size_of_val(&info) as i32,
            )
        };
        (count == std::mem::size_of_val(&info) as i32 && info.pbi_pid == pid)
            .then_some((info.pbi_start_tvsec, info.pbi_start_tvusec))
    }
    #[cfg(target_os = "linux")]
    {
        let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        Some((
            text.get(text.rfind(')')? + 2..)?
                .split_whitespace()
                .nth(19)?
                .parse()
                .ok()?,
            0,
        ))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = pid;
        None
    }
}

fn read_frame<T: serde::de::DeserializeOwned>(stream: &mut UnixStream) -> Result<T, String> {
    let mut bytes = Vec::new();
    stream
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err("shell launch frame exceeds limit".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

fn prefixed_path(bin: &Path) -> Result<OsString, String> {
    let mut paths = vec![bin.to_path_buf()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    std::env::join_paths(paths).map_err(|e| e.to_string())
}
fn quote(value: &std::ffi::OsStr) -> String {
    // The caller rejects non-UTF8 startup paths before generating shell source.
    format!("'{}'", value.to_string_lossy().replace('\'', "'\\''"))
}

/// Early daemon entrypoint. Stdout/stderr remain owned by the native CLI; the
/// launcher adds no prompt or tool payload to the observation channel.
pub fn run_shell_helper() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--octarium-terminal-launch")) {
        return false;
    }
    let Some(socket) = args.next() else {
        return true;
    };
    let Some(token) = args.next() else {
        return true;
    };
    let Some(bin) = args.next() else {
        return true;
    };
    let Some(program) = args.next() else {
        return true;
    };
    let Some((kind, _)) = KINDS.iter().find(|(_, name)| program == *name) else {
        return true;
    };
    let arguments: Vec<_> = args.collect();
    let result = launch(*kind, Path::new(&socket), token, Path::new(&bin), arguments);
    match result {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("octarium terminal: {error}");
            std::process::exit(127);
        }
    }
}

fn launch(
    kind: Kind,
    socket: &Path,
    token: OsString,
    bin: &Path,
    arguments: Vec<OsString>,
) -> Result<i32, String> {
    // Resolve at invocation time after user startup/cd/environment changes. Never
    // recursively resolve our own wrappers; user overrides still work as before.
    let paths = std::env::join_paths(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|path| path != bin && !path.join(WRAPPER_MARKER).is_file())
            .map(|path| {
                if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir().unwrap_or_default().join(path)
                }
            }),
    )
    .map_err(|e| e.to_string())?;
    let behavior = adapter(kind);
    let executable = resolve_program(
        &behavior.program(),
        std::env::var_os(behavior.program().env_override).as_deref(),
        Some(&paths),
    )?;
    if executable
        .parent()
        .is_some_and(|path| path.join(WRAPPER_MARKER).is_file())
    {
        return Err("CLI override points to an Octarium terminal wrapper".into());
    }
    let mut injected = Vec::new();
    let mut environment = Vec::new();
    // Only interactive invocations are injected. Explicit machine modes and
    // configuration overrides retain their exact argv and process-only coverage.
    if interactive(kind, &arguments) {
        let prepared = (|| {
            let directory = tempfile::Builder::new()
                .prefix("octarium-cli-")
                .tempdir_in("/tmp")
                .map_err(|e| e.to_string())?;
            // Keep probes inside the owned foreground job: Ctrl-C and PTY
            // teardown must not leave a detached version process behind.
            let version =
                probe_version_with_group(&executable, directory.path(), &|| false, false)?;
            if !behavior.version_supported(&version) {
                return Err("unsupported CLI version".into());
            }
            if !behavior.inject_hooks(&version) {
                return Ok(());
            }
            let mut stream = UnixStream::connect(socket).map_err(|e| e.to_string())?;
            stream
                .set_read_timeout(Some(Duration::from_millis(300)))
                .map_err(|e| e.to_string())?;
            stream
                .set_write_timeout(Some(Duration::from_millis(100)))
                .map_err(|e| e.to_string())?;
            let request = Request {
                token: token.to_string_lossy().into_owned(),
                program: behavior.program().program.into(),
                pid: std::process::id(),
                restore_context: std::env::current_dir()
                    .ok()
                    .and_then(|cwd| crate::restore::Context::capture(kind, &executable, &cwd).ok()),
            };
            stream
                .write_all(&serde_json::to_vec(&request).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            stream
                .shutdown(std::net::Shutdown::Write)
                .map_err(|e| e.to_string())?;
            let endpoint: Endpoint = read_frame(&mut stream)?;
            let helper = std::env::current_exe().map_err(|e| e.to_string())?;
            behavior.configure(&mut LaunchContext::new(
                endpoint
                    .socket
                    .parent()
                    .ok_or("invalid shell observer endpoint")?,
                &endpoint.socket,
                &endpoint.token,
                &helper,
                &mut injected,
                &mut environment,
            ))
        })();
        if prepared.is_err() {
            injected.clear();
            environment.clear();
        }
    }
    let mut command = Command::new(executable);
    command.args(injected).args(arguments).envs(environment);
    // The parent owns native configuration until this foreground PID departs.
    // Exec preserves shell job control, signals, exit status and process identity.
    use std::os::unix::process::CommandExt;
    Err(command.exec().to_string())
}

fn interactive(kind: Kind, arguments: &[OsString]) -> bool {
    // Unknown flags/subcommands can change the CLI grammar or disable native
    // extensions. Leave them untouched rather than guessing from a denylist.
    let mut args = arguments.iter();
    while let Some(arg) = args.next() {
        let Some(arg) = arg.to_str() else {
            return false;
        };
        match (kind, arg) {
            (Kind::Codex, "resume") => {
                let Some(target) = args.next().and_then(|value| value.to_str()) else {
                    return false;
                };
                return (target == "--last" || (!target.is_empty() && !target.starts_with('-')))
                    && args.next().is_none();
            }
            (Kind::Pi | Kind::ClaudeCode | Kind::OpenCode, "--continue") => (),
            (Kind::ClaudeCode, "--resume") | (Kind::Pi | Kind::OpenCode, "--session") => {
                if !args.next().is_some_and(|value| {
                    !value.is_empty() && !value.to_string_lossy().starts_with('-')
                }) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests;
