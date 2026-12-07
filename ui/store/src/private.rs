//! Client-local filesystem storage helpers and verified image snapshot assembly.

use std::sync::Arc;

use octarium_domain::{
    files::{FileFingerprint, FileImage, FileOperationError},
    workspace::WorkspaceFileId,
};
use octarium_store::files::FileImageSnapshotExt as _;
pub use octarium_store::persistence::{
    PrivateBlobStore,
    base::{
        Directory, atomic::write_atomic_private, lock_document, private_directory,
        private_directory_with_sync, sync_directory,
    },
    hex_digest,
};

/// Reconstructs a daemon-provided immutable raster snapshot with SHA-256 verification.
pub fn file_image_from_snapshot(
    file_id: WorkspaceFileId,
    bytes: Arc<[u8]>,
    fingerprint: FileFingerprint,
) -> Result<FileImage, FileOperationError> {
    FileImage::from_snapshot(file_id, bytes, fingerprint)
}
