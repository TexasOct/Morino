//! Terminal projections and lifecycle effects for a retained native mount.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use morino_i18n::I18n;
use morino_ui_surface::frame::RetainedContent;
use nsh_core::prelude::*;

use super::{
    Kind, TabProjection, TerminalDock, TerminalInputRecovery, TerminalLeaf,
    body::terminal_tab_metadata, localize_terminal_page_text, terminal_actions, terminal_body,
    terminal_clean_exit, terminal_input_recovery, terminal_tab_state,
};
use crate::{
    binding::BindingView,
    perf::{self, Counter, count},
};

mod recovery;

pub struct RetainedTerminalHost<P> {
    pub copy: ReadSignal<Rc<RefCell<I18n>>>,
    pub recovery: Box<dyn FnOnce(TerminalInputRecovery)>,
    pub publish: Box<dyn FnOnce(TabProjection)>,
    pub placement: Memo<Option<P>>,
    pub close_settled: Box<dyn Fn(P)>,
}

impl Kind {
    pub fn retained_bindings(
        &self,
        composing: Memo<bool>,
        read: impl Fn() -> Option<Vec<BindingView>> + 'static,
    ) -> Signal<Vec<BindingView>> {
        if perf::enabled() || crate::memory::enabled() {
            // One reporter per window keeps process-wide counters from multiplying.
            set_interval(Duration::from_secs(5), || {
                if perf::enabled() {
                    perf::report();
                }
                if let Some(stats) = crate::memory::snapshot() {
                    eprintln!("terminal-memory {stats:?}");
                }
            });
        }
        count(Counter::SceneRender);
        let bindings = signal_with(Vec::new(), SignalEquals::Never);
        set_interval(Duration::from_millis(16), move || {
            count(Counter::BindingsTick);
            if <TerminalDock as RetainedContent>::can_reclaim(composing.get_untracked())
                && let Some(next) = read()
                && bindings.with_untracked(|old| old != &next)
            {
                bindings.set(next);
            }
        });
        bindings
    }

    /// One leaf, one retained observation, and one set of host effects for the binding.
    pub fn retained_body<P: Clone + 'static>(
        &self,
        binding: BindingView,
        configure: impl FnOnce(TerminalLeaf) -> TerminalLeaf,
        host: RetainedTerminalHost<P>,
    ) -> impl Fn() -> AnyElement + 'static {
        let request = binding.request;
        let workspace = binding.scope.workspace().clone();
        let agent_kind = binding
            .agent_intent
            .as_ref()
            .and_then(|intent| intent.kind());
        let leaf = configure(TerminalLeaf::new(
            binding.controller,
            binding.scope,
            binding.opener,
        ))
        .with_external_confirmation()
        .with_external_input_recovery();
        let (title, agent, program_status) = terminal_tab_metadata(leaf.clone(), None);
        (host.recovery)(terminal_input_recovery(leaf.clone(), None));
        let copy = host.copy;
        let translations = Rc::new(move |message| {
            copy.with(|i18n| localize_terminal_page_text(&mut i18n.borrow_mut(), message))
        });
        (host.publish)(TabProjection {
            request,
            workspace,
            actions: terminal_actions(leaf.clone(), None, translations.clone()),
            state: terminal_tab_state(leaf.clone(), None, translations.clone()),
            agent_kind,
            agent,
            title,
            program_status: Some(program_status),
        });
        let clean_exit = terminal_clean_exit(leaf.clone(), None);
        let retired = Cell::new(false);
        effect(move || {
            if retired.get() || !clean_exit.get() {
                return;
            }
            let Some(placement) = host.placement.get_untracked() else {
                return;
            };
            retired.set(true);
            (host.close_settled)(placement);
        });
        move || terminal_body(leaf.clone(), None, translations.clone()).into_element()
    }
}
