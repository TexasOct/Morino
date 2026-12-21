use super::*;
use crate::{DirectoryReplica, DirectoryUpdate};

struct Source {
    interest: mpsc::Sender<Vec<(std::path::PathBuf, u64)>>,
    updates: mpsc::Receiver<DirectoryUpdate>,
    wake: mpsc::Sender<Arc<dyn Fn() + Send + Sync>>,
}

impl DirectoryReplica for Source {
    fn set_interest(&mut self, directories: Vec<(std::path::PathBuf, u64)>) {
        self.interest.send(directories).unwrap();
    }

    fn take_updates(&mut self) -> Result<Vec<DirectoryUpdate>, String> {
        Ok(self.updates.try_iter().collect())
    }

    fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.wake.send(wake).unwrap();
    }
}

#[test]
fn disclosure_and_cached_children_publish_before_the_daemon_answers() {
    let scope = scope(1, 1);
    let (interest, interests) = mpsc::channel();
    let (updates, incoming) = mpsc::channel();
    let (wake, wakes) = mpsc::channel();
    let (published, views) = mpsc::channel();
    let source = Mutex::new(Some(Source {
        interest,
        updates: incoming,
        wake,
    }));
    let (save, saved) = mpsc::channel();
    let browser = FileBrowser::subscribe(
        scope.clone(),
        "root".into(),
        move || Ok(Box::new(source.lock().unwrap().take().unwrap())),
        Arc::new(AtomicU64::new(1)),
        FileTreePreferences::default(),
        Disclosure {
            expanded: vec![
                octarium_domain::workspace::WorkspaceFileId::new(std::path::Path::new(
                    "hidden/nested",
                ))
                .unwrap(),
            ],
            save: Box::new(move |before, after| {
                save.send((before.len(), after.len())).unwrap();
                Ok(())
            }),
        },
        move || {
            let _ = published.send(());
        },
    )
    .unwrap();
    let timeout = Duration::from_secs(3);
    let wake = wakes.recv_timeout(timeout).unwrap();
    let update = |path: &str, token, children| {
        updates
            .send(DirectoryUpdate {
                path: path.into(),
                token,
                entries: Ok(children),
            })
            .unwrap();
        wake();
    };
    let latest = |predicate: &dyn Fn(&FilesView) -> bool| {
        loop {
            views
                .recv_timeout(timeout)
                .expect("projection did not notify its consumer");
            if let Some(view) = browser.latest().filter(predicate) {
                break view;
            }
        }
    };
    let root = interests.recv_timeout(timeout).unwrap();
    let root_token = root[0].1;
    update("", root_token, vec![node("src", true)]);
    latest(&|v| v.loading.is_none());

    browser
        .submit(intent(&scope, "src", FilesAction::Expand))
        .unwrap();
    let cold = latest(&|v| v.tree.as_ref().unwrap().children[0].expanded);
    assert_eq!(
        cold.tree.unwrap().children[0].children[0].kind,
        TreeProjectionKind::Loading
    );
    assert_eq!(saved.recv_timeout(timeout).unwrap(), (1, 2));
    let expanded = interests.recv_timeout(timeout).unwrap();
    let token = expanded
        .iter()
        .find(|(path, _)| path == std::path::Path::new("src"))
        .unwrap()
        .1;
    update("src", token, vec![node("src/keep.rs", false)]);
    latest(&|v| v.loading.is_none());

    browser
        .submit(intent(&scope, "src", FilesAction::Collapse))
        .unwrap();
    latest(&|v| !v.tree.as_ref().unwrap().children[0].expanded);
    assert_eq!(saved.recv_timeout(timeout).unwrap(), (2, 1));
    assert_eq!(interests.recv_timeout(timeout).unwrap(), root);
    browser
        .submit(intent(&scope, "src", FilesAction::Expand))
        .unwrap();
    // Intentionally withhold the new snapshot: warm contents must still appear.
    let warm = latest(&|v| v.tree.as_ref().unwrap().children[0].expanded);
    let child_path = |v: FilesView| v.tree.unwrap().children[0].children[0].path.clone();
    assert_eq!(
        child_path(warm),
        FilesTreePath::entry("src/keep.rs").unwrap()
    );

    let reopened = interests.recv_timeout(timeout).unwrap();
    let fresh_token = reopened
        .iter()
        .find(|(path, _)| path == std::path::Path::new("src"))
        .unwrap()
        .1;
    assert_ne!(fresh_token, token);
    let fresh = FilesTreePath::entry("src/fresh.rs").unwrap();
    update("src", fresh_token, vec![node("src/fresh.rs", false)]);
    latest(&|v| v.tree.as_ref().unwrap().children[0].children[0].path == fresh);
}

