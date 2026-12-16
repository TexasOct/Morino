//! The assembled Workspace Frame: frame state, the one retained layer and
//! every derived render projection.

use crate::frame::{
    DrawerLayoutMode, DrawerSegment, DrawerStage, FrameError, FrameLayoutDocument, FrameState,
    LeafId, PaneCardModel, PersistError, RetainedLayerHost, RetainedProjection, SplitAxis,
    SplitHandle, SplitterLayout, hairline_splitter, pane_cards,
};
use crate::plugin::{
    AddMenuIcon, DragPolicy, HostCommand, InstanceKey, PlacementHint, SurfaceSlot,
};
use nsh_base::{HandleEdge, ResizeHandleState, resize_handle};
use nsh_core::{
    AccessibilityActionDef, AccessibilityValue, LayoutCurve, LayoutTransition, geometry::Axis,
    keymap::When, overlay::Align, prelude::*,
};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::menu::{
    fit_menu_body, fit_menu_popup_style, menu_item_with_leading, menu_separator, reactive_menu_item,
};
use octarium_ui_kit::{
    design::{dimension, motion, state},
    occlusion::{Popup, context_menu, modal as occlusion_modal},
    style::{self, ColorRole, ModernStyled, StatusLight, SurfaceRole, shape, space},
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
    /// The right drawer, docked or overlaid.
    pub drawer: DrawerStage,
    pub active_leaf: LeafId,
    pub maximized: Option<LeafId>,
}

