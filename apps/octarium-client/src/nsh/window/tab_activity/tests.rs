use std::time::Duration;

use octarium_api::BackendId;
use octarium_api::SessionKey;
use octarium_api::snapshots::SessionSnapshot;
use octarium_api::snapshots::SettingsSnapshot;
use octarium_api::terminal_agents::TerminalAgentLifecycle as L;
use octarium_api::terminal_agents::TerminalAgentRunId;
use octarium_api::terminal_agents::TerminalAgentSnapshot;
use octarium_api::terminal_agents::TerminalAgentTurn as T;
use octarium_api::terminal_agents::TerminalAgentWork as W;
use octarium_domain::workspace::TerminalAgentKind;
use octarium_domain::{
    ConversationPhase, ConversationSnapshot, ConversationState, RuntimeState, SessionId,
    SessionSummary,
    session::{
        conversation::TimelineItem,
        message::{ContentBlock, MessageRole, NormalizedMessage},
        provenance::TranscriptSnapshot,
    },
    workspace::{WorkspaceId, WorkspaceTerminalId},
};

use super::*;
use activity::Outcome;
use octarium_ui_sessions::window::tab::SessionTabSnapshot;

type Observation = activity::Observation<Scope>;

fn observe_terminal(agent: &TerminalAgentSnapshot) -> Observation {
    terminal_observation(Some(agent), None).expect("an admitted agent run reports activity")
}

fn terminal_observation(
    agent: Option<&TerminalAgentSnapshot>,
    program: Option<&octarium_ui_terminal::pty::ProgramStatus>,
) -> Option<Observation> {
    octarium_ui_terminal::view::tab_activity(agent, program)
        .map(|observed| observed.map_scope(Scope::Terminal))
}

use octarium_ui_theme::style::StatusLight;

fn session(name: &str) -> SessionKey {
    SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("tab-activity").unwrap(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        },
        session: SessionId::new(name),
    }
}

fn key(name: &str) -> TabKey {
    let session = session(name);
    (
        session.workspace.clone(),
        octarium_ui_sessions::window::identity::item(&session)
            .key()
            .resource(),
    )
}
fn service() -> ServiceId {
    ServiceId {
        backend: key("a").0.backend,
        epoch: 1,
    }
}
fn observation(active: bool, outcome: Option<Outcome>, receipt: Option<&str>) -> Observation {
    Observation {
        scope: Scope::Native(service(), Some(1)),
        active,
        waiting: false,
        outcome,
        receipt: receipt.map(str::to_owned),
        initially_unread: false,
    }
}
fn native(snapshot: &SessionTabSnapshot, runtime: &RuntimeState) -> Observation {
    snapshot
        .activity(service(), Some(1), runtime)
        .map_scope(|(service, incarnation)| Scope::Native(service, incarnation))
}
fn terminal() -> TerminalAgentSnapshot {
    TerminalAgentSnapshot::starting(
        TerminalAgentRunId::new(service(), WorkspaceTerminalId::new(), 1),
        key("a").0,
        TerminalAgentKind::Pi,
    )
}
fn snapshot() -> SessionSnapshot {
    let key = session("a");
    SessionSnapshot {
        reading_window: None,
        read_state: Default::default(),
        summary: SessionSummary {
            id: key.session.clone(),
            session_file: None,
            workspace_root: Default::default(),
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        },
        key,
        opening: None,
        generation: None,
        input_capabilities: None,
        permissions: Vec::new(),
        permission_timeout: None,
        commands: None,
        transition_prepared: false,
        extension_request_version: None,
        editor_text: None,
        revision: 1,
        transcript: TranscriptSnapshot::default(),
        conversation: ConversationSnapshot::from(&ConversationState::default()),
        settings: SettingsSnapshot::default(),
        runtime: RuntimeState::Idle,
        queue: Vec::new(),
        queue_state: None,
    }
}
fn answer(snapshot: &mut SessionSnapshot) {
    snapshot.conversation.phase = ConversationPhase::Settled;
    snapshot.conversation.timeline = vec![
        TimelineItem::Message(NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("done".into())],
            serde_json::Value::Null,
        )),
        TimelineItem::WorkDuration(Duration::from_nanos(123456789)),
    ];
    snapshot.conversation.timeline_sequences = vec![Some(1), Some(2)];
}

