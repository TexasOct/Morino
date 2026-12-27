use morino_domain::settings::file_tree::{
    FileTreePreferenceChange, FileTreeSortDirection as SortDirection,
    FileTreeSortField as SortField,
};
use morino_plugin_sdk::i18n::I18n;

use super::*;

#[test]
fn explicit_toolbar_sort_menu_and_toggles_dispatch_deltas_on_the_same_root() {
    let mut ui = Mounted::new();
    assert!(ui.labels.values().any(|l| l == "New file"));
    assert!(ui.labels.values().any(|l| l.starts_with("New folder")));
    assert!(!ui.accessibility[&ui.target("New file")].state.disabled);
    let folder = ui
        .labels
        .iter()
        .find(|(_, label)| label.starts_with("New folder"))
        .unwrap()
        .0;
    assert!(ui.accessibility[folder].state.disabled);
    assert!(ui.labels[folder].contains("safe exclusive folder creation is unavailable"));
    assert!(
        ui.accessibility[&ui.target("Show hidden files")]
            .state
            .selected
    );
    let sort = ui.target("Sort by: Name");
    assert!(ui.has("native-occluded:false"));
    ui.focus(sort);
    ui.key("down");
    assert!(ui.has("native-occluded:true"));
    let text_in_row = |label| {
        let row = ui.target(label);
        let node = ui
            .texts
            .iter()
            .find_map(|(&id, text)| {
                let mut ancestor = id;
                while let Some(&parent) = ui.parents.get(&ancestor) {
                    if parent == row {
                        return (text == label).then_some(id);
                    }
                    ancestor = parent;
                }
                None
            })
            .expect("visible sort label");
        ui.core.measure(node).expect("sort label layout").page.x.0
    };
    let name_left = text_in_row("Name");
    for label in ["Type", "Modified"] {
        assert!(
            (text_in_row(label) - name_left).abs() < 0.5,
            "{label} must share the label column"
        );
    }
    let by_type = ui.target("Type");
    assert_eq!(
        ui.accessibility[&by_type].role,
        AccessibilityRole::MenuItemRadio
    );
    ui.press(by_type);
    ui.focus(sort);
    ui.key("down");
    ui.press(ui.target("Ascending"));
    ui.press(ui.target("Show hidden files"));
    INTENTS.with(|slot| {
        let intents = slot.borrow();
        assert_eq!(intents.len(), 3);
        assert!(matches!(
            intents[0].action,
            FilesAction::SetPreferences(FileTreePreferenceChange::SortField(SortField::Type))
        ));
        assert!(matches!(
            intents[1].action,
            FilesAction::SetPreferences(FileTreePreferenceChange::ToggleDirection)
        ));
        assert!(matches!(
            intents[2].action,
            FilesAction::SetPreferences(FileTreePreferenceChange::ToggleHidden)
        ));
        assert!(intents.iter().all(|intent| intent.scope == intents[0].scope
            && intent.key == crate::TreeProjectionKey::Node(FilesTreePath::Root)));
    });
    ui.update(|model| {
        model.update(|model| {
            model.files.preferences.field = SortField::Modified;
            model.files.preferences.direction = SortDirection::Descending;
            model.files.preferences.show_hidden = false;
        })
    });
    let sort = ui.target("Sort by: Modified");
    ui.focus(sort);
    ui.key("down");
    ui.target("Descending");
    ui.key("escape");
    assert!(
        !ui.accessibility[&ui.target("Show hidden files")]
            .state
            .selected
    );
}

