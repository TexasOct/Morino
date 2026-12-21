use std::{sync::Arc, time::Duration};

use octarium_domain::{ActivityState, settings::locale::SupportedLocale};
use serde_json::json;

use super::*;
use crate::presentation::{DetailSection, InformationModel, SourceKey, SourceRef};

mod occurrences;
mod sharing;

#[test]
fn activity_visual_uses_producer_kind_not_label_or_outcome() {
    let locale = SessionLocale::new(SupportedLocale::ZhCn);
    for (kind, expected) in [
        (InformationKind::Thinking, ActivityVisual::Thinking),
        (InformationKind::Tool, ActivityVisual::Tool),
        (InformationKind::Terminal, ActivityVisual::Tool),
        (InformationKind::ExecutionCode, ActivityVisual::Code),
        (InformationKind::CodePreview, ActivityVisual::Code),
        (InformationKind::Raw, ActivityVisual::Other),
    ] {
        for state in [
            None,
            Some(ActivityState::Succeeded),
            Some(ActivityState::Failed),
        ] {
            let row = DisplayRow {
                sent_at: None,
                key: DisplayKey(1),
                sources: Vec::new(),
                body: DisplayBody::Information(InformationModel {
                    kind: kind.clone(),
                    // Deliberately misleading: styling must never parse this label.
                    label: Some("Thinking terminal success".into()),
                    summary: Default::default(),
                    sections: Vec::new(),
                    expandable: true,
                    error: state == Some(ActivityState::Failed),
                    state,
                    timing: None,
                    execution_duration: None,
                }),
            };
            let projected = native_row(1, &row, &locale, None);
            assert_eq!(projected.activity_visual, expected);
            assert_eq!(projected.error, state == Some(ActivityState::Failed));
        }
    }
}

#[test]
fn shared_reading_kind_preserves_language_raw_copy_and_source_keys_across_locales() {
    let raw: Arc<str> = "let value = 42;".into();
    let mut code = Content::text(raw.to_string());
    code.read_output(true, Some("src/main.rs"));
    let source = SourceRef {
        user: false,
        key: SourceKey(7),
        timeline_index: Some(0),
        epoch: None,
        block_index: 0,
    };
    let mut groups = ActivityGroups::default();
    groups.rows.push(DisplayRow {
        sent_at: None,
        key: DisplayKey(4),
        sources: vec![source.clone()],
        body: DisplayBody::Information(InformationModel {
            kind: InformationKind::Tool,
            label: Some("producer tool name".into()),
            summary: Default::default(),
            sections: vec![
                DetailSection {
                    kind: SectionKind::Input,
                    sources: vec![source.clone()],
                    contents: vec![Content::json(&json!({"path": "src/main.rs"}))],
                },
                DetailSection {
                    kind: SectionKind::Output,
                    sources: vec![source.clone()],
                    contents: vec![code],
                },
                DetailSection {
                    kind: SectionKind::Source,
                    sources: vec![source],
                    contents: vec![Content::json(&json!({"producer": "Working"}))],
                },
            ],
            expandable: true,
            error: false,
            state: Some(ActivityState::Succeeded),
            timing: None,
            execution_duration: Some(Duration::from_millis(4)),
        }),
    });
    let namespace = next_namespace();
    let english = project(
        namespace,
        &groups,
        &SessionLocale::new(SupportedLocale::EnUs),
        None,
    );
    let chinese = project(
        namespace,
        &groups,
        &SessionLocale::new(SupportedLocale::ZhCn),
        None,
    );
    assert_eq!(english[0].activity_visual, ActivityVisual::Tool);
    assert_eq!(chinese[0].activity_visual, ActivityVisual::Tool);
    assert_eq!(english[0].id, chinese[0].id);
    assert_eq!(chinese[0].title, "producer tool name");
    assert_eq!(chinese[0].sections[0].label, "输出");
    assert_eq!(chinese[0].sections[1].label, "输入");
    assert_eq!(english[0].sections.len(), 2);
    assert_eq!(chinese[0].sections.len(), 2);
    assert_eq!(english[0].sections[0].label, "Output");
    assert_eq!(english[0].sections[1].label, "Input");
    assert_eq!(chinese[0].activity_state, Some(ActivityState::Succeeded));
    assert_eq!(
        chinese[0].execution_duration,
        Some(Duration::from_millis(4))
    );
    assert!(!chinese[0].status.contains("4ms"));
    for (en, zh) in english[0].sections.iter().zip(&chinese[0].sections) {
        assert_eq!(en.key, zh.key);
        assert_eq!(en.text, zh.text);
        assert_eq!(en.kind, zh.kind);
        assert_eq!(en.formatted, zh.formatted);
    }
    let output = &chinese[0].sections[0];
    assert_eq!(output.kind, ReadingKind::Code(Some("rs".into())));
    assert_eq!(find_section(&chinese, output.key).unwrap().text, raw);
    // Filtering preserves the producer section index used for Copy identity.
    assert_eq!(output.key.2, 1);
    assert!(
        chinese[0]
            .sections
            .iter()
            .all(|section| !section.text.contains("Working"))
    );

    let DisplayBody::Information(info) = &mut groups.rows[0].body else {
        unreachable!()
    };
    info.sections
        .retain(|section| section.kind == SectionKind::Source);
    let source_only = project(
        namespace,
        &groups,
        &SessionLocale::new(SupportedLocale::EnUs),
        None,
    );
    assert!(source_only[0].sections.is_empty());
    assert!(!source_only[0].expandable);

    let DisplayBody::Information(info) = &mut groups.rows[0].body else {
        unreachable!()
    };
    info.kind = InformationKind::Raw;
    assert!(
        project(
            namespace,
            &groups,
            &SessionLocale::new(SupportedLocale::EnUs),
            None
        )
        .is_empty()
    );
}

