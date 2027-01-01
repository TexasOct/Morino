//! Pure schema translation between ACP v2 and the adapter's internal v1 model.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
};

use agent_client_protocol::{
    schema::{MaybeUndefined, ProtocolVersion},
    v1::schema as v1,
    v2::schema as v2,
};

const MAX_SEEN_TOOLS: usize = 512;
const MAX_SEEN_MESSAGES: usize = 512;

pub(crate) fn translate_initialize_response(
    response: v2::InitializeResponse,
) -> v1::InitializeResponse {
    let mut capabilities = v1::AgentCapabilities::new();
    if let Some(session) = response.capabilities.session {
        capabilities = capabilities.load_session(true);
        let mut session_caps = v1::SessionCapabilities::new()
            .resume(v1::SessionResumeCapabilities::new())
            .list(v1::SessionListCapabilities::new())
            .close(v1::SessionCloseCapabilities::new());
        if session.delete.is_some() {
            session_caps = session_caps.delete(v1::SessionDeleteCapabilities::new());
        }
        capabilities = capabilities.session_capabilities(session_caps);
        if let Some(mcp) = session.mcp {
            capabilities =
                capabilities.mcp_capabilities(v1::McpCapabilities::new().http(mcp.http.is_some()));
        }
        if let Some(prompt) = session.prompt {
            capabilities = capabilities.prompt_capabilities(
                v1::PromptCapabilities::new()
                    .image(prompt.image.is_some())
                    .audio(prompt.audio.is_some())
                    .embedded_context(prompt.embedded_context.is_some()),
            );
        }
    }
    let auth_methods = response
        .auth_methods
        .into_iter()
        .filter_map(translate_auth_method)
        .collect();
    v1::InitializeResponse::new(ProtocolVersion::V2)
        .agent_capabilities(capabilities)
        .agent_info(
            v1::Implementation::new(response.info.name, response.info.version)
                .title(response.info.title)
                .meta(response.info.meta),
        )
        .auth_methods(auth_methods)
        .meta(response.meta)
}

fn translate_auth_method(method: v2::AuthMethod) -> Option<v1::AuthMethod> {
    match method {
        v2::AuthMethod::Agent(agent) => Some(v1::AuthMethod::Agent(
            v1::AuthMethodAgent::new(agent.method_id.0.to_string(), agent.name)
                .description(agent.description)
                .meta(agent.meta),
        )),
        v2::AuthMethod::Terminal(terminal) => {
            let env = terminal
                .env
                .into_iter()
                .map(|item| (item.name, item.value))
                .collect();
            Some(v1::AuthMethod::Terminal(
                v1::AuthMethodTerminal::new(terminal.method_id.0.to_string(), terminal.name)
                    .description(terminal.description)
                    .args(terminal.args)
                    .env(env)
                    .meta(terminal.meta),
            ))
        }
        _ => None,
    }
}

pub(crate) fn translate_config_options(
    options: Vec<v2::SessionConfigOption>,
) -> Vec<v1::SessionConfigOption> {
    options
        .into_iter()
        .filter_map(translate_config_option)
        .collect()
}

fn translate_config_option(option: v2::SessionConfigOption) -> Option<v1::SessionConfigOption> {
    let kind = match option.kind {
        v2::SessionConfigKind::Select(select) => {
            let options = match select.options {
                v2::SessionConfigSelectOptions::Ungrouped(items) => {
                    v1::SessionConfigSelectOptions::Ungrouped(
                        items.into_iter().map(translate_select_option).collect(),
                    )
                }
                v2::SessionConfigSelectOptions::Grouped(groups) => {
                    v1::SessionConfigSelectOptions::Grouped(
                        groups
                            .into_iter()
                            .map(|group| {
                                v1::SessionConfigSelectGroup::new(
                                    group.group_id.0.to_string(),
                                    group.name,
                                    group
                                        .options
                                        .into_iter()
                                        .map(translate_select_option)
                                        .collect(),
                                )
                                .meta(group.meta)
                            })
                            .collect(),
                    )
                }
                _ => return None,
            };
            v1::SessionConfigKind::Select(v1::SessionConfigSelect::new(
                select.current_value.0.to_string(),
                options,
            ))
        }
        v2::SessionConfigKind::Boolean(boolean) => {
            v1::SessionConfigKind::Boolean(v1::SessionConfigBoolean::new(boolean.current_value))
        }
        _ => return None,
    };
    let category = option.category.map(|cat| match cat {
        v2::SessionConfigOptionCategory::Mode => v1::SessionConfigOptionCategory::Mode,
        v2::SessionConfigOptionCategory::Model => v1::SessionConfigOptionCategory::Model,
        v2::SessionConfigOptionCategory::ModelConfig => {
            v1::SessionConfigOptionCategory::ModelConfig
        }
        v2::SessionConfigOptionCategory::Speed => v1::SessionConfigOptionCategory::Speed,
        v2::SessionConfigOptionCategory::ThoughtLevel => {
            v1::SessionConfigOptionCategory::ThoughtLevel
        }
        v2::SessionConfigOptionCategory::Other(other) => {
            v1::SessionConfigOptionCategory::Other(other)
        }
        _ => v1::SessionConfigOptionCategory::Other("other".into()),
    });
    Some(
        v1::SessionConfigOption::new(option.config_id.0.to_string(), option.name, kind)
            .description(option.description)
            .category(category)
            .meta(option.meta),
    )
}

