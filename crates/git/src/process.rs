//! Bounded installed-Git execution. No shell, inherited Git redirection,
//! interactive input, optional index writes, lazy fetch or hooks.
use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use octarium_api::error::{BackendError, ErrorCode};

#[derive(Clone, Debug)]
pub struct GitOptions {
    pub executable: OsString,
    /// Total deadline across all subprocesses in one controller call.
    pub timeout: Duration,
    /// Combined stdout/stderr limit per subprocess; never returns truncated data.
    pub output_limit: usize,
}

impl Default for GitOptions {
    fn default() -> Self {
        Self {
            executable: OsString::from("git"),
            timeout: Duration::from_secs(15),
            output_limit: 16 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GitCancellation(Arc<AtomicBool>);

impl GitCancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

pub(super) struct Operation<'a> {
    pub options: &'a GitOptions,
    cancel: &'a GitCancellation,
    started: Instant,
}

impl<'a> Operation<'a> {
    pub fn new(options: &'a GitOptions, cancel: &'a GitCancellation) -> Self {
        Self {
            options,
            cancel,
            started: Instant::now(),
        }
    }

    pub fn check(&self) -> Result<(), BackendError> {
        if self.cancel.is_cancelled() {
            return Err(BackendError::new(
                ErrorCode::Cancelled,
                "Git operation cancelled; refresh after an interrupted mutation",
            ));
        }
        if self.started.elapsed() >= self.options.timeout {
            return Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "Git deadline exceeded; refresh after an interrupted mutation",
            ));
        }
        Ok(())
    }

    pub fn run(
        &self,
        root: &Path,
        args: &[OsString],
        input: &[u8],
    ) -> Result<Output, BackendError> {
        self.check()?;
        run(self, root, PRELUDE, args, input)
    }

    /// Only for diagnosing the installed tool itself: every controller command
    /// needs `PRELUDE`, so a tool that rejects it cannot be asked anything else.
    /// Never use this for repository reads or writes.
    pub fn run_unprefixed(
        &self,
        root: &Path,
        args: &[&str],
        input: &[u8],
    ) -> Result<Output, BackendError> {
        self.check()?;
        run(
            self,
            root,
            &[],
            &args.iter().map(OsString::from).collect::<Vec<_>>(),
            input,
        )
    }

    pub fn read(&self, root: &Path, args: &[&str]) -> Result<Vec<u8>, BackendError> {
        self.run(
            root,
            &args.iter().map(OsString::from).collect::<Vec<_>>(),
            &[],
        )?
        .success()
    }
}

pub(super) struct Output {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn success(self) -> Result<Vec<u8>, BackendError> {
        if self.code == Some(0) {
            Ok(self.stdout)
        } else {
            Err(BackendError::new(
                ErrorCode::Rejected,
                format!(
                    "Git exited {:?}: {}",
                    self.code,
                    String::from_utf8_lossy(&self.stderr)
                ),
            ))
        }
    }
}

/// Every command runs under these flags; a tool that rejects any of them cannot
/// be used for repository reads or writes.
const PRELUDE: &[&str] = &[
    "--no-optional-locks",
    "--no-lazy-fetch",
    "--literal-pathspecs",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "maintenance.auto=false",
    "-c",
    "gc.auto=0",
    "-c",
    "submodule.recurse=false",
];

