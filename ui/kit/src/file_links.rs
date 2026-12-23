use std::{
    ops::Range,
    path::{Component, Path, PathBuf},
    rc::Rc,
};

use nsh_core::element::SharedString;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTarget {
    pub original: String,
    pub path: PathBuf,
    pub line: Option<usize>,
    pub column: Option<usize>,
    /// A heading fragment belonging to the target document (`doc.md#section`).
    pub anchor: Option<String>,
}

pub type FileOpenSink = Rc<dyn Fn(&FileTarget) -> bool>;

pub type AnchorOpenSink = Rc<dyn Fn(&str) -> bool>;

#[derive(Clone)]
pub struct FileOpenHost {
    pub label: SharedString,
    pub open: FileOpenSink,
    pub anchor: Option<AnchorOpenSink>,
    /// Workspace-relative directory that resolves scheme-less Markdown links.
    /// `None` means the workspace root.
    pub base: Option<PathBuf>,
}

/// One destination after syntactic classification. The UI surface supplies the
/// directory (or document) needed to resolve a `File`/`Anchor` target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    External(String),
    File(FileTarget),
    Anchor(String),
    Copy,
}

fn valid_http_rest(rest: &str) -> bool {
    rest.strip_prefix("//")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .is_some_and(|host| !host.is_empty() && !host.contains(['\\', '@']))
}

fn split_scheme(raw: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = raw.split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic()
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    Some((scheme, rest))
}

/// Classify a link destination without touching the filesystem or host state.
///
/// Only explicit `http`/`https`/`mailto` schemes are external; local `file://`
/// URIs and path-shaped destinations are files; `#...` is an in-document
/// anchor; everything else stays a copy-only target. Unknown schemes never
/// fall back to local paths.
pub fn classify_link(raw: &str) -> LinkTarget {
    if raw.is_empty() || raw.len() > 12_288 || raw.chars().any(char::is_control) {
        return LinkTarget::Copy;
    }
    if let Some(fragment) = raw.strip_prefix('#') {
        return if fragment.is_empty()
            || fragment.contains('#')
            || fragment.chars().any(char::is_whitespace)
        {
            LinkTarget::Copy
        } else {
            LinkTarget::Anchor(fragment.to_owned())
        };
    }
    if let Some((scheme, rest)) = split_scheme(raw) {
        return match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" if !raw.chars().any(char::is_whitespace) && valid_http_rest(rest) => {
                LinkTarget::External(raw.to_owned())
            }
            "mailto"
                if !rest.is_empty()
                    && !rest.starts_with(['/', '\\'])
                    && !raw.chars().any(char::is_whitespace) =>
            {
                LinkTarget::External(raw.to_owned())
            }
            "file" => match parse_file_link(raw) {
                Some(target) if target.path.is_absolute() => LinkTarget::File(target),
                _ => LinkTarget::Copy,
            },
            _ => LinkTarget::Copy,
        };
    }
    let Some(target) = parse_file_target(raw) else {
        return LinkTarget::Copy;
    };
    if file_destination(raw, &target) {
        LinkTarget::File(target)
    } else {
        LinkTarget::Copy
    }
}

