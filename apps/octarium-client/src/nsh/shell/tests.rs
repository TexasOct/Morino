use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use nsh_core::{
    element::Root,
    storage::{StorageBackend, StorageChange},
};
use octarium_domain::settings::locale::SupportedLocale;

use super::*;
use crate::nsh::{
    app::{Locale, surface_shell},
    app_host::AppHost,
    harness::Harness,
    shell::notifications::WindowNotifications,
};

#[derive(Default)]
struct MemoryStorage {
    entries: Mutex<BTreeMap<String, String>>,
}

impl StorageBackend for MemoryStorage {
    fn load(&self) -> Result<BTreeMap<String, String>, String> {
        Ok(self.entries.lock().unwrap().clone())
    }

    fn write(&self, change: StorageChange) -> Result<(), String> {
        let mut entries = self.entries.lock().unwrap();
        match change {
            StorageChange::Set(key, value) => {
                entries.insert(key, value);
            }
            StorageChange::Remove(key) => {
                entries.remove(&key);
            }
            StorageChange::Clear => entries.clear(),
        }
        Ok(())
    }
}

#[component]
fn ShellPreferenceHarness() -> impl IntoElement {
    nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
    let copy: Locale = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    )
    .read_only();
    let settings = octarium_ui_settings::view::panel::SettingsPanel::new(Err("offline".into()));
    let state = ShellState::new(
        copy,
        WindowNotifications::new(),
        AppHost::new(settings),
        |_, _| {
            (
                ClientLink {
                    model: signal(octarium_ui_workspace::snapshot::Snapshot::connecting(1)),
                    connection: None,
                },
                None,
            )
        },
    );
    let read = state.clone();
    let update = state.clone();
    surface_shell(state, copy).child(
        view()
            .flex_col()
            .child(
                view()
                    .h(px(0.0))
                    .overflow_hidden()
                    .optional_label(Some("Test shell preferences save".into()))
                    .on_press(move || {
                        update.nav_user_width.set(Some(300.0));
                        update.sessions_user_height.set(Some(260.0));
                        update.navigation.set(false);
                    }),
            )
            .child(text(move || {
                format!(
                    "{}:{}:{}",
                    read.nav_user_width.get().unwrap_or_default(),
                    read.sessions_user_height.get().unwrap_or_default(),
                    read.navigation.get()
                )
            })),
    )
}

#[test]
fn restores_left_drawer_geometry_and_visibility_from_local_storage() {
    let storage = Arc::new(MemoryStorage::default());
    let backend: Arc<dyn StorageBackend> = storage.clone();
    {
        let mut app = Harness::with_storage(
            &Root::new::<ShellPreferenceHarness>(|| ()),
            1180.,
            780.,
            backend.clone(),
        );
        assert!(app.texts.values().any(|text| text == "0:0:true"));
        app.press("Test shell preferences save");
        assert!(app.texts.values().any(|text| text == "300:260:false"));
    }
    let restore_backend: Arc<dyn StorageBackend> = storage.clone();
    let app = Harness::with_storage(
        &Root::new::<ShellPreferenceHarness>(|| ()),
        1180.,
        780.,
        restore_backend,
    );
    assert!(
        app.texts.values().any(|text| text == "300:260:false"),
        "restored drawer state: {:?}",
        app.texts
    );
}
