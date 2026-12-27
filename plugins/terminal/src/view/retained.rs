//! Terminal projections and lifecycle effects for a retained native mount.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use morino_plugin_sdk::i18n::I18n;
use nsh_core::prelude::*;

use super::{
    Kind, TabProjection, TerminalInputRecovery, TerminalLeaf, body::terminal_tab_metadata,
    localize_terminal_page_text, terminal_actions, terminal_body, terminal_clean_exit,
    terminal_input_recovery, terminal_tab_state,
};
use crate::binding::BindingView;

mod recovery;

pub struct RetainedTerminalHost<P> {
    pub copy: ReadSignal<Rc<RefCell<I18n>>>,
    pub recovery: Box<dyn FnOnce(TerminalInputRecovery)>,
    pub publish: Box<dyn FnOnce(TabProjection)>,
    pub placement: Memo<Option<P>>,
    pub close_settled: Box<dyn Fn(P)>,
}

impl Kind {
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
