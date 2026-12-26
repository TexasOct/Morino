//! Command-line definition for `morino-supervisor`.
use std::{ffi::OsString, path::PathBuf};

use clap::{CommandFactory, Parser, Subcommand, error::ErrorKind};
use process_supervisor::CONTAINER_SOCKET_ENV;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Serve(ServeConfig),
    Reload { state_dir: PathBuf },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ServeConfig {
    pub(crate) state_dir: PathBuf,
    pub(crate) endpoint: Option<PathBuf>,
    pub(crate) worker: PathBuf,
    pub(crate) autostart: bool,
    pub(crate) container_env: String,
    pub(crate) worker_args: Vec<OsString>,
}

#[derive(Debug, Parser)]
#[command(
    name = "morino-supervisor",
    about = "Generic process supervisor for one deployment",
    version,
    subcommand_negates_reqs = true,
    args_conflicts_with_subcommands = true,
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<SupervisorCommand>,

    /// Private directory storing supervisor locks, status, and container socket.
    #[arg(
        long,
        visible_alias = "deployment",
        value_name = "PATH",
        required = true
    )]
    state_dir: Option<PathBuf>,

    /// Optional worker endpoint path.
    #[arg(long, visible_alias = "socket", value_name = "PATH")]
    endpoint: Option<PathBuf>,

    /// Path to the managed worker executable.
    #[arg(long, value_name = "PATH", required = true)]
    worker: Option<PathBuf>,

    /// Start the worker immediately without waiting for a control request.
    #[arg(long)]
    autostart: bool,

    /// Environment variable name carrying the container socket path (defaults to `CONTAINER_SOCKET_ENV`).
    #[arg(long, value_name = "NAME")]
    container_env: Option<String>,

    /// Arguments forwarded verbatim to the worker executable.
    #[arg(last = true, value_name = "WORKER_ARGS")]
    worker_args: Vec<OsString>,
}

#[derive(Debug, Subcommand)]
enum SupervisorCommand {
    /// Perform a planned hot reload while keeping hosted processes alive.
    Reload(ReloadArgs),
}

#[derive(Debug, clap::Args)]
struct ReloadArgs {
    /// Private directory storing supervisor locks, status, and container socket.
    #[arg(long, visible_alias = "deployment", value_name = "PATH")]
    state_dir: PathBuf,
}

impl Cli {
    fn into_action(self) -> Result<Action, clap::Error> {
        if let Some(SupervisorCommand::Reload(args)) = self.command {
            return Ok(Action::Reload {
                state_dir: args.state_dir,
            });
        }
        let Some(state_dir) = self.state_dir else {
            return Err(Self::command().error(
                ErrorKind::MissingRequiredArgument,
                "the following required arguments were not provided:\n  --state-dir <PATH>",
            ));
        };
        let Some(worker) = self.worker else {
            return Err(Self::command().error(
                ErrorKind::MissingRequiredArgument,
                "the following required arguments were not provided:\n  --worker <PATH>",
            ));
        };
        let mut worker_args = self.worker_args;
        if worker_args.is_empty()
            && let Some(ref endpoint_path) = self.endpoint
        {
            worker_args.push(OsString::from("--listen"));
            worker_args.push(endpoint_path.as_os_str().to_owned());
        }
        let container_env = self
            .container_env
            .unwrap_or_else(|| CONTAINER_SOCKET_ENV.to_owned());
        Ok(Action::Serve(ServeConfig {
            state_dir,
            endpoint: self.endpoint,
            worker,
            autostart: self.autostart,
            container_env,
            worker_args,
        }))
    }
}

pub(crate) fn parse() -> Action {
    match Cli::parse().into_action() {
        Ok(action) => action,
        Err(error) => error.exit(),
    }
}

