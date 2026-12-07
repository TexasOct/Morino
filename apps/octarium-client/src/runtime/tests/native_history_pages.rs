use std::{io::Write, path::Path};

use octarium_api::{
    BackendError, BackendHandle, ErrorCode, Query, QueryResult, SessionHistoryPage,
    commands::SessionOpenSource,
};

use super::*;

const MIB: usize = 1024 * 1024;

#[test]
fn pi_history_pages_bound_source_bytes_and_never_skip_an_oversized_record() {
    let (connection, daemon, workspace, directory) = observed_workspace_fixture();
    wait_model(&connection, |model| model.service.is_some());
    let control = daemon.0.as_ref().unwrap().control();
    let root = directory.path().join("project").canonicalize().unwrap();
    let key = SessionKey {
        workspace: workspace.clone(),
        session: octarium_domain::SessionId::new("native-page-budget"),
    };
    let source = root.join("session.jsonl");
    let header = serde_json::json!({"type":"session","version":3,"id":key.session.0,"cwd":root});
    let origin = serde_json::json!({"type":"message","id":"origin","parentId":null,"message":{"role":"user","content":"original"}});
    std::fs::write(&source, format!("{header}\n{origin}\n")).unwrap();
    let remote = control.open_workspace_key(workspace).unwrap();
    let backend = remote.backend();
    let open = backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::SavedFile(source.clone()),
            workspace_root: root,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match open.try_poll() {
            Ok(RequestPoll::Ready(result)) => {
                result.unwrap();
                break;
            }
            Err(error) if error.code != ErrorCode::Busy => panic!("open: {error:?}"),
            _ => (),
        }
        assert!(Instant::now() < deadline, "saved open timed out");
        thread::sleep(Duration::from_millis(10));
    }

    // Import a small source first; paging reads the already-bound file without
    // reimporting its body or changing the first-import capture limit.
    append(&source, "too-large", "origin", 17);
    append(&source, "older", "too-large", 9);
    append(&source, "newer", "older", 9);
    let page = |before: Option<String>| -> Result<Arc<SessionHistoryPage>, BackendError> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut pending = None;
        loop {
            assert!(Instant::now() < deadline, "history page timed out");
            if pending.is_none() {
                match backend.query(Query::SessionHistoryPage {
                    session: key.clone(),
                    before: before.clone(),
                    anchor: None,
                    strict_anchor: false,
                }) {
                    Ok(request) => pending = Some(request),
                    Err(err) if err.code != ErrorCode::Busy => return Err(err),
                    Err(_) => (),
                }
            }
            if let Some(request) = &pending {
                match request.try_poll() {
                    Ok(RequestPoll::Ready(Ok(QueryResult::SessionHistoryPage(page)))) => {
                        return Ok(page);
                    }
                    Ok(RequestPoll::Ready(Ok(_))) => panic!("wrong query result"),
                    Ok(RequestPoll::Ready(Err(err))) if err.code == ErrorCode::Busy => {
                        pending = None
                    }
                    Ok(RequestPoll::Ready(Err(err))) => return Err(err),
                    Err(err) if err.code != ErrorCode::Busy => return Err(err),
                    _ => (),
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
    };
    let tail = page(None).unwrap();
    assert_record(&tail, "newer", "older");
    let before = tail.next_older.clone().expect("older records remain");
    let older = page(Some(before.clone())).unwrap();
    assert_record(&older, "older", "too-large");
    assert_eq!(tail.view, older.view);
    assert_eq!(
        page(older.next_older.clone()).unwrap_err().code,
        ErrorCode::Oversized,
    );
    append(&source, "latest", "newer", 0);
    assert_eq!(
        page(Some(before)).unwrap_err().code,
        ErrorCode::HistoryResetRequired
    );
}

#[test]
fn pi_deep_bookmark_opens_independent_views_over_unix_until_the_source_changes() {
    let (connection, daemon, workspace, directory) = observed_workspace_fixture();
    wait_model(&connection, |model| model.service.is_some());
    let root = directory.path().join("project").canonicalize().unwrap();
    let key = SessionKey {
        workspace: workspace.clone(),
        session: octarium_domain::SessionId::new("indexed-bookmark"),
    };
    let path = root.join("indexed.jsonl");
    let mut writer = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    writeln!(
        writer,
        "{}",
        serde_json::json!({"type":"session","version":3,"id":key.session.0,"cwd":root})
    )
    .unwrap();
    let mut parent = None;
    for i in 0..800 {
        let id = format!("entry-{i}");
        writeln!(writer, "{}", serde_json::json!({"type":"message","id":id,"parentId":parent,"message":{"role":"user","content":format!("Saved question {i}")}})).unwrap();
        parent = Some(id);
    }
    writer.flush().unwrap();
    drop(writer);
    let remote = daemon
        .0
        .as_ref()
        .unwrap()
        .control()
        .open_workspace_key(workspace)
        .unwrap();
    let backend = remote.backend();
    let open = backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::SavedFile(path.clone()),
            workspace_root: root,
        })
        .unwrap();
    assert!(matches!(
        open.wait_timeout(Duration::from_secs(10)).unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut target = loop {
        assert!(
            Instant::now() < deadline,
            "saved history never published its latest message"
        );
        let QueryResult::Session(snapshot) = query(
            &backend,
            Query::Session {
                session: key.clone(),
            },
        )
        .unwrap() else {
            panic!("expected a session snapshot");
        };
        assert!(
            snapshot.generation.is_none(),
            "bookmark lookup must stay offline"
        );
        if let Some(latest) = snapshot.read_state.latest {
            assert_eq!(latest.entry_id, "entry-799");
            break latest;
        }
        thread::sleep(Duration::from_millis(10));
    };
    target.entry_id = "entry-10".into();
    let around = || {
        let QueryResult::SessionHistoryPage(page) = query(
            &backend,
            Query::SessionHistoryAround {
                target: target.clone(),
            },
        )
        .unwrap() else {
            panic!("expected a bookmark page");
        };
        assert!(
            page.entries
                .iter()
                .any(|entry| entry.meta.id.as_deref() == Some("entry-10"))
        );
        assert_eq!(
            page.scanned_bytes, page.source_bytes,
            "indexed reads do not scan after the bookmark"
        );
        page
    };
    let first = around();
    let repeated = around();
    assert_ne!(repeated.view, first.view);
    assert_eq!(repeated.entries, first.entries);
    // A second bookmark whose page starts after the root produces a continuation.
    target.entry_id = "entry-600".into();
    let around = || {
        let QueryResult::SessionHistoryPage(page) = query(
            &backend,
            Query::SessionHistoryAround {
                target: target.clone(),
            },
        )
        .unwrap() else {
            panic!("expected a bookmark page");
        };
        page
    };
    let middle = around();
    assert_ne!(middle.view, first.view);
    let before = middle.next_older.clone().expect("older records remain");
    let older = || {
        query(
            &backend,
            Query::SessionHistoryPage {
                session: key.clone(),
                before: Some(before.clone()),
                anchor: None,
                strict_anchor: false,
            },
        )
    };
    let QueryResult::SessionHistoryPage(page) = older().unwrap() else {
        panic!("expected a continuation page")
    };
    assert_eq!(page.view, middle.view);
    append(&path, "appended", "entry-799", 0);
    assert_eq!(older().unwrap_err().code, ErrorCode::HistoryResetRequired);
    let fresh = around();
    assert_ne!(fresh.view, middle.view);
    assert_eq!(fresh.entries, middle.entries);
}

#[test]
fn two_unix_clients_page_pi_history_in_a_linked_checkout() {
    let (connection, daemon, primary, directory) = registered_workspace_fixture(|project| {
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(project)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {:?}", output.stderr);
        };
        git(&["init", "-b", "main"]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "seed",
        ]);
    });
    let project = directory.path().join("project").canonicalize().unwrap();
    let control = daemon.0.as_ref().unwrap().control();
    let service = control.daemon_service_id().unwrap();
    let model = wait_model(&connection, |model| {
        model.workspaces.iter().any(|row| row.key == primary)
            && model
                .daemons
                .iter()
                .any(|row| row.service.as_ref() == Some(&service) && row.connected)
    });
    let project_id = model
        .workspaces
        .iter()
        .find(|row| row.key == primary)
        .unwrap()
        .project_id
        .clone();
    let base = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(base.status.success());
    let base = String::from_utf8(base.stdout).unwrap().trim().to_owned();
    let pending = connection
        .feature::<WorkspaceHandle>()
        .unwrap()
        .create_workspace(
            model.request,
            service,
            project_id,
            "Linked history".into(),
            Some(base),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let (workspace, _) = loop {
        if let Some(result) = pending.lock().unwrap().take() {
            break result.expect("daemon creates and registers the linked checkout");
        }
        assert!(
            Instant::now() < deadline,
            "linked workspace creation deadline"
        );
        thread::sleep(Duration::from_millis(10));
    };
    let first = control.open_workspace_key(workspace.clone()).unwrap();
    let root = first.workspace_root().to_path_buf();
    assert_ne!(root, project);
    assert!(root.join(".git").is_file());
    let key = SessionKey {
        workspace: workspace.clone(),
        session: octarium_domain::SessionId::new("two-history-readers"),
    };
    let path = root.join("two-history-readers.jsonl");
    let mut writer = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    writeln!(
        writer,
        "{}",
        serde_json::json!({"type":"session","version":3,"id":key.session.0,"cwd":root})
    )
    .unwrap();
    let mut parent = None;
    for i in 0..1_600 {
        let id = format!("entry-{i}");
        writeln!(writer, "{}", serde_json::json!({"type":"message","id":id,"parentId":parent,"message":{"role":"user","content":format!("Saved question {i}")}})).unwrap();
        parent = Some(id);
    }
    writer.flush().unwrap();
    drop(writer);

    let second =
        ClientControl::connect_socket(directory.path().join("d.sock"), "history-second", "test")
            .unwrap()
            .open_workspace_key(workspace)
            .unwrap();
    assert_eq!(second.workspace_root(), root.as_path());
    let a = first.backend();
    let b = second.backend();
    assert_eq!(
        a.identity(),
        b.identity(),
        "readers must use the same service"
    );
    assert!(a.supports_strict_history_anchor() && b.supports_strict_history_anchor());
    let open = a
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::SavedFile(path.clone()),
            workspace_root: root,
        })
        .unwrap();
    assert!(matches!(
        open.wait_timeout(Duration::from_secs(10)).unwrap(),
        RequestPoll::Ready(Ok(_))
    ));

    // The open receipt admits the saved session; history binding settles later.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let QueryResult::Session(snapshot) = query(
            &a,
            Query::Session {
                session: key.clone(),
            },
        )
        .unwrap() else {
            panic!("expected a saved session snapshot");
        };
        if snapshot
            .read_state
            .latest
            .is_some_and(|latest| latest.entry_id == "entry-1599")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "saved history binding did not settle"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let read = |backend: &BackendHandle, before, anchor, strict_anchor| {
        query(
            backend,
            Query::SessionHistoryPage {
                session: key.clone(),
                before,
                anchor,
                strict_anchor,
            },
        )
        .map(|result| match result {
            QueryResult::SessionHistoryPage(page) => page,
            _ => panic!("expected a history page"),
        })
    };
    let id =
        |entry: &octarium_domain::session::history::SessionEntry| entry.meta.id.clone().unwrap();
    let left = read(&a, None, None, false).unwrap();
    let right = read(&b, None, None, false).unwrap();
    assert_ne!(left.view, right.view);
    assert_eq!(left.entries, right.entries);
    let left_cursor = left.next_older.clone().expect("first older cursor");
    let right_cursor = right.next_older.clone().expect("second older cursor");
    assert_eq!(
        read(&b, Some(left_cursor.clone()), None, false)
            .unwrap_err()
            .code,
        ErrorCode::HistoryResetRequired
    );
    assert_eq!(
        read(&a, Some(right_cursor.clone()), None, false)
            .unwrap_err()
            .code,
        ErrorCode::HistoryResetRequired
    );

    let right_older = read(&b, Some(right_cursor), None, false).unwrap();
    assert_eq!(right_older.view, right.view);
    assert_eq!(
        right_older.entries.last().map(&id),
        right.entries[0].meta.parent_id
    );
    assert_eq!(
        read(&b, None, Some("absent-anchor".into()), true)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let legacy = read(&b, None, Some("absent-anchor".into()), false).unwrap();
    assert_eq!(
        legacy.entries, right.entries,
        "legacy request still opens the tail"
    );

    second.shutdown().unwrap();
    drop(b);
    let left_older = read(&a, Some(left_cursor), None, false).unwrap();
    assert_eq!(left_older.view, left.view);
    assert_eq!(left_older.entries, right_older.entries);
    let boundary = id(&left.entries[0]);
    let anchored = read(&a, None, Some(boundary), true).unwrap();
    assert_eq!(
        anchored.entries, left_older.entries,
        "strict read ends immediately before the anchor"
    );

    let older_cursor = left_older.next_older.clone().expect("another older page");
    append(&path, "appended", "entry-1599", 0);
    assert_eq!(
        read(&a, Some(older_cursor), None, false).unwrap_err().code,
        ErrorCode::HistoryResetRequired
    );
}

