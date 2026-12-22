//! The assembled Workspace Frame: frame state, the one retained layer and
//! every derived render projection.

use crate::frame::{
    DIVIDER_GAP, DRAG_GHOST_HANDLE_HEIGHT, DragAnchor, DragPreview, DrawerLayoutMode,
    DrawerSegment, DrawerStage, FrameError, FrameLayoutDocument, FrameState, LeafId, PaneCardModel,
    PersistError, ResizeLimits, RetainedLayerHost, RetainedProjection, SinglePaneReason, SplitAxis,
    SplitHandle, SplitterLayout, StageId, TopStripGeometry, TuckedTab, pane_cards, pane_splitter,
};
use crate::plugin::{DragPolicy, HostCommand, InstanceKey, PaneHeaderDivider, ResourceKey};
use nsh_base::{HandleEdge, resize_handle};
use nsh_core::{
    AccessibilityActionDef, AccessibilityValue, LayoutCurve, LayoutTransition,
    geometry::Axis,
    keymap::When,
    overlay::{Align, Placement},
    prelude::*,
};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::menu::{
    fit_menu_body, fit_menu_popup_style, menu_item_with_leading, menu_separator, reactive_menu_item,
};
use octarium_ui_kit::{
    design::{dimension, motion},
    occlusion::{Popup, context_menu, modal as occlusion_modal},
    style::{
        self, ColorRole, ModernStyled, StatusLight, SurfaceRole, shape, space, typography, weight,
    },
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

/// Every layer the stage draws, in z order.
#[derive(Clone, Debug)]
pub struct FrameLayers {
    /// Layer 0: pane cards with their tab strips and inline bodies.
    pub cards: Vec<PaneCardModel>,
    /// Layer 1: the flat retained native views, keyed by instance.
    pub retained: Vec<RetainedProjection>,
    /// Layer 2: split handles.
    pub dividers: Vec<[f32; 4]>,
    pub split_handles: Vec<SplitHandle>,
    /// Layer 3: the drag preview, when a drag is in flight.
    pub drag_preview: Option<[f32; 4]>,
    pub live_preview: Option<DragPreview>,
    pub drag_pointer: Option<[f32; 2]>,
    pub drag_title: Option<String>,
    /// The right drawer, docked or overlaid.
    pub drawer: DrawerStage,
    pub active_leaf: LeafId,
    pub maximized: Option<LeafId>,
    pub single_pane: SinglePaneReason,
    pub tucked: Vec<TuckedTab>,
}

fn project(state: &FrameState, retained: &RetainedLayerHost) -> FrameLayers {
    let stage = state.stage_geometry();
    let drag_state = state.drag().state();
    let drag_title = drag_state.and_then(|drag| {
        state
            .instance(&drag.source)
            .and_then(|instance| instance.instance.tab_presentation())
            .map(|pres| pres.title.get_untracked())
            .or_else(|| Some(drag.source.resource.key.clone()))
    });
    FrameLayers {
        cards: pane_cards(state),
        retained: retained.projections(),
        dividers: stage
            .split_handles
            .iter()
            .map(|handle| handle.rect)
            .collect(),
        split_handles: stage.split_handles,
        drag_preview: state.drag().preview(state),
        live_preview: state.drag().live_preview().cloned(),
        drag_pointer: drag_state.map(|d| d.pointer),
        drag_title,
        drawer: stage.drawer,
        active_leaf: state.active_leaf(),
        maximized: state.maximized_leaf(),
        single_pane: stage.single_pane,
        tucked: state.tucked_tabs(),
    }
}

fn cards_structure_changed(current: &[PaneCardModel], next: &[PaneCardModel]) -> bool {
    current.len() != next.len()
        || current.iter().zip(next.iter()).any(|(left, right)| {
            left.leaf != right.leaf
                || left.active != right.active
                || left.tabs != right.tabs
                || left.inline != right.inline
        })
}

fn drawer_segment_structure_changed(current: &[DrawerSegment], next: &[DrawerSegment]) -> bool {
    current.len() != next.len()
        || current.iter().zip(next.iter()).any(|(left, right)| {
            left.id != right.id
                || left.title != right.title
                || left.icon != right.icon
                || left.order != right.order
        })
}

#[derive(Clone, PartialEq)]
pub(super) struct FloatingGhostMeta {
    id: u64,
    resource: crate::plugin::ResourceKey,
    title: String,
    status: Option<StatusLight>,
    anchor: DragAnchor,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DragMotionTarget {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub rotate_z: f32,
    pub rotate_x: f32,
    pub rotate_y: f32,
}

impl Default for DragMotionTarget {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            rotate_z: 0.0,
            rotate_x: 0.0,
            rotate_y: 0.0,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct DragMotion {
    pub(super) ghost: Signal<Option<FloatingGhostMeta>>,
    pub(super) target: Signal<DragMotionTarget>,
    next_id: Stored<Cell<u64>>,
    pub(super) lane_origin: Stored<Cell<Option<(f32, f32)>>>,
    pub(super) lane_ref: Stored<Cell<Option<ElementRef>>>,
    tilt_generation: Stored<Cell<u64>>,
}

impl DragMotion {
    pub(super) fn new() -> Self {
        Self {
            ghost: signal(None),
            target: signal(DragMotionTarget::default()),
            next_id: stored(Cell::new(0)),
            lane_origin: stored(Cell::new(None)),
            lane_ref: stored(Cell::new(None)),
            tilt_generation: stored(Cell::new(0)),
        }
    }

    fn start(
        &self,
        resource: crate::plugin::ResourceKey,
        title: String,
        status: Option<StatusLight>,
        anchor: DragAnchor,
        pointer_page: [f32; 2],
        lane_origin: [f32; 2],
    ) -> u64 {
        let id = self.next_id.with(|cell| {
            let next = cell.get().wrapping_add(1);
            cell.set(next);
            next
        });
        let [x, y] = anchor.ghost_origin(pointer_page, lane_origin);
        self.target.set(DragMotionTarget {
            x,
            y,
            ..DragMotionTarget::default()
        });
        self.ghost.set(Some(FloatingGhostMeta {
            id,
            resource,
            title,
            status,
            anchor,
        }));
        id
    }

    fn move_to(&self, pointer_page: [f32; 2], lane_origin: [f32; 2], vx: f32, vy: f32) {
        let Some(anchor) = self.ghost.with_untracked(|g| g.as_ref().map(|m| m.anchor)) else {
            return;
        };
        let [x, y] = anchor.ghost_origin(pointer_page, lane_origin);
        let (rotate_z, rotate_x, rotate_y) = drag_tilt_target(vx, vy);
        self.target.set(DragMotionTarget {
            x,
            y,
            scale: 1.0,
            rotate_z,
            rotate_x,
            rotate_y,
        });
        let generation = self.tilt_generation.with(|cell| {
            let next = cell.get().wrapping_add(1);
            cell.set(next);
            next
        });
        if rotate_z == 0.0 && rotate_x == 0.0 && rotate_y == 0.0 {
            return;
        }
        let target = self.target;
        let tilt_generation = self.tilt_generation;
        let _ = set_timeout(
            Duration::from_millis(motion::DRAG_TILT_DECAY_MS),
            move || {
                if tilt_generation
                    .try_with(|cell| cell.get())
                    .is_none_or(|current| current != generation)
                {
                    return;
                }
                let mut next = target.get_untracked();
                if next.rotate_z == 0.0 && next.rotate_x == 0.0 && next.rotate_y == 0.0 {
                    return;
                }
                next.rotate_z = 0.0;
                next.rotate_x = 0.0;
                next.rotate_y = 0.0;
                target.set(next);
            },
        );
    }

    fn clear(&self) {
        self.tilt_generation.with(|cell| {
            cell.set(cell.get().wrapping_add(1));
        });
        if self.ghost.with_untracked(Option::is_some) {
            self.ghost.set(None);
        }
        self.target.set(DragMotionTarget::default());
    }

    pub(super) fn is_dragging_resource(&self, resource: &crate::plugin::ResourceKey) -> bool {
        self.ghost
            .with(|g| g.as_ref().is_some_and(|meta| &meta.resource == resource))
    }
}

pub(super) fn drag_tilt_target(vx: f32, vy: f32) -> (f32, f32, f32) {
    if !vx.is_finite() || !vy.is_finite() {
        return (0.0, 0.0, 0.0);
    }
    (
        (vx * 0.0024).clamp(-motion::DRAG_ROTATE_Z_LIMIT, motion::DRAG_ROTATE_Z_LIMIT),
        (-vy * 0.0030).clamp(-motion::DRAG_TILT_X_LIMIT, motion::DRAG_TILT_X_LIMIT),
        (vx * 0.0040).clamp(-motion::DRAG_TILT_Y_LIMIT, motion::DRAG_TILT_Y_LIMIT),
    )
}

fn drag_follow_spring() -> Spring {
    Spring {
        stiffness: motion::DRAG_FOLLOW_STIFFNESS,
        damping: motion::DRAG_FOLLOW_DAMPING,
        ..Default::default()
    }
}

fn drag_scale_spring() -> Spring {
    Spring {
        stiffness: motion::DRAG_SCALE_STIFFNESS,
        damping: motion::DRAG_SCALE_DAMPING,
        ..Default::default()
    }
}

fn drag_tilt_spring() -> Spring {
    Spring {
        stiffness: motion::DRAG_TILT_STIFFNESS,
        damping: motion::DRAG_TILT_DAMPING,
        ..Default::default()
    }
}

#[derive(Clone)]
pub(super) struct DragResponderSpec {
    pub(super) resource: crate::plugin::ResourceKey,
    pub(super) leaf: LeafId,
    pub(super) tab_rect: Option<Rc<Cell<Option<[f32; 4]>>>>,
    pub(super) drag_motion: DragMotion,
    pub(super) frame_ref: Rc<RefCell<WorkspaceFrame>>,
    pub(super) sink: Rc<dyn Fn(HostCommand)>,
    pub(super) blocked: Memo<bool>,
}

pub(super) fn attach_drag_responder(element: View, spec: DragResponderSpec) -> View {
    let origin: Rc<Cell<Option<(f32, f32)>>> = Rc::new(Cell::new(None));
    let latest_page: Rc<Cell<Option<(f32, f32)>>> = Rc::new(Cell::new(None));
    let released = Rc::new(Cell::new(false));
    let task: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));

    let grant_origin = origin.clone();
    let grant_latest = latest_page.clone();
    let grant_released = released.clone();
    let grant_task = task.clone();
    let grant_spec = spec.clone();

    let move_origin = origin.clone();
    let move_latest = latest_page.clone();
    let move_motion = spec.drag_motion;
    let move_frame = spec.frame_ref.clone();
    let move_sink = spec.sink.clone();

    let release_origin = origin.clone();
    let release_latest = latest_page.clone();
    let release_flag = released.clone();
    let release_motion = spec.drag_motion;
    let release_sink = spec.sink.clone();

    let cancel_origin = origin;
    let cancel_latest = latest_page;
    let cancel_flag = released;
    let cancel_task = task;
    let cancel_motion = spec.drag_motion;
    let cancel_sink = spec.sink;

    let blocked = spec.blocked;
    let is_dragging = {
        let resource = spec.resource.clone();
        let motion = spec.drag_motion;
        move || motion.is_dragging_resource(&resource)
    };
    element
        .cursor(Cursor::Grab)
        .style_when(is_dragging, |s| s.cursor(Cursor::Grabbing))
        .claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
            let delta = request.event.gesture.delta;
            if !blocked.get_untracked() && delta.x.0.hypot(delta.y.0) >= 4.0 {
                request.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_grant(move |event: &ResponderEvent| {
            if let Some(prev) = grant_task.borrow_mut().take() {
                prev.cancel();
            }
            grant_released.set(false);
            let page = (event.page.x.0, event.page.y.0);
            grant_latest.set(Some(page));
            let card_rect = {
                let frame = grant_spec.frame_ref.borrow();
                frame
                    .layers
                    .cards
                    .iter()
                    .find(|entry| entry.leaf == grant_spec.leaf)
                    .map_or([0.0; 4], |entry| entry.rect)
            };
            let (title, status) = {
                let frame = grant_spec.frame_ref.borrow();
                let entry = frame.state.instance_for_resource(&grant_spec.resource);
                let pres = entry.and_then(|i| i.instance.tab_presentation());
                let title = pres
                    .as_ref()
                    .map(|p| p.title.get_untracked())
                    .unwrap_or_else(|| grant_spec.resource.key.clone());
                let status = entry
                    .and_then(|i| i.instance.tab_status())
                    .map(|s| s.get_untracked());
                (title, status)
            };
            let cached_origin = grant_spec.drag_motion.lane_origin.with(|cell| cell.get());
            (grant_spec.sink)(HostCommand::BeginTabDrag(grant_spec.resource.clone()));
            let ghost_id = if let Some((ox, oy)) = cached_origin {
                grant_origin.set(Some((ox, oy)));
                let anchor = match &grant_spec.tab_rect {
                    Some(tab_rect) => {
                        DragAnchor::for_tab(card_rect, tab_rect.get(), [page.0, page.1], [ox, oy])
                    }
                    None => DragAnchor::for_header(card_rect, [page.0, page.1], [ox, oy]),
                };
                let id = grant_spec.drag_motion.start(
                    grant_spec.resource.clone(),
                    title.clone(),
                    status,
                    anchor,
                    [page.0, page.1],
                    [ox, oy],
                );
                (grant_spec.sink)(HostCommand::UpdateTabDrag([page.0 - ox, page.1 - oy]));
                Some(id)
            } else {
                grant_origin.set(None);
                None
            };
            let Some(lane_el) = grant_spec.drag_motion.lane_ref.with(|cell| cell.get()) else {
                return;
            };
            let measured = lane_el.measure();
            let origin = grant_origin.clone();
            let latest = grant_latest.clone();
            let released = grant_released.clone();
            let sink = grant_spec.sink.clone();
            let motion = grant_spec.drag_motion;
            let resource = grant_spec.resource.clone();
            let tab_rect = grant_spec.tab_rect.clone();
            *grant_task.borrow_mut() = Some(spawn(async move {
                let Some(root) = measured.await else {
                    if ghost_id.is_none() {
                        motion.clear();
                        sink(HostCommand::CancelTabDrag);
                    }
                    return;
                };
                let root_origin = (root.page.x.0, root.page.y.0);
                motion.lane_origin.with(|cell| cell.set(Some(root_origin)));
                origin.set(Some(root_origin));
                if released.get() {
                    released.set(false);
                    origin.set(None);
                    latest.set(None);
                    motion.clear();
                    sink(HostCommand::FinishTabDrag);
                    return;
                }
                let current_page = latest.get().unwrap_or(page);
                if let Some(expected_id) = ghost_id {
                    let still_same = motion
                        .ghost
                        .with_untracked(|g| g.as_ref().is_some_and(|m| m.id == expected_id));
                    if still_same {
                        motion.move_to(
                            [current_page.0, current_page.1],
                            [root_origin.0, root_origin.1],
                            0.0,
                            0.0,
                        );
                        sink(HostCommand::UpdateTabDrag([
                            current_page.0 - root_origin.0,
                            current_page.1 - root_origin.1,
                        ]));
                    }
                } else {
                    let anchor = match &tab_rect {
                        Some(tab_rect) => DragAnchor::for_tab(
                            card_rect,
                            tab_rect.get(),
                            [current_page.0, current_page.1],
                            [root_origin.0, root_origin.1],
                        ),
                        None => DragAnchor::for_header(
                            card_rect,
                            [current_page.0, current_page.1],
                            [root_origin.0, root_origin.1],
                        ),
                    };
                    motion.start(
                        resource,
                        title,
                        status,
                        anchor,
                        [current_page.0, current_page.1],
                        [root_origin.0, root_origin.1],
                    );
                    sink(HostCommand::UpdateTabDrag([
                        current_page.0 - root_origin.0,
                        current_page.1 - root_origin.1,
                    ]));
                }
            }));
        })
        .on_responder_move(move |event: &ResponderEvent| {
            let page = (event.page.x.0, event.page.y.0);
            move_latest.set(Some(page));
            if let Some((ox, oy)) = move_origin.get() {
                move_motion.move_to(
                    [page.0, page.1],
                    [ox, oy],
                    event.gesture.vx,
                    event.gesture.vy,
                );
                let stage_ptr = [page.0 - ox, page.1 - oy];
                let should_dispatch = {
                    let frame = move_frame.borrow();
                    let drag = frame.state.drag();
                    !drag.is_active()
                        || drag
                            .state()
                            .is_some_and(|s| drag.resolve_target_at(stage_ptr) != s.target)
                };
                if should_dispatch {
                    move_sink(HostCommand::UpdateTabDrag(stage_ptr));
                }
            }
        })
        .on_responder_release(move |event: &ResponderEvent| {
            let page = (event.page.x.0, event.page.y.0);
            release_latest.set(Some(page));
            release_motion.clear();
            if let Some((ox, oy)) = release_origin.get() {
                release_origin.set(None);
                release_latest.set(None);
                release_flag.set(false);
                release_sink(HostCommand::UpdateTabDrag([page.0 - ox, page.1 - oy]));
                release_sink(HostCommand::FinishTabDrag);
            } else {
                release_flag.set(true);
            }
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            cancel_flag.set(false);
            cancel_origin.set(None);
            cancel_latest.set(None);
            if let Some(prev) = cancel_task.borrow_mut().take() {
                prev.cancel();
            }
            cancel_motion.clear();
            cancel_sink(HostCommand::CancelTabDrag);
        })
}

#[derive(Clone, PartialEq)]
struct TabStripSignature {
    stages: Vec<(StageId, Vec<(LeafId, Option<ResourceKey>, bool)>)>,
    tucked: Vec<TuckedTab>,
    main_page_open: bool,
    layout_generation: u64,
}

impl TabStripSignature {
    fn capture(state: &FrameState) -> Self {
        let stages = state
            .stages()
            .iter()
            .map(|stage| {
                let leaves = stage
                    .leaf_order()
                    .into_iter()
                    .filter_map(|leaf| {
                        let pane = stage.panes.get(&leaf)?;
                        let selected = pane
                            .selected
                            .clone()
                            .or_else(|| pane.items.first().cloned());
                        let tucked = stage.maximized_leaf.is_some_and(|max| max != leaf);
                        Some((leaf, selected, tucked))
                    })
                    .collect();
                (stage.id, leaves)
            })
            .collect();
        Self {
            stages,
            tucked: state.tucked_tabs(),
            main_page_open: state.main_page().is_some(),
            layout_generation: state.layout_generation(),
        }
    }
}

#[derive(Clone, Copy)]
struct FloatingDrawerMotion {
    offset_x: Signal<f32>,
    offset_y: Signal<f32>,
    scrim_opacity: Signal<f32>,
    entering: Signal<bool>,
    animating: Signal<bool>,
    portal: Signal<bool>,
}

impl FloatingDrawerMotion {
    fn new(initially_open: bool) -> Self {
        Self {
            offset_x: signal(0.0_f32),
            offset_y: signal(0.0_f32),
            scrim_opacity: signal(if initially_open { 1.0_f32 } else { 0.0_f32 }),
            entering: signal(true),
            animating: signal(false),
            portal: signal(false),
        }
    }
}

/// The engine a client mounts: state plus its one retained host.
pub struct WorkspaceFrame {
    pub(super) state: FrameState,
    retained: RetainedLayerHost,
    pub(super) layers: FrameLayers,
    chrome_version: u64,
    drawer_version: u64,
    pub(super) tab_strip_version: u64,
    last_tab_strip: TabStripSignature,
    last_layout_generation: u64,
    last_main_page: Option<InstanceKey>,
    last_pending_close: usize,
    drag_motion: Rc<Cell<Option<DragMotion>>>,
    floating_drawer_motion: Rc<Cell<Option<FloatingDrawerMotion>>>,
    pub(super) top_strip_page_geometry: Rc<RefCell<TopStripGeometry>>,
}

impl WorkspaceFrame {
    pub fn new(state: FrameState) -> Self {
        let mut retained = RetainedLayerHost::default();
        retained.sync(&state);
        let layers = project(&state, &retained);
        let last_tab_strip = TabStripSignature::capture(&state);
        let last_layout_generation = state.layout_generation();
        let last_main_page = state.main_page().cloned();
        let last_pending_close = state.close_queue().pending();
        Self {
            state,
            retained,
            layers,
            chrome_version: 0,
            drawer_version: 0,
            tab_strip_version: 0,
            last_tab_strip,
            last_layout_generation,
            last_main_page,
            last_pending_close,
            drag_motion: Rc::new(Cell::new(None)),
            floating_drawer_motion: Rc::new(Cell::new(None)),
            top_strip_page_geometry: Rc::new(RefCell::new(TopStripGeometry::default())),
        }
    }

    /// Mount provider-contributed sidebar sections, registering the shared
    /// [`AddMenuService`] so sidebar `+` triggers stay aligned with the tab strip.
    pub fn sidebar_sections(frame: Rc<RefCell<Self>>) -> Vec<AnyElement> {
        let weak_entries = Rc::downgrade(&frame);
        let weak_rows = Rc::downgrade(&frame);
        let service = crate::plugin::AddMenuService {
            has_entries: Rc::new(move || {
                weak_entries.upgrade().is_some_and(|frame| {
                    let f = frame.borrow();
                    !f.state.add_menu_entries().is_empty()
                        || !f.state.tiling_launch_items().is_empty()
                })
            }),
            build_rows: Rc::new(move |locale, blocked| {
                weak_rows.upgrade().map_or_else(Vec::new, |frame| {
                    let f = frame.borrow();
                    crate::frame::tab_strip::add_menu_rows(
                        &f.state,
                        locale,
                        blocked,
                        f.state.command_sink(),
                    )
                })
            }),
        };
        let borrowed = frame.borrow();
        borrowed
            .state
            .services()
            .services
            .register(Rc::new(service));
        borrowed.state.sidebar_sections()
    }

    pub(super) fn ensure_drag_motion(&self) -> DragMotion {
        if let Some(motion) = self.drag_motion.get() {
            motion
        } else {
            let motion = DragMotion::new();
            self.drag_motion.set(Some(motion));
            motion
        }
    }

    fn ensure_floating_drawer_motion(&self) -> FloatingDrawerMotion {
        if let Some(motion) = self.floating_drawer_motion.get() {
            motion
        } else {
            let initially_open = self.layers.drawer.visible && self.state.main_page().is_none();
            let motion = FloatingDrawerMotion::new(initially_open);
            self.floating_drawer_motion.set(Some(motion));
            motion
        }
    }

    /// Recompute every projection after a change. Call once per render.
    pub fn sync(&mut self) {
        self.retained.sync(&self.state);
        let next = project(&self.state, &self.retained);
        let next_tab_strip = TabStripSignature::capture(&self.state);
        let layout_generation = self.state.layout_generation();
        let main_page = self.state.main_page().cloned();
        let pending_close = self.state.close_queue().pending();
        let chrome_changed = cards_structure_changed(&self.layers.cards, &next.cards)
            || self.layers.maximized != next.maximized
            || self.layers.single_pane != next.single_pane
            || self.layers.active_leaf != next.active_leaf
            || self.last_layout_generation != layout_generation
            || self.last_main_page != main_page
            || self.last_pending_close != pending_close;
        if chrome_changed {
            self.chrome_version = self.chrome_version.wrapping_add(1);
        }
        if next_tab_strip != self.last_tab_strip {
            self.tab_strip_version = self.tab_strip_version.wrapping_add(1);
            self.last_tab_strip = next_tab_strip;
        }
        let drawer_changed = self.layers.drawer.mode != next.drawer.mode
            || self.layers.drawer.is_mounted() != next.drawer.is_mounted()
            || drawer_segment_structure_changed(
                &self.layers.drawer.segments,
                &next.drawer.segments,
            )
            || self.last_layout_generation != layout_generation
            || self.last_main_page != main_page;
        if drawer_changed {
            self.drawer_version = self.drawer_version.wrapping_add(1);
        }
        self.layers = next;
        self.last_layout_generation = layout_generation;
        self.last_main_page = main_page;
        self.last_pending_close = pending_close;
    }

    pub fn layers(&self) -> &FrameLayers {
        &self.layers
    }

    pub fn state(&self) -> &FrameState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut FrameState {
        &mut self.state
    }

    pub fn retained(&self) -> &RetainedLayerHost {
        &self.retained
    }

    #[cfg(test)]
    pub(crate) fn drawer_version(&self) -> u64 {
        self.drawer_version
    }

    /// Apply commands plugins queued, then re-project.
    pub fn drain_commands(&mut self) -> Vec<Result<(), FrameError>> {
        let results = self.state.drain_commands();
        self.sync();
        results
    }

    /// Apply a drag drop, then re-project.
    pub fn finish_drag(&mut self) -> Result<bool, FrameError> {
        let moved = self.state.finish_drag();
        self.sync();
        moved
    }

    pub fn layout_document(&self) -> FrameLayoutDocument {
        FrameLayoutDocument::capture(&self.state)
    }

    /// Rebuild from a stored layout; a refused document leaves the frame as
    /// it was and the caller keeps the default layout.
    pub fn restore_layout(&mut self, document: &FrameLayoutDocument) -> Result<(), PersistError> {
        FrameLayoutDocument::restore(&mut self.state, document)?;
        self.sync();
        Ok(())
    }

    pub fn close_summary(&self) -> Option<crate::frame::close::ClosePrompt> {
        self.state.close_queue().summary()
    }

    pub fn demand_snapshot(
        &self,
    ) -> nsh_core::prelude::Memo<std::collections::HashSet<crate::plugin::DemandKey>> {
        self.state.demands().snapshot()
    }
}

impl WorkspaceFrame {
    pub fn render(self) -> AnyElement {
        Self::mount(Rc::new(RefCell::new(self)), signal(0).read_only())
    }

    /// Mount the workspace top tab strip into the client titlebar, sharing drag
    /// coordination with [`WorkspaceFrame::mount`].
    pub fn mount_tab_strip(frame: Rc<RefCell<Self>>, revision: ReadSignal<u64>) -> AnyElement {
        super::tab_strip::mount_tab_strip(frame, revision)
    }

    /// Mount the mobile header tab-count badge, add trigger, and tabs bottom sheet.
    pub fn mount_mobile_tab_controls(
        frame: Rc<RefCell<Self>>,
        revision: ReadSignal<u64>,
    ) -> AnyElement {
        super::tab_strip::mount_mobile_tab_controls(frame, revision)
    }

    /// Mount the mobile full-screen right drawer at the shell root so it covers
    /// the top safe area and header bar.
    pub fn mount_mobile_drawer(frame: Rc<RefCell<Self>>, revision: ReadSignal<u64>) -> AnyElement {
        let (drawer_motion, compact) = {
            let f = frame.borrow();
            let motion = f.ensure_floating_drawer_motion();
            motion.portal.set(true);
            (motion, f.state.snapshot().compact)
        };
        let panel_width_frame = frame.clone();
        let drawer_panel_width = computed(move || {
            revision.get();
            panel_width_frame.borrow().layers.drawer.effective_width()
        });
        let closing_frame = frame.clone();
        let drawer_closing = computed(move || {
            revision.get();
            closing_frame.borrow().layers.drawer.closing
        });
        let portal_key = frame.clone();
        let portal_drawer = frame;
        each(
            move || {
                revision.get();
                vec![(compact.get(), portal_key.borrow().drawer_version)]
            },
            |id| *id,
            move |key, _| {
                let (is_compact, _) = key.get_untracked();
                if !is_compact {
                    return view().hidden();
                }
                let frame = portal_drawer.borrow();
                let stage = &frame.layers.drawer;
                if stage.is_mounted()
                    && stage.mode.is_overlay()
                    && frame.state.main_page().is_none()
                {
                    frame.floating_drawer_layer(
                        stage,
                        portal_drawer.clone(),
                        revision,
                        drawer_panel_width,
                        drawer_closing,
                        drawer_motion,
                        true,
                    )
                } else {
                    view().hidden()
                }
            },
        )
        .into_element()
    }

    /// Keep native bodies outside the changing chrome. A new projection
    /// updates the keyed row's geometry without adopting the element twice.
    pub fn mount(frame: Rc<RefCell<Self>>, revision: ReadSignal<u64>) -> AnyElement {
        super::focus::FocusWindow::install();
        let compact = frame.borrow().state.snapshot().compact;
        provide_context(style::MobileSurface(compact));
        let drag_motion = {
            let mut f = frame.borrow_mut();
            f.retained.enable_live_mount();
            f.ensure_drag_motion()
        };
        let chrome = frame.clone();
        let pages = frame.clone();
        let slots = frame.clone();
        let splits = frame.clone();
        let splits_item = frame.clone();
        let drag = frame.clone();
        let drag_preview = frame.clone();
        let drag_escape = frame.clone();
        let escape_motion = drag_motion;
        effect(move || {
            revision.get();
            let (active, sink) = {
                let frame = drag_escape.borrow();
                (frame.state.drag().is_active(), frame.state.command_sink())
            };
            if active {
                on_key_with(
                    "escape",
                    KeyOptions {
                        when: When::Always,
                        ..Default::default()
                    },
                    move |_| {
                        escape_motion.clear();
                        sink(HostCommand::CancelTabDrag);
                    },
                );
            }
        });
        let sync_frame = frame.clone();
        let sync_motion = drag_motion;
        let was_active = Cell::new(false);
        effect(move || {
            revision.get();
            let (active, main_page_open) = {
                let frame = sync_frame.borrow();
                (
                    frame.state.drag().is_active(),
                    frame.state.main_page().is_some(),
                )
            };
            if (was_active.replace(active) && !active) || main_page_open {
                sync_motion.clear();
            }
        });
        let drawer_key = frame.clone();
        let drawer = frame.clone();
        let retained = each(
            move || {
                revision.get();
                slots.borrow().layers.retained.clone()
            },
            |slot| slot.key.clone(),
            move |slot, _| {
                let key = slot.get_untracked().key;
                let (sink, guards, retained_compact) = {
                    let frame = frame.borrow();
                    (
                        frame.state.command_sink(),
                        frame.state.guards().clone(),
                        frame.state.snapshot().compact,
                    )
                };
                let mount_frame = frame.clone();
                let focus_slot = slot;
                let body = crate::frame::focus::boundary(
                    key.resource.clone(),
                    sink,
                    guards,
                    frame.borrow().state.snapshot_for(&key),
                    move || focus_slot.get_untracked().visible,
                    move || {
                        let frame = mount_frame.borrow();
                        let slot_body = frame
                            .retained
                            .slot(&key)
                            .and_then(|entry| entry.element.take());
                        if let Some((owner, body)) = slot_body {
                            cleanup(move || owner.dispose());
                            body
                        } else {
                            frame.retained.record_mount(&key);
                            frame
                                .state
                                .instance(&key)
                                .expect("projected instance")
                                .instance
                                .mount()
                        }
                    },
                );
                crate::frame::retained_tile_body_with_header(
                    &element_ref(),
                    move || {
                        let r = slot.with(|p| p.rect.unwrap_or_default());
                        let b = if retained_compact.get() {
                            0.0
                        } else {
                            dimension::BORDER
                        };
                        [
                            r[0] + b,
                            r[1] + b,
                            (r[2] - 2.0 * b).max(0.0),
                            (r[3] - 2.0 * b).max(0.0),
                        ]
                    },
                    move || slot.with(|p| p.header_visible),
                    move || slot.with(|p| p.visible),
                )
                .rounded_b(move || {
                    px(if retained_compact.get() {
                        0.0
                    } else {
                        (shape::PANE - dimension::BORDER).max(0.0)
                    })
                })
                .style_when(
                    move || !slot.with(|p| p.header_visible),
                    |s| {
                        s.rounded(move || {
                            px(if retained_compact.get() {
                                0.0
                            } else {
                                (shape::PANE - dimension::BORDER).max(0.0)
                            })
                        })
                    },
                )
                .child(body)
            },
        );
        let split_handles = each(
            move || {
                revision.get();
                let frame = splits.borrow();
                if frame.state.main_page().is_some() || frame.state.drag().is_active() {
                    Vec::new()
                } else {
                    frame.layers.split_handles.clone()
                }
            },
            |handle| (handle.index, handle.axis),
            move |handle, _| {
                let initial = handle.get_untracked();
                let index = initial.index;
                let axis = match initial.axis {
                    SplitAxis::Horizontal => Axis::Horizontal,
                    SplitAxis::Vertical => Axis::Vertical,
                };
                let layout = computed(move || {
                    let h = handle.get();
                    SplitterLayout {
                        bounds: h.rect,
                        ratio: h.ratio,
                        available: h.available,
                    }
                });
                let limits = computed(move || {
                    let h = handle.get();
                    let min_r = h.min_ratio.clamp(0.05, 0.95);
                    let max_r = h.max_ratio.clamp(min_r, 0.95);
                    ResizeLimits::new(min_r, max_r)
                });
                let frame_ref = splits_item.borrow();
                let sink = frame_ref.state.command_sink();
                let reset_sink = sink.clone();
                let flip_sink = sink.clone();
                let swap_sink = sink.clone();
                let equalize_sink = sink.clone();
                let locale = frame_ref.state.snapshot().locale;
                let guards = frame_ref.state.guards().clone();
                drop(frame_ref);
                let changes = guards.snapshot();
                let blocked_frame = splits_item.clone();
                let blocked = computed(move || {
                    revision.get();
                    changes.get();
                    blocked_frame.borrow().state.close_queue().pending() > 0
                        || super::navigation_blocked(&guards)
                });
                pane_splitter(
                    axis,
                    layout,
                    limits,
                    blocked,
                    locale,
                    move || locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceResizePane, &[])),
                    move || reset_sink(HostCommand::ResetSplit(index)),
                    move |ratio| sink(HostCommand::ResizeSplit { index, ratio }),
                    move || flip_sink(HostCommand::FlipSplitAxis(index)),
                    move || swap_sink(HostCommand::SwapSplitChildren(index)),
                    move || equalize_sink(HostCommand::EqualizeSplits),
                )
            },
        );
        let lane = attach_mobile_pane_swipe(
            view()
                .relative()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .style_when(
                    move || drag_motion.ghost.with(Option::is_some),
                    |s| s.cursor(Cursor::Grabbing),
                ),
            chrome.clone(),
        )
        .child(each(
            move || {
                revision.get();
                // Keep the main page and its scroll position through resizes,
                // and keep tab/header identity stable across drag previews.
                let frame = pages.borrow();
                let page = frame.state.main_page().cloned();
                let chrome_key = page.is_none().then_some(frame.chrome_version);
                vec![(page, chrome_key)]
            },
            |id| id.clone(),
            move |_, _| {
                let frame = chrome.borrow();
                let compact = frame.state.snapshot().compact;
                if let Some(key) = frame.state.main_page()
                    && let Some(instance) = frame.state.instance(key)
                {
                    return view()
                        .flex_col()
                        .flex_1()
                        .size_full()
                        .bg(style::surface_fill(SurfaceRole::Canvas))
                        .style_when(
                            move || !compact.get(),
                            |s| {
                                s.rounded(px(shape::PANE))
                                    .border(px(dimension::BORDER))
                                    .border_color(style::surface_edge(SurfaceRole::Canvas))
                                    .shadow(style::canvas_shadows())
                            },
                        )
                        .style_when(
                            move || !compact.get() && dark(),
                            |s| s.shadow(style::canvas_shadows_for(true)),
                        )
                        .overflow_hidden()
                        .child(instance.instance.mount())
                        .into_element();
                }
                let cards_lane_ref = element_ref();
                drag_motion
                    .lane_ref
                    .with(|cell| cell.set(Some(cards_lane_ref)));
                let lane_measure = drag_motion;
                let lane_strip_frame = chrome.clone();
                view()
                    .element_ref(&cards_lane_ref)
                    .absolute()
                    .inset_0()
                    .on_layout(move |_: &Bounds<Points>| {
                        let motion = lane_measure;
                        let strip_frame = lane_strip_frame.clone();
                        let measured = cards_lane_ref.measure();
                        spawn(async move {
                            if let Some(root) = measured.await {
                                motion.lane_origin.with(|cell| {
                                    cell.set(Some((root.page.x.0, root.page.y.0)));
                                });
                                super::tab_strip::sync_top_strip_to_frame(&strip_frame, motion);
                            }
                        });
                    })
                    .child(frame.cards_layer(drag_motion, chrome.clone(), revision))
                    .into_element()
            },
        ))
        .child(retained)
        .child(
            view()
                .absolute()
                .inset_0()
                .z_index(2)
                .pointer_events(PointerEvents::BoxNone)
                .child(split_handles),
        )
        .child(
            view()
                .test_id("dock-drop-preview-layer")
                .absolute()
                .inset(px(0.0))
                .z_index(6)
                .pointer_events(PointerEvents::None)
                .child(when(
                    move || {
                        revision.get();
                        let frame = drag.borrow();
                        frame.state.main_page().is_none() && frame.layers.drag_preview.is_some()
                    },
                    {
                        let drag = drag_preview.clone();
                        move || {
                            let drag = drag.clone();
                            let rect = computed(move || {
                                revision.get();
                                drag.borrow().layers.drag_preview.unwrap_or_default()
                            });
                            view()
                                .element_ref(&octarium_ui_kit::occlusion::region(|| true))
                                .absolute()
                                .left(move || px(rect.get()[0]))
                                .top(move || px(rect.get()[1]))
                                .w(move || px(rect.get()[2]))
                                .h(move || px(rect.get()[3]))
                                .rounded(px(shape::PANE))
                                .bg(style::selection_surface())
                                .border(px(dimension::FOCUS_RING))
                                .border_color(style::color(ColorRole::Accent))
                        }
                    },
                ))
                .child(each(
                    move || drag_motion.ghost.get().into_iter().collect::<Vec<_>>(),
                    |meta| meta.id,
                    move |meta, _| {
                        let meta = meta.get_untracked();
                        let anchor = meta.anchor;
                        let title = meta.title;
                        let status = meta.status;
                        let target_signal = drag_motion.target;
                        let initial = target_signal.get_untracked();
                        let reduce = reduce_motion();
                        let x = animated_value(initial.x);
                        let y = animated_value(initial.y);
                        let scale = animated_value(if reduce {
                            initial.scale
                        } else {
                            initial.scale * motion::DRAG_LIFT_SCALE
                        });
                        let rotate_z = animated_value(initial.rotate_z);
                        let rotate_x = animated_value(initial.rotate_x);
                        let rotate_y = animated_value(initial.rotate_y);
                        let sheen_shift = rotate_y.mul(6.0);
                        effect(move || {
                            let next = target_signal.get();
                            if reduce_motion() {
                                x.set(next.x);
                                y.set(next.y);
                                scale.set(next.scale);
                                rotate_z.set(next.rotate_z);
                                rotate_x.set(next.rotate_x);
                                rotate_y.set(next.rotate_y);
                            } else {
                                let _ = x.spring(next.x, drag_follow_spring());
                                let _ = y.spring(next.y, drag_follow_spring());
                                let _ = scale.spring(next.scale, drag_scale_spring());
                                let _ = rotate_z.spring(next.rotate_z, drag_tilt_spring());
                                let _ = rotate_x.spring(next.rotate_x, drag_tilt_spring());
                                let _ = rotate_y.spring(next.rotate_y, drag_tilt_spring());
                            }
                        });
                        let bar = |width_frac: f32| {
                            view()
                                .h(px(8.0))
                                .w(relative(width_frac))
                                .rounded_full()
                                .bg(style::wash_surface())
                        };
                        let status_dot = status.and_then(|light| {
                            (light != StatusLight::Normal)
                                .then(|| style::status_light(computed(move || light)))
                        });
                        view()
                            .test_id("dock-drag-ghost")
                            .element_ref(&octarium_ui_kit::occlusion::region(|| true))
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .w(px(anchor.width))
                            .h(px(anchor.height))
                            .perspective(px(1100.0))
                            .bind_translate_x(&x)
                            .bind_translate_y(&y)
                            .bind_scale(&scale)
                            .bind_rotate(&rotate_z)
                            .bind_transform(nsh_core::TransformKind::RotateX, &rotate_x)
                            .bind_transform(nsh_core::TransformKind::RotateY, &rotate_y)
                            .transform_origin(nsh_core::TransformOrigin {
                                x: px(anchor.anchor_x).into(),
                                y: px(anchor.anchor_y).into(),
                                z: Points::ZERO,
                            })
                            .flex_col()
                            .rounded(px(shape::DRAG_GHOST))
                            .bg(style::surface_fill(SurfaceRole::Popover))
                            .opacity(0.96)
                            .border(px(dimension::BORDER))
                            .border_color(style::tint(ColorRole::Accent, 0.42))
                            .shadow(style::drag_ghost_shadows())
                            .style_when(dark, |s| s.shadow(style::drag_ghost_shadows_for(true)))
                            .overflow_hidden()
                            .child(
                                view()
                                    .flex_row()
                                    .flex_none()
                                    .items_center()
                                    .h(px(dimension::PANE_HEADER))
                                    .px(px(dimension::TAB_INSET_Y))
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .w(px(anchor.handle_width))
                                            .h(px(DRAG_GHOST_HANDLE_HEIGHT))
                                            .px(px(dimension::TAB_INSET_X))
                                            .gap(px(dimension::TAB_GAP))
                                            .rounded(px(shape::TAB))
                                            .bg(style::color(ColorRole::SelectedRow))
                                            .border(px(dimension::BORDER))
                                            .border_color(style::line_border())
                                            .child(
                                                style::icon("grip-vertical")
                                                    .size(px(12.0))
                                                    .flex_none()
                                                    .text_color(style::color(ColorRole::Accent)),
                                            )
                                            .children(status_dot)
                                            .child(
                                                text(title.clone())
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .truncate()
                                                    .modern_type(typography::TAB)
                                                    .font_weight(weight::EMPHASIS)
                                                    .text_color(style::color(ColorRole::Text)),
                                            ),
                                    ),
                            )
                            .child(
                                view()
                                    .flex_col()
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .px(px(space::MD))
                                    .pb(px(space::MD))
                                    .pt(px(space::XS))
                                    .gap(px(space::SM))
                                    .child(
                                        view()
                                            .flex_col()
                                            .flex_none()
                                            .gap(px(space::SM))
                                            .rounded(px(shape::SHELF_CARD))
                                            .bg(style::wash_surface())
                                            .px(px(space::MD))
                                            .py(px(space::SM))
                                            .child(bar(0.76))
                                            .child(bar(0.58)),
                                    )
                                    .child(
                                        view()
                                            .flex_col()
                                            .gap(px(space::XS))
                                            .px(px(space::XXS))
                                            .child(bar(0.84))
                                            .child(bar(0.52)),
                                    ),
                            )
                            .child(when(
                                move || !reduce_motion(),
                                move || {
                                    view()
                                        .absolute()
                                        .top(px(-anchor.height * 0.25))
                                        .bottom(px(-anchor.height * 0.25))
                                        .left(relative(0.5))
                                        .ml(px(-anchor.width * 0.22))
                                        .w(px(anchor.width * 0.44))
                                        .rotate(deg(18.0))
                                        .bind_translate_x(&sheen_shift)
                                        .bg_linear_to_r()
                                        .gradient_from(AdaptiveColor::TRANSPARENT)
                                        .gradient_via(style::drag_sheen())
                                        .gradient_to(AdaptiveColor::TRANSPARENT)
                                        .pointer_events(PointerEvents::None)
                                },
                            ))
                    },
                )),
        );
        #[derive(Clone, Copy, PartialEq)]
        struct DrawerMotionState {
            mode: DrawerLayoutMode,
            visible: bool,
            closing: bool,
            main_page_none: bool,
            layout_generation: u64,
            width: f32,
            viewport_height: f32,
        }

        let read_motion_state = |frame: &WorkspaceFrame| DrawerMotionState {
            mode: frame.layers.drawer.mode,
            visible: frame.layers.drawer.visible,
            closing: frame.layers.drawer.closing,
            main_page_none: frame.state.main_page().is_none(),
            layout_generation: frame.state.layout_generation(),
            width: frame.layers.drawer.effective_width(),
            viewport_height: frame.state.viewport()[3],
        };

        let initial_motion = read_motion_state(&drawer.borrow());
        let drawer_motion = drawer.borrow().ensure_floating_drawer_motion();
        let floating_offset_x = drawer_motion.offset_x;
        let floating_offset_y = drawer_motion.offset_y;
        let floating_scrim_opacity = drawer_motion.scrim_opacity;
        let floating_entering = drawer_motion.entering;
        let floating_animating = drawer_motion.animating;
        let floating_portal = drawer_motion.portal;
        let enter_timer: Rc<RefCell<Option<nsh_core::element::Spawned<()>>>> =
            Rc::new(RefCell::new(None));
        let close_timer: Rc<RefCell<Option<nsh_core::element::Spawned<()>>>> =
            Rc::new(RefCell::new(None));
        let cleanup_enter = enter_timer.clone();
        let cleanup_close = close_timer.clone();
        cleanup(move || {
            if let Some(handle) = cleanup_enter.borrow_mut().take() {
                handle.cancel();
            }
            if let Some(handle) = cleanup_close.borrow_mut().take() {
                handle.cancel();
            }
        });

        let motion_frame = drawer.clone();
        let motion_enter = enter_timer;
        let motion_close = close_timer;
        let last_motion = Cell::new(initial_motion);
        effect(move || {
            revision.get();
            let (now, close_seq, sink) = {
                let frame = motion_frame.borrow();
                (
                    read_motion_state(&frame),
                    frame.state.drawer_close_seq(),
                    frame.state.command_sink(),
                )
            };
            let prev = last_motion.replace(now);

            // Workspace restore or layout reset snaps cleanly without playing
            // a stale transition across workspaces.
            if now.layout_generation != prev.layout_generation {
                if let Some(handle) = motion_enter.borrow_mut().take() {
                    handle.cancel();
                }
                if let Some(handle) = motion_close.borrow_mut().take() {
                    handle.cancel();
                }
                floating_animating.set(false);
                floating_offset_x.set(0.0);
                floating_offset_y.set(0.0);
                floating_scrim_opacity.set(if now.visible && now.main_page_none {
                    1.0
                } else {
                    0.0
                });
                return;
            }

            if !now.main_page_none {
                if let Some(handle) = motion_enter.borrow_mut().take() {
                    handle.cancel();
                }
                if let Some(handle) = motion_close.borrow_mut().take() {
                    handle.cancel();
                }
                if now.closing {
                    sink(HostCommand::FinishCloseDrawer);
                }
                floating_animating.set(false);
                floating_offset_x.set(0.0);
                floating_offset_y.set(0.0);
                floating_scrim_opacity.set(0.0);
                return;
            }

            // A layout-mode jump while closing finishes disposal cleanly.
            if now.closing && now.mode != prev.mode {
                if let Some(handle) = motion_enter.borrow_mut().take() {
                    handle.cancel();
                }
                if let Some(handle) = motion_close.borrow_mut().take() {
                    handle.cancel();
                }
                floating_animating.set(false);
                sink(HostCommand::FinishCloseDrawer);
                return;
            }

            // Transition into open (from closed or interrupting a close slide-out).
            if now.visible && (!prev.visible || !prev.main_page_none) {
                if let Some(handle) = motion_enter.borrow_mut().take() {
                    handle.cancel();
                }
                if let Some(handle) = motion_close.borrow_mut().take() {
                    handle.cancel();
                }
                floating_entering.set(true);
                if reduce_motion() {
                    floating_animating.set(false);
                    floating_offset_x.set(0.0);
                    floating_offset_y.set(0.0);
                    floating_scrim_opacity.set(1.0);
                } else {
                    match now.mode {
                        DrawerLayoutMode::Docked => {
                            animate_layout(nsh_core::LayoutAnimation {
                                update: Some(LayoutTransition::new(
                                    LayoutCurve::FittedSpring { damping_ratio: 1.0 },
                                    motion::DRAWER_ENTER_MS,
                                )),
                                ..nsh_core::LayoutAnimation::default()
                            });
                            floating_animating.set(false);
                            floating_offset_x.set(0.0);
                            floating_offset_y.set(0.0);
                            floating_scrim_opacity.set(1.0);
                        }
                        DrawerLayoutMode::Overlay => {
                            let slide_w =
                                if compact.get_untracked() && floating_portal.get_untracked() {
                                    window().width.0.max(now.width).max(320.0)
                                } else {
                                    now.width
                                };
                            if prev.closing {
                                floating_animating.set(true);
                                floating_offset_x.set(0.0);
                                floating_scrim_opacity.set(1.0);
                            } else {
                                floating_animating.set(false);
                                floating_offset_x.set(slide_w);
                                floating_scrim_opacity.set(0.0);
                                *motion_enter.borrow_mut() = Some(set_timeout(
                                    Duration::from_millis(16),
                                    move || {
                                        floating_animating.set(true);
                                        floating_offset_x.set(0.0);
                                        floating_scrim_opacity.set(1.0);
                                    },
                                ));
                            }
                        }
                        DrawerLayoutMode::BottomSheet => {
                            if prev.closing {
                                floating_animating.set(true);
                                floating_offset_y.set(0.0);
                                floating_scrim_opacity.set(1.0);
                            } else {
                                let sheet_h = bottom_sheet_height(now.viewport_height).max(1.0);
                                floating_animating.set(false);
                                floating_offset_y.set(sheet_h);
                                floating_scrim_opacity.set(0.0);
                                *motion_enter.borrow_mut() = Some(set_timeout(
                                    Duration::from_millis(16),
                                    move || {
                                        floating_animating.set(true);
                                        floating_offset_y.set(0.0);
                                        floating_scrim_opacity.set(1.0);
                                    },
                                ));
                            }
                        }
                    }
                }
                return;
            }

            // Transition into closing (slide out toward the right / bottom edge).
            if now.closing && !prev.closing {
                if let Some(handle) = motion_enter.borrow_mut().take() {
                    handle.cancel();
                }
                if let Some(handle) = motion_close.borrow_mut().take() {
                    handle.cancel();
                }
                floating_entering.set(false);
                if reduce_motion() {
                    floating_animating.set(false);
                    sink(HostCommand::FinishCloseDrawer);
                    return;
                }
                floating_animating.set(true);
                match now.mode {
                    DrawerLayoutMode::Docked => {
                        animate_layout(nsh_core::LayoutAnimation {
                            update: Some(LayoutTransition::new(
                                LayoutCurve::EaseOut,
                                motion::DRAWER_EXIT_MS,
                            )),
                            ..nsh_core::LayoutAnimation::default()
                        });
                    }
                    DrawerLayoutMode::Overlay => {
                        let slide_w =
                            if compact.get_untracked() && floating_portal.get_untracked() {
                                window().width.0.max(now.width).max(320.0)
                            } else {
                                now.width
                            };
                        floating_offset_x.set(slide_w);
                        floating_scrim_opacity.set(0.0);
                    }
                    DrawerLayoutMode::BottomSheet => {
                        let sheet_h = bottom_sheet_height(now.viewport_height).max(1.0);
                        floating_offset_y.set(sheet_h);
                        floating_scrim_opacity.set(0.0);
                    }
                }
                let finish_sink = sink.clone();
                let timer_frame = motion_frame.clone();
                let captured_gen = now.layout_generation;
                let captured_close_seq = close_seq;
                let finish_ms = motion::DRAWER_EXIT_MS as u64 + 16;
                *motion_close.borrow_mut() =
                    Some(set_timeout(Duration::from_millis(finish_ms), move || {
                        let still_valid = timer_frame.try_borrow().is_ok_and(|frame| {
                            frame.state.layout_generation() == captured_gen
                                && frame.state.drawer_close_seq() == captured_close_seq
                                && frame.state.drawer().closing
                        });
                        if still_valid {
                            finish_sink(HostCommand::FinishCloseDrawer);
                        }
                    }));
                return;
            }

            // Settled closed.
            if !now.visible && !now.closing {
                if let Some(handle) = motion_enter.borrow_mut().take() {
                    handle.cancel();
                }
                if let Some(handle) = motion_close.borrow_mut().take() {
                    handle.cancel();
                }
                floating_animating.set(false);
                floating_offset_x.set(0.0);
                floating_offset_y.set(0.0);
                floating_scrim_opacity.set(0.0);
            }
        });

        let slot_width_frame = drawer.clone();
        let docked_slot_width = computed(move || {
            revision.get();
            let frame = slot_width_frame.borrow();
            let stage = &frame.layers.drawer;
            if stage.visible && !stage.mode.is_overlay() && frame.state.main_page().is_none() {
                stage.occupied_width()
            } else {
                0.0
            }
        });
        let panel_width_frame = drawer.clone();
        let drawer_panel_width = computed(move || {
            revision.get();
            panel_width_frame.borrow().layers.drawer.effective_width()
        });
        let closing_frame = drawer.clone();
        let drawer_closing = computed(move || {
            revision.get();
            closing_frame.borrow().layers.drawer.closing
        });
        let grip_vis_frame = drawer.clone();
        let docked_grip_visible = computed(move || {
            revision.get();
            let frame = grip_vis_frame.borrow();
            let stage = &frame.layers.drawer;
            stage.visible && !stage.mode.is_overlay() && frame.state.main_page().is_none()
        });
        let docked_key = drawer_key.clone();
        let docked_drawer = drawer.clone();
        let grip_frame = drawer.clone();
        let docked_slot = view()
            .relative()
            .flex_none()
            .h(relative(1.0))
            .w(move || px(docked_slot_width.get()))
            .style_when(
                move || drawer_closing.get(),
                |s| s.pointer_events(PointerEvents::None),
            )
            .child(each(
                move || {
                    revision.get();
                    vec![docked_key.borrow().drawer_version]
                },
                |id| *id,
                move |_, _| {
                    let frame = docked_drawer.borrow();
                    let stage = &frame.layers.drawer;
                    if stage.is_mounted()
                        && !stage.mode.is_overlay()
                        && frame.state.main_page().is_none()
                    {
                        view()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .w(move || px(drawer_panel_width.get() + DIVIDER_GAP))
                            .pl(px(DIVIDER_GAP))
                            .flex_col()
                            .child(frame.drawer_content(
                                stage,
                                docked_drawer.clone(),
                                revision,
                                None,
                                None,
                                false,
                            ))
                    } else {
                        view().hidden()
                    }
                },
            ))
            .child(when(
                move || docked_grip_visible.get(),
                move || drawer_resize_grip(grip_frame.clone(), revision, drawer_panel_width),
            ));

        let floating_key = drawer_key;
        let floating_drawer = drawer;
        let floating_layer = each(
            move || {
                revision.get();
                vec![(
                    floating_portal.get() && compact.get(),
                    floating_key.borrow().drawer_version,
                )]
            },
            |id| *id,
            move |key, _| {
                let (portaled, _) = key.get_untracked();
                if portaled {
                    return view().hidden();
                }
                let frame = floating_drawer.borrow();
                let stage = &frame.layers.drawer;
                if stage.is_mounted()
                    && stage.mode.is_overlay()
                    && frame.state.main_page().is_none()
                {
                    frame.floating_drawer_layer(
                        stage,
                        floating_drawer.clone(),
                        revision,
                        drawer_panel_width,
                        drawer_closing,
                        drawer_motion,
                        false,
                    )
                } else {
                    view().hidden()
                }
            },
        );

        view()
            .style_when(move || !compact.get(), |s| s.relative())
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(lane)
            .child(docked_slot)
            .child(floating_layer)
            .into_element()
    }

    fn cards_layer(
        &self,
        drag_motion: DragMotion,
        frame_ref: Rc<RefCell<Self>>,
        revision: ReadSignal<u64>,
    ) -> View {
        let mut layer = view()
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .w(relative(1.0))
            .h(relative(1.0));
        for card in &self.layers.cards {
            layer = layer.child(self.card(card, drag_motion, frame_ref.clone(), revision));
        }
        layer
    }

    fn card(
        &self,
        card: &PaneCardModel,
        drag_motion: DragMotion,
        frame_ref: Rc<RefCell<Self>>,
        revision: ReadSignal<u64>,
    ) -> View {
        let leaf = card.leaf;
        let rect_frame = frame_ref.clone();
        let rect = computed(move || {
            revision.get();
            rect_frame
                .borrow()
                .layers
                .cards
                .iter()
                .find(|entry| entry.leaf == leaf)
                .map_or([0.0; 4], |entry| entry.rect)
        });
        let hidden_frame = frame_ref.clone();
        let card_hidden = computed(move || {
            revision.get();
            hidden_frame
                .borrow()
                .layers
                .cards
                .iter()
                .find(|entry| entry.leaf == leaf)
                .is_some_and(|entry| entry.hidden)
        });
        let sink = self.state.command_sink();
        let locale = self.state.snapshot().locale;
        let compact = self.state.snapshot().compact;
        let guards = self.state.guards().clone();
        let focus_guards = guards.clone();
        let changes = guards.snapshot();
        let closing = self.state.close_queue().pending() > 0;
        let blocked = computed(move || {
            changes.get();
            closing || super::navigation_blocked(&guards)
        });
        let is_active_leaf = self.layers.active_leaf == card.leaf;
        let window_foreground = self.state.snapshot().window_foreground;
        let active_tab = move || is_active_leaf && window_foreground.get();
        let tab_count = card.tabs.len();
        let is_placeholder = card.tabs.is_empty();
        let leaf = card.leaf;
        let is_maximized = self.state.maximized_leaf() == Some(leaf);
        let pane_count = self.state.panes().len();
        let selected_tab = card
            .tabs
            .iter()
            .find(|tab| tab.selected)
            .or_else(|| card.tabs.first());
        let selected_resource = self
            .state
            .pane(leaf)
            .and_then(|pane| pane.selected.clone())
            .or_else(|| selected_tab.map(|tab| tab.resource.clone()));
        let selected_instance = selected_resource
            .as_ref()
            .and_then(|res| self.state.instance_for_resource(res));
        let header_leading =
            selected_instance.and_then(|instance| instance.instance.header_leading());
        let header_badge = selected_instance.and_then(|instance| instance.instance.header_badge());
        let header_divider = selected_instance.map_or(PaneHeaderDivider::Hairline, |instance| {
            instance.instance.header_divider()
        });

        let pane_identity = selected_tab
            .map(|tab| {
                let focus = {
                    let sink = sink.clone();
                    let resource = tab.resource.clone();
                    move || sink(HostCommand::FocusPanel(resource.clone()))
                };
                let instance_entry = self.state.instance_for_resource(&tab.resource);
                let drag_policy =
                    instance_entry.map_or(DragPolicy::Movable, |instance| instance.drag_policy);
                let presentation =
                    instance_entry.and_then(|instance| instance.instance.tab_presentation());
                let tab_menu_entries = instance_entry
                    .map(|instance| instance.instance.tab_menu_entries())
                    .unwrap_or_default();
                let inline_editor =
                    instance_entry.and_then(|instance| instance.instance.tab_inline_editor());
                let is_editing = computed({
                    let active = inline_editor.as_ref().map(|editor| editor.active);
                    move || active.is_some_and(|token| token.get().is_some())
                });
                let tab_status = instance_entry.and_then(|instance| instance.instance.tab_status());
                let decoration_renders_status =
                    instance_entry.is_some_and(|instance| instance.instance.tab_renders_status());
                let title = presentation.as_ref().map(|p| p.title);
                let label = presentation.as_ref().map(|p| p.accessibility);
                let dirty = presentation.as_ref().map(|p| p.dirty);
                let decoration = presentation.as_ref().map(|p| p.decoration.clone());
                let tab_dirty = tab.dirty;
                let fallback = tab.title.clone();
                let name = fallback.clone();
                let trigger_ref = element_ref();
                let tab_active = active_tab;
                let mut select = style::tab()
                    .element_ref(&trigger_ref)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(move || {
                        style::color(if tab_active() {
                            ColorRole::TabActive
                        } else {
                            ColorRole::TabInactive
                        })
                    })
                    .font_weight(weight::REGULAR)
                    .style_when(tab_active, |s| s.font_weight(weight::MEDIUM))
                    .accessibility_label(move || {
                        let base = label.map_or_else(|| name.clone(), |label| label.get());
                        let label = match tab_status.map(|s| s.get()) {
                            Some(StatusLight::Running) => {
                                let status = locale.with(|i| {
                                    i.borrow_mut().tr(MessageId::NavigatorStatusRunning, &[])
                                });
                                if base.contains(&status) {
                                    base
                                } else {
                                    format!("{base} · {status}")
                                }
                            }
                            Some(StatusLight::Done) => {
                                let status = locale.with(|i| {
                                    i.borrow_mut().tr(MessageId::NavigatorStatusDone, &[])
                                });
                                if base.contains(&status) {
                                    base
                                } else {
                                    format!("{base} · {status}")
                                }
                            }
                            Some(StatusLight::Error) => {
                                let status = locale.with(|i| {
                                    i.borrow_mut().tr(MessageId::NavigatorStatusError, &[])
                                });
                                if base.contains(&status) {
                                    base
                                } else {
                                    format!("{base} · {status}")
                                }
                            }
                            Some(StatusLight::Normal) | None => base,
                        };
                        Some(label.into())
                    })
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get())
                    .on_press(focus);
                if drag_policy != DragPolicy::Fixed {
                    select = select.child(
                        style::icon("grip-vertical")
                            .size(px(12.0))
                            .flex_none()
                            .text_color(style::color(ColorRole::Quiet))
                            .style_when(move || compact.get(), |s| s.hidden())
                            .accessibility_elements_hidden(true),
                    );
                }
                select = select.children(tab_leading_badges(
                    tab_status,
                    decoration.clone(),
                    decoration_renders_status,
                    dirty,
                    tab_dirty,
                ));
                let title =
                    text(move || title.map_or_else(|| fallback.clone(), |title| title.get()))
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .truncate()
                        .modern_type(typography::SECONDARY);

                let tab_primary: View =
                    if drag_policy != DragPolicy::Fixed && !compact.get_untracked() {
                        let tab_ref = element_ref();
                        let tab_rect: Rc<Cell<Option<[f32; 4]>>> = Rc::new(Cell::new(None));
                        let measure_rect = tab_rect.clone();
                        let dragging_tab = {
                            let resource = tab.resource.clone();
                            move || drag_motion.is_dragging_resource(&resource)
                        };
                        let wrapper = view()
                            .element_ref(&tab_ref)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .opacity(move || if dragging_tab() { 0.42_f32 } else { 1.0_f32 })
                            .on_layout(move |_: &Bounds<Points>| {
                                let slot = measure_rect.clone();
                                let measured = tab_ref.measure();
                                spawn(async move {
                                    if let Some(m) = measured.await {
                                        slot.set(Some([
                                            m.page.x.0,
                                            m.page.y.0,
                                            m.frame.size.width.0,
                                            m.frame.size.height.0,
                                        ]));
                                    }
                                });
                            })
                            .child(select.child(title));
                        attach_drag_responder(
                            wrapper,
                            DragResponderSpec {
                                resource: tab.resource.clone(),
                                leaf,
                                tab_rect: Some(tab_rect),
                                drag_motion,
                                frame_ref: frame_ref.clone(),
                                sink: sink.clone(),
                                blocked,
                            },
                        )
                        .style_when(move || is_editing.get(), |s| s.hidden())
                    } else {
                        view()
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .child(select.child(title))
                            .style_when(move || is_editing.get(), |s| s.hidden())
                    };

                let inline_row = inline_editor.map(|editor| {
                    let active_token = editor.active;
                    let mount_editor = editor.mount;
                    when(
                        move || active_token.get().is_some(),
                        move || {
                            let mount_editor = mount_editor.clone();
                            let badges = tab_leading_badges(
                                tab_status,
                                decoration.clone(),
                                decoration_renders_status,
                                dirty,
                                tab_dirty,
                            );
                            view()
                                .flex_row()
                                .items_center()
                                .flex_1()
                                .min_w(px(172.0))
                                .h(px(dimension::COMPOSER_ACTION))
                                .px(px(dimension::TAB_INSET_X))
                                .gap(px(dimension::TAB_GAP))
                                .children(badges)
                                .child(each(
                                    move || active_token.get().into_iter().collect::<Vec<_>>(),
                                    Rc::as_ptr,
                                    move |_, _| mount_editor(),
                                ))
                        },
                    )
                });

                let row = view()
                    .relative()
                    .flex_row()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .items_center()
                    .rounded(px(shape::TAB_CLOSE))
                    .border(px(dimension::BORDER))
                    .border_color(AdaptiveColor::TRANSPARENT)
                    .style_when(
                        move || is_editing.get(),
                        |s| {
                            s.min_w(px(172.0))
                                .max_w(px(dimension::TAB_MAX))
                                .bg(style::surface_fill(SurfaceRole::InputActive))
                                .border_color(style::color(ColorRole::Accent))
                                .shadow(style::selected_row_shadows())
                        },
                    )
                    .style_when(
                        move || is_editing.get() && dark(),
                        |s| s.shadow(style::selected_row_shadows_for(true)),
                    )
                    .child(tab_primary)
                    .children(inline_row);

                let close_ctx = {
                    let sink = sink.clone();
                    let resource = tab.resource.clone();
                    move || sink(HostCommand::ClosePanel(resource.clone()))
                };
                let close_others_ctx = {
                    let sink = sink.clone();
                    let resource = tab.resource.clone();
                    move || sink(HostCommand::CloseOtherPanels(resource.clone()))
                };
                let split_right_ctx = {
                    let sink = sink.clone();
                    move || {
                        sink(HostCommand::SplitLeaf {
                            leaf,
                            axis: SplitAxis::Horizontal,
                        })
                    }
                };
                let split_down_ctx = {
                    let sink = sink.clone();
                    move || {
                        sink(HostCommand::SplitLeaf {
                            leaf,
                            axis: SplitAxis::Vertical,
                        })
                    }
                };
                let detach_ctx = {
                    let sink = sink.clone();
                    move || sink(HostCommand::DetachLeafToStage(leaf))
                };
                let mut tab_menu = context_menu(|_| {})
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get() || is_editing.get())
                    .popup_style(|s| s.modern_menu_card())
                    .trigger(row)
                    .child(when(|| true, occlusion_modal))
                    .child(
                        reactive_menu_item(Some("close"), move || {
                            locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceCloseTab, &[]))
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .on_select(close_ctx),
                    )
                    .child(
                        reactive_menu_item(Some("circle-x"), move || {
                            locale.with(|i| {
                                i.borrow_mut().tr(MessageId::WorkspaceCloseOtherTabs, &[])
                            })
                        })
                        .disabled_style(move |s| {
                            s.opacity(move || style::availability_opacity(tab_count <= 1, 1.0))
                        })
                        .disabled(move || blocked.get() || tab_count <= 1)
                        .on_select(close_others_ctx),
                    );
                for entry in tab_menu_entries {
                    let entry_label = stored(entry.label);
                    let disabled_style = entry.disabled.clone();
                    let is_disabled = entry.disabled.clone();
                    let select_disabled = entry.disabled;
                    let on_select = entry.on_select;
                    tab_menu = tab_menu.child(
                        reactive_menu_item(Some(entry.icon), move || {
                            entry_label.with(|label| locale.with(|i| i.borrow_mut().render(label)))
                        })
                        .disabled_style(move |s| {
                            let disabled_style = disabled_style.clone();
                            s.opacity(move || style::availability_opacity(disabled_style(), 1.0))
                        })
                        .disabled(move || blocked.get() || is_disabled())
                        .on_select(move || {
                            if !blocked.get_untracked() && !select_disabled() {
                                on_select(trigger_ref);
                            }
                        }),
                    );
                }
                tab_menu = tab_menu
                    .child(menu_separator())
                    .child(
                        reactive_menu_item(Some("columns-2"), move || {
                            locale.with(|i| {
                                i.borrow_mut().tr(MessageId::WorkspaceSplitHorizontal, &[])
                            })
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .on_select(split_right_ctx),
                    )
                    .child(
                        reactive_menu_item(Some("rows-2"), move || {
                            locale
                                .with(|i| i.borrow_mut().tr(MessageId::WorkspaceSplitVertical, &[]))
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .on_select(split_down_ctx),
                    )
                    .child(
                        reactive_menu_item(Some("external-link"), move || {
                            locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceDetachPane, &[]))
                        })
                        .disabled_style(move |s| {
                            s.opacity(move || style::availability_opacity(pane_count <= 1, 1.0))
                        })
                        .disabled(move || blocked.get() || pane_count <= 1)
                        .on_select(detach_ctx),
                    );
                tab_menu.into_element()
            })
            .or_else(|| {
                is_placeholder.then(|| {
                    let focus_sink = sink.clone();
                    view()
                        .test_id("pane-placeholder-header")
                        .flex_row()
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .items_center()
                        .gap(px(space::XS))
                        .px(px(space::XS))
                        .h(px(dimension::CONTROL_HEIGHT))
                        .on_press(move || focus_sink(HostCommand::FocusLeaf(leaf)))
                        .child(
                            style::icon("plus")
                                .size(px(dimension::FILE_TREE_ICON))
                                .text_color(style::color(ColorRole::Quiet))
                                .flex_none(),
                        )
                        .child(
                            text(move || {
                                locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceNewPane, &[]))
                            })
                            .modern_type(typography::BODY)
                            .text_color(move || {
                                style::color(if active_tab() {
                                    ColorRole::TabActive
                                } else {
                                    ColorRole::TabInactive
                                })
                            })
                            .font_weight(weight::REGULAR)
                            .style_when(active_tab, |s| s.font_weight(weight::MEDIUM))
                            .truncate(),
                        )
                        .into_element()
                })
            });

        let split_menu = {
            let split_right = {
                let sink = sink.clone();
                move || {
                    sink(HostCommand::SplitLeaf {
                        leaf,
                        axis: SplitAxis::Horizontal,
                    })
                }
            };
            let split_down = {
                let sink = sink.clone();
                move || {
                    sink(HostCommand::SplitLeaf {
                        leaf,
                        axis: SplitAxis::Vertical,
                    })
                }
            };
            let toggle_max = {
                let sink = sink.clone();
                move || sink(HostCommand::ToggleMaximizeLeaf(leaf))
            };
            let close_others = {
                let sink = sink.clone();
                let selected = selected_resource.clone();
                move || {
                    if let Some(res) = &selected {
                        sink(HostCommand::CloseOtherPanels(res.clone()));
                    }
                }
            };
            let close_pane = {
                let sink = sink.clone();
                move || sink(HostCommand::CloseLeaf(leaf))
            };
            let equalize = {
                let sink = sink.clone();
                move || sink(HostCommand::EqualizeSplits)
            };
            let detach_pane = {
                let sink = sink.clone();
                move || sink(HostCommand::DetachLeafToStage(leaf))
            };
            let can_toggle_max = pane_count > 1 || is_maximized;
            let can_flip_split = pane_count > 1;
            let can_close_others = tab_count > 1 && selected_resource.is_some();
            let can_close_pane = pane_count > 1 || tab_count > 0;
            let options_popup = Popup::new();
            let options_open = signal(false);
            let options_height = signal(None::<f32>);
            effect(move || {
                if blocked.get() && options_open.get() {
                    options_open.set(false);
                }
            });
            options_popup
                .menu()
                .open(move || Some(options_open.get()))
                .on_open_change(move |event: &nsh_base::MenuEvent| {
                    if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                        let next = *next && !blocked.get_untracked();
                        options_popup.open_change(next);
                        options_open.set(next);
                    }
                })
                .placement(Placement::Bottom)
                .align(Align::End)
                .offset(Points(space::XS))
                .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
                .popup_style(move |s| {
                    fit_menu_popup_style(
                        s,
                        options_height,
                        dimension::COMPOSER_POPUP_MAX,
                        dimension::COMPOSER_POPUP_MAX,
                    )
                })
                .trigger(
                    pane_header_action("columns-2")
                        .test_id("pane-split-menu")
                        .rounded(px(shape::TAB_CLOSE))
                        .label(move || {
                            locale
                                .with(|i| i.borrow_mut().tr(MessageId::WorkspacePanelOptions, &[]))
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .style_when(
                            move || options_open.get(),
                            |s| {
                                s.bg(style::color(ColorRole::Inset))
                                    .text_color(style::color(ColorRole::Text))
                            },
                        ),
                )
                .child(
                    fit_menu_body(options_height)
                        .child(
                            reactive_menu_item(Some("columns-2"), move || {
                                locale.with(|i| {
                                    i.borrow_mut().tr(MessageId::WorkspaceSplitHorizontal, &[])
                                })
                            })
                            .disabled_style(|s| s.opacity(1.0))
                            .disabled(move || blocked.get())
                            .on_select(split_right),
                        )
                        .child(
                            reactive_menu_item(Some("rows-2"), move || {
                                locale.with(|i| {
                                    i.borrow_mut().tr(MessageId::WorkspaceSplitVertical, &[])
                                })
                            })
                            .disabled_style(|s| s.opacity(1.0))
                            .disabled(move || blocked.get())
                            .on_select(split_down),
                        )
                        .child(
                            reactive_menu_item(
                                Some(if is_maximized { "minimize" } else { "maximize" }),
                                move || {
                                    locale.with(|i| {
                                        i.borrow_mut().tr(
                                            if is_maximized {
                                                MessageId::WorkspaceZoomOut
                                            } else {
                                                MessageId::WorkspaceZoomIn
                                            },
                                            &[],
                                        )
                                    })
                                },
                            )
                            .disabled_style(move |s| {
                                s.opacity(move || style::availability_opacity(!can_toggle_max, 1.0))
                            })
                            .disabled(move || blocked.get() || !can_toggle_max)
                            .on_select(toggle_max),
                        )
                        .child(
                            reactive_menu_item(Some("layout-dashboard"), move || {
                                locale.with(|i| {
                                    i.borrow_mut().tr(MessageId::WorkspaceEqualizeSplits, &[])
                                })
                            })
                            .disabled_style(move |s| {
                                s.opacity(move || style::availability_opacity(!can_flip_split, 1.0))
                            })
                            .disabled(move || blocked.get() || !can_flip_split)
                            .on_select(equalize),
                        )
                        .child(
                            reactive_menu_item(Some("external-link"), move || {
                                locale.with(|i| {
                                    i.borrow_mut().tr(MessageId::WorkspaceDetachPane, &[])
                                })
                            })
                            .disabled_style(move |s| {
                                s.opacity(move || {
                                    style::availability_opacity(
                                        pane_count <= 1 || tab_count == 0,
                                        1.0,
                                    )
                                })
                            })
                            .disabled(move || blocked.get() || pane_count <= 1 || tab_count == 0)
                            .on_select(detach_pane),
                        )
                        .child(menu_separator())
                        .child(
                            reactive_menu_item(Some("circle-x"), move || {
                                locale.with(|i| {
                                    i.borrow_mut().tr(MessageId::WorkspaceCloseOtherTabs, &[])
                                })
                            })
                            .disabled_style(move |s| {
                                s.opacity(move || {
                                    style::availability_opacity(!can_close_others, 1.0)
                                })
                            })
                            .disabled(move || blocked.get() || !can_close_others)
                            .on_select(close_others),
                        )
                        .child(
                            reactive_menu_item(Some("close"), move || {
                                locale
                                    .with(|i| i.borrow_mut().tr(MessageId::WorkspaceClosePane, &[]))
                            })
                            .disabled_style(move |s| {
                                s.opacity(move || style::availability_opacity(!can_close_pane, 1.0))
                            })
                            .disabled(move || blocked.get() || !can_close_pane)
                            .on_select(close_pane),
                        ),
                )
        };
        let close_button = {
            let can_close = pane_count > 1 || tab_count > 0;
            let close_sink = sink.clone();
            pane_header_action("close")
                .test_id("pane-close-button")
                .rounded(px(shape::TAB_CLOSE))
                .label(move || {
                    locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceClosePane, &[]))
                })
                .disabled_style(move |s| {
                    s.opacity(move || style::availability_opacity(!can_close, 1.0))
                })
                .disabled(move || blocked.get() || !can_close)
                .on_press(move || close_sink(HostCommand::CloseLeaf(leaf)))
        };

        let header_visible = computed({
            let hides =
                selected_instance.and_then(|instance| instance.instance.hides_compact_header());
            move || !(compact.get() && hides.is_some_and(|flag| flag.get()))
        });
        let header_drag_zone = match selected_resource
            .as_ref()
            .filter(|res| {
                !compact.get_untracked()
                    && self
                        .state
                        .instance_for_resource(res)
                        .is_some_and(|instance| instance.drag_policy != DragPolicy::Fixed)
            })
            .cloned()
        {
            Some(resource) => attach_drag_responder(
                view()
                    .flex_1()
                    .min_w(px(16.0))
                    .h(px(dimension::PANE_HEADER)),
                DragResponderSpec {
                    resource,
                    leaf,
                    tab_rect: None,
                    drag_motion,
                    frame_ref: frame_ref.clone(),
                    sink: sink.clone(),
                    blocked,
                },
            ),
            None => view().flex_1().min_w(px(16.0)).h(move || {
                px(if compact.get() {
                    dimension::MOBILE_TOUCH
                } else {
                    dimension::PANE_HEADER
                })
            }),
        };

        let show_pane_switcher = self.layers.single_pane == SinglePaneReason::NarrowViewport(leaf)
            && self.state.panes().len() > 1;
        let pane_switcher = show_pane_switcher.then(|| {
            let switch_frame = frame_ref.clone();
            let switch_sink = sink.clone();
            let switch_popup = Popup::new();
            let switch_open = signal(false);
            let switch_opening = signal(0_u64);
            let switch_height = signal(None::<f32>);
            effect(move || {
                if blocked.get() && switch_open.get() {
                    switch_open.set(false);
                }
            });
            switch_popup
                .menu()
                .open(move || Some(switch_open.get()))
                .on_open_change(move |event: &nsh_base::MenuEvent| {
                    if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                        let next = *next && !blocked.get_untracked();
                        if next && !switch_open.get_untracked() {
                            switch_opening.update(|n| *n = n.wrapping_add(1));
                        }
                        switch_popup.open_change(next);
                        switch_open.set(next);
                    }
                })
                .placement(Placement::Bottom)
                .align(Align::End)
                .offset(Points(space::XS))
                .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
                .popup_style(move |s| {
                    fit_menu_popup_style(
                        s,
                        switch_height,
                        dimension::COMPOSER_POPUP_MAX,
                        dimension::COMPOSER_POPUP_MAX,
                    )
                })
                .trigger(
                    pane_header_action("columns-2")
                        .test_id("pane-narrow-switcher")
                        .label(move || {
                            locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceSwitchPane, &[]))
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .style_when(
                            move || switch_open.get(),
                            |s| {
                                s.bg(style::color(ColorRole::Inset))
                                    .text_color(style::color(ColorRole::Text))
                            },
                        ),
                )
                .child(each(
                    move || vec![switch_opening.get()],
                    |opening| *opening,
                    move |_, _| {
                        let frame = switch_frame.borrow();
                        let current_leaf = frame.state.active_leaf();
                        let mut rows: Vec<AnyElement> = Vec::new();
                        for (idx, candidate) in
                            frame.state.tiling().leaves().into_iter().enumerate()
                        {
                            let pane = frame.state.pane(candidate);
                            let selected =
                                pane.and_then(|p| p.selected.as_ref().or_else(|| p.items.first()));
                            let label_text = selected
                                .and_then(|res| frame.state.instance_for_resource(res))
                                .and_then(|inst| inst.instance.tab_presentation())
                                .map(|pres| pres.title.get_untracked())
                                .unwrap_or_else(|| format!("#{}", idx + 1));
                            let icon_name = if candidate == current_leaf {
                                "check"
                            } else {
                                "columns-2"
                            };
                            let leading = style::icon(icon_name)
                                .w(px(dimension::MENU_ICON))
                                .h(px(dimension::MENU_ICON))
                                .text_color(style::color(if candidate == current_leaf {
                                    ColorRole::Accent
                                } else {
                                    ColorRole::Quiet
                                }));
                            let switch_sink = switch_sink.clone();
                            rows.push(
                                menu_item_with_leading(leading, label_text)
                                    .disabled_style(|s| s.opacity(1.0))
                                    .disabled(blocked.get_untracked())
                                    .on_select(move || {
                                        switch_sink(HostCommand::FocusLeaf(candidate));
                                    })
                                    .into_element(),
                            );
                        }
                        fit_menu_body(switch_height).children(rows)
                    },
                ))
        });

        let header_boundary = match header_divider {
            PaneHeaderDivider::Hairline => Some(
                view()
                    .test_id("pane-header-divider")
                    .absolute()
                    .left(px(0.0))
                    .right(px(0.0))
                    .bottom(px(0.0))
                    .pointer_events(PointerEvents::None)
                    .child(style::divider()),
            ),
            PaneHeaderDivider::None => None,
            PaneHeaderDivider::Custom(element) => Some(
                view()
                    .test_id("pane-header-custom-divider")
                    .absolute()
                    .left(px(0.0))
                    .right(px(0.0))
                    .bottom(px(0.0))
                    .pointer_events(PointerEvents::BoxNone)
                    .child(*element),
            ),
        };

        let header = view()
            .test_id("pane-header")
            .relative()
            .flex_col()
            .flex_none()
            .h(move || {
                px(if compact.get() {
                    dimension::MOBILE_TOUCH
                } else {
                    dimension::PANE_HEADER
                })
            })
            .style_when(move || !header_visible.get(), |s| s.hidden())
            .opacity(move || {
                if pane_count > 1 && !active_tab() {
                    style::surface::INACTIVE_PANE_HEADER_OPACITY
                } else {
                    1.0_f32
                }
            })
            .style_when(
                || !reduce_motion(),
                |s| {
                    s.transition_opacity()
                        .duration(motion::FEEDBACK_MS)
                        .ease_out()
                },
            )
            .child(
                view()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.0))
                    .items_center()
                    .px(px(space::SM))
                    .gap(px(space::XS))
                    .children(pane_identity)
                    .children(header_leading)
                    .child(header_drag_zone)
                    .child(
                        view()
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .gap(px(space::XXS))
                            .children(header_badge)
                            .child(
                                view()
                                    .style_when(move || compact.get(), |s| s.hidden())
                                    .child(split_menu),
                            )
                            .children(pane_switcher)
                            .child(
                                view()
                                    .style_when(move || compact.get(), |s| s.hidden())
                                    .child(close_button),
                            ),
                    ),
            )
            .children(header_boundary);

        let mut body = view()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(header);
        if let Some(resource) = &card.inline
            && let Some(instance) = self.state.instance_for_resource(resource)
        {
            let mount_frame = frame_ref.clone();
            let mount_resource = resource.clone();
            body = body.child(crate::frame::focus::boundary(
                resource.clone(),
                sink,
                focus_guards,
                self.state.snapshot_for(&instance.key),
                || true,
                move || {
                    let frame = mount_frame.borrow();
                    frame
                        .state
                        .instance_for_resource(&mount_resource)
                        .expect("projected inline instance")
                        .instance
                        .mount()
                },
            ));
        } else if is_placeholder {
            body = body.child(self.placeholder_body(
                leaf,
                frame_ref.clone(),
                revision,
                blocked,
                locale,
                sink.clone(),
            ));
        }
        view()
            .absolute()
            .left(move || px(rect.get()[0]))
            .top(move || px(rect.get()[1]))
            .w(move || px(rect.get()[2]))
            .h(move || px(rect.get()[3]))
            .flex_col()
            .bg(style::surface_fill(SurfaceRole::Canvas))
            .style_when(
                move || !compact.get(),
                |s| {
                    s.rounded(px(shape::PANE))
                        .border(px(dimension::BORDER))
                        .border_color(style::surface_edge(SurfaceRole::Canvas))
                        .shadow(style::canvas_shadows())
                },
            )
            .style_when(
                move || !compact.get() && dark(),
                |s| s.shadow(style::canvas_shadows_for(true)),
            )
            .opacity(move || if card_hidden.get() { 0.0_f32 } else { 1.0_f32 })
            .style_when(
                move || card_hidden.get(),
                |s| s.pointer_events(PointerEvents::None),
            )
            .overflow_hidden()
            .child(body)
    }

    fn placeholder_body(
        &self,
        leaf: LeafId,
        frame_ref: Rc<RefCell<Self>>,
        revision: ReadSignal<u64>,
        blocked: Memo<bool>,
        locale: ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>,
        sink: Rc<dyn Fn(HostCommand)>,
    ) -> View {
        let focus_sink = sink.clone();
        let has_entries = computed({
            let check_frame = frame_ref.clone();
            move || {
                revision.get();
                let f = check_frame.borrow();
                !f.state.add_menu_entries().is_empty() || !f.state.tiling_launch_items().is_empty()
            }
        });
        let popup = Popup::new();
        let open = signal(false);
        let opening = signal(0_u64);
        let height = signal(None::<f32>);
        effect(move || {
            if (blocked.get() || !has_entries.get()) && open.get() {
                open.set(false);
            }
        });
        let menu_trigger = nsh_base::button()
            .test_id("pane-placeholder-add-menu")
            .flex_row()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(dimension::CONTROL_HEIGHT))
            .px(px(space::MD))
            .gap(px(space::XS))
            .rounded(px(shape::TAB))
            .bg(style::color(ColorRole::Accent))
            .text_color(style::color(ColorRole::OnAccent))
            .hover(|s| s.opacity(0.92))
            .active(|s| s.opacity(0.84))
            .focus_visible(|s| {
                s.outline(px(dimension::FOCUS_RING))
                    .outline_color(style::color(ColorRole::Focus))
            })
            .disabled_style(move |s| {
                s.opacity(move || style::availability_opacity(!has_entries.get(), 1.0))
            })
            .disabled(move || blocked.get() || !has_entries.get())
            .accessibility_label(move || {
                Some(
                    locale
                        .with(|i| i.borrow_mut().tr(MessageId::WorkspaceAddTitle, &[]))
                        .into(),
                )
            })
            .style_when(
                || !reduce_motion(),
                |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
            )
            .child(
                style::icon("plus")
                    .size(px(dimension::FILE_TREE_ICON))
                    .text_color(style::color(ColorRole::OnAccent))
                    .flex_none(),
            )
            .child(
                text(move || locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceAddTitle, &[])))
                    .modern_type(typography::SECONDARY)
                    .font_weight(weight::MEDIUM)
                    .text_color(style::color(ColorRole::OnAccent)),
            );
        let add_menu = popup
            .menu()
            .open(move || Some(open.get()))
            .on_open_change(move |event: &nsh_base::MenuEvent| {
                if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                    let next = *next && !blocked.get_untracked() && has_entries.get_untracked();
                    if next && !open.get_untracked() {
                        opening.update(|n| *n = n.wrapping_add(1));
                    }
                    popup.open_change(next);
                    open.set(next);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::Center)
            .offset(Points(space::XS))
            .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
            .popup_style(move |s| {
                fit_menu_popup_style(
                    s,
                    height,
                    dimension::COMPOSER_POPUP_MAX,
                    dimension::COMPOSER_POPUP_MAX,
                )
            })
            .trigger(menu_trigger)
            .child(each(
                move || vec![opening.get()],
                |opening| *opening,
                move |_, _| {
                    let rows = crate::frame::tab_strip::add_menu_rows_with_placement(
                        &frame_ref.borrow().state,
                        crate::plugin::PlacementHint::Leaf(leaf),
                        locale,
                        blocked,
                        sink.clone(),
                    );
                    fit_menu_body(height).children(rows).into_element()
                },
            ));
        view()
            .test_id("pane-placeholder")
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .items_center()
            .justify_center()
            .p(px(space::XL))
            .gap(px(space::MD))
            .on_press(move || focus_sink(HostCommand::FocusLeaf(leaf)))
            .child(
                style::icon("columns-2")
                    .w(px(dimension::EMPTY_STATE_ICON))
                    .h(px(dimension::EMPTY_STATE_ICON))
                    .text_color(style::color(ColorRole::Quiet))
                    .accessibility_elements_hidden(true),
            )
            .child(
                text(move || locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceNewPane, &[])))
                    .modern_type(typography::HEADING)
                    .text_color(style::color(ColorRole::Text))
                    .text_center(),
            )
            .child(
                text(move || {
                    locale.with(|i| i.borrow_mut().tr(MessageId::WorkspacePlaceholderHint, &[]))
                })
                .modern_secondary()
                .text_center(),
            )
            .child(add_menu)
    }

    #[allow(clippy::too_many_arguments)]
    fn floating_drawer_layer(
        &self,
        stage: &DrawerStage,
        frame_ref: Rc<RefCell<Self>>,
        revision: ReadSignal<u64>,
        panel_width: Memo<f32>,
        closing: Memo<bool>,
        motion: FloatingDrawerMotion,
        portal_full_screen: bool,
    ) -> View {
        let offset_x = motion.offset_x;
        let offset_y = motion.offset_y;
        let scrim_opacity = motion.scrim_opacity;
        let entering = motion.entering;
        let animating = motion.animating;
        let drag_x = signal(0.0_f32);
        let overlay_dragging = signal(false);
        let drag_y = signal(0.0_f32);
        let sheet_dragging = signal(false);
        let compact = self.state.snapshot().compact.get_untracked();
        let is_sheet = stage.mode == DrawerLayoutMode::BottomSheet;
        let is_mobile_overlay = compact && stage.mode == DrawerLayoutMode::Overlay;
        let content = self.drawer_content(
            stage,
            frame_ref.clone(),
            revision,
            is_sheet.then_some((drag_y, sheet_dragging)),
            is_mobile_overlay.then_some((drag_x, overlay_dragging)),
            portal_full_screen,
        );
        let sink = self.state.command_sink();
        let overlay_mode = stage.mode == DrawerLayoutMode::Overlay;
        let duration = move || {
            if entering.get() {
                if is_mobile_overlay {
                    motion::DRAWER_ENTER_MS
                } else if overlay_mode || is_sheet {
                    motion::OVERLAY_DRAWER_ENTER_MS
                } else {
                    motion::DRAWER_ENTER_MS
                }
            } else {
                motion::DRAWER_EXIT_MS
            }
        };
        let layer_z = if portal_full_screen { 12 } else { 4 };
        match stage.mode {
            DrawerLayoutMode::Docked => view().hidden(),
            DrawerLayoutMode::Overlay => {
                let edge_grip = is_mobile_overlay.then(|| {
                    attach_right_drawer_drag(
                        view()
                            .test_id("drawer-right-edge-grip")
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .w(px(14.0))
                            .z_index(2),
                        drag_x,
                        overlay_dragging,
                        sink.clone(),
                    )
                });
                view()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(relative(1.0))
                    .h(relative(1.0))
                    .z_index(layer_z)
                    .overflow_hidden()
                    .style_when(
                        move || closing.get(),
                        |s| s.pointer_events(PointerEvents::None),
                    )
                    .child(
                        view()
                            .test_id("drawer-backdrop-scrim")
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .w(relative(1.0))
                            .h(relative(1.0))
                            .bg(style::drawer_scrim())
                            .opacity(move || scrim_opacity.get())
                            .style_when(
                                move || !reduce_motion() && animating.get(),
                                move |s| s.transition_opacity().duration(duration).ease_out(),
                            )
                            .on_press(move || sink(HostCommand::CloseDrawer)),
                    )
                    .child(
                        view()
                            .test_id(if is_mobile_overlay {
                                "drawer-right-overlay"
                            } else {
                                "drawer-overlay-panel"
                            })
                            .absolute()
                            .right(px(0.0))
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .style_when(portal_full_screen, |s| s.left(px(0.0)))
                            .style_when(!portal_full_screen, |s| {
                                s.w(move || px(panel_width.get()))
                            })
                            .flex_col()
                            .translate_x(move || px(offset_x.get() + drag_x.get()))
                            .style_when(
                                move || {
                                    !reduce_motion() && !overlay_dragging.get() && animating.get()
                                },
                                move |s| {
                                    s.transition_transform()
                                        .duration(duration)
                                        .ease_bezier(0.22, 1.0, 0.36, 1.0)
                                },
                            )
                            .child(content)
                            .children(edge_grip),
                    )
            }
            DrawerLayoutMode::BottomSheet => {
                let sheet_frame = frame_ref;
                let height = computed(move || {
                    revision.get();
                    bottom_sheet_height(sheet_frame.borrow().state.viewport()[3])
                });
                view()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(relative(1.0))
                    .h(relative(1.0))
                    .z_index(layer_z)
                    .overflow_hidden()
                    .style_when(
                        move || closing.get(),
                        |s| s.pointer_events(PointerEvents::None),
                    )
                    .child(
                        view()
                            .test_id("drawer-backdrop-scrim")
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .w(relative(1.0))
                            .h(relative(1.0))
                            .bg(style::drawer_scrim())
                            .opacity(move || scrim_opacity.get())
                            .style_when(
                                move || !reduce_motion() && animating.get(),
                                move |s| s.transition_opacity().duration(duration).ease_out(),
                            )
                            .on_press(move || sink(HostCommand::CloseDrawer)),
                    )
                    .child(
                        view()
                            .test_id("drawer-bottom-sheet")
                            .absolute()
                            .left(px(dimension::MOBILE_SHEET_INSET))
                            .right(px(dimension::MOBILE_SHEET_INSET))
                            .bottom(px(dimension::MOBILE_SHEET_INSET))
                            .h(move || px(height.get()))
                            .flex_col()
                            .translate_y(move || px(offset_y.get() + drag_y.get()))
                            .style_when(
                                move || !reduce_motion() && !sheet_dragging.get() && animating.get(),
                                move |s| {
                                    s.transition_transform()
                                        .duration(duration)
                                        .ease_bezier(0.22, 1.0, 0.36, 1.0)
                                },
                            )
                            .child(content),
                    )
            }
        }
    }

    fn drawer_content(
        &self,
        stage: &DrawerStage,
        frame_ref: Rc<RefCell<Self>>,
        revision: ReadSignal<u64>,
        sheet_drag: Option<(Signal<f32>, Signal<bool>)>,
        right_drag: Option<(Signal<f32>, Signal<bool>)>,
        portal_full_screen: bool,
    ) -> View {
        let sink = self.state.command_sink();
        let locale = self.state.snapshot().locale;
        let guards = self.state.guards().clone();
        let changes = guards.snapshot();
        let blocked = computed(move || {
            changes.get();
            super::navigation_blocked(&guards)
        });
        let compact = self.state.snapshot().compact.get_untracked();
        let is_sheet = stage.mode == DrawerLayoutMode::BottomSheet;
        let is_mobile_overlay = compact && stage.mode == DrawerLayoutMode::Overlay;
        let mobile_chrome = is_sheet || is_mobile_overlay;
        let count = stage.segments.len();
        let active_frame = frame_ref.clone();
        let active_index = computed(move || {
            revision.get();
            active_frame
                .borrow()
                .layers
                .drawer
                .segments
                .iter()
                .position(|segment| segment.active)
                .unwrap_or(0)
        });
        let segment_frames: Signal<Vec<Option<(f32, f32)>>> = signal(vec![None; count]);
        let indicator_frame = computed(move || {
            let active = active_index.get();
            segment_frames.with(|frames| frames.get(active).copied().flatten())
        });
        let mut tabs = view()
            .relative()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .items_stretch()
            .gap(px(dimension::SEGMENTED_GROUP_GAP))
            .p(px(dimension::SEGMENTED_TRACK_INSET))
            .adaptive_rounded(shape::SEGMENTED_TRACK, shape::MOBILE_SEGMENTED_TRACK)
            .bg(style::tile_surface())
            .test_id("drawer-tabs")
            .child(
                view()
                    .absolute()
                    .top(px(dimension::SEGMENTED_TRACK_INSET))
                    .bottom(px(dimension::SEGMENTED_TRACK_INSET))
                    .left(move || px(indicator_frame.get().map_or(0.0, |(left, _)| left)))
                    .w(move || px(indicator_frame.get().map_or(0.0, |(_, width)| width)))
                    .adaptive_rounded(shape::SEGMENTED, shape::MOBILE_SEGMENTED)
                    .bg(style::color(ColorRole::SelectedRow))
                    .border(px(dimension::BORDER))
                    .border_color(style::line_border())
                    .shadow(style::selected_row_shadows())
                    .style_when(dark, |s| s.shadow(style::selected_row_shadows_for(true)))
                    .pointer_events(PointerEvents::None)
                    .accessibility_elements_hidden(true)
                    .test_id("drawer-tab-indicator"),
            );
        for (index, segment) in stage.segments.iter().enumerate() {
            let title_id = segment.title;
            let id = segment.id;
            let sink = sink.clone();
            let mut seg = style::sliding_segment(segment.icon)
                .test_id(format!("drawer-tab-{id}").as_str())
                .selected(move || active_index.get() == index)
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get())
                .accessibility_label(move || {
                    Some(locale.with(|i| i.borrow_mut().tr(title_id, &[])).into())
                })
                .on_layout(move |bounds: &Bounds<Points>| {
                    let rect = (bounds.origin.x.0, bounds.size.width.0);
                    let changed = segment_frames
                        .with_untracked(|frames| frames.get(index).copied() != Some(Some(rect)));
                    if changed {
                        segment_frames.update(|frames| {
                            if let Some(slot) = frames.get_mut(index) {
                                *slot = Some(rect);
                            }
                        });
                    }
                })
                .on_press(move || {
                    if !blocked.get_untracked() {
                        if !reduce_motion() && active_index.get_untracked() != index {
                            animate_layout(nsh_core::LayoutAnimation {
                                update: Some(LayoutTransition::new(
                                    LayoutCurve::FittedSpring {
                                        damping_ratio: motion::TAB_INDICATOR_DAMPING,
                                    },
                                    motion::TAB_INDICATOR_MS,
                                )),
                                ..nsh_core::LayoutAnimation::default()
                            });
                        }
                        sink(HostCommand::ShowDrawer(id));
                    }
                })
                .child(
                    text(move || locale.with(|i| i.borrow_mut().tr(title_id, &[])))
                        .min_w(px(0.0))
                        .truncate()
                        .style_when(mobile_chrome, |s| s.modern_type(typography::MOBILE_SEGMENT))
                        .style_when(
                            move || is_mobile_overlay && active_index.get() != index,
                            |s| s.hidden(),
                        ),
                );
            if is_mobile_overlay {
                seg = seg
                    .h(px((style::mobile_touch_target() - 8.0).max(36.0)))
                    .style_when(
                        move || active_index.get() != index,
                        |s| {
                            s.flex_none()
                                .min_w(px(44.0))
                                .w(px(44.0))
                                .max_w(px(44.0))
                                .px(px(0.0))
                        },
                    )
                    .style_when(
                        move || active_index.get() == index,
                        |s| s.flex_1().min_w(px(0.0)),
                    );
            } else if is_sheet {
                seg = seg.h(px(dimension::MOBILE_TOUCH));
            }
            tabs = tabs.child(seg);
        }
        let close_sheet = mobile_chrome.then(|| {
            let close_sink = sink.clone();
            let target = style::mobile_touch_target();
            nsh_base::button()
                .test_id("drawer-sheet-close")
                .flex_none()
                .w(px(target))
                .h(px(target))
                .items_center()
                .justify_center()
                .rounded_full()
                .text_color(style::color(ColorRole::Muted))
                .focus_visible(|s| {
                    s.outline(px(dimension::FOCUS_RING))
                        .outline_color(style::color(ColorRole::Focus))
                })
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get())
                .accessibility_label(move || {
                    Some(
                        locale
                            .with(|i| i.borrow_mut().tr(MessageId::ShellHideInspector, &[]))
                            .into(),
                    )
                })
                .on_press(move || close_sink(HostCommand::CloseDrawer))
                .child(
                    view()
                        .w(px(30.0))
                        .h(px(30.0))
                        .rounded_full()
                        .items_center()
                        .justify_center()
                        .bg(style::wash_surface())
                        .border(px(dimension::BORDER))
                        .border_color(style::line_border())
                        .hover(|s| {
                            s.bg(style::tile_surface())
                                .text_color(style::color(ColorRole::Text))
                        })
                        .child(
                            style::icon("close")
                                .size(px(dimension::FILE_TREE_ICON))
                                .accessibility_elements_hidden(true),
                        ),
                )
        });
        let grabber = sheet_drag.map(|(drag_y, dragging)| {
            let dismiss_sink = sink.clone();
            attach_sheet_drag(
                view()
                    .test_id("drawer-sheet-grabber")
                    .flex_none()
                    .w_full()
                    .pt(px(7.0))
                    .pb(px(5.0))
                    .items_center()
                    .justify_center()
                    .child(
                        view()
                            .w(px(dimension::MOBILE_SHEET_HANDLE_WIDTH))
                            .h(px(dimension::MOBILE_SHEET_HANDLE_HEIGHT))
                            .rounded_full()
                            .bg(style::line_border())
                            .accessibility_elements_hidden(true),
                    ),
                drag_y,
                dragging,
                dismiss_sink,
            )
        });
        let mut header_row = view()
            .flex_row()
            .flex_1()
            .min_h(px(0.0))
            .items_center()
            .px(px(if is_mobile_overlay {
                space::SM + 2.0
            } else {
                dimension::INSPECTOR_HEADER_INSET_X
            }))
            .gap(px(space::XS))
            .child(tabs)
            .children(close_sheet);
        if let Some((drag_y, dragging)) = sheet_drag {
            header_row = attach_sheet_drag(header_row, drag_y, dragging, sink.clone());
        } else if let Some((drag_x, dragging)) = right_drag {
            header_row = attach_right_drawer_drag(header_row, drag_x, dragging, sink.clone());
        }
        let header = view()
            .flex_col()
            .flex_none()
            .h(px(if is_sheet {
                dimension::MOBILE_TOUCH + 22.0
            } else if is_mobile_overlay {
                style::mobile_touch_target() + 12.0
            } else {
                dimension::PANE_HEADER
            }))
            .children(grabber)
            .child(header_row)
            .child(style::divider());
        let is_overlay = stage.mode.is_overlay();
        let body_key = frame_ref.clone();
        let body_frame = frame_ref;
        let body = each(
            move || {
                revision.get();
                let frame = body_key.borrow();
                let active = frame.state.drawer().active;
                let generation = frame.state.layout_generation();
                let mut keys: Vec<(u64, InstanceKey)> = frame
                    .state
                    .instances()
                    .filter(|instance| {
                        instance.slot == crate::plugin::SurfaceSlot::RightDrawer
                            && active == Some(instance.kind)
                    })
                    .map(|instance| (generation, instance.key.clone()))
                    .collect();
                keys.sort_by(|left, right| left.1.cmp(&right.1));
                keys
            },
            |key| key.clone(),
            move |key, _| {
                let (_, instance_key) = key.get_untracked();
                let frame = body_frame.borrow();
                let Some(instance) = frame.state.instances().find(|i| i.key == instance_key) else {
                    return view().hidden().into_element();
                };
                view()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(instance.instance.mount())
                    .into_element()
            },
        );
        view()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(style::surface_fill(if is_overlay {
                SurfaceRole::Popover
            } else {
                SurfaceRole::Canvas
            }))
            .style_when(!is_overlay, |s| {
                s.rounded(px(shape::PANE))
                    .border(px(dimension::BORDER))
                    .border_color(style::surface_edge(SurfaceRole::Canvas))
                    .shadow(style::canvas_shadows())
            })
            .style_when(!is_overlay && dark(), |s| {
                s.shadow(style::canvas_shadows_for(true))
            })
            .style_when(
                is_overlay && stage.mode == DrawerLayoutMode::Overlay && !is_mobile_overlay,
                |s| {
                    s.border(px(dimension::BORDER))
                        .border_color(style::surface_edge(SurfaceRole::Popover))
                        .rounded(px(shape::PANE))
                        .shadow(style::canvas_shadows())
                        .style_when(dark, |s| s.shadow(style::canvas_shadows_for(true)))
                },
            )
            .style_when(is_mobile_overlay, |s| {
                s.border_t(px(0.0))
                    .border_l(px(dimension::BORDER))
                    .border_r(px(0.0))
                    .border_b(px(0.0))
                    .border_color(style::surface_edge(SurfaceRole::Popover))
                    .rounded(px(0.0))
                    .style_when(portal_full_screen, |s| {
                        s.pt(move || safe_area().top)
                            .pl(move || safe_area().left)
                            .pr(move || safe_area().right)
                            .pb(move || {
                                let kb = keyboard_height().0;
                                if kb > 0.0 {
                                    px(kb)
                                } else {
                                    safe_area().bottom
                                }
                            })
                    })
                    .style_when(!portal_full_screen, |s| {
                        s.pb(move || {
                            if keyboard_height().0 > 0.0 {
                                px(0.0)
                            } else {
                                safe_area().bottom
                            }
                        })
                    })
                    .shadow(style::canvas_shadows())
                    .style_when(dark, |s| s.shadow(style::canvas_shadows_for(true)))
            })
            .style_when(
                is_overlay && stage.mode == DrawerLayoutMode::BottomSheet,
                |s| {
                    s.border(px(dimension::BORDER))
                        .border_color(style::surface_edge(SurfaceRole::Popover))
                        .rounded(px(shape::MOBILE_SHEET))
                        .border_curve(BorderCurve::Continuous)
                        .shadow(style::canvas_shadows())
                        .style_when(dark, |s| s.shadow(style::canvas_shadows_for(true)))
                },
            )
            .child(header)
            .child(body)
    }
}

