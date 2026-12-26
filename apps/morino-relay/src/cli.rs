//! Command-line parsing and configuration validation for `morino-relay-server`.
use std::{fs, net::SocketAddr, path::PathBuf};

use anyhow::{Context, Result, bail};
use clap::Parser;
use morino_relay::protocol::{DEFAULT_STANDBY_POOL, MAX_STANDBY_POOL, RelayServerMode};

pub(crate) enum Action {
    GenerateSecret,
    Serve(ServerCliConfig),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ServerCliConfig {
    pub(crate) listen: SocketAddr,
    pub(crate) mode: RelayServerMode,
    pub(crate) stun_listen: SocketAddr,
    pub(crate) stun_public_addr: Option<String>,
    pub(crate) secret: Vec<u8>,
    pub(crate) tls: Option<(PathBuf, PathBuf)>,
    pub(crate) standby_pool: u8,
    pub(crate) max_connections: usize,
}

#[derive(Debug, Parser)]
#[command(
    name = "morino-relay-server",
    about = "Integrated MorinoRelayV1 relay, P2P ICE signaling, and STUN server",
    long_about = "Integrated MorinoRelayV1 relay, P2P ICE signaling, and RFC 5389 STUN server.\n\nRuns either behind a TLS-terminating reverse proxy (Caddy/Nginx) or directly with --tls-cert and --tls-key. Secrets are supplied via --secret-file or MORINO_RELAY_SECRET (never as a CLI argument).",
    version,
    disable_help_subcommand = true
)]
struct RawCli {
    /// TCP listen address (env: MORINO_RELAY_LISTEN).
    #[arg(long, value_name = "ADDR", default_value = "127.0.0.1:8787")]
    listen: SocketAddr,

    /// Server mode: auto (relay + P2P signaling + STUN), relay-only, or p2p-only (env: MORINO_RELAY_MODE).
    #[arg(long, value_name = "MODE")]
    mode: Option<String>,

    /// UDP STUN listen address; defaults to --listen when P2P is enabled (env: MORINO_RELAY_STUN_LISTEN).
    #[arg(long, value_name = "ADDR")]
    stun_listen: Option<SocketAddr>,

    /// Public STUN endpoint advertised to peers, e.g. relay.example.com:8787 or :8787 (env: MORINO_RELAY_STUN_PUBLIC_ADDR).
    #[arg(long, value_name = "HOST:PORT")]
    stun_public_addr: Option<String>,

    /// Path to file containing the shared relay secret (env: MORINO_RELAY_SECRET_FILE).
    #[arg(long, value_name = "PATH")]
    secret_file: Option<PathBuf>,

    /// PEM certificate chain path for built-in TLS (env: MORINO_RELAY_TLS_CERT).
    #[arg(long, value_name = "PATH")]
    tls_cert: Option<PathBuf>,

    /// PEM private key path for built-in TLS (env: MORINO_RELAY_TLS_KEY).
    #[arg(long, value_name = "PATH")]
    tls_key: Option<PathBuf>,

    /// Target number of pre-warmed standby streams per host (0..=4; env: MORINO_RELAY_STANDBY_POOL).
    #[arg(long, value_name = "N")]
    standby_pool: Option<u8>,

    /// Maximum concurrent TCP/TLS connections (env: MORINO_RELAY_MAX_CONNECTIONS).
    #[arg(long, value_name = "N")]
    max_connections: Option<usize>,

    /// Print a fresh 256-bit base64 relay secret to stdout and exit.
    #[arg(long)]
    generate_secret: bool,
}

pub(crate) fn parse() -> Result<Action> {
    let raw = RawCli::parse();
    resolve(raw, |key| std::env::var(key).ok())
}

fn parse_mode(raw: &str) -> Result<RelayServerMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(RelayServerMode::Auto),
        "relay-only" => Ok(RelayServerMode::RelayOnly),
        "p2p-only" => Ok(RelayServerMode::P2pOnly),
        other => bail!("invalid mode '{other}'; expected one of: auto, relay-only, p2p-only"),
    }
}

