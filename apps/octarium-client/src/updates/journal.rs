//! Shared identity and journal checks for macOS startup and bundle recovery.
use std::{
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

use octarium_paths::private::validate_file;
use serde::{Deserialize, Serialize};

pub(super) const BUNDLE: &str = "Octarium.app";
pub(super) const WORKSPACE: &str = ".octarium-update";
pub(super) const JOURNAL: &str = "swap-v1.json";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Identity {
    pub device: u64,
    pub inode: u64,
}

pub(super) fn identity(path: &Path) -> io::Result<Identity> {
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() {
        return Err(io::Error::other("bundle must be a real directory"));
    }
    Ok(Identity {
        device: meta.dev(),
        inode: meta.ino(),
    })
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(super) struct Journal {
    pub old: Identity,
    pub candidate: Identity,
    pub accepted: bool,
}

impl Journal {
    pub(super) fn read(path: &Path) -> io::Result<Option<Self>> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        validate_file(&file.metadata()?)?;
        let mut bytes = Vec::new();
        file.take(1025).read_to_end(&mut bytes)?;
        if bytes.len() > 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized swap journal",
            ));
        }
        let record: Self = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if record.old == record.candidate || record.old.device != record.candidate.device {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid swap journal identities",
            ));
        }
        Ok(Some(record))
    }
}
