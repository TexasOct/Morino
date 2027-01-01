//! Durable daemon-owned Agent, preset, and terminal Agent configuration.
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use morino_agent_protocol::ModelCatalog;
use morino_domain::workspace::TerminalAgentKind;
use morino_protocol::{OperationRequest, Outcome};
use morino_sync::PoisonExt;
use morino_terminal_agents::TerminalAgentOverrides;
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    host_agents::{
        WireAgentEntryKind, WireAgentPreset, WireAgentProbe, WireAgentProbeStatus,
        WireHostAgentIdRequest, WireHostAgentPresetUpsertRequest, WireHostAgentsServiceRequest,
        WireHostAgentsSnapshot, WireHostNamingUpdateRequest, WireHostSessionAgentUpsertRequest,
        WireHostTerminalAgentReorderRequest, WireHostTerminalAgentUpsertRequest, WireNamingConfig,
        WireNamingSource, WireNamingStatus, WireSessionAgentConfig, WireSessionAgentKind,
        WireTerminalAgentConfig,
    },
};
use serde::Deserialize;

use crate::{
    backend::{agents_probe_cache::AgentProbeCache, state::DaemonState},
    ipc::outcome::{completed, failed},
};

const BUILTIN_SESSION_IDS: &[&str] = &["claude", "codex", "pi", "agy"];

fn seed_session_agent(
    id: &str,
    label: &str,
    protocol: &str,
    default_bin: &str,
    env_var: &str,
    supports_system_prompt: bool,
) -> WireSessionAgentConfig {
    WireSessionAgentConfig {
        id: id.to_owned(),
        label: label.to_owned(),
        kind: WireSessionAgentKind::Builtin,
        protocol: protocol.to_owned(),
        enabled: true,
        executable: String::new(),
        args: Vec::new(),
        env: Vec::new(),
        supports_system_prompt,
        default_bin: default_bin.to_owned(),
        env_var: Some(env_var.to_owned()),
        probe: WireAgentProbe::default(),
    }
}

fn default_session_agents() -> Vec<WireSessionAgentConfig> {
    vec![
        seed_session_agent(
            "claude",
            "Claude Code",
            "custom",
            "claude",
            "MORINO_CLAUDE_PATH",
            true,
        ),
        seed_session_agent(
            "codex",
            "Codex",
            "custom",
            "codex",
            "MORINO_CODEX_PATH",
            true,
        ),
        seed_session_agent("pi", "Pi", "custom", "pi", "MORINO_PI_PATH", true),
        seed_session_agent("agy", "Antigravity", "acp", "agy", "MORINO_AGY_PATH", false),
    ]
}

/// Stable built-in terminal Agent identifier.
pub(crate) fn terminal_agent_id(kind: TerminalAgentKind) -> &'static str {
    kind.name()
}

fn terminal_agent_defaults(kind: TerminalAgentKind) -> (&'static str, &'static str, bool) {
    let (default_bin, env_var) = match kind {
        TerminalAgentKind::ClaudeCode => ("claude", "MORINO_CLAUDE_BIN"),
        TerminalAgentKind::Codex => ("codex", "MORINO_CODEX_BIN"),
        TerminalAgentKind::OpenCode => ("opencode", "MORINO_OPENCODE_BIN"),
        TerminalAgentKind::Pi => ("pi", "MORINO_PI_BIN"),
        TerminalAgentKind::Antigravity => ("agy", "MORINO_AGY_BIN"),
        TerminalAgentKind::Kilo => ("kilo", "MORINO_KILO_BIN"),
        TerminalAgentKind::Cursor => ("cursor-agent", "MORINO_CURSOR_BIN"),
        TerminalAgentKind::Copilot => ("copilot", "MORINO_COPILOT_BIN"),
        TerminalAgentKind::Droid => ("droid", "MORINO_DROID_BIN"),
    };
    let exact_resume = matches!(
        kind,
        TerminalAgentKind::ClaudeCode
            | TerminalAgentKind::Codex
            | TerminalAgentKind::OpenCode
            | TerminalAgentKind::Pi
    );
    (default_bin, env_var, exact_resume)
}

fn default_terminal_agents() -> Vec<WireTerminalAgentConfig> {
    TerminalAgentKind::ALL
        .iter()
        .copied()
        .enumerate()
        .map(|(order, kind)| {
            let (default_bin, env_var, exact_resume) = terminal_agent_defaults(kind);
            WireTerminalAgentConfig {
                id: terminal_agent_id(kind).to_owned(),
                label: kind.name().to_owned(),
                kind: WireAgentEntryKind::Builtin,
                enabled: true,
                executable: String::new(),
                args: Vec::new(),
                env: Vec::new(),
                default_bin: default_bin.to_owned(),
                env_var: Some(env_var.to_owned()),
                exact_resume,
                order: order as u32,
                probe: WireAgentProbe::default(),
            }
        })
        .collect()
}

fn default_snapshot() -> WireHostAgentsSnapshot {
    WireHostAgentsSnapshot {
        schema: WIRE_SCHEMA_VERSION,
        session_agents: default_session_agents(),
        presets: Vec::new(),
        terminal_agents: default_terminal_agents(),
        naming: WireNamingConfig::default_enabled(),
    }
}

fn load_snapshot(path: Option<&Path>) -> WireHostAgentsSnapshot {
    let Some(path) = path else {
        return default_snapshot();
    };
    let body = match fs::read_to_string(path) {
        Ok(body) => body,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return default_snapshot(),
        Err(error) => {
            eprintln!(
                "could not read agents config {}: {error}; using defaults",
                path.display()
            );
            return default_snapshot();
        }
    };
    match serde_json::from_str::<WireHostAgentsSnapshot>(&body) {
        Ok(mut snapshot) => {
            snapshot.schema = WIRE_SCHEMA_VERSION;
            snapshot
        }
        Err(error) => {
            eprintln!(
                "could not parse agents config {}: {error}; using defaults",
                path.display()
            );
            default_snapshot()
        }
    }
}

fn persist_snapshot(
    path: &Path,
    snapshot: &WireHostAgentsSnapshot,
) -> Result<(), WireBackendError> {
    let directory = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .ok_or_else(|| {
            WireBackendError::new(
                WireErrorCode::WriteFailed,
                "agents config path has no parent directory",
            )
        })?;
    fs::create_dir_all(directory).map_err(|error| {
        WireBackendError::new(
            WireErrorCode::WriteFailed,
            format!("could not create agents config directory: {error}"),
        )
    })?;
    let body = serde_json::to_vec_pretty(snapshot).map_err(|error| {
        WireBackendError::new(
            WireErrorCode::WriteFailed,
            format!("could not encode agents config: {error}"),
        )
    })?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let temp_path = directory.join(format!(
        ".agents-config.json.{}.{}.tmp",
        std::process::id(),
        stamp
    ));
    let written = (|| {
        let mut file = File::create(&temp_path)?;
        file.write_all(&body)?;
        file.sync_all()?;
        fs::rename(&temp_path, path)
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&temp_path);
        return Err(WireBackendError::new(
            WireErrorCode::WriteFailed,
            format!("could not save agents config: {error}"),
        ));
    }
    Ok(())
}

fn clear_probes(snapshot: &mut WireHostAgentsSnapshot) {
    for agent in &mut snapshot.session_agents {
        agent.probe = WireAgentProbe::default();
    }
    for agent in &mut snapshot.terminal_agents {
        agent.probe = WireAgentProbe::default();
    }
    snapshot.naming.status = None;
}

pub(crate) type NamingCatalogValidator =
    Arc<dyn Fn(&str, Option<&str>, Option<&str>) -> Result<(), WireBackendError> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NamingTarget {
    Disabled,
    Unavailable,
    Ready {
        agent: String,
        model: Option<String>,
        thinking: Option<String>,
    },
}

