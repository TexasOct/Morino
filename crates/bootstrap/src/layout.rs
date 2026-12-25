//! One-shot adoption of the clean per-user layout.
//!
//! Early builds kept every daemon artifact directly in `~/.morino`, mixed
//! client documents with caches, and stored credentials beside UI state. This
//! module moves an existing default layout into the lifecycle-based layout
//! derived by [`morino_paths::UserPaths`]. Explicit legacy overrides
//! (`MORINO_UI_DATA_DIR`, `MORINO_CLIENT_DATA_DIR`, `MORINO_SESSION_DIR` without
//! `MORINO_HOME`) keep their historical layout and are not migrated here.
//!
//! No file is overwritten. If both the legacy and target paths exist, the
//! upgrade stops with an actionable error instead of guessing which copy is
//! authoritative. A stale socket or a live legacy daemon/supervisor also stops
//! the upgrade before any state moves.

use std::{
    fs,
    io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use morino_paths::{
    UserPaths,
    private::{DeploymentLock, ensure_private_directory},
};

const LAYOUT_MARKER: &str = "layout.json";
const LAYOUT_VERSION: u32 = 1;
const MIGRATION_WAIT: Duration = Duration::from_secs(5);

/// Adopt the current layout for the current user, if a legacy default layout
/// is present. Safe to call from every process entry point.
pub fn ensure_current_layout() -> io::Result<bool> {
    let paths = UserPaths::discover();
    ensure_current_layout_for(&paths)
}

/// Adopt the current layout for `paths`. Returns `true` when files moved.
pub fn ensure_current_layout_for(paths: &UserPaths) -> io::Result<bool> {
    if paths.legacy_layout() {
        return Ok(false);
    }
    let root = paths.root();
    if !has_legacy_sources(root) {
        return Ok(false);
    }
    ensure_private_directory(root)?;
    let runtime_parent = root.join("runtime");
    ensure_private_directory(&runtime_parent)?;
    let lock = acquire_migration_lock(&runtime_parent.join("layout.lock"))?;
    // Another process may have completed the migration while we waited.
    if !has_legacy_sources(root) {
        drop(lock);
        return Ok(false);
    }

    // Never move the store out from under a running legacy daemon or
    // supervisor. Hold these locks through the rename so a concurrent legacy
    // start cannot race the migration.
    let legacy_locks = hold_legacy_process_locks(root)?;

    let result = (|| {
        reject_conflicts(paths)?;
        migrate_daemon(paths)?;
        migrate_client(paths)?;
        write_marker(root)?;
        Ok(true)
    })();
    drop(legacy_locks);
    match &result {
        Ok(_) => cleanup_legacy_locks(root),
        Err(_) => {}
    }
    drop(lock);
    result
}

fn has_legacy_sources(root: &Path) -> bool {
    let candidates = [
        "activation-v1.json",
        "generations",
        "surface",
        "sessions",
        "run",
        "manager",
        "remote-tls",
        "runtime-history-store",
        "runtime-history-cache",
        "client",
        "update-coordination",
        "morino-daemon.lock",
        "octarium-daemon.lock",
    ];
    candidates
        .iter()
        .any(|name| fs::symlink_metadata(root.join(name)).is_ok())
}

fn hold_legacy_process_locks(root: &Path) -> io::Result<Vec<DeploymentLock>> {
    let candidates = [
        root.join("morino-daemon.lock"),
        root.join("octarium-daemon.lock"),
        root.join("manager/local/supervisor.lock"),
    ];
    let mut held = Vec::new();
    for path in candidates {
        if fs::symlink_metadata(&path).is_err() {
            continue;
        }
        let lock = DeploymentLock::acquire(&path).map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "a legacy Morino process still owns {}; quit it before adopting the new layout",
                        path.display()
                    ),
                )
            } else {
                io::Error::new(
                    error.kind(),
                    format!("checking legacy process lock {}: {error}", path.display()),
                )
            }
        })?;
        held.push(lock);
    }
    Ok(held)
}

fn acquire_migration_lock(path: &Path) -> io::Result<DeploymentLock> {
    let deadline = Instant::now() + MIGRATION_WAIT;
    loop {
        match DeploymentLock::acquire(path) {
            Ok(lock) => return Ok(lock),
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(25));
            }
            Err(error) => return Err(error),
        }
    }
}

fn reject_conflicts(paths: &UserPaths) -> io::Result<()> {
    let pairs = migration_pairs(paths);
    for (source, target) in pairs {
        if exists(&source) && exists(&target) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "both legacy {} and current {} exist; refusing to merge layout state automatically",
                    source.display(),
                    target.display()
                ),
            ));
        }
    }
    Ok(())
}

fn migration_pairs(paths: &UserPaths) -> Vec<(PathBuf, PathBuf)> {
    let root = paths.root();
    vec![
        (
            root.join("activation-v1.json"),
            paths.data().join("activation-v1.json"),
        ),
        (root.join("generations"), paths.data().join("generations")),
        (root.join("surface"), paths.surface()),
        (root.join("sessions"), paths.sessions().to_path_buf()),
        (root.join("run"), paths.runtime()),
        (
            root.join("manager/local"),
            paths.supervisor_runtime(),
        ),
        (
            root.join("remote-tls"),
            paths.remote_tls(),
        ),
        (
            root.join("runtime-history-store"),
            paths.runtime_history_store(),
        ),
        (
            root.join("runtime-history-cache"),
            paths.runtime_history_cache(),
        ),
        (root.join("client"), paths.client().to_path_buf()),
        (
            root.join("update-coordination"),
            paths.update_coordination(),
        ),
    ]
}

