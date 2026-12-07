//! Native Dock drag input and measured header insertion. The host owns what a
//! drag captures, whether it is still valid, and what a drop would change.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use nsh_core::prelude::*;

#[cfg(test)]
mod tests;

/// A slot in the host's captured tab order, with its marker in Dock-local x.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeaderInsertion {
    pub index: usize,
    pub marker: f32,
}

/// Measured header spans, keyed independently of any host's pane or item types.
/// Missing/unmounted tabs contribute no hit area.
pub struct MeasuredTabs<L, I>(Vec<(L, I, f32, f32)>);

impl<L, I> Default for MeasuredTabs<L, I> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<L: Eq, I: Eq> MeasuredTabs<L, I> {
    /// Call after locating a pane's header. Use the host's captured order, not
    /// mount order: registration order can differ after reorder/restore.
    pub fn insertion_at(&self, leaf: &L, ordered_items: &[I], x: f32) -> Option<HeaderInsertion> {
        ordered_items.iter().enumerate().find_map(|(index, item)| {
            let (_, _, left, width) = self
                .0
                .iter()
                .find(|(id, key, _, _)| id == leaf && key == item)?;
            if x >= *left && x <= *left + *width {
                let after = x >= *left + *width * 0.5;
                Some(HeaderInsertion {
                    index: index + usize::from(after),
                    marker: if after { *left + *width } else { *left },
                })
            } else {
                None
            }
        })
    }
}

type Decide<L, I, D> = dyn Fn((f32, f32), &MeasuredTabs<L, I>) -> Option<D>;

/// The host injects read-only decisions over one immutable capture. `fresh`
/// may track reactive state; `decide` receives the last Dock-local pointer.
/// A release uses the same decision path as preview, then retires the flight
/// before invoking `commit`, which may unmount the source tab.
pub struct DragSession<L, I, D> {
    fresh: Box<dyn Fn() -> bool>,
    decide: Box<Decide<L, I, D>>,
    commit: Box<dyn Fn(D)>,
}

impl<L, I, D> DragSession<L, I, D> {
    pub fn new(
        fresh: impl Fn() -> bool + 'static,
        decide: impl Fn((f32, f32), &MeasuredTabs<L, I>) -> Option<D> + 'static,
        commit: impl Fn(D) + 'static,
    ) -> Self {
        Self {
            fresh: Box::new(fresh),
            decide: Box::new(decide),
            commit: Box::new(commit),
        }
    }
}

struct Measurements<L, I> {
    origin: (f32, f32),
    tabs: MeasuredTabs<L, I>,
}

struct Flight<L, I, D> {
    nonce: u64,
    session: Rc<DragSession<L, I, D>>,
    at: (f32, f32),
    released: bool,
    measured: Option<Rc<Measurements<L, I>>>,
}

struct State<L, I, D> {
    sequence: Cell<u64>,
    flight: RefCell<Option<Flight<L, I, D>>>,
    task: RefCell<Option<Spawned<()>>>,
    tabs: RefCell<Vec<(L, I, ElementRef)>>,
    preview: Signal<Option<D>>,
    active: Signal<bool>,
}

/// One native move responder flight per mounted Dock. Keys are only compared
/// for equality; decisions are host values shared by preview and release.
/// Call [`Self::cancel`] in the Dock root's cleanup and [`Self::refresh`] from
/// a reactive effect while [`Self::active`] to observe host invalidations.
pub struct TabDrag<L, I, D>(Rc<State<L, I, D>>);

