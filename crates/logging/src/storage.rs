//! Paired segments, per-run leases and conservative owned-file cleanup.
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant, SystemTime},
};

use octarium_paths::UserPaths;

use crate::{delivery::Delivery, options::Retention, record::BoundedBuffer, runtime::Shared};

const MANIFEST_RESERVE: u64 = 16 * 1024;
const OWNER_MARKER: &[u8] = b"octarium-logging-v1\n";

pub(crate) fn default_root() -> Option<PathBuf> {
    let path = UserPaths::discover().logs();
    path.is_absolute().then_some(path)
}

fn private_directory(path: &Path) -> io::Result<()> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    } else {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(path)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let metadata = fs::metadata(path)?;
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn open_private(path: &Path, create_new: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    if create_new {
        options.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    Ok(file)
}

pub(crate) struct Storage {
    root: PathBuf,
    pub(crate) directory: PathBuf,
    _lease: File,
    retention: Retention,
    segment: u64,
    text: Option<File>,
    json: Option<File>,
    segment_size: u64,
    text_enabled: bool,
    json_enabled: bool,
    text_error: Option<io::Error>,
    json_error: Option<io::Error>,
    retained: VecDeque<(u64, u64, u8)>,
    created: u8,
    retained_size: u64,
    pub(crate) rotated: u64,
    pub(crate) cleanup_failures: u64,
}

impl Storage {
    pub(crate) fn open(root: &Path, run_id: &str, retention: Retention) -> io::Result<Self> {
        private_directory(root)?;
        let root = fs::canonicalize(root)?;
        let directory = root.join(run_id);
        private_directory(&directory)?;
        let lease = open_private(&directory.join("active.lock"), true)?;
        lease
            .try_lock()
            .map_err(|_| io::Error::from(io::ErrorKind::WouldBlock))?;
        // A fixed ownership marker lets cleanup distinguish our directories.
        let mut marker = open_private(&directory.join("owner"), true)?;
        marker.write_all(OWNER_MARKER)?;
        let mut storage = Self {
            root,
            directory,
            _lease: lease,
            retention,
            segment: 0,
            text: None,
            json: None,
            segment_size: 0,
            text_enabled: true,
            json_enabled: true,
            text_error: None,
            json_error: None,
            retained: VecDeque::new(),
            created: 0,
            retained_size: 0,
            rotated: 0,
            cleanup_failures: 0,
        };
        storage.rotate()?;
        if storage.cleanup().is_err() {
            storage.cleanup_failures += 1;
        }
        Ok(storage)
    }

    fn segment_path(&self, segment: u64, extension: &str) -> PathBuf {
        self.directory
            .join(format!("segment-{segment:08}.{extension}"))
    }

    fn rotate(&mut self) -> io::Result<()> {
        if self.segment > 0 {
            self.text.take();
            self.json.take();
            self.retained
                .push_back((self.segment, self.segment_size, self.created));
            self.retained_size += self.segment_size;
            self.rotated += 1;
        }
        while self.retained_size + self.retention.segment_bytes + MANIFEST_RESERVE
            > self.retention.run_bytes
        {
            let Some((sequence, bytes, created)) = self.retained.pop_front() else {
                return Err(io::ErrorKind::StorageFull.into());
            };
            for (ix, extension) in ["log", "jsonl"].into_iter().enumerate() {
                // A failed create may have encountered unrelated data at this
                // path. Never delete it or let it poison the healthy rendering.
                if created & (1 << ix) == 0 {
                    continue;
                }
                match fs::remove_file(self.segment_path(sequence, extension)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            self.retained_size = self.retained_size.saturating_sub(bytes);
        }
        let text_enabled = self.segment == 0 || self.text_enabled;
        let json_enabled = self.segment == 0 || self.json_enabled;
        self.segment = self
            .segment
            .checked_add(1)
            .filter(|segment| *segment <= 99_999_999)
            .ok_or(io::ErrorKind::FileTooLarge)?;
        self.segment_size = 0;
        self.created = 0;
        if text_enabled {
            match open_private(&self.segment_path(self.segment, "log"), true) {
                Ok(file) => {
                    self.text = Some(file);
                    self.created |= 1;
                }
                Err(error) => {
                    self.text_enabled = false;
                    self.text_error = Some(error);
                }
            }
        }
        if json_enabled {
            match open_private(&self.segment_path(self.segment, "jsonl"), true) {
                Ok(file) => {
                    self.json = Some(file);
                    self.created |= 2;
                }
                Err(error) => {
                    self.json_enabled = false;
                    self.json_error = Some(error);
                }
            }
        }
        if let Some(text) = &mut self.text {
            let header = format!(
                "# Morino log schema=1 run={} segment={} timestamps=UTC\n",
                self.directory
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                self.segment
            );
            if let Err(error) = text.write_all(header.as_bytes()) {
                self.text_error = Some(error);
                self.disable_text();
            }
            self.segment_size += header.len() as u64;
        }
        Ok(())
    }

    pub(crate) fn apply_errors(&mut self, delivery: &Delivery) {
        if let Some(error) = self.text_error.take() {
            delivery.states[0].fail(&error);
        }
        if let Some(error) = self.json_error.take() {
            delivery.states[1].fail(&error);
        }
    }

    pub(crate) fn prepare(&mut self, bytes: u64) -> io::Result<()> {
        if self.segment_size + bytes > self.retention.segment_bytes {
            self.rotate()?;
        }
        self.segment_size += bytes;
        Ok(())
    }

    pub(crate) fn write_text(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.text
            .as_mut()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .write_all(bytes)
    }
    pub(crate) fn write_json(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.json
            .as_mut()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .write_all(bytes)
    }
    pub(crate) fn disable_text(&mut self) {
        self.text_enabled = false;
        self.text.take();
    }
    pub(crate) fn disable_json(&mut self) {
        self.json_enabled = false;
        self.json.take();
    }

    #[cfg(test)]
    pub(crate) fn flush(&mut self) -> io::Result<()> {
        if let Some(text) = &mut self.text {
            text.flush()?;
        }
        if let Some(json) = &mut self.json {
            json.flush()?;
        }
        Ok(())
    }

    pub(crate) fn manifest(&self, shared: &Shared, finalized: bool) -> io::Result<()> {
        let mut bytes = BoundedBuffer::with_limit(MANIFEST_RESERVE as usize / 2);
        let snapshot =
            shared.manifest(finalized, self.segment, self.rotated, self.cleanup_failures);
        serde_json::to_writer_pretty(&mut bytes, &snapshot).map_err(io::Error::other)?;
        let bytes = bytes.into_inner();
        let temporary = self.directory.join("run.json.tmp");
        if temporary.exists() {
            fs::remove_file(&temporary)?;
        }
        let mut file = open_private(&temporary, true)?;
        file.write_all(&bytes)?;
        file.flush()?;
        drop(file);
        let destination = self.directory.join("run.json");
        #[cfg(windows)]
        if destination.exists() {
            fs::remove_file(&destination)?;
        }
        fs::rename(temporary, destination)
    }

    pub(crate) fn cleanup(&mut self) -> io::Result<()> {
        let lock_path = self.root.join("cleanup.lock");
        let lock = match open_private(&lock_path, true) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                open_private(&lock_path, false)?
            }
            Err(error) => return Err(error),
        };
        if lock.try_lock().is_err() {
            return Ok(());
        }
        let mut runs = Vec::new();
        let mut total = 0u64;
        const MAX_CLEANUP_CANDIDATES: usize = 4096;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !valid_run_name(name) || entry.path() == self.directory {
                continue;
            }
            let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                continue;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x400 != 0 {
                    continue;
                }
            }
            let path = entry.path();
            let marker_path = path.join("owner");
            let Ok(marker) = open_private(&marker_path, false) else {
                continue;
            };
            if marker.metadata()?.len() != OWNER_MARKER.len() as u64 {
                continue;
            }
            use std::io::Read;
            let mut marker_bytes = [0u8; OWNER_MARKER.len()];
            let mut marker = marker;
            if marker.read_exact(&mut marker_bytes).is_err() || marker_bytes != OWNER_MARKER {
                continue;
            }
            let Some((bytes, modified)) = owned_run_size(&path).unwrap_or(None) else {
                continue;
            };
            total = total.saturating_add(bytes);
            if runs.len() == MAX_CLEANUP_CANDIDATES {
                self.cleanup_failures += 1;
                break;
            }
            runs.push((path, bytes, modified));
        }
        total = total.saturating_add(self.retained_size + self.segment_size + MANIFEST_RESERVE);
        runs.sort_by_key(|(_, _, modified)| *modified);
        for (path, bytes, modified) in runs {
            let age = SystemTime::now()
                .duration_since(modified)
                .unwrap_or_default();
            if age <= self.retention.max_age && total <= self.retention.root_bytes {
                continue;
            }
            let lease = match open_private(&path.join("active.lock"), false) {
                Ok(file) => file,
                Err(_) => {
                    self.cleanup_failures += 1;
                    continue;
                }
            };
            if lease.try_lock().is_err() {
                continue;
            }
            // Recheck every child before deletion; never recurse into unknown data.
            if owned_run_size(&path).unwrap_or(None).is_none() {
                continue;
            }
            let result = (|| {
                for entry in fs::read_dir(&path)? {
                    fs::remove_file(entry?.path())?;
                }
                fs::remove_dir(&path)
            })();
            if result.is_ok() {
                total = total.saturating_sub(bytes);
            } else {
                self.cleanup_failures += 1;
            }
        }
        Ok(())
    }
}