#[test]
fn appending_raw_evidence_does_not_hide_the_tool_group() {
    let locale = SessionLocale::new(SupportedLocale::EnUs);
    let info = |key, kind, label: &str| DisplayRow {
        sent_at: None,
        key: DisplayKey(key),
        sources: vec![],
        body: DisplayBody::Information(InformationModel {
            kind,
            label: Some(label.into()),
            summary: Default::default(),
            sections: vec![],
            expandable: false,
            error: false,
            state: Some(ActivityState::Succeeded),
            timing: None,
            execution_duration: None,
        }),
    };
    let tool = info(1, InformationKind::Tool, "shell");
    let raw = info(2, InformationKind::Raw, "provider-only evidence");
    let mut groups = ActivityGroups::default();
    groups.rebuild(std::slice::from_ref(&tool), |_| false);
    let before = project(1, &groups, &locale, None);
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].children.len(), 1);

    groups.rebuild(&[tool, raw.clone()], |_| false);
    let after = project(1, &groups, &locale, None);
    assert_eq!(after.len(), 1, "trailing raw evidence hid the entire group");
    assert!(after[0].group && after[0].disclosure);
    assert_eq!(after[0].id, before[0].id);
    assert_eq!(after[0].status, before[0].status);
    assert_eq!(after[0].children, before[0].children);

    groups.rebuild(&[raw], |_| false);
    assert!(project(1, &groups, &locale, None).is_empty());
}

#[test]
fn tool_duration_preserves_explicit_timing_provenance_without_inventing_a_clock() {
    use crate::domain::session::activity::ActivityTiming;
    for (timing, expected) in [
        (None, None),
        (
            Some(ActivityTiming::Running {
                started_at: Instant::now(),
            }),
            None,
        ),
        (
            Some(ActivityTiming::Completed {
                elapsed: Duration::from_millis(5),
            }),
            Some(Duration::from_millis(5)),
        ),
        (
            Some(ActivityTiming::Reported {
                elapsed: Duration::ZERO,
            }),
            Some(Duration::ZERO),
        ),
    ] {
        let row = DisplayRow {
            sent_at: None,
            key: DisplayKey(1),
            sources: Vec::new(),
            body: DisplayBody::Information(InformationModel {
                kind: InformationKind::Tool,
                label: None,
                summary: Default::default(),
                sections: Vec::new(),
                expandable: true,
                error: false,
                state: Some(ActivityState::Running),
                timing,
                execution_duration: None,
            }),
        };
        assert_eq!(
            native_row(1, &row, &SessionLocale::new(SupportedLocale::EnUs), None)
                .execution_duration,
            expected
        );
    }
}

