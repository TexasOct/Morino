use crate::nsh::window::feature_states;
use nsh_core::element::reactive::{Runtime, create_root};
use octarium_api::{
    BackendId, RequestId, ServiceId,
    snapshots::{SettingAction, SettingChoice},
};
use octarium_domain::{
    SessionId,
    workspace::{ProjectId, WorkspaceId},
};
use octarium_ui_sessions::{
    composer::port::SessionPort,
    controller::{AgentTarget, CreatedSession},
    reading::row::{RowRecord, SessionRow},
};
use octarium_ui_window::dock::tiling::Axis;

use crate::nsh::window::{closing::ClosePhase, pane::projection::Pane, tests::*};

fn run(test: impl FnOnce()) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    test();
}

// A local mailbox only admits the real Adopted binding proof. No transport,
// daemon or native process is started; every mutation intent is rejected.
struct BindingMailbox;
impl SessionPort for BindingMailbox {
    fn edit(
        &self,
        _: SessionKey,
        _: octarium_domain::session::DraftMode,
        _: u64,
        _: u64,
        _: String,
    ) -> Result<u64, String> {
        Err("not used".into())
    }
    fn take_applied_edits(&self) -> Vec<octarium_ui_sessions::composer::edits::EditAck> {
        vec![]
    }
    fn acknowledge_binding(&self, _: u64, _: SessionKey, _: u64, _: u64) -> Result<(), String> {
        Ok(())
    }
    fn send(&self, _: u64, _: octarium_ui_sessions::controller::SendIntent) -> Result<(), String> {
        Err("not used".into())
    }
    fn stop_work(
        &self,
        _: u64,
        _: octarium_ui_sessions::controller::StopIntent,
    ) -> Result<(), String> {
        Err("not used".into())
    }
    fn remove_attachment(
        &self,
        _: octarium_ui_sessions::controller::RemoveAttachment,
    ) -> Result<(), String> {
        Err("not used".into())
    }
    fn discover_commands(
        &self,
        _: u64,
        _: octarium_ui_sessions::controller::DiscoveryIntent,
    ) -> Result<(), String> {
        Err("not used".into())
    }
    fn decide(
        &self,
        _: u64,
        _: octarium_ui_sessions::controller::DecisionIntent,
    ) -> Result<(), String> {
        Err("not used".into())
    }
    fn new_agent_session(&self, _: u64, _: AgentIntent) -> Result<(), String> {
        Err("not used".into())
    }
    fn session_settings(
        &self,
        _: octarium_ui_sessions::controller::SettingsSubmission,
    ) -> Result<(), String> {
        Err("not used".into())
    }
}

fn receipt_fixture() -> (ViewState, CreatedSession, SessionKey) {
    let (owner, state) = create_root(|| {
        let state = ViewState::fixture_unavailable().for_leaf(0);
        crate::nsh::window::states::mount_test_window(&state);
        feature_states()
            .sessions()
            .set_port(Some(Rc::new(BindingMailbox)));
        state
    });
    // Keep fixture signals under a retained root, while actions run outside its
    // initial batch just as actual poll callbacks do.
    let _owner = owner;
    let workspace = octarium_api::WorkspaceKey {
        backend: BackendId::parse("ownership").unwrap(),
        workspace: WorkspaceId::parse("receipt").unwrap(),
    };
    let service = ServiceId {
        backend: workspace.backend.clone(),
        epoch: 1,
    };
    let project =
        ProjectId::from_persisted_path(std::path::Path::new("/ownership-project")).unwrap();
    let source = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("s"),
    };
    let destination = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("d"),
    };
    let target = AgentTarget {
        service: service.clone(),
        session: source.clone(),
        incarnation: 1,
        generation: Some(1),
        revision: 1,
        connection: 1,
        project: project.clone(),
    };
    let row = |key: SessionKey| {
        SessionRow::from_record(RowRecord {
            reading_namespace: 0,
            key,
            title: "session".into(),
            state: octarium_domain::RuntimeState::Dormant,
            revision: 1,
            generation: Some(1),
            incarnation: Some(1),
            transcript: Default::default(),
            composer: Default::default(),
            completion: Default::default(),
            agent: Default::default(),
            session_settings: Default::default(),
            subagents: Default::default(),
            stop: Default::default(),
            queue: Default::default(),
            recovery_status: String::new(),
            permissions: vec![],
            permission_timeout: None,
            history_error: None,
        })
    };
    let mut s = row(source.clone());
    s.agent.target = Some(target.clone());
    state.model.update(|m| {
        m.connected = true;
        m.service = Some(service.clone());
        m.selected = Some(workspace.clone());
        m.workspaces = vec![WorkspaceRow {
            key: workspace,
            title: "workspace".into(),
            naming: None,
            project: "project".into(),
            checkout: None,
            project_id: project.clone(),
        }];
    });
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            store.rows = vec![s, row(destination.clone())];
        });
    }
    state.select_session(source.clone());
    let composer = state.selected_host().unwrap().composer;
    let proposal = composer.editor_proposal().expect("composer proposal");
    composer.editor_event(&EditorEvent {
        kind: EditorKind::Adopted,
        request_id: Some(proposal.request.request_id),
        source: Some(proposal.source.clone()),
        authority_request: Some(proposal.authority_request),
        current: EditorSnapshot {
            text: proposal.request.text.clone(),
            selection: octarium_ui_sessions::composer::protocol::Selection::default(),
            editable: proposal.request.editable,
        },
        marked: false,
    });
    assert!(
        composer.permission_source().is_some(),
        "real binding adoption required"
    );
    let intent = AgentIntent {
        target,
        choice: SettingChoice::new(
            "agent",
            "Agent",
            SettingAction::NewAgentSession {
                project,
                agent: "other".into(),
            },
        ),
        submission: 1,
    };
    state.agent_selection.update(|selection| {
        selection.pending = Some((intent.clone(), state.selection_revision.get()))
    });
    (
        state,
        CreatedSession {
            intent,
            request: RequestId {
                service,
                sequence: 1,
            },
            session: destination,
        },
        source,
    )
}

