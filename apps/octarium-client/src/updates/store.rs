use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use octarium_paths::private::{DeploymentLock, ensure_private_directory};
use serde::{Deserialize, Serialize};

use super::{CheckError, ReleaseId, manifest::Verified};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(super) struct Metadata {
    pub sequence: u64,
    pub id: ReleaseId,
}

pub(super) fn save_channel(file: &Path, nightly: bool) -> io::Result<()> {
    let directory = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    ensure_private_directory(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(if nightly { b"nightly\n" } else { b"stable\n" })?;
    temp.as_file().sync_all()?;
    temp.persist(file)?;
    Ok(())
}

/// Hold the lock through the read/compare/write so another local process cannot
/// race an older manifest past the highest accepted sequence.
pub(super) fn accept(directory: &Path, verified: &Verified) -> Result<(), CheckError> {
    let result = (|| {
        ensure_private_directory(directory)?;
        let _lock = DeploymentLock::acquire(&directory.join("sequence.lock"))?;
        let document = directory.join("sequence-v1.json");
        let previous = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&document)
        {
            Ok(file) if file.metadata()?.is_file() => {
                let mut bytes = Vec::new();
                file.take(513).read_to_end(&mut bytes)?;
                if bytes.len() > 512 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Some(serde_json::from_slice::<Metadata>(&bytes)?)
            }
            Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if let Some(old) = previous
            && verified.sequence <= old.sequence
        {
            return Ok(verified.sequence == old.sequence && verified.id == old.id);
        }
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        let next = Metadata {
            sequence: verified.sequence,
            id: verified.id,
        };
        temp.write_all(&serde_json::to_vec(&next)?)?;
        temp.as_file().sync_all()?;
        temp.persist(document)?;
        for ancestor in directory
            .ancestors()
            .filter(|path| !path.as_os_str().is_empty())
        {
            File::open(ancestor)?.sync_all()?;
        }
        Ok(true)
    })();
    match result {
        Ok(true) => Ok(()),
        Ok(false) => Err(CheckError::Rollback),
        Err(_) => Err(CheckError::Storage),
    }
}