fn translate_select_option(option: v2::SessionConfigSelectOption) -> v1::SessionConfigSelectOption {
    v1::SessionConfigSelectOption::new(option.value.0.to_string(), option.name)
        .description(option.description)
        .meta(option.meta)
}

pub(crate) fn translate_config_value_to_v2(
    value: v1::SessionConfigOptionValue,
) -> v2::SessionConfigOptionValue {
    match value {
        v1::SessionConfigOptionValue::Boolean { value } => {
            v2::SessionConfigOptionValue::Boolean { value }
        }
        v1::SessionConfigOptionValue::ValueId { value } => v2::SessionConfigOptionValue::Id {
            value: v2::SessionConfigValueId::new(value.0.to_string()),
        },
        _ => v2::SessionConfigOptionValue::Id {
            value: v2::SessionConfigValueId::new(""),
        },
    }
}

pub(crate) fn translate_content_blocks_to_v2(
    blocks: Vec<v1::ContentBlock>,
) -> Vec<v2::ContentBlock> {
    blocks
        .into_iter()
        .map(translate_content_block_to_v2)
        .collect()
}

fn translate_content_block_to_v2(block: v1::ContentBlock) -> v2::ContentBlock {
    match block {
        v1::ContentBlock::Text(text) => {
            v2::ContentBlock::Text(v2::TextContent::new(text.text).meta(text.meta))
        }
        v1::ContentBlock::Image(image) => v2::ContentBlock::Image(
            v2::ImageContent::new(image.data, image.mime_type)
                .uri(image.uri)
                .meta(image.meta),
        ),
        v1::ContentBlock::Audio(audio) => v2::ContentBlock::Audio(
            v2::AudioContent::new(audio.data, audio.mime_type).meta(audio.meta),
        ),
        v1::ContentBlock::ResourceLink(link) => v2::ContentBlock::ResourceLink(
            v2::ResourceLink::new(link.name, link.uri)
                .title(link.title)
                .description(link.description)
                .mime_type(link.mime_type.map(v2::MediaType::new))
                .size(link.size.and_then(|size| u64::try_from(size).ok()))
                .meta(link.meta),
        ),
        v1::ContentBlock::Resource(resource) => {
            let inner = match resource.resource {
                v1::EmbeddedResourceResource::TextResourceContents(text) => {
                    v2::EmbeddedResourceResource::TextResourceContents(
                        v2::TextResourceContents::new(text.text, text.uri)
                            .mime_type(text.mime_type.map(v2::MediaType::new))
                            .meta(text.meta),
                    )
                }
                v1::EmbeddedResourceResource::BlobResourceContents(blob) => {
                    v2::EmbeddedResourceResource::BlobResourceContents(
                        v2::BlobResourceContents::new(blob.blob, blob.uri)
                            .mime_type(blob.mime_type.map(v2::MediaType::new))
                            .meta(blob.meta),
                    )
                }
                _ => v2::EmbeddedResourceResource::TextResourceContents(
                    v2::TextResourceContents::new("", ""),
                ),
            };
            v2::ContentBlock::Resource(v2::EmbeddedResource::new(inner).meta(resource.meta))
        }
        _ => v2::ContentBlock::Text(v2::TextContent::new("")),
    }
}

