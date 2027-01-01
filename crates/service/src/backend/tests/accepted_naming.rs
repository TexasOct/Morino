//! Asynchronous session naming custody, fallback, cancellation, and workspace inheritance.
use std::sync::{Mutex, atomic::Ordering};

use morino_agent_protocol::{AgentProfile, AgentResponse, ResponsePayload, SessionOperation};
use morino_api::{Command, CommandResult, SessionKey, commands::PromptMode};
use morino_domain::{
    session::{SessionAutoName, SessionAutoNameProvenance},
    workspace::WorkspaceNameProvenance,
};
use morino_pi::test_support::FixtureProfile;
use morino_sessions::resource::SessionResource;

use super::*;
use crate::backend::session::{SessionNamingReply, SessionNamingRequest, SessionNamingService};

struct NonAuthoritativeProfile;
impl AgentProfile for NonAuthoritativeProfile {
    fn identity(&self) -> morino_agent_protocol::AgentIdentity {
        FixtureProfile.identity()
    }

    fn capabilities(&self) -> morino_agent_protocol::AgentCapabilities {
        FixtureProfile.capabilities()
    }

    fn prompt_acceptance_is_authoritative(&self) -> bool {
        false
    }
}

#[derive(Default)]
struct MockNamingService {
    requests: Mutex<Vec<SessionNamingRequest>>,
}

impl SessionNamingService for MockNamingService {
    fn request(&self, request: SessionNamingRequest) {
        self.requests.lock().unwrap().push(request);
    }
}

impl MockNamingService {
    fn take_all(&self) -> Vec<SessionNamingRequest> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }

    fn len(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

fn placeholder() -> Harness {
    harness_with_agent_and_placeholder_policy(
        None,
        None,
        None,
        None,
        Arc::new(FixtureProfile),
        true,
    )
}

fn placeholder_acp() -> Harness {
    harness_with_agent_and_placeholder_policy(
        None,
        None,
        None,
        None,
        Arc::new(NonAuthoritativeProfile),
        true,
    )
}

fn open_and_attach(h: &mut Harness, id: &str) -> SessionKey {
    h.worker
        .state
        .services
        .registry
        .assign_session(&h.workspace.workspace, SessionId::new(id))
        .unwrap();
    super::open_and_attach(h, id)
}

fn workspace_name(h: &Harness) -> String {
    h.worker
        .state
        .services
        .registry
        .snapshot()
        .workspaces
        .iter()
        .find(|w| w.id == h.workspace.workspace)
        .unwrap()
        .name
        .clone()
}

fn workspace_provenance(h: &Harness) -> WorkspaceNameProvenance {
    h.worker
        .state
        .services
        .registry
        .workspace_naming(&h.workspace.workspace)
        .unwrap()
        .provenance
}

fn prompt(h: &mut Harness, key: &SessionKey, text: &str) -> String {
    let request = admit_test_prompt(h, key, text);
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    h.issued("prompt")
}

#[test]
fn fallback_settles_on_delivery_even_for_non_authoritative_acp_without_service() {
    let mut h = placeholder_acp();
    let key = open_and_attach(&mut h, "acp-fallback");
    // Delivery already occurred inside open_and_attach without any prompt ACK.
    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_auto_name(&key.session)
            .unwrap(),
        Some(SessionAutoName {
            name: "first prompt".into(),
            provenance: SessionAutoNameProvenance::FirstUserText,
        })
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .display_name_or("Untitled"),
        "first prompt"
    );
    assert_eq!(workspace_name(&h), "first prompt");
    assert_eq!(
        workspace_provenance(&h),
        WorkspaceNameProvenance::FirstSessionName
    );
    assert!(
        h.worker
            .state
            .services
            .registry
            .workspace_naming(&h.workspace.workspace)
            .unwrap()
            .auto_name_settled
    );
}

