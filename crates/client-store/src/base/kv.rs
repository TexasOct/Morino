//! Pooled embedded key-value databases backed by `redb`.
//!
//! `redb` acquires an exclusive lock per database file, so independent callers
//! in the same process that open the same path share one handle via a
//! weak-reference table. A new opener waits for the last handle to release the
//! file lock before opening the same path again.

use std::{
    collections::HashMap,
    fs,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, Weak},
};

use anyhow::{Context as _, Result, bail};
use redb::Database;

static DATABASES: std::sync::LazyLock<Mutex<HashMap<PathBuf, Weak<PooledDatabase>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
static DATABASE_CLOSED: Condvar = Condvar::new();

pub struct PooledDatabase {
    key: PathBuf,
    database: Option<Database>,
}

impl Deref for PooledDatabase {
    type Target = Database;

    fn deref(&self) -> &Self::Target {
        self.database.as_ref().expect("live pooled database")
    }
}

impl Drop for PooledDatabase {
    fn drop(&mut self) {
        // Keep the registry entry until redb has released the lock. Drop the
        // database without the registry mutex so other paths can open.
        drop(self.database.take());
        DATABASES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.key);
        DATABASE_CLOSED.notify_all();
    }
}

fn normalized_key(path: &Path, create_parent: bool) -> Result<PathBuf> {
    let file_name = path.file_name().context("database path has no file name")?;
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    if create_parent {
        fs::create_dir_all(parent)?;
    }
    let canonical_parent = match fs::canonicalize(parent) {
        Ok(canonical) => canonical,
        Err(_) if !create_parent => parent.to_path_buf(),
        Err(error) => return Err(error.into()),
    };
    Ok(canonical_parent.join(file_name))
}

/// Open an existing `redb` database or create it if missing.
pub fn open_or_create(path: &Path) -> Result<Arc<PooledDatabase>> {
    let key = normalized_key(path, true)?;
    open_pooled(key, |key| Ok(Some(Database::create(key)?)))
        .with_context(|| {
            format!(
                "failed to open or create redb database at {}",
                path.display()
            )
        })?
        .context("database creation did not return a database")
}

/// Open an existing `redb` database without creating a new file on disk.
pub fn open_existing(path: &Path) -> Result<Option<Arc<PooledDatabase>>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() {
                bail!("database path is not a regular file: {}", path.display());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let key = normalized_key(path, false)?;
    open_pooled(key, |key| {
        match fs::symlink_metadata(key) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => bail!("database path is not a regular file: {}", key.display()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        Ok(Some(Database::open(key)?))
    })
    .with_context(|| format!("failed to open redb database at {}", path.display()))
}

fn open_pooled(
    key: PathBuf,
    open: impl FnOnce(&Path) -> Result<Option<Database>>,
) -> Result<Option<Arc<PooledDatabase>>> {
    let mut guard = DATABASES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    while let Some(previous) = guard.get(&key) {
        if let Some(existing) = previous.upgrade() {
            return Ok(Some(existing));
        }
        guard = DATABASE_CLOSED
            .wait(guard)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
    let Some(database) = open(&key)? else {
        return Ok(None);
    };
    let db = Arc::new(PooledDatabase {
        key: key.clone(),
        database: Some(database),
    });
    guard.insert(key, Arc::downgrade(&db));
    Ok(Some(db))
}
