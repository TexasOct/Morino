//! Fixtures shared by more than one session test.
//!
//! Each test tree keeps its own harness and cases; only helpers with several
//! consumers live here.

/// The native identity a launch request resolves to before Pi answers.
#[cfg(test)]
pub(crate) fn native_identity(
    request: &octarium_agent_protocol::AgentLaunchRequest,
) -> octarium_agent_protocol::NativeSessionIdentity {
    octarium_agent_protocol::NativeSessionIdentity::new(
        request.session.clone(),
        request.resume.clone().unwrap_or_else(|| {
            octarium_agent_protocol::NativeSessionRef::opaque("fixture", &request.session.0)
        }),
    )
}

/// Semantic settings fixtures; Pi decoding stays behind the implementation.
#[cfg(test)]
pub(crate) fn decode_agent_selection(
    value: serde_json::Value,
) -> Result<octarium_agent_protocol::SessionSelection, String> {
    crate::pi::protocol::decode_selection(value).map(Into::into)
}

/// Records dropped by the bounded, non-blocking log sink (lock contention or a
/// full queue), as opposed to records removed by a semantic filter.
#[cfg(test)]
pub(crate) fn log_sink_dropped(health: &serde_json::Value) -> u64 {
    let files = &health["files_json"];
    health["control_dropped"].as_u64().unwrap_or(0)
        + files["contention_dropped"].as_u64().unwrap_or(0)
        + files["queue_dropped"]
            .as_array()
            .map(|levels| levels.iter().filter_map(serde_json::Value::as_u64).sum())
            .unwrap_or(0)
}

impl<A: octarium_agent_protocol::AgentRuntimeHost + 'static> crate::service::RuntimeService<A> {
    /// The Pi-backed runtime a session test starts from.
    pub fn with_runtime(
        service: octarium_api::ServiceId,
        runtime: A,
        workers: crate::service::WorkerSpawner,
        root: std::path::PathBuf,
    ) -> Self {
        Self::with_catalog_runtime(
            service,
            runtime,
            workers,
            root,
            std::sync::Arc::new(octarium_pi::agent::catalog::PiCatalog::default()),
        )
        .with_agent_profile(Some(std::sync::Arc::new(
            octarium_pi::test_support::FixtureProfile,
        )))
    }
}
