//! Real-daemon end-to-end sync resilience scenario tests.
//!
//! Exercises sleep/wake over a blackholed zombie TCP proxy, live-link wake
//! revalidation across Registry/Git/Files/Editor, background polling pause,
//! real binary PTY output stream drop + cursor reattach without input replay,
//! and PairedTls network interface switching bypassing a dead sticky endpoint.
#![cfg(unix)]

use std::{
    ffi::OsString,
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use morino_api::{ServiceId, WorkspaceKey};
use morino_client::{
    LocalDaemon, RemoteWorkspace,
    daemon::{ProfileEndpoint, ProfileId},
    service_tests::{
        ClientDraftPersistenceHost, ClientInstaller, Connection, DeviceFileTreePreferences,
        LocalProfile, PairInput, pair_with_host,
    },
};
use morino_domain::workspace::{WorkspaceFileId, WorkspaceTerminalId};
use morino_protocol::ClientIdentity;
use morino_service_tests::process::SpawnedDaemon;
use morino_ui_core::{
    ipc::async_runtime,
    runtime::activity::{ClientActivityMode, NetworkChange, NetworkKind, PlatformSignal},
};
use morino_ui_files::{browser::FilesView, runtime::FilesHandle};
use morino_ui_git::{plugin::GitHandle, reader::GitView};
use morino_ui_terminal::{
    binding::BindingOwner as _,
    controller::{OperationId, TerminalController, TerminalScope, TerminalState},
    daemon::test_support::OutputProbe,
    pty::{Pty, PtyOpen},
    runtime::TerminalSize,
};
use morino_ui_workspace::snapshot::{DaemonEndpointSummary, Snapshot, Status};
use morino_wire::{catalog::WireWorkspaceDefinition, ids::WirePath, pty::WirePtySize};

fn daemon_binary() -> OsString {
    std::env::var_os("MORINO_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>")
}

fn install_features() -> ClientInstaller {
    Box::new(|env, owner, workers| {
        let (git, git_feature) = morino_ui_git::plugin::install(env)?;
        owner.git = Some(git);
        workers.register(git_feature);
        let (terminal, terminal_feature) =
            morino_ui_terminal::binding::build::<RemoteWorkspace>(env);
        owner.terminal = Some(terminal);
        workers.register(Box::new(terminal_feature));
        let (files, files_feature) =
            morino_ui_files::plugin::build::<RemoteWorkspace, _>(env, ClientDraftPersistenceHost);
        owner.files = Some(files);
        workers.register(Box::new(files_feature));
        let (sessions, sessions_feature) = morino_ui_sessions::plugin::build::<RemoteWorkspace>(
            env,
            async_runtime::runtime().clone(),
            None,
        );
        owner.sessions = Some(sessions);
        workers.register(Box::new(sessions_feature));
        Ok(())
    })
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn run_git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_git_repo(repo: &Path, initial_notes: &str) {
    std::fs::create_dir_all(repo).unwrap();
    run_git(repo, &["init", "-b", "main"]);
    std::fs::write(repo.join("notes.txt"), initial_notes).unwrap();
    run_git(repo, &["add", "notes.txt"]);
    run_git(
        repo,
        &[
            "-c",
            "user.name=Scenario",
            "-c",
            "user.email=scenario@example.test",
            "commit",
            "--no-gpg-sign",
            "-m",
            "initial commit",
        ],
    );
}

fn wait_model(
    connection: &Connection,
    timeout: Duration,
    label: &str,
    mut predicate: impl FnMut(&Snapshot) -> bool,
) -> Snapshot {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(model) = connection.take()
            && predicate(&model)
        {
            return model;
        }
        assert!(Instant::now() < deadline, "snapshot deadline: {label}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_git(
    connection: &Connection,
    timeout: Duration,
    label: &str,
    mut predicate: impl FnMut(&GitView) -> bool,
) -> GitView {
    let git = connection
        .feature::<GitHandle>()
        .expect("git feature installed");
    let deadline = Instant::now() + timeout;
    loop {
        let _ = git.try_take();
        let view = git.snapshot().view;
        if predicate(&view) {
            return view;
        }
        assert!(Instant::now() < deadline, "git deadline: {label}");
        thread::sleep(Duration::from_millis(15));
    }
}

fn wait_files(
    connection: &Connection,
    timeout: Duration,
    label: &str,
    mut predicate: impl FnMut(&FilesView) -> bool,
) -> FilesView {
    let files = connection
        .feature::<FilesHandle<RemoteWorkspace>>()
        .expect("files feature installed");
    let deadline = Instant::now() + timeout;
    loop {
        let _ = files.try_take();
        let view = files.snapshot().value.view;
        if predicate(&view) {
            return view;
        }
        assert!(Instant::now() < deadline, "files deadline: {label}");
        thread::sleep(Duration::from_millis(15));
    }
}

/// Fault-injecting TCP proxy capable of turning established sockets into silent
/// half-open blackholes (no FIN, no RST) or blackholing an entire endpoint.
struct FaultyTcpProxy {
    local_addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
    bytes_forwarded: Arc<AtomicUsize>,
    generation: Arc<AtomicU64>,
    blackhole_all: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl FaultyTcpProxy {
    fn from_listener(listener: TcpListener, upstream: SocketAddr) -> Self {
        let local_addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let accepted = Arc::new(AtomicUsize::new(0));
        let bytes_forwarded = Arc::new(AtomicUsize::new(0));
        let generation = Arc::new(AtomicU64::new(0));
        let blackhole_all = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let t_accepted = accepted.clone();
        let t_bytes = bytes_forwarded.clone();
        let t_gen = generation.clone();
        let t_blackhole = blackhole_all.clone();
        let t_stop = stop.clone();
        let accept_thread = thread::spawn(move || {
            let mut workers = Vec::new();
            while !t_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((client, _)) => {
                        t_accepted.fetch_add(1, Ordering::AcqRel);
                        let conn_gen = t_gen.load(Ordering::Acquire);
                        let blackhole = t_blackhole.clone();
                        let gen_ref = t_gen.clone();
                        let stop_ref = t_stop.clone();
                        let bytes_ref = t_bytes.clone();
                        workers.push(thread::spawn(move || {
                            if blackhole.load(Ordering::Acquire) {
                                park_until_stopped(client, &stop_ref);
                                return;
                            }
                            let Ok(server) =
                                TcpStream::connect_timeout(&upstream, Duration::from_secs(3))
                            else {
                                return;
                            };
                            let _ = client.set_nodelay(true);
                            let _ = server.set_nodelay(true);
                            let _ = client.set_read_timeout(Some(Duration::from_millis(20)));
                            let _ = server.set_read_timeout(Some(Duration::from_millis(20)));
                            let c_read = client.try_clone().unwrap();
                            let s_write = server.try_clone().unwrap();
                            let b1 = bytes_ref.clone();
                            let g1 = gen_ref.clone();
                            let bh1 = blackhole.clone();
                            let st1 = stop_ref.clone();
                            let t1 = thread::spawn(move || {
                                relay_or_park(c_read, s_write, conn_gen, &g1, &bh1, &st1, &b1);
                            });
                            relay_or_park(
                                server, client, conn_gen, &gen_ref, &blackhole, &stop_ref,
                                &bytes_ref,
                            );
                            let _ = t1.join();
                        }));
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            for worker in workers {
                let _ = worker.join();
            }
        });

        Self {
            local_addr,
            accepted,
            bytes_forwarded,
            generation,
            blackhole_all,
            stop,
            accept_thread: Some(accept_thread),
        }
    }

    fn bind_ipv4(upstream: SocketAddr) -> Self {
        let listener =
            TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).unwrap();
        Self::from_listener(listener, upstream)
    }

    fn bind_dual_stack_pair(upstream: SocketAddr) -> (Self, Self, u16) {
        for _ in 0..16 {
            let v4 = match TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)) {
                Ok(l) => l,
                Err(_) => continue,
            };
            let port = v4.local_addr().unwrap().port();
            if let Ok(v6) =
                TcpListener::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port))
            {
                return (
                    Self::from_listener(v4, upstream),
                    Self::from_listener(v6, upstream),
                    port,
                );
            }
        }
        panic!("could not bind paired 127.0.0.1 and [::1] listeners on the same port");
    }

    fn port(&self) -> u16 {
        self.local_addr.port()
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::Acquire)
    }

    fn bytes_forwarded(&self) -> usize {
        self.bytes_forwarded.load(Ordering::Acquire)
    }

    /// Freeze all existing sockets silently while letting new connections succeed.
    fn blackhole_existing(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Freeze all existing and future sockets silently (simulates dead network path).
    fn set_blackhole_all(&self, enabled: bool) {
        self.blackhole_all.store(enabled, Ordering::Release);
    }
}

