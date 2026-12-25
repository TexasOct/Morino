//! Platform file picker for syntax resource imports.
use std::{future::Future, path::PathBuf, pin::Pin};

use nsh_core::file_dialog::FileFilter;

pub(crate) fn pick_resource(
    label: String,
) -> Pin<Box<dyn Future<Output = Result<Option<PathBuf>, String>>>> {
    Box::pin(async move {
        nsh_core::element::file_dialog()
            .filter(FileFilter::new(
                label.clone(),
                ["tmTheme", "sublime-syntax"],
            ))
            .button_label(label)
            .open_file()
            .await
    })
}
