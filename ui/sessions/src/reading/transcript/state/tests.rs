use std::{cell::Cell, rc::Rc};

use nsh_core::element::reactive::{Runtime, create_root};
use octarium_api::{BackendId, SessionKey, WorkspaceKey};
use octarium_domain::{SessionId, session::message::MessageRole, workspace::WorkspaceId};

use super::*;
use octarium_ui_message::{
    groups::ActivityGroups,
    input::{TranscriptRead, TranscriptRevision},
    locale::SessionLocale,
    presentation::Presentation,
    rows,
};

fn source(name: &str) -> ReadingSource {
    (
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("reading-updates").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new(name),
        },
        Some(1),
        Some(1),
    )
}

fn projected(namespace: u64) -> Vec<TranscriptRow> {
    projected_with_roles(namespace, [MessageRole::User, MessageRole::Assistant])
}

fn projected_with_roles(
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

fn notifications<T: Clone + 'static>(value: Signal<T>) -> (Memo<()>, Rc<Cell<usize>>) {
    let count = Rc::new(Cell::new(0));
    let observed = count.clone();
    // Force a dependent read after each publication: root-construction user
    // effects otherwise coalesce the whole test into one scheduling round.
    let dependent = computed(move || {
        value.with(|_| observed.set(observed.get() + 1));
    });
    dependent.get_untracked();
    (dependent, count)
}

#[test]
fn cold_reading_waits_for_visibility_and_visited_source_survives_parking() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let a = source("a");
        let b = source("b");
        let current = signal(Some(a.clone()));
        let visible = signal(false);
        let admitted = admitted_source(
            computed(move || current.get()),
            computed(move || visible.get()),
        );
        assert_eq!(admitted.get_untracked(), None);
        visible.set(true);
        assert_eq!(admitted.get_untracked(), Some(a.clone()));
        visible.set(false);
        assert_eq!(admitted.get_untracked(), Some(a.clone()));
        current.set(Some(b.clone()));
        assert_eq!(
            admitted.get_untracked(),
            None,
            "a parked replacement is cold"
        );
        visible.set(true);
        assert_eq!(admitted.get_untracked(), Some(b.clone()));
        let mut reopened = b;
        reopened.1 = Some(2);
        visible.set(false);
        current.set(Some(reopened.clone()));
        assert_eq!(
            admitted.get_untracked(),
            None,
            "incarnation is part of admission"
        );
        visible.set(true);
        assert_eq!(admitted.get_untracked(), Some(reopened.clone()));
        visible.set(false);
        reopened.2 = Some(2);
        current.set(Some(reopened.clone()));
        assert_eq!(
            admitted.get_untracked(),
            None,
            "namespace is part of admission"
        );
        visible.set(true);
        assert_eq!(admitted.get_untracked(), Some(reopened));
        current.set(None);
        assert_eq!(admitted.get_untracked(), None);
    });
    owner.dispose();
}

#[test]
fn unchanged_reading_cleanup_does_not_notify_disclosures() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let current = projected(rows::next_namespace()).remove(0);
        let inactive = projected(rows::next_namespace()).remove(0);
        let disclosures = signal(HashMap::from([(current.id, false), (inactive.id, true)]));
        let (dependent, count) = notifications(disclosures);
        let before = count.get();
        for _ in 0..1000 {
            retire_disclosures(
                disclosures,
                std::slice::from_ref(&current),
                current.id.namespace(),
                Some(current.id.namespace()),
            );
            dependent.get_untracked();
        }
        assert_eq!(
            count.get() - before,
            0,
            "unchanged cleanup propagated updates"
        );
        assert_eq!(disclosures.with_untracked(HashMap::len), 2);
    });
    owner.dispose();
}

#[test]
fn cleanup_retires_only_missing_current_and_replaced_namespace() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let namespace = rows::next_namespace();
        let mut current_rows = projected(namespace);
        assert_eq!(current_rows.len(), 2);
        let missing = current_rows.pop().unwrap();
        let current = current_rows.pop().unwrap();
        let replaced = projected(rows::next_namespace()).remove(0);
        let inactive = projected(rows::next_namespace()).remove(0);
        let disclosures = signal(HashMap::from([
            (current.id, false),
            (missing.id, true),
            (replaced.id, true),
            (inactive.id, false),
        ]));
        let (dependent, count) = notifications(disclosures);
        let before = count.get();
        retire_disclosures(
            disclosures,
            std::slice::from_ref(&current),
            namespace,
            Some(replaced.id.namespace()),
        );
        dependent.get_untracked();
        assert_eq!(count.get() - before, 1);
        disclosures.with_untracked(|states| {
            assert_eq!(states.len(), 2);
            assert_eq!(states.get(&current.id), Some(&false));
            assert_eq!(states.get(&inactive.id), Some(&false));
        });
    });
    owner.dispose();
}

#[test]
fn follow_intents_notify_only_on_first_insert_and_threshold_crossings() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let current = source("current");
        let inactive = source("inactive");
        let intents = signal(HashMap::from([(inactive.clone(), false)]));
        let (dependent, count) = notifications(intents);
        let before = count.get();
        // First explicit true remains recorded even though missing means follow.
        set_follow(intents, current.clone(), true);
        dependent.get_untracked();
        for _ in 0..1000 {
            set_follow(intents, current.clone(), true);
            dependent.get_untracked();
        }
        set_follow(intents, current.clone(), false);
        dependent.get_untracked();
        for _ in 0..1000 {
            set_follow(intents, current.clone(), false);
            dependent.get_untracked();
        }
        set_follow(intents, current.clone(), true);
        dependent.get_untracked();
        assert_eq!(count.get() - before, 3, "equal intents propagated updates");
        assert_eq!(
            intents.with_untracked(|states| states.get(&inactive).copied()),
            Some(false)
        );
    });
    owner.dispose();
}
