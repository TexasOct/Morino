use std::collections::BTreeMap;

use serde_json::json;

use super::*;
use crate::{
    domain::{
        ActivityState,
        session::{
            conversation::{
                CompactionItem, DiagnosticOrigin, MarkerKind, TimelineMarker, TimelineSource,
            },
            message::{ExtensionNotificationLevel, MessageVisibility},
        },
    },
    groups::ActivityGroups,
    presentation::{DisplayKey, DisplayRow},
};

fn thinking(value: &str) -> TimelineItem {
    TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Thinking(value.into())],
        json!({}),
    ))
}

fn canonical(timeline: &[TimelineItem]) -> Vec<DisplayRow> {
    let mut presentation = Presentation::default();
    presentation.update_read(read(timeline, &BTreeMap::new()), |_, _| true);
    presentation.rows
}

fn marker(kind: MarkerKind) -> TimelineItem {
    TimelineItem::Marker(TimelineMarker {
        id: format!("{kind:?}"),
        kind,
        title: "switch".into(),
        detail: None,
        state: None,
        raw: None,
        source: TimelineSource::Live,
    })
}

fn hidden(text: &str) -> TimelineItem {
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.into())],
        json!({}),
    );
    message.visibility = MessageVisibility::Hidden;
    TimelineItem::Message(message)
}

#[test]
fn reordered_sources_and_live_previews_do_not_invent_hidden_boundaries() {
    let original = canonical(&[thinking("a"), thinking("b"), thinking("c")]);
    for order in [[0, 2, 1], [2, 0, 1], [1, 0, 2]] {
        let mut live = original[0].clone();
        live.key = DisplayKey(100);
        for source in &mut live.sources {
            source.key = crate::presentation::SourceKey(100);
            source.timeline_index = None;
        }
        let rows = vec![
            original[order[0]].clone(),
            live,
            original[order[1]].clone(),
            original[order[2]].clone(),
        ];
        let mut groups = ActivityGroups::default();
        groups.rebuild(&rows, |_| false);
        assert_eq!(
            groups.headers.len(),
            1,
            "represented source permutation {order:?}"
        );
        let group = groups.headers.values().next().unwrap();
        assert_eq!(group.children.len(), 4);
        assert_eq!(
            group.children.iter().map(|row| row.key).collect::<Vec<_>>(),
            rows.iter().map(|row| row.key).collect::<Vec<_>>()
        );
    }
}

#[test]
fn paired_result_source_coverage_survives_observation_order_repositioning() {
    let call = TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::ToolCall {
            id: "tool".into(),
            name: "read".into(),
            arguments: json!({"path":"file"}).into(),
            argument_buffer: String::new(),
        }],
        json!({}),
    ));
    let mut result = NormalizedMessage::new(
        MessageRole::ToolResult,
        vec![ContentBlock::Text("result".into())],
        json!({}),
    );
    result.tool_call_id = Some("tool".into());
    result.tool_name = Some("read".into());
    result.state = Some(ActivityState::Succeeded);
    let original = canonical(&[
        thinking("first"),
        call,
        TimelineItem::Message(result),
        thinking("last"),
    ]);
    assert_eq!(original.len(), 3);
    assert_eq!(
        original[1]
            .sources
            .iter()
            .filter_map(|source| source.timeline_index)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    let rows = vec![
        original[0].clone(),
        original[2].clone(),
        original[1].clone(),
    ];
    let mut groups = ActivityGroups::default();
    groups.rebuild(&rows, |_| false);
    assert_eq!(groups.headers.len(), 1);
    assert_eq!(groups.headers.values().next().unwrap().children.len(), 3);
}

#[test]
fn reordered_sources_stay_connected_across_suppressed_records() {
    let original = canonical(&[thinking("first"), thinking(""), thinking("last")]);
    assert_eq!(original.len(), 2);
    for rows in [original.clone(), original.into_iter().rev().collect()] {
        let mut groups = ActivityGroups::default();
        groups.rebuild(&rows, |_| false);
        assert_eq!(
            groups.headers.len(),
            1,
            "an empty source is not a group boundary"
        );
        assert_eq!(groups.headers.values().next().unwrap().children.len(), 2);
    }
}

#[test]
fn turn_fatal_errors_split_action_chains_while_diagnostics_join() {
    let rows = canonical(&[
        thinking("first"),
        marker(MarkerKind::ModelChange),
        hidden("hidden receipt"),
        thinking(""),
        TimelineItem::Diagnostic {
            message: "错误 429 \"rate limit\"".into(),
            origin: DiagnosticOrigin::Unspecified,
        },
        marker(MarkerKind::ThinkingLevelChange),
        TimelineItem::Notification {
            message: "error notification".into(),
            level: ExtensionNotificationLevel::Error,
        },
        thinking("last"),
    ]);
    assert_eq!(rows.len(), 4);
    let mut groups = ActivityGroups::default();
    groups.rebuild(&rows, |_| false);
    assert_eq!(
        groups.headers.len(),
        2,
        "the error boundary splits both sides"
    );
    assert!(
        groups.headers.values().any(|group| group.children.iter().any(|child| matches!(
            &child.body,
            DisplayBody::Information(info) if info.kind == InformationKind::Diagnostic(DiagnosticOrigin::Unspecified)
        ))),
        "diagnostics join the surrounding work"
    );
    assert!(
        groups.rows.iter().any(|row| {
            !ActivityGroups::is_header(row.key)
                && matches!(
                    &row.body,
                    DisplayBody::Information(info) if info.kind == InformationKind::Notice(ExtensionNotificationLevel::Error)
                )
        }),
        "turn-fatal notifications stay a first-level item"
    );
}

