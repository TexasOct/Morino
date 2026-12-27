//! Exercise the production memo boundary under a real NSH reactive owner.
use std::cell::RefCell;

use nsh_core::{ApproxTextEngine, Core, MountItem, Points, element::Root};

use super::*;

thread_local! {
    static RETAINED: RefCell<Vec<TextDocument>> = const { RefCell::new(Vec::new()) };
}

#[component]
fn Documents() -> impl IntoElement {
    let mut initial = row(711, 1, "[label][target]").sections[0].clone();
    initial.markdown_context = Some("[target]: https://example.com/old".into());
    let section = signal(initial);
    let document = section_document(section.read_only(), computed(|| true));
    effect(move || {
        let document = document.get();
        // Populate both lazy caches before testing retention.
        document.has_terminal_controls();
        document.prepared_markdown();
        RETAINED.with(|retained| retained.borrow_mut().push(document));
    });
    view()
        .child(
            nsh_base::button()
                .accessibility_label(Some("metadata".into()))
                .on_press(move || {
                    section.update(|section| {
                        section.label = "localized label".into();
                        section.presentation = SectionPresentation::Inset;
                        section.kind = ReadingKind::Code(Some("rust".into()));
                    });
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("context".into()))
                .on_press(move || {
                    section.update(|section| {
                        section.markdown_context = Some("[target]: https://example.com/new".into())
                    });
                }),
        )
        .child(
            nsh_base::button()
                .accessibility_label(Some("source".into()))
                .on_press(move || {
                    section.update(|section| section.formatted = Some("changed display".into()));
                }),
        )
}

#[test]
fn metadata_retains_prepared_document_but_source_and_reference_context_invalidate_it() {
    RETAINED.with_borrow_mut(Vec::clear);
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(640.0), Points(480.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<Documents>(|| ()));
    let mut actions = HashMap::new();
    if let Some(batch) = core.commit() {
        for item in batch.items {
            if let MountItem::ViewProps { id, props } = item
                && let Some(label) = props.accessibility.label
            {
                actions.insert(label.to_string(), id);
            }
        }
    }
    assert_eq!(RETAINED.with_borrow(Vec::len), 1);
    for (action, expected) in [("metadata", 1), ("context", 2), ("source", 3)] {
        assert!(core.component_event(
            actions[action],
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        core.commit();
        assert_eq!(
            RETAINED.with_borrow(Vec::len),
            expected,
            "document requests after {action}"
        );
    }
    let retained = RETAINED.with(|retained| retained.take());
    assert!(!retained[0].same_document(&retained[1]));
    assert_eq!(retained[0].source(), retained[1].source());
    assert_ne!(
        format!("{:?}", retained[0].prepared_markdown().document()),
        format!("{:?}", retained[1].prepared_markdown().document()),
        "full-message definitions must change reference resolution"
    );
    assert_eq!(retained[2].source().as_ref(), "changed display");
}
