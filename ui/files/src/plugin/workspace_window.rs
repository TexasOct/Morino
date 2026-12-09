//! Workspace window plugin bridging Files publications into the window's store.

use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_plugin::{
    api::workspace_window::{FramePhase, HostFacts, WorkspaceWindowPlugin},
    slot::{StoreSlotFactory, StoreSlots},
};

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
/// The handle table the frame driver passed, when it is ours.
fn handle_table(
    features: &dyn std::any::Any,
) -> Option<&octarium_ui_runtime::feature::FeatureHandles> {
    features.downcast_ref::<octarium_ui_runtime::feature::FeatureHandles>()
}

pub trait FilesPluginHost: 'static {
    type Owner: FilesWorkspaceOwner;

    fn files_state(&self) -> &FilesWindowState;
    fn files_connection_present(&self) -> bool;
    fn poll_file_name(&self);
    fn poll_file_navigation(&self);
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

    fn on_snapshot(
        &self,
        host: &H,
        stores: &StoreSlots,
        features: &dyn std::any::Any,
        facts: &HostFacts<'_>,
    ) {
        if !host.files_connection_present() {
            return;
        }
        let Some(slot) = store::slot(stores) else {
            return;
        };
        let files = handle_table(features).and_then(|table| table.get::<FilesHandle<H::Owner>>());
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

    fn on_publish(
        &self,
        host: &H,
        stores: &StoreSlots,
        _features: &dyn std::any::Any,
        phase: FramePhase,
    ) {
        if phase == FramePhase::PublishBefore
            && let Some(slot) = store::slot(stores)
        {
            // Only the file editor can change Files Tree's composition state.
            let composing = host.files_state().composing.get_untracked();
            slot.write(|store| store.set_composing(composing));
        }
    }

    fn on_frame(
        &self,
        host: &H,
        stores: &StoreSlots,
        features: &dyn std::any::Any,
        facts: &HostFacts<'_>,
    ) {
        if !host.files_connection_present() {
            return;
        }
        let Some(slot) = store::slot(stores) else {
            return;
        };
        let files_handle =
            handle_table(features).and_then(|table| table.get::<FilesHandle<H::Owner>>());
        if !facts.accepted_snapshot
            && let Some(files) = files_handle
            && let Some(scoped) = files.try_take()
            && (scoped.scope.request == 0 || scoped.scope.request == facts.request)
        {
            slot.write(|store| store.apply_frame(scoped.value));
        }
        host.poll_file_name();
        host.poll_file_navigation();
        let active = compute_active_file(slot, facts, files_handle);
        let composing = host.files_state().composing.get_untracked();
        slot.write(|store| store.apply_window_state(active, composing));
    }
}