#[test]
fn host_agent_reply_settles_session_notifies_observer_and_inherits_workspace() {
    let mut h = placeholder_acp();
    let naming = Arc::new(MockNamingService::default());
    let observed = Arc::new(Mutex::new(Vec::<(SessionKey, String)>::new()));
    let observed_writer = Arc::clone(&observed);
    h.worker.set_naming_service(Some(naming.clone()));
    h.worker
        .set_session_title_observer(Some(Arc::new(move |key, title| {
            observed_writer
                .lock()
                .unwrap()
                .push((key.clone(), title.to_owned()));
        })));

    let key = open_and_attach(&mut h, "async-host-agent");
    let requests = naming.take_all();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].fallback_name, "first prompt");
    assert_eq!(
        workspace_provenance(&h),
        WorkspaceNameProvenance::Placeholder
    );
    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_auto_name(&key.session)
            .unwrap(),
        None
    );

    // Deliver the async HostAgent result and pump the worker.
    let req = requests.into_iter().next().unwrap();
    (req.respond)(SessionNamingReply {
        name: "Parser Cleanup".into(),
        provenance: SessionAutoNameProvenance::HostAgent,
    });
    h.worker.drain_session_naming();

    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_auto_name(&key.session)
            .unwrap(),
        Some(SessionAutoName {
            name: "Parser Cleanup".into(),
            provenance: SessionAutoNameProvenance::HostAgent,
        })
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .display_name_or("Untitled"),
        "Parser Cleanup"
    );
    assert_eq!(workspace_name(&h), "Parser Cleanup");
    assert_eq!(
        workspace_provenance(&h),
        WorkspaceNameProvenance::FirstSessionName
    );
    assert_eq!(
        *observed.lock().unwrap(),
        vec![(key.clone(), "Parser Cleanup".into())]
    );
}

#[test]
fn earliest_settled_session_wins_workspace_inheritance() {
    let mut h = placeholder();
    let naming = Arc::new(MockNamingService::default());
    h.worker.set_naming_service(Some(naming.clone()));

    let first = open_and_attach(&mut h, "first-created");
    let second = open_and_attach(&mut h, "second-created");
    let mut reqs = naming.take_all();
    assert_eq!(reqs.len(), 2);
    let r2 = reqs.remove(1);
    let r1 = reqs.remove(0);

    // Second session completes first -> wins workspace name.
    (r2.respond)(SessionNamingReply {
        name: "Second Wins".into(),
        provenance: SessionAutoNameProvenance::HostAgent,
    });
    h.worker.drain_session_naming();
    assert_eq!(workspace_name(&h), "Second Wins");
    assert_eq!(
        workspace_provenance(&h),
        WorkspaceNameProvenance::FirstSessionName
    );

    // First session completes later -> keeps its own auto name, workspace unchanged.
    (r1.respond)(SessionNamingReply {
        name: "First Later".into(),
        provenance: SessionAutoNameProvenance::HostAgent,
    });
    h.worker.drain_session_naming();
    assert_eq!(workspace_name(&h), "Second Wins");
    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_auto_name(&first.session)
            .unwrap()
            .map(|a| a.name),
        Some("First Later".into())
    );
    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_auto_name(&second.session)
            .unwrap()
            .map(|a| a.name),
        Some("Second Wins".into())
    );
}