pub(super) fn bottom_sheet_height(viewport_height: f32) -> f32 {
    if !viewport_height.is_finite() || viewport_height <= 0.0 {
        return 0.0;
    }
    (viewport_height * dimension::MOBILE_SHEET_HEIGHT_RATIO)
        .min(dimension::MOBILE_SHEET_MAX_HEIGHT)
        .min((viewport_height - 16.0).max(0.0))
        .max(0.0)
}

fn attach_right_drawer_drag(
    view: View,
    drag_x: Signal<f32>,
    dragging: Signal<bool>,
    sink: Rc<dyn Fn(HostCommand)>,
) -> View {
    let start_x = Rc::new(Cell::new(0.0_f32));
    let grant_start = start_x.clone();
    let move_start = start_x.clone();
    view.claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
        let delta = request.event.gesture.delta;
        if delta.x.0 > 7.0 && delta.x.0 > delta.y.0.abs() {
            request.claim();
        }
    }))
    .keep_touches(true)
    .on_responder_grant(move |event: &ResponderEvent| {
        grant_start.set(event.page.x.0);
        dragging.set(true);
    })
    .on_responder_move(move |event: &ResponderEvent| {
        let dx = (event.page.x.0 - move_start.get()).max(0.0);
        drag_x.set(dx);
    })
    .on_responder_release(move |event: &ResponderEvent| {
        let dx = (event.page.x.0 - start_x.get()).max(0.0);
        dragging.set(false);
        drag_x.set(0.0);
        if dx > dimension::MOBILE_SHEET_DISMISS_THRESHOLD || event.gesture.vx > 600.0 {
            sink(HostCommand::CloseDrawer);
        }
    })
    .on_responder_terminate(move |_: &ResponderEvent| {
        dragging.set(false);
        drag_x.set(0.0);
    })
}

