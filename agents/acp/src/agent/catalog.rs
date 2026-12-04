//! ACP discovery is initialize/list only. Loading is an execution effect and is
//! admitted by the normal reserved-runtime path, never an opening worker.
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use octarium_agent_protocol::{catalog::ExecutionSource, *};
use octarium_domain::{
    SessionId,
    session::{
        catalog::{RuntimeState, SessionSummary},
        history::{EntryMeta, HistoryBatch},
    },
};
use sha2::{Digest, Sha256};

use crate::protocol::{self as acp, AcpAgentConfig, schema::ProtocolVersion, v1::schema::*};

use super::Product;

/// The variable that only resolves the executable. What it resolved to is part
/// of the authority digest; the path itself is not.
const RESOLVER_ENVIRONMENT: &str = "PATH";
/// Stands in for the search path inside the authority digest.
const RESOLVED_COMMAND: &str = "<resolved>";

#[derive(Clone)]
/// Catalog with a captured process and storage authority shared with its host.
pub struct Catalog {
    product: Product,
    config: AcpAgentConfig,
    authority: PathBuf,
    scope: String,
    process_error: Option<String>,
    /// Missing variables cannot be represented by SDK child overrides. Refuse
    /// authority drift before spawning instead of inheriting a newly set value.
    absent_environment: Vec<&'static str>,
    /// Session-free model inventory answered by one probe session and shared by
    /// every clone of this registration.
    settings: Arc<Mutex<Option<Probed>>>,
}

/// A catalog answer and when it was read. A success is a property of the
/// installed agent and stays; a failure is retried after [`PROBE_RETRY`] so an
/// agent that finishes signing in needs no daemon restart.
struct Probed {
    catalog: Result<ModelCatalog, String>,
    at: std::time::Instant,
}

const PROBE_RETRY: Duration = Duration::from_secs(60);

