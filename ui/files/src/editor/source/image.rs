//! Chunked daemon image transfer over `files.access` with SHA-256 verification.
use std::sync::Arc;

use octarium_domain::{
    files::{FileImage, FileOperationError, MAX_IMAGE_BYTES},
    workspace::WorkspaceFileId,
};
use octarium_ui_core::store::private::file_image_from_snapshot;
use tokio::sync::Semaphore;

use super::{CapturedSource, read_error};
use crate::file_access::{ImageChunk, OpenedImage};

/// Daemon `FileService` reserves `MAX_IMAGE_BYTES` (32 MiB) per in-flight open
/// against a 64 MiB daemon memory budget. Bounding client-side concurrency to
/// 2 keeps multi-image messages from tripping daemon admission limits.
static IMAGE_LOAD_SLOTS: Semaphore = Semaphore::const_new(2);

struct CloseGuard {
    files: CapturedSource,
    image: Option<u64>,
}

impl CloseGuard {
    fn disarm(&mut self) -> Option<u64> {
        self.image.take()
    }
}

impl Drop for CloseGuard {
    fn drop(&mut self) {
        if let Some(image) = self.image.take() {
            let files = self.files.clone();
            octarium_ui_core::ipc::async_runtime::spawn(async move {
                let _ = files.access().close_image(image).await;
            });
        }
    }
}

impl CapturedSource {
    pub async fn load_image_async(
        &self,
        file: &WorkspaceFileId,
    ) -> Result<FileImage, FileOperationError> {
        let _permit = IMAGE_LOAD_SLOTS
            .acquire()
            .await
            .map_err(|_| FileOperationError::ReadFailed("image loader closed".into()))?;
        let OpenedImage {
            image,
            path: canonical,
            fingerprint,
            size,
        } = self
            .access()
            .open_image(file.as_path())
            .await
            .map_err(read_error)?;
        let mut guard = CloseGuard {
            files: self.clone(),
            image: Some(image),
        };
        if size > MAX_IMAGE_BYTES {
            return Err(FileOperationError::Oversized {
                size,
                limit: MAX_IMAGE_BYTES,
            });
        }
        let expected_len = usize::try_from(size).map_err(|_| FileOperationError::Oversized {
            size,
            limit: MAX_IMAGE_BYTES,
        })?;
        let mut bytes = Vec::with_capacity(expected_len);
        while bytes.len() < expected_len {
            let offset = bytes.len() as u64;
            let ImageChunk {
                image: chunk_image,
                offset: chunk_offset,
                bytes: chunk,
            } = self
                .access()
                .read_image(image, offset)
                .await
                .map_err(read_error)?;
            if chunk_image != image
                || chunk_offset != offset
                || chunk.is_empty()
                || bytes.len().saturating_add(chunk.len()) > expected_len
            {
                return Err(FileOperationError::ChangedDuringOperation);
            }
            bytes.extend_from_slice(&chunk);
        }
        if let Some(image) = guard.disarm() {
            let _ = self.access().close_image(image).await;
        }
        let file_id = if canonical.is_absolute() {
            WorkspaceFileId::from_absolute_path(canonical)
        } else {
            WorkspaceFileId::new(canonical)
        }
        .map_err(|_| FileOperationError::Denied)?;
        file_image_from_snapshot(file_id, Arc::from(bytes), fingerprint)
    }
}