#[test]
fn replica_stream_auto_reopens_and_resends_expanded_interest_after_falling_behind() {
    struct FallBehindSource {
        interest: mpsc::Sender<Vec<(std::path::PathBuf, u64)>>,
        updates: mpsc::Receiver<Result<Vec<DirectoryUpdate>, String>>,
        wake: mpsc::Sender<Arc<dyn Fn() + Send + Sync>>,
    }

    impl DirectoryReplica for FallBehindSource {
        fn set_interest(&mut self, directories: Vec<(std::path::PathBuf, u64)>) {
            let _ = self.interest.send(directories);
        }

        fn take_updates(&mut self) -> Result<Vec<DirectoryUpdate>, String> {
            let mut batch = Vec::new();
            while let Ok(item) = self.updates.try_recv() {
                batch.append(&mut item?);
            }
            Ok(batch)
        }

        fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
            let _ = self.wake.send(wake);
        }
    }

    let scope = scope(2, 1);
    let (interest_tx, interests) = mpsc::channel();
    let (wake_tx, wakes) = mpsc::channel();
    let (published, views) = mpsc::channel();
    let (u1_tx, u1_rx) = mpsc::channel();
    let (u2_tx, u2_rx) = mpsc::channel();
    let queue = Mutex::new(VecDeque::from([u1_rx, u2_rx]));
    let browser = FileBrowser::subscribe(
        scope.clone(),
        "root".into(),
        move || {
            let updates = queue
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| "no more sources".to_owned())?;
            Ok(Box::new(FallBehindSource {
                interest: interest_tx.clone(),
                updates,
                wake: wake_tx.clone(),
            }))
        },
        Arc::new(AtomicU64::new(2)),
        FileTreePreferences::default(),
        Disclosure {
            expanded: Vec::new(),
            save: Box::new(|_, _| Ok(())),
        },
        move || {
            let _ = published.send(());
        },
    )
    .unwrap();
    let timeout = Duration::from_secs(3);
    let wake1 = wakes.recv_timeout(timeout).unwrap();
    let root = interests.recv_timeout(timeout).unwrap();
    u1_tx
        .send(Ok(vec![DirectoryUpdate {
            path: "".into(),
            token: root[0].1,
            entries: Ok(vec![node("src", true)]),
        }]))
        .unwrap();
    wake1();
    loop {
        views.recv_timeout(timeout).unwrap();
        if browser
            .latest()
            .is_some_and(|v| v.loading.is_none() && v.tree.is_some())
        {
            break;
        }
    }

    browser
        .submit(intent(&scope, "src", FilesAction::Expand))
        .unwrap();
    let expanded = interests.recv_timeout(timeout).unwrap();
    assert!(
        expanded
            .iter()
            .any(|(path, _)| path == std::path::Path::new("src"))
    );

    u1_tx
        .send(Err("Files replica fell behind".to_owned()))
        .unwrap();
    wake1();

    let wake2 = wakes.recv_timeout(timeout).unwrap();
    let resent = interests.recv_timeout(timeout).unwrap();
    assert!(resent.iter().any(|(path, _)| path.as_os_str().is_empty()));
    assert!(
        resent
            .iter()
            .any(|(path, _)| path == std::path::Path::new("src"))
    );
    let view = browser.latest().unwrap();
    assert!(view.tree.is_some(), "tree projection must remain visible");
    assert!(
        view.error.is_none(),
        "first transient stream drop should not surface error: {:?}",
        view.error
    );
    let root_token2 = resent
        .iter()
        .find(|(path, _)| path.as_os_str().is_empty())
        .unwrap()
        .1;
    let src_token2 = resent
        .iter()
        .find(|(path, _)| path == std::path::Path::new("src"))
        .unwrap()
        .1;
    u2_tx
        .send(Ok(vec![
            DirectoryUpdate {
                path: "".into(),
                token: root_token2,
                entries: Ok(vec![node("src", true)]),
            },
            DirectoryUpdate {
                path: "src".into(),
                token: src_token2,
                entries: Ok(vec![node("src/healed.rs", false)]),
            },
        ]))
        .unwrap();
    wake2();
    let deadline = Instant::now() + timeout;
    loop {
        if browser.latest().is_some_and(|v| {
            v.tree
                .as_ref()
                .and_then(|t| t.children.first())
                .and_then(|src| src.children.first())
                .is_some_and(|f| f.path == FilesTreePath::entry("src/healed.rs").unwrap())
        }) {
            break;
        }
        assert!(Instant::now() < deadline, "reopened replica did not heal");
        let _ = views.recv_timeout(Duration::from_millis(50));
    }
}