impl Catalog {
    pub fn new(product: Product, mut config: AcpAgentConfig) -> Self {
        let mut absent_environment = Vec::new();
        for key in product.authority_environment() {
            if config.environment().contains_key(*key) {
                continue;
            }
            match std::env::var(*key) {
                Ok(value) => config = config.env(*key, value),
                Err(_) => absent_environment.push(*key),
            }
        }
        // Resolve the executable once using the captured search path. A later
        // process cwd/PATH must not silently select a different server.
        let resolved = resolve_command(
            config.command(),
            config.environment().get("PATH").map(String::as_str),
        );
        let process_error = resolved.as_ref().err().cloned();
        if let Ok(command) = resolved {
            config = AcpAgentConfig::new(command)
                .args(config.arguments().iter().cloned())
                .envs(config.environment().clone());
        }
        let env = config.environment();
        let home = product
            .home_variable()
            .and_then(|variable| {
                env.get(variable)
                    .map(PathBuf::from)
                    .or_else(|| std::env::var_os(variable).map(PathBuf::from))
            })
            .or_else(|| home_directory(env, product.home()))
            .unwrap_or_default();
        let authority = canonical_location(&home);
        // Spawn against the captured physical root, not a symlink alias which
        // can later select another store under the same persisted locator.
        if let Some(variable) = product.home_variable()
            && authority.is_absolute()
            && let Some(value) = authority.to_str()
        {
            config = config.env(variable, value);
            absent_environment.retain(|key| *key != variable);
        }
        let env = config.environment();
        // Never put executable arguments, environment values or credentials in
        // persisted locators. Capture effective process authority in a digest.
        //
        // The search path is captured as a constant, not as a value: it only
        // chooses the executable, and the resolved command is already part of
        // this digest. Hashing the path itself would make installing or
        // upgrading a toolchain look like a different process authority, which
        // strands every stored locator — and the history behind it — on the very
        // upgrade that changed `PATH`.
        let identity = config.clone().env(RESOLVER_ENVIRONMENT, RESOLVED_COMMAND);
        let ambient: Vec<_> = product
            .authority_environment()
            .iter()
            .map(|key| {
                (
                    *key,
                    if *key == RESOLVER_ENVIRONMENT {
                        Some(RESOLVED_COMMAND.to_owned())
                    } else {
                        env.get(*key).cloned().or_else(|| std::env::var(*key).ok())
                    },
                )
            })
            .collect();
        let bytes = serde_json::to_vec(&(&identity, &authority, ambient))
            .expect("ACP configuration serialization");
        let scope: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Self {
            product,
            config,
            authority,
            scope,
            process_error,
            absent_environment,
            settings: Arc::new(Mutex::new(None)),
        }
    }
    /// Native namespace and provenance of the registered product.
    pub(super) fn product_key(&self) -> &'static str {
        self.product.key()
    }
    pub(super) fn auto_approve_mode(&self) -> Option<AutoApproveMode> {
        self.product.auto_approve_mode()
    }
    pub(super) fn process_config(&self) -> Result<AcpAgentConfig, AgentCatalogError> {
        if let Some(detail) = &self.process_error {
            return Err(invalid(detail));
        }
        if self
            .absent_environment
            .iter()
            .any(|key| std::env::var_os(key).is_some())
        {
            return Err(invalid(
                "ACP process environment changed since registration",
            ));
        }
        let current_authority = canonical_location(&self.authority);
        if current_authority != self.authority {
            return Err(invalid("ACP storage authority changed since registration"));
        }
        Ok(self.config.clone())
    }
    pub(super) fn history_scope(&self) -> String {
        format!("acp-history:{}", self.scope)
    }
    pub(super) fn identity(
        &self,
        workspace: &Path,
        remote: &str,
    ) -> Result<NativeSessionIdentity, AgentCatalogError> {
        if remote.trim().is_empty()
            || remote.len() > 4096
            || !workspace.is_absolute()
            || !self.authority.is_absolute()
        {
            return Err(invalid("Invalid ACP native session identity"));
        }
        // The locator names the product store that owns it, not the environment
        // that was current when it was written: the store is what makes a
        // session resumable, and a toolchain change must not rewrite identity.
        let value = serde_json::to_string(&(2u8, &self.authority, workspace, remote))
            .map_err(|_| invalid("Invalid ACP locator"))?;
        Ok(NativeSessionIdentity::new(
            SessionId::new(remote),
            NativeSessionRef::opaque(self.product.key(), value),
        )
        .with_authority(self.authority.clone()))
    }
    pub(super) fn decode(
        &self,
        native: &NativeSessionRef,
    ) -> Result<(PathBuf, String), AgentCatalogError> {
        let NativeSessionRef::Opaque { namespace, value } = native else {
            return Err(invalid("ACP requires its own opaque locator"));
        };
        if namespace != self.product.key() || value.len() > 16384 {
            return Err(invalid("Foreign ACP locator"));
        }
        let payload: serde_json::Value =
            serde_json::from_str(value).map_err(|_| invalid("Invalid ACP locator"))?;
        let version = payload
            .get(0)
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| invalid("Invalid ACP locator"))?;
        match version {
            2 => {
                let (_, authority, workspace, remote): (u8, PathBuf, PathBuf, String) =
                    serde_json::from_value(payload).map_err(|_| invalid("Invalid ACP locator"))?;
                if authority != self.authority {
                    return Err(invalid("ACP locator belongs to another product store"));
                }
                Ok((workspace, remote))
            }
            // A locator written before the payload named its store carries a
            // digest of the environment instead. Every toolchain install or
            // upgrade rewrites that digest, so it is no longer identity: the
            // product namespace and the agent's own session id are what the
            // resuming process can still check.
            1 => {
                let (_, _scope, workspace, remote): (u8, String, PathBuf, String) =
                    serde_json::from_value(payload).map_err(|_| invalid("Invalid ACP locator"))?;
                Ok((workspace, remote))
            }
            _ => Err(invalid("Invalid ACP locator")),
        }
    }
}
fn invalid(detail: &str) -> AgentCatalogError {
    AgentCatalogError::Denied {
        detail: detail.into(),
    }
}

pub(super) fn same_workspace(left: &Path, right: &Path) -> bool {
    left == right
        || (left.is_absolute()
            && right.is_absolute()
            && left
                .canonicalize()
                .is_ok_and(|left| right.canonicalize().is_ok_and(|right| left == right)))
}

