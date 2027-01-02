#![allow(clippy::type_complexity)]
//! App self-update service powered by `nsh-updater`.
#[cfg(not(target_os = "macos"))]
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use semver::Version;
use tokio::sync::watch;
use url::Url;

#[cfg(target_os = "macos")]
pub(crate) mod startup;
#[cfg(target_os = "macos")]
mod store;
#[cfg(all(test, target_os = "macos"))]
mod tests;
#[cfg(target_os = "macos")]
mod transport;

#[cfg(target_os = "macos")]
const AUTO_INTERVAL: Duration = Duration::from_secs(6 * 3600);
#[cfg(target_os = "macos")]
const REMINDER_INTERVAL: Duration = Duration::from_secs(24 * 3600);
#[cfg(target_os = "macos")]
const GITHUB_REPO: &str = "TexasOct/Morino";
#[cfg(target_os = "macos")]
const NIGHTLY_MANIFEST_URL: &str =
    "https://github.com/TexasOct/Morino/releases/download/nightly/latest.json";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ReleaseId([u8; 32]);

#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub id: ReleaseId,
    pub version: Version,
    action: Option<Url>,
    #[cfg(target_os = "macos")]
    available: nsh_updater::Available,
}

impl Candidate {
    pub(crate) fn can_open_page(&self) -> bool {
        self.action.is_some()
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CheckError {
    Offline,
    Unavailable,
    Invalid,
    Signature,
    Storage,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Debug)]
pub(crate) enum Status {
    Disabled,
    Idle,
    Checking,
    UpToDate,
    Available(Candidate),
    Downloading(Candidate, DownloadProgress),
    Ready(Candidate),
    #[allow(dead_code)]
    Opening(Candidate),
    DownloadFailed(Candidate),
    Error(CheckError),
}

#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub status: Status,
    pub automatic: bool,
    pub last_success: Option<DateTime<Utc>>,
    pub nightly_channel: Option<bool>,
}

#[cfg(target_os = "macos")]
type TransportFetch = dyn Fn(&str, usize) -> Result<Vec<u8>, CheckError> + Send + Sync;
#[cfg(target_os = "macos")]
type ProgressSink<'a> = &'a (dyn Fn(DownloadProgress) + Sync);
#[cfg(target_os = "macos")]
type ArchiveDownload = dyn Fn(
        &str,
        &Path,
        &str,
        Option<u64>,
        &AtomicBool,
        ProgressSink<'_>,
    ) -> Result<(), transport::DownloadError>
    + Send
    + Sync;