#[test]
fn typed_group_state_uses_all_descendants_without_inheriting_last_duration() {
    use ActivityState::*;
    let locale = SessionLocale::new(SupportedLocale::EnUs);
    for (states, expected) in [
        (vec![Some(Running), Some(Succeeded)], Some(Running)),
        (vec![Some(Queued), Some(Succeeded)], Some(Queued)),
        (
            vec![Some(WaitingForInput), Some(Succeeded)],
            Some(WaitingForInput),
        ),
        (vec![Some(Failed), Some(Running)], Some(Running)),
        (vec![Some(Failed), Some(Succeeded)], Some(Failed)),
        (vec![Some(Cancelled), Some(Succeeded)], Some(Cancelled)),
        (vec![Some(Interrupted), Some(Succeeded)], Some(Interrupted)),
        (vec![Some(Succeeded), Some(Succeeded)], Some(Succeeded)),
        (vec![None, Some(Succeeded)], None),
    ] {
        let canonical = states
            .iter()
            .enumerate()
            .map(|(index, state)| DisplayRow {
                sent_at: None,
                key: DisplayKey(index as u64 + 1),
                sources: Vec::new(),
                body: DisplayBody::Information(InformationModel {
                    kind: InformationKind::Tool,
                    label: Some("completed Running 等待".into()),
                    summary: Default::default(),
                    sections: Vec::new(),
                    expandable: true,
                    error: *state == Some(Failed),
                    state: *state,
                    timing: None,
                    execution_duration: Some(Duration::from_secs(2)),
                }),
            })
            .collect::<Vec<_>>();
        let mut groups = ActivityGroups::default();
        groups.rebuild(&canonical, |_| false);
        let native = project(1, &groups, &locale, None);
        assert_eq!(native.len(), 1);
        assert!(native[0].group);
        assert_eq!(native[0].activity_state, expected, "{states:?}");
        assert_eq!(native[0].execution_duration, None);
        assert!(native[0].status.contains("2 operations"));
        assert_eq!(native[0].error, states.contains(&Some(Failed)));
        let active = expected.filter(|state| matches!(state, Running | Queued | WaitingForInput));
        assert_eq!(
            native[0].activity_status,
            active
                .map(|state| locale.text(locale::activity_state(state)))
                .unwrap_or_default()
        );
        assert_eq!(
            native[0].accessibility_label,
            format!("{} · 2 operations", native[0].title)
        );
        assert_eq!(
            native[0]
                .children
                .iter()
                .map(|r| r.activity_state)
                .collect::<Vec<_>>(),
            states
        );
        assert!(
            native[0]
                .children
                .iter()
                .all(|r| r.execution_duration == Some(Duration::from_secs(2)))
        );
    }
}

#[test]
fn localized_work_rows_keep_elapsed_precision_real_start_and_row_identity() {
    let mut groups = ActivityGroups::default();
    groups.rows.extend([
        DisplayRow {
            sent_at: None,
            key: DisplayKey(1),
            sources: Vec::new(),
            body: DisplayBody::WorkDuration(Duration::from_millis(4)),
        },
        DisplayRow {
            sent_at: None,
            key: DisplayKey(2),
            sources: Vec::new(),
            body: DisplayBody::LiveWorkTimer,
        },
    ]);
    let namespace = next_namespace();
    let started = Instant::now();
    let english = project(
        namespace,
        &groups,
        &SessionLocale::new(SupportedLocale::EnUs),
        Some(started),
    );
    let chinese = project(
        namespace,
        &groups,
        &SessionLocale::new(SupportedLocale::ZhCn),
        Some(started),
    );
    assert_eq!(english[0].title, "Worked for 4ms");
    assert_eq!(chinese[0].title, "工作了 4ms");
    assert_eq!(chinese[1].title, "处理中");
    assert_eq!(chinese[0].work_started_at, None);
    assert_eq!(chinese[1].work_started_at, Some(started));
    assert!(english.iter().zip(&chinese).all(|(en, zh)| en.id == zh.id));
}