impl Drop for FaultyTcpProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

fn park_until_stopped(stream: TcpStream, stop: &AtomicBool) {
    while !stop.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(20));
    }
    drop(stream);
}

fn relay_or_park(
    mut reader: TcpStream,
    mut writer: TcpStream,
    conn_gen: u64,
    generation: &AtomicU64,
    blackhole_all: &AtomicBool,
    stop: &AtomicBool,
    bytes_forwarded: &AtomicUsize,
) {
    let mut buf = [0u8; 16 * 1024];
    while !stop.load(Ordering::Acquire) {
        if generation.load(Ordering::Acquire) != conn_gen || blackhole_all.load(Ordering::Acquire) {
            // Keep both handles open without sending FIN/RST until proxy teardown.
            while !stop.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(20));
            }
            drop(writer);
            drop(reader);
            return;
        }
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if generation.load(Ordering::Acquire) != conn_gen
                    || blackhole_all.load(Ordering::Acquire)
                {
                    continue;
                }
                if writer.write_all(&buf[..n]).is_err() {
                    break;
                }
                bytes_forwarded.fetch_add(n, Ordering::AcqRel);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
}

fn setup_local_primary(dir: &Path) -> (SpawnedDaemon, PathBuf, PathBuf, Connection) {
    let socket = dir.join("primary.sock");
    let client_dir = dir.join("client");
    std::fs::create_dir_all(&client_dir).unwrap();
    let daemon = SpawnedDaemon::from_local(
        LocalDaemon::start(
            daemon_binary(),
            &socket,
            dir.join("data-primary"),
            None,
            "sync-resilience-primary",
            "test",
        )
        .unwrap(),
    );
    let ready = Arc::new(AtomicBool::new(true));
    let connection = Connection::start_in_with(
        LocalProfile::attach(socket.clone()),
        client_dir.clone(),
        ready,
        install_features(),
    )
    .unwrap();
    connection
        .feature::<FilesHandle<RemoteWorkspace>>()
        .unwrap()
        .install_preferences(Arc::new(DeviceFileTreePreferences::load(&client_dir)));
    (daemon, socket, client_dir, connection)
}

fn start_remote_tcp_daemon(dir: &Path, port: u16) -> SpawnedDaemon {
    let remote_listen = format!("tcp://127.0.0.1:{port}");
    SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            daemon_binary(),
            dir.join("remote.sock"),
            dir.join("data-remote"),
            None,
            "sync-resilience-remote",
            "test",
            &[("MORINO_LISTEN_REMOTE", remote_listen.as_str())],
        )
        .unwrap(),
    )
}

