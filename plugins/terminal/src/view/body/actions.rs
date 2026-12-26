#![allow(clippy::type_complexity)]
//! Shell-facing decisions over one retained terminal observation.
//!
//! These functions only read observation facts: they never start, close or
//! replay an operation, and the shell keeps presentation authority.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use morino_api::terminal_agents::TerminalAgentSnapshot;
use nsh_core::prelude::*;

use super::observation;
use crate::{
    controller::TerminalState,
    pty::ProgramStatus,
    view::{TerminalLeaf, next_request, page::TerminalPageCopy},
};

/// Retained UI custody of one explicit process-close decision. Submission never
/// means completion; an admitted error cannot prove the remote process survived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalClosePhase {
    Confirming,
    Pending,
    Unknown(String),
    /// Synchronous admission refusal: no close command was admitted.
    Failed(String),
}

impl TerminalClosePhase {
    /// Whether the remote outcome is still unknown, so another close must wait.
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalCloseDecision {
    pub generation: u64,
    pub request: Option<u64>,
    pub phase: TerminalClosePhase,
}

/// Availability and explicit process operations for PaneOptions. `close` opens
/// the body's decision, never closes a tab or directly closes a process.
#[derive(Clone)]
pub struct TerminalActions {
    pub can_launch: Memo<bool>,
    pub can_attach: Memo<bool>,
    pub can_close: Memo<bool>,
    /// A feature-owned decision takes Escape priority over shell overlays.
    pub confirmation_open: Memo<bool>,
    /// Exact capture and truthful settlement phase for the one global Dialog.
    pub close_decision: Memo<Option<TerminalCloseDecision>>,
    /// Exact retained-generation decision for an external window Dialog.
    pub can_confirm_close: Memo<bool>,
    pub can_cancel_close: Memo<bool>,
    pub confirm_close: Rc<dyn Fn()>,
    pub cancel_close: Rc<dyn Fn()>,
    pub launch: Rc<dyn Fn()>,
    pub attach: Rc<dyn Fn()>,
    pub close: Rc<dyn Fn()>,
}

/// One exact failure of this retained mount, not an authority to acknowledge a
/// later failure with identical text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalInputFailure {
    pub id: u64,
    pub message: String,
}

/// The shell chooses presentation; recovery authority stays with the feature.
#[derive(Clone)]
pub struct TerminalInputRecovery {
    pub failure: Memo<Option<TerminalInputFailure>>,
    pub can_resume: Memo<bool>,
    pub resume: Rc<dyn Fn(u64)>,
}

pub fn terminal_input_recovery(leaf: TerminalLeaf, attach: Option<u64>) -> TerminalInputRecovery {
    let observed = observation(&leaf, attach);
    let failure_id = observed.failure_id;
    let message = observed.failure;
    let composing = observed.composing;
    let reset_ready = observed.can_resume;
    let failure = computed(move || {
        failure_id.get().map(|id| TerminalInputFailure {
            id,
            message: message.get().unwrap_or_default(),
        })
    });
    let can_resume =
        computed(move || failure_id.get().is_some() && reset_ready.get() && !composing.get());
    let weak = Rc::downgrade(&leaf.observation);
    let alive = observed.alive;
    let owner = observed.owner;
    let resume = Rc::new(move |id| {
        // Toasts may outlive a retained mount or capture an earlier failure.
        // Check liveness before touching any owner-scoped reactive value.
        if !alive.get() || !owner.is_live() || !can_resume.get() || failure_id.get() != Some(id) {
            return;
        }
        let worker = weak
            .upgrade()
            .and_then(|shared| shared.borrow().as_ref().and_then(|o| o.worker.clone()));
        if worker.is_some_and(|worker| worker.resume(id)) {
            batch(|| {
                message.set(None);
                failure_id.set(None);
            });
        }
    });
    TerminalInputRecovery {
        failure,
        can_resume,
        resume,
    }
}

/// Observation facts for the tab, not process-operation admission.
/// Closing is deliberately distinct: it may follow Launching or Exited too.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TerminalTabState {
    NotStarted,
    Starting,
    Running,
    Closing,
    Exited,
    Failed,
}

