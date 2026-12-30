//! Pure projection from Rust session/composer/transcript state into camelCase DTOs.

use std::collections::{HashMap, HashSet};

use base64::Engine as _;
use morino_api::{
    SessionKey, WorkspaceKey,
    commands::PromptMode,
    snapshots::{SettingConnection, SettingControl},
};
use morino_domain::{
    ActivityState, RuntimeState,
    session::{
        message::ExtensionMethod,
        permission::PermissionOptionKind,
        queue::QueuePauseReason,
        subagents::{SubagentNodeKind, SubagentState, observation::ObservationFreshness},
    },
};
use morino_plugin_sdk::i18n::{format::SystemTimeZone, message::UiText};
use morino_ui_kit::{design::FeedbackLevel, style::StatusLight};
use morino_ui_surface::plugin::{HostAgentsCache, WorkspaceVcsService};
use morino_ui_text::native::ReadingKind;
use morino_wire::host_agents::WireHostAgentsSnapshot;

use super::{BridgeRuntime, types::*};
use crate::{
    composer::state::Composer,
    controller::{AttachmentContent, SettingsView},
    message::{
        rows::{ActivityVisual, RowId, RowPresentation, Section, TranscriptRow},
        work_time,
    },
    reading::{history::HistoryLoad as WorkerHistoryLoad, row::SessionRow},
    subagents::{model as subagent_model, view_model::SubagentsView},
    window::{identity, tab::SessionTab},
};

fn render_text(rt: &BridgeRuntime, text: &UiText) -> String {
    if let Some(locale) = *rt.binding.locale.borrow() {
        locale.with_untracked(|i18n| i18n.borrow_mut().render(text))
    } else {
        match text {
            UiText::Verbatim(s) => s.to_string(),
            _ => String::new(),
        }
    }
}

fn status_light_name(status: StatusLight) -> &'static str {
    match status {
        StatusLight::Normal => "idle",
        StatusLight::Running => "running",
        StatusLight::Done => "done",
        StatusLight::Error => "error",
    }
}

fn runtime_state_name(state: &RuntimeState) -> &'static str {
    match state {
        RuntimeState::Dormant => "dormant",
        RuntimeState::Starting => "starting",
        RuntimeState::Running => "running",
        RuntimeState::Idle => "idle",
        RuntimeState::WaitingForInput => "waitingForInput",
        RuntimeState::Retrying => "retrying",
        RuntimeState::Compacting => "compacting",
        RuntimeState::Stopping => "stopping",
        RuntimeState::Crashed { .. } => "crashed",
    }
}

fn is_running_state(state: &RuntimeState) -> bool {
    matches!(
        state,
        RuntimeState::Running
            | RuntimeState::Starting
            | RuntimeState::Compacting
            | RuntimeState::Retrying
            | RuntimeState::Stopping
    )
}

fn vcs_summary(rt: &BridgeRuntime, workspace: Option<&WorkspaceKey>) -> Option<VcsSummaryDto> {
    let ws = workspace?;
    let vcs = rt.services.service::<WorkspaceVcsService>()?;
    let summary = vcs.0.summary_for(ws)?;
    let worktree = summary.linked_worktree.then(|| {
        summary
            .worktree
            .file_name()
            .unwrap_or(summary.worktree.as_os_str())
            .to_string_lossy()
            .into_owned()
    });
    Some(VcsSummaryDto {
        branch: summary.branch,
        worktree,
        linked_worktree: summary.linked_worktree,
    })
}

fn format_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn format_section_key(key: (RowId, Option<u64>, usize, usize)) -> String {
    let src = key
        .1
        .map(|s| s.to_string())
        .unwrap_or_else(|| "none".to_owned());
    format!("{}:{src}:{}:{}", key.0.key_string(), key.2, key.3)
}

fn project_reply_copy_map(rows: &[TranscriptRow]) -> HashMap<RowId, String> {
    let mut out = HashMap::new();
    let mut buf: Vec<String> = Vec::new();
    let mut fallback: Option<RowId> = None;
    for row in rows {
        if row.work_footer || row.presentation == RowPresentation::User {
            let owner = if row.work_footer {
                Some(row.id)
            } else {
                fallback
            };
            if let Some(owner) = owner.filter(|_| !buf.is_empty()) {
                out.insert(owner, buf.join("\n\n"));
            }
            buf.clear();
            fallback = None;
            continue;
        }
        if row.presentation == RowPresentation::Assistant {
            if row.sections.iter().any(|s| !s.text.trim().is_empty()) {
                fallback = Some(row.id);
            }
            for section in &row.sections {
                if !section.text.trim().is_empty() {
                    buf.push(section.text.to_string());
                }
            }
        }
    }
    if let Some(owner) = fallback.filter(|_| !buf.is_empty()) {
        out.insert(owner, buf.join("\n\n"));
    }
    out
}