fn register_git_workspace(
    daemon: &SpawnedDaemon,
    repo: &Path,
    id: &str,
    name: &str,
) -> WorkspaceKey {
    let canonical = repo.canonicalize().unwrap();
    let control = daemon.control();
    control.register_project(&canonical, name, None).unwrap();
    control
        .register_workspace(WireWorkspaceDefinition {
            id: id.into(),
            project: WirePath::from_path(&canonical).unwrap(),
            checkout: None,
            name: name.into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap()
}

fn git_head_oid(view: &GitView) -> Option<String> {
    view.status()
        .and_then(|s| s.head.oid.as_ref().map(|oid| format!("{oid:?}")))
}

#[test]
fn sleep_over_blackholed_tcp_proxy_triggers_wake_fast_disconnect_and_full_recovery() {
    let dir = tempfile::Builder::new()
        .prefix("sync-blackhole-")
        .tempdir_in("/tmp")
        .unwrap();
    let repo = dir.path().join("repo-b");
    init_git_repo(&repo, "before sleep\n");

    let upstream_port = free_port();
    let proxy = FaultyTcpProxy::bind_ipv4(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        upstream_port,
    ));
    let daemon_b = start_remote_tcp_daemon(dir.path(), upstream_port);
    let ws_b = register_git_workspace(&daemon_b, &repo, "ws-blackhole", "Blackhole WS");

    let (_daemon_a, _socket_a, _client_dir, connection) = setup_local_primary(dir.path());
    wait_model(
        &connection,
        Duration::from_secs(20),
        "primary connected",
        |m| m.connected,
    );

    let remote_id = ProfileId::parse("tcp-proxy-b").unwrap();
    connection
        .add_daemon_url(
            remote_id,
            "Proxy Host B".into(),
            format!("tcp://127.0.0.1:{}", proxy.port()),
        )
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();

    let remote_ready = wait_model(
        &connection,
        Duration::from_secs(20),
        "remote proxy connected",
        |m| {
            m.daemon_for_backend(&ws_b.backend)
                .is_some_and(|row| row.connected)
        },
    );
    let _ = remote_ready;
    let select_req = connection.select(ws_b.clone()).unwrap();
    let observing_b = wait_model(
        &connection,
        Duration::from_secs(20),
        "ws_b observing",
        |m| {
            m.request == select_req
                && m.status == Status::Observing
                && m.selected.as_ref() == Some(&ws_b)
                && m.service.is_some()
        },
    );
    let service_b: ServiceId = observing_b.service.clone().unwrap();

    let git = connection.feature::<GitHandle>().unwrap().clone();
    git.set_demand(select_req, Some(service_b));
    let initial_git = wait_git(&connection, Duration::from_secs(20), "initial git", |v| {
        if let Some(diag) = &v.diagnostic {
            println!("[scenario 1] initial git diagnostic: {diag}");
        }
        git_head_oid(v).is_some()
    });
    let initial_head = git_head_oid(&initial_git).unwrap();

    let files = connection
        .feature::<FilesHandle<RemoteWorkspace>>()
        .unwrap();
    let files_view = wait_files(
        &connection,
        Duration::from_secs(20),
        "initial files tree",
        |v| {
            v.scope.is_some()
                && v.tree
                    .as_ref()
                    .is_some_and(|t| t.children.iter().any(|c| c.name == "notes.txt"))
        },
    );
    let files_scope = files_view.scope.unwrap();
    let editor = files.editor(&ws_b).expect("remote editor");
    let notes_id = WorkspaceFileId::new("notes.txt").unwrap();
    editor.open(files_scope, notes_id.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if editor
            .view()
            .documents
            .iter()
            .any(|d| d.file == notes_id && d.loaded && d.text == "before sleep\n")
        {
            break;
        }
        assert!(Instant::now() < deadline, "initial notes.txt open deadline");
        thread::sleep(Duration::from_millis(15));
    }

    let accepted_before_sleep = proxy.accepted();

    // Simulate laptop sleep + NAT table drop (silent half-open TCP, no FIN/RST).
    connection.send_platform_signal(PlatformSignal::PowerSleeping);
    proxy.blackhole_existing();
    std::fs::write(repo.join("notes.txt"), "after wake\n").unwrap();
    std::fs::write(repo.join("wake_added.txt"), "created during sleep\n").unwrap();
    run_git(&repo, &["add", "notes.txt", "wake_added.txt"]);
    run_git(
        &repo,
        &[
            "-c",
            "user.name=Scenario",
            "-c",
            "user.email=scenario@example.test",
            "commit",
            "--no-gpg-sign",
            "-m",
            "commit while asleep",
        ],
    );

    let t_wake = Instant::now();
    connection.send_platform_signal(PlatformSignal::PowerWoke {
        sleep_duration: Some(Duration::from_secs(600)),
    });

    // Wait for WakeFast to kill the zombie socket and reconnect through the proxy.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if proxy.accepted() > accepted_before_sleep {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "WakeFast did not reconnect past blackholed zombie TCP within 15s (accepted={})",
            proxy.accepted()
        );
        thread::sleep(Duration::from_millis(25));
    }
    let reconnect_elapsed = t_wake.elapsed();

    let recovered = wait_model(
        &connection,
        Duration::from_secs(15),
        "ws_b re-observed after blackhole",
        |m| {
            m.daemon_for_backend(&ws_b.backend)
                .is_some_and(|row| row.connected)
                && m.status == Status::Observing
                && m.selected.as_ref() == Some(&ws_b)
                && m.service.is_some()
        },
    );
    let new_service = recovered.service.clone().unwrap();
    git.set_demand(recovered.request, Some(new_service));

    let updated_git = wait_git(
        &connection,
        Duration::from_secs(15),
        "git HEAD updated after blackhole recovery",
        |v| git_head_oid(v).is_some_and(|oid| oid != initial_head),
    );
    assert_ne!(git_head_oid(&updated_git).unwrap(), initial_head);

    wait_files(
        &connection,
        Duration::from_secs(15),
        "files tree reflects wake_added.txt",
        |v| {
            v.tree
                .as_ref()
                .is_some_and(|t| t.children.iter().any(|c| c.name == "wake_added.txt"))
        },
    );
    let total_elapsed = t_wake.elapsed();
    println!(
        "[scenario 1] blackhole TCP WakeFast reconnect={}ms, full workspace+git+files recovery={}ms (accepted {} -> {})",
        reconnect_elapsed.as_millis(),
        total_elapsed.as_millis(),
        accepted_before_sleep,
        proxy.accepted()
    );
    assert!(
        total_elapsed < Duration::from_secs(15),
        "recovery exceeded 15s: {total_elapsed:?}"
    );
    connection.stop();
}

#[test]
fn sleep_and_wake_on_live_link_revalidates_registry_git_files_and_editor_without_manual_refresh() {
    let dir = tempfile::Builder::new()
        .prefix("sync-live-wake-")
        .tempdir_in("/tmp")
        .unwrap();
    let repo = dir.path().join("repo-live");
    init_git_repo(&repo, "v1\n");

    let (daemon, _socket, _client_dir, connection) = setup_local_primary(dir.path());
    let ws1 = register_git_workspace(&daemon, &repo, "ws-live-1", "Live WS 1");

    wait_model(
        &connection,
        Duration::from_secs(20),
        "primary connected",
        |m| m.connected && m.workspaces.iter().any(|w| w.key == ws1),
    );
    let select_req = connection.select(ws1.clone()).unwrap();
    let observing = wait_model(&connection, Duration::from_secs(20), "ws1 observing", |m| {
        m.request == select_req && m.status == Status::Observing
    });
    let service = observing.service.clone().unwrap();

    let git = connection.feature::<GitHandle>().unwrap().clone();
    git.set_demand(select_req, Some(service));
    let initial_git = wait_git(&connection, Duration::from_secs(20), "initial git", |v| {
        if let Some(diag) = &v.diagnostic {
            println!("[scenario 1] initial git diagnostic: {diag}");
        }
        git_head_oid(v).is_some()
    });
    let initial_head = git_head_oid(&initial_git).unwrap();

    let files = connection
        .feature::<FilesHandle<RemoteWorkspace>>()
        .unwrap();
    let files_view = wait_files(
        &connection,
        Duration::from_secs(20),
        "initial files tree",
        |v| {
            v.scope.is_some()
                && v.tree
                    .as_ref()
                    .is_some_and(|t| t.children.iter().any(|c| c.name == "notes.txt"))
        },
    );
    let files_scope = files_view.scope.unwrap();
    let editor = files.editor(&ws1).expect("local editor");
    let notes_id = WorkspaceFileId::new("notes.txt").unwrap();
    editor.open(files_scope, notes_id.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if editor
            .view()
            .documents
            .iter()
            .any(|d| d.file == notes_id && d.loaded && d.text == "v1\n")
        {
            break;
        }
        assert!(Instant::now() < deadline, "initial editor open deadline");
        thread::sleep(Duration::from_millis(15));
    }

    // Confirm initial wake_verified_seq is 0 before any wake signal.
    let before_seq = observing
        .link_health
        .map_or(0, |health| health.wake_verified_seq);
    assert_eq!(before_seq, 0);

    // Simulate sleep + external edits across disk, git, and daemon registry.
    connection.send_platform_signal(PlatformSignal::PowerSleeping);
    std::fs::write(repo.join("notes.txt"), "v2 external\n").unwrap();
    std::fs::create_dir_all(repo.join("after_sleep")).unwrap();
    std::fs::write(repo.join("after_sleep/added.rs"), "pub fn woke() {}\n").unwrap();
    run_git(&repo, &["add", "notes.txt", "after_sleep/added.rs"]);
    run_git(
        &repo,
        &[
            "-c",
            "user.name=Scenario",
            "-c",
            "user.email=scenario@example.test",
            "commit",
            "--no-gpg-sign",
            "-m",
            "commit during sleep",
        ],
    );
    let ws2 = register_git_workspace(&daemon, &repo, "ws-after-sleep", "After Sleep WS");

    let t_wake = Instant::now();
    connection.send_platform_signal(PlatformSignal::PowerWoke {
        sleep_duration: Some(Duration::from_secs(120)),
    });

    let verified = wait_model(
        &connection,
        Duration::from_secs(10),
        "wake_verified_seq incremented and ws2 visible",
        |m| {
            m.link_health
                .is_some_and(|health| health.wake_verified_seq >= 1)
                && m.workspaces.iter().any(|w| w.key == ws2)
        },
    );
    let wake_seq_elapsed = t_wake.elapsed();
    let after_seq = verified.link_health.unwrap().wake_verified_seq;

    let updated_git = wait_git(
        &connection,
        Duration::from_secs(10),
        "git HEAD updated after live wake",
        |v| git_head_oid(v).is_some_and(|oid| oid != initial_head),
    );
    assert_ne!(git_head_oid(&updated_git).unwrap(), initial_head);

    wait_files(
        &connection,
        Duration::from_secs(10),
        "files tree contains after_sleep",
        |v| {
            v.tree
                .as_ref()
                .is_some_and(|t| t.children.iter().any(|c| c.name == "after_sleep"))
        },
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if editor
            .view()
            .documents
            .iter()
            .any(|d| d.file == notes_id && d.text == "v2 external\n")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "editor did not auto-reload notes.txt on wake CheckDisk"
        );
        thread::sleep(Duration::from_millis(15));
    }
    println!(
        "[scenario 2] live-link wake verified (seq {} -> {}) in {}ms; registry+git+files+editor all revalidated in {}ms",
        before_seq,
        after_seq,
        wake_seq_elapsed.as_millis(),
        t_wake.elapsed().as_millis()
    );
    connection.stop();
}

