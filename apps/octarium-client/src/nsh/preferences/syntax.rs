//! Platform file picker for syntax resource imports.
use std::{future::Future, path::PathBuf, pin::Pin};

use nsh_core::file_dialog::{FileFilter, OpenDialog};

pub(super) fn pick_resource(
    label: String,
) -> Pin<Box<dyn Future<Output = Result<Option<PathBuf>, String>>>> {
    Box::pin(async move {
        let paths = nsh_core::element::pick_paths(
            OpenDialog::files()
                .filter(FileFilter::new(
                    label.clone(),
                    ["tmTheme", "sublime-syntax"],
                ))
                .button_label(label),
        )
        .await?;
        Ok(paths.and_then(|paths| paths.into_iter().next()))
    })
}
