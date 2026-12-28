//! Command-line definition for `morino-daemon`.
use std::{ffi::OsString, path::PathBuf};

use anyhow::{Result, bail};
use clap::{ArgAction, Args, Parser, Subcommand};
use morino_bootstrap::LocalPaths;

pub(crate) enum Action {
    Serve(ListenConfig),
    Health { socket: PathBuf },
    Pair(PairAction),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PairAction {
    pub(crate) socket: Option<PathBuf>,
    pub(crate) json: bool,
    pub(crate) no_color: bool,
    pub(crate) command: PairCommand,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PairCommand {
    Interactive { plain: bool, show_qr: bool },
    Status,
    Devices,
    Revoke { device_id: String, yes: bool },
    Transport(TransportCommand),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TransportCommand {
    List,
    Direct {
        enable: Option<bool>,
        advertise: Vec<String>,
    },
    Add {
        provider: String,
        url: Option<String>,
        public_url: Option<String>,
        secret_stdin: bool,
        relay_only: bool,
        hostname: Option<String>,
        tailnet: Option<String>,
        label: Option<String>,
    },
    Update {
        endpoint_id: String,
        enable: Option<bool>,
        label: Option<String>,
        priority: Option<u16>,
        allow_p2p: Option<bool>,
    },
    Remove {
        endpoint_id: String,
    },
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
    /// Pair remote devices or manage paired devices on a running daemon.
    Pair(PairArgs),
}

#[derive(Debug, Args)]
struct HealthArgs {
    /// Absolute path to the daemon Unix socket.
    #[arg(long, value_name = "PATH")]
    socket: PathBuf,
}

#[derive(Debug, Args)]
#[command(
    about = "Pair remote devices or manage paired devices on a running daemon",
    long_about = "Pair remote devices or manage paired devices on a running daemon.\n\nRuns an inline interactive pairing session by default. Closing the terminal or pressing Ctrl-C immediately ends the session on the daemon.",
    disable_help_subcommand = true
)]
struct PairArgs {
    /// Absolute path to the running daemon Unix socket [env: MORINO_DAEMON_SOCKET].
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,

    /// Emit machine-readable JSON (`status`, `devices`, and `revoke`).
    #[arg(long, global = true)]
    json: bool,

    /// Disable ANSI colors (also honors NO_COLOR).
    #[arg(long, global = true)]
    no_color: bool,

    /// Start with the terminal QR code hidden (toggle anytime with 'v').
    #[arg(long)]
    no_qr: bool,

    /// Use line-oriented output without interactive TUI rendering.
    #[arg(long)]
    plain: bool,

    #[command(subcommand)]
    command: Option<PairSubcommand>,
}

#[derive(Debug, Subcommand)]
enum PairSubcommand {
    /// Show active pairing state and paired devices.
    Status,
    /// List paired devices.
    Devices,
    /// Revoke a paired device and close its active mTLS sessions.
    Revoke(RevokeArgs),
    /// Inspect or switch host connection mode (Direct vs Relay).
    Transport(TransportArgs),
}

#[derive(Debug, Args)]
#[command(
    about = "List or manage host connection transports",
    disable_help_subcommand = true
)]
struct TransportArgs {
    #[command(subcommand)]
    command: Option<TransportSubcommand>,
}

#[derive(Debug, Subcommand)]
enum TransportSubcommand {
    /// List configured host transports and live status.
    List,
    /// Configure Direct (LAN / TCP / QUIC) listener and advertised hosts.
    Direct(TransportDirectArgs),
    /// Add or reuse a Morino Relay or Tailscale transport entry.
    Add(TransportAddArgs),
    /// Update an existing transport entry.
    Update(TransportUpdateArgs),
    /// Remove a non-environment-managed transport entry.
    Remove(TransportRemoveArgs),
}

#[derive(Debug, Args)]
struct TransportDirectArgs {
    /// Enable the direct LAN/TCP/QUIC listener.
    #[arg(long, conflicts_with = "disable")]
    enable: bool,
    /// Disable the direct LAN/TCP/QUIC listener.
    #[arg(long, conflicts_with = "enable")]
    disable: bool,
    /// Extra reachable host or IP to advertise (repeatable).
    #[arg(long = "advertise", value_name = "HOST", action = ArgAction::Append)]
    advertise: Vec<String>,
}

