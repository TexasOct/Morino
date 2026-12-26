//! Generic process supervisor CLI wrapping `process-supervisor`.
//!
//! Contains zero business, wire, UI, or application logic. The caller supplies
//! the private state directory, the worker binary (or optional `--endpoint`),
//! and any worker arguments after `--`.
use std::error::Error;

use process_supervisor::{EnvMode, SupervisorConfig, WorkerSpec, WorkerState, control, serve};

mod cli;

fn main() -> Result<(), Box<dyn Error>> {
    match cli::parse() {
        cli::Action::Reload { state_dir } => {
            let snapshot = control::reload(&state_dir)?;
            if snapshot.runtime() != WorkerState::Running {
                return Err(format!(
                    "reload failed (state {:?}): {}",
                    snapshot.runtime(),
                    snapshot.detail().unwrap_or("unknown error")
                )
                .into());
            }
            println!("reloaded (starts={})", snapshot.starts());
            Ok(())
        }
        cli::Action::Serve(cfg) => {
            let worker = WorkerSpec::new(cfg.worker, cfg.worker_args)
                .with_env_mode(EnvMode::Inherit)
                .with_endpoint(cfg.endpoint)
                .with_container_socket_env(cfg.container_env);
            let config = SupervisorConfig::new(cfg.state_dir, worker).with_autostart(cfg.autostart);
            serve(config)?;
            Ok(())
        }
    }
}