fn home_directory(environment: &BTreeMap<String, String>, directory: &str) -> Option<PathBuf> {
    environment
        .get("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .map(|home| home.join(directory))
}

/// Resolve existing ancestors too: a not-yet-created product directory must
/// not leave its symlinked home directory as mutable process authority.
fn canonical_location(path: &Path) -> PathBuf {
    if let Ok(path) = path.canonicalize() {
        return path;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if parent != path => canonical_location(parent).join(name),
        _ => path.to_path_buf(),
    }
}

fn resolve_command(command: &Path, path: Option<&str>) -> Result<PathBuf, String> {
    let candidates = if command.components().count() > 1 || command.is_absolute() {
        vec![command.to_path_buf()]
    } else {
        path.map(std::env::split_paths)
            .into_iter()
            .flatten()
            .map(|base| base.join(command))
            .collect()
    };
    candidates
        .into_iter()
        .find_map(|candidate| {
            let canonical = candidate.canonicalize().ok()?;
            let metadata = canonical.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    return None;
                }
            }
            Some(canonical)
        })
        .ok_or_else(|| "ACP executable could not be resolved at registration".into())
}

impl AgentCatalog for Catalog {
    fn requires_runtime_history(&self, _: &SessionId) -> bool {
        true
    }
    fn resume_saved_on_open(&self, _: &SessionId) -> bool {
        true
    }
    fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        Ok(workspace.join(".octarium").join(self.product.key()))
    }
    fn saved_sessions(
        &self,
        workspace: &Path,
        _: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        let workspace = workspace
            .canonicalize()
            .map_err(|e| AgentCatalogError::Io {
                detail: e.to_string(),
            })?;
        let rows = list(self.process_config()?, workspace.clone())?;
        rows.into_iter()
            .filter(|row| row.cwd.canonicalize().ok().as_ref() == Some(&workspace))
            .map(|row| {
                let identity = self.identity(&workspace, &row.session_id.to_string())?;
                let last_activity = row
                    .updated_at
                    .as_deref()
                    .and_then(|value| value.parse::<jiff::Timestamp>().ok())
                    .and_then(|value| u64::try_from(value.as_millisecond()).ok())
                    .unwrap_or(0);
                Ok(SavedSession {
                    summary: SessionSummary {
                        id: identity.session_id,
                        session_file: None,
                        workspace_root: workspace.clone(),
                        name: row.title.clone(),
                        name_display: row.title.map(Into::into),
                        first_message: None,
                        last_activity,
                        runtime_state: RuntimeState::Dormant,
                        unread_activity: false,
                    },
                    native: identity.locator,
                    binding: None,
                })
            })
            .collect()
    }
    fn saved_identity(
        &self,
        saved: &SavedSession,
    ) -> Result<NativeSessionIdentity, AgentCatalogError> {
        let (workspace, remote) = self.decode(&saved.native)?;
        let identity = self.identity(&workspace, &remote)?;
        if identity.session_id != saved.summary.id || workspace != saved.summary.workspace_root {
            return Err(invalid("ACP discovery identity mismatch"));
        }
        Ok(identity)
    }
    fn validate_identity(&self, identity: &NativeSessionIdentity) -> Result<(), AgentCatalogError> {
        let (workspace, remote) = self.decode(&identity.locator)?;
        if self.identity(&workspace, &remote)? != *identity {
            return Err(invalid("ACP native identity mismatch"));
        }
        Ok(())
    }
    fn execution_source(
        &self,
        request: &AgentLaunchRequest,
    ) -> Result<Option<ExecutionSource>, AgentCatalogError> {
        let Some(native) = &request.resume else {
            return Ok(None);
        };
        let (workspace, remote) = self.decode(native)?;
        if !same_workspace(&workspace, &request.workspace) || request.session.0 != remote {
            return Err(invalid("ACP execution workspace or session mismatch"));
        }
        // Workspace is not part of the exclusion key: one exact remote session
        // cannot be loaded concurrently through different workspace aliases.
        Ok(Some(ExecutionSource::Opaque {
            namespace: self.product.key().into(),
            key: serde_json::to_string(&(&self.scope, remote)).expect("ACP identity serialization"),
        }))
    }
    fn open_saved(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
    fn read_captured(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
        _: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
    /// ACP has no session-free settings RPC: model and thinking options arrive
    /// with `session/new`. One bounded probe session answers the catalog, and the
    /// answer is cached for this registration so discovery never spawns twice.
    fn model_catalog(&self, _: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        let cached = self
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|probed| probed.catalog.is_ok() || probed.at.elapsed() < PROBE_RETRY)
            .map(|probed| probed.catalog.clone());
        let catalog = match cached {
            Some(catalog) => catalog,
            None => {
                let answer = probe(self.process_config()?, self.product.key())
                    .map_err(|error| error.to_string());
                *self.settings.lock().unwrap_or_else(|e| e.into_inner()) = Some(Probed {
                    catalog: answer.clone(),
                    at: std::time::Instant::now(),
                });
                answer
            }
        };
        // A probe the agent refused (unauthenticated, no `session/new`, closed
        // transport) leaves no offline inventory, never a broken opening: the
        // session still starts and its live facts answer the pickers.
        Ok(catalog.unwrap_or_default())
    }
    fn retained_history(
        &self,
        entries: &[EntryMeta],
        leaf: Option<String>,
    ) -> Result<HistoryBatch, AgentCatalogError> {
        crate::history::retained(entries, leaf)
    }
}

