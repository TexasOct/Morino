//! Git's runtime plugin, installation entry point, and installed handle.

use octarium_ui_plugin::api::runtime::{FeatureRuntime, RuntimeEnv};
use tokio::sync::mpsc;

use crate::runtime::Runtime;

mod handle;
mod publication;
mod runtime;
mod workspace_window;

#[cfg(test)]
mod tests;

pub use self::{
    handle::GitHandle,
    publication::GitPublication,
    workspace_window::{GitPlugin, GitWindowHost},
};

pub fn install(env: &RuntimeEnv) -> std::io::Result<(GitHandle, Box<dyn FeatureRuntime>)> {
    let runtime = Runtime::start()?;
    let demand = runtime.demand();
    let (tx, intents) = mpsc::channel(16);
    let publisher = publication::Publisher::new(env.ui_wake.clone());
    let handle = GitHandle {
        env: env.clone(),
        demand,
        intents: tx,
        publisher: publisher.clone(),
    };
    let feature = Box::new(runtime::GitFeature::new(runtime, intents, publisher));
    Ok((handle, feature))
}
