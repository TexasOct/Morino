//! Cross-OS path manipulation for remote daemon paths.
//!
//! A client on macOS, Linux, iOS, or Android may inspect workspaces hosted on a
//! Windows daemon (and vice versa). `std::path::Path` uses only the client's
//! native separator rules, so remote paths are classified and manipulated as
//! text here.

/// Returns true when `path` uses Windows path conventions (drive letter, UNC
/// prefix, verbatim prefix, or backslash separators).
pub fn is_windows_style(path: &str) -> bool {
    starts_with_drive(path) || path.starts_with(r"\\") || path.contains('\\')
}

/// Returns true when `path` is absolute under either POSIX or Windows rules.
pub fn is_remote_absolute(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with('\\') {
        return true;
    }
    let bytes = path.as_bytes();
    starts_with_drive(path) && (bytes.len() == 2 || matches!(bytes[2], b'/' | b'\\'))
}

/// Preferred separator character for `path`.
pub fn separator_for(path: &str) -> char {
    if is_windows_style(path) { '\\' } else { '/' }
}

/// Splits `path` into `(parent, file_name)` using the path's own OS rules.
/// Root paths return `(None, None)`.
pub fn remote_parent_and_name(path: &str) -> (Option<String>, Option<String>) {
    let windows = is_windows_style(path);
    let root_len = root_prefix_len(path, windows);
    let trimmed = trim_trailing_seps(path, root_len);
    if trimmed.len() <= root_len {
        return (None, None);
    }
    let rest = &trimmed[root_len..];
    let last_sep = if windows {
        rest.rfind(['\\', '/'])
    } else {
        rest.rfind('/')
    };
    match last_sep {
        Some(offset) => {
            let split = root_len + offset;
            let parent = if split <= root_len {
                trimmed[..root_len].to_owned()
            } else {
                trimmed[..split].to_owned()
            };
            let name = trimmed[split + 1..].to_owned();
            (Some(parent), (!name.is_empty()).then_some(name))
        }
        None => {
            let parent = (root_len > 0).then(|| trimmed[..root_len].to_owned());
            let name = rest.to_owned();
            (parent, (!name.is_empty()).then_some(name))
        }
    }
}

/// Joins `base` and `relative` using `separator_for(base)` without duplicating
/// separators. Returns `base` unchanged when `relative` is empty or `"."`.
pub fn remote_join(base: &str, relative: &str) -> String {
    if relative.is_empty() || relative == "." {
        return base.to_owned();
    }
    let sep = separator_for(base);
    let rel_parts: Vec<&str> = relative
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if rel_parts.is_empty() {
        return base.to_owned();
    }
    let joined_rel = rel_parts.join(&sep.to_string());
    if base.is_empty() {
        return joined_rel;
    }
    if base.ends_with('/') || base.ends_with('\\') {
        format!("{base}{joined_rel}")
    } else {
        format!("{base}{sep}{joined_rel}")
    }
}

/// Normalizes `.` and `..` segments across both `/` and `\` while preserving
/// any root prefix (`/`, `C:\`, `C:/`, `\\server\share\`).
/// Returns `None` if `..` traverses above the root (or above a relative base).
pub fn remote_normalize(path: &str) -> Option<String> {
    let windows = is_windows_style(path);
    let sep = if windows { '\\' } else { '/' };
    let root_len = root_prefix_len(path, windows);
    let (prefix, rest) = path.split_at(root_len);
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split(if windows {
        &['/', '\\'][..]
    } else {
        &['/'][..]
    }) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            parts.pop()?;
        } else {
            parts.push(part);
        }
    }
    let mut out = if prefix.is_empty() {
        String::new()
    } else if windows && prefix.starts_with(r"\\") {
        let trimmed = prefix.trim_end_matches(['\\', '/']);
        if parts.is_empty() {
            trimmed.to_owned()
        } else {
            format!("{trimmed}{sep}")
        }
    } else {
        prefix.to_owned()
    };
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            out.push(sep);
        }
        out.push_str(part);
    }
    Some(out)
}

