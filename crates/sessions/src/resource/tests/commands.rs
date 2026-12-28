use morino_agent_protocol::{
    AgentEnvelope, AgentEvent, AgentObservation,
    response::{AgentCommand, CommandInventory},
};
use morino_domain::{
    HistoryApplyMode, TimelineItem,
    session::{
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{ContentBlock, MessageRole, NormalizedMessage},
    },
};

use super::*;

fn user_end(text: &str) -> PiEvent {
    PiEvent::MessageEnd {
        message: NormalizedMessage::new(
            MessageRole::User,
            vec![ContentBlock::Text(text.to_owned())],
            json!({"role":"user","content":text}),
        ),
    }
}

fn user_entry(id: &str, text: &str) -> PiEvent {
    PiEvent::EntryAppended {
        entry: SessionEntry {
            meta: EntryMeta::new(
                Some(id.to_owned()),
                None,
                None,
                json!({"type":"message","id":id}),
            ),
            kind: SessionEntryKind::Message(NormalizedMessage::new(
                MessageRole::User,
                vec![ContentBlock::Text(text.to_owned())],
                json!({"role":"user","content":text}),
            )),
        },
    }
}

/// Commands shown on the transcript's user messages, in order.
fn user_commands(resource: &SessionResource) -> Vec<Option<String>> {
    resource
        .conversation()
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)
                if message.role == MessageRole::User =>
            {
                Some(message.command.clone())
            }
            _ => None,
        })
        .collect()
}

fn attached(id: &str) -> SessionResource {
    let mut resource = resource(id);
    resource.attach_runtime(1).unwrap();
    resource
}

#[test]
fn prompt_template_submission_labels_both_live_and_persisted_user_rows() {
    const BODY: &str = "# Start Session\n\nInitialize a Trellis session.";
    let mut resource = attached("command-live");
    resource.cache_prompt_commands(["trellis-start".to_owned()]);
    resource.note_command_submission(7, "trellis-start");

    resource.route_runtime_event((pi_event("command-live", 1, user_end(BODY))).into());
    assert_eq!(
        user_commands(&resource),
        vec![Some("/trellis-start".into())]
    );

    // The persisted entry replaces the live row and keeps the label.
    resource.route_runtime_event((pi_event("command-live", 1, user_entry("e1", BODY))).into());
    assert_eq!(
        user_commands(&resource),
        vec![Some("/trellis-start".into())]
    );

    // One submission owes exactly one message.
    resource.route_runtime_event((pi_event("command-live", 1, user_end("plain question"))).into());
    assert_eq!(
        user_commands(&resource),
        vec![Some("/trellis-start".into()), None]
    );
}

#[test]
fn extension_and_literal_commands_never_borrow_or_duplicate_a_label() {
    let mut resource = attached("command-guard");
    resource.cache_prompt_commands(["trellis-start".to_owned()]);
    // Extension commands execute without a user message and are not templates.
    resource.note_command_submission(1, "subagents");
    resource.route_runtime_event((pi_event("command-guard", 1, user_end("plain question"))).into());
    assert_eq!(user_commands(&resource), vec![None]);

    // Unknown commands pass through literally, so the row already shows them.
    resource.note_command_submission(2, "trellis-start");
    resource.route_runtime_event(
        (pi_event("command-guard", 1, user_end("/trellis-start please run"))).into(),
    );
    resource.route_runtime_event((pi_event("command-guard", 1, user_end("next question"))).into());
    assert_eq!(user_commands(&resource), vec![None, None, None]);
}

#[test]
fn withdrawn_submission_does_not_label_a_later_message() {
    let mut resource = attached("command-withdraw");
    resource.cache_prompt_commands(["trellis-start".to_owned(), "trellis-finish".to_owned()]);
    resource.note_command_submission(1, "trellis-start");
    resource.withdraw_command_submission(1);
    resource.note_command_submission(2, "trellis-finish");

    resource.route_runtime_event(
        (pi_event("command-withdraw", 1, user_end("# Finish Work\n\nWrap up."))).into(),
    );
    assert_eq!(
        user_commands(&resource),
        vec![Some("/trellis-finish".into())]
    );
}

#[test]
fn replayed_history_restores_paired_labels_without_consuming_new_submissions() {
    const BODY: &str = "# Start Session\n\nInitialize a Trellis session.";
    let mut resource = attached("command-replay");
    resource.cache_prompt_commands(["trellis-start".to_owned()]);
    resource.note_command_submission(1, "trellis-start");
    resource.route_runtime_event((pi_event("command-replay", 1, user_end(BODY))).into());
    assert_eq!(
        user_commands(&resource),
        vec![Some("/trellis-start".into())]
    );

    // A new submission is still owed when history is replayed.
    resource.note_command_submission(2, "trellis-start");
    let batch = HistoryBatch {
        entries: vec![
            SessionEntry {
                meta: EntryMeta::new(
                    Some("e1".into()),
                    None,
                    None,
                    json!({"type":"message","id":"e1"}),
                ),
                kind: SessionEntryKind::Message(NormalizedMessage::new(
                    MessageRole::User,
                    vec![ContentBlock::Text(BODY.to_owned())],
                    json!({"role":"user","content":BODY}),
                )),
            },
            SessionEntry {
                meta: EntryMeta::new(
                    Some("e2".into()),
                    None,
                    None,
                    json!({"type":"message","id":"e2"}),
                ),
                kind: SessionEntryKind::Message(NormalizedMessage::new(
                    MessageRole::User,
                    vec![ContentBlock::Text("plain question".to_owned())],
                    json!({"role":"user","content":"plain question"}),
                )),
            },
        ],
        leaf_id: Some("e2".into()),
        usage: None,
        hooks: vec![],
        hook_retention: None,
    };
    resource.apply_labeled_history_batch(batch, HistoryApplyMode::Full);
    assert_eq!(
        user_commands(&resource),
        vec![Some("/trellis-start".into()), None]
    );

    // The owed submission still labels the next live message, not the replay.
    resource.route_runtime_event(
        (pi_event(
            "command-replay",
            1,
            user_end("# Start Session\n\nSecond run."),
        ))
        .into(),
    );
    assert_eq!(
        user_commands(&resource),
        vec![
            Some("/trellis-start".into()),
            None,
            Some("/trellis-start".into())
        ]
    );
}

