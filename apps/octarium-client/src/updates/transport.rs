//! HTTPS transport for signed `latest.json` manifests and update archives.
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use nsh_updater::Download;

use super::{CheckError, DownloadProgress};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(120);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(60);
pub(super) const MAX_MANIFEST_BYTES: usize = 512 * 1024;
pub(super) const MAX_SIGNATURE_BYTES: usize = 4 * 1024;
pub(super) const MAX_PATCH_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug)]
pub(super) enum DownloadError {
    Cancelled,
    Failed,
}

fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_body(Some(RESPONSE_TIMEOUT))
        .max_redirects(8)
        .https_only(!cfg!(test))
        .user_agent(concat!("Morino/", env!("CARGO_PKG_VERSION")))
        .build();
    config.into()
}

pub(super) fn check_url(url: &str) -> Result<(), CheckError> {
    let parsed = url::Url::parse(url).map_err(|_| CheckError::Invalid)?;
    if parsed.scheme() == "https" {
        return Ok(());
    }
    #[cfg(test)]
    if parsed.scheme() == "http"
        && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
    {
        return Ok(());
    }
    Err(CheckError::Invalid)
}

pub(super) fn fetch_bytes(url: &str, limit: usize) -> Result<Vec<u8>, CheckError> {
    check_url(url)?;
    let response = agent().get(url).call().map_err(map_ureq_check_error)?;
    let mut bytes = Vec::new();
    let mut reader = response.into_body().into_reader().take((limit + 1) as u64);
    reader
        .read_to_end(&mut bytes)
        .map_err(|_| CheckError::Offline)?;
    if bytes.len() > limit {
        return Err(CheckError::Invalid);
    }
    Ok(bytes)
}

fn content_length(response: &ureq::http::Response<ureq::Body>) -> Option<u64> {
    response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|&n| n > 0)
}

pub(super) fn download_to_file(
    url: &str,
    dest: &Path,
    sha256: &str,
    expected_size: Option<u64>,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(DownloadProgress) + Sync),
) -> Result<(), DownloadError> {
    check_url(url).map_err(|_| DownloadError::Failed)?;
    let parent = dest.parent().ok_or(DownloadError::Failed)?;
    fs::create_dir_all(parent).map_err(|_| DownloadError::Failed)?;

    let response = agent().get(url).call().map_err(|_| DownloadError::Failed)?;
    let total = expected_size
        .filter(|&n| n > 0)
        .or_else(|| content_length(&response));
    let mut reader = response.into_body().into_reader();
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| DownloadError::Failed)?;
    let mut verifier = Download::new(sha256, expected_size);
    let mut buffer = [0u8; 64 * 1024];
    let mut downloaded = 0_u64;
    let mut last_emitted = 0_u64;
    let mut last_emit = Instant::now();

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(DownloadError::Cancelled);
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|_| DownloadError::Failed)?;
        if read == 0 {
            break;
        }
        verifier
            .update(&buffer[..read])
            .map_err(|_| DownloadError::Failed)?;
        temp.write_all(&buffer[..read])
            .map_err(|_| DownloadError::Failed)?;
        downloaded = downloaded.saturating_add(read as u64);
        if downloaded == read as u64 || last_emit.elapsed() >= PROGRESS_INTERVAL {
            on_progress(DownloadProgress { downloaded, total });
            last_emitted = downloaded;
            last_emit = Instant::now();
        }
    }

    if cancel.load(Ordering::Acquire) {
        return Err(DownloadError::Cancelled);
    }
    if downloaded != last_emitted {
        on_progress(DownloadProgress { downloaded, total });
    }
    verifier.finish().map_err(|_| DownloadError::Failed)?;
    temp.as_file()
        .sync_all()
        .map_err(|_| DownloadError::Failed)?;
    let _ = fs::remove_file(dest);
    temp.persist(dest).map_err(|_| DownloadError::Failed)?;
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

pub(super) fn fetch_verified_bytes(
    url: &str,
    sha256: &str,
    expected_size: u64,
    cancel: &AtomicBool,
    on_progress: &(dyn Fn(DownloadProgress) + Sync),
) -> Result<Vec<u8>, DownloadError> {
    if expected_size > MAX_PATCH_BYTES {
        return Err(DownloadError::Failed);
    }
    check_url(url).map_err(|_| DownloadError::Failed)?;
    let response = agent().get(url).call().map_err(|_| DownloadError::Failed)?;
    let total = (expected_size > 0).then_some(expected_size);
    let mut reader = response.into_body().into_reader();
    let mut verifier = Download::new(sha256, Some(expected_size));
    let mut out = Vec::with_capacity(usize::try_from(expected_size).unwrap_or(0));
    let mut buffer = [0u8; 64 * 1024];
    let mut downloaded = 0_u64;
    let mut last_emitted = 0_u64;
    let mut last_emit = Instant::now();
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(DownloadError::Cancelled);
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|_| DownloadError::Failed)?;
        if read == 0 {
            break;
        }
        verifier
            .update(&buffer[..read])
            .map_err(|_| DownloadError::Failed)?;
        out.extend_from_slice(&buffer[..read]);
        downloaded = downloaded.saturating_add(read as u64);
        if downloaded == read as u64 || last_emit.elapsed() >= PROGRESS_INTERVAL {
            on_progress(DownloadProgress { downloaded, total });
            last_emitted = downloaded;
            last_emit = Instant::now();
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Err(DownloadError::Cancelled);
    }
    if downloaded != last_emitted {
        on_progress(DownloadProgress { downloaded, total });
    }
    verifier.finish().map_err(|_| DownloadError::Failed)?;
    Ok(out)
}

fn map_ureq_check_error(error: ureq::Error) -> CheckError {
    match error {
        ureq::Error::StatusCode(404 | 410 | 500..=599) => CheckError::Unavailable,
        ureq::Error::StatusCode(_) => CheckError::Invalid,
        _ => CheckError::Offline,
    }
}
