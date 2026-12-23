//! One daemon per store.
//!
//! The daemon is the only writer of the metadata store. An advisory `flock`
//! held for the process lifetime makes a second daemon fail with an actionable
//! message instead of corrupting or racing the first one's state.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::Path,
};

use anyhow::{Context, Result, bail};

const LOCK_FILE: &str = "octarium-daemon.lock";

pub struct StoreLock {
    file: File,
}

impl StoreLock {
    /// Takes the store lock without waiting. The store directory is created
    /// first because it may not exist on the first run.
    pub fn acquire(data_dir: &Path) -> Result<Self> {
        fs::create_dir_all(data_dir)
            .with_context(|| format!("creating the data directory {}", data_dir.display()))?;
        let path = data_dir.join(LOCK_FILE);
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(&path)
            .with_context(|| format!("opening the daemon lock {}", path.display()))?;
        let metadata = file.metadata()?;
        // SAFETY: geteuid has no arguments or side effects.
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.nlink() != 1
            || metadata.mode() & 0o022 != 0
        {
            bail!("daemon store lock must be an owned, single-link, private regular file");
        }
        // SAFETY: the descriptor is owned by `file` for the call.
        let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if locked != 0 {
            let error = io::Error::last_os_error();
            bail!(
                "another octarium-daemon already owns the store at {} ({error}); \
                 stop it before starting a second daemon",
                data_dir.display()
            );
        }
        let named = fs::symlink_metadata(&path)?;
        if (named.dev(), named.ino()) != (metadata.dev(), metadata.ino()) {
            bail!("daemon store lock path changed during acquisition");
        }
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.set_len(0)
            .with_context(|| format!("clearing the daemon lock {}", path.display()))?;
        writeln!(file, "{}", std::process::id())
            .with_context(|| format!("recording the daemon lock owner in {}", path.display()))?;
        file.flush().ok();
        Ok(Self { file })
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        // SAFETY: the descriptor is still owned by `self.file`.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}
