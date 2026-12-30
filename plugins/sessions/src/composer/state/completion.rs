//! Slash/file completion state sync, file search dispatch, and completion acceptance.

use std::time::Duration;

use nsh_core::prelude::*;

use super::{
    Composer,
    types::{FileSearchState, file_search_state_from_result},
};
use super::super::{
    binding::Binding,
    completion::{Completion, FileSearchView, Insertion, Intent, Scope},
    edits::propose_insertion,
    protocol::{CompletionEvent, CompletionPolicy},
};

impl Composer {
    fn completion_scope(&self) -> Option<Scope> {
        let row = self.current.get()?;
        let (source, mut snapshot, adopted) =
            self.binding.with(Binding::latest_adopted_snapshot)?;
        if Some(&row.key) != source.key.as_ref()
            || row.composer.slot != source.slot
            || row.composer.binding != source.binding
            || row.composer.restoration != source.restoration
            || row.session_settings.agent_switch_pending
            || self.local_agent_switch_pending()
            || self.composing.get()
            || !self.binding.with(|binding| binding.ready(&source))
        {
            return None;
        }
        snapshot.editable &= row.composer.editable;
        Some(Scope {
            request: self.model.with(|model| model.request()),
            source,
            snapshot,
            adopted,
            target: row.completion.target.clone(),
        })
    }

    pub(super) fn sync_completion(&self) {
        let scope = self.completion_scope();
        let view = self
            .current
            .get()
            .map(|row| row.completion.clone())
            .unwrap_or_default();
        let file_state = self.file_search.get();
        let workspace = scope
            .as_ref()
            .and_then(|s| s.source.key.as_ref())
            .map(|key| key.workspace.clone());
        let active_files = scope
            .as_ref()
            .filter(|s| {
                file_state.request == s.request
                    && file_state.workspace.is_some()
                    && file_state.workspace == workspace
            })
            .map(|_| &file_state.view);
        let mut completion = self.completion.get_untracked();
        completion.set_blocked(
            self.edits.with(|edits| !edits.is_empty())
                || self.binding_acks.with(|acks| !acks.is_empty()),
        );
        self.model.with_untracked(|model| {
            for row in model.sessions() {
                completion.acknowledge_discovery(
                    model.request(),
                    &row.key,
                    row.completion.submission,
                );
            }
        });
        let outcome = completion.sync_with_files(scope.clone(), &view, active_files);
        if outcome.discover_commands
            && let Some((request, intent)) = completion.discovery()
            && let Some(port) = &self.port
            && let Err(error) = port.discover_commands(request, intent)
        {
            completion.refuse_admission(error);
        }
        if let Some(query) = outcome.search_files {
            if let (Some(scope), Some(workspace), Some(port)) = (scope, workspace, &self.port) {
                let already_dispatched =
                    self.file_search_dispatched
                        .borrow()
                        .as_ref()
                        .is_some_and(|(req, ws, q, _)| {
                            *req == scope.request && ws == &workspace && q == &query
                        });
                if !already_dispatched {
                    if let Some(previous) = self.file_search_task.borrow_mut().take() {
                        previous.cancel();
                    }
                    let seq = self.file_search_seq.get().wrapping_add(1);
                    untracked(|| self.file_search_seq.set(seq));
                    *self.file_search_dispatched.borrow_mut() =
                        Some((scope.request, workspace.clone(), query.clone(), seq));
                    match port.search_workspace_files(
                        scope.request,
                        workspace.clone(),
                        query.clone(),
                        24,
                    ) {
                        Ok(ticket) => {
                            if let Some(result) = ticket.poll() {
                                let next_state = file_search_state_from_result(
                                    scope.request,
                                    workspace,
                                    query,
                                    result,
                                );
                                untracked(|| self.file_search.set(next_state.clone()));
                                let _ = completion.sync_with_files(
                                    Some(scope),
                                    &view,
                                    Some(&next_state.view),
                                );
                            } else {
                                let file_search = self.file_search;
                                let dispatched = self.file_search_dispatched.clone();
                                let req = scope.request;
                                // Spawn under the composer's long-lived owner, NOT the
                                // transient effect owner, so unrelated effect re-runs
                                // (e.g. EditAck arriving right after typing `@`) never
                                // cancel the in-flight file search polling task.
                                let task = self.file_search_owner.run(|| {
                                    spawn(async move {
                                        loop {
                                            let still_current = dispatched
                                                .borrow()
                                                .as_ref()
                                                .is_some_and(|(_, _, _, current)| *current == seq);
                                            if !still_current {
                                                return;
                                            }
                                            if let Some(result) = ticket.poll() {
                                                let next_state = file_search_state_from_result(
                                                    req, workspace, query, result,
                                                );
                                                let _ = file_search.try_set(next_state);
                                                return;
                                            }
                                            nsh_core::element::timer(Duration::from_millis(15))
                                                .await;
                                        }
                                    })
                                });
                                *self.file_search_task.borrow_mut() = Some(task);
                            }
                        }
                        Err(error) => {
                            let next_state = FileSearchState {
                                request: scope.request,
                                workspace: Some(workspace),
                                view: FileSearchView {
                                    query: Some(query),
                                    matches: Default::default(),
                                    error: Some(error),
                                },
                            };
                            untracked(|| self.file_search.set(next_state));
                        }
                    }
                }
            }
        } else if !completion.has_file_query() {
            self.file_search_dispatched.borrow_mut().take();
            if let Some(previous) = self.file_search_task.borrow_mut().take() {
                previous.cancel();
            }
            if file_state != FileSearchState::default() {
                untracked(|| self.file_search.set(FileSearchState::default()));
            }
        }
        if completion != self.completion.get_untracked() {
            untracked(|| self.completion.set(completion));
        }
    }