/// Normalizes both `path` and `root`, strips `root` if `path` lies inside it
/// (comparing Windows drive letters case-insensitively and treating `/` and
/// `\` equivalently), and returns the relative path joined with `'/'`.
pub fn remote_strip_prefix(path: &str, root: &str) -> Option<String> {
    let norm_path = remote_normalize(path)?;
    let norm_root = remote_normalize(root)?;
    let windows = is_windows_style(&norm_path) || is_windows_style(&norm_root);
    let path_root_len = root_prefix_len(&norm_path, windows);
    let root_root_len = root_prefix_len(&norm_root, windows);
    let (path_prefix, path_rest) = norm_path.split_at(path_root_len);
    let (root_prefix, root_rest) = norm_root.split_at(root_root_len);
    if !prefixes_match(path_prefix, root_prefix, windows) {
        return None;
    }
    let seps = if windows {
        &['/', '\\'][..]
    } else {
        &['/'][..]
    };
    let path_parts: Vec<&str> = path_rest.split(seps).filter(|s| !s.is_empty()).collect();
    let root_parts: Vec<&str> = root_rest.split(seps).filter(|s| !s.is_empty()).collect();
    if path_parts.len() < root_parts.len() {
        return None;
    }
    if path_parts[..root_parts.len()] != root_parts[..] {
        return None;
    }
    Some(path_parts[root_parts.len()..].join("/"))
}

/// Quotes a remote path for a shell matching the path's OS conventions.
pub fn quote_for_shell(path: &str) -> String {
    if is_windows_style(path) {
        if !path.is_empty()
            && path.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '\\' | '/' | ':' | '.' | '_' | '-' | '+')
            })
        {
            return path.to_owned();
        }
        format!("\"{}\"", path.replace('"', r#"\""#))
    } else {
        if !path.is_empty()
            && path
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+'))
        {
            return path.to_owned();
        }
        format!("'{}'", path.replace('\'', r"'\''"))
    }
}

fn starts_with_drive(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn root_prefix_len(path: &str, windows: bool) -> usize {
    if windows {
        if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
            return unc_prefix_len(r"\\?\UNC\".len(), rest);
        }
        if let Some(rest) = path.strip_prefix(r"\\?\") {
            let bytes = rest.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                let base = r"\\?\".len() + 2;
                return if bytes.get(2).is_some_and(|b| matches!(*b, b'\\' | b'/')) {
                    base + 1
                } else {
                    base
                };
            }
            return r"\\?\".len();
        }
        if let Some(rest) = path.strip_prefix(r"\\") {
            return unc_prefix_len(2, rest);
        }
        if starts_with_drive(path) {
            return if path
                .as_bytes()
                .get(2)
                .is_some_and(|b| matches!(*b, b'\\' | b'/'))
            {
                3
            } else {
                2
            };
        }
        if path.starts_with(['\\', '/']) {
            return 1;
        }
        0
    } else if path.starts_with('/') {
        1
    } else {
        0
    }
}

fn unc_prefix_len(prefix_len: usize, rest: &str) -> usize {
    let mut consumed = 0usize;
    let mut parts = 0usize;
    for segment in rest.split_inclusive(['\\', '/']) {
        let bare = segment.trim_end_matches(['\\', '/']);
        if bare.is_empty() {
            consumed += segment.len();
            continue;
        }
        consumed += segment.len();
        parts += 1;
        if parts == 2 {
            return prefix_len + consumed;
        }
    }
    prefix_len + rest.len()
}

fn trim_trailing_seps(path: &str, root_len: usize) -> &str {
    let mut end = path.len();
    while end > root_len {
        match path.as_bytes()[end - 1] {
            b'/' | b'\\' => end -= 1,
            _ => break,
        }
    }
    &path[..end]
}