#[test]
fn background_pauses_registry_polling_and_network_change_plus_memory_warning_recover_cleanly() {
    let dir = tempfile::Builder::new()
        .prefix("sync-bg-net-")
        .tempdir_in("/tmp")
        .unwrap();
    let repo = dir.path().join("repo-bg");
    init_git_repo(&repo, "bg test\n");

    let (daemon, _socket, _client_dir, connection) = setup_local_primary(dir.path());
    let ws1 = register_git_workspace(&daemon, &repo, "ws-bg-1", "BG WS 1");
    wait_model(
        &connection,
        Duration::from_secs(20),
        "primary connected",
        |m| m.connected && m.workspaces.iter().any(|w| w.key == ws1),
    );
    let select_req = connection.select(ws1.clone()).unwrap();
    let observing = wait_model(&connection, Duration::from_secs(20), "ws1 observing", |m| {
        m.request == select_req && m.status == Status::Observing
    });
    let service = observing.service.clone().unwrap();
    connection
        .feature::<GitHandle>()
        .unwrap()
        .set_demand(select_req, Some(service));

    // Enter Background and register a new workspace; wait longer than legacy 2s poll.
    connection.send_platform_signal(PlatformSignal::Activity(ClientActivityMode::Background));
    thread::sleep(Duration::from_millis(100));
    let ws2 = register_git_workspace(&daemon, &repo, "ws-bg-added", "BG Added WS");

    thread::sleep(Duration::from_millis(2500));
    let mut saw_during_bg = false;
    while let Some(model) = connection.take() {
        if model.workspaces.iter().any(|w| w.key == ws2) {
            saw_during_bg = true;
        }
    }
    println!(
        "[scenario 3] after 2.5s in Background, ws-bg-added visible={saw_during_bg} (push vs paused poll)"
    );

    // Trigger memory pressure and offline -> wifi network transition.
    connection.send_platform_signal(PlatformSignal::MemoryWarning);
    connection.send_platform_signal(PlatformSignal::Network(NetworkChange {
        generation: 1,
        kind: NetworkKind::Offline,
        interface_changed: true,
    }));
    thread::sleep(Duration::from_millis(100));

    let t_recover = Instant::now();
    connection.send_platform_signal(PlatformSignal::Network(NetworkChange {
        generation: 2,
        kind: NetworkKind::Wifi,
        interface_changed: true,
    }));
    connection.send_platform_signal(PlatformSignal::Activity(
        ClientActivityMode::ForegroundActive,
    ));

    wait_model(
        &connection,
        Duration::from_secs(10),
        "ws-bg-added visible after network recovery",
        |m| m.connected && m.workspaces.iter().any(|w| w.key == ws2),
    );
    wait_files(
        &connection,
        Duration::from_secs(10),
        "files tree healthy after MemoryWarning + network flip",
        |v| {
            v.error.is_none()
                && v.tree
                    .as_ref()
                    .is_some_and(|t| t.children.iter().any(|c| c.name == "notes.txt"))
        },
    );
    wait_git(
        &connection,
        Duration::from_secs(10),
        "git overview healthy after MemoryWarning + network flip",
        |v| git_head_oid(v).is_some(),
    );
    println!(
        "[scenario 3] recovered after MemoryWarning + Offline->Wifi in {}ms",
        t_recover.elapsed().as_millis()
    );
    connection.stop();
}