/// Whether a scheme-less destination has file-path evidence rather than being
/// arbitrary prose or a bare host-like token.
fn file_destination(raw: &str, target: &FileTarget) -> bool {
    if target.line.is_some()
        || target.column.is_some()
        || target.anchor.is_some()
        || target.path.is_absolute()
        || raw.starts_with("./")
        || raw.starts_with("../")
    {
        return true;
    }
    let Some(path) = target.path.to_str() else {
        return false;
    };
    if raw.starts_with("www.") {
        return false;
    }
    if path.contains('/') {
        return true;
    }
    // A single-component explicit link such as `README.md` is a local file;
    // arbitrary words (`whatever`) stay copy-only.
    path.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty()
            && !extension.is_empty()
            && extension.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

/// Resolve a relative file target against a workspace-relative base directory,
/// rejecting any lexical escape above that base.
pub fn resolve_file_at_base(target: &FileTarget, base: Option<&Path>) -> Option<FileTarget> {
    if target.path.is_absolute() {
        return Some(target.clone());
    }
    let Some(base) = base.filter(|base| !base.as_os_str().is_empty()) else {
        return Some(target.clone());
    };
    let mut normalized = PathBuf::new();
    for component in base.join(&target.path).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => normalized.push(part),
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if normalized.as_os_str().is_empty() {
        return None;
    }
    let mut resolved = target.clone();
    resolved.path = normalized;
    Some(resolved)
}

pub fn parse_file_target(target: &str) -> Option<FileTarget> {
    if target.is_empty()
        || target.len() > 12_288
        || target.starts_with(['#', '~'])
        || target.chars().any(char::is_control)
    {
        return None;
    }
    let mut path = target;
    let mut line = None;
    let mut column = None;
    let mut anchor = None;
    let has_fragment = path.contains('#');
    if let Some((head, fragment)) = path.split_once('#') {
        if fragment.is_empty() || fragment.contains('#') || fragment.chars().any(char::is_control) {
            return None;
        }
        if let Some(rest) = fragment.strip_prefix('L') {
            line = Some(positive_number(rest)?);
        } else {
            anchor = Some(fragment.to_owned());
        }
        path = head;
    }
    if !has_fragment
        && let Some((head, tail)) = path.rsplit_once(':')
        && let Some(number) = positive_number(tail)
    {
        line = Some(number);
        path = head;
        if let Some((head, tail)) = path.rsplit_once(':')
            && let Some(number) = positive_number(tail)
        {
            column = line;
            line = Some(number);
            path = head;
        }
    }
    // Other fragments and URL query syntax keep the Copy fallback.
    if path.is_empty()
        || path.len() > 4096
        || path.starts_with("//")
        || path.contains([':', '#', '?'])
    {
        return None;
    }
    Some(FileTarget {
        original: target.to_owned(),
        path: path.into(),
        line,
        column,
        anchor,
    })
}

fn positive_number(text: &str) -> Option<usize> {
    if text.bytes().all(|byte| byte.is_ascii_digit()) {
        text.parse::<usize>().ok().filter(|value| *value > 0)
    } else {
        None
    }
}

/// A local URI names a path on the file provider (the daemon), not an OS URL
/// to launch on the client. Reject foreign authorities and URI suffixes.
pub fn parse_file_link(target: &str) -> Option<FileTarget> {
    let Some(uri) = target.strip_prefix("file://") else {
        return parse_file_target(target);
    };
    let (uri, line) = if let Some((head, fragment)) = uri.split_once('#') {
        let rest = fragment.strip_prefix('L')?;
        (head, Some(positive_number(rest)?))
    } else {
        (uri, None)
    };
    let encoded = if uri.starts_with('/') {
        uri
    } else {
        uri.strip_prefix("localhost")?
    };
    if !encoded.starts_with('/')
        || encoded.starts_with("//")
        || encoded.len() > 12_288
        || encoded.contains(['#', '?'])
    {
        return None;
    }
    let mut bytes = encoded.bytes();
    let mut path = Vec::with_capacity(encoded.len());
    while let Some(byte) = bytes.next() {
        path.push(if byte == b'%' {
            let high = (bytes.next()? as char).to_digit(16)?;
            let low = (bytes.next()? as char).to_digit(16)?;
            (high * 16 + low) as u8
        } else {
            byte
        });
    }
    let path = String::from_utf8(path).ok()?;
    if path.len() > 4096 || path.starts_with("//") || path.chars().any(char::is_control) {
        return None;
    }
    Some(FileTarget {
        original: target.to_owned(),
        path: path.into(),
        line,
        column: None,
        anchor: None,
    })
}

/// Recognize a path-like token in prose or terminal output. This is deliberately
/// stricter than explicit link destinations; do not turn prose or URLs into paths.
pub fn file_token(token: &str) -> Option<Range<usize>> {
    if token.len() > 12_288 {
        return None;
    }
    let start = token.len()
        - token
            .trim_start_matches([
                '(', '[', '{', '<', '\'', '"', '`', '（', '【', '《', '「', '『', '“', '‘',
            ])
            .len();
    let text = token[start..].trim_end_matches([
        ')', ']', '}', '>', '\'', '"', '`', ',', '.', ';', '!', '，', '。', '；', '、', '！', '？',
        '：', '）', '】', '》', '」', '』', '”', '’',
    ]);
    // Whitespace isn't a reliable word boundary in CJK prose. Never link
    // across a sentence delimiter, even when a fragment looks like a filename.
    if text.contains([
        '，', '。', '；', '、', '！', '？', '：', '（', '）', '【', '】', '《', '》', '「', '」',
        '『', '』', '“', '”', '‘', '’',
    ]) {
        return None;
    }
    let target = parse_file_link(text)?;
    let path = target.path.to_str()?;
    if path.ends_with('/') || !path.contains('/') {
        return None;
    }
    if !target.path.is_absolute() && !path.starts_with("./") && !path.starts_with("../") {
        // A bare slash can be prose (e.g. 文件/文件夹 or and/or). Require
        // a location suffix or evidence in the final component, not a dot
        // elsewhere in the token.
        let name = target.path.file_name()?.to_str()?;
        if !path.chars().any(char::is_alphabetic)
            || (target.line.is_none()
                && target.anchor.is_none()
                && !name.rsplit_once('.').is_some_and(|(_, suffix)| {
                    !suffix.is_empty() && suffix.chars().all(char::is_alphanumeric)
                }))
        {
            return None;
        }
    }
    Some(start..start + text.len())
}

#[cfg(test)]
mod tests {
    //! Streaming file-target admission and positive line/column parsing.
    use std::path::Path;

    use super::{
        FileTarget, LinkTarget, classify_link, file_token, parse_file_link, parse_file_target,
        resolve_file_at_base,
    };

    #[test]
    fn stream_file_targets_keep_original_and_positive_locations() {
        for (source, path, line, column) in [
            ("src/go.mod", "src/go.mod", None, None),
            (
                "/project/src/go.mod:1",
                "/project/src/go.mod",
                Some(1),
                None,
            ),
            ("src/my file.rs:12:3", "src/my file.rs", Some(12), Some(3)),
            (
                "crates/domain/src/display.rs#L49",
                "crates/domain/src/display.rs",
                Some(49),
                None,
            ),
            ("/project/main.rs#L1", "/project/main.rs", Some(1), None),
        ] {
            let target = parse_file_target(source).unwrap();
            assert_eq!(target.original, source);
            assert_eq!(target.path.to_str(), Some(path));
            assert_eq!((target.line, target.column), (line, column));
            assert_eq!(target.anchor, None);
        }
        let anchored = parse_file_target("docs/guide.md#Section Two").unwrap();
        assert_eq!(anchored.path.to_str(), Some("docs/guide.md"));
        assert_eq!(anchored.anchor.as_deref(), Some("Section Two"));
        for source in [
            "javascript:alert(1)",
            "file:///tmp/a",
            "data:text/plain,x",
            "https://example.com",
            "//example.com/file",
            "#anchor",
            "#L49",
            "a.rs#L0",
            "a.rs#L+1",
            "a.rs#L",
            "a.rs#L9999999999999999999999999999999",
            "a.rs#L1#L2",
            "a.rs?view=1#L2",
            "a.rs:2#L3",
            "https://example.com/a.rs#L2",
            "a:0",
            "a:2:0",
            "a\n",
        ] {
            assert!(parse_file_target(source).is_none(), "{source}");
        }
    }

    #[test]
    fn local_file_uris_preserve_the_target_and_decode_only_the_path() {
        for (uri, path) in [
            ("file:///tmp/my%20file.rs", "/tmp/my file.rs"),
            ("file://localhost/tmp/%E8%B7%AF%23%3F.txt", "/tmp/路#?.txt"),
            ("file:///tmp/a:12", "/tmp/a:12"),
        ] {
            let target = parse_file_link(uri).unwrap();
            assert_eq!(target.original, uri);
            assert_eq!(target.path.to_str(), Some(path));
            assert_eq!((target.line, target.column), (None, None));
        }
        let lined = parse_file_link("file:///tmp/a.rs#L12").unwrap();
        assert_eq!(lined.path.to_str(), Some("/tmp/a.rs"));
        assert_eq!(lined.line, Some(12));
        for uri in [
            "file://other-host/tmp/a",
            "file://localhost.example/tmp/a",
            "file://localhost",
            "file:////host/a",
            "file:///%2Fhost/a",
            "file:///tmp/a?q",
            "file:///tmp/a#anchor",
            "file:///tmp/%00",
            "file:///tmp/%GG",
            "file:///tmp/%FF",
            "file:///tmp/%5",
            "~/config.txt",
        ] {
            assert!(parse_file_link(uri).is_none(), "{uri}");
        }
    }

    #[test]
    fn token_recognition_leaves_surrounding_punctuation_and_links_alone() {
        for (source, path) in [
            ("(../other/src/main.rs:12:3),", "../other/src/main.rs:12:3"),
            ("/tmp/路.txt。", "/tmp/路.txt"),
            ("（目录/文件.rs:12），", "目录/文件.rs:12"),
            ("src/Makefile#L3", "src/Makefile#L3"),
            ("./Makefile", "./Makefile"),
            ("src/.gitignore", "src/.gitignore"),
            ("/123", "/123"),
            ("[file:///tmp/my%20file.rs]", "file:///tmp/my%20file.rs"),
        ] {
            assert_eq!(&source[file_token(source).unwrap()], path);
        }
        for source in [
            "https://example.com/file",
            "//example.com/file",
            "console.log",
            "Node.js",
            "e.g.",
            "v1.2",
            "1/2",
            "1/2.3",
            "1/2:3",
            "and/or",
            "文件/文件夹的操作需要注意，文件在同级。",
            "新建文件/文件夹的时候参考图3。",
            "请看src/main.rs，之后继续。",
            "src/文件，说明.md",
            "./文件/文件夹，另外继续。",
            "./src/",
            "a:0",
        ] {
            assert!(file_token(source).is_none(), "{source}");
        }
    }

    #[test]
    fn classification_separates_external_files_anchors_and_copy() {
        for source in [
            "https://example.com/a",
            "HTTP://example.com",
            "mailto:person@example.com",
        ] {
            assert!(
                matches!(classify_link(source), LinkTarget::External(_)),
                "{source}"
            );
        }
        for source in [
            "docs/README.md",
            "/tmp/a.md",
            "../a",
            "file:///tmp/a",
            "file:///tmp/a.rs#L12",
            "docs/guide.md#Section",
            "README.md",
            "src/main.rs:12:3",
        ] {
            assert!(
                matches!(classify_link(source), LinkTarget::File(_)),
                "{source}"
            );
        }
        assert_eq!(
            classify_link("#Heading"),
            LinkTarget::Anchor("Heading".into())
        );
        for source in [
            "javascript:alert(1)",
            "data:text/html,hello",
            "vscode:foo",
            "https:///missing-host",
            "https://example.com\\evil",
            "https://user@example.com",
            " https://example.com",
            "https://example.com\n",
            "mailto:",
            "www.example.com",
            "whatever",
            "file://other-host/tmp/a",
        ] {
            assert_eq!(classify_link(source), LinkTarget::Copy, "{source}");
        }
    }

    #[test]
    fn relative_targets_resolve_against_the_supplied_base_without_escaping() {
        let target = |raw: &str| FileTarget {
            original: raw.into(),
            path: raw.into(),
            line: None,
            column: None,
            anchor: None,
        };
        let resolved =
            resolve_file_at_base(&target("../README.md"), Some(Path::new("docs"))).unwrap();
        assert_eq!(resolved.path.to_str(), Some("README.md"));
        let resolved = resolve_file_at_base(&target("guide.md"), Some(Path::new("docs"))).unwrap();
        assert_eq!(resolved.path.to_str(), Some("docs/guide.md"));
        assert!(
            resolve_file_at_base(&target("../../outside.md"), Some(Path::new("docs"))).is_none()
        );
        assert_eq!(
            resolve_file_at_base(&target("src/lib.rs"), None)
                .unwrap()
                .path
                .to_str(),
            Some("src/lib.rs")
        );
    }
}
