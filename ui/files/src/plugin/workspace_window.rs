//! Workspace window plugin bridging Files publications into the window's store.

use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_plugin::{
    api::workspace_window::{FramePhase, FrameServices, HostFacts, WorkspaceWindowPlugin},
    slot::StoreSlotFactory,
};
use octarium_ui_runtime::feature::FeatureHandles;

use super::FilesHandle;
use crate::{
    runtime::FilesWorkspaceOwner,
    store::{self, FilesSlot, FilesSlotFactory},
    window::FilesWindowState,
};

/// The window facts and the store table the Files plugin needs.
///
/// Files keeps no field on the client's model: it writes its own store, which
/// the window's store table.

pub trait FilesPluginHost: 'static {
    type Owner: FilesWorkspaceOwner;

    fn files_state(&self) -> &FilesWindowState;
    fn files_connection_present(&self) -> bool;
}

pub struct FilesPlugin;

/// The selected workspace's active canonical file, from the observation the
/// window's store holds. A view published for another scope answers nothing.
fn compute_active_file<O: FilesWorkspaceOwner>(
    slot: FilesSlot,
    facts: &HostFacts<'_>,
    files: Option<&FilesHandle<O>>,
) -> Option<WorkspaceFileId> {
    let workspace: &WorkspaceKey = facts.selected?;
    slot.with(|store| {
        let scope = store.view.scope.as_ref()?;
        if &scope.workspace != workspace || scope.request != facts.request {
            return None;
        }
        files?.editor(workspace)?.active_file(scope)
    })
}

impl<H: FilesPluginHost> WorkspaceWindowPlugin<H> for FilesPlugin {
    fn store_factories(&self) -> Vec<Box<dyn StoreSlotFactory>> {
        vec![Box::new(FilesSlotFactory)]
    }

    fn on_snapshot(&self, host: &H, services: &FrameServices<'_>, facts: &HostFacts<'_>) {
        if !host.files_connection_present() {
            return;
        }
        let Some(slot) = store::slot(services.stores) else {
            return;
        };
        let files = services
            .table::<FeatureHandles>()
            .and_then(|table| table.get::<FilesHandle<H::Owner>>());
        let active = compute_active_file(slot, facts, files);
        slot.write(|store| {
            store.apply_window_state(active, host.files_state().composing.get_untracked());
        });
        if let Some(files) = files {
            let _ = files.try_take();
            let publication = files.snapshot();
            if publication.scope.request == 0 || publication.scope.request == facts.request {
                slot.write(|store| store.apply_snapshot(publication.value));
            }
        }
    }

    fn on_publish(&self, host: &H, services: &FrameServices<'_>, phase: FramePhase) {
        if phase == FramePhase::PublishBefore
            && let Some(slot) = store::slot(services.stores)
        {
            // Only the file editor can change Files Tree's composition state.
            let composing = host.files_state().composing.get_untracked();
            slot.write(|store| store.set_composing(composing));
        }
    }

    fn on_frame(&self, host: &H, services: &FrameServices<'_>, facts: &HostFacts<'_>) -> bool {
        if !host.files_connection_present() {
            return false;
        }
        let Some(slot) = store::slot(services.stores) else {
            return false;
        };
        let files_handle = services
            .table::<FeatureHandles>()
            .and_then(|table| table.get::<FilesHandle<H::Owner>>());
        if !facts.accepted_snapshot
            && let Some(files) = files_handle
            && let Some(scoped) = files.try_take()
            && (scoped.scope.request == 0 || scoped.scope.request == facts.request)
        {
            slot.write(|store| store.apply_frame(scoped.value));
        }
        let active = compute_active_file(slot, facts, files_handle);
        let composing = host.files_state().composing.get_untracked();
        slot.write(|store| store.apply_window_state(active, composing));
        false
    }
}