#[test]
fn unsupported_folder_reason_tracks_locale_on_the_same_disabled_control() {
    use morino_domain::settings::locale::SupportedLocale;

    let mut ui = Mounted::new();
    let english = "New folder · Unsupported: safe exclusive folder creation is unavailable";
    let folder = ui.target(english);
    assert!(ui.accessibility[&folder].state.disabled);
    ui.update(|_| {
        COPY.with(|slot| {
            slot.borrow().unwrap().update(|i18n| {
                i18n.borrow_mut().set_locale(SupportedLocale::ZhCn);
            });
        });
    });
    let mut chinese_copy = I18n::new(SupportedLocale::ZhCn);
    let chinese = format!(
        "{} · {}",
        chinese_copy.tr_ref(crate::i18n::FilesMessage::FileNewFolder, &[]),
        chinese_copy.tr_ref(
            crate::i18n::FilesMessage::FileCreateDirectoryUnsupported,
            &[]
        )
    );
    assert_eq!(ui.target(&chinese), folder);
    assert!(chinese.contains("暂不支持"));
    assert!(!chinese.contains("Unsupported"));
    assert!(ui.accessibility[&folder].state.disabled);
    ui.update(|_| {
        COPY.with(|slot| {
            slot.borrow().unwrap().update(|i18n| {
                i18n.borrow_mut().set_locale(SupportedLocale::EnUs);
            });
        });
    });
    assert_eq!(ui.target(english), folder);
    assert!(ui.accessibility[&folder].state.disabled);
}

#[test]
fn queued_toolbar_toggles_cannot_use_a_replacement_scope_or_selection() {
    let mut ui = Mounted::new();
    let sort = ui.target("Sort by: Name");
    ui.focus(sort);
    ui.key("down");
    let direction = ui.target("Ascending");
    let hidden = ui.target("Show hidden files");
    ui.update(|model| model.update(|model| model.files.scope.as_mut().unwrap().incarnation += 1));
    for old in [direction, hidden] {
        let _ = ui
            .core
            .component_event(old, EventKind::Press, &EventPayload::None);
    }
    INTENTS.with(|slot| assert!(slot.borrow().is_empty()));
    ui.update(|model| model.update(|model| model.selected = None));
    INTENTS.with(|slot| assert!(slot.borrow().is_empty()));
}

#[test]
fn narrow_toolbar_keeps_five_controls_in_one_scrollable_row() {
    for dark in [false, true] {
        let mut ui = Mounted::with_width(dark, 160.0);
        let labels = [
            "Sort by: Name",
            "New file",
            "New folder · Unsupported: safe exclusive folder creation is unavailable",
            "Show hidden files",
            "Refresh directory root",
        ];
        let id = *ui
            .horizontal_scrolls
            .iter()
            .find(|id| {
                ui.scroll_content
                    .get(id)
                    .is_some_and(|size| size.width.0 > 160.0)
            })
            .expect(
                "toolbar must overflow into a horizontal scroll view, not clip or shrink controls",
            );
        assert!(ui.frames[&id].size.width.0 <= 160.0);
        let toolbar = ui.core.measure(id).expect("toolbar layout");
        let sort = ui.core.measure(ui.target(labels[0])).expect("sort layout");
        let top = sort.page.y.0 - toolbar.page.y.0;
        let bottom = toolbar.frame.size.height.0 - top - sort.frame.size.height.0;
        assert!(
            top >= space::SM && bottom >= space::SM,
            "toolbar insets: {top}, {bottom}"
        );
        let geometry = |ui: &Mounted, label| {
            let id = ui.target(label);
            let mut frame = ui.frames[&id];
            // The sort trigger's local y is relative to its menu anchor.
            frame.origin.y = ui.core.measure(id).expect("tool layout").page.y;
            frame
        };
        let mut frames = vec![geometry(&ui, labels[0])];
        // Core mounts distant scroll content when it approaches the viewport.
        let max_x = ui.scroll_content[&id].width - ui.frames[&id].size.width;
        ui.core
            .set_scroll_offset(id, nsh_core::Point::new(max_x, Points(0.0)), 0);
        ui.commit();
        let folder = ui.target(labels[2]);
        assert!(ui.accessibility[&folder].state.disabled);
        for label in &labels[1..] {
            frames.push(geometry(&ui, label));
        }
        assert!(
            frames
                .iter()
                .all(|frame| frame.size.width.0 > 20.0 && frame.size.height.0 >= 24.0),
            "hit targets: {frames:?}"
        );
        for pair in frames.windows(2) {
            assert_eq!(
                pair[0].origin.y, pair[1].origin.y,
                "must never wrap: {frames:?}"
            );
            assert!(
                pair[0].origin.x + pair[0].size.width <= pair[1].origin.x,
                "control order: {frames:?}"
            );
        }
        assert!(
            (frames[4].origin.x + frames[4].size.width).0 > 160.0,
            "the compacted toolbar still scrolls to reveal the full last control"
        );
    }
}

