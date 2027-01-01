//! Daemon-owned backend composition, storage ownership and execution services.
pub(crate) mod agent_tools;
pub(crate) mod agents_config;
pub(crate) mod agents_probe_cache;
pub(crate) mod files;
pub(crate) mod git;
pub(crate) mod host;
pub(crate) mod host_paths;
pub(crate) mod naming;
pub(crate) mod provisioning;
pub(crate) mod pty;
pub(crate) mod state;
pub(crate) mod surface;
