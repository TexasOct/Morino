//! Live client-preference persistence tests.
//!
//! These exercise the real write path: an activated `(backend-state-v1,
//! client-state-v4)` pair is migrated, the client store loads it, applies an
//! appearance/theme/locale change, and atomically replaces the same client
//! document. The legacy v3 document and the backend document must stay
//! untouched, and an invalid client document must never partially hydrate.

use std::{fs, time::Duration};

use octarium_api::BackendId;
use octarium_domain::settings::appearance::{AppearancePreference, ThemePreset};
use tempfile::tempdir;

use super::*;
use crate::persistence::{
    ClientPreferenceError, ClientPreferenceStore, ClientPreferences, DraftStore, MigrationOutcome,
    MigrationRequest, SplitStorePaths, UiMetadataStore, migrate, paths_for_metadata_store,
};

fn backend_id() -> BackendId {
    BackendId::parse("local-client-store").unwrap()
}

#[test]
fn materials_default_on_old_documents_coalesce_and_preserve_other_state() {
    use octarium_domain::settings::{
        fonts::FontPreferences,
        material::{MaterialIntensity, MaterialPreferences},
    };

    use crate::persistence::ClientPreferenceCoordinator;
    let dir = tempdir().unwrap();
    let (store, paths, client_path, legacy) = activated(dir.path());
    let backend_before = fs::read(paths.backend_state_path("gen-one")).unwrap();
    let legacy_before = fs::read(&legacy).unwrap();
    let mut json: serde_json::Value =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("materials");
    fs::write(&client_path, serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(
        store.load_materials().unwrap(),
        MaterialPreferences::default()
    );
    let before = store.load_document().unwrap();
    let mut writer = ClientPreferenceCoordinator::new(store.clone());
    let materials = MaterialPreferences {
        enabled: false,
        intensity: MaterialIntensity::new(88).unwrap(),
    };
    writer.schedule_materials(materials).unwrap();
    let fonts = FontPreferences {
        unified: Some("Shared".into()),
        ..Default::default()
    };
    writer.schedule_fonts(fonts.clone()).unwrap();
    writer
        .schedule(ClientPreferences::new(
            AppearancePreference::Dark,
            ThemePreset::Violet,
            Some("zh-CN".into()),
        ))
        .unwrap();
    writer.flush(Duration::from_secs(2)).unwrap();
    let mut expected = before;
    expected.materials = materials;
    expected.fonts = fonts;
    expected.appearance = AppearancePreference::Dark;
    expected.theme_preset = ThemePreset::Violet;
    expected.locale_override = Some("zh-CN".into());
    assert_eq!(store.load_document().unwrap(), expected);
    // Reverse order, including an explicit default reset, retains every other field.
    writer
        .schedule(ClientPreferences::new(
            AppearancePreference::Light,
            ThemePreset::Blue,
            None,
        ))
        .unwrap();
    writer
        .schedule_materials(MaterialPreferences::default())
        .unwrap();
    writer.shutdown(Duration::from_secs(2)).unwrap();
    expected.materials = MaterialPreferences::default();
    expected.appearance = AppearancePreference::Light;
    expected.theme_preset = ThemePreset::Blue;
    expected.locale_override = None;
    assert_eq!(store.load_document().unwrap(), expected);
    assert_eq!(
        fs::read(paths.backend_state_path("gen-one")).unwrap(),
        backend_before
    );
    assert_eq!(fs::read(legacy).unwrap(), legacy_before);
    // Malformed typed choices fail validated hydration, never repair existing bytes.
    json["materials"] = serde_json::json!({"enabled": true, "intensity": "invalid"});
    let invalid = serde_json::to_vec(&json).unwrap();
    fs::write(&client_path, &invalid).unwrap();
    assert!(store.load_materials().is_err());
    assert!(store.apply_materials(materials).is_err());
    assert_eq!(fs::read(client_path).unwrap(), invalid);
}

#[test]
fn fonts_default_on_old_documents_and_coalesce_without_erasing_other_preferences() {
    use octarium_domain::settings::fonts::{FontPreferences, FontTarget};

    use crate::persistence::ClientPreferenceCoordinator;
    let dir = tempdir().unwrap();
    let (store, paths, client_path, legacy) = activated(dir.path());
    let backend_before = fs::read(paths.backend_state_path("gen-one")).unwrap();
    let legacy_before = fs::read(&legacy).unwrap();
    let mut json: serde_json::Value =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("fonts");
    fs::write(&client_path, serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(store.load_fonts().unwrap(), FontPreferences::default());
    let mut fonts = FontPreferences {
        unified: Some("Shared".into()),
        file: Some("Code".into()),
        ..Default::default()
    };
    let mut writer = ClientPreferenceCoordinator::new(store.clone());
    writer.schedule_fonts(fonts.clone()).unwrap();
    writer
        .schedule(ClientPreferences::new(
            AppearancePreference::Dark,
            ThemePreset::Violet,
            Some("zh-CN".into()),
        ))
        .unwrap();
    writer.flush(Duration::from_secs(2)).unwrap();
    assert_eq!(store.load_fonts().unwrap(), fonts);
    assert_eq!(store.load().unwrap().appearance, AppearancePreference::Dark);
    fonts.set(FontTarget::Terminal, Some("Terminal".into()));
    fonts.terminal_font_size = Some(18);
    fonts.terminal_line_height_scale =
        octarium_domain::settings::fonts::TerminalLineHeight::new(1.25);
    writer
        .schedule(ClientPreferences::new(
            AppearancePreference::Light,
            ThemePreset::Blue,
            None,
        ))
        .unwrap();
    writer.schedule_fonts(fonts.clone()).unwrap();
    writer.flush(Duration::from_secs(2)).unwrap();
    assert_eq!(store.load_fonts().unwrap(), fonts);
    assert_eq!(store.load().unwrap().theme_preset, ThemePreset::Blue);
    writer.schedule_fonts(FontPreferences::default()).unwrap();
    writer.shutdown(Duration::from_secs(2)).unwrap();
    assert_eq!(store.load_fonts().unwrap(), FontPreferences::default());
    assert_eq!(
        fs::read(paths.backend_state_path("gen-one")).unwrap(),
        backend_before
    );
    assert_eq!(fs::read(legacy).unwrap(), legacy_before);
}

#[test]
fn shortcut_patches_coalesce_reset_and_preserve_unrelated_preferences() {
    use octarium_domain::settings::shortcuts::{Platform, Shortcut, ShortcutOverride};

    use crate::persistence::ClientPreferenceCoordinator;
    let dir = tempdir().unwrap();
    let (store, _, client_path, _) = activated(dir.path());
    let mut json: serde_json::Value =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("shortcuts");
    fs::write(&client_path, serde_json::to_vec(&json).unwrap()).unwrap();
    let platform = Platform::current();
    let default = if platform == Platform::MacOs {
        "cmd-enter"
    } else {
        "ctrl-enter"
    };
    assert_eq!(
        store
            .load_shortcuts()
            .unwrap()
            .stroke(Shortcut::ComposerSend, platform),
        Some(default)
    );
    let mut writer = ClientPreferenceCoordinator::new(store.clone());
    writer
        .schedule_shortcut_patch([(Shortcut::ComposerSend, Some(ShortcutOverride::Unbound))].into())
        .unwrap();
    writer
        .schedule_shortcut_patch(
            [(Shortcut::ToggleInspector, Some(ShortcutOverride::Unbound))].into(),
        )
        .unwrap();
    writer
        .schedule(ClientPreferences::new(
            AppearancePreference::Dark,
            ThemePreset::Violet,
            None,
        ))
        .unwrap();
    writer.flush(Duration::from_secs(2)).unwrap();
    let saved = store.load_shortcuts().unwrap();
    assert_eq!(saved.stroke(Shortcut::ComposerSend, platform), None);
    assert_eq!(saved.stroke(Shortcut::ToggleInspector, platform), None);
    writer
        .schedule_shortcut_patch([(Shortcut::ComposerSend, None)].into())
        .unwrap();
    writer.shutdown(Duration::from_secs(2)).unwrap();
    let saved = store.load_shortcuts().unwrap();
    assert_eq!(
        saved.stroke(Shortcut::ComposerSend, platform),
        Some(default)
    );
    assert_eq!(saved.stroke(Shortcut::ToggleInspector, platform), None);
    assert_eq!(store.load().unwrap().appearance, AppearancePreference::Dark);
    let before = fs::read(&client_path).unwrap();
    assert_eq!(
        store.apply_shortcut_patch(
            [(
                Shortcut::ComposerSend,
                Some(ShortcutOverride::Bound("enter".into()))
            )]
            .into()
        ),
        Err(ClientPreferenceError::Client(
            crate::persistence::ClientStateError::InvalidShortcuts
        ))
    );
    assert_eq!(fs::read(client_path).unwrap(), before);
}

#[test]
fn invalid_font_patch_preserves_the_activated_document() {
    use octarium_domain::settings::fonts::FontPreferences;
    let dir = tempdir().unwrap();
    let (store, _, client_path, _) = activated(dir.path());
    let before = fs::read(&client_path).unwrap();
    assert_eq!(
        store.apply_fonts(FontPreferences {
            ui: Some("invalid\nfont".into()),
            ..Default::default()
        }),
        Err(ClientPreferenceError::Client(
            crate::persistence::ClientStateError::InvalidFont
        ))
    );
    assert_eq!(fs::read(&client_path).unwrap(), before);
}

fn await_client_flush(receipt: &mut crate::persistence::ClientFlushReceipt) -> Result<u64, String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(result) = receipt.try_poll() {
            return result;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "original client flush did not settle"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn captured_client_removal_expired_original_deadline_never_writes_or_replays() {
    use crate::persistence::{
        CapturedClientWorkspaceRemoval, ClientPreferenceCoordinator, ClientWorkspaceRemoval,
    };
    let dir = tempdir().unwrap();
    let (source, a, project) = rich_v3(dir.path());
    let metadata = UiMetadataStore::new(dir.path().join("expired-captured.json"));
    metadata.save(&source).unwrap();
    let paths = paths_for_metadata_store(&metadata);
    let registry = crate::workspaces::api::WorkspaceRegistryAdapter::migrate_and_open(
        &metadata,
        &DraftStore::for_metadata_path(metadata.path()),
        "expired-captured",
        backend_id(),
    )
    .unwrap();
    let before = fs::read(paths.client_state_path("expired-captured")).unwrap();
    let mut writer = ClientPreferenceCoordinator::new(open_paired_client_store(
        paths.clone(),
        "expired-captured",
    ));
    let deadline = std::time::Instant::now();
    let mut receipt = writer
        .schedule_captured_workspace_removal(CapturedClientWorkspaceRemoval {
            removal: ClientWorkspaceRemoval {
                backend_id: backend_id(),
                workspaces: vec![a],
                projects: vec![project],
            },
            authority: registry.capture_release_authority().unwrap(),
            deadline,
            before_write: None,
        })
        .unwrap();
    let first = receipt.try_poll().unwrap();
    assert!(first.as_ref().unwrap_err().contains("deadline exceeded"));
    writer.flush(Duration::from_secs(2)).unwrap();
    assert_eq!(
        fs::read(paths.client_state_path("expired-captured")).unwrap(),
        before
    );
    assert_eq!(receipt.try_poll(), Some(first));
    writer.shutdown(Duration::from_secs(2)).unwrap();
}

#[test]
#[cfg(unix)]
fn captured_client_removal_real_write_failure_is_sticky_through_unrelated_success() {
    use std::os::unix::fs::PermissionsExt;

    use crate::persistence::{
        CapturedClientWorkspaceRemoval, ClientPreferenceCoordinator, ClientWorkspaceRemoval,
    };
    let dir = tempdir().unwrap();
    let (source, a, project) = rich_v3(dir.path());
    let metadata = UiMetadataStore::new(dir.path().join("write-captured.json"));
    metadata.save(&source).unwrap();
    let paths = paths_for_metadata_store(&metadata);
    let registry = crate::workspaces::api::WorkspaceRegistryAdapter::migrate_and_open(
        &metadata,
        &DraftStore::for_metadata_path(metadata.path()),
        "write-captured",
        backend_id(),
    )
    .unwrap();
    let path = paths.client_state_path("write-captured");
    let before = fs::read(&path).unwrap();
    let parent = path.parent().unwrap();
    let original_permissions = fs::metadata(parent).unwrap().permissions();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o555)).unwrap();
    let mut writer =
        ClientPreferenceCoordinator::new(open_paired_client_store(paths.clone(), "write-captured"));
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let mut receipt = writer
        .schedule_captured_workspace_removal(CapturedClientWorkspaceRemoval {
            removal: ClientWorkspaceRemoval {
                backend_id: backend_id(),
                workspaces: vec![a],
                projects: vec![project],
            },
            authority: registry.capture_release_authority().unwrap(),
            deadline,
            before_write: None,
        })
        .unwrap();
    let result = loop {
        if let Some(result) = receipt.try_poll() {
            break result;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    };
    // Restore before any assertion may unwind, retaining real TempDir disposal.
    fs::set_permissions(parent, original_permissions).unwrap();
    assert!(result.is_err());
    assert!(receipt.effect_uncertain());
    assert_eq!(fs::read(&path).unwrap(), before);
    let preferences = ClientPreferences::new(AppearancePreference::Light, ThemePreset::Amber, None);
    writer.schedule(preferences).unwrap();
    writer.flush(Duration::from_secs(2)).unwrap();
    assert_eq!(receipt.try_poll(), Some(result));
    let after: crate::persistence::ClientStateV4 =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let before: crate::persistence::ClientStateV4 = serde_json::from_slice(&before).unwrap();
    assert_eq!(after.backends, before.backends);
    writer.shutdown(Duration::from_secs(2)).unwrap();
}

#[test]
fn captured_client_removal_original_receipt_refuses_real_mutation_without_replay() {
    use crate::persistence::{
        CapturedClientWorkspaceRemoval, ClientPreferenceCoordinator, ClientWorkspaceRemoval,
    };
    for selected_target in [true, false] {
        for mutation in 0..4 {
            let dir = tempdir().unwrap();
            let (mut source, a, project) = rich_v3(dir.path());
            let root_b = dir.path().join("unrelated-b");
            fs::create_dir(&root_b).unwrap();
            let b = add_project(
                &mut source,
                octarium_domain::workspace::ProjectMetadata {
                    id: ProjectId::from_persisted_path(&root_b.canonicalize().unwrap()).unwrap(),
                    display_name: "B retained".into(),
                    description: None,
                },
                "Default",
            );
            source.active_workspace = Some(if selected_target {
                a.clone()
            } else {
                b.clone()
            });
            let metadata = UiMetadataStore::new(dir.path().join("captured.json"));
            metadata.save(&source).unwrap();
            let paths = paths_for_metadata_store(&metadata);
            let registry = crate::workspaces::api::WorkspaceRegistryAdapter::migrate_and_open(
                &metadata,
                &DraftStore::for_metadata_path(metadata.path()),
                "captured",
                backend_id(),
            )
            .unwrap();
            let authority = registry.capture_release_authority().unwrap();
            let store = open_paired_client_store(paths.clone(), "captured");
            let mut writer =
                ClientPreferenceCoordinator::with_debounce(store.clone(), Duration::from_secs(30));
            let service =
                crate::files::WorkspaceService::for_workspace(dir.path(), a.clone()).unwrap();
            writer
                .schedule_file_language(
                    file_language_patch(&store, &a, &service, "keep.rs", Some("rust".into()))
                        .unwrap(),
                )
                .unwrap();
            writer.flush(Duration::from_secs(2)).unwrap();
            let before = fs::read(paths.client_state_path("captured")).unwrap();
            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let (resume_tx, resume_rx) = std::sync::mpsc::channel();
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            let mut receipt = writer
                .schedule_captured_workspace_removal(CapturedClientWorkspaceRemoval {
                    removal: ClientWorkspaceRemoval {
                        backend_id: backend_id(),
                        workspaces: vec![a.clone()],
                        projects: vec![project.clone()],
                    },
                    authority: authority.clone(),
                    deadline,
                    before_write: Some(std::sync::Arc::new(std::sync::Mutex::new((
                        entered_tx, resume_rx,
                    )))),
                })
                .unwrap();
            entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let original = authority.workspaces[&a].clone();
            if mutation == 2 {
                let mut replacement = original.clone();
                replacement
                    .session_ids
                    .push(octarium_domain::SessionId::new("replacement-owned"));
                registry.update_workspace(replacement).unwrap();
            } else if mutation != 3 {
                let naming = registry.workspace_naming(&original.id).unwrap();
                registry
                    .rename_workspace(
                        &original.id,
                        naming.revision,
                        "Actual concurrent rename".into(),
                    )
                    .unwrap();
                if mutation == 1 {
                    registry
                        .rename_workspace(&original.id, naming.revision + 1, original.name)
                        .unwrap();
                }
            }
            // Mutation precedes this actual store gate: no split→adapter inversion.
            let guard = crate::persistence::SPLIT_STORE_WRITE_LOCK.write().unwrap();
            resume_tx.send(()).unwrap();
            assert!(receipt.try_poll().is_none());
            drop(guard);
            let result = loop {
                if let Some(result) = receipt.try_poll() {
                    break result;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            };
            if mutation == 3 {
                assert_eq!(result, Ok(receipt.revision()));
                let after: crate::persistence::ClientStateV4 =
                    serde_json::from_slice(&fs::read(paths.client_state_path("captured")).unwrap())
                        .unwrap();
                assert!(!after.backends[0].workspace_order.contains(&a));
                assert!(!after.backends[0].snapshots.contains_key(&a));
                assert!(!after.backends[0].file_languages.contains_key(&a));
                let before: crate::persistence::ClientStateV4 =
                    serde_json::from_slice(&before).unwrap();
                assert_eq!(
                    after.backends[0].snapshots.get(&b),
                    before.backends[0].snapshots.get(&b)
                );
                assert_eq!(
                    after.backends[0].file_languages.get(&b),
                    before.backends[0].file_languages.get(&b)
                );
                assert!(after.backends[0].workspace_order.contains(&b));
                assert_eq!(
                    after.active_workspace,
                    if selected_target {
                        None
                    } else {
                        before.active_workspace
                    }
                );
            } else {
                assert!(result.as_ref().unwrap_err().contains("authority changed"));
                assert!(!receipt.effect_uncertain());
                assert_eq!(
                    fs::read(paths.client_state_path("captured")).unwrap(),
                    before
                );
                let prefs =
                    ClientPreferences::new(AppearancePreference::Light, ThemePreset::Amber, None);
                writer.schedule(prefs).unwrap();
                writer.flush(Duration::from_secs(2)).unwrap();
                assert_eq!(receipt.try_poll(), Some(result));
                let after: crate::persistence::ClientStateV4 =
                    serde_json::from_slice(&fs::read(paths.client_state_path("captured")).unwrap())
                        .unwrap();
                let before: crate::persistence::ClientStateV4 =
                    serde_json::from_slice(&before).unwrap();
                assert_eq!(after.backends, before.backends);
            }
            writer.shutdown(Duration::from_secs(2)).unwrap();
        }
    }
}

#[test]
fn scoped_removal_flush_prunes_only_affected_refs_before_registry_deletion() {
    use octarium_domain::workspace::ProjectMetadata;

    use crate::persistence::{ClientPreferenceCoordinator, ClientStateV4, ClientWorkspaceRemoval};
    let dir = tempdir().unwrap();
    let (mut source, a, project_a) = rich_v3(dir.path());
    let root_b = dir.path().join("unrelated-b");
    fs::create_dir(&root_b).unwrap();
    let b = add_project(
        &mut source,
        ProjectMetadata {
            id: ProjectId::from_persisted_path(&root_b.canonicalize().unwrap()).unwrap(),
            display_name: "Unrelated B".into(),
            description: None,
        },
        "Default",
    );
    let metadata = UiMetadataStore::new(dir.path().join("removal.json"));
    metadata.save(&source).unwrap();
    let paths = paths_for_metadata_store(&metadata);
    migrate(MigrationRequest {
        metadata_store: &metadata,
        draft_store: &DraftStore::for_metadata_path(metadata.path()),
        paths: paths.clone(),
        generation: "removal".into(),
        backend_id: backend_id(),
    })
    .unwrap();
    let store = open_paired_client_store(paths.clone(), "removal");
    let mut writer =
        ClientPreferenceCoordinator::with_debounce(store.clone(), Duration::from_secs(30));
    for (id, root) in [(&a, dir.path()), (&b, root_b.as_path())] {
        let service = crate::files::WorkspaceService::for_workspace(root, id.clone()).unwrap();
        writer
            .schedule_file_language(
                file_language_patch(&store, id, &service, "retained.rs", Some("rust".into()))
                    .unwrap(),
            )
            .unwrap();
    }
    writer.flush(Duration::from_secs(2)).unwrap();
    let client_path = paths.client_state_path("removal");
    let before: ClientStateV4 = serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    let backend_before = fs::read(paths.backend_state_path("removal")).unwrap();
    let rollback = fs::read(metadata.path()).unwrap();
    let preferences = ClientPreferences::new(AppearancePreference::Light, ThemePreset::Amber, None);
    writer.schedule(preferences.clone()).unwrap();
    let revision = writer
        .schedule_workspace_removal(ClientWorkspaceRemoval {
            backend_id: backend_id(),
            workspaces: vec![a.clone()],
            projects: vec![project_a.clone()],
        })
        .unwrap();
    let guard = crate::persistence::SPLIT_STORE_WRITE_LOCK.write().unwrap();
    let mut receipt = writer.begin_flush().unwrap();
    assert_eq!(receipt.revision(), revision);
    assert!(
        receipt.try_poll().is_none(),
        "pending flush cannot count as durable removal"
    );
    drop(guard);
    assert_eq!(await_client_flush(&mut receipt).unwrap(), revision);
    assert_eq!(
        receipt.try_poll(),
        Some(Ok(revision)),
        "duplicate observer reads remain stable"
    );
    assert_eq!(
        fs::read(paths.backend_state_path("removal")).unwrap(),
        backend_before
    );
    let after: ClientStateV4 = serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    let entry = &after.backends[0];
    assert!(!entry.workspace_order.contains(&a));
    assert!(!entry.project_order.contains(&project_a));
    assert!(!entry.snapshots.contains_key(&a));
    assert!(!entry.file_languages.contains_key(&a));
    assert_eq!(
        entry.snapshots.get(&b),
        before.backends[0].snapshots.get(&b)
    );
    assert_eq!(
        entry.file_languages.get(&b),
        before.backends[0].file_languages.get(&b)
    );
    assert_eq!(after.active_workspace, None);
    assert_eq!(store.load().unwrap(), preferences);
    assert_eq!(after.syntax_themes, before.syntax_themes);
    let registry = crate::workspaces::api::WorkspaceRegistryAdapter::open_published(
        paths.clone(),
        "removal",
        backend_id(),
    )
    .unwrap();
    registry.remove_workspace(&a).unwrap();
    registry.remove_project(&project_a).unwrap();
    assert_eq!(store.load().unwrap(), preferences);
    writer
        .schedule_workspace_removal(ClientWorkspaceRemoval {
            backend_id: backend_id(),
            workspaces: vec![a],
            projects: vec![project_a],
        })
        .unwrap();
    await_client_flush(&mut writer.begin_flush().unwrap()).unwrap();
    assert_eq!(fs::read(metadata.path()).unwrap(), rollback);
    writer.shutdown(Duration::from_secs(2)).unwrap();
}

#[test]
fn failed_removal_flush_retains_pending_patch_and_original_failure_receipt() {
    use crate::persistence::{ClientPreferenceCoordinator, ClientWorkspaceRemoval};
    let dir = tempdir().unwrap();
    let (store, paths, client, legacy) = activated(dir.path());
    let original = fs::read(&client).unwrap();
    let backend = fs::read(paths.backend_state_path("gen-one")).unwrap();
    let rollback = fs::read(&legacy).unwrap();
    let mut writer =
        ClientPreferenceCoordinator::with_debounce(store.clone(), Duration::from_secs(30));
    let revision = writer
        .schedule_workspace_removal(ClientWorkspaceRemoval {
            backend_id: backend_id(),
            workspaces: vec![WorkspaceId::parse("ws-one").unwrap()],
            projects: Vec::new(),
        })
        .unwrap();
    fs::write(&client, b"invalid original document").unwrap();
    let mut rejected = writer.begin_flush().unwrap();
    let failure = await_client_flush(&mut rejected).unwrap_err();
    assert_eq!(fs::read(&client).unwrap(), b"invalid original document");
    assert_eq!(
        fs::read(paths.backend_state_path("gen-one")).unwrap(),
        backend
    );
    fs::write(&client, original).unwrap();
    let mut retry = writer.begin_flush().unwrap();
    assert_eq!(await_client_flush(&mut retry).unwrap(), revision);
    assert_eq!(
        rejected.try_poll(),
        Some(Err(failure)),
        "later retry cannot revive an earlier failure"
    );
    assert_eq!(fs::read(&legacy).unwrap(), rollback);
    assert_eq!(
        fs::read(paths.backend_state_path("gen-one")).unwrap(),
        backend
    );
    store.load().unwrap();
    writer.shutdown(Duration::from_secs(2)).unwrap();
}

/// Activate a generation beside a temp metadata path and return its store, the
/// split paths, the client-state path and the legacy document path.
fn activated(
    dir: &std::path::Path,
) -> (
    ClientPreferenceStore,
    SplitStorePaths,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let metadata = dir.join("ui-metadata.json");
    let store = UiMetadataStore::new(&metadata);
    let (source, _, _) = rich_v3(dir);
    store.save(&source).unwrap();
    let paths = paths_for_metadata_store(&store);
    let drafts = DraftStore::for_metadata_path(&metadata);
    let outcome = migrate(MigrationRequest {
        metadata_store: &store,
        draft_store: &drafts,
        paths: paths.clone(),
        generation: "gen-one".into(),
        backend_id: backend_id(),
    })
    .unwrap();
    let MigrationOutcome::Activated(_) = outcome else {
        panic!("first migration must activate");
    };
    let client_path = paths.client_state_path("gen-one");
    (
        open_paired_client_store(paths.clone(), "gen-one"),
        paths,
        client_path,
        metadata,
    )
}

/// A v3 document with a project, workspace and selection so migration produces
/// a registry the client store can validate against.
/// Registers a project and its first workspace, the pair the guided creation
/// page produces once its first prompt resolves the workspace name.
fn add_project(
    state: &mut UiStateV3,
    project: octarium_domain::workspace::ProjectMetadata,
    name: &str,
) -> WorkspaceId {
    let project_id = project.id.clone();
    state.register_project(project).unwrap();
    state.create_workspace(&project_id, name.into()).unwrap()
}
fn rich_v3(root: &std::path::Path) -> (UiStateV3, WorkspaceId, ProjectId) {
    use octarium_domain::{
        SessionId,
        workspace::{ProjectMetadata, WorkspaceDefinition},
    };

    use octarium_client_store::dock::WorkspaceSnapshot;

    let project = ProjectId::from_persisted_path(&root.canonicalize().unwrap()).unwrap();
    let mut state = UiStateV3 {
        appearance: AppearancePreference::Dark,
        theme_preset: ThemePreset::Rose,
        locale_override: Some("zh-CN".into()),
        ..UiStateV3::default()
    };
    state.projects.insert(
        project.clone(),
        ProjectMetadata {
            id: project.clone(),
            display_name: "Project".into(),
            description: Some("notes".into()),
        },
    );
    state.project_order.push(project.clone());
    let workspace = WorkspaceId::parse("ws-one").unwrap();
    state.workspaces.insert(
        workspace.clone(),
        WorkspaceDefinition {
            id: workspace.clone(),
            project_id: project.clone(),
            checkout: None,
            name: "Default".into(),
            session_ids: vec![SessionId::new("sess-1")],
        },
    );
    state.workspace_order.push(workspace.clone());
    let snapshot = WorkspaceSnapshot {
        workspace_id: workspace.clone(),
        workspace_root: root.canonicalize().unwrap(),
        dock: octarium_client_store::dock::empty_dock_state(),
        desktop_layout: None,
        navigator_mode: Default::default(),
        navigator_width: 321.5,
        navigator_visible: true,
        files_panel_visible: false,
        files_panel_width: 210.25,
        expanded_paths: vec![],
        sessions: Default::default(),
    };
    state.snapshots.insert(workspace.clone(), snapshot);
    state.active_workspace = Some(workspace.clone());
    state.validate().unwrap();
    (state, workspace, project)
}

#[test]
fn old_client_view_decode_defaults_and_additive_roundtrip_preserve_other_owners() {
    use octarium_domain::settings::syntax::{SyntaxThemePatch, SyntaxThemePreferences};
    let dir = tempdir().unwrap();
    let (store, paths, client_path, legacy) = activated(dir.path());
    let backend_before = fs::read(paths.backend_state_path("gen-one")).unwrap();
    let legacy_before = fs::read(legacy).unwrap();
    let mut old: serde_json::Value =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("syntaxThemes");
    old["backends"][0]
        .as_object_mut()
        .unwrap()
        .remove("fileLanguages");
    fs::write(&client_path, serde_json::to_vec(&old).unwrap()).unwrap();
    let before: crate::persistence::ClientStateV4 = serde_json::from_value(old).unwrap();
    assert_eq!(
        store.load_syntax_themes().unwrap(),
        SyntaxThemePreferences::default()
    );
    assert!(
        store
            .load_file_languages(&WorkspaceId::parse("ws-one").unwrap())
            .unwrap()
            .is_empty()
    );
    store
        .apply_syntax_theme_patch(SyntaxThemePatch::Light(Some("user:unknown.tmTheme".into())))
        .unwrap();
    store
        .apply_syntax_theme_patch(SyntaxThemePatch::Dark(Some(
            "builtin:base16-ocean.dark".into(),
        )))
        .unwrap();
    let after: crate::persistence::ClientStateV4 =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    let mut expected = before;
    expected.syntax_themes = SyntaxThemePreferences {
        light: Some("user:unknown.tmTheme".into()),
        dark: Some("builtin:base16-ocean.dark".into()),
    };
    assert_eq!(after, expected);
    assert_eq!(
        serde_json::from_slice::<crate::persistence::ClientStateV4>(
            &serde_json::to_vec(&after).unwrap()
        )
        .unwrap(),
        after
    );
    assert_eq!(
        fs::read(paths.backend_state_path("gen-one")).unwrap(),
        backend_before
    );
    assert_eq!(
        fs::read(dir.path().join("ui-metadata.json")).unwrap(),
        legacy_before
    );
}

#[test]
fn syntax_file_navigation_snapshot_and_legacy_preferences_coalesce_in_both_orders() {
    use octarium_domain::{
        settings::syntax::{SyntaxThemePatch, SyntaxThemePreferences},
        workspace::{ProjectMetadata, WorkspaceFileId},
    };

    use crate::{
        files::WorkspaceService,
        persistence::{ClientNavigation, ClientPreferenceCoordinator, ClientStateV4},
    };
    for view_last in [false, true] {
        let dir = tempdir().unwrap();
        let second_root = dir.path().join("other-root");
        fs::create_dir(&second_root).unwrap();
        let (mut source, first, _) = rich_v3(dir.path());
        let second = add_project(
            &mut source,
            ProjectMetadata {
                id: ProjectId::from_persisted_path(&second_root.canonicalize().unwrap()).unwrap(),
                display_name: "Other".into(),
                description: None,
            },
            "Default",
        );
        let metadata = UiMetadataStore::new(dir.path().join("state.json"));
        metadata.save(&source).unwrap();
        let paths = paths_for_metadata_store(&metadata);
        migrate(MigrationRequest {
            metadata_store: &metadata,
            draft_store: &DraftStore::for_metadata_path(metadata.path()),
            paths: paths.clone(),
            generation: "views".into(),
            backend_id: backend_id(),
        })
        .unwrap();
        let store = open_paired_client_store(paths.clone(), "views");
        let backend_before = fs::read(paths.backend_state_path("views")).unwrap();
        let rollback_before = fs::read(metadata.path()).unwrap();
        let first_service = WorkspaceService::for_workspace(dir.path(), first.clone()).unwrap();
        let second_service = WorkspaceService::for_workspace(&second_root, second.clone()).unwrap();
        let file = WorkspaceFileId::new("removed-源.rs").unwrap();
        let first_patch = file_language_patch(
            &store,
            &first,
            &first_service,
            file.as_path(),
            Some("source.rust".into()),
        )
        .unwrap();
        let second_patch = file_language_patch(
            &store,
            &second,
            &second_service,
            file.as_path(),
            Some("source.python".into()),
        )
        .unwrap();
        let preferences =
            ClientPreferences::new(AppearancePreference::Light, ThemePreset::Amber, None);
        let mut writer =
            ClientPreferenceCoordinator::with_debounce(store.clone(), Duration::from_secs(30));
        let mut snapshot = source.snapshots[&first].clone();
        snapshot.navigator_width = 415.;
        let mut expected: ClientStateV4 =
            serde_json::from_slice(&fs::read(paths.client_state_path("views")).unwrap()).unwrap();
        expected.appearance = preferences.appearance;
        expected.theme_preset = preferences.theme_preset;
        expected.locale_override = None;
        expected.syntax_themes = SyntaxThemePreferences {
            light: Some("builtin:InspiredGitHub".into()),
            dark: Some("user:missing.tmTheme".into()),
        };
        expected.backends[0]
            .snapshots
            .insert(first.clone(), snapshot.clone());
        expected.backends[0].workspace_order.reverse();
        expected.active_workspace = None;
        expected.backends[0]
            .file_languages
            .entry(first.clone())
            .or_default()
            .set(file.clone(), Some("source.rust".into()))
            .unwrap();
        expected.backends[0]
            .file_languages
            .entry(second.clone())
            .or_default()
            .set(file.clone(), Some("source.python".into()))
            .unwrap();
        let schedule_views = |writer: &mut ClientPreferenceCoordinator| {
            writer
                .schedule_syntax_theme(SyntaxThemePatch::Light(Some("obsolete".into())))
                .unwrap();
            writer
                .schedule_syntax_theme(SyntaxThemePatch::Dark(Some("user:missing.tmTheme".into())))
                .unwrap();
            writer
                .schedule_syntax_theme(SyntaxThemePatch::Light(Some(
                    "builtin:InspiredGitHub".into(),
                )))
                .unwrap();
            writer.schedule_file_language(first_patch.clone()).unwrap();
            writer.schedule_file_language(second_patch.clone()).unwrap();
        };
        if !view_last {
            schedule_views(&mut writer);
        }
        writer.schedule(preferences.clone()).unwrap();
        writer
            .schedule_workspace_snapshot(snapshot, vec![])
            .unwrap();
        writer
            .schedule_navigation(ClientNavigation {
                backend_id: backend_id(),
                project_order: expected.backends[0].project_order.clone(),
                workspace_order: expected.backends[0].workspace_order.clone(),
                active_workspace: None,
            })
            .unwrap();
        if view_last {
            schedule_views(&mut writer);
        }
        writer.flush(Duration::from_secs(2)).unwrap();
        let actual: ClientStateV4 =
            serde_json::from_slice(&fs::read(paths.client_state_path("views")).unwrap()).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(store.load().unwrap(), preferences);
        assert_eq!(store.load_syntax_themes().unwrap(), expected.syntax_themes);
        assert_eq!(
            store.load_file_languages(&first).unwrap().get(&file),
            Some("source.rust")
        );
        assert_eq!(
            store.load_file_languages(&second).unwrap().get(&file),
            Some("source.python")
        );
        // A later automatic-language choice removes only this workspace/file.
        writer
            .schedule_file_language(
                file_language_patch(&store, &first, &first_service, file.as_path(), None).unwrap(),
            )
            .unwrap();
        writer
            .schedule_syntax_theme(SyntaxThemePatch::Light(None))
            .unwrap();
        writer.flush(Duration::from_secs(2)).unwrap();
        assert!(store.load_file_languages(&first).unwrap().is_empty());
        assert_eq!(
            store.load_file_languages(&second).unwrap().get(&file),
            Some("source.python")
        );
        assert_eq!(
            store.load_syntax_themes().unwrap().dark.as_deref(),
            Some("user:missing.tmTheme")
        );
        assert_eq!(
            fs::read(paths.backend_state_path("views")).unwrap(),
            backend_before
        );
        assert_eq!(fs::read(metadata.path()).unwrap(), rollback_before);
    }
}

#[test]
fn invalid_stored_view_preferences_never_hydrate_or_overwrite_original_bytes() {
    use octarium_domain::settings::syntax::SyntaxThemePatch;
    let dir = tempdir().unwrap();
    let (store, paths, client_path, legacy) = activated(dir.path());
    let valid: serde_json::Value =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    let backend_before = fs::read(paths.backend_state_path("gen-one")).unwrap();
    let rollback_before = fs::read(&legacy).unwrap();
    let mut invalids = vec![];
    for value in [
        serde_json::json!({"light":"", "dark":null}),
        serde_json::json!({"light":null,"dark":"bad\n"}),
    ] {
        let mut bad = valid.clone();
        bad["syntaxThemes"] = value;
        invalids.push(serde_json::to_vec(&bad).unwrap());
    }
    for value in [
        serde_json::json!({"ws-one":{"./file.rs":"source.rust"}}),
        serde_json::json!({"ws-one":{"../file.rs":"source.rust"}}),
        serde_json::json!({"ws-one":{"file.rs":""}}),
        serde_json::json!({"removed-workspace":{"file.rs":"source.rust"}}),
    ] {
        let mut bad = valid.clone();
        bad["backends"][0]["fileLanguages"] = value;
        invalids.push(serde_json::to_vec(&bad).unwrap());
    }
    let raw = serde_json::to_string(&valid).unwrap();
    invalids.push(
        raw.replace(
            "\"fileLanguages\":{}",
            "\"fileLanguages\":{\"ws-one\":{},\"ws-one\":{}}",
        )
        .into_bytes(),
    );
    invalids.push(
        raw.replace(
            "\"fileLanguages\":{}",
            "\"fileLanguages\":{\"ws-one\":{\"file.rs\":\"one\",\"file.rs\":\"two\"}}",
        )
        .into_bytes(),
    );
    for bytes in invalids {
        fs::write(&client_path, &bytes).unwrap();
        assert!(store.load().is_err());
        assert!(store.load_syntax_themes().is_err());
        assert!(
            store
                .load_file_languages(&WorkspaceId::parse("ws-one").unwrap())
                .is_err()
        );
        assert!(
            store
                .apply_syntax_theme_patch(SyntaxThemePatch::Light(None))
                .is_err()
        );
        assert_eq!(fs::read(&client_path).unwrap(), bytes);
        assert_eq!(
            fs::read(paths.backend_state_path("gen-one")).unwrap(),
            backend_before
        );
        assert_eq!(fs::read(&legacy).unwrap(), rollback_before);
    }
}

#[cfg(unix)]
#[test]
fn canonical_file_patch_rechecks_alias_scope_and_refuses_stale_targets() {
    use std::os::unix::fs::symlink;

    use crate::files::WorkspaceService;
    let dir = tempdir().unwrap();
    let (store, paths, client_path, _) = activated(dir.path());
    let workspace = WorkspaceId::parse("ws-one").unwrap();
    let service = WorkspaceService::for_workspace(dir.path(), workspace.clone()).unwrap();
    fs::write(dir.path().join("real.rs"), "original").unwrap();
    symlink("real.rs", dir.path().join("alias.rs")).unwrap();
    let patch = file_language_patch(
        &store,
        &workspace,
        &service,
        "alias.rs",
        Some("source.rust".into()),
    )
    .unwrap();
    assert_eq!(patch.file_id().as_path(), std::path::Path::new("real.rs"));
    store.apply_file_language_patch(patch.clone()).unwrap();
    fs::remove_file(dir.path().join("real.rs")).unwrap();
    assert_eq!(
        store
            .load_file_languages(&workspace)
            .unwrap()
            .get(patch.file_id()),
        Some("source.rust")
    );
    // Missing contained files can be explicitly returned to automatic mode.
    store
        .apply_file_language_patch(
            file_language_patch(&store, &workspace, &service, "real.rs", None).unwrap(),
        )
        .unwrap();
    let before = fs::read(&client_path).unwrap();
    let backend_before = fs::read(paths.backend_state_path("gen-one")).unwrap();
    let outside = tempdir().unwrap();
    fs::write(outside.path().join("target.rs"), "outside").unwrap();
    symlink(outside.path().join("target.rs"), dir.path().join("real.rs")).unwrap();
    assert!(store.apply_file_language_patch(patch).is_err());
    assert!(file_language_patch(&store, &workspace, &service, "../bad.rs", None).is_err());
    assert!(file_language_patch(&store, &workspace, &service, ".", None).is_err());
    let other = WorkspaceService::for_workspace(outside.path(), workspace.clone()).unwrap();
    assert!(file_language_patch(&store, &workspace, &other, "target.rs", None).is_err());
    assert!(
        store
            .load_file_languages(&WorkspaceId::parse("stale").unwrap())
            .is_err()
    );
    assert_eq!(fs::read(&client_path).unwrap(), before);
    assert_eq!(
        fs::read(paths.backend_state_path("gen-one")).unwrap(),
        backend_before
    );
}

#[test]
fn external_editor_language_patch_roundtrips_in_its_owning_workspace() {
    use crate::files::WorkspaceService;
    let dir = tempdir().unwrap();
    let (store, _, _, _) = activated(dir.path());
    let workspace = WorkspaceId::parse("ws-one").unwrap();
    let service = WorkspaceService::for_workspace(dir.path(), workspace.clone()).unwrap();
    let outside = tempdir().unwrap();
    let path = outside.path().join("external.rs");
    fs::write(&path, "fn main() {}\n").unwrap();
    let patch = file_language_patch(
        &store,
        &workspace,
        &service,
        &path,
        Some("source.rust".into()),
    )
    .unwrap();
    assert_eq!(patch.file_id().as_path(), path.canonicalize().unwrap());
    let file = patch.file_id().clone();
    store.apply_file_language_patch(patch).unwrap();
    assert_eq!(
        store.load_file_languages(&workspace).unwrap().get(&file),
        Some("source.rust")
    );
    store
        .apply_file_language_patch(
            file_language_patch(&store, &workspace, &service, &path, None).unwrap(),
        )
        .unwrap();
    assert_eq!(
        store.load_file_languages(&workspace).unwrap().get(&file),
        None
    );
}

#[test]
fn view_worker_failure_is_retained_and_can_retry_without_changing_invalid_bytes() {
    use octarium_domain::settings::syntax::SyntaxThemePatch;

    use crate::persistence::{ClientPreferenceCoordinator, PersistenceEvent};
    let dir = tempdir().unwrap();
    let (store, paths, client_path, legacy) = activated(dir.path());
    let original = fs::read(&client_path).unwrap();
    let backend_before = fs::read(paths.backend_state_path("gen-one")).unwrap();
    let rollback_before = fs::read(&legacy).unwrap();
    let mut writer =
        ClientPreferenceCoordinator::with_debounce(store.clone(), Duration::from_secs(30));
    writer
        .schedule_syntax_theme(SyntaxThemePatch::Dark(Some("user:dark.tmTheme".into())))
        .unwrap();
    fs::write(&client_path, b"corrupt").unwrap();
    assert!(writer.flush(Duration::from_secs(2)).is_err());
    assert!(matches!(
        writer.try_recv(),
        Some(PersistenceEvent::Failed { .. })
    ));
    assert_eq!(fs::read(&client_path).unwrap(), b"corrupt");
    assert_eq!(
        fs::read(paths.backend_state_path("gen-one")).unwrap(),
        backend_before
    );
    assert_eq!(fs::read(&legacy).unwrap(), rollback_before);
    // Test-only restoration of exact fixture bytes permits an explicit retry.
    fs::write(&client_path, original).unwrap();
    writer
        .schedule_syntax_theme(SyntaxThemePatch::Light(Some(
            "builtin:InspiredGitHub".into(),
        )))
        .unwrap();
    writer.flush(Duration::from_secs(2)).unwrap();
    assert_eq!(
        store.load_syntax_themes().unwrap().dark.as_deref(),
        Some("user:dark.tmTheme")
    );
    assert_eq!(
        store.load_syntax_themes().unwrap().light.as_deref(),
        Some("builtin:InspiredGitHub")
    );
    let missing = open_paired_client_store(paths, "missing-generation");
    assert!(missing.load_syntax_themes().is_err());
    assert!(
        missing
            .apply_syntax_theme_patch(SyntaxThemePatch::Light(None))
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn filesystem_view_write_failure_preserves_all_addressed_bytes_and_reports_failure() {
    use std::os::unix::fs::PermissionsExt;

    use octarium_domain::settings::syntax::SyntaxThemePatch;

    use crate::persistence::{ClientPreferenceCoordinator, PersistenceEvent};
    // A root process bypasses directory write permissions. This control is
    // executed under the ordinary product user on supported Unix hosts.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempdir().unwrap();
    let (store, paths, client_path, legacy) = activated(dir.path());
    let before = fs::read(&client_path).unwrap();
    let backend_before = fs::read(paths.backend_state_path("gen-one")).unwrap();
    let rollback_before = fs::read(&legacy).unwrap();
    let activation_before = fs::read(paths.activation_path()).unwrap();
    let mut writer =
        ClientPreferenceCoordinator::with_debounce(store.clone(), Duration::from_secs(30));
    writer
        .schedule_syntax_theme(SyntaxThemePatch::Light(Some("user:light.tmTheme".into())))
        .unwrap();
    let parent = client_path.parent().unwrap();
    let original_permissions = fs::metadata(parent).unwrap().permissions();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o555)).unwrap();
    let result = writer.flush(Duration::from_secs(2));
    fs::set_permissions(parent, original_permissions).unwrap();
    assert!(result.is_err());
    assert!(matches!(
        writer.try_recv(),
        Some(PersistenceEvent::Failed { .. })
    ));
    assert_eq!(fs::read(&client_path).unwrap(), before);
    assert_eq!(
        fs::read(paths.backend_state_path("gen-one")).unwrap(),
        backend_before
    );
    assert_eq!(fs::read(&legacy).unwrap(), rollback_before);
    assert_eq!(
        fs::read(paths.activation_path()).unwrap(),
        activation_before
    );
    writer.flush(Duration::from_secs(2)).unwrap();
    assert_eq!(
        store.load_syntax_themes().unwrap().light.as_deref(),
        Some("user:light.tmTheme")
    );
}

#[test]
fn applied_preferences_round_trip_through_the_client_document() {
    let dir = tempdir().unwrap();
    let (store, paths, client_path, _legacy) = activated(dir.path());

    // The activated client document starts from the migrated v3 values.
    let loaded = store.load().unwrap();
    assert_eq!(loaded.appearance, AppearancePreference::Dark);
    assert_eq!(loaded.theme_preset, ThemePreset::Rose);
    assert_eq!(loaded.locale_override.as_deref(), Some("zh-CN"));

    let update = ClientPreferences::new(
        AppearancePreference::Light,
        ThemePreset::Original,
        Some("en-US".into()),
    );
    store.apply(&update).unwrap();

    // A fresh store re-reads the same file and sees the new values.
    let reloaded = open_paired_client_store(paths.clone(), "gen-one")
        .load()
        .unwrap();
    assert_eq!(reloaded, update);
    assert!(client_path.exists());

    // The document on disk is the versioned client document, not the legacy
    // shape: it carries version 4 and the generation name.
    let raw = fs::read_to_string(&client_path).unwrap();
    assert!(raw.contains("\"version\": 4"));
    assert!(raw.contains("\"generation\": \"gen-one\""));
    assert!(raw.contains("\"themePreset\": \"original\""));
}

#[test]
fn applying_preferences_preserves_selection_ordering_and_snapshots() {
    let dir = tempdir().unwrap();
    let (store, _paths, client_path, _legacy) = activated(dir.path());
    let before: crate::persistence::ClientStateV4 =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();

    store
        .apply(&ClientPreferences::new(
            AppearancePreference::Light,
            ThemePreset::Amber,
            None,
        ))
        .unwrap();

    let after: crate::persistence::ClientStateV4 =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    // Only the three client-global preference fields changed.
    assert_eq!(after.appearance, AppearancePreference::Light);
    assert_eq!(after.theme_preset, ThemePreset::Amber);
    assert_eq!(after.locale_override, None);
    assert_eq!(after.version, before.version);
    assert_eq!(after.generation, before.generation);
    assert_eq!(after.active_workspace, before.active_workspace);
    assert_eq!(after.backends, before.backends);
}

#[test]
fn apply_does_not_touch_backend_state_or_the_legacy_document() {
    let dir = tempdir().unwrap();
    let (store, paths, _client_path, legacy) = activated(dir.path());
    let backend_path = paths.backend_state_path("gen-one");
    let backend_before = fs::read(&backend_path).unwrap();
    let legacy_before = fs::read(&legacy).unwrap();
    let activation_path = paths.activation_path();
    let activation_before = fs::read(&activation_path).unwrap();

    store
        .apply(&ClientPreferences::new(
            AppearancePreference::Dark,
            ThemePreset::Green,
            Some("en-US".into()),
        ))
        .unwrap();

    // Backend state, activation manifest and legacy rollback input are intact.
    assert_eq!(fs::read(&backend_path).unwrap(), backend_before);
    assert_eq!(fs::read(&legacy).unwrap(), legacy_before);
    assert_eq!(fs::read(&activation_path).unwrap(), activation_before);
}

#[test]
fn invalid_client_document_is_rejected_without_partial_hydration() {
    let dir = tempdir().unwrap();
    let (store, _paths, client_path, _legacy) = activated(dir.path());

    // Corrupt the document so it cannot decode. The store must surface an error
    // and must not fall back to fabricated defaults.
    fs::write(&client_path, b"{ not json").unwrap();
    assert!(matches!(
        store.load(),
        Err(ClientPreferenceError::Encoding(_))
    ));
    assert!(matches!(
        store.apply(&ClientPreferences::new(
            AppearancePreference::Light,
            ThemePreset::Blue,
            None,
        )),
        Err(ClientPreferenceError::Encoding(_))
    ));
    // The invalid bytes are preserved; the store did not overwrite them with a
    // fabricated document.
    assert_eq!(fs::read(&client_path).unwrap(), b"{ not json");
}

#[test]
fn out_of_bounds_locale_is_rejected_before_any_write() {
    let dir = tempdir().unwrap();
    let (store, _paths, client_path, _legacy) = activated(dir.path());
    let before = fs::read(&client_path).unwrap();

    let runaway = "x".repeat(200);
    let error = store
        .apply(&ClientPreferences::new(
            AppearancePreference::Light,
            ThemePreset::Blue,
            Some(runaway),
        ))
        .unwrap_err();
    assert!(matches!(error, ClientPreferenceError::Client(_)));
    // A rejected candidate never reaches disk.
    assert_eq!(fs::read(&client_path).unwrap(), before);
}

#[test]
fn missing_generation_is_reported_as_not_activated() {
    let dir = tempdir().unwrap();
    let store = open_paired_client_store(SplitStorePaths::new(dir.path()), "gen-missing");
    assert!(matches!(
        store.load(),
        Err(ClientPreferenceError::NotActivated)
    ));
}

#[test]
fn unsupported_version_is_rejected() {
    let dir = tempdir().unwrap();
    let (store, _paths, client_path, _legacy) = activated(dir.path());
    let mut doc: crate::persistence::ClientStateV4 =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    doc.version = 3;
    fs::write(&client_path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    let before = fs::read(&client_path).unwrap();
    assert!(matches!(
        store.load(),
        Err(ClientPreferenceError::Client(_))
    ));
    assert!(
        store
            .apply(&ClientPreferences::new(
                AppearancePreference::Light,
                ThemePreset::Blue,
                None,
            ))
            .is_err()
    );
    assert_eq!(fs::read(&client_path).unwrap(), before);
}

#[test]
fn generation_mismatch_is_rejected_before_hydration() {
    let dir = tempdir().unwrap();
    let (store, _paths, client_path, _legacy) = activated(dir.path());
    let mut doc: crate::persistence::ClientStateV4 =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    // A document that names another generation must not hydrate the activated
    // one, even though its own fields are otherwise valid.
    doc.generation = "gen-somewhere-else".into();
    fs::write(&client_path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    let before = fs::read(&client_path).unwrap();
    assert!(store.load().is_err());
    assert!(
        store
            .apply(&ClientPreferences::new(
                AppearancePreference::Light,
                ThemePreset::Blue,
                None,
            ))
            .is_err()
    );
    assert_eq!(fs::read(&client_path).unwrap(), before);
}

#[test]
fn control_character_locale_is_rejected_without_a_write() {
    let dir = tempdir().unwrap();
    let (store, _paths, client_path, _legacy) = activated(dir.path());
    let before = fs::read(&client_path).unwrap();
    let error = store
        .apply(&ClientPreferences::new(
            AppearancePreference::Light,
            ThemePreset::Blue,
            Some("en\u{7}US".into()),
        ))
        .unwrap_err();
    assert!(matches!(error, ClientPreferenceError::Client(_)));
    assert_eq!(fs::read(&client_path).unwrap(), before);
}

#[test]
fn coordinator_coalesces_and_flushes_the_newest_preferences() {
    use crate::persistence::ClientPreferenceCoordinator;

    let dir = tempdir().unwrap();
    let (store, paths, _client_path, _legacy) = activated(dir.path());
    let mut coordinator =
        ClientPreferenceCoordinator::with_debounce(store, Duration::from_millis(50));

    // Two rapid schedules coalesce; only the newest is written.
    coordinator
        .schedule(ClientPreferences::new(
            AppearancePreference::Light,
            ThemePreset::Blue,
            None,
        ))
        .unwrap();
    let newest = ClientPreferences::new(
        AppearancePreference::Dark,
        ThemePreset::Rose,
        Some("en-US".into()),
    );
    coordinator.schedule(newest.clone()).unwrap();
    let revision = coordinator.flush(Duration::from_secs(2)).unwrap();
    assert_eq!(revision, 2);

    let reloaded = open_paired_client_store(paths, "gen-one").load().unwrap();
    assert_eq!(reloaded, newest);
    coordinator.shutdown(Duration::from_secs(2)).unwrap();
}

#[test]
fn client_preferences_read_v1_backend_without_rewriting_backend_or_activation() {
    let dir = tempdir().unwrap();
    let (store, paths, _client_path, legacy) = activated(dir.path());
    let backend_path = paths.backend_state_path("gen-one");
    let mut old: serde_json::Value =
        serde_json::from_slice(&fs::read(&backend_path).unwrap()).unwrap();
    old.as_object_mut()
        .unwrap()
        .remove("provisioningNativeAcks");
    old["version"] = 1.into();
    old.as_object_mut().unwrap().remove("workspaceNaming");
    old.as_object_mut().unwrap().remove("provisioning");
    old.as_object_mut().unwrap().remove("provisioningDispatch");
    let old_bytes = serde_json::to_vec_pretty(&old).unwrap();
    fs::write(&backend_path, &old_bytes).unwrap();
    let activation_before = fs::read(paths.activation_path()).unwrap();
    let legacy_before = fs::read(&legacy).unwrap();
    assert_eq!(store.load().unwrap().appearance, AppearancePreference::Dark);
    let newest = ClientPreferences::new(AppearancePreference::Light, ThemePreset::Blue, None);
    store.apply(&newest).unwrap();
    assert_eq!(store.load().unwrap(), newest);
    assert_eq!(fs::read(&backend_path).unwrap(), old_bytes);
    assert_eq!(
        fs::read(paths.activation_path()).unwrap(),
        activation_before
    );
    assert_eq!(fs::read(&legacy).unwrap(), legacy_before);
}

#[test]
fn preference_write_revalidates_the_current_backend_registry() {
    let dir = tempdir().unwrap();
    let (store, paths, client_path, legacy) = activated(dir.path());
    store.load().unwrap();
    let backend_path = paths.backend_state_path("gen-one");
    let mut backend: crate::persistence::BackendStateV2 =
        serde_json::from_slice(&fs::read(&backend_path).unwrap()).unwrap();
    let mut client: crate::persistence::ClientStateV4 =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    client.active_workspace = None;
    fs::write(&client_path, serde_json::to_vec_pretty(&client).unwrap()).unwrap();
    backend.workspaces.clear();
    backend.workspace_naming.clear();
    fs::write(&backend_path, serde_json::to_vec_pretty(&backend).unwrap()).unwrap();
    let before = fs::read(&client_path).unwrap();
    let backend_before = fs::read(&backend_path).unwrap();
    let legacy_before = fs::read(&legacy).unwrap();
    let activation_before = fs::read(paths.activation_path()).unwrap();
    assert!(matches!(
        store.apply(&ClientPreferences::new(
            AppearancePreference::Light,
            ThemePreset::Blue,
            None,
        )),
        Err(ClientPreferenceError::Client(_))
    ));
    assert_eq!(fs::read(&client_path).unwrap(), before);
    assert_eq!(fs::read(&backend_path).unwrap(), backend_before);
    assert_eq!(fs::read(&legacy).unwrap(), legacy_before);
    assert_eq!(
        fs::read(paths.activation_path()).unwrap(),
        activation_before
    );
}

#[test]
fn failed_preference_write_retries_pending_revision_and_preserves_latest_layout() {
    use crate::persistence::ClientPreferenceCoordinator;
    let dir = tempdir().unwrap();
    let (store, paths, client_path, legacy) = activated(dir.path());
    let original = fs::read(&client_path).unwrap();
    let backend_before = fs::read(paths.backend_state_path("gen-one")).unwrap();
    let activation_before = fs::read(paths.activation_path()).unwrap();
    let legacy_before = fs::read(&legacy).unwrap();
    let mut coordinator =
        ClientPreferenceCoordinator::with_debounce(store.clone(), Duration::from_secs(30));
    let latest = ClientPreferences::new(AppearancePreference::Light, ThemePreset::Amber, None);
    let revision = coordinator.schedule(latest.clone()).unwrap();
    fs::remove_file(&client_path).unwrap();
    fs::create_dir(&client_path).unwrap();
    assert!(coordinator.flush(Duration::from_secs(2)).is_err());
    fs::remove_dir(&client_path).unwrap();
    let mut document: crate::persistence::ClientStateV4 =
        serde_json::from_slice(&original).unwrap();
    document.active_workspace = None;
    for snapshot in document.backends[0].snapshots.values_mut() {
        snapshot.navigator_width = 400.;
    }
    fs::write(&client_path, serde_json::to_vec_pretty(&document).unwrap()).unwrap();
    assert_eq!(coordinator.flush(Duration::from_secs(2)).unwrap(), revision);
    let after: crate::persistence::ClientStateV4 =
        serde_json::from_slice(&fs::read(&client_path).unwrap()).unwrap();
    assert_eq!(after.backends, document.backends);
    assert_eq!(after.active_workspace, None);
    assert_eq!(store.load().unwrap(), latest);
    assert_eq!(
        fs::read(paths.backend_state_path("gen-one")).unwrap(),
        backend_before
    );
    assert_eq!(
        fs::read(paths.activation_path()).unwrap(),
        activation_before
    );
    assert_eq!(fs::read(&legacy).unwrap(), legacy_before);
    coordinator.shutdown(Duration::from_secs(2)).unwrap();
}
