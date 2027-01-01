//! Invocation-scoped native observation for ordinary interactive shells.
//! No output parsing and no user startup/configuration files are written.
use std::{
    cell::RefCell,
    ffi::{OsStr, OsString},
    fs,
    io::{Read, Write},
    net::Shutdown,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use morino_api::terminal_agents::TerminalAgentObservation as Observation;
use morino_domain::workspace::TerminalAgentKind;
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::{
    adapter::{LaunchContext, adapter},
    hooks,
    inbox::Inbox,
    probe_version_with_group, random_hex, resolve_program,
    restore::Context,
};

/// Shell argv and environment edits, without changing global process state.
pub type ShellConfiguration = (Vec<OsString>, Vec<(OsString, OsString)>);

const WRAPPER_MARKER: &str = ".morino-terminal-wrapper";
const LIMIT: u64 = 4096;
const KINDS: [(TerminalAgentKind, &str); 9] = [
    (TerminalAgentKind::Pi, "pi"),
    (TerminalAgentKind::ClaudeCode, "claude"),
    (TerminalAgentKind::Codex, "codex"),
    (TerminalAgentKind::OpenCode, "opencode"),
    (TerminalAgentKind::Antigravity, "agy"),
    (TerminalAgentKind::Kilo, "kilo"),
    (TerminalAgentKind::Cursor, "cursor-agent"),
    (TerminalAgentKind::Copilot, "copilot"),
    (TerminalAgentKind::Droid, "droid"),
];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    token: String,
    program: String,
    pid: u32,
    restore_context: Option<Context>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    socket: PathBuf,
    token: String,
}

enum DirHandle {
    Ephemeral(TempDir),
    Persistent(PathBuf),
}

impl DirHandle {
    fn path(&self) -> &Path {
        match self {
            Self::Ephemeral(dir) => dir.path(),
            Self::Persistent(path) => path.as_path(),
        }
    }
}

/// Private startup overlay and launch endpoint, retained for the PTY lifetime.
/// Other shells keep ordinary login behavior with PATH-based best-effort loading.
pub struct ShellIntegration {
    directory: DirHandle,
    inbox: RefCell<Inbox>,
    token: String,
}

