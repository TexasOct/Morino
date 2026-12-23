//! Readiness for standalone deployments: authenticate without opening a business lane.
use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use octarium_protocol::{ClientIdentity, Hello, Limits, PROTOCOL_VERSION};
use octarium_transport::{connect_unix, connect_with_reply_timeout};
use octarium_wire::{MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION};

pub(crate) fn run(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    if args.next().as_deref() != Some(OsStr::new("--socket")) {
        bail!("usage: octarium-daemon health --socket <absolute path>");
    }
    let socket = args
        .next()
        .map(PathBuf::from)
        .context("missing socket path")?;
    if !socket.is_absolute() || args.next().is_some() {
        bail!("usage: octarium-daemon health --socket <absolute path>");
    }
    let credential = octarium_bootstrap::read_token(&socket).context("reading daemon token")?;
    let transport = connect_unix(&socket).context("connecting to daemon")?;
    let hello = Hello {
        version: PROTOCOL_VERSION,
        wire_schema_min: MIN_WIRE_SCHEMA_VERSION,
        wire_schema_max: WIRE_SCHEMA_VERSION,
        client: ClientIdentity {
            name: "octarium-daemon-health".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        },
        limits: Limits::default(),
        credential: Some(credential),
    };
    connect_with_reply_timeout(transport, &hello, Some(Duration::from_secs(2)))
        .context("daemon readiness handshake failed")?;
    Ok(())
}