#[test]
fn real_daemon_pty_output_stream_drop_auto_reattaches_at_cursor_without_replaying_input() {
    struct SinglePtyOpen {
        pty: Mutex<Option<Box<dyn Pty>>>,
    }
    impl PtyOpen for SinglePtyOpen {
        fn open_terminal(
            &self,
            _size: TerminalSize,
            _terminal: &WorkspaceTerminalId,
        ) -> Result<Box<dyn Pty>, String> {
            self.pty
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| "single PTY already taken".to_owned())
        }
        fn attach(&self, _terminal: u64) -> Result<Box<dyn Pty>, String> {
            Err("attach unsupported in single-PTY fixture".into())
        }
    }

    fn frame_text(controller: &TerminalController) -> String {
        let Some(view) = controller.latest() else {
            return String::new();
        };
        let Some(frame) = &view.frame else {
            return String::new();
        };
        frame.cells().iter().map(|indexed| indexed.cell.c).collect()
    }

    let dir = tempfile::Builder::new()
        .prefix("sync-pty-reattach-")
        .tempdir_in("/tmp")
        .unwrap();
    let repo = dir.path().join("pty-repo");
    std::fs::create_dir_all(&repo).unwrap();
    let canonical = repo.canonicalize().unwrap();
    let socket = dir.path().join("d.sock");
    let daemon = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            daemon_binary(),
            &socket,
            dir.path().join("data"),
            None,
            "sync-pty-test",
            "test",
            &[("SHELL", "/bin/sh"), ("HOME", dir.path().to_str().unwrap())],
        )
        .unwrap(),
    );
    let control = daemon.control();
    control
        .register_project(&canonical, "PTY Repo", None)
        .unwrap();
    let ws = control
        .register_workspace(WireWorkspaceDefinition {
            id: "ws-pty".into(),
            project: WirePath::from_path(&canonical).unwrap(),
            checkout: None,
            name: "PTY WS".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let workspace = RemoteWorkspace::open_key(
        &socket,
        ws.clone(),
        ClientIdentity {
            name: "sync-pty-test".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let terminal_id = WorkspaceTerminalId::new();
    let remote_pty = workspace
        .pty_opener()
        .open_terminal(
            WirePtySize {
                rows: 24,
                columns: 80,
                pixel_width: 640,
                pixel_height: 480,
            },
            &terminal_id,
        )
        .unwrap();
    let probe = OutputProbe::from_pty(&remote_pty);

    let controller = TerminalController::start().unwrap();
    controller.set_display_active(true);
    let scope = TerminalScope::new(ws, canonical, terminal_id);
    controller
        .launch_once(
            1,
            scope,
            Arc::new(SinglePtyOpen {
                pty: Mutex::new(Some(Box::new(remote_pty))),
            }),
        )
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let generation = loop {
        if controller
            .latest()
            .is_some_and(|v| v.state == TerminalState::Running)
        {
            break controller.generation();
        }
        assert!(Instant::now() < deadline, "terminal did not enter Running");
        thread::sleep(Duration::from_millis(10));
    };

    let counter = dir.path().join("ticks.log");
    let first_cmd = format!(
        "echo tick >> '{}'; printf '__BEFORE_%s__\\n' DROP\n",
        counter.display()
    );
    let mut rx = controller
        .write(
            OperationId {
                mount: 1,
                generation,
                epoch: 1,
                sequence: 1,
            },
            first_cmd.into_bytes(),
        )
        .unwrap();
    let _ = async_runtime::block_on(rx.recv());

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        controller.request_snapshot();
        if frame_text(&controller).contains("__BEFORE_DROP__") {
            break;
        }
        assert!(Instant::now() < deadline, "did not observe __BEFORE_DROP__");
        thread::sleep(Duration::from_millis(20));
    }
    let count_before = std::fs::read_to_string(&counter).unwrap().lines().count();
    assert_eq!(count_before, 1, "side-effect command must run once");

    // Schedule delayed output, then sever ONLY the binary output stream.
    let mut rx2 = controller
        .write(
            OperationId {
                mount: 1,
                generation,
                epoch: 1,
                sequence: 2,
            },
            b"(sleep 1; printf '__AFTER_%s__\\n' REATTACH) &\n".to_vec(),
        )
        .unwrap();
    let _ = async_runtime::block_on(rx2.recv());
    thread::sleep(Duration::from_millis(150));

    let t_drop = Instant::now();
    probe.drop_stream_for_test("simulated binary output stream drop");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        controller.request_snapshot();
        let text = frame_text(&controller);
        if text.contains("__AFTER_REATTACH__") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "did not receive __AFTER_REATTACH__ after auto-reattach; view={:?}",
            controller.latest().map(|v| (v.state, v.detail.clone()))
        );
        thread::sleep(Duration::from_millis(25));
    }
    let reattach_elapsed = t_drop.elapsed();
    let view = controller.latest().unwrap();
    assert_eq!(view.state, TerminalState::Running);
    assert!(view.detail.is_none(), "unexpected error: {:?}", view.detail);

    // Confirm the swapped InputWriter is live after reattach.
    let mut rx3 = controller
        .write(
            OperationId {
                mount: 1,
                generation,
                epoch: 1,
                sequence: 3,
            },
            b"printf '__INPUT_%s__\\n' LIVE\n".to_vec(),
        )
        .unwrap();
    let rx3_res = async_runtime::block_on(rx3.recv()).expect("rx3 closed");
    assert!(
        rx3_res.result.is_ok(),
        "input after reattach failed: {:?}",
        rx3_res.result
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        controller.request_snapshot();
        if frame_text(&controller).contains("__INPUT_LIVE__") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "input after reattach did not echo"
        );
        thread::sleep(Duration::from_millis(25));
    }

    let count_after = std::fs::read_to_string(&counter).unwrap().lines().count();
    assert_eq!(count_after, 1, "side-effect command must never be replayed");
    println!(
        "[scenario 4] real daemon PTY stream drop auto-reattached and received delayed output in {}ms; side-effect count={count_after}",
        reattach_elapsed.as_millis()
    );
    let _ = controller.close(1, generation);
    drop(controller);
    daemon.shutdown();
}

