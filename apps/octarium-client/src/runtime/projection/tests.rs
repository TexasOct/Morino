//! Production Worker projection/intent regressions without a daemon or native window.
use octarium_api::{BackendId, snapshots::RegistrySnapshot};
use octarium_domain::settings::file_tree::{
    FileTreePreferenceChange as Change, FileTreePreferences, FileTreeSortDirection as Direction,
    FileTreeSortField as Field,
};
use octarium_ui_files::{
    DirectoryReplica, DirectoryUpdate, FilesTreePath, TreeProjectionKey,
    browser::{Disclosure, FileBrowser, FilesAction},
};
use octarium_ui_settings::preferences::{Preferences, Update};

use super::*;

fn store(path: &std::path::Path) -> octarium_store::persistence::ClientPreferenceStore {
    octarium_store::persistence::ClientPreferenceStore::remote(
        path,
        BackendId::parse("close-custody").unwrap(),
        None,
        || Ok(RegistrySnapshot::default()),
    )
    .unwrap()
}
fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !ready() {
        assert!(Instant::now() < deadline, "Files projection timed out");
        thread::sleep(Duration::from_millis(4));
    }
}
fn scope() -> FilesScope {
    FilesScope {
        workspace: session::closing::tests::key().workspace,
        request: 1,
        incarnation: 1,
    }
}
#[derive(Default)]
struct EmptyReplica {
    pending: Vec<DirectoryUpdate>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}
impl DirectoryReplica for EmptyReplica {
    fn set_interest(&mut self, dirs: Vec<(std::path::PathBuf, u64)>) {
        self.pending
            .extend(dirs.into_iter().map(|(path, token)| DirectoryUpdate {
                path,
                token,
                entries: Ok(vec![]),
            }));
        if let Some(w) = &self.wake {
            w();
        }
    }
    fn take_updates(&mut self) -> Result<Vec<DirectoryUpdate>, String> {
        Ok(std::mem::take(&mut self.pending))
    }
    fn set_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.wake = Some(wake);
    }
}
fn actor(worker: &mut Worker) {
    let scope = scope();
    worker.model.files.scope = Some(scope.clone());
    worker.files.install_browser_for_test(
        FileBrowser::subscribe(
            scope,
            "root".into(),
            || Ok(Box::new(EmptyReplica::default())),
            worker.request.clone(),
            FileTreePreferences::default(),
            Disclosure {
                expanded: vec![],
                save: Box::new(|_, _| Ok(())),
            },
            || {},
        )
        .unwrap(),
    );
    until(|| {
        worker.project_files();
        worker.model.files.tree.is_some() && worker.model.files.loading.is_none()
    });
}

#[test]
fn bootstrap_preference_failure_is_projected_without_replacing_tree_error() {
    let preferences = Preferences::start(|| Err("preference bootstrap refused".into())).unwrap();
    let local = preferences.local_state();
    until(|| matches!(preferences.take(), Some(Update::Error(_))));
    let mut worker = session::closing::tests::worker();
    *worker.local_preferences.lock().unwrap() = Some(local);
    worker.model.files.scope = Some(scope());
    worker.model.files.error = Some("tree observation failed".into());
    assert!(worker.project_files());
    assert_eq!(
        worker.model.files.error.as_deref(),
        Some("tree observation failed")
    );
    assert_eq!(
        worker.model.files.preferences_error.as_deref(),
        Some("preference bootstrap refused")
    );
    assert!(
        !worker.project_files(),
        "same error must not republish on every frame"
    );
}

