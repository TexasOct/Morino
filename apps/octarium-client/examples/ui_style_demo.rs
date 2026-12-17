//! Launch the real native client against an isolated daemon seeded with a
//! running turn and a two-item pending queue.
//!
//! Build the binaries first (or run `scripts/run_ui_style_demo.sh`):
//! `cargo run --locked -p octarium-client --example ui_style_demo`
//!
//! The daemon uses the deterministic Codex app-server fixture through the real
//! adapter process; the first turn stays active until `<root>/continue-turn-1`
//! is created. Everything lives in an isolated temporary directory and is
//! removed when the client window exits.
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use octarium_api::{
    BackendHandle, Command, CommandResult, ErrorCode, Query, QueryResult, RequestHandle,
    RequestPoll,
    commands::PromptMode,
    snapshots::SessionSnapshot,
};
use octarium_client::{ClientControl, LocalDaemon, RemoteWorkspace};
use octarium_protocol::ClientIdentity;
use octarium_wire::{catalog::WireWorkspaceDefinition, ids::WirePath};

#[track_caller]
fn complete<T: Clone>(request: RequestHandle<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match request.try_poll() {
            Ok(RequestPoll::Ready(result)) => return result.unwrap(),
            Ok(RequestPoll::Pending) => {}
            Err(error) if error.code == ErrorCode::Busy => {}
            Err(error) => panic!("original receipt observation failed: {error:?}"),
        }
        assert!(Instant::now() < deadline, "request deadline");
        thread::sleep(Duration::from_millis(5));
    }
}

fn call(backend: &BackendHandle, command: Command) -> CommandResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match backend.command(command.clone()) {
            Ok(request) => return complete(request),
            Err(error) if error.code == ErrorCode::Busy => {
                assert!(Instant::now() < deadline, "command admission deadline");
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("command admission failed: {error:?}"),
        }
    }
}

fn query(backend: &BackendHandle, query: Query) -> QueryResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match backend.query(query.clone()) {
            Ok(request) => return complete(request),
            Err(error) if error.code == ErrorCode::Busy => {
                assert!(Instant::now() < deadline, "query admission deadline");
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("query admission failed: {error:?}"),
        }
    }
}

fn snapshot(backend: &BackendHandle, session: &octarium_api::SessionKey) -> SessionSnapshot {
    let QueryResult::Session(snapshot) = query(
        backend,
        Query::Session {
            session: session.clone(),
        },
    ) else {
        panic!("expected a session snapshot");
    };
    *snapshot
}

fn wait_for(
    backend: &BackendHandle,
    session: &octarium_api::SessionKey,
    predicate: impl Fn(&SessionSnapshot) -> bool,
) -> SessionSnapshot {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let snapshot = snapshot(backend, session);
        if predicate(&snapshot) {
            return snapshot;
        }
        assert!(Instant::now() < deadline, "session did not settle");
        thread::sleep(Duration::from_millis(10));
    }
}

fn binary(name: &str) -> PathBuf {
    let exe = std::env::current_exe().expect("example executable path");
    let profile_dir = exe
        .parent()
        .and_then(Path::parent)
        .expect("target profile directory");
    let path = profile_dir.join(name);
    assert!(
        path.is_file(),
        "missing {}; run `scripts/run_ui_style_demo.sh` or build the client/daemon binaries first",
        path.display()
    );
    path
}

fn main() {
    if let Err(error) = run() {
        eprintln!("UI style demo failed: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|argument| argument == "--dialogs") {
        return run_dialogs();
    }
    let directory = tempfile::Builder::new()
        .prefix("octarium-ui-demo-")
        .tempdir_in("/tmp")?;
    let root = directory.path().join("project");
    std::fs::create_dir_all(&root)?;
    let root = root.canonicalize()?;
    let socket = directory.path().join("demo.sock");
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let app_server = workspace_root.join("agents/codex/tests/support/app-server.mjs");
    // The shared fixture holds the first turn for 15s; extend only in this
    // throwaway copy so the demo window can be studied at leisure.
    let source = std::fs::read_to_string(&app_server)?;
    let demo_app_server = directory.path().join("app-server.mjs");
    std::fs::write(
        &demo_app_server,
        source.replace("Date.now() + 15000", "Date.now() + 600000"),
    )?;
    let launcher = directory.path().join("codex-fixture");
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nexec node '{}' follow-up-send-now \"$@\"\n",
            demo_app_server.display()
        ),
    )?;
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700))?;
    let daemon_bin = binary("octarium-daemon");
    let client_bin = binary("octarium");
    let home = directory.path().to_string_lossy().into_owned();
    let daemon = LocalDaemon::start_with_environment(
        &daemon_bin,
        &socket,
        directory.path().join("data"),
        None,
        "ui-style-demo-seed",
        "0.1",
        &[
            ("OCTARIUM_CODEX_PATH", &launcher.to_string_lossy()),
            ("HOME", &home),
        ],
    )?;
    let result = seed_and_launch(
        &daemon,
        &client_bin,
        &socket,
        &root,
        directory.path(),
        &home,
        std::env::args().any(|argument| argument == "--serve"),
    );
    daemon.shutdown();
    result
}

