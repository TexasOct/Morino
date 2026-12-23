use std::{cell::Cell, path::Path, sync::Arc};

use octarium_ui_syntax::{
    parsing::{SourceText, parse},
    registry::{ResourceRegistry, Snapshot},
};
use syntect::highlighting::Highlighter;

#[test]
fn bundled_resources_link_and_cover_first_languages() {
    let registry = ResourceRegistry::bundled().expect("actual bundled definitions must link");
    for (filename, expected) in [
        ("main.rs", "source.rust"),
        ("main.js", "source.js"),
        ("main.jsx", "source.jsx"),
        ("main.ts", "source.ts"),
        ("main.tsx", "source.tsx"),
        ("main.py", "source.python"),
        ("main.go", "source.go"),
        ("main.json", "source.json"),
        ("main.toml", "source.toml"),
        ("main.yaml", "source.yaml"),
        ("main.md", "text.html.markdown"),
        ("main.sh", "source.shell.bash"),
        ("main.mmd", "source.mermaid"),
    ] {
        assert_eq!(
            registry.detect(std::path::Path::new(filename), ""),
            expected,
            "{filename}"
        );
    }
    let source = SourceText::from("fn main() { /* 中文\n comment */ let s = \"🎉\"; }\n");
    let cache = parse(
        source.clone(),
        "source.rust".into(),
        registry.snapshot(),
        None,
        || true,
    )
    .unwrap()
    .unwrap();
    assert!(cache.display.runs(&(0..source.len())).iter().any(|run| {
        run.scopes
            .iter()
            .any(|s| s.to_string().starts_with("comment"))
    }));
}

#[test]
fn actual_language_samples_have_scopes_colors_and_exact_unicode_ranges() {
    let registry = ResourceRegistry::bundled().unwrap();
    // LF indexing matches the editor boundary without normalizing CRLF or
    // treating other Unicode separators as newlines. Empty/final lines count.
    for (source, starts) in [
        ("", vec![0]),
        ("\n", vec![0, 1]),
        ("中文🎉", vec![0]),
        ("中文🎉\n", vec![0, 11]),
        ("a\r\n🎉\n\n", vec![0, 3, 8, 9]),
        ("a\rb\u{2028}c", vec![0]),
    ] {
        let parsed = parse(
            source.into(),
            "text.plain".into(),
            registry.snapshot(),
            None,
            || true,
        )
        .unwrap()
        .unwrap();
        assert_eq!(parsed.display.source.as_str(), source);
        assert_eq!(parsed.display.starts.as_ref(), starts.as_slice());
        assert_eq!(parsed.display.parsed_lines, starts.len());
        let mut end = 0;
        for run in parsed.display.runs(&(0..source.len())) {
            assert_eq!(run.range.start, end);
            assert!(source.is_char_boundary(run.range.start));
            assert!(source.is_char_boundary(run.range.end));
            end = run.range.end;
        }
        assert_eq!(end, source.len());
    }
    for (name, source) in [
        (
            "sample.rs",
            "fn main() { /* 中文\n multiline */ let s = r#\"🎉\nraw\"#; }\n",
        ),
        (
            "sample.js",
            "const s = `中文\n${1 + 2}`; /* first\nsecond */\n",
        ),
        (
            "sample.ts",
            "interface User { name: string }\nconst x: number = 42;\n",
        ),
        (
            "sample.jsx",
            "const view = <div title=\"中文\">{items.map(x => <b>{x}</b>)}</div>;\n",
        ),
        (
            "sample.tsx",
            "const view: JSX.Element = <div title=\"🎉\">{value + 1}</div>;\n",
        ),
        (
            "sample.py",
            "def hello():\n    s = \"\"\"中文\n🎉 multiline\"\"\"\n    return 42\n",
        ),
        (
            "sample.go",
            "package main\n/* first\nsecond */\nvar s = `中文\n🎉`\n",
        ),
        (
            "sample.json",
            "{\r\n  \"中文\": true, \"number\": 42\r\n}\r\n",
        ),
        (
            "sample.toml",
            "[package]\nname = \"中文\"\ntext = \"\"\"first\n🎉\"\"\"\n",
        ),
        (
            "sample.yaml",
            "# 中文\nname: true\ntext: |\n  first\n  🎉\n",
        ),
        (
            "sample.md",
            "# 中文\n**bold** and `code`\n<div><script>const x = 42;</script></div>\n",
        ),
        (
            "sample.sh",
            "#!/bin/bash\n# 中文\necho \"🎉\"\ncat <<EOF\nhello\nEOF\n",
        ),
        ("sample.mmd", "graph TD\n%% 中文\nA --> B\n"),
    ] {
        let language = registry.detect(Path::new(name), source.lines().next().unwrap());
        let parsed = parse(
            SourceText::from(source),
            language,
            registry.snapshot(),
            None,
            || true,
        )
        .unwrap()
        .unwrap();
        let snapshot = registry.snapshot();
        let (theme, _) = snapshot.theme(true, None);
        let highlighter = Highlighter::new(&theme);
        let ranges = parsed.display.runs(&(0..source.len()));
        if name == "sample.md" {
            assert!(
                ranges.iter().any(|run| run
                    .scopes
                    .iter()
                    .any(|scope| scope.to_string().starts_with("source.js"))),
                "Markdown's HTML script did not enter the actual JavaScript grammar"
            );
        }
        let mut offset = 0;
        let mut colored = false;
        for run in ranges {
            assert_eq!(run.range.start, offset, "gap in {name}");
            assert!(
                source.is_char_boundary(run.range.start) && source.is_char_boundary(run.range.end),
                "{name}: {:?}",
                run.range
            );
            colored |= highlighter.style_for_stack(&run.scopes).foreground
                != highlighter.get_default().foreground;
            offset = run.range.end;
        }
        assert_eq!(offset, source.len(), "{name}");
        assert!(colored, "{name} has no actual theme color distinction");
        assert_eq!(parsed.display.source.to_string(), source);
    }
    assert_eq!(
        registry.detect(Path::new("unknown"), "#!/usr/bin/env python3"),
        "source.python"
    );
    assert_eq!(registry.detect(Path::new("Cargo.lock"), ""), "source.toml");
    assert_eq!(
        registry.detect(Path::new("unknown.zzzz"), "ordinary text"),
        "text.plain"
    );
}

