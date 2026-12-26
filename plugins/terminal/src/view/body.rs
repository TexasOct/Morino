//! Retained observation custody behind the header-free Modern body.
//!
//! One lease per mount owns the reactive facts the body and shell projections
//! read; dropping it only detaches observation.

use super::{
    TerminalLeaf,
    mailbox::Notice,
    nsh, observation,
    protocol::{Geometry, StrokeReset},
};
use crate::{
    controller::{TerminalReceipt, TerminalReceiptKind, TerminalState},
    perf::Counter,
};
mod actions;
mod render;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use nsh_core::prelude::*;

pub(crate) use self::actions::terminal_tab_metadata;
pub use self::{
    actions::{
        TerminalActions, TerminalCloseDecision, TerminalClosePhase, TerminalInputFailure,
        TerminalInputRecovery, TerminalTabState, terminal_actions, terminal_agent,
        terminal_clean_exit, terminal_input_recovery, terminal_tab_state,
    },
    render::terminal_body,
};

#[derive(Clone)]
pub(super) struct Observation {
    owner: Owner,
    attach: Option<u64>,
    alive: Rc<Cell<bool>>,
    available: bool,
    worker: Option<Rc<observation::Worker>>,
    status: Signal<Option<observation::Status>>,
    frame: Signal<Option<Notice>>,
    #[cfg(target_os = "macos")]
    termini_tick: Signal<u64>,
    geometry: Signal<Option<Geometry>>,
    stroke: Signal<Option<StrokeReset>>,
    /// Latest OSC 52 write, applied once per serial on the native side.
    clipboard: Signal<Option<(u64, String)>>,
    failure: Signal<Option<String>>,
    failure_id: Signal<Option<u64>>,
    can_resume: Signal<bool>,
    receipt: Signal<Option<TerminalReceipt>>,
    close_receipt: Signal<Option<TerminalReceipt>>,
    composing: Signal<bool>,
    confirmation: Signal<Option<TerminalCloseDecision>>,
    entry_pending: Signal<bool>,
    close_pending: Signal<bool>,
    body_mounted: Signal<bool>,
    requests: Rc<Cell<u64>>,
    tab_state: Memo<TerminalTabState>,
    /// One retained in-tree grid: its timers, focus and handlers outlive a
    /// re-render (rebuilding it per frame leaked an interval per frame).
    grid: Rc<RefCell<Option<Rc<nsh::Grid>>>>,
}

impl Observation {
    /// The one in-tree grid of this observation, built on first render.
    pub(super) fn nsh_grid(&self, make: impl FnOnce() -> nsh::Inputs) -> Rc<nsh::Grid> {
        self.owner.run(|| {
            let grid = self
                .grid
                .borrow_mut()
                .get_or_insert_with(|| nsh::Grid::new(make()))
                .clone();
            grid.setup();
            grid
        })
    }
}

fn observation(leaf: &TerminalLeaf, attach: Option<u64>) -> Observation {
    observation_with(leaf, attach, || {
        observation::Worker::start(leaf.controller.clone())
    })
}

fn observation_with(
    leaf: &TerminalLeaf,
    attach: Option<u64>,
    mount: impl FnOnce() -> Result<Rc<observation::Worker>, String>,
) -> Observation {
    // End the short RefCell borrow before starting a worker or registering an
    // owner cleanup. No borrow is held by a callback or across PTY operations.
    let existing = leaf.observation.borrow().clone();
    if let Some(existing) = existing {
        assert!(
            existing.alive.get() && existing.owner.is_live(),
            "terminal leaf owner retired"
        );
        assert_eq!(
            existing.owner,
            Owner::current(),
            "terminal projections require one retained owner"
        );
        assert_eq!(
            existing.attach, attach,
            "terminal projections require one attach identity"
        );
        return existing;
    }
    let owner = Owner::current();
    assert!(
        owner.is_live(),
        "terminal projections require a live retained owner"
    );
    initialize(leaf, attach, mount())
}

