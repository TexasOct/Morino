use super::*;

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
    use octarium_domain::workspace::{BrowserTabId, PanelSnapshot, encode_panel_snapshot};

    let browser = WorkspacePanelPayload::Browser {
        id: BrowserTabId::new(),
        url: None,
    };
    let mut layout = snapshot(&Tiling::default());
    let LayoutNode::Leaf { tabs, selected, .. } = &mut layout.root else {
        unreachable!();
    };
    tabs.push(PanelSnapshot {
        panel_name: "future".into(),
        children: Vec::new(),
        info: PanelSnapshotInfo::Panel(r#"{"kind":"future-widget"}"#.parse().unwrap()),
    });
    tabs.push(encode_panel_snapshot(&browser));
    *selected = Some(1);

    let restored = restore_for_dock(&layout).unwrap();
    let [leaf] = restored.leaves.as_slice() else {
        panic!("expected one saved leaf");
    };
    let [(index, restored_tab)] = leaf.tabs.as_slice() else {
        panic!("expected one known saved tab");
    };
    assert_eq!(leaf.id, LeafId(0));
    assert_eq!(leaf.selected, Some(1));
    assert_eq!(*index, 1);
    assert_eq!(restored_tab.key(), browser.key());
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
