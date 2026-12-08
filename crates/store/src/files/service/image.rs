//! Encoded raster snapshots: only verified bytes cross the presentation boundary.
use std::sync::Arc;

use super::{
    read::map_file_read_error,
    snapshot::{fingerprint, same_file, same_snapshot},
    *,
};

pub(crate) use octarium_domain::files::{FileImage, MAX_IMAGE_BYTES, is_image_path};

pub trait FileImageSnapshotExt: Sized {
    /// Reconstructs a daemon-provided immutable snapshot without touching the
    /// client filesystem. Size and digest must describe the exact received bytes.
    fn from_snapshot(
        file_id: WorkspaceFileId,
        bytes: Arc<[u8]>,
        fingerprint: FileFingerprint,
    ) -> Result<Self, FileOperationError>;
}

impl FileImageSnapshotExt for FileImage {
    fn from_snapshot(
        file_id: WorkspaceFileId,
        bytes: Arc<[u8]>,
        fingerprint: FileFingerprint,
    ) -> Result<Self, FileOperationError> {
        Self::from_snapshot_with_digest(file_id, bytes, fingerprint, |bytes| {
            Sha256::digest(bytes).into()
        })
    }
}

impl WorkspaceService {
    /// Background-only image read. Explicit external targets use the same
    /// parent-scoped authority as text editors; relative targets stay contained.
    pub fn load_image(
        &self,
        workspace: &WorkspaceId,
        file: &WorkspaceFileId,
    ) -> Result<FileImage, FileOperationError> {
        self.validate_workspace(workspace)?;
        if file.as_path().is_absolute() {
            let (service, relative) = self.external_file_service(file)?;
            let loaded = service.load_image(workspace, &relative)?;
            return Ok(loaded.with_file_id(file.clone()));
        }
        self.load_image_with(workspace, file, || {})
    }

    fn load_image_with(
        &self,
        workspace: &WorkspaceId,
        file: &WorkspaceFileId,
        before_open: impl FnOnce(),
    ) -> Result<FileImage, FileOperationError> {
        let file_id = self.resolve_file_operation(workspace, file)?;
        let (path, mut handle) =
            self.verified_read_handle(file_id.as_path(), false, before_open)?;
        let before = handle.metadata().map_err(map_file_read_error)?;
        if !before.is_file() {
            return Err(FileOperationError::NotRegularFile);
        }
        if before.len() > MAX_IMAGE_BYTES {
            return Err(FileOperationError::Oversized {
                size: before.len(),
                limit: MAX_IMAGE_BYTES,
            });
        }
        let bytes = read_image_bytes(&mut handle).map_err(map_file_read_error)?;
        let after = handle.metadata().map_err(map_file_read_error)?;
        self.revalidate_read_handle(file_id.as_path(), &path, &handle)?;
        if bytes.len() as u64 > MAX_IMAGE_BYTES || after.len() > MAX_IMAGE_BYTES {
            return Err(FileOperationError::Oversized {
                size: after.len().max(bytes.len() as u64),
                limit: MAX_IMAGE_BYTES,
            });
        }
        if !same_snapshot(&before, &after) || !same_file(&before, &after) {
            return Err(FileOperationError::ChangedDuringOperation);
        }
        let fingerprint = fingerprint(&after, &bytes);
        Ok(FileImage::from_verified(file_id, bytes.into(), fingerprint))
    }
}

fn read_image_bytes(reader: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests;
