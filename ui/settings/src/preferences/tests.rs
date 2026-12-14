use octarium_api::{BackendId, snapshots::RegistrySnapshot};
use octarium_client_store::{
    ClientPreferenceCoordinator, ClientPreferenceStore, ClientPreferences,
};
use octarium_domain::settings::appearance::{AppearancePreference, ThemePreset};

use super::*;
use crate::selection::Selection;
use std::{sync::mpsc as std_mpsc, thread};

fn store(path: &std::path::Path) -> ClientPreferenceStore {
    ClientPreferenceStore::remote(
        path,
        BackendId::parse("settings-fixture").unwrap(),
        None,
        || {
            Ok(RegistrySnapshot {
                version: None,
                archived_projects: Default::default(),
                host_name: None,
                projects: vec![],
                workspaces: vec![],
                workspace_naming: Default::default(),
            })
        },
    )
    .unwrap()
}
fn next(worker: &Preferences) -> Update {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(update) = worker.take() {
            return update;
        }
        assert!(Instant::now() < deadline, "preference worker timed out");
        thread::sleep(Duration::from_millis(4));
    }
}
#[test]
fn offline_settings_are_consumed_before_any_online_opener_and_keep_early_choices() {
    use std::sync::atomic::AtomicUsize;
    let opens = Arc::new(AtomicUsize::new(0));
    let opened = opens.clone();
    let local = SettingsPreferences {
        appearance: AppearancePreference::Dark,
        theme_preset: ThemePreset::Amber,
        locale_override: Some("zh-CN".into()),
        ..Default::default()
    };
    let expected = local.clone();
    let worker = Preferences::start_with_local(
        move || Ok(local),
        move || {
            opened.fetch_add(1, Ordering::SeqCst);
            Err::<ClientPreferenceStore, _>("daemon offline".into())
        },
    )
    .unwrap();
    let mut selection = Selection::default();
    selection.apply(next(&worker), Some(&worker));
    assert_eq!(selection.state.preferences(), &expected);
    assert!(selection.local_loaded);
    assert!(!selection.loaded, "offline hydration must not admit writes");
    assert!(worker.local_state().navigation().is_none());
    thread::sleep(Duration::from_millis(30));
    assert_eq!(opens.load(Ordering::SeqCst), 0);
    selection.select(AppearancePreference::System, Some(&worker));
    assert!(selection.feedback(Category::Appearance).unsaved);
    assert!(selection.feedback(Category::Appearance).error.is_none());
    worker.activate();
    selection.apply(next(&worker), Some(&worker));
    assert_eq!(opens.load(Ordering::SeqCst), 1);
    assert_eq!(
        selection.state.preferences().appearance,
        AppearancePreference::System
    );
    assert_eq!(
        selection.state.preferences().theme_preset,
        ThemePreset::Amber
    );
    assert_eq!(selection.surface_error().as_deref(), Some("daemon offline"));
}

#[test]
fn staged_online_hydration_persists_early_choice_without_replacing_local_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("client-state-v4.json"));
    store
        .apply(&ClientPreferences::new(
            AppearancePreference::Dark,
            ThemePreset::Amber,
            Some("en-US".into()),
        ))
        .unwrap();
    let before = store.load_document().unwrap();
    let original = store.clone();
    let worker = Preferences::start_with_local(
        || {
            Ok(SettingsPreferences {
                appearance: AppearancePreference::Dark,
                theme_preset: ThemePreset::Amber,
                locale_override: Some("en-US".into()),
                ..Default::default()
            })
        },
        move || Ok(original),
    )
    .unwrap();
    let mut selection = Selection::default();
    // A choice made before the local read completes must survive both phases.
    selection.select(AppearancePreference::System, Some(&worker));
    selection.apply(next(&worker), Some(&worker));
    assert!(selection.local_loaded && !selection.loaded);
    assert_eq!(
        selection.state.preferences().appearance,
        AppearancePreference::System
    );
    assert_eq!(store.load_document().unwrap(), before);
    worker.activate();
    selection.apply(next(&worker), Some(&worker));
    assert!(selection.loaded && selection.feedback(Category::Appearance).unsaved);
    assert_eq!(
        selection.state.preferences().appearance,
        AppearancePreference::System
    );
    selection.apply(next(&worker), Some(&worker));
    assert!(!selection.feedback(Category::Appearance).unsaved);
    let mut expected = before;
    expected.appearance = AppearancePreference::System;
    assert_eq!(store.load_document().unwrap(), expected);
    worker.shutdown_handle().wait().unwrap();
}