/// Mirror the producer boundary: classify the full state, then give the tab
/// only the compact fact. The tab must never reconstruct it from a window.
fn tab_from_producer(snapshot: &SessionSnapshot) -> SessionTabSnapshot {
    let mut state = ConversationState::default();
    state.replace_observation(snapshot.conversation.clone());
    let mut projected = snapshot.windowed(0);
    projected.conversation.work_completion =
        octarium_domain::session::projection::WorkCompletion::observe(&state, &snapshot.runtime);
    SessionTabSnapshot::from_snapshot(&projected)
}

#[test]
fn done_and_error_hold_a_light_only_until_the_tab_is_read() {
    let key = key("a");
    let mut ledger = Ledger::default();
    assert_eq!(ledger.indicator(&key), Indicator::default());
    ledger.observe(key.clone(), observation(true, None, None), false);
    assert_eq!(
        ledger.indicator(&key).status,
        octarium_ui_theme::style::StatusLight::Running
    );
    let done = observation(false, Some(Outcome::Success), Some("turn-1"));
    ledger.observe(key.clone(), done.clone(), false);
    assert_eq!(
        ledger.indicator(&key).status,
        octarium_ui_theme::style::StatusLight::Done,
        "a finished turn holds the success light until it is read"
    );
    assert_eq!(ledger.indicator(&key).unread, Some(Outcome::Success));
    ledger.read(&key);
    assert_eq!(ledger.indicator(&key).unread, None);
    assert_eq!(
        ledger.indicator(&key).status,
        octarium_ui_theme::style::StatusLight::Normal,
        "reading returns the tab to ready"
    );
    ledger.observe(key.clone(), done, false);
    assert_eq!(ledger.indicator(&key), Indicator::default());
}
#[test]
fn only_reading_the_exact_tab_clears_its_result() {
    let mut ledger = Ledger::default();
    for name in ["a", "b"] {
        ledger.observe(key(name), observation(true, None, None), false);
        ledger.observe(
            key(name),
            observation(false, Some(Outcome::Error), None),
            false,
        );
    }
    ledger.read(&key("a"));
    assert_eq!(ledger.indicator(&key("a")).unread, None);
    assert_eq!(ledger.indicator(&key("b")).unread, Some(Outcome::Error));
}
#[test]
fn read_completion_does_not_reappear_after_wait_or_history_gap() {
    let key = key("a");
    let mut ledger = Ledger::default();
    ledger.observe(
        key.clone(),
        observation(false, Some(Outcome::Success), Some("turn-1")),
        true,
    );
    ledger.observe(key.clone(), observation(false, None, None), false);
    ledger.observe(
        key.clone(),
        observation(false, Some(Outcome::Success), Some("turn-1")),
        false,
    );
    assert_eq!(ledger.indicator(&key).unread, None);
    ledger.observe(
        key.clone(),
        observation(false, Some(Outcome::Success), Some("turn-2")),
        false,
    );
    assert_eq!(ledger.indicator(&key).unread, Some(Outcome::Success));
}
#[test]
fn later_work_preserves_an_unread_result_until_it_is_read() {
    let key = key("a");
    let mut ledger = Ledger::default();
    ledger.observe(key.clone(), observation(true, None, None), false);
    ledger.observe(
        key.clone(),
        observation(false, Some(Outcome::Success), Some("turn-1")),
        false,
    );
    ledger.observe(key.clone(), observation(true, None, None), false);
    assert_eq!(ledger.indicator(&key).unread, Some(Outcome::Success));
    assert_eq!(
        ledger.indicator(&key).status,
        octarium_ui_theme::style::StatusLight::Running
    );
    ledger.observe(
        key.clone(),
        observation(false, Some(Outcome::Success), Some("turn-2")),
        false,
    );
    assert_eq!(ledger.indicator(&key).unread, Some(Outcome::Success));
    ledger.close(&key);
    assert_eq!(ledger.indicator(&key), Indicator::default());
}
#[test]
fn a_waiting_turn_keeps_the_running_light() {
    let mut ledger = Ledger::default();
    let key = key("a");
    let mut agent = terminal();
    agent.lifecycle = L::Alive;
    agent.work = W::WaitingForPermission;
    ledger.observe(key.clone(), observe_terminal(&agent), false);
    assert_eq!(
        ledger.indicator(&key).status,
        octarium_ui_theme::style::StatusLight::Running,
        "a turn blocked on the user is still open"
    );
    agent.work = W::Ready;
    ledger.observe(key.clone(), observe_terminal(&agent), false);
    assert_eq!(
        ledger.indicator(&key).status,
        octarium_ui_theme::style::StatusLight::Normal
    );
}

