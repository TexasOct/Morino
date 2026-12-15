use std::{path::Path, sync::Arc};

use octarium_ui_syntax::{parsing::parse, registry::ResourceRegistry};
use syntect::highlighting::Highlighter;

// Each public language is detected from a real filename and produces actual
// upstream token scopes and theme distinctions, not just a catalog entry.
const SAMPLES: &[(&str, &str, &str)] = &[
    (
        "main.c",
        "source.c",
        "#include <stdio.h>\nint main(void) { /* 中文 */ return 42; }\n",
    ),
    (
        "main.cpp",
        "source.c++",
        "#include <string>\nconst std::string name = \"中文 🎉\";\n",
    ),
    (
        "main.cs",
        "source.cs",
        "// 中文\npublic class Hello { string name = \"🎉\"; }\n",
    ),
    (
        "Main.java",
        "source.java",
        "/** 中文 */\npublic class Main { String name = \"🎉\"; }\n",
    ),
    (
        "main.kt",
        "source.kotlin",
        "// 中文\nfun main() { val name: String = \"🎉\" }\n",
    ),
    (
        "main.swift",
        "source.swift",
        "// 中文\nlet name: String = \"🎉\"\nprint(name)\n",
    ),
    (
        "main.rb",
        "source.ruby",
        "# 中文\ndef hello\n  puts \"🎉\"\nend\n",
    ),
    (
        "main.php",
        "embedding.php",
        "<?php\n// 中文\nfunction hello() { return \"🎉\"; }\n",
    ),
    (
        "main.lua",
        "source.lua",
        "-- 中文\nlocal name = \"🎉\"\nreturn 42\n",
    ),
    (
        "main.pl",
        "source.perl",
        "# 中文\nmy $name = \"🎉\";\nprint $name;\n",
    ),
    ("main.r", "source.r", "# 中文\nname <- \"🎉\"\nprint(42)\n"),
    (
        "main.clj",
        "source.clojure",
        "; 中文\n(defn hello [] (println \"🎉\"))\n",
    ),
    (
        "main.hs",
        "source.haskell",
        "-- 中文\nmain = putStrLn \"🎉\"\n",
    ),
    (
        "Main.scala",
        "source.scala",
        "// 中文\nobject Main { val name = \"🎉\" }\n",
    ),
    (
        "main.m",
        "source.objc",
        "// 中文\n#import <Foundation/Foundation.h>\nNSString *name = @\"🎉\";\n",
    ),
    (
        "main.mm",
        "source.objc++",
        "// 中文\n#import <Foundation/Foundation.h>\nNSString *name = @\"🎉\";\n",
    ),
    (
        "page.html",
        "text.html.basic",
        "<!DOCTYPE html>\n<!-- 中文 -->\n<div title=\"🎉\">hello</div>\n",
    ),
    (
        "style.css",
        "source.css",
        "/* 中文 🎉 */\nbody { color: red; margin: 12px; }\n",
    ),
    (
        "query.sql",
        "source.sql",
        "-- 中文\nSELECT name FROM users WHERE name = '🎉';\n",
    ),
    (
        "config.xml",
        "text.xml",
        "<?xml version=\"1.0\"?>\n<!-- 中文 -->\n<name value=\"🎉\"/>\n",
    ),
    (
        "app.properties",
        "source.java-props",
        "# 中文\nname = hello\nmessage = world\n",
    ),
    (
        "Makefile",
        "source.makefile",
        "# 中文\nall: build\n\t@echo \"🎉\"\n",
    ),
    (
        "Dockerfile",
        "source.dockerfile",
        "# 中文\nFROM alpine:3\nRUN echo \"🎉\"\n",
    ),
    (
        "graph.dot",
        "source.dot",
        "// 中文\ndigraph G { A [label=\"🎉\"]; A -> B; }\n",
    ),
    (
        "change.patch",
        "source.diff",
        "--- before\n+++ after\n@@ -1 +1 @@\n-中文\n+🎉\n",
    ),
];