#[test]
fn closing_before_local_activation_never_opens_the_daemon() {
    let worker = Preferences::start_with_local(
        || Ok(SettingsPreferences::default()),
        || -> Result<ClientPreferenceStore, String> {
            panic!("an unactivated preference worker must not connect")
        },
    )
    .unwrap();
    assert!(matches!(next(&worker), Update::LocalLoaded(Ok(_))));
    worker.shutdown_handle().wait().unwrap();
}

#[test]
fn local_hydration_does_not_consume_settings_update() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("client-state-v4.json"));
    let expected = store.load_document().unwrap();
    let worker = Preferences::start(move || Ok(store)).unwrap();
    let local = worker.local_state();
    assert!(matches!(next(&worker), Update::Loaded(_)));
    assert_eq!(
        local.navigation(),
        Some(LocalNavigation {
            active_workspace: expected.active_workspace,
            available_backends: expected
                .backends
                .into_iter()
                .map(|entry| entry.backend_id)
                .collect(),
        })
    );
    assert!(local.error().is_none());
}

#[test]
fn local_bootstrap_error_is_visible_without_stealing_settings_error() {
    let worker =
        Preferences::start(|| Err::<ClientPreferenceStore, _>("identity refused".into())).unwrap();
    let local = worker.local_state();
    assert!(matches!(next(&worker), Update::Error(_)));
    assert_eq!(local.error().as_deref(), Some("identity refused"));
    assert!(local.navigation().is_none());
}

#[test]
fn late_hydration_preserves_explicit_system_and_unrelated_fields_then_reloads() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("client-state-v4.json"));
    store
        .apply(&ClientPreferences::new(
            AppearancePreference::Dark,
            ThemePreset::Amber,
            Some("en-US".into()),
        ))
        .unwrap();
    let before = store.load_document().unwrap();
    let original = store.clone();
    let worker = Preferences::start(move || Ok(original)).unwrap();
    let mut selection = Selection::default();
    selection.select(AppearancePreference::System, Some(&worker));
    assert!(selection.feedback(Category::Appearance).error.is_none());
    selection.apply(next(&worker), Some(&worker));
    assert!(selection.loaded && selection.feedback(Category::Appearance).unsaved);
    assert_eq!(
        selection.state.preferences().appearance,
        AppearancePreference::System
    );
    assert_eq!(
        selection.state.preferences().theme_preset,
        ThemePreset::Amber
    );
    assert_eq!(
        selection.state.preferences().locale_override.as_deref(),
        Some("en-US")
    );
    selection.apply(next(&worker), Some(&worker));
    assert!(!selection.feedback(Category::Appearance).unsaved);
    let mut expected = before;
    expected.appearance = AppearancePreference::System;
    assert_eq!(store.load_document().unwrap(), expected);
    drop(worker);
}
#[test]
fn failed_write_is_visible_and_stale_success_does_not_clear_unsaved_choice() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("client-state-v4.json"));
    let worker = Preferences::start(move || Ok(store)).unwrap();
    let mut selection = Selection::default();
    selection.apply(next(&worker), Some(&worker));
    std::fs::write(dir.path().join("client-state-v4.json"), b"corrupt input").unwrap();
    selection.select(AppearancePreference::Light, Some(&worker));
    selection.apply(next(&worker), Some(&worker));
    assert!(selection.feedback(Category::Appearance).unsaved);
    assert!(selection.feedback(Category::Appearance).error.is_some());
    selection.apply(
        Update::Saved {
            category: Category::Appearance,
            revision: 0,
            submission: 0,
            result: Ok(()),
        },
        Some(&worker),
    );
    assert!(
        selection.feedback(Category::Appearance).unsaved
            && selection.feedback(Category::Appearance).error.is_some()
    );
    assert_eq!(
        std::fs::read(dir.path().join("client-state-v4.json")).unwrap(),
        b"corrupt input"
    );
}
#[test]
fn refused_hydration_never_schedules_defaults_and_closing_refuses_selection() {
    let worker =
        Preferences::start(|| Err::<ClientPreferenceStore, _>("backend identity refused".into()))
            .unwrap();
    let mut selection = Selection::default();
    selection.select(AppearancePreference::Dark, Some(&worker));
    selection.apply(next(&worker), Some(&worker));
    assert!(!selection.loaded);
    assert_eq!(
        selection.surface_error().as_deref(),
        Some("backend identity refused")
    );
    selection.state.set_closing(true);
    selection.select(AppearancePreference::Light, Some(&worker));
    assert_eq!(
        selection.state.preferences().appearance,
        AppearancePreference::Dark
    );
}
#[test]
fn finalization_uses_original_expired_deadline_without_renewal() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer =
        ClientPreferenceCoordinator::new(store(&dir.path().join("client-state-v4.json")));
    writer
        .schedule(ClientPreferences::new(
            AppearancePreference::Light,
            ThemePreset::Amber,
            None,
        ))
        .unwrap();
    let deadline = Instant::now() - Duration::from_millis(1);
    let mut finalization = writer.begin_finalization(deadline);
    assert_eq!(
        finalization.poll(),
        Some(octarium_client_store::ClientPreferenceFinalizeOutcome::TimedOut)
    );
    while !finalization.retirement_complete() {
        finalization.poll();
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        finalization.poll(),
        Some(octarium_client_store::ClientPreferenceFinalizeOutcome::TimedOut)
    );
}

