//! Native saved/live messages use the same quiet disclosure in Session and Child.
use super::*;
use crate::domain::settings::locale::SupportedLocale;

fn fixtures() -> Vec<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/subagent-notices.json"
    )))
    .unwrap()["entries"]
        .as_array()
        .unwrap()
        .clone()
}

fn project(raw: serde_json::Value, live: bool, locale: SupportedLocale) -> Vec<TranscriptRow> {
    super::supervisor_notice::project_locale(raw, live, locale)
}

#[test]
fn subagent_notices_saved_and_live_have_typed_previews_exact_sources_and_no_operation_state() {
    let entries = fixtures();
    for live in [false, true] {
        for (index, title) in [
            "Attention required",
            "Result notice",
            "Delivery failed",
            "Result notice",
        ]
        .into_iter()
        .enumerate()
        {
            let raw = &entries[index];
            let rows = project(raw.clone(), live, Default::default());
            assert_eq!(rows.len(), 1);
            let row = &rows[0];
            assert_eq!(row.title, title);
            assert!(row.compact_info && row.disclosure && row.expandable);
            assert_eq!(row.activity_visual, ActivityVisual::Notice);
            assert!(!row.group && !row.error);
            assert_eq!(row.activity_state, None);
            assert!(row.status.is_empty());
            assert_eq!(row.sections.len(), 3);
            assert_eq!(row.sections[2].label, "Raw record");
            assert_eq!(row.sections[0].label, "Original message");
            assert_eq!(
                row.sections[0].text.as_ref(),
                raw["content"].as_str().unwrap()
            );
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&row.sections[1].text).unwrap(),
                raw["details"]
            );
            assert!(
                row.sections.iter().all(
                    |section| section.kind == ReadingKind::Plain && section.formatted.is_none()
                )
            );
        }
        let control = project(entries[0].clone(), live, Default::default());
        assert!(control[0].summary.contains("scout · 1m 0s"));
        assert!(!control[0].summary.contains("subagent({"));
        let result = project(entries[1].clone(), live, Default::default());
        assert_eq!(result[0].summary, "scout · completed · developer · failed");
        let mut hidden = entries[0].clone();
        hidden["display"] = false.into();
        assert!(project(hidden, live, Default::default()).is_empty());
        let mut unknown = entries[0].clone();
        unknown["details"]["event"]["to"] = "unknown-state".into();
        let fallback = project(unknown, live, Default::default());
        assert!(
            fallback
                .iter()
                .all(|row| row.activity_visual != ActivityVisual::Notice)
        );
        assert!(
            fallback
                .iter()
                .flat_map(|row| &row.sections)
                .any(|section| section.text.contains("Subagent needs attention: scout"))
        );
    }
}

#[test]
fn native_notice_unknown_envelope_and_block_metadata_remain_inspectable_after_transport() {
    for live in [false, true] {
        for mut raw in fixtures() {
            let text = raw["content"].as_str().unwrap().to_owned();
            raw["content"] =
                serde_json::json!([{"type":"text", "text":text, "futureBlock":{"value":42}}]);
            raw["futureEnvelope"] = serde_json::json!({"opaque":true});
            let rows = project(raw, live, Default::default());
            let row = &rows[0];
            assert_eq!(row.sections[0].text.as_ref(), text);
            let residual = row
                .sections
                .iter()
                .find(|section| section.label == "Raw record")
                .unwrap();
            let source: serde_json::Value = serde_json::from_str(&residual.text).unwrap();
            assert_eq!(source["futureEnvelope"], serde_json::json!({"opaque":true}));
            assert_eq!(source["content"][0]["futureBlock"]["value"], 42);
            assert_eq!(residual.kind, ReadingKind::Plain);
        }
    }
}

#[test]
fn subagent_notice_localization_and_large_mixed_result_previews_use_delivery_statuses() {
    let entries = fixtures();
    for (index, title) in ["需要关注", "结果通知", "送达失败", "结果通知"]
        .into_iter()
        .enumerate()
    {
        let rows = project(entries[index].clone(), false, SupportedLocale::ZhCn);
        assert_eq!(rows[0].title, title);
        assert_eq!(rows[0].sections[0].label, "原始消息");
    }
    let mut raw = entries[1].clone();
    raw["details"]["runs"] = serde_json::json!([
        {"agent":"one", "status":"completed"},
        {"agent":"two", "status":"failed"},
        {"agent":"three", "status":"paused"},
        {"agent":"four", "status":"stopped"}
    ]);
    let english = project(raw.clone(), false, Default::default());
    assert_eq!(
        english[0].summary,
        "one · completed · two · failed · three · paused · +1 more"
    );
    let chinese = project(raw, true, SupportedLocale::ZhCn);
    assert_eq!(
        chinese[0].summary,
        "one · 已完成 · two · 失败 · three · 已暂停 · 另有 1 项"
    );
}

