//! Collapsed disclosable rows defer section trees (`TextDocument`/`TextView`/toolbars)
//! until expanded, and plain/settled rows avoid mounting unused header/wave branches.
use super::*;

fn tool_fixture(section_count: usize) -> impl IntoElement {
    let mut tool = row(3100, 1, "line 0");
    tool.presentation = RowPresentation::Inset;
    tool.activity_visual = ActivityVisual::Tool;
    tool.activity_state = Some(crate::domain::ActivityState::Succeeded);
    tool.disclosure = true;
    tool.expandable = true;
    tool.title = "Run".into();
    tool.summary = "echo ok".into();
    let template = tool.sections[0].clone();
    tool.sections = (0..section_count)
        .map(|i| {
            let mut section = template.clone();
            section.key = (tool.id, None, i, 0);
            section.presentation = SectionPresentation::Code;
            section.kind = ReadingKind::Code(Some("json".into()));
            section.label = format!("Part {i}");
            section.text = format!(r#"{{"index":{i},"payload":"value-{i}"}}"#).into();
            section
        })
        .collect();
    fixture_row(tool, false, false)
}

#[component]
fn CollapsedOneSectionTool() -> impl IntoElement {
    tool_fixture(1)
}

#[component]
fn CollapsedTwentySectionTool() -> impl IntoElement {
    tool_fixture(20)
}

#[component]
fn TwoAssistantRowsNoFooterCopyOnFirst() -> impl IntoElement {
    let mut first = row(3101, 1, "settled assistant body");
    first.presentation = RowPresentation::Assistant;
    let mut second = row(3101, 2, "later assistant follow-up");
    second.presentation = RowPresentation::Assistant;
    let rows = signal(vec![first, second]);
    let current = computed(move || rows.get());
    let disclosures = signal(HashMap::new());
    let copy = signal_with(
        std::rc::Rc::new(std::cell::RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    let reading = Reading::new(current);
    let first_signal = computed(move || rows.with(|r| r[0].clone()));
    view().child(
        reading.message_row(
            // Drive with a ReadSignal for the first row; message_row validates non-header prose.
            {
                let sig = signal(first_signal.get_untracked());
                sig.read_only()
            },
            disclosures,
            RowStyle::Session,
            copy.read_only(),
        ),
    )
}

fn mount_count(root: Root) -> (Core<ApproxTextEngine>, Mount) {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(640.0), Points(500.0)),
    );
    core.set_components(nsh_base::registry());
    core.set_content_culling(false);
    core.mount_root(&root);
    let mut state = Mount::default();
    state.collect(&mut core);
    (core, state)
}

#[test]
fn collapsed_disclosable_tool_rows_do_not_mount_sections_until_expanded() {
    let (small_core, small_state) = mount_count(Root::new::<CollapsedOneSectionTool>(|| ()));
    let (mut large_core, mut large_state) =
        mount_count(Root::new::<CollapsedTwentySectionTool>(|| ()));

    assert_eq!(
        small_core.node_count(),
        large_core.node_count(),
        "cold collapsed rows must not mount section views or TextViews"
    );
    assert!(
        !large_state.texts.contains_key("Part 0"),
        "collapsed sections must stay unmounted until expanded"
    );
    assert!(
        !small_state
            .labels
            .keys()
            .any(|label| label.contains("Wrap") || label.contains("Format"))
    );

    let header = large_state
        .labels
        .iter()
        .find(|(label, _)| label.contains("Run"))
        .map(|(_, id)| *id)
        .expect("tool disclosure header");
    assert!(large_core.component_event(
        header,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    large_state.collect(&mut large_core);
    assert!(large_state.texts.contains_key("Part 0"));
    assert!(large_state.texts.contains_key("Part 19"));
    assert!(large_core.node_count() > small_core.node_count() + 40);
}

#[test]
fn plain_non_owner_assistant_row_mounts_tight_node_tree() {
    let (core, state) = mount_count(Root::new::<TwoAssistantRowsNoFooterCopyOnFirst>(|| ()));
    assert!(
        state.reply_copy_nodes.is_empty(),
        "non-owner prose row must not mount hidden reply copy button"
    );
    assert!(
        core.node_count() <= 16,
        "plain assistant row mounted unexpected extra nodes: {}",
        core.node_count()
    );
}