#[test]
fn retryable_preference_recovery_clears_preferences_error_and_hydrates_file_tree() {
    let dir = tempfile::tempdir().unwrap();
    let original = store(&dir.path().join("client-state-v4.json"));
    let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = attempts.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap();
    let preferences = Preferences::start_with_local_retry_on(
        runtime.handle(),
        || Ok(Default::default()),
        move || {
            if count.fetch_add(1, Ordering::AcqRel) == 0 {
                Err("daemon management connect: external daemon is unavailable; this profile has no start authority".into())
            } else {
                Ok(original.clone())
            }
        },
    )
    .unwrap();
    until(|| matches!(preferences.take(), Some(Update::LocalLoaded(Ok(_)))));
    preferences.activate();
    until(|| matches!(preferences.take(), Some(Update::Error(_))));
    let local = preferences.local_state();
    let mut worker = session::closing::tests::worker();
    *worker.local_preferences.lock().unwrap() = Some(local.clone());
    worker.model.files.scope = Some(scope());
    assert!(worker.project_files());
    assert!(worker.model.files.preferences_error.is_some());

    local.retry_open();
    until(|| matches!(preferences.take(), Some(Update::Recovered(_))));
    assert!(worker.project_files());
    assert!(worker.model.files.preferences_error.is_none());
    assert!(local.file_tree().is_some());
}

#[test]
fn writer_failure_survives_actor_progress_and_keeps_exact_admission_diagnostic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client-state-v4.json");
    let original = store(&path);
    let preferences = Preferences::start(move || Ok(original)).unwrap();
    until(|| matches!(preferences.take(), Some(Update::Loaded(_))));
    let local = preferences.local_state();
    let mut worker = session::closing::tests::worker();
    *worker.local_preferences.lock().unwrap() = Some(local.clone());
    actor(&mut worker);
    std::fs::write(&path, b"corrupt input").unwrap();
    let expected = FileTreePreferences {
        field: Field::Modified,
        ..Default::default()
    };
    let request = |key| FilesIntent {
        scope: scope(),
        key,
        action: FilesAction::SetPreferences(Change::SortField(Field::Modified)),
    };
    worker.submit_files_intent(request(TreeProjectionKey::Node(FilesTreePath::Root)));
    worker.submit_files_intent(request(TreeProjectionKey::Node(
        FilesTreePath::entry("child").unwrap(),
    )));
    until(|| local.error().is_some());
    until(|| {
        worker.project_files();
        worker.model.files.preferences == expected
    });
    assert_eq!(
        worker.model.files.error.as_deref(),
        Some("File-tree preferences require the current root")
    );
    assert_eq!(worker.model.files.preferences_error, local.error());
    assert!(worker.model.files.preferences_error.is_some());
    assert_eq!(std::fs::read(path).unwrap(), b"corrupt input");
}

#[test]
fn runtime_rapid_preference_intents_compose_from_owner_and_reject_stale_targets() {
    let dir = tempfile::tempdir().unwrap();
    let original = store(&dir.path().join("client-state-v4.json"));
    let preferences = Preferences::start(move || Ok(original)).unwrap();
    until(|| matches!(preferences.take(), Some(Update::Loaded(_))));
    let local = preferences.local_state();
    let mut worker = session::closing::tests::worker();
    *worker.local_preferences.lock().unwrap() = Some(local.clone());
    actor(&mut worker);
    let (send, receive) = mpsc::sync_channel(16);
    worker.pane_intents = receive;
    let intent = |scope, key, change| {
        files::tree_command(FilesIntent {
            scope,
            key,
            action: FilesAction::SetPreferences(change),
        })
    };
    let root = TreeProjectionKey::Node(FilesTreePath::Root);
    for change in [
        Change::SortField(Field::Type),
        Change::ToggleDirection,
        Change::ToggleHidden,
        Change::ToggleHidden,
    ] {
        send.try_send(intent(scope(), root.clone(), change))
            .unwrap();
    }
    worker.pane_commands();
    let expected = FileTreePreferences {
        field: Field::Type,
        direction: Direction::Descending,
        show_hidden: true,
    };
    assert_eq!(local.file_tree(), Some(expected));
    until(|| {
        worker.project_files();
        worker.model.files.preferences == expected
    });
    let mut stale = scope();
    stale.incarnation += 1;
    send.try_send(intent(stale, root, Change::ToggleHidden))
        .unwrap();
    send.try_send(intent(
        scope(),
        TreeProjectionKey::Node(FilesTreePath::entry("foreign").unwrap()),
        Change::ToggleHidden,
    ))
    .unwrap();
    worker.pane_commands();
    assert_eq!(local.file_tree(), Some(expected));
    assert!(
        worker
            .model
            .files
            .error
            .as_ref()
            .unwrap()
            .contains("current root")
    );
}
