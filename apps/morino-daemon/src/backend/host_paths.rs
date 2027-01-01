//! Daemon-owned directory browsing, folder creation, and git clone proxy
//! for the Add Project dialog.
//!
//! These operations intentionally expose only directory names/paths (never file
//! contents) and enforce bounded traversal, noise filtering, safe folder names,
//! and strict git URL validation.
use std::{
    collections::{HashSet, VecDeque},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime},
};

use morino_protocol::{OperationRequest, Outcome};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    host_paths::{
        MAX_HOST_DIRECTORY_LIMIT, MAX_HOST_DIRECTORY_QUERY_BYTES, WireHostBrowseDirectoriesRequest,
        WireHostBrowseDirectoriesResult, WireHostCloneRepositoryRequest,
        WireHostCloneRepositoryResult, WireHostCreateDirectoryRequest,
        WireHostCreateDirectoryResult, WireHostDirectoryEntry,
    },
    ids::WirePath,
};

use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

const COMMON_ROOTS: &[&str] = &[
    "Workspace",
    "workspace",
    "Projects",
    "projects",
    "Code",
    "Developer",
    "src",
    "repos",
];

const NOISE_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".git",
    ".hg",
    ".svn",
    "Library",
    "Applications",
    "Caches",
    ".cache",
    "build",
    "dist",
    "__pycache__",
    ".venv",
    ".cargo",
    ".rustup",
    ".nvm",
    ".next",
    ".nuxt",
    ".turbo",
    "Movies",
    "Music",
    "Pictures",
];

const BFS_MAX_DEPTH: usize = 3;
const BFS_MAX_VISITED: usize = 4_000;
const BFS_MAX_DURATION: Duration = Duration::from_millis(150);
const CLONE_TIMEOUT: Duration = Duration::from_secs(110);

pub(crate) fn browse_directories(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) =
        serde_json::from_value::<WireHostBrowseDirectoriesRequest>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid(
            "invalid host browse directories request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| {
            let home = resolve_home_dir()?;
            browse_directories_in(&home, &req.query, req.limit)
        }) {
        Ok(result) => completed(&result),
        Err(error) => failed(error),
    }
}

pub(crate) fn create_directory(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) =
        serde_json::from_value::<WireHostCreateDirectoryRequest>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid(
            "invalid host create directory request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| {
            let home = resolve_home_dir()?;
            create_directory_in(&home, &req.parent, &req.name)
        }) {
        Ok(result) => completed(&result),
        Err(error) => failed(error),
    }
}

pub(crate) fn clone_repository(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let Ok(req) =
        serde_json::from_value::<WireHostCloneRepositoryRequest>(request.arguments.clone())
    else {
        return failed(WireBackendError::invalid(
            "invalid host clone repository request",
        ));
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| {
            let home = resolve_home_dir()?;
            clone_repository_in(&home, &req.url, &req.parent, req.folder_name.as_deref())
        }) {
        Ok(result) => completed(&result),
        Err(error) => failed(error),
    }
}

fn resolve_home_dir() -> Result<PathBuf, WireBackendError> {
    let candidate = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .ok_or_else(|| {
            WireBackendError::new(
                WireErrorCode::ReadFailed,
                "could not resolve host home directory",
            )
        })?;
    fs::canonicalize(&candidate).or(Ok(candidate))
}

fn abbreviate_home(path: &Path, home: &Path) -> String {
    if path == home {
        return "~".to_owned();
    }
    if let Ok(rel) = path.strip_prefix(home) {
        let rel_text = rel.to_string_lossy().replace('\\', "/");
        if rel_text.is_empty() {
            return "~".to_owned();
        }
        return format!("~/{rel_text}");
    }
    path.to_string_lossy().into_owned()
}

fn default_parent_dir(home: &Path) -> PathBuf {
    for name in COMMON_ROOTS {
        let candidate = home.join(name);
        if candidate.is_dir() {
            return fs::canonicalize(&candidate).unwrap_or(candidate);
        }
    }
    home.to_path_buf()
}