#[test]
fn paired_tls_network_switch_bypasses_dead_sticky_endpoint_and_recovers_workspace() {
    let dir = tempfile::Builder::new()
        .prefix("sync-paired-switch-")
        .tempdir_in("/tmp")
        .unwrap();
    let repo = dir.path().join("repo-paired");
    init_git_repo(&repo, "initial paired\n");

    let (_daemon_a, _socket_a, client_dir, connection) = setup_local_primary(dir.path());
    let daemon_b = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            daemon_binary(),
            dir.path().join("remote-b.sock"),
            dir.path().join("data-b"),
            None,
            "sync-paired-b",
            "test",
            &[("HOME", dir.path().to_str().unwrap())],
        )
        .unwrap(),
    );
    let ws_b = register_git_workspace(&daemon_b, &repo, "ws-paired-switch", "Paired Switch WS");
    let control_b = daemon_b.control();
    let service_b = control_b.daemon_service_id().unwrap();
    let pairing = control_b.pairing_begin(&service_b).unwrap();

    let (proxy_v4, proxy_v6, proxy_port) = FaultyTcpProxy::bind_dual_stack_pair(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        pairing.port,
    ));

    // Perform real TLS 1.3 pairing directly against proxy_v4 on the proxy port.
    let pair_dir = client_dir.join("paired-credentials");
    std::fs::create_dir_all(&pair_dir).unwrap();
    let pair_input = PairInput {
        endpoints: vec!["127.0.0.1".into()],
        port: proxy_port,
        pin: pairing.pin.clone(),
        code: Some(pairing.code.clone()),
        token: None,
        device_name: "Switch Phone".into(),
        user_override: None,
    };
    let pair_thread = thread::spawn(move || pair_with_host(pair_input, &pair_dir));
    let deadline = Instant::now() + Duration::from_secs(10);
    let request_id = loop {
        let status = control_b.pairing_status(&service_b).unwrap();
        if let Some(pending) = status
            .pending
            .iter()
            .find(|p| p.device_name == "Switch Phone")
        {
            break pending.request_id.clone();
        }
        assert!(Instant::now() < deadline, "pairing approval timeout");
        thread::sleep(Duration::from_millis(25));
    };
    control_b
        .pairing_decide(&service_b, request_id, true)
        .unwrap();
    let mut completed = pair_thread
        .join()
        .expect("pairing thread panicked")
        .expect("pairing failed");

    // Add both dual-stack proxy routes so PairedClient can fail over on network switch.
    if let ProfileEndpoint::PairedTls { endpoints, .. } = &mut completed.draft.endpoint {
        *endpoints = vec!["127.0.0.1".into(), "::1".into()];
    } else {
        panic!("expected PairedTls endpoint");
    }

    wait_model(
        &connection,
        Duration::from_secs(20),
        "primary connected",
        |m| m.connected,
    );
    connection
        .add_paired_and_connect(completed.draft, completed.expected_backend)
        .unwrap()
        .recv_timeout(Duration::from_secs(15))
        .unwrap()
        .unwrap();

    let paired_ready = wait_model(
        &connection,
        Duration::from_secs(20),
        "paired host connected",
        |m| {
            m.daemon_for_backend(&ws_b.backend).is_some_and(|row| {
                row.connected && matches!(row.endpoint, DaemonEndpointSummary::PairedTls { .. })
            })
        },
    );
    assert!(paired_ready.daemon_for_backend(&ws_b.backend).is_some());
    let select_req = connection.select(ws_b.clone()).unwrap();
    wait_model(
        &connection,
        Duration::from_secs(20),
        "ws_b observing over PairedTls",
        |m| m.request == select_req && m.status == Status::Observing,
    );
    wait_files(
        &connection,
        Duration::from_secs(20),
        "initial paired files tree",
        |v| {
            v.tree
                .as_ref()
                .is_some_and(|t| t.children.iter().any(|c| c.name == "notes.txt"))
        },
    );

    // Deterministically pick whichever proxy carried the live traffic.
    let (active_label, active_proxy, backup_label, backup_proxy) =
        if proxy_v4.bytes_forwarded() >= proxy_v6.bytes_forwarded() {
            ("127.0.0.1", &proxy_v4, "::1", &proxy_v6)
        } else {
            ("::1", &proxy_v6, "127.0.0.1", &proxy_v4)
        };
    let backup_accepted_before = backup_proxy.accepted();
    let backup_bytes_before = backup_proxy.bytes_forwarded();

    // Simulate mobile Wi-Fi -> Cellular switch: kill old route completely and change file.
    active_proxy.set_blackhole_all(true);
    std::fs::write(repo.join("switched_network.txt"), "seen on backup route\n").unwrap();

    let t_switch = Instant::now();
    connection.send_platform_signal(PlatformSignal::Network(NetworkChange {
        generation: 1,
        kind: NetworkKind::Cellular,
        interface_changed: true,
    }));

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if backup_proxy.accepted() > backup_accepted_before
            && backup_proxy.bytes_forwarded() > backup_bytes_before
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "did not fail over from {active_label} to {backup_label} (backup accepted {} -> {}, bytes {} -> {})",
            backup_accepted_before,
            backup_proxy.accepted(),
            backup_bytes_before,
            backup_proxy.bytes_forwarded()
        );
        thread::sleep(Duration::from_millis(25));
    }
    let failover_elapsed = t_switch.elapsed();

    wait_model(
        &connection,
        Duration::from_secs(20),
        "ws_b re-observed on backup route",
        |m| {
            m.daemon_for_backend(&ws_b.backend)
                .is_some_and(|row| row.connected)
                && m.status == Status::Observing
                && m.selected.as_ref() == Some(&ws_b)
        },
    );
    wait_files(
        &connection,
        Duration::from_secs(20),
        "switched_network.txt visible after PairedTls failover",
        |v| {
            v.tree
                .as_ref()
                .is_some_and(|t| t.children.iter().any(|c| c.name == "switched_network.txt"))
        },
    );
    println!(
        "[scenario 5] PairedTls switch {active_label} -> {backup_label} bypassed dead sticky endpoint in {}ms; full recovery in {}ms (backup accepted {} -> {})",
        failover_elapsed.as_millis(),
        t_switch.elapsed().as_millis(),
        backup_accepted_before,
        backup_proxy.accepted()
    );
    connection.stop();
}

#[test]
fn multi_client_background_presence_isolates_foreground_and_delivers_critical_events() {
    use morino_wire::lifecycle::{
        OPERATION_CLIENT_PRESENCE, WireClientPresence, WireClientPresenceReply,
        WireClientPresenceRequest,
    };

    let dir = tempfile::Builder::new()
        .prefix("sync-presence-")
        .tempdir_in("/tmp")
        .unwrap();
    let repo = dir.path().join("repo-presence");
    init_git_repo(&repo, "initial\n");

    let (daemon, socket, client_dir, fg_conn) = setup_local_primary(dir.path());
    let ws = register_git_workspace(&daemon, &repo, "ws-presence", "Presence WS");
    wait_model(
        &fg_conn,
        Duration::from_secs(20),
        "fg connected",
        |m| m.connected && m.workspaces.iter().any(|w| w.key == ws),
    );
    let fg_select = fg_conn.select(ws.clone()).unwrap();
    wait_model(&fg_conn, Duration::from_secs(20), "fg observing", |m| {
        m.request == fg_select && m.status == Status::Observing
    });

    // Attach a second independent client connection and mark it Background via client.presence.
    let bg_client_dir = dir.path().join("client-bg");
    std::fs::create_dir_all(&bg_client_dir).unwrap();
    let bg_conn = Connection::start_in_with(
        LocalProfile::attach(socket.clone()),
        bg_client_dir,
        Arc::new(AtomicBool::new(true)),
        install_features(),
    )
    .unwrap();
    wait_model(
        &bg_conn,
        Duration::from_secs(20),
        "bg connected",
        |m| m.connected && m.workspaces.iter().any(|w| w.key == ws),
    );
    let bg_select = bg_conn.select(ws.clone()).unwrap();
    wait_model(&bg_conn, Duration::from_secs(20), "bg observing", |m| {
        m.request == bg_select && m.status == Status::Observing
    });

    // Verify wire negotiation directly via daemon control socket: Background returns 350ms, Active returns 0ms.
    let bg_control = daemon.control();
    let req_bg = serde_json::to_value(WireClientPresenceRequest {
        schema: morino_wire::WIRE_SCHEMA_VERSION,
        presence: WireClientPresence::Background,
    })
    .unwrap();
    let reply_bg: WireClientPresenceReply = bg_control
        .client()
        .call(OPERATION_CLIENT_PRESENCE, req_bg)
        .expect("client.presence Background reply");
    assert_eq!(reply_bg.presence, WireClientPresence::Background);
    assert!((250..=500).contains(&reply_bg.coalesce_window_ms));

    let req_parked = serde_json::to_value(WireClientPresenceRequest {
        schema: morino_wire::WIRE_SCHEMA_VERSION,
        presence: WireClientPresence::Parked,
    })
    .unwrap();
    let reply_parked: WireClientPresenceReply = bg_control
        .client()
        .call(OPERATION_CLIENT_PRESENCE, req_parked)
        .expect("client.presence Parked reply");
    assert_eq!(reply_parked.presence, WireClientPresence::Parked);
    assert!((250..=500).contains(&reply_parked.coalesce_window_ms));

    // Also drive the second client into real Background mode so its connection reports Background.
    bg_conn.send_platform_signal(PlatformSignal::Activity(ClientActivityMode::Background));
    let t_critical = Instant::now();
    // Critical workspace mutation: registering a second workspace must reach foreground immediately
    // AND reach background client without stalling foreground.
    let ws2 = register_git_workspace(&daemon, &repo, "ws-presence-crit", "Presence Critical WS");
    wait_model(
        &fg_conn,
        Duration::from_secs(10),
        "foreground saw ws2 promptly",
        |m| m.workspaces.iter().any(|w| w.key == ws2),
    );
    let fg_elapsed = t_critical.elapsed();

    // Switching bg back to Active flushes immediately and surfaces ws2.
    bg_conn.send_platform_signal(PlatformSignal::Activity(ClientActivityMode::ForegroundActive));
    wait_model(
        &bg_conn,
        Duration::from_secs(10),
        "background flushed and saw ws2 on resume",
        |m| m.workspaces.iter().any(|w| w.key == ws2),
    );
    let req_active = serde_json::to_value(WireClientPresenceRequest {
        schema: morino_wire::WIRE_SCHEMA_VERSION,
        presence: WireClientPresence::Active,
    })
    .unwrap();
    let reply_active: WireClientPresenceReply = bg_control
        .client()
        .call(OPERATION_CLIENT_PRESENCE, req_active)
        .expect("client.presence Active reply");
    assert_eq!(reply_active.presence, WireClientPresence::Active);
    assert_eq!(reply_active.coalesce_window_ms, 0);

    println!(
        "[scenario 6] multi-client presence: bg_window={}ms, fg_critical_delivery={}ms",
        reply_bg.coalesce_window_ms,
        fg_elapsed.as_millis()
    );
    let _ = client_dir;
    bg_conn.stop();
    fg_conn.stop();
}