fn seed_and_launch(
    daemon: &LocalDaemon,
    client_bin: &Path,
    socket: &Path,
    root: &Path,
    directory: &Path,
    home: &str,
    serve_only: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let control: &ClientControl = daemon.control();
    control.register_project(root, "UI 样式演示", None)?;
    control.select_project_agent(root, "codex")?;
    let definition = control.register_workspace(WireWorkspaceDefinition {
        id: "ui-style-demo".into(),
        project: WirePath::from_path(root)?,
        checkout: None,
        name: "队列与 Composer 样式".into(),
        sessions: vec![],
    })?;
    let workspace_key = definition.workspace.to_api()?;
    let workspace = RemoteWorkspace::open_key(
        socket,
        workspace_key.clone(),
        ClientIdentity {
            name: "ui-style-demo".into(),
            version: "0.1".into(),
        },
    )?;
    let backend = workspace.backend();
    let CommandResult::SessionCreated(session) = call(
        &backend,
        Command::CreateSession {
            workspace: workspace_key,
        },
    ) else {
        return Err("session creation failed".into());
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let QueryResult::Settings(settings) = query(
            &backend,
            Query::Settings {
                session: session.clone(),
            },
        ) else {
            return Err("settings query failed".into());
        };
        if settings.catalog_loaded {
            break;
        }
        if Instant::now() >= deadline {
            return Err("Codex catalog did not settle".into());
        }
        thread::sleep(Duration::from_millis(5));
    }
    let CommandResult::Delivered(_) = call(
        &backend,
        Command::Prompt {
            session: session.clone(),
            text: "当前回合进行中：可在队列上试验立即插队发送".into(),
            mode: PromptMode::Prompt,
        },
    ) else {
        return Err("first prompt was not delivered".into());
    };
    wait_for(&backend, &session, |snapshot| {
        snapshot.settings.operation.is_none()
            && snapshot.conversation.timeline.iter().any(|item| {
                use octarium_domain::session::{
                    conversation::TimelineItem,
                    message::{ContentBlock, MessageRole},
                };
                let (TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)) = item
                else {
                    return false;
                };
                message.role == MessageRole::User
                    && message.blocks.iter().any(|block| {
                        matches!(
                            block,
                            ContentBlock::Text(text) if text == "当前回合进行中：可在队列上试验立即插队发送"
                        )
                    })
            })
    });
    for text in [
        "第一条后续：本轮结束后自动发送",
        "第二条后续：作为下一轮交替发送",
    ] {
        let CommandResult::Delivered(_) = call(
            &backend,
            Command::Prompt {
                session: session.clone(),
                text: text.into(),
                mode: PromptMode::FollowUp,
            },
        ) else {
            return Err("queued prompt was not delivered".into());
        };
    }
    let queued = wait_for(&backend, &session, |snapshot| {
        snapshot.queue.len() == 2 && snapshot.queue.iter().all(|item| item.mutable)
    });
    println!("Octarium UI 样式演示已准备：");
    println!("  项目/工作区：UI 样式演示 / 队列与 Composer 样式");
    println!(
        "  队列：{:?}",
        queued
            .queue
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>()
    );
    println!("  隔离数据目录：{}", directory.display());
    println!(
        "  释放首个回合（观察顺序交替）：touch {}",
        root.join("continue-turn-1").display()
    );
    println!("关闭客户端窗口后演示会自动清理临时 daemon。");
    if serve_only {
        let stop = directory.join("stop");
        println!("DEMO_SOCKET={}", socket.display());
        println!("DEMO_HOME={home}");
        println!("DEMO_STOP={}", stop.display());
        while !stop.exists() {
            thread::sleep(Duration::from_millis(50));
        }
        workspace.shutdown()?;
        return Ok(());
    }
    let status = std::process::Command::new(client_bin)
        .arg("--socket")
        .arg(socket)
        .env("HOME", home)
        .status()?;
    workspace.shutdown()?;
    if !status.success() {
        return Err(format!("client exited with {status}").into());
    }
    Ok(())
}