#[test]
fn subagent_notice_live_previews_retain_typed_details_before_commit_without_operation_groups() {
    use crate::{
        presentation::Presentation,
        transcript_input::{TranscriptRead, TranscriptRevision},
    };
    for entry in fixtures() {
        let mut raw = entry.clone();
        raw["role"] = "custom".into();
        raw["futureEnvelope"] = serde_json::json!({"opaque":true});
        let octarium_pi::protocol::DecodedRecord::Event(event) =
            octarium_pi::protocol::decode_record(
                serde_json::json!({"type":"message_start", "message":raw}),
            )
        else {
            panic!("native message_start")
        };
        let mut state = crate::domain::ConversationState::default();
        state.apply(*event);
        state.streaming = Some(super::supervisor_notice::wire_stream(
            state.streaming.as_ref().unwrap(),
        ));
        let metadata = state.streaming.as_ref().unwrap().message.as_ref().unwrap();
        assert!(metadata.notice.is_some());
        assert_eq!(
            metadata.details.as_ref().map(|raw| raw.value()).as_deref(),
            Some(&entry["details"])
        );
        let mut p = Presentation::default();
        let activities = std::collections::BTreeMap::new();
        p.update_read(
            TranscriptRead::new(
                &state.timeline,
                state.streaming.as_ref(),
                state.streaming_hidden,
                &state.phase,
                &activities,
                TranscriptRevision::Canonical(0),
                TranscriptRevision::Canonical(1),
                None,
                None,
                &[],
                None,
            ),
            |_, _| true,
        );
        let mut groups = ActivityGroups::default();
        groups.rebuild(&p.rows, |_| false);
        let grouped = rows::project(433, &groups, &SessionLocale::new(Default::default()), None);
        assert!(
            grouped
                .iter()
                .any(|r| r.group && r.status == "0 operations")
        );
        let rows = canonical_children(grouped);
        let row = rows
            .iter()
            .find(|row| row.activity_visual == ActivityVisual::Notice)
            .expect("typed live preview");
        assert!(row.compact_info && row.disclosure);
        assert_eq!(row.activity_state, None);
        assert!(row.status.is_empty());
        let residual = row
            .sections
            .iter()
            .find(|section| section.label == "Raw record")
            .unwrap();
        let source: serde_json::Value = serde_json::from_str(&residual.text).unwrap();
        assert_eq!(source["futureEnvelope"], serde_json::json!({"opaque":true}));
        assert_eq!(
            row.sections[0].text.as_ref(),
            entry["content"].as_str().unwrap()
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&row.sections[1].text).unwrap(),
            entry["details"]
        );
        assert!(rows.iter().all(|row| !row.group));
    }
}

#[test]
fn adjacent_native_notices_share_work_group_but_remain_individual_zero_operation_annotations() {
    use crate::{
        presentation::Presentation,
        transcript_input::{TranscriptRead, TranscriptRevision},
    };
    let mut state = crate::domain::ConversationState::default();
    state.apply_history_batch(
        octarium_pi::history::entry::decode_history_batch(
            serde_json::json!({"entries": fixtures()}),
        ),
        crate::domain::HistoryApplyMode::Full,
    );
    let mut p = Presentation::default();
    let activities = std::collections::BTreeMap::new();
    p.update_read(
        TranscriptRead::new(
            &state.timeline,
            None,
            false,
            &state.phase,
            &activities,
            TranscriptRevision::Canonical(0),
            TranscriptRevision::NoStream,
            None,
            None,
            &[],
            None,
        ),
        |_, _| true,
    );
    let mut groups = ActivityGroups::default();
    groups.rebuild(&p.rows, |_| false);
    let rows = rows::project(433, &groups, &SessionLocale::new(Default::default()), None);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].group);
    assert_eq!(rows[0].status, "0 operations");
    let children = &rows[0].children;
    assert_eq!(children.len(), 4);
    assert!(
        children
            .iter()
            .all(|row| !row.group && row.activity_visual == ActivityVisual::Notice)
    );
    assert_eq!(
        children
            .iter()
            .map(|row| row.id)
            .collect::<HashSet<_>>()
            .len(),
        4
    );
}

#[derive(Clone, PartialEq, Props)]
struct SubagentProps {
    child: bool,
}

