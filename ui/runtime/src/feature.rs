//! Runtime plugin types. Their definitions and host implementation live in `octarium-ui-plugin`.

pub use octarium_ui_plugin::{
    api::runtime::{
        ArchiveCommit, FeatureRuntime, PollContext, PrewarmEvent, RequestGate, RuntimeEnv,
    },
    host::runtime::{FeatureHandles, FeatureInstaller, FeatureRegistry},
};
