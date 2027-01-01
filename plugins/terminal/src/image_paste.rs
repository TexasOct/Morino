//! Clipboard image -> bounded temporary image path, the paste side channel.
//!
//! A terminal cannot hand pixels to an arbitrary program: there is no image in
//! the paste payload every reader understands. So an image paste writes one
//! bounded file and pastes its path, the same thing dropping that file on the
//! terminal does. Only a size check and one write happen here; nothing is read
//! back, decoded or remembered. Both the in-tree NSH grid and the native AppKit
//! grid share this side channel.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Largest encoded clipboard image this path accepts.
pub(crate) const MAX_ENCODED: usize = 8 << 20;
/// How many pasted images stay on disk. Older files are pruned by name.
const KEEP: usize = 16;

#[cfg(not(test))]
fn directory() -> PathBuf {
    std::env::temp_dir().join("morino-terminal-images")
}

#[cfg(test)]
fn directory() -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT_TEST_DIR: AtomicUsize = AtomicUsize::new(1);
    thread_local! {
        static DIR: PathBuf = {
            let id = NEXT_TEST_DIR.fetch_add(1, Ordering::Relaxed);
            std::env::temp_dir().join(format!(
                "morino-terminal-images-test-{}-{id}",
                std::process::id()
            ))
        };
    }
    DIR.with(Clone::clone)
}

/// The extension for an encoded image MIME type this path can hand on.
fn extension_for_mime(mime: &str) -> Option<&'static str> {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => Some("png"),
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        "image/bmp" => Some("bmp"),
        _ => None,
    }
}

/// Write one clipboard image as PNG and return its path, or `None` when it is
/// too large or cannot be written. A failed side channel never blocks the paste
/// of text that was not there anyway.
pub fn write(bytes: &[u8], now: SystemTime) -> Option<PathBuf> {
    write_image(bytes, "image/png", now)
}

/// Write one encoded clipboard image with the extension its MIME type names.
pub(crate) fn write_image(bytes: &[u8], mime: &str, now: SystemTime) -> Option<PathBuf> {
    if bytes.is_empty() || bytes.len() > MAX_ENCODED {
        return None;
    }
    let extension = extension_for_mime(mime)?;
    let directory = directory();
    fs::create_dir_all(&directory).ok()?;
    let stamp = now.duration_since(UNIX_EPOCH).ok()?.as_millis();
    let path = directory.join(format!("paste-{stamp:013}.{extension}"));
    fs::write(&path, bytes).ok()?;
    prune(&directory, KEEP);
    Some(path)
}

/// Copy an existing image into the same directory, keeping its extension.
///
/// A pasted path must survive being read as one argument: the source may live
/// under a directory with spaces (`.../Application Support/...`), which a program
/// splits at the space, and another app may clean its cache at any time. The copy
/// is bounded and already sized; nothing is decoded.
pub fn copy_from(source: &Path, now: SystemTime) -> Option<PathBuf> {
    let metadata = fs::metadata(source).ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_ENCODED as u64 {
        return None;
    }
    let directory = directory();
    fs::create_dir_all(&directory).ok()?;
    let stamp = now.duration_since(UNIX_EPOCH).ok()?.as_millis();
    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| {
            !extension.is_empty()
                && extension.len() <= 8
                && extension.chars().all(|c| c.is_ascii_alphanumeric())
        })
        .unwrap_or("png")
        .to_ascii_lowercase();
    let path = directory.join(format!("paste-{stamp:013}.{extension}"));
    fs::copy(source, &path).ok()?;
    prune(&directory, KEEP);
    Some(path)
}

/// Whether a path names an image this terminal can hand to a program as a file.
pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "tiff" | "tif" | "bmp" | "heic" | "avif"
            )
        })
}

/// Keep the newest `keep` files this module wrote. Anything else in the
/// directory is left alone: it belongs to someone else.
fn prune(directory: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut pastes: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("paste-"))
        })
        .map(|entry| entry.path())
        .collect();
    if pastes.len() <= keep {
        return;
    }
    pastes.sort();
    let stale = pastes.len() - keep;
    for path in pastes.into_iter().take(stale) {
        // A file another process already removed is not an error.
        if let Err(error) = fs::remove_file(&path)
            && error.kind() != ErrorKind::NotFound
        {
            return;
        }
    }
}

