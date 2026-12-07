//! Real daemon, native filesystem watcher and the acquired business lane.
use std::{
    fs,
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use octarium_protocol::ClientIdentity;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::WireWorkspaceDefinition,
    files::{
        OPERATION_FILES_TREE, WireDirectoryChange, WireDirectoryInterest, WireFilesTreeAction,
        WireFilesTreeRequest,
    },
    ids::WirePath,
    lifecycle::WireSubscriptionEventBody,
};

use crate::ipc::remote::SubscriptionFrame;
use crate::{LocalDaemon, RemoteWorkspace, ipc::remote::RemoteError};
use octarium_ui_files::DirectoryReplica;

struct DaemonGuard(Option<LocalDaemon>);
impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if let Some(daemon) = self.0.take() {
            daemon.shutdown();
        }
    }
}

struct Fixture {
    _daemon: DaemonGuard,
    _directory: tempfile::TempDir,
    socket: PathBuf,
    root: PathBuf,
    key: octarium_api::WorkspaceKey,
}

impl Fixture {
    fn open(&self, name: &str) -> RemoteWorkspace {
        self.open_key(&self.key, name)
    }

    fn register(&self, name: &str) -> octarium_api::WorkspaceKey {
        self._daemon
            .0
            .as_ref()
            .unwrap()
            .control()
            .register_workspace(WireWorkspaceDefinition {
                id: name.into(),
                project: WirePath::from_path(&self.root).unwrap(),
                checkout: None,
                name: name.into(),
                sessions: vec![],
            })
            .unwrap()
            .workspace
            .to_api()
            .unwrap()
    }

