//! Dispatches typed `SessionBridgeCommand` payloads against `SessionBinding`.

use std::rc::Rc;

use morino_api::{
    SessionKey,
    commands::{ExtensionAnswer, PromptMode, QueueItemAction},
};
use morino_domain::session::{
    DraftMode,
    permission::PermissionDecision,
    subagents::observation::MAX_STEER_TEXT_BYTES,
};
use morino_ui_surface::plugin::HostCommand;

use super::{BridgeRuntime, parse_session_key, parse_subagent_key, projection, types::*};
use crate::{
    composer::protocol::{AttachmentPaste, CompletionEvent, EditorEvent, EditorMeasure},
    controller::{
        AgentIntent, DecisionIntent, SettingsInput, SettingsSlot, SettingsSubmission, advertised,
    },
    message::navigation::Navigation,
    reading::history::{HistoryDemand, HistoryTrigger},
    subagents::view_model::{InspectionIntent, InspectionScope, SteerIntent},
    window::{ComposerHostContext, HostModel, identity},
};

pub(crate) fn ensure_composer_for_session(rt: &BridgeRuntime, key: &SessionKey) {
    let incarnation = rt
        .binding
        .window
        .store
        .with_untracked(|store| store.row(key).map(|row| row.incarnation));
    if incarnation.is_none() || rt.binding.window.has_composer(key, incarnation) {
        return;
    }
    let store = rt.binding.window.store;
    let scope_sig = rt.binding.scope;
    let published_key = key.clone();
    let copy = *rt.binding.locale.borrow();
    let required_key = key.clone();
    let required_window = rt.binding.window.clone();
    let collect_window = rt.binding.window.clone();
    let owner = rt.owner;
    owner.run(|| {
        rt.binding.window.ensure_composer(
            key,
            incarnation,
            || {
                store.with_untracked(|s| collect_window.collect_retired_composers(&s.rows));
            },
            move |id| id.key == required_key || required_window.is_session_visible(&id.key),
            || {
                let stripped_cache: std::cell::RefCell<
                    Option<(u64, crate::reading::row::SessionRow)>,
                > = std::cell::RefCell::new(None);
                let read_published: Rc<dyn Fn() -> HostModel> = Rc::new(move || {
                    let scope = scope_sig.get();
                    store.with(|store| {
                        let session = store.row(&published_key).map(|row| {
                            let pub_id = row.publication();
                            let mut cache = stripped_cache.borrow_mut();
                            if let Some((cached_pub, cached_row)) = cache.as_ref()
                                && *cached_pub == pub_id
                            {
                                return cached_row.clone();
                            }
                            let stripped = row.without_transcript();
                            *cache = Some((pub_id, stripped.clone()));
                            stripped
                        });
                        HostModel {
                            request: scope.request,
                            connected: scope.service.is_some(),
                            workspace: scope.workspace,
                            service: scope.service,
                            permission_submission: store.watermarks.permission,
                            error: None,
                            sessions: session.into_iter().collect(),
                        }
                    })
                });
                ComposerHostContext {
                    owner,
                    read_published,
                    project: Rc::new(|model, id, retired| {
                        HostModel::project(
                            model.request,
                            model.connected,
                            model.workspace.as_ref(),
                            model.service.as_ref(),
                            model.permission_submission,
                            model.error.as_deref(),
                            &model.sessions,
                            id,
                            retired,
                        )
                    }),
                    publish_error: Rc::new(|_| {}),
                    composition_ended: Rc::new(|_| {}),
                    render: copy.map(|c| {
                        Rc::new(move |text: &morino_plugin_sdk::i18n::message::UiText| {
                            c.with(|i| i.borrow_mut().render(text))
                        })
                            as Rc<dyn Fn(&morino_plugin_sdk::i18n::message::UiText) -> String>
                    }),
                }
            },
        );
    });
}