#[cfg(target_os = "macos")]
type PatchFetch = dyn Fn(&str, &str, u64, &AtomicBool, ProgressSink<'_>) -> Result<Vec<u8>, transport::DownloadError>
    + Send
    + Sync;

#[cfg(target_os = "macos")]
struct RuntimeConfig {
    base: nsh_updater::Config,
    raw_bytes: Vec<u8>,
    extra_keys: Vec<String>,
    platform: String,
    downloads_dir: PathBuf,
    channel_file: Option<PathBuf>,
    fetch: Box<TransportFetch>,
    download_file: Box<ArchiveDownload>,
    fetch_patch: Box<PatchFetch>,
    installation:
        Box<dyn Fn(&str, &[u8]) -> Option<nsh_updater::install::Installation> + Send + Sync>,
    now: Box<dyn Fn() -> DateTime<Utc> + Send + Sync>,
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct Admission {
    last_attempt: Option<Instant>,
    reminder: Option<(ReleaseId, Instant)>,
    cancel: Option<Arc<AtomicBool>>,
    downloaded: Option<(ReleaseId, PathBuf)>,
    auto_install: Option<ReleaseId>,
}

struct Inner {
    #[cfg(target_os = "macos")]
    runtime: Option<RuntimeConfig>,
    snapshot: watch::Sender<Snapshot>,
    #[cfg(target_os = "macos")]
    admission: Mutex<Admission>,
}

#[derive(Clone)]
pub(crate) struct Updates(Arc<Inner>);

impl Updates {
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn for_app() -> Self {
        let (snapshot, _) = watch::channel(Snapshot {
            status: Status::Disabled,
            automatic: false,
            last_success: None,
            nightly_channel: None,
        });
        Self(Arc::new(Inner { snapshot }))
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn for_app() -> Self {
        let runtime = build_runtime_config();
        if let Some(config) = &runtime
            && let Some(install) = (config.installation)(&config.base.id, &config.raw_bytes)
        {
            install.remove_leftovers();
        }
        Self::from_runtime(runtime)
    }

    #[cfg(target_os = "macos")]
    fn from_runtime(runtime: Option<RuntimeConfig>) -> Self {
        let enabled = runtime.is_some();
        let nightly_channel = runtime.as_ref().and_then(|cfg| {
            let has_nightly = cfg.base.channels.contains_key("nightly");
            if !has_nightly {
                return None;
            }
            let selected = cfg
                .channel_file
                .as_ref()
                .and_then(|path| fs::read(path).ok())
                .and_then(|bytes| match bytes.as_slice() {
                    b"stable\n" => Some(false),
                    b"nightly\n" => Some(true),
                    _ => None,
                })
                .unwrap_or_else(|| is_nightly_version(&cfg.base.version));
            Some(selected)
        });
        let (snapshot, _) = watch::channel(Snapshot {
            status: if enabled {
                Status::Idle
            } else {
                Status::Disabled
            },
            automatic: enabled,
            last_success: None,
            nightly_channel,
        });
        Self(Arc::new(Inner {
            runtime,
            snapshot,
            admission: Mutex::default(),
        }))
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        self.0.snapshot.borrow().clone()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Snapshot> {
        self.0.snapshot.subscribe()
    }

    pub(crate) fn set_nightly_channel(&self, nightly: bool) -> bool {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = nightly;
            false
        }
        #[cfg(target_os = "macos")]
        {
            let Some(runtime) = &self.0.runtime else {
                return false;
            };
            let Some(file) = &runtime.channel_file else {
                return false;
            };
            {
                let mut admission = self.0.admission.lock().unwrap();
                let snapshot = self.0.snapshot.borrow();
                if snapshot.nightly_channel == Some(nightly)
                    || matches!(
                        snapshot.status,
                        Status::Checking | Status::Downloading(..) | Status::Opening(_)
                    )
                {
                    return false;
                }
                drop(snapshot);
                if store::save_channel(file, nightly).is_err() {
                    self.0
                        .snapshot
                        .send_modify(|s| s.status = Status::Error(CheckError::Storage));
                    return false;
                }
                *admission = Admission::default();
                self.0.snapshot.send_modify(|s| {
                    s.nightly_channel = Some(nightly);
                    s.last_success = None;
                    s.status = Status::Idle;
                });
            }
            self.check_if_due();
            true
        }
    }

    pub(crate) fn set_automatic(&self, enabled: bool) {
        #[cfg(target_os = "macos")]
        if self.0.runtime.is_some() {
            self.0.snapshot.send_if_modified(|snapshot| {
                let changed = snapshot.automatic != enabled;
                snapshot.automatic = enabled;
                changed
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = enabled;
    }

    pub(crate) fn check_now(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.check(true);
        #[cfg(not(target_os = "macos"))]
        false
    }

    pub(crate) fn check_if_due(&self) {
        #[cfg(target_os = "macos")]
        {
            self.check(false);
        }
    }

    pub(crate) fn can_download(&self, candidate: &Candidate) -> bool {
        #[cfg(target_os = "macos")]
        {
            let Some(runtime) = &self.0.runtime else {
                return false;
            };
            candidate.available.sha256.is_some()
                && (runtime.installation)(&runtime.base.id, &runtime.raw_bytes)
                    .is_some_and(|install| install.can_install())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = candidate;
            false
        }
    }

    pub(crate) fn can_install(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.0.runtime.as_ref().is_some_and(|runtime| {
                (runtime.installation)(&runtime.base.id, &runtime.raw_bytes)
                    .is_some_and(|install| install.can_install())
            })
        }
        #[cfg(not(target_os = "macos"))]
        false
    }

    pub(crate) fn request_update_and_restart(&self, id: ReleaseId) -> bool {
        self.start_download(id, true)
    }

    fn start_download(&self, id: ReleaseId, auto_install: bool) -> bool {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (id, auto_install);
            false
        }
        #[cfg(target_os = "macos")]
        {
            let Some(runtime) = &self.0.runtime else {
                return false;
            };
            let mut admission = self.0.admission.lock().unwrap();
            let candidate = match &self.0.snapshot.borrow().status {
                Status::Available(c) | Status::DownloadFailed(c) if c.id == id => c.clone(),
                _ => return false,
            };
            if candidate.available.sha256.is_none()
                || (runtime.installation)(&runtime.base.id, &runtime.raw_bytes)
                    .is_none_or(|install| !install.can_install())
            {
                return false;
            }
            let cancel = Arc::new(AtomicBool::new(false));
            admission.cancel = Some(cancel.clone());
            admission.downloaded = None;
            admission.auto_install = auto_install.then_some(id);
            let downloads_dir = runtime.downloads_dir.clone();
            let initial_progress = DownloadProgress {
                downloaded: 0,
                total: candidate.available.size.filter(|&n| n > 0),
            };
            self.0.snapshot.send_modify(|s| {
                s.status = Status::Downloading(candidate.clone(), initial_progress)
            });
            drop(admission);

            let service = self.clone();
            crate::async_runtime::spawn(async move {
                let worker = service.clone();
                let target = candidate.clone();
                let flag = cancel.clone();
                let outcome = crate::async_runtime::spawn_blocking(move || {
                    worker.perform_download(&target, &downloads_dir, &flag)
                })
                .await;
                service.finish_download(candidate, cancel, outcome);
            });
            true
        }
    }

    pub(crate) fn take_auto_install(&self, id: ReleaseId) -> bool {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = id;
            false
        }
        #[cfg(target_os = "macos")]
        {
            let mut admission = self.0.admission.lock().unwrap();
            if admission.auto_install == Some(id) {
                admission.auto_install = None;
                true
            } else {
                false
            }
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn mark_opening(&self, id: ReleaseId) -> bool {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = id;
            false
        }
        #[cfg(target_os = "macos")]
        {
            let mut transitioned = false;
            self.0.snapshot.send_if_modified(|s| {
                if let Status::Ready(c) = &s.status
                    && c.id == id
                {
                    s.status = Status::Opening(c.clone());
                    transitioned = true;
                    true
                } else {
                    false
                }
            });
            transitioned
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn restore_ready_or_failed(&self, id: ReleaseId, failed: bool) {
        #[cfg(not(target_os = "macos"))]
        let _ = (id, failed);
        #[cfg(target_os = "macos")]
        {
            self.0.snapshot.send_if_modified(|s| {
                if let Status::Opening(c) = &s.status
                    && c.id == id
                {
                    s.status = if failed {
                        Status::DownloadFailed(c.clone())
                    } else {
                        Status::Ready(c.clone())
                    };
                    true
                } else {
                    false
                }
            });
        }
    }

    pub(crate) fn cancel_download(&self, id: ReleaseId) {
        #[cfg(not(target_os = "macos"))]
        let _ = id;
        #[cfg(target_os = "macos")]
        {
            let mut admission = self.0.admission.lock().unwrap();
            if admission.auto_install == Some(id) {
                admission.auto_install = None;
            }
            if matches!(&self.0.snapshot.borrow().status, Status::Downloading(c, _) if c.id == id) {
                if let Some(flag) = admission.cancel.take() {
                    flag.store(true, Ordering::Release);
                }
                self.0.snapshot.send_modify(|s| {
                    if let Status::Downloading(c, _) = &s.status
                        && c.id == id
                    {
                        s.status = Status::Available(c.clone());
                    }
                });
            }
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn stage_for_install(
        &self,
        id: ReleaseId,
    ) -> Result<nsh_updater::install::Staged, String> {
        let Some(runtime) = &self.0.runtime else {
            return Err("updater is disabled".into());
        };
        let path = {
            let admission = self.0.admission.lock().unwrap();
            let valid = matches!(
                &self.0.snapshot.borrow().status,
                Status::Ready(c) | Status::Opening(c) if c.id == id
            );
            if !valid {
                return Err("update package is not ready".into());
            }
            match &admission.downloaded {
                Some((ready_id, path)) if *ready_id == id => path.clone(),
                _ => return Err("staged update archive is missing".into()),
            }
        };
        let Some(installation) = (runtime.installation)(&runtime.base.id, &runtime.raw_bytes)
        else {
            return Err("current application bundle is not managed for updates".into());
        };
        installation.stage(&path).map_err(|err| err.to_string())
    }

    pub(crate) fn perform_primary_action(&self, id: ReleaseId, open: impl FnOnce(Url)) -> bool {
        let url = match &self.0.snapshot.borrow().status {
            Status::Available(c) | Status::Ready(c) | Status::DownloadFailed(c) if c.id == id => {
                c.action.clone()
            }
            _ => None,
        };
        if let Some(url) = url {
            open(url);
            true
        } else {
            false
        }
    }

    pub(crate) fn remind_later(&self, id: ReleaseId) {
        #[cfg(not(target_os = "macos"))]
        let _ = id;
        #[cfg(target_os = "macos")]
        {
            let mut admission = self.0.admission.lock().unwrap();
            self.0.snapshot.send_if_modified(|s| {
                if !matches!(
                    &s.status,
                    Status::Available(c) | Status::Ready(c) | Status::DownloadFailed(c)
                        if c.id == id
                ) {
                    return false;
                }
                admission.reminder = Some((id, Instant::now()));
                admission.downloaded = None;
                admission.auto_install = None;
                s.status = Status::Idle;
                true
            });
        }
    }
}

#[cfg(target_os = "macos")]
impl Updates {
    fn check(&self, manual: bool) -> bool {
        let mut admission = self.0.admission.lock().unwrap();
        let Some(_runtime) = &self.0.runtime else {
            return false;
        };
        let snapshot = self.0.snapshot.borrow();
        if matches!(
            snapshot.status,
            Status::Checking | Status::Downloading(..) | Status::Opening(_)
        ) || (!manual
            && (!snapshot.automatic
                || matches!(&snapshot.status, Status::Ready(_))
                || admission
                    .last_attempt
                    .is_some_and(|last| last.elapsed() < AUTO_INTERVAL)))
        {
            return false;
        }
        let use_nightly = snapshot.nightly_channel == Some(true);
        drop(snapshot);
        admission.last_attempt = Some(Instant::now());
        admission.downloaded = None;
        admission.auto_install = None;
        self.0.snapshot.send_modify(|s| s.status = Status::Checking);
        let service = self.clone();
        crate::async_runtime::spawn(async move {
            let worker = service.clone();
            let result = crate::async_runtime::spawn_blocking(move || worker.fetch(use_nightly))
                .await
                .unwrap_or(Err(CheckError::Storage));
            service.finish(result, manual);
        });
        true
    }

    fn active_check_config(
        base: &nsh_updater::Config,
        nightly: bool,
    ) -> Result<nsh_updater::Config, CheckError> {
        let mut cfg = if nightly {
            base.channel("nightly").map_err(|_| CheckError::Invalid)?
        } else {
            base.clone()
        };
        // A stable build (`0.1.0` without prerelease) has higher SemVer precedence
        // than `0.1.0-nightly.<stamp>`; overriding comparison baseline lets users
        // opt into the nightly channel cleanly.
        if nightly && !is_nightly_version(&cfg.version) {
            cfg.version = "0.0.0".into();
        }
        Ok(cfg)
    }

    fn fetch(&self, nightly: bool) -> Result<(Option<Candidate>, DateTime<Utc>), CheckError> {
        let runtime = self.0.runtime.as_ref().ok_or(CheckError::Invalid)?;
        let cfg = Self::active_check_config(&runtime.base, nightly)?;
        let manifest_url = cfg.manifest_url();
        let manifest_bytes = (runtime.fetch)(&manifest_url, transport::MAX_MANIFEST_BYTES)?;
        let sig_bytes = match cfg.signature_url() {
            Some(url) => Some((runtime.fetch)(&url, transport::MAX_SIGNATURE_BYTES)?),
            None => None,
        };

        let mut available = verify_with_keys(
            &cfg,
            &runtime.extra_keys,
            &manifest_bytes,
            sig_bytes.as_deref(),
            &runtime.platform,
        )?;
        let now = (runtime.now)();
        let Some(avail) = available.take() else {
            return Ok((None, now));
        };
        let version = Version::parse(&avail.version).map_err(|_| CheckError::Invalid)?;
        let id = release_id(&avail);
        let action = release_page_url(&avail.url);
        Ok((
            Some(Candidate {
                id,
                version,
                action,
                available: avail,
            }),
            now,
        ))
    }

    fn finish(&self, result: Result<(Option<Candidate>, DateTime<Utc>), CheckError>, manual: bool) {
        let mut admission = self.0.admission.lock().unwrap();
        self.0.snapshot.send_modify(|s| match result {
            Ok((candidate, now)) => {
                s.last_success = Some(now);
                let reminded = candidate.as_ref().is_some_and(|c| {
                    admission.reminder.is_some_and(|(id, start)| {
                        c.id == id && start.elapsed() < REMINDER_INTERVAL
                    })
                });
                if !reminded || manual {
                    admission.reminder = None;
                }
                s.status = match candidate {
                    Some(c) if manual || !reminded => Status::Available(c),
                    Some(_) => Status::Idle,
                    None => Status::UpToDate,
                };
            }
            Err(error) => s.status = Status::Error(error),
        });
    }

    fn perform_download(
        &self,
        candidate: &Candidate,
        downloads_dir: &Path,
        cancel: &AtomicBool,
    ) -> Result<PathBuf, transport::DownloadError> {
        let runtime = self
            .0
            .runtime
            .as_ref()
            .ok_or(transport::DownloadError::Failed)?;

        let candidate_id = candidate.id;
        let report = |progress: DownloadProgress| {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            self.0.snapshot.send_modify(|s| {
                if let Status::Downloading(c, current) = &mut s.status
                    && c.id == candidate_id
                {
                    *current = progress;
                }
            });
        };

        // Try zstd delta patch first if the installed app matches `delta.base`.
        if let Some(delta) = &candidate.available.delta
            && let Some(install) = (runtime.installation)(&runtime.base.id, &runtime.raw_bytes)
        {
            let mut base_tar = Vec::new();
            if let Ok(base_hash) = install.delta_base(&mut base_tar)
                && base_hash.eq_ignore_ascii_case(&delta.base)
                && let Ok(patch_bytes) =
                    (runtime.fetch_patch)(&delta.url, &delta.sha256, delta.size, cancel, &report)
            {
                let tar_path = downloads_dir.join(format!("{}.tar", hex_id(&candidate.id)));
                if let Ok(()) =
                    apply_delta_to_file(&base_tar, &patch_bytes, &tar_path, &delta.result)
                {
                    return Ok(tar_path);
                }
                let _ = fs::remove_file(&tar_path);
            }
        }

        let sha256 = candidate
            .available
            .sha256
            .as_deref()
            .ok_or(transport::DownloadError::Failed)?;
        let dest = downloads_dir.join(format!("{}.tar.gz", hex_id(&candidate.id)));
        if dest.is_file() {
            match verify_cached_archive(&dest, sha256, candidate.available.size, cancel) {
                Ok(verified_size) => {
                    report(DownloadProgress {
                        downloaded: verified_size,
                        total: candidate
                            .available
                            .size
                            .filter(|&n| n > 0)
                            .or(Some(verified_size)),
                    });
                    return Ok(dest);
                }
                Err(transport::DownloadError::Cancelled) => {
                    return Err(transport::DownloadError::Cancelled);
                }
                Err(transport::DownloadError::Failed) => {}
            }
        }
        report(DownloadProgress {
            downloaded: 0,
            total: candidate.available.size.filter(|&n| n > 0),
        });
        (runtime.download_file)(
            &candidate.available.url,
            &dest,
            sha256,
            candidate.available.size,
            cancel,
            &report,
        )?;
        Ok(dest)
    }

    fn finish_download(
        &self,
        candidate: Candidate,
        cancel: Arc<AtomicBool>,
        outcome: Result<Result<PathBuf, transport::DownloadError>, tokio::task::JoinError>,
    ) {
        let mut admission = self.0.admission.lock().unwrap();
        let active = admission
            .cancel
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &cancel));
        if active {
            admission.cancel = None;
        }
        if cancel.load(Ordering::Acquire) {
            return;
        }
        match outcome {
            Ok(Ok(path)) => {
                admission.downloaded = Some((candidate.id, path));
                self.0.snapshot.send_modify(|s| {
                    if matches!(&s.status, Status::Downloading(c, _) if c.id == candidate.id) {
                        s.status = Status::Ready(candidate);
                    }
                });
            }
            Ok(Err(transport::DownloadError::Cancelled)) => {
                if admission.auto_install == Some(candidate.id) {
                    admission.auto_install = None;
                }
                self.0.snapshot.send_modify(|s| {
                    if matches!(&s.status, Status::Downloading(c, _) if c.id == candidate.id) {
                        s.status = Status::Available(candidate);
                    }
                });
            }
            Ok(Err(_)) | Err(_) => {
                if admission.auto_install == Some(candidate.id) {
                    admission.auto_install = None;
                }
                self.0.snapshot.send_modify(|s| {
                    if matches!(&s.status, Status::Downloading(c, _) if c.id == candidate.id) {
                        s.status = Status::DownloadFailed(candidate);
                    }
                });
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn verify_cached_archive(
    path: &Path,
    sha256: &str,
    expected_size: Option<u64>,
    cancel: &AtomicBool,
) -> Result<u64, transport::DownloadError> {
    let mut file = File::open(path).map_err(|_| transport::DownloadError::Failed)?;
    let mut verifier = nsh_updater::Download::new(sha256, expected_size);
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(transport::DownloadError::Cancelled);
        }
        let read = file
            .read(&mut buffer)
            .map_err(|_| transport::DownloadError::Failed)?;
        if read == 0 {
            break;
        }
        verifier
            .update(&buffer[..read])
            .map_err(|_| transport::DownloadError::Failed)?;
        total = total.saturating_add(read as u64);
    }
    if cancel.load(Ordering::Acquire) {
        return Err(transport::DownloadError::Cancelled);
    }
    verifier
        .finish()
        .map_err(|_| transport::DownloadError::Failed)?;
    Ok(total)
}

#[cfg(target_os = "macos")]
fn apply_delta_to_file(
    base_tar: &[u8],
    patch_bytes: &[u8],
    dest: &Path,
    expected_result: &str,
) -> Result<(), transport::DownloadError> {
    let parent = dest.parent().ok_or(transport::DownloadError::Failed)?;
    fs::create_dir_all(parent).map_err(|_| transport::DownloadError::Failed)?;
    let mut temp =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| transport::DownloadError::Failed)?;
    nsh_updater::delta::apply(
        base_tar,
        std::io::Cursor::new(patch_bytes),
        &mut temp,
        expected_result,
    )
    .map_err(|_| transport::DownloadError::Failed)?;
    temp.as_file()
        .sync_all()
        .map_err(|_| transport::DownloadError::Failed)?;
    let _ = fs::remove_file(dest);
    temp.persist(dest)
        .map_err(|_| transport::DownloadError::Failed)?;
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn verify_with_keys(
    cfg: &nsh_updater::Config,
    extra_keys: &[String],
    manifest: &[u8],
    signature: Option<&[u8]>,
    platform: &str,
) -> Result<Option<nsh_updater::Available>, CheckError> {
    match cfg.check(manifest, signature, platform) {
        Ok(avail) => Ok(avail),
        Err(nsh_updater::Error::Manifest(msg))
            if msg.contains("publicKey") || msg.contains("signature") =>
        {
            for key in extra_keys {
                let mut alt = cfg.clone();
                alt.public_key = Some(key.clone());
                match alt.check(manifest, signature, platform) {
                    Ok(avail) => return Ok(avail),
                    Err(nsh_updater::Error::Manifest(alt_msg))
                        if alt_msg.contains("publicKey") || alt_msg.contains("signature") =>
                    {
                        continue;
                    }
                    Err(other) => return Err(map_updater_error(&other)),
                }
            }
            Err(CheckError::Signature)
        }
        Err(other) => Err(map_updater_error(&other)),
    }
}

#[cfg(target_os = "macos")]
fn map_updater_error(error: &nsh_updater::Error) -> CheckError {
    match error {
        nsh_updater::Error::Manifest(msg)
            if msg.contains("publicKey") || msg.contains("signature") =>
        {
            CheckError::Signature
        }
        nsh_updater::Error::Manifest(_)
        | nsh_updater::Error::Config(_)
        | nsh_updater::Error::Download(_)
        | nsh_updater::Error::Install(_) => CheckError::Invalid,
        nsh_updater::Error::Io(_) => CheckError::Storage,
        #[allow(unreachable_patterns)]
        _ => CheckError::Invalid,
    }
}

#[cfg(target_os = "macos")]
fn is_nightly_version(version: &str) -> bool {
    Version::parse(version).is_ok_and(|parsed| !parsed.pre.is_empty())
}

#[cfg(target_os = "macos")]
fn release_id(available: &nsh_updater::Available) -> ReleaseId {
    let payload = format!(
        "{}\0{}\0{}",
        available.version,
        available.url,
        available.sha256.as_deref().unwrap_or_default()
    );
    let hex = nsh_updater::sha256(payload.as_bytes());
    let mut bytes = [0u8; 32];
    for (slot, chunk) in bytes.iter_mut().zip(hex.as_bytes().as_chunks::<2>().0) {
        let pair = std::str::from_utf8(chunk.as_slice()).unwrap_or("00");
        *slot = u8::from_str_radix(pair, 16).unwrap_or(0);
    }
    ReleaseId(bytes)
}

#[cfg(target_os = "macos")]
fn hex_id(id: &ReleaseId) -> String {
    id.0.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(target_os = "macos")]
fn release_page_url(archive_url: &str) -> Option<Url> {
    if let Some((_, tail)) = archive_url.split_once("/releases/download/")
        && let Some((tag, _)) = tail.split_once('/')
        && !tag.is_empty()
    {
        return Url::parse(&format!(
            "https://github.com/{GITHUB_REPO}/releases/tag/{tag}"
        ))
        .ok();
    }
    Url::parse(&format!("https://github.com/{GITHUB_REPO}/releases")).ok()
}

fn resolve_app_version_from_bytes(bytes: Option<&[u8]>) -> String {
    if let Some(bytes) = bytes
        && let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes)
        && let Some(version) = value
            .get("version")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
    {
        return version.to_owned();
    }
    env!("CARGO_PKG_VERSION").to_owned()
}

// NSH exposes --app-version to TSX at startup. This is a display value only,
// never an input to updater trust or release selection.
#[cfg(any(target_os = "ios", target_os = "android"))]
static MOBILE_VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();

#[cfg(any(target_os = "ios", target_os = "android", test))]
fn remember_package_version(slot: &std::sync::OnceLock<String>, version: Option<&str>) {
    if let Some(value) = version.map(str::trim).filter(|value| !value.is_empty()) {
        let _ = slot.set(value.to_owned());
    }
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn set_mobile_package_version(version: Option<String>) {
    remember_package_version(&MOBILE_VERSION, version.as_deref());
}

pub(crate) fn bundled_app_version() -> String {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    if let Some(version) = MOBILE_VERSION.get() {
        return version.clone();
    }
    #[cfg(target_os = "macos")]
    let bytes = bundled_config_bytes();
    #[cfg(target_os = "linux")]
    let bytes = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.canonicalize().ok())
        .and_then(|exe| std::fs::read(exe.parent()?.join("nsh-updater.json")).ok());
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let bytes: Option<Vec<u8>> = None;
    resolve_app_version_from_bytes(bytes.as_deref())
}

#[cfg(target_os = "macos")]
fn bundled_config_bytes() -> Option<Vec<u8>> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let contents = exe.parent()?.parent()?;
    fs::read(
        contents
            .join("Resources/nsh/assets")
            .join(nsh_updater::CONFIG_ASSET),
    )
    .ok()
}

#[cfg(target_os = "macos")]
fn parse_bundled_updater_config(bytes: &[u8]) -> Option<(nsh_updater::Config, Vec<String>)> {
    let cfg = nsh_updater::Config::parse(bytes).ok()?;
    let mut extra_keys = Vec::new();
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes)
        && let Some(items) = value
            .get("extraPublicKeys")
            .and_then(serde_json::Value::as_array)
    {
        for raw in items.iter().filter_map(serde_json::Value::as_str) {
            let key = raw.trim();
            if key.is_empty()
                || cfg.public_key.as_deref() == Some(key)
                || extra_keys.iter().any(|existing: &String| existing == key)
            {
                continue;
            }
            extra_keys.push(key.to_owned());
        }
    }
    Some((cfg, extra_keys))
}

#[cfg(target_os = "macos")]
fn build_runtime_config() -> Option<RuntimeConfig> {
    let compiled_keys: Vec<String> = option_env!("MORINO_OTA_PUBLIC_KEYS")
        .into_iter()
        .flat_map(|value| value.split(','))
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty())
        .collect();

    let (base, raw_bytes, bundled_extra_keys) = if let Some(bytes) = bundled_config_bytes() {
        let (cfg, extra) = parse_bundled_updater_config(&bytes)?;
        (cfg, bytes, extra)
    } else {
        let primary = compiled_keys.first()?.clone();
        let mut cfg = nsh_updater::Config::default();
        cfg.id = option_env!("MORINO_BUNDLE_ID")
            .filter(|id| !id.is_empty())
            .unwrap_or("app.morino.client")
            .to_owned();
        cfg.version = env!("CARGO_PKG_VERSION").to_owned();
        cfg.name = Some("Morino".into());
        cfg.github = Some(GITHUB_REPO.into());
        cfg.channels
            .insert("nightly".into(), NIGHTLY_MANIFEST_URL.into());
        cfg.public_key = Some(primary);
        cfg.validate().ok()?;
        let raw = serde_json::to_vec(&cfg).ok()?;
        (cfg, raw, Vec::new())
    };

    base.public_key.as_ref()?;
    let mut extra_keys = bundled_extra_keys;
    for key in compiled_keys {
        if base.public_key.as_deref() != Some(key.as_str())
            && !extra_keys.iter().any(|existing| existing == &key)
        {
            extra_keys.push(key);
        }
    }
    let paths = morino_paths::UserPaths::discover();
    Some(RuntimeConfig {
        base,
        raw_bytes,
        extra_keys,
        platform: nsh_updater::platform(),
        downloads_dir: paths.updater_cache(),
        channel_file: Some(paths.updater_channel_file()),
        fetch: Box::new(transport::fetch_bytes),
        download_file: Box::new(transport::download_to_file),
        fetch_patch: Box::new(transport::fetch_verified_bytes),
        installation: Box::new(nsh_updater::install::Installation::current),
        now: Box::new(|| std::time::SystemTime::now().into()),
    })
}