#[test]
fn user_title_and_native_rename_cancel_in_flight_naming_and_skip_inheritance() {
    // Path A: SetSessionTitle
    let mut h = placeholder();
    let naming = Arc::new(MockNamingService::default());
    h.worker.set_naming_service(Some(naming.clone()));
    let key = open_and_attach(&mut h, "user-title-cancel");
    let req = naming.take_all().into_iter().next().unwrap();
    let cancel = Arc::clone(&req.cancel);
    let before_ws = workspace_name(&h);

    let set_title = h
        .backend
        .command(Command::SetSessionTitle {
            session: key.clone(),
            name: Some("Manual Title".into()),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        set_title.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert!(cancel.load(Ordering::Acquire));

    (req.respond)(SessionNamingReply {
        name: "Late Auto".into(),
        provenance: SessionAutoNameProvenance::HostAgent,
    });
    h.worker.drain_session_naming();
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .summary()
            .display_name_or("Untitled"),
        "Manual Title"
    );
    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_auto_name(&key.session)
            .unwrap(),
        None
    );
    assert_eq!(workspace_name(&h), before_ws);
    assert_eq!(
        workspace_provenance(&h),
        WorkspaceNameProvenance::Placeholder
    );

    // Path B: RenameSession
    let mut h2 = placeholder();
    let naming2 = Arc::new(MockNamingService::default());
    h2.worker.set_naming_service(Some(naming2.clone()));
    let key2 = open_and_attach(&mut h2, "native-rename-cancel");
    let req2 = naming2.take_all().into_iter().next().unwrap();
    let cancel2 = Arc::clone(&req2.cancel);
    let generation2 = h2.worker.attached_generation(&key2).unwrap();
    let incarnation2 = h2
        .worker
        .state
        .sessions
        .opening
        .snapshot(&key2.session)
        .unwrap()
        .incarnation;
    let rename = h2
        .backend
        .command(Command::RenameSession {
            session: key2.clone(),
            name: "Renamed Native".into(),
            expected_service: h2.backend.identity(),
            expected_opening_incarnation: incarnation2,
        })
        .unwrap();
    h2.worker.run_once();
    assert!(cancel2.load(Ordering::Acquire));
    let receipt = h2.issued("set_session_name");
    h2.worker.project_session_response(
        &key2.session,
        generation2,
        AgentResponse {
            id: Some(receipt),
            command: Some(SessionOperation::RenameSession),
            success: true,
            error: None,
            payload: ResponsePayload::Ack,
            selection_metadata: None,
            output: None,
        },
    );
    assert!(matches!(
        rename.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    (req2.respond)(SessionNamingReply {
        name: "Late Auto 2".into(),
        provenance: SessionAutoNameProvenance::HostAgent,
    });
    h2.worker.drain_session_naming();
    assert_eq!(
        h2.worker
            .state
            .services
            .registry
            .session_title(&key2.session)
            .unwrap(),
        Some("Renamed Native".into())
    );
    assert_eq!(
        h2.worker
            .state
            .services
            .registry
            .session_auto_name(&key2.session)
            .unwrap(),
        None
    );
    assert_eq!(
        workspace_provenance(&h2),
        WorkspaceNameProvenance::Placeholder
    );
}

#[test]
fn user_renamed_workspace_is_never_overwritten_by_session_auto_name() {
    let mut h = placeholder();
    let naming_fence = h
        .worker
        .state
        .services
        .registry
        .workspace_naming(&h.workspace.workspace)
        .unwrap();
    h.worker
        .state
        .services
        .registry
        .rename_workspace(
            &h.workspace.workspace,
            naming_fence.revision,
            "Custom Workspace".into(),
        )
        .unwrap();
    let key = open_and_attach(&mut h, "session-in-named-ws");
    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_auto_name(&key.session)
            .unwrap()
            .map(|a| a.name),
        Some("first prompt".into())
    );
    assert_eq!(workspace_name(&h), "Custom Workspace");
    assert_eq!(workspace_provenance(&h), WorkspaceNameProvenance::User);
}

#[test]
fn image_only_prompt_leaves_session_eligible_for_next_text_prompt() {
    let mut h = placeholder();
    let naming = Arc::new(MockNamingService::default());
    h.worker.set_naming_service(Some(naming.clone()));
    let key = h.session_key("image-then-text");
    h.worker
        .state
        .services
        .registry
        .assign_session(&h.workspace.workspace, key.session.clone())
        .unwrap();
    let opened = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        opened.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
    ));

    let img_req = h
        .backend
        .command(Command::PromptWithImages {
            session: key.clone(),
            text: String::new(),
            images: vec![image_a_payload("YWJj")],
            mode: PromptMode::Prompt,
            client_message_id: None,
        })
        .unwrap();
    h.worker.inner.run_once();
    h.settle_start(&key.session);
    assert!(matches!(
        img_req.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    assert_eq!(naming.len(), 0);
    assert!(h.worker.state.sessions.session_naming.is_empty());

    let _ = prompt(&mut h, &key, "text after image");
    let reqs = naming.take_all();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].fallback_name, "text after image");
}