fn project(state: &FrameState, retained: &RetainedLayerHost) -> FrameLayers {
    FrameLayers {
        cards: pane_cards(state),
        retained: retained.projections(),
        dividers: state.dividers(),
        split_handles: state.split_handles(),
        drag_preview: state.drag().preview(state),
        drawer: state.drawer_stage(),
        active_leaf: state.active_leaf(),
        maximized: state.maximized_leaf(),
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

/// The engine a client mounts: state plus its one retained host.
pub struct WorkspaceFrame {
    state: FrameState,
    retained: RetainedLayerHost,
    layers: FrameLayers,
    chrome_version: u64,
    drawer_version: u64,
    last_layout_generation: u64,
    last_main_page: Option<InstanceKey>,
    last_pending_close: usize,
}

impl WorkspaceFrame {
    pub fn new(state: FrameState) -> Self {
        let mut retained = RetainedLayerHost::default();
        retained.sync(&state);
        let layers = project(&state, &retained);
        let last_layout_generation = state.layout_generation();
        let last_main_page = state.main_page().cloned();
        let last_pending_close = state.close_queue().pending();
        Self {
            state,
            retained,
            layers,
            chrome_version: 0,
            drawer_version: 0,
            last_layout_generation,
            last_main_page,
            last_pending_close,
        }
    }

    /// Recompute every projection after a change. Call once per render.
    pub fn sync(&mut self) {
        self.retained.sync(&self.state);
        let next = project(&self.state, &self.retained);
        let layout_generation = self.state.layout_generation();
        let main_page = self.state.main_page().cloned();
        let pending_close = self.state.close_queue().pending();
        let chrome_changed = cards_structure_changed(&self.layers.cards, &next.cards)
            || self.layers.maximized != next.maximized
            || self.layers.active_leaf != next.active_leaf
            || self.last_layout_generation != layout_generation
            || self.last_main_page != main_page
            || self.last_pending_close != pending_close;
        if chrome_changed {
            self.chrome_version = self.chrome_version.wrapping_add(1);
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

    /// Keep native bodies outside the changing chrome. A new projection
    /// updates the keyed row's geometry without adopting the element twice.
    pub fn mount(frame: Rc<RefCell<Self>>, revision: ReadSignal<u64>) -> AnyElement {
        super::focus::FocusWindow::install();
        frame.borrow_mut().retained.enable_live_mount();
        let chrome = frame.clone();
        let pages = frame.clone();
        let slots = frame.clone();
        let splits = frame.clone();
        let splits_item = frame.clone();
        let drag = frame.clone();
        let drag_preview = frame.clone();
        let drag_escape = frame.clone();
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
                    move |_| sink(HostCommand::CancelTabDrag),
                );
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
                let (sink, guards) = {
                    let frame = frame.borrow();
                    (frame.state.command_sink(), frame.state.guards().clone())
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
                    move || slot.with(|p| p.rect.unwrap_or_default()),
                    move || slot.with(|p| p.header_visible),
                    move || slot.with(|p| p.visible),
                )
                .child(body)
            },
        );
        let split_handles = each(
            move || {
                revision.get();
                let frame = splits.borrow();
                if frame.state.main_page().is_some() {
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
                let frame_ref = splits_item.borrow();
                let sink = frame_ref.state.command_sink();
                let reset_sink = sink.clone();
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
                hairline_splitter(
                    axis,
                    layout,
                    blocked,
                    move || locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceResizePane, &[])),
                    move || reset_sink(HostCommand::ResetSplit(index)),
                    move |ratio| sink(HostCommand::ResizeSplit { index, ratio }),
                )
            },
        );
        let lane = view()
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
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
                    if let Some(key) = frame.state.main_page()
                        && let Some(instance) = frame.state.instance(key)
                    {
                        return instance.instance.mount();
                    }
                    let cards_lane_ref = element_ref();
                    view()
                        .element_ref(&cards_lane_ref)
                        .absolute()
                        .inset_0()
                        .child(frame.cards_layer(cards_lane_ref, chrome.clone(), revision))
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
                        move || {
                            let drag = drag_preview.clone();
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
        let floating_offset_x = signal(0.0_f32);
        let floating_offset_y = signal(0.0_f32);
        let floating_scrim_opacity =
            signal(if initial_motion.visible && initial_motion.main_page_none {
                1.0_f32
            } else {
                0.0_f32
            });
        let floating_entering = signal(true);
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
            let (now, sink) = {
                let frame = motion_frame.borrow();
                (read_motion_state(&frame), frame.state.command_sink())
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
                            floating_offset_x.set(0.0);
                            floating_offset_y.set(0.0);
                            floating_scrim_opacity.set(1.0);
                        }
                        DrawerLayoutMode::Overlay => {
                            if prev.closing {
                                floating_offset_x.set(0.0);
                                floating_scrim_opacity.set(1.0);
                            } else {
                                floating_offset_x.set(now.width);
                                floating_scrim_opacity.set(0.0);
                                *motion_enter.borrow_mut() =
                                    Some(set_timeout(Duration::ZERO, move || {
                                        floating_offset_x.set(0.0);
                                        floating_scrim_opacity.set(1.0);
                                    }));
                            }
                        }
                        DrawerLayoutMode::BottomSheet => {
                            if prev.closing {
                                floating_offset_y.set(0.0);
                                floating_scrim_opacity.set(1.0);
                            } else {
                                let sheet_h = (now.viewport_height * 0.5).max(1.0);
                                floating_offset_y.set(sheet_h);
                                floating_scrim_opacity.set(0.0);
                                *motion_enter.borrow_mut() =
                                    Some(set_timeout(Duration::ZERO, move || {
                                        floating_offset_y.set(0.0);
                                        floating_scrim_opacity.set(1.0);
                                    }));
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
                    sink(HostCommand::FinishCloseDrawer);
                    return;
                }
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
                        floating_offset_x.set(now.width);
                        floating_scrim_opacity.set(0.0);
                    }
                    DrawerLayoutMode::BottomSheet => {
                        let sheet_h = (now.viewport_height * 0.5).max(1.0);
                        floating_offset_y.set(sheet_h);
                        floating_scrim_opacity.set(0.0);
                    }
                }
                let finish_sink = sink.clone();
                let finish_ms = motion::DRAWER_EXIT_MS as u64 + 16;
                *motion_close.borrow_mut() =
                    Some(set_timeout(Duration::from_millis(finish_ms), move || {
                        finish_sink(HostCommand::FinishCloseDrawer)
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
                stage.effective_width()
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
            .overflow_hidden()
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
                            .w(move || px(drawer_panel_width.get()))
                            .flex_col()
                            .overflow_hidden()
                            .child(frame.drawer_content(stage, docked_drawer.clone(), revision))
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
                vec![floating_key.borrow().drawer_version]
            },
            |id| *id,
            move |_, _| {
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
                        floating_offset_x,
                        floating_offset_y,
                        floating_scrim_opacity,
                        floating_entering,
                    )
                } else {
                    view().hidden()
                }
            },
        );

        view()
            .relative()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(lane)
            .child(docked_slot)
            .child(floating_layer)
            .into_element()
    }

    fn cards_layer(
        &self,
        lane_ref: ElementRef,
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
            layer = layer.child(self.card(card, lane_ref, frame_ref.clone(), revision));
        }
        layer
    }

    fn card(
        &self,
        card: &PaneCardModel,
        lane_ref: ElementRef,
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
        let mut strip = view()
            .gap(px(dimension::TABS_GAP))
            .flex_row()
            .items_center()
            .flex_none();
        for tab in &card.tabs {
            let focus = {
                let sink = sink.clone();
                let resource = tab.resource.clone();
                move || sink(HostCommand::FocusPanel(resource.clone()))
            };
            let close = {
                let sink = sink.clone();
                let resource = tab.resource.clone();
                move || sink(HostCommand::ClosePanel(resource.clone()))
            };
            let instance_entry = self.state.instance_for_resource(&tab.resource);
            let drag_policy =
                instance_entry.map_or(DragPolicy::Movable, |instance| instance.drag_policy);
            let presentation =
                instance_entry.and_then(|instance| instance.instance.tab_presentation());
            let tab_menu_entries = instance_entry
                .map(|instance| instance.instance.tab_menu_entries())
                .unwrap_or_default();
            let tab_status = instance_entry.and_then(|instance| instance.instance.tab_status());
            let decoration_renders_status =
                instance_entry.is_some_and(|instance| instance.instance.tab_renders_status());
            let title = presentation.as_ref().map(|p| p.title);
            let close_title = presentation.as_ref().map(|p| p.close_title);
            let label = presentation.as_ref().map(|p| p.accessibility);
            let dirty = presentation.as_ref().map(|p| p.dirty);
            let decoration = presentation.as_ref().map(|p| p.decoration.clone());
            let tab_dirty = tab.dirty;
            let tab_selected = tab.selected;
            let fallback = tab.title.clone();
            let name = fallback.clone();
            let close_fallback = fallback.clone();
            let trigger_ref = element_ref();
            let tab_active = active_tab;
            let mut select = style::tab()
                .element_ref(&trigger_ref)
                .flex_shrink(1.0)
                .selected(tab_selected)
                .selected_style(move |s| {
                    s.bg(AdaptiveColor::TRANSPARENT).text_color(move || {
                        style::color(if tab_active() {
                            ColorRole::TabActive
                        } else {
                            ColorRole::TabInactive
                        })
                    })
                })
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
                            let status = locale
                                .with(|i| i.borrow_mut().tr(MessageId::NavigatorStatusDone, &[]));
                            if base.contains(&status) {
                                base
                            } else {
                                format!("{base} · {status}")
                            }
                        }
                        Some(StatusLight::Error) => {
                            let status = locale
                                .with(|i| i.borrow_mut().tr(MessageId::NavigatorStatusError, &[]));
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
            match (tab_status, decoration) {
                (Some(status), Some(decoration)) if !decoration_renders_status => {
                    select = select.child(
                        view()
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .gap(px(dimension::TAB_STATUS_GAP))
                            .child(style::status_light(status))
                            .child(dynamic(move || (decoration)())),
                    );
                }
                (Some(_), Some(decoration)) | (None, Some(decoration)) => {
                    select = select.child(dynamic(move || (decoration)()));
                }
                (Some(status), None) => {
                    select = select.child(style::status_light(status));
                }
                (None, None) => {}
            }
            select = select.child(when(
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
            ));
            let title = text(move || title.map_or_else(|| fallback.clone(), |title| title.get()))
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .truncate();

            let tab_primary: View = if drag_policy != DragPolicy::Fixed {
                let origin: Rc<Cell<Option<(f32, f32)>>> = Rc::new(Cell::new(None));
                let latest_page: Rc<Cell<Option<(f32, f32)>>> = Rc::new(Cell::new(None));
                let released = Rc::new(Cell::new(false));
                let task: Rc<RefCell<Option<Spawned<()>>>> = Rc::new(RefCell::new(None));

                let grant_sink = sink.clone();
                let grant_resource = tab.resource.clone();
                let grant_origin = origin.clone();
                let grant_latest = latest_page.clone();
                let grant_released = released.clone();
                let grant_task = task.clone();

                let move_sink = sink.clone();
                let move_origin = origin.clone();
                let move_latest = latest_page.clone();

                let release_sink = sink.clone();
                let release_origin = origin.clone();
                let release_latest = latest_page.clone();
                let release_flag = released.clone();

                let cancel_sink = sink.clone();
                let cancel_origin = origin;
                let cancel_latest = latest_page;
                let cancel_flag = released;
                let cancel_task = task;

                view()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .child(select.child(title))
                    .claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
                        let delta = request.event.gesture.delta;
                        if !blocked.get_untracked() && delta.x.0.hypot(delta.y.0) >= 4.0 {
                            request.claim();
                        }
                    }))
                    .keep_touches(true)
                    .on_responder_grant(move |event: &ResponderEvent| {
                        grant_origin.set(None);
                        grant_released.set(false);
                        grant_latest.set(Some((event.page.x.0, event.page.y.0)));
                        grant_sink(HostCommand::BeginTabDrag(grant_resource.clone()));
                        let measured = lane_ref.measure();
                        let origin = grant_origin.clone();
                        let latest = grant_latest.clone();
                        let released = grant_released.clone();
                        let sink = grant_sink.clone();
                        *grant_task.borrow_mut() = Some(spawn(async move {
                            let Some(root) = measured.await else {
                                sink(HostCommand::CancelTabDrag);
                                return;
                            };
                            let root_origin = (root.page.x.0, root.page.y.0);
                            origin.set(Some(root_origin));
                            if let Some((px, py)) = latest.get() {
                                sink(HostCommand::UpdateTabDrag([
                                    px - root_origin.0,
                                    py - root_origin.1,
                                ]));
                            }
                            if released.get() {
                                released.set(false);
                                origin.set(None);
                                latest.set(None);
                                sink(HostCommand::FinishTabDrag);
                            }
                        }));
                    })
                    .on_responder_move(move |event: &ResponderEvent| {
                        let page = (event.page.x.0, event.page.y.0);
                        move_latest.set(Some(page));
                        if let Some((ox, oy)) = move_origin.get() {
                            move_sink(HostCommand::UpdateTabDrag([page.0 - ox, page.1 - oy]));
                        }
                    })
                    .on_responder_release(move |event: &ResponderEvent| {
                        let page = (event.page.x.0, event.page.y.0);
                        release_latest.set(Some(page));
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
                        *cancel_task.borrow_mut() = None;
                        cancel_sink(HostCommand::CancelTabDrag);
                    })
            } else {
                view()
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .child(select.child(title))
            };

            let hovered = signal(false);
            let close_visible = move || hovered.get() || (compact.get() && tab_selected);
            let close_overlay = view()
                .absolute()
                .right(px(0.0))
                .top(px(0.0))
                .bottom(px(0.0))
                .w(px(dimension::TAB_CLOSE_TARGET
                    + space::LG
                    + dimension::TAB_CLOSE_INSET))
                .flex_row()
                .items_center()
                .pl(px(space::LG))
                .pr(px(dimension::TAB_CLOSE_INSET))
                .rounded_r(px(shape::TAB))
                .bg_linear_to_r()
                .gradient_from(move || {
                    style::color(if tab_selected && active_tab() {
                        ColorRole::SelectedRow
                    } else if tab_selected {
                        ColorRole::Hover
                    } else {
                        ColorRole::Pane
                    })
                    .opacity(0.0)
                })
                .gradient_to_position(percentage(0.30))
                .gradient_to(move || {
                    style::color(if tab_selected && active_tab() {
                        ColorRole::SelectedRow
                    } else if tab_selected {
                        ColorRole::Hover
                    } else {
                        ColorRole::Pane
                    })
                })
                .opacity(move || if close_visible() { 1.0_f32 } else { 0.0_f32 })
                .group_focus_within(|s| s.opacity(1.0_f32))
                .pointer_events(move || {
                    if close_visible() {
                        PointerEvents::Auto
                    } else {
                        PointerEvents::None
                    }
                })
                .child(
                    style::tab_close()
                        .disabled_style(|s| s.opacity(state::TAB_CLOSE_OPACITY))
                        .disabled(move || blocked.get())
                        .accessibility_label(move || {
                            let tab_name =
                                close_title.map_or_else(|| close_fallback.clone(), |t| t.get());
                            Some(
                                locale
                                    .with(|i| {
                                        i.borrow_mut().tr(
                                            MessageId::WorkspaceCloseTabNamed,
                                            &[(
                                                "title",
                                                octarium_i18n::message::UiValue::Text(tab_name),
                                            )],
                                        )
                                    })
                                    .into(),
                            )
                        })
                        .on_press(close),
                );

            let row = view()
                .relative()
                .group()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .max_w(px(dimension::TAB_MAX))
                .rounded(px(shape::TAB))
                .border(px(dimension::BORDER))
                .border_color(AdaptiveColor::TRANSPARENT)
                .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
                .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
                .style_when(tab_selected, move |s| {
                    let active = active_tab;
                    s.bg(move || {
                        if active() {
                            style::color(ColorRole::SelectedRow).into()
                        } else {
                            style::wash_surface()
                        }
                    })
                    .border_color(style::line_border())
                })
                .style_when(
                    move || tab_selected && active_tab(),
                    |s| s.shadow(style::selected_row_shadows()),
                )
                .style_when(
                    move || tab_selected && active_tab() && dark(),
                    |s| s.shadow(style::selected_row_shadows_for(true)),
                )
                .style_when(
                    move || hovered.get() && !tab_selected,
                    |s| s.bg(style::wash_surface()),
                )
                .child(tab_primary)
                .child(close_overlay);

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
                let leaf = card.leaf;
                move || {
                    sink(HostCommand::SplitLeaf {
                        leaf,
                        axis: SplitAxis::Horizontal,
                    })
                }
            };
            let split_down_ctx = {
                let sink = sink.clone();
                let leaf = card.leaf;
                move || {
                    sink(HostCommand::SplitLeaf {
                        leaf,
                        axis: SplitAxis::Vertical,
                    })
                }
            };
            let mut tab_menu = context_menu(|_| {})
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get())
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
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceCloseOtherTabs, &[]))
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
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceSplitHorizontal, &[]))
                    })
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get())
                    .on_select(split_right_ctx),
                )
                .child(
                    reactive_menu_item(Some("rows-2"), move || {
                        locale.with(|i| i.borrow_mut().tr(MessageId::WorkspaceSplitVertical, &[]))
                    })
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get())
                    .on_select(split_down_ctx),
                );
            strip = strip.child(tab_menu);
        }

        let leaf = card.leaf;
        let has_add_entries = !self.state.add_menu_entries().is_empty()
            || !self.state.tiling_launch_items().is_empty();
        let add_menu = {
            let add_frame = frame_ref.clone();
            let add_sink = sink.clone();
            let add_popup = Popup::new();
            let add_open = signal(false);
            let add_opening = signal(0_u64);
            let add_height = signal(None::<f32>);
            effect(move || {
                if (blocked.get() || !has_add_entries) && add_open.get() {
                    add_open.set(false);
                }
            });
            add_popup
                .menu()
                .open(move || Some(add_open.get()))
                .on_open_change(move |event: &nsh_base::MenuEvent| {
                    if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                        let next = *next && !blocked.get_untracked() && has_add_entries;
                        if next && !add_open.get_untracked() {
                            add_opening.update(|n| *n = n.wrapping_add(1));
                        }
                        add_popup.open_change(next);
                        add_open.set(next);
                    }
                })
                .align(Align::End)
                .offset(Points(space::XS))
                .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
                .popup_style(move |s| {
                    fit_menu_popup_style(
                        s,
                        add_height,
                        dimension::COMPOSER_POPUP_MAX,
                        dimension::COMPOSER_POPUP_MAX,
                    )
                    .min_h(move || {
                        px(add_height.get().unwrap_or_default()
                            + 2.0 * (dimension::COMPOSER_POPUP_INSET + dimension::BORDER))
                    })
                })
                .trigger(
                    style::disclosure_action("plus")
                        .label(move || {
                            locale.with(|i| i.borrow_mut().tr(MessageId::ShellAddTab, &[]))
                        })
                        .disabled_style(move |s| {
                            s.opacity(move || style::availability_opacity(!has_add_entries, 1.0))
                        })
                        .disabled(move || blocked.get() || !has_add_entries)
                        .style_when(
                            move || add_open.get(),
                            |s| {
                                s.bg(style::color(ColorRole::Inset))
                                    .text_color(style::color(ColorRole::Text))
                            },
                        ),
                )
                .child(each(
                    move || vec![add_opening.get()],
                    |opening| *opening,
                    move |_, _| {
                        let frame = add_frame.borrow();
                        let entries = frame.state.add_menu_entries();
                        let mut rows: Vec<AnyElement> = Vec::new();
                        if !entries.is_empty() {
                            let mut seen_sections = Vec::new();
                            for (kind, entry) in entries {
                                if entry.section.starts_group()
                                    && !seen_sections.contains(&entry.section)
                                    && !rows.is_empty()
                                {
                                    rows.push(menu_separator().into_element());
                                }
                                if !seen_sections.contains(&entry.section) {
                                    seen_sections.push(entry.section);
                                }
                                let text = locale.with(|i| i.borrow_mut().render(&entry.label));
                                let leading = match entry.icon {
                                    AddMenuIcon::Named(icon) => style::icon(icon)
                                        .w(px(dimension::MENU_ICON))
                                        .h(px(dimension::MENU_ICON))
                                        .text_color(style::color(ColorRole::Quiet))
                                        .into_element(),
                                    AddMenuIcon::Element(el) => *el,
                                };
                                let sink = add_sink.clone();
                                let id = entry.id;
                                let entry_disabled = entry.disabled;
                                rows.push(
                                    menu_item_with_leading(leading, text)
                                        .disabled_style(move |s| {
                                            s.opacity(style::availability_opacity(
                                                entry_disabled,
                                                1.0,
                                            ))
                                        })
                                        .disabled(entry_disabled || blocked.get_untracked())
                                        .on_select(move || {
                                            sink(HostCommand::InvokeAddMenu { kind, id, leaf });
                                        })
                                        .into_element(),
                                );
                            }
                        } else {
                            for (descriptor, resource) in frame.state.tiling_launch_items() {
                                let label_text = locale.with(|i| match descriptor.label {
                                    Some(id) => i.borrow_mut().tr(id, &[]),
                                    None => descriptor.kind.to_owned(),
                                });
                                let icon = descriptor.icon.unwrap_or("plus");
                                let sink = add_sink.clone();
                                rows.push(
                                    menu_item_with_leading(
                                        style::icon(icon)
                                            .w(px(dimension::MENU_ICON))
                                            .h(px(dimension::MENU_ICON))
                                            .text_color(style::color(ColorRole::Quiet)),
                                        label_text,
                                    )
                                    .disabled_style(|s| s.opacity(1.0))
                                    .disabled(blocked.get_untracked())
                                    .on_select(move || {
                                        sink(HostCommand::FocusLeaf(leaf));
                                        sink(HostCommand::OpenPanel {
                                            slot: SurfaceSlot::Tiling,
                                            resource: resource.clone(),
                                            placement: PlacementHint::ActivePane,
                                        });
                                    })
                                    .into_element(),
                                );
                            }
                        }
                        fit_menu_body(add_height).children(rows)
                    },
                ))
        };

        let is_maximized = self.state.maximized_leaf() == Some(leaf);
        let pane_count = self.state.panes().len();
        let selected_resource = self
            .state
            .pane(leaf)
            .and_then(|pane| pane.selected.clone())
            .or_else(|| card.tabs.first().map(|tab| tab.resource.clone()));
        let options_menu = {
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
            let can_toggle_max = pane_count > 1 || is_maximized;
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
                    .min_h(move || {
                        px(options_height.get().unwrap_or_default()
                            + 2.0 * (dimension::COMPOSER_POPUP_INSET + dimension::BORDER))
                    })
                })
                .trigger(
                    style::disclosure_action("ellipsis")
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

        let header = view()
            .flex_row()
            .items_center()
            .flex_none()
            .h(px(dimension::PANE_HEADER))
            .px(px(dimension::TAB_INSET_Y))
            .gap(px(dimension::TABS_GAP))
            .border_b(px(dimension::BORDER))
            .border_color(style::line_border())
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
                style::quiet_scroll_x()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(dimension::PANE_HEADER))
                    .child(view().flex_row().items_center().h_full().child(strip)),
            )
            .child(add_menu)
            .child(options_menu);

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
        }
        view()
            .absolute()
            .left(move || px(rect.get()[0]))
            .top(move || px(rect.get()[1]))
            .w(move || px(rect.get()[2]))
            .h(move || px(rect.get()[3]))
            .flex_col()
            .overflow_hidden()
            .child(body)
    }

    #[allow(clippy::too_many_arguments)]
    fn floating_drawer_layer(
        &self,
        stage: &DrawerStage,
        frame_ref: Rc<RefCell<Self>>,
        revision: ReadSignal<u64>,
        panel_width: Memo<f32>,
        closing: Memo<bool>,
        offset_x: Signal<f32>,
        offset_y: Signal<f32>,
        scrim_opacity: Signal<f32>,
        entering: Signal<bool>,
    ) -> View {
        let content = self.drawer_content(stage, frame_ref, revision);
        let sink = self.state.command_sink();
        let overlay_mode = stage.mode == DrawerLayoutMode::Overlay;
        let duration = move || {
            if entering.get() {
                if overlay_mode {
                    motion::OVERLAY_DRAWER_ENTER_MS
                } else {
                    motion::DRAWER_ENTER_MS
                }
            } else {
                motion::DRAWER_EXIT_MS
            }
        };
        match stage.mode {
            DrawerLayoutMode::Docked => view().hidden(),
            DrawerLayoutMode::Overlay => view()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .w(relative(1.0))
                .h(relative(1.0))
                .z_index(4)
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
                            || !reduce_motion(),
                            move |s| s.transition_opacity().duration(duration).ease_out(),
                        )
                        .on_press(move || sink(HostCommand::CloseDrawer)),
                )
                .child(
                    view()
                        .absolute()
                        .right(px(0.0))
                        .top(px(0.0))
                        .bottom(px(0.0))
                        .w(move || px(panel_width.get()))
                        .flex_col()
                        .translate_x(move || px(offset_x.get()))
                        .style_when(
                            || !reduce_motion(),
                            move |s| {
                                s.transition_transform()
                                    .duration(duration)
                                    .ease_bezier(0.22, 1.0, 0.36, 1.0)
                            },
                        )
                        .child(content),
                ),
            DrawerLayoutMode::BottomSheet => {
                let height = self.state.viewport()[3] * 0.5;
                view()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .w(relative(1.0))
                    .h(relative(1.0))
                    .z_index(4)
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
                                || !reduce_motion(),
                                move |s| s.transition_opacity().duration(duration).ease_out(),
                            )
                            .on_press(move || sink(HostCommand::CloseDrawer)),
                    )
                    .child(
                        view()
                            .absolute()
                            .left(px(0.0))
                            .bottom(px(0.0))
                            .w(relative(1.0))
                            .h(px(height))
                            .flex_col()
                            .translate_y(move || px(offset_y.get()))
                            .style_when(
                                || !reduce_motion(),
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
    ) -> View {
        let sink = self.state.command_sink();
        let locale = self.state.snapshot().locale;
        let guards = self.state.guards().clone();
        let changes = guards.snapshot();
        let blocked = computed(move || {
            changes.get();
            super::navigation_blocked(&guards)
        });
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
            .rounded(px(shape::SEGMENTED_TRACK))
            .bg(style::tile_surface())
            .test_id("drawer-tabs")
            .child(
                view()
                    .absolute()
                    .top(px(dimension::SEGMENTED_TRACK_INSET))
                    .bottom(px(dimension::SEGMENTED_TRACK_INSET))
                    .left(move || px(indicator_frame.get().map_or(0.0, |(left, _)| left)))
                    .w(move || px(indicator_frame.get().map_or(0.0, |(_, width)| width)))
                    .rounded(px(shape::SEGMENTED))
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
            tabs = tabs.child(
                style::sliding_segment(segment.icon)
                    .test_id(format!("drawer-tab-{id}").as_str())
                    .selected(move || active_index.get() == index)
                    .disabled_style(|s| s.opacity(1.0))
                    .disabled(move || blocked.get())
                    .accessibility_label(move || {
                        Some(locale.with(|i| i.borrow_mut().tr(title_id, &[])).into())
                    })
                    .on_layout(move |bounds: &Bounds<Points>| {
                        let rect = (bounds.origin.x.0, bounds.size.width.0);
                        let changed = segment_frames.with_untracked(|frames| {
                            frames.get(index).copied() != Some(Some(rect))
                        });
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
                            sink(HostCommand::ShowDrawer(id));
                        }
                    })
                    .child(
                        text(move || locale.with(|i| i.borrow_mut().tr(title_id, &[])))
                            .min_w(px(0.0))
                            .truncate(),
                    ),
            );
        }
        let header = view()
            .flex_row()
            .flex_none()
            .items_center()
            .h(px(dimension::PANE_HEADER))
            .px(px(dimension::INSPECTOR_HEADER_INSET_X))
            .gap(px(dimension::SEGMENTED_GROUP_GAP))
            .border_b(px(dimension::BORDER))
            .border_color(style::line_border())
            .child(tabs);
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
                s.border_l(px(dimension::BORDER))
                    .border_color(style::line_border())
            })
            .style_when(is_overlay && stage.mode == DrawerLayoutMode::Overlay, |s| {
                s.border_l(px(dimension::BORDER))
                    .border_color(style::surface_edge(SurfaceRole::Popover))
                    .rounded_l(px(shape::PANE))
                    .shadow(style::popover_shadows())
                    .style_when(dark, |s| s.shadow(style::popover_shadows_for(true)))
            })
            .style_when(
                is_overlay && stage.mode == DrawerLayoutMode::BottomSheet,
                |s| {
                    s.border_t(px(dimension::BORDER))
                        .border_color(style::surface_edge(SurfaceRole::Popover))
                        .rounded_t(px(shape::SHEET))
                        .shadow(style::popover_shadows())
                        .style_when(dark, |s| s.shadow(style::popover_shadows_for(true)))
                },
            )
            .child(header)
            .child(body)
    }
}