/// The MIME type for an image file path this terminal can stage.
pub fn mime_for_path(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()?
    {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

/// Read an encoded image file bounded by `MAX_ENCODED`.
pub(crate) fn read_bounded(path: &Path) -> Option<Vec<u8>> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_ENCODED as u64 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    (!bytes.is_empty() && bytes.len() <= MAX_ENCODED).then_some(bytes)
}

/// Quote a path for shell-like readers using the path's OS conventions.
pub fn quote(path: &Path) -> String {
    quote_remote(&path.to_string_lossy())
}

/// Quote a remote daemon path for shell-like readers (POSIX or Windows).
pub fn quote_remote(path: &str) -> String {
    morino_paths::remote::quote_for_shell(path)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn stamp(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn rejects_empty_and_oversized_payloads_without_writing() {
        assert!(write(&[], stamp(1)).is_none());
        assert!(write(&vec![0u8; MAX_ENCODED + 1], stamp(1)).is_none());
        assert!(write_image(b"png", "image/unknown", stamp(1)).is_none());
    }

    #[test]
    fn writes_encoded_images_with_their_own_extension() {
        let jpeg = write_image(b"jpeg", "image/jpeg", stamp(2)).expect("jpeg");
        assert_eq!(jpeg.extension().and_then(|e| e.to_str()), Some("jpg"));
        assert_eq!(fs::read(&jpeg).unwrap(), b"jpeg");
        let _ = fs::remove_file(jpeg);
    }

    #[test]
    fn keeps_the_newest_files_and_leaves_foreign_files_alone() {
        let before: Vec<PathBuf> = fs::read_dir(directory())
            .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).collect())
            .unwrap_or_default();
        let directory = directory();
        let foreign = directory.join("not-ours.png");
        fs::create_dir_all(&directory).unwrap();
        fs::write(&foreign, b"x").unwrap();
        for second in 1..=(KEEP as u64 + 4) {
            let path = write(b"png", stamp(second)).expect("write");
            assert!(path.exists());
        }
        let pastes: Vec<String> = fs::read_dir(&directory)
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
            .filter(|name| name.starts_with("paste-"))
            .collect();
        assert_eq!(pastes.len(), KEEP);
        assert!(foreign.exists(), "a foreign file is not pruned");
        // Cleanup only what this test created.
        for name in pastes {
            let path = directory.join(&name);
            if !before.contains(&path) {
                let _ = fs::remove_file(path);
            }
        }
        let _ = fs::remove_file(foreign);
    }

    #[test]
    fn a_copied_image_gets_a_path_no_program_has_to_quote() {
        // The source lives under a directory with spaces, like an image app's
        // clipboard cache ("Application Support/<app>/clipboard/file.png").
        let source_directory = std::env::temp_dir().join("morino paste source dir");
        fs::create_dir_all(&source_directory).unwrap();
        let source = source_directory.join("file copied by an app.png");
        fs::write(&source, b"png bytes").unwrap();
        let path = copy_from(&source, stamp(7)).expect("copy");
        assert_eq!(fs::read(&path).unwrap(), b"png bytes");
        assert_eq!(path.extension().unwrap(), "png");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(!name.contains(' '), "pasted name stays one word: {name}");
        assert_eq!(quote(&path), path.to_string_lossy(), "no quoting needed");
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&source);
        let _ = fs::remove_dir(&source_directory);
    }

    #[test]
    fn the_bound_copy_refuses_a_missing_or_oversized_source() {
        assert!(copy_from(Path::new("/nonexistent/morino.png"), stamp(9)).is_none());
        let big = std::env::temp_dir().join("morino-paste-oversized.png");
        fs::write(&big, vec![0u8; MAX_ENCODED + 1]).unwrap();
        assert!(copy_from(&big, stamp(10)).is_none());
        let _ = fs::remove_file(&big);
    }

    #[test]
    fn only_image_extensions_are_pasted_as_images() {
        assert!(is_image(Path::new("/a/b/clipboard.png")));
        assert!(is_image(Path::new("/a/b/PHOTO.JPEG")));
        assert!(!is_image(Path::new("/a/b/notes.txt")));
        assert!(!is_image(Path::new("/a/b/no-extension")));
    }

    #[test]
    fn quotes_only_paths_that_need_it() {
        assert_eq!(quote(Path::new("/tmp/a-b_c.png")), "/tmp/a-b_c.png");
        assert_eq!(quote(Path::new("/tmp/a b.png")), "'/tmp/a b.png'");
        assert_eq!(quote(Path::new("/tmp/a'b.png")), r"'/tmp/a'\''b.png'");
        assert_eq!(
            quote_remote(r"C:\Users\Me\AppData\Local\Temp\paste.png"),
            r"C:\Users\Me\AppData\Local\Temp\paste.png"
        );
        assert_eq!(
            quote_remote(r"C:\Users\My Name\paste.png"),
            r#""C:\Users\My Name\paste.png""#
        );
    }
}