pub(crate) fn project_section(section: &Section) -> SectionDto {
    let presentation = match section.presentation {
        crate::message::rows::SectionPresentation::Body => "body",
        crate::message::rows::SectionPresentation::Inset => "inset",
        crate::message::rows::SectionPresentation::Code => "code",
    };
    let (kind, code_language) = match &section.kind {
        ReadingKind::Plain => ("plain", None),
        ReadingKind::Markdown => ("markdown", None),
        ReadingKind::Terminal => ("terminal", None),
        ReadingKind::Code(lang) => ("code", lang.clone()),
    };
    let formatted = section.formatted_display().map(|v| v.into_owned());
    SectionDto {
        key: format_section_key(section.key),
        presentation: presentation.to_owned(),
        streaming: section.streaming,
        label: section.label.clone(),
        text: section.text.to_string(),
        kind: kind.to_owned(),
        code_language,
        formatted,
        has_image: section.image.is_some(),
        image_label: section.image.as_ref().map(|_| section.label.clone()),
        image_mime: section
            .image
            .as_ref()
            .map(|img| img.format().mime_type().to_owned()),
        file: section.file.as_ref().map(|file| PromptFileDto {
            name: file.name.clone(),
            text: file.text.to_string(),
        }),
    }
}

pub(crate) fn project_transcript_rows(rows: &[TranscriptRow]) -> Vec<TranscriptRowDto> {
    let reply_copies = project_reply_copy_map(rows);
    let user_flags: Vec<bool> = rows
        .iter()
        .map(|r| r.presentation == RowPresentation::User)
        .collect();
    rows.iter()
        .enumerate()
        .map(|(idx, row)| {
            let turn_break_after = idx + 1 < rows.len() && user_flags[idx] != user_flags[idx + 1];
            project_transcript_row(row, turn_break_after, reply_copies.get(&row.id).cloned())
        })
        .collect()
}

fn project_transcript_row(
    row: &TranscriptRow,
    turn_break_after: bool,
    reply_copy_text: Option<String>,
) -> TranscriptRowDto {
    let presentation = match row.presentation {
        RowPresentation::User => "user",
        RowPresentation::Assistant => "assistant",
        RowPresentation::Inset => "inset",
        RowPresentation::Notice => "notice",
    };
    let activity_visual = match row.activity_visual {
        ActivityVisual::Other => "other",
        ActivityVisual::Notice => "notice",
        ActivityVisual::DiagnosticReport => "diagnosticReport",
        ActivityVisual::Tool => "tool",
        ActivityVisual::Thinking => "thinking",
        ActivityVisual::Code => "code",
        ActivityVisual::Group => "group",
    };
    let activity_state = row.activity_state.map(|state| match state {
        ActivityState::Queued => "queued",
        ActivityState::Running => "running",
        ActivityState::WaitingForInput => "waitingForInput",
        ActivityState::Succeeded => "succeeded",
        ActivityState::Failed => "failed",
        ActivityState::Cancelled => "cancelled",
        ActivityState::Interrupted => "interrupted",
    });
    let alert_tone = row.alert.map(|tone| match tone {
        FeedbackLevel::Info => "info",
        FeedbackLevel::Warning => "warning",
        FeedbackLevel::Error => "error",
    });
    let sent_at_text = row
        .sent_at
        .and_then(|sent_at| sent_at.local_hhmm(&SystemTimeZone));
    let execution_duration_text = row.execution_duration.map(work_time::duration_text);
    let reply_timestamp = if reply_copy_text.is_some() {
        sent_at_text.clone()
    } else {
        None
    };
    TranscriptRowDto {
        id: row.id.key_string(),
        presentation: presentation.to_owned(),
        activity_visual: activity_visual.to_owned(),
        activity_state: activity_state.map(str::to_owned),
        alert_tone: alert_tone.map(str::to_owned),
        group: row.group,
        disclosure: row.disclosure,
        expandable: row.expandable,
        error: row.error,
        repeat_count: row.repeat_count,
        title: row.title.clone(),
        summary: row.summary.clone(),
        status: row.status.clone(),
        activity_status: row.activity_status.clone(),
        accessibility_label: row.accessibility_label.clone(),
        sent_at_text,
        work_started_at_ms: row
            .work_started_at
            .map(|started| started.elapsed().as_millis() as u64),
        work_footer: row.work_footer,
        execution_duration_text,
        turn_break_after,
        reply_copy_text,
        reply_timestamp,
        sections: row.sections.iter().map(project_section).collect(),
        children: row
            .children
            .iter()
            .map(|child| project_transcript_row(child, false, None))
            .collect(),
        status_is_activity: row.status_is_activity,
        status_only: row.status_only,
        compact_info: row.compact_info,
        command_group: row.command_group,
        delivery_state: match row.delivery_state {
            None => "confirmed",
            Some(crate::message::rows::RowDeliveryState::Sending) => "sending",
            Some(crate::message::rows::RowDeliveryState::Failed) => "failed",
            Some(crate::message::rows::RowDeliveryState::UnknownOutcome) => "unknown",
        }
        .to_owned(),
        delivery_error: row.delivery_error.clone(),
        client_message_id: row.client_message_id.clone(),
        local_created_at_ms: row.local_created_at_ms,
    }
}

