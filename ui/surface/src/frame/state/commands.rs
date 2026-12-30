//! Host command draining/application, feedback queues, and persistence restore helpers.

use std::{collections::BTreeMap, rc::Rc};

use morino_i18n::message::UiText;
use morino_ui_kit::design::FeedbackLevel;

use super::{
    FrameState,
    tiling::LeafId,
    types::{DrawerState, FrameError, Instance, InstanceFacts, QueuedCommand},
};
use crate::{
    frame::{
        closing::CloseQueue,
        stage::{StageId, StageState},
    },
    plugin::{HostCommand, InstanceKey, LifecycleEvent, ModalRequest, PlacementHint, ResourceKey},
};

impl FrameState {
    pub fn take_toasts(&mut self) -> Vec<(UiText, FeedbackLevel)> {
        std::mem::take(&mut self.toasts)
    }

    pub fn take_modals(&mut self) -> Vec<ModalRequest> {
        std::mem::take(&mut self.modals)
    }

    pub fn take_reconnect_request(&mut self) -> bool {
        std::mem::take(&mut self.reconnect_requested)
    }

    pub fn take_workspace_switch(&mut self) -> Option<String> {
        self.pending_workspace.take()
    }

    /// Apply every command plugins queued since the last drain.
    /// Drains queued host commands as raw commands for a host adapter that
    /// renders its own surface (for example the TSX shell).
    pub fn drain_host_commands(&mut self) -> Vec<HostCommand> {
        let queued = std::mem::take(&mut *self.commands.borrow_mut());
        queued.into_iter().map(|entry| entry.command).collect()
    }

    pub fn drain_commands(&mut self) -> Vec<Result<(), FrameError>> {
        self.drain_commands_with_navigation().0
    }

    /// Apply queued commands while coalescing consecutive background retirement
    /// commands into a single atomic pass. Returns `(results, has_user_command)`.
    pub fn drain_commands_with_navigation(&mut self) -> (Vec<Result<(), FrameError>>, bool) {
        let mut results = Vec::new();
        let mut has_user_command = false;
        for _ in 0..16 {
            let queued: Vec<QueuedCommand> = self.commands.borrow_mut().drain(..).collect();
            if queued.is_empty() {
                break;
            }
            let mut retire_batch: Vec<ResourceKey> = Vec::new();
            let mut retire_count = 0_usize;
            for queued in queued {
                if let Some(source) = &queued.source
                    && !self.instances.contains_key(source)
                {
                    continue;
                }
                match queued.command {
                    HostCommand::RetirePanel(resource) => {
                        retire_batch.push(resource);
                        retire_count += 1;
                    }
                    HostCommand::RetirePanels(resources) => {
                        retire_batch.extend(resources);
                        retire_count += 1;
                    }
                    command => {
                        if !retire_batch.is_empty() {
                            let res = self.retire_resources(&retire_batch);
                            retire_batch.clear();
                            for _ in 0..retire_count {
                                results.push(res.clone());
                            }
                            retire_count = 0;
                        }
                        if !command.is_background_sync() {
                            has_user_command = true;
                        }
                        results.push(self.apply_command(queued.source.as_ref(), command));
                    }
                }
            }
            if !retire_batch.is_empty() {
                let res = self.retire_resources(&retire_batch);
                for _ in 0..retire_count {
                    results.push(res.clone());
                }
            }
        }
        self.sync_facts();
        (results, has_user_command)
    }