pub(crate) fn apply_reading_visibility(
    rt: &BridgeRuntime,
    key: &SessionKey,
    visible: bool,
    focused: bool,
) {
    if visible {
        rt.binding.window.mark_session_visible(key);
        rt.binding.set_reading(key, focused);
        let scope = rt.binding.scope.get_untracked();
        ensure_composer_for_session(rt, key);
        if let Some(handle) = &rt.binding.handle
            && scope.service.is_some()
            && scope.workspace.as_ref() == Some(&key.workspace)
        {
            let _ = handle.mailbox().focus(scope.request, key.clone());
        }
    } else {
        rt.binding.window.unmark_session_visible(key);
        rt.binding.set_reading(key, false);
    }
    super::bump_subscriber();
}

fn find_composer(rt: &BridgeRuntime, key: &SessionKey) -> Option<crate::composer::state::Composer> {
    ensure_composer_for_session(rt, key);
    let incarnation = rt
        .binding
        .window
        .store
        .with_untracked(|store| store.row(key).map(|r| r.incarnation))?;
    rt.binding.window.hosts.with_untracked(|hosts| {
        hosts
            .iter()
            .find(|h| h.live() && h.id.key == *key && h.id.incarnation == incarnation)
            .map(|h| h.composer.clone())
    })
}