pub(super) fn arguments(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

pub(super) fn invalid(detail: impl Into<String>) -> BackendError {
    BackendError::new(ErrorCode::InvalidInput, detail)
}

#[cfg(unix)]
fn run(
    op: &Operation<'_>,
    root: &Path,
    prelude: &[&str],
    args: &[OsString],
    input: &[u8],
) -> Result<Output, BackendError> {
    use std::{
        io::{Read, Write},
        os::{fd::AsRawFd, unix::process::CommandExt},
        process::{Command, Stdio},
    };

    fn nonblocking(pipe: &impl AsRawFd) -> std::io::Result<()> {
        // SAFETY: fcntl operates on live, owned child pipe descriptors. We only
        // change O_NONBLOCK, preserving other flags and ownership.
        unsafe {
            let flags = libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL);
            if flags == -1
                || libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) == -1
            {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }
    fn io_error(error: std::io::Error) -> BackendError {
        BackendError::new(ErrorCode::ReadFailed, error.to_string())
    }
    fn drain(reader: &mut impl Read, target: &mut Vec<u8>) -> std::io::Result<bool> {
        let mut chunk = [0; 8192];
        // Bound each iteration so a noisy child cannot starve deadline checks.
        match reader.read(&mut chunk) {
            Ok(0) => Ok(true),
            Ok(n) => {
                target.extend_from_slice(&chunk[..n]);
                Ok(false)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    let mut command = Command::new(&op.options.executable);
    command
        .current_dir(root)
        .args(prelude)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    // GIT_DIR/WORK_TREE/INDEX_FILE/CONFIG_COUNT etc. must not retarget an
    // explicitly bound workspace. Preserve HOME/config for actual user remotes.
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_PAGER", "cat")
        .env("LC_ALL", "C");
    let mut child = command.spawn().map_err(|error| {
        BackendError::new(
            if error.kind() == std::io::ErrorKind::NotFound {
                ErrorCode::NotFound
            } else {
                ErrorCode::ReadFailed
            },
            format!("Git executable unavailable: {error}"),
        )
    })?;
    let mut reaped = false;
    let result = (|| {
        let mut stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");
        let mut stdin = child.stdin.take();
        nonblocking(&stdout).map_err(io_error)?;
        nonblocking(&stderr).map_err(io_error)?;
        nonblocking(stdin.as_ref().expect("piped stdin")).map_err(io_error)?;
        let mut written = 0;
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let (mut out_eof, mut err_eof) = (false, false);
        loop {
            op.check()?;
            if written == input.len() {
                stdin.take();
            } else if let Some(pipe) = stdin.as_mut() {
                match pipe.write(&input[written..]) {
                    Ok(n) => written += n,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            || error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
                        stdin.take();
                    }
                    Err(error) => return Err(io_error(error)),
                }
            }
            if !out_eof {
                out_eof = drain(&mut stdout, &mut out).map_err(io_error)?;
            }
            if !err_eof {
                err_eof = drain(&mut stderr, &mut err).map_err(io_error)?;
            }
            if out.len().saturating_add(err.len()) > op.options.output_limit {
                return Err(BackendError::new(
                    ErrorCode::Oversized,
                    "Git output exceeds configured limit",
                ));
            }
            if out_eof && err_eof {
                // Observe exit without reaping. Retaining the leader pins its
                // group ID while we kill helpers that closed their own pipes.
                // SAFETY: zeroed siginfo_t is a valid output buffer, and waitid
                // is restricted to this owned child's PID with WNOWAIT.
                let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                let waited = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        child.id() as libc::id_t,
                        &mut info,
                        libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                    )
                };
                if waited == -1 {
                    let error = std::io::Error::last_os_error();
                    if error.kind() != std::io::ErrorKind::Interrupted {
                        return Err(io_error(error));
                    }
                } else if unsafe { info.si_pid() } != 0 {
                    // SAFETY: the unreaped leader still owns this process-group
                    // ID. Do not kill a PID/group after child.wait() reaps it.
                    unsafe {
                        libc::kill(-(child.id() as i32), libc::SIGKILL);
                    }
                    let status = child.wait().map_err(io_error)?;
                    reaped = true;
                    return Ok(Output {
                        code: status.code(),
                        stdout: out,
                        stderr: err,
                    });
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    })();
    if !reaped {
        // Kill helpers as well as Git on interruption; a filter must not
        // retain our pipes forever. No I/O threads outlive this request.
        // SAFETY: child is our unreaped process-group leader, never group 0.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(not(unix))]
fn run(_: &Operation<'_>, _: &Path, _: &[OsString], _: &[u8]) -> Result<Output, BackendError> {
    Err(BackendError::new(
        ErrorCode::Unsupported,
        "bounded Git process adapter currently requires Unix",
    ))
}

pub(super) fn text(bytes: &[u8]) -> Result<&str, BackendError> {
    std::str::from_utf8(bytes)
        .map_err(|_| BackendError::new(ErrorCode::UnsupportedEncoding, "Git metadata is not UTF-8"))
}

pub(super) fn native_path(bytes: &[u8]) -> Result<PathBuf, BackendError> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        Ok(PathBuf::from(text(bytes)?))
    }
}