pub(crate) fn translate_content_block_to_v1(block: &v2::ContentBlock) -> v1::ContentBlock {
    match block {
        v2::ContentBlock::Text(text) => {
            v1::ContentBlock::Text(v1::TextContent::new(text.text.clone()).meta(text.meta.clone()))
        }
        v2::ContentBlock::Image(image) => v1::ContentBlock::Image(
            v1::ImageContent::new(image.data.clone(), image.mime_type.to_string())
                .uri(image.uri.clone())
                .meta(image.meta.clone()),
        ),
        v2::ContentBlock::Audio(audio) => v1::ContentBlock::Audio(
            v1::AudioContent::new(audio.data.clone(), audio.mime_type.to_string())
                .meta(audio.meta.clone()),
        ),
        v2::ContentBlock::ResourceLink(link) => v1::ContentBlock::ResourceLink(
            v1::ResourceLink::new(link.name.clone(), link.uri.clone())
                .title(link.title.clone())
                .description(link.description.clone())
                .mime_type(link.mime_type.as_ref().map(ToString::to_string))
                .size(link.size.and_then(|size| i64::try_from(size).ok()))
                .meta(link.meta.clone()),
        ),
        v2::ContentBlock::Resource(resource) => {
            let inner = match &resource.resource {
                v2::EmbeddedResourceResource::TextResourceContents(text) => {
                    v1::EmbeddedResourceResource::TextResourceContents(
                        v1::TextResourceContents::new(text.text.clone(), text.uri.clone())
                            .mime_type(text.mime_type.as_ref().map(ToString::to_string))
                            .meta(text.meta.clone()),
                    )
                }
                v2::EmbeddedResourceResource::BlobResourceContents(blob) => {
                    v1::EmbeddedResourceResource::BlobResourceContents(
                        v1::BlobResourceContents::new(blob.blob.clone(), blob.uri.clone())
                            .mime_type(blob.mime_type.as_ref().map(ToString::to_string))
                            .meta(blob.meta.clone()),
                    )
                }
                _ => v1::EmbeddedResourceResource::TextResourceContents(
                    v1::TextResourceContents::new("", ""),
                ),
            };
            v1::ContentBlock::Resource(v1::EmbeddedResource::new(inner).meta(resource.meta.clone()))
        }
        _ => v1::ContentBlock::Text(v1::TextContent::new("")),
    }
}

pub(crate) fn translate_available_commands(
    commands: Vec<v2::AvailableCommand>,
) -> Vec<v1::AvailableCommand> {
    commands
        .into_iter()
        .filter_map(|command| match command {
            v2::AvailableCommand::Command(cmd) => {
                let input = cmd.input.and_then(|input| match input {
                    v2::AvailableCommandInput::Text(text) => {
                        Some(v1::AvailableCommandInput::Unstructured(
                            v1::UnstructuredCommandInput::new(text.hint).meta(text.meta),
                        ))
                    }
                    _ => None,
                });
                Some(
                    v1::AvailableCommand::new(cmd.name, cmd.description)
                        .input(input)
                        .meta(cmd.meta),
                )
            }
            _ => None,
        })
        .collect()
}

pub(crate) fn translate_new_session_response(
    response: v2::NewSessionResponse,
) -> (v1::NewSessionResponse, Option<v1::AvailableCommandsUpdate>) {
    let commands = (!response.available_commands.is_empty()).then(|| {
        v1::AvailableCommandsUpdate::new(translate_available_commands(response.available_commands))
    });
    let session = v1::NewSessionResponse::new(response.session_id.0.to_string())
        .config_options(translate_config_options(response.config_options))
        .meta(response.meta);
    (session, commands)
}

pub(crate) fn translate_resume_session_response(
    session_id: v1::SessionId,
    response: v2::ResumeSessionResponse,
) -> (v1::NewSessionResponse, Option<v1::AvailableCommandsUpdate>) {
    let commands = (!response.available_commands.is_empty()).then(|| {
        v1::AvailableCommandsUpdate::new(translate_available_commands(response.available_commands))
    });
    let session = v1::NewSessionResponse::new(session_id)
        .config_options(translate_config_options(response.config_options))
        .meta(response.meta);
    (session, commands)
}

pub(crate) fn translate_session_info(info: v2::SessionInfo) -> v1::SessionInfo {
    let mut out = v1::SessionInfo::new(info.session_id.0.to_string(), info.cwd.into_inner())
        .title(info.title)
        .updated_at(info.updated_at)
        .meta(info.meta);
    out.additional_directories = info
        .additional_directories
        .into_iter()
        .map(v2::AbsolutePath::into_inner)
        .collect();
    out
}

pub(crate) fn translate_stop_reason(
    stop_reason: Option<v2::StopReason>,
) -> Result<v1::PromptResponse, String> {
    match stop_reason {
        None | Some(v2::StopReason::EndTurn) => {
            Ok(v1::PromptResponse::new(v1::StopReason::EndTurn))
        }
        Some(v2::StopReason::Cancelled) => Ok(v1::PromptResponse::new(v1::StopReason::Cancelled)),
        Some(v2::StopReason::MaxTokens) => Ok(v1::PromptResponse::new(v1::StopReason::MaxTokens)),
        Some(v2::StopReason::MaxTurnRequests) => {
            Ok(v1::PromptResponse::new(v1::StopReason::MaxTurnRequests))
        }
        Some(v2::StopReason::Refusal) => Ok(v1::PromptResponse::new(v1::StopReason::Refusal)),
        Some(v2::StopReason::Error(err)) => Err(err
            .error
            .map(|error| error.to_string())
            .unwrap_or_else(|| "ACP v2 turn ended with error".into())),
        Some(v2::StopReason::Other(other)) => Err(format!(
            "ACP v2 turn stopped with unsupported reason: {}",
            other.stop_reason
        )),
        Some(_) => Err("ACP v2 turn stopped with unrecognized reason".into()),
    }
}