fn prefixes_match(left: &str, right: &str, windows: bool) -> bool {
    if !windows {
        return left == right;
    }
    let norm = |value: &str| {
        value
            .replace('/', r"\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    norm(left) == norm(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_posix_and_windows_paths() {
        assert!(!is_windows_style("/Users/dev/repo"));
        assert!(is_remote_absolute("/Users/dev/repo"));
        assert!(!is_remote_absolute("src/lib.rs"));

        assert!(is_windows_style(r"C:\repo\app"));
        assert!(is_windows_style("C:/repo/app"));
        assert!(is_windows_style(r"\\server\share\repo"));
        assert!(is_windows_style(r"src\lib.rs"));
        assert!(is_remote_absolute(r"C:\repo\app"));
        assert!(is_remote_absolute("C:/repo/app"));
        assert!(is_remote_absolute("C:"));
        assert!(is_remote_absolute(r"\\server\share\repo"));
        assert!(!is_remote_absolute(r"src\lib.rs"));
    }

    #[test]
    fn splits_parent_and_name_for_posix_windows_and_unc() {
        assert_eq!(
            remote_parent_and_name("/repo/app"),
            (Some("/repo".into()), Some("app".into()))
        );
        assert_eq!(
            remote_parent_and_name("/repo/app/"),
            (Some("/repo".into()), Some("app".into()))
        );
        assert_eq!(
            remote_parent_and_name("/repo"),
            (Some("/".into()), Some("repo".into()))
        );
        assert_eq!(remote_parent_and_name("/"), (None, None));
        assert_eq!(
            remote_parent_and_name(r"C:\repo\app"),
            (Some(r"C:\repo".into()), Some("app".into()))
        );
        assert_eq!(
            remote_parent_and_name(r"C:\repo"),
            (Some(r"C:\".into()), Some("repo".into()))
        );
        assert_eq!(remote_parent_and_name(r"C:\"), (None, None));
        assert_eq!(
            remote_parent_and_name(r"\\server\share\repo\app"),
            (Some(r"\\server\share\repo".into()), Some("app".into()))
        );
        assert_eq!(remote_parent_and_name(r"\\server\share"), (None, None));
        assert_eq!(remote_parent_and_name("app"), (None, Some("app".into())));
    }

    #[test]
    fn joins_normalizes_and_strips_prefix_cross_os() {
        assert_eq!(remote_join("/repo", "src/lib.rs"), "/repo/src/lib.rs");
        assert_eq!(remote_join("/repo/", "./src/lib.rs"), "/repo/src/lib.rs");
        assert_eq!(remote_join("/repo", "."), "/repo");
        assert_eq!(remote_join(r"C:\repo", "src/lib.rs"), r"C:\repo\src\lib.rs");
        assert_eq!(
            remote_join(r"C:\repo\", r"src\lib.rs"),
            r"C:\repo\src\lib.rs"
        );

        assert_eq!(
            remote_normalize("/repo/src/../Cargo.toml"),
            Some("/repo/Cargo.toml".into())
        );
        assert_eq!(remote_normalize("/repo/../../escape"), None);
        assert_eq!(
            remote_normalize(r"C:\repo\src\..\Cargo.toml"),
            Some(r"C:\repo\Cargo.toml".into())
        );
        assert_eq!(remote_normalize(r"C:\repo\..\..\escape"), None);
        assert_eq!(
            remote_normalize(r"\\server\share\repo\.\src\lib.rs"),
            Some(r"\\server\share\repo\src\lib.rs".into())
        );

        assert_eq!(
            remote_strip_prefix(r"C:\repo\src\lib.rs", r"c:/repo/"),
            Some("src/lib.rs".into())
        );
        assert_eq!(remote_strip_prefix(r"C:\repo", r"C:\repo"), Some("".into()));
        assert_eq!(remote_strip_prefix(r"D:\other\file", r"C:\repo"), None);
        assert_eq!(
            remote_strip_prefix("/repo/src/lib.rs", "/repo"),
            Some("src/lib.rs".into())
        );
        assert_eq!(remote_strip_prefix("/other/src/lib.rs", "/repo"), None);
    }

    #[test]
    fn quotes_posix_and_windows_paths_appropriately() {
        assert_eq!(quote_for_shell("/tmp/a-b_c.png"), "/tmp/a-b_c.png");
        assert_eq!(quote_for_shell("/tmp/a b.png"), "'/tmp/a b.png'");
        assert_eq!(quote_for_shell("/tmp/a'b.png"), r"'/tmp/a'\''b.png'");
        assert_eq!(
            quote_for_shell(r"C:\Users\Me\AppData\Local\Temp\paste.png"),
            r"C:\Users\Me\AppData\Local\Temp\paste.png"
        );
        assert_eq!(
            quote_for_shell(r"C:\Users\My Name\paste.png"),
            r#""C:\Users\My Name\paste.png""#
        );
        assert_eq!(
            quote_for_shell(r#"C:\Users\a"b\paste.png"#),
            r#""C:\Users\a\"b\paste.png""#
        );
    }
}
