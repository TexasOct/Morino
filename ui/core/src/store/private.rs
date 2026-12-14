//! Client-local filesystem storage helpers and verified image snapshot assembly.

use std::sync::Arc;

pub use octarium_client_store::{
    PrivateBlobStore,
    base::{
        Directory, atomic::write_atomic_private, lock_document, private_directory,
        private_directory_with_sync, sync_directory,
    },
    hex_digest,
};
use octarium_domain::{
    files::{FileFingerprint, FileImage, FileOperationError},
    workspace::WorkspaceFileId,
};
use sha2::{Digest, Sha256};

/// Reconstructs a daemon-provided immutable raster snapshot with SHA-256 verification.
pub fn file_image_from_snapshot(
    file_id: WorkspaceFileId,
    bytes: Arc<[u8]>,
    fingerprint: FileFingerprint,
) -> Result<FileImage, FileOperationError> {
    FileImage::from_snapshot_with_digest(file_id, bytes, fingerprint, |bytes| {
        Sha256::digest(bytes).into()
    })
}