    pub fn apply_command(
        &mut self,
        source: Option<&InstanceKey>,
        command: HostCommand,
    ) -> Result<(), FrameError> {
        match command {
            HostCommand::OpenPanel {
                slot,
                resource,
                placement,
            } => self.open_panel(slot, resource, placement).map(|_| ()),
            HostCommand::SendToPanel {
                resource,
                action,
                payload,
            } => {
                let keys: Vec<InstanceKey> = self
                    .instances
                    .values()
                    .filter(|instance| instance.key.resource == resource)
                    .map(|instance| instance.key.clone())
                    .collect();
                if keys.is_empty() {
                    return Err(FrameError::UnknownPanel(resource));
                }
                for key in keys {
                    if let Some(instance) = self.instances.get(&key) {
                        instance.instance.handle_action(&action, &payload);
                    }
                }
                Ok(())
            }
            HostCommand::FocusPanel(resource) => self.focus_resource(&resource),
            HostCommand::ContentFocus(resource) => self.content_focus(&resource),
            HostCommand::ClosePanel(resource) => self.request_close_resource(&resource),
            HostCommand::RetirePanel(resource) => self.retire_resource(&resource),
            HostCommand::RetirePanels(resources) => self.retire_resources(&resources),
            HostCommand::SplitLeaf { leaf, axis } => self.split_leaf(leaf, axis).map(|_| ()),
            HostCommand::ToggleMaximizeLeaf(leaf) => {
                self.toggle_maximize(leaf);
                Ok(())
            }
            HostCommand::RestoreTucked(resource) => self.restore_tucked(resource),
            HostCommand::ActivateStage(stage) => {
                self.activate_stage(stage);
                Ok(())
            }
            HostCommand::FocusStageLeaf { stage, leaf } => self.focus_stage_leaf(stage, leaf),
            HostCommand::CombineIntoSplit {
                source,
                target,
                edge,
            } => self.combine_into_split(&source, &target, edge).map(|_| ()),
            HostCommand::DetachLeafToStage(leaf) => self.detach_leaf_to_stage(leaf).map(|_| ()),
            HostCommand::DetachLeafToStageNear {
                leaf,
                target_stage,
                after,
            } => self
                .detach_leaf_to_stage_near(leaf, target_stage, after)
                .map(|_| ()),
            HostCommand::ReorderStages { stage, to_index } => {
                self.reorder_stages(stage, to_index);
                Ok(())
            }
            HostCommand::SwapStageLeaves {
                stage,
                first,
                second,
            } => {
                self.swap_stage_leaves(stage, first, second);
                Ok(())
            }
            HostCommand::ReorderSplitLeaf {
                stage,
                source,
                target,
                after,
            } => {
                self.reorder_split_leaf(stage, source, target, after);
                Ok(())
            }
            HostCommand::CloseOtherPanels(resource) => self.close_other_panels(&resource),
            HostCommand::CloseLeaf(leaf) => self.close_leaf(leaf),
            HostCommand::FocusLeaf(leaf) => self.focus_leaf(leaf),
            HostCommand::InvokeAddMenu {
                kind,
                id,
                placement,
            } => {
                if let PlacementHint::Leaf(leaf) = placement {
                    let _ = self.focus_leaf(leaf);
                }
                if let Some(provider) = self.registry.provider(kind) {
                    provider.invoke_add_menu(id.as_ref(), placement, self.host_bridge());
                }
                Ok(())
            }
            HostCommand::ResizeSplit { index, ratio } => {
                self.set_split_ratio(index, ratio);
                Ok(())
            }
            HostCommand::ResetSplit(index) => {
                self.set_split_ratio(index, 0.5);
                Ok(())
            }
            HostCommand::FlipSplitAxis(index) => {
                self.flip_split_axis(index);
                Ok(())
            }
            HostCommand::SwapSplitChildren(index) => {
                self.swap_split_children(index);
                Ok(())
            }
            HostCommand::EqualizeSplits => {
                self.equalize_splits();
                Ok(())
            }
            HostCommand::BeginTabDrag(resource) => {
                let key = self
                    .instance_for_resource(&resource)
                    .map(|instance| instance.key.clone())
                    .ok_or(FrameError::UnknownPanel(resource))?;
                self.begin_drag(&key)
            }
            HostCommand::UpdateTabDrag(pointer) => {
                self.update_drag(pointer);
                Ok(())
            }
            HostCommand::FinishTabDrag => self.finish_drag().map(|_| ()),
            HostCommand::CancelTabDrag => {
                self.cancel_drag();
                Ok(())
            }
            HostCommand::ShowDrawer(id) => self.show_drawer(id),
            HostCommand::CloseDrawer => {
                self.begin_close_drawer();
                Ok(())
            }
            HostCommand::FinishCloseDrawer => {
                self.finish_close_drawer();
                Ok(())
            }
            HostCommand::ResizeDrawer(width) => {
                if width.is_finite() {
                    self.set_drawer_width(Some(width));
                }
                Ok(())
            }
            HostCommand::ToggleMaximizeSelf => {
                let leaf = source
                    .and_then(|key| self.instances.get(key))
                    .map(|instance| instance.leaf)
                    .unwrap_or_else(|| self.active_leaf());
                self.toggle_maximize(leaf);
                Ok(())
            }
            HostCommand::CloseSelf => {
                let key = source
                    .cloned()
                    .ok_or_else(|| FrameError::UnknownPanel(ResourceKey::new("frame", "self")))?;
                self.request_close(&key)
            }
            HostCommand::SwitchWorkspace(workspace) => {
                self.pending_workspace = Some(workspace);
                Ok(())
            }
            HostCommand::ShowToast { message, level } => {
                self.toasts.push((message, level));
                Ok(())
            }
            HostCommand::RequestModal(request) => {
                self.modals.push(request);
                Ok(())
            }
            HostCommand::RequestReconnect => {
                self.reconnect_requested = true;
                Ok(())
            }
        }
    }

