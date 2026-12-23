//! Portable (Windows) live directory custody for journalled exclusive creates.
//! Non-Unix, non-Windows targets return `ErrorCode::Unsupported`.
use std::{
    fmt::Display,
    fs, io,
    mem::MaybeUninit,
    path::{Path, PathBuf},
};

use octarium_api::{
    BackendError, ErrorCode, ServiceId, WorkspaceKey,
    files::operations::{
        FileCreateKind, FileObjectIdentity, FileOperationAuthority, FileOperationId,
        FileOperationIntent, FileOperationKey, FileOperationRecord, FileOperationRefusal,
        FileOperationStatus,
    },
};

use super::super::WorkspaceService;
use crate::persistence::FileOperationLease;

pub struct FileCreateGrant {
    service_id: ServiceId,
    workspace: WorkspaceKey,
    root_path: PathBuf,
    parent_path: PathBuf,
    #[cfg(windows)]
    _parent_handle: fs::File,
    authority: FileOperationAuthority,
}

impl WorkspaceService {
    pub fn capture_create_directory(
        &self,
        service: ServiceId,
        workspace: WorkspaceKey,
        relative: impl AsRef<Path>,
    ) -> Result<FileCreateGrant, BackendError> {
        #[cfg(not(windows))]
        {
            let _ = (service, workspace, relative);
            Err(failure(
                ErrorCode::Unsupported,
                "live exclusive create is unsupported on this platform",
            ))
        }
        #[cfg(windows)]
        {
            if service.backend != workspace.backend
                || service.epoch == 0
                || workspace.workspace != self.workspace_id
            {
                return Err(failure(
                    ErrorCode::InvalidInput,
                    "foreign directory capture scope",
                ));
            }
            let parent_path = self.resolve_existing(relative.as_ref()).map_err(|_| {
                failure(
                    ErrorCode::Denied,
                    "directory capture is unavailable or outside the workspace",
                )
            })?;
            let canonical_relative = parent_path.strip_prefix(&self.root).map_err(|_| {
                failure(ErrorCode::Denied, "directory capture escaped the workspace")
            })?;
            let parent_relative = canonical_relative
                .components()
                .map(|c| c.as_os_str().to_str())
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| {
                    failure(
                        ErrorCode::InvalidInput,
                        "directory capture requires a supported UTF-8 path",
                    )
                })?
                .join("/");
            let root_handle = open_directory_handle(&self.root).map_err(read_error)?;
            let parent_handle = open_directory_handle(&parent_path).map_err(read_error)?;
            let authority = FileOperationAuthority {
                service_epoch: service.epoch,
                root: windows_identity(&root_handle).map_err(read_error)?,
                parent: windows_identity(&parent_handle).map_err(read_error)?,
                parent_relative,
            };
            authority.validate()?;
            Ok(FileCreateGrant {
                service_id: service,
                workspace,
                root_path: self.root.clone(),
                parent_path,
                _parent_handle: parent_handle,
                authority,
            })
        }
    }
}

impl FileCreateGrant {
    pub fn authority(&self) -> &FileOperationAuthority {
        &self.authority
    }

    pub fn intent(
        &self,
        operation: FileOperationId,
        kind: FileCreateKind,
        name: String,
    ) -> Result<FileOperationIntent, BackendError> {
        let intent = FileOperationIntent {
            key: FileOperationKey {
                backend: self.workspace.backend.clone(),
                workspace: self.workspace.workspace.clone(),
                operation,
            },
            authority: self.authority.clone(),
            kind,
            name,
        };
        intent.validate()?;
        Ok(intent)
    }