pub(crate) fn dispatch(rt: &BridgeRuntime, raw: &str) -> ActionResultDto {
    let cmd = match serde_json::from_str::<SessionBridgeCommand>(raw) {
        Ok(cmd) => cmd,
        Err(err) => return ActionResultDto::err(format!("Invalid session command: {err}")),
    };
    let result = match cmd {
        SessionBridgeCommand::FocusSession { session_key_json } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let scope = rt.binding.scope.get_untracked();
            match &rt.binding.handle {
                Some(handle) if scope.service.is_some() => handle
                    .mailbox()
                    .focus(scope.request, key)
                    .map_err(|e| e.to_string()),
                _ => Err("Sessions worker unavailable".to_owned()),
            }
        }
        SessionBridgeCommand::RequestHistory {
            session_key_json,
            direction,
            trigger,
            generation,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let scope = rt.binding.scope.get_untracked();
            let namespace = rt
                .binding
                .window
                .store
                .with_untracked(|store| store.row(&key).map(|r| r.reading_namespace));
            let source = (key, None, namespace);
            let demand = match direction.as_str() {
                "newer" => HistoryDemand::Newer,
                "tail" => HistoryDemand::Tail,
                _ => HistoryDemand::Older,
            };
            let trig = match trigger.as_str() {
                "viewportFill" => HistoryTrigger::ViewportFill,
                _ => HistoryTrigger::Reader,
            };
            crate::window::request_history(
                rt.binding.handle.as_ref(),
                scope.request,
                generation,
                &source,
                demand,
                trig,
            )
            .map_err(|e| format!("{e:?}"))
        }
        SessionBridgeCommand::NavigateMessages {
            session_key_json,
            action,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(handle) = &rt.binding.handle else {
                return ActionResultDto::err("Sessions worker unavailable");
            };
            let scope = rt.binding.scope.get_untracked();
            let namespace = rt
                .binding
                .window
                .store
                .with_untracked(|store| store.row(&key).map(|r| r.reading_namespace));
            let nav = match action.as_str() {
                "jumpLatest" => Navigation::JumpLatest,
                "follow" => Navigation::Follow(true),
                "unfollow" => Navigation::Follow(false),
                other => {
                    return ActionResultDto::err(format!("Unknown navigation action: {other}"));
                }
            };
            crate::window::navigate_messages(handle, scope.request, &(key, None, namespace), nav)
        }
        SessionBridgeCommand::ComposerEditorEvent {
            session_key_json,
            event_name,
            data_json,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            let value: serde_json::Value = match serde_json::from_str(&data_json) {
                Ok(v) => v,
                Err(e) => {
                    return ActionResultDto::err(format!("Invalid editor event payload: {e}"));
                }
            };
            match event_name.as_str() {
                "editor" => match serde_json::from_value::<EditorEvent>(value) {
                    Ok(ev) => {
                        composer.editor_event(&ev);
                        Ok(())
                    }
                    Err(e) => Err(format!("Invalid EditorEvent: {e}")),
                },
                "send" => match serde_json::from_value::<EditorEvent>(value) {
                    Ok(ev) => {
                        composer.editor_event(&ev);
                        composer.submit_pending();
                        composer.send();
                        Ok(())
                    }
                    Err(e) => Err(format!("Invalid send EditorEvent: {e}")),
                },
                "measure" => match serde_json::from_value::<EditorMeasure>(value) {
                    Ok(measure) => {
                        composer.editor_measure(measure);
                        Ok(())
                    }
                    Err(e) => Err(format!("Invalid EditorMeasure: {e}")),
                },
                "completion" => match serde_json::from_value::<CompletionEvent>(value) {
                    Ok(ev) => {
                        composer.completion_key(&ev);
                        Ok(())
                    }
                    Err(e) => Err(format!("Invalid CompletionEvent: {e}")),
                },
                "attachmentPaste" => match serde_json::from_value::<AttachmentPaste>(value) {
                    Ok(paste) => {
                        if composer.attachment_paste_current(&paste) {
                            let mut sources = Vec::new();
                            for path in paste.files {
                                sources
                                    .push(crate::controller::AttachmentSource::Path(path.into()));
                            }
                            if let Some(uri) = paste.image {
                                sources
                                    .push(crate::controller::AttachmentSource::ClipboardImage(uri));
                            }
                            if !sources.is_empty()
                                && let Some(source) = composer.attachment_add_source()
                            {
                                let _ = composer.import_attachments(&source, sources);
                            }
                        }
                        Ok(())
                    }
                    Err(e) => Err(format!("Invalid AttachmentPaste: {e}")),
                },
                other => Err(format!("Unknown composer event: {other}")),
            }
        }
        SessionBridgeCommand::ComposerSend { session_key_json } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            composer.send();
            Ok(())
        }
        SessionBridgeCommand::RetryLocalMessage {
            session_key_json,
            client_message_id,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(handle) = &rt.binding.handle else {
                return ActionResultDto::err("Sessions worker unavailable");
            };
            let scope = rt.binding.scope.get_untracked();
            handle
                .mailbox()
                .retry_local_message(scope.request, key, client_message_id)
        }
        SessionBridgeCommand::EditLocalMessage {
            session_key_json,
            client_message_id,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(handle) = &rt.binding.handle else {
                return ActionResultDto::err("Sessions worker unavailable");
            };
            let scope = rt.binding.scope.get_untracked();
            handle
                .mailbox()
                .edit_local_message(scope.request, key, client_message_id)
        }
        SessionBridgeCommand::DismissLocalMessage {
            session_key_json,
            client_message_id,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(handle) = &rt.binding.handle else {
                return ActionResultDto::err("Sessions worker unavailable");
            };
            let scope = rt.binding.scope.get_untracked();
            handle
                .mailbox()
                .dismiss_local_message(scope.request, key, client_message_id)
        }
        SessionBridgeCommand::ComposerStop { session_key_json } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            composer.stop_active_work();
            Ok(())
        }
        SessionBridgeCommand::ComposerRemoveAttachment {
            session_key_json,
            id,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            let Ok(occurrence) = id.parse::<u64>() else {
                return ActionResultDto::err("Invalid attachment id");
            };
            let Some(source) = composer.editor_proposal() else {
                return ActionResultDto::err("Attachment source unavailable");
            };
            let intent = rt.binding.window.store.with_untracked(|store| {
                store
                    .row(&key)
                    .map(|row| crate::controller::RemoveAttachment {
                        key: row.key.clone(),
                        slot: row.composer.slot,
                        binding: row.composer.binding,
                        restoration: row.composer.restoration,
                        occurrence,
                    })
            });
            let Some(intent) = intent else {
                return ActionResultDto::err("Session unavailable");
            };
            composer.remove_attachment(&source, intent)
        }
        SessionBridgeCommand::ComposerImportPaths {
            session_key_json,
            paths,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            let Some(source) = composer.attachment_add_source() else {
                return ActionResultDto::err("Attachment source unavailable");
            };
            let sources = paths
                .into_iter()
                .map(|p| crate::controller::AttachmentSource::Path(p.into()))
                .collect();
            composer.import_attachments(&source, sources)
        }
        SessionBridgeCommand::ComposerImportFiles {
            session_key_json,
            files,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            if files.is_empty() {
                return ActionResultDto::ok();
            }
            let Some(source) = composer.attachment_add_source() else {
                return ActionResultDto::err("Attachment source unavailable");
            };
            let sources = files
                .into_iter()
                .map(|f| crate::controller::AttachmentSource::EncodedFile {
                    name: f.name,
                    base64: f.base64,
                })
                .collect();
            composer.import_attachments(&source, sources)
        }
        SessionBridgeCommand::OpenFileLink { path, line, column } => {
            let Some(file_host) = rt
                .services
                .service::<morino_ui_kit::file_links::FileOpenHost>()
            else {
                return ActionResultDto::err("File link host unavailable");
            };
            let target = morino_ui_kit::file_links::FileTarget {
                original: path.clone(),
                path: path.into(),
                line: line.map(|v| v as usize),
                column: column.map(|v| v as usize),
                anchor: None,
            };
            if (file_host.open)(&target) {
                Ok(())
            } else {
                Err("Could not open file link".to_owned())
            }
        }
        SessionBridgeCommand::OpenExternalUrl { url } => {
            let allowed = url.starts_with("https://")
                || url.starts_with("http://")
                || url.starts_with("mailto:");
            if !allowed {
                return ActionResultDto::err("Unsupported URL scheme");
            }
            morino_ui_text::markdown::activate_link(&url, None);
            Ok(())
        }
        SessionBridgeCommand::ComposerSelectCompletion {
            session_key_json,
            index,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            let rows = composer.completion_rows();
            let Some(intent) = rows.get(index) else {
                return ActionResultDto::err("Completion item out of bounds");
            };
            composer.accept_completion(intent);
            Ok(())
        }
        SessionBridgeCommand::ComposerRetryDiscovery { session_key_json } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            if let Some(scope) = composer.completion_retry_scope() {
                composer.retry_command_discovery(&scope);
            }
            Ok(())
        }
        SessionBridgeCommand::ComposerSelectSetting {
            session_key_json,
            slot,
            choice_id,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            let settings_slot = match slot.as_str() {
                "agent" => SettingsSlot::Agent,
                "model" => SettingsSlot::Model,
                "thinking" => SettingsSlot::Thinking,
                "options" => SettingsSlot::Options,
                other => return ActionResultDto::err(format!("Unknown setting slot: {other}")),
            };
            let action = rt.binding.window.store.with_untracked(|store| {
                let row = store.row(&key)?;
                if settings_slot == SettingsSlot::Agent
                    && let Some(choice) = row
                        .agent
                        .control
                        .as_ref()
                        .and_then(|c| c.choices.iter().find(|c| c.id == choice_id))
                        .or_else(|| {
                            row.session_settings
                                .agent
                                .as_ref()
                                .and_then(|c| c.choices.iter().find(|c| c.id == choice_id))
                        })
                    && matches!(
                        choice.action,
                        morino_api::snapshots::SettingAction::NewAgentSession { .. }
                    )
                {
                    if !advertised(&row.agent, choice) {
                        return Some(Err("New agent session choice unavailable"));
                    }
                    let target = row.agent.target.clone()?;
                    return Some(Ok(Ok((target, choice.clone()))));
                }
                let target = row.session_settings.target.clone()?;
                let control = row.session_settings.control(settings_slot)?;
                let choice = control.choices.iter().find(|c| c.id == choice_id)?.clone();
                Some(Ok(Err(SettingsSubmission {
                    target,
                    input: SettingsInput::Choice {
                        slot: settings_slot,
                        choice,
                    },
                    submission: 0,
                })))
            });
            match action {
                Some(Ok(Ok((target, choice)))) => {
                    let Some(port) = composer.port().cloned() else {
                        return ActionResultDto::err("Session port unavailable");
                    };
                    let request = composer.model().with_untracked(|m| m.request());
                    let Some(submission) = composer.next_permission_submission(0) else {
                        return ActionResultDto::err("Submission sequence exhausted");
                    };
                    port.new_agent_session(
                        request,
                        AgentIntent {
                            target,
                            choice,
                            submission,
                        },
                    )
                }
                Some(Ok(Err(intent))) => {
                    if composer.try_session_settings(intent) {
                        Ok(())
                    } else {
                        Err("Setting change unavailable".to_owned())
                    }
                }
                Some(Err(msg)) => Err(msg.to_owned()),
                None => return ActionResultDto::err("Setting choice unavailable"),
            }
        }
        SessionBridgeCommand::ComposerConnect { session_key_json } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            let submission = rt.binding.window.store.with_untracked(|store| {
                let row = store.row(&key)?;
                let target = row.session_settings.target.clone()?;
                let connect = row.session_settings.connect.clone()?;
                Some(SettingsSubmission {
                    target,
                    input: SettingsInput::Connect(connect),
                    submission: 0,
                })
            });
            let Some(intent) = submission else {
                return ActionResultDto::err("Connect control unavailable");
            };
            composer.session_settings(intent);
            Ok(())
        }
        SessionBridgeCommand::ComposerDecidePermission {
            session_key_json,
            request_id,
            option_id,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            let Some(port) = composer.port().cloned() else {
                return ActionResultDto::err("Session port unavailable");
            };
            let request = composer.model().with_untracked(|m| m.request());
            let observed = composer
                .model()
                .with_untracked(|m| m.permission_submission());
            let Some(submission) = composer.next_permission_submission(observed) else {
                return ActionResultDto::err("Permission sequence exhausted");
            };
            let perm = rt.binding.window.store.with_untracked(|store| {
                store
                    .row(&key)?
                    .permissions
                    .iter()
                    .find(|p| p.request.id == request_id)
                    .cloned()
            });
            let Some(perm) = perm else {
                return ActionResultDto::err("Permission request expired");
            };
            let decision = match option_id {
                Some(id) => PermissionDecision::Select(id),
                None => PermissionDecision::Cancel,
            };
            port.decide(
                request,
                DecisionIntent {
                    submission,
                    target: perm.target,
                    request: perm.request,
                    decision,
                },
            )
        }
        SessionBridgeCommand::ComposerRespondExtension {
            session_key_json,
            version,
            answer_kind,
            value,
            confirmed,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            let target = rt.binding.window.store.with_untracked(|store| {
                store
                    .row(&key)?
                    .extension
                    .as_ref()
                    .filter(|ext| ext.target.version.get() == version)
                    .map(|ext| ext.target.clone())
            });
            let Some(target) = target else {
                return ActionResultDto::err("Extension request expired");
            };
            let answer = match answer_kind.as_str() {
                "text" => ExtensionAnswer::Text(value.unwrap_or_default()),
                "confirm" => ExtensionAnswer::Confirm(confirmed.unwrap_or(false)),
                "cancel" => ExtensionAnswer::Cancel,
                other => return ActionResultDto::err(format!("Unknown extension answer: {other}")),
            };
            composer.respond_extension(&target, answer);
            Ok(())
        }
        SessionBridgeCommand::ComposerQueueClear { session_key_json } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            let target = rt
                .binding
                .window
                .store
                .with_untracked(|store| store.row(&key)?.queue.target.clone());
            let Some(target) = target else {
                return ActionResultDto::err("Queue target unavailable");
            };
            composer.clear_queue(target);
            Ok(())
        }
        SessionBridgeCommand::ComposerQueueItemAction {
            session_key_json,
            item_id,
            action,
            text,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            let found = rt.binding.window.store.with_untracked(|store| {
                let row = store.row(&key)?;
                let target = row.queue.target.clone()?;
                let card = row
                    .queue
                    .cards
                    .iter()
                    .find(|c| c.item.sequence().to_string() == item_id)?;
                Some((target, card.item.clone()))
            });
            let Some((target, item)) = found else {
                return ActionResultDto::err("Queue item unavailable");
            };
            let item_action = match action.as_str() {
                "edit" => QueueItemAction::Edit,
                "replaceText" => QueueItemAction::ReplaceText {
                    text: text.unwrap_or_default(),
                },
                "delete" => QueueItemAction::Delete,
                "priority" => QueueItemAction::Priority,
                "moveUp" => QueueItemAction::MoveUp,
                "moveDown" => QueueItemAction::MoveDown,
                "sendNow" => QueueItemAction::SendNow,
                "resume" => QueueItemAction::Resume,
                other => return ActionResultDto::err(format!("Unknown queue action: {other}")),
            };
            composer.change_queue_item(target, item, item_action);
            Ok(())
        }
        SessionBridgeCommand::ComposerSelectQueueMode {
            session_key_json,
            mode,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            let Some(composer) = find_composer(rt, &key) else {
                return ActionResultDto::err("Composer unavailable");
            };
            let mode = match mode.as_str() {
                "steer" => PromptMode::Steer,
                "followUp" => PromptMode::FollowUp,
                _ => PromptMode::Prompt,
            };
            composer.select_queue_mode(mode);
            Ok(())
        }
        SessionBridgeCommand::DraftSubmit {
            workspace_key_json,
            text,
        } => {
            if serde_json::from_str::<morino_api::WorkspaceKey>(&workspace_key_json).is_err() {
                return ActionResultDto::err("Invalid workspace key");
            }
            let scope = rt.binding.scope.get_untracked();
            let Some(handle) = &rt.binding.handle else {
                return ActionResultDto::err("Sessions worker unavailable");
            };
            rt.binding
                .drafts
                .submit_from_bridge(scope, handle.mailbox(), text)
        }
        SessionBridgeCommand::CreateSession => {
            let scope = rt.binding.scope.get_untracked();
            let (Some(handle), Some(workspace)) = (&rt.binding.handle, scope.workspace) else {
                return ActionResultDto::err("Workspace unavailable");
            };
            crate::window::create_session(
                handle,
                workspace,
                rt.binding.awaiting_create,
                None,
                None,
                |_, _| {},
            )
        }
        SessionBridgeCommand::RenameSession {
            session_key_json,
            name,
        } => {
            let Some(key) = parse_session_key(&session_key_json) else {
                return ActionResultDto::err("Invalid session key");
            };
            rt.binding.naming.submit_rename(&rt.binding, &key, name)
        }
        SessionBridgeCommand::ClearRenameStatus => {
            rt.binding.naming.clear_status();
            Ok(())
        }
        SessionBridgeCommand::InspectSubagent { subagent_key_json } => {
            let Some(panel_key) = parse_subagent_key(&subagent_key_json) else {
                return ActionResultDto::err("Invalid subagent key");
            };
            let Some(handle) = &rt.binding.handle else {
                return ActionResultDto::err("Sessions worker unavailable");
            };
            let scope = rt.binding.scope.get_untracked();
            let Some(service) = scope.service else {
                return ActionResultDto::err("Host disconnected");
            };
            let prepared = rt.binding.window.store.with_untracked(|store| {
                let row = store.row(&panel_key.session)?;
                let generation = row.generation.filter(|g| *g != 0)?;
                let incarnation = row.incarnation.filter(|i| *i != 0)?;
                let rows = projection::subagent_rows_for_view(&row.subagents);
                let child = identity::match_subagent_row(&rows, &panel_key.selector)?;
                let target = child.observation.clone()?;
                let insp_gen = projection::find_matching_inspection(&row.subagents, &target)
                    .map_or(0, |insp| insp.generation);
                Some((
                    InspectionScope {
                        connection: scope.request,
                        lease: morino_api::identity::RuntimeLease {
                            service: service.clone(),
                            session: row.key.clone(),
                            generation,
                        },
                        incarnation,
                    },
                    target,
                    insp_gen,
                ))
            });
            let Some((insp_scope, target, generation)) = prepared else {
                return ActionResultDto::err("Subagent target is unavailable");
            };
            handle.mailbox().inspect_child(
                scope.request,
                InspectionIntent {
                    scope: insp_scope,
                    target,
                    generation,
                },
            )
        }
        SessionBridgeCommand::UninspectSubagent { subagent_key_json } => {
            let Some(panel_key) = parse_subagent_key(&subagent_key_json) else {
                return ActionResultDto::err("Invalid subagent key");
            };
            let Some(handle) = &rt.binding.handle else {
                return ActionResultDto::err("Sessions worker unavailable");
            };
            let scope = rt.binding.scope.get_untracked();
            handle
                .mailbox()
                .uninspect_child(scope.request, panel_key.session, panel_key.selector)
        }
        SessionBridgeCommand::SteerSubagent {
            subagent_key_json,
            message,
        } => {
            let Some(panel_key) = parse_subagent_key(&subagent_key_json) else {
                return ActionResultDto::err("Invalid subagent key");
            };
            if message.trim().is_empty() {
                return ActionResultDto::err("Steer message cannot be empty");
            }
            if message.len() > MAX_STEER_TEXT_BYTES {
                return ActionResultDto::err(format!(
                    "Steer message exceeds the {MAX_STEER_TEXT_BYTES}-byte limit"
                ));
            }
            let Some(handle) = &rt.binding.handle else {
                return ActionResultDto::err("Sessions worker unavailable");
            };
            let scope = rt.binding.scope.get_untracked();
            let Some(service) = scope.service else {
                return ActionResultDto::err("Host disconnected");
            };
            let prepared = rt.binding.window.store.with_untracked(|store| {
                let row = store.row(&panel_key.session)?;
                let generation = row.generation.filter(|g| *g != 0)?;
                let incarnation = row.incarnation.filter(|i| *i != 0)?;
                let rows = projection::subagent_rows_for_view(&row.subagents);
                let child = identity::match_subagent_row(&rows, &panel_key.selector)?;
                if !child.steer_supported {
                    return None;
                }
                let target = child.observation.clone()?;
                Some((
                    InspectionScope {
                        connection: scope.request,
                        lease: morino_api::identity::RuntimeLease {
                            service: service.clone(),
                            session: row.key.clone(),
                            generation,
                        },
                        incarnation,
                    },
                    target,
                ))
            });
            let Some((steer_scope, target)) = prepared else {
                return ActionResultDto::err("Subagent steering is unavailable");
            };
            handle.mailbox().steer_child(
                scope.request,
                SteerIntent {
                    scope: steer_scope,
                    target,
                    message,
                    receipt_only: false,
                    probe_request_id: None,
                },
            )
        }
        SessionBridgeCommand::ProbeSubagentSteerReceipt {
            subagent_key_json,
            request_id,
        } => {
            let Some(panel_key) = parse_subagent_key(&subagent_key_json) else {
                return ActionResultDto::err("Invalid subagent key");
            };
            if request_id.trim().is_empty() {
                return ActionResultDto::err("Missing steer request ID");
            }
            let Some(handle) = &rt.binding.handle else {
                return ActionResultDto::err("Sessions worker unavailable");
            };
            let scope = rt.binding.scope.get_untracked();
            let Some(service) = scope.service else {
                return ActionResultDto::err("Host disconnected");
            };
            let prepared = rt.binding.window.store.with_untracked(|store| {
                let row = store.row(&panel_key.session)?;
                let generation = row.generation.filter(|g| *g != 0)?;
                let incarnation = row.incarnation.filter(|i| *i != 0)?;
                let rows = projection::subagent_rows_for_view(&row.subagents);
                let child = identity::match_subagent_row(&rows, &panel_key.selector)?;
                let target = child.observation.clone()?;
                Some((
                    InspectionScope {
                        connection: scope.request,
                        lease: morino_api::identity::RuntimeLease {
                            service: service.clone(),
                            session: row.key.clone(),
                            generation,
                        },
                        incarnation,
                    },
                    target,
                ))
            });
            let Some((steer_scope, target)) = prepared else {
                return ActionResultDto::err("Subagent target is unavailable");
            };
            handle.mailbox().steer_child(
                scope.request,
                SteerIntent {
                    scope: steer_scope,
                    target,
                    message: String::new(),
                    receipt_only: true,
                    probe_request_id: Some(request_id),
                },
            )
        }
    };
    super::bump_subscriber();
    let _ = DraftMode::Prompt;
    let _ = HostCommand::RequestReconnect;
    match result {
        Ok(()) => ActionResultDto::ok(),
        Err(err) => ActionResultDto::err(err),
    }
}
