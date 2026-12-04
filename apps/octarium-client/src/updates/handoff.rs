//! Ephemeral client-to-helper handoff used by the isolated swap tests.
//!
//! Exec, rather than a pre-launched helper watching a PID, is the commit to
//! leaving the client. Until exec succeeds there is no helper that can act on
//! the receipt. No authorization is persisted across a crash or ordinary quit.
#[cfg(any(test, feature = "ota-preview"))]
use std::path::Path;
use std::{
    io::{self, Read, Write},
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Command, Stdio},
};

use serde::{Deserialize, Serialize};

#[cfg(any(test, feature = "ota-preview"))]
use super::journal::{BUNDLE, WORKSPACE, identity};
use super::{journal::Identity, startup::StoppedDesktop};

const MAX_RECEIPT_LEN: u64 = 512;

#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Handoff {
    old: Identity,
    candidate: Identity,
}

/// Receipt decoded after obtaining the exclusive desktop guard.
/// Merely preparing an intent cannot authorize a swap.
pub(super) struct SwapPermit<'a> {
    handoff: Handoff,
    _desktop: &'a StoppedDesktop,
}

impl Handoff {
    /// Explicit install intent. This is not permission to exchange the bundle.
    #[cfg(any(test, feature = "ota-preview"))]
    pub(super) fn prepare(parent: &Path) -> io::Result<Self> {
        let old = identity(&parent.join(BUNDLE))?;
        let candidate = identity(&parent.join(WORKSPACE).join(BUNDLE))?;
        if old.device != candidate.device || old == candidate {
            return Err(io::Error::other(
                "handoff requires distinct same-volume bundles",
            ));
        }
        Ok(Self::for_bundles(old, candidate))
    }

    pub(super) fn for_bundles(old: Identity, candidate: Identity) -> Self {
        Self { old, candidate }
    }

    /// Only the install-specific shutdown path calls this, after all client
    /// writes have finished. The shared startup guard is close-on-exec and
    /// must still be held by the caller. An exec error leaves the bundle alone.
    pub(super) fn after_shutdown(self, saved: bool, helper: &mut Command) -> io::Result<()> {
        if !saved {
            return Err(io::Error::other("client state was not saved"));
        }
        let (input, mut output) = UnixStream::pair()?;
        let receipt = serde_json::to_vec(&self).map_err(io::Error::other)?;
        debug_assert!(receipt.len() as u64 <= MAX_RECEIPT_LEN);
        output.write_all(&receipt)?;
        drop(output);
        Err(helper.stdin(Stdio::from(OwnedFd::from(input))).exec())
    }

    #[cfg(test)]
    pub(super) fn fixture_receipt(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap()
    }
}

impl<'a> SwapPermit<'a> {
    /// The swap verifies the bundle pair again when writing its journal.
    pub(super) fn receive(source: impl Read, desktop: &'a StoppedDesktop) -> io::Result<Self> {
        let mut bytes = Vec::new();
        source.take(MAX_RECEIPT_LEN + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_RECEIPT_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized install receipt",
            ));
        }
        Ok(Self {
            handoff: serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            _desktop: desktop,
        })
    }

    pub(super) fn check(&self, old: Identity, candidate: Identity) -> io::Result<()> {
        if self.handoff.old != old || self.handoff.candidate != candidate {
            return Err(io::Error::other(
                "install receipt does not match staged bundles",
            ));
        }
        Ok(())
    }
}
