//! Production group mounts: cold descendants are deferred, visited ones retained.
use std::{cell::RefCell, rc::Rc};

use super::*;

fn group_fixture(count: usize, grouped: bool, initially_open: bool) -> impl IntoElement {
    let mut group = row(2900, 1, "");
    group.presentation = RowPresentation::Inset;
    group.group = grouped;
    group.title = "Lazy group".into();
    group.sections.clear();
    group.children = (0..count)
        .map(|i| row(2900, i as u64 + 2, &format!("child-{i}")))
        .collect();
    let id = group.id;
    let source = signal(group);
    let current = computed(move || vec![source.get()]);
    let disclosures = signal(if initially_open {
        HashMap::from([(id, true)])
    } else {
        HashMap::new()
    });
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    view()
        .child(
            nsh_base::button()
                .accessibility_label(Some("update cold child".into()))
                .on_press(move || {
                    source
                        .update(|group| group.children[0].sections[0].text = "latest child".into());
                }),
        )
        .child(message_row(
            source.read_only(),
            disclosures,
            current,
            RowStyle::Session,
            copy.read_only(),
        ))
}

#[component]
fn SmallGroup() -> impl IntoElement {
    group_fixture(1, true, false)
}

#[component]
fn LargeGroup() -> impl IntoElement {
    group_fixture(100, true, false)
}

#[component]
fn OpenGroup() -> impl IntoElement {
    group_fixture(100, true, true)
}

#[component]
fn NonGroup() -> impl IntoElement {
    group_fixture(100, false, false)
}

#[test]
fn restored_open_group_virtualizes_children_and_non_group_children_mount_immediately() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(640.0), Points(500.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&Root::new::<OpenGroup>(|| ()));
    let mut state = Mount::default();
    state.collect(&mut core);
    assert!(state.texts.contains_key("child-0"));
    assert!(
        !state.texts.contains_key("child-99"),
        "offscreen group children must stay virtualized on initial open"
    );

    let (&scroll, &content) = state
        .vertical_scrolls
        .iter()
        .max_by(|a, b| a.1.height.0.total_cmp(&b.1.height.0))
        .expect("group scroll container");
    let frame_height = state.frames[&scroll].size.height.0;
    let bottom = (content.height.0 - frame_height).max(0.0);
    core.set_scroll_offset(scroll, nsh_core::Point::new(Points(0.0), Points(bottom)), 0);
    core.component_event(
        scroll,
        nsh_core::EventKind::Scroll,
        &nsh_core::EventPayload::Scroll(nsh_core::Point::new(Points(0.0), Points(bottom))),
    );
    state.collect(&mut core);
    assert!(
        state.texts.contains_key("child-99"),
        "scrolling the group scroll view materializes tail children"
    );

    let mut non_group_core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(640.0), Points(500.0)),
    );
    non_group_core.set_components(nsh_base::registry());
    non_group_core.set_content_culling(false);
    non_group_core.mount_root(&Root::new::<NonGroup>(|| ()));
    let mut non_group = Mount::default();
    non_group.collect(&mut non_group_core);
    assert!(non_group.texts.contains_key("child-0"));
    assert!(non_group.texts.contains_key("child-99"));
}

fn mount(root: Root) -> Core<ApproxTextEngine> {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(640.0), Points(500.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&root);
    core.commit();
    core
}

#[test]
fn unopened_group_descendant_count_does_not_grow_mounted_tree() {
    let small = mount(Root::new::<SmallGroup>(|| ()));
    let large = mount(Root::new::<LargeGroup>(|| ()));
    assert_eq!(small.node_count(), large.node_count());
    eprintln!(
        "cold group nodes: 1 child={}, 100 children={}",
        small.node_count(),
        large.node_count()
    );
}

#[test]
fn updates_before_first_open_stay_unmounted_and_first_open_uses_latest_source() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(640.0), Points(500.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&Root::new::<LargeGroup>(|| ()));
    let mut state = Mount::default();
    state.collect(&mut core);
    let cold = core.node_count();
    assert!(core.component_event(
        state.labels["update cold child"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    state.collect(&mut core);
    assert_eq!(core.node_count(), cold);
    assert!(!state.texts.contains_key("latest child"));
    let header = state
        .labels
        .iter()
        .find(|(label, _)| label.contains("Lazy group"))
        .map(|(_, id)| *id)
        .expect("group disclosure");
    assert!(core.component_event(
        header,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    state.collect(&mut core);
    assert!(state.texts.contains_key("latest child"));
    assert!(!state.texts.contains_key("child-0"));
}

#[test]
fn first_open_mounts_children_then_collapse_and_reopen_retain_their_nodes() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(640.0), Points(500.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&Root::new::<LargeGroup>(|| ()));
    let mut state = Mount::default();
    state.collect(&mut core);
    assert!(!state.texts.contains_key("child-0"));
    let header = state
        .labels
        .iter()
        .find(|(label, _)| label.contains("Lazy group"))
        .map(|(_, id)| *id)
        .expect("group disclosure");
    assert!(core.component_event(
        header,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None
    ));
    state.collect(&mut core);
    let child = state.texts["child-0"];
    let opened = core.node_count();
    assert!(opened > 100, "first open really mounts descendants");
    for _ in 0..4 {
        assert!(core.component_event(
            header,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        if let Some(batch) = core.commit() {
            assert!(
                !batch.items.iter().any(|item| matches!(item,
                    MountItem::Remove { id } | MountItem::Delete { id } if *id == child
                )),
                "visited child must retain its owner"
            );
        }
        assert_eq!(core.node_count(), opened);
    }
}
