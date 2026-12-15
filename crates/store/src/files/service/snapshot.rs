//! File snapshot identity and change detection shared by reads and writes.

use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

use sha2::{Digest as _, Sha256};

use octarium_domain::files::FileFingerprint;

pub(super) fn fingerprint(metadata: &fs::Metadata, bytes: &[u8]) -> FileFingerprint {
    FileFingerprint {
        size: metadata.len(),
        modified_nanos: metadata.modified().ok().and_then(system_time_nanos),
        identity: file_identity(metadata),
        // File operations run on background workers; model comparisons only touch 32 bytes.
        content_digest: Sha256::digest(bytes).into(),
    }
}

pub(super) fn missing_fingerprint() -> FileFingerprint {
    FileFingerprint {
        size: 0,
        modified_nanos: None,
        identity: None,
        content_digest: [0; 32],
    }
}

pub(super) fn same_snapshot(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    same_file(left, right)
        && left.len() == right.len()
        && left.modified().ok() == right.modified().ok()
}

#[cfg(unix)]
fn file_identity(metadata: &fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    Some((metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
fn file_identity(_metadata: &fs::Metadata) -> Option<(u64, u64)> {
    None
}

#[cfg(windows)]
pub(super) fn same_directory(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    match (
        (left.volume_serial_number(), left.file_index()),
        (right.volume_serial_number(), right.file_index()),
    ) {
        ((Some(left_volume), Some(left_index)), (Some(right_volume), Some(right_index))) => {
            left_volume == right_volume && left_index == right_index
        }
        _ => false,
    }
}

#[cfg(not(any(unix, windows)))]
pub(super) fn same_directory(_left: &fs::Metadata, _right: &fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
pub(super) fn same_file(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    left.dev() == right.dev() && left.ino() == right.ino()
}

#[cfg(not(unix))]
pub(super) fn same_file(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    left.len() == right.len()
        && left.modified().ok() == right.modified().ok()
        && left.is_file() == right.is_file()
}

pub(super) fn system_time_nanos(time: SystemTime) -> Option<u128> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|value| value.as_nanos())
}