#[cfg(test)]
mod tests;

/// One bounded probe session, in a throwaway cwd, answers what ACP only
/// advertises at `session/new`. Never the project: a temporary cwd keeps the
/// probe out of every workspace listing, and the agent's own `session/delete`
/// removes it when advertised.
fn probe(config: AcpAgentConfig, provider: &str) -> Result<ModelCatalog, AgentCatalogError> {
    let cwd = tempfile::Builder::new()
        .prefix("octarium-acp-catalog-")
        .tempdir()
        .map_err(|e| AgentCatalogError::Io {
            detail: e.to_string(),
        })?;
    let workspace = cwd.path().to_path_buf();
    let inventory = futures_lite::future::block_on(async move {
        let (mut process, stdin, stdout, mut stderr) = crate::process::Process::spawn(&config)
            .map_err(|e| AgentCatalogError::Io {
                detail: e.to_string(),
            })?;
        let driver = acp::Client.v1().name("octarium").connect_with(
            acp::ByteStreams::new(stdin, stdout),
            async move |cx| {
                let initialized = cx
                    .send_request(
                        InitializeRequest::new(ProtocolVersion::V1)
                            // Names the probe for agents and fixtures that log
                            // clients: it is not a conversation.
                            .client_info(Implementation::new(
                                "octarium-settings-probe",
                                env!("CARGO_PKG_VERSION"),
                            ))
                            .client_capabilities(
                                ClientCapabilities::new().session(
                                    ClientSessionCapabilities::new().config_options(
                                        SessionConfigOptionsCapabilities::new()
                                            .boolean(BooleanConfigOptionCapabilities::new()),
                                    ),
                                ),
                            ),
                    )
                    .block_task()
                    .await?;
                let response = cx
                    .send_request(NewSessionRequest::new(workspace))
                    .block_task()
                    .await?;
                // ACP scopes the thinking list to the selected model, so every
                // model is switched to once and read back. The session is a probe
                // in a throwaway cwd; its own default model is restored after.
                let mut levels = Vec::new();
                if let Some((config_id, models)) = model_select(&response) {
                    let current = models.current.clone();
                    for value in models.values.iter().take(MAX_PROBED_MODELS) {
                        let options = if *value == current {
                            response.config_options.clone().unwrap_or_default()
                        } else {
                            match cx
                                .send_request(SetSessionConfigOptionRequest::new(
                                    response.session_id.clone(),
                                    config_id.clone(),
                                    SessionConfigOptionValue::value_id(value.clone()),
                                ))
                                .block_task()
                                .await
                            {
                                Ok(settled) => settled.config_options,
                                // A model the agent will not switch to has no known
                                // thinking list; it never informs another model's.
                                Err(_) => continue,
                            }
                        };
                        levels.push((value.clone(), thought_levels(&options)));
                    }
                    let _ = cx
                        .send_request(SetSessionConfigOptionRequest::new(
                            response.session_id.clone(),
                            config_id,
                            SessionConfigOptionValue::value_id(current),
                        ))
                        .block_task()
                        .await;
                }
                if initialized
                    .agent_capabilities
                    .session_capabilities
                    .delete
                    .is_some()
                {
                    // The probe session is ours alone. A refused deletion is not
                    // a catalog failure: the inventory is still authoritative.
                    let _ = cx
                        .send_request(DeleteSessionRequest::new(response.session_id.clone()))
                        .block_task()
                        .await;
                }
                Ok(Inventory { response, levels })
            },
        );
        let result = futures_lite::future::race(
            async {
                driver.await.map_err(|e| AgentCatalogError::Io {
                    detail: e.to_string(),
                })
            },
            futures_lite::future::race(
                async {
                    let _ =
                        futures_lite::io::copy(&mut stderr, &mut futures_lite::io::sink()).await;
                    std::future::pending::<Result<Inventory, AgentCatalogError>>().await
                },
                async {
                    async_io::Timer::after(Duration::from_secs(20)).await;
                    Err(AgentCatalogError::Io {
                        detail: "ACP settings probe timed out".into(),
                    })
                },
            ),
        )
        .await;
        process.reap().await.map_err(|e| AgentCatalogError::Io {
            detail: format!("ACP catalog process wait failed: {e}"),
        })?;
        result
    })?;
    Ok(catalog_from(provider, &inventory))
}