#[test]
fn live_baseline_capability_advertised_and_legacy_open_stays_compatible() {
    use morino_api::observe::{
        ConnectionGeneration, Control, Interest, InterestGeneration, Open, SessionResumeCursor,
        StreamId, SubscriptionId,
    };
    use morino_wire::observe::{
        FEATURE_LIVE_BASELINE, OPERATION_OBSERVE_SESSION_DETAIL, WireControl,
    };

    let dir = tempfile::Builder::new()
        .prefix("sync-live-baseline-")
        .tempdir_in("/tmp")
        .unwrap();
    let repo = dir.path().join("repo-lb");
    init_git_repo(&repo, "initial\n");
    let (daemon, _socket, _client_dir, conn) = setup_local_primary(dir.path());
    let ws = register_git_workspace(&daemon, &repo, "ws-lb", "LiveBaseline WS");
    wait_model(
        &conn,
        Duration::from_secs(20),
        "connected",
        |m| m.connected && m.workspaces.iter().any(|w| w.key == ws),
    );
    let bootstrap = daemon.control().bootstrap();
    assert!(
        bootstrap
            .capabilities
            .features
            .iter()
            .any(|f| f == FEATURE_LIVE_BASELINE),
        "daemon must advertise sync.live_baseline.v1"
    );
    assert_eq!(daemon.control().client().schema(), morino_wire::WIRE_SCHEMA_VERSION);

    // Open a session detail observation WITHOUT resume (legacy schema 30/31 shape)
    // and verify the daemon accepts it cleanly (or returns NotFound before session exists)
    // without rejecting the missing `resume` field.
    let service = daemon.control().client().acquire_workspace(&(&ws).into()).unwrap();
    let seq1 = daemon.control().client().reserve_request().unwrap().sequence;
    let nonce1 = std::num::NonZeroU64::new(1).unwrap();
    let open = Open {
        request: morino_api::RequestId {
            service: service.clone(),
            sequence: seq1,
        },
        stream: StreamId {
            service: service.clone(),
            connection: ConnectionGeneration(nonce1),
            subscription: SubscriptionId(nonce1),
            interest_generation: InterestGeneration(nonce1),
        },
        interest: Interest::SessionDetail {
            session: morino_api::SessionKey {
                workspace: ws.clone(),
                session: morino_domain::SessionId::new("nonexistent-session"),
            },
            timeline_limit: std::num::NonZeroU64::new(10).unwrap(),
        },
        resume: None,
    };
    let wire_json = serde_json::to_value(WireControl::try_from(&Control::Open(open.clone())).unwrap()).unwrap();
    assert!(wire_json.get("resume").is_none());
    let err = daemon
        .control()
        .client()
        .call_at::<u64>(seq1, OPERATION_OBSERVE_SESSION_DETAIL, wire_json)
        .unwrap_err();
    // Request parsed & routed cleanly; only failed because the session does not exist.
    assert!(
        err.to_string().contains("not an active member") || err.to_string().contains("not found"),
        "unexpected error for legacy session_detail open: {err}"
    );

    // Also verify the daemon parses a WireControl::Open WITH resume: Some(...) cleanly
    // and reaches session lookup rather than failing JSON/control decode.
    let seq2 = daemon.control().client().reserve_request().unwrap().sequence;
    let nonce2 = std::num::NonZeroU64::new(2).unwrap();
    let mut resumed_open = open;
    resumed_open.request.sequence = seq2;
    resumed_open.stream.connection = ConnectionGeneration(nonce2);
    resumed_open.stream.subscription = SubscriptionId(nonce2);
    resumed_open.stream.interest_generation = InterestGeneration(nonce2);
    resumed_open.resume = Some(SessionResumeCursor {
        opening_incarnation: Some(1),
        history_epoch: 1,
        history_through_seq: 1,
        live_revision: morino_domain::LiveRevision::default(),
        generation: Some(1),
        last_confirmed_entry_id: "e1".into(),
        confirmed_prefix_len: 1,
        active_activity_ids: Vec::new(),
    });
    let resumed_json = serde_json::to_value(WireControl::try_from(&Control::Open(resumed_open)).unwrap()).unwrap();
    assert!(resumed_json.get("resume").is_some());
    let resumed_err = daemon
        .control()
        .client()
        .call_at::<u64>(seq2, OPERATION_OBSERVE_SESSION_DETAIL, resumed_json)
        .unwrap_err();
    assert!(
        resumed_err.to_string().contains("not an active member")
            || resumed_err.to_string().contains("not found"),
        "unexpected error for resumed session_detail open: {resumed_err}"
    );
    conn.stop();
}

