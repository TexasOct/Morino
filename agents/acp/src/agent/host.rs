//! Session routing for one registered ACP agent. Each leaf owns a distinct
//! process/conversation and remains retained through terminal custody drain.
use std::{any::Any, collections::HashMap, sync::Arc, time::Duration};

use agent_client_protocol::AcpAgentConfig;
use morino_agent_protocol::{
    AgentCommandError, AgentEnvelope, AgentLaunchRequest, AgentRuntimeHost, AgentStartError,
    AgentStartResult, AgentStatus, AgentStopOutcome, AgentWake, ExtensionReply, PreparedStart,
    QueueCustody, QueueDispatchGate, QueueDispatchHold, QueueDispatchPolicy, Receipt,
    SessionIntent, StartPreparation, SubagentAction, SubagentObserver, process_host::ProcessHost,
};
use morino_domain::{
    SessionId,
    session::{
        permission::PermissionConsumer,
        subagents::{SubagentInspectionRequest, observation::ObservationSteerRequest},
    },
};
use morino_logging::LogContext;
use tokio::runtime::Handle;

use super::{
    Product,
    catalog::Catalog,
    runtime::{PreparedAcp, SessionHost},
};

pub struct AcpHost {
    config: AcpAgentConfig,
    catalog: Catalog,
    runtime: Option<Handle>,
    process_host: Option<Arc<dyn ProcessHost>>,
    sessions: HashMap<SessionId, SessionHost>,
    identities: HashMap<SessionId, LogContext>,
    wake: Option<AgentWake>,
    permission_consumer: PermissionConsumer,
}

impl AcpHost {
    pub fn new(product: Product, config: AcpAgentConfig) -> Self {
        let catalog = Catalog::new(product, config.clone());
        Self::with_catalog(config, catalog)
    }

    /// Keep discovery and execution under the same captured authority.
    pub fn with_catalog(config: AcpAgentConfig, catalog: Catalog) -> Self {
        Self {
            config,
            catalog,
            runtime: None,
            process_host: None,
            sessions: HashMap::new(),
            identities: HashMap::new(),
            wake: None,
            permission_consumer: PermissionConsumer::default(),
        }
    }

    fn session_host(&mut self, session: &SessionId) -> &mut SessionHost {
        let config = self.config.clone();
        let catalog = self.catalog.clone();
        let runtime = self.runtime.clone();
        let process_host = self.process_host.clone();
        let wake = self.wake.clone();
        let consumer = self.permission_consumer.clone();
        let identity = self.identities.remove(session);
        self.sessions.entry(session.clone()).or_insert_with(|| {
            let mut host = SessionHost::with_catalog(config, catalog);
            if let Some(runtime) = runtime {
                host = host.with_runtime(runtime);
            }
            if let Some(process_host) = process_host {
                host = host.with_process_host(process_host);
            }
            host.set_event_ready_wake(wake);
            host.set_permission_consumer(consumer);
            if let Some(identity) = identity {
                host.bind_session_identity(session, identity);
            }
            host
        })
    }

    /// Share the host's Tokio runtime for ACP session driver tasks.
    pub fn with_runtime(mut self, runtime: Handle) -> Self {
        self.runtime = Some(runtime);
        self
    }

    /// Delegate child process custody to an external [`morino_agent_protocol::process_host::ProcessHost`].
    pub fn with_process_host(mut self, process_host: Arc<dyn ProcessHost>) -> Self {
        self.process_host = Some(process_host);
        self
    }

    fn session(&mut self, session: &SessionId) -> Result<&mut SessionHost, AgentCommandError> {
        self.sessions
            .get_mut(session)
            .ok_or_else(|| AgentCommandError::NotRunning {
                session_id: session.clone(),
            })
    }
}

impl AgentRuntimeHost for AcpHost {
    fn has_pending_cleanup(&self) -> bool {
        self.sessions
            .values()
            .any(|host| host.has_pending_cleanup())
    }
    fn has_pending_exit(&self, session: &SessionId, generation: u64) -> bool {
        self.sessions
            .get(session)
            .is_some_and(|host| host.has_pending_exit(session, generation))
    }
    fn bind_session_identity(&mut self, session: &SessionId, context: LogContext) {
        if let Some(host) = self.sessions.get_mut(session) {
            host.bind_session_identity(session, context);
        } else {
            self.identities.insert(session.clone(), context);
        }
    }

    fn set_event_ready_wake(&mut self, wake: Option<AgentWake>) {
        self.wake = wake.clone();
        for host in self.sessions.values_mut() {
            host.set_event_ready_wake(wake.clone());
        }
    }

    fn set_permission_consumer(&mut self, consumer: PermissionConsumer) {
        self.permission_consumer = consumer.clone();
        for host in self.sessions.values_mut() {
            host.set_permission_consumer(consumer.clone());
        }
    }

