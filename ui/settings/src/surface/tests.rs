use std::{cell::RefCell, rc::Rc};

use nsh_core::{
    ApproxTextEngine, Core,
    element::Root,
    prelude::{IntoElement, Points, ReadSignal, SignalEquals, component, computed, signal_with},
};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::I18n;
use octarium_ui_surface::{
    frame::close::CloseKind,
    plugin::{
        FontTokens, HostBridge, HostDependencies, HostSnapshot, MountMode, PluginRegistry,
        ResourceKey, SurfaceSlot,
    },
};

use super::{SETTINGS_KIND, SettingsPlugin};
use crate::view::panel::SettingsPanel;

fn snapshot() -> HostSnapshot {
    let locale: ReadSignal<Rc<RefCell<I18n>>> = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::default()))),
        SignalEquals::Never,
    )
    .read_only();
    HostSnapshot {
        compact: computed(|| false),
        connected: computed(|| true),
        visible: computed(|| true),
        focused: computed(|| true),
        window_foreground: computed(|| true),
        maximized: computed(|| false),
        bounds: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
        header_visible: computed(|| true),
        clip_scope: computed(|| Some([0.0, 0.0, 1200.0, 800.0])),
        leaf_id: computed(|| Some(0)),
        connection_epoch: computed(|| 0),
        active_resource: computed(|| None),
        placements: computed(Vec::new),
        leaves: computed(Vec::new),
        workspace_id: computed(|| Some("workspace".to_owned())),
        locale,
        font_tokens: computed(FontTokens::default),
    }
}

/// The panel reads the core's ambient executor, so even its construction has
/// to run inside a mounted component.
#[component]
fn SettingsHarness() -> impl IntoElement {
    let panel = SettingsPanel::new(Err("no worker".to_owned()));
    let open = panel.is_open();
    let plugin = SettingsPlugin::new(panel);
    let mut registry = PluginRegistry::new();
    registry.install(&plugin).unwrap();

    let descriptor = registry.descriptor(SETTINGS_KIND).unwrap();
    assert_eq!(descriptor.slot, SurfaceSlot::MainPage);
    assert_eq!(descriptor.mount_mode, MountMode::Inline);
    assert!(!descriptor.persisted);

    let provider = registry.provider(SETTINGS_KIND).unwrap();
    let commands = Rc::new(RefCell::new(Vec::new()));
    let sink = commands.clone();
    let host = HostBridge::new(
        snapshot(),
        HostDependencies::new(Rc::new(move |command| sink.borrow_mut().push(command))),
    );
    let demands = host.demands().clone();
    let instance = provider.instantiate(ResourceKey::new(SETTINGS_KIND, "main"), host);

    assert!(open.get());
    let element = instance.mount();
    assert!(matches!(instance.close_kind(), CloseKind::Direct));
    assert!(instance.begin_close().unwrap().is_none());
    assert!(instance.tab_presentation().is_none());
    let header_hidden = instance
        .hides_compact_header()
        .expect("settings hides the header");
    assert!(header_hidden.get());
    assert!(demands.is_empty(), "settings declares no backend demand");
    assert!(
        commands.borrow().is_empty(),
        "settings dispatches no command"
    );
    instance.on_lifecycle(octarium_ui_surface::plugin::LifecycleEvent::Disposed);
    assert!(!open.get());
    element
}

#[test]
fn the_settings_plugin_registers_and_mounts_one_main_page() {
    let mut core = Core::new(
        ApproxTextEngine,
        nsh_core::Size::new(Points(1200.0), Points(800.0)),
    );
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SettingsHarness>(|| ()));
    core.commit().unwrap();
}
