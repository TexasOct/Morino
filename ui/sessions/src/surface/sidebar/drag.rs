//! Pointer drag reorder and split-group drops for the current-workspace
//! sidebar sessions. The host frame owns all layout mutations; this module
//! only measures rows and turns a release into one typed `HostCommand`.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use nsh_core::{element::ElementRef, prelude::*};
use octarium_ui_kit::style::{
    self, ColorRole, ModernStyled, SurfaceRole, dimension, shape, space, typography,
};
use octarium_ui_surface::{
    frame::{LeafId, SplitEdge, StageId},
    plugin::{HostBridge, HostCommand, ResourceKey},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RowPlacement {
    pub stage_id: StageId,
    pub stage_index: usize,
    pub leaf: LeafId,
    pub grouped: bool,
}

#[derive(Clone, Debug)]
struct RowMeta {
    resource: ResourceKey,
    placement: RowPlacement,
}

#[derive(Clone, Debug)]
struct RowRegistration {
    element: ElementRef,
    meta: RowMeta,
}

#[derive(Clone, Debug)]
struct GroupRegistration {
    element: ElementRef,
    stage_index: usize,
    first_resource: Option<ResourceKey>,
}

#[derive(Clone, Debug)]
struct RowGeo {
    meta: RowMeta,
    rect: [f32; 4],
}

#[derive(Clone, Debug)]
struct GroupGeo {
    stage_id: StageId,
    stage_index: usize,
    first_resource: Option<ResourceKey>,
    rect: [f32; 4],
}

#[derive(Clone, Debug)]
struct DragGeometry {
    root_rect: [f32; 4],
    rows: Vec<RowGeo>,
    groups: Vec<GroupGeo>,
}

#[derive(Clone, Debug)]
struct Source {
    resource: ResourceKey,
    stage_id: StageId,
    leaf: LeafId,
    grouped: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct ActiveDrag {
    resource: ResourceKey,
    stage_id: StageId,
}

#[derive(Clone, Debug, PartialEq)]
struct GhostCard {
    id: u64,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    title: String,
}

#[derive(Clone, Debug, PartialEq)]
struct DropPreview {
    highlight_group: Option<StageId>,
    highlight_row: Option<ResourceKey>,
    /// Insertion line relative to the sidebar section root: `[x, y, width, height]`.
    line: Option<[f32; 4]>,
}

#[derive(Clone, Debug, PartialEq)]
enum DropAction {
    ReorderStages {
        stage: StageId,
        to_index: usize,
    },
    ReorderSplitLeaf {
        stage: StageId,
        source: LeafId,
        target: LeafId,
        after: bool,
    },
    SwapStageLeaves {
        stage: StageId,
        first: LeafId,
        second: LeafId,
    },
    CombineIntoSplit {
        source: ResourceKey,
        target: ResourceKey,
        edge: SplitEdge,
    },
    DetachLeafToStageNear {
        leaf: LeafId,
        target_stage: StageId,
        after: bool,
    },
}

impl DropAction {
    fn into_command(self) -> HostCommand {
        match self {
            Self::ReorderStages { stage, to_index } => {
                HostCommand::ReorderStages { stage, to_index }
            }
            Self::ReorderSplitLeaf {
                stage,
                source,
                target,
                after,
            } => HostCommand::ReorderSplitLeaf {
                stage,
                source,
                target,
                after,
            },
            Self::SwapStageLeaves {
                stage,
                first,
                second,
            } => HostCommand::SwapStageLeaves {
                stage,
                first,
                second,
            },
            Self::CombineIntoSplit {
                source,
                target,
                edge,
            } => HostCommand::CombineIntoSplit {
                source,
                target,
                edge,
            },
            Self::DetachLeafToStageNear {
                leaf,
                target_stage,
                after,
            } => HostCommand::DetachLeafToStageNear {
                leaf,
                target_stage,
                after,
            },
        }
    }
}

#[derive(Clone, Debug)]
struct DropDecision {
    action: DropAction,
    preview: DropPreview,
}

#[derive(Clone, Debug)]
struct Flight {
    nonce: u64,
    source: Source,
    title: String,
    start_pointer: [f32; 2],
    last_pointer: [f32; 2],
    grab_offset: [f32; 2],
    released: bool,
    geometry: Option<DragGeometry>,
}

struct Inner {
    root: ElementRef,
    host: HostBridge,
    blocked: Memo<bool>,
    active: Signal<Option<ActiveDrag>>,
    preview: Signal<Option<DropPreview>>,
    ghost: Signal<Option<GhostCard>>,
    rows: RefCell<HashMap<ResourceKey, RowRegistration>>,
    groups: RefCell<HashMap<StageId, GroupRegistration>>,
    flight: RefCell<Option<Flight>>,
    task: RefCell<Option<Spawned<()>>>,
    nonce: Cell<u64>,
}

#[derive(Clone)]
pub(super) struct SidebarDrag {
    inner: Rc<Inner>,
}

#[derive(Clone)]
pub(super) struct RowDragSpec {
    drag: SidebarDrag,
    meta: RowMeta,
    title: Memo<String>,
}

impl SidebarDrag {
    pub(super) fn new(root: ElementRef, host: HostBridge, blocked: Memo<bool>) -> Self {
        Self {
            inner: Rc::new(Inner {
                root,
                host,
                blocked,
                active: signal(None),
                preview: signal(None),
                ghost: signal(None),
                rows: RefCell::new(HashMap::new()),
                groups: RefCell::new(HashMap::new()),
                flight: RefCell::new(None),
                task: RefCell::new(None),
                nonce: Cell::new(0),
            }),
        }
    }

    pub(super) fn row_spec(
        &self,
        resource: ResourceKey,
        placement: RowPlacement,
        title: Memo<String>,
    ) -> RowDragSpec {
        RowDragSpec {
            drag: self.clone(),
            meta: RowMeta {
                resource,
                placement,
            },
            title,
        }
    }

    pub(super) fn register_group(
        &self,
        stage_id: StageId,
        stage_index: usize,
        element: ElementRef,
        items: Vec<(ResourceKey, LeafId)>,
    ) {
        let first_resource = items.first().map(|(resource, _)| resource.clone());
        self.inner.groups.borrow_mut().insert(
            stage_id,
            GroupRegistration {
                element,
                stage_index,
                first_resource,
            },
        );
        let groups = self.inner.groups.clone();
        cleanup(move || {
            if groups
                .borrow()
                .get(&stage_id)
                .is_some_and(|group| group.element == element)
            {
                groups.borrow_mut().remove(&stage_id);
            }
        });
    }

    pub(super) fn is_source(&self, resource: &ResourceKey) -> bool {
        self.inner
            .active
            .with(|active| active.as_ref().is_some_and(|a| &a.resource == resource))
    }

    pub(super) fn is_row_target(&self, resource: &ResourceKey) -> bool {
        self.inner.preview.with(|preview| {
            preview
                .as_ref()
                .and_then(|p| p.highlight_row.as_ref())
                .is_some_and(|hit| hit == resource)
        })
    }

    pub(super) fn is_group_target(&self, stage_id: StageId) -> bool {
        self.inner.preview.with(|preview| {
            preview
                .as_ref()
                .is_some_and(|p| p.highlight_group == Some(stage_id))
        })
    }

    pub(super) fn overlay(&self) -> AnyElement {
        let ghost = self.inner.ghost;
        let preview = self.inner.preview;
        let ghost_view = view()
            .test_id("sidebar-drag-ghost")
            .absolute()
            .left(move || px(ghost.get().map_or(0.0, |g| g.x)))
            .top(move || px(ghost.get().map_or(0.0, |g| g.y)))
            .w(move || px(ghost.get().map_or(0.0, |g| g.width)))
            .h(move || px(ghost.get().map_or(0.0, |g| g.height)))
            .z_index(20)
            .pointer_events(PointerEvents::None)
            .style_when(move || ghost.get().is_none(), |s| s.hidden())
            .flex_row()
            .items_center()
            .gap(px(space::XS))
            .px(px(dimension::SIDEBAR_ROW_INSET_X))
            .rounded(px(shape::WORKSPACE_ROW))
            .bg(style::surface_fill(SurfaceRole::Popover))
            .border(px(dimension::BORDER))
            .border_color(style::tint(ColorRole::Accent, 0.42))
            .shadow(style::drag_ghost_shadows())
            .style_when(
                move || dark(),
                |s| s.shadow(style::drag_ghost_shadows_for(true)),
            )
            .opacity(0.97)
            .child(
                style::icon("grip-vertical")
                    .size(px(dimension::COMPACT_ICON))
                    .flex_none()
                    .text_color(style::color(ColorRole::Accent)),
            )
            .child(
                text(move || ghost.get().map_or_default(|g| g.title))
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .modern_type(typography::WORKSPACE)
                    .text_color(style::color(ColorRole::Text)),
            );
        let line = view()
            .test_id("sidebar-drop-line")
            .absolute()
            .left(move || {
                px(preview
                    .get()
                    .and_then(|p| p.line)
                    .map_or(0.0, |line| line[0]))
            })
            .top(move || {
                px(preview
                    .get()
                    .and_then(|p| p.line)
                    .map_or(0.0, |line| line[1]))
            })
            .w(move || {
                px(preview
                    .get()
                    .and_then(|p| p.line)
                    .map_or(0.0, |line| line[2]))
            })
            .h(move || {
                px(preview
                    .get()
                    .and_then(|p| p.line)
                    .map_or(0.0, |line| line[3]))
            })
            .z_index(19)
            .pointer_events(PointerEvents::None)
            .style_when(
                move || preview.get().and_then(|p| p.line).is_none(),
                |s| s.hidden(),
            )
            .rounded_full()
            .bg(style::color(ColorRole::Accent))
            .accessibility_elements_hidden(true);
        view()
            .absolute()
            .inset(px(0.0))
            .z_index(18)
            .pointer_events(PointerEvents::None)
            .child(line)
            .child(ghost_view)
            .into_element()
    }

    fn begin(&self, spec: &RowDragSpec, pointer: Point<Points>) {
        self.cancel();
        let nonce = self.inner.nonce.get().wrapping_add(1);
        self.inner.nonce.set(nonce);
        let title = spec.title.get_untracked();
        let source = Source {
            resource: spec.meta.resource.clone(),
            stage_id: spec.meta.placement.stage_id,
            leaf: spec.meta.placement.leaf,
            grouped: spec.meta.placement.grouped,
        };
        let at = [pointer.x.0, pointer.y.0];
        self.inner.active.set(Some(ActiveDrag {
            resource: source.resource.clone(),
            stage_id: source.stage_id,
        }));
        *self.inner.flight.borrow_mut() = Some(Flight {
            nonce,
            source,
            title,
            start_pointer: at,
            last_pointer: at,
            grab_offset: [0.0, 0.0],
            released: false,
            geometry: None,
        });
        let root_measure = self.inner.root.measure();
        let rows = self
            .inner
            .rows
            .borrow()
            .values()
            .map(|row| (row.meta.clone(), row.element))
            .collect::<Vec<_>>();
        let groups = self
            .inner
            .groups
            .borrow()
            .iter()
            .map(|(stage_id, group)| {
                (
                    *stage_id,
                    group.stage_index,
                    group.first_resource.clone(),
                    group.element,
                )
            })
            .collect::<Vec<_>>();
        let drag = self.clone();
        *self.inner.task.borrow_mut() = Some(spawn(async move {
            let Some(root) = root_measure.await else {
                drag.abort(nonce);
                return;
            };
            let mut row_geos = Vec::with_capacity(rows.len());
            for (meta, element) in rows {
                let Some(measured) = element.measure().await else {
                    drag.abort(nonce);
                    return;
                };
                row_geos.push(RowGeo {
                    meta,
                    rect: rect_of(measured),
                });
            }
            let mut group_geos = Vec::with_capacity(groups.len());
            for (stage_id, stage_index, first_resource, element) in groups {
                let Some(measured) = element.measure().await else {
                    drag.abort(nonce);
                    return;
                };
                group_geos.push(GroupGeo {
                    stage_id,
                    stage_index,
                    first_resource,
                    rect: rect_of(measured),
                });
            }
            drag.measured(
                nonce,
                DragGeometry {
                    root_rect: rect_of(root),
                    rows: row_geos,
                    groups: group_geos,
                },
            );
        }));
    }

    fn move_to(&self, pointer: Point<Points>) {
        let mut slot = self.inner.flight.borrow_mut();
        let Some(flight) = slot.as_mut() else {
            return;
        };
        flight.last_pointer = [pointer.x.0, pointer.y.0];
        if flight.geometry.is_some() {
            drop(slot);
            self.publish();
        }
    }

    fn release(&self, pointer: Point<Points>) {
        let ready = {
            let mut slot = self.inner.flight.borrow_mut();
            let Some(flight) = slot.as_mut() else {
                return;
            };
            flight.last_pointer = [pointer.x.0, pointer.y.0];
            flight.released = true;
            if flight.geometry.is_some() {
                slot.take()
            } else {
                None
            }
        };
        if let Some(flight) = ready {
            self.finish(flight);
        }
    }

    fn cancel(&self) {
        self.inner.flight.borrow_mut().take();
        if let Some(task) = self.inner.task.borrow_mut().take() {
            task.cancel();
        }
        self.clear_visuals();
    }

    fn abort(&self, nonce: u64) {
        let matches = self
            .inner
            .flight
            .borrow()
            .as_ref()
            .is_some_and(|flight| flight.nonce == nonce);
        if matches {
            self.cancel();
        }
    }

    fn clear_visuals(&self) {
        self.inner.active.set(None);
        self.inner.preview.set(None);
        self.inner.ghost.set(None);
    }

    fn measured(&self, nonce: u64, geometry: DragGeometry) {
        let ready = {
            let mut slot = self.inner.flight.borrow_mut();
            let Some(flight) = slot.as_mut().filter(|flight| flight.nonce == nonce) else {
                return;
            };
            let Some(source_rect) = geometry
                .rows
                .iter()
                .find(|row| row.meta.resource == flight.source.resource)
                .map(|row| row.rect)
            else {
                drop(slot);
                self.cancel();
                return;
            };
            flight.grab_offset = [
                flight.start_pointer[0] - source_rect[0],
                flight.start_pointer[1] - source_rect[1],
            ];
            flight.geometry = Some(geometry);
            if flight.released { slot.take() } else { None }
        };
        if let Some(flight) = ready {
            self.finish(flight);
        } else {
            self.publish();
        }
    }

    fn publish(&self) {
        let slot = self.inner.flight.borrow();
        let Some(flight) = slot.as_ref() else {
            return;
        };
        let Some(geometry) = flight.geometry.as_ref() else {
            return;
        };
        let decision = resolve_drop(&flight.source, flight.last_pointer, geometry);
        self.inner
            .preview
            .set(decision.as_ref().map(|decision| decision.preview.clone()));
        if let Some(source_rect) = geometry
            .rows
            .iter()
            .find(|row| row.meta.resource == flight.source.resource)
            .map(|row| row.rect)
        {
            let root = geometry.root_rect;
            self.inner.ghost.set(Some(GhostCard {
                id: flight.nonce,
                x: flight.last_pointer[0] - root[0] - flight.grab_offset[0],
                y: flight.last_pointer[1] - root[1] - flight.grab_offset[1],
                width: source_rect[2],
                height: source_rect[3],
                title: flight.title.clone(),
            }));
        }
    }

    fn finish(&self, flight: Flight) {
        self.inner.flight.borrow_mut().take();
        if let Some(task) = self.inner.task.borrow_mut().take() {
            task.cancel();
        }
        self.clear_visuals();
        if self.inner.blocked.get_untracked() {
            return;
        }
        let Some(geometry) = flight.geometry.as_ref() else {
            return;
        };
        if let Some(decision) = resolve_drop(&flight.source, flight.last_pointer, geometry) {
            self.inner.host.dispatch(decision.action.into_command());
        }
    }
}

impl RowDragSpec {
    pub(super) fn register(&self, element: ElementRef) {
        let key = self.meta.resource.clone();
        self.drag.inner.rows.borrow_mut().insert(
            key.clone(),
            RowRegistration {
                element,
                meta: self.meta.clone(),
            },
        );
        let rows = self.drag.inner.rows.clone();
        cleanup(move || {
            if rows
                .borrow()
                .get(&key)
                .is_some_and(|row| row.element == element)
            {
                rows.borrow_mut().remove(&key);
            }
        });
    }

    pub(super) fn is_source(&self) -> bool {
        self.drag.is_source(&self.meta.resource)
    }

    pub(super) fn is_target(&self) -> bool {
        self.drag.is_row_target(&self.meta.resource)
    }

    pub(super) fn attach<E: Interactive>(&self, element: E) -> E {
        let claim = self.drag.clone();
        let grant = self.clone();
        let track = self.drag.clone();
        let cancel = self.drag.clone();
        let release = self.drag.clone();
        element
            .claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
                let delta = request.event.gesture.delta;
                if !claim.inner.blocked.get_untracked() && delta.x.0.hypot(delta.y.0) >= 5.0 {
                    request.claim();
                }
            }))
            .keep_touches(true)
            .on_responder_grant(move |event: &ResponderEvent| grant.drag.begin(&grant, event.page))
            .on_responder_move(move |event: &ResponderEvent| track.move_to(event.page))
            .on_responder_terminate(move |_: &ResponderEvent| cancel.cancel())
            .on_responder_release(move |event: &ResponderEvent| release.release(event.page))
    }
}

