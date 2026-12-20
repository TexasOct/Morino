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

#[test]
fn opening_tiling_panel_dismisses_overlay_drawer_but_keeps_docked_and_segment_switches() {
    use octarium_ui_surface::plugin::{HostCommand, PlacementHint, ResourceKey, SurfaceSlot};

    #[component]
    fn DrawerDismissHarness() -> impl IntoElement {
        nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
        let copy: Locale = signal_with(
            Rc::new(RefCell::new(octarium_i18n::I18n::new(
                SupportedLocale::EnUs,
            ))),
            SignalEquals::Never,
        )
        .read_only();
        let settings = octarium_ui_settings::view::panel::SettingsPanel::new(Err("offline".into()));
        let host = AppHost::new(settings);
        let state = ShellState::new(copy, WindowNotifications::new(), host, |_, _| {
            (
                ClientLink {
                    model: signal(octarium_ui_workspace::snapshot::Snapshot::connecting(1)),
                    connection: None,
                },
                None,
            )
        });
        let drawer_ids: Vec<&'static str> =
            state.read(|s| s.registry().drawers().into_iter().map(|d| d.id).collect());
        assert!(
            drawer_ids.len() >= 2,
            "expected at least 2 built-in drawers, got {drawer_ids:?}"
        );
        let (open_a, open_b, open_tile, read) =
            (state.clone(), state.clone(), state.clone(), state.clone());
        let d0 = drawer_ids[0];
        let d1 = drawer_ids[1];
        surface_shell(state, copy).child(
            view()
                .flex_col()
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Test open drawer A".into()))
                        .on_press(move || {
                            open_a.read(|s| s.command_sink())(HostCommand::ShowDrawer(d0));
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Test open drawer B".into()))
                        .on_press(move || {
                            open_b.read(|s| s.command_sink())(HostCommand::ShowDrawer(d1));
                        }),
                )
                .child(
                    view()
                        .h(px(0.0))
                        .overflow_hidden()
                        .optional_label(Some("Test open tile".into()))
                        .on_press(move || {
                            open_tile.read(|s| s.command_sink())(HostCommand::OpenPanel {
                                slot: SurfaceSlot::Tiling,
                                resource: ResourceKey::new(
                                    octarium_ui_browser::surface::BROWSER_KIND,
                                    "b1",
                                ),
                                placement: PlacementHint::NewStage,
                            });
                        }),
                )
                .child(text(move || {
                    read.revision.get();
                    let stage = read.read(|s| s.drawer_stage());
                    format!("drawer:{}:{}", stage.visible, stage.mode.is_overlay())
                })),
        )
    }

    // Compact (BottomSheet): switch drawer segments -> stays open; open tiling panel -> auto-dismisses.
    let mut app = Harness::phone(
        &Root::new::<DrawerDismissHarness>(|| ()),
        402.0,
        844.0,
        nsh_core::EdgeInsets::default(),
        0.0,
    );
    app.press("Test open drawer A");
    assert!(
        app.texts.values().any(|t| t == "drawer:true:true"),
        "expected visible overlay drawer: {:?}",
        app.texts
    );
    app.press("Test open drawer B");
    assert!(
        app.texts.values().any(|t| t == "drawer:true:true"),
        "switching drawer segments must keep overlay drawer open: {:?}",
        app.texts
    );
    app.press("Test open tile");
    assert!(
        app.texts.values().any(|t| t == "drawer:false:true"),
        "opening a tiling panel must auto-dismiss compact/overlay drawer: {:?}",
        app.texts
    );

    // Docked desktop width: opening a tiling panel keeps docked drawer open.
    let mut desktop_harness =
        Harness::new(&Root::new::<DrawerDismissHarness>(|| ()), 1280.0, 800.0);
    desktop_harness.press("Test open drawer A");
    assert!(
        desktop_harness
            .texts
            .values()
            .any(|t| t == "drawer:true:false"),
        "expected visible docked drawer: {:?}",
        desktop_harness.texts
    );
    desktop_harness.press("Test open tile");
    assert!(
        desktop_harness
            .texts
            .values()
            .any(|t| t == "drawer:true:false"),
        "docked desktop drawer should stay open when opening a tiling panel: {:?}",
        desktop_harness.texts
    );
}