/// What one probe session learned: the options `session/new` published and, per
/// advertised model, the thinking levels the agent scopes to that model.
struct Inventory {
    response: NewSessionResponse,
    levels: Vec<(String, Vec<ThinkingLevel>)>,
}

/// The model select an agent advertises, flattened out of its groups.
struct ModelSelect {
    current: String,
    values: Vec<String>,
}

/// Each extra model costs one configuration round trip in the probe. Beyond
/// this a model's thinking list stays unknown rather than risking the whole
/// catalog on a slow agent.
const MAX_PROBED_MODELS: usize = 8;

fn model_select(response: &NewSessionResponse) -> Option<(SessionConfigId, ModelSelect)> {
    response.config_options.as_ref()?.iter().find_map(|option| {
        if option.category.as_ref() != Some(&SessionConfigOptionCategory::Model) {
            return None;
        }
        let SessionConfigKind::Select(select) = &option.kind else {
            return None;
        };
        Some((
            option.id.clone(),
            ModelSelect {
                current: select.current_value.to_string(),
                values: select_choices(select)
                    .into_iter()
                    .map(|choice| choice.value.to_string())
                    .collect(),
            },
        ))
    })
}

fn select_of(
    options: &[SessionConfigOption],
    category: SessionConfigOptionCategory,
) -> Option<&SessionConfigSelect> {
    options.iter().find_map(|option| {
        if option.category.as_ref() != Some(&category) {
            return None;
        }
        match &option.kind {
            SessionConfigKind::Select(select) => Some(select),
            _ => None,
        }
    })
}

fn select_choices(select: &SessionConfigSelect) -> Vec<&SessionConfigSelectOption> {
    match &select.options {
        SessionConfigSelectOptions::Ungrouped(options) => options.iter().collect(),
        SessionConfigSelectOptions::Grouped(groups) => {
            groups.iter().flat_map(|group| &group.options).collect()
        }
        _ => Vec::new(),
    }
}

