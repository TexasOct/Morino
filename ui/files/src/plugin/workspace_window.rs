//! Workspace window plugin bridging Files publications into the window's store.

use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_plugin::{
    api::workspace_window::{FramePhase, FrameServices, HostFacts, WorkspaceWindowPlugin},
    slot::StoreSlotFactory,
};
use octarium_ui_runtime::feature::FeatureHandles;

use super::FilesPublications;
use crate::{
    store::{self, FilesSlot, FilesSlotFactory},
    window::FilesWindowState,
};

pub struct FilesPlugin;

/// The publication view, when this frame carries the Files runtime.
fn files<'a>(services: &'a FrameServices<'_>) -> Option<&'a FilesPublications> {
    services
        .table::<FeatureHandles>()
        .and_then(|table| table.get::<FilesPublications>())
}

fn files_present(services: &FrameServices<'_>) -> bool {
    files(services).is_some()
}

/// Whether the file editor is composing, which only it can change.
fn files_composing(services: &FrameServices<'_>) -> bool {
    services
        .window
        .get::<FilesWindowState>()
        .is_some_and(|window| window.composing.get_untracked())
}

/// The selected workspace's active canonical file, from the observation the
/// window's store holds. A view published for another scope answers nothing.
fn compute_active_file(
    slot: FilesSlot,
    facts: &HostFacts<'_>,
    files: Option<&FilesPublications>,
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

impl WorkspaceWindowPlugin for FilesPlugin {
    fn store_factories(&self) -> Vec<Box<dyn StoreSlotFactory>> {
        vec![Box::new(FilesSlotFactory)]
    }

    fn on_snapshot(&self, services: &FrameServices<'_>, facts: &HostFacts<'_>) {
        if !files_present(services) {
            return;
        }
        let Some(slot) = store::slot(services.stores) else {
            return;
        };
        let files = files(services);
        let active = compute_active_file(slot, facts, files);
        slot.write(|store| {
            store.apply_window_state(active, files_composing(services));
        });
        if let Some(files) = files {
            let _ = files.try_take();
            let publication = files.snapshot();
            if publication.scope.request == 0 || publication.scope.request == facts.request {
                slot.write(|store| store.apply_snapshot(publication.value));
            }
        }
    }

    fn on_publish(&self, services: &FrameServices<'_>, phase: FramePhase) {
        if phase == FramePhase::PublishBefore
            && let Some(slot) = store::slot(services.stores)
        {
            // Only the file editor can change Files Tree's composition state.
            let composing = files_composing(services);
            slot.write(|store| store.set_composing(composing));
        }
    }

    fn on_frame(&self, services: &FrameServices<'_>, facts: &HostFacts<'_>) -> bool {
        if !files_present(services) {
            return false;
        }
        let Some(slot) = store::slot(services.stores) else {
            return false;
        };
        let files_handle = services
            .table::<FeatureHandles>()
            .and_then(|table| table.get::<FilesPublications>());
        if !facts.accepted_snapshot
            && let Some(files) = files_handle
            && let Some(scoped) = files.try_take()
            && (scoped.scope.request == 0 || scoped.scope.request == facts.request)
        {
            slot.write(|store| store.apply_frame(scoped.value));
        }
        let active = compute_active_file(slot, facts, files_handle);
        let composing = files_composing(services);
        slot.write(|store| store.apply_window_state(active, composing));
        false
    }
}
