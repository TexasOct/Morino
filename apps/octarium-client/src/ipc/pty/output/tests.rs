//! Real Unix listener, grant redemption, binary stream and consumer credit.
use super::*;

mod closed;
use std::{os::unix::fs::PermissionsExt, path::PathBuf, thread, time::Instant};

use octarium_domain::workspace::WorkspaceTerminalId;
use octarium_protocol::{ClientIdentity, OutputMessage};
use octarium_wire::{
    catalog::WireWorkspaceDefinition,
    ids::WirePath,
    pty::{OPERATION_PTY_OUTPUT_ATTACH, WirePtyOutputGrant},
};

use super::super::PtySize;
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
        let daemon = Self::start_daemon(directory.path());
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
    fn start_daemon(dir: &std::path::Path) -> LocalDaemon {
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
            ],
        )
        .unwrap()
    }
    fn terminal(&self) -> super::super::RemotePty {
        self.workspace
            .pty_opener()
            .open_terminal(
                super::super::PtySize {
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

fn pull_until(remote: &super::super::RemotePty, marker: &[u8]) {
    let mut bytes = Vec::new();
    wait(|| {
        if let Some(event) = remote.try_pull().unwrap() {
            bytes.extend_from_slice(&event.bytes);
            remote.output.as_ref().unwrap().parsed(event.next).unwrap();
        }
        bytes.windows(marker.len()).any(|part| part == marker)
    });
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
    let key = remote.target.workspace.to_api().unwrap();
    remote.client.disconnect("restart fixture: old UI exited");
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
    use octarium_api::terminal_agents::{TerminalAgentKind, TerminalAgentRestore};
    let Fixture {
        workspace,
        mut _daemon,
        _directory,
    } = Fixture::with_pi(
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo 0.84.4; exit; fi
exec python3 -c '
import json, os, pathlib, socket, sys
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
path.with_suffix(".pid").write_text(str(os.getpid()))
print("__READY__", flush=True)
for line in sys.stdin:
    print("__REPLY__", flush=True)
' "$@"
"#,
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
    let remote = workspace
        .pty_opener()
        .open_agent(size, &logical, kind, None)
        .unwrap();
    pull_until(&remote, b"__READY__");
    let mut locator = None;
    wait(|| {
        locator = remote
            .read(0)
            .unwrap()
            .agent
            .and_then(|agent| agent.resume_locator);
        locator.is_some()
    });
    let saved = TerminalAgentRestore::new(kind).with_locator(locator);
    drop(remote);
    drop(workspace);
    _daemon.0.take().unwrap().shutdown();
    _daemon.0 = Some(Fixture::start_daemon(_directory.path()));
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
    use octarium_api::terminal_agents::{TerminalAgentKind, TerminalAgentRestore};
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
    let key = remote.target.workspace.to_api().unwrap();
    remote
        .client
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
    use octarium_transport::{OutputConnector, UnixOutputConnector};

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
    let mut sequence = remote.client.output_sequence.lock_or_recover();
    for _ in 0..16 {
        *sequence += 1;
        let grant: WirePtyOutputGrant = remote
            .client
            .call(
                OPERATION_PTY_OUTPUT_ATTACH,
                serde_json::to_value(WirePtyOutputAttach {
                    target: remote.target.clone(),
                    service: (&remote.service).into(),
                    cursor: remote.mapped_cursor(),
                    attach_seq: *sequence,
                })
                .unwrap(),
            )
            .unwrap();
        let mut lane = connector.connect(OutputGrant(grant.grant)).unwrap();
        let frame = lane.reader.receive_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(OutputMessage::decode(&frame).unwrap(), OutputMessage::Ready { stream, .. } if stream == remote.id())
        );
        lanes.push(lane);
    }
    drop(sequence);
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
    let output = remote.output.as_ref().unwrap();
    wait(|| output.shared.inbox.lock().unwrap().outstanding == OUTPUT_WINDOW_BYTES as usize);
    thread::sleep(Duration::from_millis(30));
    assert_eq!(
        output.shared.inbox.lock().unwrap().outstanding,
        OUTPUT_WINDOW_BYTES as usize
    );
    let mut zeros = 0;
    let mut tail = Vec::new();
    let mut ended = false;
    wait(|| {
        if let Some(event) = remote.try_pull().unwrap() {
            assert!(!event.gap, "600 KiB is within retained history");
            zeros += event.bytes.iter().filter(|&&byte| byte == 0).count();
            tail.extend_from_slice(&event.bytes);
            output.parsed(event.next).unwrap();
            ended = matches!(event.status, WirePtyStatus::Exited { code: 0 });
        }
        ended
    });
    assert_eq!(zeros, 600 * 1024);
    assert!(
        tail.windows(b"__OUTPUT_END__".len())
            .any(|bytes| bytes == b"__OUTPUT_END__")
    );
    assert_eq!(output.shared.inbox.lock().unwrap().outstanding, 0);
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
    let output = remote.output.as_ref().unwrap();
    wait(|| output.shared.inbox.lock().unwrap().outstanding == OUTPUT_WINDOW_BYTES as usize);

    // No parser acknowledgement: the output sender has no credit. Input must
    // still receive its original OS-write receipt, not wait for a VT consumer.
    remote.write(b"printf '__AFTER_CREDIT__'\n").unwrap();
    assert_eq!(
        output.shared.inbox.lock().unwrap().outstanding,
        OUTPUT_WINDOW_BYTES as usize
    );
    pull_until(&remote, b"__AFTER_CREDIT__");
    remote.close().unwrap();
}

#[test]
fn unix_release_clears_queued_output_and_old_handles_stay_revoked_after_reacquire() {
    let fixture = Fixture::new();
    let opener = fixture.workspace.pty_opener();
    let remote = fixture.terminal();
    remote.write(b"printf '__OLD_QUEUED__'\n").unwrap();
    let output = remote.output.as_ref().unwrap();
    wait(|| output.shared.inbox.lock().unwrap().outstanding > 0);
    let client = remote.client.clone();
    let workspace = remote.target.workspace.clone();
    client.release_workspace(&workspace).unwrap();
    assert!(remote.try_pull().is_err());
    assert!(output.shared.inbox.lock().unwrap().queue.is_empty());
    assert!(output.parsed(remote.mapped_cursor()).is_err());
    let service = client.acquire_workspace(&workspace).unwrap();
    assert!(
        opener.attach(remote.id()).is_err(),
        "old opener must not follow reacquisition"
    );
    assert!(remote.write(b"printf SHOULD_NOT_RUN\n").is_err());
    let key = workspace.to_api().unwrap();
    let new_opener = super::super::PtyOpener::new(
        client.clone(),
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
            fresh.output.as_ref().unwrap().parsed(event.next).unwrap();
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
    let output = remote.output.as_ref().unwrap();
    wait(|| output.shared.inbox.lock().unwrap().outstanding > 0);
    remote.client.disconnect("test control disconnect");
    assert!(remote.try_pull().is_err());
    assert!(output.shared.inbox.lock().unwrap().queue.is_empty());
    assert!(output.shared.inbox.lock().unwrap().stopping);
}

#[test]
fn unix_slow_observer_gets_explicit_gap_and_detach_does_not_close_process() {
    let fixture = Fixture::new();
    let remote = fixture.terminal();
    let id = remote.id();
    remote
        .write(
            b"stty -echo; dd if=/dev/zero bs=1024 count=2304 2>/dev/null; printf '__GAP_END__'\n",
        )
        .unwrap();
    // The daemon keeps producing into its bounded replay ring without credit.
    wait(|| remote.read(0).unwrap().first > OUTPUT_WINDOW_BYTES as u64);
    let mut gap = false;
    let mut tail = Vec::new();
    wait(|| {
        if let Some(event) = remote.try_pull().unwrap() {
            gap |= event.gap;
            tail.extend_from_slice(&event.bytes);
            remote.output.as_ref().unwrap().parsed(event.next).unwrap();
        }
        gap && tail
            .windows(b"__GAP_END__".len())
            .any(|bytes| bytes == b"__GAP_END__")
    });
    drop(remote);
    let reattached = fixture.workspace.pty_opener().attach(id).unwrap();
    reattached.write(b"printf '__STILL_ALIVE__'\n").unwrap();
    let mut bytes = Vec::new();
    wait(|| {
        if let Some(event) = reattached.try_pull().unwrap() {
            bytes.extend_from_slice(&event.bytes);
            reattached
                .output
                .as_ref()
                .unwrap()
                .parsed(event.next)
                .unwrap();
        }
        bytes
            .windows(b"__STILL_ALIVE__".len())
            .any(|bytes| bytes == b"__STILL_ALIVE__")
    });
    reattached.close().unwrap();
}

#[test]
fn fragmented_output_and_metadata_stay_bounded_without_skipping_bytes() {
    let mut queue = VecDeque::new();
    let end = u64::from(OUTPUT_WINDOW_BYTES);
    let mut offset = 0;
    while offset < end {
        let count = (end - offset).min(509) as usize;
        enqueue_output(
            &mut queue,
            OutputEvent::Data {
                generation: 1,
                offset,
                bytes: vec![(offset % 251) as u8; count],
            },
        );
        enqueue_output(
            &mut queue,
            OutputEvent::Metadata(Box::new(WirePtyOutputMetadata {
                schema: WIRE_SCHEMA_VERSION,
                status: WirePtyStatus::Exited {
                    code: offset as u32,
                },
                agent: None,
            })),
        );
        offset += count as u64;
    }
    enqueue_output(&mut queue, OutputEvent::End);

    assert_eq!(
        queue.len(),
        OUTPUT_WINDOW_BYTES as usize / OUTPUT_DATA_BYTES + 2
    );
    assert!(matches!(queue.pop_back(), Some(OutputEvent::End)));
    let last_offset = (end - 1) / 509 * 509;
    assert!(matches!(
        queue.pop_back(),
        Some(OutputEvent::Metadata(metadata))
            if matches!(metadata.status, WirePtyStatus::Exited { code } if u64::from(code) == last_offset)
    ));
    let mut cursor = 0;
    for message in queue {
        let OutputEvent::Data {
            generation: 1,
            offset,
            bytes,
        } = message
        else {
            panic!("expected a queued PTY data event");
        };
        assert_eq!(offset, cursor);
        for byte in bytes {
            assert_eq!(byte, ((cursor / 509 * 509) % 251) as u8);
            cursor += 1;
        }
    }
    assert_eq!(cursor, end);
}
