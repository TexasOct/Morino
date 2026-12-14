//! Settings as a surface plugin: one `MainPage` panel, no tiling.

use std::{cell::Cell, rc::Rc};

use nsh_core::prelude::{AnyElement, IntoElement, Memo, computed};

use octarium_ui_surface::plugin::{
    GuardKind, HostBridge, LifecycleEvent, MountMode, OctariumPlugin, PanelDescriptor,
    PanelInstance, PanelProvider, PluginRegistry, SurfaceSlot,
};
use octarium_ui_surface::{
    frame::close::{CloseJob, CloseKind, ClosePromptItem},
    plugin::ResourceKey,
};

use crate::view::panel::SettingsPanel;

/// The kind of the single settings panel.
pub const SETTINGS_KIND: &str = "octarium.settings";

/// Installs the Settings feature.
pub struct SettingsPlugin {
    panel: SettingsPanel,
}

impl SettingsPlugin {
    pub fn new(panel: SettingsPanel) -> Self {
        Self { panel }
    }
}

impl OctariumPlugin for SettingsPlugin {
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
                on_select();
            }
        });
        nsh_core::prelude::effect(move || {
            if !open.get() && !disposed.get() {
                host.dispatch(octarium_ui_surface::plugin::HostCommand::ClosePanel(
                    resource.clone(),
                ));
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
mod tests;