fn attach_sheet_drag(
    view: View,
    drag_y: Signal<f32>,
    dragging: Signal<bool>,
    sink: Rc<dyn Fn(HostCommand)>,
) -> View {
    let start_y = Rc::new(Cell::new(0.0_f32));
    let grant_start = start_y.clone();
    let move_start = start_y.clone();
    view.claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
        let delta = request.event.gesture.delta;
        if delta.y.0 > 7.0 && delta.y.0 > delta.x.0.abs() {
            request.claim();
        }
    }))
    .keep_touches(true)
    .on_responder_grant(move |event: &ResponderEvent| {
        grant_start.set(event.page.y.0);
        dragging.set(true);
    })
    .on_responder_move(move |event: &ResponderEvent| {
        let dy = (event.page.y.0 - move_start.get()).max(0.0);
        drag_y.set(dy);
    })
    .on_responder_release(move |event: &ResponderEvent| {
        let dy = (event.page.y.0 - start_y.get()).max(0.0);
        dragging.set(false);
        drag_y.set(0.0);
        if dy > dimension::MOBILE_SHEET_DISMISS_THRESHOLD || event.gesture.vy > 600.0 {
            sink(HostCommand::CloseDrawer);
        }
    })
    .on_responder_terminate(move |_: &ResponderEvent| {
        dragging.set(false);
        drag_y.set(0.0);
    })
}

