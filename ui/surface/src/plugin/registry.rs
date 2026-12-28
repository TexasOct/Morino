//! The provider catalog: one entry per kind, one drawer per id.
//!
//! Registration is checked: a duplicate plugin id, panel kind or drawer id is
//! refused instead of silently shadowing the earlier contribution.

use std::{collections::BTreeMap, error::Error, fmt, rc::Rc};

use morino_api::WorkspaceKey;
use morino_domain::workspace::{SyncedTabKey, SyncedTabRecord, WorkspaceTabsState};

use crate::plugin::{
    HostBridge, ResourceKey,
    descriptor::{DrawerSpec, PanelDescriptor, SurfaceSlot},
    service::ServiceContainer,
    r#trait::{MorinoPlugin, PanelProvider},
};

/// Why a registration was refused.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RegistryError {
    DuplicatePlugin(&'static str),
    DuplicateKind(&'static str),
    DuplicateDrawer(&'static str),
    DrawerWithoutRightDrawSlot(&'static str),
    MissingDrawerSpec(&'static str),
}

impl fmt::Display for RegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicatePlugin(id) => write!(formatter, "plugin already installed: {id}"),
            Self::DuplicateKind(kind) => write!(formatter, "panel kind already registered: {kind}"),
            Self::DuplicateDrawer(id) => write!(formatter, "drawer already registered: {id}"),
            Self::DrawerWithoutRightDrawSlot(kind) => {
                write!(formatter, "drawer declared outside RightDrawer: {kind}")
            }
            Self::MissingDrawerSpec(kind) => {
                write!(formatter, "RightDrawer panel has no drawer spec: {kind}")
            }
        }
    }
}

impl Error for RegistryError {}

/// The installed plugin catalog.
#[derive(Default)]
pub struct PluginRegistry {
    plugins: Vec<&'static str>,
    providers: BTreeMap<&'static str, Rc<dyn PanelProvider>>,
    drawers: BTreeMap<&'static str, DrawerSpec>,
    frame_ready_hooks: Vec<Box<dyn FnOnce(HostBridge)>>,
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install one plugin and everything it registers.
    pub fn install(&mut self, plugin: &dyn MorinoPlugin) -> Result<(), RegistryError> {
        let id = plugin.id();
        if self.plugins.contains(&id) {
            return Err(RegistryError::DuplicatePlugin(id));
        }
        self.plugins.push(id);
        plugin.register(self);
        Ok(())
    }

    /// Schedule a one-shot hook invoked once the Surface frame is constructed.
    pub fn on_frame_ready(&mut self, hook: impl FnOnce(HostBridge) + 'static) {
        self.frame_ready_hooks.push(Box::new(hook));
    }

    pub(crate) fn notify_frame_ready(&mut self, host: HostBridge) {
        for hook in self.frame_ready_hooks.drain(..) {
            hook(host.clone());
        }
    }

    /// Register one provider, checking its descriptor against the catalog.
    pub fn register_provider(
        &mut self,
        provider: Rc<dyn PanelProvider>,
    ) -> Result<(), RegistryError> {
        let descriptor = provider.descriptor();
        if self.providers.contains_key(descriptor.kind) {
            return Err(RegistryError::DuplicateKind(descriptor.kind));
        }
        match (descriptor.slot, &descriptor.drawer) {
            (SurfaceSlot::RightDrawer, None) => {
                return Err(RegistryError::MissingDrawerSpec(descriptor.kind));
            }
            (SurfaceSlot::RightDrawer, Some(drawer)) => {
                if self.drawers.contains_key(drawer.id) {
                    return Err(RegistryError::DuplicateDrawer(drawer.id));
                }
                self.drawers.insert(drawer.id, drawer.clone());
            }
            (_, Some(drawer)) => {
                return Err(RegistryError::DrawerWithoutRightDrawSlot(drawer.id));
            }
            (_, None) => {}
        }
        self.providers.insert(descriptor.kind, provider);
        Ok(())
    }

    pub fn provider(&self, kind: &str) -> Option<Rc<dyn PanelProvider>> {
        self.providers.get(kind).cloned()
    }

    pub fn descriptor(&self, kind: &str) -> Option<PanelDescriptor> {
        self.providers
            .get(kind)
            .map(|provider| provider.descriptor())
    }

    /// The static spelling of a kind, for restoring persisted resources.
    pub fn static_kind(&self, kind: &str) -> Option<&'static str> {
        self.providers
            .get_key_value(kind)
            .map(|(static_kind, _)| *static_kind)
    }

    /// Resolves a daemon-synced tab key to a provider-owned panel resource key.
    pub fn resource_for_synced_tab(
        &self,
        workspace: &WorkspaceKey,
        key: &SyncedTabKey,
    ) -> Option<ResourceKey> {
        self.providers
            .values()
            .find_map(|provider| provider.resource_for_synced_tab(workspace, key))
    }

    /// Resolves a panel resource key back to its daemon-synced tab key.
    pub fn synced_tab_for_resource(
        &self,
        workspace: &WorkspaceKey,
        resource: &ResourceKey,
    ) -> Option<SyncedTabKey> {
        self.provider(resource.kind)?
            .synced_tab_for_resource(workspace, resource)
    }

    /// Resolves the persisted label for a synced tab record via its owning provider.
    pub fn synced_tab_persisted_label(
        &self,
        workspace: &WorkspaceKey,
        record: &SyncedTabRecord,
        existing: Option<&str>,
    ) -> Option<String> {
        if let Some(provider) = self.providers.values().find(|provider| {
            provider
                .resource_for_synced_tab(workspace, &record.key)
                .is_some()
        }) {
            return provider.synced_tab_persisted_label(workspace, record, existing);
        }
        existing.map(str::to_owned)
    }

    /// Broadcasts daemon-synced workspace tab records to every registered provider.
    pub fn apply_synced_workspace_tabs(
        &self,
        workspace: &WorkspaceKey,
        tabs: &WorkspaceTabsState,
        services: &ServiceContainer,
    ) {
        for provider in self.providers.values() {
            provider.apply_synced_workspace_tabs(workspace, tabs, services);
        }
    }

    pub fn descriptors(&self) -> impl Iterator<Item = PanelDescriptor> + '_ {
        self.providers
            .values()
            .map(|provider| provider.descriptor())
    }

    pub fn providers(&self) -> impl Iterator<Item = &Rc<dyn PanelProvider>> + '_ {
        self.providers.values()
    }

    /// Drawers sorted by declared order, then id.
    pub fn drawers(&self) -> Vec<DrawerSpec> {
        let mut drawers: Vec<DrawerSpec> = self.drawers.values().cloned().collect();
        drawers.sort_by_key(|drawer| (drawer.order, drawer.id));
        drawers
    }

    pub fn drawer(&self, id: &str) -> Option<DrawerSpec> {
        self.drawers.get(id).cloned()
    }

    pub fn drawer_static_id(&self, id: &str) -> Option<&'static str> {
        self.drawers
            .get_key_value(id)
            .map(|(static_id, _)| *static_id)
    }

    pub fn plugin_count(&self) -> usize {
        self.plugins.len()
    }

    pub fn provider_count(&self) -> usize {
        self.providers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }
}