fn rect_of(measured: Measurement) -> [f32; 4] {
    [
        measured.page.x.0,
        measured.page.y.0,
        measured.frame.size.width.0,
        measured.frame.size.height.0,
    ]
}

fn contains(rect: [f32; 4], pointer: [f32; 2]) -> bool {
    pointer[0] >= rect[0]
        && pointer[0] <= rect[0] + rect[2]
        && pointer[1] >= rect[1]
        && pointer[1] <= rect[1] + rect[3]
}

fn line_at(root: [f32; 4], rect: [f32; 4], top: bool) -> [f32; 4] {
    let y = if top {
        rect[1] - 1.0
    } else {
        rect[1] + rect[3] - 1.0
    };
    [
        rect[0] + space::XS - root[0],
        y - root[1],
        (rect[2] - 2.0 * space::XS).max(0.0),
        2.0,
    ]
}

fn top_level_line(root: [f32; 4], y: f32) -> [f32; 4] {
    [
        space::SM,
        y - root[1],
        (root[2] - 2.0 * space::SM).max(0.0),
        2.0,
    ]
}

fn resolve_drop(
    source: &Source,
    pointer: [f32; 2],
    geometry: &DragGeometry,
) -> Option<DropDecision> {
    let root = geometry.root_rect;
    if pointer[0] < root[0] - 8.0
        || pointer[0] > root[0] + root[2] + 8.0
        || pointer[1] < root[1] - 8.0
        || pointer[1] > root[1] + root[3] + 8.0
    {
        return None;
    }

    if let Some(row) = geometry.rows.iter().find(|row| contains(row.rect, pointer)) {
        let target = &row.meta;
        if target.resource == source.resource {
            return None;
        }
        let rel = ((pointer[1] - row.rect[1]) / row.rect[3].max(1.0)).clamp(0.0, 1.0);
        let before = rel < 0.25;
        let after = rel > 0.75;
        let preview_line = |top: bool| Some(line_at(root, row.rect, top));
        if target.placement.stage_id == source.stage_id {
            if !target.placement.grouped {
                return None;
            }
            if before || after {
                return Some(DropDecision {
                    action: DropAction::ReorderSplitLeaf {
                        stage: target.placement.stage_id,
                        source: source.leaf,
                        target: target.placement.leaf,
                        after,
                    },
                    preview: DropPreview {
                        highlight_group: None,
                        highlight_row: None,
                        line: preview_line(before),
                    },
                });
            }
            return Some(DropDecision {
                action: DropAction::SwapStageLeaves {
                    stage: target.placement.stage_id,
                    first: source.leaf,
                    second: target.placement.leaf,
                },
                preview: DropPreview {
                    highlight_group: Some(target.placement.stage_id),
                    highlight_row: Some(target.resource.clone()),
                    line: None,
                },
            });
        }
        if before || after {
            if target.placement.grouped {
                return Some(DropDecision {
                    action: DropAction::CombineIntoSplit {
                        source: source.resource.clone(),
                        target: target.resource.clone(),
                        edge: if before {
                            SplitEdge::Left
                        } else {
                            SplitEdge::Right
                        },
                    },
                    preview: DropPreview {
                        highlight_group: Some(target.placement.stage_id),
                        highlight_row: None,
                        line: preview_line(before),
                    },
                });
            }
            if source.grouped {
                return Some(DropDecision {
                    action: DropAction::DetachLeafToStageNear {
                        leaf: source.leaf,
                        target_stage: target.placement.stage_id,
                        after,
                    },
                    preview: DropPreview {
                        highlight_group: None,
                        highlight_row: None,
                        line: preview_line(before),
                    },
                });
            }
            if target.placement.stage_id == source.stage_id {
                return None;
            }
            return Some(DropDecision {
                action: DropAction::ReorderStages {
                    stage: source.stage_id,
                    to_index: target.placement.stage_index + usize::from(after),
                },
                preview: DropPreview {
                    highlight_group: None,
                    highlight_row: None,
                    line: preview_line(before),
                },
            });
        }
        return Some(DropDecision {
            action: DropAction::CombineIntoSplit {
                source: source.resource.clone(),
                target: target.resource.clone(),
                edge: SplitEdge::Right,
            },
            preview: DropPreview {
                highlight_group: target
                    .placement
                    .grouped
                    .then_some(target.placement.stage_id),
                highlight_row: (!target.placement.grouped).then(|| target.resource.clone()),
                line: None,
            },
        });
    }

    if let Some(group) = geometry
        .groups
        .iter()
        .find(|group| contains(group.rect, pointer))
    {
        if group.stage_id == source.stage_id {
            return None;
        }
        let edge = 6.0;
        if !source.grouped && pointer[1] - group.rect[1] < edge {
            return Some(DropDecision {
                action: DropAction::ReorderStages {
                    stage: source.stage_id,
                    to_index: group.stage_index,
                },
                preview: DropPreview {
                    highlight_group: None,
                    highlight_row: None,
                    line: Some(top_level_line(root, group.rect[1] - 1.0)),
                },
            });
        }
        if !source.grouped && group.rect[1] + group.rect[3] - pointer[1] < edge {
            return Some(DropDecision {
                action: DropAction::ReorderStages {
                    stage: source.stage_id,
                    to_index: group.stage_index + 1,
                },
                preview: DropPreview {
                    highlight_group: None,
                    highlight_row: None,
                    line: Some(top_level_line(root, group.rect[1] + group.rect[3] + 1.0)),
                },
            });
        }
        let target = group.first_resource.clone()?;
        return Some(DropDecision {
            action: DropAction::CombineIntoSplit {
                source: source.resource.clone(),
                target,
                edge: SplitEdge::Right,
            },
            preview: DropPreview {
                highlight_group: Some(group.stage_id),
                highlight_row: None,
                line: None,
            },
        });
    }

    // Empty gaps between top-level stage cards/single rows: reorder a
    // standalone stage, or detach a split member into a standalone stage.
    let mut stages = geometry
        .groups
        .iter()
        .map(|group| (group.stage_id, group.stage_index, group.rect))
        .chain(
            geometry
                .rows
                .iter()
                .filter(|row| !row.meta.placement.grouped)
                .map(|row| {
                    (
                        row.meta.placement.stage_id,
                        row.meta.placement.stage_index,
                        row.rect,
                    )
                }),
        )
        .collect::<Vec<_>>();
    stages.sort_by(|a, b| a.2[1].total_cmp(&b.2[1]));
    stages.dedup_by(|a, b| a.0 == b.0);
    let (neighbor, after, line_y) = if pointer[1] < stages.first()?.2[1] {
        (stages.first()?, false, stages.first()?.2[1] - 2.0)
    } else if pointer[1] > stages.last()?.2[1] + stages.last()?.2[3] {
        let last = stages.last()?;
        (last, true, last.2[1] + last.2[3] + 2.0)
    } else {
        let (current, next) = stages
            .windows(2)
            .find(|pair| pointer[1] <= pair[1].2[1])
            .map(|pair| (&pair[0], &pair[1]))?;
        if pointer[1] - (current.2[1] + current.2[3]) < next.2[1] - pointer[1] {
            (
                current,
                true,
                (current.2[1] + current.2[3] + next.2[1]) * 0.5,
            )
        } else {
            (next, false, (current.2[1] + current.2[3] + next.2[1]) * 0.5)
        }
    };
    if !source.grouped && neighbor.0 == source.stage_id {
        return None;
    }
    let action = if source.grouped {
        DropAction::DetachLeafToStageNear {
            leaf: source.leaf,
            target_stage: neighbor.0,
            after,
        }
    } else {
        DropAction::ReorderStages {
            stage: source.stage_id,
            to_index: neighbor.1 + usize::from(after),
        }
    };
    Some(DropDecision {
        action,
        preview: DropPreview {
            highlight_group: None,
            highlight_row: None,
            line: Some(top_level_line(root, line_y)),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resource(key: &str) -> ResourceKey {
        ResourceKey::new("mock.panel", key)
    }

    fn row(
        key: &str,
        stage_id: StageId,
        stage_index: usize,
        leaf: LeafId,
        grouped: bool,
        y: f32,
    ) -> RowGeo {
        RowGeo {
            meta: RowMeta {
                resource: resource(key),
                placement: RowPlacement {
                    stage_id,
                    stage_index,
                    leaf,
                    grouped,
                },
            },
            rect: [0.0, y, 240.0, 40.0],
        }
    }

    fn geometry(rows: Vec<RowGeo>, groups: Vec<GroupGeo>) -> DragGeometry {
        DragGeometry {
            root_rect: [0.0, 0.0, 240.0, 400.0],
            rows,
            groups,
        }
    }

    fn source(key: &str, stage_id: StageId, leaf: LeafId, grouped: bool) -> Source {
        Source {
            resource: resource(key),
            stage_id,
            leaf,
            grouped,
        }
    }

    #[test]
    fn rows_reorder_within_a_group_and_swap_in_the_middle() {
        let geom = geometry(
            vec![
                row("a", 1, 0, 10, true, 10.0),
                row("b", 1, 0, 11, true, 56.0),
            ],
            vec![GroupGeo {
                stage_id: 1,
                stage_index: 0,
                first_resource: Some(resource("a")),
                rect: [0.0, 6.0, 240.0, 94.0],
            }],
        );
        let src = source("a", 1, 10, true);
        let before = resolve_drop(&src, [80.0, 60.0], &geom).unwrap();
        assert_eq!(
            before.action,
            DropAction::ReorderSplitLeaf {
                stage: 1,
                source: 10,
                target: 11,
                after: false,
            }
        );
        assert!(before.preview.line.is_some());
        let swap = resolve_drop(&src, [80.0, 76.0], &geom).unwrap();
        assert_eq!(
            swap.action,
            DropAction::SwapStageLeaves {
                stage: 1,
                first: 10,
                second: 11,
            }
        );
        assert_eq!(swap.preview.highlight_row, Some(resource("b")));
    }

    #[test]
    fn dropping_on_another_group_or_pane_combines_into_split() {
        let geom = geometry(
            vec![
                row("a", 1, 0, 10, true, 10.0),
                row("b", 1, 0, 11, true, 56.0),
                row("c", 2, 1, 20, true, 120.0),
                row("d", 2, 1, 21, true, 166.0),
            ],
            vec![
                GroupGeo {
                    stage_id: 1,
                    stage_index: 0,
                    first_resource: Some(resource("a")),
                    rect: [0.0, 6.0, 240.0, 94.0],
                },
                GroupGeo {
                    stage_id: 2,
                    stage_index: 1,
                    first_resource: Some(resource("c")),
                    rect: [0.0, 116.0, 240.0, 94.0],
                },
            ],
        );
        let src = source("a", 1, 10, true);
        let merge_row = resolve_drop(&src, [80.0, 146.0], &geom).unwrap();
        assert_eq!(
            merge_row.action,
            DropAction::CombineIntoSplit {
                source: resource("a"),
                target: resource("c"),
                edge: SplitEdge::Right,
            }
        );
        assert_eq!(merge_row.preview.highlight_group, Some(2));
        let group_gap = resolve_drop(&src, [80.0, 118.0], &geom).unwrap();
        assert_eq!(
            group_gap.action,
            DropAction::CombineIntoSplit {
                source: resource("a"),
                target: resource("c"),
                edge: SplitEdge::Right,
            }
        );
    }

    #[test]
    fn row_edges_insert_into_target_group_or_reorder_stages() {
        let geom = geometry(
            vec![
                row("a", 1, 0, 10, true, 10.0),
                row("b", 1, 0, 11, true, 56.0),
                row("c", 2, 1, 20, true, 120.0),
                row("d", 2, 1, 21, true, 166.0),
                row("solo", 3, 2, 30, false, 240.0),
                row("solo2", 4, 3, 40, false, 290.0),
            ],
            vec![
                GroupGeo {
                    stage_id: 1,
                    stage_index: 0,
                    first_resource: Some(resource("a")),
                    rect: [0.0, 6.0, 240.0, 94.0],
                },
                GroupGeo {
                    stage_id: 2,
                    stage_index: 1,
                    first_resource: Some(resource("c")),
                    rect: [0.0, 116.0, 240.0, 94.0],
                },
            ],
        );
        let src = source("a", 1, 10, true);
        let before = resolve_drop(&src, [80.0, 124.0], &geom).unwrap();
        assert_eq!(
            before.action,
            DropAction::CombineIntoSplit {
                source: resource("a"),
                target: resource("c"),
                edge: SplitEdge::Left,
            }
        );
        let solo = source("solo", 3, 30, false);
        let after = resolve_drop(&solo, [80.0, 327.0], &geom).unwrap();
        assert_eq!(
            after.action,
            DropAction::ReorderStages {
                stage: 3,
                to_index: 4,
            }
        );
        let detach = resolve_drop(&src, [80.0, 276.0], &geom).unwrap();
        assert_eq!(
            detach.action,
            DropAction::DetachLeafToStageNear {
                leaf: 10,
                target_stage: 3,
                after: true,
            }
        );
    }
}