    pub fn completion_policy(&self) -> Option<CompletionPolicy> {
        self.binding.with(|binding| {
            self.completion
                .with(|completion| completion.policy(binding))
        })
    }

    pub fn completion_rows(&self) -> Vec<Intent> {
        self.completion.with(Completion::rows)
    }

    pub fn completion_selected(&self, intent: &Intent) -> bool {
        self.completion
            .with(|completion| completion.selected(intent))
    }

    pub fn completion_accept_disabled(&self) -> bool {
        self.completion.with(Completion::is_blocked)
    }

    pub fn completion_warning(&self) -> String {
        self.completion
            .with(|completion| completion.warning.clone())
    }

    pub fn completion_retry_scope(&self) -> Option<Scope> {
        self.completion.with(Completion::retry_scope)
    }

    pub fn retry_command_discovery(&self, scope: &Scope) {
        self.sync_completion();
        let mut completion = self.completion.get_untracked();
        if !completion.retry_matches(scope) {
            return;
        }
        if let Some((request, intent)) = completion.discovery()
            && let Some(port) = &self.port
        {
            completion.retry = false;
            completion.refusal = None;
            if let Err(error) = port.discover_commands(request, intent) {
                completion.refuse_admission(error);
            }
        }
        self.completion.set(completion);
    }

    pub fn completion_key(&self, event: &CompletionEvent) {
        batch(|| {
            self.sync_completion();
            let mut completion = self.completion.get_untracked();
            let insertion = if self.completion_policy().as_ref() == Some(&event.policy) {
                completion.key(event)
            } else {
                None
            };
            self.completion.set(completion);
            if let Some(insertion) = insertion {
                self.insert_completion(insertion);
            }
        });
    }

    pub fn accept_completion(&self, intent: &Intent) {
        batch(|| {
            self.sync_completion();
            let mut completion = self.completion.get_untracked();
            let insertion = completion.accept(intent);
            self.completion.set(completion);
            if let Some(insertion) = insertion {
                self.insert_completion(insertion);
            }
        });
    }

    fn insert_completion(&self, insertion: Insertion) {
        let result = self.binding.with_untracked(|binding| {
            let mut next = binding.clone();
            let result = propose_insertion(
                &mut next,
                &insertion,
                &self.edits.get_untracked(),
                &self.binding_acks.get_untracked(),
            );
            (next, result)
        });
        let (next, result) = result;
        match result {
            Ok(Some(id)) => {
                self.completion.update(|completion| {
                    if let Some(insert) = &mut completion.insertion {
                        insert.proposal = Some(id);
                    }
                });
                if let Some(row) = self.current.get_untracked() {
                    self.editor_rows.update(|rows| {
                        rows.push((id, row));
                        if rows.len() > 32 {
                            rows.remove(0);
                        }
                    });
                }
                self.native_request.set(next.output.clone());
                self.binding.set(next);
            }
            result => {
                self.completion
                    .update(|completion| completion.insertion = None);
                if let Err(error) = result {
                    self.model.update(|model| model.set_error(error));
                }
            }
        }
    }
}
