//! Readiness for standalone deployments: authenticate without opening a business lane.
use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail};
use morino_protocol::{ClientIdentity, Hello, Limits, PROTOCOL_VERSION};
use morino_transport::{connect_unix, connect_with_reply_timeout};
use morino_wire::{MIN_WIRE_SCHEMA_VERSION, WIRE_SCHEMA_VERSION};

pub(crate) fn run(socket: PathBuf) -> Result<()> {
    if !socket.is_absolute() {
        bail!("--socket must be an absolute path: {}", socket.display());
    }
    let credential = morino_bootstrap::read_token(&socket).context("reading daemon token")?;
    let transport = connect_unix(&socket).context("connecting to daemon")?;
    let hello = Hello {
        version: PROTOCOL_VERSION,
        wire_schema_min: MIN_WIRE_SCHEMA_VERSION,
        wire_schema_max: WIRE_SCHEMA_VERSION,
        client: ClientIdentity {
            name: "morino-daemon-health".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        },
        limits: Limits::default(),
        credential: Some(credential),
    };
    connect_with_reply_timeout(transport, &hello, Some(Duration::from_secs(2)))
        .context("daemon readiness handshake failed")?;
    Ok(())
}