fn reload(registry: &ResourceRegistry, directory: &Path) {
    registry.accept(registry.prepare_reload(directory, true));
}

#[test]
fn checkpoints_reuse_unchanged_suffix_and_match_full_parse_after_multiline_edit() {
    let registry = ResourceRegistry::bundled().unwrap();
    let source = (0..200)
        .map(|i| format!("let x{i} = \"中文🎉\";\n"))
        .collect::<String>();
    let old = parse(
        SourceText::from(source.as_str()),
        "source.rust".into(),
        registry.snapshot(),
        None,
        || true,
    )
    .unwrap()
    .unwrap();
    let edited = source.replacen("let x100", "let y100", 1);
    let incremental = parse(
        SourceText::from(edited.as_str()),
        "source.rust".into(),
        registry.snapshot(),
        Some(old.clone()),
        || true,
    )
    .unwrap()
    .unwrap();
    assert_eq!(incremental.display.parsed_lines, 1);
    assert!(incremental.display.reused_lines >= 199);
    // Insertion/deletion shifts suffix rows and byte offsets, not checkpoints.
    for edited in [
        source.replacen("let x100", "// 🎉 inserted\nlet x100", 1),
        source.replacen("let x100 = \"中文🎉\";\n", "", 1),
        source.trim_end_matches('\n').to_owned(),
    ] {
        let incremental = parse(
            edited.as_str().into(),
            "source.rust".into(),
            registry.snapshot(),
            Some(old.clone()),
            || true,
        )
        .unwrap()
        .unwrap();
        let fresh = parse(
            edited.as_str().into(),
            "source.rust".into(),
            registry.snapshot(),
            None,
            || true,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            incremental.display.runs(&(0..edited.len())),
            fresh.display.runs(&(0..edited.len()))
        );
        assert!(incremental.display.reused_lines >= 199);
    }
    // Equal revision numbers from another accepted allocation cannot authorize
    // checkpoint reuse. Theme-only changes keep the original syntax allocation.
    let snapshot = registry.snapshot();
    let other = Arc::new(Snapshot {
        syntaxes: Arc::new(snapshot.syntaxes.as_ref().clone()),
        themes: snapshot.themes.clone(),
        syntax_revision: snapshot.syntax_revision,
        theme_revision: snapshot.theme_revision,
    });
    let reparsed = parse(
        source.as_str().into(),
        "source.rust".into(),
        other,
        Some(old.clone()),
        || true,
    )
    .unwrap()
    .unwrap();
    assert_eq!(reparsed.display.reused_lines, 0);
    assert_eq!(reparsed.display.parsed_lines, old.display.starts.len());
    let checks = Cell::new(0);
    assert!(
        parse(
            source.as_str().into(),
            "source.rust".into(),
            registry.snapshot(),
            None,
            || {
                checks.set(checks.get() + 1);
                checks.get() < 4
            },
        )
        .unwrap()
        .is_none()
    );
    assert_eq!(checks.get(), 4, "cancel between actual parsed lines");
    let changed = source.replacen("let x100", "/* multiline\n let x100", 1);
    let incremental = parse(
        SourceText::from(changed.as_str()),
        "source.rust".into(),
        registry.snapshot(),
        Some(old),
        || true,
    )
    .unwrap()
    .unwrap();
    let fresh = parse(
        SourceText::from(changed.as_str()),
        "source.rust".into(),
        registry.snapshot(),
        None,
        || true,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        incremental.display.runs(&(0..changed.len())),
        fresh.display.runs(&(0..changed.len()))
    );
    assert!(
        parse(
            SourceText::from(changed.as_str()),
            "source.rust".into(),
            registry.snapshot(),
            None,
            || false
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn actual_upstream_override_is_adopted_and_invalid_upstream_is_rejected() {
    let registry = ResourceRegistry::bundled().unwrap();
    let directory = tempfile::tempdir().unwrap();
    reload(&registry, directory.path());
    assert_eq!(
        registry.detect(Path::new("change.patch"), ""),
        "source.diff"
    );
    let before_override = registry.snapshot();
    std::fs::write(
        directory.path().join("Diff.sublime-syntax"),
        include_str!("../../../assets/syntax/grammars/packages/Diff/Diff.sublime-syntax"),
    )
    .unwrap();
    reload(&registry, directory.path());
    assert_eq!(
        registry.detect(Path::new("change.patch"), ""),
        "source.diff"
    );
    assert!(registry.status().syntax_revision > before_override.syntax_revision);
    assert!(!Arc::ptr_eq(
        &before_override.syntaxes,
        &registry.snapshot().syntaxes
    ));
    let source = "--- before\n+++ after\n@@ -1 +1 @@\n-中文\n+🎉\n";
    let parsed = parse(
        SourceText::from(source),
        "source.diff".into(),
        registry.snapshot(),
        None,
        || true,
    )
    .unwrap()
    .unwrap();
    let ranges = parsed.display.runs(&(0..source.len()));
    assert!(
        ranges
            .iter()
            .any(|run| run.scopes.iter().any(|s| s.to_string().contains("deleted")))
    );
    assert!(ranges.iter().any(|run| {
        run.scopes
            .iter()
            .any(|s| s.to_string().contains("inserted"))
    }));
    let accepted = registry.snapshot();
    std::fs::write(
        directory.path().join("GraphQL.sublime-syntax"),
        include_str!("../../../assets/syntax/fixtures/GraphQL.sublime-syntax"),
    )
    .unwrap();
    reload(&registry, directory.path());
    assert!(Arc::ptr_eq(
        &accepted.syntaxes,
        &registry.snapshot().syntaxes
    ));
    assert!(
        registry
            .status()
            .diagnostics
            .iter()
            .any(|d| d.message.contains("GraphQL") && d.message.contains("Named(\"\")"))
    );
    std::fs::remove_file(directory.path().join("GraphQL.sublime-syntax")).unwrap();
    reload(&registry, directory.path());
    assert!(registry.status().diagnostics.is_empty());
}
