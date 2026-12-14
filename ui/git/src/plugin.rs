//! Git's runtime installation entry point and installed handle.

use octarium_ui_core::runtime::worker::{RuntimeEnv, WorkerPlugin};
use tokio::sync::mpsc;

use crate::runtime::Runtime;

mod handle;
mod publication;
mod runtime;

#[cfg(test)]
mod tests;

pub use self::{handle::GitHandle, publication::GitPublication};

/// Build the Git runtime half and the handle the window half reads.
pub fn install(env: &RuntimeEnv) -> std::io::Result<(GitHandle, Box<dyn WorkerPlugin>)> {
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
    let feature = Box::new(runtime::GitFeature::new(
        runtime,
        intents,
        publisher,
        env.request.clone(),
    ));
    Ok((handle, feature))
}
