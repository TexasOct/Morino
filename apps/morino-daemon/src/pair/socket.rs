//! Unix socket discovery for `morino-daemon pair`.
//!
//! Explicit `--socket` / `MORINO_DAEMON_SOCKET` paths fail closed without
//! falling back to another instance. When omitted, discovery checks the
//! standalone systemd, standalone fallback, and desktop default locations,
//! accepting only live Unix sockets with a companion `daemon.token`.
use std::{
    collections::BTreeSet,
    fmt::{self, Display, Formatter},
    fs,
    os::unix::fs::FileTypeExt,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use morino_bootstrap::{LocalPaths, read_token, token_path};

/// Where the selected daemon socket came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SocketSource {
    Explicit,
    Discovered,
}

/// Validated daemon Unix socket selected for pairing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedSocket {
    pub(crate) path: PathBuf,
    #[allow(dead_code)]
    pub(crate) source: SocketSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CandidateState {
    Live,
    Stale,
    MissingToken,
    Missing,
}

impl Display for CandidateState {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Live => formatter.write_str("live"),
            Self::Stale => formatter.write_str("stale socket"),
            Self::MissingToken => formatter.write_str("missing daemon.token"),
            Self::Missing => formatter.write_str("not found"),
        }
    }
}

/// Resolve the target daemon Unix socket using explicit input or auto-discovery.
pub(crate) fn resolve(explicit: Option<&Path>) -> Result<ResolvedSocket> {
    if let Some(path) = explicit {
        return validate_explicit(path);
    }
    resolve_from_candidates(&discover_candidates())
}

fn validate_explicit(path: &Path) -> Result<ResolvedSocket> {
    if !path.is_absolute() {
        bail!("--socket must be an absolute path: {}", path.display());
    }
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        anyhow::anyhow!("daemon socket not found at {}: {error}", path.display())
    })?;
    if !metadata.file_type().is_socket() {
        bail!("path is not a Unix domain socket: {}", path.display());
    }
    read_token(path).map_err(|error| {
        anyhow::anyhow!(
            "cannot read daemon token at {}: {error}",
            token_path(path).display()
        )
    })?;
    Ok(ResolvedSocket {
        path: path.to_path_buf(),
        source: SocketSource::Explicit,
    })
}

fn resolve_from_candidates(candidates: &[PathBuf]) -> Result<ResolvedSocket> {
    let mut live = Vec::new();
    let mut checked = Vec::new();
    for path in candidates {
        let state = inspect_candidate(path);
        if state == CandidateState::Live {
            live.push(path.clone());
        }
        checked.push((path.clone(), state));
    }
    match live.len() {
        1 => Ok(ResolvedSocket {
            path: live.remove(0),
            source: SocketSource::Discovered,
        }),
        n if n > 1 => {
            let mut message = String::from(
                "multiple live morino-daemon sockets found; specify one with --socket <PATH> (or MORINO_DAEMON_SOCKET):\n",
            );
            for path in live {
                message.push_str(&format!("  - {}\n", path.display()));
            }
            bail!("{}", message.trim_end());
        }
        _ => {
            let mut message = String::from("no live morino-daemon socket found.\nProbed:\n");
            for (path, state) in checked {
                message.push_str(&format!("  - {} ({state})\n", path.display()));
            }
            message.push_str(
                "Hint: Is morino-daemon running? Try 'systemctl --user status morino-daemon' or pass --socket <PATH>.",
            );
            bail!("{message}");
        }
    }
}

fn inspect_candidate(path: &Path) -> CandidateState {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return CandidateState::Missing;
    };
    if !metadata.file_type().is_socket() {
        return CandidateState::Missing;
    }
    if !token_path(path).is_file() {
        return CandidateState::MissingToken;
    }
    if UnixStream::connect(path).is_ok() {
        CandidateState::Live
    } else {
        CandidateState::Stale
    }
}

fn discover_candidates() -> Vec<PathBuf> {
    let xdg_runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    // SAFETY: `geteuid` is always safe to call and has no preconditions.
    let euid = unsafe { libc::geteuid() };
    let desktop_default = LocalPaths::discover().socket().to_path_buf();
    build_candidates(
        xdg_runtime.as_deref(),
        home.as_deref(),
        euid,
        &desktop_default,
        cfg!(target_os = "linux"),
    )
}

