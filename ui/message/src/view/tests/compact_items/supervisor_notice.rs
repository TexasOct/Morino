//! Native saved/live notices through adapter, owned wire JSON and row owners.
use super::*;
use crate::{
    domain::ConversationPhase,
    presentation::Presentation,
    transcript_input::{TranscriptRead, TranscriptRevision},
};
fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/supervisor-request.json"
    )))
    .unwrap()
}
fn project(raw: serde_json::Value, live: bool) -> Vec<TranscriptRow> {
    project_locale(raw, live, Default::default())
}
pub(super) fn project_locale(
    raw: serde_json::Value,
    live: bool,
    locale: crate::domain::settings::locale::SupportedLocale,
) -> Vec<TranscriptRow> {
    let mut state = crate::domain::ConversationState::default();
    if live {
        let mut raw = raw;
        raw["role"] = serde_json::json!("custom");
        let event = octarium_pi::protocol::decode_record(
            serde_json::json!({"type":"message_end","message":raw}),
        );
        let octarium_pi::protocol::DecodedRecord::Event(event) = event else {
            panic!("expected native event")
        };
        state.apply(*event);
    } else {
        state.apply_history_batch(
            octarium_pi::history::entry::decode_history_batch(serde_json::json!({"entries":[raw]})),
            crate::domain::HistoryApplyMode::Full,
        );
    }
    // `WireTimelineItem` re-exports the domain item, so the wire shape is
    // exercised by a serde round trip rather than a type conversion.
    let timeline: Vec<crate::domain::TimelineItem> =
        serde_json::from_value::<Vec<octarium_domain::session::conversation::TimelineItem>>(
            serde_json::to_value(&state.timeline).unwrap(),
        )
        .unwrap();
    let mut p = Presentation::default();
    let activities = std::collections::BTreeMap::new();
    p.update_read(
        TranscriptRead::new(
            &timeline,
            None,
            false,
            &ConversationPhase::Settled,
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
    canonical_children(rows::project(
        431,
        &groups,
        &SessionLocale::new(locale),
        None,
    ))
}
#[test]
fn supervisor_native_notice_has_title_collapsed_details_and_no_phantom_completion() {
    for live in [false, true] {
        let rows = project(fixture(), live);
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(r.title, "Subagent decision request");
        assert!(r.compact_info && r.disclosure && r.expandable);
        assert!(!r.group);
        assert_eq!(r.activity_state, None);
        assert!(r.status.is_empty());
        assert!(r.summary.contains("需要确认"));
        assert_eq!(
            r.sections[0].text.as_ref(),
            fixture()["details"]["requestBody"].as_str().unwrap()
        );
        assert_eq!(
            r.sections[1].text.as_ref(),
            fixture()["content"].as_str().unwrap()
        );
        assert!(r.sections.iter().all(|s| s.kind != ReadingKind::Markdown));
    }
}

#[test]
fn supervisor_notice_provenance_schema_visibility_and_locale_controls() {
    for expected in [Some(true), Some(false), None] {
        let mut raw = fixture();
        if let Some(value) = expected {
            raw["details"]["expectsReply"] = serde_json::json!(value);
        } else {
            raw["details"]
                .as_object_mut()
                .unwrap()
                .remove("expectsReply");
        }
        let rows = project(raw.clone(), true);
        assert!(rows[0].disclosure);
        assert_eq!(
            rows[0].summary.contains("Reply requested"),
            expected == Some(true)
        );
        assert_eq!(rows[0].activity_state, None);
        // Text saying stopped/failed/completed is not an operation receipt.
        raw["details"]["requestBody"] = serde_json::json!("failed stopped completed");
        assert_eq!(project(raw, true)[0].activity_state, None);
    }
    for (key, value) in [
        ("expectsReply", serde_json::json!("true")),
        ("reason", serde_json::json!("unknown")),
        ("requestBody", serde_json::Value::Null),
        ("childIndex", serde_json::json!(-1)),
        ("runId", serde_json::json!(7)),
        ("requestId", serde_json::json!("")),
        ("id", serde_json::json!("conflict")),
    ] {
        let mut raw = fixture();
        raw["details"][key] = value;
        let rows = project(raw, true);
        assert!(
            !rows[0].disclosure,
            "malformed {key} must remain ordinary Custom"
        );
        assert!(!rows[0].compact_info);
        assert!(!rows[0].group);
    }
    for key in ["details", "customType"] {
        let mut raw = fixture();
        raw.as_object_mut().unwrap().remove(key);
        assert!(!project(raw, true)[0].compact_info);
    }
    let mut raw = fixture();
    raw["customType"] = serde_json::json!("unknown_custom");
    assert!(!project(raw, true)[0].compact_info);
    let mut raw = fixture();
    raw["display"] = serde_json::json!(false);
    assert!(project(raw.clone(), true).is_empty());
    assert!(project(raw, false).is_empty());
    let mut raw = fixture();
    raw["role"] = serde_json::json!("user");
    let message = octarium_pi::protocol::normalize_message(raw.clone());
    assert!(
        message.supervisor_notice.is_none(),
        "customType on a user is not provenance"
    );
    raw.as_object_mut().unwrap().remove("details");
    raw.as_object_mut().unwrap().remove("customType");
    raw["content"] = serde_json::json!(
        "<pi_subagents_notice origin=\"subagent_supervisor_request\">needs decision</pi_subagents_notice>"
    );
    assert!(
        octarium_pi::protocol::normalize_message(raw)
            .supervisor_notice
            .is_none()
    );
    for (reason, title) in [
        ("need_decision", "子代理请求决策"),
        ("interview_request", "子代理请求访谈"),
        ("progress_update", "子代理进度更新"),
    ] {
        let mut raw = fixture();
        raw["details"]["reason"] = serde_json::json!(reason);
        raw["role"] = serde_json::json!("custom");
        let rows = project_locale(
            raw,
            true,
            crate::domain::settings::locale::SupportedLocale::ZhCn,
        );
        assert_eq!(rows[0].title, title);
    }
}

#[derive(Clone, PartialEq, Props)]
struct SupervisorProps {
    child: bool,
}
#[component]
fn Supervisor(props: SupervisorProps, _: Scope<NoEvent>) -> impl IntoElement {
    nsh_core::element::set_tokens(style::tokens());
    let source = signal(project(fixture(), false));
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
fn supervisor_notice_mounted_compact_disclosure_focus_exact_and_stale_copy() {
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
        core.mount_root(&Root::new::<Supervisor>(move || SupervisorProps { child }));
        let mut m = Mounted::default();
        m.collect(&mut core);
        let header = m.header("Subagent decision request");
        assert_eq!(m.expanded[&header], Some(false));
        assert!(!m.focusable[&header]);
        assert!(m.labels.keys().any(|s| s.contains("Reply requested")));
        assert!(
            !m.labels
                .keys()
                .any(|s| s.contains("Completed") || s.contains("operation"))
        );
        let collapsed = m.frames[&header].size.height.0;
        assert!(collapsed < 90.0, "compact header height={collapsed}");
        core.set_input_modality(nsh_core::platform::InputModality::Keyboard);
        core.set_states(header, nsh_core::tailwind::state::FOCUSED);
        m.collect(&mut core);
        assert!(!m.styles[&header].outline.is_visible());
        // Semantic Press is what the native keyboard/AX activation dispatches;
        // this does not attest OS key routing or native AX.
        press(&mut core, &mut m, header);
        assert_eq!(m.expanded[&header], Some(true));
        let surface = m.surface(header);
        assert_eq!(
            m.styles[&surface].background_color,
            color(ColorRole::Inset, dark)
        );
        assert!(!m.styles[&surface].overflow_hidden);
        assert!(m.origin(surface).0 + m.frames[&surface].size.width.0 <= width + 0.2);
        let body = assert_type(&m, "需要确认受限修改范围。", typography::TOOL_COMMAND);
        let raw = assert_type(
            &m,
            "Subagent needs a supervisor decision.",
            typography::TOOL_COMMAND,
        );
        assert_eq!(
            m.texts[&body].text.as_str(),
            fixture()["details"]["requestBody"].as_str().unwrap()
        );
        assert_eq!(
            m.texts[&raw].text.as_str(),
            fixture()["content"].as_str().unwrap()
        );
        assert!(
            (m.origin(body).0 - m.origin(surface).0 - dimension::BORDER - space::SM).abs() < 0.2
        );
        let mut copies = m
            .labels
            .iter()
            .filter(|(label, id)| label.starts_with("Copy ") && m.within(**id, surface))
            .map(|(_, id)| *id)
            .collect::<Vec<_>>();
        copies.sort_by(|a, b| m.origin(*a).1.total_cmp(&m.origin(*b).1));
        assert_eq!(
            copies.len(),
            4,
            "each explicitly labelled source gets one Copy, including Child"
        );
        for (copy, expected) in [
            (
                copies[0],
                fixture()["details"]["requestBody"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            ),
            (copies[1], fixture()["content"].as_str().unwrap().to_owned()),
        ] {
            press(&mut core, &mut m, copy);
            assert_eq!(clipboard.text().as_deref(), Some(expected.as_str()));
        }
        press(&mut core, &mut m, copies[2]);
        let details: serde_json::Value = serde_json::from_str(&clipboard.text().unwrap()).unwrap();
        assert_eq!(
            details,
            fixture()["details"],
            "all original detail fields survive serialization"
        );
        press(&mut core, &mut m, copies[3]);
        let source: serde_json::Value = serde_json::from_str(&clipboard.text().unwrap()).unwrap();
        assert_eq!(source["details"], fixture()["details"]);
        let retained = HashSet::from([
            header, body, raw, copies[0], copies[1], copies[2], copies[3],
        ]);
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
        press(&mut core, &mut m, copies[1]);
        assert_eq!(clipboard.text().as_deref(), Some("stale sentinel"));
    }
}

pub(super) fn wire_stream(
    stream: &crate::domain::session::projection::StreamingMessage,
) -> crate::domain::session::projection::StreamingMessage {
    serde_json::from_value::<octarium_domain::session::projection::StreamingMessage>(
        serde_json::to_value(stream).unwrap(),
    )
    .unwrap()
}

#[test]
fn supervisor_notice_live_start_is_typed_before_commit_and_never_pollutes_operations() {
    let mut raw = fixture();
    raw["role"] = serde_json::json!("custom");
    let event = octarium_pi::protocol::decode_record(
        serde_json::json!({"type":"message_start","message":raw}),
    );
    let octarium_pi::protocol::DecodedRecord::Event(event) = event else {
        panic!("native event")
    };
    let mut state = crate::domain::ConversationState::default();
    state.apply(*event);
    state.streaming = Some(wire_stream(state.streaming.as_ref().unwrap()));
    assert!(state.activities.is_empty());
    let metadata = state.streaming.as_ref().unwrap().message.as_ref().unwrap();
    assert_eq!(metadata.observation_sequence, Some(1));
    assert_eq!(metadata.block_sequences.get(&0), Some(&2));
    assert_eq!(metadata.producer_message_id, None);
    assert_eq!(
        metadata.details.as_ref().map(|raw| raw.value()).as_deref(),
        Some(&fixture()["details"])
    );
    assert!(metadata.supervisor_notice.is_some());
    let activities = std::collections::BTreeMap::new();
    let mut p = Presentation::default();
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
    let grouped = rows::project(432, &groups, &SessionLocale::new(Default::default()), None);
    assert!(
        grouped
            .iter()
            .any(|r| r.group && r.status == "0 operations")
    );
    let rows = canonical_children(grouped);
    let r = rows
        .iter()
        .find(|r| r.title == "Subagent decision request")
        .expect("message_start already compact");
    assert!(r.compact_info && r.disclosure);
    assert!(!r.group);
    assert_eq!(r.activity_state, None);
    assert_eq!(
        r.sections[1].text.as_ref(),
        fixture()["content"].as_str().unwrap()
    );
    assert!(rows.iter().all(|r| !r.group));
}