#[test]
fn live_command_inventory_replaces_atomically_and_cannot_cross_a_generation() {
    fn inventory(revision: u64, names: &[&str]) -> CommandInventory {
        CommandInventory {
            revision: Some(revision),
            commands: names
                .iter()
                .map(|name| AgentCommand {
                    name: (*name).into(),
                    description: None,
                    input_hint: None,
                    source: "prompt".into(),
                })
                .collect(),
            ..Default::default()
        }
    }
    let mut resource = attached("live-inventory");
    assert!(resource.command_inventory().is_none());
    let route = |resource: &mut SessionResource, session: &str, generation, inventory| {
        resource.route_runtime_event(AgentEnvelope {
            session_id: SessionId::new(session),
            generation,
            observation: AgentObservation::synthetic(),
            kind: AgentEvent::CommandsChanged(inventory),
        })
    };
    assert!(matches!(
        route(&mut resource, "live-inventory", 1, inventory(1, &["old"])),
        RoutedEvent::Applied
    ));
    let version = resource.command_inventory_version();
    assert!(matches!(
        route(&mut resource, "foreign", 1, inventory(9, &["foreign"])),
        RoutedEvent::Rejected(_)
    ));
    assert!(matches!(
        route(
            &mut resource,
            "live-inventory",
            2,
            inventory(9, &["future"])
        ),
        RoutedEvent::Rejected(_)
    ));
    assert!(matches!(
        route(
            &mut resource,
            "live-inventory",
            1,
            inventory(1, &["conflict"])
        ),
        RoutedEvent::Rejected(_)
    ));
    assert_eq!(resource.command_inventory_version(), version);
    assert!(matches!(
        route(&mut resource, "live-inventory", 1, inventory(2, &[])),
        RoutedEvent::Applied
    ));
    assert!(
        resource.command_inventory().unwrap().commands.is_empty(),
        "empty is a full withdrawal, not unknown"
    );
    assert!(resource.command_inventory_version() > version);
    resource.note_command_submission(7, "old");
    resource.route_runtime_event(
        pi_event("live-inventory", 1, user_end("ordinary user message")).into(),
    );
    assert_eq!(
        user_commands(&resource),
        vec![None],
        "removed names cannot label later prompts"
    );
    assert!(!resource.adopt_command_inventory(inventory(1, &["old"]), false));
    let current = resource.command_inventory().unwrap().clone();
    let version = resource.command_inventory_version();
    assert!(resource.adopt_command_inventory(current, false));
    assert_eq!(
        resource.command_inventory_version(),
        version,
        "matching reads do not invent a replacement"
    );
    resource.note_exit(Some(0));
    resource.attach_runtime(2).unwrap();
    assert!(resource.command_inventory().is_none());
}

#[test]
fn client_message_id_tags_user_messages_without_double_pop_and_withdraws() {
    use morino_domain::session::{event::SessionEvent, history::SessionEntry};

    let mut resource = attached("client-id-tagging");
    resource.note_client_message_id(1, "local-1".into());
    resource.note_client_message_id(2, "local-2".into());
    resource.withdraw_client_message_id(2);
    resource.note_client_message_id(3, "local-3".into());

    // Live MessageEnd pops local-1.
    resource.route_runtime_event(pi_event("client-id-tagging", 1, user_end("first")).into());
    // Follow-up EntryAppended with same content inherits local-1 instead of popping local-3!
    resource.route_runtime_event(AgentEnvelope {
        session_id: SessionId::new("client-id-tagging"),
        generation: 1,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Session(SessionEvent::EntryAppended {
            entry: SessionEntry {
                meta: EntryMeta::new(
                    Some("entry-1".into()),
                    None,
                    None,
                    json!({"type":"message","id":"entry-1"}),
                ),
                kind: SessionEntryKind::Message(NormalizedMessage::new(
                    MessageRole::User,
                    vec![ContentBlock::Text("first".to_owned())],
                    json!({"role":"user","content":"first"}),
                )),
            },
        }),
    });
    // Next user message pops local-3.
    resource.route_runtime_event(pi_event("client-id-tagging", 1, user_end("second")).into());

    let tagged: Vec<_> = resource
        .conversation()
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(m) | TimelineItem::HistoryMessage(m)
                if m.role == MessageRole::User =>
            {
                Some(m.client_message_id.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        tagged.first().cloned().flatten().as_deref(),
        Some("local-1")
    );
    assert!(tagged.iter().any(|id| id.as_deref() == Some("local-3")));
    assert!(!tagged.iter().any(|id| id.as_deref() == Some("local-2")));
}

impl SessionResource {
    /// Fixture-only prompt inventory uses the same canonical owner as discovery.
    fn cache_prompt_commands(&mut self, names: impl IntoIterator<Item = String>) {
        let inventory = CommandInventory {
            commands: names
                .into_iter()
                .map(|name| AgentCommand {
                    name,
                    description: None,
                    input_hint: None,
                    source: "prompt".into(),
                })
                .collect(),
            ..Default::default()
        };
        assert!(self.adopt_command_inventory(inventory, false));
    }
}
