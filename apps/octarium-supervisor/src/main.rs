//! Generic process supervisor CLI wrapping `process-supervisor`.
//!
//! Contains zero business, wire, UI, or application logic. The caller supplies
//! the private state directory, the worker binary (or optional `--endpoint`),
//! and any worker arguments after `--`.
use std::{ffi::OsString, path::PathBuf};

use process_supervisor::{
    CONTAINER_SOCKET_ENV, EnvMode, SupervisorConfig, WorkerSpec, WorkerState, control, serve,
};

const USAGE: &str = "\
usage: morino-supervisor --state-dir <private-directory> [--endpoint <path>] [--worker <path>] [--autostart] [--container-env <NAME>] [-- <worker-args...>]
       morino-supervisor reload --state-dir <private-directory>

aliases: --deployment -> --state-dir, --socket -> --endpoint, --daemon -> --worker";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args_os().skip(1);
    let Some(first) = arguments.next() else {
        return Err(USAGE.into());
    };
    match first.to_str() {
        Some("--help") | Some("-h") => {
            println!("{USAGE}");
            return Ok(());
        }
        Some("reload") => {
            let mut state_dir = None;
            while let Some(flag) = arguments.next() {
                match flag.to_str() {
                    Some("--state-dir") | Some("--deployment") => {
                        let value = arguments
                            .next()
                            .ok_or_else(|| format!("{flag:?}: expected a path"))?;
                        state_dir = Some(PathBuf::from(value));
                    }
                    Some("--help") | Some("-h") => {
                        println!("{USAGE}");
                        return Ok(());
                    }
                    _ => return Err(format!("unknown argument: {flag:?}").into()),
                }
            }
            let Some(state_dir) = state_dir else {
                return Err(USAGE.into());
            };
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
            return Ok(());
        }
        _ => {}
    }

    let mut state_dir = None;
    let mut endpoint = None;
    let mut worker_program = None;
    let mut autostart = false;
    let mut container_env = CONTAINER_SOCKET_ENV.to_owned();
    let mut worker_args: Vec<OsString> = Vec::new();
    let mut pending = Some(first);
    while let Some(flag) = pending.take().or_else(|| arguments.next()) {
        match flag.to_str() {
            Some("--help") | Some("-h") => {
                println!("{USAGE}");
                return Ok(());
            }
            Some("--autostart") => {
                autostart = true;
            }
            Some("--") => {
                worker_args.extend(arguments.by_ref());
                break;
            }
            Some("--state-dir") | Some("--deployment") => {
                let value = arguments
                    .next()
                    .ok_or_else(|| format!("{flag:?}: expected a path"))?;
                state_dir = Some(PathBuf::from(value));
            }
            Some("--endpoint") | Some("--socket") => {
                let value = arguments
                    .next()
                    .ok_or_else(|| format!("{flag:?}: expected a path"))?;
                endpoint = Some(PathBuf::from(value));
            }
            Some("--worker") | Some("--daemon") => {
                let value = arguments
                    .next()
                    .ok_or_else(|| format!("{flag:?}: expected a path"))?;
                worker_program = Some(PathBuf::from(value));
            }
            Some("--container-env") => {
                let value = arguments
                    .next()
                    .ok_or_else(|| format!("{flag:?}: expected an environment variable name"))?;
                container_env = value
                    .into_string()
                    .map_err(|_| "--container-env must be valid UTF-8")?;
            }
            _ => return Err(format!("unknown argument: {flag:?}").into()),
        }
    }

    let state_dir = state_dir.ok_or(USAGE)?;
    let worker_program = match worker_program {
        Some(path) => path,
        None => {
            if endpoint.is_none() {
                return Err("--worker <path> or --endpoint <path> is required".into());
            }
            // Compatibility fallback for older launchers that omit --worker.
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("morino-daemon")))
                .unwrap_or_else(|| PathBuf::from("morino-daemon"))
        }
    };
    if worker_args.is_empty()
        && let Some(ref endpoint_path) = endpoint
    {
        worker_args.push(OsString::from("--listen"));
        worker_args.push(endpoint_path.as_os_str().to_owned());
    }

    let worker = WorkerSpec::new(worker_program, worker_args)
        .with_env_mode(EnvMode::Inherit)
        .with_endpoint(endpoint)
        .with_container_socket_env(container_env);
    let config = SupervisorConfig::new(state_dir, worker).with_autostart(autostart);
    serve(config)?;
    Ok(())
}
