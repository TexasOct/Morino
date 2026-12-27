//! Shared panel and window close custody queue on `SurfaceCore`.

use morino_i18n::message::UiText;
use morino_ui_surface::{
    frame::{
        CloseOutcome, ClosePhase,
        close::{CloseDecision, ClosePrompt},
    },
    plugin::HostCommand,
};

use super::{
    SurfaceCore,
    types::{
        CloseCommand, CoreCloseEntry, CoreClosePromptItem, CoreCloseSnapshot, SurfaceViewState,
    },
};

impl SurfaceCore {
    pub(super) fn prompt_view(
        &self,
        prompt: &ClosePrompt,
    ) -> (
        String,
        Option<String>,
        String,
        String,
        Vec<CoreClosePromptItem>,
    ) {
        (
            self.render_text(&prompt.title),
            prompt
                .detail
                .as_ref()
                .map(|detail| self.render_text(detail)),
            self.render_text(&prompt.confirm_label),
            self.render_text(&prompt.cancel_label),
            prompt
                .items
                .iter()
                .map(|item| CoreClosePromptItem {
                    label: self.render_text(&item.label),
                    weight: item.weight,
                })
                .collect(),
        )
    }

    pub(super) fn close_snapshot(
        &self,
        state: &morino_ui_surface::frame::FrameState,
        view: &SurfaceViewState,
    ) -> CoreCloseSnapshot {
        let queue = state.close_queue();
        let summary = queue.summary();
        let summary_fields = summary.as_ref().map(|prompt| self.prompt_view(prompt));
        let entries = queue
            .entries()
            .iter()
            .map(|entry| {
                let panel = view.panels.get(&entry.target.resource);
                let panel_id = panel
                    .map(|panel| panel.id.clone())
                    .unwrap_or_else(|| entry.target.resource.to_string());
                let (title, detail, confirm_label, cancel_label, items) = entry
                    .prompt
                    .as_ref()
                    .map(|prompt| self.prompt_view(prompt))
                    .unwrap_or_else(|| {
                        (
                            String::new(),
                            None,
                            String::new(),
                            String::new(),
                            Vec::new(),
                        )
                    });
                CoreCloseEntry {
                    id: entry.id.to_string(),
                    panel_id,
                    resource_key: entry.target.resource.to_string(),
                    kind: entry.target.resource.kind.to_owned(),
                    weight: entry.weight,
                    phase: match entry.phase {
                        ClosePhase::AwaitingConfirmation => "awaiting".to_owned(),
                        ClosePhase::Running => "running".to_owned(),
                        ClosePhase::Closed => "closed".to_owned(),
                        ClosePhase::Cancelled => "cancelled".to_owned(),
                        ClosePhase::Failed(_) => "failed".to_owned(),
                    },
                    needs_decision: entry.job.as_ref().is_some_and(|job| job.needs_decision()),
                    remove_panel: entry.removes_panel(),
                    title,
                    detail,
                    confirm_label,
                    cancel_label,
                    items,
                }
            })
            .collect::<Vec<_>>();
        let (title, detail, confirm_label, cancel_label, items) =
            summary_fields.unwrap_or_else(|| {
                (
                    String::new(),
                    None,
                    String::new(),
                    String::new(),
                    Vec::new(),
                )
            });
        CoreCloseSnapshot {
            pending: queue.pending() > 0,
            awaiting: queue
                .entries()
                .iter()
                .any(|entry| entry.phase == ClosePhase::AwaitingConfirmation),
            needs_decision: queue.entries().iter().any(|entry| {
                entry.phase == ClosePhase::AwaitingConfirmation
                    && entry.job.as_ref().is_some_and(|job| job.needs_decision())
            }),
            title,
            detail,
            confirm_label,
            cancel_label,
            items,
            entries,
        }
    }

