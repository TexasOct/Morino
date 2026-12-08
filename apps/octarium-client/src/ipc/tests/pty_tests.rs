//! Real Unix listener, grant redemption, binary stream and consumer credit.
use std::sync::Arc;

use octarium_api::ErrorCode;
use octarium_protocol::OUTPUT_WINDOW_BYTES;
use octarium_ui_terminal::daemon::test_support::OutputEvent;
use octarium_ui_terminal::{
    daemon::test_support::{self, OutputProbe},
    pty::Pty,
};
use octarium_wire::pty::{WirePtyOutputAttach, WirePtyStatus};

use octarium_ui_terminal::daemon::{PtyOpener, RemotePty};
use octarium_wire::pty::WirePtySize as PtySize;

use crate::RemoteClient;

#[path = "pty_tests/closed.rs"]
mod closed;
use std::{
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use octarium_domain::workspace::WorkspaceTerminalId;
use octarium_protocol::ClientIdentity;
use octarium_wire::{catalog::WireWorkspaceDefinition, ids::WirePath};

use crate::{LocalDaemon, RemoteWorkspace};

struct DaemonGuard(Option<LocalDaemon>);
impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if let Some(daemon) = self.0.take() {
            daemon.shutdown();
        }
    }
}
struct Fixture {
    workspace: RemoteWorkspace,
    _daemon: DaemonGuard,
    _directory: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        Self::with_pi(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 0.84.4; exit; fi\nprintf 'run\\n' >> \"$0.runs\"\nprintf '__FAKE_READY__\\n'\nn=0\nwhile IFS= read -r line; do n=$((n+1)); printf '__REPLY_%s__\\n' \"$n\"; done\n",
        )
    }
    fn with_pi(script: &str) -> Self {
        Self::with_pi_mode(script, false)
    }

    fn with_pi_mode(script: &str, osc_resume: bool) -> Self {
        let directory = tempfile::Builder::new()
            .prefix("tty-stream-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = directory.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let socket = directory.path().join("d.sock");
        // Explicit override: these tests must never discover an installed agent.
        let fake_pi = directory.path().join("fake-pi");
        std::fs::write(&fake_pi, script).unwrap();
        std::fs::set_permissions(&fake_pi, std::fs::Permissions::from_mode(0o700)).unwrap();
        let daemon = Self::start_daemon(directory.path(), osc_resume);
        let daemon = DaemonGuard(Some(daemon));
        let control = daemon.0.as_ref().unwrap().control();
        control.register_project(&root, "Output", None).unwrap();
        let definition = control
            .register_workspace(WireWorkspaceDefinition {
                id: "output-test".into(),
                project: WirePath::from_path(&root).unwrap(),
                checkout: None,
                name: "Output".into(),
                sessions: vec![],
            })
            .unwrap();
        let workspace = RemoteWorkspace::open_key(
            &socket,
            definition.workspace.to_api().unwrap(),
            ClientIdentity {
                name: "output-tests".into(),
                version: "test".into(),
            },
        )
        .unwrap();
        Self {
            workspace,
            _daemon: daemon,
            _directory: directory,
        }
    }
    fn start_daemon(dir: &std::path::Path, osc_resume: bool) -> LocalDaemon {
        let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
            .expect("run through scripts/test_client_daemon.py -- <test command>");
        LocalDaemon::start_with_environment(
            PathBuf::from(program),
            dir.join("d.sock"),
            dir.join("data"),
            None,
            "output-tests",
            "test",
            &[
                ("SHELL", "/bin/sh"),
                ("HOME", dir.to_str().unwrap()),
                ("OCTARIUM_PI_BIN", dir.join("fake-pi").to_str().unwrap()),
                ("OCTARIUM_KILO_BIN", dir.join("fake-kilo").to_str().unwrap()),
                (
                    "OCTARIUM_OSC7577_WORKSPACES",
                    if osc_resume { "output-test" } else { "" },
                ),
            ],
        )
        .unwrap()
    }
    fn terminal(&self) -> RemotePty {
        self.workspace
            .pty_opener()
            .open_terminal(
                PtySize {
                    rows: 24,
                    columns: 80,
                    pixel_width: 640,
                    pixel_height: 480,
                },
                &WorkspaceTerminalId::new(),
            )
            .unwrap()
    }
}
fn wait(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !predicate() {
        assert!(Instant::now() < deadline, "binary output deadline");
        thread::sleep(Duration::from_millis(2));
    }
}