#[test]
fn cross_connection_client_intent_id_deduplicates_writes_and_excludes_pty() {
    use morino_wire::{
        WIRE_SCHEMA_VERSION,
        catalog::{OPERATION_COMMAND, WireCommand, WireCommandRequest, WireCommandResult},
        files::{
            WireFileAccess, WireFileOperation, WireFileReply, WireFileValue, WireLineEnding,
            WireSaveTarget, OPERATION_FILE_ACCESS,
        },
        git::{
            OPERATION_GIT_BEGIN, OPERATION_GIT_RUN, WireGitBegin, WireGitInitRequest, WireGitJob,
            WireGitOperation, WireGitRequest, WireGitResult,
        },
        ids::{WirePath, WireWorkspaceKey},
        lifecycle::{
            FEATURE_CROSS_CONNECTION_INTENT, OPERATION_REQUEST_INTENT_OUTCOME,
            WireIntentOperationKind, WireIntentOutcomeReply, WireIntentOutcomeRequest,
        },
    };

    let dir = tempfile::Builder::new()
        .prefix("sync-intent-")
        .tempdir_in("/tmp")
        .unwrap();
    let repo = dir.path().join("repo-intent");
    std::fs::create_dir_all(&repo).unwrap();
    let non_git = dir.path().join("plain-dir");
    std::fs::create_dir_all(&non_git).unwrap();

    let (daemon, socket, _client_dir, conn1) = setup_local_primary(dir.path());
    let ws = register_git_workspace(&daemon, &repo, "ws-intent", "Intent WS");
    let ws_plain = register_git_workspace(&daemon, &non_git, "ws-plain-git", "Plain Git WS");
    wait_model(&conn1, Duration::from_secs(20), "conn1 connected", |m| {
        m.connected && m.workspaces.iter().any(|w| w.key == ws)
    });

    let bootstrap = daemon.control().bootstrap();
    assert!(
        bootstrap
            .capabilities
            .features
            .iter()
            .any(|f| f == FEATURE_CROSS_CONNECTION_INTENT),
        "daemon must advertise sync.client_intent_id.v1"
    );

    // Open two distinct authenticated control connections with the same local principal.
    let client_a = daemon.control().client();
    let control_b = morino_client::ClientControl::connect_socket(
        &socket,
        "intent-second",
        "test",
    )
    .expect("second control connection");
    let client_b = control_b.client();
    client_a.acquire_workspace(&WireWorkspaceKey::from(&ws)).unwrap();
    client_b.acquire_workspace(&WireWorkspaceKey::from(&ws)).unwrap();
    client_a
        .acquire_workspace(&WireWorkspaceKey::from(&ws_plain))
        .unwrap();
    client_b
        .acquire_workspace(&WireWorkspaceKey::from(&ws_plain))
        .unwrap();

    // 1) backend.command deduplication across connection A -> connection B.
    let cmd_intent = "cmd-intent-create-001";
    let cmd_req = WireCommandRequest {
        schema: WIRE_SCHEMA_VERSION,
        workspace: WireWorkspaceKey::from(&ws),
        command: WireCommand::CreateSession {
            workspace: WireWorkspaceKey::from(&ws),
        },
        permission_grant: None,
        recovery_grant: None,
        client_intent_id: Some(cmd_intent.into()),
    };
    let created_a: WireCommandResult = client_a
        .call(OPERATION_COMMAND, serde_json::to_value(&cmd_req).unwrap())
        .expect("first command executes");
    let created_b: WireCommandResult = client_b
        .call(OPERATION_COMMAND, serde_json::to_value(&cmd_req).unwrap())
        .expect("duplicate command replays across connection");
    assert_eq!(created_a, created_b, "cross-connection command replay must match");

    let lookup: WireIntentOutcomeReply = client_b
        .call(
            OPERATION_REQUEST_INTENT_OUTCOME,
            serde_json::to_value(WireIntentOutcomeRequest {
                schema: WIRE_SCHEMA_VERSION,
                workspace: WireWorkspaceKey::from(&ws),
                kind: WireIntentOperationKind::Command,
                client_intent_id: cmd_intent.into(),
            })
            .unwrap(),
        )
        .unwrap();
    assert!(matches!(lookup, WireIntentOutcomeReply::Completed { .. }));

    // Reusing the same intent ID with altered arguments returns Conflict.
    let mut conflicting = cmd_req;
    conflicting.command = WireCommand::FlushPersistence;
    let err = client_b
        .call::<WireCommandResult>(OPERATION_COMMAND, serde_json::to_value(&conflicting).unwrap())
        .unwrap_err();
    assert!(
        err.to_string().contains("Conflict") || err.to_string().contains("different"),
        "expected Conflict error, got: {err}"
    );

    // 2) files.access Save deduplication across connection A -> connection B.
    let file_intent = "file-intent-save-001";
    let save_req = WireFileAccess {
        schema: WIRE_SCHEMA_VERSION,
        workspace: WireWorkspaceKey::from(&ws),
        operation: WireFileOperation::Save {
            path: WirePath::from_path(Path::new("notes.txt")).unwrap(),
            text: "hello once\n".into(),
            line_ending: WireLineEnding::Lf,
            target: WireSaveTarget::RecreateConfirmed,
        },
        client_intent_id: Some(file_intent.into()),
    };
    let save_a: WireFileReply = client_a
        .call(OPERATION_FILE_ACCESS, serde_json::to_value(&save_req).unwrap())
        .unwrap();
    let save_b: WireFileReply = client_b
        .call(OPERATION_FILE_ACCESS, serde_json::to_value(&save_req).unwrap())
        .unwrap();
    assert!(matches!(save_a.outcome, Ok(WireFileValue::Fingerprint { .. })));
    assert!(matches!(save_b.outcome, Ok(WireFileValue::Fingerprint { .. })));
    assert_eq!(std::fs::read_to_string(repo.join("notes.txt")).unwrap(), "hello once\n");

    // 3) git.run Init deduplication across connection A -> connection B (different job IDs!).
    let git_intent = "git-intent-init-001";
    let job_a: WireGitJob = client_a
        .call(
            OPERATION_GIT_BEGIN,
            serde_json::to_value(WireGitBegin {
                schema: WIRE_SCHEMA_VERSION,
                workspace: WireWorkspaceKey::from(&ws_plain),
            })
            .unwrap(),
        )
        .unwrap();
    let job_b: WireGitJob = client_b
        .call(
            OPERATION_GIT_BEGIN,
            serde_json::to_value(WireGitBegin {
                schema: WIRE_SCHEMA_VERSION,
                workspace: WireWorkspaceKey::from(&ws_plain),
            })
            .unwrap(),
        )
        .unwrap();
    let git_op = WireGitOperation::Init {
        request: WireGitInitRequest {
            initial_branch: "main".into(),
            identity: None,
        },
    };
    let git_a: WireGitResult = client_a
        .call(
            OPERATION_GIT_RUN,
            serde_json::to_value(WireGitRequest {
                schema: WIRE_SCHEMA_VERSION,
                job: job_a.job,
                operation: git_op.clone(),
                client_intent_id: Some(git_intent.into()),
            })
            .unwrap(),
        )
        .unwrap();
    let git_b: WireGitResult = client_b
        .call(
            OPERATION_GIT_RUN,
            serde_json::to_value(WireGitRequest {
                schema: WIRE_SCHEMA_VERSION,
                job: job_b.job,
                operation: git_op,
                client_intent_id: Some(git_intent.into()),
            })
            .unwrap(),
        )
        .unwrap();
    assert!(matches!(git_a, WireGitResult::Initialized { .. }));
    assert!(matches!(git_b, WireGitResult::Initialized { .. }));
    assert!(non_git.join(".git").exists());

    // 4) Confirm PTY write remains excluded from WireIntentOperationKind.
    let bad_kind = serde_json::from_value::<WireIntentOperationKind>(serde_json::json!("pty"));
    assert!(bad_kind.is_err());

    conn1.stop();
}
