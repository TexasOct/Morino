//! Generic client-core bridge exported as `MorinoCore`.

use morino_plugin_sdk::contracts::{ActionKind, CloseChoice};
use morino_ui_kit::design::FeedbackLevel;
use morino_ui_surface::plugin::{HostCommand, PlacementHint, ResourceKey, SurfaceSlot};
use nsh_core::prelude::*;
use serde_json::{Value, json};

use crate::core::client::{ClientCore, WorkspaceResourceView};
use crate::core::surface::HostViewUpdate;

/// One host command routed from the Rust surface core to the TSX adapter.
#[derive(Clone, PartialEq, JsObject)]
pub struct CoreHostCommand {
    /// Rust-defined action kind.
    pub action: ActionKind,
    /// JSON-encoded payload fields of that action.
    pub payload_json: String,
}

thread_local! {
    static PENDING_HOST_ACTIONS: std::cell::RefCell<Vec<CoreHostCommand>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static HOST_COMMAND_LISTENERS: std::cell::RefCell<Vec<(u64, Callback<Vec<CoreHostCommand>>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static NEXT_LISTENER_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

pub(super) fn flush_host_commands_for_core(core: Option<&ClientCore>) {
    let has_listeners = HOST_COMMAND_LISTENERS.with(|list| !list.borrow().is_empty());
    if !has_listeners {
        return;
    }
    let mut out = PENDING_HOST_ACTIONS.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
    if let Some(core) = core
        && let Ok(mut frame) = core.surface.frame.try_borrow_mut()
    {
        let commands = frame.state_mut().drain_host_commands();
        if !commands.is_empty() {
            let mut copy = core.locale_cell.borrow_mut();
            out.extend(commands.into_iter().map(|command| {
                let (action, payload) = action_payload(&mut copy, command);
                CoreHostCommand {
                    action,
                    payload_json: payload.to_string(),
                }
            }));
        }
    }
    if out.is_empty() {
        return;
    }
    let listeners: Vec<Callback<Vec<CoreHostCommand>>> =
        HOST_COMMAND_LISTENERS.with(|list| list.borrow().iter().map(|(_, cb)| cb.clone()).collect());
    let last_index = listeners.len().saturating_sub(1);
    let mut commands = Some(out);
    for (idx, listener) in listeners.into_iter().enumerate() {
        let batch = if idx == last_index {
            commands.take().unwrap_or_default()
        } else {
            commands.as_ref().cloned().unwrap_or_default()
        };
        listener.post(batch);
    }
}

fn flush_host_commands() {
    let core = ClientCore::current();
    flush_host_commands_for_core(core.as_deref());
}

pub(super) fn enqueue_host_action(action: ActionKind, payload: Value) {
    PENDING_HOST_ACTIONS.with(|queue| {
        queue.borrow_mut().push(CoreHostCommand {
            action,
            payload_json: payload.to_string(),
        });
    });
    flush_host_commands();
}

/// Unified client core queries and shared definitions for TSX plugins.
#[module]
pub struct MorinoCore;

#[module]
impl MorinoCore {
    /// Whether the shared core has been initialized by a host.
    pub fn is_started() -> bool {
        ClientCore::current().is_some()
    }

    /// Whether the shared core has a selected workspace.
    pub fn has_workspace() -> bool {
        ClientCore::current()
            .map(|core| core.has_workspace())
            .unwrap_or(false)
    }

    /// Returns the latest workspace-scoped resources projected by Rust plugin providers.
    pub fn workspace_resources(kind: String) -> Vec<WorkspaceResourceView> {
        ClientCore::current()
            .map(|core| core.workspace_resources(&kind))
            .unwrap_or_default()
    }

    /// Asks the shared close queue to close one projected panel.
    pub fn request_close_panel(panel_id: String) -> bool {
        let Some(core) = ClientCore::current() else {
            return false;
        };
        if core.headless {
            crate::core::client::with_headless_runtime(|| {
                core.surface.request_close_panel(&panel_id)
            })
        } else {
            core.surface
                .queue_close_command("request_panel", Some(&panel_id), None, None)
        }
    }

    /// Starts the shared Rust window-close confirmation queue.
    /// Returns 2 = proceed immediately, 1 = queued, 0 = rejected/busy.
    pub fn request_window_close(kind: String) -> i32 {
        let Some(core) = ClientCore::current() else {
            return 2;
        };
        if core.headless {
            crate::core::client::with_headless_runtime(|| core.surface.request_window_close(&kind))
        } else {
            if core.surface.window_close_busy() {
                return 0;
            }
            if core
                .surface
                .queue_close_command("request_window", None, Some(&kind), None)
            {
                1
            } else {
                0
            }
        }
    }

    /// Takes the settled window-close result: 0 none, 1 proceed, -1 cancel.
    pub fn take_window_close_result() -> i32 {
        let Some(core) = ClientCore::current() else {
            return 0;
        };
        core.surface.take_window_close_result()
    }

    /// Confirms every awaiting close job in the shared close queue.
    pub fn confirm_close() -> bool {
        let Some(core) = ClientCore::current() else {
            return false;
        };
        if core.headless {
            crate::core::client::with_headless_runtime(|| core.surface.confirm_close())
        } else {
            core.surface
                .queue_close_command("confirm", None, None, None)
        }
    }

    /// Answers a save/discard/keep-open close decision.
    pub fn decide_close(choice: CloseChoice) -> bool {
        let Some(core) = ClientCore::current() else {
            return false;
        };
        let decision = match choice {
            CloseChoice::Save => morino_ui_surface::frame::close::CloseDecision::Save,
            CloseChoice::Discard => morino_ui_surface::frame::close::CloseDecision::Discard,
            CloseChoice::KeepOpen => morino_ui_surface::frame::close::CloseDecision::KeepOpen,
        };
        if core.headless {
            crate::core::client::with_headless_runtime(|| core.surface.decide_close(decision))
        } else {
            core.surface
                .queue_close_command("decide", None, None, Some(decision))
        }
    }

    /// Cancels every pending close request in the shared close queue.
    pub fn cancel_close() -> bool {
        let Some(core) = ClientCore::current() else {
            return false;
        };
        if core.headless {
            crate::core::client::with_headless_runtime(|| core.surface.cancel_close())
        } else {
            core.surface.queue_close_command("cancel", None, None, None)
        }
    }

    /// Pushes the TSX window geometry/focus facts into the shared core immediately.
    pub fn sync_host_view(
        width: f32,
        height: f32,
        compact: bool,
        single_pane: bool,
        keyboard_visible: bool,
        window_foreground: bool,
        _cx: &mut ModuleCx,
    ) {
        let Some(core) = ClientCore::current() else {
            return;
        };
        core.queue_host_view(HostViewUpdate {
            width,
            height,
            compact,
            single_pane,
            keyboard_visible,
            window_foreground,
        });
        core.surface.apply_pending_geometry(&core.host_ui);
    }

    /// Pushes the TSX frame lane size into the shared surface core viewport immediately.
    pub fn sync_frame_size(width: f32, height: f32, _cx: &mut ModuleCx) {
        let Some(core) = ClientCore::current() else {
            return;
        };
        core.queue_frame_size(width, height);
        core.surface.apply_pending_geometry(&core.host_ui);
    }

    /// Subscribes to host commands emitted by Rust plugins and surface handlers,
    /// delivering queued and future commands without polling.
    pub fn on_host_commands(
        #[args(commands)] listener: Callback<Vec<CoreHostCommand>>,
    ) -> Stop {
        let id = NEXT_LISTENER_ID.with(|cell| {
            let id = cell.get();
            cell.set(id.wrapping_add(1).max(1));
            id
        });
        HOST_COMMAND_LISTENERS.with(|list| list.borrow_mut().push((id, listener)));
        flush_host_commands();
        Stop::new(move || {
            HOST_COMMAND_LISTENERS.with(|list| list.borrow_mut().retain(|(entry, _)| *entry != id));
        })
    }

    /// Drains commands queued by Rust plugins/surface handlers for the TSX host.
    pub fn take_host_commands() -> Vec<CoreHostCommand> {
        let mut out = PENDING_HOST_ACTIONS.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
        let Some(core) = ClientCore::current() else {
            return out;
        };
        let commands = core
            .surface
            .frame
            .borrow_mut()
            .state_mut()
            .drain_host_commands();
        let mut copy = core.locale_cell.borrow_mut();
        out.extend(commands.into_iter().map(|command| {
            let (action, payload) = action_payload(&mut copy, command);
            CoreHostCommand {
                action,
                payload_json: payload.to_string(),
            }
        }));
        out
    }
}

fn leaf_id(id: u64) -> String {
    format!("leaf-{id}")
}

fn stage_id(id: u64) -> String {
    format!("stage-{id}")
}

fn slot_label(slot: SurfaceSlot) -> &'static str {
    match slot {
        SurfaceSlot::Tiling => "tiling",
        SurfaceSlot::RightDrawer => "rightDrawer",
        SurfaceSlot::MainPage => "mainPage",
    }
}

fn placement_value(placement: PlacementHint) -> Value {
    match placement {
        PlacementHint::ActivePane => json!("activePane"),
        PlacementHint::NewStage => json!("newStage"),
        PlacementHint::Companion => json!("companion"),
        PlacementHint::SplitRight => json!("splitRight"),
        PlacementHint::SplitDown => json!("splitDown"),
        PlacementHint::Leaf(leaf) => json!({"leaf": leaf_id(leaf)}),
        PlacementHint::AppendToStage => json!("appendToStage"),
        PlacementHint::ReuseOrActive => json!("reuseOrActive"),
    }
}

fn resource_text(resource: &ResourceKey) -> String {
    resource.to_string()
}

fn action_payload(copy: &mut morino_i18n::I18n, command: HostCommand) -> (ActionKind, Value) {
    match command {
        HostCommand::OpenPanel {
            slot,
            resource,
            placement,
        } => (
            ActionKind::OpenPanel,
            json!({
                "kind": resource.kind,
                "slot": slot_label(slot),
                "resource": resource_text(&resource),
                "placement": placement_value(placement),
            }),
        ),
        HostCommand::SendToPanel {
            resource,
            action,
            payload,
        } => (
            ActionKind::SendToPanel,
            json!({"resource": resource_text(&resource), "action": action, "payload": payload}),
        ),
        HostCommand::FocusPanel(resource) => (
            ActionKind::FocusPanel,
            json!({"resource": resource_text(&resource)}),
        ),
        HostCommand::ContentFocus(resource) => (
            ActionKind::ContentFocus,
            json!({"resource": resource_text(&resource)}),
        ),
        HostCommand::ClosePanel(resource) => (
            ActionKind::ClosePanel,
            json!({"resource": resource_text(&resource)}),
        ),
        HostCommand::RetirePanel(resource) => (
            ActionKind::RetirePanel,
            json!({"resource": resource_text(&resource)}),
        ),
        HostCommand::RetirePanels(resources) => (
            ActionKind::RetirePanels,
            json!({"resources": resources.iter().map(resource_text).collect::<Vec<_>>()}),
        ),
        HostCommand::SplitLeaf { leaf, axis } => (
            ActionKind::SplitLeaf,
            json!({
                "leaf": leaf_id(leaf),
                "axis": match axis {
                    morino_ui_surface::frame::SplitAxis::Horizontal => "horizontal",
                    morino_ui_surface::frame::SplitAxis::Vertical => "vertical",
                },
            }),
        ),
        HostCommand::ToggleMaximizeLeaf(leaf) => (
            ActionKind::ToggleMaximizeLeaf,
            json!({"leaf": leaf_id(leaf)}),
        ),
        HostCommand::RestoreTucked(resource) => (
            ActionKind::RestoreTucked,
            json!({"resource": resource_text(&resource)}),
        ),
        HostCommand::ActivateStage(stage) => {
            (ActionKind::ActivateStage, json!({"stage": stage_id(stage)}))
        }
        HostCommand::FocusStageLeaf { stage, leaf } => (
            ActionKind::FocusStageLeaf,
            json!({"stage": stage_id(stage), "leaf": leaf_id(leaf)}),
        ),
        HostCommand::CombineIntoSplit {
            source,
            target,
            edge,
        } => (
            ActionKind::CombineIntoSplit,
            json!({
                "source": resource_text(&source),
                "target": resource_text(&target),
                "edge": match edge {
                    morino_ui_surface::frame::SplitEdge::Left => "left",
                    morino_ui_surface::frame::SplitEdge::Right => "right",
                    morino_ui_surface::frame::SplitEdge::Top => "top",
                    morino_ui_surface::frame::SplitEdge::Bottom => "bottom",
                },
            }),
        ),
        HostCommand::DetachLeafToStage(leaf) => (
            ActionKind::DetachLeafToStage,
            json!({"leaf": leaf_id(leaf)}),
        ),
        HostCommand::DetachLeafToStageNear {
            leaf,
            target_stage,
            after,
        } => (
            ActionKind::DetachLeafToStageNear,
            json!({"leaf": leaf_id(leaf), "targetStage": stage_id(target_stage), "after": after}),
        ),
        HostCommand::ReorderStages { stage, to_index } => (
            ActionKind::ReorderStages,
            json!({"stage": stage_id(stage), "toIndex": to_index}),
        ),
        HostCommand::SwapStageLeaves {
            stage,
            first,
            second,
        } => (
            ActionKind::SwapStageLeaves,
            json!({"stage": stage_id(stage), "first": leaf_id(first), "second": leaf_id(second)}),
        ),
        HostCommand::ReorderSplitLeaf {
            stage,
            source,
            target,
            after,
        } => (
            ActionKind::ReorderSplitLeaf,
            json!({
                "stage": stage_id(stage),
                "source": leaf_id(source),
                "target": leaf_id(target),
                "after": after,
            }),
        ),
        HostCommand::CloseOtherPanels(resource) => (
            ActionKind::CloseOtherPanels,
            json!({"resource": resource_text(&resource)}),
        ),
        HostCommand::CloseLeaf(leaf) => (ActionKind::CloseLeaf, json!({"leaf": leaf_id(leaf)})),
        HostCommand::FocusLeaf(leaf) => (ActionKind::FocusLeaf, json!({"leaf": leaf_id(leaf)})),
        HostCommand::InvokeAddMenu {
            kind,
            id,
            placement,
        } => (
            ActionKind::InvokeAddMenu,
            json!({"kind": kind, "id": id, "placement": placement_value(placement)}),
        ),
        HostCommand::ResizeSplit { index, ratio } => (
            ActionKind::ResizeSplit,
            json!({"index": index, "ratio": ratio}),
        ),
        HostCommand::ResetSplit(index) => (ActionKind::ResetSplit, json!({"index": index})),
        HostCommand::FlipSplitAxis(index) => (ActionKind::FlipSplitAxis, json!({"index": index})),
        HostCommand::SwapSplitChildren(index) => {
            (ActionKind::SwapSplitChildren, json!({"index": index}))
        }
        HostCommand::EqualizeSplits => (ActionKind::EqualizeSplits, json!({})),
        HostCommand::BeginTabDrag(resource) => (
            ActionKind::BeginTabDrag,
            json!({"resource": resource_text(&resource)}),
        ),
        HostCommand::UpdateTabDrag(point) => (
            ActionKind::UpdateTabDrag,
            json!({"point": {"x": point[0], "y": point[1]}}),
        ),
        HostCommand::FinishTabDrag => (ActionKind::FinishTabDrag, json!({})),
        HostCommand::CancelTabDrag => (ActionKind::CancelTabDrag, json!({})),
        HostCommand::ShowDrawer(drawer_id) => {
            (ActionKind::ShowDrawer, json!({"drawerId": drawer_id}))
        }
        HostCommand::CloseDrawer => (ActionKind::CloseDrawer, json!({})),
        HostCommand::FinishCloseDrawer => (ActionKind::FinishCloseDrawer, json!({})),
        HostCommand::ResizeDrawer(width) => (ActionKind::ResizeDrawer, json!({"width": width})),
        HostCommand::ToggleMaximizeSelf => (ActionKind::ToggleMaximizeSelf, json!({})),
        HostCommand::CloseSelf => (ActionKind::CloseSelf, json!({})),
        HostCommand::SwitchWorkspace(workspace) => (
            ActionKind::SwitchWorkspace,
            json!({"workspaceKey": workspace}),
        ),
        HostCommand::ShowToast { message, level } => (
            ActionKind::ShowToast,
            json!({
                "message": copy.render(&message),
                "level": match level {
                    FeedbackLevel::Error => "error",
                    FeedbackLevel::Warning => "warning",
                    FeedbackLevel::Info => "info",
                },
            }),
        ),
        HostCommand::RequestModal(modal) => (
            ActionKind::RequestModal,
            json!({
                "title": copy.render(&modal.title),
                "message": modal.detail.as_ref().map(|text| copy.render(text)),
                "confirmLabel": modal.confirm_label.as_ref().map(|text| copy.render(text)),
                "cancelLabel": modal.cancel_label.as_ref().map(|text| copy.render(text)),
            }),
        ),
        HostCommand::RequestReconnect => (ActionKind::RequestReconnect, json!({})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use morino_domain::settings::locale::SupportedLocale;
    use morino_i18n::{I18n, message::UiText};

    #[test]
    fn host_commands_serialize_into_the_shared_action_contract() {
        let mut copy = I18n::new(SupportedLocale::EnUs);
        let (action, payload) = action_payload(
            &mut copy,
            HostCommand::ShowToast {
                message: UiText::verbatim("boom"),
                level: FeedbackLevel::Error,
            },
        );
        assert_eq!(action, ActionKind::ShowToast);
        assert_eq!(payload["message"], "boom");
        assert_eq!(payload["level"], "error");

        let resource = ResourceKey::new("session", "abc");
        let (action, payload) = action_payload(&mut copy, HostCommand::RetirePanel(resource));
        assert_eq!(action, ActionKind::RetirePanel);
        assert_eq!(payload["resource"], "session:abc");

        let (action, payload) = action_payload(&mut copy, HostCommand::RequestReconnect);
        assert_eq!(action, ActionKind::RequestReconnect);
        assert_eq!(payload, json!({}));
    }
}