fn initialize(
    leaf: &TerminalLeaf,
    attach: Option<u64>,
    mounted: Result<Rc<observation::Worker>, String>,
) -> Observation {
    let initial_status = observation::Status::initial_for(&leaf.controller);
    let observation = Observation::new(
        attach,
        mounted.is_ok(),
        mounted.as_ref().ok().cloned(),
        mounted.err(),
        initial_status,
    );
    install_retirement(leaf, &observation);
    let status = observation.status;
    let confirmation = observation.confirmation;
    effect(move || {
        if confirmation.get().is_some_and(|decision| {
            decision.phase == TerminalClosePhase::Confirming
                && status.get().is_none_or(|s| {
                    decision.generation != s.generation
                        || !matches!(s.state, TerminalState::Running | TerminalState::Exited)
                })
        }) {
            untracked(|| confirmation.set(None));
        }
    });
    if let Some(worker) = &observation.worker {
        let polling = worker.clone();
        let observed = observation.clone();
        let visibility = leaf.visible.clone();
        let display = worker.clone();
        let observed_composing = observation.composing;
        let active = Rc::new(Cell::new(true));
        let active_display = active.clone();
        effect(move || {
            // Marked text pins both input owner and display until composition ends.
            let next =
                observed_composing.get() || visibility.as_ref().is_none_or(|visible| visible());
            active_display.set(next);
            display.set_display_active(next)
        });
        // A parked pane keeps custody but drains at a slower rate: nothing it
        // renders can be seen, and a hidden terminal still learns status changes.
        let parked = Cell::new(0u32);
        let polling_task = set_interval(Duration::from_millis(16), move || {
            if !observed.alive.get() {
                return;
            }
            crate::perf::count(Counter::PollTick);
            if active.get() {
                parked.set(0);
            } else {
                parked.set(parked.get().saturating_add(1));
                if !parked.get().is_multiple_of(16) {
                    return;
                }
            }
            #[cfg(target_os = "macos")]
            if crate::view::termini_enabled() && active.get() {
                observed
                    .termini_tick
                    .update(|tick| *tick = tick.wrapping_add(1));
            }
            if let Some(update) = polling.poll() {
                crate::perf::count(Counter::PollApplied);
                observed.update(update);
            }
        });
        cleanup(move || polling_task.cancel());
    }
    *leaf.observation.borrow_mut() = Some(observation.clone());
    observation
}

fn publish_composition(observed: &Observation, shell: Option<Signal<bool>>, marked: bool) {
    if !observed.alive.get() || !observed.owner.is_live() {
        return;
    }
    batch(|| {
        observed.composing.set(marked);
        if let Some(pin) = shell {
            pin.set(marked);
        }
    });
}
fn install_retirement(leaf: &TerminalLeaf, observation: &Observation) {
    let alive = observation.alive.clone();
    let shell_composing = leaf.composing;
    let stopping = observation
        .worker
        .as_ref()
        .map(|worker| worker.stop_guard());
    let weak = Rc::downgrade(&leaf.observation);
    let grid = Rc::downgrade(&observation.grid);
    cleanup(move || {
        alive.set(false);
        if let Some(grid) = grid.upgrade() {
            grid.borrow_mut().take();
        }
        if let Some(pin) = shell_composing {
            // Children are freed before cleanup. Parent-owned pins still need
            // clearing; a same-owner pin has no surviving consumer.
            pin.try_set(false);
        }
        if let Some(stopping) = stopping {
            stopping.stop();
        }
        // Retire the worker without making a controller close request. The leaf
        // retains only a tombstone; callbacks cannot resurrect this mount.
        if let Some(shared) = weak.upgrade()
            && let Some(observation) = shared.borrow_mut().as_mut()
        {
            observation.worker = None;
        }
    });
}

