use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

use morino_paths::private::{DeploymentLock, ensure_private_directory, validate_private_directory};

use super::{ProfileCatalog, ProfileError};

const DOCUMENT: &str = "profiles.json";
const LOCK: &str = "profiles.lock";
const MAX_BYTES: usize = 64 * 1024;

pub(super) fn lock(directory: &Path) -> Result<DeploymentLock, ProfileError> {
    prepare_directory(directory, sync_directory)?;
    Ok(DeploymentLock::acquire(&directory.join(LOCK))?)
}

fn sync_directory(directory: &Path) -> std::io::Result<()> {
    File::open(directory)?.sync_all()
}

pub(super) fn prepare_directory(
    directory: &Path,
    sync: impl Fn(&Path) -> std::io::Result<()>,
) -> Result<(), ProfileError> {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let sandbox_root = morino_paths::private::ios_sandbox_root(directory);
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let sandbox_root: Option<std::path::PathBuf> = None;
    prepare_directory_with_sandbox(directory, sandbox_root.as_deref(), sync)
}

pub(super) fn prepare_directory_with_sandbox(
    directory: &Path,
    sandbox_root: Option<&Path>,
    sync: impl Fn(&Path) -> std::io::Result<()>,
) -> Result<(), ProfileError> {
    ensure_private_directory(directory)?;
    // Persist newly created ancestors as well as the leaf. Syncing the whole
    // chain also repairs a prior attempt that failed after mkdir but before
    // its parent sync; existence alone is not a durability receipt. On iOS,
    // stop at the writable sandbox root (`Library/Application Support`, or
    // `HOME` for other container paths) because Seatbelt forbids opening
    // OS-owned ancestors above it on physical devices.
    for ancestor in directory.ancestors() {
        sync(ancestor)?;
        if sandbox_root == Some(ancestor) {
            break;
        }
    }
    Ok(())
}

pub(super) fn read(directory: &Path) -> Result<ProfileCatalog, ProfileError> {
    match validate_private_directory(directory) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(ProfileCatalog::default());
        }
        Err(error) => return Err(error.into()),
    }
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(directory.join(DOCUMENT))
    {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(ProfileCatalog::default());
        }
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    // SAFETY: geteuid takes no arguments and owns no memory.
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.nlink() != 1
        || metadata.mode() & 0o022 != 0
    {
        return Err(ProfileError::Invalid(
            "daemon profiles must be a regular, single-link, user-owned file not writable by others",
        ));
    }
    let mut bytes = Vec::new();
    file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(ProfileError::Invalid(
            "daemon profile document exceeds 64 KiB; original preserved",
        ));
    }
    let catalog: ProfileCatalog = serde_json::from_slice(&bytes).map_err(|_| {
        ProfileError::Invalid("invalid daemon profile document; original preserved")
    })?;
    catalog.validate()?;
    Ok(catalog)
}

pub(super) fn write(directory: &Path, catalog: &ProfileCatalog) -> Result<(), ProfileError> {
    let bytes = serde_json::to_vec_pretty(catalog)
        .map_err(|_| ProfileError::Invalid("daemon profile document cannot be encoded"))?;
    if bytes.len() > MAX_BYTES {
        return Err(ProfileError::Invalid(
            "daemon profile document exceeds 64 KiB",
        ));
    }
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|_| ProfileError::Invalid("profile save randomness unavailable"))?;
    let temporary = directory.join(format!(
        ".daemon-profiles-{:032x}.tmp",
        u128::from_ne_bytes(nonce)
    ));
    // Only remove a temporary inode that this invocation actually created.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, directory.join(DOCUMENT))?;
        File::open(directory)
            .and_then(|directory| directory.sync_all())
            .map_err(ProfileError::SaveUncertain)
    })();
    let _ = fs::remove_file(temporary);
    result
}
