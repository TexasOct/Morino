//! Editor I/O operations and replies. All operations run off the actor/UI
//! thread. A Load consults the draft store first, so a client-owned buffer is
//! restored even when its source was deleted; only then is source text read
//! through the injected [`SourceFiles`].
use std::sync::Arc;

use octarium_api::{files::FilesClientPersistence, identity::FileKey};
use octarium_domain::files::FileDraft;
use octarium_domain::{
    files::{
        EditableText, FileFingerprint, FileImage, FileLoadRequest, FileOperationError,
        FileSaveRequest, FileStatRequest, is_image_path,
    },
    workspace::WorkspaceFileId,
};

use super::source::SourceFiles;

pub(super) enum Operation {
    Resolve(WorkspaceFileId),
    Load {
        request: FileLoadRequest,
        key: FileKey,
        drafts: Arc<dyn FilesClientPersistence>,
    },
    LoadImage(FileLoadRequest),
    Reload(FileLoadRequest),
    Save(FileSaveRequest),
    Stat(FileStatRequest),
}

pub(super) enum Reply {
    Resolved(WorkspaceFileId),
    Restored(u64, FileDraft),
    Loaded(u64, Result<EditableText, FileOperationError>),
    ImageLoaded(u64, Result<FileImage, FileOperationError>),
    Saved(u64, Result<FileFingerprint, FileOperationError>),
    Stat(u64, Result<FileFingerprint, FileOperationError>),
}

impl Operation {
    pub(super) fn failed(&self, message: String) -> Option<Reply> {
        let error = FileOperationError::ReadFailed(message);
        match self {
            Self::Resolve(_) => None,
            Self::Load { request, .. } => Some(Reply::Loaded(request.generation, Err(error))),
            Self::LoadImage(request) => Some(Reply::ImageLoaded(request.generation, Err(error))),
            Self::Reload(request) if is_image_path(request.file_id.as_path()) => {
                Some(Reply::ImageLoaded(request.generation, Err(error)))
            }
            Self::Reload(request) => Some(Reply::Loaded(request.generation, Err(error))),
            Self::Save(request) => Some(Reply::Saved(request.generation, Err(error))),
            Self::Stat(request) => Some(Reply::Stat(request.generation, Err(error))),
        }
    }
}

/// The editor's executor over one observation's source I/O. A separate
/// acquisition remains owned by the editor/in-flight operation, independent of
/// the connection worker's session observation.
pub(super) fn execute(source: Arc<dyn SourceFiles>) -> super::Execute {
    Arc::new(move |operation| match operation {
        Operation::Resolve(file) => source.resolve(file).map(Reply::Resolved),
        Operation::Load {
            request,
            key,
            drafts,
        } => {
            match drafts.load_file(&key) {
                Ok(Some(draft)) => return Ok(Reply::Restored(request.generation, draft)),
                Err(error) => {
                    return Ok(Reply::Loaded(
                        request.generation,
                        Err(FileOperationError::ReadFailed(error.to_string())),
                    ));
                }
                Ok(None) => {}
            }
            Ok(Reply::Loaded(
                request.generation,
                source.load(&request.file_id),
            ))
        }
        Operation::LoadImage(request) => Ok(Reply::ImageLoaded(
            request.generation,
            source.load_image(&request.file_id),
        )),
        Operation::Reload(request) if is_image_path(request.file_id.as_path()) => Ok(
            Reply::ImageLoaded(request.generation, source.load_image(&request.file_id)),
        ),
        Operation::Reload(request) => Ok(Reply::Loaded(
            request.generation,
            source.load(&request.file_id),
        )),
        Operation::Save(request) => {
            let generation = request.generation;
            Ok(Reply::Saved(generation, source.save(request)))
        }
        Operation::Stat(request) => Ok(Reply::Stat(
            request.generation,
            source.stat(&request.file_id),
        )),
    })
}