pub(crate) fn project_workspace_snapshot(rt: &BridgeRuntime) -> WorkspaceSessionsSnapshotDto {
    let scope = rt.binding.scope.get_untracked();
    let workspace = scope.workspace.clone();
    let has_workspace = workspace.is_some();
    let has_service = scope.service.is_some();
    let copy = *rt.binding.locale.borrow();
    let rename_status = rt.binding.naming.status_dto();

    let (sessions, creating) = rt.binding.window.store.with_untracked(|store| {
        let creating = store.creating.is_some();
        let mut items: Vec<SidebarSessionDto> = store
            .rows
            .iter()
            .filter(|row| workspace.as_ref().is_none_or(|ws| &row.key.workspace == ws))
            .map(|row| {
                let tab = SessionTab {
                    facts: store.tab_facts(&row.key, None),
                    state: Some(row.state.clone()),
                    copy,
                };
                let status = rt
                    .binding
                    .activity
                    .try_with(|sig| sig.with_untracked(|ledger| ledger.indicator(&row.key).status))
                    .unwrap_or(StatusLight::Normal);
                let session_key_json = serde_json::to_string(&row.key).unwrap_or_default();
                let last_activity_ms = store
                    .session_tabs
                    .get(&row.key)
                    .and_then(|facts| facts.last_activity)
                    .map(|secs| secs.saturating_mul(1000));
                let attention = !row.permissions.is_empty()
                    || row.extension.is_some()
                    || matches!(row.state, RuntimeState::WaitingForInput);
                let close_kind = match tab.close_kind() {
                    morino_ui_surface::frame::close::CloseKind::Direct => "direct",
                    morino_ui_surface::frame::close::CloseKind::Confirm(_) => "confirm",
                    morino_ui_surface::frame::close::CloseKind::Decide(_) => "decide",
                };
                SidebarSessionDto {
                    agent_mark_key: tab.agent().map(|mark| mark.key.to_owned()),
                    session_key_json,
                    resource_key: identity::resource(&row.key).key,
                    title: tab.title(),
                    status_light: status_light_name(status).to_owned(),
                    attention,
                    unread: store
                        .session_tabs
                        .get(&row.key)
                        .is_some_and(|facts| facts.unread),
                    running: is_running_state(&row.state),
                    can_rename: has_service && row.incarnation.is_some(),
                    close_kind: close_kind.to_owned(),
                    last_activity_ms,
                }
            })
            .collect();
        items.sort_by(|a, b| {
            b.attention
                .cmp(&a.attention)
                .then_with(|| b.running.cmp(&a.running))
                .then_with(|| b.last_activity_ms.cmp(&a.last_activity_ms))
        });
        (items, creating)
    });

    let create_disabled = rt.binding.handle.is_none()
        || !has_workspace
        || !has_service
        || rt.binding.drafts.busy.get_untracked()
        || rt.binding.awaiting_create.get_untracked().is_some()
        || creating;

    WorkspaceSessionsSnapshotDto {
        connected: has_service,
        has_workspace,
        has_service,
        workspace_key: workspace
            .as_ref()
            .and_then(|ws| serde_json::to_string(ws).ok()),
        create_disabled,
        sessions,
        vcs: vcs_summary(rt, workspace.as_ref()),
        rename_status,
    }
}

fn project_setting_control(control: &SettingControl) -> SettingControlDto {
    SettingControlDto {
        value: control.value.clone(),
        description: control.description.clone(),
        enabled: control.enabled,
        loading: control.loading,
        error: control.error.clone(),
        choices: control
            .choices
            .iter()
            .map(|c| SettingChoiceDto {
                id: c.id.clone(),
                label: c.label.clone(),
                description: c.description.clone(),
                tooltip: c.tooltip.clone(),
                group: c.group.clone(),
                selected: c.selected,
                enabled: c.enabled,
            })
            .collect(),
    }
}

fn project_connect(conn: &SettingConnection) -> ConnectControlDto {
    ConnectControlDto {
        enabled: conn.enabled,
        loading: conn.loading,
        error: conn.error.clone(),
    }
}

fn active_host_agents(rt: &BridgeRuntime) -> Option<WireHostAgentsSnapshot> {
    let service = rt.binding.scope.get_untracked().service?;
    let cache = rt.services.service::<HostAgentsCache>()?;
    let raw = cache.get_untracked(service.backend.as_str())?;
    serde_json::from_value(raw).ok()
}