fn query(backend: &BackendHandle, query: Query) -> Result<QueryResult, BackendError> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut pending = None;
    loop {
        assert!(Instant::now() < deadline, "query did not settle");
        if pending.is_none() {
            match backend.query(query.clone()) {
                Ok(request) => pending = Some(request),
                Err(error) if error.code == ErrorCode::Busy => (),
                Err(error) => return Err(error),
            }
        }
        if let Some(request) = &pending {
            match request.try_poll() {
                Ok(RequestPoll::Ready(Err(error))) if error.code == ErrorCode::Busy => {
                    pending = None
                }
                Ok(RequestPoll::Ready(result)) => return result,
                Err(error) if error.code != ErrorCode::Busy => return Err(error),
                _ => (),
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn append(path: &Path, id: &str, parent: &str, size_mib: usize) {
    let mut writer = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    let raw = serde_json::json!({
        "type": "custom", "customType": "page-budget-test",
        "id": id, "parentId": parent, "data": "x".repeat(size_mib * MIB),
    });
    serde_json::to_writer(&mut writer, &raw).unwrap();
    writer.write_all(b"\n").unwrap();
}

fn assert_record(page: &SessionHistoryPage, id: &str, parent: &str) {
    assert_eq!(page.entries.len(), 1);
    let meta = &page.entries[0].meta;
    assert_eq!(meta.id.as_deref(), Some(id));
    assert_eq!(meta.parent_id.as_deref(), Some(parent));
    let raw = meta.raw.value();
    let data = raw["data"].as_str().unwrap();
    assert_eq!(data.len(), 9 * MIB);
    assert!(data.bytes().all(|byte| byte == b'x'));
    assert!(page.source_bytes <= (16 * MIB) as u64);
    assert!(page.scanned_bytes <= (64 * MIB) as u64);
}
