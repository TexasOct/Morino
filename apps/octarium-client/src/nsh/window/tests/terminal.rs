//! Terminal ownership regression independent of composer/session close flows.
use octarium_ui_terminal::{binding::SavedTerminal, controller::TerminalState};

use crate::nsh::window::tests::*;

#[test]
fn daemon_terminal_survives_workspace_navigation_and_retires_after_close() {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py to build the real daemon");
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let data = directory.path().join("data");
    let socket = data.join("run/daemon.sock");
    let daemon = crate::test_daemon::TestDaemon::start_with_environment(
        program,
        &socket,
        &data,
        None,
        "terminal-navigation",
        "test",
        &[],
    )
    .unwrap();
    daemon
        .control()
        .register_project(&root, "Terminal", None)
        .unwrap();
    let workspace = |id: &str| {
        daemon
            .control()
            .register_workspace(octarium_wire::catalog::WireWorkspaceDefinition {
                id: id.into(),
                project: octarium_wire::ids::WirePath::from_path(&root).unwrap(),
                checkout: None,
                name: id.into(),
                sessions: vec![],
            })
            .unwrap()
            .workspace
            .to_api()
            .unwrap()
    };
    let a = workspace("terminal-a");
    let b = workspace("terminal-b");
    let runtime = nsh_core::element::reactive::Runtime::default();
    let _entered = runtime.enter();
    let connection = Connection::start_isolated_with(
        socket,
        directory.path().join("client"),
        crate::nsh::window::lifecycle::install_client_features(),
    )
    .unwrap();
    let terminal = connection
        .feature::<crate::nsh::window::TerminalHandle>()
        .unwrap();
    let wait = |stage: &str,
                target: Option<&crate::nsh::window::TerminalBinding>,
                check: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !check() {
            assert!(
                Instant::now() < deadline,
                "terminal navigation stalled at {stage}; target={}; current={}",
                terminal_diagnostic(target),
                terminal_diagnostic(terminal.current().as_ref()),
            );
            thread::sleep(Duration::from_millis(10));
        }
    };
    wait("connected", None, &|| {
        connection.take().is_some_and(|model| model.connected)
    });
    connection.select(a.clone()).unwrap();
    wait("initial workspace a", None, &|| {
        terminal
            .current()
            .is_some_and(|binding| binding.scope.workspace() == &a)
    });
    let original = terminal.prepare().unwrap();
    original
        .controller
        .launch(
            original.request,
            original.scope.clone(),
            original.opener.clone(),
        )
        .unwrap();
    wait("original running", Some(&original), &|| {
        original
            .controller
            .latest()
            .is_some_and(|view| view.state == TerminalState::Running)
    });
    let generation = original.controller.generation();
    // Cross both former daemon caps (16/workspace and 64/global). Each
    // explicit creation owns a distinct logical terminal, controller and PTY.
    let mut extra = Vec::new();
    for index in 0..65 {
        let binding = terminal.create().unwrap();
        assert_ne!(binding.request, original.request);
        assert_ne!(binding.scope.terminal(), original.scope.terminal());
        binding
            .controller
            .launch(
                binding.request,
                binding.scope.clone(),
                binding.opener.clone(),
            )
            .unwrap();
        wait(&format!("extra {index} running"), Some(&binding), &|| {
            binding
                .controller
                .latest()
                .is_some_and(|v| v.state == TerminalState::Running)
        });
        extra.push(binding);
    }
    let active = terminal.active_bindings().unwrap();
    assert_eq!(active.len(), 66);
    assert!(
        active
            .windows(2)
            .all(|pair| pair[0].request < pair[1].request)
    );
    // Restore intent is per logical ID; constructing observers never launches.
    use octarium_domain::workspace::{
        TerminalAgentKind, TerminalAgentRestore, WorkspaceTerminalId,
    };
    let managed_id = WorkspaceTerminalId::new();
    let intent = TerminalAgentRestore::new(TerminalAgentKind::Pi)
        .with_locator(Some("saved-native-session".into()));
    let service = original.owner.backend().identity();
    let restore = |saved| terminal.restore(original.authority_request, &a, &service, saved);
    let restore_managed = |id, intent| {
        restore(SavedTerminal::Managed {
            id,
            restore: intent,
        })
    };
    let managed = restore_managed(managed_id.clone(), intent.clone()).unwrap();
    let same = restore_managed(managed_id.clone(), intent.clone()).unwrap();
    assert_eq!(same.request, managed.request);
    assert_eq!(same.agent_intent, Some(intent));
    assert_eq!(same.controller.generation(), 0);
    assert!(restore(SavedTerminal::Shell(managed_id.clone())).is_err());
    assert!(
        restore_managed(
            managed_id,
            TerminalAgentRestore::new(TerminalAgentKind::Pi)
                .with_locator(Some("wrong-session".into()))
        )
        .is_err()
    );
    assert!(
        restore_managed(
            original.scope.terminal().clone(),
            TerminalAgentRestore::new(TerminalAgentKind::Pi)
        )
        .is_err()
    );
    let other_id = WorkspaceTerminalId::new();
    let other = restore_managed(
        other_id,
        TerminalAgentRestore::new(TerminalAgentKind::Pi).with_locator(Some("other-session".into())),
    )
    .unwrap();
    assert_ne!(other.request, managed.request);
    assert_ne!(other.agent_intent, managed.agent_intent);
    managed
        .retired
        .store(true, std::sync::atomic::Ordering::Release);
    managed.controller.dispose();
    other
        .retired
        .store(true, std::sync::atomic::Ordering::Release);
    other.controller.dispose();
    let survivor = extra.last().unwrap().clone();
    connection.select(b.clone()).unwrap();
    wait("navigate b", Some(&original), &|| {
        terminal
            .current()
            .is_some_and(|binding| binding.scope.workspace() == &b)
    });
    connection.select(a.clone()).unwrap();
    wait("return a", Some(&original), &|| {
        terminal
            .current()
            .is_some_and(|binding| binding.scope.workspace() == &a)
    });
    let restored = terminal.retained(original.request).unwrap();
    assert_eq!(restored.request, original.request);
    assert_eq!(restored.scope, original.scope);
    assert_ne!(restored.authority_request, original.authority_request);
    // Restoring a saved layout re-ensures every terminal identity after the return.
    let service = restored.owner.backend().identity();
    let shell = || SavedTerminal::Shell(original.scope.terminal().clone());
    assert!(
        terminal
            .restore(original.authority_request, &a, &service, shell())
            .is_err()
    );
    assert!(
        terminal
            .restore(restored.authority_request, &b, &service, shell())
            .is_err()
    );
    let stale_service = octarium_api::ServiceId {
        epoch: service.epoch ^ 1,
        ..service.clone()
    };
    assert!(
        terminal
            .restore(restored.authority_request, &a, &stale_service, shell())
            .is_err()
    );
    let restore = |saved| terminal.restore(restored.authority_request, &a, &service, saved);
    assert_eq!(restore(shell()).unwrap().request, original.request);
    for binding in &extra {
        assert_eq!(
            restore(SavedTerminal::Shell(binding.scope.terminal().clone()))
                .unwrap()
                .request,
            binding.request
        );
    }
    assert_eq!(restored.controller.generation(), generation);
    assert_eq!(
        restored.controller.latest().unwrap().state,
        TerminalState::Running
    );
    restored.controller.close(900, generation).unwrap();
    wait("original closed", Some(&restored), &|| {
        restored
            .controller
            .latest()
            .is_some_and(|view| view.state == TerminalState::Closed)
    });
    assert_eq!(
        survivor.controller.latest().unwrap().state,
        TerminalState::Running
    );
    // A close retires only the exact terminal, never a sibling or its input.
    for (index, binding) in extra.into_iter().enumerate() {
        binding
            .controller
            .close(901, binding.controller.generation())
            .unwrap();
        wait(&format!("extra {index} closed"), Some(&binding), &|| {
            binding
                .controller
                .latest()
                .is_some_and(|v| v.state == TerminalState::Closed)
        });
        binding
            .retired
            .store(true, std::sync::atomic::Ordering::Release);
        binding.controller.dispose();
    }
    let reopened = terminal.prepare().unwrap();
    assert_ne!(reopened.request, original.request);
    assert_eq!(reopened.controller.generation(), 0);
    connection.stop();
    daemon.shutdown();
}

// Deliberately omit frame, title, process environment, agent and root path.
// The synthetic daemon fixture's bounded controller error is the failing
// operation's diagnostic, not terminal output or user input.
fn terminal_diagnostic(binding: Option<&crate::nsh::window::TerminalBinding>) -> String {
    let Some(binding) = binding else {
        return "none".into();
    };
    let view = binding.controller.latest();
    format!(
        "request={}, authority={}, generation={}, retired={}, view={:?}",
        binding.request,
        binding.authority_request,
        binding.controller.generation(),
        binding.retired.load(std::sync::atomic::Ordering::Acquire),
        view.as_ref().map(|view| (
            view.generation,
            view.sequence,
            view.state,
            view.exit,
            view.can_start,
            view.detail
                .as_ref()
                .map(|detail| detail.chars().take(512).collect::<String>()),
        )),
    )
}