pub(crate) fn project_selectors(
    rt: &BridgeRuntime,
    settings: &SettingsView,
) -> SelectorsSnapshotDto {
    let agents_snapshot = active_host_agents(rt);
    let agent = settings.agent.as_ref().map(|control| {
        let mut dto = project_setting_control(control);
        if let Some(snapshot) = agents_snapshot.as_ref() {
            dto.choices.retain(|choice| {
                if choice.selected {
                    return true;
                }
                let id = choice
                    .id
                    .strip_prefix("session-agent-option-")
                    .unwrap_or(&choice.id);
                !snapshot
                    .session_agents
                    .iter()
                    .any(|agent| agent.id == id && !agent.enabled)
            });
        }
        dto
    });
    let has_service = rt.binding.scope.get_untracked().service.is_some();
    SelectorsSnapshotDto {
        agent,
        model: settings.model.as_ref().map(project_setting_control),
        thinking: settings.thinking.as_ref().map(project_setting_control),
        options: settings.options.as_ref().map(project_setting_control),
        connect: has_service
            .then(|| settings.connect.as_ref().map(project_connect))
            .flatten(),
        enabled: has_service && settings.enabled,
        agent_switch_pending: settings.agent_switch_pending,
        status: settings.status.clone(),
    }
}

fn pause_reason_name(reason: Option<QueuePauseReason>) -> Option<String> {
    reason.map(|r| {
        match r {
            QueuePauseReason::TurnFailed => "turnFailed",
            QueuePauseReason::SettingsChanged => "settingsChanged",
            QueuePauseReason::Cancelled => "cancelled",
            QueuePauseReason::InputRefused => "inputRefused",
            QueuePauseReason::Stopped => "stopped",
        }
        .to_owned()
    })
}