#[test]
fn appearance_worker_preserves_nondefault_fonts_syntax_file_overrides_navigation_and_snapshot() {
    use octarium_client_store::{
        dock::{NavigatorMode, WorkspaceSnapshot},
        state::ClientStateV4,
    };
    use octarium_domain::{
        settings::{
            fonts::FontPreferences,
            syntax::{FileLanguageOverrides, SyntaxThemePreferences},
        },
        workspace::{
            ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceFileId, WorkspaceId,
        },
    };
    let dir = tempfile::tempdir().unwrap();
    let backend = BackendId::parse("settings-fixture").unwrap();
    let project = ProjectMetadata {
        id: ProjectId::from_persisted_path(&dir.path().join("daemon-only")).unwrap(),
        display_name: "Sentinel project".into(),
        description: Some("preserve description".into()),
    };
    let workspace = WorkspaceDefinition {
        id: WorkspaceId::new(),
        project_id: project.id.clone(),
        checkout: None,
        name: "Sentinel workspace".into(),
        session_ids: vec![],
    };
    let rows = RegistrySnapshot {
        version: None,
        archived_projects: Default::default(),
        host_name: None,
        projects: vec![project.clone()],
        workspaces: vec![workspace.clone()],
        workspace_naming: std::collections::HashMap::from([(
            workspace.id.clone(),
            octarium_domain::workspace::WorkspaceNaming::user(),
        )]),
    };
    let mut seed = ClientStateV4::new("migration-fixture".into(), backend.clone());
    seed.appearance = AppearancePreference::Dark;
    seed.theme_preset = ThemePreset::Amber;
    seed.locale_override = Some("en-US".into());
    seed.fonts = FontPreferences {
        unified: Some("Fixture Unified".into()),
        ui: Some("Fixture UI".into()),
        terminal: Some("Fixture Mono".into()),
        file: Some("Fixture File".into()),
        ..Default::default()
    };
    seed.syntax_themes = SyntaxThemePreferences {
        light: Some("fixture-light".into()),
        dark: Some("fixture-dark".into()),
    };
    seed.active_workspace = Some(octarium_api::WorkspaceKey {
        backend: backend.clone(),
        workspace: workspace.id.clone(),
    });
    seed.backends[0].project_order = vec![project.id.clone()];
    seed.backends[0].workspace_order = vec![workspace.id.clone()];
    let mut snapshot = WorkspaceSnapshot::for_workspace(workspace.id.clone(), project.id.as_path());
    snapshot.navigator_mode = NavigatorMode::Files;
    snapshot.navigator_width = 317.0;
    snapshot.navigator_visible = false;
    snapshot.files_panel_visible = true;
    snapshot.files_panel_width = 291.0;
    snapshot.expanded_paths = vec![WorkspaceFileId::new("src").unwrap()];
    seed.backends[0]
        .snapshots
        .insert(workspace.id.clone(), snapshot);
    let mut languages = FileLanguageOverrides::default();
    languages
        .set(
            WorkspaceFileId::new("src/sentinel.rs").unwrap(),
            Some("fixture-rust".into()),
        )
        .unwrap();
    seed.backends[0]
        .file_languages
        .insert(workspace.id.clone(), languages);
    let store = ClientPreferenceStore::remote(
        dir.path().join("client-state-v4.json"),
        backend,
        Some(seed),
        move || Ok(rows.clone()),
    )
    .unwrap();
    let mut expected = store.load_document().unwrap();
    let original = store.clone();
    let worker = Preferences::start(move || Ok(original)).unwrap();
    let mut selection = Selection::default();
    selection.select(AppearancePreference::Light, Some(&worker));
    selection.select(AppearancePreference::Dark, Some(&worker));
    selection.select(AppearancePreference::System, Some(&worker));
    selection.apply(next(&worker), Some(&worker));
    assert_eq!(selection.state.preferences().fonts, expected.fonts);
    assert_eq!(selection.state.preferences().syntax, expected.syntax_themes);
    assert!(
        selection.feedback(Category::Appearance).unsaved,
        "queue admission is not durability"
    );
    selection.apply(next(&worker), Some(&worker));
    assert!(!selection.feedback(Category::Appearance).unsaved);
    expected.appearance = AppearancePreference::System;
    assert_eq!(store.load_document().unwrap(), expected);
}

