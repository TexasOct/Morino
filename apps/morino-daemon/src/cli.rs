//! Command-line definition for `morino-daemon`.
use std::{ffi::OsString, path::PathBuf};

use anyhow::{Result, bail};
use clap::{ArgAction, Args, Parser, Subcommand};
use morino_bootstrap::LocalPaths;

pub(crate) enum Action {
    Serve(ListenConfig),
    Health { socket: PathBuf },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ListenConfig {
    pub(crate) unix: Option<PathBuf>,
    pub(crate) remote: Option<String>,
    pub(crate) unix_only: bool,
}

#[derive(Debug, Parser)]
#[command(
    name = "morino-daemon",
    about = "Morino local backend daemon",
    long_about = "Morino local backend daemon.\n\n--unix-only ignores MORINO_LISTEN_REMOTE and disables all TCP listeners.\nThe default socket lives in the private per-user runtime directory.",
    version,
    args_conflicts_with_subcommands = true,
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<DaemonCommand>,

    /// Socket path (`unix://path` or path) or development TCP URL (`tcp://host:port` / `morino://host:port`).
    #[arg(long, value_name = "TARGET", action = ArgAction::Append)]
    listen: Vec<OsString>,

    /// Additional development TCP listen address (`host:port` or `scheme://host:port`).
    #[arg(long, value_name = "ADDR")]
    listen_remote: Option<String>,

    /// Ignore `MORINO_LISTEN_REMOTE` and disable all TCP listeners.
    #[arg(long)]
    unix_only: bool,
}

#[derive(Debug, Subcommand)]
enum DaemonCommand {
    /// Authenticate against a running daemon socket and exit.
    Health(HealthArgs),
}

#[derive(Debug, Args)]
struct HealthArgs {
    /// Absolute path to the daemon Unix socket.
    #[arg(long, value_name = "PATH")]
    socket: PathBuf,
}

pub(crate) fn parse() -> Result<Action> {
    let cli = Cli::parse();
    let env_remote = std::env::var("MORINO_LISTEN_REMOTE").ok();
    resolve(cli, env_remote.as_deref(), || {
        LocalPaths::discover().socket().to_path_buf()
    })
}

fn resolve(
    cli: Cli,
    env_remote: Option<&str>,
    default_unix: impl FnOnce() -> PathBuf,
) -> Result<Action> {
    if let Some(DaemonCommand::Health(args)) = cli.command {
        if !args.socket.is_absolute() {
            bail!(
                "--socket must be an absolute path: {}",
                args.socket.display()
            );
        }
        return Ok(Action::Health {
            socket: args.socket,
        });
    }
    let mut unix = None;
    let mut remote = None;
    let explicit_listen = !cli.listen.is_empty();
    for raw in cli.listen {
        if let Some(text) = raw.to_str() {
            if text.starts_with("tcp://") || text.starts_with("morino://") {
                remote = Some(parse_remote_listen_target(text)?);
            } else if let Some(path) = text.strip_prefix("unix://") {
                unix = Some(PathBuf::from(path));
            } else {
                unix = Some(PathBuf::from(raw));
            }
        } else {
            unix = Some(PathBuf::from(raw));
        }
    }
    if let Some(raw) = cli.listen_remote {
        remote = Some(parse_remote_listen_target(&raw)?);
    }
    if !explicit_listen {
        unix = Some(default_unix());
    }
    if cli.unix_only && remote.is_some() {
        bail!("--unix-only cannot be used with a TCP listener");
    }
    if !cli.unix_only
        && remote.is_none()
        && let Some(env_remote) = env_remote
        && !env_remote.trim().is_empty()
    {
        remote = Some(parse_remote_listen_target(env_remote)?);
    }
    Ok(Action::Serve(ListenConfig {
        unix,
        remote,
        unix_only: cli.unix_only,
    }))
}

