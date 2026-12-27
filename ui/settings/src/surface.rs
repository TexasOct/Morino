//! Settings as a surface plugin: one `MainPage` panel, no tiling.

use std::{cell::Cell, rc::Rc};

use morino_ui_surface::{
    frame::close::{CloseJob, CloseKind, ClosePromptItem},
    plugin::{
        GuardKind, HostBridge, HostCommand, LifecycleEvent, MorinoPlugin, MountMode,
        PanelDescriptor, PanelInstance, PanelProvider, PluginRegistry, ResourceKey, SurfaceSlot,
    },
};
use nsh_core::prelude::{AnyElement, IntoElement, Memo, computed};

use crate::view::panel::SettingsPanel;

/// The kind of the single settings panel.
pub const SETTINGS_KIND: &str = "morino.settings";

/// Installs the Settings feature.
pub struct SettingsPlugin {
    panel: SettingsPanel,
}

impl SettingsPlugin {
    pub fn new(panel: SettingsPanel) -> Self {
        crate::i18n::register();
        Self { panel }
    }
}

impl MorinoPlugin for SettingsPlugin {
    fn id(&self) -> &'static str {
        SETTINGS_KIND
    }

    fn register(&self, registry: &mut PluginRegistry) {
        let prefs = self.panel.client_preferences();
        registry.on_frame_ready(move |host| {
            host.services().register(Rc::new(prefs));
        });
        let provider = SettingsProvider {
            panel: self.panel.clone(),
        };
        registry
            .register_provider(Rc::new(provider))
            .expect("the settings kind is registered once");
    }
}

struct SettingsProvider {
    panel: SettingsPanel,
}

impl PanelProvider for SettingsProvider {
    fn descriptor(&self) -> PanelDescriptor {
        PanelDescriptor::new(SETTINGS_KIND, SurfaceSlot::MainPage, MountMode::Inline)
            .persisted(false)
            .occludes_native(true)
            .with_icon("settings")
    }

    fn merge_key(&self, _resource: &ResourceKey) -> Option<String> {
        Some("settings".to_owned())
    }

    fn instantiate(&self, resource: ResourceKey, host: HostBridge) -> Box<dyn PanelInstance> {
        self.panel.is_open().set(true);
        Box::new(SettingsInstance {
            resource,
            panel: self.panel.clone(),
            compact_hidden: computed(|| true),
            disposed: Rc::new(Cell::new(false)),
            host,
        })
    }

    fn close_summary(&self, _targets: &[&dyn PanelInstance]) -> Option<ClosePromptItem> {
        None
    }
}

struct SettingsInstance {
    resource: ResourceKey,
    panel: SettingsPanel,
    compact_hidden: Memo<bool>,
    disposed: Rc<Cell<bool>>,
    host: HostBridge,
}

impl PanelInstance for SettingsInstance {
    fn mount(&self) -> AnyElement {
        let blocked = self.panel.interaction_blocked();
        let guards = self.host.guards().clone();
        nsh_core::prelude::effect(move || {
            if blocked.get() {
                let lease = guards.acquire(GuardKind::NavigationBlock);
                nsh_core::prelude::cleanup(move || drop(lease));
            }
        });
        self.panel.page().into_element()
    }

    fn mount_navigation(&self, on_select: Rc<dyn Fn()>) -> Option<AnyElement> {
        let requests = self.panel.navigation_requests();
        let initial = requests.get_untracked();
        let open = self.panel.is_open();
        let disposed = self.disposed.clone();
        let host = self.host.clone();
        let resource = self.resource.clone();
        nsh_core::prelude::effect(move || {
            if requests.get() != initial {
                nsh_core::prelude::untracked(|| on_select());
            }
        });
        nsh_core::prelude::effect(move || {
            if !open.get() && !disposed.get() {
                let host = host.clone();
                let resource = resource.clone();
                nsh_core::element::spawn(async move {
                    host.dispatch(HostCommand::ClosePanel(resource));
                });
            }
        });
        Some(self.panel.sidebar().into_element())
    }

    fn on_lifecycle(&self, event: LifecycleEvent) {
        if matches!(event, LifecycleEvent::Disposed) {
            self.disposed.set(true);
            self.panel.is_open().set(false);
        }
    }

    fn hides_compact_header(&self) -> Option<Memo<bool>> {
        Some(self.compact_hidden)
    }

    fn close_kind(&self) -> CloseKind {
        CloseKind::Direct
    }

    fn begin_close(&self) -> Result<Option<Box<dyn CloseJob>>, String> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use morino_domain::settings::locale::SupportedLocale;
    use morino_i18n::I18n;
    use morino_ui_surface::{
        frame::close::CloseKind,
        plugin::{
            FontTokens, HostBridge, HostDependencies, HostSnapshot, LifecycleEvent, LinkPhase,
            MountMode, PluginRegistry, ResourceKey, SurfaceSlot,
        },
    };
    use nsh_core::{
        ApproxTextEngine, Core,
        element::Root,
        prelude::{
            IntoElement, Points, ReadSignal, SignalEquals, component, computed, signal_with,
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
            single_pane: computed(|| false),
            keyboard_visible: computed(|| false),
            connected: computed(|| true),
            link_phase: computed(|| LinkPhase::Connected),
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
            visible_resources: computed(Vec::new),
            tucked_resources: computed(Vec::new),
            stage_placements: computed(Vec::new),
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
        instance.on_lifecycle(LifecycleEvent::Disposed);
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
}