#[test]
fn public_new_file_captures_root_folder_and_clicked_file_lexical_parent() {
    let mut ui = Mounted::new();
    ui.press(ui.target("New file"));
    CREATED.with(|s| assert_eq!(s.borrow()[0].parent_relative().as_deref(), Some("")));
    ui.press(ui.target("Toggle directory src"));
    ui.press(ui.target("New file"));
    CREATED.with(|s| assert_eq!(s.borrow()[1].parent_relative().as_deref(), Some("src")));
    ui.update(|model| {
        model.update(|m| {
            let directory = &mut m.files.tree.as_mut().unwrap().children[0];
            directory.expanded = true;
            let path = FilesTreePath::entry("src/link.rs").unwrap();
            directory.children = vec![TreeProjectionItem {
                key: crate::TreeProjectionKey::Node(path.clone()),
                path,
                name: "link.rs".into(),
                kind: TreeProjectionKind::File,
                is_symlink: true,
                expanded: false,
                children: vec![],
            }];
        })
    });
    ui.press(ui.target("Open file src/link.rs"));
    ui.press(ui.target("New file"));
    CREATED.with(|s| {
        let targets = s.borrow();
        assert_eq!(
            targets[2].path.as_relative_path(),
            std::path::Path::new("src/link.rs")
        );
        assert_eq!(targets[2].parent_relative().as_deref(), Some("src"));
    });
    // Removing a selection must refuse, not reinterpret it as root.
    ui.update(|model| model.update(|m| m.files.tree.as_mut().unwrap().children.clear()));
    ui.press(ui.target("New file"));
    CREATED.with(|s| assert_eq!(s.borrow().len(), 3));
    FEEDBACK.with(|s| {
        assert!(
            s.borrow().iter().any(
                |t| t == &UiText::from_ref(crate::i18n::FilesMessage::FileCreateSelectionStale)
            )
        )
    });
    INTENTS.with(|s| {
        assert_eq!(
            s.borrow().len(),
            1,
            "only folder expansion, no create mutation"
        )
    });
}

#[test]
fn selected_target_does_not_retarget_after_scope_replacement() {
    let mut ui = Mounted::new();
    ui.press(ui.target("Toggle directory src"));
    ui.update(|model| model.update(|m| m.files.scope.as_mut().unwrap().incarnation += 1));
    ui.press(ui.target("New file"));
    CREATED.with(|s| assert!(s.borrow().is_empty()));
}

#[test]
fn collapsed_ancestor_does_not_turn_a_selected_descendant_into_root() {
    let mut ui = Mounted::new();
    ui.update(|model| {
        model.update(|m| {
            let directory = &mut m.files.tree.as_mut().unwrap().children[0];
            directory.expanded = true;
            let mut child = directory.clone();
            child.path = FilesTreePath::entry("src/child").unwrap();
            child.key = crate::TreeProjectionKey::Node(child.path.clone());
            child.name = "child".into();
            child.children.clear();
            directory.children = vec![child];
        })
    });
    ui.press(ui.target("Toggle directory src/child"));
    ui.update(|model| {
        model.update(|m| m.files.tree.as_mut().unwrap().children[0].expanded = false)
    });
    ui.press(ui.target("New file"));
    CREATED.with(|s| assert!(s.borrow().is_empty()));
}
