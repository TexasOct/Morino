use std::rc::Rc;

use octarium_i18n::{
    I18n,
    message::{MessageId, UiValue},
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
    let (id, args): (MessageId, Vec<(&'static str, UiValue)>) = match text {
        FilesText::EmptyFolder => (MessageId::FileEmptyFolder, vec![]),
        FilesText::Loading => (MessageId::FileLoading, vec![]),
        FilesText::FolderNotLoaded => (MessageId::FileFolderNotLoaded, vec![]),
        FilesText::LoadingFolder => (MessageId::FileLoadingFolder, vec![]),
        FilesText::UnsupportedFilename => (MessageId::FileUnsupportedFilename, vec![]),
        FilesText::UnsupportedFilenames(count) => (
            MessageId::FileUnsupportedFilenames,
            vec![("count", UiValue::Unsigned(count as u64))],
        ),
        FilesText::FilenameNotUtf8 => (MessageId::FileFilenameNotUtf8, vec![]),
        FilesText::SymbolicLink => (MessageId::FileSymbolicLink, vec![]),
        FilesText::Folder => (MessageId::FileFolder, vec![]),
        FilesText::PanelHeading => (MessageId::FilePanelHeading, vec![]),
        FilesText::OpenFile => (MessageId::FileOpenFile, vec![]),
        FilesText::AccessDenied => (MessageId::FileAccessDenied, vec![]),
        FilesText::FolderNotFound => (MessageId::FileFolderNotFound, vec![]),
        FilesText::MonitoringUnavailable(reason) => (
            MessageId::FileMonitoringUnavailable,
            vec![("reason", UiValue::Text(reason))],
        ),
        FilesText::FolderUnreadable(reason) => (
            MessageId::FileFolderUnreadable,
            vec![("reason", UiValue::Text(reason))],
        ),
    };
    i18n.tr(id, &args)
}