#[test]
fn production_receipt_dispatch_registers_destination_before_later_navigation() {
    run(|| {
        let (state, receipt, source) = receipt_fixture();
        let destination = receipt.session.clone();
        state.dispatch_created_sessions(vec![receipt]);
        assert_eq!(state.selected.get(), Some(destination.clone()));
        state.select_session(source.clone());
        assert_eq!(
            Pane::new(&state).items().get(),
            vec![
                octarium_ui_sessions::window::identity::item(&source),
                octarium_ui_sessions::window::identity::item(&destination)
            ]
        );
        assert!(state.agent_selection.get().pending.is_none());
    });
}

#[test]
fn production_receipt_dispatch_cannot_expand_close_capture_or_select_retired_leaf() {
    for phase in [
        ClosePhase::Confirming,
        ClosePhase::Pending,
        ClosePhase::Unknown("unknown".into()),
    ] {
        run(|| {
            let (state, receipt, source) = receipt_fixture();
            let pane = Pane::new(&state);
            pane.close_leaf();
            state.closes.update(|q| q.requests[0].phase = phase.clone());
            let before = state.placements.get();
            let custody = state.closes.get();
            state.dispatch_created_sessions(vec![receipt]);
            assert_eq!(state.selected.get(), Some(source));
            assert!(state.placements.get() == before);
            assert!(state.closes.get() == custody);
            assert!(state.agent_selection.get().pending.is_none());
            assert!(state.agent_selection.get().created.is_none());
            // Cancelling/releasing custody cannot replay the consumed receipt.
            state.closes.update(|q| q.requests.clear());
            state.dispatch_created_sessions(vec![]);
            assert!(state.placements.get() == before);
        });
    }
    run(|| {
        let (state, receipt, _) = receipt_fixture();
        state.retire_closed_leaf(state.leaf_id());
        let selected = state.selected.get();
        let before = state.placements.get();
        state.dispatch_created_sessions(vec![receipt]);
        assert_eq!(state.selected.get(), selected);
        assert!(state.placements.get() == before);
        assert!(state.agent_selection.get().pending.is_none());
        assert!(state.agent_selection.get().created.is_none());
    });
}

#[test]
fn production_receipt_dispatch_focuses_existing_owner_instead_of_duplicating() {
    run(|| {
        let (state, receipt, source) = receipt_fixture();
        let right = state.split_leaf(Axis::Horizontal).unwrap();
        state
            .for_leaf(right.0)
            .select_session(receipt.session.clone());
        state.dispatch_created_sessions(vec![receipt.clone()]);
        assert_eq!(state.selected.get(), Some(source));
        assert_eq!(state.topology.get().active(), right);
        assert_eq!(
            state.for_leaf(right.0).selected.get(),
            Some(receipt.session.clone())
        );
        let item = octarium_ui_sessions::window::identity::item(&receipt.session);
        assert_eq!(
            state.placements.with(|p| p
                .destinations
                .values()
                .filter(|d| d.items.contains(&item))
                .count()),
            1
        );
    });
}
