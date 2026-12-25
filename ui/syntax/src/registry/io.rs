//! Bounded resource reads, directory discovery and the atomic import of one
//! user resource file.
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use super::Sources;

const RESOURCE_LIMIT: u64 = 2 * 1024 * 1024;

/// Bounded reads shared by discovery and import; checks the opened file.
fn read_resource(path: &Path) -> Result<String, String> {
    let file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > RESOURCE_LIMIT {
        return Err(format!(
            "{}: resource must be a regular file up to 2 MiB",
            path.display()
        ));
    }
    let mut source = String::new();
    file.take(RESOURCE_LIMIT + 1)
        .read_to_string(&mut source)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if source.len() as u64 > RESOURCE_LIMIT {
        return Err(format!("{}: resource exceeded 2 MiB", path.display()));
    }
    Ok(source)
}

pub(super) fn discover(directory: &Path) -> Result<(Sources, Sources), String> {
    let mut syntax = Sources::new();
    let mut themes = Sources::new();
    if !directory.exists() {
        return Ok((syntax, themes));
    }
    let mut pending = vec![(directory.to_owned(), 0)];
    let mut total_bytes = 0;
    let mut count = 0;
    while let Some((dir, depth)) = pending.pop() {
        if depth > 8 {
            return Err("Resource directory exceeds eight levels".into());
        }
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            count += 1;
            if count > 1024 {
                return Err("Resource directory exceeds 1024 entries".into());
            }
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                pending.push((entry.path(), depth + 1));
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let path = entry.path();
            let target = match path.extension().and_then(|e| e.to_str()) {
                Some("sublime-syntax") => &mut syntax,
                Some("tmTheme") => &mut themes,
                _ => continue,
            };
            let source = read_resource(&path)?;
            total_bytes += source.len();
            if total_bytes > 32 * 1024 * 1024 {
                return Err("Resource directory exceeds 32 MiB".into());
            }
            target.insert(
                path.strip_prefix(directory)
                    .map_err(|e| e.to_string())?
                    .to_owned(),
                source,
            );
        }
    }
    Ok((syntax, themes))
}

/// Import on the background executor, then request a reload. Writes resource
/// files only; the accepted registry remains intact until validation succeeds.
pub fn import_file(source: &Path, directory: &Path) -> Result<PathBuf, String> {
    let extension = source
        .extension()
        .and_then(|e| e.to_str())
        .ok_or("Resource has no extension")?;
    if !matches!(extension, "sublime-syntax" | "tmTheme") {
        return Err("Expected .sublime-syntax or .tmTheme".into());
    }
    let contents = read_resource(source)?;
    let name = source.file_name().ok_or("Resource has no filename")?;
    fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let destination = directory.join(name);
    // The worker is serial. A non-resource staging extension is never discovered.
    let temporary = tempfile_name(&destination);
    let mut created = false;
    let result = (|| {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|e| e.to_string())?;
        created = true;
        file.write_all(contents.as_bytes())
            .map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        fs::rename(&temporary, &destination).map_err(|e| e.to_string())?;
        Ok(destination)
    })();
    if result.is_err() && created {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn tempfile_name(destination: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    destination.with_extension(format!(
        "morino-import-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}
