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
