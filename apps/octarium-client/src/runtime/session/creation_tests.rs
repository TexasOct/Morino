use octarium_api::{Backend, BackendError, BackendHandle, Command, CommandResult, ErrorCode};
use octarium_sync::PoisonExt;
use octarium_ui_sessions::controller::creation::{Creations, FirstSession};

use super::closing::tests::{Transport, key};

#[test]
fn first_prompt_is_admitted_on_the_creation_backend_after_navigation() {
    let original = Transport::new(7);
    let replacement = Transport::new(8);
    let backend: BackendHandle = original.clone();
    let key = key();
    let receipt = Default::default();
    let first = FirstSession {
        initial: Default::default(),
        text: "original prompt".into(),
        images: Vec::new(),
        receipt: std::sync::Arc::clone(&receipt),
    };
    let mut creations = Creations::default();
    creations
        .begin(
            key.workspace.clone(),
            10,
            Some(first),
            (1, 1),
            Some(&key.workspace),
            Some((&key.workspace, &backend)),
        )
        .unwrap();
    let creation = original.next();
    creation.begin_execution().unwrap();
    creation
        .complete(Ok(CommandResult::SessionCreated(key.clone())))
        .unwrap();
    let settlement = creations.poll_creation().unwrap();
    assert_eq!(settlement.submission, 10);
    let (created, first) = settlement.result.unwrap();
    assert_eq!(created, key);
    assert_eq!(original.commands.lock_or_recover().len(), 1);

    assert!(creations.send_first(first.unwrap(), 2).is_none());
    let commands = original.commands.lock_or_recover();
    assert!(
        matches!(&commands[0], Command::CreateSessionInitialized { workspace, .. } if workspace == &key.workspace)
    );
    assert!(
        matches!(&commands[1], Command::Prompt { session, text, .. } if session == &key && text == "original prompt")
    );
    drop(commands);
    assert!(replacement.commands.lock_or_recover().is_empty());

    let prompt = original.next();
    prompt.begin_execution().unwrap();
    prompt
        .complete(Err(BackendError::new(
            ErrorCode::UnknownOutcome,
            "interrupted",
        )))
        .unwrap();
    assert!(creations.poll_first_prompts(2).is_none());
    assert_eq!(*receipt.lock_or_recover(), Some(false));
    assert!(creations.poll_creation().is_none());
    assert!(creations.poll_first_prompts(2).is_none());
    assert_eq!(original.commands.lock_or_recover().len(), 2);
    assert!(replacement.commands.lock_or_recover().is_empty());
    assert_ne!(original.identity(), replacement.identity());
}
