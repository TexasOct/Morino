use std::time::Duration;

use octarium_domain::settings::file_tree::{
    FileTreePreferences, FileTreeSortDirection as Direction, FileTreeSortField as Field,
};

use super::*;
use crate::coordinator::ClientPreferenceCoordinator;

fn preferences() -> FileTreePreferences {
    FileTreePreferences {
        field: Field::Modified,
        direction: Direction::Descending,
        show_hidden: false,
    }
}

#[test]
fn missing_legacy_field_defaults_but_invalid_values_are_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client.json");
    let store =
        ClientPreferenceStore::remote(&path, backend(), None, || Ok(RegistrySnapshot::default()))
            .unwrap();
    let original = store.load_document().unwrap();
    let mut json = serde_json::to_value(&original).unwrap();
    assert!(json.as_object_mut().unwrap().remove("fileTree").is_some());
    std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(
        store.load_file_tree().unwrap(),
        FileTreePreferences::default()
    );
    store.apply_file_tree(preferences()).unwrap();
    let mut expected = original;
    expected.file_tree = preferences();
    assert_eq!(store.load_document().unwrap(), expected);
    for invalid in [
        serde_json::Value::Null,
        serde_json::json!({"field":"mime","direction":"ascending","showHidden":true}),
        serde_json::json!({"field":"name","direction":"ascending","showHidden":true,"unknown":1}),
    ] {
        let mut json = serde_json::to_value(&expected).unwrap();
        json["fileTree"] = invalid;
        let bytes = serde_json::to_vec(&json).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(store.load_file_tree().is_err());
        assert!(
            store
                .apply_file_tree(FileTreePreferences::default())
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn file_tree_and_other_client_patches_coalesce_without_touching_backend_or_layout() {
    for file_tree_last in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.json");
        let rows = registry(&dir.path().join("daemon-only-project"));
        let row = rows.workspaces[0].clone();
        let source = rows.clone();
        let store =
            ClientPreferenceStore::remote(&path, backend(), None, move || Ok(source.clone()))
                .unwrap();
        let mut before = store.load_document().unwrap();
        before.fonts.ui = Some("Preserved UI".into());
        before.syntax_themes.light = Some("preserved-light".into());
        std::fs::write(&path, serde_json::to_vec(&before).unwrap()).unwrap();
        let mut writer =
            ClientPreferenceCoordinator::with_debounce(store.clone(), Duration::from_secs(30));
        let materials = octarium_domain::settings::material::MaterialPreferences {
            enabled: false,
            intensity: octarium_domain::settings::material::MaterialIntensity::new(88).unwrap(),
        };
        if !file_tree_last {
            writer.schedule_file_tree(preferences()).unwrap();
        }
        writer.schedule_materials(materials).unwrap();
        let appearance = ClientPreferences::new(
            AppearancePreference::Dark,
            ThemePreset::Amber,
            Some("zh-CN".into()),
        );
        writer.schedule(appearance.clone()).unwrap();
        let snapshot =
            crate::dock::WorkspaceSnapshot::for_workspace(row.id.clone(), row.project_id.as_path());
        writer
            .schedule_workspace_snapshot(snapshot.clone(), row.session_ids.clone())
            .unwrap();
        if file_tree_last {
            writer.schedule_file_tree(preferences()).unwrap();
        }
        writer.flush(Duration::from_secs(3)).unwrap();
        before.file_tree = preferences();
        before.materials = materials;
        before.appearance = appearance.appearance;
        before.theme_preset = appearance.theme_preset;
        before.locale_override = appearance.locale_override;
        before.backends[0]
            .snapshots
            .insert(row.id.clone(), snapshot);
        assert_eq!(store.load_document().unwrap(), before);
        let source = rows.clone();
        let reopened =
            ClientPreferenceStore::remote(&path, backend(), None, move || Ok(source.clone()))
                .unwrap();
        assert_eq!(reopened.load_file_tree().unwrap(), preferences());
        assert_eq!(reopened.load_document().unwrap().materials, materials);
        assert!(!dir.path().join("backend-state-v1.json").exists());
        assert!(!dir.path().join("activation-v1.json").exists());
        assert!(!dir.path().join("daemon-only-project").exists());
    }
}

#[test]
fn offline_registry_refuses_file_tree_write_without_replacing_the_document() {
    let dir = tempfile::tempdir().unwrap();
    let online = Arc::new(Mutex::new(true));
    let state = online.clone();
    let store =
        ClientPreferenceStore::remote(dir.path().join("client.json"), backend(), None, move || {
            if *state.lock().unwrap() {
                Ok(RegistrySnapshot::default())
            } else {
                Err("daemon disconnected".into())
            }
        })
        .unwrap();
    let before = std::fs::read(store.client_state_path()).unwrap();
    *online.lock().unwrap() = false;
    assert!(store.apply_file_tree(preferences()).is_err());
    assert_eq!(std::fs::read(store.client_state_path()).unwrap(), before);
}