#[test]
fn full_command_queue_keeps_latest_explicit_intent_and_rejects_stale_success() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("client-state-v4.json"));
    let document = store.load_document().unwrap();
    let (release, wait) = std_mpsc::sync_channel(1);
    let worker = Preferences::start(move || {
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        Ok(store)
    })
    .unwrap();
    // Pause only the injected open operation. The actual bounded production
    // command queue is filled, not a second admission algorithm.
    for submission in 1..=8 {
        worker
            .save(
                Category::Appearance,
                submission,
                &SettingsPreferences::default(),
            )
            .unwrap();
    }
    let mut selection = Selection::default();
    selection.apply(
        Update::Loaded(SettingsPreferences {
            appearance: document.appearance,
            theme_preset: document.theme_preset,
            locale_override: document.locale_override,
            fonts: document.fonts,
            shortcuts: document.shortcuts,
            materials: document.materials,
            syntax: document.syntax_themes,
        }),
        None,
    );
    selection.select(AppearancePreference::Dark, Some(&worker));
    assert!(
        selection.feedback(Category::Appearance).unsaved
            && selection.feedback(Category::Appearance).error.is_some()
    );
    selection.select(AppearancePreference::System, Some(&worker));
    assert_eq!(
        selection.state.preferences().appearance,
        AppearancePreference::System
    );
    selection.apply(
        Update::Saved {
            category: Category::Appearance,
            revision: 0,
            submission: 1,
            result: Ok(()),
        },
        Some(&worker),
    );
    assert!(
        selection.feedback(Category::Appearance).unsaved
            && selection.feedback(Category::Appearance).error.is_some()
    );
    release.send(()).unwrap();
}

#[test]
fn actual_worker_drop_captures_one_deadline_before_blocked_bootstrap_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("client-state-v4.json"));
    let (release, wait) = std_mpsc::sync_channel(1);
    let worker = Preferences::start(move || {
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        Ok(store)
    })
    .unwrap();
    let deadline = worker.shutdown.deadline.clone();
    let stop = worker.shutdown.stop.clone();
    let before = Instant::now();
    drop(worker);
    let captured = deadline.lock().unwrap().unwrap();
    assert!(stop.load(Ordering::Acquire));
    assert!(captured >= before + Duration::from_secs(2));
    release.send(()).unwrap();
    thread::sleep(Duration::from_millis(30));
    assert_eq!(
        *deadline.lock().unwrap(),
        Some(captured),
        "bootstrap/retirement must not renew Drop's absolute deadline"
    );
}

#[test]
fn shutdown_wait_preserves_admitted_patch_before_coalescing_and_reports_bootstrap_failure() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir.path().join("client-state-v4.json"));
    let original = store.clone();
    let worker = Preferences::start(move || Ok(original)).unwrap();
    assert!(matches!(next(&worker), Update::Loaded(_)));
    let preferences = SettingsPreferences {
        appearance: AppearancePreference::Light,
        ..SettingsPreferences::default()
    };
    worker.save(Category::Appearance, 1, &preferences).unwrap();
    let shutdown = worker.shutdown_handle();
    drop(worker); // No 300 ms debounce or sleep before executable exit.
    shutdown.wait().unwrap();
    assert_eq!(
        store.load_document().unwrap().appearance,
        AppearancePreference::Light
    );
    let deadline = *shutdown.deadline.lock().unwrap();
    shutdown.wait().unwrap();
    assert_eq!(*shutdown.deadline.lock().unwrap(), deadline);

    let worker =
        Preferences::start(|| Err::<ClientPreferenceStore, _>("bootstrap identity refused".into()))
            .unwrap();
    let shutdown = worker.shutdown_handle();
    drop(worker);
    assert_eq!(shutdown.wait(), Err("bootstrap identity refused".into()));
}

