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
