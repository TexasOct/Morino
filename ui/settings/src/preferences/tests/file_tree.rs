use std::sync::atomic::AtomicUsize;

use octarium_client_store::ClientPreferenceStore;
use octarium_domain::settings::file_tree::{
    FileTreePreferences, FileTreeSortDirection as Direction, FileTreeSortField as Field,
};

use super::*;

fn choice() -> FileTreePreferences {
    FileTreePreferences {
        field: Field::Type,
        direction: Direction::Descending,
        show_hidden: false,
    }
}

#[test]
fn file_tree_choices_wait_for_hydration_and_share_the_existing_preference_writer() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("client-state-v4.json"));
    store.apply_file_tree(choice()).unwrap();
    let original = store.clone();
    let (entered, blocked) = std_mpsc::channel();
    let (release, gate) = std_mpsc::channel();
    let worker = Preferences::start(move || {
        entered.send(()).unwrap();
        gate.recv().unwrap();
        Ok(original)
    })
    .unwrap();
    let local = worker.local_state();
    blocked.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(local.file_tree(), None);
    assert!(
        local
            .save_file_tree(FileTreePreferences::default())
            .is_err()
    );
    assert_eq!(store.load_file_tree().unwrap(), choice());
    release.send(()).unwrap();
    let mut selection = Selection::default();
    selection.apply(next(&worker), Some(&worker));
    assert_eq!(local.file_tree(), Some(choice()));
    let expected = FileTreePreferences {
        field: Field::Modified,
        ..choice()
    };
    local.save_file_tree(expected).unwrap();
    assert_eq!(
        local.file_tree(),
        Some(expected),
        "admitted choice need not await writer"
    );
    selection.select(AppearancePreference::Light, Some(&worker));
    selection.apply(next(&worker), Some(&worker));
    let document = store.load_document().unwrap();
    assert_eq!(document.file_tree, expected);
    assert_eq!(document.appearance, AppearancePreference::Light);
    assert!(local.error().is_none());
    drop(worker);
    let reopened = Preferences::start(move || Ok(store)).unwrap();
    assert!(matches!(next(&reopened), Update::Loaded(_)));
    assert_eq!(reopened.local_state().file_tree(), Some(expected));
}

#[test]
fn backend_identity_failure_reaches_nonconsuming_file_tree_hydration() {
    let dir = tempfile::tempdir().unwrap();
    let available = Arc::new(AtomicBool::new(true));
    let current = available.clone();
    let store = ClientPreferenceStore::remote(
        dir.path().join("client-state-v4.json"),
        BackendId::parse("settings-fixture").unwrap(),
        None,
        move || {
            if current.load(Ordering::Acquire) {
                Ok(RegistrySnapshot::default())
            } else {
                Err("captured backend unavailable".into())
            }
        },
    )
    .unwrap();
    available.store(false, Ordering::Release);
    let worker = Preferences::start(move || Ok(store)).unwrap();
    let local = worker.local_state();
    assert!(matches!(next(&worker), Update::Error(_)));
    assert!(
        local
            .error()
            .unwrap()
            .contains("captured backend unavailable")
    );
    assert!(local.file_tree().is_none());
    assert!(local.navigation().is_none());
    assert!(local.save_file_tree(choice()).is_err());
}

#[test]
fn full_or_disconnected_file_tree_queue_never_changes_the_effective_choice() {
    let (commands, mut receiver) = mpsc::channel(8);
    let local = LocalStateHandle {
        commands,
        state: Arc::new(Mutex::new(LocalState::default())),
        retry: None,
    };
    assert!(local.save_file_tree(choice()).is_err());
    assert!(receiver.try_recv().is_err());
    local.state.lock().unwrap().file_tree = Some(FileTreePreferences::default());
    for _ in 0..8 {
        local.save_file_tree(choice()).unwrap();
    }
    assert!(
        local
            .save_file_tree(FileTreePreferences::default())
            .is_err()
    );
    assert_eq!(local.file_tree(), Some(choice()));
    for _ in 0..8 {
        assert!(
            matches!(receiver.try_recv().unwrap(), Command::SaveFileTree(value) if value == choice())
        );
    }
    drop(receiver);
    assert!(
        local
            .save_file_tree(FileTreePreferences::default())
            .is_err()
    );
    assert_eq!(local.file_tree(), Some(choice()));
}

#[test]
fn refused_file_tree_write_retains_choice_and_original_bytes_and_reports_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client-state-v4.json");
    let store = store(&path);
    let worker = Preferences::start(move || Ok(store)).unwrap();
    assert!(matches!(next(&worker), Update::Loaded(_)));
    let local = worker.local_state();
    std::fs::write(&path, b"corrupt input").unwrap();
    local.save_file_tree(choice()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while local.error().is_none() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(4));
    }
    assert_eq!(local.file_tree(), Some(choice()));
    assert_eq!(std::fs::read(&path).unwrap(), b"corrupt input");
    assert!(
        worker.take().is_none(),
        "Files failure is not a settings-category success or failure"
    );
}

#[test]
fn retryable_opener_recovers_file_tree_and_clears_surface_error_on_retry() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("client-state-v4.json"));
    store.apply_file_tree(choice()).unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempt_count = attempts.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap();
    let worker = Preferences::start_with_local_retry_on(
        runtime.handle(),
        || Ok(SettingsPreferences::default()),
        move || {
            if attempt_count.fetch_add(1, Ordering::AcqRel) == 0 {
                Err("daemon management connect: external daemon is unavailable; this profile has no start authority".into())
            } else {
                Ok(store.clone())
            }
        },
    )
    .unwrap();
    let local = worker.local_state();
    let mut selection = Selection::default();
    selection.apply(next(&worker), Some(&worker));
    assert!(selection.local_loaded);
    worker.activate();
    selection.apply(next(&worker), Some(&worker));
    assert!(!selection.loaded);
    assert!(selection.surface_error().is_some());
    assert!(local.file_tree().is_none());
    assert!(local.error().is_some());

    local.retry_open();
    selection.apply(next(&worker), Some(&worker));
    assert!(selection.loaded);
    assert!(selection.surface_error().is_none());
    assert_eq!(local.file_tree(), Some(choice()));
    assert!(local.navigation().is_some());
    assert!(local.error().is_none());

    // Subsequent retries after hydration are no-ops.
    local.retry_open();
    assert_eq!(attempts.load(Ordering::Acquire), 2);
    let shutdown = worker.shutdown_handle();
    drop(worker);
    shutdown.wait().unwrap();
}

#[test]
fn retryable_opener_shutdown_preserves_bootstrap_error_without_blocking() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap();
    let worker = Preferences::start_with_local_retry_on(
        runtime.handle(),
        || Ok(SettingsPreferences::default()),
        || Err::<ClientPreferenceStore, _>("bootstrap unavailable".into()),
    )
    .unwrap();
    assert!(matches!(next(&worker), Update::LocalLoaded(Ok(_))));
    worker.activate();
    assert!(matches!(next(&worker), Update::Error(_)));
    let shutdown = worker.shutdown_handle();
    drop(worker);
    assert_eq!(shutdown.wait(), Err("bootstrap unavailable".into()));
}