fn attach_mobile_pane_swipe(view: View, frame_ref: Rc<RefCell<WorkspaceFrame>>) -> View {
    let start_x = Rc::new(Cell::new(0.0_f32));
    let claim_frame = frame_ref.clone();
    let grant_start = start_x.clone();
    let release_frame = frame_ref;
    view.claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
        let frame = claim_frame.borrow();
        if !frame.state.snapshot().compact.get_untracked() {
            return;
        }
        let open_count: usize = frame
            .state
            .stages()
            .iter()
            .map(|stage| stage.leaf_order().len())
            .sum();
        if open_count < 2 {
            return;
        }
        let vw = frame.state.viewport()[2];
        let delta = request.event.gesture.delta;
        let x0 = request.event.page.x.0 - delta.x.0;
        if x0 >= dimension::MOBILE_SWIPE_EDGE_GUARD
            && x0 <= vw - dimension::MOBILE_SWIPE_EDGE_GUARD
            && delta.x.0.abs() >= 16.0
            && delta.x.0.abs() >= 2.0 * delta.y.0.abs()
        {
            request.claim();
        }
    }))
    .on_responder_grant(move |event: &ResponderEvent| {
        grant_start.set(event.page.x.0);
    })
    .on_responder_release(move |event: &ResponderEvent| {
        let dx = event.page.x.0 - start_x.get();
        if dx.abs() < dimension::MOBILE_SWIPE_DISTANCE {
            return;
        }
        let (target, sink) = {
            let frame = release_frame.borrow();
            if !frame.state.snapshot().compact.get_untracked() {
                return;
            }
            let flat: Vec<(StageId, LeafId)> = frame
                .state
                .stages()
                .iter()
                .flat_map(|stage| {
                    let stage_id = stage.id;
                    stage
                        .leaf_order()
                        .into_iter()
                        .map(move |leaf| (stage_id, leaf))
                })
                .collect();
            if flat.len() < 2 {
                return;
            }
            let current = (frame.state.active_stage(), frame.state.active_leaf());
            let Some(idx) = flat.iter().position(|pair| *pair == current) else {
                return;
            };
            let next_idx = if dx < 0.0 {
                idx.saturating_add(1).min(flat.len() - 1)
            } else {
                idx.saturating_sub(1)
            };
            let target = (next_idx != idx).then_some(flat[next_idx]);
            (target, frame.state.command_sink())
        };
        if let Some((stage, leaf)) = target {
            nsh_core::element::haptic(nsh_core::Haptic::Selection);
            sink(HostCommand::FocusStageLeaf { stage, leaf });
        }
    })
}

