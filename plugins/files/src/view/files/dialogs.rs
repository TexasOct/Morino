//! Copy and status rules for the file create/delete dialogs.
use crate::i18n::FilesMessage;

use super::FileCreateKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreateCopy {
    pub title: FilesMessage,
    pub placeholder: FilesMessage,
}

pub fn create_copy(kind: FileCreateKind) -> CreateCopy {
    if kind == FileCreateKind::Directory {
        CreateCopy {
            title: crate::i18n::FilesMessage::FileNewFolder,
            placeholder: crate::i18n::FilesMessage::FileCreateFolderPlaceholder,
        }
    } else {
        CreateCopy {
            title: crate::i18n::FilesMessage::FileNewFile,
            placeholder: crate::i18n::FilesMessage::FileCreateNamePlaceholder,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeleteCopy {
    pub title: FilesMessage,
    pub confirm: FilesMessage,
}

pub fn delete_copy(is_directory: bool) -> DeleteCopy {
    if is_directory {
        DeleteCopy {
            title: crate::i18n::FilesMessage::FileResourceDeleteFolderTitle,
            confirm: crate::i18n::FilesMessage::FileResourceDeleteFolderConfirm,
        }
    } else {
        DeleteCopy {
            title: crate::i18n::FilesMessage::FileResourceDeleteTitle,
            confirm: crate::i18n::FilesMessage::FileResourceDeleteConfirm,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteStatus {
    Pending,
    Failed(String),
    Idle,
}

pub fn delete_status(pending: bool, error: Option<&str>) -> DeleteStatus {
    if pending {
        DeleteStatus::Pending
    } else if let Some(reason) = error {
        DeleteStatus::Failed(reason.to_owned())
    } else {
        DeleteStatus::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_status_prefers_pending_then_failure() {
        assert_eq!(delete_status(true, Some("x")), DeleteStatus::Pending);
        assert_eq!(
            delete_status(false, Some("x")),
            DeleteStatus::Failed("x".into())
        );
        assert_eq!(delete_status(false, None), DeleteStatus::Idle);
    }

    #[test]
    fn create_and_delete_copy_follow_the_kind() {
        assert_eq!(
            create_copy(FileCreateKind::Directory).title,
            crate::i18n::FilesMessage::FileNewFolder
        );
        assert_eq!(
            delete_copy(true).confirm,
            crate::i18n::FilesMessage::FileResourceDeleteFolderConfirm
        );
    }
}