fn expand_user_path(raw: &str, home: &Path) -> Result<PathBuf, WireBackendError> {
    if raw.chars().any(char::is_control) {
        return Err(WireBackendError::invalid(
            "path contains invalid control characters",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(WireBackendError::invalid("path is empty"));
    }
    if trimmed == "~" {
        return Ok(home.to_path_buf());
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return Ok(home.join(rest));
    }
    if trimmed.starts_with('~') {
        return Err(WireBackendError::invalid(
            "only current-user ~/ paths are supported",
        ));
    }
    if let Some(rest) = trimmed.strip_prefix("./") {
        return Ok(home.join(rest));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(WireBackendError::invalid(
            "path must be absolute or start with ~/",
        ));
    }
    Ok(path)
}

fn is_noise_dir(name: &str) -> bool {
    NOISE_DIRS.contains(&name)
}

fn is_git_repo(dir: &Path) -> bool {
    dir.join(".git").exists()
}

fn dir_name(path: &Path, home: &Path) -> String {
    if path == home
        && let Some(name) = home.file_name()
    {
        return name.to_string_lossy().into_owned();
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn make_entry(canonical: PathBuf, home: &Path) -> Option<WireHostDirectoryEntry> {
    let wire_path = WirePath::from_path(&canonical).ok()?;
    let display_path = abbreviate_home(&canonical, home);
    let name = dir_name(&canonical, home);
    let git = is_git_repo(&canonical);
    Some(WireHostDirectoryEntry {
        path: wire_path,
        display_path,
        name,
        is_git_repo: git,
    })
}

fn mtime(path: &Path) -> SystemTime {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn browse_directories_in(
    home: &Path,
    raw_query: &str,
    limit: u32,
) -> Result<WireHostBrowseDirectoriesResult, WireBackendError> {
    if raw_query.len() > MAX_HOST_DIRECTORY_QUERY_BYTES {
        return Err(WireBackendError::invalid("directory search query too long"));
    }
    if raw_query.chars().any(char::is_control) {
        return Err(WireBackendError::invalid(
            "directory search query contains control characters",
        ));
    }
    let home = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let limit = limit.clamp(1, MAX_HOST_DIRECTORY_LIMIT) as usize;
    let trimmed = raw_query.trim();
    let default_parent = default_parent_dir(&home);

    let entries = if trimmed.is_empty() {
        browse_empty_suggestions(&home, limit)
    } else if is_path_query(trimmed) {
        browse_path_query(&home, trimmed, limit)
    } else {
        browse_keyword_query(&home, trimmed, limit)
    };

    Ok(WireHostBrowseDirectoriesResult {
        schema: WIRE_SCHEMA_VERSION,
        home_dir: WirePath::from_path(&home)?,
        default_parent_dir: WirePath::from_path(&default_parent)?,
        entries,
    })
}

fn is_path_query(trimmed: &str) -> bool {
    trimmed == "~"
        || trimmed.starts_with('/')
        || trimmed.starts_with("~/")
        || trimmed.starts_with("./")
        || trimmed.contains('/')
}

fn browse_empty_suggestions(home: &Path, limit: usize) -> Vec<WireHostDirectoryEntry> {
    let mut seen = HashSet::new();
    let mut candidates: Vec<(bool, SystemTime, WireHostDirectoryEntry)> = Vec::new();
    if let Some(home_entry) = make_entry(home.to_path_buf(), home) {
        seen.insert(home.to_path_buf());
        candidates.push((false, mtime(home), home_entry));
    }
    for root_name in COMMON_ROOTS {
        let root = home.join(root_name);
        if !root.is_dir() {
            continue;
        }
        let Ok(read_dir) = fs::read_dir(&root) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.starts_with('.') || is_noise_dir(&name) {
                continue;
            }
            let path = entry.path();
            if !fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
                continue;
            }
            let canonical = fs::canonicalize(&path).unwrap_or(path);
            if !seen.insert(canonical.clone()) {
                continue;
            }
            let modified = mtime(&canonical);
            if let Some(item) = make_entry(canonical, home) {
                candidates.push((item.is_git_repo, modified, item));
            }
        }
    }
    candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.name.to_lowercase().cmp(&b.2.name.to_lowercase()))
            .then_with(|| a.2.display_path.cmp(&b.2.display_path))
    });
    candidates
        .into_iter()
        .take(limit)
        .map(|(_, _, item)| item)
        .collect()
}