fn drawer_resize_grip(
    frame_ref: Rc<RefCell<WorkspaceFrame>>,
    revision: ReadSignal<u64>,
    width: Memo<f32>,
) -> impl IntoElement {
    let drag_origin = signal(None::<f32>);
    let (sink, locale, guards) = {
        let frame = frame_ref.borrow();
        (
            frame.state.command_sink(),
            frame.state.snapshot().locale,
            frame.state.guards().clone(),
        )
    };
    let changes = guards.snapshot();
    let blocked_frame = frame_ref.clone();
    let blocked = computed(move || {
        revision.get();
        changes.get();
        blocked_frame.borrow().state.close_queue().pending() > 0
            || super::navigation_blocked(&guards)
    });
    let clamp_frame = frame_ref.clone();
    let bounds = move || {
        let frame = clamp_frame.borrow();
        let stage = &frame.layers.drawer;
        (stage.min_width, stage.max_width)
    };
    let clamp = {
        let bounds = bounds.clone();
        move |proposed: f32| {
            let (min_w, max_w) = bounds();
            if max_w >= min_w {
                proposed.clamp(min_w, max_w)
            } else {
                proposed.max(0.0)
            }
        }
    };
    let a11y_bounds = bounds;
    let a11y_clamp = clamp.clone();
    let move_clamp = clamp.clone();
    let end_clamp = clamp;
    let a11y_sink = sink.clone();
    let move_sink = sink.clone();
    let end_sink = sink;

    style::resize_target()
        .focus_visible(|s| s.bg(style::tint(ColorRole::Focus, 0.15)))
        .disabled_style(|s| s.opacity(1.0))
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .left(px(0.0))
        .z_index(4)
        .w(px(dimension::DRAWER_RESIZE_TARGET))
        .disabled(move || blocked.get())
        .optional_label(move || {
            Some(
                locale
                    .with(|i| i.borrow_mut().tr(MessageId::ShellResizeInspector, &[]))
                    .into(),
            )
        })
        .accessibility_value(move || {
            revision.get();
            let (min_w, max_w) = a11y_bounds();
            Some(AccessibilityValue {
                min: Some(min_w),
                max: Some(max_w),
                now: Some(width.get()),
                ..Default::default()
            })
        })
        .accessibility_actions(vec![
            AccessibilityActionDef {
                name: "increment".into(),
                label: None,
            },
            AccessibilityActionDef {
                name: "decrement".into(),
                label: None,
            },
        ])
        .on_accessibility_action(move |action: &str| {
            if blocked.get_untracked() {
                return;
            }
            let delta = match action {
                "increment" => dimension::RESIZE_STEP,
                "decrement" => -dimension::RESIZE_STEP,
                _ => return,
            };
            let target = a11y_clamp(width.get_untracked() + delta);
            a11y_sink(HostCommand::ResizeDrawer(target));
        })
        .child(
            view()
                .w_full()
                .h_full()
                .accessibility_elements_hidden(true)
                .child(
                    resize_handle()
                        .edge(HandleEdge::Leading)
                        .w(px(dimension::DRAWER_RESIZE_TARGET))
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .on_drag_start(move || {
                            if !blocked.get_untracked() {
                                drag_origin.set(Some(width.get_untracked()));
                            }
                        })
                        .on_drag_move(move |offset: &Points| {
                            if !blocked.get_untracked()
                                && let Some(origin) = drag_origin.get_untracked()
                                && offset.0.is_finite()
                            {
                                move_sink(HostCommand::ResizeDrawer(move_clamp(origin - offset.0)));
                            }
                        })
                        .on_drag_end(move |offset: &Points| {
                            let allowed = !blocked.get_untracked();
                            if allowed
                                && let Some(origin) = drag_origin.get_untracked()
                                && offset.0.is_finite()
                            {
                                end_sink(HostCommand::ResizeDrawer(end_clamp(origin - offset.0)));
                            }
                            drag_origin.set(None);
                        }),
                ),
        )
}

