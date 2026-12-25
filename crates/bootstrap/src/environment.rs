//! Launch environment synthesis for a packaged application.
//!
//! An application opened from Finder or the Dock inherits the launcher's
//! minimal `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`), while everything the user
//! installed lives on their login shell's `PATH`. Supervisors, daemons and the
//! agent runtimes they own are spawned from that environment, so a packaged
//! client must discover the wider search path itself instead of inheriting a
//! stripped one.
//!
//! Discovery is ordered: the ambient `PATH` always wins, then the home-relative
//! install directories derived by [`morino_paths::UserPaths::bin_directories`],
//! then the login shell's own `PATH`. The login shell is asked at most once per
//! process, with a bounded wait, and only its last non-empty output line is
//! read so start-up files cannot inject noise.
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::PathBuf,
    process::{Command, Stdio},
    sync::OnceLock,
    time::Duration,
};

use morino_paths::UserPaths;

/// How long a login shell may take to report its `PATH`.
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
/// A login shell that prints more than this cannot be reporting a `PATH`.
const PROBE_LIMIT: usize = 64 * 1024;

/// Environment variables a local launch may inherit from the client.
///
/// Only configuration travels; credential stores stay with the native agents.
pub const INHERITED: [&str; 16] = [
    "HOME",
    "USERPROFILE",
    "MORINO_HOME",
    "PATH",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "TERM",
    "SHELL",
    "MORINO_NODE_PATH",
    "MORINO_PI_SDK_PATH",
    "MORINO_CODEX_PATH",
    "MORINO_LOG_DIR",
    "PI_CODING_AGENT_DIR",
];

/// Capture the environment a locally spawned supervisor and daemon inherit.
pub fn launch_environment() -> BTreeMap<String, String> {
    let mut environment = BTreeMap::new();
    for name in INHERITED {
        if let Ok(value) = std::env::var(name) {
            environment.insert(name.to_owned(), value);
        }
    }
    if let Some(path) = utf8(launch_path()) {
        environment.insert("PATH".to_owned(), path);
    }
    environment
}

/// The `PATH` a packaged client hands to everything it starts.
///
/// Resolved fresh on every launch: an installation that moves, upgrades or adds
/// a toolchain changes this value without any persisted state to rewrite.
pub fn launch_path() -> OsString {
    let ambient = std::env::var_os("PATH").unwrap_or_default();
    let mut directories: Vec<PathBuf> = std::env::split_paths(&ambient)
        .filter(|directory| !directory.as_os_str().is_empty())
        .collect();
    let discovered = UserPaths::discover().bin_directories();
    extend_unique(&mut directories, discovered);
    extend_unique(&mut directories, login_directories());
    std::env::join_paths(directories).unwrap_or(ambient)
}

fn extend_unique(directories: &mut Vec<PathBuf>, extra: Vec<PathBuf>) {
    for directory in extra {
        if directory.is_absolute() && !directories.contains(&directory) {
            directories.push(directory);
        }
    }
}

fn login_directories() -> Vec<PathBuf> {
    login_path()
        .map(|path| {
            std::env::split_paths(path)
                .filter(|directory| directory.is_absolute())
                .collect()
        })
        .unwrap_or_default()
}

/// The login shell's `PATH`, probed once per process.
fn login_path() -> Option<&'static OsString> {
    static CACHE: OnceLock<Option<OsString>> = OnceLock::new();
    CACHE.get_or_init(probe_login_path).as_ref()
}

fn probe_login_path() -> Option<OsString> {
    if std::env::var_os("MORINO_NO_LOGIN_PATH").is_some() {
        return None;
    }
    let shell = std::env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| OsString::from("/bin/sh"));
    let child = Command::new(&shell)
        .args(["-ilc", "printf '\n%s\n' \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let pid = child.id();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(child.wait_with_output());
    });
    match receiver.recv_timeout(PROBE_TIMEOUT) {
        Ok(Ok(output)) => Some(last_path_line(&output.stdout)?),
        // A start-up file that blocks or prompts is not a `PATH` source; the
        // derived install directories remain usable without it.
        Ok(Err(_)) | Err(_) => {
            // SAFETY: `pid` is an unreaped child of this process.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
            None
        }
    }
}

fn last_path_line(bytes: &[u8]) -> Option<OsString> {
    use std::os::unix::ffi::OsStringExt;
    if bytes.len() > PROBE_LIMIT {
        return None;
    }
    let end = bytes.len().saturating_sub(1);
    let candidate = bytes[..end]
        .split(|byte| *byte == b'\n')
        .map(|line| line.trim_ascii())
        .rfind(|line| !line.is_empty())?;
    if !candidate.contains(&b'/') {
        return None;
    }
    Some(OsString::from_vec(candidate.to_vec()))
}

fn utf8(value: OsString) -> Option<String> {
    value.into_string().ok()
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, path::PathBuf};

    use super::{PROBE_LIMIT, extend_unique, last_path_line, utf8};

    #[test]
    fn only_a_path_shaped_line_is_accepted() {
        assert_eq!(
            last_path_line(b"start-up noise\n/usr/bin:/bin\n").map(|value| utf8(value).unwrap()),
            Some("/usr/bin:/bin".to_owned())
        );
        assert!(last_path_line(b"compiling...\n").is_none());
        assert!(last_path_line(b"").is_none());
        assert!(last_path_line(&[b'x'; PROBE_LIMIT + 1]).is_none());
    }

    #[test]
    fn launch_path_keeps_ambient_entries_first_and_deduplicates() {
        let ambient = "/opt/homebrew/bin:/usr/bin";
        let mut directories: Vec<PathBuf> =
            std::env::split_paths(OsString::from(ambient).as_os_str())
                .filter(|directory| !directory.as_os_str().is_empty())
                .collect();
        extend_unique(&mut directories, vec![PathBuf::from("/opt/homebrew/bin")]);
        assert_eq!(
            directories,
            vec![
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/bin")
            ]
        );
        extend_unique(&mut directories, vec![PathBuf::from("relative/bin")]);
        assert_eq!(directories.len(), 2, "relative probe entries are refused");
    }
}