fn browse_path_query(home: &Path, trimmed: &str, limit: usize) -> Vec<WireHostDirectoryEntry> {
    let trailing_slash = trimmed.ends_with('/');
    let Ok(expanded) = expand_user_path(trimmed, home) else {
        return Vec::new();
    };
    if trailing_slash {
        let Ok(target) = fs::canonicalize(&expanded) else {
            return Vec::new();
        };
        if !target.is_dir() {
            return Vec::new();
        }
        return list_child_directories(&target, home, "", false, limit);
    }

    let mut seen = HashSet::new();
    let mut ranked: Vec<(DirScore, WireHostDirectoryEntry)> = Vec::new();

    if expanded.is_dir() {
        let canonical = fs::canonicalize(&expanded).unwrap_or_else(|_| expanded.clone());
        if seen.insert(canonical.clone())
            && let Some(item) = make_entry(canonical, home)
        {
            ranked.push((
                DirScore {
                    tier: 0,
                    not_git: !item.is_git_repo,
                    sub_penalty: 0,
                    depth: 0,
                    path_len: item.display_path.len(),
                },
                item,
            ));
        }
    }

    let filter = expanded
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let show_hidden = filter.starts_with('.');
    if let Some(parent) = expanded.parent()
        && let Ok(parent_canonical) = fs::canonicalize(parent)
        && parent_canonical.is_dir()
    {
        let children = list_child_directories(&parent_canonical, home, filter, show_hidden, limit);
        for item in children {
            let path = item.path.to_path_buf();
            if !seen.insert(path) {
                continue;
            }
            let query_lower = filter.to_ascii_lowercase();
            if let Some(score) = score_directory(&query_lower, &item, 1) {
                ranked.push((score, item));
            }
        }
    }

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.display_path.cmp(&b.1.display_path))
    });
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, item)| item)
        .collect()
}

fn list_child_directories(
    dir: &Path,
    home: &Path,
    filter: &str,
    show_hidden: bool,
    limit: usize,
) -> Vec<WireHostDirectoryEntry> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let query_lower = filter.to_ascii_lowercase();
    let mut seen = HashSet::new();
    let mut out: Vec<(DirScore, WireHostDirectoryEntry)> = Vec::new();
    for entry in read_dir.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') && !show_hidden {
            continue;
        }
        if name == ".git" || name == ".hg" || name == ".svn" {
            continue;
        }
        let path = entry.path();
        // Allow symlinks resolving to directories when browsing an explicit path.
        if !fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let canonical = fs::canonicalize(&path).unwrap_or(path);
        if !seen.insert(canonical.clone()) {
            continue;
        }
        let Some(item) = make_entry(canonical, home) else {
            continue;
        };
        if query_lower.is_empty() {
            out.push((
                DirScore {
                    tier: 0,
                    not_git: false,
                    sub_penalty: 0,
                    depth: 0,
                    path_len: item.display_path.len(),
                },
                item,
            ));
        } else if let Some(score) = score_directory(&query_lower, &item, 0) {
            out.push((score, item));
        }
    }
    if query_lower.is_empty() {
        out.sort_by(|a, b| {
            a.1.name
                .to_lowercase()
                .cmp(&b.1.name.to_lowercase())
                .then_with(|| a.1.display_path.cmp(&b.1.display_path))
        });
    } else {
        out.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.display_path.cmp(&b.1.display_path))
        });
    }
    out.into_iter().take(limit).map(|(_, item)| item).collect()
}