fn thought_levels(options: &[SessionConfigOption]) -> Vec<ThinkingLevel> {
    select_of(options, SessionConfigOptionCategory::ThoughtLevel)
        .map(|select| {
            select_choices(select)
                .into_iter()
                .map(|choice| ThinkingLevel::from(choice.value.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn catalog_from(provider: &str, inventory: &Inventory) -> ModelCatalog {
    let response = &inventory.response;
    let models = response.config_options.as_ref().and_then(|options| {
        select_of(options, SessionConfigOptionCategory::Model).map(|select| {
            (
                select.current_value.to_string(),
                select_choices(select)
                    .into_iter()
                    .map(|choice| AvailableModel {
                        provider: provider.to_owned(),
                        id: choice.value.to_string(),
                        name: choice.name.clone(),
                        // A model with an advertised thinking list supports it; an
                        // empty list is the agent saying this one has none.
                        reasoning: inventory.levels.iter().any(|(value, levels)| {
                            value == &choice.value.to_string() && !levels.is_empty()
                        }),
                        metadata: Default::default(),
                    })
                    .collect::<Vec<_>>(),
            )
        })
    });
    let Some((current, models)) = models else {
        return ModelCatalog::default();
    };
    let current_thinking = select_of(
        response.config_options.as_deref().unwrap_or_default(),
        SessionConfigOptionCategory::ThoughtLevel,
    )
    .map(|select| ThinkingLevel::from(select.current_value.to_string()));
    let capabilities = models
        .iter()
        .map(|model| {
            let advertised = inventory
                .levels
                .iter()
                .find(|(value, _)| value == &model.id)
                .map(|(_, levels)| levels.clone())
                .unwrap_or_default();
            // A model that advertises no thinking list is stated as `off`, the
            // same contract the other adapters use for a model without reasoning:
            // an empty list with a default outside it describes nothing usable.
            let (levels, level) = if advertised.is_empty() {
                (vec![ThinkingLevel::Off], ThinkingLevel::Off)
            } else {
                (
                    advertised.clone(),
                    current_thinking
                        .as_ref()
                        .filter(|level| advertised.contains(level))
                        .cloned()
                        .or_else(|| advertised.first().cloned())
                        .unwrap_or(ThinkingLevel::Off),
                )
            };
            ModelCapabilities {
                model: model.identity(),
                levels,
                default_thinking: level.clone(),
                continuation_thinking: level,
                virtual_model: false,
            }
        })
        .collect();
    ModelCatalog {
        default: ModelDefaults {
            thinking: current_thinking,
            model: models
                .iter()
                .find(|model| model.id == current)
                .map(AvailableModel::identity),
        },
        capabilities,
        models,
    }
}

fn list(config: AcpAgentConfig, workspace: PathBuf) -> Result<Vec<SessionInfo>, AgentCatalogError> {
    futures_lite::future::block_on(async move {
        let (mut process, stdin, stdout, mut stderr) = crate::process::Process::spawn(&config)
            .map_err(|e| AgentCatalogError::Io {
                detail: e.to_string(),
            })?;
        let driver = acp::Client.v1().name("octarium").connect_with(
            acp::ByteStreams::new(stdin, stdout),
            async move |cx| {
                let initialized = cx
                    .send_request(
                        InitializeRequest::new(ProtocolVersion::V1).client_capabilities(
                            ClientCapabilities::new().session(
                                ClientSessionCapabilities::new().config_options(
                                    SessionConfigOptionsCapabilities::new()
                                        .boolean(BooleanConfigOptionCapabilities::new()),
                                ),
                            ),
                        ),
                    )
                    .block_task()
                    .await?;
                if initialized
                    .agent_capabilities
                    .session_capabilities
                    .list
                    .is_none()
                {
                    return Ok(Vec::new());
                }
                let mut rows = Vec::new();
                let mut ids = HashSet::new();
                let mut cursors = HashSet::new();
                let mut cursor = None;
                let mut bytes = 0usize;
                for _ in 0..128 {
                    let page = cx
                        .send_request(
                            ListSessionsRequest::new()
                                .cwd(workspace.clone())
                                .cursor(cursor),
                        )
                        .block_task()
                        .await?;
                    bytes = bytes.saturating_add(
                        serde_json::to_vec(&page)
                            .map_err(acp::Error::into_internal_error)?
                            .len(),
                    );
                    if rows.len().saturating_add(page.sessions.len()) > 4096
                        || bytes > 8 * 1024 * 1024
                    {
                        return Err(acp::Error::internal_error()
                            .data("ACP session listing exceeds capacity"));
                    }
                    for row in page.sessions {
                        if !ids.insert(row.session_id.to_string()) {
                            return Err(acp::Error::internal_error()
                                .data("ACP session listing repeated an identity"));
                        }
                        rows.push(row);
                    }
                    let Some(next) = page.next_cursor else {
                        return Ok(rows);
                    };
                    if next.len() > 4096 || !cursors.insert(next.clone()) {
                        return Err(acp::Error::internal_error()
                            .data("ACP session listing cursor is invalid or repeated"));
                    }
                    cursor = Some(next);
                }
                Err(acp::Error::internal_error().data("ACP session listing page limit exceeded"))
            },
        );
        let result = futures_lite::future::race(
            async {
                driver.await.map_err(|e| AgentCatalogError::Io {
                    detail: e.to_string(),
                })
            },
            futures_lite::future::race(
                async {
                    let _ =
                        futures_lite::io::copy(&mut stderr, &mut futures_lite::io::sink()).await;
                    std::future::pending::<Result<Vec<SessionInfo>, AgentCatalogError>>().await
                },
                async {
                    async_io::Timer::after(Duration::from_secs(30)).await;
                    Err(AgentCatalogError::Io {
                        detail: "ACP session listing timed out".into(),
                    })
                },
            ),
        )
        .await;
        process.reap().await.map_err(|e| AgentCatalogError::Io {
            detail: format!("ACP catalog process wait failed: {e}"),
        })?;
        result
    })
}