fn pane_header_action(icon: &str) -> View {
    style::disclosure_action(icon)
        .w(px(dimension::COMPOSER_ACTION))
        .h(px(dimension::COMPOSER_ACTION))
        .rounded(px(shape::TAB))
        .style_when(
            || !reduce_motion(),
            |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
        )
}

pub(super) fn tab_leading_badges(
    tab_status: Option<Memo<StatusLight>>,
    decoration: Option<Rc<dyn Fn() -> AnyElement>>,
    decoration_renders_status: bool,
    dirty: Option<Memo<bool>>,
    tab_dirty: bool,
) -> Vec<AnyElement> {
    let mut badges = Vec::new();
    match (tab_status, decoration) {
        (Some(status), Some(decoration)) if !decoration_renders_status => {
            badges.push(
                view()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .gap(px(dimension::TAB_STATUS_GAP))
                    .child(style::status_light(status))
                    .child(dynamic(move || (decoration)()))
                    .into_element(),
            );
        }
        (Some(_), Some(decoration)) | (None, Some(decoration)) => {
            badges.push(dynamic(move || (decoration)()).into_element());
        }
        (Some(status), None) => {
            badges.push(style::status_light(status).into_element());
        }
        (None, None) => {}
    }
    badges.push(
        when(
            move || dirty.map_or(tab_dirty, |d| d.get()),
            || {
                view()
                    .flex_none()
                    .w(px(dimension::TAB_STATUS_DOT))
                    .h(px(dimension::TAB_STATUS_DOT))
                    .rounded_full()
                    .bg(style::color(ColorRole::Quiet))
                    .accessibility_elements_hidden(true)
            },
        )
        .into_element(),
    );
    badges
}