#[test]
fn compact_information_eligibility_keeps_typed_semantics_out_of_execution_groups() {
    use crate::domain::{
        DiagnosticOrigin,
        session::{hook::HookState, message::ExtensionNotificationLevel},
    };
    for (kind, compact) in [
        (
            InformationKind::Notice(ExtensionNotificationLevel::Info),
            true,
        ),
        (
            InformationKind::Notice(ExtensionNotificationLevel::Error),
            true,
        ),
        (
            InformationKind::Diagnostic(DiagnosticOrigin::ModelDiscovery),
            true,
        ),
        (InformationKind::MessageError, true),
        (InformationKind::Compaction, true),
        (
            InformationKind::Hook {
                state: HookState::Failed,
                live: true,
            },
            true,
        ),
        (InformationKind::HookRetention { omitted: 2 }, true),
        (
            InformationKind::Message(MessageRole::CompactionSummary),
            true,
        ),
        (InformationKind::Message(MessageRole::System), false),
        (
            InformationKind::Message(MessageRole::Custom("Info failed Tool".into())),
            false,
        ),
        (InformationKind::Image, false),
    ] {
        let original = DisplayRow {
            sent_at: None,
            key: DisplayKey(1),
            sources: Vec::new(),
            body: DisplayBody::Information(InformationModel {
                kind: kind.clone(),
                label: Some("misleading Tool success".into()),
                summary: Default::default(),
                sections: Vec::new(),
                expandable: false,
                error: false,
                state: None,
                timing: None,
                execution_duration: None,
            }),
        };
        let native = native_row(
            1,
            &original,
            &SessionLocale::new(SupportedLocale::EnUs),
            None,
        );
        assert_eq!(native.compact_info, compact, "{kind:?}");
        assert_eq!(
            native.activity_visual,
            ActivityVisual::Other,
            "not an execution kind"
        );
        let boundary = matches!(
            kind,
            InformationKind::Compaction
                | InformationKind::MessageError
                | InformationKind::Notice(ExtensionNotificationLevel::Error)
                | InformationKind::Message(MessageRole::CompactionSummary)
        );
        let grouped = compact && !boundary
            || matches!(
                kind,
                InformationKind::Message(MessageRole::System | MessageRole::Custom(_))
            );
        if grouped {
            let mut groups = ActivityGroups::default();
            groups.rebuild(&[original], |_| false);
            assert_eq!(groups.headers.len(), 1, "{kind:?} joins the work group");
            assert_eq!(
                groups
                    .headers
                    .values()
                    .next()
                    .unwrap()
                    .operations_label(&SessionLocale::new(SupportedLocale::EnUs)),
                "0 operations"
            );
        } else if compact {
            let mut groups = ActivityGroups::default();
            groups.rebuild(&[original], |_| false);
            assert_eq!(groups.headers.len(), 0, "{kind:?} stays a first-level item");
            assert_eq!(groups.rows.len(), 1);
        }
    }
}

#[test]
fn informational_tone_follows_severity_and_stays_out_of_activity_visual() {
    use octarium_ui_kit::design::FeedbackLevel;

    use crate::domain::{DiagnosticOrigin, session::message::ExtensionNotificationLevel as Level};
    for (kind, tone) in [
        (InformationKind::Notice(Level::Info), FeedbackLevel::Info),
        (
            InformationKind::Notice(Level::Warning),
            FeedbackLevel::Warning,
        ),
        (
            InformationKind::Notice(Level::Unknown("custom".into())),
            FeedbackLevel::Warning,
        ),
        (InformationKind::Notice(Level::Error), FeedbackLevel::Error),
        (
            InformationKind::Diagnostic(DiagnosticOrigin::Unspecified),
            FeedbackLevel::Error,
        ),
        (InformationKind::MessageError, FeedbackLevel::Error),
        (InformationKind::Tool, FeedbackLevel::Info),
    ] {
        let original = DisplayRow {
            sent_at: None,
            key: DisplayKey(1),
            sources: Vec::new(),
            body: DisplayBody::Information(InformationModel {
                kind: kind.clone(),
                label: Some("notice".into()),
                summary: Default::default(),
                sections: Vec::new(),
                expandable: false,
                error: false,
                state: None,
                timing: None,
                execution_duration: None,
            }),
        };
        let native = native_row(
            1,
            &original,
            &SessionLocale::new(SupportedLocale::EnUs),
            None,
        );
        let expected = if matches!(kind, InformationKind::Tool) {
            None
        } else {
            Some(tone)
        };
        assert_eq!(native.alert, expected, "{kind:?}");
        if expected.is_some() {
            assert_eq!(native.activity_visual, ActivityVisual::Other, "{kind:?}");
            assert!(native.disclosure, "notices and failures fold by kind");
        }
    }
}