#[test]
fn failed_empty_messages_keep_residue_metadata_on_the_error_row() {
    use crate::domain::session::message::PayloadCoverage;

    let failed = |text: &str| {
        let mut message = NormalizedMessage::new(MessageRole::Assistant, vec![], json!({}));
        message.error_message = Some(text.to_owned());
        message.coverage = PayloadCoverage::normalized(vec![json!({"opaque":"kept"})]);
        TimelineItem::Message(message)
    };
    let rows = canonical(&[failed("first error"), failed("second error")]);
    assert_eq!(
        rows.len(),
        2,
        "residue metadata must not add a blank assistant row"
    );
    assert!(rows.iter().all(|row| matches!(
        &row.body,
        DisplayBody::Information(info) if info.kind == InformationKind::MessageError
    )));
    assert!(rows.iter().all(|row| {
        let DisplayBody::Information(info) = &row.body else {
            return false;
        };
        info.sections
            .iter()
            .flat_map(|section| &section.contents)
            .any(|content| content.text.contains("kept"))
    }));
    let mut groups = ActivityGroups::default();
    groups.rebuild(&rows, |_| false);
    assert_eq!(
        groups.headers.len(),
        0,
        "turn-fatal message errors stay first-level items"
    );
    assert_eq!(groups.rows.len(), 2);
}

#[test]
fn compaction_is_a_first_level_item_and_a_group_boundary() {
    let compaction = TimelineItem::Compaction(CompactionItem::new(
        1,
        None,
        ActivityState::Succeeded,
        Some(NormalizedMessage::new(
            MessageRole::CompactionSummary,
            vec![ContentBlock::Text("keep every detail".into())],
            json!({}),
        )),
        None,
        TimelineSource::Live,
    ));
    let saved = TimelineItem::Message(NormalizedMessage::new(
        MessageRole::CompactionSummary,
        vec![ContentBlock::Text("saved summary".into())],
        json!({}),
    ));
    for (boundary, summary) in [(compaction, "keep every detail"), (saved, "saved summary")] {
        let rows = canonical(&[thinking("before"), boundary, thinking("after")]);
        assert_eq!(rows.len(), 3);
        let mut groups = ActivityGroups::default();
        groups.rebuild(&rows, |_| false);
        assert_eq!(groups.headers.len(), 2, "compaction truncates both sides");
        assert_eq!(groups.rows.len(), 3);
        assert!(
            groups
                .headers
                .values()
                .all(|group| group.children.len() == 1)
        );
        let compaction = &groups.rows[1];
        assert!(!ActivityGroups::is_header(compaction.key));
        let DisplayBody::Information(info) = &compaction.body else {
            panic!("compaction must remain an information row");
        };
        assert!(matches!(
            info.kind,
            InformationKind::Compaction | InformationKind::Message(MessageRole::CompactionSummary)
        ));
        assert!(
            info.sections
                .iter()
                .flat_map(|section| &section.contents)
                .any(|content| content.text.contains(summary)),
            "the first-level compaction row keeps its summary"
        );
    }
}

#[test]
fn user_messages_still_separate_action_chains() {
    let rows = canonical(&[
        thinking("first"),
        TimelineItem::Message(NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text("next input".into())],
            json!({}),
        )),
        thinking("last"),
    ]);
    let mut groups = ActivityGroups::default();
    groups.rebuild(&rows, |_| false);
    assert_eq!(groups.headers.len(), 2, "user content remains a boundary");
}

#[test]
fn all_user_sources_veto_grouping_even_when_payload_is_work_shaped() {
    use crate::domain::session::message::PayloadCoverage;
    for coverage in [
        PayloadCoverage::source_envelope(),
        PayloadCoverage::normalized(vec![json!({"opaque":"annotation"})]),
    ] {
        let mut user = NormalizedMessage::new(
            MessageRole::User,
            vec![
                ContentBlock::Text("body".into()),
                ContentBlock::Thinking("not agent work".into()),
                ContentBlock::ToolCall {
                    id: "user-tool".into(),
                    name: "read".into(),
                    arguments: json!({}).into(),
                    argument_buffer: String::new(),
                },
                ContentBlock::Unknown(json!({"arbitrary":true}).into()),
            ],
            json!({"original":"user source"}),
        );
        user.coverage = coverage;
        let rows = canonical(&[
            thinking("before"),
            TimelineItem::Message(user),
            thinking("after"),
        ]);
        let user_rows = rows
            .iter()
            .filter(|row| row.sources.iter().any(|source| source.user))
            .count();
        assert!(user_rows > 0);
        let mut groups = ActivityGroups::default();
        groups.rebuild(&rows, |_| false);
        assert_eq!(groups.headers.len(), 2);
        assert!(groups.headers.values().all(|group| {
            group
                .children
                .iter()
                .all(|child| child.sources.iter().all(|source| !source.user))
        }));
        assert_eq!(
            groups.hidden.len(),
            2,
            "only the two work children are grouped"
        );
    }
}

#[test]
fn assistant_empty_body_fallback_and_all_prose_remain_standalone() {
    for blocks in [vec![], vec![ContentBlock::Text("commentary".into())]] {
        let rows = canonical(&[
            thinking("before"),
            TimelineItem::Message(NormalizedMessage::new(
                MessageRole::Assistant,
                blocks,
                json!({}),
            )),
            thinking("after"),
        ]);
        let mut groups = ActivityGroups::default();
        groups.rebuild(&rows, |_| false);
        assert!(
            groups
                .headers
                .values()
                .all(|group| group.children.iter().all(|child| !matches!(
                    &child.body,
                    DisplayBody::Prose { .. }
                        | DisplayBody::Information(crate::presentation::InformationModel {
                            kind: InformationKind::Message(
                                MessageRole::Assistant | MessageRole::User
                            ),
                            ..
                        })
                )))
        );
    }
}
