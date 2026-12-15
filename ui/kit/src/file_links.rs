use std::{path::PathBuf, rc::Rc};

use nsh_core::element::SharedString;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTarget {
    pub original: String,
    pub path: PathBuf,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

pub type FileOpenSink = Rc<dyn Fn(&FileTarget) -> bool>;

pub type AnchorOpenSink = Rc<dyn Fn(&str) -> bool>;

#[derive(Clone)]
pub struct FileOpenHost {
    pub label: SharedString,
    pub open: FileOpenSink,
    pub anchor: Option<AnchorOpenSink>,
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
    if let Some((head, fragment)) = path.rsplit_once('#') {
        line = Some(positive_number(fragment.strip_prefix('L')?)?);
        path = head;
    } else if let Some((head, tail)) = path.rsplit_once(':')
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
    // Schemes, other fragments and URL query syntax keep the Copy fallback.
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
        line: None,
        column: None,
    })
}

/// Recognize a path-like token in prose or terminal output. This is deliberately
/// stricter than explicit link destinations; do not turn prose or URLs into paths.
pub fn file_token(token: &str) -> Option<std::ops::Range<usize>> {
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
    use super::{file_token, parse_file_link, parse_file_target};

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
        }
        for source in [
            "javascript:alert(1)",
            "file:///tmp/a",
            "data:text/plain,x",
            "https://example.com",
            "//example.com/file",
            "#anchor",
            "#L49",
            "a.md#heading",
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
}