#[test]
fn incarnation_replacement_does_not_inherit_unread() {
    let key = key("a");
    let mut ledger = Ledger::default();
    ledger.observe(key.clone(), observation(true, None, None), false);
    ledger.observe(
        key.clone(),
        observation(false, Some(Outcome::Error), None),
        false,
    );
    let mut next = observation(false, None, None);
    next.scope = Scope::Native(service(), Some(2));
    ledger.observe(key.clone(), next, false);
    assert_eq!(ledger.indicator(&key), Indicator::default());
}
#[test]
fn native_brand_uses_session_agent_not_project_default() {
    let mut snapshot = snapshot();
    snapshot.settings.project_agent = Some("pi".into());
    for agent in ["pi", "codex-acp", "agy", "future"] {
        snapshot.settings.agent = Some(agent.into());
        assert_eq!(
            SessionTabSnapshot::from_snapshot(&snapshot)
                .settings_agent
                .as_deref(),
            Some(agent),
            "the tab carries the exact advertised key, not the project default"
        );
    }
    // An ACP-only agent keeps its own mark instead of the generic icon.
    for (agent, mark) in [("codex-acp", "codex"), ("agy", "antigravity-acp")] {
        assert_eq!(
            octarium_ui_theme::brand::agent_mark(agent).map(|mark| mark.key),
            Some(mark),
            "{agent} shows its own mark on a session tab"
        );
    }
}
#[test]
fn native_live_pi_completion_needs_no_message_id_and_survives_history_replay() {
    let mut snapshot = snapshot();
    assert!(
        SessionTabSnapshot::from_snapshot(&snapshot)
            .completion
            .is_none(),
        "idle is not completion"
    );
    answer(&mut snapshot);
    let facts = tab_from_producer(&snapshot);
    assert_eq!(
        facts.completion,
        Some(("work:123456789".into(), Outcome::Success))
    );
    snapshot.summary.name = Some("renamed".into());
    snapshot.revision += 1;
    snapshot.conversation.timeline_sequences = vec![None, None];
    assert_eq!(tab_from_producer(&snapshot).completion, facts.completion);
    snapshot.conversation.phase = ConversationPhase::Streaming;
    assert!(tab_from_producer(&snapshot).completion.is_none());
}
#[test]
fn abort_and_wait_are_not_success_and_failed_settlement_is_error() {
    let mut snapshot = snapshot();
    answer(&mut snapshot);
    snapshot.runtime = RuntimeState::WaitingForInput;
    assert!(tab_from_producer(&snapshot).completion.is_none());
    snapshot.runtime = RuntimeState::Idle;
    snapshot.conversation.phase = ConversationPhase::Failed;
    assert_eq!(
        tab_from_producer(&snapshot).completion.unwrap().1,
        Outcome::Error
    );
    let TimelineItem::Message(message) = &mut snapshot.conversation.timeline[0] else {
        unreachable!()
    };
    message.stop_reason = Some("aborted".into());
    assert!(tab_from_producer(&snapshot).completion.is_none());
}
#[test]
fn terminal_wait_unknown_and_interrupt_never_imply_success() {
    let mut agent = terminal();
    assert!(observe_terminal(&agent).active);
    agent.lifecycle = L::Alive;
    for turn in [T::Unknown, T::InProgress, T::Interrupted] {
        agent.last_turn = turn;
        agent.work = W::WaitingForPermission;
        let observed = observe_terminal(&agent);
        assert!(!observed.active);
        assert!(observed.waiting);
        assert_eq!(observed.outcome, None);
    }
    agent.last_turn = T::Ended;
    agent.work = W::Ready;
    assert_eq!(observe_terminal(&agent).outcome, Some(Outcome::Success));
    agent.lifecycle = L::Exited;
    agent.exit_code = Some(1);
    assert_eq!(observe_terminal(&agent).outcome, Some(Outcome::Error));
}
#[test]
fn terminal_read_does_not_relight_on_rename_or_revision() {
    let mut ledger = Ledger::default();
    let key = key("a");
    let mut agent = terminal();
    ledger.observe(key.clone(), observe_terminal(&agent), false);
    agent.lifecycle = L::Alive;
    agent.work = W::Ready;
    agent.last_turn = T::Ended;
    ledger.observe(key.clone(), observe_terminal(&agent), true);
    agent.revision += 1;
    agent.session_name = Some("renamed".into());
    ledger.observe(key.clone(), observe_terminal(&agent), false);
    assert_eq!(ledger.indicator(&key).unread, None);
    agent.work = W::Working;
    ledger.observe(key.clone(), observe_terminal(&agent), false);
    agent.work = W::Ready;
    ledger.observe(key.clone(), observe_terminal(&agent), false);
    assert_eq!(ledger.indicator(&key).unread, Some(Outcome::Success));
}