impl<L, I, D> Clone for TabDrag<L, I, D> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<L: Clone + Eq + 'static, I: Clone + Eq + 'static, D: PartialEq + 'static> TabDrag<L, I, D> {
    pub fn new() -> Self {
        Self(Rc::new(State {
            sequence: Cell::new(0),
            flight: RefCell::new(None),
            task: RefCell::new(None),
            tabs: RefCell::new(Vec::new()),
            preview: signal(None),
            active: signal(false),
        }))
    }

    /// Registers the actual tab span in the current keyed mount scope.
    pub fn register_tab(&self, leaf: L, item: I, element: ElementRef) {
        self.0.tabs.borrow_mut().push((leaf, item, element));
        let state = Rc::downgrade(&self.0);
        cleanup(move || {
            if let Some(state) = state.upgrade() {
                state.tabs.borrow_mut().retain(|(_, _, el)| *el != element);
            }
        });
    }

    pub fn tab_ref(&self, leaf: &L, item: &I) -> Option<ElementRef> {
        self.0
            .tabs
            .borrow()
            .iter()
            .find(|(id, key, _)| id == leaf && key == item)
            .map(|(_, _, element)| *element)
    }

    pub fn active(&self) -> ReadSignal<bool> {
        self.0.active.read_only()
    }

    pub fn preview(&self) -> ReadSignal<Option<D>> {
        self.0.preview.read_only()
    }

    pub fn cancel(&self) {
        self.0.flight.borrow_mut().take();
        batch(|| {
            self.0.preview.set(None);
            self.0.active.set(false);
        });
        // Let the single outstanding task resolve; its nonce can no longer
        // publish. A new start replaces the old task handle.
    }

    /// Wrap only the tab's primary hit target, never its sibling close button.
    /// Admission is injected twice: `can_claim` gates negotiation, and `begin`
    /// captures the exact current source (or declines) on responder grant.
    pub fn trigger(
        &self,
        child: impl IntoElement,
        can_claim: impl Fn() -> bool + 'static,
        begin: impl Fn() -> Option<(ElementRef, DragSession<L, I, D>)> + 'static,
    ) -> View {
        let start = self.clone();
        let moving = self.clone();
        let release = self.clone();
        let cancel = self.clone();
        view()
            .flex_none()
            .child(child)
            .claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
                let delta = request.event.gesture.delta;
                if can_claim() && delta.x.0.hypot(delta.y.0) >= 4.0 {
                    request.claim();
                }
            }))
            .keep_touches(true)
            .on_responder_grant(move |event: &ResponderEvent| {
                start.cancel();
                if let Some((root, session)) = begin() {
                    start.start(root, session, event.page);
                }
            })
            .on_responder_move(move |event: &ResponderEvent| moving.moved(event.page, false))
            .on_responder_release(move |event: &ResponderEvent| release.moved(event.page, true))
            .on_responder_terminate(move |_: &ResponderEvent| cancel.cancel())
    }

    fn start(&self, root: ElementRef, session: DragSession<L, I, D>, at: Point<Points>) {
        let Some(nonce) = self.begin_flight(session, at) else {
            return;
        };
        // Ask before awaiting so every span and the root share the same layout
        // commit. Never infer a page origin from a child's local coordinates.
        let measured = root.measure();
        let tabs: Vec<_> = self
            .0
            .tabs
            .borrow()
            .iter()
            .map(|(leaf, item, element)| (leaf.clone(), item.clone(), element.measure()))
            .collect();
        let state = Rc::downgrade(&self.0);
        *self.0.task.borrow_mut() = Some(spawn(async move {
            let Some(root) = measured.await else {
                if let Some(state) = state.upgrade() {
                    TabDrag(state).measurement_failed(nonce);
                }
                return;
            };
            let mut bounds = Vec::new();
            for (leaf, item, measured) in tabs {
                if let Some(tab) = measured.await {
                    bounds.push((
                        leaf,
                        item,
                        tab.page.x.0 - root.page.x.0,
                        tab.frame.size.width.0,
                    ));
                }
            }
            if let Some(state) = state.upgrade() {
                TabDrag(state).measured(
                    nonce,
                    Measurements {
                        origin: (root.page.x.0, root.page.y.0),
                        tabs: MeasuredTabs(bounds),
                    },
                );
            }
        }));
    }

    fn begin_flight(&self, session: DragSession<L, I, D>, at: Point<Points>) -> Option<u64> {
        let nonce = self.0.sequence.get().checked_add(1)?;
        self.0.sequence.set(nonce);
        *self.0.flight.borrow_mut() = Some(Flight {
            nonce,
            session: Rc::new(session),
            at: (at.x.0, at.y.0),
            released: false,
            measured: None,
        });
        self.0.active.set(true);
        Some(nonce)
    }

    fn measurement_failed(&self, nonce: u64) {
        if self.is_current(nonce) {
            self.cancel();
        }
    }

    fn is_current(&self, nonce: u64) -> bool {
        self.0
            .flight
            .borrow()
            .as_ref()
            .is_some_and(|flight| flight.nonce == nonce)
    }

    fn measured(&self, nonce: u64, measured: Measurements<L, I>) {
        {
            let mut current = self.0.flight.borrow_mut();
            let Some(flight) = current.as_mut().filter(|flight| flight.nonce == nonce) else {
                return;
            };
            flight.measured = Some(Rc::new(measured));
        }
        self.refresh();
    }

    fn moved(&self, at: Point<Points>, released: bool) {
        if let Some(flight) = self.0.flight.borrow_mut().as_mut()
            && !flight.released
        {
            flight.at = (at.x.0, at.y.0);
            flight.released = released;
        }
        self.refresh();
    }

    /// Revalidate on host invalidations as well as on native events. A stale
    /// flight is retired even while measurement is pending or after release.
    pub fn refresh(&self) {
        let (nonce, session, at, released, measured) = {
            let current = self.0.flight.borrow();
            let Some(f) = current.as_ref() else { return };
            (
                f.nonce,
                f.session.clone(),
                f.at,
                f.released,
                f.measured.clone(),
            )
        };
        if !(session.fresh)() {
            if self.is_current(nonce) {
                self.cancel();
            }
            return;
        }
        let Some(measured) = measured else { return };
        let at = (at.0 - measured.origin.0, at.1 - measured.origin.1);
        let decision = (session.decide)(at, &measured.tabs);
        if !self.is_current(nonce) {
            return;
        }
        if released {
            self.cancel();
            if let Some(decision) = decision {
                (session.commit)(decision);
            }
        } else {
            self.0.preview.set(decision);
        }
    }
}

impl<L: Clone + Eq + 'static, I: Clone + Eq + 'static, D: PartialEq + 'static> Default
    for TabDrag<L, I, D>
{
    fn default() -> Self {
        Self::new()
    }
}
