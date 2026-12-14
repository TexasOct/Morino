use std::sync::Arc;

use nsh_core::clipboard::{ClipboardBackend, MemoryClipboard};

use super::*;

impl Mounted {
    fn context(&mut self, label: &str) {
        let mut id = self.target(label);
        while !self.context_hosts.contains(&id) {
            id = self.parents[&id];
        }
        assert!(self.core.component_event(
            id,
            EventKind::ContextMenu,
            &EventPayload::ContextMenu(nsh_core::ContextMenuEvent::new(
                nsh_core::Point::new(Points(4.0), Points(5.0)),
                nsh_core::Point::new(Points(140.0), Points(160.0)),
                nsh_core::keymap::Modifiers::default(),
                Some(nsh_core::PointerType::Mouse)
            ))
        ));
        self.commit();
    }
}

#[test]
fn context_open_does_not_select_activate_or_disclose_and_copies_via_nsh_backend() {
    let mut ui = Mounted::new();
    let clipboard = Arc::new(MemoryClipboard::default());
    ui.core.set_clipboard(Some(clipboard.clone()));
    ui.context("Toggle directory src");
    assert!(ui.has("native-occluded:true"));
    assert!(INTENTS.with(|s| s.borrow().is_empty()));
    assert!(OPENED.with(|s| s.borrow().is_empty()));
    assert!(
        !ui.accessibility[&ui.target("Toggle directory src")]
            .state
            .selected
    );
    let relative = ui.target("Copy relative path");
    assert!(!ui.accessibility[&relative].state.disabled);
    ui.press(relative);
    assert_eq!(clipboard.text().as_deref(), Some("src"));
    assert!(
        FEEDBACK.with(|s| s.borrow().is_empty()),
        "no clipboard success claim"
    );
    assert!(!ui.labels.values().any(|label| label == "Resource actions"));
}

#[test]
fn captured_context_survives_row_removal_without_disposed_signal_reads_or_retarget() {
    let mut ui = Mounted::new();
    let clipboard = Arc::new(MemoryClipboard::new(Some("unchanged".into())));
    ui.core.set_clipboard(Some(clipboard.clone()));
    ui.context("Toggle directory src");
    let old = ui.target("Copy relative path");
    ui.update(|m| m.update(|m| m.files.tree.as_mut().unwrap().children.clear()));
    let _ = ui
        .core
        .component_event(old, EventKind::Press, &EventPayload::None);
    ui.commit();
    assert_eq!(clipboard.text().as_deref(), Some("unchanged"));
    assert!(INTENTS.with(|s| s.borrow().is_empty()));
}

#[test]
fn row_removal_releases_original_and_another_row_opens_with_its_own_witness() {
    let mut ui = Mounted::new();
    let clipboard = Arc::new(MemoryClipboard::default());
    ui.core.set_clipboard(Some(clipboard.clone()));
    ui.context("Toggle directory src");
    assert!(ui.has("native-occluded:true"));
    ui.update(|model| {
        model.update(|model| {
            let row = &mut model.files.tree.as_mut().unwrap().children[0];
            row.path = crate::FilesTreePath::entry("other").unwrap();
            row.key = crate::TreeProjectionKey::Node(row.path.clone());
            row.name = "other".into();
        });
    });
    assert!(ui.has("native-occluded:false"));
    ui.context("Toggle directory other");
    assert!(ui.has("native-occluded:true"));
    let copy = ui.target("Copy relative path");
    assert!(!ui.accessibility[&copy].state.disabled);
    ui.press(copy);
    assert_eq!(clipboard.text().as_deref(), Some("other"));
}

#[test]
fn repeated_row_context_openings_keep_independent_committed_witnesses() {
    use std::time::{Duration, SystemTime};

    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let mut ui = Mounted::new();
    let clipboard = Arc::new(MemoryClipboard::default());
    ui.core.set_clipboard(Some(clipboard.clone()));
    for _ in 0..3 {
        clipboard.set_text(Some("unchanged".into()));
        ui.context("Toggle directory src");
        assert!(ui.has("native-occluded:true"));
        let copy = ui.target("Copy relative path");
        assert!(!ui.accessibility[&copy].state.disabled);
        ui.press(copy);
        assert_eq!(clipboard.text().as_deref(), Some("src"));
        clock.advance_to(clock.now() + Duration::from_millis(250));
        ui.commit();
        assert!(ui.has("native-occluded:false"));
    }
}

#[test]
fn an_existing_modal_refuses_context_opening_without_clipboard_or_navigation() {
    let mut ui = Mounted::new();
    let clipboard = Arc::new(MemoryClipboard::default());
    ui.core.set_clipboard(Some(clipboard.clone()));
    ui.update(|_| {
        let modal = octarium_ui_kit::occlusion::Lease::new();
        modal.set(true);
    });
    ui.context("Toggle directory src");
    assert!(
        !ui.labels
            .values()
            .any(|label| label == "Copy relative path")
    );
    assert_eq!(clipboard.text(), None);
    assert!(INTENTS.with(|s| s.borrow().is_empty()));
    assert!(OPENED.with(|s| s.borrow().is_empty()));
}

#[test]
fn row_context_captures_once_and_never_retargets_changed_metadata() {
    let mut ui = Mounted::new();
    let clipboard = Arc::new(MemoryClipboard::default());
    ui.core.set_clipboard(Some(clipboard.clone()));
    ui.context("Toggle directory src");
    ui.update(|m| {
        m.update(|m| {
            m.files.tree.as_mut().unwrap().children[0].is_symlink = true;
        })
    });
    let stale = ui.target(
        "Copy relative path · Unavailable: the captured resource or workspace is no longer current",
    );
    assert!(ui.accessibility[&stale].state.disabled);
    ui.press(stale);
    assert_eq!(clipboard.text(), None);
}

#[test]
fn ime_and_modal_revoke_open_inventory_and_callbacks_cannot_escape() {
    for overlay in [None, Some(false), Some(true)] {
        let mut ui = Mounted::new();
        let clipboard = Arc::new(MemoryClipboard::default());
        ui.core.set_clipboard(Some(clipboard.clone()));
        ui.context("Toggle directory src");
        let copy = ui.target("Copy relative path");
        if let Some(transient) = overlay {
            ui.update(move |_| {
                let lease = octarium_ui_kit::occlusion::Lease::new();
                batch(|| {
                    lease.set(true);
                    if transient {
                        lease.set(false);
                    }
                });
            });
        } else {
            ui.update(|m| m.update(|m| m.composing = true));
        }
        let _ = ui
            .core
            .component_event(copy, EventKind::Press, &EventPayload::None);
        ui.commit();
        assert_eq!(clipboard.text(), None);
    }
}