#[test]
fn tab_activity_preserves_known_timestamp_and_unknown_state() {
    let mut snapshot = snapshot();
    snapshot.summary.last_activity = 0;
    assert_eq!(
        SessionTabSnapshot::from_snapshot(&snapshot).last_activity,
        None
    );
    snapshot.summary.last_activity = 42;
    assert_eq!(
        SessionTabSnapshot::from_snapshot(&snapshot).last_activity,
        Some(42)
    );
}

#[test]
fn a_workspace_shows_its_strongest_state_and_reading_it_clears_results() {
    let workspace = session("a").workspace;
    let mut ledger = Ledger::default();
    ledger.observe(
        key("a"),
        observation(false, Some(Outcome::Success), Some("t1")),
        false,
    );
    ledger.observe(key("b"), observation(true, None, None), false);
    assert_eq!(
        ledger.group(&workspace, |key| &key.0, false),
        StatusLight::Running
    );
    ledger.observe(
        key("b"),
        observation(false, Some(Outcome::Error), Some("t2")),
        false,
    );
    assert_eq!(
        ledger.group(&workspace, |key| &key.0, false),
        StatusLight::Error
    );
    // Focusing the workspace acknowledges its results, but live work remains.
    assert_eq!(
        ledger.group(&workspace, |key| &key.0, true),
        StatusLight::Normal
    );
    ledger.observe(key("a"), observation(true, None, None), false);
    assert_eq!(
        ledger.group(&workspace, |key| &key.0, true),
        StatusLight::Running
    );
    ledger.observe(
        key("a"),
        observation(false, Some(Outcome::Success), Some("t3")),
        false,
    );
    assert_eq!(
        ledger.group(&workspace, |key| &key.0, true),
        StatusLight::Normal
    );
    assert_eq!(
        ledger.group(&workspace, |key| &key.0, false),
        StatusLight::Error,
        "unread results survive without a read receipt"
    );
    ledger.read(&key("b"));
    assert_eq!(
        ledger.group(&workspace, |key| &key.0, false),
        StatusLight::Done
    );
}

#[test]
fn a_plain_shell_agents_program_report_is_a_one_shot_result() {
    use octarium_ui_terminal::pty::{ProgramState, ProgramStatus};
    let key = key("a");
    let report = |state| ProgramStatus {
        state,
        app: Some("pi".into()),
        progress: None,
    };
    let mut ledger = Ledger::default();
    let working = terminal_observation(None, Some(&report(ProgramState::Working))).unwrap();
    ledger.observe(key.clone(), working, false);
    assert_eq!(ledger.indicator(&key).status, StatusLight::Running);
    let done = terminal_observation(None, Some(&report(ProgramState::Done))).unwrap();
    ledger.observe(key.clone(), done.clone(), false);
    assert_eq!(ledger.indicator(&key).status, StatusLight::Done);
    ledger.observe(key.clone(), done, false);
    assert_eq!(
        ledger.indicator(&key).unread,
        Some(Outcome::Success),
        "one completion is announced once"
    );
    ledger.read(&key);
    assert_eq!(ledger.indicator(&key).status, StatusLight::Normal);
    let failed = terminal_observation(None, Some(&report(ProgramState::Error))).unwrap();
    ledger.observe(key.clone(), failed, false);
    assert_eq!(ledger.indicator(&key).status, StatusLight::Error);
    ledger.read(&key);
    assert_eq!(ledger.indicator(&key).status, StatusLight::Normal);
}

