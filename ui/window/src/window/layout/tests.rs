use super::*;

#[test]
fn layout_save_debounces_changes_and_retains_failed_checkpoints() {
    let mut tiling = Tiling::default();
    let original = snapshot(&tiling);
    let split = tiling
        .split(LeafId(0), Axis::Horizontal, usize::MAX)
        .unwrap();
    let intermediate = snapshot(&tiling);
    tiling.split(split, Axis::Vertical, usize::MAX).unwrap();
    let final_layout = snapshot(&tiling);
    let mut saves = LayoutSaveSchedule::default();
    saves.restored(original.clone());
    let now = Instant::now();
    let later = |ms| now + Duration::from_millis(ms);
    assert!(!saves.observe(intermediate, now));
    assert!(!saves.observe(final_layout.clone(), later(100)));
    assert!(!saves.observe(final_layout.clone(), later(399)));
    assert!(saves.observe(final_layout.clone(), later(400)));
    assert_eq!(saves.commit(|_| Err("store failed")), Err("store failed"));
    assert!(saves.observe(final_layout.clone(), later(401)));
    saves
        .commit::<()>(|layout| {
            assert_eq!(layout, &final_layout);
            Ok(())
        })
        .unwrap();
    assert!(!saves.observe(final_layout, later(900)));
    saves.checkpoint(original.clone(), later(901));
    saves
        .commit::<()>(|layout| {
            assert_eq!(layout, &original);
            Ok(())
        })
        .unwrap();
    assert!(!saves.observe(original, later(902)));
}

#[test]
fn desktop_snapshot_restores_geometry_and_advances_leaf_ids() {
    let mut source = Tiling::default();
    let second = source
        .split(LeafId(0), Axis::Horizontal, usize::MAX)
        .unwrap();
    source.split(second, Axis::Vertical, usize::MAX).unwrap();
    source.retire(LeafId(0));
    let snapshot = snapshot(&source);
    let mut restored = restore(&snapshot).unwrap();
    assert_eq!(super::snapshot(&restored), snapshot);
    assert_eq!(
        restored.project(1200.0, 900.0, 8.0, 100.0).leaves,
        source.project(1200.0, 900.0, 8.0, 100.0).leaves
    );
    let next = restored
        .split(restored.active(), Axis::Horizontal, usize::MAX)
        .unwrap();
    assert!(next.0 > second.0);
}

#[test]
fn dock_restore_keeps_the_original_index_of_a_known_tab_after_an_unknown_kind() {
    use octarium_domain::workspace::PanelSnapshot;

    let mut layout = snapshot(&Tiling::default());
    let LayoutNode::Leaf { tabs, selected, .. } = &mut layout.root else {
        unreachable!();
    };
    for raw in [
        r#"{"kind":"future-widget"}"#,
        r#"{"kind":"demo","key":"demo-1"}"#,
    ] {
        tabs.push(PanelSnapshot {
            panel_name: "panel".into(),
            children: Vec::new(),
            info: PanelSnapshotInfo::Panel(raw.parse().unwrap()),
        });
    }
    *selected = Some(1);

    let restored = restore_for_dock(&layout, |panel| {
        // The window hands the panel over untouched; naming it is the binder's job.
        Ok(Some(
            panel
                .0
                .get("key")
                .and_then(|key| key.as_str())
                .unwrap_or("future-widget")
                .to_owned(),
        ))
    })
    .unwrap();
    let [(leaf, tabs)] = restored.leaves.as_slice() else {
        panic!("expected one saved leaf");
    };
    assert_eq!(*leaf, LeafId(0));
    assert_eq!(tabs.items, ["future-widget", "demo-1"]);
    assert_eq!(tabs.selected.as_deref(), Some("demo-1"));
}

#[test]
fn dock_restore_rejects_two_saved_tabs_that_bind_the_same_item() {
    use octarium_domain::workspace::PanelSnapshot;

    let mut layout = snapshot(&Tiling::default());
    let LayoutNode::Leaf { tabs, selected, .. } = &mut layout.root else {
        unreachable!();
    };
    for raw in [
        r#"{"kind":"demo","key":"one"}"#,
        r#"{"kind":"demo","key":"two"}"#,
    ] {
        tabs.push(PanelSnapshot {
            panel_name: "panel".into(),
            children: Vec::new(),
            info: PanelSnapshotInfo::Panel(raw.parse().unwrap()),
        });
    }
    *selected = Some(0);

    let mut bound = 0;
    let restored = restore_for_dock(&layout, |_| {
        bound += 1;
        Ok(Some("same binding"))
    });
    assert_eq!(bound, 2);
    assert_eq!(
        restored.err().as_deref(),
        Some("duplicate saved desktop tab")
    );
}

#[test]
fn desktop_restore_rejects_unbounded_leaf_registry() {
    use octarium_domain::workspace::{DesktopLayout, LayoutNode};
    let source = DesktopLayout {
        version: 1,
        root: LayoutNode::Leaf {
            id: u32::MAX,
            tabs: vec![],
            selected: None,
        },
        active_leaf: u32::MAX,
        focus: None,
        closed_session_tab_ids: Vec::new(),
        session_tab_labels: Default::default(),
    };
    assert!(restore(&source).is_err());
}