#[cfg(test)]
fn try_parse_from<I, T>(arguments: I) -> Result<Action, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    Cli::try_parse_from(arguments)?.into_action()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_serve_with_explicit_worker_args() {
        let action = try_parse_from([
            "morino-supervisor",
            "--state-dir",
            "/tmp/sup",
            "--endpoint",
            "/tmp/run/daemon.sock",
            "--worker",
            "/bin/morino-daemon",
            "--autostart",
            "--container-env",
            "CUSTOM_CONTAINER",
            "--",
            "--listen",
            "/tmp/run/daemon.sock",
            "--unix-only",
        ])
        .unwrap();
        assert_eq!(
            action,
            Action::Serve(ServeConfig {
                state_dir: PathBuf::from("/tmp/sup"),
                endpoint: Some(PathBuf::from("/tmp/run/daemon.sock")),
                worker: PathBuf::from("/bin/morino-daemon"),
                autostart: true,
                container_env: "CUSTOM_CONTAINER".into(),
                worker_args: vec![
                    OsString::from("--listen"),
                    OsString::from("/tmp/run/daemon.sock"),
                    OsString::from("--unix-only"),
                ],
            })
        );
    }

    #[test]
    fn parses_legacy_aliases_and_synthesizes_listen_arg() {
        let action = try_parse_from([
            "morino-supervisor",
            "--deployment",
            "/tmp/sup",
            "--socket",
            "/tmp/run/daemon.sock",
            "--worker",
            "/bin/morino-daemon",
        ])
        .unwrap();
        assert_eq!(
            action,
            Action::Serve(ServeConfig {
                state_dir: PathBuf::from("/tmp/sup"),
                endpoint: Some(PathBuf::from("/tmp/run/daemon.sock")),
                worker: PathBuf::from("/bin/morino-daemon"),
                autostart: false,
                container_env: CONTAINER_SOCKET_ENV.to_owned(),
                worker_args: vec![
                    OsString::from("--listen"),
                    OsString::from("/tmp/run/daemon.sock"),
                ],
            })
        );
    }

    #[test]
    fn treats_reload_after_separator_as_worker_arg() {
        let action = try_parse_from([
            "morino-supervisor",
            "--state-dir",
            "/tmp/sup",
            "--worker",
            "/bin/morino-daemon",
            "--",
            "reload",
        ])
        .unwrap();
        assert_eq!(
            action,
            Action::Serve(ServeConfig {
                state_dir: PathBuf::from("/tmp/sup"),
                endpoint: None,
                worker: PathBuf::from("/bin/morino-daemon"),
                autostart: false,
                container_env: CONTAINER_SOCKET_ENV.to_owned(),
                worker_args: vec![OsString::from("reload")],
            })
        );
    }

    #[test]
    fn parses_reload_subcommand_and_alias() {
        assert_eq!(
            try_parse_from(["morino-supervisor", "reload", "--state-dir", "/tmp/sup"]).unwrap(),
            Action::Reload {
                state_dir: PathBuf::from("/tmp/sup"),
            }
        );
        assert_eq!(
            try_parse_from(["morino-supervisor", "reload", "--deployment", "/tmp/sup"]).unwrap(),
            Action::Reload {
                state_dir: PathBuf::from("/tmp/sup"),
            }
        );
    }

    #[test]
    fn rejects_invalid_invocations_and_serves_help() {
        for args in [
            vec!["morino-supervisor"],
            vec!["morino-supervisor", "--state-dir", "/tmp/sup"],
            vec!["morino-supervisor", "--worker", "/bin/w"],
            vec!["morino-supervisor", "--unknown"],
            vec![
                "morino-supervisor",
                "--state-dir",
                "/tmp/sup",
                "--worker",
                "/bin/w",
                "extra",
            ],
            vec!["morino-supervisor", "reload"],
            vec!["morino-supervisor", "help"],
        ] {
            assert!(try_parse_from(&args).is_err(), "{args:?}");
        }
        for args in [
            vec!["morino-supervisor", "--help"],
            vec!["morino-supervisor", "reload", "--help"],
        ] {
            assert_eq!(
                try_parse_from(&args).unwrap_err().kind(),
                ErrorKind::DisplayHelp,
                "{args:?}"
            );
        }
    }

    #[test]
    fn forwards_flags_after_separator_verbatim_and_synthesizes_when_empty() {
        let forwarded = try_parse_from([
            "morino-supervisor",
            "--state-dir",
            "/tmp/sup",
            "--worker",
            "/bin/morino-daemon",
            "--",
            "--help",
            "--version",
            "--state-dir",
            "/other",
            "reload",
        ])
        .unwrap();
        assert_eq!(
            forwarded,
            Action::Serve(ServeConfig {
                state_dir: PathBuf::from("/tmp/sup"),
                endpoint: None,
                worker: PathBuf::from("/bin/morino-daemon"),
                autostart: false,
                container_env: CONTAINER_SOCKET_ENV.to_owned(),
                worker_args: vec![
                    OsString::from("--help"),
                    OsString::from("--version"),
                    OsString::from("--state-dir"),
                    OsString::from("/other"),
                    OsString::from("reload"),
                ],
            })
        );

        let empty_sep = try_parse_from([
            "morino-supervisor",
            "--state-dir",
            "/tmp/sup",
            "--endpoint",
            "/tmp/d.sock",
            "--worker",
            "/bin/morino-daemon",
            "--",
        ])
        .unwrap();
        assert_eq!(
            empty_sep,
            Action::Serve(ServeConfig {
                state_dir: PathBuf::from("/tmp/sup"),
                endpoint: Some(PathBuf::from("/tmp/d.sock")),
                worker: PathBuf::from("/bin/morino-daemon"),
                autostart: false,
                container_env: CONTAINER_SOCKET_ENV.to_owned(),
                worker_args: vec![OsString::from("--listen"), OsString::from("/tmp/d.sock")],
            })
        );
    }

    #[cfg(unix)]
    #[test]
    fn preserves_non_utf8_paths_and_rejects_non_utf8_container_env() {
        use std::os::unix::ffi::OsStringExt;
        let state_dir = OsString::from_vec(b"/tmp/sup-\xff".to_vec());
        let endpoint = OsString::from_vec(b"/tmp/ep-\xfe.sock".to_vec());
        let worker = OsString::from_vec(b"/tmp/worker-\xfd".to_vec());
        let worker_arg = OsString::from_vec(b"--arg-\xfc".to_vec());

        let action = try_parse_from([
            OsString::from("morino-supervisor"),
            OsString::from("--state-dir"),
            state_dir.clone(),
            OsString::from("--endpoint"),
            endpoint.clone(),
            OsString::from("--worker"),
            worker.clone(),
            OsString::from("--"),
            worker_arg.clone(),
        ])
        .unwrap();
        assert_eq!(
            action,
            Action::Serve(ServeConfig {
                state_dir: PathBuf::from(state_dir),
                endpoint: Some(PathBuf::from(endpoint)),
                worker: PathBuf::from(worker),
                autostart: false,
                container_env: CONTAINER_SOCKET_ENV.to_owned(),
                worker_args: vec![worker_arg],
            })
        );

        let bad_env = OsString::from_vec(b"BAD_\xff".to_vec());
        let err = try_parse_from([
            OsString::from("morino-supervisor"),
            OsString::from("--state-dir"),
            OsString::from("/tmp/sup"),
            OsString::from("--worker"),
            OsString::from("/bin/w"),
            OsString::from("--container-env"),
            bad_env,
        ])
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidUtf8);
    }
}