    /// Dispatch a command as if one instance had sent it.
    pub fn dispatch_from(
        &mut self,
        source: Option<&InstanceKey>,
        command: HostCommand,
    ) -> Result<(), FrameError> {
        self.apply_command(source, command)
    }

    /// A `'static` sink over this frame's command queue, for rendered
    /// controls that cannot borrow the frame.
    pub fn command_sink(&self) -> Rc<dyn Fn(HostCommand)> {
        let commands = self.commands.clone();
        let wake = self.services.command_wake.clone();
        Rc::new(move |command| {
            commands.borrow_mut().push(QueuedCommand {
                source: None,
                command,
            });
            if let Some(wake) = &wake {
                wake();
            }
        })
    }

    /// Replace all stages in the frame cleanly; used by persistence after validation.
    pub(crate) fn reset_stages(&mut self, stages: Vec<StageState>, active_stage: StageId) {
        self.drag.cancel();
        self.commands.borrow_mut().clear();
        let existing: Vec<Instance> = std::mem::take(&mut self.instances).into_values().collect();
        for instance in existing {
            instance.instance.on_lifecycle(LifecycleEvent::Disposed);
        }
        self.stages = if stages.is_empty() {
            vec![StageState::single(0, 0)]
        } else {
            stages
        };
        self.active_stage = if self.stage_index(active_stage).is_some() {
            active_stage
        } else {
            self.stages[0].id
        };
        self.next_stage = self.stages.iter().map(|stage| stage.id).max().unwrap_or(0) + 1;
        self.next_leaf = self
            .stages
            .iter()
            .flat_map(|stage| stage.panes.keys().copied())
            .max()
            .unwrap_or(0)
            + 1;
        self.persisted_labels.clear();
        self.main_page = None;
        self.close_queue = CloseQueue::new();
        self.close_errors.clear();
        self.drawer = DrawerState::default();
        self.layout_generation = self.layout_generation.wrapping_add(1);
        self.toasts.clear();
        self.modals.clear();
        self.pending_workspace = None;
        self.sync_facts();
    }

    /// Stage the labels restored from one persisted document before the
    /// document's panels are instantiated.
    pub(crate) fn set_persisted_labels(&mut self, labels: BTreeMap<ResourceKey, String>) {
        self.persisted_labels = labels;
    }

    /// Create one instance bound to an existing leaf without touching the
    /// pane's tab list; persistence restores the list separately.
    pub(crate) fn instantiate_at(
        &mut self,
        resource: &ResourceKey,
        leaf: LeafId,
    ) -> Result<InstanceKey, FrameError> {
        let key = self.instance_key(resource);
        if self.instances.contains_key(&key) {
            return Ok(key);
        }
        let provider = self
            .registry
            .provider(resource.kind)
            .ok_or(FrameError::UnknownKind(resource.kind))?;
        let descriptor = provider.descriptor();
        let merge = provider.merge_key(resource);
        let drag_policy = provider.drag_policy();
        let bridge = self.bridge_for(key.clone()).with_restored(true);
        let instance = provider.instantiate(resource.clone(), bridge);
        self.instances.insert(
            key.clone(),
            Instance {
                key: key.clone(),
                leaf,
                slot: descriptor.slot,
                kind: descriptor.kind,
                merge,
                drag_policy,
                close_weight: descriptor.close_order_weight,
                instance,
                last_active_seq: 0,
                last_facts: InstanceFacts::default(),
            },
        );
        Ok(key)
    }

    pub(crate) fn set_pane(
        &mut self,
        leaf: LeafId,
        items: Vec<ResourceKey>,
        selected: Option<ResourceKey>,
    ) {
        if let Some(pane) = self.pane_mut(leaf) {
            pane.selected = selected.filter(|selected| items.contains(selected));
            pane.items = items;
            if pane.selected.is_none() {
                pane.selected = pane.items.first().cloned();
            }
        }
        self.sync_facts();
    }

    pub(crate) fn set_drawer_state(&mut self, drawer: DrawerState) {
        self.drawer = drawer;
    }
}