fn project_composer(
    rt: &BridgeRuntime,
    row: &SessionRow,
    composer: &Composer,
) -> ComposerSnapshotDto {
    let queue_mode = match row.composer.mode {
        Some(PromptMode::Steer) => "steer",
        Some(PromptMode::FollowUp) => "followUp",
        _ => "prompt",
    };
    let proposal_json = composer
        .editor_proposal()
        .and_then(|p| serde_json::to_string(&p).ok());
    let completion_policy_json = composer
        .completion_policy()
        .and_then(|p| serde_json::to_string(&p).ok());
    let placeholder = render_text(
        rt,
        &UiText::from_ref(if queue_mode == "prompt" {
            crate::i18n::SessionsMessage::SessionComposerPlaceholder
        } else {
            crate::i18n::SessionsMessage::SessionComposerQueuePlaceholder
        }),
    );

    let attachments = row
        .composer
        .attachments
        .iter()
        .map(|att| {
            let (is_image, loading, failed_message) = match &att.content {
                AttachmentContent::Image(_) => (true, false, None),
                AttachmentContent::Text(_) => (false, false, None),
                AttachmentContent::Loading => (false, true, None),
                AttachmentContent::Failed(msg) => (false, false, Some(render_text(rt, msg))),
            };
            AttachmentDto {
                id: att.occurrence.to_string(),
                label: att.name.clone(),
                mime: att.mime_type.clone(),
                size_text: format_bytes(att.encoded_bytes),
                is_image,
                loading,
                failed_message,
                removable: row.composer.removable,
            }
        })
        .collect();

    let completion_rows = composer.completion_rows();
    let completion = (!completion_rows.is_empty()).then(|| {
        let warning = composer.completion_warning();
        CompletionDto {
            items: completion_rows
                .iter()
                .enumerate()
                .map(|(index, intent)| CompletionItemDto {
                    index: index as u32,
                    id: format!("{}:{}", intent.menu(), intent.command),
                    trigger: intent.sigil().to_string(),
                    primary_label: intent.primary_label(),
                    preview_label: intent.preview_label(),
                    description: intent.description.clone(),
                    is_directory: intent.is_directory,
                    selected: composer.completion_selected(intent),
                })
                .collect(),
            warning: (!warning.is_empty()).then_some(warning),
            accept_disabled: composer.completion_accept_disabled(),
        }
    });

    let permissions = row
        .permissions
        .iter()
        .map(|perm| PermissionPromptDto {
            request_id: perm.request.id.clone(),
            tool: perm.request.tool.clone(),
            title: perm.request.title.clone(),
            enabled: perm.enabled,
            status: perm.status.clone(),
            options: perm
                .request
                .options
                .iter()
                .map(|opt| PermissionOptionDto {
                    id: opt.id.clone(),
                    label: opt.label.clone(),
                    kind: match opt.kind {
                        PermissionOptionKind::AllowOnce => "allowOnce",
                        PermissionOptionKind::AllowAlways => "allowAlways",
                        PermissionOptionKind::RejectOnce => "rejectOnce",
                        PermissionOptionKind::RejectAlways => "rejectAlways",
                    }
                    .to_owned(),
                })
                .collect(),
        })
        .collect();

    let extension = row.extension.as_ref().map(|ext| ExtensionPromptDto {
        request_id: ext.request.id.clone(),
        version: ext.target.version.get(),
        method: match ext.request.method {
            ExtensionMethod::Select => "select",
            ExtensionMethod::Confirm => "confirm",
            ExtensionMethod::Input => "input",
            ExtensionMethod::Editor => "editor",
        }
        .to_owned(),
        title: ext.request.title.clone(),
        message: ext.request.message.clone(),
        placeholder: ext.request.placeholder.clone(),
        prefill: ext.request.prefill.clone(),
        options: ext.request.options.clone(),
        deadline_remaining_ms: ext.deadline_remaining_ms,
        enabled: ext.enabled,
        status: render_text(rt, &ext.status),
    });

    let queue_status_text = render_text(rt, &row.queue.status);
    let queue_status_level = match &row.queue.status {
        UiText::Plugin {
            plugin: "sessions",
            key,
            ..
        } if *key == crate::i18n::SessionsMessage::SessionQueueRefused.key() => "error",
        UiText::Plugin {
            plugin: "sessions",
            key,
            ..
        } if *key == crate::i18n::SessionsMessage::SessionQueueUnknown.key()
            || *key == crate::i18n::SessionsMessage::SessionQueueMalformed.key() =>
        {
            "warning"
        }
        _ => "info",
    };
    let queue = QueueSnapshotDto {
        paused: row.queue.paused,
        pause_reason: pause_reason_name(row.queue.pause_reason),
        resumable: row.queue.resumable,
        clearable: row.queue.clearable,
        busy: row.queue.busy,
        steering: row.queue.steering,
        status_text: queue_status_text,
        status_level: queue_status_level.to_owned(),
        cards: row
            .queue
            .cards
            .iter()
            .map(|card| QueueCardDto {
                id: card.item.sequence().to_string(),
                mode: match card.mode {
                    PromptMode::Prompt => "prompt",
                    PromptMode::Steer => "steer",
                    PromptMode::FollowUp => "followUp",
                }
                .to_owned(),
                text: card.text.clone(),
                image_count: card.image_count as u32,
                mutable: card.mutable,
                resume: card.resume,
                priority: card.priority,
                send_now: card.send_now,
                can_move_up: card.can_move_up,
                can_move_down: card.can_move_down,
                mutating: row.queue.mutating_item.as_ref() == Some(&card.item),
            })
            .chain(row.pending_local_queue.iter().map(|pending| QueueCardDto {
                id: pending.id.clone(),
                mode: "followUp".to_owned(),
                text: pending.text.clone(),
                image_count: pending.image_count as u32,
                mutable: false,
                resume: false,
                priority: false,
                send_now: false,
                can_move_up: false,
                can_move_down: false,
                mutating: true,
            }))
            .collect(),
    };

    let context_usage = row.composer.context_usage.map(|usage| {
        let percent = usage
            .used
            .zip(usage.window)
            .filter(|(_, window)| *window > 0)
            .map(|(used, window)| ((used as f64 / window as f64) * 100.0).clamp(0.0, 100.0));
        let tone = match percent {
            Some(p) if p >= 95.0 => "error",
            Some(p) if p >= 80.0 => "warning",
            _ => "idle",
        };
        let label = match (usage.used, usage.window) {
            (Some(used), Some(window)) => format!("{used} / {window}"),
            (Some(used), None) => format!("{used}"),
            _ => String::new(),
        };
        ContextUsageDto {
            used: usage.used,
            window: usage.window,
            percent,
            tone: tone.to_owned(),
            label,
        }
    });

    let mut notices = Vec::new();
    if let Some(failure) = composer.editor_failure() {
        notices.push(NoticeDto {
            id: format!("editor:{}:{}", row.publication(), failure),
            message: failure,
            level: "error".to_owned(),
        });
    } else if let Some(notice) = &row.composer.notice {
        let message = render_text(rt, notice);
        if !message.is_empty() {
            notices.push(NoticeDto {
                id: format!("composer:{}:{}", row.publication(), message),
                message,
                level: "warning".to_owned(),
            });
        }
    }

    let stop_clears_queue = row.queue.target.is_some()
        || !row.queue.cards.is_empty()
        || matches!(
            row.composer.mode,
            Some(PromptMode::Steer | PromptMode::FollowUp)
        );

    ComposerSnapshotDto {
        incarnation: row.incarnation,
        proposal_json,
        completion_policy_json,
        send_shortcut: None,
        placeholder,
        attach_disabled: composer.attachment_add_disabled()
            || rt.binding.scope.get_untracked().service.is_none(),
        send_disabled: composer.send_disabled(),
        send_pending: composer.send_pending(),
        queue_mode: queue_mode.to_owned(),
        stop_visible: row.stop.visible,
        stop_disabled: composer.stop_disabled(),
        stop_unavailable: composer.stop_unavailable(),
        stop_clears_queue,
        composing: composer.composing().get_untracked(),
        submission_sequence: composer.submission_sequence().get_untracked(),
        delivery_hint: (!render_text(rt, &row.composer.status).is_empty())
            .then(|| render_text(rt, &row.composer.status)),
        deferred_hint: composer.deferred_after_turn_pending(),
        attachments,
        completion,
        permissions,
        extension,
        queue,
        selectors: project_selectors(rt, &row.session_settings),
        context_usage,
        notices,
    }
}

