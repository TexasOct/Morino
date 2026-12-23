//! The local endpoint profile shared by the daemon and its clients.
//!
//! This crate owns the private runtime directory, the default daemon socket,
//! and the owner-only token file. It performs filesystem I/O; `octarium-paths`
//! remains a pure path-derivation crate.
//!
//! The daemon and client must derive exactly the same default socket without
//! one of them trusting a world-writable shared directory. The default is
//! `$HOME/.morino/run`, beside the other Morino-owned data; an explicit
//! data root also isolates its runtime socket.
use std::{
    fs,
    io::{Error, ErrorKind},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use octarium_paths::UserPaths;

/// The default private directory and daemon socket for this user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalPaths {
    root: PathBuf,
    socket: PathBuf,
}

impl LocalPaths {
    /// Derive the default paths for the current user.
    pub fn discover() -> Self {
        Self::from_root(UserPaths::discover().runtime())
    }

    /// Derive the paths below an explicit private root.
    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let socket = root.join("daemon.sock");
        Self { root, socket }
    }

    /// The private directory that contains the socket.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The default daemon socket path.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The user-token file beside the daemon socket.
    pub fn token(&self) -> PathBuf {
        token_path(&self.socket)
    }

    /// Create the private directory and tighten its mode to `0700`.
    pub fn ensure_private_root(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.root)?;
        fs::set_permissions(&self.root, fs::Permissions::from_mode(0o700))
    }
}

/// The token file is always adjacent to the socket a client was told to
/// connect to, so an explicit `--listen` path keeps its credential private to
/// the same directory instead of trusting a stale global default.
pub fn token_path(socket: &Path) -> PathBuf {
    socket
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("daemon.token")
}

/// Read the user token, refusing a file the daemon would not have published:
/// non-empty, owner-only, and valid UTF-8. A missing or insecure file is an
/// error, never an empty credential.
pub fn read_token(socket: &Path) -> std::io::Result<String> {
    let path = token_path(socket);
    let metadata = fs::metadata(&path)?;
    if metadata.permissions().mode() & 0o777 != 0o600 {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            format!("{} is not owner-only", path.display()),
        ));
    }
    let token = fs::read_to_string(&path)?;
    let token = token.trim();
    if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("{} does not contain an ASCII hex token", path.display()),
        ));
    }
    Ok(token.to_owned())
}

#[cfg(test)]
mod tests {
    use std::{env, fs, os::unix::fs::PermissionsExt, path::Path};

    use super::{LocalPaths, read_token};

    #[test]
    fn socket_lives_directly_in_the_private_root() {
        let paths = LocalPaths::from_root("/tmp/octarium-ui-test-root");
        assert_eq!(paths.root(), Path::new("/tmp/octarium-ui-test-root"));
        assert_eq!(
            paths.socket(),
            Path::new("/tmp/octarium-ui-test-root/daemon.sock")
        );
    }

    #[test]
    fn ensuring_the_root_creates_it_private() {
        let root = env::temp_dir().join(format!(
            "octarium-bootstrap-paths-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let paths = LocalPaths::from_root(&root);
        paths.ensure_private_root().expect("create private root");
        let mode = fs::metadata(paths.root())
            .expect("root metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
        let _ = fs::remove_dir_all(paths.root());
    }

    #[test]
    fn token_is_adjacent_and_must_be_owner_only() {
        let root = env::temp_dir().join(format!(
            "octarium-bootstrap-token-{}-{}",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let paths = LocalPaths::from_root(&root);
        paths.ensure_private_root().expect("create private root");
        let token = paths.token();
        fs::write(&token, "0123456789abcdef").expect("write token");
        fs::set_permissions(&token, fs::Permissions::from_mode(0o644)).expect("loosen token");
        assert_eq!(
            read_token(paths.socket())
                .expect_err("world-readable token")
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
        fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).expect("tighten token");
        assert_eq!(
            read_token(paths.socket()).expect("owner-only token"),
            "0123456789abcdef"
        );
        let _ = fs::remove_dir_all(paths.root());
    }
}
