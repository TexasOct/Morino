//! ACP discovery is initialize/list only. Loading is an execution effect and is
//! admitted by the normal reserved-runtime path, never an opening worker.
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

use agent_client_protocol::{
    AcpAgentConfig, Agent, ByteStreams, Client, ConnectTo, Error, v1::schema::*, v2::schema as v2,
};
use morino_agent_protocol::{
    AgentCatalog, AgentCatalogError, AgentLaunchRequest, AutoApproveMode, AvailableModel,
    CapturedHistory, ModelCapabilities, ModelCatalog, ModelDefaults, NativeSessionIdentity,
    NativeSessionRef, SavedOpening, SavedSession, ThinkingLevel, catalog::ExecutionSource,
};
use morino_domain::{
    SessionId,
    session::{
        catalog::{RuntimeState, SessionSummary},
        history::{EntryMeta, HistoryBatch},
    },
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Product, controls::Controls};
use crate::process::Process;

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
    /// Session-free inventory answered by one probe session and shared by
    /// every clone of this registration. Base controls publish immediately;
    /// expensive per-model thinking enrichment continues in the background.
    settings: Arc<(Mutex<ProbeState>, Condvar)>,
}

/// A catalog answer and when it was read. A success is a property of the
/// installed agent and stays; a failure is retried after [`PROBE_RETRY`] so an
/// agent that finishes signing in needs no daemon restart.
struct Probed {
    catalog: Result<ModelCatalog, String>,
    complete: bool,
    at: Instant,
}

#[derive(Default)]
struct ProbeState {
    value: Option<Probed>,
    running: bool,
}