pub(crate) fn project_session_header(
    rt: &BridgeRuntime,
    key: &SessionKey,
) -> Option<VcsSummaryDto> {
    vcs_summary(rt, Some(&key.workspace))
}

fn subagent_state_key(state: SubagentState) -> &'static str {
    match state {
        SubagentState::Queued => "queued",
        SubagentState::Running => "running",
        SubagentState::Complete => "complete",
        SubagentState::Failed => "failed",
        SubagentState::Partial => "partial",
        SubagentState::Paused => "paused",
        SubagentState::Stopped => "stopped",
        SubagentState::Rejected => "rejected",
    }
}

fn subagent_state_label(rt: &BridgeRuntime, state: SubagentState) -> String {
    let msg = match state {
        SubagentState::Queued => crate::i18n::SessionsMessage::SubagentsQueued,
        SubagentState::Running => crate::i18n::SessionsMessage::SubagentsRunning,
        SubagentState::Complete => crate::i18n::SessionsMessage::SubagentsComplete,
        SubagentState::Failed => crate::i18n::SessionsMessage::SubagentsFailed,
        SubagentState::Partial => crate::i18n::SessionsMessage::SubagentsPartial,
        SubagentState::Paused => crate::i18n::SessionsMessage::SubagentsPaused,
        SubagentState::Stopped => crate::i18n::SessionsMessage::SubagentsStopped,
        SubagentState::Rejected => crate::i18n::SessionsMessage::SubagentsRejected,
    };
    render_text(rt, &UiText::from_ref(msg))
}

fn subagent_kind_label(rt: &BridgeRuntime, kind: SubagentNodeKind) -> String {
    let msg = match kind {
        SubagentNodeKind::Subagent => crate::i18n::SessionsMessage::SubagentsKindSubagent,
        SubagentNodeKind::Workflow => crate::i18n::SessionsMessage::SubagentsKindWorkflow,
        SubagentNodeKind::Step => crate::i18n::SessionsMessage::SubagentsKindStep,
        SubagentNodeKind::HostStep => crate::i18n::SessionsMessage::SubagentsKindHost,
    };
    render_text(rt, &UiText::from_ref(msg))
}

pub(crate) fn project_subagents_summary(
    rt: &BridgeRuntime,
    view: &SubagentsView,
) -> Option<SubagentHeaderSummaryDto> {
    let collapsed = HashSet::new();
    let rows = if view.observed.is_some() {
        subagent_model::inventory_rows(
            view.inventory.as_deref(),
            view.observed.as_deref(),
            &collapsed,
        )
    } else {
        view.inventory
            .as_deref()
            .map(|snapshot| subagent_model::rows(snapshot, &collapsed))
            .unwrap_or_default()
    };
    let omitted_count = view
        .observed
        .as_ref()
        .map(|obs| obs.omitted.roots.saturating_add(obs.omitted.nodes))
        .or_else(|| {
            view.inventory
                .as_ref()
                .map(|inv| inv.omitted.runs.saturating_add(inv.omitted.children))
        })
        .unwrap_or(0)
        .min(u32::MAX as u64) as u32;
    if rows.is_empty() && view.protocol_error.is_none() && omitted_count == 0 {
        return None;
    }
    let mut running_count = 0u32;
    let mut failed_count = 0u32;
    let mut attention_count = 0u32;
    let items: Vec<SubagentItemDto> = rows
        .into_iter()
        .map(|row| {
            match row.state {
                SubagentState::Queued | SubagentState::Running => {
                    running_count = running_count.saturating_add(1);
                }
                SubagentState::Failed | SubagentState::Rejected => {
                    failed_count = failed_count.saturating_add(1);
                }
                SubagentState::Paused => {
                    attention_count = attention_count.saturating_add(1);
                }
                _ => {}
            }
            let current_tool = row
                .activity
                .as_ref()
                .and_then(|activity| activity.current_tool.clone());
            let turn_count = row
                .activity
                .as_ref()
                .and_then(|activity| activity.turn_count)
                .map(|count| count.min(u32::MAX as u64) as u32);
            let tool_count = row
                .activity
                .as_ref()
                .and_then(|activity| activity.tool_count)
                .map(|count| count.min(u32::MAX as u64) as u32);
            let freshness = row.freshness.map(|fresh| match fresh {
                ObservationFreshness::Live => "live".to_owned(),
                ObservationFreshness::LastKnown => "lastKnown".to_owned(),
                ObservationFreshness::Disconnected => "disconnected".to_owned(),
            });
            SubagentItemDto {
                key: row.key,
                label: row.label,
                state: subagent_state_key(row.state).to_owned(),
                state_label: subagent_state_label(rt, row.state),
                kind_label: subagent_kind_label(rt, row.kind),
                depth: row.depth.min(u32::MAX as usize) as u32,
                current_tool,
                turn_count,
                tool_count,
                elapsed_text: row.elapsed.map(work_time::duration_text),
                freshness,
            }
        })
        .collect();
    let total_count = items.len().min(u32::MAX as usize) as u32;
    let status = if running_count > 0 {
        "running"
    } else if attention_count > 0 {
        "attention"
    } else if failed_count > 0 || view.protocol_error.is_some() {
        "error"
    } else if total_count > 0 {
        "done"
    } else {
        "idle"
    };
    Some(SubagentHeaderSummaryDto {
        total_count,
        running_count,
        failed_count,
        attention_count,
        status: status.to_owned(),
        connected: view.connected,
        omitted_count,
        error: view.protocol_error.clone(),
        items,
    })
}

