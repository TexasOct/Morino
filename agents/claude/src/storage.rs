//! Native authority, transcript locators and process-lifetime claims.
//!
//! Claude Code owns its own store: `<home>/projects/<project-slug>/<session>.jsonl`.
//! This adapter never writes into that tree and never re-encodes a transcript;
//! it only reads the locator it can prove from the agent's own configuration root.
use std::{
    fs::{self, File, OpenOptions},
    path::{Component, Path, PathBuf},
};

use octarium_agent_protocol::{NativeSessionIdentity, NativeSessionRef};
use octarium_domain::SessionId;
use sha2::{Digest, Sha256};

use crate::ClaudeConfig;

/// Locator namespace for `(configuration home, native session id)`.
pub(crate) const NAMESPACE: &str = "claude-code";

const MAX_SESSION_ID: usize = 128;

/// Resolve the agent's configuration home without creating it.
pub(crate) fn home(config: &ClaudeConfig) -> Result<PathBuf, String> {
    let home = match &config.native_home {
        Some(home) => home.clone(),
        None => match std::env::var_os("CLAUDE_CONFIG_DIR") {
            Some(directory) => PathBuf::from(directory),
            None => {
                let base = std::env::var_os("HOME")
                    .ok_or_else(|| "Claude Code home is not discoverable".to_owned())?;
                PathBuf::from(base).join(".claude")
            }
        },
    };
    if !home.is_absolute()
        || home
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
    {
        return Err("Invalid Claude Code configuration home".into());
    }
    Ok(home)
}

/// Claude Code's project directory name: every non-alphanumeric byte becomes `-`.
pub(crate) fn project_slug(workspace: &Path) -> String {
    workspace
        .to_string_lossy()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect()
}

/// The agent resolves its working directory before naming the project, so the
/// adapter must canonicalize too or it would read a sibling directory.
pub(crate) fn workspace_slug(workspace: &Path) -> String {
    match std::fs::canonicalize(workspace) {
        Ok(resolved) => project_slug(&resolved),
        Err(_) => project_slug(workspace),
    }
}

pub(crate) fn sessions_directory(home: &Path, workspace: &Path) -> PathBuf {
    home.join("projects").join(workspace_slug(workspace))
}

/// Native transcript path for one exact session. Absence is not an error here;
/// readers report it as [`octarium_agent_protocol::AgentCatalogError::SourceMissing`].
pub(crate) fn session_path(home: &Path, workspace: &Path, session: &str) -> PathBuf {
    sessions_directory(home, workspace).join(format!("{session}.jsonl"))
}

/// Mint one native session id this adapter owns from the first byte. The agent
/// accepts it verbatim, so identity never depends on when a notice arrives.
pub(crate) fn mint_session_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        hex[0..4].concat(),
        hex[4..6].concat(),
        hex[6..8].concat(),
        hex[8..10].concat(),
        hex[10..16].concat()
    ))
}

pub(crate) fn valid_session_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SESSION_ID
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

pub(crate) fn identity(home: &Path, session: &str) -> Result<NativeSessionIdentity, String> {
    if !valid_session_id(session) || !home.is_absolute() {
        return Err("Invalid Claude Code native authority or session id".into());
    }
    let value = serde_json::to_string(&(home, session)).map_err(|error| error.to_string())?;
    Ok(NativeSessionIdentity::new(
        SessionId::new(session),
        NativeSessionRef::opaque(NAMESPACE, value),
    )
    .with_authority(home.to_path_buf()))
}

pub(crate) fn decode(native: &NativeSessionRef) -> Result<NativeSessionIdentity, String> {
    let NativeSessionRef::Opaque { namespace, value } = native else {
        return Err("Claude Code requires a native authority/session locator".into());
    };
    if namespace != NAMESPACE || value.len() > 16 * 1024 {
        return Err("Invalid Claude Code native locator".into());
    }
    let (home, session): (PathBuf, String) =
        serde_json::from_str(value).map_err(|error| error.to_string())?;
    let identity = identity(&home, &session)?;
    if identity.locator != *native {
        return Err("Non-canonical Claude Code native locator".into());
    }
    Ok(identity)
}

/// Path of the transcript an identity names, without touching the filesystem.
pub(crate) fn identity_path(
    identity: &NativeSessionIdentity,
    workspace: &Path,
) -> Result<PathBuf, String> {
    let home = identity
        .authority
        .as_deref()
        .ok_or("Claude Code identity has no captured authority")?;
    Ok(session_path(home, workspace, &identity.session_id.0))
}

pub(crate) fn claim_key(identity: &NativeSessionIdentity) -> &[u8] {
    let NativeSessionRef::Opaque { value, .. } = &identity.locator else {
        unreachable!("validated Claude Code locator")
    };
    value.as_bytes()
}

/// Native `(home, session)` exclusion between Octarium runtimes.
pub(crate) struct Claim(File);

impl Claim {
    #[cfg(unix)]
    pub(crate) fn acquire(identity: &[u8]) -> Result<Self, String> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};

        let root = Path::new("/tmp").join(format!(
            "octarium-claude-claims-{}",
            nix::unistd::geteuid().as_raw()
        ));
        match fs::DirBuilder::new().mode(0o700).create(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
        let meta = fs::symlink_metadata(&root).map_err(|error| error.to_string())?;
        if !meta.is_dir()
            || meta.file_type().is_symlink()
            || meta.uid() != nix::unistd::geteuid().as_raw()
            || meta.mode() & 0o077 != 0
        {
            return Err("Claude Code claim directory is not private".into());
        }
        let digest = Sha256::digest(identity)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root.join(digest))
            .map_err(|error| error.to_string())?;
        let meta = file.metadata().map_err(|error| error.to_string())?;
        if !meta.is_file()
            || meta.uid() != nix::unistd::geteuid().as_raw()
            || meta.mode() & 0o077 != 0
        {
            return Err("Claude Code claim file is not private".into());
        }
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(
                    "Claude Code native session is already owned by another runtime".into(),
                );
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error.to_string()),
        }
        Ok(Self(file))
    }

    #[cfg(not(unix))]
    pub(crate) fn acquire(_identity: &[u8]) -> Result<Self, String> {
        Err("Claude Code sessions require Unix process ownership".into())
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let _ = self.0.unlock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_slug_replaces_every_non_alphanumeric_byte() {
        assert_eq!(
            project_slug(Path::new("/private/tmp/ccprobe")),
            "-private-tmp-ccprobe"
        );
        assert_eq!(
            project_slug(Path::new("/Users/me/Work_space/repo.v2")),
            "-Users-me-Work-space-repo-v2"
        );
    }

    #[test]
    fn identity_round_trips_and_rejects_foreign_locators() {
        let home = PathBuf::from("/Users/me/.claude");
        let native = identity(&home, "0f8a1c9e-1111-2222-3333-444455556666").unwrap();
        assert_eq!(decode(&native.locator).unwrap(), native);
        let foreign = NativeSessionRef::opaque("codex-app-server", "[]");
        assert!(decode(&foreign).is_err());
        assert!(identity(&home, "../escape").is_err());
    }
}