#[derive(Debug, Args)]
struct TransportAddArgs {
    /// Provider backend (`morino` or `tailscale`).
    #[arg(long, default_value = "morino", value_name = "PROVIDER")]
    provider: String,
    /// Relay server URL (internal/outbound URL for `morino`).
    #[arg(long, value_name = "URL")]
    url: Option<String>,
    /// Optional public relay URL advertised to paired clients.
    #[arg(long, value_name = "URL")]
    public_url: Option<String>,
    /// Read the relay secret from stdin instead of prompting interactively.
    #[arg(long)]
    secret_stdin: bool,
    /// Disable ICE P2P punching and force relay-only mode.
    #[arg(long)]
    relay_only: bool,
    /// Tailscale hostname (`--provider tailscale`).
    #[arg(long, value_name = "NAME")]
    hostname: Option<String>,
    /// Tailnet domain (`--provider tailscale`).
    #[arg(long, value_name = "TAILNET")]
    tailnet: Option<String>,
    /// Optional display label.
    #[arg(long, value_name = "LABEL")]
    label: Option<String>,
}

#[derive(Debug, Args)]
struct TransportUpdateArgs {
    /// Transport endpoint ID to update.
    #[arg(long = "endpoint", value_name = "ID")]
    endpoint_id: String,
    #[arg(long, conflicts_with = "disable")]
    enable: bool,
    #[arg(long, conflicts_with = "enable")]
    disable: bool,
    #[arg(long, value_name = "LABEL")]
    label: Option<String>,
    #[arg(long, value_name = "N")]
    priority: Option<u16>,
    #[arg(long, conflicts_with = "allow_p2p")]
    relay_only: bool,
    #[arg(long, conflicts_with = "relay_only")]
    allow_p2p: bool,
}

#[derive(Debug, Args)]
struct TransportRemoveArgs {
    /// Transport endpoint ID to remove.
    #[arg(long = "endpoint", value_name = "ID")]
    endpoint_id: String,
}

#[derive(Debug, Args)]
struct RevokeArgs {
    /// Device ID to revoke (e.g. dev-8f1c9a2b01e4).
    #[arg(value_name = "DEVICE_ID")]
    device_id: String,

    /// Skip confirmation prompt.
    #[arg(short, long)]
    yes: bool,
}

pub(crate) fn parse() -> Result<Action> {
    let cli = Cli::parse();
    let env_remote = std::env::var("MORINO_LISTEN_REMOTE").ok();
    let env_socket = std::env::var_os("MORINO_DAEMON_SOCKET")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    resolve(cli, env_remote.as_deref(), env_socket, || {
        LocalPaths::discover().socket().to_path_buf()
    })
}