fn non_empty_trimmed(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn prepare_naming_source(
    snapshot: &WireHostAgentsSnapshot,
    source: WireNamingSource,
) -> Result<
    (
        WireNamingSource,
        Option<(String, Option<String>, Option<String>)>,
    ),
    WireBackendError,
> {
    match source {
        WireNamingSource::SessionAgent => Ok((WireNamingSource::SessionAgent, None)),
        WireNamingSource::Agent {
            agent,
            model,
            thinking,
        } => {
            let agent = required(&agent, "naming agent")?;
            let model = model.and_then(|value| non_empty_trimmed(&value));
            let thinking = thinking.and_then(|value| non_empty_trimmed(&value));
            let target = validate_naming_agent(snapshot, &agent)?;
            let check = (model.is_some() || thinking.is_some())
                .then(|| (target, model.clone(), thinking.clone()));
            Ok((
                WireNamingSource::Agent {
                    agent,
                    model,
                    thinking,
                },
                check,
            ))
        }
        WireNamingSource::Preset { preset } => {
            let preset_id = required(&preset, "naming preset")?;
            let Some(entry) = snapshot.presets.iter().find(|entry| entry.id == preset_id) else {
                return Err(rejected(format!("unknown agent preset: {preset_id}")));
            };
            let target = validate_naming_agent(snapshot, &entry.agent)?;
            let model = non_empty_trimmed(&entry.model);
            let thinking = non_empty_trimmed(&entry.thinking);
            let check =
                (model.is_some() || thinking.is_some()).then_some((target, model, thinking));
            Ok((WireNamingSource::Preset { preset: preset_id }, check))
        }
    }
}

pub(crate) fn validate_model_and_thinking_in_catalog(
    catalog: &ModelCatalog,
    model: Option<&str>,
    thinking: Option<&str>,
) -> Result<(), WireBackendError> {
    let matched_model = if let Some(requested_model) = model {
        if catalog.models.is_empty() {
            None
        } else {
            let found = catalog.models.iter().find(|entry| {
                entry.id == requested_model
                    || format!("{}/{}", entry.provider, entry.id) == requested_model
            });
            let Some(found) = found else {
                return Err(rejected(format!(
                    "model {requested_model} is not in the agent catalog"
                )));
            };
            Some(found)
        }
    } else {
        None
    };
    if let Some(requested_thinking) = thinking {
        if let Some(found) = matched_model {
            if let Some(caps) = catalog.capabilities_of(&found.identity())
                && !caps.levels.is_empty()
                && !caps
                    .levels
                    .iter()
                    .any(|level| level.as_str() == requested_thinking)
            {
                return Err(rejected(format!(
                    "thinking level {requested_thinking} is not supported by model {}",
                    found.identity()
                )));
            }
        } else if !catalog.capabilities.is_empty()
            && !catalog.capabilities.iter().any(|caps| {
                caps.levels
                    .iter()
                    .any(|level| level.as_str() == requested_thinking)
            })
        {
            return Err(rejected(format!(
                "thinking level {requested_thinking} is not supported by the agent catalog"
            )));
        }
    }
    Ok(())
}

fn compute_naming_agent_status(
    snapshot: &WireHostAgentsSnapshot,
    agent_id: &str,
) -> WireNamingStatus {
    let Some(agent) = snapshot
        .session_agents
        .iter()
        .find(|agent| agent.id == agent_id)
    else {
        return WireNamingStatus {
            available: false,
            reason: Some(format!("session agent {agent_id} is not configured")),
        };
    };
    if agent.kind != WireSessionAgentKind::Builtin {
        return WireNamingStatus {
            available: false,
            reason: Some(format!(
                "custom ACP session agent {agent_id} is not supported for naming"
            )),
        };
    }
    if !agent.enabled {
        return WireNamingStatus {
            available: false,
            reason: Some(format!("session agent {agent_id} is disabled")),
        };
    }
    if agent.probe.status != WireAgentProbeStatus::Ready {
        return WireNamingStatus {
            available: false,
            reason: agent
                .probe
                .error
                .clone()
                .or_else(|| Some(format!("session agent {agent_id} is not ready"))),
        };
    }
    WireNamingStatus {
        available: true,
        reason: None,
    }
}

fn compute_naming_status(snapshot: &WireHostAgentsSnapshot) -> WireNamingStatus {
    if !snapshot.naming.enabled {
        return WireNamingStatus {
            available: false,
            reason: Some("naming is disabled".into()),
        };
    }
    match &snapshot.naming.source {
        WireNamingSource::SessionAgent => {
            let builtins: Vec<_> = snapshot
                .session_agents
                .iter()
                .filter(|agent| agent.kind == WireSessionAgentKind::Builtin && agent.enabled)
                .collect();
            if builtins.is_empty() {
                WireNamingStatus {
                    available: false,
                    reason: Some("no built-in session agent is enabled".into()),
                }
            } else if builtins
                .iter()
                .any(|agent| agent.probe.status == WireAgentProbeStatus::Ready)
            {
                WireNamingStatus {
                    available: true,
                    reason: None,
                }
            } else {
                WireNamingStatus {
                    available: false,
                    reason: Some("no enabled built-in session agent is ready".into()),
                }
            }
        }
        WireNamingSource::Agent { agent, .. } => compute_naming_agent_status(snapshot, agent),
        WireNamingSource::Preset { preset } => {
            match snapshot.presets.iter().find(|entry| entry.id == *preset) {
                Some(entry) => compute_naming_agent_status(snapshot, &entry.agent),
                None => WireNamingStatus {
                    available: false,
                    reason: Some(format!("agent preset {preset} is not configured")),
                },
            }
        }
    }
}

pub(crate) struct AgentsConfigStore {
    path: Option<PathBuf>,
    state: Mutex<WireHostAgentsSnapshot>,
    probes: Arc<AgentProbeCache>,
    catalog_validator: Mutex<Option<NamingCatalogValidator>>,
    changed: tokio::sync::watch::Sender<u64>,
}

impl AgentsConfigStore {
    pub(crate) fn new(path: Option<PathBuf>) -> Self {
        let mut snapshot = load_snapshot(path.as_deref());
        clear_probes(&mut snapshot);
        let cache_path = path
            .as_ref()
            .and_then(|config_path| config_path.parent())
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(|dir| dir.join("agents-probe-cache.json"));
        let (changed, _) = tokio::sync::watch::channel(1_u64);
        let probe_changed = changed.clone();
        Self {
            path,
            state: Mutex::new(snapshot),
            probes: AgentProbeCache::new_with_notifier(
                cache_path,
                Some(Arc::new(move || {
                    probe_changed.send_modify(|rev| *rev = rev.wrapping_add(1));
                })),
            ),
            catalog_validator: Mutex::new(None),
            changed,
        }
    }

    pub(crate) fn set_catalog_validator(&self, validator: NamingCatalogValidator) {
        *self.catalog_validator.lock_or_recover() = Some(validator);
    }

    pub(crate) fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub(crate) fn in_memory() -> Self {
        Self::new(None)
    }

    fn hydrate_snapshot(
        &self,
        mut snapshot: WireHostAgentsSnapshot,
        schedule_background: bool,
    ) -> WireHostAgentsSnapshot {
        snapshot.schema = WIRE_SCHEMA_VERSION;
        for agent in &mut snapshot.session_agents {
            agent.probe = self.probes.resolve_cached_or_schedule(
                &agent.executable,
                agent.env_var.as_deref(),
                &agent.default_bin,
                schedule_background,
            );
        }
        for agent in &mut snapshot.terminal_agents {
            agent.probe = self.probes.resolve_cached_or_schedule(
                &agent.executable,
                agent.env_var.as_deref(),
                &agent.default_bin,
                schedule_background,
            );
        }
        snapshot.naming.status = Some(compute_naming_status(&snapshot));
        snapshot
    }

    pub(crate) fn snapshot(&self) -> WireHostAgentsSnapshot {
        let raw = self.state.lock_or_recover().clone();
        self.hydrate_snapshot(raw, false)
    }

    pub(crate) fn snapshot_and_refresh(&self) -> WireHostAgentsSnapshot {
        let raw = self.state.lock_or_recover().clone();
        self.hydrate_snapshot(raw, true)
    }

    pub(crate) fn warm_probes_async(&self) {
        let targets = {
            let guard = self.state.lock_or_recover();
            let mut list =
                Vec::with_capacity(guard.session_agents.len() + guard.terminal_agents.len());
            for agent in &guard.session_agents {
                list.push((
                    agent.executable.clone(),
                    agent.env_var.clone(),
                    agent.default_bin.clone(),
                ));
            }
            for agent in &guard.terminal_agents {
                list.push((
                    agent.executable.clone(),
                    agent.env_var.clone(),
                    agent.default_bin.clone(),
                ));
            }
            list
        };
        self.probes.warm_targets(targets);
    }

    pub(crate) fn is_session_agent_enabled(&self, id: &str) -> bool {
        let guard = self.state.lock_or_recover();
        guard
            .session_agents
            .iter()
            .find(|agent| agent.id == id)
            .is_none_or(|agent| agent.enabled)
    }

    fn finish(
        &self,
        guard: &mut MutexGuard<'_, WireHostAgentsSnapshot>,
        mut next: WireHostAgentsSnapshot,
        schedule_background: bool,
    ) -> Result<WireHostAgentsSnapshot, WireBackendError> {
        next.schema = WIRE_SCHEMA_VERSION;
        clear_probes(&mut next);
        if let Some(path) = &self.path {
            persist_snapshot(path, &next)?;
        }
        **guard = next.clone();
        self.changed.send_modify(|rev| *rev = rev.wrapping_add(1));
        Ok(self.hydrate_snapshot(next, schedule_background))
    }

    pub(crate) fn upsert_session_agent(
        &self,
        mut agent: WireSessionAgentConfig,
    ) -> Result<WireHostAgentsSnapshot, WireBackendError> {
        let id = agent.id.trim().to_owned();
        if id.is_empty() {
            return Err(WireBackendError::invalid(
                "session agent id cannot be empty",
            ));
        }
        agent.id = id;
        let mut guard = self.state.lock_or_recover();
        let mut next = guard.clone();
        if let Some(index) = next
            .session_agents
            .iter()
            .position(|existing| existing.id == agent.id)
        {
            let existing = next.session_agents[index].clone();
            match existing.kind {
                WireSessionAgentKind::Builtin => {
                    if agent.kind != WireSessionAgentKind::Builtin
                        || agent.protocol != existing.protocol
                    {
                        return Err(rejected(
                            "built-in session agent kind and protocol cannot be changed",
                        ));
                    }
                    agent.label = existing.label;
                    agent.protocol = existing.protocol;
                    agent.supports_system_prompt = existing.supports_system_prompt;
                    agent.default_bin = existing.default_bin;
                    agent.env_var = existing.env_var;
                    agent.executable = agent.executable.trim().to_owned();
                    agent.probe = WireAgentProbe::default();
                    next.session_agents[index] = agent;
                }
                WireSessionAgentKind::CustomAcp => {
                    validate_custom_session_agent(&mut agent)?;
                    next.session_agents[index] = agent;
                }
            }
        } else {
            if is_builtin_session_id(&agent.id) {
                return Err(rejected("built-in session agent id cannot be recreated"));
            }
            if agent.kind != WireSessionAgentKind::CustomAcp {
                return Err(rejected("only custom ACP session agents may be added"));
            }
            validate_custom_session_agent(&mut agent)?;
            next.session_agents.push(agent);
        }
        self.finish(&mut guard, next, true)
    }

    pub(crate) fn remove_session_agent(
        &self,
        id: &str,
    ) -> Result<WireHostAgentsSnapshot, WireBackendError> {
        let id = id.trim();
        let mut guard = self.state.lock_or_recover();
        let mut next = guard.clone();
        let Some(index) = next.session_agents.iter().position(|agent| agent.id == id) else {
            return Err(rejected("session agent not found"));
        };
        if next.session_agents[index].kind == WireSessionAgentKind::Builtin
            || is_builtin_session_id(id)
        {
            return Err(rejected("built-in session agents cannot be removed"));
        }
        if matches!(
            &next.naming.source,
            WireNamingSource::Agent { agent, .. } if agent == id
        ) {
            return Err(rejected(
                "session agent is currently referenced by automatic naming",
            ));
        }
        next.session_agents.remove(index);
        self.finish(&mut guard, next, false)
    }

    pub(crate) fn upsert_preset(
        &self,
        mut preset: WireAgentPreset,
    ) -> Result<WireHostAgentsSnapshot, WireBackendError> {
        let name = required(&preset.name, "preset name")?;
        let agent_id = preset.agent.trim().to_owned();
        if agent_id.is_empty() {
            return Err(WireBackendError::invalid("preset agent cannot be empty"));
        }
        let mut guard = self.state.lock_or_recover();
        let mut next = guard.clone();
        let Some(target) = next
            .session_agents
            .iter()
            .find(|agent| agent.id == agent_id)
        else {
            return Err(rejected(format!("unknown session agent: {agent_id}")));
        };
        if !preset.system_prompt.trim().is_empty() && !target.supports_system_prompt {
            return Err(WireBackendError::unsupported(format!(
                "session agent {agent_id} does not support system prompts"
            )));
        }
        preset.name = name;
        preset.agent = agent_id;
        let id = preset.id.trim().to_owned();
        if id.is_empty() {
            preset.id = generate_preset_id(&next.presets);
        } else {
            preset.id = id;
        }
        if preset.is_default {
            for existing in &mut next.presets {
                existing.is_default = false;
            }
        }
        if let Some(index) = next
            .presets
            .iter()
            .position(|existing| existing.id == preset.id)
        {
            next.presets[index] = preset;
        } else {
            next.presets.push(preset);
        }
        self.finish(&mut guard, next, false)
    }

    pub(crate) fn remove_preset(
        &self,
        id: &str,
    ) -> Result<WireHostAgentsSnapshot, WireBackendError> {
        let id = id.trim();
        let mut guard = self.state.lock_or_recover();
        let mut next = guard.clone();
        let Some(index) = next.presets.iter().position(|preset| preset.id == id) else {
            return Err(rejected("agent preset not found"));
        };
        if matches!(
            &next.naming.source,
            WireNamingSource::Preset { preset } if preset == id
        ) {
            return Err(rejected(
                "agent preset is currently referenced by automatic naming",
            ));
        }
        next.presets.remove(index);
        self.finish(&mut guard, next, false)
    }

    pub(crate) fn resolve_naming_target(&self, session_agent: Option<&str>) -> NamingTarget {
        let (enabled, agent_cfg, model, thinking) = {
            let guard = self.state.lock_or_recover();
            if !guard.naming.enabled {
                return NamingTarget::Disabled;
            }
            let (agent_id, model, thinking) = match &guard.naming.source {
                WireNamingSource::SessionAgent => {
                    let Some(id) = session_agent.and_then(non_empty_trimmed) else {
                        return NamingTarget::Unavailable;
                    };
                    (id, None, None)
                }
                WireNamingSource::Agent {
                    agent,
                    model,
                    thinking,
                } => (
                    agent.clone(),
                    model.as_deref().and_then(non_empty_trimmed),
                    thinking.as_deref().and_then(non_empty_trimmed),
                ),
                WireNamingSource::Preset { preset } => {
                    let Some(entry) = guard.presets.iter().find(|entry| entry.id == *preset) else {
                        return NamingTarget::Unavailable;
                    };
                    (
                        entry.agent.clone(),
                        non_empty_trimmed(&entry.model),
                        non_empty_trimmed(&entry.thinking),
                    )
                }
            };
            let Some(agent_cfg) = guard
                .session_agents
                .iter()
                .find(|entry| entry.id == agent_id)
                .cloned()
            else {
                return NamingTarget::Unavailable;
            };
            (true, agent_cfg, model, thinking)
        };
        if !enabled || agent_cfg.kind != WireSessionAgentKind::Builtin || !agent_cfg.enabled {
            return NamingTarget::Unavailable;
        }
        let probe = self.probes.resolve_cached_or_schedule(
            &agent_cfg.executable,
            agent_cfg.env_var.as_deref(),
            &agent_cfg.default_bin,
            false,
        );
        if probe.status == WireAgentProbeStatus::Unavailable {
            return NamingTarget::Unavailable;
        }
        NamingTarget::Ready {
            agent: agent_cfg.id,
            model,
            thinking,
        }
    }

    pub(crate) fn update_naming(
        &self,
        enabled: bool,
        source: WireNamingSource,
    ) -> Result<WireHostAgentsSnapshot, WireBackendError> {
        let validator = self.catalog_validator.lock_or_recover().clone();
        // Phase 1: validate against current snapshot and drop state lock before
        // running any potentially blocking catalog lookup.
        let (normalized_source, validation_target) = {
            let guard = self.state.lock_or_recover();
            prepare_naming_source(&guard, source)?
        };
        if let (Some(validator), Some((agent, model, thinking))) = (validator, validation_target) {
            validator(&agent, model.as_deref(), thinking.as_deref())?;
        }
        // Phase 2: re-acquire lock and re-validate references in memory before saving.
        let mut guard = self.state.lock_or_recover();
        let (revalidated_source, _) = prepare_naming_source(&guard, normalized_source)?;
        let mut next = guard.clone();
        next.naming = WireNamingConfig {
            enabled,
            source: revalidated_source,
            status: None,
        };
        self.finish(&mut guard, next, false)
    }

    pub(crate) fn upsert_terminal_agent(
        &self,
        mut agent: WireTerminalAgentConfig,
    ) -> Result<WireHostAgentsSnapshot, WireBackendError> {
        let id = agent.id.trim().to_owned();
        if id.is_empty() {
            return Err(WireBackendError::invalid(
                "terminal agent id cannot be empty",
            ));
        }
        agent.id = id;
        let mut guard = self.state.lock_or_recover();
        let mut next = guard.clone();
        if let Some(index) = next
            .terminal_agents
            .iter()
            .position(|existing| existing.id == agent.id)
        {
            let existing = next.terminal_agents[index].clone();
            match existing.kind {
                WireAgentEntryKind::Builtin => {
                    if agent.kind != WireAgentEntryKind::Builtin {
                        return Err(rejected("built-in terminal agent kind cannot be changed"));
                    }
                    agent.label = existing.label;
                    agent.kind = WireAgentEntryKind::Builtin;
                    agent.default_bin = existing.default_bin;
                    agent.env_var = existing.env_var;
                    agent.exact_resume = existing.exact_resume;
                    agent.order = existing.order;
                    agent.executable = agent.executable.trim().to_owned();
                    agent.probe = WireAgentProbe::default();
                    next.terminal_agents[index] = agent;
                }
                WireAgentEntryKind::Custom => {
                    validate_custom_terminal_agent(&mut agent)?;
                    agent.order = existing.order;
                    next.terminal_agents[index] = agent;
                }
            }
        } else {
            if is_builtin_terminal_id(&agent.id) {
                return Err(rejected("built-in terminal agent id cannot be recreated"));
            }
            if agent.kind != WireAgentEntryKind::Custom {
                return Err(rejected("only custom terminal agents may be added"));
            }
            validate_custom_terminal_agent(&mut agent)?;
            agent.order = next
                .terminal_agents
                .iter()
                .map(|existing| existing.order)
                .max()
                .map_or(0, |order| order.saturating_add(1));
            next.terminal_agents.push(agent);
            normalize_terminal_orders(&mut next.terminal_agents);
        }
        self.finish(&mut guard, next, true)
    }

    pub(crate) fn remove_terminal_agent(
        &self,
        id: &str,
    ) -> Result<WireHostAgentsSnapshot, WireBackendError> {
        let id = id.trim();
        let mut guard = self.state.lock_or_recover();
        let mut next = guard.clone();
        let Some(index) = next.terminal_agents.iter().position(|agent| agent.id == id) else {
            return Err(rejected("terminal agent not found"));
        };
        if next.terminal_agents[index].kind == WireAgentEntryKind::Builtin
            || is_builtin_terminal_id(id)
        {
            return Err(rejected("built-in terminal agents cannot be removed"));
        }
        next.terminal_agents.remove(index);
        normalize_terminal_orders(&mut next.terminal_agents);
        self.finish(&mut guard, next, false)
    }

    pub(crate) fn reorder_terminal_agents(
        &self,
        ids: Vec<String>,
    ) -> Result<WireHostAgentsSnapshot, WireBackendError> {
        let mut guard = self.state.lock_or_recover();
        let mut next = guard.clone();
        let mut ordered = Vec::with_capacity(next.terminal_agents.len());
        let mut used = vec![false; next.terminal_agents.len()];
        for id in ids {
            let id = id.trim();
            if let Some(index) = next
                .terminal_agents
                .iter()
                .enumerate()
                .find(|(index, agent)| !used[*index] && agent.id == id)
                .map(|(index, _)| index)
            {
                used[index] = true;
                ordered.push(next.terminal_agents[index].clone());
            }
        }
        for (index, agent) in next.terminal_agents.iter().enumerate() {
            if !used[index] {
                ordered.push(agent.clone());
            }
        }
        for (order, agent) in ordered.iter_mut().enumerate() {
            agent.order = order as u32;
        }
        next.terminal_agents = ordered;
        self.finish(&mut guard, next, false)
    }

    pub(crate) fn probe_session_agent(
        &self,
        id: &str,
    ) -> Result<WireHostAgentsSnapshot, WireBackendError> {
        let id = id.trim();
        let target = {
            let guard = self.state.lock_or_recover();
            guard
                .session_agents
                .iter()
                .find(|agent| agent.id == id)
                .cloned()
                .ok_or_else(|| rejected("session agent not found"))?
        };
        let _ = self.probes.probe_now(
            &target.executable,
            target.env_var.as_deref(),
            &target.default_bin,
        );
        let raw = self.state.lock_or_recover().clone();
        Ok(self.hydrate_snapshot(raw, false))
    }

    pub(crate) fn probe_terminal_agent(
        &self,
        id: &str,
    ) -> Result<WireHostAgentsSnapshot, WireBackendError> {
        let id = id.trim();
        let target = {
            let guard = self.state.lock_or_recover();
            guard
                .terminal_agents
                .iter()
                .find(|agent| agent.id == id)
                .cloned()
                .ok_or_else(|| rejected("terminal agent not found"))?
        };
        let _ = self.probes.probe_now(
            &target.executable,
            target.env_var.as_deref(),
            &target.default_bin,
        );
        let raw = self.state.lock_or_recover().clone();
        Ok(self.hydrate_snapshot(raw, false))
    }

    pub(crate) fn terminal_launch_overrides(
        &self,
        kind: TerminalAgentKind,
    ) -> Option<TerminalAgentOverrides> {
        let id = terminal_agent_id(kind);
        let guard = self.state.lock_or_recover();
        let agent = guard
            .terminal_agents
            .iter()
            .find(|agent| agent.id == id && agent.kind == WireAgentEntryKind::Builtin)?;
        let executable = {
            let executable = agent.executable.trim();
            (!executable.is_empty()).then(|| PathBuf::from(executable))
        };
        let overrides = TerminalAgentOverrides {
            executable,
            args: agent.args.clone(),
            env: agent
                .env
                .iter()
                .map(|entry| (entry.key.clone(), entry.value.clone()))
                .collect(),
        };
        (!overrides.is_empty()).then_some(overrides)
    }
}

fn validate_naming_agent(
    snapshot: &WireHostAgentsSnapshot,
    agent_id: &str,
) -> Result<String, WireBackendError> {
    let Some(entry) = snapshot
        .session_agents
        .iter()
        .find(|agent| agent.id == agent_id)
    else {
        return Err(rejected(format!("unknown session agent: {agent_id}")));
    };
    if entry.kind != WireSessionAgentKind::Builtin {
        return Err(WireBackendError::unsupported(format!(
            "custom ACP session agent {agent_id} is not supported for naming"
        )));
    }
    if !entry.enabled {
        return Err(rejected(format!("session agent {agent_id} is disabled")));
    }
    Ok(entry.id.clone())
}

fn is_builtin_session_id(id: &str) -> bool {
    BUILTIN_SESSION_IDS.contains(&id)
}

fn is_builtin_terminal_id(id: &str) -> bool {
    TerminalAgentKind::ALL
        .iter()
        .copied()
        .any(|kind| terminal_agent_id(kind) == id)
}

fn is_valid_custom_id(id: &str) -> bool {
    !id.is_empty()
        && id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        })
}