fn browse_keyword_query(home: &Path, trimmed: &str, limit: usize) -> Vec<WireHostDirectoryEntry> {
    let query_lower = trimmed.to_ascii_lowercase();
    let show_hidden = trimmed.starts_with('.');
    let started = Instant::now();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut matched_paths: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();

    for root_name in COMMON_ROOTS {
        let root = home.join(root_name);
        if root.is_dir()
            && let Ok(canonical) = fs::canonicalize(&root)
            && visited_dirs.insert(canonical.clone())
        {
            queue.push_back((canonical, 0));
        }
    }
    if visited_dirs.insert(home.to_path_buf()) {
        queue.push_back((home.to_path_buf(), 0));
    }

    let mut visited_entries: usize = 0;
    let mut candidates: Vec<(DirScore, WireHostDirectoryEntry)> = Vec::new();
    while let Some((dir, depth)) = queue.pop_front() {
        if visited_entries >= BFS_MAX_VISITED || started.elapsed() >= BFS_MAX_DURATION {
            break;
        }
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<(String, PathBuf, fs::FileType)> = Vec::new();
        for entry in read_dir.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            children.push((name, entry.path(), ft));
        }
        children.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, path, ft) in children {
            visited_entries += 1;
            if visited_entries > BFS_MAX_VISITED || started.elapsed() >= BFS_MAX_DURATION {
                break;
            }
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            if name.starts_with('.') && !show_hidden {
                continue;
            }
            if is_noise_dir(&name) && name.to_ascii_lowercase() != query_lower {
                continue;
            }
            let canonical = path;
            if matched_paths.insert(canonical.clone())
                && let Some(item) = make_entry(canonical.clone(), home)
                && let Some(score) = score_directory(&query_lower, &item, depth + 1)
            {
                candidates.push((score, item));
            }
            if depth + 1 < BFS_MAX_DEPTH && visited_dirs.insert(canonical.clone()) {
                queue.push_back((canonical, depth + 1));
            }
        }
    }

    candidates.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.display_path.cmp(&b.1.display_path))
    });
    candidates
        .into_iter()
        .take(limit)
        .map(|(_, item)| item)
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct DirScore {
    tier: u8,
    not_git: bool,
    sub_penalty: u32,
    depth: usize,
    path_len: usize,
}

fn score_directory(
    query_lower: &str,
    item: &WireHostDirectoryEntry,
    depth: usize,
) -> Option<DirScore> {
    if query_lower.is_empty() {
        return Some(DirScore {
            tier: 0,
            not_git: !item.is_git_repo,
            sub_penalty: 0,
            depth,
            path_len: item.display_path.len(),
        });
    }
    let name_lower = item.name.to_ascii_lowercase();
    let path_lower = item.display_path.to_ascii_lowercase();
    let not_git = !item.is_git_repo;
    let path_len = item.display_path.len();

    if name_lower == query_lower {
        return Some(DirScore {
            tier: 0,
            not_git,
            sub_penalty: 0,
            depth,
            path_len,
        });
    }
    if name_lower.starts_with(query_lower) {
        return Some(DirScore {
            tier: 1,
            not_git,
            sub_penalty: name_lower.len().saturating_sub(query_lower.len()) as u32,
            depth,
            path_len,
        });
    }
    if let Some(pos) = name_lower.find(query_lower) {
        return Some(DirScore {
            tier: 2,
            not_git,
            sub_penalty: pos as u32,
            depth,
            path_len,
        });
    }
    if let Some(penalty) = fuzzy_subsequence_penalty(query_lower, &name_lower) {
        return Some(DirScore {
            tier: 3,
            not_git,
            sub_penalty: penalty,
            depth,
            path_len,
        });
    }
    if let Some(pos) = path_lower.find(query_lower) {
        return Some(DirScore {
            tier: 4,
            not_git,
            sub_penalty: pos as u32,
            depth,
            path_len,
        });
    }
    let penalty = fuzzy_subsequence_penalty(query_lower, &path_lower)?;
    Some(DirScore {
        tier: 5,
        not_git,
        sub_penalty: penalty,
        depth,
        path_len,
    })
}

