//! Codex's default title is independent of its explicit name/index. Keep this
//! private schema lookup out of Backend/UI and fail closed on unknown storage.
use std::{
    os::unix::ffi::OsStrExt as _,
    path::Path,
    time::{Duration, Instant},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension as _, limits::Limit};

use crate::names::{CurrentName, clean};

mod read_only;

pub(super) fn source(
    index: Option<&std::ffi::OsStr>,
    database: Option<&std::ffi::OsStr>,
) -> Option<crate::names::Source> {
    fn absolute(value: Option<&std::ffi::OsStr>) -> Option<std::path::PathBuf> {
        let path = std::path::PathBuf::from(value?);
        path.is_absolute().then_some(path)
    }
    let index = absolute(index);
    let metadata = absolute(database);
    (index.is_some() || metadata.is_some()).then_some(crate::names::Source { index, metadata })
}

pub(super) fn read(database: &Path, session: &str) -> Option<CurrentName> {
    // The Unix VFS can fchown a WAL/SHM as root, even for read-only opens.
    // Ordinary desktop use is unprivileged; decline privileged observation.
    if unsafe { libc::geteuid() } == 0 {
        return None;
    }
    if !database.is_absolute() {
        return None;
    }
    read_database(database, session).ok().flatten()
}

fn read_database(path: &Path, session: &str) -> rusqlite::Result<Option<CurrentName>> {
    // Resolve directory aliases (including macOS /var -> /private/var), but
    // never resolve the database itself: NOFOLLOW must reject a symlink file.
    let parent = path
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .ok_or(rusqlite::Error::InvalidQuery)?;
    let path = parent.join(path.file_name().ok_or(rusqlite::Error::InvalidQuery)?);
    // Reject special files before the native VFS opens them. Never follow a
    // database or sidecar symlink; directory aliases above are intentional.
    for candidate in [
        path.clone(),
        path.with_file_name(format!(
            "{}-wal",
            path.file_name().unwrap().to_string_lossy()
        )),
        path.with_file_name(format!(
            "{}-shm",
            path.file_name().unwrap().to_string_lossy()
        )),
    ] {
        if let Ok(metadata) = candidate.symlink_metadata()
            && !metadata.is_file()
        {
            return Ok(None);
        }
    }
    // Percent-encode arbitrary Unix paths, so ?/#/% never become URI options.
    let mut uri = String::from("file:");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.') {
            uri.push(byte as char);
        } else {
            use std::fmt::Write as _;
            write!(uri, "%{byte:02X}").unwrap();
        }
    }
    uri.push_str("?mode=ro&readonly_shm=1");
    let vfs = read_only::name().ok_or(rusqlite::Error::InvalidQuery)?;
    let mut connection = Connection::open_with_flags_and_vfs(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        vfs.to_str().unwrap(),
    )?;
    connection.busy_timeout(Duration::ZERO)?;
    let deadline = Instant::now() + Duration::from_millis(10);
    let mut instructions = 0;
    connection.progress_handler(
        100,
        Some(move || {
            instructions += 100;
            instructions >= 20_000 || Instant::now() >= deadline
        }),
    )?;
    connection.set_limit(Limit::SQLITE_LIMIT_LENGTH, 64 * 1024)?;
    connection.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, 4096)?;
    connection.execute_batch(
        "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;",
    )?;
    // Do not evaluate a replacement view or perform a full-table scan. The
    // selected ID must be the native primary key and title/name plain TEXT.
    let table: Option<String> = connection
        .query_row(
            "SELECT type FROM sqlite_schema WHERE name='threads'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if table.as_deref() != Some("table") {
        return Ok(None);
    }
    let columns = connection
        .prepare("PRAGMA table_info(threads)")?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !columns
        .iter()
        .any(|(name, ty, key)| name == "id" && ty.eq_ignore_ascii_case("TEXT") && *key == 1)
        || !columns
            .iter()
            .any(|(name, ty, _)| name == "title" && ty.eq_ignore_ascii_case("TEXT"))
    {
        return Ok(None);
    }
    let has_name = columns
        .iter()
        .any(|(name, ty, _)| name == "name" && ty.eq_ignore_ascii_case("TEXT"));
    let sql = if has_name {
        "SELECT title, name FROM threads WHERE id=?1 LIMIT 1"
    } else {
        "SELECT title, NULL FROM threads WHERE id=?1 LIMIT 1"
    };
    let metadata = connection
        .query_row(sql, [session], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
            ))
        })
        .optional()?;
    Ok(metadata.map(|(title, name)| CurrentName {
        explicit: has_name.then(|| name.as_deref().and_then(clean)),
        automatic: title.as_deref().and_then(clean),
        use_index_automatic: false,
    }))
}

#[cfg(test)]
mod tests;
