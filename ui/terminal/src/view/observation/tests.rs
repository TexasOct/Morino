use alacritty_terminal::term::TermMode;
use octarium_api::BackendId;
use octarium_api::ServiceId;
use octarium_api::WorkspaceKey;
use octarium_api::terminal_agents::TerminalAgentRunId;
use octarium_domain::workspace::TerminalAgentKind;
use octarium_domain::workspace::{WorkspaceId, WorkspaceTerminalId};

use super::{
    input::{Operations, apply, merge_wheel},
    *,
};

mod admission;

#[test]
fn unsupported_control_key_is_not_a_terminal_failure() {
    let controller = TerminalController::start().unwrap();
    let id = OperationId {
        mount: 1,
        generation: 1,
        epoch: 1,
        sequence: 1,
    };
    let event = Event {
        mount: id.mount,
        generation: id.generation,
        sequence: id.sequence,
        stroke_revision: 0,
        command: Command::Key {
            key: "中".into(),
            shift: false,
            alt: false,
            control: true,
            platform: false,
            character: None,
        },
    };
    assert_eq!(
        crate::executor::runtime().block_on(apply(
            &mut Operations {
                controller: &controller,
                id,
                progress: &mut || {}
            },
            &mut Admission::default(),
            event,
            TermMode::empty()
        )),
        Ok(())
    );
}

#[test]
fn status_tracks_agent_metadata_without_a_new_frame() {
    let backend = BackendId::parse("local").unwrap();
    let service = ServiceId {
        backend: backend.clone(),
        epoch: 1,
    };
    let terminal = WorkspaceTerminalId::new();
    let mut snapshot = TerminalAgentSnapshot::starting(
        TerminalAgentRunId::new(service.clone(), terminal.clone(), 1),
        WorkspaceKey {
            backend,
            workspace: WorkspaceId::new(),
        },
        TerminalAgentKind::ClaudeCode,
    );
    let mut view = TerminalView {
        generation: 7,
        sequence: 9,
        state: TerminalState::Running,
        detail: None,
        no_process: false,
        title: "shell".into(),
        clipboard: None,
        resume_selection: None,
        agent: Some(Arc::new(snapshot.clone())),
        program_status: None,
        size: TerminalSize::default(),
        exit: None,
        frame: None,
        colors: [[0; 3]; 2],
        can_start: false,
    };
    let initial = Status::of(&view);
    assert_eq!(initial, Status::of(&view));
    snapshot.session_name = Some("Review changes".into());
    view.agent = Some(Arc::new(snapshot.clone()));
    let renamed = Status::of(&view);
    assert_ne!(initial, renamed);
    assert_eq!(
        renamed.agent.as_ref().unwrap().session_name.as_deref(),
        Some("Review changes")
    );
    view.agent = None;
    let shell = Status::of(&view);
    assert_ne!(renamed, shell);
    assert!(shell.agent.is_none());
    snapshot.run = TerminalAgentRunId::new(service, terminal, 2);
    snapshot.kind = TerminalAgentKind::Codex;
    snapshot.session_name = None;
    view.agent = Some(Arc::new(snapshot));
    let replaced = Status::of(&view);
    assert_ne!(initial, replaced);
    assert_eq!(
        replaced.agent.as_ref().unwrap().kind,
        TerminalAgentKind::Codex
    );
    assert_eq!(view.generation, 7);
    assert_eq!(view.sequence, 9);
    assert!(view.frame.is_none());
}