fn build_candidates(
    xdg_runtime: Option<&Path>,
    home: Option<&Path>,
    euid: libc::uid_t,
    desktop_default: &Path,
    is_linux: bool,
) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    let mut candidates = Vec::new();
    let mut push = |path: PathBuf| {
        if seen.insert(path.clone()) {
            candidates.push(path);
        }
    };

    if let Some(runtime) = xdg_runtime {
        push(runtime.join("morino-daemon/daemon.sock"));
    } else if is_linux {
        push(PathBuf::from(format!(
            "/run/user/{euid}/morino-daemon/daemon.sock"
        )));
    }
    if let Some(home) = home {
        push(home.join(".morino-standalone/run/daemon.sock"));
    }
    push(desktop_default.to_path_buf());
    candidates
}

/// Compact display string for the header bar, shortening `$HOME` to `~` when possible.
pub(crate) fn display_path(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, OpenOptions},
        os::unix::{
            fs::{OpenOptionsExt, PermissionsExt},
            net::UnixListener,
        },
        path::Path,
    };

    use super::{SocketSource, build_candidates, resolve, resolve_from_candidates};

    fn write_token(socket: &Path, mode: u32) {
        let token = morino_bootstrap::token_path(socket);
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(mode)
            .open(&token)
            .expect("create token");
        use std::io::Write as _;
        file.write_all(b"0123456789abcdef0123456789abcdef")
            .expect("write token");
        fs::set_permissions(&token, fs::Permissions::from_mode(mode)).expect("chmod token");
    }

    #[test]
    fn candidates_deduplicate_and_follow_priority_order() {
        let list = build_candidates(
            Some(Path::new("/run/user/1000")),
            Some(Path::new("/home/alice")),
            1000,
            Path::new("/home/alice/.morino/runtime/daemon/daemon.sock"),
            true,
        );
        assert_eq!(
            list,
            vec![
                Path::new("/run/user/1000/morino-daemon/daemon.sock"),
                Path::new("/home/alice/.morino-standalone/run/daemon.sock"),
                Path::new("/home/alice/.morino/runtime/daemon/daemon.sock"),
            ]
        );

        let fallback = build_candidates(
            None,
            Some(Path::new("/home/alice")),
            1001,
            Path::new("/home/alice/.morino-standalone/run/daemon.sock"),
            true,
        );
        assert_eq!(
            fallback,
            vec![
                Path::new("/run/user/1001/morino-daemon/daemon.sock"),
                Path::new("/home/alice/.morino-standalone/run/daemon.sock"),
            ]
        );
    }

    #[test]
    fn explicit_socket_validates_socket_and_owner_only_token() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("daemon.sock");
        let _listener = UnixListener::bind(&sock).unwrap();
        assert!(resolve(Some(&sock)).is_err());

        write_token(&sock, 0o644);
        assert!(resolve(Some(&sock)).is_err());

        write_token(&sock, 0o600);
        let resolved = resolve(Some(&sock)).unwrap();
        assert_eq!(resolved.path, sock);
        assert_eq!(resolved.source, SocketSource::Explicit);

        assert!(resolve(Some(Path::new("relative.sock"))).is_err());
        let plain_file = dir.path().join("not-a-socket");
        fs::write(&plain_file, "x").unwrap();
        assert!(resolve(Some(&plain_file)).is_err());
    }

    #[test]
    fn auto_discovery_skips_stale_sockets_and_rejects_ambiguity() {
        let dir_a = tempfile::tempdir().unwrap();
        let live_a = dir_a.path().join("daemon.sock");
        let listener_a = UnixListener::bind(&live_a).unwrap();
        write_token(&live_a, 0o600);

        let dir_stale = tempfile::tempdir().unwrap();
        let stale = dir_stale.path().join("daemon.sock");
        {
            let _dead = UnixListener::bind(&stale).unwrap();
        }
        write_token(&stale, 0o600);

        let dir_no_token = tempfile::tempdir().unwrap();
        let no_token = dir_no_token.path().join("daemon.sock");
        let _listener_nt = UnixListener::bind(&no_token).unwrap();

        let selected = resolve_from_candidates(&[stale.clone(), no_token, live_a.clone()]).unwrap();
        assert_eq!(selected.path, live_a);
        assert_eq!(selected.source, SocketSource::Discovered);

        let dir_b = tempfile::tempdir().unwrap();
        let live_b = dir_b.path().join("daemon.sock");
        let _listener_b = UnixListener::bind(&live_b).unwrap();
        write_token(&live_b, 0o600);

        let err = resolve_from_candidates(&[live_a.clone(), live_b.clone()]).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("multiple live"), "{text}");
        assert!(text.contains(&live_a.display().to_string()), "{text}");
        assert!(text.contains(&live_b.display().to_string()), "{text}");

        drop(listener_a);
        let err = resolve_from_candidates(&[stale]).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("no live morino-daemon socket found"),
            "{text}"
        );
        assert!(text.contains("stale socket"), "{text}");
    }
}