pub(crate) fn project_session_subagents(
    rt: &BridgeRuntime,
    key: &SessionKey,
) -> Option<SubagentHeaderSummaryDto> {
    let view = rt
        .binding
        .window
        .store
        .with_untracked(|store| store.row(key).map(|row| row.subagents.clone()))?;
    project_subagents_summary(rt, &view)
}

pub(crate) fn project_session_meta(
    rt: &BridgeRuntime,
    key: &SessionKey,
    transcript_rev: u64,
    row_count: u32,
) -> SessionMetaSnapshotDto {
    let scope = rt.binding.scope.get_untracked();
    let session_key_json = serde_json::to_string(key).unwrap_or_default();
    let copy = *rt.binding.locale.borrow();

    let (row, history_view, tab_agent) = rt.binding.window.store.with_untracked(|store| {
        let row = store.row(key).cloned();
        let history_view = store.history.get(key).cloned();
        let tab_agent = SessionTab {
            facts: store.tab_facts(key, None),
            state: row.as_ref().map(|r| r.state.clone()),
            copy,
        }
        .agent()
        .map(|mark| mark.key.to_owned());
        (row, history_view, tab_agent)
    });

    let Some(row) = row else {
        return SessionMetaSnapshotDto {
            status: "loading".to_owned(),
            status_message: None,
            session_key_json,
            title: String::new(),
            runtime_state: "dormant".to_owned(),
            agent_mark_key: None,
            reading_namespace: 0,
            incarnation: None,
            publication: 0,
            transcript_rev,
            row_count,
            vcs: vcs_summary(rt, Some(&key.workspace)),
            history: HistoryPagingDto::default(),
            navigation: NavigationDto::default(),
            composer: None,
        };
    };

    let history = history_view
        .as_ref()
        .map(|hv| {
            let (load, error_code) = match hv.status.load {
                WorkerHistoryLoad::NotLoaded | WorkerHistoryLoad::Ready => ("idle", None),
                WorkerHistoryLoad::LoadingTail | WorkerHistoryLoad::LoadingOlder => {
                    ("loading", None)
                }
                WorkerHistoryLoad::LoadingNewer => ("loadingNewer", None),
                WorkerHistoryLoad::Failed(code) => ("failed", Some(format!("{code:?}"))),
            };
            HistoryPagingDto {
                load: load.to_owned(),
                error_code,
                stale: hv.status.stale,
                has_earlier: hv.has_earlier,
                has_newer: hv.status.has_newer,
                detached: matches!(hv.join, crate::message::transcripts::HistoryJoin::Invalid),
                pages: hv.status.pages as u64,
                request_generation: scope.request,
            }
        })
        .unwrap_or_default();

    let composer = rt.binding.window.hosts.with_untracked(|hosts| {
        hosts
            .iter()
            .find(|h| h.live() && h.id.key == *key && h.id.incarnation == row.incarnation)
            .map(|host| project_composer(rt, &row, &host.composer))
    });

    let can_jump_latest = history.has_newer || history.detached;
    let following = !history.detached && !history.has_newer;

    SessionMetaSnapshotDto {
        status: if history_view
            .as_ref()
            .is_some_and(|hv| hv.initial_loading && row.transcript.is_empty())
        {
            "loading"
        } else {
            "ready"
        }
        .to_owned(),
        status_message: None,
        session_key_json,
        title: row.title.clone(),
        runtime_state: runtime_state_name(&row.state).to_owned(),
        agent_mark_key: tab_agent,
        reading_namespace: row.reading_namespace,
        incarnation: row.incarnation,
        publication: row.publication(),
        transcript_rev,
        row_count,
        vcs: vcs_summary(rt, Some(&key.workspace)),
        history,
        navigation: NavigationDto {
            can_jump_latest,
            following,
        },
        composer,
    }
}