#[test]
fn expanded_languages_detect_parse_and_color_exact_utf8() {
    let registry = ResourceRegistry::bundled().unwrap();
    let snapshot = registry.snapshot();
    let catalog = registry.languages();
    let (theme, _) = snapshot.theme(true, None);
    let highlighter = Highlighter::new(&theme);
    for &(filename, expected, source) in SAMPLES {
        let id = registry.detect(Path::new(filename), source.lines().next().unwrap());
        assert_eq!(id, expected, "{filename}");
        assert!(
            catalog.iter().any(|language| language.id == id),
            "{filename}"
        );
        let parsed = parse(source.into(), id, snapshot.clone(), None, || true)
            .unwrap_or_else(|error| panic!("{filename}: {error}"))
            .unwrap();
        let runs = parsed.display.runs(&(0..source.len()));
        let mut end = 0;
        let mut colored = false;
        for run in &runs {
            assert_eq!(run.range.start, end, "gap in {filename}");
            assert!(source.is_char_boundary(run.range.start), "{filename}");
            assert!(source.is_char_boundary(run.range.end), "{filename}");
            colored |= highlighter.style_for_stack(&run.scopes).foreground
                != highlighter.get_default().foreground;
            end = run.range.end;
        }
        assert_eq!(end, source.len(), "{filename}");
        assert!(colored, "{filename} has no token foreground distinction");
        assert_eq!(parsed.display.source.to_string(), source);
    }
    for (filename, first_line, expected) in [
        ("unknown", "#!/usr/bin/env ruby", "source.ruby"),
        ("unknown", "#!/usr/bin/env perl", "source.perl"),
        ("unknown", "#!/usr/bin/env swift", "source.swift"),
        ("unknown", "FROM alpine:3", "source.dockerfile"),
        ("build.kts", "", "source.kotlin"),
        ("GNUmakefile", "", "source.makefile"),
        ("main.C", "", "source.c++"),
        ("main.M", "", "source.objc++"),
        ("main.h", "", "source.c++"),
        ("main.H", "", "source.c++"),
    ] {
        assert_eq!(
            registry.detect(Path::new(filename), first_line),
            expected,
            "{filename}"
        );
    }
}

#[test]
fn expanded_theme_catalog_has_stable_ids_labels_and_real_palettes() {
    let registry = ResourceRegistry::bundled().unwrap();
    let snapshot = registry.snapshot();
    let source = "// 中文\nfn main() { let name = \"🎉\"; let count = 42; }\n";
    let parsed = parse(
        source.into(),
        "source.rust".into(),
        snapshot.clone(),
        None,
        || true,
    )
    .unwrap()
    .unwrap();
    let runs = parsed.display.runs(&(0..source.len()));
    let catalog = registry.themes();
    let mut palettes = Vec::new();
    for (id, name, background) in [
        (
            "builtin:Catppuccin Latte",
            "Catppuccin Latte",
            (0xef, 0xf1, 0xf5),
        ),
        (
            "builtin:Catppuccin Frappe",
            "Catppuccin Frappé",
            (0x30, 0x34, 0x46),
        ),
        (
            "builtin:Catppuccin Macchiato",
            "Catppuccin Macchiato",
            (0x24, 0x27, 0x3a),
        ),
        (
            "builtin:Catppuccin Mocha",
            "Catppuccin Mocha",
            (0x1e, 0x1e, 0x2e),
        ),
        ("builtin:Dracula", "Dracula", (0x28, 0x2a, 0x36)),
        ("builtin:Nord", "Nord", (0x2e, 0x34, 0x40)),
        ("builtin:OneHalfLight", "One Half Light", (0xfa, 0xfa, 0xfa)),
        ("builtin:OneHalfDark", "One Half Dark", (0x28, 0x2c, 0x34)),
    ] {
        assert!(
            catalog
                .iter()
                .any(|theme| theme.id == id && theme.name == name),
            "{id}"
        );
        let (theme, diagnostic) = snapshot.theme(true, Some(id));
        assert_eq!(diagnostic, None, "{id}");
        assert!(Arc::ptr_eq(&theme, &snapshot.theme(false, Some(id)).0));
        let bg = theme.settings.background.unwrap();
        assert_eq!((bg.r, bg.g, bg.b), background, "{id}");
        assert!(
            theme.settings.foreground.is_some() && !theme.scopes.is_empty(),
            "{id}"
        );
        let highlighter = Highlighter::new(&theme);
        let colors: Vec<_> = runs
            .iter()
            .map(|run| highlighter.style_for_stack(&run.scopes).foreground)
            .collect();
        assert!(
            colors
                .iter()
                .any(|color| *color != highlighter.get_default().foreground),
            "{id}"
        );
        assert!(!palettes.contains(&colors), "duplicate palette: {id}");
        palettes.push(colors);
    }
    for (dark, id) in [
        (false, "builtin:Catppuccin Latte"),
        (true, "builtin:Catppuccin Mocha"),
    ] {
        assert!(Arc::ptr_eq(
            &snapshot.theme(dark, None).0,
            &snapshot.themes[id]
        ));
        let (fallback, diagnostic) = snapshot.theme(dark, Some("missing-theme"));
        assert!(diagnostic.is_some());
        assert!(Arc::ptr_eq(&fallback, &snapshot.themes[id]));
    }
    // No palette lookup reparses or changes accepted grammar resources.
    assert!(Arc::ptr_eq(
        &snapshot.syntaxes,
        &registry.snapshot().syntaxes
    ));
    assert_eq!(parsed.display.source.to_string(), source);
}