fn resolve(raw: RawCli, env_get: impl Fn(&str) -> Option<String>) -> Result<Action> {
    if raw.generate_secret {
        return Ok(Action::GenerateSecret);
    }

    let listen = if raw.listen == "127.0.0.1:8787".parse::<SocketAddr>().expect("default") {
        if let Some(val) = env_get("MORINO_RELAY_LISTEN").filter(|v| !v.trim().is_empty()) {
            val.trim()
                .parse::<SocketAddr>()
                .with_context(|| format!("invalid MORINO_RELAY_LISTEN: {val}"))?
        } else {
            raw.listen
        }
    } else {
        raw.listen
    };

    let mode = match raw.mode {
        Some(ref value) => parse_mode(value)?,
        None => match env_get("MORINO_RELAY_MODE").filter(|v| !v.trim().is_empty()) {
            Some(val) => parse_mode(&val)?,
            None => RelayServerMode::Auto,
        },
    };

    let stun_listen = match raw.stun_listen {
        Some(addr) => addr,
        None => match env_get("MORINO_RELAY_STUN_LISTEN").filter(|v| !v.trim().is_empty()) {
            Some(val) => val
                .trim()
                .parse::<SocketAddr>()
                .with_context(|| format!("invalid MORINO_RELAY_STUN_LISTEN: {val}"))?,
            None => listen,
        },
    };

    let stun_public_addr = raw
        .stun_public_addr
        .or_else(|| env_get("MORINO_RELAY_STUN_PUBLIC_ADDR"))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let secret_file = raw.secret_file.or_else(|| {
        env_get("MORINO_RELAY_SECRET_FILE")
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
    });
    let secret = if let Some(path) = secret_file {
        let content = fs::read_to_string(&path)
            .with_context(|| format!("failed to read relay secret file {}", path.display()))?;
        let trimmed = content.trim();
        if trimmed.is_empty() {
            bail!("relay secret file {} is empty", path.display());
        }
        trimmed.as_bytes().to_vec()
    } else if let Some(env_secret) = env_get("MORINO_RELAY_SECRET") {
        let trimmed = env_secret.trim();
        if trimmed.is_empty() {
            bail!("MORINO_RELAY_SECRET must not be empty");
        }
        trimmed.as_bytes().to_vec()
    } else {
        bail!(
            "relay secret required: pass --secret-file <PATH> or set MORINO_RELAY_SECRET (use --generate-secret to create one)"
        );
    };

    let tls_cert = raw.tls_cert.or_else(|| {
        env_get("MORINO_RELAY_TLS_CERT")
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
    });
    let tls_key = raw.tls_key.or_else(|| {
        env_get("MORINO_RELAY_TLS_KEY")
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
    });
    let tls = match (tls_cert, tls_key) {
        (Some(cert), Some(key)) => Some((cert, key)),
        (None, None) => None,
        _ => bail!("both --tls-cert and --tls-key must be specified together"),
    };

    let standby_pool = match raw.standby_pool {
        Some(n) => n,
        None => match env_get("MORINO_RELAY_STANDBY_POOL").filter(|v| !v.trim().is_empty()) {
            Some(val) => val
                .trim()
                .parse::<u8>()
                .with_context(|| format!("invalid MORINO_RELAY_STANDBY_POOL: {val}"))?,
            None => DEFAULT_STANDBY_POOL,
        },
    };
    if standby_pool > MAX_STANDBY_POOL {
        bail!("--standby-pool must be between 0 and {MAX_STANDBY_POOL}, got {standby_pool}");
    }

    let max_connections = match raw.max_connections {
        Some(n) => n,
        None => match env_get("MORINO_RELAY_MAX_CONNECTIONS").filter(|v| !v.trim().is_empty()) {
            Some(val) => val
                .trim()
                .parse::<usize>()
                .with_context(|| format!("invalid MORINO_RELAY_MAX_CONNECTIONS: {val}"))?,
            None => 1024,
        },
    };
    if max_connections < 4 {
        bail!("--max-connections must be at least 4, got {max_connections}");
    }

    Ok(Action::Serve(ServerCliConfig {
        listen,
        mode,
        stun_listen,
        stun_public_addr,
        secret,
        tls,
        standby_pool,
        max_connections,
    }))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use clap::Parser;
    use morino_relay::protocol::RelayServerMode;

    use super::{Action, RawCli, resolve};

    #[test]
    fn generate_secret_skips_secret_requirement() {
        let raw = RawCli::parse_from(["morino-relay-server", "--generate-secret"]);
        assert!(matches!(
            resolve(raw, |_| None).unwrap(),
            Action::GenerateSecret
        ));
    }

    #[test]
    fn reads_secret_from_file_and_rejects_partial_tls() {
        let dir = tempfile::tempdir().unwrap();
        let secret_path = dir.path().join("relay.secret");
        fs::write(&secret_path, "  my-secret-value\n").unwrap();

        let raw = RawCli::parse_from([
            "morino-relay-server",
            "--listen",
            "0.0.0.0:9443",
            "--mode",
            "p2p-only",
            "--stun-listen",
            "0.0.0.0:3478",
            "--stun-public-addr",
            "relay.example.com:3478",
            "--secret-file",
            secret_path.to_str().unwrap(),
            "--standby-pool",
            "3",
            "--max-connections",
            "512",
        ]);
        let Action::Serve(cfg) = resolve(raw, |_| None).unwrap() else {
            panic!("expected Serve");
        };
        assert_eq!(cfg.listen, "0.0.0.0:9443".parse().unwrap());
        assert_eq!(cfg.mode, RelayServerMode::P2pOnly);
        assert_eq!(cfg.stun_listen, "0.0.0.0:3478".parse().unwrap());
        assert_eq!(
            cfg.stun_public_addr.as_deref(),
            Some("relay.example.com:3478")
        );
        assert_eq!(cfg.secret, b"my-secret-value");
        assert_eq!(cfg.standby_pool, 3);
        assert_eq!(cfg.max_connections, 512);
        assert!(cfg.tls.is_none());

        let partial = RawCli::parse_from([
            "morino-relay-server",
            "--secret-file",
            secret_path.to_str().unwrap(),
            "--tls-cert",
            "/tmp/cert.pem",
        ]);
        let err = resolve(partial, |_| None)
            .err()
            .expect("partial tls rejected");
        assert!(err.to_string().contains("--tls-key"));
    }

    #[test]
    fn validates_mode_standby_pool_max_connections_and_env_secret() {
        let raw = RawCli::parse_from(["morino-relay-server"]);
        assert!(resolve(raw, |_| None).is_err());

        let raw = RawCli::parse_from(["morino-relay-server", "--mode", "hybrid"]);
        assert!(resolve(raw, |k| (k == "MORINO_RELAY_SECRET").then(|| "sec".into())).is_err());

        let raw = RawCli::parse_from(["morino-relay-server", "--standby-pool", "9"]);
        assert!(resolve(raw, |k| (k == "MORINO_RELAY_SECRET").then(|| "sec".into())).is_err());

        let raw = RawCli::parse_from(["morino-relay-server", "--max-connections", "2"]);
        assert!(resolve(raw, |k| (k == "MORINO_RELAY_SECRET").then(|| "sec".into())).is_err());

        let raw = RawCli::parse_from(["morino-relay-server"]);
        let Action::Serve(cfg) = resolve(raw, |k| match k {
            "MORINO_RELAY_LISTEN" => Some("0.0.0.0:8888".into()),
            "MORINO_RELAY_MODE" => Some("relay-only".into()),
            "MORINO_RELAY_STUN_PUBLIC_ADDR" => Some(":3478".into()),
            "MORINO_RELAY_SECRET" => Some("env-secret".into()),
            "MORINO_RELAY_STANDBY_POOL" => Some("1".into()),
            _ => None,
        })
        .unwrap() else {
            panic!("expected Serve");
        };
        assert_eq!(cfg.listen, "0.0.0.0:8888".parse().unwrap());
        assert_eq!(cfg.mode, RelayServerMode::RelayOnly);
        assert_eq!(cfg.stun_listen, "0.0.0.0:8888".parse().unwrap());
        assert_eq!(cfg.stun_public_addr.as_deref(), Some(":3478"));
        assert_eq!(cfg.secret, b"env-secret");
        assert_eq!(cfg.standby_pool, 1);
    }
}