#[test]
fn a_session_needs_no_program_report_to_reach_done_and_ready() {
    let key = key("a");
    let mut ledger = Ledger::default();
    let running = native(&SessionTabSnapshot::default(), &RuntimeState::Running);
    ledger.observe(key.clone(), running, false);
    assert_eq!(ledger.indicator(&key).status, StatusLight::Running);
    let finished = SessionTabSnapshot {
        completion: Some(("turn-1".into(), Outcome::Success)),
        ..SessionTabSnapshot::default()
    };
    let done = native(&finished, &RuntimeState::Idle);
    ledger.observe(key.clone(), done, false);
    assert_eq!(ledger.indicator(&key).status, StatusLight::Done);
    ledger.read(&key);
    assert_eq!(ledger.indicator(&key).status, StatusLight::Normal);
}

#[test]
fn an_interrupted_program_stops_running_but_keeps_its_unread_result() {
    use octarium_ui_terminal::pty::{ProgramState, ProgramStatus};
    let key = key("a");
    let report = |state| ProgramStatus {
        state,
        app: Some("pi".into()),
        progress: None,
    };
    let mut ledger = Ledger::default();
    ledger.observe(
        key.clone(),
        terminal_observation(None, Some(&report(ProgramState::Working))).unwrap(),
        false,
    );
    assert_eq!(ledger.indicator(&key).status, StatusLight::Running);
    // Ctrl-C sends no done report; the source simply disappears.
    ledger.release(&key);
    assert_eq!(ledger.indicator(&key).status, StatusLight::Normal);

    ledger.observe(
        key.clone(),
        terminal_observation(None, Some(&report(ProgramState::Working))).unwrap(),
        false,
    );
    ledger.observe(
        key.clone(),
        terminal_observation(None, Some(&report(ProgramState::Done))).unwrap(),
        false,
    );
    ledger.release(&key);
    assert_eq!(
        ledger.indicator(&key).status,
        StatusLight::Done,
        "an unread completion survives its program"
    );
}

fn program(
    state: octarium_ui_terminal::pty::ProgramState,
    app: &str,
) -> octarium_ui_terminal::pty::ProgramStatus {
    octarium_ui_terminal::pty::ProgramStatus {
        state,
        app: Some(app.into()),
        progress: None,
    }
}

#[test]
fn the_program_report_replaces_native_activity() {
    use octarium_ui_terminal::pty::ProgramState as P;
    let key = key("a");
    let mut ledger = Ledger::default();
    let mut agent = terminal();
    agent.lifecycle = L::Alive;
    agent.work = W::Working;
    ledger.observe(
        key.clone(),
        terminal_observation(Some(&agent), Some(&program(P::Done, "pi"))).unwrap(),
        false,
    );
    assert_eq!(
        ledger.indicator(&key).status,
        StatusLight::Done,
        "the program owns its activity, even against a native working state"
    );

    let mut finished = terminal();
    finished.lifecycle = L::Alive;
    finished.last_turn = T::Ended;
    ledger.observe(
        key.clone(),
        terminal_observation(Some(&finished), Some(&program(P::Working, "pi"))).unwrap(),
        false,
    );
    assert_eq!(ledger.indicator(&key).status, StatusLight::Running);
}

#[test]
fn a_native_lifecycle_failure_survives_a_working_report() {
    use octarium_ui_terminal::pty::ProgramState as P;
    let key = key("a");
    let mut ledger = Ledger::default();
    let mut agent = terminal();
    agent.lifecycle = L::StartFailed;
    ledger.observe(
        key.clone(),
        terminal_observation(Some(&agent), Some(&program(P::Working, "pi"))).unwrap(),
        false,
    );
    assert_eq!(ledger.indicator(&key).status, StatusLight::Error);
    agent.lifecycle = L::Alive;
    agent.exit_code = Some(2);
    ledger.observe(
        key.clone(),
        terminal_observation(Some(&agent), Some(&program(P::Working, "pi"))).unwrap(),
        false,
    );
    assert_eq!(ledger.indicator(&key).status, StatusLight::Error);
}

#[test]
fn a_report_for_another_product_falls_back_to_native_observation() {
    use octarium_ui_terminal::pty::ProgramState as P;
    let key = key("a");
    let mut ledger = Ledger::default();
    let mut agent = terminal();
    agent.lifecycle = L::Alive;
    agent.work = W::Ready;
    ledger.observe(
        key.clone(),
        terminal_observation(Some(&agent), Some(&program(P::Working, "codex"))).unwrap(),
        false,
    );
    assert_eq!(
        ledger.indicator(&key).status,
        StatusLight::Normal,
        "a Codex report cannot speak for a Pi run"
    );
}