fn pull_until(remote: &RemotePty, marker: &[u8]) {
    let mut bytes = Vec::new();
    wait(|| {
        if let Some(event) = remote.try_pull().unwrap() {
            bytes.extend_from_slice(&event.bytes);
            remote.parsed(event.next).unwrap();
        }
        bytes.windows(marker.len()).any(|part| part == marker)
    });
}

#[test]
fn osc_7501_status_survives_a_second_attachment_without_replay() {
    let fixture = Fixture::new();
    let terminal = fixture.terminal();
    terminal
        .write(b"printf '\\033]7501;state=working:app=fixture:progress=42\\007'; printf '__%s__' STATUS_READY\n")
        .unwrap();
    pull_until(&terminal, b"__STATUS_READY__");

    let attached = fixture
        .workspace
        .pty_opener()
        .attach(terminal.id())
        .unwrap();
    wait(|| {
        let Some(output) = attached.try_pull().unwrap() else {
            return false;
        };
        attached.parsed(output.next).unwrap();
        output.program_status.is_some_and(|report| {
            report.state == octarium_wire::pty::WireProgramState::Working
                && report.app.as_deref() == Some("fixture")
                && report.progress == Some(42)
        })
    });

    terminal
        .write(b"printf '\\033]7501;state=clear\\007'\n")
        .unwrap();
    wait(|| {
        let Some(output) = attached.try_pull().unwrap() else {
            return false;
        };
        attached.parsed(output.next).unwrap();
        output.program_status.is_none()
    });
    terminal.close().unwrap();
}

#[test]
fn fresh_profile_runs_once_and_returns_to_the_same_terminal() {
    let fixture = Fixture::with_pi(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 1.8.0; exit; fi\nprintf '__%s__' PROFILE_RAN\n",
    );
    let opener = fixture.workspace.pty_opener();
    let terminal = opener
        .open_agent(
            PtySize {
                rows: 24,
                columns: 80,
                pixel_width: 640,
                pixel_height: 480,
            },
            &WorkspaceTerminalId::new(),
            octarium_domain::workspace::TerminalAgentKind::Pi,
            None,
        )
        .unwrap();
    pull_until(&terminal, b"__PROFILE_RAN__");
    terminal
        .write(b"printf '__%s__' SHELL_STILL_AVAILABLE\n")
        .unwrap();
    pull_until(&terminal, b"__SHELL_STILL_AVAILABLE__");
    terminal.close().unwrap();
}

#[test]
fn ordinary_terminal_clears_an_agent_report_when_its_foreground_job_returns() {
    let fixture = Fixture::new();
    let terminal = fixture.terminal();
    terminal
        .write(b"/bin/sh -c 'printf \"\\033]7501;state=done:app=pi\\007\"; read line'; printf '__%s__' SHELL_RETURNED\n")
        .unwrap();
    wait(|| {
        let Some(output) = terminal.try_pull().unwrap() else {
            return false;
        };
        terminal.parsed(output.next).unwrap();
        output.program_status.is_some_and(|report| {
            report.app.as_deref() == Some("pi")
                && report.state == octarium_wire::pty::WireProgramState::Done
        })
    });
    terminal.write(b"return\n").unwrap();
    pull_until(&terminal, b"__SHELL_RETURNED__");
    wait(|| terminal.read(0).unwrap().program_status.is_none());
    terminal.close().unwrap();
}

#[test]
fn secure_listener_carries_binary_pty_io_without_owning_the_process() {
    let fixture = Fixture::new();
    let unix = fixture._daemon.0.as_ref().unwrap().control();
    let service = unix.daemon_service_id().unwrap();
    assert!(unix.local_tls_settings(&service, Some(true)).unwrap());
    let tls = crate::ClientControl::connect_local_tls(
        fixture._directory.path().join("d.sock"),
        "encrypted-pty-test",
        "test",
    )
    .unwrap();
    let workspace = tls
        .open_workspace_key(fixture.workspace.key().clone())
        .unwrap();
    let pty = workspace
        .pty_opener()
        .open_terminal(
            PtySize {
                rows: 24,
                columns: 80,
                pixel_width: 640,
                pixel_height: 480,
            },
            &WorkspaceTerminalId::new(),
        )
        .unwrap();
    pty.write(b"OCTARIUM_TLS_TEST=ALIVE; printf '__TLS_%s__' READY\n")
        .unwrap();
    pull_until(&pty, b"__TLS_READY__");

    assert!(!unix.local_tls_settings(&service, Some(false)).unwrap());
    wait(|| pty.try_pull().is_err());
    let continued = fixture.workspace.pty_opener().attach(pty.id()).unwrap();
    continued
        .write(b"printf '__STILL_%s__' \"$OCTARIUM_TLS_TEST\"\n")
        .unwrap();
    pull_until(&continued, b"__STILL_ALIVE__");
    continued.close().unwrap();
}