#[component]
fn Subagent(props: SubagentProps, _: Scope<NoEvent>) -> impl IntoElement {
    nsh_core::element::set_tokens(style::tokens());
    let source = signal(project(fixtures()[0].clone(), false, Default::default()));
    let stale = signal(false);
    let current = computed(move || {
        let mut rows = source.get();
        if stale.get() {
            for section in &mut rows[0].sections {
                section.text = "replacement".into();
            }
        }
        rows
    });
    let copy = signal_with(
        std::rc::Rc::new(std::cell::RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    );
    let disclosures = signal(HashMap::new());
    view()
        .flex_col()
        .w_full()
        .child(
            nsh_base::button()
                .accessibility_label(Some("invalidate notice".into()))
                .on_press(move || stale.set(true)),
        )
        .child(each(
            move || source.get(),
            |row| row.id,
            move |row, _| {
                message_row(
                    row,
                    disclosures,
                    current,
                    if props.child {
                        RowStyle::Child
                    } else {
                        RowStyle::Session
                    },
                    copy.read_only(),
                )
            },
        ))
}

#[test]
fn subagent_notice_mounted_compact_keyboard_focus_and_exact_copy_in_both_themes_and_readers() {
    for (width, dark, child) in [
        (320.0, false, false),
        (760.0, true, false),
        (320.0, true, true),
        (760.0, false, true),
    ] {
        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(width), Points(6000.0)),
        );
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.set_appearance(if dark {
            nsh_core::platform::Appearance::Dark
        } else {
            nsh_core::platform::Appearance::Light
        });
        let clipboard = std::sync::Arc::new(nsh_core::clipboard::MemoryClipboard::default());
        core.set_clipboard(Some(clipboard.clone()));
        core.mount_root(&Root::new::<Subagent>(move || SubagentProps { child }));
        let mut m = Mounted::default();
        m.collect(&mut core);
        let header = m.header("Attention required");
        assert_eq!(m.expanded[&header], Some(false));
        assert!(!m.focusable[&header]);
        assert!(m.frames[&header].size.height.0 < 90.0);
        assert!(
            m.labels
                .keys()
                .any(|label| label.contains("scout") && label.contains("1m 0s"))
        );
        assert!(
            !m.labels
                .keys()
                .any(|label| label.contains("Completed") || label.contains("operation"))
        );
        core.set_input_modality(nsh_core::platform::InputModality::Keyboard);
        core.set_states(header, nsh_core::tailwind::state::FOCUSED);
        m.collect(&mut core);
        assert!(!m.styles[&header].outline.is_visible());
        press(&mut core, &mut m, header);
        assert_eq!(m.expanded[&header], Some(true));
        let surface = m.surface(header);
        assert_eq!(
            m.styles[&surface].background_color,
            color(ColorRole::Inset, dark)
        );
        assert!(m.origin(surface).0 + m.frames[&surface].size.width.0 <= width + 0.2);
        let body = assert_type(
            &m,
            "Subagent needs attention: scout",
            typography::TOOL_COMMAND,
        );
        assert_eq!(
            m.texts[&body].text.as_str(),
            fixtures()[0]["content"].as_str().unwrap()
        );
        let copies = [
            m.labels["Copy Original message"],
            m.labels["Copy Original details (JSON)"],
            m.labels["Copy Raw record"],
        ];
        press(&mut core, &mut m, copies[0]);
        assert_eq!(
            clipboard.text().as_deref(),
            fixtures()[0]["content"].as_str()
        );
        press(&mut core, &mut m, copies[1]);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&clipboard.text().unwrap()).unwrap(),
            fixtures()[0]["details"]
        );
        press(&mut core, &mut m, copies[2]);
        let source: serde_json::Value = serde_json::from_str(&clipboard.text().unwrap()).unwrap();
        assert_eq!(source["customType"], fixtures()[0]["customType"]);
        assert_eq!(source["details"], fixtures()[0]["details"]);
        let retained = HashSet::from([header, body, copies[0], copies[1], copies[2]]);
        m.retired.clear();
        press(&mut core, &mut m, header);
        press(&mut core, &mut m, header);
        core.set_viewport(nsh_core::Size::new(
            Points(if width == 320.0 { 760.0 } else { 320.0 }),
            Points(6000.0),
        ));
        m.collect(&mut core);
        assert!(retained.is_disjoint(&m.retired));
        let invalidate = m.labels["invalidate notice"];
        press(&mut core, &mut m, invalidate);
        clipboard.set_text(Some("stale sentinel".into()));
        press(&mut core, &mut m, copies[0]);
        assert_eq!(clipboard.text().as_deref(), Some("stale sentinel"));
    }
}
