use super::*;

#[test]
fn mixed_axes_cover_available_area_without_overlap() {
    let mut t = Tiling::default();
    let b = t.split(LeafId(0), Axis::Horizontal, usize::MAX).unwrap();
    let c = t.split(b, Axis::Vertical, usize::MAX).unwrap();
    let p = t.project(1200.0, 900.0, 8.0, 100.0);
    assert_eq!(p.leaves.len(), 3);
    assert_eq!(t.active(), c);
    let area: f32 = p
        .leaves
        .iter()
        .map(|(_, r)| r.width * r.height)
        .chain(p.boundaries.iter().map(|b| b.rect.width * b.rect.height))
        .sum();
    assert_eq!(area, 1200.0 * 900.0);
    for (i, (_, a)) in p.leaves.iter().enumerate() {
        assert!(a.width >= 100.0 && a.height >= 100.0);
        for (_, b) in &p.leaves[i + 1..] {
            assert!(
                a.x + a.width <= b.x
                    || b.x + b.width <= a.x
                    || a.y + a.height <= b.y
                    || b.y + b.height <= a.y
            );
        }
    }
}
#[test]
fn retire_primary_middle_and_last_never_reuses_ids() {
    let mut t = Tiling::default();
    let b = t.split(LeafId(0), Axis::Horizontal, usize::MAX).unwrap();
    let c = t.split(b, Axis::Vertical, usize::MAX).unwrap();
    t.focus(b);
    assert_eq!(t.retire(b), Some(c));
    t.retire(LeafId(0));
    assert_eq!(t.leaves(), vec![c]);
    let empty = t.retire(c).unwrap();
    assert!(empty.0 > c.0);
    assert_eq!(t.leaves(), vec![empty]);
    let next = t.split(empty, Axis::Vertical, usize::MAX).unwrap();
    assert!(next.0 > empty.0);
    assert_eq!(t.retire(LeafId(0)), None);
}
#[test]
fn resize_clamps_minimums_rejects_nonfinite_and_compact_is_reversible() {
    let mut t = Tiling::default();
    t.split(LeafId(0), Axis::Horizontal, usize::MAX);
    let boundary = t.project(1000.0, 800.0, 10.0, 200.0).boundaries[0];
    t.resize(boundary.id, 1.0);
    let p = t.project(1000.0, 800.0, 10.0, 200.0);
    assert_eq!(p.leaves[1].1.width, 200.0);
    let saved = t.clone();
    t.resize(boundary.id, f32::NAN);
    t.resize(boundary.id, f32::INFINITY);
    assert_eq!(t, saved);
    assert_eq!(t.display(300.0, 250.0, 10.0, 200.0).leaves.len(), 1);
    assert_eq!(t, saved);
    assert_eq!(t.display(1000.0, 800.0, 10.0, 200.0), p);
}

#[test]
fn restore_validates_the_tree_and_allocates_fresh_ids() {
    let mut tree = Tiling::default();
    let right = tree.split_at(LeafId(0), Edge::Right, 8).unwrap();
    let bottom = tree.split_at(right, Edge::Bottom, 8).unwrap();
    // Retire the original root split so the source's live IDs differ from
    // those reconstructed in traversal order.
    assert!(tree.relocate(LeafId(0), bottom, Edge::Left));
    tree.focus(bottom);
    let source = tree.project(1200.0, 900.0, 8.0, 100.0);
    let shape = tree.topology();
    assert!(Tiling::from_topology(shape.clone(), LeafId(8)).is_none());
    let mut restored = Tiling::from_topology(shape.clone(), bottom).unwrap();
    let projected = restored.project(1200.0, 900.0, 8.0, 100.0);
    assert_eq!(projected.leaves, source.leaves);
    assert_eq!(restored.topology(), shape);
    assert_ne!(projected.boundaries[0].id, source.boundaries[0].id);
    assert_eq!(restored.active(), bottom);
    assert_eq!(restored.focus_revision(), 0);
    restored.reserve_leaf_ids(7);
    assert_eq!(restored.split_at(bottom, Edge::Right, 8), Some(LeafId(7)));
    let before = restored.clone();
    assert_eq!(restored.split_at(bottom, Edge::Right, 8), None);
    assert_eq!(restored, before);

    let split = |ratio, second| Topology::Split {
        axis: Axis::Horizontal,
        ratio,
        first: Box::new(Topology::Leaf(LeafId(0))),
        second: Box::new(Topology::Leaf(second)),
    };
    assert!(Tiling::from_topology(split(0.5, LeafId(0)), LeafId(0)).is_none());
    assert!(Tiling::from_topology(split(f32::NAN, LeafId(1)), LeafId(0)).is_none());
    assert!(Tiling::from_topology(split(0.5, LeafId(usize::MAX)), LeafId(0)).is_none());
}