fn resolve(
    cli: Cli,
    env_remote: Option<&str>,
    env_socket: Option<PathBuf>,
    default_unix: impl FnOnce() -> PathBuf,
) -> Result<Action> {
    match cli.command {
        Some(DaemonCommand::Health(args)) => {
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
        Some(DaemonCommand::Pair(args)) => {
            let socket = args.socket.or(env_socket);
            if let Some(ref path) = socket
                && !path.is_absolute()
            {
                bail!("--socket must be an absolute path: {}", path.display());
            }
            let command = match args.command {
                None => {
                    if args.json {
                        bail!(
                            "--json is only supported with `pair status`, `pair devices`, and `pair revoke`"
                        );
                    }
                    PairCommand::Interactive {
                        plain: args.plain,
                        show_qr: !args.no_qr,
                    }
                }
                Some(PairSubcommand::Status) => {
                    if args.plain || args.no_qr {
                        bail!("--plain and --no-qr cannot be used with `pair status`");
                    }
                    PairCommand::Status
                }
                Some(PairSubcommand::Devices) => {
                    if args.plain || args.no_qr {
                        bail!("--plain and --no-qr cannot be used with `pair devices`");
                    }
                    PairCommand::Devices
                }
                Some(PairSubcommand::Revoke(revoke)) => {
                    if args.plain || args.no_qr {
                        bail!("--plain and --no-qr cannot be used with `pair revoke`");
                    }
                    PairCommand::Revoke {
                        device_id: revoke.device_id,
                        yes: revoke.yes,
                    }
                }
                Some(PairSubcommand::Transport(transport)) => {
                    if args.plain || args.no_qr {
                        bail!("--plain and --no-qr cannot be used with `pair transport`");
                    }
                    let sub = match transport.command {
                        None | Some(TransportSubcommand::List) => TransportCommand::List,
                        Some(TransportSubcommand::Direct(direct)) => TransportCommand::Direct {
                            enable: if direct.enable {
                                Some(true)
                            } else if direct.disable {
                                Some(false)
                            } else {
                                None
                            },
                            advertise: direct.advertise,
                        },
                        Some(TransportSubcommand::Add(add)) => {
                            let provider = add.provider.trim().to_ascii_lowercase();
                            if !matches!(
                                provider.as_str(),
                                "morino"
                                    | "relay"
                                    | "cloudflare"
                                    | "cloudflare_worker"
                                    | "tailscale"
                            ) {
                                bail!(
                                    "unsupported provider `{}`; expected `morino` or `tailscale`",
                                    add.provider
                                );
                            }
                            TransportCommand::Add {
                                provider,
                                url: add.url,
                                public_url: add.public_url,
                                secret_stdin: add.secret_stdin,
                                relay_only: add.relay_only,
                                hostname: add.hostname,
                                tailnet: add.tailnet,
                                label: add.label,
                            }
                        }
                        Some(TransportSubcommand::Update(upd)) => TransportCommand::Update {
                            endpoint_id: upd.endpoint_id,
                            enable: if upd.enable {
                                Some(true)
                            } else if upd.disable {
                                Some(false)
                            } else {
                                None
                            },
                            label: upd.label,
                            priority: upd.priority,
                            allow_p2p: if upd.allow_p2p {
                                Some(true)
                            } else if upd.relay_only {
                                Some(false)
                            } else {
                                None
                            },
                        },
                        Some(TransportSubcommand::Remove(rem)) => TransportCommand::Remove {
                            endpoint_id: rem.endpoint_id,
                        },
                    };
                    PairCommand::Transport(sub)
                }
            };
            return Ok(Action::Pair(PairAction {
                socket,
                json: args.json,
                no_color: args.no_color,
                command,
            }));
        }
        None => {}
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
        parse_with_all_env(args, env_remote, None)
    }

    fn parse_with_all_env(
        args: &[&str],
        env_remote: Option<&str>,
        env_socket: Option<PathBuf>,
    ) -> Result<Action> {
        let cli = Cli::try_parse_from(args)?;
        resolve(cli, env_remote, env_socket, || {
            PathBuf::from("/default/daemon.sock")
        })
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
                resolve(cli, None, None, || PathBuf::from("/default/daemon.sock")).unwrap()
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
            resolve(cli, None, None, || PathBuf::from("/default/daemon.sock")).unwrap()
        else {
            panic!("expected health");
        };
        assert_eq!(socket, PathBuf::from(raw));
    }

    #[test]
    fn pair_subcommand_parses_defaults_flags_and_env_socket() {
        let Action::Pair(action) = parse_with_env(&["morino-daemon", "pair"], None).unwrap() else {
            panic!("expected pair");
        };
        assert_eq!(
            action,
            PairAction {
                socket: None,
                json: false,
                no_color: false,
                command: PairCommand::Interactive {
                    plain: false,
                    show_qr: true,
                },
            }
        );

        let Action::Pair(action) = parse_with_all_env(
            &["morino-daemon", "pair", "--no-qr", "--plain", "--no-color"],
            None,
            Some(PathBuf::from("/env/daemon.sock")),
        )
        .unwrap() else {
            panic!("expected pair");
        };
        assert_eq!(
            action,
            PairAction {
                socket: Some(PathBuf::from("/env/daemon.sock")),
                json: false,
                no_color: true,
                command: PairCommand::Interactive {
                    plain: true,
                    show_qr: false,
                },
            }
        );

        let Action::Pair(action) = parse_with_all_env(
            &[
                "morino-daemon",
                "pair",
                "--socket",
                "/flag/daemon.sock",
                "status",
                "--json",
            ],
            None,
            Some(PathBuf::from("/env/daemon.sock")),
        )
        .unwrap() else {
            panic!("expected pair status");
        };
        assert_eq!(
            action,
            PairAction {
                socket: Some(PathBuf::from("/flag/daemon.sock")),
                json: true,
                no_color: false,
                command: PairCommand::Status,
            }
        );

        let Action::Pair(action) = parse_with_env(
            &[
                "morino-daemon",
                "pair",
                "devices",
                "--socket",
                "/abs/daemon.sock",
            ],
            None,
        )
        .unwrap() else {
            panic!("expected pair devices");
        };
        assert_eq!(action.socket, Some(PathBuf::from("/abs/daemon.sock")));
        assert_eq!(action.command, PairCommand::Devices);

        let Action::Pair(action) =
            parse_with_env(&["morino-daemon", "pair", "revoke", "dev-123", "-y"], None).unwrap()
        else {
            panic!("expected pair revoke");
        };
        assert_eq!(
            action.command,
            PairCommand::Revoke {
                device_id: "dev-123".into(),
                yes: true,
            }
        );

        for args in [
            vec!["morino-daemon", "pair", "--json"],
            vec!["morino-daemon", "pair", "--socket", "relative.sock"],
            vec!["morino-daemon", "--unix-only", "pair"],
            vec!["morino-daemon", "pair", "--plain", "devices"],
            vec!["morino-daemon", "pair", "--no-qr", "status"],
            vec!["morino-daemon", "pair", "revoke"],
        ] {
            assert!(parse_with_env(&args, None).is_err(), "{args:?}");
        }
        assert!(
            parse_with_all_env(
                &["morino-daemon", "pair"],
                None,
                Some(PathBuf::from("relative.sock"))
            )
            .is_err()
        );
        for args in [
            vec!["morino-daemon", "pair", "--help"],
            vec!["morino-daemon", "pair", "revoke", "--help"],
            vec!["morino-daemon", "pair", "transport", "--help"],
            vec!["morino-daemon", "pair", "transport", "add", "--help"],
        ] {
            assert_eq!(
                Cli::try_parse_from(&args).unwrap_err().kind(),
                ErrorKind::DisplayHelp,
                "{args:?}"
            );
        }

        let Action::Pair(action) =
            parse_with_env(&["morino-daemon", "pair", "transport", "--json"], None).unwrap()
        else {
            panic!("expected transport list");
        };
        assert!(action.json);
        assert_eq!(
            action.command,
            PairCommand::Transport(TransportCommand::List)
        );

        let Action::Pair(action) = parse_with_env(
            &[
                "morino-daemon",
                "pair",
                "transport",
                "direct",
                "--enable",
                "--advertise",
                "box.example.com",
                "--advertise",
                "100.64.0.8",
            ],
            None,
        )
        .unwrap() else {
            panic!("expected transport direct");
        };
        assert_eq!(
            action.command,
            PairCommand::Transport(TransportCommand::Direct {
                enable: Some(true),
                advertise: vec!["box.example.com".into(), "100.64.0.8".into()],
            })
        );

        let Action::Pair(action) = parse_with_env(
            &[
                "morino-daemon",
                "pair",
                "transport",
                "add",
                "--url",
                "https://relay.example.com",
                "--relay-only",
                "--secret-stdin",
            ],
            None,
        )
        .unwrap() else {
            panic!("expected transport add default provider");
        };
        assert_eq!(
            action.command,
            PairCommand::Transport(TransportCommand::Add {
                provider: "morino".into(),
                url: Some("https://relay.example.com".into()),
                public_url: None,
                secret_stdin: true,
                relay_only: true,
                hostname: None,
                tailnet: None,
                label: None,
            })
        );

        let Action::Pair(action) = parse_with_env(
            &[
                "morino-daemon",
                "pair",
                "transport",
                "update",
                "--endpoint",
                "relay-1",
                "--disable",
                "--allow-p2p",
            ],
            None,
        )
        .unwrap() else {
            panic!("expected transport update");
        };
        assert_eq!(
            action.command,
            PairCommand::Transport(TransportCommand::Update {
                endpoint_id: "relay-1".into(),
                enable: Some(false),
                label: None,
                priority: None,
                allow_p2p: Some(true),
            })
        );

        assert!(
            parse_with_env(
                &[
                    "morino-daemon",
                    "pair",
                    "transport",
                    "add",
                    "--provider",
                    "bad"
                ],
                None
            )
            .is_err()
        );
        assert!(parse_with_env(&["morino-daemon", "pair", "--plain", "transport"], None).is_err());
    }
}