fn valid_run_name(name: &str) -> bool {
    let parts: Vec<_> = name.split('-').collect();
    parts.len() == 4
        && parts[0] == "run"
        && parts[1].bytes().all(|b| b.is_ascii_digit())
        && parts[2].bytes().all(|b| b.is_ascii_digit())
        && parts[3].len() == 32
        && parts[3].bytes().all(|b| b.is_ascii_hexdigit())
}

fn owned_run_size(path: &Path) -> io::Result<Option<(u64, SystemTime)>> {
    let mut bytes = 0u64;
    let mut modified = SystemTime::UNIX_EPOCH;
    for (ix, entry) in fs::read_dir(path)?.enumerate() {
        if ix >= 4096 {
            return Ok(None);
        }
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Ok(None);
        };
        let recognized = matches!(name, "active.lock" | "owner" | "run.json" | "run.json.tmp")
            || name.strip_prefix("segment-").is_some_and(|rest| {
                rest.split_once('.').is_some_and(|(sequence, ext)| {
                    sequence.len() == 8
                        && sequence.bytes().all(|b| b.is_ascii_digit())
                        && matches!(ext, "log" | "jsonl")
                })
            });
        if !recognized || !metadata.is_file() || metadata.file_type().is_symlink() {
            return Ok(None);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Ok(None);
            }
        }
        bytes = bytes.saturating_add(metadata.len());
        modified = modified.max(metadata.modified()?);
    }
    Ok(Some((bytes, modified)))
}