#[test]
fn prose_boundary_keeps_earlier_work_failure_and_running_state() {
    for state in [ActivityState::Failed, ActivityState::Running] {
        let operation = DisplayRow {
            sent_at: None,
            key: DisplayKey(90),
            sources: Vec::new(),
            body: DisplayBody::Information(InformationModel {
                kind: InformationKind::Thinking,
                label: None,
                summary: Default::default(),
                sections: Vec::new(),
                expandable: false,
                error: state == ActivityState::Failed,
                state: Some(state),
                timing: None,
                execution_duration: None,
            }),
        };
        let prose = DisplayRow {
            sent_at: None,
            key: DisplayKey(91),
            sources: Vec::new(),
            body: DisplayBody::Prose {
                role: MessageRole::Assistant,
                blocks: vec![crate::presentation::ProseBlock {
                    literal_json: false,
                    text: Some("unknown commentary".into()),
                    image: None,
                    file: None,
                    markdown_context: None,
                }],
            },
        };
        let mut groups = ActivityGroups::default();
        groups.rebuild(&[operation, prose], |_| false);
        let rows = project(
            900,
            &groups,
            &SessionLocale::new(SupportedLocale::EnUs),
            None,
        );
        assert_eq!(rows.len(), 2);
        assert!(!rows[1].group);
        assert_eq!(rows[0].activity_state, Some(state));
        assert_eq!(rows[0].error, state == ActivityState::Failed);
        assert_eq!(rows[0].status, "1 operation");
    }
}

#[test]
fn consecutive_identical_alerts_fold_and_failed_tools_stay_inside_group() {
    use octarium_domain::session::message::ExtensionNotificationLevel as Level;
    let locale = SessionLocale::new(SupportedLocale::EnUs);
    let alert_row = |key: u64, message: &str| DisplayRow {
        sent_at: None,
        key: DisplayKey(key),
        sources: Vec::new(),
        body: DisplayBody::Information(InformationModel {
            kind: InformationKind::Notice(Level::Error),
            label: None,
            summary: Default::default(),
            sections: vec![DetailSection {
                kind: SectionKind::Detail,
                sources: Vec::new(),
                contents: vec![Content::text(message.to_string())],
            }],
            expandable: true,
            error: true,
            state: None,
            timing: None,
            execution_duration: None,
        }),
    };
    let mut groups = ActivityGroups::default();
    groups.rows = vec![
        alert_row(1, "same failure"),
        alert_row(2, "same failure"),
        alert_row(3, "other failure"),
    ];
    let rows = project(7, &groups, &locale, None);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].repeat_count, 2);
    assert_eq!(rows[1].repeat_count, 1);

    let failed_tool = DisplayRow {
        sent_at: None,
        key: DisplayKey(10),
        sources: Vec::new(),
        body: DisplayBody::Information(InformationModel {
            kind: InformationKind::Tool,
            label: None,
            summary: Default::default(),
            sections: Vec::new(),
            expandable: false,
            error: true,
            state: Some(ActivityState::Failed),
            timing: None,
            execution_duration: None,
        }),
    };
    let mut groups = ActivityGroups::default();
    groups.rebuild(&[failed_tool], |_| false);
    let rows = project(7, &groups, &locale, None);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].group);
    assert_eq!(rows[0].children.len(), 1);
    assert!(rows[0].children[0].error);
    assert_eq!(
        rows[0].children[0].activity_state,
        Some(ActivityState::Failed)
    );
}