pub(crate) fn project_session_snapshot(
    rt: &BridgeRuntime,
    key: &SessionKey,
) -> SessionConversationSnapshotDto {
    let rows = rt.binding.window.store.with_untracked(|store| {
        store
            .row(key)
            .map(|row| project_transcript_rows(&row.transcript))
            .unwrap_or_default()
    });
    let meta = project_session_meta(rt, key, 1, rows.len() as u32);
    SessionConversationSnapshotDto {
        status: meta.status,
        status_message: meta.status_message,
        session_key_json: meta.session_key_json,
        title: meta.title,
        runtime_state: meta.runtime_state,
        agent_mark_key: meta.agent_mark_key,
        reading_namespace: meta.reading_namespace,
        incarnation: meta.incarnation,
        publication: meta.publication,
        vcs: meta.vcs,
        rows,
        history: meta.history,
        navigation: meta.navigation,
        composer: meta.composer,
    }
}

pub(crate) fn project_draft_snapshot(
    rt: &BridgeRuntime,
    workspace_key_json: Option<&str>,
) -> DraftEmptySnapshotDto {
    let scope = rt.binding.scope.get_untracked();
    let workspace = workspace_key_json
        .and_then(|raw| serde_json::from_str::<WorkspaceKey>(raw).ok())
        .or_else(|| scope.workspace.clone());
    let connected = scope.service.is_some();
    let busy = rt.binding.drafts.busy.get_untracked();
    let (reset_seq, reset_workspace_key) = rt.binding.drafts.last_reset();
    DraftEmptySnapshotDto {
        workspace_key: workspace
            .as_ref()
            .and_then(|ws| serde_json::to_string(ws).ok()),
        connected,
        busy,
        reset_seq,
        reset_workspace_key,
    }
}

pub(crate) fn collect_row_images(
    rows: &[TranscriptRow],
    out: &mut HashMap<String, (String, std::sync::Arc<[u8]>)>,
) {
    for row in rows {
        for section in &row.sections {
            if let Some(image) = section.image.as_ref() {
                out.insert(
                    format_section_key(section.key),
                    (image.format().mime_type().to_owned(), image.shared_bytes()),
                );
            }
        }
        collect_row_images(&row.children, out);
    }
}

pub(crate) fn collect_session_composer_images(
    row: &SessionRow,
    out: &mut HashMap<String, (String, std::sync::Arc<str>)>,
) {
    for att in &row.composer.attachments {
        if let AttachmentContent::Image(image) = &att.content {
            out.insert(
                att.occurrence.to_string(),
                (image.mime_type.clone(), image.data.clone()),
            );
        }
    }
}

fn find_section_by_key<'a>(rows: &'a [TranscriptRow], target: &str) -> Option<&'a Section> {
    for row in rows {
        if let Some(section) = row
            .sections
            .iter()
            .find(|s| format_section_key(s.key) == target)
        {
            return Some(section);
        }
        if let Some(found) = find_section_by_key(&row.children, target) {
            return Some(found);
        }
    }
    None
}

pub(crate) fn image_data_uri(
    rt: &BridgeRuntime,
    key: &SessionKey,
    section_key: &str,
) -> Option<String> {
    rt.binding.window.store.with_untracked(|store| {
        let row = store.row(key)?;
        let section = find_section_by_key(&row.transcript, section_key)?;
        let image = section.image.as_ref()?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(image.bytes());
        Some(format!(
            "data:{};base64,{encoded}",
            image.format().mime_type()
        ))
    })
}

pub(crate) fn composer_attachment_data_uri(
    rt: &BridgeRuntime,
    key: &SessionKey,
    attachment_id: &str,
) -> Option<String> {
    let occurrence: u64 = attachment_id.parse().ok()?;
    rt.binding.window.store.with_untracked(|store| {
        let row = store.row(key)?;
        let att = row
            .composer
            .attachments
            .iter()
            .find(|att| att.occurrence == occurrence)?;
        match &att.content {
            AttachmentContent::Image(image) => {
                Some(format!("data:{};base64,{}", image.mime_type, image.data))
            }
            _ => None,
        }
    })
}