impl ShellIntegration {
    pub fn prepare(helper: &Path) -> Result<Self, String> {
        if helper.to_str().is_none() {
            return Err("shell helper path is not UTF-8".into());
        }
        let directory = tempfile::Builder::new()
            .prefix("morino-shell-")
            .tempdir_in("/tmp")
            .map_err(|e| e.to_string())?;
        let socket = directory.path().join("launch");
        let inbox = RefCell::new(Inbox::bind(&socket, LIMIT as usize)?);
        let token = random_hex()?;
        let bin = directory.path().join("bin");
        fs::create_dir(&bin).map_err(|e| e.to_string())?;
        fs::write(bin.join(WRAPPER_MARKER), b"1").map_err(|e| e.to_string())?;
        for (_, program) in KINDS {
            let path = bin.join(program);
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\nexec {} --morino-terminal-launch {} {} {} {} \"$@\"\n",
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
            directory: DirHandle::Ephemeral(directory),
            inbox,
            token,
        })
    }

    /// Persist the overlay directory across daemon handoff so `Drop` leaves
    /// wrapper scripts and the launch socket path intact for the next daemon.
    pub fn retain_dir(&mut self) -> (PathBuf, String) {
        let path =
            match std::mem::replace(&mut self.directory, DirHandle::Persistent(PathBuf::new())) {
                DirHandle::Ephemeral(temp) => temp.keep(),
                DirHandle::Persistent(existing) => existing,
            };
        self.directory = DirHandle::Persistent(path.clone());
        (path, self.token.clone())
    }

    /// Return the overlay directory and token without disarming cleanup.
    pub fn dir_and_token(&self) -> (PathBuf, String) {
        (self.directory.path().to_path_buf(), self.token.clone())
    }

    /// Re-bind the launch inbox inside a previously retained overlay directory.
    pub fn reattach(dir: PathBuf, token: String) -> Result<Self, String> {
        if !dir.is_dir() {
            return Err(format!(
                "shell integration directory missing: {}",
                dir.display()
            ));
        }
        let socket = dir.join("launch");
        let _ = fs::remove_file(&socket);
        let inbox = RefCell::new(Inbox::bind(&socket, LIMIT as usize)?);
        Ok(Self {
            directory: DirHandle::Persistent(dir),
            inbox,
            token,
        })
    }

    /// Remove a previously retained shell integration overlay directory.
    pub fn cleanup_dir(dir: &Path) {
        if dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("morino-shell-"))
        {
            let _ = fs::remove_dir_all(dir);
        }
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
                        "typeset -g _morino_zdot_set={} _morino_zdot={}\n",
                        u8::from(original.is_some()),
                        quote(source)
                    )
                } else {
                    String::new()
                };
                let route = if file == ".zlogin" {
                    "unset _morino_zdot _morino_zdot_set\n".into()
                } else {
                    format!(
                        "_morino_zdot_set=${{+ZDOTDIR}}\n_morino_zdot=${{ZDOTDIR-$HOME}}\nexport ZDOTDIR={overlay}\n"
                    )
                };
                let prefix = if file == ".zshrc" || file == ".zlogin" {
                    format!("export PATH={}:\"$PATH\"\n", quote(bin.as_os_str()))
                } else {
                    String::new()
                };
                let osc_hooks = if file == ".zshrc" {
                    concat!(
                        "if [[ -o interactive ]] && (( ! ${+_morino_osc_init} )); then\n",
                        "  typeset -g _morino_osc_init=1\n",
                        "  autoload -Uz add-zsh-hook\n",
                        "  _morino_osc_urlencode() {\n",
                        "    local s=\"$1\" out=\"\" i ch hex\n",
                        "    local LC_ALL=C\n",
                        "    for (( i = 1; i <= ${#s}; i++ )); do\n",
                        "      ch=\"${s[i]}\"\n",
                        "      case \"$ch\" in\n",
                        "        [a-zA-Z0-9._~/-]) out+=\"$ch\" ;;\n",
                        "        *) printf -v hex '%%%02X' \"'$ch\"; out+=\"$hex\" ;;\n",
                        "      esac\n",
                        "    done\n",
                        "    REPLY=\"$out\"\n",
                        "  }\n",
                        "  _morino_osc_precmd() {\n",
                        "    local rc=$?\n",
                        "    local REPLY=\"\"\n",
                        "    _morino_osc_urlencode \"$PWD\"\n",
                        "    printf '\\033]133;D;%d\\007\\033]7;file://%s%s\\007\\033]133;A\\007' \"$rc\" \"${HOST:-}\" \"$REPLY\"\n",
                        "  }\n",
                        "  _morino_osc_preexec() {\n",
                        "    printf '\\033]133;C\\007'\n",
                        "  }\n",
                        "  add-zsh-hook precmd _morino_osc_precmd\n",
                        "  add-zsh-hook preexec _morino_osc_preexec\n",
                        "fi\n",
                    )
                } else {
                    ""
                };
                fs::write(self.directory.path().join(file), format!("{restore}if (( _morino_zdot_set )); then export ZDOTDIR=\"$_morino_zdot\"; else unset ZDOTDIR; fi\n[[ -r \"${{ZDOTDIR-$HOME}}/{file}\" ]] && source \"${{ZDOTDIR-$HOME}}/{file}\"\n{prefix}{osc_hooks}{route}"))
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
            bootstrap.push_str(
                "if [[ -z \"${_MORINO_OSC_INIT:-}\" ]]; then\n\
                 export _MORINO_OSC_INIT=1\n\
                 _morino_osc_cmd='_morino_rc=$?; [[ $- == *i* ]] && printf \"\\033]133;D;%d\\007\\033]7;file://%s%s\\007\\033]133;A\\007\" \"$_morino_rc\" \"${HOSTNAME:-}\" \"$PWD\"'\n\
                 if [[ -n \"${PROMPT_COMMAND:-}\" ]]; then export PROMPT_COMMAND=\"${PROMPT_COMMAND};${_morino_osc_cmd}\"; else export PROMPT_COMMAND=\"${_morino_osc_cmd}\"; fi\n\
                 unset _morino_osc_cmd\n\
                 fi\n",
            );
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
    fn profile_command(&self, kind: TerminalAgentKind) -> OsString {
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
        kind: TerminalAgentKind,
    ) -> Option<ShellConfiguration> {
        self.configure_command(shell, root, &self.profile_command(kind), &[])
    }

    /// Run an exact argument vector without a shell string, then return to the
    /// same shell. Used for protocol-provided resume commands.
    pub fn configure_command(
        &self,
        shell: &Path,
        root: &Path,
        program: &OsStr,
        rest: &[OsString],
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
            .prefix("morino-invoke-")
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
    kind: TerminalAgentKind,
    pid: u32,
    started: (u64, u64),
    receiver: hooks::Receiver,
    restore_context: Option<Context>,
    _directory: TempDir,
}
impl ObservedShellAgent {
    pub fn kind(&self) -> TerminalAgentKind {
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
    pub fn drain(&mut self) -> Vec<Observation> {
        let mut events = self.receiver.drain();
        if let Some(context) = &self.restore_context {
            context.wrap(&mut events);
        } else {
            events.retain(|event| !matches!(event, Observation::ResumeLocator { .. }));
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
fn quote(value: &OsStr) -> String {
    // The caller rejects non-UTF8 startup paths before generating shell source.
    format!("'{}'", value.to_string_lossy().replace('\'', "'\\''"))
}

/// Early daemon entrypoint. Stdout/stderr remain owned by the native CLI; the
/// launcher adds no prompt or tool payload to the observation channel.
pub fn run_shell_helper() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new("--morino-terminal-launch")) {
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
            eprintln!("morino terminal: {error}");
            std::process::exit(127);
        }
    }
}

fn launch(
    kind: TerminalAgentKind,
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
        return Err("CLI override points to a Morino terminal wrapper".into());
    }
    let mut injected = Vec::new();
    let mut environment = Vec::new();
    // Only interactive invocations are injected. Explicit machine modes and
    // configuration overrides retain their exact argv and process-only coverage.
    if interactive(kind, &arguments) {
        let prepared = (|| {
            let directory = tempfile::Builder::new()
                .prefix("morino-cli-")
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
                    .and_then(|cwd| Context::capture(kind, &executable, &cwd).ok()),
            };
            stream
                .write_all(&serde_json::to_vec(&request).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            stream
                .shutdown(Shutdown::Write)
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

fn interactive(kind: TerminalAgentKind, arguments: &[OsString]) -> bool {
    // Unknown flags/subcommands can change the CLI grammar or disable native
    // extensions. Leave them untouched rather than guessing from a denylist.
    let mut args = arguments.iter();
    while let Some(arg) = args.next() {
        let Some(arg) = arg.to_str() else {
            return false;
        };
        match (kind, arg) {
            (TerminalAgentKind::Codex, "resume") => {
                let Some(target) = args.next().and_then(|value| value.to_str()) else {
                    return false;
                };
                return (target == "--last" || (!target.is_empty() && !target.starts_with('-')))
                    && args.next().is_none();
            }
            (
                TerminalAgentKind::Pi | TerminalAgentKind::ClaudeCode | TerminalAgentKind::OpenCode,
                "--continue",
            ) => (),
            (TerminalAgentKind::ClaudeCode, "--resume")
            | (TerminalAgentKind::Pi | TerminalAgentKind::OpenCode, "--session") => {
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
mod tests {
    use std::{net::Shutdown, process::Stdio, time::Instant};

    use super::*;

    #[test]
    fn launcher_process() {
        if let Some(socket) = std::env::var_os("MORINO_TEST_LAUNCH_SOCKET") {
            let kind = match std::env::var("MORINO_TEST_LAUNCH_KIND").as_deref() {
                Ok("codex") => TerminalAgentKind::Codex,
                _ => TerminalAgentKind::Pi,
            };
            let args = if kind == TerminalAgentKind::Codex {
                vec!["resume".into(), "thread-1".into()]
            } else {
                vec!["--session".into(), "two words".into()]
            };
            let _ = launch(
                kind,
                Path::new(&socket),
                std::env::var_os("MORINO_TEST_LAUNCH_TOKEN").unwrap(),
                Path::new(&std::env::var_os("MORINO_TEST_LAUNCH_BIN").unwrap()),
                args,
            );
            panic!("exec should not return");
        }
    }

    #[test]
    fn invocation_loads_native_observer_and_preserves_shell_arguments_and_cwd() {
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("helper");
        fs::write(&helper, format!("#!/bin/sh\nexport MORINO_TEST_LAUNCH_SOCKET=\"$2\" MORINO_TEST_LAUNCH_TOKEN=\"$3\" MORINO_TEST_LAUNCH_BIN=\"$4\"\nexec {} --exact shell::tests::launcher_process --nocapture\n", quote(std::env::current_exe().unwrap().as_os_str()))).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let cli = root.path().join("pi");
        fs::write(&cli, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 0.84.4; exit; fi\nprintf '%s\\n' \"$@\" > args\nprintf '%s\\n' \"$MORINO_PI_OBSERVER_SOCKET\" \"$MORINO_PI_OBSERVER_TOKEN\" \"$PI_HYPERLINKS\" > endpoint\npwd > cwd\nread done\n").unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        let integration = ShellIntegration::prepare(&helper).unwrap();
        let inherited = ShellIntegration::prepare(&helper).unwrap();
        let search = std::env::join_paths([
            inherited.directory.path().join("bin"),
            PathBuf::from("."),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
        ])
        .unwrap();
        let mut child = Command::new(integration.directory.path().join("bin/pi"))
            .env_remove("MORINO_PI_BIN")
            .env_remove("PI_HYPERLINKS")
            .env("PATH", search)
            .current_dir(root.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let shell = unsafe { libc::getsid(0) } as u32;
        let group = Some(unsafe { libc::getpgrp() });
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut native = loop {
            if let Some(native) = integration.accept(shell, group) {
                break native;
            }
            assert!(
                Instant::now() < deadline,
                "native invocation was not accepted"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        while !root.path().join("endpoint").exists() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        let endpoint = fs::read_to_string(root.path().join("endpoint")).unwrap();
        let endpoint: Vec<_> = endpoint.lines().collect();
        assert_eq!(endpoint.len(), 3);
        assert_eq!(endpoint[2], "1");
        let arguments = fs::read_to_string(root.path().join("args")).unwrap();
        let arguments: Vec<_> = arguments.lines().collect();
        assert_eq!(arguments[0], "--extension");
        let extension = Path::new(arguments[1]);
        assert!(extension.is_file());
        let directory = extension.parent().unwrap();
        assert!(directory.join("markdown-links.mjs").is_file());
        assert!(directory.join("vendor/lezer-markdown.mjs").is_file());
        assert_eq!(&arguments[2..], ["--session", "two words"]);
        assert_eq!(
            fs::read_to_string(root.path().join("cwd")).unwrap().trim(),
            root.path().canonicalize().unwrap().to_str().unwrap()
        );
        let mut socket = UnixStream::connect(endpoint[0]).unwrap();
        socket.write_all(serde_json::to_string(&serde_json::json!({"token":endpoint[1],"event":"observer.state","state":{"working":true,"input":[],"permission":[]}})).unwrap().as_bytes()).unwrap();
        socket.shutdown(Shutdown::Write).unwrap();
        let events = native.drain();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Observation::Connected { .. }))
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Observation::State { working: true, .. }))
        );
        assert!(native.is_foreground(shell, group));
        assert_eq!(native.process_id(), child.id());
        child.stdin.take().unwrap().write_all(b"done\n").unwrap();
        assert!(child.wait().unwrap().success());
        assert!(!native.is_alive(shell));
        drop(native);
        assert!(
            !Path::new(endpoint[0]).exists(),
            "per-invocation endpoint must retire"
        );
    }

    #[test]
    fn machine_modes_and_config_overrides_are_not_injected() {
        for arguments in [
            vec!["--version"],
            vec!["--mode", "rpc"],
            vec!["--settings=mine"],
            vec!["exec", "prompt"],
            vec!["--no-extensions"],
        ] {
            assert!(!interactive(
                TerminalAgentKind::Pi,
                &arguments.iter().map(OsString::from).collect::<Vec<_>>()
            ));
        }
        assert!(interactive(TerminalAgentKind::Pi, &["--continue".into()]));
        assert!(interactive(
            TerminalAgentKind::ClaudeCode,
            &["--resume".into(), "session".into()]
        ));
        for kind in [
            TerminalAgentKind::Pi,
            TerminalAgentKind::ClaudeCode,
            TerminalAgentKind::Codex,
            TerminalAgentKind::OpenCode,
        ] {
            for args in [
                vec!["auth"],
                vec!["--print=hello"],
                vec!["--", "prompt"],
                vec!["--unknown"],
            ] {
                assert!(!interactive(
                    kind,
                    &args.iter().map(OsString::from).collect::<Vec<_>>()
                ));
            }
        }
    }

    #[test]
    fn zsh_startup_redirects_and_path_resets_preserve_private_loading() {
        if !Path::new("/bin/zsh").exists() {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let redirected = home.path().join("config");
        fs::create_dir(&redirected).unwrap();
        let trace = home.path().join("trace");
        fs::write(
            home.path().join(".zshenv"),
            format!(
                "export ZDOTDIR={}
print env >> {}
",
                quote(redirected.as_os_str()),
                quote(trace.as_os_str())
            ),
        )
        .unwrap();
        for (file, label) in [
            (".zprofile", "profile"),
            (".zshrc", "rc"),
            (".zlogin", "login"),
        ] {
            fs::write(
                redirected.join(file),
                format!(
                    "export PATH=/usr/bin:/bin
print {label} >> {}
",
                    quote(trace.as_os_str())
                ),
            )
            .unwrap();
        }
        let integration = ShellIntegration::prepare(Path::new("/bin/false")).unwrap();
        let (args, env) = integration
            .configure_environment(
                Path::new("/bin/zsh"),
                home.path().as_os_str().to_owned(),
                None,
            )
            .unwrap();
        let output = Command::new("/bin/zsh")
            .args(args)
            .args(["-i", "-c", "print -r -- $ZDOTDIR; command -v pi"])
            .envs(env)
            .env("HOME", home.path())
            .stderr(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(text.lines().next(), redirected.to_str());
        assert!(
            text.contains(
                integration
                    .directory
                    .path()
                    .join("bin/pi")
                    .to_str()
                    .unwrap()
            ),
            "{text}"
        );
        assert_eq!(
            fs::read_to_string(trace).unwrap(),
            "env
profile
rc
login
"
        );
        let zshrc = fs::read_to_string(integration.directory.path().join(".zshrc")).unwrap();
        assert!(zshrc.contains("ZDOTDIR"));
        assert!(zshrc.contains("_morino_osc_precmd"));
        assert!(zshrc.contains("133;A"));
        assert!(zshrc.contains("133;C"));
        assert!(zshrc.contains("133;D;"));
        assert!(zshrc.contains("]7;file://"));
    }

    #[test]
    fn bash_stays_a_real_login_shell_and_forwards_after_path_reset() {
        if !Path::new("/bin/bash").exists() {
            return;
        }
        let integration = ShellIntegration::prepare(Path::new("/bin/false")).unwrap();
        let (args, env) = integration.configure(Path::new("/bin/bash")).unwrap();
        let mut child = Command::new("/bin/bash")
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(
                b"PATH=/usr/bin:/bin; shopt -q login_shell && echo login-ok; declare -F pi; exit
",
            )
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("login-ok"), "{text}");
        assert!(text.lines().any(|line| line == "pi"), "{text}");
    }

    #[test]
    fn modern_codex_shell_launch_skips_hook_injection_and_socket_registration() {
        let root = tempfile::tempdir().unwrap();
        let helper = root.path().join("helper");
        fs::write(
            &helper,
            format!(
                "#!/bin/sh\nexport MORINO_TEST_LAUNCH_KIND=codex MORINO_TEST_LAUNCH_SOCKET=\"$2\" MORINO_TEST_LAUNCH_TOKEN=\"$3\" MORINO_TEST_LAUNCH_BIN=\"$4\"\nexec {} --exact shell::tests::launcher_process --nocapture\n",
                quote(std::env::current_exe().unwrap().as_os_str())
            ),
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let cli = root.path().join("codex");
        fs::write(
            &cli,
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'codex-cli 0.177.4'; exit; fi\nprintf '%s\\n' \"$@\" > args\n",
        )
        .unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        let integration = ShellIntegration::prepare(&helper).unwrap();
        let search = std::env::join_paths([
            root.path().to_path_buf(),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
        ])
        .unwrap();
        let status = Command::new(integration.directory.path().join("bin/codex"))
            .env_remove("MORINO_CODEX_BIN")
            .env("PATH", search)
            .current_dir(root.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let shell = unsafe { libc::getsid(0) } as u32;
        let group = Some(unsafe { libc::getpgrp() });
        assert!(
            integration.accept(shell, group).is_none(),
            "modern codex must not register a hook observer endpoint"
        );
        let arguments = fs::read_to_string(root.path().join("args")).unwrap();
        let arguments: Vec<_> = arguments.lines().collect();
        assert_eq!(arguments, ["resume", "thread-1"]);
    }

    #[test]
    fn retain_dir_reattach_and_cleanup_preserve_launch_socket() {
        let helper = Path::new("/bin/echo");
        let mut integration = ShellIntegration::prepare(helper).unwrap();
        let (dir, token) = integration.retain_dir();
        let socket = dir.join("launch");
        assert!(dir.is_dir());
        assert!(socket.exists());
        drop(integration);
        assert!(dir.is_dir(), "retained shell dir must survive Drop");

        let reattached = ShellIntegration::reattach(dir.clone(), token.clone()).unwrap();
        assert_eq!(reattached.dir_and_token(), (dir.clone(), token.clone()));
        let mut stream = UnixStream::connect(&socket).unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let payload = serde_json::to_vec(&Request {
            token,
            program: "pi".into(),
            pid: std::process::id(),
            restore_context: None,
        })
        .unwrap();
        stream.write_all(&payload).unwrap();
        drop(stream);
        drop(reattached);
        assert!(dir.is_dir(), "reattached persistent dir must survive Drop");

        ShellIntegration::cleanup_dir(&dir);
        assert!(!dir.exists(), "cleanup_dir removes retained shell dir");
    }
}