impl Observation {
    fn new(
        attach: Option<u64>,
        available: bool,
        worker: Option<Rc<observation::Worker>>,
        failure: Option<String>,
        initial_status: Option<observation::Status>,
    ) -> Self {
        let status = signal(initial_status);
        Self {
            owner: Owner::current(),
            attach,
            alive: Rc::new(Cell::new(true)),
            available,
            worker,
            status,
            frame: signal(None),
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            #[cfg(target_os = "macos")]
            termini_tick: signal(0),
            geometry: signal(None),
            stroke: signal(None),
            clipboard: signal(None),
            failure: signal(failure),
            failure_id: signal(None),
            can_resume: signal(false),
            receipt: signal(None),
            close_receipt: signal(None),
            composing: signal(false),
            confirmation: signal(None),
            entry_pending: signal(false),
            close_pending: signal(false),
            body_mounted: signal(false),
            requests: Rc::new(Cell::new(0)),
            grid: Rc::new(RefCell::new(None)),
            tab_state: computed(move || {
                if available {
                    tab_state(status.get().map(|s| s.state))
                } else {
                    TerminalTabState::Failed
                }
            }),
        }
    }

    fn update(&self, update: observation::Update) {
        if !self.alive.get() || !self.owner.is_live() {
            return;
        }
        batch(|| {
            self.can_resume.set(update.can_resume);
            // Pre-admission rejection sent no bytes. Once the bounded queue
            // can accept again its old notice is obsolete; exact IO failures
            // remain pinned until the user acknowledges their failure token.
            if update.admission_ready && self.failure_id.get().is_none() {
                self.failure.set(None);
            }
            self.settle_decision(update.status.as_ref(), update.close_receipt.as_ref());
            if let Some(next) = update.stroke {
                self.stroke.set(Some(next));
            }
            // A clipboard write is one shot per serial: equal writes are ignored
            // by the signal, so a repeated snapshot cannot rewrite the pasteboard.
            if let Some(next) = update.clipboard {
                self.clipboard.set(Some(next));
            }
            if let Some(next) = update.geometry {
                self.geometry.set(Some(next));
            }
            if let Some(next) = update.frame {
                self.frame.set(Some(next));
            }
            if let Some(next) = update.status {
                self.status.set(Some(next));
            }
            if let Some(next) = update.terminal_receipt {
                self.receipt.set(Some(next));
            }
            if let Some(next) = update.close_receipt {
                self.close_receipt.set(Some(next));
            }
            if let Some((id, message)) = update.failure {
                self.failure.set(Some(message));
                self.failure_id.set(Some(id));
            }
        });
    }

    fn settle_decision(
        &self,
        status: Option<&observation::Status>,
        receipt: Option<&TerminalReceipt>,
    ) {
        let Some(mut decision) = self.confirmation.get() else {
            return;
        };
        if !matches!(
            decision.phase,
            TerminalClosePhase::Pending | TerminalClosePhase::Unknown(_)
        ) {
            return;
        }
        // Only the original request's Close receipt is completion evidence. A
        // Closed status alone (or another operation/generation) cannot release
        // the Dialog's focus custody. The controller documents Err as either
        // failure OR unknown; never turn that into cancellable definitive failure.
        if let Some(receipt) = receipt.filter(|r| {
            r.kind == TerminalReceiptKind::Close
                && Some(r.request) == decision.request
                && r.generation == decision.generation
        }) {
            match &receipt.result {
                Ok(()) => self.confirmation.set(None),
                Err(error) => {
                    decision.phase = TerminalClosePhase::Unknown(error.clone());
                    self.confirmation.set(Some(decision));
                }
            }
        } else if let Some(status) = status.filter(|s| s.generation == decision.generation)
            && matches!(
                status.state,
                TerminalState::Closing | TerminalState::CloseFailed | TerminalState::Failed
            )
            && let Some(reason) = &status.detail
        {
            decision.phase = TerminalClosePhase::Unknown(reason.clone());
            self.confirmation.set(Some(decision));
        }
    }
}

fn tab_state(state: Option<TerminalState>) -> TerminalTabState {
    match state {
        None | Some(TerminalState::Idle) => TerminalTabState::NotStarted,
        Some(TerminalState::Launching) => TerminalTabState::Starting,
        Some(TerminalState::Running) => TerminalTabState::Running,
        Some(TerminalState::Closing) => TerminalTabState::Closing,
        Some(TerminalState::Exited | TerminalState::Closed) => TerminalTabState::Exited,
        Some(TerminalState::CloseFailed | TerminalState::Failed) => TerminalTabState::Failed,
    }
}

#[cfg(test)]
mod tests;
