//! Synced temporary-file and atomic-rename primitives. No business types.

use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context as _, Result};

pub fn write_atomic(destination: &Path, bytes: &[u8]) -> Result<()> {
    write_atomic_with_names(destination, bytes, || temporary_path(destination))
}

pub fn write_atomic_private(destination: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    write_atomic_with_options(destination, bytes, || temporary_path(destination), options)
}

pub fn write_atomic_with_names(
    destination: &Path,
    bytes: &[u8],
    next_name: impl FnMut() -> PathBuf,
) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    write_atomic_with_options(destination, bytes, next_name, options)
}

fn write_atomic_with_options(
    destination: &Path,
    bytes: &[u8],
    mut next_name: impl FnMut() -> PathBuf,
    options: OpenOptions,
) -> Result<()> {
    let (temporary, mut file) = (0..32)
        .find_map(|_| {
            let path = next_name();
            match options.open(&path) {
                Ok(file) => Some(Ok((path, file))),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(error) => Some(Err(error)),
            }
        })
        .unwrap_or_else(|| {
            Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "temporary name exhausted",
            ))
        })
        .context("failed to create temporary file")?;
    let result = (|| {
        file.write_all(bytes)
            .context("failed to write temporary file")?;
        file.flush().context("failed to flush temporary file")?;
        file.sync_all().context("failed to sync temporary file")?;
        drop(file);
        fs::rename(&temporary, destination).context("failed to atomically replace file")
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result?;
    #[cfg(unix)]
    if let Some(parent) = destination.parent() {
        File::open(parent)
            .and_then(|directory| directory.sync_all())
            .context("failed to sync parent directory")?;
    }
    Ok(())
}

fn temporary_path(path: &Path) -> PathBuf {
    static NEXT_TEMPORARY: AtomicU64 = AtomicU64::new(0);
    let mut file_name = OsString::from(".");
    file_name.push(
        path.file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("atomic")),
    );
    file_name.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(file_name)
}