/// All three functions must use clones of one leaf under one retained owner,
/// with the same `attach` identity. Dropping that owner only detaches observation.
/// A retired leaf is not reusable: a new mount needs a fresh `TerminalLeaf`.
/// A clean process exit observed by this exact mount.
///
/// `true` after the observation saw the process running and then exit with code
/// zero: what Ctrl-D at a shell prompt produces. Reattaching to a process that
/// already ended is not an exit, so it never retires a tab. The shell decides
/// what to do with it; the feature never closes a tab itself.
pub fn terminal_clean_exit(leaf: TerminalLeaf, attach: Option<u64>) -> Memo<bool> {
    let observation = observation(&leaf, attach);
    let status = observation.status;
    let ran = Cell::new(false);
    computed(move || {
        let status = status.get();
        if status
            .as_ref()
            .is_some_and(|status| matches!(status.state, TerminalState::Running))
        {
            ran.set(true);
        }
        ran.get() && status.is_some_and(|status| status.exit == Some(0))
    })
}

pub fn terminal_actions(
    leaf: TerminalLeaf,
    attach: Option<u64>,
    _copy: TerminalPageCopy,
) -> TerminalActions {
    let observation = observation(&leaf, attach);
    let available = observation.available;
    let alive = observation.alive.clone();
    let status = observation.status;
    let composing = observation.composing;
    let entry_pending = observation.entry_pending;
    let close_pending = observation.close_pending;
    let confirmation = observation.confirmation;
    let can_enter = computed(move || {
        alive.get()
            && available
            && !entry_pending.get()
            && !composing.get()
            && status.get().is_some_and(|s| s.can_start)
    });
    let can_launch = computed(move || attach.is_none() && can_enter.get());
    let can_attach = computed(move || attach.is_some() && can_enter.get());
    let alive = observation.alive.clone();
    let mounted = observation.body_mounted;
    let can_close = computed(move || {
        alive.get()
            && available
            && mounted.get()
            && !composing.get()
            && !close_pending.get()
            && confirmation.get().is_none()
            && status.get().is_some_and(|s| {
                s.generation != 0
                    && matches!(s.state, TerminalState::Running | TerminalState::Exited)
            })
    });
    let enter: Rc<dyn Fn()> = {
        let custody = Rc::new(RefCell::new(Some((
            leaf.controller.clone(),
            leaf.scope.clone(),
            leaf.opener.clone(),
        ))));
        let retiring = custody.clone();
        cleanup(move || {
            retiring.borrow_mut().take();
        });
        let alive = observation.alive.clone();
        let requests = observation.requests.clone();
        let failure = observation.failure;
        Rc::new(move || {
            // Never access owner-scoped signals after retirement, even through
            // an external shell callback that outlived its menu.
            if !alive.get() || !can_enter.get() {
                return;
            }
            let Some((controller, scope, opener)) = custody.borrow().clone() else {
                return;
            };
            entry_pending.set(true);
            let request = next_request(&requests);
            let result = match attach {
                Some(id) => controller.attach(request, scope, opener, id),
                None => controller.launch(request, scope, opener),
            };
            if let Err(error) = result {
                // This observation is one-shot, including admission failure.
                failure.set(Some(error));
            }
        })
    };
    let can_confirm_close = computed(move || {
        !composing.get()
            && !close_pending.get()
            && status.get().is_some_and(|s| {
                s.generation != 0
                    && confirmation.get().is_some_and(|d| {
                        d.generation == s.generation && d.phase == TerminalClosePhase::Confirming
                    })
                    && matches!(s.state, TerminalState::Running | TerminalState::Exited)
            })
    });
    let can_cancel_close = computed(move || {
        !composing.get()
            && confirmation.get().is_some_and(|d| {
                matches!(
                    d.phase,
                    TerminalClosePhase::Confirming | TerminalClosePhase::Failed(_)
                )
            })
    });
    let confirm_close = {
        let alive = observation.alive.clone();
        let requests = observation.requests.clone();
        let failure = observation.failure;
        let controller = Rc::new(RefCell::new(Some(leaf.controller.clone())));
        let retiring = controller.clone();
        cleanup(move || {
            retiring.borrow_mut().take();
        });
        Rc::new(move || {
            if !alive.get() || !can_confirm_close.get() {
                return;
            }
            let Some(controller) = controller.borrow().clone() else {
                return;
            };
            let Some(mut decision) = confirmation.get() else {
                return;
            };
            if decision.generation != controller.generation() {
                return;
            }
            let request = next_request(&requests);
            decision.request = Some(request);
            decision.phase = TerminalClosePhase::Pending;
            // Publish retained custody BEFORE admission, including reentrant UI
            // reads. This latch is never reset: even a refusal exposes no retry.
            batch(|| {
                close_pending.set(true);
                confirmation.set(Some(decision.clone()));
            });
            if let Err(error) = controller.close(request, decision.generation) {
                decision.phase = TerminalClosePhase::Failed(error.clone());
                batch(|| {
                    failure.set(Some(error));
                    confirmation.set(Some(decision));
                });
            }
        }) as Rc<dyn Fn()>
    };
    let cancel_close = {
        let alive = observation.alive.clone();
        Rc::new(move || {
            if alive.get() && can_cancel_close.get() {
                confirmation.set(None);
            }
        }) as Rc<dyn Fn()>
    };
    TerminalActions {
        can_confirm_close,
        can_cancel_close,
        confirm_close,
        cancel_close,
        can_launch,
        can_attach,
        can_close,
        confirmation_open: computed(move || confirmation.get().is_some()),
        close_decision: computed(move || confirmation.get()),
        launch: {
            let enter = enter.clone();
            let alive = observation.alive.clone();
            Rc::new(move || {
                if alive.get() && can_launch.get() {
                    enter();
                }
            })
        },
        attach: {
            let alive = observation.alive.clone();
            Rc::new(move || {
                if alive.get() && can_attach.get() {
                    enter();
                }
            })
        },
        close: {
            let alive = observation.alive.clone();
            Rc::new(move || {
                if alive.get()
                    && can_close.get()
                    && let Some(status) = status.get()
                {
                    confirmation.set(Some(TerminalCloseDecision {
                        generation: status.generation,
                        request: None,
                        phase: TerminalClosePhase::Confirming,
                    }));
                }
            })
        },
    }
}

