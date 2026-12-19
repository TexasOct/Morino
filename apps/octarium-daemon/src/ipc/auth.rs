//! Local user-token admission for the daemon socket.
//!
//! The token is published beside the socket with `0600` permissions. A peer
//! that cannot read it is outside the same-user trust boundary and is refused
//! before any backend operation. Missing, empty, malformed, or group/world
//! readable files fail closed; verification compares equal-length secrets
//! without an early exit.

use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::Arc,
};

use octarium_protocol::{Refusal, RefusalReason};

/// Listener admission policy: local Unix sockets require the owner-only `0600`
/// token. Loopback TLS verifies the client certificate before parsing any frames.
#[derive(Clone)]
pub(crate) enum AdmissionPolicy {
    LocalToken(Arc<str>),
    LoopbackTls,
    PairedDevice,
    RemoteNoAuth,
}

impl AdmissionPolicy {
    pub(crate) fn authorize_handshake(&self, presented: Option<&str>) -> Result<(), Refusal> {
        match self {
            Self::LocalToken(expected) => authorize(expected, presented),
            Self::LoopbackTls | Self::PairedDevice | Self::RemoteNoAuth => Ok(()),
        }
    }

    pub(crate) fn is_authorized_bytes(&self, presented: &[u8]) -> bool {
        match self {
            Self::LocalToken(expected) => std::str::from_utf8(presented)
                .is_ok_and(|token| authorize(expected, Some(token)).is_ok()),
            Self::LoopbackTls | Self::PairedDevice => presented.is_empty(),
            Self::RemoteNoAuth => true,
        }
    }
}

/// Read the token the daemon published, creating it on first start.
pub(crate) fn load_or_create(socket: &Path) -> std::io::Result<String> {
    match octarium_bootstrap::read_token(socket) {
        Ok(token) => Ok(token),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => create(socket),
        Err(error) => Err(error),
    }
}

fn create(socket: &Path) -> std::io::Result<String> {
    let path = octarium_bootstrap::token_path(socket);
    let mut bytes = [0u8; 32];
    let mut random = fs::File::open("/dev/urandom")?;
    random.read_exact(&mut bytes)?;
    let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    // Write a complete private file first and publish it with an atomic hard
    // link. A concurrent reader therefore sees either no token (fail closed)
    // or the complete token, never a zero-length file during creation.
    let temporary = path.with_extension(format!(
        "token.tmp.{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(token.as_bytes())?;
        file.sync_all()?;
        fs::set_permissions(
            &temporary,
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )?;
        fs::hard_link(&temporary, &path)
    })();
    let _ = fs::remove_file(&temporary);
    match result {
        Ok(()) => Ok(token),
        // Another process won the first-start race; it published the token.
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            octarium_bootstrap::read_token(socket)
        }
        Err(error) => Err(error),
    }
}

/// Accept exactly the token this daemon published. The refusal text is
/// actionable but never echoes either secret.
pub(crate) fn authorize(expected: &str, presented: Option<&str>) -> Result<(), Refusal> {
    let Some(presented) = presented else {
        return Err(Refusal {
            reason: RefusalReason::Unauthorized,
            message: Some(
                "daemon token missing; read the owner-only token beside the socket".to_owned(),
            ),
            wire_schema: None,
        });
    };
    if constant_time_eq(expected.as_bytes(), presented.as_bytes()) {
        Ok(())
    } else {
        Err(Refusal {
            reason: RefusalReason::Unauthorized,
            message: Some(
                "daemon token rejected; remove a stale socket or restart the daemon".to_owned(),
            ),
            wire_schema: None,
        })
    }
}

pub(crate) fn constant_time_eq(expected: &[u8], presented: &[u8]) -> bool {
    if expected.len() != presented.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in expected.iter().zip(presented) {
        difference |= left ^ right;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn socket(directory: &Path) -> std::path::PathBuf {
        directory.join("daemon.sock")
    }

    #[test]
    fn published_token_is_owner_only_and_loads_again() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let socket = socket(directory.path());
        let token = load_or_create(&socket).expect("publish a token");
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));

        use std::os::unix::fs::PermissionsExt;
        let path = octarium_bootstrap::token_path(&socket);
        let mode = fs::metadata(&path)
            .expect("token metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(load_or_create(&socket).expect("reload"), token);
    }

    #[test]
    fn authorization_refuses_missing_and_wrong_tokens() {
        let expected = "a".repeat(64);
        assert!(authorize(&expected, Some(&expected)).is_ok());
        assert_eq!(
            authorize(&expected, None)
                .expect_err("missing token")
                .reason,
            RefusalReason::Unauthorized
        );
        assert_eq!(
            authorize(&expected, Some(&"b".repeat(64)))
                .expect_err("wrong token")
                .reason,
            RefusalReason::Unauthorized
        );
        assert_eq!(
            authorize(&expected, Some("short"))
                .expect_err("wrong length")
                .reason,
            RefusalReason::Unauthorized
        );
    }

    #[test]
    fn an_insecure_token_file_fails_closed() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().expect("a temporary directory");
        let socket = socket(directory.path());
        let path = octarium_bootstrap::token_path(&socket);
        fs::write(&path, "a".repeat(64)).expect("write token");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("loosen token");
        assert_eq!(
            load_or_create(&socket)
                .expect_err("world-readable token must fail")
                .kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
}