fn fuzzy_subsequence_penalty(query_lower: &str, text_lower: &str) -> Option<u32> {
    let q_bytes = query_lower.as_bytes();
    let t_bytes = text_lower.as_bytes();
    let mut qi = 0usize;
    let mut prev_match: Option<usize> = None;
    let mut gaps: u32 = 0;
    let mut non_boundary_hits: u32 = 0;
    for (ti, &byte) in t_bytes.iter().enumerate() {
        if qi < q_bytes.len() && byte == q_bytes[qi] {
            if let Some(prev) = prev_match {
                gaps = gaps.saturating_add(ti.saturating_sub(prev + 1) as u32);
            } else {
                gaps = gaps.saturating_add(ti.min(255) as u32);
            }
            let at_boundary =
                ti == 0 || matches!(t_bytes[ti - 1], b'/' | b'_' | b'-' | b'.' | b' ');
            if !at_boundary && prev_match != Some(ti.saturating_sub(1)) {
                non_boundary_hits = non_boundary_hits.saturating_add(1);
            }
            prev_match = Some(ti);
            qi += 1;
            if qi == q_bytes.len() {
                break;
            }
        }
    }
    (qi == q_bytes.len()).then_some(gaps.saturating_mul(2).saturating_add(non_boundary_hits * 4))
}

fn validate_folder_name(raw: &str) -> Result<String, WireBackendError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(WireBackendError::invalid("folder name is empty"));
    }
    if name.len() > 255 {
        return Err(WireBackendError::invalid("folder name is too long"));
    }
    if name == "." || name == ".." {
        return Err(WireBackendError::invalid("invalid folder name"));
    }
    if name
        .chars()
        .any(|c| c == '/' || c == '\\' || c == '\0' || c.is_control())
    {
        return Err(WireBackendError::invalid(
            "folder name contains invalid characters",
        ));
    }
    Ok(name.to_owned())
}

fn create_directory_in(
    home: &Path,
    raw_parent: &str,
    raw_name: &str,
) -> Result<WireHostCreateDirectoryResult, WireBackendError> {
    let home = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let name = validate_folder_name(raw_name)?;
    let parent_expanded = expand_user_path(raw_parent, &home)?;
    let parent = fs::canonicalize(&parent_expanded).map_err(|error| {
        WireBackendError::new(
            WireErrorCode::NotFound,
            format!("parent directory not found: {error}"),
        )
    })?;
    if !parent.is_dir() {
        return Err(WireBackendError::invalid("parent path is not a directory"));
    }
    let target = parent.join(&name);
    if target.exists() || target.symlink_metadata().is_ok() {
        return Err(WireBackendError::new(
            WireErrorCode::Conflict,
            format!("folder `{name}` already exists"),
        ));
    }
    fs::create_dir(&target).map_err(|error| {
        WireBackendError::new(
            WireErrorCode::WriteFailed,
            format!("could not create directory: {error}"),
        )
    })?;
    let canonical = fs::canonicalize(&target).unwrap_or(target);
    let display_path = abbreviate_home(&canonical, &home);
    Ok(WireHostCreateDirectoryResult {
        schema: WIRE_SCHEMA_VERSION,
        path: WirePath::from_path(&canonical)?,
        display_path,
    })
}

fn validate_clone_url(raw: &str) -> Result<String, WireBackendError> {
    let url = raw.trim();
    if url.is_empty() || url.len() > 1024 {
        return Err(WireBackendError::invalid("invalid repository URL"));
    }
    if url.starts_with('-') || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(WireBackendError::invalid("invalid repository URL"));
    }
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("ext::") || lower.starts_with("file://") {
        return Err(WireBackendError::invalid(
            "unsupported repository URL scheme",
        ));
    }
    let supported_scheme = lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("ssh://")
        || lower.starts_with("git://");
    let scp_like = !url.contains("://")
        && url.split_once('@').is_some_and(|(user, rest)| {
            !user.is_empty()
                && rest
                    .split_once(':')
                    .is_some_and(|(host, path)| !host.is_empty() && !path.is_empty())
        });
    if !supported_scheme && !scp_like {
        return Err(WireBackendError::invalid(
            "repository URL must use https://, http://, ssh://, git://, or user@host:path",
        ));
    }
    Ok(url.to_owned())
}

