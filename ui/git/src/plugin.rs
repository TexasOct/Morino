//! Git's runtime plugin, installation entry point, and installed handle.

use octarium_ui_plugin::{
    api::{
        runtime::{FeatureRuntime, RuntimeEnv},
        workspace_window::WorkspaceWindowPlugin,
    },
    plugin::Plugin,
};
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

pub fn plugin<C>(env: Option<&RuntimeEnv>) -> std::io::Result<Plugin<C, GitHandle>>
where
    GitPlugin: WorkspaceWindowPlugin<C>,
{
    let (handle, feature) = match env {
        Some(env) => {
            let (handle, feature) = install(env)?;
            (Some(handle), Some(feature))
        }
        None => (None, None),
    };
    Ok(Plugin {
        feature,
        gate: None,
        window: Some(Box::new(GitPlugin)),
        manifest: octarium_ui_plugin_wire::PluginManifest::builtin(
            "octarium.git",
            vec![crate::view::git::tab::KIND_ID],
        ),
        handle,
    })
}