const PROBE_RETRY: Duration = Duration::from_secs(60);
/// Bounded wait after base catalog publish so fast ACP agents (e.g. `agy`,
/// ~50ms total) return per-model thinking capabilities on the first read,
/// while slow agents still return base controls well within 1s.
const PROBE_INITIAL_ENRICH_WAIT: Duration = Duration::from_millis(350);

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
            settings: Arc::new((Mutex::new(ProbeState::default()), Condvar::new())),
        }
    }
    /// Native namespace and provenance of the registered product.
    pub(super) fn product_key(&self) -> &'static str {
        self.product.key()
    }
    pub(super) fn auto_approve_mode(&self) -> Option<AutoApproveMode> {
        self.product.auto_approve_mode()
    }
    pub(super) fn prompt_steering(&self) -> bool {
        self.product.prompt_steering()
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
        let payload: Value =
            serde_json::from_str(value).map_err(|_| invalid("Invalid ACP locator"))?;
        let version = payload
            .get(0)
            .and_then(Value::as_u64)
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
        Ok(workspace.join(".morino").join(self.product.key()))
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
    /// ACP has no session-free settings RPC: model, thinking and session
    /// options arrive with `session/new`. One bounded probe answers the base
    /// catalog and publishes it immediately; per-model thinking enrichment
    /// continues in the background and updates the same cache.
    fn model_catalog(&self, _: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        let (lock, ready) = &*self.settings;
        let mut spawned = false;
        loop {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(probed) = &state.value {
                if probed.catalog.is_ok() {
                    if !probed.complete && state.running {
                        let remaining =
                            PROBE_INITIAL_ENRICH_WAIT.saturating_sub(probed.at.elapsed());
                        if !remaining.is_zero() {
                            let (guard, timeout) = ready
                                .wait_timeout(state, remaining)
                                .unwrap_or_else(|e| e.into_inner());
                            if !timeout.timed_out() {
                                continue;
                            }
                            return Ok(guard
                                .value
                                .as_ref()
                                .and_then(|p| p.catalog.clone().ok())
                                .unwrap_or_default());
                        }
                    }
                    return Ok(probed.catalog.clone().unwrap_or_default());
                }
                if probed.at.elapsed() < PROBE_RETRY {
                    return Ok(ModelCatalog::default());
                }
            }
            if state.running {
                let _guard = ready.wait(state).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            if spawned {
                return Ok(ModelCatalog::default());
            }
            state.running = true;
            state.value = None;
            spawned = true;
            drop(state);
            let config = match self.process_config() {
                Ok(config) => config,
                Err(error) => {
                    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                    state.running = false;
                    state.value = Some(Probed {
                        catalog: Err(error.to_string()),
                        complete: true,
                        at: Instant::now(),
                    });
                    ready.notify_all();
                    return Ok(ModelCatalog::default());
                }
            };
            let provider = self.product.key().to_owned();
            let auto_approve = self.auto_approve_mode();
            let shared = self.settings.clone();
            std::thread::spawn(move || {
                let publish = {
                    let shared = shared.clone();
                    move |catalog: ModelCatalog, complete: bool| {
                        let (lock, ready) = &*shared;
                        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                        state.value = Some(Probed {
                            catalog: Ok(catalog),
                            complete,
                            at: Instant::now(),
                        });
                        if complete {
                            state.running = false;
                        }
                        ready.notify_all();
                    }
                };
                let result = probe(config, &provider, auto_approve, publish);
                let (lock, ready) = &*shared;
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                match result {
                    Ok(catalog) => {
                        if state.value.is_none() {
                            state.value = Some(Probed {
                                catalog: Ok(catalog),
                                complete: true,
                                at: Instant::now(),
                            });
                        } else if let Some(probed) = state.value.as_mut() {
                            probed.complete = true;
                        }
                    }
                    Err(error) => {
                        if state.value.is_none() {
                            state.value = Some(Probed {
                                catalog: Err(error.to_string()),
                                complete: true,
                                at: Instant::now(),
                            });
                        } else if let Some(probed) = state.value.as_mut() {
                            // Keep the already-published base controls; only mark
                            // enrichment finished so the failure is not reprobed.
                            probed.complete = true;
                            probed.at = Instant::now();
                        }
                    }
                }
                state.running = false;
                ready.notify_all();
            });
        }
    }
    fn cached_model_catalog(&self, _: &Path) -> Option<ModelCatalog> {
        let (lock, _) = &*self.settings;
        let state = lock.lock().unwrap_or_else(|e| e.into_inner());
        state
            .value
            .as_ref()
            .filter(|probed| probed.complete)
            .and_then(|probed| probed.catalog.clone().ok())
    }
    fn retained_history(
        &self,
        entries: &[EntryMeta],
        leaf: Option<String>,
    ) -> Result<HistoryBatch, AgentCatalogError> {
        crate::history::retained(entries, leaf)
    }
}

/// One bounded probe session, in a throwaway cwd, answers what ACP only
/// advertises at `session/new`. Never the project: a temporary cwd keeps the
/// probe out of every workspace listing, and the agent's own `session/delete`
/// removes it when advertised.
fn probe(
    config: AcpAgentConfig,
    provider: &str,
    auto_approve: Option<AutoApproveMode>,
    publish: impl FnMut(ModelCatalog, bool) + Send + 'static,
) -> Result<ModelCatalog, AgentCatalogError> {
    let cwd = tempfile::Builder::new()
        .prefix("morino-acp-catalog-")
        .tempdir()
        .map_err(|e| AgentCatalogError::Io {
            detail: e.to_string(),
        })?;
    let workspace = cwd.path().to_path_buf();
    let provider = provider.to_owned();
    let probe_provider = provider.clone();
    let probe_auto_approve = auto_approve.clone();
    futures_lite::future::block_on(async move {
        let (mut process, stdin, stdout, mut stderr) =
            Process::spawn(&config).map_err(|e| AgentCatalogError::Io {
                detail: e.to_string(),
            })?;
        let notified_options: Arc<Mutex<Option<Vec<SessionConfigOption>>>> =
            Arc::new(Mutex::new(None));
        let (result_tx, result_rx) = async_channel::bounded::<Result<Inventory, Error>>(1);

        struct V1ProbeClient {
            workspace: PathBuf,
            probe_provider: String,
            probe_auto_approve: Option<AutoApproveMode>,
            notified_options: Arc<Mutex<Option<Vec<SessionConfigOption>>>>,
            publish: Arc<Mutex<dyn FnMut(ModelCatalog, bool) + Send>>,
            result_tx: async_channel::Sender<Result<Inventory, Error>>,
        }
        impl ConnectTo<Agent> for V1ProbeClient {
            async fn connect_to(self, agent: impl ConnectTo<Client>) -> Result<(), Error> {
                let capture_options = Arc::clone(&self.notified_options);
                let result_tx = self.result_tx.clone();
                let res = Client
                    .v1()
                    .name("morino")
                    .on_receive_notification(
                        async move |notification: SessionNotification, _cx| {
                            if let SessionUpdate::ConfigOptionUpdate(update) = notification.update {
                                *capture_options.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(update.config_options);
                            }
                            Ok(())
                        },
                        agent_client_protocol::on_receive_notification!(),
                    )
                    .connect_with(agent, async move |cx| {
                        let initialized = cx
                            .send_request(crate::v2::client_initialize_v1("morino-settings-probe"))
                            .block_task()
                            .await?;
                        let response = cx
                            .send_request(NewSessionRequest::new(self.workspace))
                            .block_task()
                            .await?;
                        let mut levels = Vec::new();
                        let model_select_parts = model_select(&response);
                        if let Some((_, models)) = &model_select_parts {
                            levels.push((
                                models.current.clone(),
                                thought_levels(
                                    response.config_options.as_deref().unwrap_or_default(),
                                ),
                            ));
                            (self.publish.lock().unwrap_or_else(|e| e.into_inner()))(
                                catalog_from_parts(
                                    &self.probe_provider,
                                    &response,
                                    &levels,
                                    self.probe_auto_approve.clone(),
                                ),
                                false,
                            );
                        }
                        if let Some((config_id, models)) = &model_select_parts {
                            let current = models.current.clone();
                            let enrichment_deadline = Instant::now() + PROBE_ENRICHMENT_BUDGET;
                            for value in models.values.iter().take(MAX_PROBED_MODELS) {
                                if *value == current {
                                    continue;
                                }
                                if Instant::now() >= enrichment_deadline {
                                    break;
                                }
                                *self
                                    .notified_options
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) = None;
                                let options = match cx
                                    .send_request(SetSessionConfigOptionRequest::new(
                                        response.session_id.clone(),
                                        config_id.clone(),
                                        SessionConfigOptionValue::value_id(value.clone()),
                                    ))
                                    .block_task()
                                    .await
                                {
                                    Ok(settled) if !settled.config_options.is_empty() => {
                                        settled.config_options
                                    }
                                    Ok(_) => self
                                        .notified_options
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .take()
                                        .unwrap_or_default(),
                                    Err(_) => continue,
                                };
                                levels.push((value.clone(), thought_levels(&options)));
                            }
                            let _ = cx
                                .send_request(SetSessionConfigOptionRequest::new(
                                    response.session_id.clone(),
                                    config_id.clone(),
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
                            let _ = cx
                                .send_request(DeleteSessionRequest::new(
                                    response.session_id.clone(),
                                ))
                                .block_task()
                                .await;
                        }
                        (self.publish.lock().unwrap_or_else(|e| e.into_inner()))(
                            catalog_from_parts(
                                &self.probe_provider,
                                &response,
                                &levels,
                                self.probe_auto_approve,
                            ),
                            true,
                        );
                        let _ = self.result_tx.try_send(Ok(Inventory { response, levels }));
                        Ok(())
                    })
                    .await;
                if let Err(err) = res {
                    let _ = result_tx.try_send(Err(err));
                }
                Ok(())
            }
        }

        struct V2ProbeClient {
            workspace: PathBuf,
            probe_provider: String,
            probe_auto_approve: Option<AutoApproveMode>,
            notified_options: Arc<Mutex<Option<Vec<SessionConfigOption>>>>,
            publish: Arc<Mutex<dyn FnMut(ModelCatalog, bool) + Send>>,
            result_tx: async_channel::Sender<Result<Inventory, Error>>,
        }
        impl ConnectTo<Agent> for V2ProbeClient {
            async fn connect_to(self, agent: impl ConnectTo<Client>) -> Result<(), Error> {
                let capture_options = Arc::clone(&self.notified_options);
                let result_tx = self.result_tx.clone();
                let res = Client
                    .v2()
                    .name("morino")
                    .on_receive_notification(
                        async move |notification: v2::UpdateSessionNotification, _cx| {
                            if let v2::SessionUpdate::ConfigOptionUpdate(update) =
                                notification.update
                            {
                                *capture_options.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(crate::v2::translate::translate_config_options(
                                        update.config_options,
                                    ));
                            }
                            Ok(())
                        },
                        agent_client_protocol::on_receive_notification!(),
                    )
                    .connect_with(agent, async move |cx| {
                        let initialized = match cx
                            .send_initialize(crate::v2::client_initialize_v2(
                                "morino-settings-probe",
                            ))
                            .block_task()
                            .await?
                        {
                            agent_client_protocol::v2::InitializeOutcome::Initialized(resp) => {
                                *resp
                            }
                            _ => {
                                return Err(Error::internal_error()
                                    .data("ACP v2 probe received non-v2 initialize outcome"));
                            }
                        };
                        let has_options = initialized
                            .capabilities
                            .session
                            .as_ref()
                            .and_then(|session| session.options.as_ref())
                            .is_some();
                        let has_delete = initialized
                            .capabilities
                            .session
                            .as_ref()
                            .and_then(|session| session.delete.as_ref())
                            .is_some();
                        let mut session_to_close: Option<v2::SessionId> = None;
                        let response = if has_options {
                            let opts = cx
                                .send_request(v2::SessionOptionsRequest::new(
                                    self.workspace.clone(),
                                ))
                                .block_task()
                                .await?;
                            let translated = NewSessionResponse::new("morino-options-probe")
                                .config_options(crate::v2::translate::translate_config_options(
                                    opts.config_options,
                                ));
                            let needs_enrich = model_select(&translated)
                                .is_some_and(|(_, models)| models.values.len() > 1);
                            if needs_enrich {
                                let created = cx
                                    .send_request(v2::NewSessionRequest::new(self.workspace))
                                    .block_task()
                                    .await?;
                                session_to_close = Some(created.session_id.clone());
                                crate::v2::translate::translate_new_session_response(created).0
                            } else {
                                translated
                            }
                        } else {
                            let created = cx
                                .send_request(v2::NewSessionRequest::new(self.workspace))
                                .block_task()
                                .await?;
                            session_to_close = Some(created.session_id.clone());
                            crate::v2::translate::translate_new_session_response(created).0
                        };
                        let mut levels = Vec::new();
                        let model_select_parts = model_select(&response);
                        if let Some((_, models)) = &model_select_parts {
                            levels.push((
                                models.current.clone(),
                                thought_levels(
                                    response.config_options.as_deref().unwrap_or_default(),
                                ),
                            ));
                            (self.publish.lock().unwrap_or_else(|e| e.into_inner()))(
                                catalog_from_parts(
                                    &self.probe_provider,
                                    &response,
                                    &levels,
                                    self.probe_auto_approve.clone(),
                                ),
                                false,
                            );
                        }
                        if let (Some(sid), Some((config_id, models))) =
                            (&session_to_close, &model_select_parts)
                        {
                            let current = models.current.clone();
                            let enrichment_deadline = Instant::now() + PROBE_ENRICHMENT_BUDGET;
                            for value in models.values.iter().take(MAX_PROBED_MODELS) {
                                if *value == current {
                                    continue;
                                }
                                if Instant::now() >= enrichment_deadline {
                                    break;
                                }
                                *self
                                    .notified_options
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) = None;
                                let options = match cx
                                    .send_request(v2::SetSessionConfigOptionRequest::new(
                                        sid.clone(),
                                        config_id.0.to_string(),
                                        v2::SessionConfigOptionValue::Id {
                                            value: v2::SessionConfigValueId::new(value.clone()),
                                        },
                                    ))
                                    .block_task()
                                    .await
                                {
                                    Ok(settled) if !settled.config_options.is_empty() => {
                                        crate::v2::translate::translate_config_options(
                                            settled.config_options,
                                        )
                                    }
                                    Ok(_) => self
                                        .notified_options
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .take()
                                        .unwrap_or_default(),
                                    Err(_) => continue,
                                };
                                levels.push((value.clone(), thought_levels(&options)));
                            }
                            let _ = cx
                                .send_request(v2::SetSessionConfigOptionRequest::new(
                                    sid.clone(),
                                    config_id.0.to_string(),
                                    v2::SessionConfigOptionValue::Id {
                                        value: v2::SessionConfigValueId::new(current),
                                    },
                                ))
                                .block_task()
                                .await;
                        }
                        if let Some(sid) = session_to_close {
                            let _ = cx
                                .send_request(v2::CloseSessionRequest::new(sid.clone()))
                                .block_task()
                                .await;
                            if has_delete {
                                let _ = cx
                                    .send_request(v2::DeleteSessionRequest::new(sid))
                                    .block_task()
                                    .await;
                            }
                        }
                        (self.publish.lock().unwrap_or_else(|e| e.into_inner()))(
                            catalog_from_parts(
                                &self.probe_provider,
                                &response,
                                &levels,
                                self.probe_auto_approve,
                            ),
                            true,
                        );
                        let _ = self.result_tx.try_send(Ok(Inventory { response, levels }));
                        Ok(())
                    })
                    .await;
                if let Err(err) = res {
                    let _ = result_tx.try_send(Err(err));
                }
                Ok(())
            }
        }

        let publish_shared: Arc<Mutex<dyn FnMut(ModelCatalog, bool) + Send>> =
            Arc::new(Mutex::new(publish));
        let v1_client = Arc::new(Mutex::new(Some(V1ProbeClient {
            workspace: workspace.clone(),
            probe_provider: probe_provider.clone(),
            probe_auto_approve: probe_auto_approve.clone(),
            notified_options: Arc::clone(&notified_options),
            publish: Arc::clone(&publish_shared),
            result_tx: result_tx.clone(),
        })));
        let v2_client = Arc::new(Mutex::new(Some(V2ProbeClient {
            workspace,
            probe_provider,
            probe_auto_approve,
            notified_options,
            publish: publish_shared,
            result_tx,
        })));
        let transport = crate::v2::OnceTransport::new(ByteStreams::new(stdin, stdout));
        let driver = async move {
            Client
                .protocol_connector()
                .with_v1(move || {
                    v1_client
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                        .expect("v1 probe constructed once")
                })
                .with_v2(move || {
                    v2_client
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                        .expect("v2 probe constructed once")
                })
                .connect_to(move || transport.clone())
                .await?;
            match result_rx.try_recv() {
                Ok(res) => res,
                Err(_) => {
                    Err(Error::internal_error().data("ACP settings probe ended without result"))
                }
            }
        };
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
        let inventory = result?;
        Ok(catalog_from_parts(
            &provider,
            &inventory.response,
            &inventory.levels,
            auto_approve,
        ))
    })
}

/// What one probe session learned: the options `session/new` published and, per
/// advertised model, the thinking levels and default the agent scopes to that model.
#[derive(Clone, Default)]
struct ProbedThinking {
    levels: Vec<ThinkingLevel>,
    default: Option<ThinkingLevel>,
}

struct Inventory {
    response: NewSessionResponse,
    levels: Vec<(String, ProbedThinking)>,
}

/// The model select an agent advertises, flattened out of its groups.
struct ModelSelect {
    current: String,
    values: Vec<String>,
}

/// Each extra model costs one configuration round trip in the probe. Beyond
/// this cap or time budget, remaining models stay unknown rather than risking
/// the whole catalog on a slow agent.
const MAX_PROBED_MODELS: usize = 24;
const PROBE_ENRICHMENT_BUDGET: Duration = Duration::from_secs(12);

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

fn thought_levels(options: &[SessionConfigOption]) -> ProbedThinking {
    select_of(options, SessionConfigOptionCategory::ThoughtLevel)
        .map(|select| ProbedThinking {
            levels: select_choices(select)
                .into_iter()
                .map(|choice| ThinkingLevel::from(choice.value.to_string()))
                .collect(),
            default: Some(ThinkingLevel::from(select.current_value.to_string())),
        })
        .unwrap_or_default()
}

fn catalog_from_parts(
    provider: &str,
    response: &NewSessionResponse,
    levels: &[(String, ProbedThinking)],
    auto_approve: Option<AutoApproveMode>,
) -> ModelCatalog {
    let inventory = Inventory {
        response: response.clone(),
        levels: levels.to_vec(),
    };
    let session_options = {
        let mut controls = Controls::new(provider).with_auto_approve(auto_approve);
        controls.started(response.clone());
        controls.options()
    };
    let mut catalog = catalog_from(provider, &inventory);
    catalog.session_options = session_options;
    catalog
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
                        reasoning: inventory.levels.iter().any(|(value, probed)| {
                            value == &choice.value.to_string() && !probed.levels.is_empty()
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
            let probed = inventory
                .levels
                .iter()
                .find(|(value, _)| value == &model.id)
                .map(|(_, probed)| probed);
            let advertised = probed
                .map(|probed| probed.levels.clone())
                .unwrap_or_default();
            // A model that advertises no thinking list is stated as `off`, the
            // same contract the other adapters use for a model without reasoning:
            // an empty list with a default outside it describes nothing usable.
            let (levels, level) = if advertised.is_empty() {
                (vec![ThinkingLevel::Off], ThinkingLevel::Off)
            } else {
                (
                    advertised.clone(),
                    probed
                        .and_then(|p| p.default.as_ref())
                        .filter(|level| advertised.contains(level))
                        .cloned()
                        .or_else(|| {
                            current_thinking
                                .as_ref()
                                .filter(|level| advertised.contains(level))
                                .cloned()
                        })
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
        session_options: Vec::new(),
    }
}

fn list(config: AcpAgentConfig, workspace: PathBuf) -> Result<Vec<SessionInfo>, AgentCatalogError> {
    futures_lite::future::block_on(async move {
        let (mut process, stdin, stdout, mut stderr) =
            Process::spawn(&config).map_err(|e| AgentCatalogError::Io {
                detail: e.to_string(),
            })?;
        let (result_tx, result_rx) = async_channel::bounded::<Result<Vec<SessionInfo>, Error>>(1);

        struct V1ListClient {
            workspace: PathBuf,
            result_tx: async_channel::Sender<Result<Vec<SessionInfo>, Error>>,
        }
        impl ConnectTo<Agent> for V1ListClient {
            async fn connect_to(self, agent: impl ConnectTo<Client>) -> Result<(), Error> {
                let result_tx = self.result_tx.clone();
                let res = Client
                    .v1()
                    .name("morino")
                    .connect_with(agent, async move |cx| {
                        let initialized = cx
                            .send_request(crate::v2::client_initialize_v1("morino"))
                            .block_task()
                            .await?;
                        if initialized
                            .agent_capabilities
                            .session_capabilities
                            .list
                            .is_none()
                        {
                            let _ = self.result_tx.try_send(Ok(Vec::new()));
                            return Ok(());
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
                                        .cwd(self.workspace.clone())
                                        .cursor(cursor),
                                )
                                .block_task()
                                .await?;
                            bytes = bytes.saturating_add(
                                serde_json::to_vec(&page)
                                    .map_err(Error::into_internal_error)?
                                    .len(),
                            );
                            if rows.len().saturating_add(page.sessions.len()) > 4096
                                || bytes > 8 * 1024 * 1024
                            {
                                return Err(Error::internal_error()
                                    .data("ACP session listing exceeds capacity"));
                            }
                            for row in page.sessions {
                                if !ids.insert(row.session_id.to_string()) {
                                    return Err(Error::internal_error()
                                        .data("ACP session listing repeated an identity"));
                                }
                                rows.push(row);
                            }
                            let Some(next) = page.next_cursor else {
                                let _ = self.result_tx.try_send(Ok(rows));
                                return Ok(());
                            };
                            if next.len() > 4096 || !cursors.insert(next.clone()) {
                                return Err(Error::internal_error()
                                    .data("ACP session listing cursor is invalid or repeated"));
                            }
                            cursor = Some(next);
                        }
                        Err(Error::internal_error().data("ACP session listing page limit exceeded"))
                    })
                    .await;
                if let Err(err) = res {
                    let _ = result_tx.try_send(Err(err));
                }
                Ok(())
            }
        }

        struct V2ListClient {
            workspace: PathBuf,
            result_tx: async_channel::Sender<Result<Vec<SessionInfo>, Error>>,
        }
        impl ConnectTo<Agent> for V2ListClient {
            async fn connect_to(self, agent: impl ConnectTo<Client>) -> Result<(), Error> {
                let result_tx = self.result_tx.clone();
                let res = Client
                    .v2()
                    .name("morino")
                    .connect_with(agent, async move |cx| {
                        let initialized = match cx
                            .send_initialize(crate::v2::client_initialize_v2("morino"))
                            .block_task()
                            .await?
                        {
                            agent_client_protocol::v2::InitializeOutcome::Initialized(resp) => {
                                *resp
                            }
                            _ => {
                                return Err(Error::internal_error()
                                    .data("ACP v2 list received non-v2 initialize outcome"));
                            }
                        };
                        if initialized.capabilities.session.is_none() {
                            let _ = self.result_tx.try_send(Ok(Vec::new()));
                            return Ok(());
                        }
                        let mut rows = Vec::new();
                        let mut ids = HashSet::new();
                        let mut cursors = HashSet::new();
                        let mut cursor: Option<v2::SessionListCursor> = None;
                        let mut bytes = 0usize;
                        for _ in 0..128 {
                            let page = cx
                                .send_request(
                                    v2::ListSessionsRequest::new()
                                        .cwd(self.workspace.clone())
                                        .cursor(cursor),
                                )
                                .block_task()
                                .await?;
                            bytes = bytes.saturating_add(
                                serde_json::to_vec(&page)
                                    .map_err(Error::into_internal_error)?
                                    .len(),
                            );
                            if rows.len().saturating_add(page.sessions.len()) > 4096
                                || bytes > 8 * 1024 * 1024
                            {
                                return Err(Error::internal_error()
                                    .data("ACP session listing exceeds capacity"));
                            }
                            for row in page.sessions {
                                let translated = crate::v2::translate::translate_session_info(row);
                                if !ids.insert(translated.session_id.to_string()) {
                                    return Err(Error::internal_error()
                                        .data("ACP session listing repeated an identity"));
                                }
                                rows.push(translated);
                            }
                            let Some(next) = page.next_cursor else {
                                let _ = self.result_tx.try_send(Ok(rows));
                                return Ok(());
                            };
                            if next.0.len() > 4096 || !cursors.insert(next.0.to_string()) {
                                return Err(Error::internal_error()
                                    .data("ACP session listing cursor is invalid or repeated"));
                            }
                            cursor = Some(next);
                        }
                        Err(Error::internal_error().data("ACP session listing page limit exceeded"))
                    })
                    .await;
                if let Err(err) = res {
                    let _ = result_tx.try_send(Err(err));
                }
                Ok(())
            }
        }

        let v1_client = Arc::new(Mutex::new(Some(V1ListClient {
            workspace: workspace.clone(),
            result_tx: result_tx.clone(),
        })));
        let v2_client = Arc::new(Mutex::new(Some(V2ListClient {
            workspace,
            result_tx,
        })));
        let transport = crate::v2::OnceTransport::new(ByteStreams::new(stdin, stdout));
        let driver = async move {
            Client
                .protocol_connector()
                .with_v1(move || {
                    v1_client
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                        .expect("v1 list constructed once")
                })
                .with_v2(move || {
                    v2_client
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take()
                        .expect("v2 list constructed once")
                })
                .connect_to(move || transport.clone())
                .await?;
            match result_rx.try_recv() {
                Ok(res) => res,
                Err(_) => {
                    Err(Error::internal_error().data("ACP session listing ended without result"))
                }
            }
        };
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

#[cfg(test)]
mod tests {
    use morino_agent_protocol::ModelIdentity;

    use super::*;
    use crate::agent::TEST_PRODUCT;

    #[cfg(unix)]
    #[test]
    fn registered_process_pins_physical_storage_when_home_alias_is_retargeted() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        let alias = tmp.path().join("home");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::os::unix::fs::symlink(&a, &alias).unwrap();
        let config = AcpAgentConfig::new("/bin/sh").env("CODEX_HOME", alias.to_str().unwrap());
        let catalog = Catalog::new(TEST_PRODUCT, config.clone());
        let workspace = tmp.path().canonicalize().unwrap();
        let identity = catalog.identity(&workspace, "remote").unwrap();
        std::fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(&b, &alias).unwrap();
        assert_eq!(
            catalog.decode(&identity.locator).unwrap(),
            (workspace, "remote".into())
        );
        assert_eq!(
            catalog.process_config().unwrap().environment()["CODEX_HOME"],
            a.canonicalize().unwrap().to_str().unwrap()
        );
        assert!(
            Catalog::new(TEST_PRODUCT, config)
                .decode(&identity.locator)
                .is_err(),
            "new registration under a different physical store cannot reuse the old locator"
        );
    }

    #[cfg(unix)]
    #[test]
    fn absent_store_pins_existing_ancestors_and_foreign_authority_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let physical = tmp.path().join("physical");
        let alias = tmp.path().join("alias");
        std::fs::create_dir_all(&physical).unwrap();
        std::os::unix::fs::symlink(&physical, &alias).unwrap();
        let config = AcpAgentConfig::new("/bin/sh")
            .env("CODEX_HOME", alias.join("not-created").to_str().unwrap());
        let catalog = Catalog::new(TEST_PRODUCT, config.clone());
        let expected = physical.canonicalize().unwrap().join("not-created");
        assert_eq!(
            catalog.process_config().unwrap().environment()["CODEX_HOME"],
            expected.to_str().unwrap()
        );
        let workspace = tmp.path().canonicalize().unwrap();
        let identity = catalog.identity(&workspace, "remote").unwrap();
        assert_eq!(
            Catalog::new(TEST_PRODUCT, config)
                .decode(&identity.locator)
                .unwrap(),
            (workspace.clone(), "remote".into())
        );
        let foreign = Catalog::new(
            TEST_PRODUCT,
            AcpAgentConfig::new("/bin/sh")
                .env("CODEX_HOME", tmp.path().join("other").to_str().unwrap()),
        );
        assert!(foreign.decode(&identity.locator).is_err());
        let mut altered = identity;
        altered.authority = Some(tmp.path().join("foreign"));
        assert!(catalog.validate_identity(&altered).is_err());
        assert_eq!(
            catalog.identity(&workspace, "remote").unwrap().session_id.0,
            "remote"
        );
    }

    #[cfg(unix)]
    #[test]
    fn products_keep_separate_namespaces_storage_and_discovery_authority() {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().canonicalize().unwrap();
        let antigravity = Catalog::new(
            Product::new("agy", ".gemini/antigravity-cli", None, &["PATH", "HOME"]),
            AcpAgentConfig::new("/bin/sh"),
        );
        let codex = Catalog::new(TEST_PRODUCT, AcpAgentConfig::new("/bin/sh"));
        let codex_identity = codex.identity(&workspace, "remote").unwrap();
        assert!(matches!(
            &codex_identity.locator,
            NativeSessionRef::Opaque { namespace, .. } if namespace == "codex-acp"
        ));
        assert!(antigravity.decode(&codex_identity.locator).is_err());
        assert!(
            antigravity
                .storage_root(&workspace)
                .unwrap()
                .ends_with("agy")
        );
        let antigravity_identity = antigravity.identity(&workspace, "remote").unwrap();
        assert!(matches!(
            &antigravity_identity.locator,
            NativeSessionRef::Opaque { namespace, .. } if namespace == "agy"
        ));
        assert!(codex.decode(&antigravity_identity.locator).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_product_without_a_relocation_variable_derives_its_store_from_home() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let antigravity = Catalog::new(
            Product::new("agy", ".gemini/antigravity-cli", None, &["PATH", "HOME"]),
            AcpAgentConfig::new("/bin/sh").env("HOME", home.to_str().unwrap()),
        );
        let workspace = tmp.path().canonicalize().unwrap();
        let identity = antigravity.identity(&workspace, "remote").unwrap();
        assert_eq!(
            identity.authority,
            Some(home.canonicalize().unwrap().join(".gemini/antigravity-cli"))
        );
        let config = antigravity.process_config().unwrap();
        assert!(!config.environment().contains_key("CODEX_HOME"));
        assert_eq!(config.environment()["HOME"], home.to_str().unwrap());
    }

    #[test]
    fn a_model_without_an_advertised_thinking_list_is_stated_as_off() {
        // Antigravity lists Claude and observer models beside its Gemini models, and
        // only some of them carry a `thought_level` option. A model without one is
        // `off`, never an empty list with a default outside it.
        let inventory = Inventory {
            response: serde_json::from_value(serde_json::json!({
                "sessionId": "probe",
                "configOptions": [{
                    "id": "opaque-model", "name": "Model", "category": "model", "type": "select",
                    "currentValue": "sonnet",
                    "options": [
                        {"value": "sonnet", "name": "Sonnet"},
                        {"value": "gemini", "name": "Gemini"}
                    ]
                }]
            }))
            .unwrap(),
            levels: vec![(
                "gemini".into(),
                ProbedThinking {
                    levels: vec![ThinkingLevel::from("high")],
                    default: Some(ThinkingLevel::from("high")),
                },
            )],
        };
        let catalog = catalog_from("agy", &inventory);
        let sonnet = ModelIdentity::new("agy", "sonnet");
        let capability = catalog.capabilities_of(&sonnet).expect("sonnet entry");
        assert_eq!(capability.levels, [ThinkingLevel::Off]);
        assert_eq!(capability.default_thinking, ThinkingLevel::Off);
        assert_eq!(capability.continuation_thinking, ThinkingLevel::Off);
        assert!(!catalog.model(&sonnet).unwrap().reasoning);
        let gemini = ModelIdentity::new("agy", "gemini");
        let capability = catalog.capabilities_of(&gemini).expect("gemini entry");
        assert_eq!(capability.levels, [ThinkingLevel::from("high")]);
        assert_eq!(capability.default_thinking, ThinkingLevel::from("high"));
        assert!(catalog.model(&gemini).unwrap().reasoning);
        assert_eq!(
            catalog
                .default
                .model
                .as_ref()
                .map(|model| model.id.as_str()),
            Some("sonnet")
        );
        assert_eq!(catalog.default.thinking, None);
    }
}
