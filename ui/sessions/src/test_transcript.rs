use octarium_domain::session::message::MessageRole;
use octarium_ui_message::rows::TranscriptRow;
use octarium_ui_message::{
    groups::ActivityGroups,
    input::{TranscriptRead, TranscriptRevision},
    locale::SessionLocale,
    presentation::Presentation,
    rows,
};

pub(crate) fn projected_with_roles(
    namespace: u64,
    roles: impl IntoIterator<Item = MessageRole>,
) -> Vec<TranscriptRow> {
    use octarium_domain::{
        ConversationState, TimelineItem,
        session::message::{ContentBlock, NormalizedMessage},
    };
    let mut state = ConversationState::default();
    for (index, role) in roles.into_iter().enumerate() {
        state
            .timeline
            .push(TimelineItem::HistoryMessage(NormalizedMessage::new(
                role,
                vec![ContentBlock::Text(format!("Synthetic reading {index}"))],
                serde_json::Value::Null,
            )));
    }
    let mut presentation = Presentation::default();
    let read = TranscriptRead::new(
        &state.timeline,
        state.streaming.as_ref(),
        state.streaming_hidden,
        &state.phase,
        &state.activities,
        TranscriptRevision::Canonical(1),
        TranscriptRevision::NoStream,
        None,
        None,
        &[],
        state.work_started_at,
    );
    presentation.update_read(read, |_, _| true);
    let mut groups = ActivityGroups::default();
    groups.rebuild(&presentation.rows, |_| false);
    rows::project(
        namespace,
        &groups,
        &SessionLocale::new(Default::default()),
        None,
    )
}