/// Shares the body's status observer. No mount-time launch or attach.
pub fn terminal_tab_state(
    leaf: TerminalLeaf,
    attach: Option<u64>,
    _copy: TerminalPageCopy,
) -> Memo<TerminalTabState> {
    observation(&leaf, attach).tab_state
}

/// Metadata shares the exact body's observer, including agent-only daemon reads.
pub fn terminal_agent(
    leaf: TerminalLeaf,
    attach: Option<u64>,
) -> Memo<Option<Arc<TerminalAgentSnapshot>>> {
    let status = observation(&leaf, attach).status;
    computed(move || {
        status.with(|s| {
            s.as_ref().and_then(|s| {
                if s.state == TerminalState::Running {
                    s.agent.clone()
                } else {
                    None
                }
            })
        })
    })
}

/// Tab metadata driven by the body's shared observation pump so OSC 0/2 title,
/// agent, and OSC 7501 status updates arrive on the same 16 ms frame as output
/// (and retain failed/exited observations too).
pub(crate) fn terminal_tab_metadata(
    leaf: TerminalLeaf,
    attach: Option<u64>,
) -> (
    Memo<String>,
    Memo<Option<Arc<TerminalAgentSnapshot>>>,
    Memo<Option<ProgramStatus>>,
) {
    let initial = leaf.controller.latest();
    let initial_title = initial
        .as_ref()
        .map(|view| view.title.clone())
        .unwrap_or_default();
    let initial_agent = initial.as_ref().and_then(|view| view.agent.clone());
    let initial_program = initial.and_then(|view| view.program_status.clone());
    let status = observation(&leaf, attach).status;
    let title = computed(move || {
        status.with(|s| {
            s.as_ref()
                .map(|s| s.title.clone())
                .unwrap_or_else(|| initial_title.clone())
        })
    });
    let agent = computed(move || {
        status.with(|s| {
            s.as_ref()
                .map(|s| s.agent.clone())
                .unwrap_or_else(|| initial_agent.clone())
        })
    });
    let program = computed(move || {
        status.with(|s| {
            s.as_ref()
                .map(|s| s.program_status.clone())
                .unwrap_or_else(|| initial_program.clone())
        })
    });
    (title, agent, program)
}