    fn git(&self, args: &[&str]) {
        let output = std::process::Command::new("git")
            .current_dir(&self.root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn open_key(&self, key: &octarium_api::WorkspaceKey, name: &str) -> RemoteWorkspace {
        RemoteWorkspace::open_key(
            &self.socket,
            key.clone(),
            ClientIdentity {
                name: name.into(),
                version: "test".into(),
            },
        )
        .unwrap()
    }
}

fn fixture() -> Fixture {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let temp = tempfile::Builder::new()
        .prefix("files-stream-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = temp.path().join("project");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let socket = temp.path().join("d.sock");
    let daemon = DaemonGuard(Some(
        LocalDaemon::start(
            program,
            &socket,
            temp.path().join("data"),
            None,
            "files-stream-test",
            "test",
        )
        .unwrap(),
    ));
    let control = daemon.0.as_ref().unwrap().control();
    control
        .register_project(&root, "Files stream", None)
        .unwrap();
    let definition = control
        .register_workspace(WireWorkspaceDefinition {
            id: "files-stream-test".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Files stream".into(),
            sessions: vec![],
        })
        .unwrap();
    Fixture {
        _daemon: daemon,
        _directory: temp,
        socket,
        root,
        key: definition.workspace.to_api().unwrap(),
    }
}

fn register_directory_lane(files: &RemoteWorkspace) -> octarium_ui_files::browser::DirectoryLane {
    octarium_ui_files::browser::DirectoryLane::new(
        files.requests().clone(),
        files.key().clone(),
        files.supports_directory_patches(),
    )
}

fn open_root(files: &RemoteWorkspace) -> crate::ipc::remote::RemoteSubscription {
    assert!(
        register_directory_lane(files).supports_patches(),
        "a current daemon must advertise directory patches"
    );
    let stream = crate::async_runtime::runtime()
        .block_on(files.subscribe_files())
        .unwrap();
    stream.wake_current_thread();
    assert_eq!(set_root(files, stream.id(), 7).unwrap(), stream.id());
    assert!(matches!(
        next_change(&stream, 1),
        WireDirectoryChange::Snapshot {
            entries: Ok(_),
            delta_base: true
        }
    ));
    stream
}

fn set_root(files: &RemoteWorkspace, subscription: u64, token: u64) -> Result<u64, RemoteError> {
    files.archive_client().call(
        OPERATION_FILES_TREE,
        serde_json::to_value(WireFilesTreeRequest {
            schema: WIRE_SCHEMA_VERSION,
            subscription,
            action: WireFilesTreeAction::SetInterest {
                directories: vec![WireDirectoryInterest { path: None, token }],
            },
        })
        .unwrap(),
    )
}

#[test]
fn files_tree_pushes_external_create_and_rename_without_polling() {
    let fixture = fixture();
    let root = &fixture.root;
    let workspace = fixture.open("files-patches");
    let stream = open_root(&workspace);
    let mut replica = register_directory_lane(&workspace).replica().unwrap();
    let worker = thread::current();
    replica.set_wake(Arc::new(move || worker.unpark()));
    replica.set_interest(vec![(PathBuf::new(), 42)]);
    wait_for(&mut *replica, &[], &["new.txt", "renamed.txt"]);
    // From here on, only drain the local replica. No refresh or interest RPC.
    fs::write(root.join("new.txt"), "hello").unwrap();
    wait_for(&mut *replica, &["new.txt"], &["renamed.txt"]);
    assert_delta(&stream, 2, &["new.txt"], &[]);
    fs::write(root.join("new.txt"), "hello world").unwrap();
    let changed = assert_delta(&stream, 3, &["new.txt"], &[]);
    assert_eq!(changed[0].size, Some(11));
    fs::rename(root.join("new.txt"), root.join("renamed.txt")).unwrap();
    wait_for(&mut *replica, &["renamed.txt"], &["new.txt"]);
    assert_delta(&stream, 4, &["renamed.txt"], &["new.txt"]);
    fs::remove_file(root.join("renamed.txt")).unwrap();
    wait_for(&mut *replica, &[], &["renamed.txt"]);
    assert_delta(&stream, 5, &[], &["renamed.txt"]);
}

#[test]
fn files_tree_release_fences_old_interest_and_preserves_the_other_client() {
    let fixture = fixture();
    let a = fixture.open("files-a");
    let b = fixture.open("files-b");
    let files_a = &a;
    let files_b = &b;
    let stream_a = open_root(files_a);
    let stream_b = open_root(files_b);

    files_a
        .archive_client()
        .release_workspace(&a.key().into())
        .unwrap();
    let stale = set_root(files_a, stream_a.id(), 8);
    assert!(
        matches!(stale, Err(RemoteError::Operation(error)) if error.code == octarium_api::ErrorCode::NotOpen)
    );

    fs::write(fixture.root.join("after-release.txt"), "new").unwrap();
    assert_delta(&stream_b, 2, &["after-release.txt"], &[]);
    let deadline = Instant::now() + Duration::from_secs(5);
    let terminal = loop {
        if let Some(frame) = stream_a.try_next() {
            break frame;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "revoked Files stream did not terminate"
        );
        thread::park_timeout(remaining);
    };
    assert!(matches!(terminal, SubscriptionFrame::Resync(event) if event.revision == 1));
}

#[test]
fn git_overview_wakes_reader_when_repository_changes() {
    use std::{
        sync::{Arc, mpsc},
        task::{Wake, Waker},
    };

    struct WakeReader(mpsc::Sender<()>);
    impl Wake for WakeReader {
        fn wake(self: Arc<Self>) {
            let _ = self.0.send(());
        }
    }

    let fixture = fixture();
    fixture.git(&["init", "-b", "main"]);
    let workspace = fixture.open("git-overview-waker");
    let mut overview = workspace.observe_git_overview().unwrap();
    let (send, receive) = mpsc::channel();
    let waker = Waker::from(Arc::new(WakeReader(send)));
    wait_git(&mut overview, |view| {
        view.status().unwrap().paths.is_empty()
    });
    overview.poll_woken(&waker).unwrap();

    for count in 1..=2 {
        fs::write(fixture.root.join(format!("new-{count}.txt")), "new").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            receive
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("Git overview delivery did not wake its reader");
            if let Some(view) = overview.poll_woken(&waker).unwrap()
                && view
                    .status()
                    .is_some_and(|status| status.paths.len() == count)
            {
                break;
            }
        }
    }
}

#[test]
fn files_and_git_slow_consumers_lose_only_their_own_streams() {
    use crate::ipc::remote::MAX_SUBSCRIPTION_EVENTS;

    let fixture = fixture();
    fixture.git(&["init", "-b", "main"]);
    let a = fixture.open("slow");
    let b = fixture.open("live");
    let files_a = &a;
    let files_b = &b;
    let slow_files = open_root(files_a);
    let live_files = open_root(files_b);
    let mut slow_git = a.observe_git_overview().unwrap();
    let mut live_git = b.observe_git_overview().unwrap();
    wait_git(&mut slow_git, |view| {
        view.status().unwrap().paths.is_empty()
    });
    wait_git(&mut live_git, |view| {
        view.status().unwrap().paths.is_empty()
    });

    // Leave A's socket reader running, but don't drain its bounded replica
    // queues. B must consume every update without reopening either stream.
    for n in 1..=MAX_SUBSCRIPTION_EVENTS + 1 {
        let name = format!("created-{n}.txt");
        fs::write(fixture.root.join(&name), "new").unwrap();
        let revision = n as u64 + 1;
        assert_delta(&live_files, revision, &[&name], &[]);
        wait_git(&mut live_git, |view| {
            view.status().unwrap().paths.len() == n
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while slow_files.received_revision() < revision || slow_git.received_revision() < revision {
            assert!(
                Instant::now() < deadline,
                "slow client's reader missed revision {revision}"
            );
            thread::park_timeout(Duration::from_millis(10));
        }
    }
    assert!(
        matches!(slow_files.try_next(), Some(SubscriptionFrame::Resync(event))
        if event.reason.contains("client buffer overflowed"))
    );
    assert!(
        matches!(slow_git.poll(), Err(octarium_ui_ipc::request::RequestError::Closed(reason))
        if reason.contains("client buffer overflowed"))
    );

    drop((slow_files, slow_git));
    let replacement = open_root(files_a);
    assert_eq!(replacement.received_revision(), 1);
    let mut fresh_git = a.observe_git_overview().unwrap();
    let count = MAX_SUBSCRIPTION_EVENTS + 1;
    wait_git(&mut fresh_git, |view| {
        view.status().unwrap().paths.len() == count
    });
    fs::write(fixture.root.join("after-reopen.txt"), "still live").unwrap();
    assert_delta(&live_files, count as u64 + 2, &["after-reopen.txt"], &[]);
    assert_delta(&replacement, 2, &["after-reopen.txt"], &[]);
    wait_git(&mut live_git, |view| {
        view.status().unwrap().paths.len() == count + 1
    });
    wait_git(&mut fresh_git, |view| {
        view.status().unwrap().paths.len() == count + 1
    });
}

#[test]
fn archiving_a_workspace_preserves_same_root_files_and_git_streams() {
    use octarium_wire::registry::{
        OPERATION_SET_WORKSPACE_ARCHIVED, OPERATION_WORKSPACE_ARCHIVES, WireSetWorkspaceArchived,
        WireWorkspaceArchives,
    };

    let fixture = fixture();
    fixture.git(&["init", "-b", "main"]);
    let b_key = fixture.register("archive-neighbor");
    let a = fixture.open("archive-owner");
    let b = fixture.open_key(&b_key, "archive-neighbor");
    let files_a = &a;
    let a_tree = open_root(files_a);
    let b_tree = open_root(&b);
    let mut a_git = a.observe_git_overview().unwrap();
    let mut b_git = b.observe_git_overview().unwrap();
    wait_git(&mut a_git, |view| view.status().unwrap().paths.is_empty());
    wait_git(&mut b_git, |view| view.status().unwrap().paths.is_empty());

    let lane = a.archive_client();
    let archives = || {
        lane.call::<WireWorkspaceArchives>(
            OPERATION_WORKSPACE_ARCHIVES,
            serde_json::json!({"schema": WIRE_SCHEMA_VERSION}),
        )
        .unwrap()
    };
    lane.call::<()>(
        OPERATION_SET_WORKSPACE_ARCHIVED,
        serde_json::to_value(WireSetWorkspaceArchived {
            schema: WIRE_SCHEMA_VERSION,
            service: (&a.daemon_service_id().unwrap()).into(),
            workspace: a.key().into(),
            version: archives().version,
            archived: true,
        })
        .unwrap(),
    )
    .unwrap();
    let archived = archives().workspaces;
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].id, a.key().workspace.as_str());
    assert!(
        matches!(set_root(files_a, a_tree.id(), 8), Err(RemoteError::Operation(error))
        if error.code == octarium_api::ErrorCode::NotOpen)
    );
    assert!(lane.acquire_workspace(&a.key().into()).is_err());

    fs::write(fixture.root.join("after-archive.txt"), "still live").unwrap();
    assert_delta(&b_tree, 2, &["after-archive.txt"], &[]);
    wait_git(&mut b_git, |view| {
        view.status()
            .unwrap()
            .paths
            .iter()
            .any(|entry| entry.path.as_bytes() == b"after-archive.txt")
    });
    assert!(
        matches!(next_frame(&a_tree, "workspace archive"), SubscriptionFrame::Resync(event) if event.revision == 1)
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match a_git.poll() {
            Err(octarium_ui_ipc::request::RequestError::Closed(reason))
                if reason.contains("lease ended") =>
            {
                break;
            }
            Ok(None) => {}
            result => panic!("archived Git observer did not terminate: {result:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "archived Git observer did not terminate"
        );
        thread::park_timeout(Duration::from_millis(10));
    }
}

fn wait_git(
    stream: &mut octarium_ui_git::ipc::overview::Overview,
    accepts: impl Fn(&octarium_api::observe::resources::GitOverview) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if stream.poll().unwrap().is_some_and(&accepts) {
            return;
        }
        assert!(Instant::now() < deadline, "Git overview did not advance");
        thread::park_timeout(Duration::from_millis(20));
    }
}

fn assert_delta(
    stream: &crate::ipc::remote::RemoteSubscription,
    revision: u64,
    added: &[&str],
    removed: &[&str],
) -> Vec<octarium_wire::files::WireFileNode> {
    let WireDirectoryChange::Delta { upserts, removes } = next_change(stream, revision) else {
        panic!("expected an entry delta at revision {revision}");
    };
    assert_eq!(
        upserts
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        added
    );
    assert_eq!(
        removes.iter().map(WirePath::as_str).collect::<Vec<_>>(),
        removed
    );
    upserts
}

fn next_frame(
    stream: &crate::ipc::remote::RemoteSubscription,
    expected: &str,
) -> SubscriptionFrame {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(frame) = stream.try_next() {
            return frame;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(
            !left.is_zero(),
            "timed out waiting for Files frame ({expected}); stream {}, last received revision {}",
            stream.id(),
            stream.received_revision(),
        );
        thread::park_timeout(left);
    }
}

fn next_change(
    stream: &crate::ipc::remote::RemoteSubscription,
    revision: u64,
) -> WireDirectoryChange {
    let frame = next_frame(stream, &format!("directory change at revision {revision}"));
    let SubscriptionFrame::Event(event) = frame else {
        panic!("unexpected Files frame: {frame:?}");
    };
    assert_eq!(event.revision, revision);
    let WireSubscriptionEventBody::FileDirectoryPatched { directory, change } = event.event else {
        panic!("expected a v2 Files event");
    };
    assert_eq!(
        directory,
        WireDirectoryInterest {
            path: None,
            token: 7
        }
    );
    change
}

fn wait_for(replica: &mut dyn DirectoryReplica, present: &[&str], absent: &[&str]) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        for update in replica.take_updates().expect("Files subscription failed") {
            assert!(update.path.as_os_str().is_empty());
            assert_eq!(update.token, 42);
            let entries = update.entries.unwrap();
            let has = |name: &str| entries.iter().any(|node| node.name == name);
            if present.iter().all(|name| has(name)) && absent.iter().all(|name| !has(name)) {
                return;
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(
            !left.is_zero(),
            "timed out waiting for Files push: +{present:?} -{absent:?}"
        );
        thread::park_timeout(left);
    }
}