fn derive_clone_folder_name(url: &str, explicit: Option<&str>) -> Result<String, WireBackendError> {
    if let Some(name) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return validate_folder_name(name);
    }
    let trimmed = url.trim_end_matches('/');
    let segment = trimmed
        .rsplit(['/', ':'])
        .next()
        .unwrap_or_default()
        .trim_end_matches(".git");
    validate_folder_name(segment)
}

const MAX_CLONE_STDERR_BYTES: usize = 64 * 1024;

fn drain_pipe_tail(mut reader: impl Read, max_bytes: usize) -> Vec<u8> {
    let mut tail = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if max_bytes == 0 {
                    continue;
                }
                if n >= max_bytes {
                    tail.clear();
                    tail.extend_from_slice(&buf[n - max_bytes..n]);
                } else {
                    let overflow = (tail.len() + n).saturating_sub(max_bytes);
                    if overflow > 0 {
                        tail.drain(..overflow);
                    }
                    tail.extend_from_slice(&buf[..n]);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    tail
}

fn clone_repository_in(
    home: &Path,
    raw_url: &str,
    raw_parent: &str,
    explicit_name: Option<&str>,
) -> Result<WireHostCloneRepositoryResult, WireBackendError> {
    let home = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let url = validate_clone_url(raw_url)?;
    let folder = derive_clone_folder_name(&url, explicit_name)?;
    let parent_expanded = expand_user_path(raw_parent, &home)?;
    let parent = fs::canonicalize(&parent_expanded).map_err(|error| {
        WireBackendError::new(
            WireErrorCode::NotFound,
            format!("parent directory not found: {error}"),
        )
    })?;
    if !parent.is_dir() {
        return Err(WireBackendError::invalid("parent path is not a directory"));
    }
    let target = parent.join(&folder);
    if target.exists() || target.symlink_metadata().is_ok() {
        return Err(WireBackendError::new(
            WireErrorCode::Conflict,
            format!("folder `{folder}` already exists"),
        ));
    }

    let mut child = Command::new("git")
        .arg("clone")
        .arg("--")
        .arg(&url)
        .arg(&target)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            WireBackendError::new(
                WireErrorCode::WriteFailed,
                format!("could not start git clone: {error}"),
            )
        })?;

    let stderr_handle = child
        .stderr
        .take()
        .map(|pipe| std::thread::spawn(move || drain_pipe_tail(pipe, MAX_CLONE_STDERR_BYTES)));

    let deadline = Instant::now() + CLONE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = stderr_handle {
                    let _ = handle.join();
                }
                return Err(WireBackendError::new(
                    WireErrorCode::DeadlineExceeded,
                    "git clone timed out",
                ));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = stderr_handle {
                    let _ = handle.join();
                }
                return Err(WireBackendError::new(
                    WireErrorCode::WriteFailed,
                    format!("git clone failed: {error}"),
                ));
            }
        }
    };
    let stderr_bytes = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
        let message = if stderr.is_empty() {
            format!("git clone exited with {status}")
        } else {
            stderr
                .lines()
                .last()
                .unwrap_or(&stderr)
                .chars()
                .take(240)
                .collect()
        };
        return Err(WireBackendError::new(WireErrorCode::WriteFailed, message));
    }

    let canonical = fs::canonicalize(&target).unwrap_or(target);
    let display_path = abbreviate_home(&canonical, &home);
    Ok(WireHostCloneRepositoryResult {
        schema: WIRE_SCHEMA_VERSION,
        path: WirePath::from_path(&canonical)?,
        display_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browse_empty_trailing_slash_and_keyword_modes_respect_filters() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        fs::create_dir_all(home.join("Workspace/Morino/.git")).unwrap();
        fs::create_dir_all(home.join("Workspace/IMSWeb")).unwrap();
        fs::create_dir_all(home.join("Workspace/.hidden-dir")).unwrap();
        fs::create_dir_all(home.join("Workspace/node_modules/pkg")).unwrap();
        fs::create_dir_all(home.join("Workspace/nested/virtio-gpu")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            home.join("Workspace/IMSWeb"),
            home.join("Workspace/ims-link"),
        )
        .unwrap();

        let empty = browse_directories_in(home, "", 20).unwrap();
        let names: Vec<_> = empty.entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"Morino"));
        assert!(names.contains(&"IMSWeb"));
        assert!(!names.contains(&".hidden-dir"));
        assert!(!names.contains(&"node_modules"));
        // Git repo ranks before non-git sibling.
        let morino_idx = names.iter().position(|n| *n == "Morino").unwrap();
        let ims_idx = names.iter().position(|n| *n == "IMSWeb").unwrap();
        assert!(morino_idx < ims_idx);

        let slash = browse_directories_in(home, "~/Workspace/", 20).unwrap();
        let slash_names: Vec<_> = slash.entries.iter().map(|e| e.name.as_str()).collect();
        assert!(slash_names.contains(&"Morino"));
        assert!(slash_names.contains(&"IMSWeb"));
        assert!(!slash_names.contains(&".hidden-dir"));

        let kw = browse_directories_in(home, "virtio", 20).unwrap();
        assert_eq!(kw.entries[0].name, "virtio-gpu");
        assert_eq!(kw.entries[0].display_path, "~/Workspace/nested/virtio-gpu");

        let hidden = browse_directories_in(home, "~/Workspace/.hid", 20).unwrap();
        assert!(hidden.entries.iter().any(|e| e.name == ".hidden-dir"));
    }

    #[test]
    fn create_directory_validates_name_and_refuses_conflicts() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        fs::create_dir_all(home.join("Workspace")).unwrap();

        let created = create_directory_in(home, "~/Workspace", "demo-app").unwrap();
        assert_eq!(created.display_path, "~/Workspace/demo-app");
        assert!(created.path.as_path().is_dir());

        let conflict = create_directory_in(home, "~/Workspace", "demo-app").unwrap_err();
        assert_eq!(conflict.code, WireErrorCode::Conflict);

        for bad in ["", "   ", ".", "..", "a/b", "a\\b", "bad\nname"] {
            assert!(
                create_directory_in(home, "~/Workspace", bad).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn clone_url_and_folder_name_validation_rejects_injection() {
        assert_eq!(
            validate_clone_url("https://github.com/TexasOct/Morino.git").unwrap(),
            "https://github.com/TexasOct/Morino.git"
        );
        assert_eq!(
            validate_clone_url("git@github.com:TexasOct/Morino.git").unwrap(),
            "git@github.com:TexasOct/Morino.git"
        );
        assert_eq!(
            derive_clone_folder_name("https://github.com/TexasOct/Morino.git", None).unwrap(),
            "Morino"
        );
        assert_eq!(
            derive_clone_folder_name("git@github.com:TexasOct/Morino.git", Some("custom")).unwrap(),
            "custom"
        );
        for bad in [
            "",
            "--upload-pack=evil",
            "ext::sh -c id",
            "file:///etc/passwd",
            "https://example.com/a b.git",
            "ftp://example.com/repo.git",
        ] {
            assert!(
                validate_clone_url(bad).is_err(),
                "expected {bad:?} rejected"
            );
        }
    }

    #[test]
    fn drain_pipe_tail_reads_past_pipe_buffer_and_keeps_tail_line() {
        let mut payload = vec![b'x'; 128 * 1024];
        payload.extend_from_slice(b"\nfatal: final clone error\n");
        let drained = drain_pipe_tail(std::io::Cursor::new(payload), 64 * 1024);
        assert_eq!(drained.len(), 64 * 1024);
        let text = String::from_utf8_lossy(&drained);
        assert_eq!(text.lines().last(), Some("fatal: final clone error"));
    }
}