pub(crate) fn file_worker(delivery: Arc<Delivery>, mut storage: Storage, shared: Arc<Shared>) {
    let text = delivery.states[0].clone();
    let json = delivery.states[1].clone();
    storage.apply_errors(&delivery);
    let mut flushed = Instant::now();
    let mut cleaned = Instant::now();
    let mut housekept = Instant::now();
    loop {
        if let Some(record) = delivery.receive(Duration::from_millis(100)) {
            if let Err(error) = storage.prepare((record.text.len() + record.json.len()) as u64) {
                if !text.failed.load(Ordering::Acquire) {
                    text.fail(&error);
                }
                if !json.failed.load(Ordering::Acquire) {
                    json.fail(&error);
                }
                delivery.abandon();
                break;
            }
            storage.apply_errors(&delivery);
            if !text.failed.load(Ordering::Acquire) {
                text.start();
                match storage.write_text(&record.text) {
                    Ok(()) => text.complete(record.sequence),
                    Err(error) => {
                        text.fail(&error);
                        storage.disable_text();
                    }
                }
            }
            if !json.failed.load(Ordering::Acquire) {
                json.start();
                match storage.write_json(&record.json) {
                    Ok(()) => json.complete(record.sequence),
                    Err(error) => {
                        json.fail(&error);
                        storage.disable_json();
                    }
                }
            }
            if text.failed.load(Ordering::Acquire) && json.failed.load(Ordering::Acquire) {
                delivery.abandon();
                break;
            }
        }
        // Periodic control work shares this worker's 100 ms idle tick instead
        // of a dedicated thread with its own timer. Throttled so a busy stream
        // does not take the health lock per record.
        if housekept.elapsed() >= Duration::from_millis(100) {
            shared.expire_diagnostic();
            shared.report_advisories(false);
            shared.report_drops();
            housekept = Instant::now();
        }
        if flushed.elapsed() >= Duration::from_secs(1) || delivery.is_drained() {
            // File writes are unbuffered; flush each live rendering separately.
            if !text.failed.load(Ordering::Acquire) {
                text.start();
                if let Some(file) = storage.text.as_mut()
                    && let Err(error) = file.flush()
                {
                    text.fail(&error);
                    storage.disable_text();
                }
                text.finish_io();
            }
            if !json.failed.load(Ordering::Acquire) {
                json.start();
                if let Some(file) = storage.json.as_mut()
                    && let Err(error) = file.flush()
                {
                    json.fail(&error);
                    storage.disable_json();
                }
                json.finish_io();
            }
            if storage.manifest(&shared, false).is_err() {
                shared.manifest_failed.store(true, Ordering::Release);
            }
            flushed = Instant::now();
        }
        if cleaned.elapsed() >= Duration::from_secs(60) {
            if storage.cleanup().is_err() {
                storage.cleanup_failures += 1;
            }
            cleaned = Instant::now();
        }
        if delivery.is_drained() {
            break;
        }
    }
    delivery.mark_closed();
    // Wait only on the file worker, never on a producer or UI thread. Persist
    // the stderr outcome before publishing file completion when a guard supplied
    // a deadline. A blocked file syscall remains subject to guard-side timeout.
    let deadline = *shared
        .shutdown_deadline
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(deadline) = deadline {
        while !shared.stderr.done.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        if !shared.stderr.done.load(Ordering::Acquire) {
            shared.shutdown_timed_out.store(true, Ordering::Release);
        }
    }
    if storage.manifest(&shared, true).is_err() {
        shared.manifest_failed.store(true, Ordering::Release);
    }
    drop(storage); // Release the active-run lease before reporting completion.
    delivery.finish();
}