    pub fn execute(
        self,
        mut lease: FileOperationLease,
        current_service: &ServiceId,
    ) -> Result<FileOperationRecord, BackendError> {
        let original = record(&lease)?;
        let expected = self.intent(
            original.intent.key.operation.clone(),
            original.intent.kind,
            original.intent.name.clone(),
        )?;
        if original.intent != expected {
            return Err(failure(
                ErrorCode::Conflict,
                "live directory grant does not match the immutable original",
            ));
        }
        if !matches!(original.status, FileOperationStatus::Prepared) {
            return Err(failure(
                ErrorCode::UnknownOutcome,
                "original operation is query only; do not execute again",
            ));
        }
        if current_service != &self.service_id {
            lease.refuse(
                FileOperationRefusal::StaleAuthority,
                "captured daemon authority has been replaced".into(),
            )?;
            return record(&lease);
        }
        #[cfg(not(windows))]
        {
            lease.refuse(
                FileOperationRefusal::Unsupported,
                "live exclusive create is unsupported on this platform".into(),
            )?;
            return record(&lease);
        }
        #[cfg(windows)]
        {
            if !verify_directory(&self.root_path, self.authority.root)
                || !verify_directory(&self.parent_path, self.authority.parent)
            {
                lease.refuse(
                    FileOperationRefusal::StaleAuthority,
                    "captured root or parent directory was replaced".into(),
                )?;
                return record(&lease);
            }
            lease.begin()?;
            if !verify_directory(&self.root_path, self.authority.root)
                || !verify_directory(&self.parent_path, self.authority.parent)
            {
                lease.refuse(
                    FileOperationRefusal::StaleAuthority,
                    "captured directory changed before the exclusive effect".into(),
                )?;
                return record(&lease);
            }
            let target = self.parent_path.join(&original.intent.name);
            let is_directory = original.intent.kind == FileCreateKind::Directory;
            let outcome = if is_directory {
                fs::create_dir(&target).and_then(|()| {
                    let handle = open_directory_handle(&target)?;
                    let entry = windows_identity(&handle)?;
                    Ok((None, entry))
                })
            } else {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)
                    .and_then(|file| {
                        let entry = windows_identity(&file)?;
                        Ok((Some(file), entry))
                    })
            };
            let (file, entry) = match outcome {
                Ok(created) => created,
                Err(error) => {
                    let refusal = match error.kind() {
                        io::ErrorKind::AlreadyExists => Some(FileOperationRefusal::Collision),
                        io::ErrorKind::PermissionDenied => Some(FileOperationRefusal::Denied),
                        io::ErrorKind::NotFound => Some(FileOperationRefusal::StaleAuthority),
                        _ => None,
                    };
                    if let Some(reason) = refusal {
                        lease.refuse(reason, detail("exclusive create was refused", error))?;
                    } else {
                        lease.unknown(detail("exclusive create outcome is uncertain", error))?;
                    }
                    return record(&lease);
                }
            };
            let confirm = (|| -> io::Result<FileObjectIdentity> {
                if let Some(file) = file {
                    file.sync_all()?;
                }
                if !verify_directory(&self.root_path, self.authority.root)
                    || !verify_directory(&self.parent_path, self.authority.parent)
                {
                    return Err(io::Error::other(
                        "captured root or parent changed after creation",
                    ));
                }
                let present = if is_directory {
                    let handle = open_directory_handle(&target)?;
                    windows_identity(&handle)?
                } else {
                    let handle = fs::OpenOptions::new().read(true).open(&target)?;
                    windows_identity(&handle)?
                };
                if present != entry {
                    return Err(io::Error::other(
                        "created entry was replaced before receipt",
                    ));
                }
                Ok(entry)
            })();
            match confirm {
                Ok(entry) => lease.complete(entry).map_err(|error| {
                    failure(
                        ErrorCode::UnknownOutcome,
                        detail(
                            "created entry receipt durability is uncertain; inspect the original",
                            error,
                        ),
                    )
                })?,
                Err(error) => lease.unknown(detail(
                    "created entry outcome is uncertain; do not replay",
                    error,
                ))?,
            }
            record(&lease)
        }
    }
}

#[cfg(windows)]
fn open_directory_handle(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

#[cfg(windows)]
fn verify_directory(path: &Path, expected: FileObjectIdentity) -> bool {
    open_directory_handle(path)
        .and_then(|handle| windows_identity(&handle))
        .is_ok_and(|current| current == expected)
}

#[cfg(windows)]
fn windows_identity(file: &fs::File) -> io::Result<FileObjectIdentity> {
    use std::os::windows::io::AsRawHandle as _;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(
            file: *mut core::ffi::c_void,
            info: *mut ByHandleFileInformation,
        ) -> i32;
    }

    let mut info = MaybeUninit::<ByHandleFileInformation>::zeroed();
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    let file_index = (u64::from(info.file_index_high) << 32) | u64::from(info.file_index_low);
    Ok(FileObjectIdentity::Windows {
        volume: info.volume_serial_number,
        file_index,
    })
}

fn record(lease: &FileOperationLease) -> Result<FileOperationRecord, BackendError> {
    lease.record()?.cloned().ok_or_else(|| {
        failure(
            ErrorCode::NotFound,
            "original file operation is not recorded",
        )
    })
}
fn read_error(error: io::Error) -> BackendError {
    failure(ErrorCode::ReadFailed, error)
}
fn failure(code: ErrorCode, detail: impl Display) -> BackendError {
    BackendError::new(code, format!("live file create: {detail}"))
}
fn detail(context: &str, error: impl Display) -> String {
    let mut value = format!("{context}: {error}");
    let mut end = value.len().min(4096);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value.truncate(end);
    value
}