pub(crate) fn translate_tool_status(status: &v2::ToolCallStatus) -> v1::ToolCallStatus {
    match status {
        v2::ToolCallStatus::Pending => v1::ToolCallStatus::Pending,
        v2::ToolCallStatus::InProgress | v2::ToolCallStatus::Paused => {
            v1::ToolCallStatus::InProgress
        }
        v2::ToolCallStatus::Completed => v1::ToolCallStatus::Completed,
        v2::ToolCallStatus::Failed | v2::ToolCallStatus::Cancelled => v1::ToolCallStatus::Failed,
        _ => v1::ToolCallStatus::InProgress,
    }
}

pub(crate) fn translate_tool_kind(kind: &v2::ToolKind) -> v1::ToolKind {
    match kind {
        v2::ToolKind::Read => v1::ToolKind::Read,
        v2::ToolKind::Edit => v1::ToolKind::Edit,
        v2::ToolKind::Delete => v1::ToolKind::Delete,
        v2::ToolKind::Move => v1::ToolKind::Move,
        v2::ToolKind::Search => v1::ToolKind::Search,
        v2::ToolKind::Execute => v1::ToolKind::Execute,
        v2::ToolKind::Think => v1::ToolKind::Think,
        v2::ToolKind::Fetch => v1::ToolKind::Fetch,
        v2::ToolKind::SwitchMode => v1::ToolKind::SwitchMode,
        _ => v1::ToolKind::Other,
    }
}

fn translate_tool_locations(locations: &[v2::ToolCallLocation]) -> Vec<v1::ToolCallLocation> {
    locations
        .iter()
        .map(|loc| {
            v1::ToolCallLocation::new(loc.path.0.clone())
                .line(loc.line.map(std::num::NonZeroU32::get))
                .meta(loc.meta.clone())
        })
        .collect()
}