fn parse_remote_listen_target(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let addr = if let Some((scheme, rest)) = trimmed.split_once("://") {
        if !matches!(scheme, "tcp" | "morino") {
            bail!(
                "unsupported remote listen scheme `{scheme}`; expected tcp://host:port or morino://host:port"
            );
        }
        rest.trim_end_matches('/')
    } else {
        trimmed
    };
    if addr.is_empty() || !addr.contains(':') {
        bail!("remote listen address must be host:port or scheme://host:port");
    }
    Ok(addr.to_owned())
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, error::ErrorKind};

    use super::*;

    fn parse_with_env(args: &[&str], env_remote: Option<&str>) -> Result<Action> {
        let cli = Cli::try_parse_from(args)?;
        resolve(cli, env_remote, || PathBuf::from("/default/daemon.sock"))
    }

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn defaults_and_env_remote_fallback() {
        let Action::Serve(cfg) = parse_with_env(&["morino-daemon"], None).unwrap() else {
            panic!("expected serve");
        };
        assert_eq!(
            cfg,
            ListenConfig {
                unix: Some(PathBuf::from("/default/daemon.sock")),
                remote: None,
                unix_only: false,
            }
        );

        let Action::Serve(cfg) =
            parse_with_env(&["morino-daemon"], Some("tcp://127.0.0.1:7878/")).unwrap()
        else {
            panic!("expected serve");
        };
        assert_eq!(
            cfg,
            ListenConfig {
                unix: Some(PathBuf::from("/default/daemon.sock")),
                remote: Some("127.0.0.1:7878".into()),
                unix_only: false,
            }
        );
    }

    #[test]
    fn listen_accepts_unix_schemes_tcp_and_non_utf8_paths() {
        let Action::Serve(cfg) =
            parse_with_env(&["morino-daemon", "--listen", "/tmp/a.sock"], None).unwrap()
        else {
            panic!("expected serve");
        };
        assert_eq!(cfg.unix, Some(PathBuf::from("/tmp/a.sock")));
        assert_eq!(cfg.remote, None);

        let Action::Serve(cfg) =
            parse_with_env(&["morino-daemon", "--listen", "unix:///tmp/b.sock"], None).unwrap()
        else {
            panic!("expected serve");
        };
        assert_eq!(cfg.unix, Some(PathBuf::from("/tmp/b.sock")));

        let Action::Serve(cfg) =
            parse_with_env(&["morino-daemon", "--listen", "tcp://127.0.0.1:7878"], None).unwrap()
        else {
            panic!("expected serve");
        };
        assert_eq!(cfg.unix, None);
        assert_eq!(cfg.remote, Some("127.0.0.1:7878".into()));

        let Action::Serve(cfg) = parse_with_env(
            &["morino-daemon", "--listen", "morino://127.0.0.1:7879"],
            None,
        )
        .unwrap() else {
            panic!("expected serve");
        };
        assert_eq!(cfg.unix, None);
        assert_eq!(cfg.remote, Some("127.0.0.1:7879".into()));

        let Action::Serve(cfg) = parse_with_env(
            &["morino-daemon", "--listen-remote", "127.0.0.1:7880"],
            None,
        )
        .unwrap() else {
            panic!("expected serve");
        };
        assert_eq!(cfg.unix, Some(PathBuf::from("/default/daemon.sock")));
        assert_eq!(cfg.remote, Some("127.0.0.1:7880".into()));

        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let raw = OsString::from_vec(b"/tmp/daemon-\xff.sock".to_vec());
            let cli = Cli::try_parse_from([
                OsString::from("morino-daemon"),
                OsString::from("--listen"),
                raw.clone(),
            ])
            .unwrap();
            let Action::Serve(cfg) =
                resolve(cli, None, || PathBuf::from("/default/daemon.sock")).unwrap()
            else {
                panic!("expected serve");
            };
            assert_eq!(cfg.unix, Some(PathBuf::from(raw)));
        }
    }

    #[test]
    fn unix_only_ignores_env_and_rejects_tcp_flags() {
        let Action::Serve(cfg) = parse_with_env(
            &["morino-daemon", "--unix-only"],
            Some("invalid-for-a-tcp-listener"),
        )
        .unwrap() else {
            panic!("expected serve");
        };
        assert!(cfg.unix_only);
        assert_eq!(cfg.remote, None);

        for flag in ["--listen", "--listen-remote"] {
            let err = parse_with_env(
                &["morino-daemon", "--unix-only", flag, "tcp://127.0.0.1:0"],
                None,
            )
            .err()
            .expect("tcp flag must fail with --unix-only");
            assert!(err.to_string().contains("--unix-only"), "{err:#}");
        }
    }

    #[test]
    fn health_requires_absolute_socket_and_conflicts_with_root_flags() {
        let Action::Health { socket } = parse_with_env(
            &["morino-daemon", "health", "--socket", "/abs/daemon.sock"],
            None,
        )
        .unwrap() else {
            panic!("expected health");
        };
        assert_eq!(socket, PathBuf::from("/abs/daemon.sock"));

        for args in [
            vec!["morino-daemon", "health"],
            vec!["morino-daemon", "health", "--socket", "relative.sock"],
            vec![
                "morino-daemon",
                "health",
                "--socket",
                "/abs/daemon.sock",
                "extra",
            ],
            vec![
                "morino-daemon",
                "--unix-only",
                "health",
                "--socket",
                "/abs/daemon.sock",
            ],
            vec!["morino-daemon", "--unknown"],
            vec!["morino-daemon", "help"],
        ] {
            assert!(parse_with_env(&args, None).is_err(), "{args:?}");
        }
        for args in [
            vec!["morino-daemon", "--help"],
            vec!["morino-daemon", "health", "--help"],
        ] {
            assert_eq!(
                Cli::try_parse_from(&args).unwrap_err().kind(),
                ErrorKind::DisplayHelp,
                "{args:?}"
            );
        }
    }

    #[test]
    fn repeated_listen_flags_preserve_original_loop_semantics() {
        let Action::Serve(both) = parse_with_env(
            &[
                "morino-daemon",
                "--listen",
                "/tmp/a.sock",
                "--listen",
                "tcp://127.0.0.1:7878",
            ],
            None,
        )
        .unwrap() else {
            panic!("expected serve");
        };
        assert_eq!(both.unix, Some(PathBuf::from("/tmp/a.sock")));
        assert_eq!(both.remote, Some("127.0.0.1:7878".into()));

        let Action::Serve(override_unix) = parse_with_env(
            &[
                "morino-daemon",
                "--listen",
                "/tmp/a.sock",
                "--listen",
                "/tmp/b.sock",
            ],
            None,
        )
        .unwrap() else {
            panic!("expected serve");
        };
        assert_eq!(override_unix.unix, Some(PathBuf::from("/tmp/b.sock")));
        assert_eq!(override_unix.remote, None);
    }

    #[cfg(unix)]
    #[test]
    fn health_preserves_non_utf8_absolute_socket() {
        use std::os::unix::ffi::OsStringExt;
        let raw = OsString::from_vec(b"/tmp/daemon-\xff.sock".to_vec());
        let cli = Cli::try_parse_from([
            OsString::from("morino-daemon"),
            OsString::from("health"),
            OsString::from("--socket"),
            raw.clone(),
        ])
        .unwrap();
        let Action::Health { socket } =
            resolve(cli, None, || PathBuf::from("/default/daemon.sock")).unwrap()
        else {
            panic!("expected health");
        };
        assert_eq!(socket, PathBuf::from(raw));
    }
}
