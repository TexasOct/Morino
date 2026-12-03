//! Run-local HMAC pseudonyms. Canonical values and the key are never serialized.
use hmac::{Hmac, KeyInit, Mac};
use serde::Serialize;
use sha2::Sha256;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct OpaqueRef(String);

impl OpaqueRef {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug)]
pub enum IdentityKind {
    Service,
    Workspace,
    Session,
    RuntimeOwner,
    Operation,
    Request,
    RpcRequest,
}

impl IdentityKind {
    fn tag(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Workspace => "workspace",
            Self::Session => "session",
            Self::RuntimeOwner => "runtime_owner",
            Self::Operation => "operation",
            Self::Request => "request",
            Self::RpcRequest => "rpc_request",
        }
    }
}

pub(crate) struct Identities([u8; 32]);

impl Identities {
    pub(crate) fn new(key: [u8; 32]) -> Self {
        Self(key)
    }

    pub(crate) fn reference(
        &self,
        kind: IdentityKind,
        scope: Option<&OpaqueRef>,
        value: &str,
    ) -> Option<OpaqueRef> {
        if value.len() > 4096 {
            return None;
        }
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0).expect("HMAC accepts a 32 byte key");
        mac.update(kind.tag().as_bytes());
        mac.update(&[0]);
        if let Some(scope) = scope {
            mac.update(scope.as_str().as_bytes());
        }
        mac.update(&[0]);
        mac.update(value.as_bytes());
        let digest = mac.finalize().into_bytes();
        let mut token = format!("{}-", kind.tag());
        use std::fmt::Write;
        for byte in &digest[..16] {
            let _ = write!(token, "{byte:02x}");
        }
        Some(OpaqueRef(token))
    }
}

/// Explicit context, independent of ambient tracing spans and business authority.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize)]
pub struct LogContext {
    #[serde(skip_serializing_if = "Option::is_none")]
    service_ref: Option<OpaqueRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_ref: Option<OpaqueRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_ref: Option<OpaqueRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime_owner_ref: Option<OpaqueRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation_id: Option<OpaqueRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_ref: Option<OpaqueRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rpc_request_ref: Option<OpaqueRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    observation: Option<Observation>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    Stdout,
    Synthetic,
    Supervisor,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
struct Observation {
    event_seq: u64,
    source: EventSource,
}

impl LogContext {
    pub fn is_empty(&self) -> bool {
        self.service_ref.is_none()
            && self.workspace_ref.is_none()
            && self.session_ref.is_none()
            && self.runtime_owner_ref.is_none()
            && self.operation_id.is_none()
            && self.request_ref.is_none()
            && self.rpc_request_ref.is_none()
            && self.generation.is_none()
            && self.observation.is_none()
    }
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_reference(mut self, kind: IdentityKind, reference: OpaqueRef) -> Self {
        let slot = match kind {
            IdentityKind::Service => &mut self.service_ref,
            IdentityKind::Workspace => &mut self.workspace_ref,
            IdentityKind::Session => &mut self.session_ref,
            IdentityKind::RuntimeOwner => &mut self.runtime_owner_ref,
            IdentityKind::Operation => &mut self.operation_id,
            IdentityKind::Request => &mut self.request_ref,
            IdentityKind::RpcRequest => &mut self.rpc_request_ref,
        };
        *slot = Some(reference);
        self
    }

    /// Canonical logical identity only: excludes operation, producer and generation.
    /// Transport producers capture this value so later owner rebinding cannot
    /// change the logical identity attached to an already observed event.
    pub fn session_identity(&self) -> Self {
        Self {
            service_ref: self.service_ref.clone(),
            workspace_ref: self.workspace_ref.clone(),
            session_ref: self.session_ref.clone(),
            ..Self::default()
        }
    }

    pub fn session_ref(&self) -> Option<&OpaqueRef> {
        self.session_ref.as_ref()
    }

    pub fn with_generation(mut self, generation: u64) -> Self {
        self.generation = Some(generation);
        self
    }

    /// Observation callers must supply their exact producer owner and sequence.
    pub fn with_observation(
        mut self,
        owner: OpaqueRef,
        sequence: u64,
        source: EventSource,
    ) -> Self {
        self.runtime_owner_ref = Some(owner);
        self.observation = Some(Observation {
            event_seq: sequence,
            source,
        });
        self
    }

    pub(crate) fn primary(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("session", &self.session_ref),
            ("operation_id", &self.operation_id),
            ("request", &self.request_ref),
        ]
        .into_iter()
        .filter(|(name, _)| *name != "request" || self.request_ref != self.operation_id)
        .filter_map(|(name, value)| value.as_ref().map(|v| (name, v.as_str())))
    }
}