fn rejected(message: impl Into<String>) -> WireBackendError {
    WireBackendError::new(WireErrorCode::Rejected, message)
}

fn required(value: &str, field: &str) -> Result<String, WireBackendError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(WireBackendError::invalid(format!(
            "{field} cannot be empty"
        )));
    }
    Ok(trimmed.to_owned())
}

fn clean_env_var(value: Option<String>) -> Option<String> {
    value.and_then(|variable| {
        let trimmed = variable.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

fn validate_custom_session_agent(
    agent: &mut WireSessionAgentConfig,
) -> Result<(), WireBackendError> {
    if !is_valid_custom_id(&agent.id) {
        return Err(WireBackendError::invalid(
            "custom session agent id must match [a-z0-9_-]+",
        ));
    }
    if is_builtin_session_id(&agent.id) {
        return Err(rejected(
            "session agent id is reserved for a built-in session agent",
        ));
    }
    if agent.kind != WireSessionAgentKind::CustomAcp {
        return Err(rejected(
            "custom session agents must use the custom ACP kind",
        ));
    }
    if agent.protocol != "acp" {
        return Err(rejected("custom session agents must use the acp protocol"));
    }
    if agent.supports_system_prompt {
        return Err(rejected(
            "custom ACP session agents cannot declare system prompt support",
        ));
    }
    agent.label = required(&agent.label, "session agent label")?;
    agent.executable = required(&agent.executable, "session agent executable")?;
    agent.default_bin = agent.default_bin.trim().to_owned();
    agent.env_var = clean_env_var(agent.env_var.take());
    agent.probe = WireAgentProbe::default();
    Ok(())
}

fn validate_custom_terminal_agent(
    agent: &mut WireTerminalAgentConfig,
) -> Result<(), WireBackendError> {
    if !is_valid_custom_id(&agent.id) {
        return Err(WireBackendError::invalid(
            "custom terminal agent id must match [a-z0-9_-]+",
        ));
    }
    if is_builtin_terminal_id(&agent.id) {
        return Err(rejected(
            "terminal agent id is reserved for a built-in terminal agent",
        ));
    }
    if agent.kind != WireAgentEntryKind::Custom {
        return Err(rejected("custom terminal agents must use the custom kind"));
    }
    agent.label = required(&agent.label, "terminal agent label")?;
    agent.executable = required(&agent.executable, "terminal agent executable")?;
    agent.default_bin = agent.default_bin.trim().to_owned();
    agent.env_var = clean_env_var(agent.env_var.take());
    agent.probe = WireAgentProbe::default();
    Ok(())
}

fn normalize_terminal_orders(agents: &mut [WireTerminalAgentConfig]) {
    for (order, agent) in agents.iter_mut().enumerate() {
        agent.order = order as u32;
    }
}

fn generate_preset_id(existing: &[WireAgentPreset]) -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis());
    let base = format!("ap_{millis}");
    if !existing.iter().any(|preset| preset.id == base) {
        return base;
    }
    let mut suffix = 1u32;
    loop {
        let candidate = format!("{base}_{suffix}");
        if !existing.iter().any(|preset| preset.id == candidate) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}

fn handle_service<T: for<'de> Deserialize<'de>>(
    request: &OperationRequest,
    invalid_message: &str,
) -> Result<T, WireBackendError> {
    serde_json::from_value::<T>(request.arguments.clone())
        .map_err(|_| WireBackendError::invalid(invalid_message))
}

pub(crate) fn agents_get(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let req = match handle_service::<WireHostAgentsServiceRequest>(
        request,
        "invalid host agents request",
    ) {
        Ok(req) => req,
        Err(error) => return failed(error),
    };
    match state.check_host_service(req.schema, &req.service) {
        Ok(()) => completed(&state.agents_config.snapshot_and_refresh()),
        Err(error) => failed(error),
    }
}

pub(crate) fn session_agent_upsert(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let req = match handle_service::<WireHostSessionAgentUpsertRequest>(
        request,
        "invalid session agent upsert request",
    ) {
        Ok(req) => req,
        Err(error) => return failed(error),
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| state.agents_config.upsert_session_agent(req.agent))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn session_agent_remove(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let req = match handle_service::<WireHostAgentIdRequest>(
        request,
        "invalid session agent remove request",
    ) {
        Ok(req) => req,
        Err(error) => return failed(error),
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| state.agents_config.remove_session_agent(&req.id))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn session_agent_probe(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let req = match handle_service::<WireHostAgentIdRequest>(
        request,
        "invalid session agent probe request",
    ) {
        Ok(req) => req,
        Err(error) => return failed(error),
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| state.agents_config.probe_session_agent(&req.id))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn agent_preset_upsert(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let req = match handle_service::<WireHostAgentPresetUpsertRequest>(
        request,
        "invalid agent preset upsert request",
    ) {
        Ok(req) => req,
        Err(error) => return failed(error),
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| state.agents_config.upsert_preset(req.preset))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn agent_preset_remove(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let req = match handle_service::<WireHostAgentIdRequest>(
        request,
        "invalid agent preset remove request",
    ) {
        Ok(req) => req,
        Err(error) => return failed(error),
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| state.agents_config.remove_preset(&req.id))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn terminal_agent_upsert(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let req = match handle_service::<WireHostTerminalAgentUpsertRequest>(
        request,
        "invalid terminal agent upsert request",
    ) {
        Ok(req) => req,
        Err(error) => return failed(error),
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| state.agents_config.upsert_terminal_agent(req.agent))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn terminal_agent_remove(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let req = match handle_service::<WireHostAgentIdRequest>(
        request,
        "invalid terminal agent remove request",
    ) {
        Ok(req) => req,
        Err(error) => return failed(error),
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| state.agents_config.remove_terminal_agent(&req.id))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn terminal_agent_reorder(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let req = match handle_service::<WireHostTerminalAgentReorderRequest>(
        request,
        "invalid terminal agent reorder request",
    ) {
        Ok(req) => req,
        Err(error) => return failed(error),
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| state.agents_config.reorder_terminal_agents(req.ids))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn terminal_agent_probe(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let req = match handle_service::<WireHostAgentIdRequest>(
        request,
        "invalid terminal agent probe request",
    ) {
        Ok(req) => req,
        Err(error) => return failed(error),
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| state.agents_config.probe_terminal_agent(&req.id))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(crate) fn naming_update(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let req = match handle_service::<WireHostNamingUpdateRequest>(
        request,
        "invalid host naming update request",
    ) {
        Ok(req) => req,
        Err(error) => return failed(error),
    };
    match state
        .check_host_service(req.schema, &req.service)
        .and_then(|()| state.agents_config.update_naming(req.enabled, req.source))
    {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use morino_wire::host_agents::WireEnvEntry;

    fn session_agent<'a>(
        snapshot: &'a WireHostAgentsSnapshot,
        id: &str,
    ) -> &'a WireSessionAgentConfig {
        snapshot
            .session_agents
            .iter()
            .find(|agent| agent.id == id)
            .expect("session agent exists")
    }

    fn terminal_agent<'a>(
        snapshot: &'a WireHostAgentsSnapshot,
        kind: TerminalAgentKind,
    ) -> &'a WireTerminalAgentConfig {
        let id = terminal_agent_id(kind);
        snapshot
            .terminal_agents
            .iter()
            .find(|agent| agent.id == id)
            .expect("terminal agent exists")
    }

    fn custom_session_agent(id: &str) -> WireSessionAgentConfig {
        WireSessionAgentConfig {
            id: id.into(),
            label: "Custom ACP".into(),
            kind: WireSessionAgentKind::CustomAcp,
            protocol: "acp".into(),
            enabled: true,
            executable: "/bin/echo".into(),
            args: vec!["--stdio".into()],
            env: vec![WireEnvEntry {
                key: "ACP_TOKEN".into(),
                value: "value".into(),
            }],
            supports_system_prompt: false,
            default_bin: String::new(),
            env_var: None,
            probe: WireAgentProbe::default(),
        }
    }

    fn preset(id: &str, agent: &str, is_default: bool) -> WireAgentPreset {
        WireAgentPreset {
            id: id.into(),
            name: format!("Preset {id}"),
            agent: agent.into(),
            model: "sonnet".into(),
            thinking: "high".into(),
            mode: "auto".into(),
            system_prompt: String::new(),
            when_to_use: "Coding".into(),
            is_default,
        }
    }

    #[test]
    fn default_seed_has_builtin_session_and_terminal_agents_and_no_presets() {
        let store = AgentsConfigStore::in_memory();
        let snapshot = store.snapshot();
        assert_eq!(snapshot.schema, WIRE_SCHEMA_VERSION);
        assert!(snapshot.presets.is_empty());
        assert!(snapshot.naming.enabled);
        assert_eq!(snapshot.naming.source, WireNamingSource::SessionAgent);
        assert!(snapshot.naming.status.is_some());
        assert_eq!(
            snapshot
                .session_agents
                .iter()
                .map(|agent| agent.id.as_str())
                .collect::<Vec<_>>(),
            vec!["claude", "codex", "pi", "agy"]
        );
        for agent in &snapshot.session_agents {
            assert_eq!(agent.kind, WireSessionAgentKind::Builtin);
            assert!(agent.enabled);
        }
        assert!(session_agent(&snapshot, "claude").supports_system_prompt);
        assert!(session_agent(&snapshot, "codex").supports_system_prompt);
        assert!(session_agent(&snapshot, "pi").supports_system_prompt);
        assert!(!session_agent(&snapshot, "agy").supports_system_prompt);
        assert_eq!(snapshot.terminal_agents.len(), TerminalAgentKind::ALL.len());
        for (order, &kind) in TerminalAgentKind::ALL.iter().enumerate() {
            let agent = terminal_agent(&snapshot, kind);
            let (default_bin, env_var, exact_resume) = terminal_agent_defaults(kind);
            assert_eq!(agent.default_bin, default_bin);
            assert_eq!(agent.env_var.as_deref(), Some(env_var));
            assert_eq!(agent.exact_resume, exact_resume);
            assert_eq!(agent.kind, WireAgentEntryKind::Builtin);
            assert!(agent.enabled);
            assert_eq!(agent.order, order as u32);
        }
    }

    #[test]
    fn atomic_save_and_reload_preserves_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agents-config.json");
        let store = AgentsConfigStore::new(Some(path.clone()));
        assert!(!path.exists());

        let mut claude = session_agent(&store.snapshot(), "claude").clone();
        claude.enabled = false;
        claude.executable = "/opt/claude".into();
        claude.args = vec!["--fast".into()];
        claude.env = vec![WireEnvEntry {
            key: "CLAUDE_FLAG".into(),
            value: "1".into(),
        }];
        store.upsert_session_agent(claude).unwrap();
        store
            .upsert_session_agent(custom_session_agent("custom-acp"))
            .unwrap();
        store
            .upsert_preset(preset("preset-1", "claude", true))
            .unwrap();

        let mut expected = store.snapshot();
        assert!(path.exists());
        let entries: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(entries.iter().any(|name| name == "agents-config.json"));
        assert!(!entries.iter().any(|name| name.ends_with(".tmp")));

        let disk_raw = load_snapshot(Some(&path));
        for agent in &disk_raw.session_agents {
            assert_eq!(agent.probe, WireAgentProbe::default());
        }
        for agent in &disk_raw.terminal_agents {
            assert_eq!(agent.probe, WireAgentProbe::default());
        }

        let mut reloaded = AgentsConfigStore::new(Some(path)).snapshot();
        clear_probes(&mut expected);
        clear_probes(&mut reloaded);
        assert_eq!(reloaded, expected);
        let claude = session_agent(&reloaded, "claude");
        assert!(!claude.enabled);
        assert_eq!(claude.executable, "/opt/claude");
        assert_eq!(claude.args, vec!["--fast"]);
        assert_eq!(claude.env.len(), 1);
        assert!(
            reloaded
                .session_agents
                .iter()
                .any(|agent| agent.id == "custom-acp")
        );
        assert_eq!(reloaded.presets.len(), 1);
    }

    #[test]
    fn builtin_agents_cannot_be_removed() {
        let store = AgentsConfigStore::in_memory();
        let error = store.remove_session_agent("claude").unwrap_err();
        assert_eq!(error.code, WireErrorCode::Rejected);
        assert!(
            store
                .snapshot()
                .session_agents
                .iter()
                .any(|a| a.id == "claude")
        );

        let terminal_id = terminal_agent_id(TerminalAgentKind::Codex);
        let error = store.remove_terminal_agent(terminal_id).unwrap_err();
        assert_eq!(error.code, WireErrorCode::Rejected);
        assert!(
            store
                .snapshot()
                .terminal_agents
                .iter()
                .any(|a| a.id == terminal_id)
        );
    }

    #[test]
    fn custom_acp_upsert_update_and_remove_works() {
        let store = AgentsConfigStore::in_memory();
        store
            .upsert_session_agent(custom_session_agent("custom-acp"))
            .unwrap();
        let mut snapshot = store.snapshot();
        let agent = session_agent(&snapshot, "custom-acp");
        assert_eq!(agent.kind, WireSessionAgentKind::CustomAcp);
        assert_eq!(agent.protocol, "acp");
        assert!(!agent.supports_system_prompt);

        let mut updated = agent.clone();
        updated.label = "Updated ACP".into();
        updated.args = vec!["--new".into()];
        store.upsert_session_agent(updated).unwrap();
        snapshot = store.snapshot();
        assert_eq!(session_agent(&snapshot, "custom-acp").label, "Updated ACP");
        assert_eq!(session_agent(&snapshot, "custom-acp").args, vec!["--new"]);

        let mut invalid = custom_session_agent("Invalid Id");
        assert_eq!(
            store
                .upsert_session_agent(invalid.clone())
                .unwrap_err()
                .code,
            WireErrorCode::InvalidInput
        );
        invalid.id = "claude".into();
        assert_eq!(
            store.upsert_session_agent(invalid).unwrap_err().code,
            WireErrorCode::Rejected
        );
        let mut unsupported = custom_session_agent("prompt-acp");
        unsupported.supports_system_prompt = true;
        assert_eq!(
            store.upsert_session_agent(unsupported).unwrap_err().code,
            WireErrorCode::Rejected
        );

        store.remove_session_agent("custom-acp").unwrap();
        assert!(
            !store
                .snapshot()
                .session_agents
                .iter()
                .any(|a| a.id == "custom-acp")
        );
        assert_eq!(
            store.remove_session_agent("custom-acp").unwrap_err().code,
            WireErrorCode::Rejected
        );
    }

    #[test]
    fn custom_terminal_agent_upsert_and_remove_works() {
        let store = AgentsConfigStore::in_memory();
        let custom = WireTerminalAgentConfig {
            id: "my-cli".into(),
            label: "My CLI".into(),
            kind: WireAgentEntryKind::Custom,
            enabled: true,
            executable: "/bin/echo".into(),
            args: vec!["--version".into()],
            env: Vec::new(),
            default_bin: String::new(),
            env_var: None,
            exact_resume: false,
            order: 99,
            probe: WireAgentProbe::default(),
        };
        store.upsert_terminal_agent(custom).unwrap();
        let snapshot = store.snapshot();
        let agent = snapshot
            .terminal_agents
            .iter()
            .find(|agent| agent.id == "my-cli")
            .unwrap();
        assert_eq!(agent.order, TerminalAgentKind::ALL.len() as u32);
        assert_eq!(agent.executable, "/bin/echo");

        store.remove_terminal_agent("my-cli").unwrap();
        assert!(
            !store
                .snapshot()
                .terminal_agents
                .iter()
                .any(|a| a.id == "my-cli")
        );
    }

    #[test]
    fn preset_rejects_system_prompt_for_unsupported_agent() {
        let store = AgentsConfigStore::in_memory();
        let mut unsupported = preset("p-agy", "agy", false);
        unsupported.system_prompt = "Always answer in JSON".into();
        let error = store.upsert_preset(unsupported).unwrap_err();
        assert_eq!(error.code, WireErrorCode::Unsupported);
        assert!(store.snapshot().presets.is_empty());

        let error = store
            .upsert_preset(preset("p-unknown", "missing", false))
            .unwrap_err();
        assert_eq!(error.code, WireErrorCode::Rejected);

        let mut custom = custom_session_agent("custom-acp");
        custom.supports_system_prompt = false;
        store.upsert_session_agent(custom).unwrap();
        let mut unsupported_custom = preset("p-custom", "custom-acp", false);
        unsupported_custom.system_prompt = "Prompt".into();
        let error = store.upsert_preset(unsupported_custom).unwrap_err();
        assert_eq!(error.code, WireErrorCode::Unsupported);
    }

    #[test]
    fn setting_default_preset_clears_previous_default_and_generates_ids() {
        let store = AgentsConfigStore::in_memory();
        store.upsert_preset(preset("p1", "claude", true)).unwrap();
        store.upsert_preset(preset("p2", "codex", true)).unwrap();
        let snapshot = store.snapshot();
        assert_eq!(snapshot.presets.len(), 2);
        assert!(
            !snapshot
                .presets
                .iter()
                .find(|p| p.id == "p1")
                .unwrap()
                .is_default
        );
        assert!(
            snapshot
                .presets
                .iter()
                .find(|p| p.id == "p2")
                .unwrap()
                .is_default
        );

        let mut generated = preset("", "pi", false);
        generated.name = "Generated".into();
        let snapshot = store.upsert_preset(generated).unwrap();
        let created = snapshot
            .presets
            .iter()
            .find(|p| p.name == "Generated")
            .unwrap();
        assert!(created.id.starts_with("ap_"));
        assert!(!created.id.is_empty());

        store.remove_preset("p1").unwrap();
        assert_eq!(
            store.remove_preset("missing").unwrap_err().code,
            WireErrorCode::Rejected
        );
    }

    #[test]
    fn terminal_reorder_is_deterministic_and_keeps_unmentioned_entries() {
        let store = AgentsConfigStore::in_memory();
        let initial: Vec<String> = store
            .snapshot()
            .terminal_agents
            .iter()
            .map(|agent| agent.id.clone())
            .collect();
        let ids = vec![
            initial[3].clone(),
            initial[0].clone(),
            "missing".into(),
            initial[3].clone(),
        ];
        let snapshot = store.reorder_terminal_agents(ids).unwrap();
        let mut expected = vec![initial[3].clone(), initial[0].clone()];
        for id in &initial {
            if !expected.contains(id) {
                expected.push(id.clone());
            }
        }
        assert_eq!(
            snapshot
                .terminal_agents
                .iter()
                .map(|agent| agent.id.clone())
                .collect::<Vec<_>>(),
            expected
        );
        for (order, agent) in snapshot.terminal_agents.iter().enumerate() {
            assert_eq!(agent.order, order as u32);
        }
    }

    #[test]
    fn probe_reports_unavailable_and_ready() {
        let store = AgentsConfigStore::in_memory();

        let mut claude = session_agent(&store.snapshot(), "claude").clone();
        claude.executable = "/definitely/missing/morino-agent".into();
        store.upsert_session_agent(claude).unwrap();
        let snapshot = store.probe_session_agent("claude").unwrap();
        let probe = &session_agent(&snapshot, "claude").probe;
        assert_eq!(probe.status, WireAgentProbeStatus::Unavailable);
        assert!(probe.version.is_none());
        assert!(
            probe
                .error
                .as_deref()
                .is_some_and(|error| !error.is_empty())
        );

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-agent");
        fs::write(&script, "#!/bin/sh\necho 'fake-agent 1.2.3'\n").unwrap();
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();

        let mut terminal = terminal_agent(&store.snapshot(), TerminalAgentKind::ClaudeCode).clone();
        terminal.executable = script.to_string_lossy().into_owned();
        store.upsert_terminal_agent(terminal).unwrap();
        let snapshot = store
            .probe_terminal_agent(terminal_agent_id(TerminalAgentKind::ClaudeCode))
            .unwrap();
        let probe = &terminal_agent(&snapshot, TerminalAgentKind::ClaudeCode).probe;
        assert_eq!(probe.status, WireAgentProbeStatus::Ready);
        assert_eq!(probe.version.as_deref(), Some("fake-agent 1.2.3"));
        assert_eq!(
            probe.resolved_path.as_deref(),
            Some(script.to_string_lossy().as_ref())
        );
        assert!(probe.error.is_none());
    }

    #[test]
    fn is_session_agent_enabled_tracks_toggle_and_defaults_unknown_to_true() {
        let store = AgentsConfigStore::in_memory();
        assert!(store.is_session_agent_enabled("claude"));
        assert!(store.is_session_agent_enabled("fixture"));

        let mut claude = session_agent(&store.snapshot(), "claude").clone();
        claude.enabled = false;
        store.upsert_session_agent(claude).unwrap();
        assert!(!store.is_session_agent_enabled("claude"));

        let mut claude = session_agent(&store.snapshot(), "claude").clone();
        claude.enabled = true;
        store.upsert_session_agent(claude).unwrap();
        assert!(store.is_session_agent_enabled("claude"));
    }

    #[test]
    fn shared_binary_path_reuses_cached_probe_and_keeps_config_clean() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("agents-config.json");
        let counter_path = dir.path().join("invocations.txt");
        let script = dir.path().join("shared-agent");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\necho tick >> '{}'\necho 'shared-agent 3.1.4'\n",
                counter_path.display()
            ),
        )
        .unwrap();
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();
        let exe = script.to_string_lossy().into_owned();

        let store = AgentsConfigStore::new(Some(config_path.clone()));
        let mut session = session_agent(&store.snapshot(), "claude").clone();
        session.executable = exe.clone();
        store.upsert_session_agent(session).unwrap();

        let mut terminal = terminal_agent(&store.snapshot(), TerminalAgentKind::ClaudeCode).clone();
        terminal.executable = exe;
        store.upsert_terminal_agent(terminal).unwrap();

        let probed = store.probe_session_agent("claude").unwrap();
        assert_eq!(
            session_agent(&probed, "claude").probe.version.as_deref(),
            Some("shared-agent 3.1.4")
        );
        // Terminal agent pointing at the same executable sees the cached probe immediately.
        assert_eq!(
            terminal_agent(&probed, TerminalAgentKind::ClaudeCode)
                .probe
                .status,
            WireAgentProbeStatus::Ready
        );
        assert_eq!(
            terminal_agent(&probed, TerminalAgentKind::ClaudeCode)
                .probe
                .version
                .as_deref(),
            Some("shared-agent 3.1.4")
        );

        // Static config file must never store runtime probe results.
        let disk_raw = load_snapshot(Some(&config_path));
        assert_eq!(
            session_agent(&disk_raw, "claude").probe,
            WireAgentProbe::default()
        );
        assert_eq!(
            terminal_agent(&disk_raw, TerminalAgentKind::ClaudeCode).probe,
            WireAgentProbe::default()
        );
    }

    #[test]
    fn subscribe_notifies_on_config_mutations() {
        let store = AgentsConfigStore::in_memory();
        let mut rx = store.subscribe();
        let initial = *rx.borrow_and_update();

        let mut terminal = terminal_agent(&store.snapshot(), TerminalAgentKind::Kilo).clone();
        terminal.enabled = false;
        store.upsert_terminal_agent(terminal).unwrap();
        assert!(rx.has_changed().unwrap());
        let after_upsert = *rx.borrow_and_update();
        assert!(after_upsert > initial);

        store
            .reorder_terminal_agents(vec![terminal_agent_id(TerminalAgentKind::Pi).to_owned()])
            .unwrap();
        assert!(rx.has_changed().unwrap());
        let after_reorder = *rx.borrow_and_update();
        assert!(after_reorder > after_upsert);

        store.upsert_preset(preset("p-1", "claude", true)).unwrap();
        assert!(rx.has_changed().unwrap());
        let after_preset = *rx.borrow_and_update();
        assert!(after_preset > after_reorder);

        store.remove_preset("p-1").unwrap();
        assert!(rx.has_changed().unwrap());
        let after_remove = *rx.borrow_and_update();
        assert!(after_remove > after_preset);
    }

    #[test]
    fn naming_legacy_missing_field_defaults_disabled_and_status_is_never_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agents-config.json");
        let legacy = serde_json::json!({
            "schema": WIRE_SCHEMA_VERSION,
            "session_agents": default_session_agents(),
            "presets": [],
            "terminal_agents": default_terminal_agents()
        });
        fs::write(&path, serde_json::to_vec_pretty(&legacy).unwrap()).unwrap();

        let store = AgentsConfigStore::new(Some(path.clone()));
        let snap = store.snapshot();
        assert!(!snap.naming.enabled);
        assert_eq!(snap.naming.source, WireNamingSource::SessionAgent);
        assert_eq!(
            snap.naming.status.as_ref().map(|status| status.available),
            Some(false)
        );

        let updated = store
            .update_naming(true, WireNamingSource::SessionAgent)
            .unwrap();
        assert!(updated.naming.enabled);
        assert!(updated.naming.status.is_some());

        let persisted: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(persisted["naming"].get("status").is_none());
        assert_eq!(persisted["naming"]["enabled"], true);
    }

    #[test]
    fn naming_validation_guards_presets_custom_acp_catalog_and_notifies_subscribers() {
        use morino_agent_protocol::{
            AvailableModel, ModelCapabilities, ModelDefaults, ModelIdentity,
        };
        use morino_domain::session::model::ThinkingLevel;

        let store = AgentsConfigStore::in_memory();
        let mut rx = store.subscribe();
        let initial = *rx.borrow_and_update();

        store
            .upsert_session_agent(custom_session_agent("custom-acp"))
            .unwrap();
        let _ = *rx.borrow_and_update();

        // Custom ACP is unsupported in Phase 1.
        assert_eq!(
            store
                .update_naming(
                    true,
                    WireNamingSource::Agent {
                        agent: "custom-acp".into(),
                        model: None,
                        thinking: None,
                    },
                )
                .unwrap_err()
                .code,
            WireErrorCode::Unsupported
        );

        // Disabled built-in agent is rejected.
        let mut codex = session_agent(&store.snapshot(), "codex").clone();
        codex.enabled = false;
        store.upsert_session_agent(codex).unwrap();
        assert_eq!(
            store
                .update_naming(
                    true,
                    WireNamingSource::Agent {
                        agent: "codex".into(),
                        model: None,
                        thinking: None,
                    },
                )
                .unwrap_err()
                .code,
            WireErrorCode::Rejected
        );

        // Catalog validation checks model and thinking when supplied.
        let catalog = ModelCatalog {
            models: vec![AvailableModel {
                provider: "anthropic".into(),
                id: "sonnet".into(),
                name: "Sonnet".into(),
                reasoning: true,
                metadata: serde_json::Map::new(),
            }],
            capabilities: vec![ModelCapabilities {
                model: ModelIdentity::new("anthropic", "sonnet"),
                levels: vec![ThinkingLevel::Low, ThinkingLevel::High],
                default_thinking: ThinkingLevel::Low,
                continuation_thinking: ThinkingLevel::Low,
                virtual_model: false,
            }],
            default: ModelDefaults::default(),
            session_options: Vec::new(),
        };
        store.set_catalog_validator(Arc::new(move |_agent, model, thinking| {
            validate_model_and_thinking_in_catalog(&catalog, model, thinking)
        }));
        assert_eq!(
            store
                .update_naming(
                    true,
                    WireNamingSource::Agent {
                        agent: "claude".into(),
                        model: Some("missing".into()),
                        thinking: None,
                    },
                )
                .unwrap_err()
                .code,
            WireErrorCode::Rejected
        );
        assert_eq!(
            store
                .update_naming(
                    true,
                    WireNamingSource::Agent {
                        agent: "claude".into(),
                        model: Some("sonnet".into()),
                        thinking: Some("max".into()),
                    },
                )
                .unwrap_err()
                .code,
            WireErrorCode::Rejected
        );

        // Unavailable/unprobed built-in agent is still saveable with available=false overlay.
        let mut claude = session_agent(&store.snapshot(), "claude").clone();
        claude.executable = "/definitely/missing/naming-agent".into();
        store.upsert_session_agent(claude).unwrap();
        let saved = store
            .update_naming(
                true,
                WireNamingSource::Agent {
                    agent: "claude".into(),
                    model: Some("anthropic/sonnet".into()),
                    thinking: Some("high".into()),
                },
            )
            .unwrap();
        assert_eq!(
            saved.naming.status.as_ref().map(|status| status.available),
            Some(false)
        );
        assert!(rx.has_changed().unwrap());
        let after_update = *rx.borrow_and_update();
        assert!(after_update > initial);

        // Referenced preset cannot be removed.
        store
            .upsert_preset(preset("p-naming", "claude", false))
            .unwrap();
        store
            .update_naming(
                true,
                WireNamingSource::Preset {
                    preset: "p-naming".into(),
                },
            )
            .unwrap();
        assert_eq!(
            store.remove_preset("p-naming").unwrap_err().code,
            WireErrorCode::Rejected
        );
        store
            .update_naming(true, WireNamingSource::SessionAgent)
            .unwrap();
        store.remove_preset("p-naming").unwrap();
    }
}
