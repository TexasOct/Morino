//! User-initiated disk image staging; does not replace or launch the app bundle.
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use ring::digest::{Context, SHA256};
use url::Url;

use super::{Candidate, CheckError, ReleaseId, Status, Updates};
use crate::async_runtime;

pub(super) const MAX_DMG_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(super) struct Artifact {
    pub zip: bool,
    pub url: Url,
    pub size: u64,
    pub sha256: [u8; 32],
}

pub(super) type Transfer = fn(&Artifact, &Path, &AtomicBool) -> Result<(), ()>;
pub(super) type VerifyPublisher =
    dyn Fn(&Path, &semver::Version, &AtomicBool) -> Result<(), ()> + Send + Sync;

pub(super) struct Prepared {
    _directory: tempfile::TempDir,
    pub path: PathBuf,
}

impl Prepared {
    pub(super) fn download(
        directory: &Path,
        artifact: &Artifact,
        transfer: Transfer,
        cancel: &AtomicBool,
    ) -> Result<Self, ()> {
        if artifact.url.scheme() != "https" {
            return Err(());
        }
        octarium_paths::private::ensure_private_directory(directory).map_err(|_| ())?;
        let staged = tempfile::Builder::new()
            .prefix("package-")
            .tempdir_in(directory)
            .map_err(|_| ())?;
        let path = staged.path().join(if artifact.zip {
            "Octarium.zip"
        } else {
            "Octarium.dmg"
        });
        if cancel.load(Ordering::Acquire) {
            return Err(());
        }
        transfer(artifact, &path, cancel)?;
        verify(&path, artifact, cancel)?;
        Ok(Self {
            _directory: staged,
            path,
        })
    }
}

pub(super) fn verify(path: &Path, artifact: &Artifact, cancel: &AtomicBool) -> Result<(), ()> {
    let file = File::open(path).map_err(|_| ())?;
    let meta = file.metadata().map_err(|_| ())?;
    if !meta.is_file() || meta.len() != artifact.size || artifact.size > MAX_DMG_BYTES {
        return Err(());
    }
    let mut bytes = file.take(artifact.size + 1);
    let mut hash = Context::new(&SHA256);
    let mut buffer = [0; 64 * 1024];
    let mut consumed = 0;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(());
        }
        let n = bytes.read(&mut buffer).map_err(|_| ())?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        consumed += n as u64;
    }
    (consumed == artifact.size && hash.finish().as_ref() == artifact.sha256)
        .then_some(())
        .ok_or(())
}

enum OpenResult {
    Opened(Prepared),
    Changed(Option<Candidate>, chrono::DateTime<chrono::Utc>),
    CheckFailed(CheckError),
    ImageFailed,
}

impl Updates {
    pub(crate) fn can_download(&self, candidate: &Candidate) -> bool {
        self.active_config()
            .is_some_and(|config| config.transfer.is_some())
            && downloadable_size(candidate)
    }

    pub(crate) fn download_dmg(&self, id: ReleaseId) -> bool {
        let mut admission = self.0.admission.lock().unwrap();
        let Some(config) = self.active_config() else {
            return false;
        };
        let candidate = match &self.0.snapshot.borrow().status {
            Status::Available(c) | Status::DownloadFailed(c)
                if c.id == id
                    && c.expires_at > (config.now)()
                    && config.transfer.is_some()
                    && downloadable_size(c) =>
            {
                c.clone()
            }
            _ => return false,
        };
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        admission.transfer = Some(cancel.clone());
        self.0
            .snapshot
            .send_modify(|s| s.status = Status::Downloading(candidate.clone()));
        let service = self.clone();
        async_runtime::spawn(async move {
            let worker = service.clone();
            let artifact = candidate.artifact.clone().unwrap();
            let worker_cancel = cancel.clone();
            let version = candidate.version.clone();
            let result = async_runtime::spawn_blocking(move || {
                let config = worker.active_config().unwrap();
                let prepared = Prepared::download(
                    &config.directory,
                    &artifact,
                    config.transfer.unwrap(),
                    &worker_cancel,
                )?;
                if let Some(verify) = &config.verify_publisher {
                    verify(&prepared.path, &version, &worker_cancel)?;
                }
                Ok(prepared)
            })
            .await
            .unwrap_or(Err(()));
            let mut admission = service.0.admission.lock().unwrap();
            admission.transfer = None;
            let status = if cancel.load(Ordering::Acquire) {
                drop(result);
                Status::Available(candidate)
            } else if let Ok(prepared) = result {
                admission.prepared = Some(prepared);
                Status::Ready(candidate)
            } else {
                Status::DownloadFailed(candidate)
            };
            service.0.snapshot.send_modify(|s| s.status = status);
        });
        true
    }

    pub(crate) fn cancel_download(&self, id: ReleaseId) {
        let admission = self.0.admission.lock().unwrap();
        if matches!(&self.0.snapshot.borrow().status, super::Status::Downloading(c) if c.id == id)
            && let Some(cancel) = &admission.transfer
        {
            cancel.store(true, Ordering::Release);
        }
    }

    pub(crate) fn open_dmg(&self, id: ReleaseId) -> bool {
        let mut admission = self.0.admission.lock().unwrap();
        let Some(config) = self.active_config() else {
            return false;
        };
        let candidate = match &self.0.snapshot.borrow().status {
            Status::Ready(c) if c.id == id && c.has_dmg() && c.expires_at > (config.now)() => {
                c.clone()
            }
            _ => return false,
        };
        let Some(prepared) = admission.prepared.take() else {
            return false;
        };
        self.0
            .snapshot
            .send_modify(|s| s.status = Status::Opening(candidate.clone()));
        let service = self.clone();
        async_runtime::spawn(async move {
            let worker = service.clone();
            let artifact = candidate.artifact.clone().unwrap();
            let result = async_runtime::spawn_blocking(move || {
                let (fresh, now) = match worker.fetch() {
                    Ok(result) => result,
                    Err(error) => return OpenResult::CheckFailed(error),
                };
                if !fresh.as_ref().is_some_and(|c| c.id == id) {
                    return OpenResult::Changed(fresh, now);
                }
                if verify(&prepared.path, &artifact, &AtomicBool::new(false)).is_ok()
                    && std::process::Command::new("/usr/bin/open")
                        .arg(&prepared.path)
                        .status()
                        .is_ok_and(|status| status.success())
                {
                    OpenResult::Opened(prepared)
                } else {
                    OpenResult::ImageFailed
                }
            })
            .await
            .unwrap_or(OpenResult::ImageFailed);
            let mut admission = service.0.admission.lock().unwrap();
            service.0.snapshot.send_modify(|s| {
                s.status = match result {
                    OpenResult::Opened(prepared) => {
                        admission.prepared = Some(prepared);
                        Status::Ready(candidate)
                    }
                    OpenResult::Changed(fresh, now) => {
                        admission.last_attempt = Some(std::time::Instant::now());
                        s.last_success = Some(now);
                        fresh.map_or(Status::UpToDate, Status::Available)
                    }
                    OpenResult::CheckFailed(CheckError::Rollback | CheckError::Expired) => {
                        Status::Error(CheckError::Invalid)
                    }
                    OpenResult::CheckFailed(_) | OpenResult::ImageFailed => {
                        Status::DownloadFailed(candidate)
                    }
                };
            });
        });
        true
    }
}

fn downloadable_size(candidate: &Candidate) -> bool {
    candidate
        .artifact
        .as_ref()
        .is_some_and(|asset| asset.size <= MAX_DMG_BYTES)
}
