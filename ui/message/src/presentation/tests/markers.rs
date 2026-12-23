use octarium_domain::{MarkerKind, TimelineMarker, TimelineSource};

use super::*;

fn marker(kind: MarkerKind, detail: &str) -> TimelineItem {
    TimelineItem::Marker(TimelineMarker {
        id: format!("entry:{kind:?}"),
        kind,
        title: "Marker".into(),
        detail: Some(detail.into()),
        state: None,
        raw: Some(json!({ "detail": detail })),
        source: TimelineSource::History,
    })
}

#[test]
fn model_and_thinking_markers_stay_out_of_the_message_stream() {
    let timeline = vec![
        TimelineItem::Message(NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text("hello".into())],
            json!({}),
        )),
        marker(MarkerKind::ModelChange, "provider / model"),
        marker(MarkerKind::ThinkingLevelChange, "high"),
        marker(MarkerKind::BackgroundTask, "task finished"),
    ];
    let activities = BTreeMap::new();
    let mut presentation = Presentation::default();
    presentation.update_read(read(&timeline, &activities), |_, _| true);

    assert_eq!(presentation.rows.len(), 2);
    assert!(matches!(
        &presentation.rows[1].body,
        DisplayBody::Information(info)
            if info.kind == InformationKind::Marker(MarkerKind::BackgroundTask)
    ));
}
