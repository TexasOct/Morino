//! Drives the real Pane -> window Job -> Connection intent -> Worker -> original
//! RequestQueue completion path, without starting a connection/daemon or PTY.
use crate::nsh::window::feature_states;
use nsh_core::{ApproxTextEngine, Core, Points, Size, element::Root, prelude::*};
use octarium_api::{Backend, BackendError, Command, CommandResult, ErrorCode};
use octarium_ui_sessions::reading::row::{RowRecord, SessionRow};
use octarium_ui_window::dock::tiling::LeafId;

use crate::{
    nsh::window::closing::*,
    runtime::tests::session_closing::{Harness, Transport, finish, key, prepared},
};

mod files;

type Test = Box<dyn FnOnce()>;
thread_local! {
    static TEST: std::cell::RefCell<Option<Test>> = const { std::cell::RefCell::new(None) };
    static RESULT: std::cell::RefCell<Option<std::thread::Result<()>>> = const { std::cell::RefCell::new(None) };
}
#[component]
fn Fixture() -> impl IntoElement {
    let test = TEST.with(|slot| slot.borrow_mut().take().unwrap());
    RESULT.with(|slot| {
        *slot.borrow_mut() = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(test)))
    });
    view()
}
fn run(test: impl FnOnce() + 'static) {
    TEST.with(|slot| *slot.borrow_mut() = Some(Box::new(test)));
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(900.0), Points(700.0)));
    core.mount_root(&Root::new::<Fixture>(|| ()));
    core.commit();
    let result = RESULT.with(|slot| {
        slot.borrow_mut()
            .take()
            .expect("headless fixture must execute the production-path assertions")
    });
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
fn row(name: &str) -> SessionRow {
    let mut key = key();
    key.session = octarium_domain::SessionId::new(name);
    SessionRow::from_record(RowRecord {
        reading_namespace: 0,
        key,
        title: name.into(),
        state: octarium_domain::RuntimeState::Running,
        revision: 0,
        generation: None,
        incarnation: Some(1),
        transcript: Arc::default(),
        composer: Default::default(),
        completion: Default::default(),
        agent: Default::default(),
        session_settings: Default::default(),
        subagents: Default::default(),
        stop: Default::default(),
        queue: Default::default(),
        recovery_status: String::new(),
        permissions: Vec::new(),
        permission_timeout: None,
        history_error: None,
    })
}
use std::sync::Arc;
fn setup(transport: &Arc<Transport>) -> (ViewState, Harness) {
    let mut harness = Harness::new(transport);
    let state = ViewState::fixture(harness.detach());
    crate::nsh::window::states::mount_test_window(&state);
    state.model.update(|m| {
        m.request = 1;
        m.selected = Some(key().workspace);
        m.service = Some(transport.identity());
    });
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            store.rows = vec![row("a"), row("b")];
        });
    }
    let leaf = state.for_leaf(0);
    for name in ["a", "b"] {
        leaf.select_session(row(name).key.clone());
    }
    (state, harness)
}
// Keep current exact capture/confirmation guards: revision drift occurs only
// after confirmation, while the original owner is already closing.
fn revision_ten(state: &ViewState) {
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            for row in &mut store.rows {
                row.revision = 10;
            }
        });
    }
    for name in ["a", "b"] {
        state.for_leaf(0).select_session(row(name).key.clone());
    }
    assert!(state.placements.with_untracked(|p| {
        p.resources
            .keys()
            .filter_map(|r| octarium_ui_sessions::window::identity::decode_resource(&r.resource))
            .all(|identity| identity.revision == 10)
    }));
}
fn observed_revision_eleven(state: &ViewState) {
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            for row in &mut store.rows {
                row.revision = 11;
            }
        });
    }
    // Model publication and exact placement refresh are observations of the
    // same owner. Simulate them without admitting replacement/navigation work.
    state.placements.update(|p| {
        let refreshed = p
            .resources
            .iter()
            .map(|(resource, leaf)| {
                let mut resource = resource.clone();
                let mut identity =
                    octarium_ui_sessions::window::identity::decode_resource(&resource.resource)
                        .unwrap();
                identity.revision = 11;
                resource.resource = octarium_ui_sessions::window::identity::resource(&identity);
                (resource, *leaf)
            })
            .collect::<Vec<_>>();
        for (resource, leaf) in refreshed {
            p.place_resource(resource, leaf);
        }
    });
}
#[test]
fn revision_drift_individual_success_removes_original_tab_and_placement() {
    run(|| {
        let transport = Transport::new(1);
        let (state, mut harness) = setup(&transport);
        revision_ten(&state);
        let pane = Pane::new(&state.for_leaf(0));
        let closed = row("b").key.clone();
        pane.close(&octarium_ui_sessions::window::identity::item(
            &closed.clone(),
        ));
        let id = state.closes.get().requests[0].id;
        let capture = pane.confirm_close(id).unwrap();
        assert!(
            octarium_ui_sessions::window::identity::decode_resource(&capture.resources[0].1)
                .is_some_and(|identity| identity.revision == 10)
        );
        observed_revision_eleven(&state);
        harness.pump();
        prepared(&transport, closed.clone());
        harness.pump();
        finish(&transport, Ok(CommandResult::Applied { revision: 0 }));
        harness.pump();
        state.poll_close_jobs();
        state.poll_close_jobs();
        assert!(
            !pane
                .items()
                .get()
                .contains(&octarium_ui_sessions::window::identity::item(
                    &closed.clone()
                ))
        );
        assert!(
            state
                .placements
                .with_untracked(|p| !p.resources.keys().any(|r| {
                    octarium_ui_sessions::window::identity::decode_resource(&r.resource)
                        .is_some_and(|identity| identity.key == closed)
                }))
        );
        assert_eq!(state.for_leaf(0).selected.get(), Some(row("a").key.clone()));
        assert!(state.closes.get().requests.is_empty());
        assert_eq!(transport.commands.lock().unwrap().len(), 2);
    });
}
#[test]
fn revision_drift_whole_leaf_success_retires_original_leaf() {
    run(|| {
        let transport = Transport::new(1);
        let (state, mut harness) = setup(&transport);
        revision_ten(&state);
        let pane = Pane::new(&state.for_leaf(0));
        pane.close_leaf();
        let id = state.closes.get().requests[0].id;
        pane.confirm_close(id).unwrap();
        observed_revision_eleven(&state);
        harness.pump();
        for _ in 0..2 {
            let session = match transport.commands.lock().unwrap().last().unwrap() {
                Command::PrepareSessionCloseAtBy { session, .. } => session.clone(),
                _ => panic!("prepare"),
            };
            prepared(&transport, session);
            harness.pump();
            finish(&transport, Ok(CommandResult::Applied { revision: 0 }));
            harness.pump();
            state.poll_close_jobs();
            harness.pump();
        }
        state.poll_close_jobs();
        assert!(state.placements.with_untracked(|p| p.resources.is_empty()));
        assert!(!state.topology.get().contains(LeafId(0)));
        assert!(pane.items().get().is_empty());
        assert!(state.closes.get().requests.is_empty());
        assert_eq!(transport.commands.lock().unwrap().len(), 4);
    });
}
#[test]
fn whole_leaf_partial_success_then_failure_new_close_never_recloses_success() {
    partial_success(false);
}
#[test]
fn revision_drift_partial_success_failure_new_close_never_recloses_success() {
    partial_success(true);
}
fn partial_success(drift: bool) {
    run(move || {
        let transport = Transport::new(1);
        let (state, mut harness) = setup(&transport);
        if drift {
            revision_ten(&state);
        }
        let pane = Pane::new(&state.for_leaf(0));
        pane.close_leaf();
        let id = state.closes.get().requests[0].id;
        pane.confirm_close(id).unwrap();
        if drift {
            observed_revision_eleven(&state);
        }
        harness.pump();
        // The operation order is defined by the retained Job, not guessed by a fixture.
        let closed = match &transport.commands.lock().unwrap()[0] {
            Command::PrepareSessionCloseAtBy { session, .. } => session.clone(),
            _ => panic!("prepare"),
        };
        prepared(&transport, closed.clone());
        harness.pump();
        finish(&transport, Ok(CommandResult::Applied { revision: 0 }));
        harness.pump();
        feature_states().files().window().composing.set(true);
        state.poll_close_jobs();
        harness.pump();
        assert!(
            pane.items()
                .get()
                .contains(&octarium_ui_sessions::window::identity::item(
                    &closed.clone()
                ))
        );
        assert_eq!(
            transport.commands.lock().unwrap().len(),
            2,
            "composition must delay settlement and the next admission without replaying success"
        );
        feature_states().files().window().composing.set(false);
        state.poll_close_jobs();
        harness.pump();
        assert!(
            !pane
                .items()
                .get()
                .contains(&octarium_ui_sessions::window::identity::item(
                    &closed.clone()
                )),
            "successful identity must settle before another resource can fail"
        );
        let surviving = match &transport.commands.lock().unwrap()[2] {
            Command::PrepareSessionCloseAtBy { session, .. } => session.clone(),
            _ => panic!("prepare"),
        };
        finish(
            &transport,
            Err(BackendError::new(
                ErrorCode::Rejected,
                "second resource refused",
            )),
        );
        harness.pump();
        state.poll_close_jobs();
        assert!(matches!(
            state.closes.get().requests[0].phase,
            ClosePhase::Failed(_)
        ));
        assert_eq!(
            pane.items().get(),
            vec![octarium_ui_sessions::window::identity::item(
                &surviving.clone()
            )]
        );
        assert!(state.topology.get().contains(LeafId(0)));
        assert!(state.close_jobs.contains(id));
        pane.cancel_close(id);
        state.poll_close_jobs();
        assert!(!state.close_jobs.contains(id));
        pane.close_leaf();
        let id2 = state.closes.get().requests[0].id;
        pane.confirm_close(id2).unwrap();
        harness.pump();
        let commands = transport.commands.lock().unwrap();
        assert_eq!(commands.iter().filter(|c|matches!(c,Command::PrepareSessionCloseAtBy {session,..} if session == &closed)).count(),1);
        assert!(
            matches!(commands.last().unwrap(),Command::PrepareSessionCloseAtBy {session,..} if session == &surviving)
        );
    });
}
#[test]
fn unrelated_workspace_focus_does_not_revoke_confirmed_close_or_remove_current_tabs() {
    run(|| {
        let transport = Transport::new(1);
        let (state, mut harness) = setup(&transport);
        let pane = Pane::new(&state.for_leaf(0));
        pane.close(&octarium_ui_sessions::window::identity::item(
            &row("b").key.clone(),
        ));
        let id = state.closes.get().requests[0].id;
        pane.confirm_close(id).unwrap();
        harness.pump();
        let mut other = key().workspace;
        other.workspace = octarium_domain::workspace::WorkspaceId::parse("other").unwrap();
        state.model.update(|m| {
            m.request = 2;
            m.selected = Some(other.clone());
        });
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| store.rows.clear());
        }
        prepared(&transport, row("b").key.clone());
        harness.pump();
        finish(&transport, Ok(CommandResult::Applied { revision: 0 }));
        harness.pump();
        state.poll_close_jobs();
        assert!(state.closes.get().requests.is_empty());
        assert!(pane.items().get().is_empty());
        state.model.update(|m| {
            m.request = 1;
            m.selected = Some(key().workspace);
        });
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows = vec![row("a")];
            });
        }
        // Returning with a real current row must not resurrect the settled tab.
        assert!(
            !pane
                .items()
                .get()
                .contains(&octarium_ui_sessions::window::identity::item(
                    &row("b").key.clone()
                ))
        );
        assert_eq!(transport.commands.lock().unwrap().len(), 2);
    });
}
#[test]
fn old_success_does_not_clear_replacement_incarnation_or_whole_leaf() {
    replacement_survives(1, Some(2), None);
}
#[test]
fn old_success_does_not_clear_replacement_authority_or_whole_leaf() {
    replacement_survives(2, Some(1), None);
}
#[test]
fn old_success_does_not_clear_replacement_runtime_generation_or_whole_leaf() {
    replacement_survives(1, Some(1), Some(2));
}
fn replacement_survives(authority: u64, incarnation: Option<u64>, generation: Option<u64>) {
    run(move || {
        let transport = Transport::new(1);
        let (state, mut harness) = setup(&transport);
        let pane = Pane::new(&state.for_leaf(0));
        pane.close_leaf();
        let id = state.closes.get().requests[0].id;
        pane.confirm_close(id).unwrap();
        harness.pump();
        let closed = match &transport.commands.lock().unwrap()[0] {
            Command::PrepareSessionCloseAtBy { session, .. } => session.clone(),
            _ => panic!("prepare"),
        };
        prepared(&transport, closed.clone());
        harness.pump();
        let mut replacement = row(&closed.session.0);
        replacement.incarnation = incarnation;
        replacement.generation = generation;
        state.model.update(|m| m.request = authority);
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows.retain(|r| r.key != closed);
                store.rows.push(replacement.clone());
            });
        }
        let exact = ResourcePlacementId {
            workspace: key().workspace,
            resource: octarium_ui_sessions::window::identity::resource(
                &octarium_ui_sessions::window::identity::SessionIdentity {
                    authority_request: authority,
                    service: Some(transport.identity()),
                    key: closed.clone(),
                    incarnation,
                    generation,
                    revision: 0,
                },
            ),
        };
        state
            .placements
            .update(|p| p.place_resource(exact.clone(), LeafId(0)));
        state.for_leaf(0).selected.set(Some(closed.clone()));
        assert!(state.ensure_session_host(&closed));
        let replacement_host = state.for_leaf(0).selected_host().unwrap();
        finish(&transport, Ok(CommandResult::Applied { revision: 0 }));
        harness.pump();
        state.poll_close_jobs();
        harness.pump();
        assert_eq!(state.for_leaf(0).selected.get(), Some(closed.clone()));
        assert_eq!(
            state.for_leaf(0).selected_host().map(|host| host.id),
            Some(replacement_host.id),
            "an old success must not retire the surviving replacement native body"
        );
        assert!(
            pane.items()
                .get()
                .contains(&octarium_ui_sessions::window::identity::item(
                    &closed.clone()
                ))
        );
        assert!(
            state
                .placements
                .with_untracked(|p| p.resources.contains_key(&exact))
        );
        let second = match &transport.commands.lock().unwrap()[2] {
            Command::PrepareSessionCloseAtBy { session, .. } => session.clone(),
            _ => panic!("prepare"),
        };
        prepared(&transport, second);
        harness.pump();
        finish(&transport, Ok(CommandResult::Applied { revision: 0 }));
        harness.pump();
        state.poll_close_jobs();
        state.poll_close_jobs();
        assert!(state.topology.get().contains(LeafId(0)));
        assert!(
            pane.items()
                .get()
                .contains(&octarium_ui_sessions::window::identity::item(&closed))
        );
    });
}
#[test]
fn expired_preparation_admission_is_dismissible_without_execution_or_replay() {
    expired_admission(false);
}
#[test]
fn expired_queued_commit_admission_is_dismissible_without_close_or_replay() {
    expired_admission(true);
}
fn expired_admission(commit: bool) {
    run(move || {
        use octarium_api::requests::RequestPhase;
        let transport = Transport::new(1);
        let (state, mut harness) = setup(&transport);
        let pane = Pane::new(&state.for_leaf(0));
        let item = octarium_ui_sessions::window::identity::item(&row("b").key.clone());
        pane.close(&item);
        let id = state.closes.get().requests[0].id;
        pane.confirm_close(id).unwrap();
        harness.pump();
        if commit {
            prepared(&transport, row("b").key.clone());
            harness.pump();
        }
        // Same API and typed error used by actual service preparation_admission:
        // queued refusal wins atomically; execution must never be admitted.
        let completion = transport.next();
        assert_eq!(completion.phase().unwrap(), RequestPhase::Queued);
        assert!(
            completion
                .refuse_before_execution(BackendError::new(
                    ErrorCode::DeadlineExceeded,
                    "preparation admission deadline exceeded",
                ))
                .unwrap()
        );
        assert!(!completion.begin_execution().unwrap());
        for _ in 0..3 {
            harness.pump();
            state.poll_close_jobs();
        }
        assert!(matches!(
            state.closes.get().requests[0].phase,
            ClosePhase::Failed(_)
        ));
        assert!(state.for_leaf(0).leaf_close_locked());
        assert_eq!(
            harness.pending_closes(),
            usize::from(commit),
            "definite commit refusal retains worker-owned token cleanup"
        );
        assert!(pane.items().get().contains(&item));
        let submitted = if commit { 3 } else { 1 }; // prepare, commit, original-token cancel
        assert_eq!(transport.commands.lock().unwrap().len(), submitted);
        pane.cancel_close(id);
        state.poll_close_jobs();
        assert!(
            state.closes.get().requests.is_empty(),
            "dismiss must release presentation lock"
        );
        assert!(!state.close_jobs.contains(id));
        assert!(!state.for_leaf(0).leaf_close_locked());
        if commit {
            // Dismissal drops only presentation. Pending cleanup retains the
            // original cancellation even while another confirmation is shown.
            harness.pump();
            assert_eq!(harness.pending_closes(), 1);
            assert!(matches!(&transport.commands.lock().unwrap()[2],
                octarium_api::Command::CancelSessionClose { token }
                if token.sequence == 73 && token.service == transport.identity()));
            finish(&transport, Ok(CommandResult::Applied { revision: 0 }));
            harness.pump();
            assert_eq!(harness.pending_closes(), 0);
            assert!(pane.items().get().contains(&item));
        }
        pane.close(&item);
        let next = state.closes.get().requests[0].clone();
        assert_ne!(next.id, id);
        assert_eq!(next.phase, ClosePhase::Confirming);
        // Merely opening a new confirmation cannot replay either original.
        harness.pump();
        assert_eq!(transport.commands.lock().unwrap().len(), submitted);
        pane.cancel_close(next.id);
    });
}
#[test]
fn actual_unknown_keeps_window_capture_original_operation_and_blocks_second_submission() {
    run(|| {
        let transport = Transport::new(1);
        let (state, mut harness) = setup(&transport);
        let pane = Pane::new(&state.for_leaf(0));
        pane.close(&octarium_ui_sessions::window::identity::item(
            &row("b").key.clone(),
        ));
        let request = state.closes.get().requests[0].clone();
        let capture = pane.confirm_close(request.id).unwrap();
        harness.pump();
        prepared(&transport, row("b").key.clone());
        harness.pump();
        finish(
            &transport,
            Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "original transport lost receipt",
            )),
        );
        harness.pump();
        state.poll_close_jobs();
        assert!(matches!(
            state.closes.get().requests[0].phase,
            ClosePhase::Unknown(_)
        ));
        pane.cancel_close(request.id);
        pane.close_leaf();
        for _ in 0..4 {
            state.poll_close_jobs();
            harness.pump();
        }
        assert_eq!(state.closes.get().requests[0].capture, capture);
        assert!(state.close_jobs.contains(request.id));
        assert_eq!(transport.commands.lock().unwrap().len(), 2);
        assert_eq!(pane.items().get().len(), 2);
    });
}
