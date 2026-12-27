//! View-boundary clones must retain immutable records, not copy row trees.
use morino_plugin_sdk::i18n::format::SentAt;

use super::*;

#[test]
fn cloning_a_row_or_view_list_does_not_clone_sections_or_descendants() {
    let mut groups = ActivityGroups::default();
    groups.rows.push(DisplayRow {
        key: DisplayKey(1),
        sent_at: None,
        sources: Vec::new(),
        body: DisplayBody::Prose {
            role: MessageRole::Assistant,
            blocks: vec![crate::message::presentation::ProseBlock {
                text: Some("a large unchanged Markdown source".into()),
                literal_json: false,
                markdown_context: None,
                image: None,
                file: None,
            }],
        },
    });
    let mut rows = project(1, &groups, &SessionLocale::new(SupportedLocale::EnUs), None);
    let mut parent = rows[0].clone();
    parent.children.push(rows.remove(0));
    let text = parent.children[0].sections[0].text.clone();
    let owners = Arc::strong_count(&text);
    let cloned = vec![parent.clone()].clone();
    assert_eq!(
        Arc::strong_count(&text),
        owners,
        "view list and keyed child clones must not recursively clone text/section owners"
    );
    assert_eq!(cloned[0], parent);
    assert!(cloned[0].same_record(&parent));
}

pub(super) fn tool(key: u64) -> DisplayRow {
    DisplayRow {
        key: DisplayKey(key),
        sent_at: None,
        sources: vec![SourceRef {
            user: false,
            key: SourceKey(key),
            timeline_index: Some(key as usize),
            epoch: None,
            block_index: 0,
        }],
        body: DisplayBody::Information(InformationModel {
            kind: InformationKind::Tool,
            label: Some(format!("tool {key}")),
            summary: Default::default(),
            sections: vec![DetailSection {
                kind: SectionKind::Output,
                sources: Vec::new(),
                contents: vec![Content::text("unchanged exact output")],
            }],
            expandable: true,
            error: false,
            state: Some(ActivityState::Running),
            timing: None,
            execution_duration: None,
        }),
    }
}

#[test]
fn full_value_reuse_preserves_unchanged_group_children_but_not_same_text_metadata() {
    let locale = SessionLocale::new(SupportedLocale::EnUs);
    let mut canonical = vec![tool(1), tool(2)];
    let mut groups = ActivityGroups::default();
    groups.rebuild(&canonical, |_| false);
    let original = project(44, &groups, &locale, None);
    assert!(original[0].group);
    let unchanged = project_reusing(44, &groups, &locale, None, &original);
    assert_eq!(unchanged, original);
    assert!(unchanged[0].same_record(&original[0]));

    // This deliberately changes no text and no stream revision. Tool facts
    // and timestamps are still part of the immutable value's identity.
    canonical[1].sent_at = SentAt::parse("2026-11-14T12:00:00Z");
    let DisplayBody::Information(info) = &mut canonical[1].body else {
        unreachable!()
    };
    info.state = Some(ActivityState::Failed);
    info.error = true;
    info.execution_duration = Some(Duration::from_millis(42));
    groups.rebuild(&canonical, |_| false);
    let changed = project_reusing(44, &groups, &locale, None, &original);
    assert_eq!(changed, project(44, &groups, &locale, None));
    assert!(!changed[0].same_record(&original[0]));
    assert!(changed[0].children[0].same_record(&original[0].children[0]));
    assert!(!changed[0].children[1].same_record(&original[0].children[1]));
    assert_eq!(
        changed[0].children[1].execution_duration,
        Some(Duration::from_millis(42))
    );
    assert!(changed[0].children[1].sent_at.is_some());

    let chinese = SessionLocale::new(SupportedLocale::ZhCn);
    let translated = project_reusing(44, &groups, &chinese, None, &changed);
    assert_eq!(translated, project(44, &groups, &chinese, None));
    assert!(!translated[0].same_record(&changed[0]));
    let replaced = project_reusing(45, &groups, &chinese, None, &translated);
    assert_eq!(replaced, project(45, &groups, &chinese, None));
    assert!(!replaced[0].same_record(&translated[0]));
    assert!(!replaced[0].children[0].same_record(&translated[0].children[0]));
}