    fn status(&self, session: &SessionId) -> AgentStatus {
        self.sessions
            .get(session)
            .map_or(AgentStatus::NotRunning, |host| host.status(session))
    }

    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        let session = request.session.clone();
        self.session_host(&session).start(request)
    }

    fn prepare_start(
        &self,
        request: &AgentLaunchRequest,
        preparation: StartPreparation,
    ) -> Option<Result<Box<dyn Any + Send>, AgentStartError>> {
        let mut host = SessionHost::with_catalog(self.config.clone(), self.catalog.clone());
        if let Some(runtime) = &self.runtime {
            host = host.with_runtime(runtime.clone());
        }
        if let Some(process_host) = &self.process_host {
            host = host.with_process_host(Arc::clone(process_host));
        }
        host.set_event_ready_wake(preparation.event_ready_wake.or_else(|| self.wake.clone()));
        host.set_permission_consumer(preparation.permission_consumer);
        if let Some(context) = preparation
            .identity
            .as_ref()
            .or_else(|| self.identities.get(&request.session))
        {
            host.bind_session_identity(&request.session, context.clone());
        }
        Some(
            host.prepare(request)
                .map(|prepared| Box::new(prepared) as Box<dyn Any + Send>),
        )
    }

    fn install_start(
        &mut self,
        request: AgentLaunchRequest,
        prepared: PreparedStart,
    ) -> Result<AgentStartResult, AgentStartError> {
        if prepared.key().as_str() != self.catalog.product_key() {
            return Err(AgentStartError::InvalidResume {
                detail: "Prepared ACP start belongs to another product".into(),
            });
        }
        let payload = prepared.into_payload();
        let prepared =
            payload
                .downcast::<PreparedAcp>()
                .map_err(|_| AgentStartError::InvalidResume {
                    detail: "Prepared ACP start belongs to another adapter".into(),
                })?;
        let session = request.session.clone();
        self.session_host(&session).install(request, *prepared)
    }

    fn send(
        &mut self,
        session: &SessionId,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        self.session(session)?.send(session, intent)
    }

    fn extension_response_typed(
        &mut self,
        session: &SessionId,
        reply: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        self.session(session)?
            .extension_response_typed(session, reply)
    }

    fn stop(&mut self, session: &SessionId, timeout: Duration) -> AgentStopOutcome {
        self.sessions.get_mut(session).map_or_else(
            || AgentStopOutcome::NotRunning {
                session_id: session.clone(),
            },
            |host| host.stop(session, timeout),
        )
    }

    fn take_history_response(
        &mut self,
        session: &SessionId,
        generation: u64,
        request: &str,
    ) -> Option<AgentEnvelope> {
        self.sessions
            .get_mut(session)?
            .take_history_response(session, generation, request)
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        self.sessions
            .values_mut()
            .flat_map(|host| host.poll())
            .collect()
    }

    fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
        Some(self)
    }

    fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
        Some(self)
    }
}

impl SubagentObserver for AcpHost {
    fn validate(
        &mut self,
        session: &SessionId,
        action: &SubagentAction,
    ) -> Result<(), AgentCommandError> {
        self.session(session)?.validate(session, action)
    }
    fn discover(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
        self.session(session)?.discover(session)
    }
    fn refresh(&mut self, session: &SessionId) -> Result<Receipt, AgentCommandError> {
        self.session(session)?.refresh(session)
    }
    fn inspect(
        &mut self,
        session: &SessionId,
        request: SubagentInspectionRequest,
    ) -> Result<Receipt, AgentCommandError> {
        self.session(session)?.inspect(session, request)
    }
    fn steer(
        &mut self,
        session: &SessionId,
        request: ObservationSteerRequest,
    ) -> Result<Receipt, AgentCommandError> {
        self.session(session)?.steer(session, request)
    }
    fn unsubscribe(&mut self, session: &SessionId, request_id: &str) {
        if let Ok(host) = self.session(session) {
            host.unsubscribe(session, request_id);
        }
    }
}

impl QueueCustody for AcpHost {
    fn dispatch_policy(&mut self, _: &SessionId, _: u64) -> QueueDispatchPolicy {
        QueueDispatchPolicy::HostManaged
    }
    fn hold_dispatch(&mut self, session: &SessionId, generation: u64) -> Option<QueueDispatchHold> {
        self.sessions
            .get_mut(session)?
            .hold_dispatch(session, generation)
    }
    fn dispatch_gate(&mut self, session: &SessionId, generation: u64) -> Option<QueueDispatchGate> {
        self.sessions
            .get_mut(session)?
            .dispatch_gate(session, generation)
    }
    fn replay(
        &mut self,
        session: &SessionId,
        generation: u64,
        original: &Receipt,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        self.session(session)?
            .replay(session, generation, original, intent)
    }
    fn reserve(&mut self, session: &SessionId, generation: u64) -> bool {
        self.sessions
            .get_mut(session)
            .is_some_and(|host| host.reserve(session, generation))
    }
    fn drained(&mut self, session: &SessionId, generation: u64) -> bool {
        self.sessions
            .get_mut(session)
            .is_some_and(|host| host.drained(session, generation))
    }
    fn release(&mut self, session: &SessionId, generation: u64) {
        if let Some(host) = self.sessions.get_mut(session) {
            host.release(session, generation);
        }
    }
}