fn migrate_daemon(paths: &UserPaths) -> io::Result<()> {
    let root = paths.root();
    for (source, target) in migration_pairs(paths) {
        move_path(&source, &target)?;
    }
    remove_empty_dir(&root.join("manager"))?;
    Ok(())
}

fn migrate_client(paths: &UserPaths) -> io::Result<()> {
    let client = paths.client();
    if !exists(&client) {
        return Ok(());
    }

    // Client documents keep their lifecycle grouping under `data/client`.
    move_path(&client.join("client-state-v4.json"), &client.join("preferences.json"))?;
    move_path(
        &client.join("daemon-profiles-v1.json"),
        &client.join("hosts/profiles.json"),
    )?;
    move_path(
        &client.join("daemon-profiles-v1.lock"),
        &client.join("hosts/profiles.lock"),
    )?;
    move_path(
        &client.join("tsx-shell-storage.json"),
        &client.join("shell/tsx-storage.json"),
    )?;

    // Both layout documents share `layout/` while keeping their own stem.
    move_path(
        &client.join("client-presentation/presentation.json"),
        &client.join("layout/presentation.json"),
    )?;
    move_path(
        &client.join("client-presentation/presentation.lock"),
        &client.join("layout/presentation.lock"),
    )?;
    move_path(
        &client.join("surface-frame/layout.json"),
        &client.join("layout/surface-frame.json"),
    )?;
    move_path(
        &client.join("surface-frame/layout.lock"),
        &client.join("layout/surface-frame.lock"),
    )?;

    move_path(
        &client.join("session-drafts-v1"),
        &client.join("drafts/sessions"),
    )?;
    move_path(
        &client.join("workspace-drafts"),
        &client.join("drafts/workspace"),
    )?;
    move_path(
        &client.join("session-bookmarks-v1"),
        &client.join("sessions/bookmarks"),
    )?;
    move_path(&client.join("chromium"), &client.join("browser/profile"))?;
    move_path(
        &client.join("syntax-resources"),
        &client.join("syntax"),
    )?;
    move_path(
        &client.join("notifications-v1.redb"),
        &client.join("notifications.redb"),
    )?;
    move_path(
        &client.join("generations"),
        &client.join("store/generations"),
    )?;

    // Update downloads are disposable caches; the selected channel stays with
    // client configuration.
    move_path(
        &client.join("updates/downloads"),
        &paths.updater_cache(),
    )?;
    move_path(
        &client.join("updates/channel-v1"),
        &client.join("updates/channel"),
    )?;
    if let Ok(entries) = fs::read_dir(client.join("updates")) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_text = name.to_string_lossy();
            if name_text.starts_with("ota-") {
                let target = paths
                    .root()
                    .join("cache")
                    .join("updater")
                    .join(&name);
                move_path(&entry.path(), &target)?;
            }
        }
    }

    for legacy_dir in [
        "client-presentation",
        "surface-frame",
        "session-drafts-v1",
        "workspace-drafts",
        "session-bookmarks-v1",
        "chromium",
        "syntax-resources",
        "generations",
        "updates",
    ] {
        remove_empty_dir(&client.join(legacy_dir))?;
    }
    Ok(())
}

fn move_path(source: &Path, target: &Path) -> io::Result<bool> {
    let metadata = match fs::symlink_metadata(source) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "refusing to migrate symlinked path {}",
                source.display()
            ),
        ));
    }
    if exists(target) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "both legacy {} and current {} exist; refusing to overwrite",
                source.display(),
                target.display()
            ),
        ));
    }
    if let Some(parent) = target.parent() {
        ensure_private_directory(parent)?;
    }
    fs::rename(source, target)?;
    if let Some(parent) = target.parent() {
        let _ = fs::File::open(parent).and_then(|directory| directory.sync_all());
    }
    Ok(true)
}

fn remove_empty_dir(path: &Path) -> io::Result<()> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::DirectoryNotEmpty
                    | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn write_marker(root: &Path) -> io::Result<()> {
    let target = root.join(LAYOUT_MARKER);
    if exists(&target) {
        return Ok(());
    }
    let temp = root.join(format!(
        ".{LAYOUT_MARKER}.{}.tmp",
        std::process::id()
    ));
    let body = format!("{{\"version\":{LAYOUT_VERSION}}}\n");
    fs::write(&temp, body)?;
    match fs::rename(&temp, &target) {
        Ok(()) => {
            let _ = fs::File::open(root).and_then(|directory| directory.sync_all());
            Ok(())
        }
        Err(error) => {
            let _ = fs::remove_file(&temp);
            Err(error)
        }
    }
}

fn cleanup_legacy_locks(root: &Path) {
    for name in ["morino-daemon.lock", "octarium-daemon.lock"] {
        let path = root.join(name);
        let _ = fs::remove_file(path);
    }
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}
