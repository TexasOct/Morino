//! Drag-to-reorder for sidebar project and workspace rows.
//! A release is a local presentation order edit, never a registry mutation.
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use nsh_core::prelude::*;
use octarium_api::{BackendId, ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use octarium_domain::workspace::ProjectId;
use octarium_ui_core::store::{
    Patch, ProjectKey, ProjectListOrderIntent, ProjectOrderIntent, Revision, Selector,
};
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_surface::plugin::{FailureDisposition, LinkPhase, RequestKind};
use octarium_ui_workspace::{
    controller::{
        ProjectScope,
        order::{GlobalProjectListView, Grouping, MoveGlobalProject, MoveWithinProject, OrderView},
    },
    hosts::HostConnectionPhase,
};

use super::model::{NavigatorMode, NavigatorTarget, Row};
use crate::nsh::shell::ShellState;

type RowElementKey = (ServiceId, u64, NavigatorTarget, usize);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum DragItemKey {
    Project(ProjectKey),
    Workspace(WorkspaceKey),
}

#[derive(Clone, Debug, PartialEq)]
enum Group {
    Projects,
    Workspaces {
        service: ServiceId,
        project: ProjectId,
    },
}

impl Group {
    fn key(&self, row: &Row) -> Option<DragItemKey> {
        if row.diagnostic.is_some() {
            return None;
        }
        match self {
            Self::Projects => {
                let service = row.service.as_ref()?;
                row_project(row).map(|id| {
                    DragItemKey::Project(ProjectKey {
                        backend: service.backend.clone(),
                        project: id.clone(),
                    })
                })
            }
            Self::Workspaces { service, project } => {
                if row.service.as_ref() != Some(service) {
                    return None;
                }
                match &row.target {
                    NavigatorTarget::Workspace(id, ws_key) if id == project => {
                        Some(DragItemKey::Workspace(ws_key.clone()))
                    }
                    _ => None,
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct DragScope {
    request: u64,
    group: Group,
}

impl DragScope {
    fn key(&self, row: &Row) -> Option<DragItemKey> {
        (row.request == self.request)
            .then(|| self.group.key(row))
            .flatten()
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Displacement {
    scope: DragScope,
    moved: DragItemKey,
    from_index: usize,
    target_index: usize,
    moved_stride: f32,
    indices: Rc<HashMap<DragItemKey, usize>>,
}

#[derive(Clone, PartialEq)]
struct Settle {
    scope: DragScope,
    moved: DragItemKey,
    offset_y: f32,
    animating: bool,
    settle_siblings: bool,
}

struct Geometry {
    tops: Vec<f32>,
    bottoms: Vec<f32>,
    strides: Vec<f32>,
    midpoints: Vec<f32>,
    indices: Rc<HashMap<DragItemKey, usize>>,
    horizontal: Option<(f32, f32)>,
}

#[derive(PartialEq)]
enum Order {
    Projects {
        visible: Vec<ProjectKey>,
        registries: BTreeMap<BackendId, RegistryVersion>,
        revision: Revision,
    },
    Workspaces(WorkspaceOrder),
}

struct DragFlight {
    nonce: u64,
    scope: DragScope,
    order: Order,
    moved_key: DragItemKey,
    visible: Vec<DragItemKey>,
    from_index: usize,
    start_page_y: f32,
    last: Point<Points>,
    compact: bool,
    released: bool,
    geometry: Option<Geometry>,
    row: Row,
}

struct Drag {
    sequence: Cell<u64>,
    settle_sequence: Cell<u64>,
    flight: RefCell<Option<DragFlight>>,
    task: RefCell<Option<Spawned<()>>>,
    settle_task: RefCell<Option<Spawned<()>>>,
    settle_clear_task: RefCell<Option<Spawned<()>>>,
    displacement: Signal<Option<Displacement>>,
    drag_delta: Signal<f32>,
    settle: Signal<Option<Settle>>,
}

impl Default for Drag {
    fn default() -> Self {
        Self {
            sequence: Cell::new(0),
            settle_sequence: Cell::new(0),
            flight: RefCell::new(None),
            task: RefCell::new(None),
            settle_task: RefCell::new(None),
            settle_clear_task: RefCell::new(None),
            displacement: signal(None),
            drag_delta: signal(0.0),
            settle: signal(None),
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Targets {
    row_elements: Rc<RefCell<HashMap<RowElementKey, ElementRef>>>,
    drag: Rc<Drag>,
}

#[derive(PartialEq)]
struct WorkspaceOrder {
    project: ProjectKey,
    moved: WorkspaceKey,
    service: ServiceId,
    request: u64,
    registry: Option<RegistryVersion>,
    revision: Revision,
    visible: Vec<WorkspaceKey>,
}

impl WorkspaceOrder {
    fn begin(state: &ShellState, row: &Row, mode: NavigatorMode, rows: &[Row]) -> Option<Self> {
        if mode != NavigatorMode::Projects || state.blocked() || row.diagnostic.is_some() {
            return None;
        }
        let NavigatorTarget::Workspace(project, moved) = &row.target else {
            return None;
        };
        let service = row.service.clone()?;
        let registry = state
            .link
            .model
            .with_untracked(|m| m.registry_version_for_row(row.request, &service))?;
        let project = ProjectKey {
            backend: service.backend.clone(),
            project: project.clone(),
        };
        let visible = rows
            .iter()
            .filter_map(|r| match &r.target {
                NavigatorTarget::Workspace(p, k)
                    if p == &project.project
                        && r.service.as_ref() == Some(&service)
                        && r.request == row.request
                        && r.diagnostic.is_none() =>
                {
                    Some(k.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        if visible.len() < 2 || !visible.contains(moved) {
            return None;
        }
        let saved = state
            .presentation()?
            .read(&Selector::order(project.clone()));
        let mut projected = visible.clone();
        let rank: HashMap<_, _> = saved
            .value
            .workspaces
            .iter()
            .enumerate()
            .map(|(i, id)| (id, i))
            .collect();
        projected.sort_by_key(|key| rank.get(&key.workspace).copied().unwrap_or(usize::MAX));
        if projected != visible {
            return None;
        }
        let revision = saved.revision;
        Some(Self {
            project,
            moved: moved.clone(),
            service,
            request: row.request,
            registry,
            revision,
            visible,
        })
    }

    fn apply(
        &self,
        state: &ShellState,
        row: &Row,
        mode: NavigatorMode,
        rows: &[Row],
        hit: &WorkspaceKey,
        after: bool,
    ) -> Result<bool, String> {
        let Some(current) = Self::begin(state, row, mode, rows) else {
            return Ok(false);
        };
        if self != &current || hit == &self.moved {
            return Ok(false);
        }
        let Some(i) = self.visible.iter().position(|k| k == hit) else {
            return Ok(false);
        };
        let before = self.visible.get(i + usize::from(after)).cloned();
        let store = state.presentation().ok_or("Order store unavailable")?;
        let scope = ProjectScope {
            backend: self.project.backend.clone(),
            project: self.project.project.clone(),
        };
        let members = state.link.model.with_untracked(|m| {
            let mut seen = HashSet::new();
            m.all_connected_workspaces()
                .filter(|r| r.key.backend == scope.backend && seen.insert(r.key.clone()))
                .map(|r| (r.key.workspace.clone(), r.project_id.clone()))
                .collect::<Vec<_>>()
        });
        let view = OrderView {
            grouping: Grouping::ByProject,
            project: &scope,
            registry_backend: &self.service.backend,
            visible: &members,
            revision: current.revision.0,
        };
        let plan = MoveWithinProject {
            project: scope.clone(),
            moved: self.moved.clone(),
            before,
            expected_order_revision: self.revision.0,
        };
        plan.validate(&view)
            .map_err(|e| format!("Workspace order: {e:?}"))?;
        store
            .submit(Patch::Order {
                project: self.project.clone(),
                expected: self.revision,
                intent: ProjectOrderIntent::Move {
                    moved: plan.moved,
                    before: plan.before,
                    visible: self.visible.clone(),
                },
            })
            .map_err(|e| e.to_string())?;
        Ok(true)
    }
}

fn visible_global_projects(
    state: &ShellState,
    request: u64,
    rows: &[Row],
) -> Option<(Vec<ProjectKey>, BTreeMap<BackendId, RegistryVersion>)> {
    let mut visible = Vec::new();
    let mut seen = HashSet::new();
    let mut services = BTreeMap::new();
    for r in rows {
        let NavigatorTarget::Project(project) = &r.target else {
            continue;
        };
        if r.request != request || r.diagnostic.is_some() {
            continue;
        }
        let service = r.service.as_ref()?;
        let key = ProjectKey {
            backend: service.backend.clone(),
            project: project.clone(),
        };
        if seen.insert(key.clone()) {
            visible.push(key);
            services
                .entry(service.backend.clone())
                .or_insert_with(|| service.clone());
        }
    }
    let registries = state.link.model.with_untracked(|m| {
        let mut versions = BTreeMap::new();
        for (backend, service) in services {
            if let Some(version) = m.registry_version_for_row(request, &service)? {
                versions.insert(backend, version);
            }
        }
        Some(versions)
    })?;
    Some((visible, registries))
}

fn row_project(row: &Row) -> Option<&ProjectId> {
    if row.diagnostic.is_some() {
        return None;
    }
    match &row.target {
        NavigatorTarget::Project(project) | NavigatorTarget::Workspace(project, _) => Some(project),
    }
}

fn compute_target_index(from_index: usize, pointer_y: f32, midpoints: &[f32]) -> usize {
    if let Some(j) = (from_index + 1..midpoints.len())
        .rev()
        .find(|&j| pointer_y >= midpoints[j])
    {
        j
    } else if let Some(j) = (0..from_index).find(|&j| pointer_y <= midpoints[j]) {
        j
    } else {
        from_index
    }
}

fn displacement(from_index: usize, target_index: usize, moved_stride: f32, index: usize) -> f32 {
    if from_index < target_index && from_index < index && index <= target_index {
        -moved_stride
    } else if target_index < from_index && target_index <= index && index < from_index {
        moved_stride
    } else {
        0.0
    }
}

fn clamp_drag_delta(raw_dy: f32, from_index: usize, tops: &[f32], bottoms: &[f32]) -> f32 {
    let min_dy = tops[0] - tops[from_index] - 8.0;
    let max_dy = bottoms[bottoms.len() - 1] - bottoms[from_index] + 8.0;
    raw_dy.clamp(min_dy, max_dy)
}

fn new_slot_top(from_index: usize, target_index: usize, tops: &[f32], strides: &[f32]) -> f32 {
    if target_index > from_index {
        (tops[target_index] + strides[target_index]) - strides[from_index]
    } else {
        tops[target_index]
    }
}

fn compute_geometry(
    visible: &[DragItemKey],
    tops: Vec<f32>,
    bottoms: Vec<f32>,
    horizontal: Option<(f32, f32)>,
) -> Option<Geometry> {
    let n = visible.len();
    if tops.len() != n
        || bottoms.len() != n
        || n < 2
        || tops
            .iter()
            .zip(&bottoms)
            .any(|(top, bottom)| !top.is_finite() || !bottom.is_finite() || bottom <= top)
        || tops.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return None;
    }
    let mut strides = Vec::with_capacity(n);
    let mut midpoints = Vec::with_capacity(n);
    for i in 0..n {
        let stride = if i + 1 < n {
            tops[i + 1] - tops[i]
        } else {
            bottoms[i] - tops[i]
        };
        strides.push(stride);
        midpoints.push(tops[i] + stride * 0.5);
    }
    let indices = Rc::new(
        visible
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, key)| (key, i))
            .collect(),
    );
    Some(Geometry {
        tops,
        bottoms,
        strides,
        midpoints,
        indices,
        horizontal,
    })
}

impl DragFlight {
    fn begin(
        nonce: u64,
        state: &ShellState,
        row: &Row,
        mode: NavigatorMode,
        rows: &[Row],
        at: Point<Points>,
    ) -> Option<Self> {
        if mode != NavigatorMode::Projects || state.blocked() || row.diagnostic.is_some() {
            return None;
        }
        let service = row.service.clone()?;
        let (group, order, visible, moved_key) = match &row.target {
            NavigatorTarget::Project(project_id) => {
                let (group, order, visible) = Self::project_order(state, row, rows)?;
                let moved_key = DragItemKey::Project(ProjectKey {
                    backend: service.backend.clone(),
                    project: project_id.clone(),
                });
                (group, order, visible, moved_key)
            }
            NavigatorTarget::Workspace(project, ws_key) => {
                let order = WorkspaceOrder::begin(state, row, mode, rows)?;
                let visible = order
                    .visible
                    .iter()
                    .map(|key| DragItemKey::Workspace(key.clone()))
                    .collect::<Vec<_>>();
                (
                    Group::Workspaces {
                        service,
                        project: project.clone(),
                    },
                    Order::Workspaces(order),
                    visible,
                    DragItemKey::Workspace(ws_key.clone()),
                )
            }
        };
        let from_index = visible.iter().position(|key| key == &moved_key)?;
        Some(Self {
            nonce,
            scope: DragScope {
                request: row.request,
                group,
            },
            order,
            moved_key,
            visible,
            from_index,
            start_page_y: at.y.0,
            last: at,
            compact: false,
            released: false,
            geometry: None,
            row: row.clone(),
        })
    }

    fn project_order(
        state: &ShellState,
        row: &Row,
        rows: &[Row],
    ) -> Option<(Group, Order, Vec<DragItemKey>)> {
        let (visible, registries) = visible_global_projects(state, row.request, rows)?;
        if visible.len() < 2 {
            return None;
        }
        let saved = state
            .presentation()?
            .read(&Selector::global_project_order());
        if !saved.value.projects.is_empty() {
            let mut projected = visible.clone();
            let rank: HashMap<_, _> = saved
                .value
                .projects
                .iter()
                .enumerate()
                .map(|(i, key)| (key, i))
                .collect();
            projected.sort_by_key(|key| rank.get(key).copied().unwrap_or(usize::MAX));
            if projected != visible {
                return None;
            }
        }
        let keys = visible.iter().cloned().map(DragItemKey::Project).collect();
        Some((
            Group::Projects,
            Order::Projects {
                visible,
                registries,
                revision: saved.revision,
            },
            keys,
        ))
    }

    fn current_row<'a>(&self, rows: &'a [Row]) -> Option<&'a Row> {
        rows.iter().find(|row| {
            row.target == self.row.target
                && row.service == self.row.service
                && row.occurrence == self.row.occurrence
                && self.scope.key(row).is_some()
        })
    }

    fn matches(&self, current: &Self) -> bool {
        self.scope == current.scope
            && self.order == current.order
            && self.moved_key == current.moved_key
            && self.visible == current.visible
            && self.from_index == current.from_index
    }

    fn apply_move(
        &self,
        state: &ShellState,
        mode: NavigatorMode,
        rows: &[Row],
        target_index: usize,
    ) -> Result<bool, String> {
        if target_index == self.from_index || target_index >= self.visible.len() {
            return Ok(false);
        }
        let Some(row) = self.current_row(rows) else {
            return Ok(false);
        };
        let Some(current) = Self::begin(0, state, row, mode, rows, self.last) else {
            return Ok(false);
        };
        if !self.matches(&current) {
            return Ok(false);
        }
        let after = target_index > self.from_index;
        match &self.order {
            Order::Workspaces(order) => {
                order.apply(state, row, mode, rows, &order.visible[target_index], after)
            }
            Order::Projects {
                visible, revision, ..
            } => self.apply_project_move(
                state,
                visible,
                *revision,
                target_index + usize::from(after),
            ),
        }
    }

    fn apply_project_move(
        &self,
        state: &ShellState,
        visible: &[ProjectKey],
        revision: Revision,
        before_index: usize,
    ) -> Result<bool, String> {
        let before = visible.get(before_index).cloned();
        let store = state.presentation().ok_or("Order store unavailable")?;
        let view = GlobalProjectListView {
            grouping: Grouping::ByProject,
            visible,
            revision: revision.0,
        };
        let plan = MoveGlobalProject {
            moved: visible[self.from_index].clone(),
            before,
            expected_order_revision: revision.0,
        };
        plan.validate(&view)
            .map_err(|e| format!("Project order: {e:?}"))?;
        store
            .submit(Patch::GlobalProjectOrder {
                expected: revision,
                intent: ProjectListOrderIntent::Move {
                    moved: plan.moved,
                    before: plan.before,
                    visible: visible.to_vec(),
                },
            })
            .map_err(|e| e.to_string())?;
        Ok(true)
    }
}

impl Targets {
    pub(super) fn register_row(&self, row: ReadSignal<Row>, element: ElementRef) {
        let captured = row.get_untracked();
        let Some(service) = captured.service else {
            return;
        };
        let key = (
            service,
            captured.request,
            captured.target,
            captured.occurrence,
        );
        self.row_elements.borrow_mut().insert(key.clone(), element);
        let row_elements = self.row_elements.clone();
        cleanup(move || {
            if row_elements.borrow().get(&key) == Some(&element) {
                row_elements.borrow_mut().remove(&key);
            }
        });
    }

    pub(super) fn row_offset_y(&self, row: ReadSignal<Row>) -> f32 {
        let current = row.get();
        if let Some(d) = self.drag.displacement.get()
            && let Some(key) = d.scope.key(&current)
        {
            if d.moved == key {
                return self.drag.drag_delta.get();
            }
            if let Some(&index) = d.indices.get(&key) {
                return displacement(d.from_index, d.target_index, d.moved_stride, index);
            }
        }
        if let Some(s) = self.drag.settle.get()
            && s.scope.key(&current).as_ref() == Some(&s.moved)
        {
            return s.offset_y;
        }
        0.0
    }

    pub(super) fn animate_transform(&self, row: ReadSignal<Row>) -> bool {
        if reduce_motion() {
            return false;
        }
        let current = row.get();
        if let Some(d) = self.drag.displacement.get()
            && let Some(key) = d.scope.key(&current)
        {
            return d.moved != key && d.indices.contains_key(&key);
        }
        self.drag.settle.with(|settle| {
            settle.as_ref().is_some_and(|s| {
                s.animating
                    && s.scope
                        .key(&current)
                        .is_some_and(|key| key == s.moved || s.settle_siblings)
            })
        })
    }

    pub(super) fn is_dragged(&self, row: ReadSignal<Row>) -> bool {
        let current = row.get();
        self.drag.displacement.with(|d| {
            d.as_ref()
                .is_some_and(|d| d.scope.key(&current).as_ref() == Some(&d.moved))
        })
    }

    pub(super) fn is_drag_handle(&self, row: ReadSignal<Row>) -> bool {
        let current = row.get();
        self.drag.displacement.with(|d| {
            d.as_ref().is_some_and(|d| {
                let is_header = match d.moved {
                    DragItemKey::Project(_) => {
                        matches!(current.target, NavigatorTarget::Project(_))
                    }
                    DragItemKey::Workspace(_) => {
                        matches!(current.target, NavigatorTarget::Workspace(_, _))
                    }
                };
                is_header && d.scope.key(&current).as_ref() == Some(&d.moved)
            })
        })
    }

    pub(super) fn reconcile_active_drag(
        &self,
        state: &ShellState,
        mode: NavigatorMode,
        rows: &[Row],
        blocked: bool,
    ) {
        let valid = {
            let slot = self.drag.flight.borrow();
            let Some(flight) = slot.as_ref() else { return };
            !blocked
                && flight.current_row(rows).is_some_and(|row| {
                    DragFlight::begin(0, state, row, mode, rows, flight.last)
                        .is_some_and(|current| flight.matches(&current))
                })
        };
        if !valid {
            self.cancel_drag();
        }
    }

    pub(super) fn cancel(&self) {
        self.drag.flight.borrow_mut().take();
        if let Some(task) = self.drag.task.borrow_mut().take() {
            task.cancel();
        }
        self.clear_settle_tasks();
        batch(|| {
            self.drag.displacement.set(None);
            self.drag.drag_delta.set(0.0);
            self.drag.settle.set(None);
        });
    }

    fn cancel_drag(&self) {
        let Some(flight) = self.drag.flight.borrow_mut().take() else {
            return;
        };
        if let Some(task) = self.drag.task.borrow_mut().take() {
            task.cancel();
        }
        self.schedule_return_settle(flight.scope, flight.moved_key, true);
    }

    fn clear_settle_tasks(&self) {
        let next = self.drag.settle_sequence.get().wrapping_add(1);
        self.drag.settle_sequence.set(next);
        if let Some(task) = self.drag.settle_task.borrow_mut().take() {
            task.cancel();
        }
        if let Some(task) = self.drag.settle_clear_task.borrow_mut().take() {
            task.cancel();
        }
    }

    fn schedule_return_settle(&self, scope: DragScope, moved: DragItemKey, settle_siblings: bool) {
        self.clear_settle_tasks();
        if reduce_motion() {
            batch(|| {
                self.drag.displacement.set(None);
                self.drag.drag_delta.set(0.0);
                self.drag.settle.set(None);
            });
            return;
        }
        let seq = self.drag.settle_sequence.get();
        batch(|| {
            self.drag.displacement.set(None);
            self.drag.drag_delta.set(0.0);
            self.drag.settle.set(Some(Settle {
                scope,
                moved,
                offset_y: 0.0,
                animating: true,
                settle_siblings,
            }));
        });
        let drag = self.drag.clone();
        *self.drag.settle_clear_task.borrow_mut() =
            Some(set_timeout(Duration::from_millis(320), move || {
                if drag.settle_sequence.get() == seq {
                    drag.settle.set(None);
                }
            }));
    }

    fn schedule_drop_settle(
        &self,
        scope: DragScope,
        moved: DragItemKey,
        start_offset: f32,
        changed: Signal<u64>,
    ) {
        self.clear_settle_tasks();
        let animate = !reduce_motion() && start_offset.abs() > 0.5;
        let seq = self.drag.settle_sequence.get();
        batch(|| {
            self.drag.displacement.set(None);
            self.drag.drag_delta.set(0.0);
            changed.update(|v| *v += 1);
            if animate {
                self.drag.settle.set(Some(Settle {
                    scope: scope.clone(),
                    moved: moved.clone(),
                    offset_y: start_offset,
                    animating: false,
                    settle_siblings: false,
                }));
            } else {
                self.drag.settle.set(None);
            }
        });
        if !animate {
            return;
        }
        let drag = self.drag.clone();
        *self.drag.settle_task.borrow_mut() = Some(request_animation_frame(move |_| {
            if drag.settle_sequence.get() != seq {
                return;
            }
            drag.settle.set(Some(Settle {
                scope,
                moved,
                offset_y: 0.0,
                animating: true,
                settle_siblings: false,
            }));
            let clear_drag = drag.clone();
            *drag.settle_clear_task.borrow_mut() =
                Some(set_timeout(Duration::from_millis(320), move || {
                    if clear_drag.settle_sequence.get() == seq {
                        clear_drag.settle.set(None);
                    }
                }));
        }));
    }

    fn start_drag(&self, cx: &TriggerContext, at: Point<Points>) {
        self.cancel();
        let Some(nonce) = self.drag.sequence.get().checked_add(1) else {
            return;
        };
        self.drag.sequence.set(nonce);
        let rows = cx.rows.get_untracked();
        let row = cx.row.get_untracked();
        let Some(mut flight) =
            DragFlight::begin(nonce, &cx.state, &row, cx.mode.get_untracked(), &rows, at)
        else {
            return;
        };
        flight.compact = cx.compact.get_untracked();
        if flight.compact {
            nsh_core::element::haptic(nsh_core::Haptic::Selection);
        }
        let measurements = {
            let elements = self.row_elements.borrow();
            let mut pairs = Vec::with_capacity(flight.visible.len());
            for key in &flight.visible {
                let matches = |r: &&Row| flight.scope.key(r).as_ref() == Some(key);
                let locate = |r: &Row| {
                    let service = r.service.as_ref()?;
                    elements
                        .get(&(service.clone(), r.request, r.target.clone(), r.occurrence))
                        .copied()
                };
                let first = rows.iter().find(matches).and_then(locate);
                let last = rows.iter().rev().find(matches).and_then(locate);
                let (Some(first), Some(last)) = (first, last) else {
                    return;
                };
                pairs.push((first.measure(), (first != last).then(|| last.measure())));
            }
            pairs
        };
        let workspace = matches!(flight.scope.group, Group::Workspaces { .. });
        *self.drag.flight.borrow_mut() = Some(flight);
        let targets = self.clone();
        let cx = cx.clone();
        *self.drag.task.borrow_mut() = Some(spawn(async move {
            let mut tops = Vec::with_capacity(measurements.len());
            let mut bottoms = Vec::with_capacity(measurements.len());
            let mut left = f32::INFINITY;
            let mut right = f32::NEG_INFINITY;
            for (first_m, last_m) in measurements {
                let Some(first) = first_m.await else {
                    targets.measurement_failed(nonce);
                    return;
                };
                let last = match last_m {
                    Some(measure) => {
                        let Some(last) = measure.await else {
                            targets.measurement_failed(nonce);
                            return;
                        };
                        last
                    }
                    None => first,
                };
                tops.push(first.page.y.0);
                bottoms.push(last.page.y.0 + last.frame.size.height.0);
                left = left.min(first.page.x.0);
                right = right.max(first.page.x.0 + first.frame.size.width.0);
            }
            targets.measured(
                nonce,
                tops,
                bottoms,
                workspace.then_some((left, right)),
                &cx,
            );
        }));
    }

    fn measurement_failed(&self, nonce: u64) {
        let current = self
            .drag
            .flight
            .borrow()
            .as_ref()
            .is_some_and(|f| f.nonce == nonce);
        if current {
            self.cancel_drag();
        }
    }

    fn measured(
        &self,
        nonce: u64,
        tops: Vec<f32>,
        bottoms: Vec<f32>,
        horizontal: Option<(f32, f32)>,
        cx: &TriggerContext,
    ) {
        let finished = {
            let mut slot = self.drag.flight.borrow_mut();
            let Some(flight) = slot.as_mut().filter(|f| f.nonce == nonce) else {
                return;
            };
            let Some(geometry) = compute_geometry(&flight.visible, tops, bottoms, horizontal)
            else {
                drop(slot);
                self.cancel_drag();
                return;
            };
            flight.geometry = Some(geometry);
            if flight.released {
                slot.take()
            } else {
                self.publish_preview(flight);
                None
            }
        };
        if let Some(flight) = finished {
            self.finish_drag(flight, cx);
        }
    }

    fn move_drag(&self, page: Point<Points>) {
        let mut slot = self.drag.flight.borrow_mut();
        let Some(flight) = slot.as_mut().filter(|f| !f.released) else {
            return;
        };
        flight.last = page;
        self.publish_preview(flight);
    }

    fn release_drag(&self, page: Point<Points>, cx: &TriggerContext) {
        let ready = {
            let mut slot = self.drag.flight.borrow_mut();
            let Some(flight) = slot.as_mut().filter(|f| !f.released) else {
                return;
            };
            flight.last = page;
            flight.released = true;
            if flight.geometry.is_some() {
                slot.take()
            } else {
                None
            }
        };
        if let Some(flight) = ready {
            self.finish_drag(flight, cx);
        }
    }

    fn publish_preview(&self, flight: &DragFlight) {
        let Some(geom) = &flight.geometry else {
            return;
        };
        let delta_y = clamp_drag_delta(
            flight.last.y.0 - flight.start_page_y,
            flight.from_index,
            &geom.tops,
            &geom.bottoms,
        );
        let target_index =
            compute_target_index(flight.from_index, flight.last.y.0, &geom.midpoints);
        let next = Displacement {
            scope: flight.scope.clone(),
            moved: flight.moved_key.clone(),
            from_index: flight.from_index,
            target_index,
            moved_stride: geom.strides[flight.from_index],
            indices: geom.indices.clone(),
        };
        let slot_changed = self.drag.displacement.with_untracked(|d| {
            d.as_ref().is_some_and(|prev| {
                prev.scope == next.scope
                    && prev.moved == next.moved
                    && prev.target_index != next.target_index
            })
        });
        if slot_changed && flight.compact {
            nsh_core::element::haptic(nsh_core::Haptic::Selection);
        }
        batch(|| {
            if self
                .drag
                .displacement
                .with_untracked(|d| d.as_ref() != Some(&next))
            {
                self.drag.displacement.set(Some(next));
            }
            self.drag.drag_delta.set(delta_y);
        });
    }

    fn finish_drag(&self, flight: DragFlight, cx: &TriggerContext) {
        let Some(geom) = &flight.geometry else {
            return;
        };
        let target_index =
            compute_target_index(flight.from_index, flight.last.y.0, &geom.midpoints);
        const DROP_SLOP: f32 = 24.0;
        let inside = geom.horizontal.is_none_or(|(left, right)| {
            flight.last.x.0 >= left - DROP_SLOP
                && flight.last.x.0 <= right + DROP_SLOP
                && flight.last.y.0 >= geom.tops[0] - DROP_SLOP
                && flight.last.y.0 <= geom.bottoms[geom.bottoms.len() - 1] + DROP_SLOP
        });
        if !inside || target_index == flight.from_index || !cx.visible.get_untracked() {
            self.schedule_return_settle(flight.scope, flight.moved_key, true);
            return;
        }
        match flight.apply_move(
            &cx.state,
            cx.mode.get_untracked(),
            &cx.rows.get_untracked(),
            target_index,
        ) {
            Ok(true) => {
                let delta = clamp_drag_delta(
                    flight.last.y.0 - flight.start_page_y,
                    flight.from_index,
                    &geom.tops,
                    &geom.bottoms,
                );
                let target_top =
                    new_slot_top(flight.from_index, target_index, &geom.tops, &geom.strides);
                let offset = geom.tops[flight.from_index] + delta - target_top;
                self.schedule_drop_settle(flight.scope, flight.moved_key, offset, cx.changed);
            }
            result => {
                if let Err(error) = result {
                    let phase = cx.state.link.model.with_untracked(|m| {
                        match octarium_ui_workspace::hosts::selected_link_phase(m) {
                            HostConnectionPhase::Connected => LinkPhase::Connected,
                            HostConnectionPhase::Syncing => LinkPhase::Syncing,
                            HostConnectionPhase::Connecting => LinkPhase::Connecting,
                            HostConnectionPhase::Reconnecting => LinkPhase::Reconnecting,
                            HostConnectionPhase::Disconnected
                            | HostConnectionPhase::Unsupported => LinkPhase::Disconnected,
                        }
                    });
                    match octarium_ui_surface::plugin::evaluate_error_text(
                        RequestKind::BackgroundRead,
                        &error,
                        phase,
                    ) {
                        FailureDisposition::Silent => {}
                        FailureDisposition::WakeSilently => {
                            if let Some(connection) = &cx.state.link.connection {
                                connection.probe_offline_daemons();
                            }
                        }
                        FailureDisposition::WakeAndNotify(text) => {
                            if let Some(connection) = &cx.state.link.connection {
                                connection.probe_offline_daemons();
                            }
                            cx.state
                                .notifications
                                .try_publish_at(text, FeedbackLevel::Error);
                        }
                        FailureDisposition::Notify(text) => {
                            cx.state
                                .notifications
                                .try_publish_at(text, FeedbackLevel::Error);
                        }
                    }
                }
                self.schedule_return_settle(flight.scope, flight.moved_key, true);
            }
        }
    }

    pub(super) fn trigger(&self, cx: TriggerContext, child: impl IntoElement) -> View {
        let shell = view().w_full().child(child);
        let claim = cx.clone();
        let grant = cx.clone();
        let start = self.clone();
        let track = self.clone();
        let cancel = self.clone();
        let release = self.clone();
        shell
            .claim_touches(TouchClaim::on_move().ask(move |r: &ClaimRequest| {
                let d = r.event.gesture.delta;
                if !claim.compact.get_untracked()
                    && claim.visible.get_untracked()
                    && d.y.0.abs() >= 5.0
                    && d.y.0.abs() > d.x.0.abs()
                    && DragFlight::begin(
                        0,
                        &claim.state,
                        &claim.row.get_untracked(),
                        claim.mode.get_untracked(),
                        &claim.rows.get_untracked(),
                        r.event.page,
                    )
                    .is_some()
                {
                    r.claim();
                }
            }))
            .keep_touches(true)
            .on_responder_grant(move |event: &ResponderEvent| start.start_drag(&grant, event.page))
            .on_responder_move(move |event: &ResponderEvent| track.move_drag(event.page))
            .on_responder_terminate(move |_: &ResponderEvent| cancel.cancel_drag())
            .on_responder_release(move |event: &ResponderEvent| {
                release.release_drag(event.page, &cx)
            })
    }

    pub(super) fn handle(&self, cx: TriggerContext, child: impl IntoElement) -> View {
        let claim = cx.clone();
        let grant = cx.clone();
        let start = self.clone();
        let track = self.clone();
        let cancel = self.clone();
        let release = self.clone();
        view()
            .flex_none()
            .child(child)
            .claim_touches(
                TouchClaim::on_pan(PanActivation::vertical(px(5.0), px(16.0))).ask(
                    move |r: &ClaimRequest| {
                        if claim.visible.get_untracked()
                            && DragFlight::begin(
                                0,
                                &claim.state,
                                &claim.row.get_untracked(),
                                claim.mode.get_untracked(),
                                &claim.rows.get_untracked(),
                                r.event.page,
                            )
                            .is_some()
                        {
                            r.claim();
                        }
                    },
                ),
            )
            .keep_touches(true)
            .on_responder_grant(move |event: &ResponderEvent| start.start_drag(&grant, event.page))
            .on_responder_move(move |event: &ResponderEvent| track.move_drag(event.page))
            .on_responder_terminate(move |_: &ResponderEvent| cancel.cancel_drag())
            .on_responder_release(move |event: &ResponderEvent| {
                release.release_drag(event.page, &cx)
            })
    }
}

pub(super) fn can_reorder(
    state: &ShellState,
    row: &Row,
    mode: NavigatorMode,
    rows: &[Row],
) -> bool {
    DragFlight::begin(0, state, row, mode, rows, Point::default()).is_some()
}

#[derive(Clone)]
pub(super) struct TriggerContext {
    pub(super) visible: Memo<bool>,
    pub(super) compact: Memo<bool>,
    pub(super) state: ShellState,
    pub(super) row: ReadSignal<Row>,
    pub(super) mode: Signal<NavigatorMode>,
    pub(super) rows: Memo<Vec<Row>>,
    pub(super) changed: Signal<u64>,
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn item_key(backend: &str, path: &str) -> DragItemKey {
        DragItemKey::Project(ProjectKey {
            backend: BackendId::parse(backend).unwrap(),
            project: ProjectId::from_persisted_path(Path::new(path)).unwrap(),
        })
    }

    #[test]
    fn target_index_and_displacement_track_drag_direction() {
        let midpoints = [15.0, 45.0, 75.0, 105.0];
        assert_eq!(compute_target_index(0, 10.0, &midpoints), 0);
        assert_eq!(compute_target_index(0, 76.0, &midpoints), 2);
        assert_eq!(compute_target_index(3, 14.0, &midpoints), 0);
        assert_eq!(compute_target_index(2, 50.0, &midpoints), 2);

        // Dragging item 0 down to slot 2 shifts items 1 and 2 up by moved_stride.
        assert_eq!(displacement(0, 2, 30.0, 0), 0.0);
        assert_eq!(displacement(0, 2, 30.0, 1), -30.0);
        assert_eq!(displacement(0, 2, 30.0, 2), -30.0);
        assert_eq!(displacement(0, 2, 30.0, 3), 0.0);

        // Dragging item 3 up to slot 1 shifts items 1 and 2 down by moved_stride.
        assert_eq!(displacement(3, 1, 30.0, 0), 0.0);
        assert_eq!(displacement(3, 1, 30.0, 1), 30.0);
        assert_eq!(displacement(3, 1, 30.0, 2), 30.0);
        assert_eq!(displacement(3, 1, 30.0, 3), 0.0);
    }

    #[test]
    fn geometry_clamps_deltas_and_computes_slot_tops() {
        let visible = vec![
            item_key("local", "/tmp/a"),
            item_key("remote", "/tmp/b"),
            item_key("local", "/tmp/c"),
        ];
        let geom = compute_geometry(
            &visible,
            vec![0.0, 40.0, 90.0],
            vec![36.0, 86.0, 126.0],
            Some((0.0, 200.0)),
        )
        .unwrap();
        assert_eq!(geom.strides, vec![40.0, 50.0, 36.0]);
        assert_eq!(geom.midpoints, vec![20.0, 65.0, 108.0]);
        assert_eq!(
            clamp_drag_delta(-100.0, 1, &geom.tops, &geom.bottoms),
            -48.0
        );
        assert_eq!(clamp_drag_delta(200.0, 1, &geom.tops, &geom.bottoms), 48.0);
        assert_eq!(new_slot_top(0, 2, &geom.tops, &geom.strides), 86.0);
        assert_eq!(new_slot_top(2, 0, &geom.tops, &geom.strides), 0.0);
        assert!(compute_geometry(&visible[..1], vec![0.0], vec![36.0], None).is_none());
    }
}