#[test]
fn unix_new_client_restores_logical_shell_without_replacing_process() {
    let fixture = Fixture::new();
    let logical = WorkspaceTerminalId::new();
    let remote = fixture
        .workspace
        .pty_opener()
        .open_terminal(
            PtySize {
                rows: 24,
                columns: 80,
                pixel_width: 640,
                pixel_height: 480,
            },
            &logical,
        )
        .unwrap();
    let id = remote.id();
    remote.write(b"stty -echo; OCTARIUM_RESTART_PROOF=preserved_shell_state; printf '__OLD_%s__' READY\n").unwrap();
    pull_until(&remote, b"__OLD_READY__");
    let key = fixture.workspace.key().clone();
    fixture
        .workspace
        .client()
        .disconnect("restart fixture: old UI exited");
    drop(remote);
    let next = RemoteWorkspace::open_key(
        fixture._directory.path().join("d.sock"),
        key,
        ClientIdentity {
            name: "new-ui".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let restored = next
        .pty_opener()
        .open_terminal(
            PtySize {
                rows: 30,
                columns: 100,
                pixel_width: 800,
                pixel_height: 600,
            },
            &logical,
        )
        .unwrap();
    assert_eq!(
        restored.id(),
        id,
        "logical restore must retain the daemon PTY"
    );
    restored
        .write(b"printf '%s' \"$OCTARIUM_RESTART_PROOF\"\n")
        .unwrap();
    pull_until(&restored, b"preserved_shell_state");
    restored.close().unwrap();
}

#[test]
fn unix_managed_agent_resumes_exact_session_after_daemon_and_client_restart() {
    assert_pi_resume_after_restart(false);
}

#[test]
fn osc_7577_restores_authenticated_pi_selection_after_restart() {
    assert_pi_resume_after_restart(true);
}

fn assert_pi_resume_after_restart(osc_resume: bool) {
    use octarium_domain::workspace::TerminalAgentKind;
    use octarium_domain::workspace::TerminalAgentRestore;
    let Fixture {
        workspace,
        mut _daemon,
        _directory,
    } = Fixture::with_pi_mode(
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo 0.84.4; exit; fi
exec python3 -c '
import base64, hashlib, json, os, pathlib, socket, sys, time
path = pathlib.Path(os.environ["HOME"]) / "native-session.jsonl"
args = sys.argv[1:]
restoring = "--session" in args
if restoring:
    assert args[args.index("--session") + 1] == str(path)
    assert os.environ["OCTARIUM_RESUME_SESSION_ID"] == "native-id"
    assert json.loads(path.read_text())["id"] == "native-id"
else:
    path.write_text(json.dumps({"type": "session", "id": "native-id"}) + "\n")
with open(path.with_suffix(".runs"), "a") as runs:
    print("restore" if restoring else "fresh", file=runs)
with socket.socket(socket.AF_UNIX) as channel:
    channel.connect(os.environ["OCTARIUM_PI_OBSERVER_SOCKET"])
    channel.sendall(json.dumps({"token": os.environ["OCTARIUM_PI_OBSERVER_TOKEN"],
        "event": "observer.state", "stream": "test-pi", "seq": 1,
        "session": "native-id", "transcript": str(path),
        "state": {"working": False, "input": [], "permission": []}}).encode())
if not restoring and os.environ.get("OCTARIUM_OSC7577_WORKSPACES"):
    assert os.environ.get("OSC7577_TOKEN"), "7577 token missing from opted-in Pi"
if (token := os.environ.get("OSC7577_TOKEN")) and not restoring:
    argv = ",".join(base64.b64encode(arg.encode()).decode() for arg in ("pi", "--session", "native-id"))
    body = f"pid={os.getpid()}:time={int(time.time())}:argv={argv}"
    mac = hashlib.sha256((body + ":" + token).encode()).hexdigest()
    sys.stdout.write(f"\033]7577;{body}:mac={mac}\033\\")
path.with_suffix(".pid").write_text(str(os.getpid()))
print("__READY__", flush=True)
for line in sys.stdin:
    print("__REPLY__", flush=True)
' "$@"
"#,
        osc_resume,
    );
    let logical = WorkspaceTerminalId::new();
    let kind = TerminalAgentKind::Pi;
    let size = PtySize {
        rows: 24,
        columns: 80,
        pixel_width: 640,
        pixel_height: 480,
    };
    let key = workspace.key().clone();
    if osc_resume {
        assert_eq!(key.workspace.as_str(), "output-test");
    }
    let remote = workspace
        .pty_opener()
        .open_agent(size, &logical, kind, None)
        .unwrap();
    wait(|| {
        let output = remote.read(0).unwrap();
        match output.status {
            octarium_wire::pty::WirePtyStatus::Exited { code } if code != 0 => {
                panic!(
                    "fixture exited with {code}: {}",
                    String::from_utf8_lossy(&output.bytes)
                );
            }
            octarium_wire::pty::WirePtyStatus::Failed { detail } => {
                panic!("fixture failed: {detail}")
            }
            _ => output.bytes.windows(9).any(|bytes| bytes == b"__READY__"),
        }
    });
    pull_until(&remote, b"__READY__");
    let retained = remote.read(0).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let locator = loop {
        let value = remote.read(0).unwrap();
        if let Some(locator) = value
            .agent
            .as_ref()
            .and_then(|agent| agent.resume_locator.clone())
        {
            break Some(locator);
        }
        assert!(
            Instant::now() < deadline,
            "Pi observer did not publish a locator. Agent: {:?}, PTY: {}",
            value
                .agent
                .as_ref()
                .map(|agent| (&agent.kind, &agent.lifecycle, &agent.coverage)),
            String::from_utf8_lossy(&value.bytes)
        );
        thread::sleep(Duration::from_millis(20));
    };
    let resume_store = _directory.path().join("data/daemon-pty-resume-v1");
    let saved = TerminalAgentRestore::new(kind).with_locator(if osc_resume {
        wait(|| std::fs::read_dir(&resume_store).is_ok_and(|mut files| files.next().is_some()));
        assert!(
            !retained
                .bytes
                .windows(7)
                .any(|bytes| bytes == b"\x1b]7577;")
        );
        // The daemon must recover independently of the client-side locator.
        None
    } else {
        locator
    });
    drop(remote);
    drop(workspace);
    _daemon.0.take().unwrap().shutdown();
    if osc_resume {
        assert!(
            std::fs::read_dir(&resume_store).unwrap().next().is_some(),
            "resume record lost on shutdown"
        );
    }
    _daemon.0 = Some(Fixture::start_daemon(_directory.path(), osc_resume));
    let workspace = RemoteWorkspace::open_key(
        _directory.path().join("d.sock"),
        key,
        ClientIdentity {
            name: "restarted-output-tests".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let restored = workspace
        .pty_opener()
        .open_agent(size, &logical, kind, Some(&saved))
        .unwrap();
    wait(|| match restored.read(0).unwrap().status {
        octarium_wire::pty::WirePtyStatus::Failed { detail } => {
            panic!("restoration failed: {detail}")
        }
        octarium_wire::pty::WirePtyStatus::Starting => false,
        _ => true,
    });
    pull_until(&restored, b"__READY__");
    restored.write(b"one new input\n").unwrap();
    pull_until(&restored, b"__REPLY__");
    let pid = std::fs::read_to_string(_directory.path().join("native-session.pid")).unwrap();
    restored.close().unwrap();
    assert!(
        !std::process::Command::new("/bin/kill")
            .args(["-0", &pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success(),
        "close acknowledged before the restored process was reaped"
    );
    assert_eq!(
        std::fs::read_to_string(_directory.path().join("native-session.runs")).unwrap(),
        "fresh\nrestore\n"
    );
    assert!(_directory.path().join("native-session.jsonl").is_file());
}

#[test]
fn unix_managed_restore_without_locator_only_attaches_and_never_spawns_on_miss() {
    use octarium_domain::workspace::TerminalAgentKind;
    use octarium_domain::workspace::TerminalAgentRestore;
    let fixture = Fixture::new();
    let logical = WorkspaceTerminalId::new();
    let kind = TerminalAgentKind::Pi;
    let saved = TerminalAgentRestore::new(kind);
    let size = PtySize {
        rows: 24,
        columns: 80,
        pixel_width: 640,
        pixel_height: 480,
    };
    let opener = fixture.workspace.pty_opener();
    assert_eq!(
        opener
            .open_agent(size, &logical, kind, Some(&saved))
            .err()
            .unwrap()
            .code,
        octarium_api::ErrorCode::NotFound
    );
    let runs = fixture._directory.path().join("fake-pi.runs");
    assert!(
        !runs.exists(),
        "a missing saved locator grants no launch authority"
    );
    let remote = opener.open_agent(size, &logical, kind, None).unwrap();
    pull_until(&remote, b"__FAKE_READY__");
    remote.write(b"first\n").unwrap();
    pull_until(&remote, b"__REPLY_1__");
    let id = remote.id();
    let key = fixture.workspace.key().clone();
    fixture
        .workspace
        .client()
        .disconnect("restart fixture: managed UI exited");
    drop(remote);
    let next = RemoteWorkspace::open_key(
        fixture._directory.path().join("d.sock"),
        key,
        ClientIdentity {
            name: "new-managed-ui".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let restored = next
        .pty_opener()
        .open_agent(size, &logical, kind, Some(&saved))
        .unwrap();
    assert_eq!(restored.id(), id);
    restored.write(b"second\n").unwrap();
    pull_until(&restored, b"__REPLY_2__");
    assert_eq!(
        std::fs::read_to_string(runs).unwrap(),
        "run\n",
        "reattach must not rerun native preparation or spawn"
    );
    restored.close().unwrap();
    assert_eq!(
        next.pty_opener()
            .open_agent(size, &WorkspaceTerminalId::new(), kind, Some(&saved))
            .err()
            .unwrap()
            .code,
        octarium_api::ErrorCode::NotFound
    );
}

#[cfg(target_os = "macos")]
#[test]
fn unix_idle_observers_of_one_terminal_do_not_add_daemon_threads() {
    use octarium_transport::UnixOutputConnector;

    let fixture = Fixture::new();
    let remote = fixture.terminal();
    let socket = fixture._directory.path().join("d.sock");
    let connector = UnixOutputConnector::new(
        socket.clone(),
        octarium_bootstrap::read_token(&socket).unwrap(),
    );
    let pid = fixture
        ._daemon
        .0
        .as_ref()
        .unwrap()
        .pid()
        .unwrap()
        .to_string();
    let thread_count = || {
        let output = std::process::Command::new("/bin/ps")
            .args(["-M", "-p", &pid])
            .output()
            .unwrap();
        assert!(output.status.success());
        let count = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .skip(1)
            .count();
        assert!(count > 0);
        count
    };
    let baseline = thread_count();
    // Use the existing origin and same physical PTY. Hold Ready lanes open
    // without reading any further, so the count measures only extra observers.
    let mut lanes = Vec::new();
    for _ in 0..16 {
        let attached = test_support::attach(
            &fixture.workspace.client().pty_lane(),
            &connector,
            WirePtyOutputAttach {
                target: test_support::target(&remote),
                service: (&fixture.workspace.backend().identity()).into(),
                cursor: remote.mapped_cursor(),
                attach_seq: 0,
            },
        )
        .unwrap();
        assert!(matches!(attached.ready, OutputEvent::Ready { .. }));
        lanes.push(attached.lane);
    }
    let loaded = thread_count();
    eprintln!("daemon threads with 1 -> 17 PTY lanes: {baseline} -> {loaded}");
    assert!(
        loaded <= baseline + 3,
        "adding only PTY observers must not scale thread count"
    );
    drop(lanes);
    remote.write(b"printf '__%s_RUNNING__' STILL\n").unwrap();
    pull_until(&remote, b"__STILL_RUNNING__");
    remote.close().unwrap();
}

#[test]
fn unix_credit_blocks_at_parsed_window_and_preserves_exit_tail() {
    let fixture = Fixture::new();
    let remote = fixture.terminal();
    remote.write(b"stty -echo; dd if=/dev/zero bs=1024 count=600 2>/dev/null; printf '__OUTPUT_END__'; exit 0\n").unwrap();
    let output = OutputProbe::from_pty(&remote);
    wait(|| output.outstanding() == OUTPUT_WINDOW_BYTES as usize);
    thread::sleep(Duration::from_millis(30));
    assert_eq!(output.outstanding(), OUTPUT_WINDOW_BYTES as usize);
    let mut zeros = 0;
    let mut tail = Vec::new();
    let mut ended = false;
    wait(|| {
        if let Some(event) = remote.try_pull().unwrap() {
            assert!(!event.gap, "600 KiB is within retained history");
            zeros += event.bytes.iter().filter(|&&byte| byte == 0).count();
            tail.extend_from_slice(&event.bytes);
            remote.parsed(event.next).unwrap();
            ended = matches!(event.status, WirePtyStatus::Exited { code: 0 });
        }
        ended
    });
    assert_eq!(zeros, 600 * 1024);
    assert!(
        tail.windows(b"__OUTPUT_END__".len())
            .any(|bytes| bytes == b"__OUTPUT_END__")
    );
    assert_eq!(output.outstanding(), 0);
    remote.close().unwrap();
}

#[test]
fn unix_input_completion_is_independent_of_exhausted_output_credit() {
    let fixture = Fixture::new();
    let remote = fixture.terminal();
    remote
        .write(
            b"stty -echo; dd if=/dev/zero bs=1024 count=600 2>/dev/null; printf '__SATURATED__'\n",
        )
        .unwrap();
    let output = OutputProbe::from_pty(&remote);
    wait(|| output.outstanding() == OUTPUT_WINDOW_BYTES as usize);

    // No parser acknowledgement: the output sender has no credit. Input must
    // still receive its original OS-write receipt, not wait for a VT consumer.
    remote.write(b"printf '__AFTER_CREDIT__'\n").unwrap();
    assert_eq!(output.outstanding(), OUTPUT_WINDOW_BYTES as usize);
    pull_until(&remote, b"__AFTER_CREDIT__");
    remote.close().unwrap();
}

#[test]
fn unix_release_clears_queued_output_and_old_handles_stay_revoked_after_reacquire() {
    let fixture = Fixture::new();
    let opener = fixture.workspace.pty_opener();
    let remote = fixture.terminal();
    remote.write(b"printf '__OLD_QUEUED__'\n").unwrap();
    let output = OutputProbe::from_pty(&remote);
    wait(|| output.outstanding() > 0);
    let client = fixture.workspace.client();
    let workspace = fixture.workspace.key().into();
    client.release_workspace(&workspace).unwrap();
    assert!(remote.try_pull().is_err());
    assert!(output.queue_is_empty());
    assert!(remote.parsed(remote.mapped_cursor()).is_err());
    let service = client.acquire_workspace(&workspace).unwrap();
    assert!(
        opener.attach(remote.id()).is_err(),
        "old opener must not follow reacquisition"
    );
    assert!(remote.write(b"printf SHOULD_NOT_RUN\n").is_err());
    assert_eq!(
        remote.read(remote.mapped_cursor()).unwrap_err().code,
        ErrorCode::Closed
    );
    let key = workspace.to_api().unwrap();
    let new_opener = PtyOpener::new(
        client.pty_lane(),
        key.clone(),
        service,
        client.workspace_output_scope(&key),
    );
    let fresh = new_opener.attach(remote.id()).unwrap();
    fresh.write(b"printf '__NEW_OBSERVER__'\n").unwrap();
    let mut bytes = Vec::new();
    wait(|| {
        if let Some(event) = fresh.try_pull().unwrap() {
            bytes.extend_from_slice(&event.bytes);
            fresh.parsed(event.next).unwrap();
        }
        bytes
            .windows(b"__NEW_OBSERVER__".len())
            .any(|bytes| bytes == b"__NEW_OBSERVER__")
    });
    assert!(remote.try_pull().is_err());
    fresh.close().unwrap();
}

#[test]
fn unix_control_disconnect_revokes_output_before_buffer_can_be_pulled() {
    let fixture = Fixture::new();
    let remote = fixture.terminal();
    remote.write(b"printf '__QUEUED__'\n").unwrap();
    let output = OutputProbe::from_pty(&remote);
    wait(|| output.outstanding() > 0);
    fixture
        .workspace
        .client()
        .disconnect("test control disconnect");
    assert!(remote.try_pull().is_err());
    assert!(output.queue_is_empty());
    assert!(output.stopping());
}

#[test]
fn unix_slow_observer_gets_explicit_gap_and_detach_does_not_close_process() {
    let fixture = Fixture::new();
    let remote = fixture.terminal();
    let id = remote.id();
    remote
        .write(
            b"stty -echo; printf '\\033]7501;state=working:app=fixture:progress=75\\007'; dd if=/dev/zero bs=1024 count=2304 2>/dev/null; printf '__GAP_END__'\n",
        )
        .unwrap();
    // The daemon keeps producing into its bounded replay ring without credit.
    wait(|| remote.read(0).unwrap().first > OUTPUT_WINDOW_BYTES as u64);
    let mut gap = false;
    let mut progress = None;
    let mut tail = Vec::new();
    wait(|| {
        if let Some(event) = remote.try_pull().unwrap() {
            gap |= event.gap;
            progress = event.program_status.and_then(|report| report.progress);
            tail.extend_from_slice(&event.bytes);
            remote.parsed(event.next).unwrap();
        }
        gap && tail
            .windows(b"__GAP_END__".len())
            .any(|bytes| bytes == b"__GAP_END__")
    });
    assert_eq!(progress, Some(75));
    drop(remote);
    let reattached = fixture.workspace.pty_opener().attach(id).unwrap();
    reattached.write(b"printf '__STILL_ALIVE__'\n").unwrap();
    pull_until(&reattached, b"__STILL_ALIVE__");
    assert_eq!(
        reattached.read(0).unwrap().program_status.unwrap().progress,
        Some(75)
    );
    reattached.close().unwrap();
}

fn kilo_script() -> &'static str {
    r#"#!/usr/bin/env python3
import base64, hashlib, os, sys, time
if sys.argv[1:] == ["--version"]:
    print("7.8.40")
    raise SystemExit
if "--resume" in sys.argv:
    print("__KILO_RESTORED__", flush=True)
    time.sleep(30)
    raise SystemExit
token = os.environ.get("OSC7577_TOKEN")
if token:
    argv = ",".join(base64.b64encode(arg.encode()).decode() for arg in ("kilo", "--resume", "kid"))
    cwd = base64.b64encode(os.getcwd().encode()).decode()
    body = f"pid={os.getpid()}:time={int(time.time())}:argv={argv}:cwd={cwd}"
    mac = hashlib.sha256((body + ":" + token).encode()).hexdigest()
    os.write(1, f"\033]7577;{body}:mac={mac}\033\\".encode())
print("__KILO_READY__", flush=True)
time.sleep(30)
"#
}

#[test]
fn osc_7577_restores_a_policy_validated_command_for_any_profile() {
    use octarium_domain::workspace::TerminalAgentKind;
    use octarium_domain::workspace::TerminalAgentRestore;
    let Fixture {
        workspace,
        mut _daemon,
        _directory,
    } = Fixture::with_pi_mode(kilo_script(), true);
    std::fs::write(_directory.path().join("fake-kilo"), kilo_script()).unwrap();
    std::fs::set_permissions(
        _directory.path().join("fake-kilo"),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let logical = WorkspaceTerminalId::new();
    let kind = TerminalAgentKind::Kilo;
    let size = PtySize {
        rows: 24,
        columns: 80,
        pixel_width: 640,
        pixel_height: 480,
    };
    let key = workspace.key().clone();
    let remote = workspace
        .pty_opener()
        .open_agent(size, &logical, kind, None)
        .unwrap();
    pull_until(&remote, b"__KILO_READY__");
    let resume_store = _directory.path().join("data/daemon-pty-resume-v1");
    wait(|| std::fs::read_dir(&resume_store).is_ok_and(|mut files| files.next().is_some()));
    drop(remote);
    drop(workspace);
    _daemon.0.take().unwrap().shutdown();
    _daemon.0 = Some(Fixture::start_daemon(_directory.path(), true));
    let workspace = RemoteWorkspace::open_key(
        _directory.path().join("d.sock"),
        key,
        ClientIdentity {
            name: "restarted-output-tests".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let restored = workspace
        .pty_opener()
        .open_agent(size, &logical, kind, Some(&TerminalAgentRestore::new(kind)))
        .unwrap();
    let mut bytes = Vec::new();
    wait(|| {
        if let Some(event) = restored.try_pull().unwrap() {
            bytes.extend_from_slice(&event.bytes);
            restored.parsed(event.next).unwrap();
        }
        bytes
            .windows(b"__KILO_RESTORED__".len())
            .any(|window| window == b"__KILO_RESTORED__")
    });
    assert!(
        !bytes.windows(7).any(|window| window == b"\x1b]7577;"),
        "a restored protocol command stays out of the published stream"
    );
    restored.close().unwrap();
}
