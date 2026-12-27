use std::rc::Rc;

use morino_plugin_sdk::i18n::{
    I18n,
    message::{MessageRef, UiValue},
};
#[derive(Clone, Debug)]
pub enum FilesText {
    PanelHeading,
    EmptyFolder,
    Loading,
    FolderNotLoaded,
    LoadingFolder,
    UnsupportedFilename,
    UnsupportedFilenames(usize),
    FilenameNotUtf8,
    SymbolicLink,
    Folder,
    OpenFile,
    AccessDenied,
    FolderNotFound,
    FolderUnreadable(String),
    MonitoringUnavailable(String),
}
pub type FilesCopy = Rc<dyn Fn(FilesText) -> String>;
pub fn translate(i18n: &mut I18n, text: FilesText) -> String {
    crate::i18n::register();
    let (id, args): (MessageRef, Vec<(&'static str, UiValue)>) = match text {
        FilesText::EmptyFolder => (crate::i18n::FilesMessage::FileEmptyFolder.into(), vec![]),
        FilesText::Loading => (crate::i18n::FilesMessage::FileLoading.into(), vec![]),
        FilesText::FolderNotLoaded => (
            crate::i18n::FilesMessage::FileFolderNotLoaded.into(),
            vec![],
        ),
        FilesText::LoadingFolder => (crate::i18n::FilesMessage::FileLoadingFolder.into(), vec![]),
        FilesText::UnsupportedFilename => (
            crate::i18n::FilesMessage::FileUnsupportedFilename.into(),
            vec![],
        ),
        FilesText::UnsupportedFilenames(count) => (
            crate::i18n::FilesMessage::FileUnsupportedFilenames.into(),
            vec![("count", UiValue::Unsigned(count as u64))],
        ),
        FilesText::FilenameNotUtf8 => (
            crate::i18n::FilesMessage::FileFilenameNotUtf8.into(),
            vec![],
        ),
        FilesText::SymbolicLink => (crate::i18n::FilesMessage::FileSymbolicLink.into(), vec![]),
        FilesText::Folder => (crate::i18n::FilesMessage::FileFolder.into(), vec![]),
        FilesText::PanelHeading => (crate::i18n::FilesMessage::FilePanelHeading.into(), vec![]),
        FilesText::OpenFile => (crate::i18n::FilesMessage::FileOpenFile.into(), vec![]),
        FilesText::AccessDenied => (crate::i18n::FilesMessage::FileAccessDenied.into(), vec![]),
        FilesText::FolderNotFound => (crate::i18n::FilesMessage::FileFolderNotFound.into(), vec![]),
        FilesText::MonitoringUnavailable(reason) => (
            crate::i18n::FilesMessage::FileMonitoringUnavailable.into(),
            vec![("reason", UiValue::Text(reason))],
        ),
        FilesText::FolderUnreadable(reason) => (
            crate::i18n::FilesMessage::FileFolderUnreadable.into(),
            vec![("reason", UiValue::Text(reason))],
        ),
    };
    i18n.tr_ref(id, &args)
}