#[test]
fn stale_owner_and_membership_aba_discard_late_reply() {
    // Replaced owner cancels in-flight naming.
    let mut h = placeholder();
    let naming = Arc::new(MockNamingService::default());
    h.worker.set_naming_service(Some(naming.clone()));
    let key = open_and_attach(&mut h, "replaced-owner");
    let req = naming.take_all().into_iter().next().unwrap();
    let cancel = Arc::clone(&req.cancel);
    let summary = h.worker.state.sessions.sessions[&key.session]
        .summary()
        .clone();
    h.worker
        .state
        .sessions
        .insert(key.session.clone(), SessionResource::new(summary));
    h.worker.drain_session_naming();
    assert!(cancel.load(Ordering::Acquire));
    (req.respond)(SessionNamingReply {
        name: "Should Discard".into(),
        provenance: SessionAutoNameProvenance::HostAgent,
    });
    h.worker.drain_session_naming();
    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_auto_name(&key.session)
            .unwrap(),
        None
    );

    // Membership remove/re-add ABA rejects stale epoch.
    let mut h2 = placeholder();
    let naming2 = Arc::new(MockNamingService::default());
    h2.worker.set_naming_service(Some(naming2.clone()));
    let key2 = open_and_attach(&mut h2, "membership-aba");
    let req2 = naming2.take_all().into_iter().next().unwrap();
    let mut definition = h2
        .worker
        .state
        .services
        .registry
        .snapshot()
        .workspaces
        .into_iter()
        .find(|w| w.id == h2.workspace.workspace)
        .unwrap();
    definition.session_ids.clear();
    h2.worker
        .state
        .services
        .registry
        .update_workspace(definition)
        .unwrap();
    h2.worker
        .state
        .services
        .registry
        .assign_session(&h2.workspace.workspace, key2.session.clone())
        .unwrap();
    (req2.respond)(SessionNamingReply {
        name: "Stale Epoch".into(),
        provenance: SessionAutoNameProvenance::HostAgent,
    });
    h2.worker.drain_session_naming();
    assert_eq!(
        h2.worker
            .state
            .services
            .registry
            .session_auto_name(&key2.session)
            .unwrap(),
        None
    );
}

#[test]
fn registry_contention_does_not_block_pump_and_retains_reply_for_retry() {
    let mut h = placeholder();
    let naming = Arc::new(MockNamingService::default());
    h.worker.set_naming_service(Some(naming.clone()));
    let key = open_and_attach(&mut h, "contended-settle");
    let req = naming.take_all().into_iter().next().unwrap();
    (req.respond)(SessionNamingReply {
        name: "Deferred Title".into(),
        provenance: SessionAutoNameProvenance::HostAgent,
    });

    let registry = h.worker.state.services.registry.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        registry.hold_state_for_test(ready_tx, release_rx, Duration::from_secs(2));
    });
    ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();

    // drain_session_naming must return before the lock holder watchdog fires.
    h.worker.drain_session_naming();
    assert!(h.worker.has_ready_session_naming());
    release_tx
        .send(())
        .expect("drain_session_naming must not block on registry contention");
    holder.join().unwrap();

    // Next pump settles the retained reply cleanly.
    h.worker.drain_session_naming();
    assert!(!h.worker.has_ready_session_naming());
    assert_eq!(
        h.worker
            .state
            .services
            .registry
            .session_auto_name(&key.session)
            .unwrap()
            .map(|a| a.name),
        Some("Deferred Title".into())
    );
}

#[test]
fn archive_and_close_cancel_in_flight_naming_immediately() {
    let mut h = placeholder();
    let naming = Arc::new(MockNamingService::default());
    h.worker.set_naming_service(Some(naming.clone()));
    let key = open_and_attach(&mut h, "cancel-on-archive");
    let req = naming.take_all().into_iter().next().unwrap();
    let cancel = Arc::clone(&req.cancel);
    let _ = h.worker.prepare_session_close(key);
    assert!(cancel.load(Ordering::Acquire));
    assert!(h.worker.state.sessions.session_naming.is_empty());

    let mut h2 = placeholder();
    let naming2 = Arc::new(MockNamingService::default());
    h2.worker.set_naming_service(Some(naming2.clone()));
    let key2 = open_and_attach(&mut h2, "cancel-on-retire");
    let req2 = naming2.take_all().into_iter().next().unwrap();
    let cancel2 = Arc::clone(&req2.cancel);
    h2.worker.begin_retirement();
    assert!(cancel2.load(Ordering::Acquire));
    assert!(h2.worker.state.sessions.session_naming.is_empty());
    let _ = key2;
}

#[test]
fn admit_prompt_is_never_blocked_by_in_flight_naming() {
    let mut h = placeholder();
    let naming = Arc::new(MockNamingService::default());
    h.worker.set_naming_service(Some(naming.clone()));
    let key = open_and_attach(&mut h, "prompt-unblocked");
    let reqs = naming.take_all();
    assert_eq!(reqs.len(), 1);
    // Subsequent prompts continue delivering without waiting for naming reply.
    let _ = prompt(&mut h, &key, "second prompt");
    let _ = prompt(&mut h, &key, "third prompt");
    assert_eq!(naming.len(), 0);
}