fn run_dialogs() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::Builder::new()
        .prefix("octarium-dialogs-demo-")
        .tempdir_in("/tmp")?;
    let root = directory.path().join("project");
    std::fs::create_dir_all(&root)?;
    let root = root.canonicalize()?;
    let socket = directory.path().join("demo.sock");
    let home = directory.path().to_string_lossy().into_owned();
    let daemon_bin = binary("octarium-daemon");
    let client_bin = binary("octarium");
    let daemon = LocalDaemon::start_with_environment(
        &daemon_bin,
        &socket,
        directory.path().join("data"),
        None,
        "ui-dialogs-demo-seed",
        "0.1",
        &[
            ("OCTARIUM_DAEMON_FIXTURE_AGENT", "1"),
            ("HOME", &home),
        ],
    )?;
    let result = seed_dialogs_and_launch(
        &daemon,
        &client_bin,
        &socket,
        &root,
        directory.path(),
        &home,
        std::env::args().any(|argument| argument == "--serve"),
    );
    daemon.shutdown();
    result
}

fn seed_dialogs_and_launch(
    daemon: &LocalDaemon,
    client_bin: &Path,
    socket: &Path,
    root: &Path,
    directory: &Path,
    home: &str,
    serve_only: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let control: &ClientControl = daemon.control();
    control.register_project(root, "UI 对话框演示", None)?;
    control.select_project_agent(root, "fixture")?;
    let definition = control.register_workspace(WireWorkspaceDefinition {
        id: "ui-dialogs-demo".into(),
        project: WirePath::from_path(root)?,
        checkout: None,
        name: "授权与提问样式".into(),
        sessions: vec![],
    })?;
    let workspace_key = definition.workspace.to_api()?;
    let workspace = RemoteWorkspace::open_key(
        socket,
        workspace_key.clone(),
        ClientIdentity {
            name: "ui-dialogs-demo".into(),
            version: "0.1".into(),
        },
    )?;
    let backend = workspace.backend();

    let CommandResult::SessionCreated(permission_session) = call(
        &backend,
        Command::CreateSession {
            workspace: workspace_key.clone(),
        },
    ) else {
        return Err("permission demo session creation failed".into());
    };
    call(
        &backend,
        Command::SetSessionTitle {
            session: permission_session.clone(),
            name: Some("演示 · 操作授权".into()),
        },
    );
    let CommandResult::Delivered(_) = call(
        &backend,
        Command::Prompt {
            session: permission_session.clone(),
            text: "请执行需要授权的示例操作".into(),
            mode: PromptMode::Prompt,
        },
    ) else {
        return Err("permission demo prompt was not delivered".into());
    };
    wait_for(&backend, &permission_session, |snapshot| {
        !snapshot.permissions.is_empty()
    });

    let CommandResult::SessionCreated(question_session) = call(
        &backend,
        Command::CreateSession {
            workspace: workspace_key,
        },
    ) else {
        return Err("question demo session creation failed".into());
    };
    call(
        &backend,
        Command::SetSessionTitle {
            session: question_session.clone(),
            name: Some("演示 · 连续提问".into()),
        },
    );
    let CommandResult::Delivered(_) = call(
        &backend,
        Command::Prompt {
            session: question_session.clone(),
            text: "fixture-question".into(),
            mode: PromptMode::Prompt,
        },
    ) else {
        return Err("question demo prompt was not delivered".into());
    };
    wait_for(&backend, &question_session, |snapshot| {
        snapshot.conversation.pending_extension_request.is_some()
            && snapshot.extension_request_version.is_some()
    });

    println!("Octarium 对话框样式演示已准备：");
    println!("  项目/工作区：UI 对话框演示 / 授权与提问样式");
    println!("  会话 1「演示 · 操作授权」：等待一次操作授权确认（拒绝 / 允许一次 / 始终允许）");
    println!("  会话 2「演示 · 连续提问」：3 道连续提问（单选 → 输入 → 确认）");
    println!("  隔离数据目录：{}", directory.display());
    if serve_only {
        println!("DEMO_SOCKET={}", socket.display());
        println!("DEMO_HOME={home}");
        println!("DEMO_STOP={}", directory.join("stop").display());
        while !directory.join("stop").exists() {
            thread::sleep(Duration::from_millis(100));
        }
        workspace.shutdown()?;
        return Ok(());
    }
    println!("关闭客户端窗口后演示会自动清理临时 daemon。");
    let status = std::process::Command::new(client_bin)
        .arg("--socket")
        .arg(socket)
        .env("HOME", home)
        .status()?;
    workspace.shutdown()?;
    if !status.success() {
        return Err(format!("client exited with {status}").into());
    }
    Ok(())
}
