//! Clipboard paste for the in-tree NSH terminal grid.
//!
//! The NSH terminal component reports only text pastes through its `on_paste`
//! event, so the grid claims Cmd+V itself: clipboard images and files become
//! one path or plain-text payload, sent through the same bounded paste channel
//! as the app's own paste events.

use std::path::PathBuf;
use std::time::SystemTime;

use nsh_core::access::file_url_path;
use nsh_core::element::{ClipboardImage, clipboard_files, clipboard_image, clipboard_text};
use nsh_core::platform::clipboard::decode_data_uri;

use crate::image_paste;
use crate::view::protocol;

enum FileImage {
    NotImage,
    Pasted(PathBuf),
    Failed,
}

fn file_paths(urls: &[String]) -> Vec<PathBuf> {
    urls.iter().filter_map(|url| file_url_path(url)).collect()
}

fn image_file_paste(paths: &[PathBuf], now: SystemTime) -> FileImage {
    let Some(source) = paths.iter().find(|path| image_paste::is_image(path)) else {
        return FileImage::NotImage;
    };
    match image_paste::copy_from(source, now) {
        Some(path) => FileImage::Pasted(path),
        None => FileImage::Failed,
    }
}

fn quoted_files(paths: &[PathBuf]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    Some(
        paths
            .iter()
            .map(|path| image_paste::quote(path))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn image_from_data_uri(uri: &str, now: SystemTime) -> Option<PathBuf> {
    let max_uri = image_paste::MAX_ENCODED.div_ceil(3) * 4 + 128;
    if uri.is_empty() || uri.len() > max_uri {
        return None;
    }
    let (mime, bytes) = decode_data_uri(uri)?;
    image_paste::write_image(&bytes, mime, now)
}

fn raw_image_paste(image: &ClipboardImage, now: SystemTime) -> Option<String> {
    image_from_data_uri(&image.url, now).map(|path| image_paste::quote(&path))
}

fn bounded(text: String) -> Option<String> {
    (!text.is_empty() && text.len() <= protocol::MAX_PASTE).then_some(text)
}

pub(super) async fn read_clipboard_paste() -> Option<String> {
    let files = file_paths(&clipboard_files().await);
    let now = SystemTime::now();
    match image_file_paste(&files, now) {
        FileImage::Pasted(path) => return bounded(image_paste::quote(&path)),
        FileImage::Failed => return quoted_files(&files).and_then(bounded),
        FileImage::NotImage => {}
    }
    if let Some(image) = clipboard_image().await
        && let Some(text) = raw_image_paste(&image, now)
    {
        return bounded(text);
    }
    if let Some(text) = quoted_files(&files) {
        return bounded(text);
    }
    bounded(clipboard_text().await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn stamp(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn clipboard_file_urls_become_local_paths() {
        let paths = file_paths(&[
            "file:///tmp/a%20b.png".to_owned(),
            "https://example.com/a.png".to_owned(),
            "file://localhost/tmp/c.png".to_owned(),
        ]);
        assert_eq!(
            paths,
            [PathBuf::from("/tmp/a b.png"), PathBuf::from("/tmp/c.png")]
        );
    }

    #[test]
    fn quoted_files_keep_each_pasted_path_one_argument() {
        let paths = [PathBuf::from("/tmp/a b.png"), PathBuf::from("/tmp/a'b.png")];
        assert_eq!(
            quoted_files(&paths).as_deref(),
            Some("'/tmp/a b.png'\n'/tmp/a'\\''b.png'")
        );
        assert_eq!(quoted_files(&[]), None);
    }

    #[test]
    fn an_image_file_is_copied_before_other_clipboard_formats() {
        let source_directory = std::env::temp_dir().join("octarium paste source");
        std::fs::create_dir_all(&source_directory).unwrap();
        let source = source_directory.join("source image.png");
        std::fs::write(&source, b"png bytes").unwrap();
        match image_file_paste(&[source.clone()], stamp(3)) {
            FileImage::Pasted(path) => {
                assert_eq!(std::fs::read(&path).unwrap(), b"png bytes");
                assert_eq!(path.extension().and_then(|e| e.to_str()), Some("png"));
                assert!(!path.to_string_lossy().contains(' '));
                let _ = std::fs::remove_file(path);
            }
            _ => panic!("an image file must be pasted as a copied path"),
        }
        assert!(matches!(
            image_file_paste(&[PathBuf::from("/tmp/notes.txt")], stamp(4)),
            FileImage::NotImage
        ));
        let _ = std::fs::remove_file(source);
        let _ = std::fs::remove_dir(&source_directory);
    }

    #[test]
    fn a_raw_clipboard_image_keeps_its_encoded_type() {
        let path = image_from_data_uri("data:image/jpeg;base64,cG5n", stamp(5)).expect("jpeg");
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("jpg"));
        assert_eq!(std::fs::read(&path).unwrap(), b"png");
        let _ = std::fs::remove_file(path);
        assert!(image_from_data_uri("data:image/tiff;base64,cG5n", stamp(6)).is_none());
        assert!(image_from_data_uri("not a data uri", stamp(6)).is_none());
    }

    #[test]
    fn pasted_payloads_stay_within_the_terminal_paste_limit() {
        assert_eq!(bounded(String::new()), None);
        assert_eq!(bounded("a".repeat(protocol::MAX_PASTE + 1)), None);
        assert_eq!(
            bounded("a".repeat(protocol::MAX_PASTE)),
            Some("a".repeat(protocol::MAX_PASTE))
        );
    }
}
