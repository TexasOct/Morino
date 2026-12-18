//! Minimal updater preference persistence (channel selection).
use std::{
    io::{self, Write},
    path::Path,
};

use octarium_paths::private::ensure_private_directory;

pub(super) fn save_channel(file: &Path, nightly: bool) -> io::Result<()> {
    let directory = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    ensure_private_directory(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(if nightly { b"nightly\n" } else { b"stable\n" })?;
    temp.as_file().sync_all()?;
    temp.persist(file)?;
    Ok(())
}