fn translate_tool_content_item(item: &v2::ToolCallContent) -> v1::ToolCallContent {
    match item {
        v2::ToolCallContent::Content(content) => v1::ToolCallContent::Content(v1::Content::new(
            translate_content_block_to_v1(&content.content),
        )),
        v2::ToolCallContent::Diff(diff) => {
            let summary = if let Some(patch) = &diff.patch {
                format!("{patch:?}")
            } else {
                diff.changes
                    .iter()
                    .map(|change| match &change.operation {
                        v2::DiffChangeOperation::Add(c) => format!("+ {}", c.path.0.display()),
                        v2::DiffChangeOperation::Delete(c) => format!("- {}", c.path.0.display()),
                        v2::DiffChangeOperation::Modify(c) => format!("~ {}", c.path.0.display()),
                        v2::DiffChangeOperation::Move(c) => {
                            format!("{} -> {}", c.old_path.0.display(), c.path.0.display())
                        }
                        v2::DiffChangeOperation::Copy(c) => {
                            format!("{} => {}", c.old_path.0.display(), c.path.0.display())
                        }
                        _ => "change".into(),
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let first_path = diff
                .changes
                .first()
                .and_then(|change| match &change.operation {
                    v2::DiffChangeOperation::Add(c)
                    | v2::DiffChangeOperation::Delete(c)
                    | v2::DiffChangeOperation::Modify(c) => Some(c.path.0.clone()),
                    v2::DiffChangeOperation::Move(c) | v2::DiffChangeOperation::Copy(c) => {
                        Some(c.path.0.clone())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| PathBuf::from("."));
            v1::ToolCallContent::Diff(v1::Diff::new(first_path, summary).meta(diff.meta.clone()))
        }
        v2::ToolCallContent::Terminal(terminal) => v1::ToolCallContent::Terminal(
            v1::Terminal::new(terminal.terminal_id.0.to_string()).meta(terminal.meta.clone()),
        ),
        v2::ToolCallContent::Session(reference) => v1::ToolCallContent::Session(
            v1::SessionReference::new(reference.session_id.0.to_string())
                .meta(reference.meta.clone()),
        ),
        _ => v1::ToolCallContent::Content(v1::Content::new(v1::ContentBlock::Text(
            v1::TextContent::new(""),
        ))),
    }
}

fn translate_tool_call_new(tool: &v2::ToolCallUpdate) -> v1::ToolCall {
    let mut call = v1::ToolCall::new(
        tool.tool_call_id.0.to_string(),
        tool.title
            .as_opt_ref()
            .flatten()
            .cloned()
            .unwrap_or_default(),
    )
    .kind(
        tool.kind
            .as_opt_ref()
            .flatten()
            .map(translate_tool_kind)
            .unwrap_or(v1::ToolKind::Other),
    )
    .status(
        tool.status
            .as_opt_ref()
            .flatten()
            .map(translate_tool_status)
            .unwrap_or(v1::ToolCallStatus::Pending),
    );
    if let MaybeUndefined::Value(name) = &tool.name {
        call = call.name(name.clone());
    }
    if let MaybeUndefined::Value(content) = &tool.content {
        call = call.content(content.iter().map(translate_tool_content_item).collect());
    }
    if let MaybeUndefined::Value(locations) = &tool.locations {
        call = call.locations(translate_tool_locations(locations));
    }
    if let MaybeUndefined::Value(raw_input) = &tool.raw_input {
        call = call.raw_input(raw_input.clone());
    }
    if let MaybeUndefined::Value(raw_output) = &tool.raw_output {
        call = call.raw_output(raw_output.clone());
    }
    if let MaybeUndefined::Value(meta) = &tool.meta {
        call = call.meta(meta.clone());
    }
    call
}

fn translate_tool_call_patch(
    patch: &v2::ToolCallUpdate,
    stored: &v2::ToolCallUpdate,
) -> v1::ToolCallUpdate {
    let mut fields = v1::ToolCallUpdateFields::new();
    if let MaybeUndefined::Value(kind) = &patch.kind {
        fields = fields.kind(translate_tool_kind(kind));
    }
    if let MaybeUndefined::Value(status) = &patch.status {
        fields = fields.status(translate_tool_status(status));
    } else if patch.status.is_null() {
        fields = fields.status(v1::ToolCallStatus::Pending);
    }
    if let MaybeUndefined::Value(title) = &patch.title {
        fields = fields.title(title.clone());
    }
    if let MaybeUndefined::Value(name) = &patch.name {
        fields = fields.name(name.clone());
    }
    if let MaybeUndefined::Value(content) = &patch.content {
        fields = fields.content(
            content
                .iter()
                .map(translate_tool_content_item)
                .collect::<Vec<_>>(),
        );
    } else if patch.content.is_null() {
        fields = fields.content(Vec::new());
    }
    if let MaybeUndefined::Value(locations) = &patch.locations {
        fields = fields.locations(translate_tool_locations(locations));
    } else if patch.locations.is_null() {
        fields = fields.locations(Vec::new());
    }
    if let MaybeUndefined::Value(raw_input) = &patch.raw_input {
        fields = fields.raw_input(raw_input.clone());
    }
    if let MaybeUndefined::Value(raw_output) = &patch.raw_output {
        fields = fields.raw_output(raw_output.clone());
    }
    if patch.content.is_undefined()
        && let MaybeUndefined::Value(content) = &stored.content
    {
        let _ = content;
    }
    v1::ToolCallUpdate::new(patch.tool_call_id.0.to_string(), fields).meta(match &patch.meta {
        MaybeUndefined::Value(meta) => Some(meta.clone()),
        _ => None,
    })
}

fn translate_plan(plan: v2::PlanUpdate) -> v1::Plan {
    let entries = match plan.plan {
        v2::PlanUpdateContent::Items(items) => items
            .entries
            .into_iter()
            .map(|entry| {
                let priority = match entry.priority {
                    v2::PlanEntryPriority::High => v1::PlanEntryPriority::High,
                    v2::PlanEntryPriority::Low => v1::PlanEntryPriority::Low,
                    _ => v1::PlanEntryPriority::Medium,
                };
                let status = match entry.status {
                    v2::PlanEntryStatus::InProgress => v1::PlanEntryStatus::InProgress,
                    v2::PlanEntryStatus::Completed => v1::PlanEntryStatus::Completed,
                    _ => v1::PlanEntryStatus::Pending,
                };
                v1::PlanEntry::new(entry.content, priority, status).meta(entry.meta)
            })
            .collect(),
        v2::PlanUpdateContent::Markdown(markdown) => markdown
            .content
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| {
                v1::PlanEntry::new(
                    line.to_owned(),
                    v1::PlanEntryPriority::Medium,
                    v1::PlanEntryStatus::Pending,
                )
            })
            .collect(),
        _ => Vec::new(),
    };
    v1::Plan::new(entries).meta(plan.meta)
}

/// Stateful per-connection translator for parent-session ACP v2 updates.
#[derive(Default)]
pub(crate) struct V2UpdateTranslator {
    seen_tools: HashMap<String, v2::ToolCallUpdate>,
    tool_order: VecDeque<String>,
    seen_chunk_messages: HashSet<String>,
    last_usage: (u64, u64),
}

impl V2UpdateTranslator {
    pub(crate) fn reset_turn_messages(&mut self) {
        self.seen_chunk_messages.clear();
    }

    fn record_chunk_message(&mut self, prefix: &str, id: &v2::MessageId) {
        if self.seen_chunk_messages.len() >= MAX_SEEN_MESSAGES {
            self.seen_chunk_messages.clear();
        }
        self.seen_chunk_messages
            .insert(format!("{prefix}:{}", id.0));
    }

    fn has_chunk_message(&self, prefix: &str, id: &v2::MessageId) -> bool {
        self.seen_chunk_messages
            .contains(&format!("{prefix}:{}", id.0))
    }

    fn evict_tools_if_full(&mut self) {
        while self.seen_tools.len() >= MAX_SEEN_TOOLS {
            let Some(oldest) = self.tool_order.pop_front() else {
                self.seen_tools.clear();
                break;
            };
            self.seen_tools.remove(&oldest);
        }
    }

    fn upsert_tool(
        &mut self,
        session_id: &v1::SessionId,
        update: v2::ToolCallUpdate,
    ) -> v1::SessionNotification {
        let key = update.tool_call_id.0.to_string();
        if let Some(stored) = self.seen_tools.get_mut(&key) {
            let translated = translate_tool_call_patch(&update, stored);
            stored.apply_update(update);
            v1::SessionNotification::new(
                session_id.clone(),
                v1::SessionUpdate::ToolCallUpdate(translated),
            )
        } else {
            self.evict_tools_if_full();
            let call = translate_tool_call_new(&update);
            self.tool_order.push_back(key.clone());
            self.seen_tools.insert(key, update);
            v1::SessionNotification::new(session_id.clone(), v1::SessionUpdate::ToolCall(call))
        }
    }

    pub(crate) fn translate_tool_subject(
        &mut self,
        session_id: &v1::SessionId,
        tool: v2::ToolCallUpdate,
    ) -> Vec<v1::SessionNotification> {
        vec![self.upsert_tool(session_id, tool)]
    }

    pub(crate) fn translate(
        &mut self,
        session_id: &v1::SessionId,
        update: v2::SessionUpdate,
    ) -> Vec<v1::SessionNotification> {
        match update {
            v2::SessionUpdate::UserMessageChunk(chunk) => {
                self.record_chunk_message("user", &chunk.message_id);
                vec![v1::SessionNotification::new(
                    session_id.clone(),
                    v1::SessionUpdate::UserMessageChunk(
                        v1::ContentChunk::new(translate_content_block_to_v1(&chunk.content))
                            .message_id(v1::MessageId::new(chunk.message_id.0.to_string()))
                            .meta(chunk.meta),
                    ),
                )]
            }
            v2::SessionUpdate::UserMessage(message) => {
                if self.has_chunk_message("user", &message.message_id) {
                    return Vec::new();
                }
                let MaybeUndefined::Value(blocks) = message.content else {
                    return Vec::new();
                };
                let message_id = v1::MessageId::new(message.message_id.0.to_string());
                blocks
                    .iter()
                    .map(|block| {
                        v1::SessionNotification::new(
                            session_id.clone(),
                            v1::SessionUpdate::UserMessageChunk(
                                v1::ContentChunk::new(translate_content_block_to_v1(block))
                                    .message_id(message_id.clone()),
                            ),
                        )
                    })
                    .collect()
            }
            v2::SessionUpdate::AgentMessageChunk(chunk) => {
                self.record_chunk_message("agent", &chunk.message_id);
                vec![v1::SessionNotification::new(
                    session_id.clone(),
                    v1::SessionUpdate::AgentMessageChunk(
                        v1::ContentChunk::new(translate_content_block_to_v1(&chunk.content))
                            .message_id(v1::MessageId::new(chunk.message_id.0.to_string()))
                            .meta(chunk.meta),
                    ),
                )]
            }
            v2::SessionUpdate::AgentMessage(message) => {
                if self.has_chunk_message("agent", &message.message_id) {
                    return Vec::new();
                }
                let MaybeUndefined::Value(blocks) = message.content else {
                    return Vec::new();
                };
                let message_id = v1::MessageId::new(message.message_id.0.to_string());
                blocks
                    .iter()
                    .map(|block| {
                        v1::SessionNotification::new(
                            session_id.clone(),
                            v1::SessionUpdate::AgentMessageChunk(
                                v1::ContentChunk::new(translate_content_block_to_v1(block))
                                    .message_id(message_id.clone()),
                            ),
                        )
                    })
                    .collect()
            }
            v2::SessionUpdate::AgentThoughtChunk(chunk) => {
                self.record_chunk_message("thought", &chunk.message_id);
                vec![v1::SessionNotification::new(
                    session_id.clone(),
                    v1::SessionUpdate::AgentThoughtChunk(
                        v1::ContentChunk::new(translate_content_block_to_v1(&chunk.content))
                            .message_id(v1::MessageId::new(chunk.message_id.0.to_string()))
                            .meta(chunk.meta),
                    ),
                )]
            }
            v2::SessionUpdate::AgentThought(message) => {
                if self.has_chunk_message("thought", &message.message_id) {
                    return Vec::new();
                }
                let MaybeUndefined::Value(blocks) = message.content else {
                    return Vec::new();
                };
                let message_id = v1::MessageId::new(message.message_id.0.to_string());
                blocks
                    .iter()
                    .map(|block| {
                        v1::SessionNotification::new(
                            session_id.clone(),
                            v1::SessionUpdate::AgentThoughtChunk(
                                v1::ContentChunk::new(translate_content_block_to_v1(block))
                                    .message_id(message_id.clone()),
                            ),
                        )
                    })
                    .collect()
            }
            v2::SessionUpdate::ToolCallUpdate(update) => vec![self.upsert_tool(session_id, update)],
            v2::SessionUpdate::ToolCallContentChunk(chunk) => {
                let key = chunk.tool_call_id.0.to_string();
                if !self.seen_tools.contains_key(&key) {
                    self.evict_tools_if_full();
                    self.tool_order.push_back(key.clone());
                    self.seen_tools.insert(
                        key.clone(),
                        v2::ToolCallUpdate::new(chunk.tool_call_id.clone()).content(vec![]),
                    );
                }
                let stored = self.seen_tools.get_mut(&key).expect("inserted tool");
                let mut content = match &stored.content {
                    MaybeUndefined::Value(existing) => existing.clone(),
                    _ => Vec::new(),
                };
                content.push(chunk.content);
                stored.content = MaybeUndefined::Value(content.clone());
                let fields = v1::ToolCallUpdateFields::new().content(
                    content
                        .iter()
                        .map(translate_tool_content_item)
                        .collect::<Vec<_>>(),
                );
                vec![v1::SessionNotification::new(
                    session_id.clone(),
                    v1::SessionUpdate::ToolCallUpdate(
                        v1::ToolCallUpdate::new(key, fields).meta(chunk.meta),
                    ),
                )]
            }
            v2::SessionUpdate::PlanUpdate(plan) => vec![v1::SessionNotification::new(
                session_id.clone(),
                v1::SessionUpdate::Plan(translate_plan(plan)),
            )],
            v2::SessionUpdate::AvailableCommandsUpdate(update) => {
                vec![v1::SessionNotification::new(
                    session_id.clone(),
                    v1::SessionUpdate::AvailableCommandsUpdate(
                        v1::AvailableCommandsUpdate::new(translate_available_commands(
                            update.available_commands,
                        ))
                        .meta(update.meta),
                    ),
                )]
            }
            v2::SessionUpdate::ConfigOptionUpdate(update) => {
                vec![v1::SessionNotification::new(
                    session_id.clone(),
                    v1::SessionUpdate::ConfigOptionUpdate(
                        v1::ConfigOptionUpdate::new(translate_config_options(
                            update.config_options,
                        ))
                        .meta(update.meta),
                    ),
                )]
            }
            v2::SessionUpdate::UsageUpdate(update) => {
                let used = match update.used {
                    MaybeUndefined::Value(value) => value,
                    MaybeUndefined::Null => 0,
                    MaybeUndefined::Undefined => self.last_usage.0,
                };
                let size = match update.size {
                    MaybeUndefined::Value(value) => value,
                    MaybeUndefined::Null => 0,
                    MaybeUndefined::Undefined => self.last_usage.1,
                };
                self.last_usage = (used, size);
                vec![v1::SessionNotification::new(
                    session_id.clone(),
                    v1::SessionUpdate::UsageUpdate(v1::UsageUpdate::new(used, size).meta(
                        match update.meta {
                            MaybeUndefined::Value(meta) => Some(meta),
                            _ => None,
                        },
                    )),
                )]
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn config_options_and_values_translate_between_v2_and_v1() {
        let v2_opt: v2::SessionConfigOption = serde_json::from_value(json!({
            "configId": "model-id",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": "m1",
            "options": [{
                "groupId": "grp",
                "name": "Models",
                "options": [{"value": "m1", "name": "Model 1"}, {"value": "m2", "name": "Model 2"}]
            }]
        }))
        .unwrap();
        let v2_bool: v2::SessionConfigOption = serde_json::from_value(json!({
            "configId": "fast",
            "name": "Fast",
            "type": "boolean",
            "currentValue": true
        }))
        .unwrap();
        let v1_opts = translate_config_options(vec![v2_opt, v2_bool]);
        assert_eq!(v1_opts.len(), 2);
        assert_eq!(v1_opts[0].id.0.as_ref(), "model-id");
        assert_eq!(
            v1_opts[0].category,
            Some(v1::SessionConfigOptionCategory::Model)
        );
        assert_eq!(v1_opts[1].id.0.as_ref(), "fast");
        assert_eq!(
            serde_json::to_value(translate_config_value_to_v2(
                v1::SessionConfigOptionValue::value_id("m2")
            ))
            .unwrap(),
            json!({"type": "id", "value": "m2"})
        );
        assert_eq!(
            serde_json::to_value(translate_config_value_to_v2(
                v1::SessionConfigOptionValue::boolean(false)
            ))
            .unwrap(),
            json!({"type": "boolean", "value": false})
        );
    }

    #[test]
    fn tool_upsert_content_chunks_and_usage_patch_translate_cleanly() {
        let mut translator = V2UpdateTranslator::default();
        let session = v1::SessionId::new("s1");
        let first = v2::ToolCallUpdate::new("t1")
            .title("Read file")
            .kind(v2::ToolKind::Read)
            .status(v2::ToolCallStatus::InProgress);
        let mapped = translator.translate(&session, v2::SessionUpdate::ToolCallUpdate(first));
        assert!(matches!(
            mapped.as_slice(),
            [v1::SessionNotification { update: v1::SessionUpdate::ToolCall(call), .. }]
                if call.tool_call_id.0.as_ref() == "t1" && call.status == v1::ToolCallStatus::InProgress
        ));
        let chunk = v2::ToolCallContentChunk::new(
            "t1",
            v2::ContentBlock::Text(v2::TextContent::new("hello")),
        );
        let mapped = translator.translate(&session, v2::SessionUpdate::ToolCallContentChunk(chunk));
        assert!(matches!(
            mapped.as_slice(),
            [v1::SessionNotification { update: v1::SessionUpdate::ToolCallUpdate(update), .. }]
                if update.fields.content.as_ref().is_some_and(|c| c.len() == 1)
        ));
        let done = v2::ToolCallUpdate::new("t1").status(v2::ToolCallStatus::Completed);
        let mapped = translator.translate(&session, v2::SessionUpdate::ToolCallUpdate(done));
        assert!(matches!(
            mapped.as_slice(),
            [v1::SessionNotification { update: v1::SessionUpdate::ToolCallUpdate(update), .. }]
                if update.fields.status == Some(v1::ToolCallStatus::Completed)
        ));

        let u1 = v2::UsageUpdate::new().used(42).size(1000);
        let mapped = translator.translate(&session, v2::SessionUpdate::UsageUpdate(u1));
        assert!(matches!(
            mapped.as_slice(),
            [v1::SessionNotification { update: v1::SessionUpdate::UsageUpdate(u), .. }]
                if u.used == 42 && u.size == 1000
        ));
        let u2 = v2::UsageUpdate::new().used(99);
        let mapped = translator.translate(&session, v2::SessionUpdate::UsageUpdate(u2));
        assert!(matches!(
            mapped.as_slice(),
            [v1::SessionNotification { update: v1::SessionUpdate::UsageUpdate(u), .. }]
                if u.used == 99 && u.size == 1000
        ));
    }

    #[test]
    fn stop_reasons_translate_honestly() {
        assert_eq!(
            translate_stop_reason(None).unwrap().stop_reason,
            v1::StopReason::EndTurn
        );
        assert_eq!(
            translate_stop_reason(Some(v2::StopReason::Cancelled))
                .unwrap()
                .stop_reason,
            v1::StopReason::Cancelled
        );
        assert!(
            translate_stop_reason(Some(v2::StopReason::Error(v2::ErrorStopReason::new()))).is_err()
        );
    }

    #[test]
    fn initialize_response_translates_http_mcp_capability() {
        let mut session = v2::SessionCapabilities::new();
        session.mcp = Some(v2::McpCapabilities::new().http(v2::McpHttpCapabilities::new()));
        let mut caps = v2::AgentCapabilities::new();
        caps.session = Some(session);
        let response = v2::InitializeResponse::new(
            ProtocolVersion::V2,
            v2::Implementation::new("agent", "1.0"),
        )
        .capabilities(caps);
        let translated = translate_initialize_response(response);
        assert!(translated.agent_capabilities.mcp_capabilities.http);

        let mut without_http = v2::SessionCapabilities::new();
        without_http.mcp = Some(v2::McpCapabilities::new());
        let mut caps2 = v2::AgentCapabilities::new();
        caps2.session = Some(without_http);
        let response2 = v2::InitializeResponse::new(
            ProtocolVersion::V2,
            v2::Implementation::new("agent", "1.0"),
        )
        .capabilities(caps2);
        let translated2 = translate_initialize_response(response2);
        assert!(!translated2.agent_capabilities.mcp_capabilities.http);
    }
}