#[cfg(test)]
mod tests {
    use std::{fs, time::Duration};

    use super::Storage;
    use crate::options::Retention;

    #[test]
    fn paired_rotation_bounds_total_content_and_preserves_unknown_data() {
        let root = tempfile::tempdir().unwrap();
        let retention =
            Retention::new(64 * 1024, 16 * 1024, 128 * 1024, Duration::from_secs(86400)).unwrap();
        let mut storage = Storage::open(
            root.path(),
            "run-100-1-00000000000000000000000000000001",
            retention,
        )
        .unwrap();
        for _ in 0..30 {
            storage.prepare(8000).unwrap();
            storage.write_text(&vec![b'a'; 4000]).unwrap();
            storage.write_json(&vec![b'b'; 4000]).unwrap();
        }
        storage.flush().unwrap();
        assert!(storage.rotated > 0);
        let mut total = 0;
        for entry in fs::read_dir(&storage.directory).unwrap() {
            let entry = entry.unwrap();
            total += entry.metadata().unwrap().len();
            if entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "log")
            {
                assert!(entry.path().with_extension("jsonl").exists());
            }
        }
        assert!(total < 64 * 1024);
        let unknown = root.path().join("do-not-delete");
        fs::create_dir(&unknown).unwrap();
        fs::write(unknown.join("notes"), "keep").unwrap();
        storage.cleanup().unwrap();
        assert!(unknown.join("notes").exists());
    }

    #[test]
    fn rotation_creation_failure_disables_only_that_rendering() {
        let root = tempfile::tempdir().unwrap();
        let retention =
            Retention::new(64 * 1024, 16 * 1024, 128 * 1024, Duration::from_secs(86400)).unwrap();
        let mut storage = Storage::open(
            root.path(),
            "run-100-1-00000000000000000000000000000001",
            retention,
        )
        .unwrap();
        fs::create_dir(storage.directory.join("segment-00000002.log")).unwrap();
        storage.prepare(16 * 1024).unwrap();
        assert!(storage.write_text(b"text").is_err());
        storage.write_json(b"{}\n").unwrap();
        assert_eq!(
            fs::read_to_string(storage.directory.join("segment-00000002.jsonl")).unwrap(),
            "{}\n"
        );
        for _ in 0..12 {
            storage.prepare(8000).unwrap();
            storage.write_json(&vec![b'x'; 8000]).unwrap();
        }
        assert!(storage.directory.join("segment-00000002.log").is_dir());
        assert!(storage.rotated > 3);
    }

    #[test]
    fn cleanup_skips_other_live_leases_and_deletes_only_inactive_owned_runs() {
        let root = tempfile::tempdir().unwrap();
        let retention = Retention::new(64 * 1024, 16 * 1024, 128 * 1024, Duration::ZERO).unwrap();
        let first = Storage::open(
            root.path(),
            "run-100-1-00000000000000000000000000000001",
            retention.clone(),
        )
        .unwrap();
        let first_directory = first.directory.clone();
        let mut second = Storage::open(
            root.path(),
            "run-101-1-00000000000000000000000000000002",
            retention,
        )
        .unwrap();
        second.cleanup().unwrap();
        assert!(first_directory.exists());
        drop(first);
        second.cleanup().unwrap();
        assert!(!first_directory.exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_runs_are_never_followed() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "keep").unwrap();
        symlink(
            outside.path(),
            root.path()
                .join("run-100-1-00000000000000000000000000000001"),
        )
        .unwrap();
        let retention = Retention::new(64 * 1024, 16 * 1024, 128 * 1024, Duration::ZERO).unwrap();
        let mut storage = Storage::open(
            root.path(),
            "run-101-1-00000000000000000000000000000002",
            retention,
        )
        .unwrap();
        storage.cleanup().unwrap();
        assert!(outside.path().join("secret").exists());
    }
}
