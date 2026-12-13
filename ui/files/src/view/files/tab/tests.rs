use std::{cell::RefCell, rc::Rc};

use nsh_core::element::reactive::Runtime;
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::I18n;

use super::*;

fn fixture(label: Option<FileTabLabel>, connected: bool) -> FileTab<'static> {
    // Leaked on purpose: the tab borrows its label and signal, as it does in
    // the App; the guard still leaves the graph when this function returns.
    let runtime: &'static Runtime = Box::leak(Box::new(Runtime::default()));
    let _entered = runtime.enter();
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    let file = Box::leak(Box::new(WorkspaceFileId::new("src/main.rs").unwrap()));
    let label = label.unwrap_or_else(|| FileTabLabel {
        name: "main.rs".into(),
        directory: "src".into(),
        dirty: false,
    });
    FileTab {
        file,
        label: Some(label),
        connected,
        copy: Some(copy.read_only()),
    }
}

#[test]
fn a_connected_file_asks_for_a_save_decision() {
    let tab = fixture(None, true);
    assert!(matches!(tab.close_kind(), CloseKind::Decide(_)));
    assert_eq!(tab.title(), "main.rs");
    assert_eq!(tab.close_title(), "main.rs");
    assert!(!tab.dirty());
}

#[test]
fn an_unsaved_buffer_of_a_disconnected_lane_asks_to_confirm() {
    let tab = fixture(
        Some(FileTabLabel {
            name: "main.rs".into(),
            directory: "src".into(),
            dirty: true,
        }),
        false,
    );
    let kind = tab.close_kind();
    assert!(matches!(kind, CloseKind::Confirm(_)));
    assert!(kind.prompt().unwrap().detail.is_some());
    assert!(tab.dirty());
}

#[test]
fn a_clean_file_closes_directly() {
    let tab = fixture(None, false);
    assert_eq!(tab.close_kind(), CloseKind::Direct);
}

#[test]
fn rename_validation_uses_path_basename_not_the_display_label() {
    let tab = fixture(
        Some(FileTabLabel {
            name: "display.rs".into(),
            directory: "src".into(),
            dirty: false,
        }),
        false,
    );
    let name = file_entry_name(tab.file);
    assert_eq!(tab.title(), "display.rs");
    assert_eq!(validate_entry_rename(&name, ""), Err(RenameError::Empty));
    assert_eq!(
        validate_entry_rename(&name, "main.rs"),
        Err(RenameError::Duplicate)
    );
    assert_eq!(
        validate_entry_rename(&name, "a/b.rs"),
        Err(RenameError::Invalid)
    );
    assert_eq!(
        validate_entry_rename(&name, &"x".repeat(256)),
        Err(RenameError::TooLong)
    );
    assert_eq!(validate_entry_rename(&name, "lib.rs"), Ok(()));
}