    /// Ask the shared close queue to close one panel by its projected id.
    pub(crate) fn request_close_panel(&self, panel_id: &str) -> bool {
        let Some(resource) = self.resolve_panel(panel_id) else {
            return false;
        };
        let result = {
            let mut frame = self.frame.borrow_mut();
            frame.state_mut().request_close_resource(&resource).is_ok()
        };
        self.bump_revision();
        result
    }

    /// Confirm every awaiting close job in the shared close queue.
    pub(crate) fn confirm_close(&self) -> bool {
        let result = {
            let mut frame = self.frame.borrow_mut();
            let state = frame.state_mut();
            if state.close_queue().summary().is_none() {
                false
            } else {
                let errors = state.close_errors().len();
                state.confirm_close();
                if state.close_errors().len() > errors {
                    self.window_close_cancelled.set(true);
                }
                true
            }
        };
        self.finish_window_close();
        self.bump_revision();
        result
    }

    /// Answer a save/discard/keep-open close decision.
    pub(crate) fn decide_close(&self, decision: CloseDecision) -> bool {
        let result = {
            let mut frame = self.frame.borrow_mut();
            let state = frame.state_mut();
            if state.close_queue().summary().is_none() {
                false
            } else {
                let errors = state.close_errors().len();
                state.decide_close(decision);
                if state.close_errors().len() > errors {
                    self.window_close_cancelled.set(true);
                }
                true
            }
        };
        self.finish_window_close();
        self.bump_revision();
        result
    }

    /// Cancel every pending close request.
    pub(crate) fn cancel_close(&self) -> bool {
        if self.window_close_pending.get() {
            self.window_close_cancelled.set(true);
        }
        let result = {
            let mut frame = self.frame.borrow_mut();
            let state = frame.state_mut();
            if state.close_queue().pending() > 0 {
                state.cancel_close();
                true
            } else {
                false
            }
        };
        self.finish_window_close();
        self.bump_revision();
        result
    }

    fn finish_window_close(&self) {
        if !self.window_close_pending.get() {
            return;
        }
        let pending = self.frame.borrow().state().close_queue().pending();
        if pending > 0 {
            return;
        }
        self.window_close_pending.set(false);
        self.window_close_result
            .set(if self.window_close_cancelled.get() {
                -1
            } else {
                1
            });
        self.window_close_cancelled.set(false);
        self.bump_revision();
    }

    /// Queues the shared Rust window-close confirmation.
    /// Returns 2 = proceed immediately, 1 = queued, 0 = rejected/busy.
    pub(crate) fn request_window_close(&self, kind: &str) -> i32 {
        let keys = {
            let frame = self.frame.borrow();
            let state = frame.state();
            if self.window_close_pending.get() || state.close_queue().pending() > 0 {
                return 0;
            }
            state
                .instances()
                .filter(|instance| {
                    instance.instance.close_kind()
                        != morino_ui_surface::frame::close::CloseKind::Direct
                })
                .map(|instance| instance.key.clone())
                .collect::<Vec<_>>()
        };
        if keys.is_empty() {
            return 2;
        }
        let (title, detail, confirm) = match kind {
            "quitClient" => (
                morino_i18n::message::MessageId::WindowConfirmQuitTitle,
                morino_i18n::message::MessageId::WindowConfirmQuitDetail,
                morino_i18n::message::MessageId::WindowConfirmQuitAction,
            ),
            "quitService" => (
                morino_i18n::message::MessageId::WindowConfirmQuitServiceTitle,
                morino_i18n::message::MessageId::WindowConfirmQuitServiceDetail,
                morino_i18n::message::MessageId::WindowConfirmQuitServiceAction,
            ),
            _ => (
                morino_i18n::message::MessageId::WindowConfirmCloseTitle,
                morino_i18n::message::MessageId::WindowConfirmCloseDetail,
                morino_i18n::message::MessageId::WindowConfirmCloseAction,
            ),
        };
        let prompt = ClosePrompt::new(
            UiText::message(title),
            UiText::message(confirm),
            UiText::message(morino_i18n::message::MessageId::CommonCancel),
        )
        .with_detail(UiText::message(detail));
        let result = {
            let mut frame = self.frame.borrow_mut();
            let state = frame.state_mut();
            let result = state.request_window_close_many(&keys, prompt);
            if result.is_ok() {
                state.sync_facts();
            }
            result
        };
        if result.is_err() {
            return 0;
        }
        self.window_close_pending.set(true);
        self.window_close_cancelled.set(false);
        self.window_close_result.set(0);
        self.bump_revision();
        1
    }

