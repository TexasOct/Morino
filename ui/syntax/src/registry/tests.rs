use std::{path::Path, sync::Arc};

use super::*;
use crate::parsing::{SourceText, parse};

const UNKNOWN: &str = "%YAML 1.2\n---\nname: Fixture Language\nfile_extensions: [fixturelang]\nfirst_line_match: '^#!fixturelang'\nscope: source.fixturelang\ncontexts:\n  main:\n    - match: '\\bhello\\b'\n      scope: keyword.control.fixturelang\n";

fn reload(registry: &ResourceRegistry, directory: &Path) {
    registry.accept(registry.prepare_reload(directory, true));
}

#[test]
fn bundled_missing_and_empty_directory_reloads_preserve_resources() {
    let registry = ResourceRegistry::bundled().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let initial = registry.status();
    let identity = registry.accepted_resource_identity();
    for path in [
        directory.path().join("missing"),
        directory.path().to_owned(),
        directory.path().to_owned(),
    ] {
        reload(&registry, &path);
        assert_eq!(registry.status(), initial);
        assert_eq!(registry.accepted_resource_identity(), identity);
    }
    // An unreadable directory candidate is diagnostic-only and must not change
    // the accepted baseline or cause a duplicate build when it recovers.
    let not_directory = directory.path().join("not-a-directory");
    std::fs::write(&not_directory, "fixture").unwrap();
    reload(&registry, &not_directory);
    assert!(!registry.status().diagnostics.is_empty());
    assert_eq!(registry.accepted_resource_identity(), identity);
    reload(&registry, directory.path());
    assert_eq!(registry.status(), initial);
    assert_eq!(registry.accepted_resource_identity(), identity);
}

#[test]
fn theme_import_update_failure_and_recovery_do_not_replace_syntax() {
    let registry = ResourceRegistry::bundled().unwrap();
    let user = tempfile::tempdir().unwrap();
    reload(&registry, user.path());
    let old_syntax = registry.snapshot().syntaxes.clone();
    let theme = include_str!("../../../../assets/syntax/themes/InspiredGitHub.tmTheme");
    let path = user.path().join("Custom.tmTheme");
    std::fs::write(&path, theme).unwrap();
    reload(&registry, user.path());
    let good = registry.snapshot();
    assert!(Arc::ptr_eq(&old_syntax, &good.syntaxes));
    assert!(
        registry
            .themes()
            .iter()
            .any(|t| t.id == "user:Custom.tmTheme")
    );
    std::fs::write(&path, "invalid plist").unwrap();
    reload(&registry, user.path());
    assert_eq!(registry.status().theme_revision, good.theme_revision);
    assert!(Arc::ptr_eq(
        &good.themes["user:Custom.tmTheme"],
        &registry.snapshot().themes["user:Custom.tmTheme"]
    ));
    assert!(
        registry
            .status()
            .diagnostics
            .iter()
            .any(|d| d.kind == ResourceKind::Theme)
    );
    std::fs::write(&path, theme.replace("#323232", "#112233")).unwrap();
    reload(&registry, user.path());
    assert!(registry.status().theme_revision > good.theme_revision);
    assert_ne!(
        good.themes["user:Custom.tmTheme"].settings.foreground,
        registry.snapshot().themes["user:Custom.tmTheme"]
            .settings
            .foreground
    );
    assert!(registry.status().diagnostics.is_empty());
    let accepted = registry.status();
    reload(&registry, user.path());
    assert_eq!(
        registry.status(),
        accepted,
        "unchanged explicit reload must preserve independent revisions"
    );
}

#[test]
fn stale_resource_candidate_cannot_replace_newer_registry() {
    let registry = ResourceRegistry::bundled().unwrap();
    let user = tempfile::tempdir().unwrap();
    let stale = registry.prepare_reload(user.path(), true);
    std::fs::write(user.path().join("Fixture.sublime-syntax"), UNKNOWN).unwrap();
    reload(&registry, user.path());
    let accepted = registry.status();
    assert!(!registry.accept(stale));
    assert_eq!(registry.status(), accepted);
}

#[test]
fn runtime_unknown_import_updates_rules_independently_and_recovers_dependencies() {
    let registry = ResourceRegistry::bundled().unwrap();
    let user = tempfile::tempdir().unwrap();
    reload(&registry, user.path());
    let source = tempfile::tempdir().unwrap();
    let path = source.path().join("Fixture.sublime-syntax");
    std::fs::write(&path, UNKNOWN).unwrap();
    assert_eq!(
        registry.detect(Path::new("x.fixturelang"), ""),
        "text.plain"
    );
    import_file(&path, user.path()).unwrap();
    let theme_revision = registry.status().theme_revision;
    reload(&registry, user.path());
    assert_eq!(
        registry.detect(Path::new("x.fixturelang"), ""),
        "source.fixturelang"
    );
    assert_eq!(
        registry.detect(Path::new("unknown"), "#!fixturelang"),
        "source.fixturelang"
    );
    assert_eq!(registry.status().theme_revision, theme_revision);
    let old = registry.snapshot();
    let text = "hello 中文\n";
    let parsed = parse(
        SourceText::from(text),
        "source.fixturelang".into(),
        old.clone(),
        None,
        || true,
    )
    .unwrap()
    .unwrap();
    assert!(parsed.display.runs(&(0..text.len())).iter().any(|run| {
        run.scopes
            .iter()
            .any(|scope| scope.to_string() == "keyword.control.fixturelang")
    }));
    let missing = UNKNOWN.replace(
        "    - match:",
        "    - include: scope:source.missing_fixture_dependency\n    - match:",
    );
    std::fs::write(user.path().join("Fixture.sublime-syntax"), missing).unwrap();
    reload(&registry, user.path());
    assert!(Arc::ptr_eq(&registry.snapshot().syntaxes, &old.syntaxes));
    assert!(registry.status().diagnostics.iter().any(
        |d| d.kind == ResourceKind::Syntax && d.message.contains("missing_fixture_dependency")
    ));
    std::fs::write(
        user.path().join("Fixture.sublime-syntax"),
        UNKNOWN.replace("keyword.control.fixturelang", "string.quoted.fixturelang"),
    )
    .unwrap();
    reload(&registry, user.path());
    assert!(registry.status().diagnostics.is_empty());
    assert!(registry.status().syntax_revision > old.syntax_revision);
    let new = parse(
        SourceText::from(text),
        "source.fixturelang".into(),
        registry.snapshot(),
        Some(parsed),
        || true,
    )
    .unwrap()
    .unwrap();
    assert!(new.display.runs(&(0..text.len())).iter().any(|run| {
        run.scopes
            .iter()
            .any(|scope| scope.to_string() == "string.quoted.fixturelang")
    }));
}