fn drawer_resize_grip(
    frame_ref: Rc<RefCell<WorkspaceFrame>>,
    revision: ReadSignal<u64>,
    width: Memo<f32>,
) -> impl IntoElement {
    let interaction = signal(ResizeHandleState::Idle);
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
    let highlighted = move || !blocked.get() && interaction.get() != ResizeHandleState::Idle;
    let dragging = move || drag_origin.get().is_some();

    style::resize_target()
        .disabled_style(|s| s.opacity(1.0))
        .group_named("drawer-resize")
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
                        .child(
                            view()
                                .pointer_events(PointerEvents::None)
                                .relative()
                                .w_full()
                                .h_full()
                                .justify_center()
                                .items_start()
                                .pl(px(2.0))
                                .child(
                                    view()
                                        .w(px(dimension::SPLITTER_REST_THICKNESS))
                                        .h(px(dimension::SPLITTER_REST_LENGTH))
                                        .rounded_full()
                                        .bg(style::line_border())
                                        .style_when(
                                            move || highlighted() || dragging(),
                                            |s| {
                                                s.w(px(dimension::SPLITTER_HANDLE_THICKNESS))
                                                    .h(px(dimension::SPLITTER_HANDLE_LENGTH))
                                                    .bg(style::color(ColorRole::Accent))
                                            },
                                        )
                                        .group_focus_visible_named("drawer-resize", |s| {
                                            s.bg(style::color(ColorRole::Focus))
                                                .outline(px(dimension::FOCUS_RING))
                                                .outline_offset(px(1.0))
                                                .outline_color(style::color(ColorRole::Focus))
                                        }),
                                ),
                        )
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get())
                        .on_state_change(move |state: &ResizeHandleState| interaction.set(*state))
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