    /// Whether a window-close confirmation is already pending in the shared queue.
    pub(crate) fn window_close_busy(&self) -> bool {
        self.window_close_pending.get() || self.frame.borrow().state().close_queue().pending() > 0
    }

    /// Takes the settled window-close result: 0 none, 1 proceed, -1 cancel.
    pub(crate) fn take_window_close_result(&self) -> i32 {
        let result = self.window_close_result.get();
        self.window_close_result.set(0);
        result
    }

    pub(crate) fn poll_close_jobs(&self) {
        let outcomes = {
            let mut frame = self.frame.borrow_mut();
            let state = frame.state_mut();
            let outcomes = state.poll_close();
            if !outcomes.is_empty() {
                state.sync_facts();
            }
            outcomes
        };
        if self.window_close_pending.get()
            && outcomes.iter().any(|outcome| {
                matches!(
                    outcome,
                    CloseOutcome::Cancelled(_) | CloseOutcome::Failed(_, _)
                )
            })
        {
            self.window_close_cancelled.set(true);
        }
        if !outcomes.is_empty() {
            self.bump_revision();
            let _ = self.bump_frame_revision();
            self.persist_live_layout();
        }
        self.finish_window_close();
        if outcomes.is_empty() {
            return;
        }
        for outcome in outcomes {
            if let CloseOutcome::Failed(_, message) = outcome {
                let sink = self.frame.borrow().state().command_sink();
                sink(HostCommand::ShowToast {
                    message: UiText::verbatim(message),
                    level: morino_ui_kit::design::FeedbackLevel::Error,
                });
            }
        }
    }

    pub(crate) fn queue_close_command(
        &self,
        action: &str,
        panel_id: Option<&str>,
        kind: Option<&str>,
        decision: Option<CloseDecision>,
    ) -> bool {
        let command = match action {
            "request_panel" => {
                let Some(panel_id) = panel_id else {
                    return false;
                };
                if !self
                    .view_state
                    .borrow()
                    .panels
                    .values()
                    .any(|panel| panel.id == panel_id)
                {
                    return false;
                }
                CloseCommand::RequestPanel(panel_id.to_owned())
            }
            "request_window" => {
                CloseCommand::RequestWindow(kind.unwrap_or("closeWindow").to_owned())
            }
            "confirm" => CloseCommand::Confirm,
            "decide" => CloseCommand::Decide(decision.unwrap_or(CloseDecision::Save)),
            "cancel" => CloseCommand::Cancel,
            _ => return false,
        };
        self.pending_close_commands.borrow_mut().push(command);
        true
    }

    pub(super) fn process_close_commands(&self) {
        let commands = std::mem::take(&mut *self.pending_close_commands.borrow_mut());
        for command in commands {
            match command {
                CloseCommand::RequestPanel(panel_id) => {
                    self.request_close_panel(&panel_id);
                }
                CloseCommand::RequestWindow(kind) => {
                    let result = self.request_window_close(&kind);
                    if result == 2 {
                        self.window_close_result.set(1);
                        self.bump_revision();
                    } else if result == 0 {
                        self.window_close_result.set(-1);
                        self.bump_revision();
                    }
                }
                CloseCommand::Confirm => {
                    self.confirm_close();
                }
                CloseCommand::Decide(decision) => {
                    self.decide_close(decision);
                }
                CloseCommand::Cancel => {
                    self.cancel_close();
                }
            }
        }
    }
}
