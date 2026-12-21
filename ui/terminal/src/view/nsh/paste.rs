//! Clipboard paste for the in-tree NSH terminal grid.
//!
//! The NSH terminal component reports only text pastes through its `on_paste`
//! event, so the grid claims Cmd+V itself: clipboard images and files are
//! staged on the daemon host (falling back locally only when unsupported by an
//! older local daemon) and sent through the same bounded paste channel as the
//! app's own paste events.

use std::{future::Future, path::PathBuf, pin::Pin, time::SystemTime};

use nsh_core::access::file_url_path;
use nsh_core::element::{ClipboardImage, clipboard_files, clipboard_image, clipboard_text};
use nsh_core::platform::clipboard::decode_data_uri;
use octarium_api::{BackendError, ErrorCode};

use crate::image_paste;
use crate::view::protocol;

enum FileImage {
    NotImage,
    Pasted(String),
    Failed,
}

fn file_paths(urls: &[String]) -> Vec<PathBuf> {
    urls.iter().filter_map(|url| file_url_path(url)).collect()
}

async fn image_file_paste<F>(paths: &[PathBuf], now: SystemTime, stage: &F) -> FileImage
where
    F: Fn(String, Vec<u8>) -> Pin<Box<dyn Future<Output = Result<String, BackendError>>>>,
{
    let Some(source) = paths.iter().find(|path| image_paste::is_image(path)) else {
        return FileImage::NotImage;
    };
    if let Some(mime) = image_paste::mime_for_path(source)
        && let Some(bytes) = image_paste::read_bounded(source)
    {
        match stage(mime.to_owned(), bytes).await {
            Ok(remote_path) => return FileImage::Pasted(image_paste::quote_remote(&remote_path)),
            Err(error) if error.code == ErrorCode::Unsupported => {
                return match image_paste::copy_from(source, now) {
                    Some(path) => FileImage::Pasted(image_paste::quote(&path)),
                    None => FileImage::Failed,
                };
            }
            Err(_) => return FileImage::Failed,
        }
    }
    FileImage::Failed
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

fn decode_clipboard_image_uri(uri: &str) -> Option<(String, Vec<u8>)> {
    let max_uri = image_paste::MAX_ENCODED.div_ceil(3) * 4 + 128;
    if uri.is_empty() || uri.len() > max_uri {
        return None;
    }
    let (mime, bytes) = decode_data_uri(uri)?;
    if bytes.is_empty() || bytes.len() > image_paste::MAX_ENCODED {
        return None;
    }
    Some((mime.to_owned(), bytes))
}

#[cfg(test)]
fn image_from_data_uri(uri: &str, now: SystemTime) -> Option<PathBuf> {
    let (mime, bytes) = decode_clipboard_image_uri(uri)?;
    image_paste::write_image(&bytes, &mime, now)
}

async fn raw_image_paste<F>(image: &ClipboardImage, now: SystemTime, stage: &F) -> Option<String>
where
    F: Fn(String, Vec<u8>) -> Pin<Box<dyn Future<Output = Result<String, BackendError>>>>,
{
    let (mime, bytes) = decode_clipboard_image_uri(&image.url)?;
    match stage(mime.clone(), bytes.clone()).await {
        Ok(remote_path) => Some(image_paste::quote_remote(&remote_path)),
        Err(error) if error.code == ErrorCode::Unsupported => {
            image_paste::write_image(&bytes, &mime, now).map(|path| image_paste::quote(&path))
        }
        Err(_) => None,
    }
}

fn bounded(text: String) -> Option<String> {
    (!text.is_empty() && text.len() <= protocol::MAX_PASTE).then_some(text)
}

pub(super) async fn read_clipboard_paste<F>(stage: F) -> Option<String>
where
    F: Fn(String, Vec<u8>) -> Pin<Box<dyn Future<Output = Result<String, BackendError>>>>,
{
    let files = file_paths(&clipboard_files().await);
    let now = SystemTime::now();
    match image_file_paste(&files, now, &stage).await {
        FileImage::Pasted(quoted) => return bounded(quoted),
        FileImage::Failed => return None,
        FileImage::NotImage => {}
    }
    if let Some(image) = clipboard_image().await {
        if let Some(text) = raw_image_paste(&image, now, &stage).await {
            return bounded(text);
        }
        if decode_clipboard_image_uri(&image.url).is_some() {
            return None;
        }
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
    fn an_image_file_stages_remotely_and_falls_back_only_when_unsupported() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        rt.block_on(async {
            let source_directory = std::env::temp_dir().join("octarium paste source");
            std::fs::create_dir_all(&source_directory).unwrap();
            let source = source_directory.join("source image.png");
            std::fs::write(&source, b"png bytes").unwrap();

            let remote_stage =
                |_mime: String,
                 _bytes: Vec<u8>|
                 -> Pin<Box<dyn Future<Output = Result<String, BackendError>>>> {
                    Box::pin(async { Ok(r"C:\Temp\remote paste.png".to_owned()) })
                };
            match image_file_paste(std::slice::from_ref(&source), stamp(3), &remote_stage).await {
                FileImage::Pasted(quoted) => {
                    assert_eq!(quoted, r#""C:\Temp\remote paste.png""#);
                }
                _ => panic!("expected staged remote path"),
            }

            let unsupported_stage =
                |_mime: String,
                 _bytes: Vec<u8>|
                 -> Pin<Box<dyn Future<Output = Result<String, BackendError>>>> {
                    Box::pin(async { Err(BackendError::new(ErrorCode::Unsupported, "old daemon")) })
                };
            match image_file_paste(std::slice::from_ref(&source), stamp(3), &unsupported_stage)
                .await
            {
                FileImage::Pasted(quoted) => {
                    assert!(quoted.ends_with(".png"));
                    let _ = std::fs::remove_file(quoted);
                }
                _ => panic!("expected local fallback on Unsupported"),
            }

            let offline_stage =
                |_mime: String,
                 _bytes: Vec<u8>|
                 -> Pin<Box<dyn Future<Output = Result<String, BackendError>>>> {
                    Box::pin(async { Err(BackendError::new(ErrorCode::Closed, "disconnected")) })
                };
            assert!(matches!(
                image_file_paste(std::slice::from_ref(&source), stamp(3), &offline_stage).await,
                FileImage::Failed
            ));

            assert!(matches!(
                image_file_paste(&[PathBuf::from("/tmp/notes.txt")], stamp(4), &remote_stage).await,
                FileImage::NotImage
            ));
            let _ = std::fs::remove_file(source);
            let _ = std::fs::remove_dir(&source_directory);
        });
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