#[test]
fn failed_write_explicit_flush_persists_same_submission_and_clears_save_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client-state-v4.json");
    let store = store(&path);
    let original_bytes = std::fs::read(&path).unwrap();
    let mut expected = store.load_document().unwrap();
    let original = store.clone();
    let worker = Preferences::start(move || Ok(original)).unwrap();
    let mut selection = Selection::default();
    selection.apply(next(&worker), Some(&worker));
    std::fs::write(&path, b"corrupt owned fixture").unwrap();
    selection.select(AppearancePreference::Light, Some(&worker));
    let failure = next(&worker);
    let (submission, revision) = match &failure {
        Update::Saved {
            category: Category::Appearance,
            submission,
            revision,
            result: Err(_),
        } => (*submission, *revision),
        _ => panic!("expected original appearance failure receipt"),
    };
    assert!(
        matches!(&failure, Update::Saved { submission: failed, result: Err(_), .. } if *failed == submission)
    );
    selection.apply(failure, Some(&worker));
    assert!(
        selection.feedback(Category::Appearance).unsaved
            && selection.feedback(Category::Appearance).error.is_some()
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"corrupt owned fixture");
    std::fs::write(&path, original_bytes).unwrap();
    // No new Save/schedule: the original coordinator retries its retained
    // payload/revision only because the user explicitly requests Flush.
    worker.flush(Category::Appearance, submission).unwrap();
    let persisted = next(&worker);
    assert!(
        matches!(&persisted, Update::Saved { category: Category::Appearance, submission: saved, revision: saved_revision, result: Ok(()) } if *saved == submission && *saved_revision == revision)
    );
    selection.apply(persisted, Some(&worker));
    assert!(!selection.feedback(Category::Appearance).unsaved);
    assert!(selection.feedback(Category::Appearance).error.is_none());
    expected.appearance = AppearancePreference::Light;
    assert_eq!(store.load_document().unwrap(), expected);
}

#[test]
fn old_failed_submission_flush_success_cannot_clear_new_unadmitted_choice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client-state-v4.json");
    let store = store(&path);
    let original_bytes = std::fs::read(&path).unwrap();
    let original = store.clone();
    let worker = Preferences::start(move || Ok(original)).unwrap();
    let mut selection = Selection::default();
    selection.apply(next(&worker), Some(&worker));
    std::fs::write(&path, b"corrupt owned fixture").unwrap();
    selection.select(AppearancePreference::Light, Some(&worker));
    let failure = next(&worker);
    let failed_submission = match &failure {
        Update::Saved {
            category: Category::Appearance,
            submission,
            result: Err(_),
            ..
        } => *submission,
        _ => panic!("expected original appearance failure receipt"),
    };
    selection.apply(failure, Some(&worker));
    assert!(
        selection.feedback(Category::Appearance).unsaved
            && selection.feedback(Category::Appearance).error.is_some()
    );
    // A newer explicit choice advances the UI intent even when admission is
    // unavailable. The old original writer still owns only the Light payload.
    selection.select(AppearancePreference::Dark, None);
    let admission_error = selection.feedback(Category::Appearance).error.clone();
    assert!(admission_error.is_some());
    assert!(selection.feedback(Category::Appearance).unsaved);
    std::fs::write(&path, original_bytes).unwrap();
    worker
        .flush(Category::Appearance, failed_submission)
        .unwrap();
    let persisted = next(&worker);
    assert!(
        matches!(&persisted, Update::Saved { submission, result: Ok(()), .. } if *submission == failed_submission)
    );
    selection.apply(persisted, Some(&worker));
    assert_eq!(
        store.load_document().unwrap().appearance,
        AppearancePreference::Light
    );
    assert_eq!(
        selection.state.preferences().appearance,
        AppearancePreference::Dark
    );
    assert!(selection.feedback(Category::Appearance).unsaved);
    assert_eq!(
        selection.feedback(Category::Appearance).error,
        admission_error
    );
}

#[test]
fn shutdown_completion_survives_expiry_and_missing_receipt_does_not_renew_deadline() {
    let deadline = Instant::now() - Duration::from_millis(1);
    let shutdown = PreferenceShutdown {
        stop: Arc::new(AtomicBool::new(false)),
        deadline: Arc::new(Mutex::new(Some(deadline))),
        wake: Arc::new(Notify::new()),
        completion: Arc::new((Mutex::new(Some(Ok(()))), Condvar::new())),
    };
    assert_eq!(shutdown.wait(), Ok(()));
    *shutdown.completion.0.lock().unwrap() = Some(Err("original write failed".into()));
    assert_eq!(shutdown.wait(), Err("original write failed".into()));
    *shutdown.completion.0.lock().unwrap() = None;
    assert_eq!(
        shutdown.wait(),
        Err("Client preference shutdown timed out".into())
    );
    assert_eq!(*shutdown.deadline.lock().unwrap(), Some(deadline));
}

mod categories;
mod file_tree;
